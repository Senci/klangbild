//! References: profiles that an input is compared with, the job that measures a new one, and the
//! files that keep those with a name.
//!
//! Each file holds one profile and nothing about where it came from: no audio, no path and no name
//! that the user has not given. A capture without a name is only in memory.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use klangbild_core::{
    PROFILE_BANDS, PROFILE_FFT_SIZE, PROFILE_HOP, PROFILE_METHOD, PROFILE_MIN_ROWS, Profile,
    ProfileEnd, ProfileId, ProfileState, Projection, band_bins,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    document::{keeps, put, read, take_away},
    layout::PanelId,
    settings::{ChannelMode, Choice as _},
};

/// Marks the file of a reference, and holds the version of its format.
const MARK: &str = "klangbild_reference";
const VERSION: u64 = 1;
/// As for layouts.
const MAX_NAME: usize = 40;
/// Files that are looked at in the folder.
const MAX_FILES: usize = 1000;

/// Which reference a panel uses. The name is only for the time when there is no such reference, so it
/// does not make a difference.
#[derive(Clone, Debug, Eq, Serialize, Deserialize)]
pub struct Reference {
    pub id: String,
    /// Empty for one that never got a name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

impl PartialEq for Reference {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

/// What a file holds. Powers have single precision, which is far finer than any level on screen and
/// is written so that it reads back the same.
#[derive(Serialize, Deserialize)]
struct Stored {
    klangbild_reference: u64,
    name: String,
    method: u32,
    channel: ChannelMode,
    sample_rate: u32,
    window: usize,
    hop: usize,
    frames: u64,
    rows: u32,
    active_rows: u32,
    /// Whether the user ended it before all was measured.
    stopped: bool,
    /// Linear power per band, or nothing where the rate leaves none.
    mean: Vec<Option<f32>>,
    max: Vec<Option<f32>>,
}

fn to_text(name: &str, profile: &Profile) -> String {
    let powers = |of: &[f64; PROFILE_BANDS]| {
        let is_known = |band: &usize| !band_bins(profile.sample_rate, *band).is_empty();
        (0..PROFILE_BANDS)
            .map(|band| Some(band).filter(is_known).map(|band| of[band] as f32))
            .collect()
    };
    let channel = ChannelMode::ALL.iter().copied();
    let stored = Stored {
        klangbild_reference: VERSION,
        name: name.to_owned(),
        method: profile.method,
        channel: channel
            .into_iter()
            .find(|it| it.projection() == profile.projection)
            .expect("every projection can be chosen"),
        sample_rate: profile.sample_rate,
        window: PROFILE_FFT_SIZE,
        hop: PROFILE_HOP,
        frames: profile.frames,
        rows: profile.rows,
        active_rows: profile.active_rows,
        stopped: profile.end == ProfileEnd::Stopped,
        mean: powers(&profile.mean),
        max: powers(&profile.max),
    };
    serde_json::to_string_pretty(&stored).expect("profiles serialize to JSON")
}

/// Reads what [`to_text`] writes. `None` is a file that has nothing to do with references.
fn from_bytes(bytes: &[u8]) -> Option<Result<(String, Profile), String>> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let version = value.get(MARK)?;
    Some(match version.as_u64() {
        Some(VERSION) => check(&value),
        Some(newer) if newer > VERSION => Err(format!(
            "it uses format {newer}, which this version cannot read"
        )),
        _ => Err("it names no format".to_owned()),
    })
}

fn check(value: &Value) -> Result<(String, Profile), String> {
    let method = value["method"].as_u64();
    if method != Some(u64::from(PROFILE_METHOD)) {
        return Err("it was measured with another method".to_owned());
    }
    let stored = Stored::deserialize(value).map_err(|error| error.to_string())?;
    let is_measured = (stored.window, stored.hop) == (PROFILE_FFT_SIZE, PROFILE_HOP)
        && (8_000..=768_000).contains(&stored.sample_rate)
        && (PROFILE_MIN_ROWS..=stored.rows).contains(&stored.active_rows)
        && stored.frames
            == PROFILE_FFT_SIZE as u64 + u64::from(stored.rows - 1) * PROFILE_HOP as u64;
    if !is_measured {
        return Err("its size, rate or coverage is impossible".to_owned());
    }
    if stored.name != clean(&stored.name) || stored.name.is_empty() {
        return Err("its name is not usable".to_owned());
    }
    let powers = |list: &[Option<f32>]| -> Option<[f64; PROFILE_BANDS]> {
        let list: &[Option<f32>; PROFILE_BANDS] = list.try_into().ok()?;
        let mut powers = [0.0; PROFILE_BANDS];
        for (band, power) in list.iter().enumerate() {
            let is_known = !band_bins(stored.sample_rate, band).is_empty();
            powers[band] = match power {
                Some(power) if is_known && power.is_finite() && *power >= 0.0 => f64::from(*power),
                None if !is_known => 0.0,
                _ => return None,
            };
        }
        Some(powers)
    };
    let (Some(mean), Some(max)) = (powers(&stored.mean), powers(&stored.max)) else {
        return Err("its levels do not fit its sample rate".to_owned());
    };
    if mean
        .iter()
        .zip(&max)
        .any(|(mean, max)| *mean > max * 1.00001)
    {
        return Err("a mean in it is above its maximum".to_owned());
    }
    let profile = Profile {
        method: stored.method,
        projection: stored.channel.projection(),
        sample_rate: stored.sample_rate,
        frames: stored.frames,
        rows: stored.rows,
        active_rows: stored.active_rows,
        end: if stored.stopped {
            ProfileEnd::Stopped
        } else {
            ProfileEnd::Complete
        },
        mean,
        max,
    };
    Ok((stored.name, profile))
}

/// A name as it can be used: in one line and not too long.
fn clean(name: &str) -> String {
    let name: String = name.chars().filter(|it| !it.is_control()).collect();
    let name: String = name.trim().chars().take(MAX_NAME).collect();
    name.trim_end().to_owned()
}

/// A name for a file that no other one has. It says nothing about what is in it.
fn new_id() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    let random = || {
        let state = std::hash::RandomState::new();
        state.build_hasher().finish()
    };
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let time = time.map_or(0, |time| time.as_nanos() as u64);
    format!("{:016x}", random() ^ time.rotate_left(32))
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    /// Empty until the user gives one.
    pub name: String,
    pub profile: Arc<Profile>,
    /// What its file holds, if it has one.
    file: Option<Arc<[u8]>>,
}

impl Entry {
    /// What to call it on screen.
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            "Unnamed".to_owned()
        } else {
            format!("\u{201c}{}\u{201d}", self.name)
        }
    }

    /// For the settings of a panel.
    pub fn reference(&self) -> Reference {
        Reference {
            id: self.id.clone(),
            name: self.name.clone(),
        }
    }

    pub fn is_saved(&self) -> bool {
        self.file.is_some()
    }

    /// Why it cannot have a name, and so cannot be kept.
    pub fn obstacle(&self) -> Option<&'static str> {
        (self.profile.end == ProfileEnd::Interrupted)
            .then_some("It was interrupted, so it can be looked at but not kept")
    }
}

/// A job that measures a new reference.
#[derive(Clone, Debug)]
pub struct Running {
    pub id: ProfileId,
    /// The panel that asked for it and gets the result.
    pub panel: PanelId,
    /// The name of the file, or none for live audio.
    pub file: Option<String>,
    /// Told by the engine, or `None` before it says anything.
    pub state: Option<Covered>,
}

/// How far a job is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Covered {
    pub seconds: f64,
    pub total: Option<f64>,
    /// Steps with signal.
    pub active_rows: u32,
    pub rows: u32,
}

/// What is to be done with files, away from the interface.
pub enum Work {
    Save { id: String, name: String },
    Delete { id: String },
}

/// What came of it.
pub struct Outcome {
    work: Work,
    result: Result<Option<Arc<[u8]>>, String>,
}

type Job = Box<dyn FnOnce() -> Outcome + Send>;

#[derive(Default)]
pub struct References {
    folder: PathBuf,
    /// By name, then the captures without one, newest first.
    entries: Vec<Entry>,
    pub running: Option<Running>,
    newest: ProfileId,
    /// The last job, if it failed: for which panel and why.
    pub failed: Option<(PanelId, String)>,
    /// A result that its panel does not have yet.
    finished: Option<(PanelId, String)>,
}

impl References {
    /// The folder belongs to the settings file, so that another file has other references.
    pub fn folder(settings: &Path) -> PathBuf {
        settings.with_file_name("references")
    }

    /// Reads all of a folder. Also returns what to tell the user about it.
    pub fn load(settings: &Path) -> (Self, Option<String>) {
        let folder = Self::folder(settings);
        let mut problems = Vec::new();
        let mut entries = Vec::new();
        match std::fs::read_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => problems.push(format!("the folder {}: {error}", folder.display())),
            Ok(files) => {
                let paths = files.filter_map(Result::ok).map(|file| file.path());
                let mut paths: Vec<_> = paths
                    .filter(|path| path.extension().is_some_and(|it| it == "json"))
                    .collect();
                paths.sort();
                for path in paths.iter().take(MAX_FILES) {
                    let Some(id) = path.file_stem().and_then(|it| it.to_str()) else {
                        continue;
                    };
                    let found = read(path).map_err(|error| error.to_string());
                    let name = path.file_name().unwrap_or_default().display();
                    match found.map(|bytes| (from_bytes(&bytes), bytes)) {
                        Ok((Some(Ok((label, profile))), bytes)) => entries.push(Entry {
                            id: id.to_owned(),
                            name: label,
                            profile: Arc::new(profile),
                            file: Some(bytes.into()),
                        }),
                        Ok((None, _)) => {}
                        Ok((Some(Err(why)), _)) | Err(why) => {
                            problems.push(format!("{name}: {why}"));
                        }
                    }
                }
            }
        }
        let more = problems.len().saturating_sub(3);
        problems.truncate(3);
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        let problem = (!problems.is_empty()).then(|| {
            format!(
                "References could not be read: {}{more}. These files stay as they are.",
                problems.join("; ")
            )
        });
        let mut all = Self {
            folder,
            entries,
            ..Self::default()
        };
        all.sort();
        (all, problem)
    }

    fn sort(&mut self) {
        let key = |entry: &Entry| (entry.name.is_empty(), entry.name.to_lowercase());
        self.entries.sort_by_key(key);
    }

    pub fn all(&self) -> &[Entry] {
        &self.entries
    }

    /// By ID, of those with a file.
    pub fn names(&self) -> HashMap<String, String> {
        let saved = self.entries.iter().filter(|it| it.is_saved());
        saved.map(|it| (it.id.clone(), it.name.clone())).collect()
    }

    pub fn find(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Captures that would be lost if the app ended now.
    pub fn unnamed(&self) -> impl Iterator<Item = &Entry> {
        let mut entries = self.entries.iter();
        std::iter::from_fn(move || {
            entries.find(|entry| entry.file.is_none() && entry.obstacle().is_none())
        })
    }

    /// Forgets a capture without a file.
    pub fn discard(&mut self, id: &str) {
        self.entries.retain(|it| it.id != id || it.is_saved());
    }

    /// Notes a new job in place of the one before it.
    pub fn start(&mut self, panel: PanelId, file: Option<&Path>) -> ProfileId {
        self.newest.0 += 1;
        self.failed = None;
        let name = |path: &Path| {
            let name = path.file_name().unwrap_or(path.as_os_str());
            name.display().to_string()
        };
        self.running = Some(Running {
            id: self.newest,
            panel,
            file: file.map(name),
            state: None,
        });
        self.newest
    }

    /// Why a job cannot be stopped with a result yet.
    pub fn keep_obstacle(&self) -> Option<&'static str> {
        let rows = self.running.as_ref()?.state.map_or(0, |it| it.active_rows);
        (rows < PROFILE_MIN_ROWS).then_some("It needs about a second of signal first")
    }

    pub fn cancel(&mut self) {
        self.running = None;
    }

    /// Gives up on a job whose engine is gone.
    pub fn interrupt(&mut self) {
        if let Some(running) = self.running.take() {
            self.failed = Some((running.panel, "the source has ended".to_owned()));
        }
    }

    /// Takes what an engine says about a job. Returns whether anything visible changed.
    pub fn apply(&mut self, id: ProfileId, state: ProfileState) -> bool {
        // Anything else belongs to one that was cancelled or replaced.
        let Some(running) = self.running.as_mut().filter(|it| it.id == id) else {
            return false;
        };
        let panel = running.panel;
        match state {
            ProfileState::Running {
                frames,
                sample_rate,
                total,
                rows,
                active_rows,
            } => {
                let seconds = |frames: u64| frames as f64 / f64::from(sample_rate.max(1));
                running.state = Some(Covered {
                    seconds: seconds(frames),
                    total: total.map(seconds),
                    active_rows,
                    rows,
                });
            }
            ProfileState::Done(profile) => {
                self.running = None;
                let entry = Entry {
                    id: new_id(),
                    name: String::new(),
                    profile: profile.into(),
                    file: None,
                };
                self.finished = Some((panel, entry.id.clone()));
                self.entries.push(entry);
            }
            ProfileState::Failed(why) => {
                self.running = None;
                self.failed = Some((panel, why));
            }
        }
        true
    }

    /// The panel that is to show a new capture, and its ID.
    pub fn take_finished(&mut self) -> Option<(PanelId, String)> {
        self.finished.take()
    }

    fn free_name(&self, wanted: &str, own: &str) -> Option<String> {
        let wanted = clean(wanted);
        if wanted.is_empty() {
            return None;
        }
        let taken = |name: &str| {
            self.entries
                .iter()
                .any(|it| it.id != own && it.name == name)
        };
        let numbered = (2..).map(|number| format!("{wanted} {number}"));
        std::iter::once(wanted.clone())
            .chain(numbered)
            .find(|name| !taken(name))
    }

    fn path(&self, id: &str) -> PathBuf {
        self.folder.join(format!("{id}.json"))
    }

    /// Writes a reference with this name, for the first time or again. Returns its file and what has
    /// to be done somewhere else.
    pub fn name(&self, id: &str, name: &str) -> Result<(PathBuf, Job), &'static str> {
        let entry = self.find(id).ok_or("This reference is gone")?;
        if let Some(why) = entry.obstacle() {
            return Err(why);
        }
        let name = self
            .free_name(name, id)
            .ok_or("A name needs some letters")?;
        let path = self.path(id);
        let (text, old) = (
            to_text(&name, &entry.profile),
            to_text(&entry.name, &entry.profile),
        );
        let known = entry.file.clone();
        let work = Work::Save {
            id: id.to_owned(),
            name,
        };
        let file = path.clone();
        let job = move || {
            let written = match &known {
                // It would lose what somebody else has added to it.
                Some(known) if !keeps(&old, known) => Err(io::Error::other(
                    "the file holds something that Klangbild has not written",
                )),
                known => put(&file, &text, known.as_deref()),
            };
            Outcome {
                work,
                result: written
                    .map(|()| Some(text.into_bytes().into()))
                    .map_err(|error| error.to_string()),
            }
        };
        Ok((path, Box::new(job)))
    }

    /// Deletes a reference with its file.
    pub fn delete(&self, id: &str) -> Option<(PathBuf, Job)> {
        let known = self.find(id)?.file.clone()?;
        let path = self.path(id);
        let work = Work::Delete { id: id.to_owned() };
        let file = path.clone();
        let job = move || Outcome {
            work,
            result: take_away(&file, &known)
                .map(|()| None)
                .map_err(|error| error.to_string()),
        };
        Some((path, Box::new(job)))
    }

    /// Takes over what became of the files. Returns what to say, or what did not work and why.
    pub fn settle(&mut self, outcome: Outcome) -> Result<String, String> {
        match outcome.work {
            Work::Save { id, name } => {
                let bytes = outcome
                    .result
                    .map_err(|error| format!("was not saved: {error}"))?;
                let Some(entry) = self.entries.iter_mut().find(|it| it.id == id) else {
                    return Ok("Reference saved".to_owned());
                };
                let was_saved = entry.is_saved();
                (entry.name, entry.file) = (name, bytes);
                let label = entry.label();
                self.sort();
                Ok(if was_saved {
                    format!("Renamed to {label}")
                } else {
                    format!("Reference kept as {label}")
                })
            }
            Work::Delete { id } => {
                outcome
                    .result
                    .map_err(|error| format!("was not deleted: {error}"))?;
                let label = self.find(&id).map_or(String::new(), Entry::label);
                self.entries.retain(|it| it.id != id);
                Ok(format!("Deleted {label}"))
            }
        }
    }
}

/// Whether two profiles can be compared, or why not. `shown` is what a panel shows of its input.
pub fn unequal(profile: &Profile, shown: Projection) -> Option<String> {
    let name = |projection: Projection| {
        let mut all = ChannelMode::ALL.iter().copied();
        let mode = all.find(|it| it.projection() == projection);
        mode.map_or("another channel", ChannelMode::label)
    };
    if profile.method != PROFILE_METHOD {
        return Some("The reference was measured with another method".to_owned());
    }
    (profile.projection != shown).then(|| {
        format!(
            "The reference is of {}, but this shows {}",
            name(profile.projection),
            name(shown)
        )
    })
}
