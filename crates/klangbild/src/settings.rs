//! Everything a user can adjust: global settings and the display settings of each panel.

use std::collections::BTreeMap;

use klangbild_core::{AnalysisConfig, BASS_TOP_HZ, Edge, FLOOR_DB, Projection, TriggerMode};
use serde::{Deserialize, Serialize};

use crate::{
    action::Chord,
    axis::{FREQUENCIES, is_allowed},
    lenient::Checked,
    local_time,
    reference::Reference,
};

/// One of a few named options.
pub trait Choice: Copy + PartialEq + 'static {
    const ALL: &'static [Self];
    fn label(self) -> &'static str;
}

/// A fieldless enum with a display label for every variant.
macro_rules! choices {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $label:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[derive(serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "kebab-case")]
        pub enum $name { $($variant),+ }

        impl $crate::settings::Choice for $name {
            const ALL: &'static [Self] = &[$(Self::$variant),+];

            fn label(self) -> &'static str {
                match self { $(Self::$variant => $label),+ }
            }
        }
    };
}
pub(crate) use choices;

choices!(ThemeChoice { System = "System", Light = "Light", Dark = "Dark" });
choices!(Accent {
    Teal = "Teal",
    Blue = "Blue",
    Violet = "Violet",
    Rose = "Rose",
    Graphite = "Graphite",
});
choices!(Palette { Lagoon = "Lagoon", Ember = "Ember", Aurora = "Aurora", Mono = "Mono" });
choices!(Density { Comfortable = "Comfortable", Compact = "Compact" });
choices!(Headers { Shown = "Shown", Hover = "On hover", Hidden = "Hidden" });
choices!(OnClose { ReturnPanels = "Return panels", ClosePanels = "Close panels" });
choices!(Scale { Linear = "Linear", Log = "Log" });
choices!(Lanes { Split = "Split", Overlay = "Overlay" });
choices!(Channel { Left = "Left", Right = "Right" });
choices!(
    /// Which channel a panel shows. Stereo is both of them, in the way of the view.
    ChannelMode {
        Stereo = "Stereo",
        Left = "Left",
        Right = "Right",
        Mid = "Mid",
        Side = "Side",
    }
);

impl ChannelMode {
    fn usual() -> Self {
        Self::Stereo
    }

    /// Only another one is saved. That keeps files small, and versions without this choice need no
    /// copy of a file that has nothing else for them to drop.
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes a reference"
    )]
    fn is_usual(&self) -> bool {
        *self == Self::usual()
    }

    pub fn projection(self) -> Projection {
        match self {
            Self::Stereo => Projection::Stereo,
            Self::Left => Projection::Left,
            Self::Right => Projection::Right,
            Self::Mid => Projection::Mid,
            Self::Side => Projection::Side,
        }
    }

    /// What to call the channel of one source, if it is not the usual one. A mono source has only
    /// one.
    pub fn name(self, mono: bool) -> Option<&'static str> {
        match self {
            Self::Stereo => None,
            _ if mono => Some("Mono"),
            channel => Some(channel.label()),
        }
    }
}

choices!(Slope { Rising = "Rising", Falling = "Falling" });
choices!(Vertical { Linear = "Linear", Decibels = "Decibels" });
choices!(Trigger { Auto = "Auto", Normal = "Normal" });
choices!(MeterItem {
    Loudness = "Loudness",
    Levels = "Level bars",
    TruePeak = "True peak",
    SamplePeak = "Sample peak",
    Clipping = "Full-scale hits",
    DcOffset = "DC offset",
    QuietRms = "Quiet-block RMS",
});

pub const SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.7..=2.0;
/// Time that a spectrogram can show, in seconds.
pub const SPAN_RANGE: std::ops::RangeInclusive<f32> = 1.0..=40.0;
// A slider changes what it cannot show, so all of them have the limits of the settings.
pub const SCOPE_MS_RANGE: std::ops::RangeInclusive<f32> = 1.0..=200.0;
pub const TRIGGER_RANGE: std::ops::RangeInclusive<f32> = -1.0..=1.0;
/// Magnification and line width of oscilloscope and stereo field.
pub const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 1.0..=64.0;
/// How far the reference of a comparison can be moved, in dB.
pub const OFFSET_RANGE: std::ops::RangeInclusive<f32> = -24.0..=24.0;
/// How strongly brightness falls off below the brightest level, and how much brighter high
/// frequencies are drawn, in dB per octave.
pub const CONTRAST_RANGE: std::ops::RangeInclusive<f32> = 0.5..=2.0;
pub const TILT_RANGE: std::ops::RangeInclusive<f32> = -3.0..=3.0;
pub const LINE_RANGE: std::ops::RangeInclusive<f32> = 0.5..=5.0;
pub const FFT_SIZES: [usize; 4] = [1024, 2048, 4096, 8192];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub appearance: Appearance,
    pub windows: Windows,
    pub analysis: Analysis,
    /// Action ID to shortcut; `null` removes the default. Only changed shortcuts are listed.
    pub shortcuts: BTreeMap<String, Option<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Appearance {
    pub theme: ThemeChoice,
    pub accent: Accent,
    pub palette: Palette,
    pub scale: f32,
    pub density: Density,
    pub headers: Headers,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Windows {
    pub on_close: OnClose,
}

/// Shared by all panels, because one analysis feeds them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    pub fft_size: usize,
    pub scope_ms: f32,
    pub trigger: Trigger,
    pub trigger_channel: Channel,
    pub trigger_slope: Slope,
    pub trigger_level: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_grid: bool,
    #[serde(default = "local_bpm", skip_serializing_if = "default_local_bpm")]
    pub local_bpm: f64,
    #[serde(default = "local_beats", skip_serializing_if = "default_local_beats")]
    pub local_beats: f64,
    #[serde(
        default = "local_accent",
        skip_serializing_if = "local_accent_is_default"
    )]
    pub local_accent: bool,
}

fn local_bpm() -> f64 {
    local_time::Preferences::default().bpm
}
fn local_beats() -> f64 {
    local_time::Preferences::default().beats
}
fn local_accent() -> bool {
    local_time::Preferences::default().accent
}
fn default_local_bpm(value: &f64) -> bool {
    *value == local_bpm()
}
fn default_local_beats(value: &f64) -> bool {
    *value == local_beats()
}
fn local_accent_is_default(value: &bool) -> bool {
    *value == local_accent()
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            accent: Accent::Teal,
            palette: Palette::Lagoon,
            scale: 1.0,
            density: Density::Comfortable,
            headers: Headers::Shown,
        }
    }
}

impl Default for Windows {
    fn default() -> Self {
        Self {
            on_close: OnClose::ReturnPanels,
        }
    }
}

impl Default for Analysis {
    fn default() -> Self {
        let core = AnalysisConfig::default();
        Self {
            fft_size: core.fft_size,
            scope_ms: core.scope_ms,
            trigger: Trigger::Auto,
            trigger_channel: Channel::Left,
            trigger_slope: Slope::Rising,
            trigger_level: core.trigger_level,
            local_grid: false,
            local_bpm: local_bpm(),
            local_beats: local_beats(),
            local_accent: local_accent(),
        }
    }
}

impl Analysis {
    pub fn local_time(&self) -> local_time::Preferences {
        local_time::Preferences {
            enabled: self.local_grid,
            bpm: self.local_bpm,
            beats: self.local_beats,
            accent: self.local_accent,
        }
    }

    pub fn config(&self) -> AnalysisConfig {
        AnalysisConfig {
            fft_size: self.fft_size,
            scope_ms: self.scope_ms,
            trigger_channel: self.trigger_channel as usize,
            trigger_edge: match self.trigger_slope {
                Slope::Rising => Edge::Rising,
                Slope::Falling => Edge::Falling,
            },
            trigger_level: self.trigger_level,
            trigger_mode: match self.trigger {
                Trigger::Auto => TriggerMode::Auto,
                Trigger::Normal => TriggerMode::Normal,
            },
            ..AnalysisConfig::default()
        }
    }
}

impl Checked for Settings {
    fn check(&self) -> bool {
        SCALE_RANGE.contains(&self.appearance.scale)
            && FFT_SIZES.contains(&self.analysis.fft_size)
            && SCOPE_MS_RANGE.contains(&self.analysis.scope_ms)
            && TRIGGER_RANGE.contains(&self.analysis.trigger_level)
            && self.analysis.local_time().valid()
            && self
                .shortcuts
                .values()
                .flatten()
                .all(|text| Chord::parse(text).is_some())
    }
}

/// Display settings of a spectrogram or Mel panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spectrum {
    /// Simultaneous Mid + Side colour blend. Spectrogram only; never changes the channel choice.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mid_side: bool,
    #[serde(
        default = "ChannelMode::usual",
        skip_serializing_if = "ChannelMode::is_usual"
    )]
    pub channel: ChannelMode,
    /// Not used by the Mel view, whose bands define the scale.
    pub scale: Scale,
    pub min_hz: f32,
    pub max_hz: f32,
    pub min_db: f32,
    pub max_db: f32,
    /// Both change only the colours, never a level.
    #[serde(default = "usual_contrast", skip_serializing_if = "is_usual_contrast")]
    pub contrast: f32,
    #[serde(default, skip_serializing_if = "is_level")]
    pub tilt: f32,
    pub seconds: f32,
    /// `None` follows the global palette.
    pub palette: Option<Palette>,
    pub grid: bool,
    pub labels: bool,
    pub readout: bool,
}

impl Default for Spectrum {
    fn default() -> Self {
        Self {
            mid_side: false,
            channel: ChannelMode::Stereo,
            scale: Scale::Log,
            min_hz: 30.0,
            max_hz: 20_000.0,
            min_db: -90.0,
            max_db: 0.0,
            contrast: usual_contrast(),
            tilt: 0.0,
            seconds: 12.0,
            palette: None,
            grid: false,
            labels: true,
            readout: true,
        }
    }
}

fn usual_contrast() -> f32 {
    1.0
}

fn is_usual_contrast(contrast: &f32) -> bool {
    *contrast == usual_contrast()
}

fn is_level(tilt: &f32) -> bool {
    *tilt == 0.0
}

impl Spectrum {
    /// How many dB louder a level at a frequency is coloured than it is. Around 1 kHz it is none.
    pub fn raised(&self, hz: f32) -> f32 {
        if self.tilt == 0.0 {
            return 0.0;
        }
        self.tilt * (hz.max(20.0) / 1000.0).log2()
    }

    /// Brightness from 0 to 1 for a place between the darkest and the brightest level.
    pub fn brightness(&self, place: f32) -> f32 {
        if self.contrast == 1.0 {
            place
        } else {
            place.powf(self.contrast)
        }
    }
}

/// Lowest and highest level that a panel can be set to, and how far apart its own are at least.
pub const LEVELS: [f32; 2] = [FLOOR_DB, 20.0];
pub const LEAST_DB: f32 = 10.0;

fn are_levels(min: f32, max: f32) -> bool {
    min >= LEVELS[0] && max <= LEVELS[1] && max >= min + LEAST_DB
}

impl Checked for Spectrum {
    fn check(&self) -> bool {
        is_allowed([self.min_hz, self.max_hz], FREQUENCIES)
            && are_levels(self.min_db, self.max_db)
            && CONTRAST_RANGE.contains(&self.contrast)
            && TILT_RANGE.contains(&self.tilt)
            && SPAN_RANGE.contains(&self.seconds)
    }
}

/// Display settings of a spectrum panel. Only what differs from the default is saved.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct Graph {
    pub channel: ChannelMode,
    pub scale: Scale,
    pub min_hz: f32,
    pub max_hz: f32,
    pub min_db: f32,
    pub max_db: f32,
    /// Which curves are shown.
    pub live: bool,
    pub mean: bool,
    pub max: bool,
    /// How many columns there are instead of lines.
    pub columns: Option<usize>,
    pub grid: bool,
    pub labels: bool,
    pub readout: bool,
    /// Levels per third octave beside a reference, instead of the curves.
    pub compare: bool,
    pub reference: Option<Reference>,
    /// Moves the reference, never the input.
    pub offset_db: f32,
    /// Whether to show the difference instead of both levels, and how far its axis reaches.
    pub difference: bool,
    pub difference_db: f32,
    pub reference_max: bool,
}

impl Graph {
    pub const COLUMNS: [usize; 3] = [24, 48, 96];
    pub const DIFFERENCES: [f32; 3] = [6.0, 12.0, 24.0];
}

impl Default for Graph {
    fn default() -> Self {
        let Spectrum {
            channel,
            scale,
            min_hz,
            max_hz,
            min_db,
            ..
        } = Spectrum::default();
        Self {
            channel,
            scale,
            min_hz,
            max_hz,
            min_db,
            // Mid can be above 0 dBFS without any clipping.
            max_db: 6.0,
            live: true,
            mean: true,
            max: true,
            columns: None,
            grid: true,
            labels: true,
            readout: true,
            compare: false,
            reference: None,
            offset_db: 0.0,
            difference: false,
            difference_db: 12.0,
            reference_max: true,
        }
    }
}

/// Writes only the fields that differ from the default. Fails to compile if one is forgotten that is
/// not named as unused.
macro_rules! changed_fields {
    ($settings:expr, $usual:expr, $serializer:expr, $type:ident { $($name:ident),+ $(,)? }
        $(without $unused:ident)?) => {{
        use serde::ser::SerializeMap as _;
        let usual = $usual;
        let mut map = $serializer.serialize_map(None)?;
        let $type { $($name,)+ $($unused: _)? } = $settings;
        $(if *$name != usual.$name {
            map.serialize_entry(stringify!($name), $name)?;
        })+
        map.end()
    }};
}

impl Serialize for Graph {
    #[rustfmt::skip]
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        changed_fields!(self, Self::default(), serializer, Self {
            channel, scale, min_hz, max_hz, min_db, max_db, live, mean, max, columns, grid, labels,
            readout, compare, reference, offset_db, difference, difference_db, reference_max,
        })
    }
}

/// Display settings of a bass panel: those of a spectrogram with other defaults, and without the
/// blend of Mid and Side. Only what differs from them is saved.
#[derive(Clone, Debug, PartialEq)]
pub struct Bass(pub Spectrum);

impl Bass {
    /// Lowest and highest frequency that it can show.
    pub const RANGE: [f32; 2] = [FREQUENCIES[0], BASS_TOP_HZ as f32];
}

impl Default for Bass {
    fn default() -> Self {
        Self(Spectrum {
            min_hz: 20.0,
            max_hz: Self::RANGE[1],
            ..Spectrum::default()
        })
    }
}

impl Serialize for Bass {
    #[rustfmt::skip]
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        changed_fields!(&self.0, Self::default().0, serializer, Spectrum {
            channel, scale, min_hz, max_hz, min_db, max_db, contrast, tilt, seconds, palette, grid,
            labels, readout,
        } without mid_side)
    }
}

impl<'de> Deserialize<'de> for Bass {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let mut all = serde_json::to_value(Self::default().0).map_err(D::Error::custom)?;
        let mut changed = serde_json::Map::deserialize(deserializer)?;
        changed.remove("mid_side");
        all.as_object_mut()
            .expect("settings are an object")
            .extend(changed);
        Spectrum::deserialize(all)
            .map(Self)
            .map_err(D::Error::custom)
    }
}

impl Checked for Bass {
    fn check(&self) -> bool {
        self.0.check() && is_allowed([self.0.min_hz, self.0.max_hz], Self::RANGE)
    }
}

impl Checked for Graph {
    fn check(&self) -> bool {
        is_allowed([self.min_hz, self.max_hz], FREQUENCIES)
            && are_levels(self.min_db, self.max_db)
            && self.columns.is_none_or(|it| Self::COLUMNS.contains(&it))
            && OFFSET_RANGE.contains(&self.offset_db)
            && Self::DIFFERENCES.contains(&self.difference_db)
    }
}

/// Display settings of a waveform panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wave {
    #[serde(
        default = "ChannelMode::usual",
        skip_serializing_if = "ChannelMode::is_usual"
    )]
    pub channel: ChannelMode,
    pub scale: Vertical,
    /// Magnifies the picture, not the readings.
    pub gain_db: f32,
    pub seconds: f32,
    pub rms: bool,
    pub grid: bool,
    pub labels: bool,
    pub readout: bool,
}

impl Wave {
    pub const GAIN: std::ops::RangeInclusive<f32> = -12.0..=48.0;
}

impl Default for Wave {
    fn default() -> Self {
        Self {
            channel: ChannelMode::Stereo,
            scale: Vertical::Linear,
            gain_db: 0.0,
            seconds: 12.0,
            rms: true,
            grid: false,
            labels: true,
            readout: true,
        }
    }
}

impl Checked for Wave {
    fn check(&self) -> bool {
        Self::GAIN.contains(&self.gain_db) && SPAN_RANGE.contains(&self.seconds)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scope {
    #[serde(
        default = "ChannelMode::usual",
        skip_serializing_if = "ChannelMode::is_usual"
    )]
    pub channel: ChannelMode,
    /// Only used for both channels together.
    pub lanes: Lanes,
    /// Vertical magnification; 1 shows full scale.
    pub gain: f32,
    pub width: f32,
    pub grid: bool,
    pub labels: bool,
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            channel: ChannelMode::Stereo,
            lanes: Lanes::Split,
            gain: 1.0,
            width: 1.5,
            grid: true,
            labels: true,
        }
    }
}

impl Checked for Scope {
    fn check(&self) -> bool {
        ZOOM_RANGE.contains(&self.gain) && LINE_RANGE.contains(&self.width)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stereo {
    pub gain: f32,
    pub width: f32,
    /// Time constant of the phosphor decay in seconds.
    pub afterglow: f32,
    pub grid: bool,
    pub correlation: bool,
    pub bands: bool,
}

impl Default for Stereo {
    fn default() -> Self {
        Self {
            gain: 1.0,
            width: 1.2,
            afterglow: 0.35,
            grid: true,
            correlation: true,
            bands: true,
        }
    }
}

impl Stereo {
    pub const AFTERGLOW: std::ops::RangeInclusive<f32> = 0.02..=3.0;
}

impl Checked for Stereo {
    fn check(&self) -> bool {
        ZOOM_RANGE.contains(&self.gain)
            && LINE_RANGE.contains(&self.width)
            && Self::AFTERGLOW.contains(&self.afterglow)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Meters {
    /// Visible readings, top to bottom.
    pub items: Vec<MeterItem>,
    /// Marker on the loudness reading in LUFS. A personal target, not a compliance check.
    pub target_lufs: f32,
    /// True peaks above this are marked, in dBTP.
    pub peak_limit: f32,
    /// Lower end of the level bars in dBFS.
    pub floor_db: f32,
}

impl Default for Meters {
    fn default() -> Self {
        Self {
            items: MeterItem::ALL.to_vec(),
            target_lufs: -23.0,
            peak_limit: -1.0,
            floor_db: -60.0,
        }
    }
}

impl Meters {
    pub const TARGETS: std::ops::RangeInclusive<f32> = -40.0..=-5.0;
    pub const PEAK_LIMITS: std::ops::RangeInclusive<f32> = -20.0..=3.0;
    pub const FLOORS: std::ops::RangeInclusive<f32> = -90.0..=-20.0;
}

impl Checked for Meters {
    fn check(&self) -> bool {
        let unique = |(index, item)| !self.items[..index].contains(item);
        self.items.iter().enumerate().all(unique)
            && Self::TARGETS.contains(&self.target_lufs)
            && Self::PEAK_LIMITS.contains(&self.peak_limit)
            && Self::FLOORS.contains(&self.floor_db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lenient::read;
    use serde_json::json;

    #[test]
    fn a_bad_value_falls_back_alone() {
        let mut issues = Vec::new();
        let settings: Settings = read(
            &json!({
                "appearance": {
                    "theme": "light",
                    "accent": "ultraviolet",
                    "scale": 99,
                    "density": "compact",
                },
                "analysis": { "fft_size": 3000, "scope_ms": 50.0 },
                "shortcuts": { "freeze": "Ctrl+Nonsense", "undo": "Ctrl+U", "bare": null },
                "from_the_future": { "x": 1 },
            }),
            &mut issues,
        );

        assert_eq!(settings.appearance.theme, ThemeChoice::Light);
        assert_eq!(settings.appearance.accent, Accent::Teal);
        assert_eq!(settings.appearance.scale, 1.0);
        assert_eq!(settings.appearance.density, Density::Compact);
        assert_eq!(settings.analysis.fft_size, 2048);
        assert_eq!(settings.analysis.scope_ms, 50.0);
        assert_eq!(settings.shortcuts.len(), 2);
        assert_eq!(settings.shortcuts["undo"].as_deref(), Some("Ctrl+U"));
        assert_eq!(settings.shortcuts["bare"], None);

        issues.sort();
        assert_eq!(
            issues,
            [
                "analysis.fft_size",
                "appearance.accent",
                "appearance.scale",
                "shortcuts.freeze",
            ]
        );
    }

    #[test]
    fn list_entries_fall_back_one_by_one() {
        let mut issues = Vec::new();
        let meters: Meters = read(
            &json!({ "items": ["levels", "teapot", "loudness", "levels"], "target_lufs": -14 }),
            &mut issues,
        );
        assert_eq!(meters.items, [MeterItem::Levels, MeterItem::Loudness]);
        assert_eq!(meters.target_lufs, -14.0);
        assert_eq!(issues, ["items[1]", "items[3]"]);
    }

    #[test]
    fn ranges_that_are_valid_together_are_kept_together() {
        let mut issues = Vec::new();
        let input = json!({ "min_hz": 30000.0, "max_hz": 90000.0 });
        let spectrum: Spectrum = read(&input, &mut issues);
        assert_eq!((spectrum.min_hz, spectrum.max_hz), (30_000.0, 90_000.0));
        assert!(issues.is_empty());
    }

    #[test]
    fn defaults_are_valid_and_garbage_yields_defaults() {
        assert!(Settings::default().check());
        assert!(Spectrum::default().check());
        assert!(Scope::default().check());
        assert!(Stereo::default().check());
        assert!(Meters::default().check());
        let settings: Settings = read(&json!([1, 2, 3]), &mut Vec::new());
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn local_settings_round_trip_and_reject_bad_fields_independently() {
        let defaults = serde_json::to_value(Settings::default()).unwrap();
        assert!(defaults["analysis"].get("local_bpm").is_none());
        assert!(defaults["analysis"].get("local_grid").is_none());
        let mut issues = Vec::new();
        let settings: Settings = read(
            &json!({"analysis": {
                "fft_size": 4096, "local_bpm": 123.0, "local_beats": 3.25,
                "local_grid": true, "local_accent": false,
            }}),
            &mut issues,
        );
        assert!(issues.is_empty());
        assert_eq!(
            settings.analysis.local_time(),
            local_time::Preferences {
                enabled: true,
                bpm: 123.0,
                beats: 3.25,
                accent: false
            }
        );
        let saved = serde_json::to_value(&settings).unwrap();
        let loaded: Settings = read(&saved, &mut issues);
        assert_eq!(loaded, settings);
        let invalid: Settings = read(
            &json!({"analysis": {"local_bpm": -1, "local_beats": 2.5, "local_grid": true}}),
            &mut issues,
        );
        assert_eq!(invalid.analysis.local_bpm, 120.0);
        assert_eq!(invalid.analysis.local_beats, 2.5);
        assert!(invalid.analysis.local_grid);
        assert_eq!(issues, ["analysis.local_bpm"]);
    }

    #[test]
    fn analysis_defaults_match_the_contract() {
        assert_eq!(Analysis::default().config(), AnalysisConfig::default());
    }
}
