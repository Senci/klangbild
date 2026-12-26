//! The saved state: settings and named layouts, with undo and a versioned file format.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread::JoinHandle,
    time::Duration,
};

use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    layout::{BUILTIN, Layout, builtin},
    lenient,
    settings::Settings,
};

pub const VERSION: u64 = 2;
const UNDO_STEPS: usize = 100;
const MAX_NAME: usize = 40;

/// A named layout. Changes collect in `draft` until they are saved or reset, so switching away
/// never loses them.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NamedLayout {
    pub name: String,
    pub builtin: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    saved: Option<Layout>,
    draft: Option<Layout>,
}

impl NamedLayout {
    fn factory(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            builtin: true,
            saved: None,
            draft: None,
        }
    }

    pub fn saved(&self) -> Layout {
        match &self.saved {
            Some(layout) => layout.clone(),
            None => builtin(&self.name).expect("only built-in layouts have no saved copy"),
        }
    }

    pub fn working(&self) -> Layout {
        self.draft.clone().unwrap_or_else(|| self.saved())
    }

    pub fn is_modified(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| draft.arrangement() != self.saved().arrangement())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Document {
    version: u64,
    pub settings: Settings,
    current: String,
    pub layouts: Vec<NamedLayout>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: VERSION,
            settings: Settings::default(),
            current: BUILTIN[0].to_owned(),
            layouts: BUILTIN.map(NamedLayout::factory).to_vec(),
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
        let current = self.current_mut();
        current.draft = (layout != current.saved()).then_some(layout);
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
            current.saved = Some(draft);
        }
        true
    }

    pub fn reset_layout(&mut self) -> Layout {
        let current = self.current_mut();
        current.draft = None;
        current.saved()
    }

    /// Adds a layout under a free name and makes it current.
    pub fn add(&mut self, name: &str, layout: Layout) -> String {
        let name = self.free_name(name, None);
        self.layouts.push(NamedLayout {
            name: name.clone(),
            builtin: false,
            saved: Some(layout),
            draft: None,
        });
        self.current = name.clone();
        name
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

    /// Reads a saved document. Invalid parts fall back one by one and are named in `issues`.
    pub fn parse(text: &str, issues: &mut Vec<String>) -> Result<Self, String> {
        let value: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
        let value = migrate(value)?;

        let settings = value.get("settings").unwrap_or(&Value::Null);
        let settings = if settings.is_null() {
            Settings::default()
        } else {
            lenient::read(settings, issues)
        };
        let mut document = Self {
            settings,
            ..Self::default()
        };
        let entries = value.get("layouts").and_then(Value::as_array);
        for entry in entries.into_iter().flatten() {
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
            let is_builtin = entry.get("builtin").and_then(Value::as_bool) == Some(true);
            if is_builtin && let Some(index) = BUILTIN.iter().position(|other| *other == name) {
                document.layouts[index].draft = draft;
            } else if let Some(saved) = saved.or_else(|| draft.clone()) {
                document.add(name, saved);
                document.current_mut().draft = draft;
            }
        }
        // Adding layouts changed it.
        document.current = BUILTIN[0].to_owned();
        if let Some(current) = value.get("current") {
            let mut layouts = document.layouts.iter();
            match layouts.find(|layout| current.as_str() == Some(&layout.name)) {
                Some(layout) => document.current = layout.name.clone(),
                None => issues.push("the current layout".to_owned()),
            }
        }
        Ok(document)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("settings serialize to JSON")
    }

    /// The parts that undo restores and that count as a change.
    fn comparable(&self) -> Self {
        let mut document = self.clone();
        for layout in &mut document.layouts {
            let changed = layout.is_modified();
            layout.saved = layout.saved.as_ref().map(Layout::arrangement);
            layout.draft = layout
                .draft
                .as_ref()
                .filter(|_| changed)
                .map(Layout::arrangement);
        }
        document
    }
}

/// Upgrades older files step by step.
fn migrate(mut value: Value) -> Result<Value, String> {
    let Some(version) = value.get("version") else {
        // Written by hand, so most likely for this version.
        return Ok(value);
    };
    match version.as_u64() {
        // The first draft of the format had one unnamed layout in one window.
        Some(1) => {
            let settings = value["settings"].take();
            let Some(window) = value.get("layout") else {
                return Ok(json!({ "version": VERSION, "settings": settings }));
            };
            Ok(json!({
                "version": VERSION,
                "settings": settings,
                "current": "My layout",
                "layouts": [{ "name": "My layout", "saved": { "windows": [window] } }],
            }))
        }
        Some(VERSION) => Ok(value),
        Some(newer) => Err(format!(
            "it uses format {newer}, which this version cannot read"
        )),
        None => Err("its format version is not a number".to_owned()),
    }
}

/// One exported layout as a file of its own.
pub fn export(name: &str, layout: &Layout) -> String {
    let value = json!({ "klangbild_layout": VERSION, "name": name, "layout": layout });
    serde_json::to_string_pretty(&value).expect("layouts serialize to JSON")
}

pub fn import(text: &str, issues: &mut Vec<String>) -> Result<(String, Layout), String> {
    let value: Value = serde_json::from_str(text).map_err(|_| "it is not JSON".to_owned())?;
    match value.get("klangbild_layout").and_then(Value::as_u64) {
        Some(VERSION) => {}
        Some(_) => return Err("it was exported by a different version".to_owned()),
        None => return Err("it is not a Klangbild layout".to_owned()),
    }
    let name = value.get("name").and_then(Value::as_str);
    let layout = value
        .get("layout")
        .and_then(|layout| Layout::parse(layout, issues))
        .filter(|layout| !layout.panels().is_empty())
        .ok_or("it contains no usable panels")?;
    Ok((name.unwrap_or("Imported layout").to_owned(), layout))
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
    past: Vec<Document>,
    future: Vec<Document>,
    last: Document,
}

impl History {
    pub fn new(document: Document) -> Self {
        Self {
            past: Vec::new(),
            future: Vec::new(),
            last: document,
        }
    }

    /// Records a finished change.
    pub fn commit(&mut self, document: &Document) -> Change {
        if *document == self.last {
            return Change::None;
        }
        let changed = document.comparable() != self.last.comparable();
        let previous = std::mem::replace(&mut self.last, document.clone());
        if changed {
            self.past.push(previous);
            self.future.clear();
            if self.past.len() > UNDO_STEPS {
                self.past.remove(0);
            }
            Change::Step
        } else {
            Change::Minor
        }
    }

    pub fn undo(&mut self) -> Option<Document> {
        let previous = self.past.pop()?;
        self.future
            .push(std::mem::replace(&mut self.last, previous.clone()));
        Some(previous)
    }

    pub fn redo(&mut self) -> Option<Document> {
        let next = self.future.pop()?;
        self.past
            .push(std::mem::replace(&mut self.last, next.clone()));
        Some(next)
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
}

pub fn load(path: &Path) -> Loaded {
    let defaults = |notice, first_run| Loaded {
        document: Document::default(),
        notice,
        first_run,
    };
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return defaults(None, true),
        Err(error) => {
            let notice = format!("Settings could not be read: {error}. Using defaults.");
            return defaults(Some(notice), false);
        }
    };
    let keep = |reason: String| match backup(path) {
        Ok(kept) => {
            eprintln!("klangbild: {reason} Original: {}", kept.display());
            let name = kept.file_name().unwrap_or(kept.as_os_str());
            format!("{reason} The original is kept as {}.", name.display())
        }
        Err(error) => format!("{reason} The original could not be kept: {error}."),
    };
    let mut issues = Vec::new();
    match Document::parse(&text, &mut issues) {
        Ok(document) => {
            issues.dedup();
            let notice = (!issues.is_empty()).then(|| {
                let shown = issues.iter().take(3).cloned().collect::<Vec<_>>();
                let more = match issues.len() - shown.len() {
                    0 => String::new(),
                    more => format!(" and {more} more"),
                };
                keep(format!(
                    "Some saved values were invalid and use defaults: {}{more}.",
                    shown.join(", ")
                ))
            });
            Loaded {
                document,
                notice,
                first_run: false,
            }
        }
        Err(reason) => {
            let notice = keep(format!("Settings could not be used: {reason}."));
            defaults(Some(notice), false)
        }
    }
}

fn backup(path: &Path) -> io::Result<PathBuf> {
    let free = (1..)
        .map(|number| path.with_extension(format!("backup-{number}.json")))
        .find(|path| !path.exists())
        .expect("numbers do not run out");
    fs::copy(path, &free)?;
    Ok(free)
}

/// Writes a sibling file and renames it, so that a crash never leaves half a file.
pub fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut partial = path.as_os_str().to_owned();
    partial.push(".partial");
    fs::write(&partial, text)?;
    fs::rename(&partial, path)
}

/// Saves in the background, at most a few times per second.
pub struct Saver {
    sender: Option<mpsc::Sender<String>>,
    worker: Option<JoinHandle<()>>,
}

impl Saver {
    pub fn new(path: PathBuf) -> Self {
        let (sender, receiver) = mpsc::channel::<String>();
        let worker = std::thread::spawn(move || {
            while let Ok(mut text) = receiver.recv() {
                while let Ok(newer) = receiver.recv_timeout(Duration::from_millis(400)) {
                    text = newer;
                }
                if let Err(error) = write(&path, &text) {
                    eprintln!("klangbild: cannot save {}: {error}", path.display());
                }
            }
        });
        Self {
            sender: Some(sender),
            worker: Some(worker),
        }
    }

    pub fn save(&self, document: &Document) {
        if let Some(sender) = &self.sender {
            // The worker only stops when this sender is dropped.
            let _ = sender.send(document.to_json());
        }
    }
}

/// Dropping the saver writes what is pending.
impl Drop for Saver {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{layout::Side, settings::ThemeChoice};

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

    #[test]
    fn version_1_becomes_a_named_layout() {
        let old = r#"{
            "version": 1,
            "settings": { "appearance": { "theme": "dark" } },
            "layout": { "root": { "tabs": [{ "kind": "mel" }, { "kind": "scope" }], "active": 1 } }
        }"#;
        let mut issues = Vec::new();
        let document = Document::parse(old, &mut issues).unwrap();
        assert_eq!(document.settings.appearance.theme, ThemeChoice::Dark);
        assert_eq!(document.current().name, "My layout");
        assert_eq!(document.current().working().panels().len(), 2);
        assert_eq!(document.layouts.len(), BUILTIN.len() + 1);
    }

    #[test]
    fn newer_and_broken_files_are_refused_and_kept() {
        assert!(Document::parse(r#"{ "version": 99 }"#, &mut Vec::new()).is_err());
        assert!(Document::parse("{ broken", &mut Vec::new()).is_err());

        let directory = std::env::temp_dir().join(format!("klangbild-{}", std::process::id()));
        let path = directory.join("workspace.json");
        write(&path, "{ broken").unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.document, Document::default());
        let notice = loaded.notice.unwrap();
        assert!(
            notice.ends_with("kept as workspace.backup-1.json."),
            "{notice}"
        );
        let kept = fs::read_to_string(directory.join("workspace.backup-1.json")).unwrap();
        assert_eq!(kept, "{ broken");
        fs::remove_dir_all(directory).unwrap();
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

    #[test]
    fn missing_entries_are_not_worth_a_notice() {
        for text in [
            "{}",
            r#"{ "version": 1 }"#,
            r#"{ "version": 2, "settings": {}, "layouts": [] }"#,
            r#"{ "version": 2, "settings": { "appearance": { "theme": "light" } } }"#,
            r#"{ "version": 2, "current": "Stereo",
                 "layouts": [{ "name": "Stereo", "builtin": true }] }"#,
            r#"{ "version": 2, "layouts": [{ "name": "Mine", "saved": { "windows": [
                 { "root": { "split": "row", "first": { "tabs": [{ "kind": "mel" }] },
                             "second": { "tabs": [{ "kind": "scope", "settings": {} }] } },
                   "floating": [{ "root": { "tabs": [{ "kind": "meters" }] } }] },
                 { "root": { "tabs": [{ "kind": "stereo" }] } } ] } }] }"#,
        ] {
            let mut issues = Vec::new();
            Document::parse(text, &mut issues).unwrap();
            assert!(issues.is_empty(), "{text}: {issues:?}");
        }

        for text in [
            r#"{ "settings": 5 }"#,
            r#"{ "settings": { "appearance": { "theme": null } } }"#,
            r#"{ "current": "Gone" }"#,
            r#"{ "layouts": [{ "name": "Stereo", "builtin": true, "draft": 5 }] }"#,
        ] {
            let mut issues = Vec::new();
            Document::parse(text, &mut issues).unwrap();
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

        assert_eq!(history.undo().unwrap().current().name, "Mine");
        history.undo();
        let undone = history.undo().unwrap();
        assert!(!undone.current().is_modified());
        assert_eq!(undone.settings.appearance.scale, 1.5);
        assert_eq!(history.undo().unwrap(), Document::default());
        assert!(history.undo().is_none());
        assert_eq!(history.redo().unwrap().settings.appearance.scale, 1.5);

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
    fn exported_layouts_can_be_imported() {
        let text = export("Studio", &edited());
        let (name, layout) = import(&text, &mut Vec::new()).unwrap();
        assert_eq!((name.as_str(), layout), ("Studio", edited()));
        assert!(import("[]", &mut Vec::new()).is_err());
        assert!(import(&Document::default().to_json(), &mut Vec::new()).is_err());
    }
}
