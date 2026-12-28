//! The saved state: settings and named layouts, with undo and a versioned file format.

use std::{
    ffi::{OsStr, OsString},
    fmt,
    fs::{self, File, TryLockError},
    io::{self, Read as _, Write as _},
    os::{
        fd::AsRawFd as _,
        unix::{
            ffi::OsStrExt as _,
            fs::{MetadataExt as _, OpenOptionsExt as _},
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    layout::{BUILTIN, LATER, Layout, LayoutId, NESTED_TOO_DEEPLY, Owner, Panel, builtin},
    lenient,
    live::Viewpoint,
    settings::Settings,
    workspace::Refused,
};

pub const VERSION: u64 = 2;
const UNDO_STEPS: usize = 100;
const MAX_NAME: usize = 40;
/// Largest settings or layout file that is read, in bytes. Real ones have a few kilobytes.
const MAX_FILE: u64 = 4 << 20;
const TOO_LARGE: Refused = "All layouts together would exceed 4 MB. Delete some of them first";
/// Changes within this time are written together.
const SAVE_DELAY: Duration = Duration::from_millis(400);

/// A named layout. Changes collect in `draft` until they are saved or reset, so switching away
/// never loses them.
#[derive(Clone, Debug)]
pub struct NamedLayout {
    /// Stays the same under another name, and also over undo.
    pub id: LayoutId,
    pub name: String,
    pub builtin: bool,
    /// For a built-in one, what it was built as. It is made once, so that its panels stay the same ones
    /// while another layout is shown.
    saved: Layout,
    draft: Option<Layout>,
}

impl PartialEq for NamedLayout {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            id: _,
            name,
            builtin,
            saved,
            draft,
        } = self;
        (name, builtin) == (&other.name, &other.builtin)
            && (saved, draft) == (&other.saved, &other.draft)
    }
}

/// What a built-in layout was built as is not written, because a later version may build it better.
impl Serialize for NamedLayout {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("builtin", &self.builtin)?;
        if !self.builtin {
            map.serialize_entry("saved", &self.saved)?;
        }
        map.serialize_entry("draft", &self.draft)?;
        map.end()
    }
}

impl NamedLayout {
    fn factory(name: &str) -> Self {
        Self {
            id: LayoutId::fresh(),
            name: name.to_owned(),
            builtin: true,
            saved: builtin(name).expect("the name of a built-in layout"),
            draft: None,
        }
    }

    pub fn saved(&self) -> Layout {
        self.saved.clone()
    }

    pub fn working(&self) -> Layout {
        self.draft.clone().unwrap_or_else(|| self.saved())
    }

    /// Notes how it is now. What is as it was saved is no draft, but its panels can be other ones.
    fn note(&mut self, layout: Layout) {
        if layout == self.saved {
            self.saved = layout;
            self.draft = None;
        } else {
            self.draft = Some(layout);
        }
    }

    /// Whether it is a built-in one that comes after those of the user.
    fn is_later(&self) -> bool {
        self.builtin && LATER.contains(&&*self.name)
    }

    pub fn is_modified(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| draft.arrangement() != self.saved.arrangement())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Document {
    version: u64,
    pub settings: Settings,
    current: String,
    #[serde(serialize_with = "changed_layouts")]
    pub layouts: Vec<NamedLayout>,
    /// Panels that can be reopened. Undo covers them, but they are not saved.
    #[serde(skip)]
    pub closed: Vec<(u32, Panel)>,
    #[serde(skip)]
    source: Source,
}

/// All layouts but the later ones that are as they were built in. A file that was as large as it may be can still
/// be saved then.
fn changed_layouts<S: serde::Serializer>(
    layouts: &[NamedLayout],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let usual = |it: &&NamedLayout| it.is_later() && it.draft.is_none();
    serializer.collect_seq(layouts.iter().filter(|it| !usual(it)))
}

/// What the settings file held when the document was loaded, so that saving knows what it may
/// replace. It is not part of what the document says and never makes two documents differ.
#[derive(Clone, Default)]
struct Source {
    bytes: Option<Arc<[u8]>>,
    /// Where the user was told that these bytes are copied, because writing loses some of what
    /// they hold. Until they are first replaced, such a copy has to be there.
    copy: Option<PathBuf>,
}

impl fmt::Debug for Source {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let size = self.bytes.as_ref().map(|bytes| bytes.len());
        write!(formatter, "Source({size:?})")
    }
}

impl PartialEq for Source {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: VERSION,
            settings: Settings::default(),
            current: BUILTIN[0].to_owned(),
            layouts: BUILTIN.map(NamedLayout::factory).to_vec(),
            closed: Vec::new(),
            source: Source::default(),
        }
    }
}

impl Document {
    pub fn current(&self) -> &NamedLayout {
        self.layouts
            .iter()
            .find(|layout| layout.name == self.current)
            .unwrap_or(&self.layouts[0])
    }

    fn current_mut(&mut self) -> &mut NamedLayout {
        let index = self
            .layouts
            .iter()
            .position(|layout| layout.name == self.current);
        &mut self.layouts[index.unwrap_or(0)]
    }

    /// Records the arrangement on screen as the draft of the current layout.
    pub fn record(&mut self, layout: Layout) {
        self.current_mut().note(layout);
    }

    /// Changes a panel of a layout that is not on screen, and returns the name of that layout.
    pub fn edit_panel(&mut self, owner: Owner, change: impl FnOnce(&mut Panel)) -> Option<String> {
        let mut layouts = self.layouts.iter_mut();
        let layout = layouts.find(|layout| layout.id == owner.layout)?;
        let mut draft = layout.working();
        change(draft.panel_mut(owner.panel)?);
        layout.note(draft);
        Some(layout.name.clone())
    }

    /// Makes another layout current and returns what to show.
    pub fn switch(&mut self, name: &str) -> Option<Layout> {
        let layout = self.layouts.iter().find(|layout| layout.name == name)?;
        self.current = layout.name.clone();
        Some(layout.working())
    }

    /// Keeps the draft for good. Built-in layouts cannot be overwritten.
    pub fn save(&mut self) -> bool {
        let current = self.current_mut();
        if current.builtin {
            return false;
        }
        if let Some(draft) = current.draft.take() {
            current.saved = draft;
        }
        true
    }

    pub fn reset_layout(&mut self) -> Layout {
        let current = self.current_mut();
        current.draft = None;
        current.saved()
    }

    /// Whether a saved layout has this name and content.
    pub fn holds(&self, name: &str, layout: &Layout) -> bool {
        let mut layouts = self.layouts.iter();
        layouts.any(|other| !other.builtin && other.name == name && other.saved == *layout)
    }

    /// Like [`Self::add`], unless the result could not be saved.
    pub fn try_add(&mut self, name: &str, layout: Layout) -> Result<String, Refused> {
        let before = self.current.clone();
        let name = self.add(name, layout);
        if self.to_json().len() as u64 > MAX_FILE {
            self.layouts.retain(|layout| layout.name != name);
            self.current = before;
            return Err(TOO_LARGE);
        }
        Ok(name)
    }

    /// Goes on with the current layout under another name, as what it was: with the same identity and
    /// the same panels, so that whatever is under way for it still finds it. The one that it was
    /// goes back to its saved state and is another one from then on.
    pub fn save_as(&mut self, name: &str, layout: Layout) -> Result<String, Refused> {
        let before = self.clone();
        let current = self.current_mut();
        let id = std::mem::replace(&mut current.id, LayoutId::fresh());
        current.draft = None;
        current.saved = current.saved.renewed().0;
        let added = self.try_add(name, layout);
        if added.is_ok() {
            self.current_mut().id = id;
        } else {
            *self = before;
        }
        added
    }

    /// Adds a layout under a free name and makes it current.
    pub fn add(&mut self, name: &str, layout: Layout) -> String {
        let name = self.free_name(name, None);
        self.insert(NamedLayout {
            id: LayoutId::fresh(),
            name: name.clone(),
            builtin: false,
            saved: layout,
            draft: None,
        });
        self.current = name.clone();
        name
    }

    /// Adds one of the user.
    fn insert(&mut self, layout: NamedLayout) {
        let later = self.layouts.iter().position(NamedLayout::is_later);
        let at = later.unwrap_or(self.layouts.len());
        self.layouts.insert(at, layout);
    }

    /// Returns the name in use, or `None` for a built-in layout.
    pub fn rename(&mut self, name: &str) -> Option<String> {
        if self.current().builtin {
            return None;
        }
        let name = self.free_name(name, Some(&self.current().name));
        self.current_mut().name = name.clone();
        self.current = name.clone();
        Some(name)
    }

    /// Removes the current layout and returns what to show instead.
    pub fn delete(&mut self) -> Option<Layout> {
        if self.current().builtin {
            return None;
        }
        self.layouts.retain(|layout| layout.name != self.current);
        self.current = self.layouts[0].name.clone();
        Some(self.layouts[0].working())
    }

    fn free_name(&self, wanted: &str, own: Option<&str>) -> String {
        let wanted: String = wanted.trim().chars().take(MAX_NAME).collect();
        let wanted = if wanted.is_empty() {
            "My layout".to_owned()
        } else {
            wanted
        };
        let taken = |name: &str| {
            let mut layouts = self.layouts.iter().map(|layout| layout.name.as_str());
            Some(name) != own && layouts.any(|other| other == name)
        };
        if !taken(&wanted) {
            return wanted;
        }
        (2..)
            .map(|number| format!("{wanted} {number}"))
            .find(|name| !taken(name))
            .expect("numbers do not run out")
    }

    /// Reads a saved document, and refuses what Klangbild did not write. Invalid parts fall back
    /// one by one and are named in `issues`.
    pub fn parse(text: &str, issues: &mut Vec<String>) -> Result<Self, String> {
        let value: Value =
            serde_json::from_str(text).map_err(|error| format!("it is not JSON ({error})"))?;
        recognise(&value)?;

        let mut document = Self {
            settings: lenient::read(&value["settings"], issues),
            ..Self::default()
        };
        let entries = || value["layouts"].as_array().into_iter().flatten();
        let is_builtin = |entry: &Value| entry["builtin"] == true;
        // The user had the name first.
        document.layouts.retain(|layout| {
            let mut same = entries().filter(|entry| entry["name"] == *layout.name);
            !layout.is_later() || same.clone().next().is_none() || same.any(is_builtin)
        });
        for entry in entries() {
            let Some(name) = entry.get("name").and_then(Value::as_str) else {
                issues.push("a layout without a name".to_owned());
                continue;
            };
            let mut read = |key| {
                let value = entry.get(key).filter(|value| !value.is_null())?;
                let layout = Layout::parse(value, issues);
                if layout.is_none() {
                    issues.push(format!("the {key} layout \"{name}\""));
                }
                layout
            };
            let (saved, draft) = (read("saved"), read("draft"));
            let mut layouts = document.layouts.iter_mut();
            let builtin = layouts.find(|layout| layout.builtin && layout.name == name);
            if let Some(builtin) = builtin.filter(|_| is_builtin(entry)) {
                builtin.draft = draft;
            } else if let Some(saved) = saved.or_else(|| draft.clone()) {
                // Its own name, even one that could not be typed, unless that is taken.
                let taken = document.layouts.iter().any(|other| other.name == name);
                let name = if taken || name.trim().is_empty() {
                    document.free_name(name, None)
                } else {
                    name.to_owned()
                };
                document.insert(NamedLayout {
                    id: LayoutId::fresh(),
                    name,
                    builtin: false,
                    saved,
                    draft,
                });
            }
        }
        let mut layouts = document.layouts.iter();
        match layouts.find(|layout| value["current"] == layout.name.as_str()) {
            Some(layout) => document.current = layout.name.clone(),
            None => issues.push("the current layout".to_owned()),
        }
        Ok(document)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("settings serialize to JSON")
    }

    /// The parts that undo restores and that count as a change.
    fn comparable(&self) -> Self {
        let mut document = self.clone();
        document.closed.clear();
        for layout in &mut document.layouts {
            let changed = layout.is_modified();
            layout.saved = layout.saved.arrangement();
            layout.draft = layout
                .draft
                .as_ref()
                .filter(|_| changed)
                .map(Layout::arrangement);
        }
        document
    }
}

/// Refuses a file that lacks any of what every version of Klangbild has written. It may belong to
/// another program or be written by hand, and nothing tells those apart.
fn recognise(value: &Value) -> Result<(), String> {
    if value.get(EXPORTED).is_some() {
        return Err("it holds an exported layout, which you can import".to_owned());
    }
    let parts = [
        (r#""version": 2"#, value["version"] == VERSION),
        (r#""settings""#, value["settings"].is_object()),
        (r#""current""#, value["current"].is_string()),
        (r#""layouts""#, value["layouts"].is_array()),
    ];
    let lacking: Vec<_> = parts.iter().filter(|part| !part.1).map(|it| it.0).collect();
    match value["version"].as_u64() {
        _ if lacking.is_empty() => Ok(()),
        Some(newer) if newer > VERSION && lacking.len() == 1 => Err(format!(
            "it uses format {newer}, which this version cannot read"
        )),
        _ => Err(format!(
            "it is not a Klangbild settings file, as it lacks {}",
            lacking.join(", ")
        )),
    }
}

/// Whether everything that `file` holds would still be there once `text` takes its place. Entries
/// may be added, but none may go or change.
pub fn keeps(text: &str, file: &[u8]) -> bool {
    fn holds(new: &Value, old: &Value) -> bool {
        match (new, old) {
            (Value::Object(new), Value::Object(old)) => old
                .iter()
                .all(|(key, old)| new.get(key).is_some_and(|new| holds(new, old))),
            (Value::Array(new), Value::Array(old)) => {
                // In the same order, with others possibly in between.
                let mut new = new.iter();
                old.iter().all(|old| new.any(|new| holds(new, old)))
            }
            // `1` and `1.0` say the same.
            (Value::Number(new), Value::Number(old)) => new.as_f64() == old.as_f64(),
            (new, old) => new == old,
        }
    }
    let values = (serde_json::from_str(text), serde_json::from_slice(file));
    let (Ok(new), Ok(old)) = values else {
        return false;
    };
    // Reading an object keeps only the last of two entries with the same name.
    entries(file) == entries(Value::to_string(&old).as_bytes()) && holds(&new, &old)
}

/// The number of entries in all objects of a JSON text: its colons outside of strings.
fn entries(json: &[u8]) -> usize {
    let (mut quoted, mut escaped) = (false, false);
    let is_entry = |&&byte: &&u8| {
        let entry = !quoted && byte == b':';
        quoted ^= byte == b'"' && !escaped;
        escaped = quoted && !escaped && byte == b'\\';
        entry
    };
    json.iter().filter(is_entry).count()
}

/// Marks a file with one exported layout, and holds its version.
const EXPORTED: &str = "klangbild_layout";

/// One exported layout as a file of its own.
pub fn export(name: &str, layout: &Layout) -> String {
    let value = json!({ EXPORTED: VERSION, "name": name, "layout": layout });
    serde_json::to_string_pretty(&value).expect("layouts serialize to JSON")
}

pub fn import(text: &str, issues: &mut Vec<String>) -> Result<(String, Layout), String> {
    let value: Value = serde_json::from_str(text).map_err(|_| "it is not JSON".to_owned())?;
    match value.get(EXPORTED).and_then(Value::as_u64) {
        Some(VERSION) => {}
        Some(_) => return Err("it was exported by a different version".to_owned()),
        None => return Err("it is not a Klangbild layout".to_owned()),
    }
    let name = value.get("name").and_then(Value::as_str);
    let layout = value
        .get("layout")
        .and_then(|layout| Layout::parse(layout, issues));
    if issues.iter().any(|issue| issue == NESTED_TOO_DEEPLY) {
        // Without some of its groups, the others would have other sizes as well.
        return Err("its panels are split too often to keep their sizes".to_owned());
    }
    let layout = layout
        .filter(|layout| !layout.panels().is_empty())
        .ok_or("it contains no usable panels")?;
    Ok((name.unwrap_or("Imported layout").to_owned(), layout))
}

/// Writes a layout to a file of its own. It takes the place of an exported layout or of an empty
/// file, never of anything else and never of the settings.
pub fn export_file(path: &Path, text: &str, settings: &Path) -> io::Result<()> {
    // Before any folder is made for it.
    file_name(path)?;
    // A missing folder can change where a path leads, so it is created before anything is checked.
    let mut created = Vec::new();
    let written = create_folders(folder_of(path), &mut created)
        .and_then(|()| Destination::open(path))
        .and_then(|destination| destination.replace(text, settings));
    if written.is_err() {
        // Only empty ones can be removed.
        for folder in created.iter().rev() {
            let _ = fs::remove_dir(folder);
        }
    }
    written
}

fn folder_of(path: &Path) -> &Path {
    let folder = path.parent().unwrap_or(Path::new(""));
    if folder.as_os_str().is_empty() {
        Path::new(".")
    } else {
        folder
    }
}

/// The name of the file that a path asks for. [`Path`] drops a trailing `/` or `/.` and would take
/// `notes/`, which asks for a folder, for the file `notes`.
fn file_name(path: &Path) -> io::Result<&OsStr> {
    let mut parts = path.as_os_str().as_bytes().rsplit(|byte| *byte == b'/');
    let name = path
        .file_name()
        .filter(|_| !matches!(parts.next(), Some(b"" | b"." | b"..")));
    name.ok_or_else(|| {
        let reason = "it is written like a folder, not like a file";
        io::Error::new(io::ErrorKind::InvalidFilename, reason)
    })
}

/// Like [`fs::create_dir_all`], but notes which folders are new.
fn create_folders(folder: &Path, created: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut result = fs::create_dir(folder);
    if let Err(error) = &result
        && error.kind() == io::ErrorKind::NotFound
        && let Some(parent) = folder.parent()
        && !parent.as_os_str().is_empty()
    {
        create_folders(parent, created)?;
        result = fs::create_dir(folder);
    }
    match result {
        Ok(()) => created.push(folder.to_owned()),
        Err(_) if folder.is_dir() => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

/// A place for a file in a folder that is held open. Whatever happens to the path that led there,
/// what is checked and what is replaced are in the same folder.
struct Destination {
    folder: File,
    name: OsString,
}

impl Destination {
    fn open(path: &Path) -> io::Result<Self> {
        let name = file_name(path)?;
        let folder = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
            .open(folder_of(path))?;
        Ok(Self {
            folder,
            name: name.to_owned(),
        })
    }

    /// The system leads this path to the open folder itself.
    fn held(&self) -> io::Result<PathBuf> {
        let folder = PathBuf::from(format!("/proc/self/fd/{}", self.folder.as_raw_fd()));
        if node(&folder)? != Some(identity(&self.folder.metadata()?)) {
            return Err(io::Error::other("the folder could not be identified"));
        }
        Ok(folder)
    }

    /// Keeps Klangbild's other writers out of the folder until the lock is dropped. It is not the
    /// file that is locked, because a new one takes its place.
    fn lock(&self) -> io::Result<Lock> {
        Lock::take(self.held()?.join(LOCK_FILE))
    }

    fn replace(&self, text: &str, settings: &Path) -> io::Result<()> {
        // What is there is read and replaced without anyone in between.
        let _lock = self.lock()?;
        self.replace_if(text, |path| match is_same_file(path, settings) {
            Ok(false) => may_take_an_export(path),
            Ok(true) => Err(io::Error::other(
                "Klangbild keeps its settings in this file. Choose another name",
            )),
            Err(error) => Err(io::Error::other(format!(
                "it could not be ruled out that Klangbild keeps its settings there: {error}"
            ))),
        })
    }

    /// Moves the file out of the way without reading it, and says where it really is then.
    fn set_aside(&self) -> io::Result<Option<PathBuf>> {
        let folder = self.held()?;
        let file = folder.join(&self.name);
        if fs::symlink_metadata(&file).is_err_and(|error| is_missing(&error)) {
            return Ok(None);
        }
        // The empty file reserves the name.
        let kept = free_backup(&file, |free| File::create_new(free).map(drop))?;
        fs::rename(&file, &kept).inspect_err(|_| {
            let _ = fs::remove_file(&kept);
        })?;
        // The way that led to the folder may say something else than where it is.
        let real = fs::read_link(&folder).unwrap_or(folder);
        Ok(kept.file_name().map(|name| real.join(name)))
    }

    /// Replaces the file, unless `check` objects to what is there right before.
    fn replace_if(
        &self,
        text: &str,
        check: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = self.held()?.join(&self.name);
        replace(&path, text, || check(&path))
    }
}

/// Writes a file of Klangbild's own: in place of `known`, which is what was read or written there, or
/// where there is nothing. Anything else stays, and so does a link.
pub fn put(path: &Path, text: &str, known: Option<&[u8]>) -> io::Result<()> {
    reach(folder_of(path))?;
    let destination = Destination::open(path)?;
    let _lock = destination.lock()?;
    destination.replace_if(text, |file| match known {
        Some(known) => is_still(file, known),
        None => match fs::symlink_metadata(file) {
            Err(error) if is_missing(&error) => Ok(()),
            Err(error) => Err(error),
            Ok(_) => Err(io::Error::other("another file has this name")),
        },
    })
}

/// Deletes such a file, by the same rules.
pub fn take_away(path: &Path, known: &[u8]) -> io::Result<()> {
    let destination = Destination::open(path)?;
    let _lock = destination.lock()?;
    let file = destination.held()?.join(&destination.name);
    is_still(&file, known)?;
    fs::remove_file(file)
}

fn is_still(file: &Path, known: &[u8]) -> io::Result<()> {
    if !fs::symlink_metadata(file)?.is_file() {
        return Err(io::Error::other("it is a link or a folder by now"));
    }
    if read(file)? != known {
        return Err(io::Error::other("the file was changed by something else"));
    }
    Ok(())
}

/// Is in a folder only while somebody writes there.
const LOCK_FILE: &str = ".klangbild.lock";
/// Writing takes milliseconds, so this is long for another writer and short for a waiting user.
const LOCK_WAIT: Duration = Duration::from_secs(1);

/// An exclusive hold of a lock file, which goes away with it.
struct Lock {
    file: File,
    path: PathBuf,
}

impl Lock {
    fn take(path: PathBuf) -> io::Result<Self> {
        let failed = |error: io::Error| {
            let reason = format!("its folder cannot be locked: {error}");
            io::Error::new(error.kind(), reason)
        };
        let until = Instant::now() + LOCK_WAIT;
        loop {
            let file = File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path)
                .map_err(failed)?;
            // Anything else has a purpose of its own, and is not ours to lock or remove.
            if !file.metadata().map_err(failed)?.is_file() {
                let reason = format!("{LOCK_FILE} in it is not a regular file");
                return Err(failed(io::Error::other(reason)));
            }
            match file.try_lock() {
                Ok(()) => {
                    let lock = Self {
                        file,
                        path: path.clone(),
                    };
                    // The writer before may have removed the file that was just opened.
                    if lock.is_in_place() {
                        return Ok(lock);
                    }
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) => return Err(failed(error)),
            }
            if Instant::now() >= until {
                return Err(io::Error::other(format!(
                    "another program keeps {LOCK_FILE} in its folder locked"
                )));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn is_in_place(&self) -> bool {
        let there = fs::symlink_metadata(&self.path).map(|data| identity(&data));
        let held = self.file.metadata().map(|data| identity(&data));
        matches!((there, held), (Ok(there), Ok(held)) if there == held)
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // Only what is certainly the lock file and holds nothing. Removed while still locked.
        let empty = self.file.metadata();
        let empty = empty.is_ok_and(|data| data.is_file() && data.len() == 0);
        if empty && self.is_in_place() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Whether there is nothing that would be lost if an export took the place of this: no file, an
/// empty one or an exported layout.
fn may_take_an_export(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
        return Ok(());
    }
    let bytes = read(path).map_err(|error| {
        io::Error::other(format!(
            "what this file holds could not be read: {error}. Choose another name"
        ))
    })?;
    if bytes.is_empty() || is_export(&bytes) {
        Ok(())
    } else {
        Err(io::Error::other(
            "this file holds something other than an exported layout, so it is kept. \
             Choose another name",
        ))
    }
}

/// Whether this is what [`export`] writes and nothing more. The layout itself need not be one that
/// can be imported: without any panel it cannot, and it is still ours to replace.
fn is_export(bytes: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let mut issues = Vec::new();
    let layout = Layout::parse(&value["layout"], &mut issues);
    let (Some(name), Some(layout)) = (value["name"].as_str(), layout) else {
        return false;
    };
    value[EXPORTED] == VERSION && issues.is_empty() && keeps(&export(name, &layout), bytes)
}

/// Device and number, which are the same for all names of a file or folder.
type Identity = (u64, u64);

fn identity(data: &fs::Metadata) -> Identity {
    (data.dev(), data.ino())
}

/// What a path leads to, or `None` if there is nothing.
fn node(path: &Path) -> io::Result<Option<Identity>> {
    match fs::metadata(path) {
        Ok(data) => Ok(Some(identity(&data))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether two paths lead to the same file, whether it exists or not. An error says that this
/// cannot be determined.
fn is_same_file(a: &Path, b: &Path) -> io::Result<bool> {
    if let Some(node_a) = node(a)?
        && node(b)? == Some(node_a)
    {
        return Ok(true);
    }
    let places = places(a)?;
    Ok(self::places(b)?.iter().any(|place| places.contains(place)))
}

/// The place that a path names, and those that it leads to if there is a link.
fn places(path: &Path) -> io::Result<Vec<(Identity, OsString)>> {
    let mut places = Vec::new();
    let mut path = path.to_owned();
    // Without a name it is a folder.
    while let Some(name) = path.file_name() {
        let folder = folder_of(&path);
        let Some(identity) = node(folder)? else {
            // Nothing can be in a folder that is missing. But behind a broken link or `..` there
            // may be another one, which only shows once the rest of the path exists.
            let missing = folder.ancestors().take_while(|folder| !folder.exists());
            let mut missing = missing.filter(|folder| !folder.as_os_str().is_empty());
            if missing.all(|it| it.file_name().is_some() && it.symlink_metadata().is_err()) {
                break;
            }
            return Err(io::Error::other(format!(
                "{} leads nowhere",
                folder.display()
            )));
        };
        let place = (identity, name.to_owned());
        if places.contains(&place) {
            // Links in a circle.
            break;
        }
        places.push(place);
        let Ok(target) = fs::read_link(&path) else {
            break;
        };
        path = folder.join(target);
    }
    Ok(places)
}

/// Reads an exported layout. Returns its name, the layout and what was left out as invalid.
pub fn import_file(path: &Path) -> Result<(String, Layout, Vec<String>), String> {
    let bytes = read(path).map_err(|error| error.to_string())?;
    let text = String::from_utf8(bytes).map_err(|_| "it is not a text file".to_owned())?;
    let mut issues = Vec::new();
    let (name, layout) = import(&text, &mut issues)?;
    Ok((name, layout, issues))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    None,
    /// Worth saving, but not a step to undo: a selected tab or a window size.
    Minor,
    Step,
}

/// Undo and redo for settings and layouts.
pub struct History {
    /// How many steps were ever recorded.
    pub steps: u64,
    past: Vec<Step>,
    future: Vec<Step>,
    last: Document,
    /// Where the frozen picture was before the change that is under way, if that moves it.
    pub before: Option<Viewpoint>,
}

/// A state to go back to, and the place in the frozen picture that belongs to it. The place is
/// never saved, because the picture is not either.
type Step = (Document, Option<Viewpoint>);

impl History {
    pub fn new(document: Document) -> Self {
        Self {
            steps: 0,
            past: Vec::new(),
            future: Vec::new(),
            last: document,
            before: None,
        }
    }

    /// Records a finished change.
    pub fn commit(&mut self, document: &Document) -> Change {
        let before = self.before.take();
        if *document == self.last {
            return Change::None;
        }
        let changed = document.comparable() != self.last.comparable();
        let previous = std::mem::replace(&mut self.last, document.clone());
        if changed {
            self.steps += 1;
            self.past.push((previous, before));
            self.future.clear();
            if self.past.len() > UNDO_STEPS {
                self.past.remove(0);
            }
            Change::Step
        } else {
            Change::Minor
        }
    }

    /// `now` is the place on screen, to come back to.
    pub fn undo(&mut self, now: Option<Viewpoint>) -> Option<Step> {
        Self::walk(&mut self.past, &mut self.future, &mut self.last, now)
    }

    pub fn redo(&mut self, now: Option<Viewpoint>) -> Option<Step> {
        Self::walk(&mut self.future, &mut self.past, &mut self.last, now)
    }

    fn walk(
        from: &mut Vec<Step>,
        to: &mut Vec<Step>,
        last: &mut Document,
        now: Option<Viewpoint>,
    ) -> Option<Step> {
        let step = from.pop()?;
        // Changes that do not move the picture leave it where it is, in both directions.
        let now = now.filter(|_| step.1.is_some());
        to.push((std::mem::replace(last, step.0.clone()), now));
        Some(step)
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }
}

pub fn directory() -> PathBuf {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_CONFIG_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("klangbild")
}

/// What was found on disk, and what to tell the user about it.
pub struct Loaded {
    pub document: Document,
    pub notice: Option<String>,
    pub first_run: bool,
    /// The file on disk may be the only copy of something, so it must not be replaced.
    pub protected: bool,
}

/// Opens only regular files of a sensible size. Pipes and devices could block forever.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("it is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(io::Error::other("the file is too large"));
    }
    Ok(bytes)
}

pub fn load(path: &Path) -> Loaded {
    let loaded = |document, notice, protected| Loaded {
        document,
        notice,
        first_run: false,
        protected,
    };
    let unread = |reason: String| {
        let notice = format!("Settings could not be read: {reason}. {PROTECTED}");
        loaded(Document::default(), Some(notice), true)
    };
    let missing = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    let mut found = read(path);
    if found.as_ref().is_err_and(missing) {
        // Saving creates the folder, and `new/../file` leads to a file only once `new` exists.
        // If it cannot be created, nobody knows what the path will lead to later.
        if let Err(error) = reach(folder_of(path)) {
            return unread(error.to_string());
        }
        found = read(path);
    }
    let bytes = match found {
        Ok(bytes) => bytes,
        Err(error) if missing(&error) => {
            // Only if there is nothing at all, not even a link, is this a first start.
            return match fs::symlink_metadata(path) {
                Err(error) if missing(&error) => Loaded {
                    first_run: true,
                    ..loaded(Document::default(), None, false)
                },
                Ok(_) => unread("it is a link that leads nowhere".to_owned()),
                Err(error) => unread(error.to_string()),
            };
        }
        Err(error) => return unread(error.to_string()),
    };
    let mut issues = Vec::new();
    let parsed = std::str::from_utf8(&bytes)
        .map_err(|_| "it is not a text file".to_owned())
        .and_then(|text| Document::parse(text, &mut issues));
    let document = match parsed {
        Ok(document) => document,
        Err(reason) => {
            let notice = format!("Settings could not be used: {reason}. {PROTECTED}");
            return loaded(Document::default(), Some(notice), true);
        }
    };
    let mut copy = None;
    let mut result = if issues.is_empty() && keeps(&document.to_json(), &bytes) {
        loaded(document, None, false)
    } else {
        issues.dedup();
        let shown = issues.iter().take(3).cloned().collect::<Vec<_>>();
        let more = match issues.len() - shown.len() {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let reason = if shown.is_empty() {
            "Saving will drop or change some of what the settings file holds.".to_owned()
        } else {
            let shown = shown.join(", ");
            format!("Some saved values were invalid and use defaults: {shown}{more}.")
        };
        let (notice, protected) = match backup(path, &bytes) {
            Ok(kept) => {
                let shown = kept.display();
                eprintln!("klangbild: {reason} Original: {shown}");
                let notice = format!("{reason} The original is kept as {shown}.");
                copy = Some(kept);
                (notice, false)
            }
            Err(error) => {
                let notice = format!("{reason} A copy could not be made: {error}. {PROTECTED}");
                (notice, true)
            }
        };
        loaded(document, Some(notice), protected)
    };
    result.document.source = Source {
        bytes: Some(bytes.into()),
        copy,
    };
    result
}

const PROTECTED: &str = "Changes are not saved until you set that file aside.";

/// Names a copy where the name of the file leaves no room for more.
const SHORT: &str = "klangbild";

/// The first unused name for a copy, tried by `create`.
fn free_backup(path: &Path, create: impl Fn(&Path) -> io::Result<()>) -> io::Result<PathBuf> {
    for number in 1.. {
        let suffix = format!("backup-{number}.json");
        let mut free = path.with_extension(&suffix);
        let mut created = create(&free);
        if matches!(&created, Err(error) if error.kind() == io::ErrorKind::InvalidFilename) {
            free = path.with_file_name(format!("{SHORT}.{suffix}"));
            created = create(&free);
        }
        match created {
            Ok(()) => return Ok(free),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    unreachable!("numbers do not run out")
}

/// Keeps a copy of what is in the file, unless one is there from an earlier start.
fn backup(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    if let Some(kept) = copy_of(path, bytes) {
        return Ok(kept);
    }
    free_backup(path, |free| {
        let mut file = File::create_new(free)?;
        // Only what can be read back counts as a copy.
        let copied = file.write_all(bytes).and_then(|()| read(free));
        match copied {
            Ok(copy) if copy == bytes => Ok(()),
            other => {
                let _ = fs::remove_file(free);
                let differs = || io::Error::other("the copy differs from the file");
                Err(other.err().unwrap_or_else(differs))
            }
        }
    })
}

/// A backup of this file that holds exactly this.
fn copy_of(path: &Path, bytes: &[u8]) -> Option<PathBuf> {
    let prefix = path.with_extension("backup-");
    let short = format!("{SHORT}.backup-");
    let prefixes = [prefix.file_name()?.as_bytes(), short.as_bytes()];
    let own = node(path).ok()?;
    let mut entries = fs::read_dir(folder_of(path)).ok()?.filter_map(Result::ok);
    let found = entries.find(|entry| {
        let name = entry.file_name();
        let mut prefixes = prefixes.iter();
        let number = prefixes.find_map(|prefix| name.as_bytes().strip_prefix(*prefix));
        let number = number.and_then(|rest| rest.strip_suffix(b".json"));
        number.is_some_and(|number| number.iter().all(u8::is_ascii_digit))
            // A link or another name of the file itself would be replaced along with it.
            && entry.metadata().is_ok_and(|data| {
                data.is_file() && data.len() == bytes.len() as u64 && Some(identity(&data)) != own
            })
            && read(&entry.path()).is_ok_and(|kept| kept == bytes)
    });
    found.map(|entry| entry.path())
}

/// Creates the folder if it is missing. An error says that the path to it leads nowhere.
fn reach(folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder).map_err(|error| {
        let reason = format!("its folder cannot be reached: {error}");
        io::Error::new(error.kind(), reason)
    })
}

/// Writes a file, and the folders to it if they are missing.
#[cfg(test)]
pub fn write(path: &Path, text: &str) -> io::Result<()> {
    fs::create_dir_all(folder_of(path))?;
    replace(path, text, || Ok(()))
}

/// Why the settings file is not replaced.
const AT_START: &str = "the settings file is protected. It stays as it is until you set it aside";
const UNSEEN: &str = "the settings file holds something that Klangbild has not read. \
                      It stays as it is until you set it aside";

const NOWHERE: &str = "the settings file is a link that leads nowhere. \
                       It stays until you set it aside";
const UNCOPIED: &str = "there is no copy of what the settings file holds. \
                        It stays as it is until you set it aside";

/// Writes the settings, but only where there is nothing, or in place of `known`, which is what was
/// read or written there. A link stays one: the same holds for the file that it leads to. Anything
/// else stays, and `unseen` says why the file is protected. With `aside` the user has asked for
/// that to be moved away first; `moved` says where to. `keep` is asked right before the file is
/// replaced and can still object; it is told what was moved away.
fn save(
    path: &Path,
    text: &str,
    known: Option<&[u8]>,
    aside: bool,
    keep: impl FnOnce(Option<&Path>) -> io::Result<()>,
    moved: &mut Option<PathBuf>,
    unseen: &mut Option<&'static str>,
) -> io::Result<()> {
    reach(folder_of(path))?;
    let mut place = follow(path);
    // Where nothing can be written behind a link, setting aside takes the link away instead.
    if aside && !place.as_deref().is_ok_and(can_hold_a_file) {
        place = Ok(path.to_owned());
    }
    let place = place?;
    let linked = place != path;
    // Only the answer of the user creates what a link leads to.
    let is_lost = |file: &Path| {
        linked && !aside && matches!(fs::metadata(file), Err(error) if is_missing(&error))
    };
    if is_lost(&place) {
        *unseen = Some(NOWHERE);
        return Err(io::Error::other(NOWHERE));
    }
    let destination = Destination::open(&place)?;
    let _lock = destination.lock()?;
    // The link or a folder on the way may lead elsewhere by now.
    let still_leads_there = || {
        let now = if linked { follow(path)? } else { place.clone() };
        if now != place || node(folder_of(&now))? != Some(identity(&destination.folder.metadata()?))
        {
            return Err(io::Error::other(
                "the way to the settings file changed while saving",
            ));
        }
        Ok(())
    };
    let known = if aside {
        // Before anything is moved.
        still_leads_there()?;
        *moved = destination.set_aside()?;
        None
    } else {
        known
    };
    destination.replace_if(text, |file| {
        still_leads_there()?;
        match fs::symlink_metadata(file) {
            Err(error) if is_missing(&error) && !is_lost(file) => {}
            Err(error) => return Err(error),
            // The rename fails and says why.
            Ok(data) if data.is_dir() => return Ok(()),
            Ok(_) if read(file).is_ok_and(|bytes| Some(&bytes[..]) == known) => {}
            Ok(_) => {
                *unseen = Some(UNSEEN);
                return Err(io::Error::other(UNSEEN));
            }
        }
        keep(moved.as_deref()).map_err(|error| {
            *unseen = Some(UNCOPIED);
            io::Error::other(format!(
                "the copy of the original settings is gone and could not be made again: {error}. \
                 {PROTECTED}"
            ))
        })
    })
}

/// The path that the links at the end of this one lead to, whether there is something or not.
/// Links to folders on the way are left to the system.
fn follow(path: &Path) -> io::Result<PathBuf> {
    let mut place = path.to_owned();
    // As many as the system follows.
    for _ in 0..40 {
        match fs::read_link(&place) {
            Ok(target) => place = folder_of(&place).join(target),
            // Not a link, or nothing at all.
            Err(error) if error.kind() == io::ErrorKind::InvalidInput || is_missing(&error) => {
                return Ok(place);
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::from_raw_os_error(libc::ELOOP))
}

/// Whether there is a regular file, or room for one.
fn can_hold_a_file(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(data) => data.is_file(),
        Err(error) => is_missing(&error) && folder_of(path).is_dir(),
    }
}

fn is_missing(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

/// Writes a sibling file and renames it, so that a crash never leaves half a file. Nothing is
/// written that [`read`] would refuse. `check` can still object right before the old file goes.
fn replace(path: &Path, text: &str, check: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    if text.len() as u64 > MAX_FILE {
        return Err(io::Error::other(TOO_LARGE));
    }
    let (partial, mut file) = create_partial(folder_of(path))?;
    let written = file.write_all(text.as_bytes());
    let written = written.and_then(|()| check());
    let written = written.and_then(|()| fs::rename(&partial, path));
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    written
}

/// A new file for this one write. Whatever already has its name is left alone and not opened.
fn create_partial(folder: &Path) -> io::Result<(PathBuf, File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!(".klangbild-{}-{number}.partial", std::process::id());
        let path = folder.join(name);
        match File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
}

/// Saves in the background, at most a few times per second.
pub struct Saver {
    shared: Arc<(Mutex<Queue>, Condvar)>,
    /// What was handed over last.
    last: Document,
    worker: Option<JoinHandle<()>>,
}

/// Where the settings file that was there before is now.
#[derive(Clone, Debug, PartialEq)]
pub enum Kept {
    /// The user had it moved away.
    SetAside(PathBuf),
    /// Its announced copy was gone, so there is another one under this name.
    CopiedAgain(PathBuf),
}

#[derive(Default)]
struct Queue {
    /// The newest state that is not on disk yet. Older ones are not worth writing.
    pending: Option<String>,
    /// Number of the newest state, and of the one on disk.
    newest: u64,
    written: u64,
    error: Option<String>,
    /// The last attempt failed. The next change or an explicit request tries again.
    stuck: bool,
    /// Why the file must not be replaced until the user says so.
    protected: Option<&'static str>,
    /// Where a file was set aside, not told yet.
    moved: Option<Kept>,
    hurry: bool,
    closing: bool,
    /// Number of the newest state that the user asked to have written or compared with the file,
    /// and of the newest one that was tried.
    asked: u64,
    tried: u64,
    /// The user's answer to move the file away first, for one attempt.
    aside: bool,
}

impl Queue {
    /// Every change that is not saved says so, or the warning would be forgotten.
    fn refuse(&mut self) {
        // While a request is open, only its outcome is worth telling.
        if let Some(reason) = self.protected.filter(|_| !self.is_asked()) {
            self.error = Some(reason.to_owned());
        }
    }

    fn is_asked(&self) -> bool {
        self.asked > self.tried
    }

    /// Takes on a request of the user. `current` is written even if nothing has changed.
    fn ask(&mut self, current: &Document) {
        self.pending.get_or_insert_with(|| current.to_json());
        self.newest += 1;
        self.asked = self.newest;
        self.error = None;
        self.stuck = false;
        self.hurry = true;
    }
}

impl Saver {
    /// `document` is what the file holds. `wake` is called after an attempt to write that
    /// somebody waits for, that failed, or that ends a failure. Otherwise there is nothing to tell.
    pub fn new(
        path: PathBuf,
        document: &Document,
        protected: bool,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let queue = Queue {
            protected: protected.then_some(AT_START),
            ..Queue::default()
        };
        let shared = Arc::new((Mutex::new(queue), Condvar::new()));
        // A protected file is nothing that may be replaced, even if it was read.
        let known = document.source.bytes.clone().filter(|_| !protected);
        let copy = document.source.copy.clone();
        let worker = std::thread::spawn({
            let shared = Arc::clone(&shared);
            move || save_all(&path, &shared, known, copy, wake)
        });
        Self {
            shared,
            last: document.clone(),
            worker: Some(worker),
        }
    }

    /// Records a finished change for undo and saves whatever is not on disk yet. After an undo
    /// there is no new step, but still something to save.
    pub fn record(&mut self, history: &mut History, document: &Document) {
        history.commit(document);
        if *document != self.last {
            self.renew(document);
        }
    }

    /// Saves a document that is equal to the last one and still has something else to write.
    pub fn renew(&mut self, document: &Document) {
        self.last = document.clone();
        self.update(|queue| {
            queue.pending = Some(document.to_json());
            queue.newest += 1;
            queue.stuck = false;
            queue.refuse();
        });
    }

    /// Writes without delay, also after a failure.
    pub fn flush(&self) {
        self.update(|queue| {
            queue.hurry = true;
            queue.refuse();
        });
    }

    /// Number of the newest state.
    pub fn revision(&self) -> u64 {
        self.queue().newest
    }

    /// Whether nothing is left to write.
    pub fn is_settled(&self) -> bool {
        let queue = self.queue();
        queue.written == queue.newest
    }

    /// Looks at the file and writes it, even without a change. It is never moved for this.
    pub fn save_now(&self) {
        self.update(|queue| queue.ask(&self.last));
    }

    /// Lets a protected file be moved aside, and saves. Only the user's own answer asks for this.
    pub fn set_aside(&self) {
        self.update(|queue| {
            if queue.protected.is_some() {
                queue.aside = true;
                queue.ask(&self.last);
            }
        });
    }

    /// Takes what became of the file that was there before, if that is news.
    pub fn take_moved(&self) -> Option<Kept> {
        self.queue().moved.take()
    }

    /// Whether a file that nobody has read is in the way.
    pub fn is_protected(&self) -> bool {
        self.queue().protected.is_some()
    }

    /// Whether the newest state is on disk.
    pub fn is_clean(&self) -> bool {
        let queue = self.queue();
        queue.written == queue.newest && queue.protected.is_none()
    }

    /// Whether the file holds a layout with this name and content, or `None` while the newest
    /// state is not on disk. States in between may have been skipped or undone.
    pub fn holds(&self, name: &str, layout: &Layout) -> Option<bool> {
        // A clean file holds exactly what was handed over last.
        self.is_clean().then(|| self.last.holds(name, layout))
    }

    /// Takes an error that was not reported yet.
    pub fn take_error(&self) -> Option<String> {
        self.queue().error.take()
    }

    /// Writes what is pending and stops. Returns whether everything is on disk.
    pub fn finish(&mut self) -> bool {
        self.update(|queue| queue.closing = true);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.is_settled()
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.shared.0.lock().expect("never poisoned")
    }

    fn update<T>(&self, change: impl FnOnce(&mut Queue) -> T) -> T {
        let (queue, changed) = &*self.shared;
        let result = change(&mut queue.lock().expect("never poisoned"));
        changed.notify_one();
        result
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.finish();
    }
}

fn save_all(
    path: &Path,
    shared: &(Mutex<Queue>, Condvar),
    // What the file held when it was last read or written.
    mut known: Option<Arc<[u8]>>,
    // Where a copy of that was announced, as long as there has to be one.
    mut copy: Option<PathBuf>,
    wake: impl Fn(),
) {
    let (queue, changed) = shared;
    let mut failing = false;
    loop {
        let waiting = |queue: &mut Queue| {
            let due = queue.protected.is_none() && (!queue.stuck || queue.hurry);
            !queue.closing && !(queue.pending.is_some() && (queue.is_asked() || due))
        };
        let guard = queue.lock().expect("never poisoned");
        let guard = changed.wait_while(guard, waiting).expect("never poisoned");
        let calm = |queue: &mut Queue| !queue.closing && !queue.hurry;
        let (mut guard, _) = changed
            .wait_timeout_while(guard, SAVE_DELAY, calm)
            .expect("never poisoned");
        let closing = guard.closing;
        let mut news = std::mem::take(&mut guard.hurry) || failing;
        let (text, number) = (guard.pending.take(), guard.newest);
        let Some(text) = text else {
            if closing {
                return;
            }
            continue;
        };
        if guard.protected.is_some() && !guard.is_asked() {
            eprintln!("klangbild: {} was not replaced", path.display());
            return;
        }
        let aside = std::mem::take(&mut guard.aside);
        drop(guard);

        // Slow writing does not hold up anyone who has something new.
        let (mut moved, mut unseen, mut recopied) = (None, None, None);
        let known_now = known.as_deref();
        // The copy may be gone by now, moved back over the file for one.
        let keep = |moved: Option<&Path>| {
            let (Some(told), Some(original)) = (&copy, known_now) else {
                return Ok(());
            };
            // Setting aside may just have kept the original itself.
            if moved.is_some_and(|file| read(file).is_ok_and(|bytes| bytes == original)) {
                return Ok(());
            }
            let kept = backup(path, original)?;
            recopied = (kept != *told).then_some(kept);
            Ok(())
        };
        let result = save(path, &text, known_now, aside, keep, &mut moved, &mut unseen);
        if let Some(kept) = &recopied {
            eprintln!("klangbild: the original is now kept as {}", kept.display());
            copy = Some(kept.clone());
        }

        failing = result.is_err();
        let mut guard = queue.lock().expect("never poisoned");
        // Somebody may have started to wait in the meantime.
        news |= failing || guard.hurry || recopied.is_some();
        guard.tried = number;
        // Nothing is in the way any longer.
        if result.is_ok() || moved.is_some() {
            guard.protected = None;
        }
        guard.protected = unseen.or(guard.protected);
        let recopied = recopied.map(Kept::CopiedAgain);
        let latest = moved.map(Kept::SetAside).or(recopied);
        guard.moved = latest.or(guard.moved.take());
        match result {
            Ok(()) => {
                guard.written = number;
                known = Some(text.into_bytes().into());
                copy = None;
            }
            Err(error) => {
                eprintln!("klangbild: cannot save {}: {error}", path.display());
                // A newer request tells its own outcome.
                if !guard.is_asked() {
                    guard.error = Some(error.to_string());
                }
                // Unless something newer waits already.
                guard.pending.get_or_insert(text);
                guard.stuck = true;
            }
        }
        drop(guard);
        if closing {
            return;
        }
        if news {
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        layout::{Kind, Node, Side, View},
        settings::ThemeChoice,
    };

    fn edited() -> Layout {
        let mut layout = builtin("Overview").unwrap();
        let id = layout.panels()[0].id;
        layout.windows[0].space.shift(id, Side::Right);
        layout
    }

    #[test]
    fn documents_round_trip() {
        let mut document = Document::default();
        document.settings.appearance.theme = ThemeChoice::Light;
        document.record(edited());
        document.add("Mixing", builtin("Two windows").unwrap());
        document.record(edited());

        let mut issues = Vec::new();
        let restored = Document::parse(&document.to_json(), &mut issues).unwrap();
        assert_eq!(restored, document);
        assert!(issues.is_empty(), "{issues:?}");
    }

    /// A settings file with all that makes it one, and these entries instead of the plain ones.
    fn settings_with(entries: &str) -> String {
        let mut file =
            json!({ "version": 2, "settings": {}, "current": "Overview", "layouts": [] });
        let entries: Value = serde_json::from_str(entries).unwrap();
        for (key, value) in entries.as_object().unwrap() {
            file[key] = value.clone();
        }
        file.to_string()
    }

    #[test]
    fn only_a_json_text_that_keeps_every_entry_is_kept() {
        let text = r#"{ "a": [1.0, { "b": "x:\"y:\\", "c": null }], "added": true }"#;
        for file in [
            r#"{"a":[1,{"b":"x:\"y:\\"}]}"#,
            r#"{ "a": [ { "c": null } ] }"#,
        ] {
            assert!(keeps(text, file.as_bytes()), "{file}");
        }
        for file in [
            r#"{ "d": 1 }"#,
            r#"{ "a": [2] }"#,
            r#"{ "a": [{}, 1] }"#,
            r#"{ "a": [1], "a": [1] }"#,
            r#"{ "a": [{ "c": 0, "c": null }] }"#,
        ] {
            assert!(!keeps(text, file.as_bytes()), "{file}");
        }
    }

    /// Files that the versions of these commits wrote, apart from whitespace.
    #[test]
    fn files_of_earlier_versions_are_ours_as_they_are() {
        macro_rules! of {
            ($commit:literal) => {
                (
                    $commit,
                    include_str!(concat!("../fixtures/settings-", $commit, ".json")),
                    include_str!(concat!("../fixtures/export-", $commit, ".json")),
                )
            };
        }
        for (commit, settings, exported) in [of!("6d2d20b"), of!("b0f4691"), of!("aa232f3")] {
            let folder = Folder::new(commit);
            fs::write(folder.file(), settings).unwrap();
            let loaded = load(&folder.file());
            assert_eq!(loaded.notice, None, "{commit}");
            assert!(!loaded.protected && !loaded.first_run, "{commit}");
            assert_eq!(loaded.document.current().name, "Mine", "{commit}");
            let mut saver = folder.saver(&loaded.document, loaded.protected);
            saver.save_now();
            assert!(saver.finish(), "{commit}");
            assert_eq!(load(&folder.file()).document, loaded.document, "{commit}");
            assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1, "{commit}");

            let mine = folder.0.join("mine.json");
            fs::write(&mine, exported).unwrap();
            export_file(&mine, "new", &folder.file()).expect(commit);
        }
    }

    #[test]
    fn paths_to_the_same_file_are_recognised() {
        let here = std::env::current_dir().unwrap();
        let same = |a: &str, b: &Path| is_same_file(Path::new(a), b).unwrap();
        for name in ["Cargo.toml", "not-there.json"] {
            assert!(same(name, &here.join(name)));
            assert!(same(&format!("src/../{name}"), &here.join(name)));
            assert!(!same(name, &here.join("src").join(name)));
        }
        assert!(!same("not-there/a.json", &here.join("not-there/b.json")));
        let folder = Folder::new("paths");
        // A link to a file that is still missing, and one that leads to itself.
        std::os::unix::fs::symlink("later.json", folder.file()).unwrap();
        let later = folder.0.join("later.json");
        assert!(is_same_file(&later, &folder.file()).unwrap());
        let circle = folder.0.join("circle");
        std::os::unix::fs::symlink("circle", &circle).unwrap();
        assert!(is_same_file(&circle, &folder.file()).is_err());
        // Settings that cannot be read for such a reason do not stand in the way of a new file.
        assert!(!is_same_file(&later, &circle).unwrap());

        // A folder that is simply missing holds nothing. One behind a broken link may.
        let missing = folder.0.join("gone/workspace.json");
        assert!(!is_same_file(&later, &missing).unwrap());
        assert!(is_same_file(&later, &folder.0.join("gone/../later.json")).is_err());
        std::os::unix::fs::symlink("gone", folder.0.join("dangling")).unwrap();
        assert!(is_same_file(&later, &folder.0.join("dangling/later.json")).is_err());
    }

    #[test]
    fn a_path_that_changes_after_it_was_opened_leads_nowhere_else() {
        let folder = Folder::new("swapped");
        fs::write(folder.file(), "settings").unwrap();
        fs::create_dir(folder.0.join("sub")).unwrap();
        let destination = Destination::open(&folder.0.join("sub/workspace.json")).unwrap();
        // The same path leads to the settings now.
        fs::rename(folder.0.join("sub"), folder.0.join("moved")).unwrap();
        std::os::unix::fs::symlink(".", folder.0.join("sub")).unwrap();
        destination.replace("layout", &folder.file()).unwrap();
        assert_eq!(fs::read_to_string(folder.file()).unwrap(), "settings");
        let moved = folder.0.join("moved/workspace.json");
        assert_eq!(fs::read_to_string(&moved).unwrap(), "layout");
        // And if the settings are what moved, they are recognised there.
        let refused = destination.replace("other", &moved);
        assert!(refused.unwrap_err().to_string().contains("its settings"));
        assert_eq!(fs::read_to_string(&moved).unwrap(), "layout");
        assert_eq!(fs::read_dir(folder.0.join("moved")).unwrap().count(), 1);
    }

    #[test]
    fn settings_behind_a_missing_folder_are_read_before_they_are_replaced() {
        let folder = Folder::new("missing");
        let path = folder.0.join("new/../workspace.json");
        let mut document = Document::default();
        document.add("Mine", edited());
        fs::write(folder.file(), document.to_json()).unwrap();
        let loaded = load(&path);
        assert!(!loaded.first_run, "it is there");
        assert_eq!(loaded.document, document);

        // The same when a file that could not be read is set aside.
        fs::write(folder.file(), "unread").unwrap();
        fs::remove_dir(folder.0.join("new")).unwrap();
        let mut saver = Saver::new(path, &document, true, || {});
        saver.set_aside();
        assert!(saver.finish());
        let kept = fs::read_to_string(folder.0.join("workspace.backup-1.json"));
        assert_eq!(kept.unwrap(), "unread");
        assert_eq!(load(&folder.file()).document, document);
    }

    #[test]
    fn nothing_is_set_aside_where_the_path_no_longer_leads() {
        use std::os::unix::fs::symlink;
        // A folder on the way changes its target, or the file does.
        for name in ["workspace.json", "link.json"] {
            let folder = Folder::new(&format!("retargeted-{name}"));
            let [old, new, current] = ["old", "new", "current"].map(|it| folder.0.join(it));
            fs::create_dir(&old).unwrap();
            fs::create_dir(&new).unwrap();
            symlink("old", &current).unwrap();
            fs::write(old.join("workspace.json"), "theirs").unwrap();
            fs::write(new.join("workspace.json"), "unrelated").unwrap();
            let (config, link, target) = if name == "workspace.json" {
                (current.join(name), current.clone(), "new")
            } else {
                let link = folder.0.join(name);
                symlink("old/workspace.json", &link).unwrap();
                (link.clone(), link, "new/workspace.json")
            };
            let mut saver = Saver::new(config, &Document::default(), true, || {});
            let lock = File::create(old.join(LOCK_FILE)).unwrap();
            lock.lock().unwrap();
            saver.set_aside();
            // Time to get as far as waiting for the lock.
            std::thread::sleep(Duration::from_millis(300));
            fs::remove_file(&link).unwrap();
            symlink(target, &link).unwrap();
            drop(lock);

            assert!(!saver.finish(), "{name}");
            assert_eq!(saver.take_moved(), None, "{name}");
            let held = |folder: &Path| fs::read_to_string(folder.join("workspace.json")).ok();
            assert_eq!(held(&old).as_deref(), Some("theirs"), "{name}");
            assert_eq!(held(&new).as_deref(), Some("unrelated"), "{name}");
            let files = |folder| fs::read_dir(folder).unwrap().count();
            assert_eq!((files(&old), files(&new)), (1, 1), "{name}");
        }
    }

    #[test]
    fn a_file_that_was_set_aside_is_named_where_it_really_is() {
        let folder = Folder::new("really");
        let real = folder.0.join("real");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink("real", folder.0.join("alias")).unwrap();
        fs::write(real.join("workspace.json"), "theirs").unwrap();
        let config = folder.0.join("alias/workspace.json");
        let mut saver = Saver::new(config, &Document::default(), true, || {});
        saver.set_aside();
        assert!(saver.finish());
        // The link may lead elsewhere later, and the name would not find the file then.
        let kept = fs::canonicalize(&real)
            .unwrap()
            .join("workspace.backup-1.json");
        assert_eq!(saver.take_moved(), Some(Kept::SetAside(kept.clone())));
        assert_eq!(fs::read_to_string(kept).unwrap(), "theirs");
    }

    #[test]
    fn only_a_regular_file_serves_as_the_lock() {
        let folder = Folder::new("pipe-lock");
        let lock = folder.0.join(LOCK_FILE);
        let made = std::process::Command::new("mkfifo").arg(&lock).status();
        assert!(made.unwrap().success());
        // With a reader, a pipe can be opened for writing and locked.
        let _reader = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&lock)
            .unwrap();
        let mut saver = folder.saver(&Document::default(), false);
        saver.save_now();
        assert!(!saver.finish());
        let error = saver.take_error().unwrap_or_default();
        assert!(error.contains("not a regular file"), "{error}");
        assert!(fs::symlink_metadata(&lock).is_ok(), "the pipe is gone");
        assert!(!folder.file().exists());
    }

    #[test]
    fn one_bad_layout_does_not_affect_the_others() {
        let mut document = Document::default();
        document.add("Good", builtin("Stereo").unwrap());
        let mut value: Value = serde_json::from_str(&document.to_json()).unwrap();
        value["layouts"][0]["draft"] = json!("nonsense");
        let layouts = value["layouts"].as_array_mut().unwrap();
        layouts.push(json!({ "name": "Bad", "saved": 5 }));

        let mut issues = Vec::new();
        let restored = Document::parse(&value.to_string(), &mut issues).unwrap();
        assert_eq!(restored, document);
        let expected = ["the draft layout \"Overview\"", "the saved layout \"Bad\""];
        assert_eq!(issues, expected);
    }

    /// A folder of its own for one test, removed at the end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("klangbild-{name}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }

        fn file(&self) -> PathBuf {
            self.0.join("workspace.json")
        }

        fn saver(&self, document: &Document, protected: bool) -> Saver {
            Saver::new(self.file(), document, protected, || {})
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
        let started = std::time::Instant::now();
        loop {
            if let Some(found) = check() {
                return found;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "took too long");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn undo_and_redo_are_saved_without_another_change() {
        let mut windows = Document::default();
        windows.switch("Two windows").unwrap();
        let mut layout = builtin("Two windows").unwrap();
        let id = layout.windows[1].space.panels()[0].id;
        layout.windows[1].space.shift(id, Side::Left);
        windows.record(layout);
        let mut light = Document::default();
        light.settings.appearance.theme = ThemeChoice::Light;

        for (name, changed) in [("theme", light), ("windows", windows)] {
            let folder = Folder::new(name);
            let mut start = changed.clone();
            start.reset_layout();
            start.settings = Settings::default();
            let mut history = History::new(start.clone());
            let mut saver = folder.saver(&start, false);
            saver.record(&mut history, &changed);
            saver.flush();
            wait_for(|| saver.is_clean().then_some(()));
            assert_eq!(load(&folder.file()).document, changed);

            let undone = history.undo(None).unwrap().0;
            saver.record(&mut history, &undone);
            saver.finish();
            assert_eq!(load(&folder.file()).document, start, "undo: {name}");

            // As after another start, which reads what it may replace.
            let mut saver = folder.saver(&load(&folder.file()).document, false);
            let redone = history.redo(None).unwrap().0;
            saver.record(&mut history, &redone);
            saver.finish();
            assert_eq!(load(&folder.file()).document, changed, "redo: {name}");
        }
    }

    #[test]
    fn undo_covers_the_list_of_closed_panels() {
        use crate::workspace::Workspace;
        let mut document = Document::default();
        let mut workspace = Workspace::default();
        workspace.apply(&document.current().working());
        let mut history = History::new(document.clone());
        let count = workspace.panels().count();
        let id = workspace.windows[0].focused().unwrap();
        workspace.close_panel(1, id);
        document.record(workspace.capture());
        document.closed.clone_from(&workspace.closed);
        assert_eq!(history.commit(&document), Change::Step);

        // The factory layout is built anew, so its panels cannot be recognised by their ids.
        let undone = history.undo(None).unwrap().0;
        workspace.apply(&undone.current().working());
        workspace.closed.clone_from(&undone.closed);
        assert_eq!(workspace.panels().count(), count);
        assert!(workspace.reopen(1).is_err());

        let redone = history.redo(None).unwrap().0;
        workspace.apply(&redone.current().working());
        workspace.closed.clone_from(&redone.closed);
        assert_eq!(workspace.reopen(1), Ok(1));
        assert_eq!(workspace.panels().count(), count);
    }

    #[test]
    fn failed_saves_are_reported_and_tried_again() {
        let folder = Folder::new("failed");
        let obstacle = folder.file();
        fs::create_dir(&obstacle).unwrap();
        let mut document = Document::default();
        let mut history = History::new(document.clone());
        let mut saver = folder.saver(&document, false);
        document.settings.appearance.scale = 1.5;
        saver.record(&mut history, &document);
        saver.flush();
        wait_for(|| saver.take_error());
        assert!(!saver.is_settled());
        let files = || fs::read_dir(&folder.0).unwrap().count();
        assert_eq!(files(), 1, "only the obstacle, nothing temporary");

        fs::remove_dir(&obstacle).unwrap();
        saver.flush();
        wait_for(|| saver.is_clean().then_some(()));
        assert_eq!(load(&folder.file()).document, document);

        // Leaving tries once more as well.
        fs::remove_file(&obstacle).unwrap();
        fs::create_dir(&obstacle).unwrap();
        document.settings.appearance.scale = 1.2;
        saver.record(&mut history, &document);
        saver.flush();
        wait_for(|| saver.take_error());
        assert!(!saver.is_clean(), "an old success is no success");
        fs::remove_dir(&obstacle).unwrap();
        assert!(saver.finish());
        assert_eq!(load(&folder.file()).document, document);

        fs::remove_file(&obstacle).unwrap();
        fs::create_dir(&obstacle).unwrap();
        let mut saver = folder.saver(&Document::default(), false);
        saver.record(&mut history, &document);
        assert!(!saver.finish(), "the last attempt tells that it failed");
    }

    #[test]
    fn writers_at_the_same_moment_do_not_lose_a_state_unnoticed() {
        let folder = Folder::new("together");
        let path = folder.file();
        let start = Document::default().to_json();
        for trial in 0..100 {
            fs::write(&path, &start).unwrap();
            // Two instances that loaded the same file and changed it in different ways.
            let writer = |name: &str| {
                let mut document = load(&path).document;
                let mut history = History::new(document.clone());
                let mut saver = folder.saver(&document, false);
                document.add(name, edited());
                saver.record(&mut history, &document);
                saver
            };
            let (mut a, mut b) = (writer("Personal"), writer("Studio"));
            a.flush();
            b.flush();
            let (saved_a, saved_b) = (a.finish(), b.finish());
            assert!(saved_a != saved_b, "{trial}: {saved_a} {saved_b}");
            let (winner, loser) = if saved_a {
                ("Personal", &b)
            } else {
                ("Studio", &a)
            };
            assert_eq!(load(&path).document.current().name, winner, "{trial}");
            assert!(loser.is_protected(), "{trial}");
            assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1, "{trial}");
        }
    }

    #[test]
    fn only_what_can_be_read_again_is_written() {
        // Close to the largest layout there can be.
        let mut layout = builtin("Metering").unwrap();
        let spectrograms = (0..48).map(|_| Panel::new(View::new(Kind::Spectrogram)));
        layout.windows[0].space.root = Some(Node::tabs(spectrograms.collect()));
        let mut document = Document::default();
        document.add("Copy", layout.clone());
        let size = document.to_json().len();
        for _ in 0..MAX_FILE as usize * 95 / 100 / size {
            document.add("Copy", layout.clone());
        }
        let refused = loop {
            let before = document.clone();
            if let Err(refused) = document.try_add("Copy", layout.clone()) {
                assert_eq!(document, before, "a refusal changes nothing");
                break refused;
            }
            assert!(document.layouts.len() < 1000);
        };
        assert_eq!(refused, TOO_LARGE);
        // As the version before the later layout would have written it, to the byte.
        assert!(
            LATER
                .iter()
                .all(|name| !document.to_json().contains(&format!("\"{name}\"")))
        );

        // The largest accepted state survives.
        let folder = Folder::new("largest");
        let mut history = History::new(Document::default());
        let mut saver = folder.saver(&Document::default(), false);
        saver.record(&mut history, &document);
        assert!(saver.finish());
        let size = fs::metadata(folder.file()).unwrap().len();
        assert!(size <= MAX_FILE && size > MAX_FILE * 9 / 10, "{size}");
        let loaded = load(&folder.file());
        assert!(!loaded.protected && loaded.notice.is_none());
        assert_eq!(loaded.document, document);

        // Drafts can grow beyond the limit without a new layout. The last good file stays.
        let mut larger = document.clone();
        for _ in 0..3 {
            larger.add("Copy", layout.clone());
        }
        let mut saver = folder.saver(&loaded.document, false);
        saver.record(&mut history, &larger);
        saver.flush();
        assert!(wait_for(|| saver.take_error()).contains("4 MB"));
        assert_eq!(load(&folder.file()).document, document);
        // Undoing the change is a way out.
        saver.record(&mut history, &document);
        assert!(saver.finish());
        assert_eq!(load(&folder.file()).document, document);
    }

    #[test]
    fn nothing_that_exists_is_used_as_a_temporary_file() {
        let folder = Folder::new("occupied");
        // The name that every version so far used, and the next ones of this version.
        let mut occupied = vec![folder.0.join("workspace.json.partial")];
        let (probe, _) = create_partial(&folder.0).unwrap();
        let name = probe.file_name().unwrap().to_str().unwrap().to_owned();
        let number: u64 = name.rsplit(['-', '.']).nth(1).unwrap().parse().unwrap();
        let prefix = &name[..name.rfind('-').unwrap()];
        for next in number + 1..number + 200 {
            occupied.push(folder.0.join(format!("{prefix}-{next}.partial")));
        }
        let made = std::process::Command::new("mkfifo")
            .args(&occupied)
            .status();
        assert!(made.unwrap().success());

        let mut document = Document::default();
        let mut history = History::new(document.clone());
        let mut saver = folder.saver(&document, false);
        document.settings.appearance.scale = 1.5;
        saver.record(&mut history, &document);
        let (sender, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || sender.send(saver.finish()));
        let finished = finished.recv_timeout(Duration::from_secs(5));
        assert_eq!(
            finished,
            Ok(true),
            "a pipe without a reader holds nobody up"
        );
        assert!(fs::symlink_metadata(folder.file()).unwrap().is_file());
        assert_eq!(load(&folder.file()).document, document);
        assert!(occupied.iter().all(|path| path.exists()));
    }

    #[test]
    fn a_layout_that_was_undone_before_it_was_written_is_not_announced() {
        let folder = Folder::new("skipped");
        let (wrote, writes) = std::sync::mpsc::channel();
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let mut document = Document::default();
        let mut history = History::new(document.clone());
        let mut saver = Saver::new(folder.file(), &document, false, move || {
            let _ = wrote.send(());
            let _ = gate.recv_timeout(Duration::from_secs(5));
        });
        document.settings.appearance.scale = 1.5;
        saver.record(&mut history, &document);
        saver.flush();
        // The saver is held up after its first write, so the next state is skipped.
        writes.recv_timeout(Duration::from_secs(5)).unwrap();
        let layout = edited();
        document.add("Kept", layout.clone());
        saver.record(&mut history, &document);
        assert_eq!(saver.holds("Kept", &layout), None);
        document.add("Discarded", layout.clone());
        saver.record(&mut history, &document);
        saver.flush();
        let undone = history.undo(None).unwrap().0;
        saver.record(&mut history, &undone);
        saver.flush();
        release.send(()).unwrap();
        release.send(()).unwrap();
        wait_for(|| saver.is_clean().then_some(()));
        assert_eq!(saver.holds("Kept", &layout), Some(true));
        assert_eq!(saver.holds("Discarded", &layout), Some(false));
        assert_eq!(
            saver.holds("Kept", &builtin("Stereo").unwrap()),
            Some(false)
        );
        assert_eq!(load(&folder.file()).document.current().name, "Kept");
    }

    #[test]
    fn only_the_newest_state_waits() {
        let folder = Folder::new("newest");
        let mut document = Document::default();
        let mut history = History::new(document.clone());
        let mut saver = folder.saver(&document, false);
        for step in 1..=200 {
            document.settings.appearance.scale = 1.0 + step as f32 / 1000.0;
            saver.record(&mut history, &document);
        }
        assert!(saver.shared.0.lock().unwrap().newest == 200);
        saver.finish();
        assert_eq!(load(&folder.file()).document, document);
    }

    #[test]
    fn files_that_cannot_be_read_are_never_replaced_silently() {
        // Too large to read, so nothing could be kept.
        let folder = Folder::new("large");
        let file = File::create(folder.file()).unwrap();
        file.set_len(MAX_FILE + 1).unwrap();
        let loaded = load(&folder.file());
        assert!(loaded.protected && !loaded.first_run);
        let mut document = loaded.document;
        let mut history = History::new(document.clone());
        let mut saver = folder.saver(&document, true);
        document.settings.appearance.scale = 1.5;
        saver.record(&mut history, &document);
        assert!(
            saver.take_error().is_some(),
            "a change that is not saved is an error"
        );
        saver.flush();
        assert!(saver.take_error().is_some(), "and so is a refused save");
        saver.finish();
        assert_eq!(fs::metadata(folder.file()).unwrap().len(), MAX_FILE + 1);

        // Only an explicit answer moves it, and even then nothing is lost.
        let mut saver = folder.saver(&Document::default(), true);
        saver.record(&mut history, &document);
        saver.set_aside();
        saver.finish();
        assert_eq!(load(&folder.file()).document, document);
        let kept = folder.0.join("workspace.backup-1.json");
        assert_eq!(fs::metadata(kept).unwrap().len(), MAX_FILE + 1);
    }

    /// Ours, with an entry that saving drops.
    const LOSSY: &str =
        r#"{"settings":{},"version":2,"layouts":[],"current":"Overview","notes":"mine"}"#;

    /// Whether a numbered copy, a file of its own, holds exactly these bytes.
    fn is_copy(path: &Path, bytes: &str) -> bool {
        fs::symlink_metadata(path).is_ok_and(|data| data.is_file() && data.nlink() == 1)
            && fs::read(path).is_ok_and(|kept| kept == bytes.as_bytes())
    }

    #[test]
    fn a_copy_that_is_gone_by_the_first_save_is_made_again() {
        use std::os::unix::fs::symlink;
        type Disturb = fn(&Path, &Path);
        // Whether the first name is free again for the new copy.
        let cases: [(&str, bool, Disturb); 5] = [
            ("moved-back", true, |copy, file| {
                fs::rename(copy, file).unwrap();
            }),
            ("removed", true, |copy, _| fs::remove_file(copy).unwrap()),
            ("changed", false, |copy, _| {
                fs::write(copy, "other").unwrap()
            }),
            ("another-name", false, |copy, file| {
                fs::remove_file(copy).unwrap();
                fs::hard_link(file, copy).unwrap();
            }),
            ("a-link", false, |copy, file| {
                fs::remove_file(copy).unwrap();
                symlink(file, copy).unwrap();
            }),
        ];
        for ((name, same, disturb), link) in cases
            .into_iter()
            .flat_map(|case| [false, true].map(|link| (case, link)))
        {
            let folder = Folder::new(&format!("gone-{name}-{link}"));
            let mut file = folder.file();
            if link {
                symlink("theirs.json", &file).unwrap();
                file = folder.0.join("theirs.json");
            }
            fs::write(&file, LOSSY).unwrap();
            let loaded = load(&folder.file());
            let [first, second] =
                [1, 2].map(|it| folder.0.join(format!("workspace.backup-{it}.json")));
            assert!(is_copy(&first, LOSSY), "{name}, link {link}");
            let mut saver = folder.saver(&loaded.document, loaded.protected);
            disturb(&first, &file);

            let mut changed = loaded.document.clone();
            changed.settings.appearance.scale = 1.2;
            saver.record(&mut History::new(loaded.document), &changed);
            assert!(saver.finish(), "{name}, link {link}");
            assert_eq!(load(&folder.file()).document, changed);
            let kept = if same { &first } else { &second };
            assert!(is_copy(kept, LOSSY), "{name}, link {link}");
            // Only a name that was not told at the start is news.
            let told = (!same).then(|| Kept::CopiedAgain(second.clone()));
            assert_eq!(saver.take_moved(), told, "{name}, link {link}");
        }
    }

    #[test]
    fn nothing_is_replaced_while_no_copy_can_be_made() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        for aside in [false, true] {
            // Copies go next to the link, settings are written where it leads.
            let folder = Folder::new(&format!("no-room-{aside}"));
            let dots = folder.0.join("dots");
            fs::create_dir(&dots).unwrap();
            let theirs = dots.join("theirs.json");
            fs::write(&theirs, LOSSY).unwrap();
            symlink("dots/theirs.json", folder.file()).unwrap();
            let loaded = load(&folder.file());
            let mut saver = folder.saver(&loaded.document, loaded.protected);
            let copy = folder.0.join("workspace.backup-1.json");
            fs::remove_file(&copy).unwrap();
            let allow = |mode| {
                fs::set_permissions(&folder.0, fs::Permissions::from_mode(mode)).unwrap();
            };

            allow(0o500);
            saver.save_now();
            let error = wait_for(|| {
                let saved = saver.is_clean().then(|| "it was saved".to_owned());
                saver.take_error().or(saved)
            });
            assert!(error.contains("copy"), "{error}");
            assert!(saver.is_protected());
            assert_eq!(fs::read_to_string(&theirs).unwrap(), LOSSY);

            let kept = if aside {
                // Moving the file away keeps the original, so nothing else is needed.
                saver.set_aside();
                dots.join("theirs.backup-1.json")
            } else {
                allow(0o700);
                saver.save_now();
                copy
            };
            wait_for(|| saver.is_clean().then_some(()));
            allow(0o700);
            assert!(is_copy(&kept, LOSSY), "aside {aside}");

            // The duty ended with that.
            fs::remove_file(&kept).unwrap();
            saver.save_now();
            assert!(saver.finish());
            assert!(!kept.exists());
        }
    }

    #[test]
    fn a_name_without_room_for_a_copy_gets_a_short_one() {
        let folder = Folder::new("long");
        // Too long for a file name once the backup number is added.
        let path = folder.0.join(format!("{}.json", "x".repeat(245)));
        let [first, second] = [1, 2].map(|it| folder.0.join(format!("klangbild.backup-{it}.json")));
        fs::write(&path, LOSSY).unwrap();
        for _ in 0..3 {
            let loaded = load(&path);
            assert!(!loaded.protected, "{:?}", loaded.notice);
            let said = loaded.notice.unwrap();
            assert!(said.contains(first.to_str().unwrap()), "{said}");
        }
        assert!(is_copy(&first, LOSSY));
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 2);

        // Setting aside finds a name too, and takes no existing one.
        fs::write(&path, "theirs").unwrap();
        let mut saver = Saver::new(path, &Document::default(), true, || {});
        saver.set_aside();
        assert!(saver.finish(), "{:?}", saver.take_error());
        let kept = fs::canonicalize(&second).unwrap();
        assert_eq!(saver.take_moved(), Some(Kept::SetAside(kept)));
        assert!(is_copy(&second, "theirs") && is_copy(&first, LOSSY));
    }

    #[test]
    fn a_missing_backup_protects_the_original() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new("nobackup");
        fs::write(folder.file(), LOSSY).unwrap();
        let allow = |mode| {
            fs::set_permissions(&folder.0, fs::Permissions::from_mode(mode)).unwrap();
        };
        allow(0o500);
        let loaded = load(&folder.file());
        allow(0o700);
        assert!(loaded.protected);
        assert!(loaded.notice.unwrap().ends_with(PROTECTED));
    }

    #[test]
    fn imports_neither_block_nor_read_without_limit() {
        let folder = Folder::new("import");
        let pipe = folder.0.join("pipe.json");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let large = folder.0.join("large.json");
        File::create(&large).unwrap().set_len(1 << 40).unwrap();
        let (sender, answers) = std::sync::mpsc::channel();
        let paths = [pipe.clone(), large, folder.0.clone()];
        std::thread::spawn(move || {
            for path in paths {
                sender.send(import_file(&path).is_err()).unwrap();
            }
        });
        for _ in 0..3 {
            assert_eq!(answers.recv_timeout(Duration::from_secs(5)), Ok(true));
        }
        assert!(load(&pipe).protected, "settings are read the same way");
    }

    #[test]
    fn missing_entries_are_not_worth_a_notice() {
        for text in [
            "{}",
            r#"{ "settings": { "appearance": { "theme": "light" } } }"#,
            r#"{ "current": "Stereo", "layouts": [{ "name": "Stereo", "builtin": true }] }"#,
            r#"{ "layouts": [{ "name": "Mine", "saved": { "windows": [
                 { "root": { "split": "row", "first": { "tabs": [{ "kind": "mel" }] },
                             "second": { "tabs": [{ "kind": "scope", "settings": {} }] } },
                   "floating": [{ "root": { "tabs": [{ "kind": "meters" }] } }] },
                 { "root": { "tabs": [{ "kind": "stereo" }] } } ] } }] }"#,
        ] {
            let mut issues = Vec::new();
            Document::parse(&settings_with(text), &mut issues).unwrap();
            assert!(issues.is_empty(), "{text}: {issues:?}");
        }

        for text in [
            r#"{ "settings": { "appearance": { "theme": null } } }"#,
            r#"{ "current": "Gone" }"#,
            r#"{ "layouts": [{ "name": "Stereo", "builtin": true, "draft": 5 }] }"#,
        ] {
            let mut issues = Vec::new();
            Document::parse(&settings_with(text), &mut issues).unwrap();
            assert_eq!(issues.len(), 1, "{text}: {issues:?}");
        }
    }

    #[test]
    fn drafts_survive_switching_until_saved_or_reset() {
        let mut document = Document::default();
        document.record(edited());
        assert!(document.current().is_modified());
        assert!(!document.save(), "built-in layouts are read-only");

        document.switch("Stereo").unwrap();
        assert!(!document.current().is_modified());
        assert_eq!(document.switch("Overview"), Some(edited()));
        document.reset_layout();
        assert!(!document.current().is_modified());

        document.add("Mine", edited());
        document.record(builtin("Stereo").unwrap());
        assert!(document.current().is_modified());
        assert!(document.save());
        assert_eq!(document.reset_layout(), builtin("Stereo").unwrap());
    }

    #[test]
    fn names_stay_unique() {
        let mut document = Document::default();
        assert_eq!(document.add("Overview", edited()), "Overview 2");
        assert_eq!(document.add("  ", edited()), "My layout");
        assert_eq!(document.rename("My layout").unwrap(), "My layout");
        assert_eq!(document.rename("Stereo").unwrap(), "Stereo 2");
        document.delete().unwrap();
        assert_eq!(document.current().name, "Overview");
        assert_eq!(document.rename("X"), None);
        assert_eq!(document.delete(), None);
    }

    #[test]
    fn undo_covers_settings_layouts_and_deletion() {
        let mut document = Document::default();
        let mut history = History::new(document.clone());

        document.settings.appearance.scale = 1.5;
        assert_eq!(history.commit(&document), Change::Step);
        document.record(edited());
        assert_eq!(history.commit(&document), Change::Step);
        document.add("Mine", edited());
        history.commit(&document);
        document.delete();
        history.commit(&document);

        assert_eq!(history.undo(None).unwrap().0.current().name, "Mine");
        history.undo(None);
        let undone = history.undo(None).unwrap().0;
        assert!(!undone.current().is_modified());
        assert_eq!(undone.settings.appearance.scale, 1.5);
        assert_eq!(history.undo(None).unwrap().0, Document::default());
        assert!(history.undo(None).is_none());
        assert_eq!(history.redo(None).unwrap().0.settings.appearance.scale, 1.5);

        let mut branched = Document::default();
        branched.settings.appearance.scale = 0.8;
        history.commit(&branched);
        assert!(!history.can_redo());
    }

    #[test]
    fn window_sizes_are_saved_but_are_not_undo_steps() {
        let mut document = Document::default();
        let mut history = History::new(document.clone());
        let mut layout = builtin("Overview").unwrap();
        layout.windows[0].size = [900.0, 500.0];
        document.record(layout);
        assert_eq!(history.commit(&document), Change::Minor);
        assert!(!document.current().is_modified());
        assert!(!history.can_undo());
        assert_eq!(document.current().working().windows[0].size, [900.0, 500.0]);
    }

    #[test]
    fn an_import_keeps_the_proportions_or_is_refused() {
        use crate::{
            layout::{Axis, Kind, Node, View},
            settings::Choice as _,
            workspace::Workspace,
        };
        let group = |index: usize| {
            let kind = Kind::ALL[index % Kind::ALL.len()];
            Node::tabs(vec![Panel::new(View::new(kind))])
        };
        let mut accepted = Vec::new();
        for (ratio, splits) in [
            (0.05, 40),
            (0.5, 9),
            (0.2, 9),
            (0.8, 9),
            (0.7, 20),
            (0.95, 40),
            (0.02, 47),
        ] {
            let row = (1..=splits).fold(group(0), |row, index| {
                Node::split(Axis::Row, ratio, row, group(index))
            });
            let mut layout = builtin("Stereo").unwrap();
            layout.windows[0].space.root = Some(row);
            let wanted = layout.windows[0].space.shares();

            let mut issues = Vec::new();
            let Ok((name, layout)) = import(&export("Deep", &layout), &mut issues) else {
                continue;
            };
            assert!(issues.is_empty(), "{ratio}: {issues:?}");
            let mut document = Document::default();
            document.add(&name, layout);
            let mut workspace = Workspace::default();
            workspace.apply(&document.current().working());
            let shown = workspace.windows[0].space().shares();
            assert_eq!(shown.len(), wanted.len());
            for (shown, wanted) in shown.iter().zip(&wanted) {
                assert_eq!(shown.0, wanted.0);
                let error = (shown.1 / wanted.1 - 1.0).abs();
                assert!(error < 0.01, "{ratio} x {splits}: {shown:?} for {wanted:?}");
            }
            accepted.push((ratio, splits));
        }
        for wanted in [(0.5, 9), (0.2, 9), (0.8, 9)] {
            assert!(accepted.contains(&wanted), "{wanted:?} fits: {accepted:?}");
        }
    }

    #[test]
    fn exported_layouts_can_be_imported() {
        let text = export("Studio", &edited());
        let (name, layout) = import(&text, &mut Vec::new()).unwrap();
        assert_eq!((name.as_str(), layout), ("Studio", edited()));
        assert!(import("[]", &mut Vec::new()).is_err());
        assert!(import(&Document::default().to_json(), &mut Vec::new()).is_err());
    }

    #[test]
    fn an_unknown_builtin_is_converted_with_an_exact_backup_and_keeps_custom_edits() {
        // Model the older reader with a name this reader does not know. It shares the
        // historical unknown-built-in branch: promote the draft to both saved and working.
        let folder = Folder::new("unknown-builtin");
        let mut document = Document::default();
        let mut draft = builtin("Mix").unwrap();
        draft.locked = true;
        draft.windows[0].size = [721.0, 481.0];
        document.add("Studio", draft.clone());
        document.settings.appearance.scale = 1.25;
        let mut value = serde_json::to_value(&document).unwrap();
        value["current"] = json!("Future layout");
        value["layouts"].as_array_mut().unwrap().push(json!({
            "name": "Future layout", "builtin": true, "draft": draft,
        }));
        let original = value.to_string();
        let file = folder.file();
        fs::write(&file, &original).unwrap();
        let loaded = load(&file);
        assert!(!loaded.protected && loaded.notice.is_some());
        let backup = folder.0.join("workspace.backup-1.json");
        assert_eq!(fs::read_to_string(&backup).unwrap(), original);
        let converted = loaded.document.current();
        assert_eq!(converted.name, "Future layout");
        assert!(!converted.builtin);
        assert_eq!(converted.saved(), draft);
        assert_eq!(converted.working(), draft);
        assert_eq!(loaded.document.settings.appearance.scale, 1.25);

        let mut history = History::new(loaded.document.clone());
        let mut saver = folder.saver(&loaded.document, false);
        let mut changed = loaded.document.clone();
        changed.settings.appearance.scale = 1.5;
        saver.record(&mut history, &changed);
        assert!(saver.finish());
        assert_eq!(load(&file).document, changed);
        assert_eq!(fs::read_to_string(backup).unwrap(), original);

        // On upgrade a genuine personal layout called Mix must not be reclassified,
        // even when its contents match a known built-in's edited draft.
        let mut converted = value;
        let last = converted["layouts"]
            .as_array_mut()
            .unwrap()
            .last_mut()
            .unwrap();
        *last = json!({ "name": "Mix", "builtin": false, "saved": draft, "draft": draft });
        converted["current"] = json!("Mix");
        let mut issues = Vec::new();
        let upgraded = Document::parse(&converted.to_string(), &mut issues).unwrap();
        assert!(issues.is_empty());
        assert!(!upgraded.current().builtin);
        assert_eq!(upgraded.current().working(), draft);
        assert_eq!(upgraded.settings.appearance.scale, 1.25);
    }

    #[test]
    fn a_layout_of_the_user_comes_before_a_later_built_in_one() {
        let own = |name: &str, kind| {
            let layout = Layout {
                locked: false,
                windows: builtin("Metering").unwrap().windows,
            };
            let mut layout = layout;
            layout.windows[0].space = crate::layout::Space::single(Panel::new(View::new(kind)));
            json!({ "name": name, "builtin": false, "saved": layout, "draft": null })
        };
        let file = |current: &str, more: Vec<Value>| {
            let known = BUILTIN.iter().filter(|name| !LATER.contains(name));
            let known = known.map(|name| json!({ "name": name, "builtin": true, "draft": null }));
            let settings = serde_json::to_value(Settings::default()).unwrap();
            json!({
                "version": 2, "settings": settings, "current": current,
                "layouts": known.chain(more).collect::<Vec<_>>(),
            })
        };
        let read = |value: &Value| {
            let mut issues = Vec::new();
            let document = Document::parse(&value.to_string(), &mut issues).unwrap();
            assert!(issues.is_empty(), "{issues:?}");
            document
        };
        let names = |document: &Document| -> Vec<String> {
            let names = document.layouts[5..].iter();
            names.map(|layout| layout.name.clone()).collect()
        };

        // A file of an earlier version: every place and shortcut stays, and nothing is written.
        let old = file("Mix", vec![own("Mix", Kind::Mel), own("Live", Kind::Scope)]);
        let mut document = read(&old);
        assert_eq!(
            names(&document),
            ["Mix", "Live", "Bass", "Master", "File audit", "Tile"]
        );
        assert_eq!(document.current().name, "Mix");
        assert_eq!(
            serde_json::from_str::<Value>(&document.to_json()).unwrap(),
            old
        );
        document.add("New", builtin("Stereo").unwrap());
        let later = ["Bass", "Master", "File audit", "Tile"];
        assert_eq!(names(&document)[..3], ["Mix", "Live", "New"]);
        assert_eq!(names(&document)[3..], later);
        assert_eq!(
            names(&read(&serde_json::from_str(&document.to_json()).unwrap())),
            names(&document)
        );
        assert!(document.delete().is_some());
        assert_eq!(names(&document)[..2], ["Mix", "Live"]);
        assert_eq!(names(&document)[2..], later);

        // One that already has the name keeps it, with everything in it.
        let old = file(
            "Bass",
            vec![own("Bass", Kind::Meters), own("Mix", Kind::Mel)],
        );
        let mut document = read(&old);
        assert_eq!(
            names(&document),
            ["Bass", "Mix", "Master", "File audit", "Tile"]
        );
        assert!(!document.current().builtin);
        let kinds = document.current().working().panels()[0].view.kind();
        assert_eq!(kinds, Kind::Meters);
        assert_eq!(
            serde_json::from_str::<Value>(&document.to_json()).unwrap(),
            old
        );
        // Under another name, it makes room for the built-in one at the next start.
        document.rename("Low end");
        let next = read(&serde_json::from_str(&document.to_json()).unwrap());
        assert_eq!(names(&next)[..3], ["Low end", "Mix", "Bass"]);
        assert_eq!(next.current().name, "Low end");

        // Changes to the built-in one are kept, and it can be the current one.
        let mut document = Document::default();
        let mut layout = document.switch("Bass").unwrap();
        assert_eq!(
            layout
                .panels()
                .iter()
                .map(|it| it.view.kind())
                .collect::<Vec<_>>(),
            [Kind::Waveform, Kind::Spectrogram, Kind::Bass]
        );
        let same = read(&serde_json::from_str(&document.to_json()).unwrap());
        assert_eq!((same.current().name.as_str(), &same), ("Bass", &document));
        layout.locked = true;
        document.record(layout);
        document.add("Mix", builtin("Stereo").unwrap());
        document.switch("Bass");
        let same = read(&serde_json::from_str(&document.to_json()).unwrap());
        assert_eq!(same, document);
        assert!(same.current().working().locked && same.current().builtin);
        assert_eq!(names(&same)[..3], ["Mix 2", "Bass", "Mix"]);
    }
}
