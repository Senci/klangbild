//! Whole-file audit: stream-decode with symphonia at the native rate and layout.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    os::unix::fs::{FileExt, OpenOptionsExt},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use klangbild_core::{
    AuditId, AuditReport, Channels, Event, Format, Meters, Reading, Stamp, Status,
};
use symphonia::core::{
    audio::GenericAudioBufferRef,
    codecs::audio::{AudioDecoder, AudioDecoderOptions, well_known::CODEC_ID_ALAC},
    errors::Error,
    formats::{FormatOptions, FormatReader, TrackType, probe::Hint},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    packet::Packet,
    units::Duration as Ticks,
};

use crate::{
    analysis::{
        bandwidth::BandwidthMeter,
        check_rate,
        levels::{Meter, RAIL_NEGATIVE, RAIL_POSITIVE, Span, float_flags},
        validated,
    },
    events::Events,
};

const MAX_CHANNELS: usize = 64;

pub(crate) fn run(id: AuditId, path: PathBuf, epoch: u64, events: &Events) {
    let mut published: Option<Instant> = None;
    // Called per packet; reports at most at 10 Hz.
    let progress = |progress| {
        if published.is_none_or(|at| at.elapsed() >= Duration::from_millis(100)) {
            published = Some(Instant::now());
            events.push_current(
                epoch,
                Event::Status(Status::Auditing {
                    id,
                    path: path.clone(),
                    progress,
                }),
            );
        }
    };
    let cancelled = || events.epoch() != epoch;
    // Decoders can panic on a malformed file. That must not take the analysis
    // thread, and every later request, with it. Nothing the unwound audit held
    // is used again.
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        audit(id, &path, epoch, cancelled, progress)
    }))
    .unwrap_or_else(|_| Err("the decoder crashed on this file".into()));
    match outcome {
        Ok(Some(report)) => {
            events.push_current(epoch, Event::Audit(report));
            events.push_current(epoch, Event::Status(Status::Idle));
        }
        Ok(None) => {}
        Err(message) => events.push_current(
            epoch,
            Event::Status(Status::AuditFailed {
                id,
                path: path.clone(),
                reason: message,
            }),
        ),
    }
}

/// Decoded samples of one packet, with rail tests done in the source format.
#[derive(Default)]
struct Pcm {
    samples: Vec<f32>,
    /// Empty when the float values themselves decide.
    flags: Vec<u8>,
    integers: Vec<i32>,
    doubles: Vec<f64>,
}

impl Pcm {
    /// `bits` is the integer precision the file declares, if it does.
    fn take(&mut self, buffer: &GenericAudioBufferRef<'_>, bits: Option<u32>) {
        use GenericAudioBufferRef as Buffer;
        let len = buffer.samples_interleaved();
        self.samples.resize(len, 0.0);
        self.flags.clear();
        let width = match buffer {
            Buffer::F32(_) => {
                buffer.copy_to_slice_interleaved::<f32, _>(&mut self.samples);
                return;
            }
            Buffer::F64(_) => {
                self.doubles.resize(len, 0.0);
                buffer.copy_to_slice_interleaved::<f64, _>(&mut self.doubles);
                self.flags
                    .extend(self.doubles.iter().map(|&x| float_flags(x)));
                for (out, &x) in self.samples.iter_mut().zip(&self.doubles) {
                    *out = x as f32;
                }
                return;
            }
            Buffer::U8(_) | Buffer::S8(_) => 8,
            Buffer::U16(_) | Buffer::S16(_) => 16,
            Buffer::U24(_) | Buffer::S24(_) => 24,
            Buffer::U32(_) | Buffer::S32(_) => 32,
        };
        buffer.copy_to_slice_interleaved::<f32, _>(&mut self.samples);
        // Left-justified in 32 bits; shift back to the source's own codes.
        self.integers.resize(len, 0);
        buffer.copy_to_slice_interleaved::<i32, _>(&mut self.integers);
        let bits = bits.unwrap_or(width).clamp(2, 32);
        let top = (1i64 << (bits - 1)) - 1;
        self.flags.extend(self.integers.iter().map(|&x| {
            let code = (x >> (32 - bits)) as i64;
            let mut flags = 0;
            if code >= top {
                flags |= RAIL_POSITIVE;
            }
            if code < -top {
                flags |= RAIL_NEGATIVE;
            }
            flags
        }));
    }
}

struct Analysis {
    format: Format,
    meter: Meter,
    bandwidth: BandwidthMeter,
    frames: u64,
    incomplete: bool,
    open_end: bool,
}

impl Analysis {
    fn new(rate: u32, channels: usize) -> Self {
        Self {
            format: Format {
                sample_rate: rate,
                channels: match channels {
                    1 => Channels::Mono,
                    2 => Channels::Stereo,
                    n => Channels::Other(n as u16),
                },
            },
            meter: Meter::new(rate, channels, Span::File),
            bandwidth: BandwidthMeter::new(rate, channels),
            frames: 0,
            incomplete: false,
            open_end: false,
        }
    }

    fn gap(&mut self) {
        self.incomplete = true;
        self.meter.gap();
        self.bandwidth.gap();
    }

    fn push(&mut self, pcm: &Pcm, channels: usize) {
        let flags = |i: usize, n: usize| (!pcm.flags.is_empty()).then(|| &pcm.flags[i..i + n]);
        let mut start = 0;
        let mut at = 0;
        // Non-finite frames are missing data; feed the finite runs between them.
        for frame in pcm.samples.chunks_exact(channels) {
            if frame.iter().any(|x| !x.is_finite()) {
                let run = &pcm.samples[start..at];
                self.meter.push(run, flags(start, run.len()));
                self.bandwidth.push(run);
                self.gap();
                start = at + channels;
            } else {
                self.frames += 1;
            }
            at += channels;
        }
        let run = &pcm.samples[start..];
        self.meter.push(run, flags(start, run.len()));
        self.bandwidth.push(run);
    }

    /// `clean_end`: decoding reached the end the file declares.
    fn report(mut self, id: AuditId, path: &Path, epoch: u64, clean_end: bool) -> AuditReport {
        if self.incomplete {
            self.meter.mark_incomplete();
        }
        self.meter.finish(clean_end);
        let mut bandwidth = self.bandwidth.finish();
        if self.incomplete
            && let Reading::Valid(value) = bandwidth
        {
            bandwidth = Reading::Partial(value);
        }
        AuditReport {
            id,
            path: path.to_owned(),
            format: self.format,
            frames: self.frames,
            incomplete: self.incomplete,
            open_end: self.open_end,
            meters: Meters {
                end: Stamp {
                    epoch,
                    frame: self.frames,
                },
                channels: self.meter.channels(),
                loudness: self.meter.loudness(),
                dropped_frames: 0,
                unvalidated: !validated(self.format.sample_rate),
            },
            bandwidth,
        }
    }
}

/// Opens a regular file. A FIFO or a device must not block the worker, so the
/// open does not wait and the type is checked on what was actually opened.
fn open(path: &Path) -> Result<File, String> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a regular file".into());
    }
    Ok(file)
}

/// A file whose reads fail once the audit is cancelled. A demuxer may search a
/// whole damaged file inside one call, which nothing else could interrupt.
struct Cancellable<F> {
    file: File,
    cancelled: F,
}

impl<F: Fn() -> bool> Read for Cancellable<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.cancelled)() {
            return Err(io::Error::other("cancelled"));
        }
        self.file.read(buf)
    }
}

impl<F> Seek for Cancellable<F> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

impl<F: Fn() -> bool + Send + Sync> MediaSource for Cancellable<F> {
    fn is_seekable(&self) -> bool {
        self.file.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.file.byte_len()
    }
}

/// An open file and what it declares about its default track.
pub(crate) struct Track<'s> {
    reader: Box<dyn FormatReader + 's>,
    pub decoder: Box<dyn AudioDecoder>,
    id: u32,
    /// Frames, if the file itself says how many. What a demuxer estimates from the size of the
    /// file is always right for one whose end is missing, and often wrong for others.
    pub expected: Option<u64>,
    /// Coded MPEG packets, including packets wholly outside the trimmed programme.
    mp3_packets: Option<u64>,
    is_wave: bool,
    /// Integer precision, if the file says so.
    bits: Option<u32>,
}

impl<'s> Track<'s> {
    /// Reads of the file fail once `cancelled` says so.
    pub fn open(
        path: &Path,
        cancelled: impl Fn() -> bool + Send + Sync + 's,
    ) -> Result<Self, String> {
        let file = open(path)?;
        let mp3_length = mp3_length(&file).ok().flatten();
        let source = Cancellable { file, cancelled };
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(extension);
        }
        let reader = symphonia::default::get_probe()
            .probe(
                &hint,
                MediaSourceStream::new(Box::new(source), Default::default()),
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| format!("unsupported file: {e}"))?;
        let track = reader
            .default_track(TrackType::Audio)
            .ok_or("no audio track")?;
        let (id, declared) = (track.id, track.num_frames.filter(|&n| n > 0));
        let format = reader.format_info().short_name;
        let mp3_packets = mp3_length.and_then(|(packets, samples)| {
            let trim = u64::from(track.delay.unwrap_or(0)) + u64::from(track.padding.unwrap_or(0));
            // Symphonia reports the programme length after removing encoder trim.
            (format == "mp3" && declared?.checked_add(trim)? == packets * samples)
                .then_some(packets)
        });
        let expected = declared.filter(|_| match format {
            "mp3" => mp3_packets.is_some(),
            "aac" => false,
            _ => true,
        });
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or("no audio codec parameters")?;
        // Refuse what the header declares before a decoder sizes anything by it.
        if let Some(rate) = params.sample_rate {
            check_rate(rate)?;
        }
        // ALAC in MP4 declares its precision only in the codec's own cookie.
        let bits = params
            .bits_per_coded_sample
            .or(params.bits_per_sample)
            .or_else(|| {
                let cookie = params.extra_data.as_deref()?;
                (params.codec == CODEC_ID_ALAC).then(|| cookie.get(5).map(|&b| b.into()))?
            });
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| format!("unsupported codec: {e}"))?;
        Ok(Self {
            reader,
            decoder,
            id,
            expected,
            mp3_packets,
            is_wave: format == "wave",
            bits,
        })
    }

    /// The next packet of the track, or `None` at the end of the file.
    pub fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        loop {
            let packet = match self.reader.next_packet() {
                // A WAV that was written to a pipe claims to be as long as possible.
                Err(Error::IoError(error))
                    if self.is_wave
                        && self.expected.is_none()
                        && error.kind() == io::ErrorKind::UnexpectedEof =>
                {
                    None
                }
                packet => packet?,
            };
            let Some(mut packet) = packet else {
                return Ok(None);
            };
            if packet.track_id != self.id {
                continue;
            }
            if self.expected.is_none() {
                // The demuxer has left out what is after its own estimate.
                packet.trim_end = Ticks::ZERO;
            }
            return Ok(Some(packet));
        }
    }
}

/// A count in the first MPEG Layer III frame, not a byte-size estimate or a
/// signature in audio payload. Return (coded packets, samples per packet).
fn mp3_length(file: &File) -> io::Result<Option<(u64, u64)>> {
    let mut at = 0;
    let mut head = [0; 10];
    // Tags come first, and there can be several.
    while file.read_exact_at(&mut head, at).is_ok() && head.starts_with(b"ID3") {
        let size = head[6..]
            .iter()
            .fold(0, |size, byte| (size << 7) | u64::from(byte & 0x7f));
        let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
        at += 10 + size + footer;
    }
    let mut first = [0; 54];
    let count = file.read_at(&mut first, at)?;
    Ok(mp3_header_length(&first[..count]))
}

fn mp3_header_length(first: &[u8]) -> Option<(u64, u64)> {
    let &[sync, flags, _, mode] = first.first_chunk::<4>()?;
    // Sync followed by MPEG version, Layer III and the protection bit.
    if sync != 0xff || flags & 0xe6 != 0xe2 {
        return None;
    }
    let mono = mode >> 6 == 3;
    let (side_info, samples) = match ((flags >> 3) & 3, mono) {
        (3, true) => (17, 1152),
        (3, false) => (32, 1152),
        (0 | 2, true) => (9, 576),
        (0 | 2, false) => (17, 576),
        _ => return None,
    };
    let xing = first.get(4 + side_info..)?;
    let side_start = if flags & 1 == 0 { 6 } else { 4 };
    let count = if matches!(xing.get(..4)?, b"Xing" | b"Info")
        && xing.get(7)? & 1 != 0
        && first
            .get(side_start..4 + side_info)?
            .iter()
            .all(|&b| b == 0)
    {
        xing.get(8..12)?
    } else if first.get(36..42) == Some(b"VBRI\0\x01") {
        first.get(50..54)?
    } else {
        return None;
    };
    Some((u32::from_be_bytes(count.try_into().ok()?).into(), samples))
}

/// Frames that a file may have less than it declares: lossy decoders may
/// legitimately differ from the container by a block.
pub(crate) fn tolerance(lossless: bool) -> u64 {
    if lossless { 0 } else { 4096 }
}

/// `progress` receives the fraction done. Once `cancelled` says so the result
/// is `Ok(None)`, or an error that the ended session no longer delivers.
pub(crate) fn audit(
    id: AuditId,
    path: &Path,
    epoch: u64,
    cancelled: impl Fn() -> bool + Send + Sync,
    mut progress: impl FnMut(Option<f32>),
) -> Result<Option<AuditReport>, String> {
    if cancelled() {
        return Ok(None);
    }
    let mut track = Track::open(path, &cancelled)?;
    let (expected, bits) = (track.expected, track.bits);

    let mut pcm = Pcm::default();
    let mut analysis: Option<Analysis> = None;
    let mut failed = false;
    let mut lossless = false;
    let mut decoded = 0;
    let mut packets = 0;
    loop {
        if cancelled() {
            return Ok(None);
        }
        progress(
            expected
                .filter(|&n| n > 0)
                .map(|n| (analysis.as_ref().map_or(0, |a| a.frames) as f32 / n as f32).min(1.0)),
        );
        let packet = match track.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(_) => {
                failed = true;
                break;
            }
        };
        let buffer = match track.decoder.decode(&packet) {
            Ok(buffer) => buffer,
            Err(Error::DecodeError(_) | Error::IoError(_)) => {
                match &mut analysis {
                    Some(analysis) => analysis.gap(),
                    None => failed = true,
                }
                continue;
            }
            Err(_) => {
                failed = true;
                break;
            }
        };
        packets += 1;
        if buffer.frames() == 0 {
            continue;
        }
        let (rate, channels) = (buffer.spec().rate(), buffer.spec().channels().count());
        check_rate(rate)?;
        if !(1..=MAX_CHANNELS).contains(&channels) {
            return Err(format!("unsupported layout: {channels} channels"));
        }
        let analysis = analysis.get_or_insert_with(|| Analysis::new(rate, channels));
        let expected_channels = analysis.meter.per_channel.len();
        if rate != analysis.format.sample_rate || channels != expected_channels {
            // A format change mid-file cannot be measured as one programme.
            failed = true;
            break;
        }
        lossless = !matches!(buffer, GenericAudioBufferRef::F32(_));
        decoded += buffer.frames() as u64;
        pcm.take(&buffer, bits);
        analysis.push(&pcm, channels);
    }

    // A read that failed because of it must not pass for a damaged file.
    if cancelled() {
        return Ok(None);
    }
    let mut analysis = analysis.ok_or("no decodable audio")?;
    let short_mp3 = track.mp3_packets.is_some_and(|n| packets < n);
    let allowance = if track.mp3_packets.is_some() {
        0
    } else {
        tolerance(lossless)
    };
    let truncated = short_mp3 || expected.is_some_and(|n| analysis.frames + allowance < n);
    analysis.incomplete |= failed || truncated;
    analysis.open_end = !analysis.incomplete && expected.is_none();
    // Stricter than `truncated`: any missing frame could be the last one.
    let clean_end = !failed && !short_mp3 && expected.is_none_or(|n| decoded >= n);
    Ok(Some(analysis.report(id, path, epoch, clean_end)))
}

#[cfg(test)]
pub(crate) mod tests;
