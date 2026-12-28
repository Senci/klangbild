//! Profiles of whole files, each on a thread of its own beside the live analysis.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use klangbild_core::{Event, ProfileEnd, ProfileId, ProfileState, Projection};
use symphonia::core::{audio::GenericAudioBufferRef, errors::Error};

use crate::{
    analysis::{bands::Capture, check_rate},
    audit::{Track, tolerance},
    events::Events,
};

const RUN: u8 = 0;
/// End with what is there.
const KEEP: u8 = 1;
/// End without a result.
const CANCEL: u8 = 2;

#[derive(Default)]
pub(crate) struct FileJobs {
    newest: Option<(ProfileId, Arc<AtomicU8>)>,
    /// Also those that were told to end but are still in a decoder.
    threads: Vec<JoinHandle<()>>,
}

impl FileJobs {
    /// Starts a job instead of the one before it.
    pub fn start(
        &mut self,
        id: ProfileId,
        path: PathBuf,
        projection: Projection,
        events: &Arc<Events>,
    ) {
        self.cancel();
        self.threads.retain(|thread| !thread.is_finished());
        let ask = Arc::new(AtomicU8::new(RUN));
        self.newest = Some((id, ask.clone()));
        let run = {
            let events = events.clone();
            move || run(id, &path, projection, &ask, &events)
        };
        match thread::Builder::new()
            .name("klangbild-profile".into())
            .spawn(run)
        {
            Ok(thread) => self.threads.push(thread),
            Err(error) => {
                let state = ProfileState::Failed(error.to_string());
                events.push(Event::Profile { id, state });
            }
        }
    }

    pub fn end(&self, id: ProfileId, keep: bool) {
        if let Some((running, ask)) = &self.newest
            && *running == id
        {
            ask.store(if keep { KEEP } else { CANCEL }, Ordering::Release);
        }
    }

    pub fn cancel(&mut self) {
        if let Some((_, ask)) = self.newest.take() {
            ask.store(CANCEL, Ordering::Release);
        }
    }
}

impl Drop for FileJobs {
    fn drop(&mut self) {
        self.cancel();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn run(id: ProfileId, path: &Path, projection: Projection, ask: &AtomicU8, events: &Events) {
    let mut told: Option<Instant> = None;
    // Called per packet; reports at most at 10 Hz.
    let progress = |state| {
        if told.is_none_or(|at| at.elapsed() >= Duration::from_millis(100)) {
            told = Some(Instant::now());
            events.push(Event::Profile { id, state });
        }
    };
    let ask = || ask.load(Ordering::Acquire);
    // As for audits: a decoder can panic on a malformed file.
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        measure(path, projection, ask, progress)
    }))
    .unwrap_or_else(|_| Err("the decoder crashed on this file".into()));
    if ask() == CANCEL {
        return;
    }
    let state = outcome.unwrap_or_else(ProfileState::Failed);
    events.push(Event::Profile { id, state });
}

/// Measures a file until it ends, something is missing, or `ask` no longer says [`RUN`].
/// What it returns after [`CANCEL`] is of no use.
pub(crate) fn measure(
    path: &Path,
    projection: Projection,
    ask: impl Fn() -> u8 + Send + Sync,
    mut progress: impl FnMut(ProfileState),
) -> Result<ProfileState, String> {
    let is_ended = || ask() != RUN;
    let stopped = || "stopped before anything was read".to_owned();
    let Track {
        mut reader,
        mut decoder,
        id: track,
        expected,
        ..
    } = Track::open(path, is_ended).map_err(|error| if is_ended() { stopped() } else { error })?;

    let mut capture: Option<(Capture, u32, usize)> = None;
    let mut samples: Vec<f32> = Vec::new();
    let mut lossless = false;
    // Whether the file ended as it should.
    let is_whole = 'file: loop {
        if is_ended() {
            break false;
        }
        let packet = match reader.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break true,
            Err(_) => break false,
        };
        if packet.track_id != track {
            continue;
        }
        let buffer = match decoder.decode(&packet) {
            Ok(buffer) => buffer,
            // Before the first sample there is nothing that others could be joined to.
            Err(Error::DecodeError(_) | Error::IoError(_)) if capture.is_none() => continue,
            Err(_) => break false,
        };
        if buffer.frames() == 0 {
            continue;
        }
        let (rate, channels) = (buffer.spec().rate(), buffer.spec().channels().count());
        if capture.is_none() {
            check_rate(rate)?;
            if !(1..=2).contains(&channels) {
                return Err(format!(
                    "only mono and stereo, this has {channels} channels"
                ));
            }
        }
        let (capture, known_rate, known_channels) = capture.get_or_insert_with(|| {
            let capture = Capture::new(rate, channels, projection, expected);
            (capture, rate, channels)
        });
        if (rate, channels) != (*known_rate, *known_channels) {
            break false;
        }
        lossless = !matches!(buffer, GenericAudioBufferRef::F32(_));
        samples.resize(buffer.samples_interleaved(), 0.0);
        buffer.copy_to_slice_interleaved::<f32, _>(&mut samples);
        for frame in samples.chunks_exact(channels) {
            if frame.iter().any(|x| !x.is_finite()) {
                break 'file false;
            }
            capture.push(frame);
        }
        progress(capture.progress());
    };

    let Some((capture, ..)) = capture else {
        return Err(if is_ended() {
            stopped()
        } else {
            "no decodable audio".into()
        });
    };
    let is_short = expected.is_some_and(|n| capture.frames() + tolerance(lossless) < n);
    let end = match is_whole && !is_short {
        true => ProfileEnd::Complete,
        // A read that failed because of it must not pass for a damaged file.
        false if is_ended() => ProfileEnd::Stopped,
        false => ProfileEnd::Interrupted,
    };
    Ok(capture.finish(end))
}

#[cfg(test)]
mod tests;
