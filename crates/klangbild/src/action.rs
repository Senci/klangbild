//! The one list of actions behind shortcuts, menus and the command palette.

use std::collections::BTreeMap;

use eframe::egui::{Key, Modifiers};

use crate::{
    layout::{Kind, Side},
    local_time::Mode,
    settings::ChannelMode,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Freeze,
    ResetMeters,
    LocalSettings,
    LocalBeats(bool),
    TapTempo,
    BeatAtCursor,
    BeatAtAttack,
    CompareTime(Mode),
    /// Left and right in time, above and below in frequency.
    Cursor(Side),
    HideCursor,
    /// Shows less or more time.
    LessTime,
    MoreTime,
    DefaultTime,
    /// Moves a frozen picture, left to earlier and right to later.
    Pan(Side),
    LinkPanel,
    Channel(ChannelMode),
    /// Shows a spectrum beside a reference, or not.
    Compare,
    /// Measures the next half minute as a reference.
    CaptureReference,
    ReferenceFile,
    KeepReference,
    CancelReference,
    NameReference,
    OpenFile,
    FollowDefault,
    PlayDemo,
    StopSource,
    CommandPalette,
    Settings,
    Undo,
    Redo,
    Add(Kind),
    PanelOptions,
    DuplicatePanel,
    ClosePanel,
    ReopenPanel,
    ResetPanel,
    Maximize,
    FocusNext,
    Focus(Side),
    Move(Side),
    /// Right and below grow the panel, left and above shrink it.
    Resize(Side),
    Equalize,
    LockLayout,
    DetachPanel,
    DetachGroup,
    ReturnWindow,
    BareMode,
    CycleHeaders,
    Layout(usize),
    SaveLayout,
    SaveLayoutAs,
    RenameLayout,
    DuplicateLayout,
    DeleteLayout,
    ResetLayout,
    ImportLayout,
    ExportLayout,
    CycleTheme,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ResetSettings,
    SaveSettings,
    SetAside,
    Quit,
}

pub struct Entry {
    pub action: Action,
    /// Stable name used in the settings file.
    pub id: &'static str,
    pub title: &'static str,
    pub group: &'static str,
    pub shortcut: Option<&'static str>,
}

const fn entry(
    action: Action,
    id: &'static str,
    title: &'static str,
    group: &'static str,
    shortcut: Option<&'static str>,
) -> Entry {
    Entry {
        action,
        id,
        title,
        group,
        shortcut,
    }
}

#[rustfmt::skip]
pub const ACTIONS: &[Entry] = &[
    entry(Action::Freeze, "freeze", "Freeze or resume", "Signal", Some("Space")),
    entry(Action::ResetMeters, "reset-meters", "Reset meters", "Signal", Some("R")),
    entry(Action::Cursor(Side::Left), "cursor-earlier", "Cursor: earlier", "Signal", Some("Left")),
    entry(Action::Cursor(Side::Right), "cursor-later", "Cursor: later", "Signal", Some("Right")),
    entry(Action::Cursor(Side::Above), "cursor-higher", "Cursor: higher frequency", "Signal", Some("Up")),
    entry(Action::Cursor(Side::Below), "cursor-lower", "Cursor: lower frequency", "Signal", Some("Down")),
    entry(Action::HideCursor, "cursor-hide", "Cursor: hide", "Signal", None),
    entry(Action::LessTime, "time-less", "Time: show less", "Signal", Some("Plus")),
    entry(Action::MoreTime, "time-more", "Time: show more", "Signal", Some("Minus")),
    entry(Action::DefaultTime, "time-default", "Time: default span", "Signal", Some("0")),
    entry(Action::Pan(Side::Left), "pan-earlier", "Time: look further back", "Signal", Some("Shift+Left")),
    entry(Action::Pan(Side::Right), "pan-later", "Time: look further ahead", "Signal", Some("Shift+Right")),
    entry(Action::LinkPanel, "link", "Link or unlink panel", "Panels", Some("L")),
    entry(Action::Channel(ChannelMode::Stereo), "channel-stereo", "Channel: stereo", "Panels", None),
    entry(Action::Channel(ChannelMode::Left), "channel-left", "Channel: left", "Panels", None),
    entry(Action::Channel(ChannelMode::Right), "channel-right", "Channel: right", "Panels", None),
    entry(Action::Channel(ChannelMode::Mid), "channel-mid", "Channel: mid", "Panels", None),
    entry(Action::Channel(ChannelMode::Side), "channel-side", "Channel: side", "Panels", None),
    entry(Action::OpenFile, "open-file", "Audit an audio file…", "Signal", Some("Ctrl+O")),
    entry(Action::FollowDefault, "follow-default", "Source: default output", "Signal", None),
    entry(Action::PlayDemo, "demo", "Source: demo signal", "Signal", None),
    entry(Action::StopSource, "stop", "Source: stop listening", "Signal", None),

    entry(Action::CommandPalette, "palette", "Command palette", "General", Some("Ctrl+K")),
    entry(Action::Settings, "settings", "Settings", "General", Some("Ctrl+Comma")),
    entry(Action::Undo, "undo", "Undo", "General", Some("Ctrl+Z")),
    entry(Action::Redo, "redo", "Redo", "General", Some("Ctrl+Shift+Z")),
    entry(Action::CycleTheme, "theme", "Switch theme", "General", None),
    entry(Action::ZoomIn, "zoom-in", "Larger interface", "General", Some("Ctrl+Plus")),
    entry(Action::ZoomOut, "zoom-out", "Smaller interface", "General", Some("Ctrl+Minus")),
    entry(Action::ZoomReset, "zoom-reset", "Default interface size", "General", Some("Ctrl+0")),
    entry(Action::ResetSettings, "reset-settings", "Reset all settings", "General", None),
    entry(Action::SaveSettings, "save-settings", "Save settings now", "General", None),
    entry(Action::SetAside, "set-aside", "Set aside the settings file", "General", None),
    entry(Action::Quit, "quit", "Quit", "General", Some("Ctrl+Q")),

    entry(Action::Add(Kind::Spectrogram), "add-spectrogram", "Add spectrogram", "Panels", None),
    entry(Action::Add(Kind::Mel), "add-mel", "Add Mel spectrogram", "Panels", None),
    entry(Action::Add(Kind::Bass), "add-bass", "Add bass", "Panels", None),
    entry(Action::Add(Kind::Spectrum), "add-spectrum", "Add spectrum", "Panels", None),
    entry(Action::Add(Kind::Waveform), "add-waveform", "Add waveform", "Panels", None),
    entry(Action::Add(Kind::Scope), "add-scope", "Add oscilloscope", "Panels", None),
    entry(Action::Add(Kind::Stereo), "add-stereo", "Add stereo field", "Panels", None),
    entry(Action::Add(Kind::Meters), "add-meters", "Add meters", "Panels", None),
    entry(Action::Add(Kind::Audit), "add-audit", "Add file audit", "Panels", None),
    entry(Action::Compare, "compare", "Compare spectrum with a reference", "Compare", None),
    entry(Action::CaptureReference, "capture-reference", "Use the next 30 s as reference", "Compare", None),
    entry(Action::ReferenceFile, "reference-file", "Analyse a file as reference…", "Compare", None),
    entry(Action::KeepReference, "keep-reference", "Stop the reference and keep it", "Compare", None),
    entry(Action::CancelReference, "cancel-reference", "Cancel the reference", "Compare", None),
    entry(Action::NameReference, "name-reference", "Name or rename reference…", "Compare", None),
    entry(Action::PanelOptions, "panel-options", "Panel options", "Panels", Some("O")),
    entry(Action::Maximize, "maximize", "Maximize or restore panel", "Panels", Some("M")),
    entry(Action::DuplicatePanel, "duplicate-panel", "Duplicate panel", "Panels", Some("Ctrl+D")),
    entry(Action::ClosePanel, "close-panel", "Close panel", "Panels", Some("Ctrl+W")),
    entry(Action::ReopenPanel, "reopen-panel", "Reopen closed panel", "Panels", Some("Ctrl+Shift+T")),
    entry(Action::ResetPanel, "reset-panel", "Reset panel settings", "Panels", None),
    entry(Action::FocusNext, "focus-next", "Focus next panel", "Panels", Some("F6")),
    entry(Action::Focus(Side::Left), "focus-left", "Focus panel to the left", "Panels", Some("Ctrl+Left")),
    entry(Action::Focus(Side::Right), "focus-right", "Focus panel to the right", "Panels", Some("Ctrl+Right")),
    entry(Action::Focus(Side::Above), "focus-up", "Focus panel above", "Panels", Some("Ctrl+Up")),
    entry(Action::Focus(Side::Below), "focus-down", "Focus panel below", "Panels", Some("Ctrl+Down")),
    entry(Action::Move(Side::Left), "move-left", "Move panel left", "Panels", Some("Ctrl+Shift+Left")),
    entry(Action::Move(Side::Right), "move-right", "Move panel right", "Panels", Some("Ctrl+Shift+Right")),
    entry(Action::Move(Side::Above), "move-up", "Move panel up", "Panels", Some("Ctrl+Shift+Up")),
    entry(Action::Move(Side::Below), "move-down", "Move panel down", "Panels", Some("Ctrl+Shift+Down")),
    entry(Action::Resize(Side::Left), "narrower", "Make panel narrower", "Panels", Some("Ctrl+Alt+Left")),
    entry(Action::Resize(Side::Right), "wider", "Make panel wider", "Panels", Some("Ctrl+Alt+Right")),
    entry(Action::Resize(Side::Above), "shorter", "Make panel shorter", "Panels", Some("Ctrl+Alt+Up")),
    entry(Action::Resize(Side::Below), "taller", "Make panel taller", "Panels", Some("Ctrl+Alt+Down")),

    entry(Action::DetachPanel, "detach", "Open panel in its own window", "Windows", Some("Ctrl+N")),
    entry(Action::DetachGroup, "detach-group", "Open tab group in its own window", "Windows", Some("Ctrl+Shift+N")),
    entry(Action::ReturnWindow, "return-window", "Return this window's panels to the main window", "Windows", Some("Ctrl+Shift+M")),
    entry(Action::BareMode, "bare", "Bare mode: show only the signal", "Windows", Some("B")),
    entry(Action::CycleHeaders, "headers", "Panel headers: shown, on hover, hidden", "Windows", Some("H")),

    entry(Action::LocalSettings, "local-time", "Local time and comparison settings", "Time", None),
    entry(Action::LocalBeats(true), "local-beats", "Show local beats", "Time", None),
    entry(Action::LocalBeats(false), "local-seconds", "Return to seconds", "Time", None),
    entry(Action::TapTempo, "tap-tempo", "Tap local tempo", "Time", Some("T")),
    entry(Action::BeatAtCursor, "beat-at-cursor", "Set beat one at the cursor", "Time", Some("Shift+T")),
    entry(Action::BeatAtAttack, "beat-at-attack", "Set beat one at the next estimated attack", "Time", None),
    entry(Action::CompareTime(Mode::HitOnce), "hit-once", "Compare hits: arm one shot", "Time", None),
    entry(Action::CompareTime(Mode::HitRepeat), "hit-repeat", "Compare hits: arm repeat", "Time", None),
    entry(Action::CompareTime(Mode::Beats), "compare-beats", "Compare consecutive beat spans", "Time", None),
    entry(Action::CompareTime(Mode::Off), "stop-time-comparison", "Close time comparison", "Time", None),

    entry(Action::Equalize, "equalize", "Equal panel sizes", "Layout", Some("E")),
    entry(Action::LockLayout, "lock", "Lock or unlock layout", "Layout", Some("Ctrl+Shift+L")),
    entry(Action::SaveLayout, "save-layout", "Save layout changes", "Layout", Some("Ctrl+S")),
    entry(Action::SaveLayoutAs, "save-layout-as", "Save layout as…", "Layout", Some("Ctrl+Shift+S")),
    entry(Action::RenameLayout, "rename-layout", "Rename layout…", "Layout", None),
    entry(Action::DuplicateLayout, "duplicate-layout", "Duplicate layout", "Layout", None),
    entry(Action::DeleteLayout, "delete-layout", "Delete layout", "Layout", None),
    entry(Action::ResetLayout, "reset-layout", "Reset layout", "Layout", Some("Ctrl+Shift+R")),
    entry(Action::ImportLayout, "import-layout", "Import layout…", "Layout", None),
    entry(Action::ExportLayout, "export-layout", "Export layout…", "Layout", None),
    entry(Action::Layout(0), "layout-1", "Switch to layout 1", "Layout", Some("Ctrl+1")),
    entry(Action::Layout(1), "layout-2", "Switch to layout 2", "Layout", Some("Ctrl+2")),
    entry(Action::Layout(2), "layout-3", "Switch to layout 3", "Layout", Some("Ctrl+3")),
    entry(Action::Layout(3), "layout-4", "Switch to layout 4", "Layout", Some("Ctrl+4")),
    entry(Action::Layout(4), "layout-5", "Switch to layout 5", "Layout", Some("Ctrl+5")),
    entry(Action::Layout(5), "layout-6", "Switch to layout 6", "Layout", Some("Ctrl+6")),
    entry(Action::Layout(6), "layout-7", "Switch to layout 7", "Layout", Some("Ctrl+7")),
    entry(Action::Layout(7), "layout-8", "Switch to layout 8", "Layout", Some("Ctrl+8")),
    entry(Action::Layout(8), "layout-9", "Switch to layout 9", "Layout", Some("Ctrl+9")),
];

impl Entry {
    /// How well this fits a search, lower is better. `keys` is its shortcut and `target` what it
    /// would act on. Besides the title, whole words of the ID and common other names count.
    pub fn score(&self, query: &str, keys: &str, target: &str) -> Option<usize> {
        let query = query.trim().to_lowercase();
        if !query.is_empty() && query == keys.to_lowercase() {
            return Some(0);
        }
        let words = format!(
            "{} {} {} {} {target}",
            self.title,
            self.id,
            self.action.aliases(),
            self.group
        )
        .to_lowercase();
        let split = |c: char| !c.is_alphanumeric();
        let starts = |wanted: &str| words.split(split).any(|word| word.starts_with(wanted));
        let mut wanted = query
            .split(split)
            .filter(|word| !word.is_empty())
            .peekable();
        let named = (wanted.peek().is_some() && wanted.all(starts)).then_some(3);
        let title = fuzzy(&query, self.title);
        named.into_iter().chain(title).min()
    }
}

impl Action {
    /// Other words that people may search for.
    fn aliases(self) -> &'static str {
        match self {
            Self::Freeze => "pause hold stop continue",
            Self::ResetMeters => "clear peaks loudness",
            Self::Cursor(_) | Self::HideCursor => "crosshair inspect readout step",
            Self::LessTime => "zoom in seconds span",
            Self::MoreTime => "zoom out seconds span",
            Self::DefaultTime => "zoom reset seconds span",
            Self::Pan(_) => "scroll history move past",
            Self::LinkPanel => "independent own time sync follow",
            Self::Channel(ChannelMode::Stereo) => "both l r default",
            Self::Channel(ChannelMode::Left) => "l only solo",
            Self::Channel(ChannelMode::Right) => "r only solo",
            Self::Channel(ChannelMode::Mid) => "m sum centre center",
            Self::Channel(ChannelMode::Side) => "s difference width",
            Self::Compare => "difference match track mix third octave bands profile spectrum a b",
            Self::CaptureReference => "capture record profile compare live track",
            Self::ReferenceFile => "analyze profile compare track song master wav",
            Self::KeepReference => "finish profile capture",
            Self::CancelReference => "abort profile capture",
            Self::NameReference => "save keep profile compare",
            Self::OpenFile => "analyse analyze measure check",
            Self::Add(Kind::Spectrum) => {
                "graph analyser analyzer fft frequency curve average peak eq"
            }
            Self::Add(Kind::Bass) => "low end sub frequencies kick sidechain spectrogram",
            Self::Add(Kind::Waveform) => "wave form peaks rms amplitude history clipping",
            Self::FollowDefault => "system live real listen",
            Self::PlayDemo => "example test",
            Self::StopSource => "disconnect off",
            Self::CommandPalette => "search find commands",
            Self::Settings => "preferences configuration",
            Self::CycleTheme => "dark light colours colors appearance",
            Self::ZoomIn | Self::ZoomOut | Self::ZoomReset => "scale font text",
            Self::SaveSettings => "write configuration",
            Self::SetAside => "move away backup configuration",
            Self::PanelOptions => "settings range palette grid",
            Self::Maximize => "fullscreen zoom",
            Self::DuplicatePanel => "copy clone split",
            Self::ClosePanel => "remove delete",
            Self::ReopenPanel => "restore bring back",
            Self::Move(_) => "split arrange",
            Self::Resize(_) => "size resize",
            Self::DetachPanel | Self::DetachGroup => "detach undock separate pop out float",
            Self::ReturnWindow => "attach reattach dock merge",
            Self::BareMode => "minimal hide toolbar",
            Self::CycleHeaders => "titles tabs hide",
            Self::Equalize => "balance same",
            Self::ImportLayout => "load open",
            Self::ExportLayout => "share",
            Self::DeleteLayout => "remove",
            _ => "",
        }
    }

    /// Whether this acts on a spectrum, which need not be the panel in use.
    pub fn needs_spectrum(self) -> bool {
        matches!(
            self,
            Self::Compare | Self::CaptureReference | Self::ReferenceFile | Self::NameReference
        )
    }

    /// Whether this acts on the panel in use.
    pub fn needs_panel(self) -> bool {
        matches!(
            self,
            Self::Cursor(_)
                | Self::LessTime
                | Self::MoreTime
                | Self::DefaultTime
                | Self::Pan(_)
                | Self::LinkPanel
                | Self::Channel(_)
                | Self::PanelOptions
                | Self::Maximize
                | Self::DuplicatePanel
                | Self::ClosePanel
                | Self::ResetPanel
                | Self::Move(_)
                | Self::Resize(_)
                | Self::DetachPanel
                | Self::DetachGroup
        )
    }

    pub fn entry(self) -> &'static Entry {
        ACTIONS
            .iter()
            .find(|entry| entry.action == self)
            .expect("every action is registered")
    }

    /// Whether holding the key down keeps doing it.
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Self::Resize(_)
                | Self::Cursor(_)
                | Self::LessTime
                | Self::MoreTime
                | Self::Pan(_)
                | Self::Focus(_)
                | Self::ZoomIn
                | Self::ZoomOut
                | Self::Undo
                | Self::Redo
        )
    }

    /// Whether a locked layout prevents this.
    pub fn rearranges(self) -> bool {
        matches!(
            self,
            Self::Add(_)
                | Self::DuplicatePanel
                | Self::ClosePanel
                | Self::ReopenPanel
                | Self::Move(_)
                | Self::Resize(_)
                | Self::Equalize
                | Self::DetachPanel
                | Self::DetachGroup
                | Self::ReturnWindow
        )
    }
}

/// A key with its modifiers, written like `Ctrl+Shift+K`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

impl Chord {
    /// Returns `None` for keys that the interface itself needs, such as Escape and Tab.
    pub fn new(modifiers: Modifiers, key: Key) -> Option<Self> {
        // "+" may need Shift or not, depending on the keyboard.
        let key = if key == Key::Equals { Key::Plus } else { key };
        let shift = modifiers.shift && key != Key::Plus;
        let reserved = matches!(key, Key::Escape | Key::Tab | Key::Enter);
        (!reserved).then_some(Self {
            ctrl: modifiers.ctrl || modifiers.command,
            alt: modifiers.alt,
            shift,
            key,
        })
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let key = Key::from_name(parts.pop()?)?;
        let mut modifiers = Modifiers::NONE;
        for part in parts {
            match part {
                "Ctrl" => modifiers.ctrl = true,
                "Alt" => modifiers.alt = true,
                "Shift" => modifiers.shift = true,
                _ => return None,
            }
        }
        Self::new(modifiers, key)
    }

    /// For people: symbols instead of key names.
    pub fn label(self) -> String {
        let name = self.to_string();
        let key = self.key.name();
        let symbol = match self.key {
            Key::Comma => ",",
            Key::Plus => "+",
            Key::Minus => "\u{2212}",
            Key::ArrowLeft => "\u{2190}",
            Key::ArrowRight => "\u{2192}",
            Key::ArrowUp => "\u{2191}",
            Key::ArrowDown => "\u{2193}",
            _ => key,
        };
        format!("{}{symbol}", name.strip_suffix(key).unwrap_or(&name))
    }

    /// Whether a focused text field needs this chord for itself.
    pub fn is_typing(self) -> bool {
        let editing = matches!(
            self.key,
            Key::A | Key::C | Key::V | Key::X | Key::Z | Key::Y | Key::Backspace | Key::Delete
        ) || matches!(
            self.key,
            Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End
        );
        let function = self.key.name().len() > 1 && self.key.name().starts_with('F');
        if self.ctrl || self.alt {
            editing
        } else {
            !function
        }
    }
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (held, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            if held {
                f.write_str(name)?;
            }
        }
        f.write_str(self.key.name())
    }
}

/// Effective shortcuts: the user's own, and the defaults for whatever keys those leave free. So a
/// new default never takes a key that somebody already uses for something else.
pub struct Keymap(Vec<(Action, Chord)>);

impl Keymap {
    pub fn new(overrides: &BTreeMap<String, Option<String>>) -> Self {
        let chord = |entry: &Entry| match overrides.get(entry.id) {
            Some(text) => Chord::parse(text.as_deref()?),
            None => {
                let chord = Chord::parse(entry.shortcut?);
                chord.filter(|chord| owner(overrides, *chord).is_none())
            }
        };
        Self(
            ACTIONS
                .iter()
                .filter_map(|entry| Some((entry.action, chord(entry)?)))
                .collect(),
        )
    }

    pub fn chord(&self, action: Action) -> Option<Chord> {
        self.0
            .iter()
            .find(|(bound, _)| *bound == action)
            .map(|(_, chord)| *chord)
    }

    /// The shortcut as text, or nothing.
    pub fn text(&self, action: Action) -> String {
        self.chord(action).map_or(String::new(), Chord::label)
    }

    /// The first action in registry order wins if two share a chord.
    pub fn action(&self, chord: Chord) -> Option<Action> {
        self.0
            .iter()
            .find(|(_, bound)| *bound == chord)
            .map(|(action, _)| *action)
    }

    /// Other actions that use `chord`.
    pub fn conflicts(&self, action: Action, chord: Chord) -> Vec<Action> {
        self.0
            .iter()
            .filter(|(other, bound)| *other != action && *bound == chord)
            .map(|(other, _)| *other)
            .collect()
    }
}

/// The action that the user gave a key to.
fn owner(overrides: &BTreeMap<String, Option<String>>, chord: Chord) -> Option<&'static Entry> {
    ACTIONS.iter().find(|entry| {
        let own = overrides.get(entry.id).and_then(Option::as_deref);
        own.and_then(Chord::parse) == Some(chord)
    })
}

/// The default key of an action that has none because the user gave it to another one.
pub fn displaced(
    overrides: &BTreeMap<String, Option<String>>,
    entry: &Entry,
) -> Option<(Chord, &'static Entry)> {
    let chord = Chord::parse(entry.shortcut?)?;
    let is_default = !overrides.contains_key(entry.id);
    Some((chord, owner(overrides, chord).filter(|_| is_default)?))
}

/// Binds `action` to `chord`, or to nothing. Stores only differences from the defaults.
pub fn bind(
    overrides: &mut BTreeMap<String, Option<String>>,
    action: Action,
    chord: Option<Chord>,
) {
    let entry = action.entry();
    overrides.remove(entry.id);
    let free = chord.is_none_or(|chord| owner(overrides, chord).is_none());
    if !free || chord != entry.shortcut.and_then(Chord::parse) {
        overrides.insert(entry.id.to_owned(), chord.map(|chord| chord.to_string()));
    }
}

/// Scores `text` against a search `query`: every letter must appear in order. Lower is better.
pub fn fuzzy(query: &str, text: &str) -> Option<usize> {
    let text: Vec<char> = text.to_lowercase().chars().collect();
    let mut position = 0;
    let mut score = 0;
    for wanted in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let skipped = text[position..].iter().position(|&c| c == wanted)?;
        let start = position + skipped;
        let word_start = start == 0 || !text[start - 1].is_alphanumeric();
        score += if word_start {
            skipped.min(2)
        } else {
            skipped * 3
        };
        position = start + 1;
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    #[test]
    fn registry_is_consistent() {
        for (index, entry) in ACTIONS.iter().enumerate() {
            let earlier = &ACTIONS[..index];
            assert!(earlier.iter().all(|other| other.id != entry.id));
            assert!(earlier.iter().all(|other| other.action != entry.action));
            if let Some(text) = entry.shortcut {
                assert!(Chord::parse(text).is_some(), "{text} does not parse");
            }
        }
    }

    #[test]
    fn default_shortcuts_do_not_conflict() {
        let keymap = Keymap::new(&BTreeMap::new());
        for entry in ACTIONS {
            if let Some(chord) = keymap.chord(entry.action) {
                assert!(keymap.conflicts(entry.action, chord).is_empty(), "{chord}");
            }
        }
    }

    #[test]
    fn chords_round_trip() {
        for text in [
            "Space",
            "Ctrl+Comma",
            "Ctrl+Alt+Shift+F5",
            "Ctrl+Plus",
            "Alt+1",
        ] {
            assert_eq!(chord(text).to_string(), text);
        }
        assert_eq!(chord("Ctrl+Comma").label(), "Ctrl+,");
        assert_eq!(chord("Ctrl+Shift+Left").label(), "Ctrl+Shift+\u{2190}");
        for text in ["", "Ctrl+", "Hyper+A", "Escape", "Ctrl+Tab"] {
            assert_eq!(Chord::parse(text), None);
        }
    }

    #[test]
    fn rebinding_reports_conflicts() {
        let mut overrides = BTreeMap::new();
        let undo = chord("Ctrl+Z");
        let keymap = Keymap::new(&overrides);
        assert_eq!(keymap.conflicts(Action::Freeze, undo), [Action::Undo]);
        assert!(keymap.conflicts(Action::Undo, undo).is_empty());

        bind(&mut overrides, Action::Undo, None);
        bind(&mut overrides, Action::Freeze, Some(undo));
        let keymap = Keymap::new(&overrides);
        assert_eq!(keymap.action(undo), Some(Action::Freeze));
        assert_eq!(keymap.chord(Action::Undo), None);
        assert!(keymap.conflicts(Action::Freeze, undo).is_empty());
    }

    #[test]
    fn binding_the_default_stores_nothing() {
        let mut overrides = BTreeMap::new();
        bind(&mut overrides, Action::Freeze, Some(chord("Ctrl+F")));
        assert_eq!(overrides.len(), 1);
        bind(&mut overrides, Action::Freeze, Some(chord("Space")));
        assert!(overrides.is_empty());
    }

    #[test]
    fn a_key_the_user_chose_is_never_taken_by_a_default() {
        let used = |id: &str, keys: &str| {
            let text = format!(
                r#"{{ "version": 2, "settings": {{ "shortcuts": {{ "{id}": "{keys}" }} }},
                      "current": "Overview", "layouts": [] }}"#
            );
            let mut issues = Vec::new();
            let document = crate::document::Document::parse(&text, &mut issues).unwrap();
            assert!(issues.is_empty(), "{issues:?}");
            document.settings.shortcuts
        };
        // `L` had no meaning when this file was written.
        let mut overrides = used("maximize", "L");
        let keymap = Keymap::new(&overrides);
        assert_eq!(keymap.action(chord("L")), Some(Action::Maximize));
        assert_eq!(keymap.text(Action::Maximize), "L");
        // Nothing promises a key that does something else, but it is told why there is none.
        assert_eq!(keymap.text(Action::LinkPanel), "");
        let (key, other) = displaced(&overrides, Action::LinkPanel.entry()).unwrap();
        assert_eq!((key, other.action), (chord("L"), Action::Maximize));
        // Taking the default key back is possible, and then it is free again.
        bind(&mut overrides, Action::LinkPanel, Some(chord("L")));
        bind(&mut overrides, Action::Maximize, None);
        let keymap = Keymap::new(&overrides);
        assert_eq!(keymap.action(chord("L")), Some(Action::LinkPanel));

        // The same for every default and an action that comes before or after it.
        for entry in ACTIONS {
            let Some(text) = entry.shortcut else { continue };
            for own in [Action::Freeze, Action::ResetLayout] {
                let keymap = Keymap::new(&used(own.entry().id, text));
                assert_eq!(keymap.action(chord(text)), Some(own), "{text}");
                let shown = |other: &&Entry| keymap.chord(other.action) == Some(chord(text));
                assert_eq!(ACTIONS.iter().filter(shown).count(), 1, "{text}");
            }
        }
    }

    #[test]
    fn typing_is_never_taken_from_text_fields() {
        assert!(chord("B").is_typing());
        assert!(chord("Space").is_typing());
        assert!(chord("Ctrl+Z").is_typing());
        assert!(!chord("Ctrl+K").is_typing());
        assert!(!chord("F6").is_typing());
    }

    #[test]
    fn actions_are_found_by_other_names_and_shortcuts() {
        let keymap = Keymap::new(&BTreeMap::new());
        let best = |query: &str| {
            let score = |entry: &Entry| {
                let keys = keymap.text(entry.action);
                Some((entry.score(query, &keys, "Meters")?, entry.action))
            };
            let found = ACTIONS.iter().filter_map(score);
            found
                .min_by_key(|(score, _)| *score)
                .map(|(_, action)| action)
        };
        for (query, action) in [
            ("detach", Action::DetachPanel),
            ("undock", Action::DetachPanel),
            ("reattach", Action::ReturnWindow),
            ("return", Action::ReturnWindow),
            ("split", Action::DuplicatePanel),
            ("ctrl+n", Action::DetachPanel),
            ("pause", Action::Freeze),
            ("dark", Action::CycleTheme),
            ("preferences", Action::Settings),
            ("close meters", Action::ClosePanel),
        ] {
            assert_eq!(best(query), Some(action), "{query}");
        }
        // The name of every action leads to it.
        for entry in ACTIONS {
            assert_eq!(best(entry.title), Some(entry.action), "{}", entry.title);
            assert!(entry.score(entry.id, "", "").is_some(), "{}", entry.id);
        }
        assert_eq!(best("xyzzy"), None);
    }

    #[test]
    fn fuzzy_prefers_word_starts() {
        assert!(fuzzy("ds", "Duplicate spectrogram") < fuzzy("ds", "Add spectrogram"));
        assert_eq!(fuzzy("xyz", "Freeze"), None);
        assert_eq!(fuzzy("", "Freeze"), Some(0));
    }
}
