//! Arrangement of panels in windows, as plain data.
//!
//! This tree is what gets saved, restored, undone and tested. While a window is on screen, its
//! space lives in an `egui_dock::DockState`; `to_dock` and `from_dock` convert between the two.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

use eframe::egui::{Rect, Vec2, pos2, vec2};
use egui_dock::{DockState, NodeIndex, Split, Surface, SurfaceIndex, Tree};
use serde::Serialize;
use serde_json::Value;

use crate::{
    lenient,
    settings::{
        Bass, ChannelMode, Choice as _, Graph, MeterItem, Meters, Scale, Scope, Spectrum, Stereo,
        Wave, choices,
    },
};

// These limits hold for every layout, loaded or edited, so that what is saved can be read again.
const MAX_DEPTH: usize = 8;
pub const MAX_PANELS: usize = 48;
pub const MAX_WINDOWS: usize = 16;
/// Nesting that is still read, to be rebuilt more evenly.
const MAX_READ_DEPTH: usize = 64;
/// Panels with a smaller share cannot be told apart from hidden ones. Wide enough for the ratios
/// that arise when a row of many panels is nested in another way.
const SHARES: std::ops::RangeInclusive<f32> = 0.0001..=0.9999;
const WINDOW_SIDES: std::ops::RangeInclusive<f32> = 100.0..=10_000.0;
const DEFAULT_SIZE: [f32; 2] = [720.0, 480.0];
const DEFAULT_PLACE: [f32; 4] = [80.0, 80.0, DEFAULT_SIZE[0], DEFAULT_SIZE[1]];
/// Named as an issue when groups had to be left out for the nesting limit.
pub const NESTED_TOO_DEEPLY: &str = "a group nested too deeply";
/// Number of the main window. Detached windows count up from 2.
pub const MAIN: u32 = 1;

choices!(
    Kind {
        Spectrogram = "Spectrogram",
        Mel = "Mel",
        Bass = "Bass",
        Spectrum = "Spectrum",
        Waveform = "Waveform",
        Scope = "Oscilloscope",
        Stereo = "Stereo field",
        Meters = "Meters",
        Audit = "File audit",
    }
);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Axis {
    Row,
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Above,
    Below,
}

impl Side {
    pub fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Row,
            Self::Above | Self::Below => Axis::Column,
        }
    }

    fn is_before(self) -> bool {
        matches!(self, Self::Left | Self::Above)
    }
}

/// What a panel shows, with its own display settings.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", content = "settings", rename_all = "kebab-case")]
pub enum View {
    Spectrogram(Spectrum),
    Mel(Spectrum),
    Bass(Bass),
    Spectrum(Graph),
    Waveform(Wave),
    Scope(Scope),
    Stereo(Stereo),
    Meters(Meters),
    Audit,
}

impl View {
    pub fn new(kind: Kind) -> Self {
        match kind {
            Kind::Spectrogram => Self::Spectrogram(Spectrum::default()),
            Kind::Mel => Self::Mel(Spectrum::default()),
            Kind::Bass => Self::Bass(Bass::default()),
            Kind::Spectrum => Self::Spectrum(Graph::default()),
            Kind::Waveform => Self::Waveform(Wave::default()),
            Kind::Scope => Self::Scope(Scope::default()),
            Kind::Stereo => Self::Stereo(Stereo::default()),
            Kind::Meters => Self::Meters(Meters::default()),
            Kind::Audit => Self::Audit,
        }
    }

    /// Seconds of history on screen, if it shows any.
    pub fn span(&self) -> Option<f32> {
        match self {
            Self::Spectrogram(view) | Self::Mel(view) | Self::Bass(Bass(view)) => {
                Some(view.seconds)
            }
            Self::Waveform(view) => Some(view.seconds),
            _ => None,
        }
    }

    pub fn span_mut(&mut self) -> Option<&mut f32> {
        match self {
            Self::Spectrogram(view) | Self::Mel(view) | Self::Bass(Bass(view)) => {
                Some(&mut view.seconds)
            }
            Self::Waveform(view) => Some(&mut view.seconds),
            _ => None,
        }
    }

    /// Which channel it shows, if that can be chosen.
    pub fn channel(&self) -> Option<ChannelMode> {
        match self {
            Self::Spectrogram(view) | Self::Mel(view) | Self::Bass(Bass(view)) => {
                Some(view.channel)
            }
            Self::Spectrum(view) => Some(view.channel),
            Self::Waveform(view) => Some(view.channel),
            Self::Scope(view) => Some(view.channel),
            _ => None,
        }
    }

    pub fn channel_mut(&mut self) -> Option<&mut ChannelMode> {
        match self {
            Self::Spectrogram(view) | Self::Mel(view) | Self::Bass(Bass(view)) => {
                Some(&mut view.channel)
            }
            Self::Spectrum(view) => Some(&mut view.channel),
            Self::Waveform(view) => Some(&mut view.channel),
            Self::Scope(view) => Some(&mut view.channel),
            _ => None,
        }
    }

    pub fn kind(&self) -> Kind {
        match self {
            Self::Spectrogram(_) => Kind::Spectrogram,
            Self::Mel(_) => Kind::Mel,
            Self::Bass(_) => Kind::Bass,
            Self::Spectrum(_) => Kind::Spectrum,
            Self::Waveform(_) => Kind::Waveform,
            Self::Scope(_) => Kind::Scope,
            Self::Stereo(_) => Kind::Stereo,
            Self::Meters(_) => Kind::Meters,
            Self::Audit => Kind::Audit,
        }
    }

    pub fn parse(value: &Value, issues: &mut Vec<String>) -> Option<Self> {
        let kind = Kind::ALL
            .iter()
            .find(|kind| serde_json::to_value(kind).ok().as_ref() == value.get("kind"))?;
        let settings = value.get("settings").unwrap_or(&Value::Null);
        let empty = Value::Object(serde_json::Map::new());
        let settings = if settings.is_null() { &empty } else { settings };
        Some(match kind {
            Kind::Spectrogram => Self::Spectrogram(lenient::read(settings, issues)),
            Kind::Mel => Self::Mel(lenient::read(settings, issues)),
            Kind::Bass => Self::Bass(lenient::read(settings, issues)),
            Kind::Spectrum => Self::Spectrum(lenient::read(settings, issues)),
            Kind::Waveform => Self::Waveform(lenient::read(settings, issues)),
            Kind::Scope => Self::Scope(lenient::read(settings, issues)),
            Kind::Stereo => Self::Stereo(lenient::read(settings, issues)),
            Kind::Meters => Self::Meters(lenient::read(settings, issues)),
            Kind::Audit => Self::Audit,
        })
    }
}

pub type PanelId = u64;

/// Which layout it is while the app runs, whatever it is called. It is not saved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutId(u64);

impl LayoutId {
    pub fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// The panel that something is for. Another layout can have the same one, for example after it was
/// closed here and reopened there, so its own layout is a part of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub layout: LayoutId,
    pub panel: PanelId,
}

/// The new IDs of panels by their old ones.
pub type Renewed = HashMap<PanelId, PanelId>;

/// One panel instance. The ID identifies it while the app runs and is not saved.
#[derive(Clone, Debug, Serialize)]
pub struct Panel {
    #[serde(skip)]
    pub id: PanelId,
    /// Whether it shares time with the other linked panels: cursor, freeze and span. Only saved if
    /// it does not, so that files of earlier versions mean the same as before.
    #[serde(skip_serializing_if = "is_true")]
    pub linked: bool,
    #[serde(flatten)]
    pub view: View,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
fn is_true(value: &bool) -> bool {
    *value
}

impl PartialEq for Panel {
    fn eq(&self, other: &Self) -> bool {
        self.view == other.view && self.linked == other.linked
    }
}

impl Panel {
    fn next_id() -> PanelId {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    pub fn new(view: View) -> Self {
        Self {
            id: Self::next_id(),
            linked: true,
            view,
        }
    }

    /// Whether resetting it would change anything. The span belongs to all linked panels.
    pub fn is_default(&self) -> bool {
        let mut default = View::new(self.view.kind());
        if let (Some(seconds), Some(own)) = (self.view.span(), default.span_mut()) {
            *own = seconds;
        }
        self.linked && self.view == default
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Layout {
    pub locked: bool,
    /// The first one is the main window.
    pub windows: Vec<WindowLayout>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WindowLayout {
    pub number: u32,
    /// Requested size in points. The compositor decides the real one.
    pub size: [f32; 2],
    pub bare: bool,
    #[serde(flatten)]
    pub space: Space,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Space {
    pub root: Option<Node>,
    pub floating: Vec<Floating>,
}

/// A group that floats inside its window.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Floating {
    /// x, y, width, height in points.
    pub rect: [f32; 4],
    pub root: Node,
}

/// Rectangles of the floating groups of a dock. The dock has them placed, but does not tell where
/// they are.
pub type Places = HashMap<SurfaceIndex, [f32; 4]>;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Node {
    Split {
        split: Axis,
        /// Share of the first child, between 0 and 1.
        ratio: f32,
        first: Box<Node>,
        second: Box<Node>,
    },
    Tabs {
        tabs: Vec<Panel>,
        active: usize,
    },
}

impl Node {
    pub fn tabs(tabs: Vec<Panel>) -> Self {
        Self::Tabs { tabs, active: 0 }
    }

    pub fn split(split: Axis, ratio: f32, first: Self, second: Self) -> Self {
        Self::Split {
            split,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    pub fn panels(&self) -> Vec<&Panel> {
        match self {
            Self::Split { first, second, .. } => {
                let mut panels = first.panels();
                panels.extend(second.panels());
                panels
            }
            Self::Tabs { tabs, .. } => tabs.iter().collect(),
        }
    }

    pub fn contains(&self, id: PanelId) -> bool {
        self.panels().iter().any(|panel| panel.id == id)
    }

    /// How many groups there are below each other at most.
    fn rows(&self) -> usize {
        match self {
            Self::Split {
                split,
                first,
                second,
                ..
            } => match split {
                Axis::Column => first.rows() + second.rows(),
                Axis::Row => first.rows().max(second.rows()),
            },
            Self::Tabs { .. } => 1,
        }
    }

    fn panel_mut(&mut self, id: PanelId) -> Option<&mut Panel> {
        match self {
            Self::Split { first, second, .. } => {
                first.panel_mut(id).or_else(|| second.panel_mut(id))
            }
            Self::Tabs { tabs, .. } => tabs.iter_mut().find(|panel| panel.id == id),
        }
    }

    /// The tab group that holds the panel.
    pub fn group(&self, id: PanelId) -> Option<&Self> {
        match self {
            Self::Split { first, second, .. } => first.group(id).or_else(|| second.group(id)),
            Self::Tabs { .. } => self.contains(id).then_some(self),
        }
    }

    fn group_mut(&mut self, id: PanelId) -> Option<&mut Self> {
        if !self.contains(id) {
            return None;
        }
        match self {
            Self::Split { first, second, .. } => {
                if first.contains(id) {
                    first.group_mut(id)
                } else {
                    second.group_mut(id)
                }
            }
            Self::Tabs { .. } => Some(self),
        }
    }

    /// Takes a panel out and closes the hole it leaves.
    fn without(self, id: PanelId, taken: &mut Option<Panel>) -> Option<Self> {
        match self {
            Self::Split {
                split,
                ratio,
                first,
                second,
            } => match (first.without(id, taken), second.without(id, taken)) {
                (Some(first), Some(second)) => Some(Self::split(split, ratio, first, second)),
                (rest, None) | (None, rest) => rest,
            },
            Self::Tabs { mut tabs, active } => {
                let removed = tabs.iter().position(|panel| panel.id == id);
                if let Some(index) = removed {
                    *taken = Some(tabs.remove(index));
                }
                // The selected tab stays selected.
                let active = active - usize::from(removed.is_some_and(|index| index < active));
                let active = active.min(tabs.len().saturating_sub(1));
                (!tabs.is_empty()).then_some(Self::Tabs { tabs, active })
            }
        }
    }

    fn insert_beside(&mut self, target: PanelId, side: Side, node: Self) {
        if let Some(group) = self.group_mut(target) {
            let old = std::mem::replace(group, Self::tabs(Vec::new()));
            *group = old.joined(side, node, 0.5);
        }
    }

    /// Places `node` on one side of this one. `share` is the part this node keeps.
    pub fn joined(self, side: Side, node: Self, share: f32) -> Self {
        if side.is_before() {
            Self::split(side.axis(), 1.0 - share, node, self)
        } else {
            Self::split(side.axis(), share, self, node)
        }
    }

    /// Gives every panel along one line the same size.
    fn equalize(&mut self) {
        if let Self::Split {
            split,
            ratio,
            first,
            second,
        } = self
        {
            first.equalize();
            second.equalize();
            let (a, b) = (first.span(*split), second.span(*split));
            *ratio = a / (a + b);
        }
    }

    fn depth(&self) -> usize {
        match self {
            Self::Split { first, second, .. } => 1 + first.depth().max(second.depth()),
            Self::Tabs { .. } => 0,
        }
    }

    /// The same picture within the nesting limit, or `None` if that is impossible.
    fn fitted(self) -> Option<Self> {
        let node = if self.depth() > MAX_DEPTH {
            self.balanced()?
        } else {
            self
        };
        (node.depth() <= MAX_DEPTH).then_some(node)
    }

    /// Nests rows and columns as little as possible. Every group keeps its place and its share.
    /// Returns `None` if a divider cannot express these shares.
    fn balanced(self) -> Option<Self> {
        let Self::Split { split, .. } = &self else {
            return Some(self);
        };
        let axis = *split;
        let mut line = Vec::new();
        self.line(axis, 1.0, &mut line);
        let mut parts = Vec::new();
        for (node, share) in line {
            parts.push((node.balanced()?, share));
        }
        while parts.len() > 1 {
            // Joining the flattest neighbours first keeps the whole flat.
            let depth = |at: usize| parts[at].0.depth().max(parts[at + 1].0.depth());
            let at = (0..parts.len() - 1).min_by_key(|at| depth(*at))?;
            let (second, b) = parts.remove(at + 1);
            let (first, a) = parts.remove(at);
            let ratio = (a / (a + b)) as f32;
            if !SHARES.contains(&ratio) {
                return None;
            }
            parts.insert(at, (Self::split(axis, ratio, first, second), a + b));
        }
        parts.pop().map(|(node, _)| node)
    }

    /// The groups along one line with their shares of it, which can be far too small for `f32`.
    fn line(self, axis: Axis, share: f64, out: &mut Vec<(Self, f64)>) {
        match self {
            Self::Split {
                split,
                ratio,
                first,
                second,
            } if split == axis => {
                let ratio = f64::from(ratio);
                first.line(axis, share * ratio, out);
                second.line(axis, share * (1.0 - ratio), out);
            }
            node => out.push((node, share)),
        }
    }

    fn span(&self, axis: Axis) -> f32 {
        match self {
            Self::Split {
                split,
                first,
                second,
                ..
            } => {
                let (a, b) = (first.span(axis), second.span(axis));
                if *split == axis { a + b } else { a.max(b) }
            }
            Self::Tabs { .. } => 1.0,
        }
    }

    /// The nearest divider along `axis` that bounds the panel: its ratio and whether the panel is
    /// on the first side.
    fn divider(&mut self, id: PanelId, axis: Axis) -> Option<(&mut f32, bool)> {
        let Self::Split {
            split,
            ratio,
            first,
            second,
        } = self
        else {
            return None;
        };
        let in_first = first.contains(id);
        if !in_first && !second.contains(id) {
            return None;
        }
        let child = if in_first { first } else { second };
        match child.divider(id, axis) {
            Some(found) => Some(found),
            None => (*split == axis).then_some((ratio, in_first)),
        }
    }

    fn rects<'a>(&'a self, rect: Rect, out: &mut Vec<(Rect, &'a Self)>) {
        match self {
            Self::Split {
                split,
                ratio,
                first,
                second,
            } => {
                let (a, b) = match split {
                    Axis::Row => rect.split_left_right_at_x(rect.left() + rect.width() * ratio),
                    Axis::Column => rect.split_top_bottom_at_y(rect.top() + rect.height() * ratio),
                };
                first.rects(a, out);
                second.rects(b, out);
            }
            Self::Tabs { .. } => out.push((rect, self)),
        }
    }

    fn parse(
        value: &Value,
        depth: usize,
        budget: &mut usize,
        issues: &mut Vec<String>,
    ) -> Option<Self> {
        if let Some(tabs) = value.get("tabs").and_then(Value::as_array) {
            let mut panels = Vec::new();
            for tab in tabs {
                match View::parse(tab, issues) {
                    Some(view) if *budget > 0 => {
                        *budget -= 1;
                        let linked = tab.get("linked").map(Value::as_bool);
                        if linked == Some(None) {
                            issues.push("a linked panel".to_owned());
                        }
                        panels.push(Panel {
                            linked: linked.flatten().unwrap_or(true),
                            ..Panel::new(view)
                        });
                    }
                    _ => issues.push("a panel".to_owned()),
                }
            }
            let active = field(value, "active", "a selected tab", issues, Value::as_u64);
            let active = active.unwrap_or(0) as usize;
            let active = active.min(panels.len().saturating_sub(1));
            return (!panels.is_empty()).then_some(Self::Tabs {
                tabs: panels,
                active,
            });
        }

        let split = match value.get("split").and_then(Value::as_str) {
            Some("row") => Axis::Row,
            Some("column") => Axis::Column,
            _ => {
                issues.push("a group".to_owned());
                return None;
            }
        };
        if depth == 0 {
            issues.push(NESTED_TOO_DEEPLY.to_owned());
            return None;
        }
        let ratio = field(value, "ratio", "a divider position", issues, |value| {
            let ratio = value.as_f64()? as f32;
            SHARES.contains(&ratio).then_some(ratio)
        });
        let ratio = ratio.unwrap_or(0.5);
        let mut child = |key| {
            let child = value.get(key).unwrap_or(&Value::Null);
            Self::parse(child, depth - 1, budget, issues)
        };
        match (child("first"), child("second")) {
            (Some(first), Some(second)) => Some(Self::split(split, ratio, first, second)),
            (rest, None) | (None, rest) => rest,
        }
    }
}

impl Space {
    /// The part of the window that each group takes, with the panel it starts with.
    #[cfg(test)]
    pub fn shares(&self) -> Vec<(Kind, f64)> {
        fn collect(node: &Node, share: f64, out: &mut Vec<(Kind, f64)>) {
            match node {
                Node::Split {
                    ratio,
                    first,
                    second,
                    ..
                } => {
                    collect(first, share * f64::from(*ratio), out);
                    collect(second, share * (1.0 - f64::from(*ratio)), out);
                }
                Node::Tabs { tabs, .. } => out.push((tabs[0].view.kind(), share)),
            }
        }
        let mut shares = Vec::new();
        self.nodes()
            .for_each(|node| collect(node, 1.0, &mut shares));
        shares
    }

    pub fn single(panel: Panel) -> Self {
        Self {
            root: Some(Node::tabs(vec![panel])),
            floating: Vec::new(),
        }
    }

    fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.root
            .iter()
            .chain(self.floating.iter().map(|floating| &floating.root))
    }

    fn nodes_mut(&mut self) -> impl Iterator<Item = &mut Node> {
        let floating = self.floating.iter_mut().map(|floating| &mut floating.root);
        self.root.iter_mut().chain(floating)
    }

    pub fn panels(&self) -> Vec<&Panel> {
        self.nodes().flat_map(Node::panels).collect()
    }

    /// How many groups there are below each other at most, without those that float.
    pub fn rows(&self) -> usize {
        self.root.as_ref().map_or(0, Node::rows)
    }

    pub fn group(&self, id: PanelId) -> Option<&Node> {
        self.nodes().find_map(|node| node.group(id))
    }

    pub fn take(&mut self, id: PanelId) -> Option<Panel> {
        let mut taken = None;
        self.root = self
            .root
            .take()
            .and_then(|root| root.without(id, &mut taken));
        self.floating = std::mem::take(&mut self.floating)
            .into_iter()
            .filter_map(|floating| {
                Some(Floating {
                    rect: floating.rect,
                    root: floating.root.without(id, &mut taken)?,
                })
            })
            .collect();
        taken
    }

    /// Adds a panel as a tab next to `beside`, or to the first group.
    pub fn add_tab(&mut self, beside: Option<PanelId>, panel: Panel) {
        let target = beside
            .filter(|id| self.group(*id).is_some())
            .or_else(|| self.panels().first().map(|panel| panel.id));
        let group = target.and_then(|id| self.nodes_mut().find_map(|node| node.group_mut(id)));
        if let Some(Node::Tabs { tabs, active }) = group {
            tabs.push(panel);
            *active = tabs.len() - 1;
        } else {
            *self = Self::single(panel);
        }
    }

    pub fn add_beside(&mut self, target: PanelId, side: Side, panel: Panel) {
        let node = Node::tabs(vec![panel]);
        if let Some(root) = self.nodes_mut().find(|node| node.contains(target)) {
            root.insert_beside(target, side, node);
        }
    }

    /// Adds a whole arrangement at the edge of this one, keeping its shape.
    pub fn attach(&mut self, other: Self, side: Side) {
        self.root = match (self.root.take(), other.root) {
            (Some(root), Some(node)) => Some(root.joined(side, node, 0.62)),
            (root, node) => root.or(node),
        };
        self.floating.extend(other.floating);
    }

    /// Moves a panel one step in a direction: out of its tab group, past its neighbour, or to the
    /// edge of the window.
    pub fn shift(&mut self, id: PanelId, side: Side) {
        let Some(Node::Tabs { tabs, .. }) = self.group(id) else {
            return;
        };
        let sibling = tabs.iter().map(|panel| panel.id).find(|other| *other != id);
        let neighbour = self.neighbour(id, side);
        if sibling.is_none() && neighbour.is_none() && self.panels().len() == 1 {
            return;
        }
        let Some(panel) = self.take(id) else { return };
        if let Some(target) = sibling.or(neighbour) {
            self.add_beside(target, side, panel);
        } else {
            let node = Node::tabs(vec![panel]);
            self.root = Some(match self.root.take() {
                Some(root) => root.joined(side, node, 0.5),
                None => node,
            });
        }
    }

    /// The visible panel next to this one in a direction.
    pub fn neighbour(&self, id: PanelId, side: Side) -> Option<PanelId> {
        let mut rects = Vec::new();
        let unit = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 1000.0));
        self.root.as_ref()?.rects(unit, &mut rects);
        let from = rects.iter().find(|(_, node)| node.contains(id))?.0;
        let gap = |rect: Rect| match side {
            Side::Left => from.left() - rect.right(),
            Side::Right => rect.left() - from.right(),
            Side::Above => from.top() - rect.bottom(),
            Side::Below => rect.top() - from.bottom(),
        };
        let overlap = |rect: Rect| match side.axis() {
            Axis::Row => from.bottom().min(rect.bottom()) - from.top().max(rect.top()),
            Axis::Column => from.right().min(rect.right()) - from.left().max(rect.left()),
        };
        rects
            .iter()
            .filter(|(rect, _)| gap(*rect) > -1.0 && overlap(*rect) > 1.0)
            .min_by(|(a, _), (b, _)| {
                let key = |rect: Rect| gap(rect) * 1000.0 - overlap(rect);
                key(*a).total_cmp(&key(*b))
            })
            .and_then(|(_, node)| match node {
                Node::Tabs { tabs, active } => Some(tabs[*active].id),
                Node::Split { .. } => None,
            })
    }

    /// Brings the nesting within the limit without changing the picture. Returns whether it fits.
    pub fn fit(&mut self) -> bool {
        self.nodes_mut().all(|node| {
            if node.depth() <= MAX_DEPTH {
                return true;
            }
            let fitted = node.clone().fitted();
            let fits = fitted.is_some();
            if let Some(fitted) = fitted {
                *node = fitted;
            }
            fits
        })
    }

    pub fn equalize(&mut self) {
        self.nodes_mut().for_each(Node::equalize);
    }

    /// Share of its nearest divider that the panel occupies, or `None` if nothing divides it.
    pub fn share(&mut self, id: PanelId, axis: Axis) -> Option<f32> {
        let (ratio, first) = self.nodes_mut().find_map(|node| node.divider(id, axis))?;
        Some(if first { *ratio } else { 1.0 - *ratio })
    }

    pub fn set_share(&mut self, id: PanelId, axis: Axis, share: f32) {
        let share = share.clamp(0.05, 0.95);
        if let Some((ratio, first)) = self.nodes_mut().find_map(|node| node.divider(id, axis)) {
            *ratio = if first { share } else { 1.0 - share };
        }
    }

    /// Focuses the group that holds `focus`, or the first one. The selected tabs stay as they are.
    pub fn to_dock(&self, focus: Option<PanelId>) -> (DockState<Panel>, Places) {
        let mut dock = DockState::new(Vec::new());
        let mut places = Places::new();
        if let Some(root) = &self.root {
            fill(dock.main_surface_mut(), NodeIndex::root(), root);
        }
        for floating in &self.floating {
            let surface = dock.add_window(vec![floating.root.panels()[0].clone()]);
            fill(&mut dock[surface], NodeIndex::root(), &floating.root);
            places.insert(surface, floating.rect);
            let [x, y, width, height] = floating.rect;
            if let Some(state) = dock.get_window_state_mut(surface) {
                state.set_position(pos2(x, y)).set_size(vec2(width, height));
            }
        }
        let focus = focus.filter(|id| self.group(*id).is_some());
        let focus = focus.or_else(|| self.panels().first().map(|panel| panel.id));
        if let Some(path) = dock.find_tab_from(|panel| Some(panel.id) == focus) {
            dock.set_focused_node_and_surface(path.node_path());
        }
        (dock, places)
    }

    pub fn from_dock(dock: &DockState<Panel>, places: &Places) -> Self {
        let mut space = Self::default();
        for (index, surface) in dock.iter_surfaces_indexed() {
            match surface {
                Surface::Window(tree, _) => {
                    // One that was just dragged out has not been drawn yet.
                    let rect = places.get(&index).copied().unwrap_or(DEFAULT_PLACE);
                    if let Some(root) = read_tree(tree, NodeIndex::root()) {
                        let rect = floating_rect(rect);
                        space.floating.push(Floating { rect, root });
                    }
                }
                _ if index == SurfaceIndex::main() => {
                    space.root = surface
                        .node_tree()
                        .and_then(|tree| read_tree(tree, NodeIndex::root()));
                }
                _ => {}
            }
        }
        space
    }

    fn parse(value: &Value, budget: &mut usize, issues: &mut Vec<String>) -> Self {
        let mut read = |value: &Value, issues: &mut Vec<String>| {
            // Nested more deeply than necessary is fine, as long as it can be rebuilt.
            let (mut left, mut found) = (*budget, Vec::new());
            let root = Node::parse(value, MAX_READ_DEPTH, &mut left, &mut found);
            if let Some(root) = root.and_then(Node::fitted) {
                *budget = left;
                issues.extend(found);
                return Some(root);
            }
            Node::parse(value, MAX_DEPTH, budget, issues)
        };
        let root = value.get("root").filter(|root| !root.is_null());
        let root = root.and_then(|root| read(root, issues));
        let floating = value.get("floating").and_then(Value::as_array);
        let floating = floating.into_iter().flatten().filter_map(|value| {
            let root = read(value.get("root")?, issues)?;
            let rect = field(value, "rect", "a floating position", issues, numbers);
            let rect = floating_rect(rect.unwrap_or(DEFAULT_PLACE));
            Some(Floating { rect, root })
        });
        Self {
            root,
            floating: floating.collect(),
        }
    }
}

/// The dock itself keeps floating groups inside the window.
fn floating_rect([x, y, width, height]: [f32; 4]) -> [f32; 4] {
    [x, y, width.clamp(120.0, 4000.0), height.clamp(80.0, 4000.0)]
}

/// A window size that can be read again.
pub fn window_size(size: Vec2) -> [f32; 2] {
    let side = |side: f32| side.clamp(*WINDOW_SIDES.start(), *WINDOW_SIDES.end());
    [side(size.x), side(size.y)]
}

fn fill(tree: &mut Tree<Panel>, at: NodeIndex, node: &Node) {
    match node {
        Node::Tabs { tabs, active } => {
            tree[at] = egui_dock::Node::leaf_with(tabs.clone());
            if let Some(leaf) = tree[at].get_leaf_mut() {
                leaf.active = (*active).into();
            }
        }
        Node::Split {
            split,
            ratio,
            first,
            second,
        } => {
            let split = match split {
                Axis::Row => Split::Right,
                Axis::Column => Split::Below,
            };
            let placeholder = || egui_dock::Node::leaf(second.panels()[0].clone());
            tree[at] = placeholder();
            let [first_at, second_at] = tree.split(at, split, *ratio, placeholder());
            fill(tree, first_at, first);
            fill(tree, second_at, second);
        }
    }
}

fn read_tree(tree: &Tree<Panel>, at: NodeIndex) -> Option<Node> {
    if at.0 >= tree.len() {
        return None;
    }
    let (axis, ratio) = match &tree[at] {
        egui_dock::Node::Empty => return None,
        egui_dock::Node::Leaf(leaf) => {
            return (!leaf.tabs.is_empty()).then(|| Node::Tabs {
                tabs: leaf.tabs.clone(),
                active: leaf.active.0.min(leaf.tabs.len() - 1),
            });
        }
        egui_dock::Node::Horizontal(split) => (Axis::Row, split.fraction),
        egui_dock::Node::Vertical(split) => (Axis::Column, split.fraction),
    };
    match (read_tree(tree, at.left()), read_tree(tree, at.right())) {
        (Some(first), Some(second)) => {
            let ratio = ratio.clamp(*SHARES.start(), *SHARES.end());
            Some(Node::split(axis, ratio, first, second))
        }
        (rest, None) | (None, rest) => rest,
    }
}

impl WindowLayout {
    /// Without the time spans of panels that are not on screen. Those change with the linked ones
    /// that are, and nobody can see it.
    pub fn seen(mut self, on_screen: &[PanelId]) -> Self {
        fn forget(node: &mut Node, on_screen: &[PanelId]) {
            match node {
                Node::Split { first, second, .. } => {
                    forget(first, on_screen);
                    forget(second, on_screen);
                }
                Node::Tabs { tabs, .. } => {
                    let hidden = |panel: &&mut Panel| !on_screen.contains(&panel.id);
                    for panel in tabs.iter_mut().filter(hidden) {
                        if let Some(span) = panel.view.span_mut() {
                            *span = 0.0;
                        }
                    }
                }
            }
        }
        let floating = self.space.floating.iter_mut().map(|group| &mut group.root);
        for root in self.space.root.iter_mut().chain(floating) {
            forget(root, on_screen);
        }
        self
    }
}

impl Layout {
    pub fn panels(&self) -> Vec<&Panel> {
        self.windows
            .iter()
            .flat_map(|window| window.space.panels())
            .collect()
    }

    /// The same with panels of its own, for a copy.
    pub fn renewed(&self) -> (Self, Renewed) {
        let mut copy = self.clone();
        let ids = self.panels().into_iter().map(|panel| panel.id);
        let ids: Renewed = ids.map(|id| (id, Panel::next_id())).collect();
        for (old, new) in &ids {
            if let Some(panel) = copy.panel_mut(*old) {
                panel.id = *new;
            }
        }
        (copy, ids)
    }

    pub fn panel_mut(&mut self, id: PanelId) -> Option<&mut Panel> {
        let mut nodes = self.windows.iter_mut().flat_map(|it| it.space.nodes_mut());
        nodes.find_map(|node| node.panel_mut(id))
    }

    /// The parts that count as a change: not the selected tabs, window sizes or float positions.
    pub fn arrangement(&self) -> Self {
        fn reset(node: &mut Node) {
            match node {
                Node::Split { first, second, .. } => {
                    reset(first);
                    reset(second);
                }
                Node::Tabs { active, .. } => *active = 0,
            }
        }
        let mut layout = self.clone();
        for window in &mut layout.windows {
            window.size = DEFAULT_SIZE;
            window.space.nodes_mut().for_each(reset);
            for floating in &mut window.space.floating {
                floating.rect = [0.0; 4];
            }
        }
        layout
    }

    /// Reads a layout and leaves out what is invalid. Returns `None` if there is no layout at all.
    pub fn parse(value: &Value, issues: &mut Vec<String>) -> Option<Self> {
        let list = value.get("windows")?.as_array()?;
        let mut budget = MAX_PANELS;
        let mut windows: Vec<WindowLayout> = Vec::new();
        for value in list {
            if !value.is_object() || windows.len() == MAX_WINDOWS {
                issues.push("a window".to_owned());
                continue;
            }
            let space = Space::parse(value, &mut budget, issues);
            let number = field(value, "number", "a window number", issues, |value| {
                let number = u32::try_from(value.as_u64()?).ok()?;
                let taken = windows.iter().any(|window| window.number == number);
                ((MAIN..=999).contains(&number) && !taken).then_some(number)
            });
            let number = number.unwrap_or_else(|| {
                let main = |value: &Value| value.get("number") == Some(&MAIN.into());
                if windows.is_empty() && !list.iter().any(main) {
                    MAIN
                } else {
                    free_number(&windows)
                }
            });
            if number != MAIN && space.panels().is_empty() {
                // Panels that were there but invalid are already in the list.
                continue;
            }
            let size = field(value, "size", "a window size", issues, |value| {
                let size = numbers(value)?;
                size.iter()
                    .all(|side| WINDOW_SIDES.contains(side))
                    .then_some(size)
            });
            windows.push(WindowLayout {
                number,
                size: size.unwrap_or(DEFAULT_SIZE),
                bare: field(value, "bare", "a bare mode", issues, Value::as_bool).unwrap_or(false),
                space,
            });
        }
        if windows.is_empty() {
            return None;
        }
        // The main window leads. The others stay as they were, or saving would reorder the file.
        windows.sort_by_key(|window| window.number != MAIN);
        if windows[0].number != MAIN {
            // Never start with an empty main window while other windows hold the panels.
            windows[0].number = MAIN;
        }
        Some(Self {
            locked: field(value, "locked", "a layout lock", issues, Value::as_bool)
                .unwrap_or(false),
            windows,
        })
    }
}

/// Reads an optional entry. Only one that is present but invalid is an issue.
fn field<T>(
    value: &Value,
    key: &str,
    name: &str,
    issues: &mut Vec<String>,
    read: impl FnOnce(&Value) -> Option<T>,
) -> Option<T> {
    let result = read(value.get(key)?);
    if result.is_none() {
        issues.push(name.to_owned());
    }
    result
}

fn numbers<const N: usize>(value: &Value) -> Option<[f32; N]> {
    let list = value.as_array()?.iter();
    let list: Option<Vec<f32>> = list.map(|number| Some(number.as_f64()? as f32)).collect();
    list?.try_into().ok()
}

/// The lowest unused number for a detached window, so that window rules keep matching.
pub fn free_number(windows: &[WindowLayout]) -> u32 {
    (MAIN + 1..)
        .find(|number| windows.iter().all(|window| window.number != *number))
        .expect("fewer windows than numbers")
}

/// All built-in layouts, in the order in which they came.
pub const BUILTIN: [&str; 10] = [
    "Overview",
    "Spectrum",
    "Stereo",
    "Metering",
    "Two windows",
    LATER[0],
    LATER[1],
    LATER[2],
    LATER[3],
    LATER[4],
];
/// Those that came after the first version. They are listed after those of the user, so that these
/// keep their places and shortcuts, and each is left out if one of them has its name. New ones go to
/// the end.
pub const LATER: [&str; 5] = ["Bass", "Mix", "Master", "File audit", "Tile"];
/// Those that are made for a task, in the order of the menu.
pub const TASKS: [&str; 5] = ["Mix", "Bass", "Master", "File audit", "Tile"];

/// What a built-in layout is for, in a few words.
pub fn purpose(name: &str) -> &'static str {
    match name {
        "Mix" => "balance, now and over time",
        "Bass" => "what the low end does",
        "Master" => "reference, width and loudness",
        "File audit" => "check a finished file",
        "Tile" => "one graph in a small window",
        "Overview" => "a bit of everything",
        "Spectrum" => "three frequency scales",
        "Stereo" => "width and phase",
        "Metering" => "live levels and a file",
        "Two windows" => "meters beside the picture",
        _ => "",
    }
}

pub fn builtin(name: &str) -> Option<Layout> {
    let tabs = |kinds: &[Kind]| {
        let panel = |kind: &Kind| Panel::new(View::new(*kind));
        Node::tabs(kinds.iter().map(panel).collect())
    };
    let row = |ratio, first, second| Node::split(Axis::Row, ratio, first, second);
    let column = |ratio, first, second| Node::split(Axis::Column, ratio, first, second);
    let window = |number, size, root| WindowLayout {
        number,
        size,
        bare: false,
        space: Space {
            root: Some(root),
            floating: Vec::new(),
        },
    };
    let main = |root| vec![window(MAIN, [1280.0, 800.0], root)];
    // It says itself what to do as long as it has no reference.
    let comparison = || {
        let graph = Graph {
            compare: true,
            ..Graph::default()
        };
        Node::tabs(vec![Panel::new(View::Spectrum(graph))])
    };

    let windows = match name {
        "Overview" => main(row(
            0.66,
            column(
                0.62,
                tabs(&[Kind::Spectrogram, Kind::Mel]),
                tabs(&[Kind::Scope]),
            ),
            column(
                0.5,
                tabs(&[Kind::Stereo]),
                tabs(&[Kind::Meters, Kind::Audit]),
            ),
        )),
        "Spectrum" => {
            let linear = Spectrum {
                scale: Scale::Linear,
                ..Spectrum::default()
            };
            let linear = Node::tabs(vec![Panel::new(View::Spectrogram(linear))]);
            main(column(
                0.5,
                tabs(&[Kind::Spectrogram]),
                row(0.5, linear, tabs(&[Kind::Mel])),
            ))
        }
        "Stereo" => main(row(
            0.55,
            tabs(&[Kind::Stereo]),
            column(0.45, tabs(&[Kind::Scope]), tabs(&[Kind::Spectrogram])),
        )),
        // Balance: the curve of this moment over what led to it, and the level at a glance.
        "Mix" => {
            let levels = Meters {
                items: vec![MeterItem::Levels],
                ..Meters::default()
            };
            let levels = Node::tabs(vec![Panel::new(View::Meters(levels))]);
            let past = tabs(&[Kind::Spectrogram, Kind::Waveform]);
            main(column(
                0.38,
                tabs(&[Kind::Spectrum]),
                // Enough for both channels in a window of 480 points.
                column(0.72, past, levels),
            ))
        }
        "Master" => vec![
            window(
                MAIN,
                [1000.0, 760.0],
                column(0.6, comparison(), tabs(&[Kind::Stereo])),
            ),
            window(2, [280.0, 640.0], tabs(&[Kind::Meters])),
        ],
        "File audit" => main(row(0.58, tabs(&[Kind::Audit]), comparison())),
        // Without the curve of this moment, which would cover the others in so little space.
        "Tile" => {
            let graph = Graph {
                live: false,
                ..Graph::default()
            };
            let graph = Node::tabs(vec![Panel::new(View::Spectrum(graph))]);
            vec![WindowLayout {
                bare: true,
                ..window(MAIN, [260.0, 160.0], graph)
            }]
        }
        "Bass" => main(column(
            0.3,
            tabs(&[Kind::Waveform]),
            column(0.5, tabs(&[Kind::Spectrogram]), tabs(&[Kind::Bass])),
        )),
        "Metering" => main(row(0.5, tabs(&[Kind::Meters]), tabs(&[Kind::Audit]))),
        "Two windows" => vec![
            window(
                MAIN,
                [1000.0, 700.0],
                column(
                    0.65,
                    tabs(&[Kind::Spectrogram, Kind::Mel]),
                    tabs(&[Kind::Scope]),
                ),
            ),
            window(
                2,
                [420.0, 700.0],
                column(0.48, tabs(&[Kind::Stereo]), tabs(&[Kind::Meters])),
            ),
        ],
        _ => return None,
    };
    Some(Layout {
        locked: false,
        windows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn panel(kind: Kind) -> Panel {
        Panel::new(View::new(kind))
    }

    /// Three columns: scope | stereo + mel (tabs) | meters.
    fn sample() -> (Space, [PanelId; 4]) {
        let panels = [Kind::Scope, Kind::Stereo, Kind::Mel, Kind::Meters].map(panel);
        let ids = [0, 1, 2, 3].map(|index| panels[index].id);
        let [scope, stereo, mel, meters] = panels;
        let right = Node::split(
            Axis::Row,
            0.3,
            Node::tabs(vec![stereo, mel]),
            Node::tabs(vec![meters]),
        );
        let root = Node::split(Axis::Row, 0.6, Node::tabs(vec![scope]), right);
        let space = Space {
            root: Some(root),
            floating: Vec::new(),
        };
        (space, ids)
    }

    #[test]
    fn layouts_round_trip_through_json_and_the_dock() {
        for name in BUILTIN {
            let layout = builtin(name).unwrap();
            let mut issues = Vec::new();
            let json = serde_json::to_value(&layout).unwrap();
            assert_eq!(Layout::parse(&json, &mut issues), Some(layout.clone()));
            assert!(issues.is_empty(), "{issues:?}");
            for window in &layout.windows {
                let (dock, places) = window.space.to_dock(None);
                assert_eq!(Space::from_dock(&dock, &places), window.space);
            }
        }
    }

    #[test]
    fn panels_of_earlier_versions_are_linked() {
        let read = |tab: Value| {
            let layout = json!({ "windows": [{ "number": 1, "root": { "tabs": [tab] } }] });
            let mut issues = Vec::new();
            let layout = Layout::parse(&layout, &mut issues).unwrap();
            (layout.panels()[0].clone(), issues)
        };
        let old = json!({ "kind": "mel", "settings": { "seconds": 5.0 } });
        let (panel, issues) = read(old);
        assert!(panel.linked && issues.is_empty(), "{issues:?}");
        assert_eq!(panel.view.span(), Some(5.0));
        // And an earlier version can read what is written now.
        let written = serde_json::to_value(&panel).unwrap();
        assert_eq!(written.get("linked"), None);

        let own = Panel {
            linked: false,
            ..panel
        };
        let (read_back, issues) = read(serde_json::to_value(&own).unwrap());
        assert!(!read_back.linked && read_back == own && issues.is_empty());
        let (panel, issues) = read(json!({ "kind": "mel", "linked": "perhaps" }));
        assert!(panel.linked);
        assert_eq!(issues, ["a linked panel"]);
    }

    #[test]
    fn deep_rows_are_rebuilt_without_moving_anything() {
        let chain = |axis: Axis, count: usize| {
            let first = Node::tabs(vec![panel(Kind::Mel)]);
            (1..count).fold(first, |node, _| {
                Node::split(axis, 0.7, node, Node::tabs(vec![panel(Kind::Scope)]))
            })
        };
        let node = Node::split(Axis::Column, 0.4, chain(Axis::Row, 12), chain(Axis::Row, 3));
        assert_eq!(node.depth(), 12);
        let places = |node: &Node| {
            let mut rects = Vec::new();
            node.rects(
                Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 1000.0)),
                &mut rects,
            );
            let place = |(rect, node): &(Rect, &Node)| (*rect, node.panels()[0].id);
            rects.iter().map(place).collect::<Vec<_>>()
        };
        let fitted = node.clone().fitted().unwrap();
        assert!(fitted.depth() <= MAX_DEPTH);
        for (before, after) in places(&node).iter().zip(places(&fitted)) {
            assert_eq!(before.1, after.1);
            assert!(
                (before.0.min - after.0.min).length() < 0.1,
                "{before:?} {after:?}"
            );
            assert!(
                (before.0.max - after.0.max).length() < 0.1,
                "{before:?} {after:?}"
            );
        }

        // An older version saved such trees. They are read whole.
        let saved = json!({ "windows": [{ "number": 1, "root": node }] });
        let mut issues = Vec::new();
        let layout = Layout::parse(&saved, &mut issues).unwrap();
        assert_eq!(layout.panels().len(), 15);
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn alternating_splits_cannot_be_flattened_forever() {
        let mut node = Node::tabs(vec![panel(Kind::Mel)]);
        for index in 0..=MAX_DEPTH {
            let axis = [Axis::Row, Axis::Column][index % 2];
            node = Node::split(axis, 0.5, node, Node::tabs(vec![panel(Kind::Scope)]));
        }
        assert!(node.fitted().is_none());
    }

    #[test]
    fn floating_groups_survive_the_round_trip() {
        let (mut space, ids) = sample();
        let taken = space.take(ids[0]).unwrap();
        space.floating.push(Floating {
            rect: [10.0, 20.0, 300.0, 200.0],
            root: Node::tabs(vec![taken]),
        });
        let (dock, places) = space.to_dock(None);
        assert_eq!(Space::from_dock(&dock, &places), space);
    }

    #[test]
    fn invalid_parts_are_left_out_one_by_one() {
        let mut issues = Vec::new();
        let layout = Layout::parse(
            &json!({
                "windows": [
                    {
                        "number": 1,
                        "size": [-5, "wide"],
                        "root": {
                            "split": "row",
                            "ratio": 7,
                            "first": { "tabs": [{ "kind": "teapot" }], "active": 0 },
                            "second": {
                                "tabs": [
                                    { "kind": "scope", "settings": { "gain": -3, "width": 3.0 } },
                                    { "kind": "audit" },
                                ],
                                "active": 9,
                            },
                        },
                    },
                    { "number": 2, "root": { "tabs": [{ "kind": "nonsense" }] } },
                    "not a window",
                    { "number": 1, "root": { "tabs": [{ "kind": "meters" }] } },
                ],
            }),
            &mut issues,
        )
        .unwrap();

        assert_eq!(layout.windows.len(), 2);
        assert_eq!(layout.windows[0].size, DEFAULT_SIZE);
        let Some(Node::Tabs { tabs, active }) = &layout.windows[0].space.root else {
            panic!("the invalid half collapses");
        };
        assert_eq!((tabs.len(), *active), (2, 1));
        let scope = Scope {
            width: 3.0,
            ..Scope::default()
        };
        assert_eq!(tabs[0].view, View::Scope(scope));
        assert_eq!(layout.windows[1].number, 2);
        assert!(issues.iter().any(|issue| issue == "a panel"));
        assert!(issues.iter().any(|issue| issue == "gain"));
        assert!(issues.iter().any(|issue| issue == "a divider position"));
    }

    #[test]
    fn a_missing_main_window_is_replaced_by_the_next() {
        let value =
            json!({ "windows": [{ "number": 4, "root": { "tabs": [{ "kind": "mel" }] } }] });
        let layout = Layout::parse(&value, &mut Vec::new()).unwrap();
        assert_eq!(layout.windows[0].number, MAIN);
        assert_eq!(layout.panels().len(), 1);
    }

    #[test]
    fn nesting_and_panel_count_are_bounded() {
        let mut node = json!({ "tabs": [{ "kind": "mel" }] });
        for index in 0..30 {
            node = json!({
                "split": (["row", "column"][index % 2]), "ratio": 0.5,
                "first": { "tabs": [{ "kind": "scope" }] }, "second": node,
            });
        }
        let value = json!({ "windows": [{ "number": 1, "root": node }] });
        let layout = Layout::parse(&value, &mut Vec::new()).unwrap();
        assert_eq!(layout.panels().len(), MAX_DEPTH);

        let many = vec![json!({ "kind": "scope" }); 200];
        let value = json!({ "windows": [{ "number": 1, "root": { "tabs": many } }] });
        let layout = Layout::parse(&value, &mut Vec::new()).unwrap();
        assert_eq!(layout.panels().len(), MAX_PANELS);
    }

    #[test]
    fn taking_a_panel_closes_the_gap() {
        let (mut space, ids) = sample();
        assert_eq!(space.take(ids[3]).unwrap().id, ids[3]);
        assert_eq!(space.panels().len(), 3);
        space.take(ids[1]);
        space.take(ids[2]);
        assert!(matches!(&space.root, Some(Node::Tabs { tabs, .. }) if tabs[0].id == ids[0]));
        space.take(ids[0]);
        assert_eq!(space.root, None);
        assert!(space.take(ids[0]).is_none());
    }

    #[test]
    fn neighbours_follow_the_picture() {
        let (space, ids) = sample();
        assert_eq!(space.neighbour(ids[0], Side::Right), Some(ids[1]));
        assert_eq!(space.neighbour(ids[3], Side::Left), Some(ids[1]));
        assert_eq!(space.neighbour(ids[0], Side::Left), None);
        assert_eq!(space.neighbour(ids[0], Side::Above), None);
    }

    #[test]
    fn moving_leaves_the_group_then_passes_the_neighbour_then_reaches_the_edge() {
        let (mut space, ids) = sample();
        space.shift(ids[2], Side::Right);
        assert_eq!(space.neighbour(ids[1], Side::Right), Some(ids[2]));
        space.shift(ids[2], Side::Right);
        assert_eq!(space.neighbour(ids[3], Side::Right), Some(ids[2]));
        space.shift(ids[2], Side::Below);
        assert_eq!(space.neighbour(ids[0], Side::Below), Some(ids[2]));
        assert_eq!(space.panels().len(), 4);
    }

    #[test]
    fn sizes_can_be_equal_or_exact() {
        let (mut space, ids) = sample();
        space.equalize();
        assert!((space.share(ids[0], Axis::Row).unwrap() - 1.0 / 3.0).abs() < 1e-6);
        assert!((space.share(ids[3], Axis::Row).unwrap() - 0.5).abs() < 1e-6);
        space.set_share(ids[3], Axis::Row, 0.25);
        assert!((space.share(ids[1], Axis::Row).unwrap() - 0.75).abs() < 1e-6);
        assert_eq!(space.share(ids[0], Axis::Column), None);
    }

    #[test]
    fn selected_tabs_and_sizes_are_not_a_change() {
        let layout = builtin("Overview").unwrap();
        let mut other = layout.clone();
        other.windows[0].size = [500.0, 500.0];
        if let Some(Node::Split { first, .. }) = &mut other.windows[0].space.root
            && let Node::Split { first, .. } = &mut **first
            && let Node::Tabs { active, .. } = &mut **first
        {
            *active = 1;
        }
        assert_ne!(layout, other);
        assert_eq!(layout.arrangement(), other.arrangement());
    }

    #[test]
    fn a_channel_is_kept_and_older_files_mean_both() {
        let parse = |settings: Value| {
            let mut issues = Vec::new();
            let view = serde_json::json!({ "kind": "mel", "settings": settings });
            let view = View::parse(&view, &mut issues).unwrap();
            (view, issues.len())
        };
        let seconds = |view: &View| view.span().unwrap();
        // Written before there was a choice.
        let (old, issues) = parse(serde_json::json!({ "seconds": 5.0 }));
        assert_eq!((old.channel(), issues), (Some(ChannelMode::Stereo), 0));
        // One that this version does not know costs nothing but itself.
        let odd = serde_json::json!({ "seconds": 5.0, "channel": "rear" });
        let (odd, issues) = parse(odd);
        assert_eq!((odd.channel(), issues), (Some(ChannelMode::Stereo), 1));
        assert_eq!((seconds(&old), seconds(&odd)), (5.0, 5.0));
        for kind in [Kind::Spectrogram, Kind::Mel, Kind::Waveform, Kind::Scope] {
            for channel in ChannelMode::ALL {
                let mut view = View::new(kind);
                *view.channel_mut().unwrap() = *channel;
                let saved = serde_json::to_value(&view).unwrap();
                assert_eq!(View::parse(&saved, &mut Vec::new()), Some(view));
            }
        }
    }

    #[test]
    fn the_usual_channel_is_not_written() {
        for kind in [Kind::Spectrogram, Kind::Mel, Kind::Waveform, Kind::Scope] {
            for channel in ChannelMode::ALL {
                let mut view = View::new(kind);
                *view.channel_mut().unwrap() = *channel;
                let saved = serde_json::to_value(&view).unwrap();
                let written = saved["settings"].get("channel");
                let usual = *channel == ChannelMode::Stereo;
                assert_eq!(written.is_none(), usual, "{kind:?} {channel:?}");
            }
            // It can still be read.
            let mut saved = serde_json::to_value(View::new(kind)).unwrap();
            saved["settings"]["channel"] = "stereo".into();
            let mut issues = Vec::new();
            assert_eq!(View::parse(&saved, &mut issues), Some(View::new(kind)));
            assert!(issues.is_empty());
        }
    }

    #[test]
    fn a_waveform_takes_only_settings_that_make_sense() {
        let settings = serde_json::json!({ "gain_db": 900.0, "seconds": 3.0 });
        let saved = serde_json::json!({ "kind": "waveform", "settings": settings });
        let mut issues = Vec::new();
        let view = View::parse(&saved, &mut issues);
        let expected = Wave {
            seconds: 3.0,
            ..Wave::default()
        };
        assert_eq!((view, issues.len()), (Some(View::Waveform(expected)), 1));
    }
}
