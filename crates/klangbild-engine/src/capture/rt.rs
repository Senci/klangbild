//! What the real-time thread does: copy validated frames into fixed blocks and
//! push them to the analysis ring. No allocation, lock, log, syscall or panic.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};

pub(crate) const BLOCK: usize = 256;
/// 32 blocks of 256 frames: about 171 ms at 48 kHz.
pub(crate) const RING_BLOCKS: usize = 32;
/// Frames accepted from one graph buffer.
pub(crate) const MAX_QUANTUM: usize = 4096;

#[derive(Clone, Copy)]
pub(crate) struct Block {
    /// Index of `pcm[0]` in the stream, counting lost frames.
    pub frame: u64,
    pub frames: u16,
    /// An unknown amount of audio is missing before this block.
    pub gap_before: bool,
    /// Number of RT loss notices that precede this block, including coalesced gaps.
    pub losses_before: u64,
    /// Mono uses the first slot of each pair.
    pub pcm: [[f32; 2]; BLOCK],
}

/// Set by the control thread, read by the real-time and analysis threads.
#[derive(Default)]
pub(crate) struct StreamShared {
    /// The link to the requested source is verified and the format is final.
    pub ready: AtomicBool,
    pub rate: AtomicU32,
    pub channels: AtomicU32,
    /// Frames known to be lost since the stream started.
    pub dropped: AtomicU64,
    /// Times audio went missing, of known length or not. The worker watches it,
    /// so that a loss shows even when no further block arrives.
    pub losses: AtomicU64,
}

pub(crate) struct RtWriter {
    ring: rtrb::Producer<Block>,
    shared: Arc<StreamShared>,
    block: Block,
    /// Index of the next incoming frame.
    next: u64,
}

impl RtWriter {
    pub fn new(shared: Arc<StreamShared>) -> (Self, rtrb::Consumer<Block>) {
        let (ring, consumer) = rtrb::RingBuffer::new(RING_BLOCKS);
        let block = Block {
            frame: 0,
            frames: 0,
            gap_before: false,
            losses_before: 0,
            pcm: [[0.0; 2]; BLOCK],
        };
        (
            Self {
                ring,
                shared,
                block,
                next: 0,
            },
            consumer,
        )
    }

    /// How many blocks fit in before one is lost.
    #[cfg(test)]
    pub fn room(&self) -> usize {
        self.ring.slots()
    }

    /// Takes one buffer chunk of interleaved little-endian `f32`. `broken` means
    /// the graph flagged it as corrupted or discontinuous.
    pub fn chunk(&mut self, data: &[u8], offset: u32, size: u32, stride: i32, broken: Broken) {
        // Acquire pairs with the control thread publishing the format.
        if !self.shared.ready.load(Ordering::Acquire) {
            return;
        }
        // Before the first frame there is nothing to be discontinuous with.
        if broken.discontinuity && self.next > 0 {
            self.discontinuity();
            self.note_loss();
        }
        let channels = self.shared.channels.load(Ordering::Relaxed) as usize;
        let width = channels * 4;
        let end = (offset as usize).saturating_add(size as usize);
        let valid = (1..=2).contains(&channels)
            && stride as usize == width
            && (size as usize).is_multiple_of(width)
            && end <= data.len();
        if broken.corrupted || !valid {
            self.lose((size as usize / width.max(1)).min(MAX_QUANTUM) as u64);
            return;
        }
        let bytes = &data[offset as usize..end];
        let frames = bytes.len() / width;
        for frame in bytes.chunks_exact(width).take(MAX_QUANTUM) {
            let mut pair = [0.0; 2];
            for (slot, sample) in pair.iter_mut().zip(frame.as_chunks::<4>().0) {
                *slot = f32::from_le_bytes(*sample);
            }
            if self.block.frames == 0 {
                self.block.frame = self.next;
            }
            self.block.pcm[self.block.frames as usize] = pair;
            self.block.frames += 1;
            self.next += 1;
            if self.block.frames as usize == BLOCK {
                self.push();
            }
        }
        if frames > MAX_QUANTUM {
            self.lose((frames - MAX_QUANTUM) as u64);
        }
    }

    /// A buffer arrived whose audio cannot be read.
    pub fn unreadable(&mut self) {
        if self.shared.ready.load(Ordering::Acquire) {
            self.lose(0);
        }
    }

    /// Ends the current block and marks what follows as not contiguous.
    fn discontinuity(&mut self) {
        if self.next == 0 {
            return;
        }
        if self.block.frames > 0 {
            self.push();
        }
        self.block.gap_before = true;
    }

    /// `frames` of audio are not going to reach the analyzer.
    fn lose(&mut self, frames: u64) {
        self.discontinuity();
        self.next += frames;
        self.shared.dropped.fetch_add(frames, Ordering::Relaxed);
        self.note_loss();
    }

    fn note_loss(&mut self) {
        // Release pairs with the worker: the count it reads next includes this.
        self.block.losses_before = self
            .shared
            .losses
            .fetch_add(1, Ordering::Release)
            .wrapping_add(1);
    }

    /// Hands the block over; if the ring is full, the newest data is dropped.
    fn push(&mut self) {
        match self.ring.push(self.block) {
            Ok(()) => self.block.gap_before = false,
            Err(_) => {
                self.shared
                    .dropped
                    .fetch_add(self.block.frames as u64, Ordering::Relaxed);
                self.note_loss();
                self.block.gap_before = true;
            }
        }
        self.block.frames = 0;
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Broken {
    pub corrupted: bool,
    pub discontinuity: bool,
}

/// The process listener's state must be able to move to the data thread.
const _: () = {
    const fn send<T: Send>() {}
    send::<RtWriter>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alloc_check::Guard;

    fn stereo_writer() -> (RtWriter, rtrb::Consumer<Block>, Arc<StreamShared>) {
        let shared = Arc::new(StreamShared::default());
        shared.channels.store(2, Ordering::Relaxed);
        shared.ready.store(true, Ordering::Release);
        let (writer, blocks) = RtWriter::new(shared.clone());
        (writer, blocks, shared)
    }

    /// `frames` stereo frames whose left value is the frame number from `first`.
    fn bytes(first: u64, frames: usize) -> Vec<u8> {
        (0..frames)
            .flat_map(|i| [(first + i as u64) as f32, -1.0])
            .flat_map(f32::to_le_bytes)
            .collect()
    }

    fn feed(writer: &mut RtWriter, data: &[u8]) {
        writer.chunk(data, 0, data.len() as u32, 8, Broken::default());
    }

    #[test]
    fn nothing_is_taken_before_the_link_is_verified() {
        let (mut writer, mut blocks, shared) = stereo_writer();
        shared.ready.store(false, Ordering::Release);
        feed(&mut writer, &bytes(0, 512));
        assert!(blocks.pop().is_err());
        shared.ready.store(true, Ordering::Release);
        feed(&mut writer, &bytes(0, 256));
        assert_eq!(blocks.pop().unwrap().frame, 0);
    }

    #[test]
    fn repacks_any_partition_into_full_blocks() {
        let (mut writer, mut blocks, _) = stereo_writer();
        let mut first = 0;
        for n in [1, 255, 300, 7, 205] {
            feed(&mut writer, &bytes(first, n));
            first += n as u64;
        }
        for start in [0, 256, 512] {
            let block = blocks.pop().unwrap();
            assert_eq!((block.frame, block.frames), (start, 256));
            assert!(!block.gap_before);
            assert_eq!(block.pcm[10], [(start + 10) as f32, -1.0]);
        }
        assert!(blocks.pop().is_err(), "the partial block stays staged");
    }

    #[test]
    fn a_full_ring_drops_the_newest_and_says_exactly_how_much() {
        let (mut writer, mut blocks, shared) = stereo_writer();
        let capacity = RING_BLOCKS * BLOCK;
        feed(&mut writer, &bytes(0, MAX_QUANTUM));
        feed(&mut writer, &bytes(MAX_QUANTUM as u64, MAX_QUANTUM));
        assert_eq!(shared.dropped.load(Ordering::Relaxed), 0);
        // Two more blocks do not fit.
        feed(&mut writer, &bytes(capacity as u64, 2 * BLOCK));
        assert_eq!(shared.dropped.load(Ordering::Relaxed), 2 * BLOCK as u64);

        for i in 0..RING_BLOCKS {
            assert_eq!(blocks.pop().unwrap().frame, (i * BLOCK) as u64);
        }
        feed(&mut writer, &bytes((capacity + 2 * BLOCK) as u64, BLOCK));
        let resumed = blocks.pop().unwrap();
        assert_eq!(resumed.frame, (capacity + 2 * BLOCK) as u64);
        assert!(resumed.gap_before);
        assert_eq!(resumed.pcm[0][0], resumed.frame as f32);
    }

    #[test]
    fn invalid_chunks_are_gaps_not_audio() {
        let (mut writer, mut blocks, shared) = stereo_writer();
        let data = bytes(0, 100);
        feed(&mut writer, &data);
        // Corrupted: known length. The staged frames are flushed first.
        let corrupted = Broken {
            corrupted: true,
            discontinuity: false,
        };
        writer.chunk(&data, 0, data.len() as u32, 8, corrupted);
        assert_eq!(blocks.pop().unwrap().frames, 100);
        // Wrong stride, offset past the end, ragged size.
        writer.chunk(&data, 0, 800, 4, Broken::default());
        writer.chunk(&data, 8, 800, 8, Broken::default());
        writer.chunk(&data, 0, 801, 8, Broken::default());
        assert_eq!(shared.dropped.load(Ordering::Relaxed), 400);
        feed(&mut writer, &bytes(500, BLOCK));
        let block = blocks.pop().unwrap();
        assert_eq!(block.frame, 500);
        assert!(block.gap_before);

        // A discontinuity of unknown length.
        let jump = Broken {
            corrupted: false,
            discontinuity: true,
        };
        let next = bytes(756, BLOCK);
        writer.chunk(&next, 0, next.len() as u32, 8, jump);
        let block = blocks.pop().unwrap();
        assert_eq!(block.frame, 756);
        assert!(block.gap_before);
    }

    #[test]
    fn oversized_buffers_are_capped_and_counted() {
        let (mut writer, _blocks, shared) = stereo_writer();
        feed(&mut writer, &bytes(0, MAX_QUANTUM + 10));
        assert_eq!(shared.dropped.load(Ordering::Relaxed), 10);
    }

    #[test]
    fn callback_path_does_not_allocate() {
        let (mut writer, mut blocks, _) = stereo_writer();
        let data = bytes(0, MAX_QUANTUM + 1);
        let odd = bytes(0, 133);
        let broken = Broken {
            corrupted: true,
            discontinuity: true,
        };
        let guard = Guard::new();
        // Normal packing, partial blocks, a full ring, every fault path.
        for _ in 0..4 {
            feed(&mut writer, &data);
            feed(&mut writer, &odd);
            writer.chunk(&odd, 0, 3, 8, Broken::default());
            writer.chunk(&odd, 0, 64, 8, broken);
            writer.unreadable();
            while blocks.pop().is_ok() {}
        }
        assert_eq!(guard.finish(), 0);
    }

    #[test]
    fn the_allocation_check_would_notice() {
        let guard = Guard::new();
        drop(std::hint::black_box(Vec::<u8>::with_capacity(64)));
        assert_eq!(guard.finish(), 2, "one allocation and one free");
    }
}
