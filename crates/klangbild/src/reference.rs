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
use unicode_segmentation::UnicodeSegmentation as _;

use crate::{
    document::{keeps, put, read, take_away},
    layout::Owner,
    settings::{ChannelMode, Choice as _},
    widgets::number,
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
    /// Whether the file that it was measured from did not say how long it should be.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    open_end: bool,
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
        open_end: profile.end == ProfileEnd::OpenEnd,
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
        end: match (stored.stopped, stored.open_end) {
            (true, _) => ProfileEnd::Stopped,
            (_, true) => ProfileEnd::OpenEnd,
            _ => ProfileEnd::Complete,
        },
        mean,
        max,
    };
    Ok((stored.name, profile))
}

/// A name as it can be used: in one line and not too long.
fn clean(name: &str) -> String {
    let name: String = name.chars().filter(|it| !it.is_control()).collect();
    shorten(name.trim(), MAX_NAME).to_owned()
}

/// The beginning of a name with so many characters at most, none of which is cut in two if it has
/// several parts.
fn shorten(name: &str, most: usize) -> &str {
    if name.chars().count() <= most {
        return name;
    }
    let mut left = most;
    let whole = name.graphemes(true).take_while(|it| {
        let count = it.chars().count();
        let fits = count <= left;
        left = left.saturating_sub(count);
        fits
    });
    let mut end = whole.map(str::len).sum();
    if end == 0 {
        // One that is longer than all of the name.
        end = name.chars().take(most).map(char::len_utf8).sum();
    }
    name[..end].trim_end()
}

/// Whether the text of a file says what it is meant to.
fn reads_back(text: &str, name: &str) -> bool {
    matches!(from_bytes(text.as_bytes()), Some(Ok((read, _))) if read == name)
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

    /// Which one it is, beside its name.
    pub fn about(&self) -> String {
        format!("{}, {}", channel(&self.profile), seconds(&self.profile))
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
    pub owner: Owner,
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

impl Outcome {
    pub fn is_deletion(&self) -> bool {
        matches!(self.work, Work::Delete { .. })
    }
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
    pub failed: Option<(Owner, String)>,
    /// The names of those that were deleted, because panels and layouts may still ask for them.
    gone: HashMap<String, String>,
    /// Results waiting for the current edit to finish, in arrival order.
    finished: std::collections::VecDeque<(Owner, Result<String, String>)>,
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
                // Those with an ID like ours come first, whatever else is there.
                let is_other = |path: &PathBuf| {
                    let id = path
                        .file_stem()
                        .and_then(|it| it.to_str())
                        .unwrap_or_default();
                    id.len() != 16 || id.bytes().any(|it| !it.is_ascii_hexdigit())
                };
                paths.sort_by_cached_key(|path| (is_other(path), path.clone()));
                if let more @ 1.. = paths.len().saturating_sub(MAX_FILES) {
                    problems.push(format!("{more} more files, which are too many"));
                }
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

    /// What one that is not here was called at last, or nothing if that is not known.
    pub fn last_name<'a>(&'a self, reference: &'a Reference) -> &'a str {
        self.gone.get(&reference.id).unwrap_or(&reference.name)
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
    pub fn start(&mut self, owner: Owner, file: Option<&Path>) -> ProfileId {
        self.newest.0 += 1;
        self.failed = None;
        let name = |path: &Path| {
            let name = path.file_name().unwrap_or(path.as_os_str());
            name.display().to_string()
        };
        self.running = Some(Running {
            id: self.newest,
            owner,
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
            self.fail(running.owner, "the source has ended".to_owned());
        }
    }

    /// Takes what an engine says about a job. Returns whether anything visible changed.
    pub fn apply(&mut self, id: ProfileId, state: ProfileState) -> bool {
        // Anything else belongs to one that was cancelled or replaced.
        let Some(running) = self.running.as_mut().filter(|it| it.id == id) else {
            return false;
        };
        let owner = running.owner;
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
                self.finished.push_back((owner, Ok(entry.id.clone())));
                self.entries.push(entry);
            }
            ProfileState::Failed(why) => {
                self.running = None;
                self.fail(owner, why);
            }
        }
        true
    }

    fn fail(&mut self, owner: Owner, why: String) {
        self.finished.push_back((owner, Err(why.clone())));
        self.failed = Some((owner, why));
    }

    /// The panel that is to show a new capture, and its ID or why there is none.
    pub fn take_finished(&mut self) -> Option<(Owner, Result<String, String>)> {
        self.finished.pop_front()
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
        // The number has to fit in as well.
        let numbered = (2..).map(|number| {
            let number = format!(" {number}");
            shorten(&wanted, MAX_NAME - number.len()).to_owned() + &number
        });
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
        if !reads_back(&text, &name) {
            return Err("This name cannot be used for a reference");
        }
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
                if let Some(at) = self.entries.iter().position(|it| it.id == id) {
                    self.gone.insert(id, self.entries.remove(at).name);
                }
                Ok(format!("Deleted {label}"))
            }
        }
    }
}

pub fn channel(profile: &Profile) -> &'static str {
    let mut all = ChannelMode::ALL.iter().copied();
    let mode = all.find(|it| it.projection() == profile.projection);
    mode.map_or("", ChannelMode::label)
}

pub fn seconds(profile: &Profile) -> String {
    let seconds = profile.frames as f32 / profile.sample_rate as f32;
    if seconds < 90.0 {
        format!("{} s", number(seconds, usize::from(seconds < 9.95)))
    } else {
        format!("{} min", number(seconds / 60.0, 1))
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

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use super::*;
    use crate::{
        action::Action,
        app::tests::Bench,
        command::Command,
        layout::{PanelId, View},
        panels::compare::tests::{measured, profile},
    };

    const F: u32 = 48_000;

    fn level(band: usize) -> f64 {
        -17.3 - 0.83 * band as f64
    }

    #[test]
    fn a_file_keeps_everything_that_is_compared_and_nothing_else() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            for mode in ChannelMode::ALL {
                let profile = profile(rate, mode.projection(), level);
                let text = to_text("My mix \u{e4}", &profile);
                let (name, back) = from_bytes(text.as_bytes()).unwrap().unwrap();
                assert_eq!(name, "My mix \u{e4}");
                for (a, b) in [(back.mean, profile.mean), (back.max, profile.max)] {
                    for (a, b) in a.iter().zip(b) {
                        assert!((a - b).abs() <= b * 1e-7, "{a} {b}");
                    }
                }
                // Written again it is the same, so a file can be recognised.
                assert_eq!(to_text(&name, &back), text);
                let same = Profile {
                    mean: profile.mean,
                    max: profile.max,
                    ..back
                };
                assert_eq!(same, profile);
                let keys: Vec<_> = serde_json::from_str::<Value>(&text)
                    .unwrap()
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect();
                let mut expected = [
                    MARK,
                    "name",
                    "method",
                    "channel",
                    "sample_rate",
                    "window",
                    "hop",
                    "frames",
                    "rows",
                    "active_rows",
                    "stopped",
                    "mean",
                    "max",
                ];
                expected.sort_unstable();
                let mut keys: Vec<_> = keys.iter().map(String::as_str).collect();
                keys.sort_unstable();
                assert_eq!(keys, expected);
            }
        }
    }

    #[test]
    fn a_file_that_makes_no_sense_is_refused_with_a_reason() {
        let text = to_text("Mix", &profile(192_000, Projection::Stereo, level));
        let usual: Value = serde_json::from_str(&text).unwrap();
        assert!(from_bytes(text.as_bytes()).unwrap().is_ok());
        for (path, value, why) in [
            ("/klangbild_reference", serde_json::json!(2), "format 2"),
            ("/klangbild_reference", serde_json::json!("1"), "no format"),
            ("/method", serde_json::json!(2), "another method"),
            (
                "/method",
                serde_json::json!(4_294_967_297u64),
                "another method",
            ),
            ("/name", serde_json::json!(""), "name"),
            ("/name", serde_json::json!("a\nb"), "name"),
            ("/name", serde_json::json!("x".repeat(41)), "name"),
            ("/channel", serde_json::json!("middle"), "middle"),
            ("/window", serde_json::json!(4096), "impossible"),
            ("/sample_rate", serde_json::json!(0), "impossible"),
            ("/sample_rate", serde_json::json!(44_100), "levels"),
            ("/active_rows", serde_json::json!(19), "impossible"),
            ("/active_rows", serde_json::json!(701), "impossible"),
            ("/rows", serde_json::json!(0), "impossible"),
            ("/frames", serde_json::json!(5), "impossible"),
            ("/mean/7", serde_json::json!(null), "levels"),
            ("/mean/0", serde_json::json!(0.1), "levels"),
            ("/mean/7", serde_json::json!(-0.1), "levels"),
            ("/mean/7", serde_json::json!(1e300), "levels"),
            ("/mean/7", serde_json::json!(0.9), "above its maximum"),
            ("/max", serde_json::json!([]), "levels"),
        ] {
            let mut broken = usual.clone();
            *broken.pointer_mut(path).unwrap() = value.clone();
            let found = from_bytes(broken.to_string().as_bytes()).unwrap();
            let error = found.expect_err(&format!("{path} {value}"));
            assert!(error.contains(why), "{path} {value}: {error}");
        }
        for other in ["", "no json", "[]", "{\"version\": 2}", "null"] {
            assert!(from_bytes(other.as_bytes()).is_none(), "{other}");
        }
    }

    /// The references that are in files.
    fn files(bench: &Bench) -> Vec<PathBuf> {
        let folder = References::folder(&bench.file());
        let files = fs::read_dir(folder).into_iter().flatten();
        let files = files.map(|it| it.unwrap().path());
        files
            .filter(|it| it.extension().is_some_and(|it| it == "json"))
            .collect()
    }

    fn work(bench: &mut Bench, command: Command) {
        bench.run(command);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !bench.app.is_at_rest() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
            bench.settle();
        }
        bench.settle();
    }

    fn save(bench: &Bench) {
        bench.app.saver.flush();
        let is_done = || bench.app.saver.is_settled();
        assert!(crate::live::wait_until(
            std::time::Duration::from_secs(5),
            is_done
        ));
    }

    fn name_it(bench: &mut Bench, name: &str) {
        bench
            .app
            .commands
            .push(Command::Action(Action::NameReference));
        bench.frame();
        // As Enter does.
        bench.app.overlay = None;
        work(bench, Command::NameReference(name.to_owned()));
    }

    fn chosen(bench: &Bench, panel: PanelId) -> Option<Reference> {
        let mut panels = bench.app.workspace.panels();
        match &panels.find(|it| it.id == panel)?.view {
            View::Spectrum(view) => view.reference.clone(),
            _ => None,
        }
    }

    fn with_capture(name: &str) -> (Bench, PanelId) {
        let mut bench = Bench::new(name);
        let spectrum = serde_json::json!({ "tabs": [{ "kind": "spectrum" }], "active": 0 });
        let window = serde_json::json!({ "number": 1, "root": spectrum });
        bench.arrange(serde_json::json!({ "windows": [window] }));
        let id = bench.app.workspace.panels().next().unwrap().id;
        measured(&mut bench, id, profile(F, Projection::Stereo, level));
        (bench, id)
    }

    #[test]
    fn a_capture_is_only_kept_with_a_name_and_until_it_is_deleted() {
        let (mut bench, panel) = with_capture("reference-life");
        let id = chosen(&bench, panel).unwrap().id;
        assert!(files(&bench).is_empty());
        // Leaving would lose it, so that is said once.
        assert!(!bench.quits());
        assert!(
            bench.notice().contains("A reference has no name yet"),
            "{}",
            bench.notice()
        );
        assert!(bench.quits());
        bench.app.question = None;

        name_it(&mut bench, "  Loud\u{7}  mix ");
        let [file] = &files(&bench)[..] else {
            panic!("one file");
        };
        assert_eq!(file.file_stem().unwrap(), &*id);
        assert_eq!(chosen(&bench, panel).unwrap().name, "Loud  mix");
        assert!(bench.quits(), "{}", bench.notice());
        let text = fs::read_to_string(file).unwrap();
        assert!(!text.contains(bench.folder.to_str().unwrap()));
        // Its levels are nowhere else.
        save(&bench);
        let settings = fs::read_to_string(bench.file()).unwrap();
        assert!(
            settings.contains(&id) && settings.contains("Loud  mix"),
            "{settings}"
        );
        assert!(!settings.contains("mean\": [") && settings.len() < 20_000);

        name_it(&mut bench, "Quiet mix");
        assert_eq!(files(&bench).len(), 1);
        let (again, problem) = References::load(&bench.file());
        assert_eq!(problem, None);
        let [entry] = again.all() else {
            panic!("one entry");
        };
        assert_eq!((&*entry.id, &*entry.name), (&*id, "Quiet mix"));
        assert_eq!(chosen(&bench, panel).unwrap().name, "Quiet mix");
        save(&bench);
        assert!(
            fs::read_to_string(bench.file())
                .unwrap()
                .contains("Quiet mix")
        );

        // A second one with the same name gets a number.
        measured(&mut bench, panel, profile(F, Projection::Stereo, |_| -30.0));
        name_it(&mut bench, "Quiet mix");
        assert_eq!(chosen(&bench, panel).unwrap().name, "Quiet mix 2");
        assert_eq!(files(&bench).len(), 2);

        work(&mut bench, Command::DeleteReference(id));
        assert_eq!(files(&bench).len(), 1);
        assert_eq!(bench.feed_lock().live.references.all().len(), 1);
        let left = fs::read_dir(References::folder(&bench.file())).unwrap();
        let left: Vec<_> = left.map(|it| it.unwrap().file_name()).collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }

    #[test]
    fn a_file_that_is_not_as_it_was_written_stays() {
        type Change = fn(&Path, &Path);
        let changes: [(&str, Change); 5] = [
            ("edited", |file, _| {
                let text = fs::read_to_string(file).unwrap();
                fs::write(file, text.replace("Mix", "Mine")).unwrap();
            }),
            ("another", |file, _| {
                fs::write(file, "something else").unwrap()
            }),
            ("link", |file, folder| {
                let target = folder.join("target.txt");
                fs::rename(file, &target).unwrap();
                symlink(&target, file).unwrap();
            }),
            ("folder", |file, _| {
                fs::remove_file(file).unwrap();
                fs::create_dir(file).unwrap();
            }),
            ("gone", |file, _| fs::remove_file(file).unwrap()),
        ];
        for (what, change) in changes {
            for delete in [false, true] {
                let (mut bench, panel) = with_capture(&format!("reference-{what}-{delete}"));
                name_it(&mut bench, "Mix");
                let id = chosen(&bench, panel).unwrap().id;
                let [file] = &files(&bench)[..] else {
                    panic!("one file");
                };
                change(file, &bench.folder);
                let state = |file: &Path| {
                    let kind = fs::symlink_metadata(file).ok().map(|it| it.file_type());
                    (kind, fs::read(file).ok())
                };
                let before = state(file);
                bench.app.notice = None;
                if delete {
                    work(&mut bench, Command::DeleteReference(id));
                } else {
                    name_it(&mut bench, "New");
                }
                assert_eq!(state(file), before, "{what} {delete}");
                let expected = if delete {
                    "was not deleted"
                } else {
                    "was not saved"
                };
                assert!(
                    bench.notice().contains(expected),
                    "{what}: {}",
                    bench.notice()
                );
                // It is still there to be compared with, under its old name.
                let references = bench.feed_lock().live.references.all().to_vec();
                assert_eq!(references[0].name, "Mix", "{what} {delete}");
                assert_eq!(chosen(&bench, panel).unwrap().name, "Mix");
            }
        }
    }

    #[test]
    fn a_folder_with_other_files_is_read_as_far_as_possible() {
        let bench = Bench::new("reference-folder");
        let folder = References::folder(&bench.file());
        fs::create_dir_all(&folder).unwrap();
        let text = |name: &str| to_text(name, &profile(F, Projection::Mid, level));
        fs::write(folder.join("b.json"), text("beta")).unwrap();
        fs::write(folder.join("a.json"), text("Alpha")).unwrap();
        fs::write(
            folder.join("bad.json"),
            text("Bad").replace("\"rows\": 700", "\"rows\": 1"),
        )
        .unwrap();
        fs::write(folder.join("other.json"), "{}").unwrap();
        fs::write(folder.join("notes.txt"), "mine").unwrap();
        fs::write(folder.join("half.json.tmp"), "").unwrap();
        fs::create_dir(folder.join("folder.json")).unwrap();
        let before = fs::read_dir(&folder).unwrap().count();
        let (references, problem) = References::load(&bench.file());
        let names: Vec<_> = references.all().iter().map(|it| it.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "beta"]);
        let problem = problem.unwrap();
        assert!(
            problem.contains("bad.json") && problem.contains("folder.json"),
            "{problem}"
        );
        assert!(!problem.contains("other.json"), "{problem}");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), before);
    }

    #[test]
    fn an_interrupted_capture_can_be_seen_but_not_kept() {
        let (mut bench, panel) = with_capture("reference-interrupted");
        let first = chosen(&bench, panel).unwrap().id;
        work(&mut bench, Command::DeleteReference(first));
        let partial = Profile {
            end: ProfileEnd::Interrupted,
            ..profile(F, Projection::Stereo, level)
        };
        measured(&mut bench, panel, partial);
        assert!(bench.notice().contains("interrupted"), "{}", bench.notice());
        name_it(&mut bench, "Anyway");
        assert!(files(&bench).is_empty());
        assert!(bench.notice().contains("not kept"), "{}", bench.notice());
        assert!(bench.quits(), "{}", bench.notice());
    }

    #[test]
    fn an_exported_layout_names_its_reference_and_old_settings_still_load() {
        let (mut bench, panel) = with_capture("reference-export");
        name_it(&mut bench, "Mix");
        let layout = serde_json::to_value(bench.app.workspace.capture()).unwrap();
        let settings = &layout["windows"][0]["root"]["tabs"][0]["settings"];
        let id = chosen(&bench, panel).unwrap().id;
        let expected = serde_json::json!({
            "compare": true, "reference": { "id": id, "name": "Mix" }
        });
        assert_eq!(settings, &expected);
        // Elsewhere it is missing, and that is all.
        let mut other = Bench::new("reference-import");
        other.arrange(layout);
        let reference = other.app.workspace.panels().next().unwrap().id;
        assert_eq!(chosen(&other, reference).unwrap().name, "Mix");
        assert!(other.feed_lock().live.references.find(&id).is_none());

        let mut issues = Vec::new();
        for (broken, count) in [
            (serde_json::json!({ "mean": true }), 0),
            (serde_json::json!({ "compare": true, "offset_db": 25.0 }), 1),
            (
                serde_json::json!({ "compare": true, "difference_db": 7.0 }),
                1,
            ),
            (serde_json::json!({ "compare": true, "reference": 5 }), 1),
        ] {
            issues.clear();
            let view: crate::settings::Graph = crate::lenient::read(&broken, &mut issues);
            assert_eq!(issues.len(), count, "{broken} {issues:?}");
            assert_eq!((view.offset_db, view.difference_db), (0.0, 12.0));
            assert_eq!(view.compare, broken["compare"] == true);
        }
    }

    /// Another reference in the same place, without a file of its own.
    fn entry(name: &str) -> Entry {
        Entry {
            id: new_id(),
            name: name.to_owned(),
            profile: Arc::new(profile(F, Projection::Stereo, level)),
            file: None,
        }
    }

    /// Whether a name can be read back from a file.
    fn is_readable(name: &str) -> bool {
        let text = to_text(name, &profile(F, Projection::Stereo, level));
        matches!(from_bytes(text.as_bytes()), Some(Ok((back, _))) if back == name)
    }

    #[test]
    fn every_name_that_is_given_can_be_read_back() {
        let stems = [
            "x",
            "\u{65b0}",
            "e\u{301}",
            "\u{1f469}\u{200d}\u{1f3a4}",
            "a ",
            " \u{3000}b",
            "\u{200b}",
            "\t\u{7}c",
            "7 ",
            "mix 2 ",
        ];
        for stem in stems {
            for length in [1, 2, 13, 19, 20, 36, 37, 38, 39, 40, 41, 42, 60, 1000] {
                let wanted = stem.repeat(length);
                let mut references = References::default();
                for count in 0..12 {
                    let Some(name) = references.free_name(&wanted, "") else {
                        assert!(wanted.trim().is_empty() || count == 0, "{wanted:?}");
                        break;
                    };
                    assert!(is_readable(&name), "{wanted:?} {name:?}");
                    assert!(
                        references.all().iter().all(|it| it.name != name),
                        "{name:?}"
                    );
                    references.entries.push(entry(&name));
                }
            }
        }
    }

    #[test]
    fn a_thousand_equal_names_stay_apart() {
        for wanted in [
            "\u{65b0}".repeat(45),
            "e\u{301}".repeat(20),
            "Mix".to_owned(),
        ] {
            let mut references = References::default();
            let mut names = std::collections::HashSet::new();
            for count in 1..=1000 {
                let name = references.free_name(&wanted, "").unwrap();
                if count > 1 {
                    assert!(name.ends_with(&format!(" {count}")), "{name}");
                }
                assert!(is_readable(&name), "{name:?}");
                assert!(names.insert(name.clone()), "{name:?}");
                references.entries.push(Entry {
                    profile: references.entries.first().map_or_else(
                        || Arc::new(profile(F, Projection::Stereo, level)),
                        |it| Arc::clone(&it.profile),
                    ),
                    ..Entry {
                        id: count.to_string(),
                        name,
                        profile: Arc::new(profile(F, Projection::Stereo, level)),
                        file: None,
                    }
                });
            }
        }
    }

    #[test]
    fn long_equal_names_are_all_there_after_a_restart() {
        for (letter, length) in [("\u{65b0}", 39), ("\u{65b0}", 42), ("e\u{301}", 20)] {
            let (mut bench, panel) = with_capture("reference-long-names");
            let wanted = letter.repeat(length);
            for count in 1..=11 {
                name_it(&mut bench, &wanted);
                let name = chosen(&bench, panel).unwrap().name;
                let (again, problem) = References::load(&bench.file());
                assert_eq!((again.all().len(), problem), (count, None), "{name}");
                assert!(again.all().iter().any(|it| it.name == name), "{name}");
                measured(&mut bench, panel, profile(F, Projection::Stereo, level));
            }
            // Giving one its own name again changes nothing.
            let (again, _) = References::load(&bench.file());
            for own in again.all() {
                assert_eq!(
                    again.free_name(&own.name, &own.id).as_deref(),
                    Some(&*own.name)
                );
            }
        }
    }

    #[test]
    fn a_failure_to_save_goes_away_once_it_is_saved() {
        for delete in [false, true] {
            let (mut bench, panel) = with_capture(&format!("reference-retry-{delete}"));
            if delete {
                name_it(&mut bench, "Mix");
            }
            let id = chosen(&bench, panel).unwrap().id;
            // Nothing can be written there.
            let folder = References::folder(&bench.file());
            let aside = folder.with_extension("aside");
            let was_there = folder.exists();
            if was_there {
                fs::rename(&folder, &aside).unwrap();
            }
            fs::write(&folder, "in the way").unwrap();
            name_it(&mut bench, "New");
            assert!(
                bench.notice().contains("was not saved"),
                "{}",
                bench.notice()
            );
            fs::remove_file(&folder).unwrap();
            if was_there {
                fs::rename(&aside, &folder).unwrap();
            }
            if delete {
                work(&mut bench, Command::DeleteReference(id));
            } else {
                name_it(&mut bench, "New");
                assert_eq!(files(&bench).len(), 1);
            }
            assert!(
                !bench.notice().contains("was not saved"),
                "{}",
                bench.notice()
            );
        }
    }

    #[test]
    fn a_file_without_a_length_is_told_and_remembered() {
        let mut bench = Bench::new("reference-open-end");
        let spectrum = serde_json::json!({ "tabs": [{ "kind": "spectrum" }], "active": 0 });
        let window = serde_json::json!({ "number": 1, "root": spectrum });
        bench.arrange(serde_json::json!({ "windows": [window] }));
        let panel = bench.app.workspace.panels().next().unwrap().id;
        for end in [
            ProfileEnd::OpenEnd,
            ProfileEnd::Complete,
            ProfileEnd::Stopped,
        ] {
            let profile = Profile {
                end,
                ..profile(F, Projection::Stereo, level)
            };
            measured(&mut bench, panel, profile);
            let says = |text: &str| text.contains("does not say how long it should be");
            assert_eq!(
                says(&bench.notice()),
                end == ProfileEnd::OpenEnd,
                "{}",
                bench.notice()
            );
            name_it(&mut bench, "Mix");
            let id = chosen(&bench, panel).unwrap().id;
            let (again, problem) = References::load(&bench.file());
            assert_eq!(problem, None);
            assert_eq!(again.find(&id).unwrap().profile.end, end);
            let text = fs::read_to_string(again.path(&id)).unwrap();
            assert_eq!(text.contains("open_end"), end == ProfileEnd::OpenEnd);
        }
    }

    #[test]
    fn other_files_in_the_folder_never_hide_a_reference() {
        let (mut bench, panel) = with_capture("reference-crowd");
        name_it(&mut bench, "Mix");
        let id = chosen(&bench, panel).unwrap().id;
        let folder = References::folder(&bench.file());
        for number in 0..MAX_FILES {
            fs::write(folder.join(format!("-{number}.json")), "{}").unwrap();
        }
        let (again, problem) = References::load(&bench.file());
        assert!(again.find(&id).is_some());
        // Whatever nobody has looked at is told.
        assert!(problem.unwrap().contains("1 more file"));
    }

    #[test]
    fn a_short_reference_has_a_length() {
        let mut short = profile(192_000, Projection::Stereo, level);
        (short.rows, short.active_rows, short.frames) = (20, 20, 47_104);
        assert_eq!(seconds(&short), "0.2 s");
        assert_eq!(seconds(&profile(F, Projection::Stereo, level)), "30 s");
    }
}
