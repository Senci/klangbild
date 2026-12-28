//! Ties everything together: one state, drawn by any number of windows.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{Receiver, TryRecvError, sync_channel},
    },
    time::{Duration, Instant},
};

use eframe::{
    CreationContext,
    egui::{
        self, Context, Event, Id, Key, Rect, Ui, UiBuilder, Vec2, ViewportBuilder, ViewportCommand,
        ViewportId, vec2,
    },
    egui_wgpu::RenderState,
};
use egui_dock::DockArea;
use klangbild_core::{
    AnalysisConfig, Command as EngineCommand, Engine, ProfileEnd, SourceId, Waker,
};

use crate::{
    action::{Action, Chord, Keymap},
    appearance::{Chosen, Portal},
    chrome::{self, Notice, Offer},
    command::Command,
    cursor::{Cursor, Link, Mark, When},
    document::{self, Document, History, Kept, Loaded, Saver},
    launcher::{Launcher, Prompt, Then},
    layout::{Axis, Layout, LayoutId, MAIN, Owner, Panel, PanelId, Side, View},
    live::{Feed, Live, Parts, Pump, Retired, Shown, wait_until},
    local_time::{self, Mode},
    panels::{self, PanelCx, Scene},
    preferences::Preferences,
    reference::References,
    render::Gpu,
    settings::{Choice as _, Graph, Headers, SCALE_RANGE, ThemeChoice},
    theme::{self, Metrics, Tokens},
    transfer::{Transfer, Transfers},
    wheel::Wheel,
    widgets::Look,
    window::Viewer,
    workspace::{Refused, Workspace},
};

pub type Shared = Arc<Mutex<App>>;

/// Starts the live engine or the demo. Returns the engine and whether it is the demo.
pub type StartEngine = fn(demo: bool, Waker) -> (Box<dyn Engine>, bool);

/// What lies on top of the panels, in the window that asked for it.
pub enum Overlay {
    Launcher(Launcher),
    Prompt(Prompt),
    Preferences(Preferences),
}

pub struct App {
    pub document: Document,
    pub history: History,
    pub saver: Saver,
    /// The settings file, which nothing else may replace.
    settings_file: PathBuf,
    /// Whether the last attempt to save failed.
    unsaved: bool,
    /// What to say once the file holds it.
    announce: Option<Promise>,
    /// What went wrong, oldest first. Unlike a notice, nothing takes its place: it stays until it
    /// is resolved or dismissed.
    pub problems: Vec<Problem>,
    /// Failed files so far.
    failures: u64,
    /// What the user was asked before the app may end.
    pub question: Option<Question>,
    pub workspace: Workspace,
    pub keymap: Keymap,
    feed: Arc<Mutex<Feed>>,
    pump: Pump,
    /// Engines that were replaced and still stop.
    retired: Retired,
    portal: Portal,
    /// Missing only in tests.
    gpu: Option<RenderState>,
    /// Set once the card has failed, until that has been told.
    gpu_failed: Option<Arc<AtomicBool>>,
    pub demo: bool,
    start: StartEngine,
    waker: Waker,
    /// What was asked for last, for the time until it answers.
    target: String,
    /// The source that was chosen by hand.
    pub requested: Option<SourceId>,
    /// Whether the display paces the drawing.
    vsync: bool,
    /// Whether the source follows the default output.
    pub following: bool,
    pub overlay: Option<(u32, Overlay)>,
    pub notice: Option<Notice>,
    /// Panel whose options are open.
    options: Option<PanelId>,
    /// Panel whose tab is being dragged, and where the pointer was last seen.
    dragged: Option<(PanelId, Option<egui::Pos2>)>,
    audit_path: String,
    dialog: Option<Dialog>,
    transfers: Transfers,
    pub commands: Vec<Command>,
    configured: Option<AnalysisConfig>,
    styled: Option<(Look, f32, bool)>,
    /// Passes until changes are recorded, so that the dock can finish a drag first.
    pub settle: u8,
    /// Windows with a drag or a number being typed, which no other window may record half done.
    held: HashSet<u32>,
    /// Windows that closed but are still known to egui.
    leaving: Vec<u32>,
    /// The window that had the keyboard focus last.
    pub in_use: u32,
    /// Numbers of all windows on screen.
    shown: Vec<u32>,
    pub cursor: Option<Cursor>,
    /// Hidden until the pointer moves.
    cursor_hidden: bool,
    /// Whether the linked panels stand still.
    frozen: bool,
    /// Whether a reference is being measured, and why it cannot be stopped with a result yet.
    pub measuring: Option<Option<&'static str>>,
    /// The names of all references that have a file.
    references: HashMap<String, String>,
    /// The reference that is about to get a name.
    naming: Option<String>,
    /// Panels in which there is no choice of a channel.
    mono: HashSet<PanelId>,
    /// The change of a time span that is under way.
    turn: Option<Turn>,
    /// How the wheel moves in each window.
    wheels: HashMap<u32, Wheel>,
    /// The state that all windows were last drawn with.
    spread: Document,
    /// What each window shows of the cursor since it was last drawn.
    drawn: Vec<Drawn>,
}

/// Changes of a time span that follow each other within this many seconds are one step to undo,
/// unless something else happens in between.
const TURN: f64 = 0.4;

#[derive(Clone, Copy)]
struct Turn {
    /// The panel, or none for all linked ones.
    of: Option<PanelId>,
    /// When the last of them came, in seconds of egui's time.
    last: f64,
}

struct Drawn {
    window: u32,
    /// Whether the window is drawn all the time anyway.
    animated: bool,
    marks: Vec<(PanelId, Mark)>,
}

/// Something that would be lost if the app ended now.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stake {
    /// Settings and layouts up to this revision.
    Changes(u64),
    /// A layout file that is not read or written yet.
    File(u64),
    /// One that failed, which nobody has dismissed so far.
    Failure(u64),
    /// A reference that was measured but has no name.
    Capture(u64),
}

/// A question for a file, which the desktop or the window itself asks. Meanwhile everything else goes
/// on, so it holds what it is about.
struct Dialog {
    then: Then,
    /// The window that asked.
    window: u32,
    /// The layout that was in use.
    layout: LayoutId,
    answer: Receiver<Chosen>,
}

#[derive(Clone, Debug, PartialEq)]
enum About {
    /// What was found in the settings file at the start.
    Start,
    /// Settings and layouts that cannot be saved.
    Changes,
    /// References that cannot be read.
    References,
    Graphics,
    File(u64, PathBuf, Doing),
}

/// What is done with a file.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Doing {
    Import,
    Export,
    Save,
    Delete,
}

pub struct Problem {
    about: About,
    pub text: String,
    pub action: Option<(&'static str, Action)>,
}

/// Asks whether the app may end although something would be lost. It holds only for what it names,
/// and only as long as it is on screen.
pub struct Question {
    stakes: Vec<Stake>,
    /// Whether the app ends by itself once nothing is at stake any longer.
    waiting: bool,
    pub text: String,
}

/// A success message, and the layout that has to be in the file for it to be true.
struct Promise {
    text: String,
    layout: Option<(String, Layout)>,
}

/// What the app is started with.
pub struct Launch {
    pub loaded: Loaded,
    /// The settings file.
    pub path: PathBuf,
    /// Whether the display paces the drawing.
    pub vsync: bool,
    pub demo: bool,
    pub start: StartEngine,
}

const DEFAULT_OUTPUT: &str = "the default output";

pub fn app_id(number: u32) -> String {
    if number == MAIN {
        "klangbild".to_owned()
    } else {
        format!("klangbild.window-{number}")
    }
}

/// Stable on purpose: window rules match on it.
pub fn window_title(number: u32) -> String {
    if number == MAIN {
        "Klangbild".to_owned()
    } else {
        format!("Klangbild {number}")
    }
}

pub fn viewport_id(number: u32) -> ViewportId {
    if number == MAIN {
        ViewportId::ROOT
    } else {
        ViewportId::from_hash_of(("window", number))
    }
}

fn viewport(number: u32, size: Vec2) -> ViewportBuilder {
    ViewportBuilder::default()
        .with_app_id(app_id(number))
        .with_title(window_title(number))
        .with_inner_size(size)
        // Small enough for any tile.
        .with_min_inner_size(vec2(140.0, 80.0))
}

pub fn main_viewport(document: &Document) -> ViewportBuilder {
    viewport(MAIN, document.current().working().windows[0].size.into())
}

/// Height of a row of panels, on average, below which headers only appear on hover.
const LOW_ROW: f32 = 75.0;

/// Where a panel is that something was meant for.
enum Place {
    Here,
    /// In the layout with this name, which is not on screen.
    Elsewhere(String),
    Gone,
}

/// Nothing on screen says how to leave a window without controls.
fn bare_notice(keymap: &Keymap) -> Notice {
    let keys = keymap.chord(Action::BareMode);
    let keys = keys.map_or("Esc".to_owned(), |keys| format!("{} or Esc", keys.label()));
    Notice::brief(format!("Bare mode. {keys} brings the controls back."))
}

/// The main window. Detached windows run [`frame`] from viewports of their own.
pub struct Main {
    app: Shared,
    skipped: Skipped,
}

impl Main {
    pub fn new(app: App) -> Self {
        Self {
            app: Arc::new(Mutex::new(app)),
            skipped: Skipped::default(),
        }
    }
}

/// Input of the main window from passes that eframe skipped because the window is hidden.
///
/// eframe 0.38 keeps such input for the next pass of any window. This hands it back to the main
/// window, so that others do not see its focus changes and keys.
#[derive(Default)]
struct Skipped {
    /// Events at the front of the next input that belong to the main window.
    pending: usize,
    events: Vec<Event>,
}

impl Skipped {
    fn sort(&mut self, input: &mut egui::RawInput) {
        if input.viewport_id == ViewportId::ROOT {
            input.events.splice(..0, self.events.drain(..));
            self.pending = input.events.len();
        } else {
            let pending = self.pending.min(input.events.len());
            self.events.extend(input.events.drain(..pending));
            self.pending = 0;
        }
    }
}

impl eframe::App for Main {
    /// Also runs while the window is hidden.
    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let mut app = self.app.lock().expect("never poisoned");
        if ctx.input(|input| input.viewport().close_requested()) {
            if !app.may_quit(ctx) {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::CancelClose);
            }
        } else {
            app.keep_quitting(ctx);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.skipped.pending = 0;
        frame(ui, MAIN, &self.app);
    }

    fn raw_input_hook(&mut self, _: &Context, input: &mut egui::RawInput) {
        self.skipped.sort(input);
    }

    fn on_exit(&mut self) {
        self.app.lock().expect("never poisoned").shut_down();
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}

/// Lets background work redraw every window, because any of them may be hidden.
fn waker_of_windows(ctx: &Context, feed: &Arc<Mutex<Feed>>) -> impl Fn() + Send + 'static {
    let (ctx, feed) = (ctx.clone(), Arc::clone(feed));
    move || {
        let windows: Vec<_> = {
            let feed = feed.lock().expect("never poisoned");
            feed.windows().collect()
        };
        for window in windows {
            ctx.request_repaint_of(window);
        }
    }
}

fn frame(ui: &mut Ui, number: u32, shared: &Shared) {
    let mut app = shared.lock().expect("never poisoned");
    app.frame(ui, number);
    app.sync_windows(ui.ctx(), number, shared);
}

impl App {
    pub fn new(creation: &CreationContext<'_>, launch: Launch) -> Result<Self, String> {
        let ctx = &creation.egui_ctx;
        let gpu = creation
            .wgpu_render_state
            .clone()
            .ok_or("No Vulkan graphics device is available")?;
        let failed = Gpu::install(&gpu, ctx);
        let portal = Portal::watch(ctx.clone());
        let mut app = Self::assemble(ctx, Some(gpu), portal, launch);
        app.gpu_failed = Some(failed);
        Ok(app)
    }

    fn assemble(ctx: &Context, gpu: Option<RenderState>, portal: Portal, launch: Launch) -> Self {
        let Launch {
            loaded,
            path,
            vsync,
            demo,
            start,
        } = launch;
        theme::install_fonts(ctx);
        // Shortcuts for the interface size are actions like all others.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);

        let (sender, wake) = sync_channel(1);
        // A full channel means that a wake-up is already pending.
        let waker: Waker = Arc::new(move || {
            let _ = sender.try_send(());
        });
        let (mut engine, demo) = start(demo, Arc::clone(&waker));
        // The first source is always an output. Microphones are only used when chosen.
        engine.send(EngineCommand::FollowDefaultOutput);
        let feed = Arc::new(Mutex::new(Feed::new(engine)));
        let pump = Pump::start(Arc::clone(&feed), Arc::clone(&waker), wake, ctx.clone());

        let Loaded {
            document,
            notice,
            first_run,
            protected,
        } = loaded;
        let mut workspace = Workspace::default();
        workspace.apply(&document.current().working());
        let welcome = "Right-click any panel for its options. Ctrl+K finds everything else.";
        let problem = notice.map(|text| Problem {
            about: if protected {
                About::Changes
            } else {
                About::Start
            },
            text,
            action: protected.then_some(("Set aside", Action::SetAside)),
        });
        let (known, unread) = References::load(&path);
        let references = known.names();
        feed.lock().expect("never poisoned").live.references = known;
        let unread = unread.map(|text| Problem {
            about: About::References,
            text,
            action: None,
        });
        let problems = Vec::from_iter(problem.into_iter().chain(unread));
        let notice = first_run.then(|| Notice::welcome(welcome));
        let transfers = Transfers::new(waker_of_windows(ctx, &feed));
        let spread = document.clone();
        Self {
            history: History::new(document.clone()),
            keymap: Keymap::new(&document.settings.shortcuts),
            settings_file: path.clone(),
            saver: Saver::new(path, &document, protected, waker_of_windows(ctx, &feed)),
            unsaved: protected,
            announce: None,
            problems,
            failures: 0,
            question: None,
            document,
            workspace,
            feed,
            pump,
            retired: Retired::default(),
            portal,
            gpu,
            gpu_failed: None,
            demo,
            start,
            waker,
            target: DEFAULT_OUTPUT.to_owned(),
            requested: None,
            vsync,
            following: true,
            overlay: None,
            notice,
            options: None,
            dragged: None,
            audit_path: String::new(),
            dialog: None,
            transfers,
            commands: Vec::new(),
            configured: None,
            styled: None,
            settle: 0,
            held: HashSet::new(),
            leaving: Vec::new(),
            in_use: MAIN,
            shown: vec![MAIN],
            cursor: None,
            cursor_hidden: false,
            frozen: false,
            measuring: None,
            references,
            naming: None,
            mono: HashSet::new(),
            turn: None,
            wheels: HashMap::new(),
            spread,
            drawn: Vec::new(),
        }
    }

    fn frame(&mut self, ui: &mut Ui, number: u32) {
        let ctx = ui.ctx().clone();
        let look = self.apply_look(&ctx);
        let theme = if look.tokens.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        let whole = ui.max_rect();
        ui.painter().rect_filled(whole, 0.0, look.tokens.canvas);

        if self.workspace.window(number).is_none() {
            // This window is about to close.
            return;
        }
        // One that is behind others may get no passes, so whichever is drawn looks after all of them.
        let closing: Vec<u32> = ctx.input(|input| {
            let is_asked = |number: &u32| {
                let info = input.raw.viewports.get(&viewport_id(*number));
                *number != MAIN && info.is_some_and(|info| info.close_requested())
            };
            let windows = self.workspace.windows.iter().map(|window| window.number);
            windows.filter(is_asked).collect()
        });
        if !closing.is_empty() {
            let on_close = self.document.settings.windows.on_close;
            for number in &closing {
                self.workspace.close_window(*number, on_close);
            }
            self.changed();
            if closing.contains(&number) {
                self.finish(&ctx, number);
                return;
            }
        }
        if ctx.input(|input| input.viewport().focused) == Some(true) {
            self.in_use = number;
        } else if self.workspace.window(self.in_use).is_none() {
            self.in_use = MAIN;
        }
        self.shortcuts(&ctx, number);
        self.poll_dialog();
        self.poll_transfers();
        self.poll_saver();
        let failed = |it: &mut Arc<AtomicBool>| it.load(Relaxed);
        if self.gpu_failed.take_if(failed).is_some() {
            let text = "The graphics card failed or has no memory left. Pictures can be missing \
                        until Klangbild is started again.";
            self.report(About::Graphics, text.to_owned(), None);
        }
        // The main window may be hidden and get no passes.
        self.keep_quitting(&ctx);
        let dropped = ctx.input(|input| input.raw.dropped_files.clone());
        let dropped = dropped
            .into_iter()
            .next()
            .map(|file| file.path().to_owned());
        let onto = self.takes_files(number);
        self.commands.extend(dropped.map(|path| match onto {
            Some(panel) => Command::Reference(panel, path),
            None => Command::In(number, Box::new(Command::Audit(path))),
        }));
        // On an idle pass the result can be shown at once. If a gesture is already open (or
        // starting on this pass), the finish path will deliver it after that edit is committed.
        let can_attach = self.settle == 0
            && self.held.is_empty()
            && !ctx.input(|input| input.pointer.any_down());
        if can_attach && self.take_references() {
            self.repaint_all(&ctx);
        }
        let feed = Arc::clone(&self.feed);
        let mut feed = feed.lock().expect("never poisoned");
        feed.live.advance(ctx.input(|input| input.time));
        self.frozen = feed.live.is_frozen();
        let references = &feed.live.references;
        self.measuring = references
            .running
            .is_some()
            .then(|| references.keep_obstacle());
        let panels = self.workspace.panels();
        let mono = panels
            .filter(|panel| Scene::new(panel, &feed.live, self.cursor.as_ref()).has_one_channel);
        self.mono = mono.map(|panel| panel.id).collect();

        let bare = self
            .workspace
            .window(number)
            .is_some_and(|window| window.bare);
        let mut area = whole;
        if number == MAIN && !bare {
            let (bar, rest) = area.split_top_bottom_at_y(area.top() + look.metrics.toolbar);
            chrome::toolbar(self, ui, bar, &look, &feed.live);
            area = rest;
        }
        let (animated, shown) = self.panels(ui, area, number, &look, theme, &mut feed.live);
        feed.set_shown(viewport_id(number), shown);
        // A source that sends nothing causes no redraws, so its silence needs one.
        if (!self.frozen || shown.own != Parts::NONE)
            && let Some(wait) = feed.live.now().silent_in(Instant::now())
            && !wait.is_zero()
        {
            ctx.request_repaint_after(wait);
        }
        self.overlays(&ctx, area, number, &look, theme, &mut feed.live);
        chrome::notices(self, ui, number, &look);
        drop(feed);

        self.run_commands(&ctx, number);
        self.finish(&ctx, number);
        if !can_attach && self.settle == 0 && self.held.is_empty() && self.take_references() {
            self.repaint_all(&ctx);
        }
        if animated && self.vsync {
            ctx.request_repaint();
        } else if animated {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn apply_look(&mut self, ctx: &Context) -> Look {
        let appearance = &self.document.settings.appearance;
        let desktop = self.portal.desktop();
        let theme = theme::resolve(appearance.theme, desktop.theme);
        let look = Look {
            tokens: Tokens::new(theme, appearance.accent),
            metrics: Metrics::new(appearance.density),
        };
        let wanted = (look, appearance.scale, desktop.reduced_motion);
        if self.styled != Some(wanted) {
            self.styled = Some(wanted);
            ctx.set_theme(theme);
            let style = theme::style(&look.tokens, &look.metrics, desktop.reduced_motion);
            ctx.set_style_of(theme, style);
            ctx.set_zoom_factor(appearance.scale);
            self.repaint_all(ctx);
        }
        look
    }

    fn repaint_all(&self, ctx: &Context) {
        for number in &self.shown {
            ctx.request_repaint_of(viewport_id(*number));
        }
    }

    /// Draws the panels of one window. Returns whether something in it moves, and what it shows.
    fn panels(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        number: u32,
        look: &Look,
        theme: egui::Theme,
        live: &mut Live,
    ) -> (bool, Shown) {
        let locked = self.workspace.locked;
        let takes_files = self.takes_files(number);
        let Some(window) = self.workspace.window_mut(number) else {
            return (false, Shown::default());
        };
        let size = ui.ctx().content_rect().size();
        if size != window.size && size.x > 0.0 && size.y > 0.0 {
            window.size = size;
            self.settle = 2;
        }
        let before = window.space();
        let mut space = before.clone();
        let ids: Vec<PanelId> = space.panels().iter().map(|panel| panel.id).collect();
        if ids.is_empty() {
            chrome::empty_window(ui, area, look, &mut self.commands);
            return (false, Shown::default());
        }
        let axes = [Axis::Row, Axis::Column];
        let shares = ids
            .iter()
            .map(|id| (*id, axes.map(|axis| space.share(*id, axis))))
            .collect();
        let rows = if window.maximized.is_some() {
            1
        } else {
            before.rows()
        };
        let layout = self.document.current().id;
        let owner = live.references.running.as_ref().map(|it| it.owner.layout);
        let owner = owner.filter(|owner| *owner != layout);
        let mut layouts = self.document.layouts.iter();
        let job_for = owner.and_then(|owner| layouts.find(|it| it.id == owner));
        let job_for = job_for.map(|it| it.name.clone());
        let headers = match self.document.settings.appearance.headers {
            _ if window.bare => Headers::Hidden,
            // They would take more than what they are for.
            Headers::Shown if area.height() < LOW_ROW * rows as f32 => Headers::Hover,
            headers => headers,
        };
        let clock = live.clock(true);
        live.scope_ms = self.document.settings.analysis.scope_ms;
        let mut viewer = Viewer {
            cx: PanelCx {
                live,
                settings: &mut self.document.settings,
                look: *look,
                theme,
                commands: &mut self.commands,
                demo: self.demo,
                in_use: false,
                titled: false,
                target: &self.target,
                clock,
                audit_path: &mut self.audit_path,
                takes_files,
                layout,
                job_for,
                link: Link {
                    cursor: self.cursor,
                    hidden: self.cursor_hidden,
                    wheel: self.wheels.remove(&number).unwrap_or_default(),
                    window: number,
                    ..Link::default()
                },
            },
            keymap: &self.keymap,
            window: number,
            headers,
            locked,
            focused: window.focused(),
            shares,
            options: &mut self.options,
            pressed: None,
            dragged: None,
            closed: Vec::new(),
            animated: false,
            shown: Shown::default(),
            marks: Vec::new(),
            scenes: Vec::new(),
            titles: Vec::new(),
        };

        let mut content = ui.new_child(UiBuilder::new().max_rect(area));
        content.set_clip_rect(area);
        if let Some(id) = window.maximized {
            let mut panels = window.dock.iter_all_tabs_mut().map(|(_, panel)| panel);
            if let Some(panel) = panels.find(|panel| panel.id == id) {
                viewer.maximized(&mut content, panel);
            }
        } else {
            let header = if headers == Headers::Hidden {
                0.0
            } else {
                look.metrics.header
            };
            window.draw(ui.ctx(), area, |dock| {
                DockArea::new(dock)
                    .id(Id::unique(("dock", number)))
                    .style(theme::dock_style(&look.tokens, header, locked))
                    .draggable_tabs(!locked)
                    .show_close_buttons(!locked)
                    .tab_context_menus(false)
                    .show_leaf_close_all_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    .window_bounds(area)
                    .show_inside(&mut content, &mut viewer);
            });
        }
        let Viewer {
            closed,
            pressed,
            dragged,
            animated,
            shown,
            marks,
            cx,
            ..
        } = viewer;
        let hovered = cx.link.hovered;
        let mut wheel = cx.link.wheel;
        if wheel.end_pass() {
            ui.ctx().request_repaint();
        }
        self.wheels.retain(|number, _| self.shown.contains(number));
        self.wheels.insert(number, wheel);
        let dropped = window.check(&before);
        self.explain(dropped);
        self.drag_out(ui.ctx(), dragged);
        if let Some(id) = pressed {
            self.workspace.focus(number, id);
        }
        for panel in closed {
            self.workspace.remember_closed(number, panel);
            self.offer_undo("Panel closed");
            self.changed();
        }
        let drawn = Drawn {
            window: number,
            animated,
            marks,
        };
        self.move_cursor(ui.ctx(), hovered, drawn, live);
        (animated, shown)
    }

    /// Takes over what the pointer in the window that was just drawn points at, and redraws the
    /// windows for which that makes a difference.
    fn move_cursor(&mut self, ctx: &Context, hovered: Option<Cursor>, drawn: Drawn, live: &Live) {
        // The pointer has left the view if this window set the cursor and no longer does.
        let stays = |cursor: &Cursor| cursor.by_key || cursor.window != drawn.window;
        self.cursor = hovered.or(self.cursor.filter(stays));
        self.cursor_hidden &= hovered.is_none();
        self.drawn
            .retain(|other| other.window != drawn.window && self.shown.contains(&other.window));
        self.drawn.push(drawn);
        self.redraw_marks(ctx, live);
    }

    /// Whom the cursor concerns depends on its panel as it is now, whatever has happened to that.
    fn check_cursor(&mut self, ctx: &Context) {
        let Some(cursor) = self.cursor else {
            return;
        };
        let windows = self.workspace.windows.iter();
        let mut panels = windows.flat_map(|window| {
            let panels = window.dock.iter_all_tabs().map(|(_, panel)| panel);
            panels.map(|panel| (window.number, panel))
        });
        let origin = panels.find(|(_, panel)| panel.id == cursor.panel);
        let now = origin.map(|(window, panel)| Cursor {
            window,
            linked: panel.linked,
            ..cursor
        });
        if now != self.cursor {
            self.cursor = now;
            let feed = Arc::clone(&self.feed);
            self.redraw_marks(ctx, &feed.lock().expect("never poisoned").live);
        }
    }

    fn redraw_marks(&self, ctx: &Context, live: &Live) {
        let changed = |(id, mark): &(PanelId, Mark)| {
            let mut panels = self.workspace.panels();
            let panel = panels.find(|panel| panel.id == *id);
            panel.is_some_and(|panel| panels::mark(panel, live, self.cursor.as_ref()) != *mark)
        };
        for drawn in &self.drawn {
            if !drawn.animated && drawn.marks.iter().any(changed) {
                ctx.request_repaint_of(viewport_id(drawn.window));
            }
        }
    }

    /// Opens a panel in its own window when its tab is dropped outside of this one.
    fn drag_out(&mut self, ctx: &Context, dragged: Option<PanelId>) {
        let (pointer, released) = ctx.input(|input| {
            let pointer = &input.pointer;
            (pointer.latest_pos(), pointer.primary_released())
        });
        // The position can be gone by the time the button is released.
        let pointer = pointer.or(self.dragged.and_then(|(_, at)| at));
        if let Some(id) = dragged {
            self.dragged = Some((id, pointer));
        } else if released && let Some((id, _)) = self.dragged.take() {
            let window = ctx.content_rect().expand(8.0);
            if pointer.is_some_and(|at| !window.contains(at)) {
                self.commands.push(Command::On(id, Action::DetachPanel));
            }
        }
    }

    fn overlays(
        &mut self,
        ctx: &Context,
        area: Rect,
        number: u32,
        look: &Look,
        theme: egui::Theme,
        live: &mut Live,
    ) {
        // Taken out while it draws, because it may change the rest of the app.
        let Some((at, mut overlay)) = self.overlay.take_if(|(at, _)| *at == number) else {
            return;
        };
        let open = match &mut overlay {
            Overlay::Launcher(launcher) => launcher.show(ctx, look, self, number, live),
            Overlay::Prompt(prompt) => prompt.show(ctx, look, &mut self.commands),
            Overlay::Preferences(preferences) => {
                preferences.show(ctx, area, look, theme, self, live)
            }
        };
        if open {
            self.overlay = Some((at, overlay));
        }
    }

    /// Tells why a change was refused.
    fn explain<T>(&mut self, result: Result<T, Refused>) -> Option<T> {
        result
            .inspect_err(|reason| self.notice = Some(Notice::brief(*reason)))
            .ok()
    }

    /// Tells about something that went wrong. Only one problem at a time is about the same thing.
    fn report(&mut self, about: About, text: String, action: Option<(&'static str, Action)>) {
        let other = |problem: &Problem| problem.about != about && problem.text != text;
        self.problems.retain(other);
        self.problems.push(Problem {
            about,
            text,
            action,
        });
    }

    /// Takes back what was reported about a file before the same worked. Whatever else failed with it
    /// is still open, unless it is not there any more.
    fn resolve(&mut self, path: &Path, doing: Doing) {
        self.problems.retain(|problem| match &problem.about {
            About::File(_, at, what) => at != path || (*what != doing && doing != Doing::Delete),
            _ => true,
        });
    }

    fn report_file(&mut self, path: PathBuf, doing: Doing, what: &str) {
        self.failures += 1;
        let text = format!("{} {what}", path.display());
        self.report(About::File(self.failures, path, doing), text, None);
    }

    /// Reports success only for what the file holds, and failure until it is resolved.
    fn poll_saver(&mut self) {
        if let Some(error) = self.saver.take_error() {
            self.announce = None;
            self.unsaved = true;
            let text = format!("Not saved: {error}");
            let action = if self.saver.is_protected() {
                ("Set aside", Action::SetAside)
            } else {
                ("Try again", Action::SaveSettings)
            };
            self.report(About::Changes, text, Some(action));
        } else if self.saver.is_clean() {
            let unsaved = std::mem::take(&mut self.unsaved);
            let open = |problem: &Problem| problem.about != About::Changes;
            self.problems.retain(open);
            let promise = self.announce.take().filter(|promise| {
                let layout = promise.layout.as_ref();
                // It may be undone already, although that is not in the file yet.
                layout.is_none_or(|(name, layout)| {
                    self.document.holds(name, layout)
                        && self.saver.holds(name, layout) == Some(true)
                })
            });
            if let Some(promise) = promise {
                self.notice = Some(Notice::brief(promise.text));
            } else if unsaved {
                self.notice = Some(Notice::brief("Everything is saved"));
            }
        }
        if let Some(kept) = self.saver.take_moved() {
            let text = match kept {
                Kept::SetAside(file) => {
                    format!("Set aside: the old file is kept as {}", file.display())
                }
                Kept::CopiedAgain(file) => {
                    let file = file.display();
                    format!("The original settings are now kept as {file}")
                }
            };
            self.notice = Some(Notice::brief(text));
        }
    }

    /// Saves right away and shows `text` when that worked, and when the current layout is part of
    /// it if the text is about that.
    fn announce(&mut self, text: String, about_layout: bool) {
        self.record();
        let current = self.document.current();
        let layout = about_layout.then(|| (current.name.clone(), current.saved()));
        self.announce = Some(Promise { text, layout });
        self.saver.flush();
    }

    /// Everything that would be lost if the app ended now.
    fn at_stake(&self) -> Vec<Stake> {
        let changes = !self.saver.is_settled();
        let changes = changes.then(|| Stake::Changes(self.saver.revision()));
        let files = self.transfers.pending().map(|file| Stake::File(file.id));
        let failures = self
            .problems
            .iter()
            .filter_map(|problem| match problem.about {
                About::File(number, ..) => Some(Stake::Failure(number)),
                _ => None,
            });
        let feed = self.feed.lock().expect("never poisoned");
        let number = |id: &str| u64::from_str_radix(id, 16).unwrap_or_default();
        let unnamed = feed.live.references.unnamed();
        let unnamed = unnamed.map(|entry| Stake::Capture(number(&entry.id)));
        let files = changes.into_iter().chain(files);
        files.chain(failures).chain(unnamed).collect()
    }

    /// Whether waiting could still bring some of that to its end.
    fn is_writing(&self) -> bool {
        let saving = !self.saver.is_settled() && !self.unsaved;
        saving || !self.transfers.is_idle()
    }

    /// Whether the app may end now. There is one rule: nothing is lost that the question on screen
    /// does not name. If there is no such question yet, it is asked.
    fn may_quit(&mut self, ctx: &Context) -> bool {
        // A file may have been chosen a moment ago.
        self.poll_dialog();
        self.run_commands(ctx, self.in_use);
        self.record();
        let named = self.question.as_ref().map(|question| &question.stakes[..]);
        let named = named.unwrap_or_default();
        if self.at_stake().iter().all(|stake| named.contains(stake)) {
            return true;
        }
        // Another attempt, whose outcome is not known yet.
        self.unsaved = false;
        self.saver.flush();
        // Usually this takes a few milliseconds and nobody notices.
        wait_until(Duration::from_millis(500), || {
            self.poll_transfers();
            self.poll_saver();
            !self.is_writing()
        });
        if self.at_stake().is_empty() {
            return true;
        }
        self.ask();
        // The main window may be hidden.
        ctx.request_repaint_of(viewport_id(self.in_use));
        false
    }

    /// Asks whether everything that is at stake now may be lost.
    fn ask(&mut self) {
        let mut text = String::new();
        if !self.saver.is_settled() && self.unsaved {
            text += "The last changes are not saved. ";
        } else if !self.saver.is_settled() {
            text += "The last changes are still being saved. ";
        }
        let name = |path: &PathBuf| {
            let name = path.file_name().unwrap_or(path.as_os_str());
            format!("\u{201c}{}\u{201d}", name.display())
        };
        let failed = self
            .problems
            .iter()
            .filter_map(|problem| match &problem.about {
                About::File(_, path, _) => Some(name(path)),
                _ => None,
            });
        let failed: Vec<_> = failed.collect();
        if !failed.is_empty() {
            text += &format!("Failed: {}. ", failed.join(", "));
        }
        let open = self.transfers.pending().map(|file| name(&file.path));
        let open: Vec<_> = open.collect();
        if !open.is_empty() {
            text += &format!("Not finished yet: {}. ", open.join(", "));
        }
        let unnamed = |stake: &&Stake| matches!(stake, Stake::Capture(_));
        text += match self.at_stake().iter().filter(unnamed).count() {
            0 => "",
            1 => "A reference has no name yet and would be lost. ",
            _ => "Some references have no name yet and would be lost. ",
        };
        text += "Quit again to leave anyway.";
        self.question = Some(Question {
            stakes: self.at_stake(),
            waiting: self.is_writing() && !self.unsaved && failed.is_empty(),
            text,
        });
    }

    /// Ends the app as soon as nothing is at stake any longer, if it was asked to.
    fn keep_quitting(&mut self, ctx: &Context) {
        let Some(question) = &self.question else {
            return;
        };
        let waiting = question.waiting;
        self.poll_transfers();
        self.poll_saver();
        let stakes = self.at_stake();
        let is_failure = |stake: &Stake| matches!(stake, Stake::Failure(_));
        if waiting && stakes.is_empty() {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
        } else if waiting && (self.unsaved || stakes.iter().any(is_failure)) {
            // Waiting does not help any longer.
            self.ask();
        } else {
            // Without anything that it asks about, the question is settled.
            let open = |question: &mut Question| {
                question.waiting || question.stakes.iter().any(|stake| stakes.contains(stake))
            };
            self.question = self.question.take_if(open);
        }
    }

    /// Reads or writes a file on another thread.
    /// Writes a layout as it is now.
    fn export(&mut self, path: PathBuf, id: LayoutId) {
        self.record();
        let mut layouts = self.document.layouts.iter();
        let Some(layout) = layouts.find(|layout| layout.id == id) else {
            let what = "was not exported: its layout is gone";
            self.report_file(path, Doing::Export, what);
            return;
        };
        let text = document::export(&layout.name, &layout.working());
        let settings = self.settings_file.clone();
        self.transfer(path.clone(), Doing::Export, move || {
            let written = document::export_file(&path, &text, &settings);
            Transfer::Exported(written.map_err(|error| error.to_string()))
        });
    }

    fn transfer(
        &mut self,
        path: PathBuf,
        doing: Doing,
        job: impl FnOnce() -> Transfer + Send + 'static,
    ) {
        if let Err(reason) = self.transfers.start(path.clone(), job) {
            self.report_file(path, doing, &format!("was not read or written: {reason}"));
        }
    }

    fn poll_transfers(&mut self) {
        while let Some((path, result)) = self.transfers.poll() {
            let notice = match result {
                Transfer::Imported(Ok((name, layout, issues))) => {
                    self.resolve(&path, Doing::Import);
                    self.record();
                    match self.document.try_add(&name, layout) {
                        Ok(name) => {
                            self.workspace.apply(&self.document.current().working());
                            self.record();
                            let mut text = format!("Imported \u{201c}{name}\u{201d}");
                            if !issues.is_empty() {
                                text += &format!(". Left out as invalid: {}", issues.join(", "));
                            }
                            Notice::undoable(text)
                        }
                        Err(refused) => {
                            let what = format!("was not imported: {refused}");
                            self.report_file(path, Doing::Import, &what);
                            continue;
                        }
                    }
                }
                Transfer::Exported(Ok(())) => {
                    self.resolve(&path, Doing::Export);
                    Notice::brief(format!("Exported to {}", path.display()))
                }
                Transfer::Reference(outcome) => {
                    let doing = if outcome.is_deletion() {
                        Doing::Delete
                    } else {
                        Doing::Save
                    };
                    let mut feed = self.feed.lock().expect("never poisoned");
                    let settled = feed.live.references.settle(outcome);
                    self.references = feed.live.references.names();
                    drop(feed);
                    // The panels hold the name for the time when it is missing.
                    self.changed();
                    match settled {
                        Ok(text) => {
                            self.resolve(&path, doing);
                            Notice::brief(text)
                        }
                        Err(what) => {
                            self.report_file(path, doing, &what);
                            continue;
                        }
                    }
                }
                Transfer::Imported(Err(error)) => {
                    self.report_file(path, Doing::Import, &format!("was not imported: {error}"));
                    continue;
                }
                Transfer::Exported(Err(error)) => {
                    self.report_file(path, Doing::Export, &format!("was not exported: {error}"));
                    continue;
                }
            };
            self.notice = Some(notice);
        }
    }

    fn offer_undo(&mut self, text: &str) {
        self.notice = Some(Notice::undoable(text));
    }

    fn changed(&mut self) {
        self.settle = 2;
    }

    fn shortcuts(&mut self, ctx: &Context, number: u32) {
        let here = |(at, overlay): &(u32, Overlay)| (*at == number).then(|| overlay.is_modal());
        let modal = self.overlay.as_ref().and_then(here);
        if let Some((at, Overlay::Preferences(preferences))) = &self.overlay
            && *at == number
            && preferences.is_recording()
        {
            return;
        }
        // A turn of the wheel ends with anything else that is done, which is undone on its own.
        let ends_turn = |event: &Event| match event {
            Event::PointerMoved(_) | Event::MouseWheel { .. } | Event::Zoom(_) => false,
            Event::Key {
                repeat, pressed, ..
            } => *pressed && !repeat,
            Event::PointerButton { .. } | Event::Text(_) | Event::Paste(_) => true,
            _ => false,
        };
        let mut ended = false;
        let options = ctx.options(|options| options.input_options);
        ctx.input(|input| {
            for event in &input.raw.events {
                if ends_turn(event) {
                    ended = true;
                    self.wheels.values_mut().for_each(Wheel::stop);
                } else {
                    let wheel = self.wheels.entry(number).or_default();
                    wheel.feed(event, &options, input.viewport_rect().height());
                }
            }
            let wheel = self.wheels.entry(number).or_default();
            wheel.touch(input.multi_touch());
        });
        if ended && self.turn.take().is_some() {
            self.record();
        }
        let typing = ctx.text_edit_focused();
        let widget_focused = ctx.memory(|memory| memory.focused().is_some());
        let mut actions = Vec::new();
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                let Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    repeat,
                    ..
                } = event
                else {
                    return true;
                };
                let Some(chord) = Chord::new(*modifiers, *key) else {
                    return true;
                };
                // Space and arrows belong to the control that has the focus.
                let control = matches!(
                    key,
                    Key::Space | Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
                );
                let plain = !chord.ctrl && !chord.alt;
                if (typing && chord.is_typing()) || (widget_focused && control && plain) {
                    return true;
                }
                let Some(action) = self.keymap.action(chord) else {
                    return true;
                };
                if modal == Some(true) && !matches!(action, Action::CommandPalette | Action::Quit) {
                    return true;
                }
                if !*repeat || action.repeats() {
                    actions.push(action);
                }
                false
            });
        });
        self.commands
            .extend(actions.into_iter().map(Command::Action));

        // Escape steps back out of whatever is open. egui itself drops the keyboard focus and
        // closes menus and dialogs.
        let handled = modal == Some(true) || widget_focused || ctx.any_popup_open();
        if !handled && ctx.input(|input| input.key_pressed(Key::Escape)) {
            if modal.is_some() {
                self.overlay = None;
            } else if self.cursor.is_some() {
                self.commands.push(Command::Action(Action::HideCursor));
            } else if let Some(window) = self.workspace.window_mut(number)
                && window.maximized.take().is_none()
                && window.bare
            {
                window.bare = false;
                self.notice = None;
                self.changed();
            }
        }
    }

    fn poll_dialog(&mut self) {
        let Some(dialog) = &self.dialog else {
            return;
        };
        let answer = match dialog.answer.try_recv() {
            Err(TryRecvError::Empty) => return,
            answer => answer,
        };
        let Some(Dialog {
            then,
            window,
            layout,
            ..
        }) = self.dialog.take()
        else {
            return;
        };
        match answer {
            Ok(Ok(Some(path))) => match then {
                Then::Export => self.export(path, layout),
                Then::Reference(panel) => self.capture(Owner { layout, panel }, Some(path)),
                _ => {
                    let command = then.with_path(path);
                    let command = command.map(|it| Command::In(window, Box::new(it)));
                    self.commands.extend(command);
                }
            },
            Ok(Ok(None)) | Err(_) => {}
            // Without a portal, ask for the path in the window itself.
            Ok(Err(_)) => {
                let is_there = self.workspace.window(window).is_some();
                let window = if is_there { window } else { self.in_use };
                let current = self.document.current();
                let is_bound = matches!(then, Then::Export | Then::Reference(_));
                if !is_bound || current.id == layout {
                    let layout = is_bound.then_some(layout);
                    let prompt = Prompt::path(then, &current.name).about_layout(layout);
                    self.overlay = Some((window, Overlay::Prompt(prompt)));
                }
            }
        }
    }

    fn run_commands(&mut self, ctx: &Context, number: u32) {
        // Running a command may queue another one.
        while !self.commands.is_empty() {
            for command in std::mem::take(&mut self.commands) {
                self.run(ctx, number, command);
                self.changed();
            }
        }
        // A question about a layout goes with it, or the answer would be for another one.
        let current = self.document.current().id;
        let is_over = |(_, overlay): &mut (u32, Overlay)| matches!(overlay, Overlay::Prompt(it) if it.layout.is_some_and(|it| it != current));
        self.overlay.take_if(is_over);
    }

    fn run(&mut self, ctx: &Context, number: u32, command: Command) {
        match command {
            Command::Action(action) => self.act(ctx, number, action),
            Command::On(id, action) => {
                if let Some(holder) = self.workspace.holder(|panel| panel.id == id) {
                    self.workspace.focus(holder, id);
                    self.act(ctx, holder, action);
                }
            }
            Command::In(window, command) => {
                let is_there = self.workspace.window(window).is_some();
                self.run(ctx, if is_there { window } else { number }, *command);
            }
            Command::Source(id) => {
                self.following = false;
                let mut feed = self.feed.lock().expect("never poisoned");
                self.target = feed.live.name_of(&id, "the chosen source");
                self.requested = Some(id.clone());
                // A chosen source is what the user wants to see now.
                feed.live.resume();
                feed.send(EngineCommand::Select(id));
                drop(feed);
                self.repaint_all(ctx);
            }
            Command::Layout(name) => {
                self.record();
                let is_bare = |app: &Self| app.workspace.window(MAIN).is_some_and(|it| it.bare);
                let was_bare = is_bare(self);
                if let Some(layout) = self.document.switch(&name) {
                    self.workspace.apply(&layout);
                    if is_bare(self) && !was_bare {
                        self.notice = Some(bare_notice(&self.keymap));
                    }
                }
            }
            Command::Share(id, axis, share) => {
                let shared = self
                    .workspace
                    .edit(number, |space| space.set_share(id, axis, share));
                self.explain(shared);
            }
            Command::Span(id, seconds, anchor) => self.set_span(ctx, id, seconds, anchor),
            Command::Pan(samples) => {
                let edge = self.feed.lock().expect("never poisoned").live.view().edge;
                self.look_at(ctx, edge + samples);
            }
            Command::Audit(path) => {
                self.add(number, View::Audit);
                let mut feed = self.feed.lock().expect("never poisoned");
                // Files are always decoded for real, also while the demo plays.
                feed.audit(path, || (self.start)(false, Arc::clone(&self.waker)).0);
            }
            Command::Reference(id, path) => self.capture(self.owner(id), Some(path)),
            Command::AskName(id) => self.ask_name(number, id),
            Command::NameReference(name) => {
                let Some(id) = self.naming.take() else {
                    return;
                };
                let feed = self.feed.lock().expect("never poisoned");
                let work = feed.live.references.name(&id, &name);
                drop(feed);
                if let Some((path, job)) = self.explain(work) {
                    self.transfer(path, Doing::Save, move || Transfer::Reference(job()));
                }
            }
            Command::DeleteReference(id) => {
                let mut feed = self.feed.lock().expect("never poisoned");
                let work = feed.live.references.delete(&id);
                // One without a file is only here.
                feed.live.references.discard(&id);
                drop(feed);
                if let Some((path, job)) = work {
                    self.transfer(path, Doing::Delete, move || Transfer::Reference(job()));
                }
                self.repaint_all(ctx);
            }
            Command::Import(path) => {
                self.transfer(path.clone(), Doing::Import, move || {
                    Transfer::Imported(document::import_file(&path))
                });
            }
            Command::Export(path) => {
                let layout = self.document.current().id;
                self.export(path, layout);
            }
            Command::SaveAs(name) => {
                self.record();
                let added = self.document.save_as(&name, self.workspace.capture());
                if let Some(name) = self.explain(added) {
                    self.announce(format!("Saved as \u{201c}{name}\u{201d}"), true);
                }
            }
            Command::Rename(name) => {
                self.document.rename(&name);
            }
            Command::Search(text) => {
                self.overlay = Some((number, Overlay::Launcher(Launcher::new(text))));
            }
        }
    }

    /// Changes how much time a panel shows, and with it all linked ones.
    fn set_span(&mut self, ctx: &Context, id: PanelId, seconds: f32, anchor: Option<f64>) {
        let before = self.workspace.panels().find(|panel| panel.id == id);
        let Some((old, linked)) = before.and_then(|it| Some((it.view.span()?, it.linked))) else {
            return;
        };
        let of = (!linked).then_some(id);
        if self.turn.is_none_or(|turn| turn.of != of) {
            // What was changed before is a step of its own.
            self.record();
            let live = &self.feed.lock().expect("never poisoned").live;
            self.history.before = live.viewpoint().filter(|_| linked);
        }
        self.turn = Some(Turn {
            of,
            last: ctx.input(|input| input.time),
        });
        let changed = self.workspace.set_span(id, seconds);
        self.changed();
        let panel = self.workspace.panels().find(|panel| panel.id == id);
        let new = panel.and_then(|panel| panel.view.span()).unwrap_or(old);
        if linked && self.frozen {
            let edge = self.feed.lock().expect("never poisoned").live.view().edge;
            let anchor = anchor.unwrap_or(edge);
            self.look_at(ctx, anchor + (edge - anchor) * f64::from(new / old));
        }
        self.redraw_panels(ctx, |panel| changed.contains(&panel.id));
    }

    /// Redraws the windows that have one of these panels on screen, and not behind another one.
    fn redraw_panels(&self, ctx: &Context, matches: impl Fn(&Panel) -> bool) {
        let meant: Vec<_> = self.workspace.panels().filter(|it| matches(it)).collect();
        let meant = |id: &PanelId| meant.iter().any(|panel| panel.id == *id);
        for drawn in &self.drawn {
            if drawn.marks.iter().any(|(id, _)| meant(id)) {
                ctx.request_repaint_of(viewport_id(drawn.window));
            }
        }
    }

    /// Shows another part of the frozen picture in all linked panels.
    fn look_at(&mut self, ctx: &Context, edge: f64) {
        let feed = Arc::clone(&self.feed);
        let live = &mut feed.lock().expect("never poisoned").live;
        let place = |live: &Live| (live.view().edge, live.view().looks_back());
        let before = place(live);
        let seconds = self.workspace.span().unwrap_or_default();
        let signal = live.view();
        let local = signal.local.preferences;
        let length = if local.enabled {
            60.0 * local.beats / local.bpm
        } else {
            f64::from(seconds)
        };
        live.look_at(edge, length * f64::from(signal.sample_rate()));
        let now = place(live);
        if now.0 == before.0 {
            return;
        }
        let turned = now.1 != before.1;
        self.redraw_panels(ctx, |panel| {
            panel.linked && panels::follows_edge(&panel.view, turned)
        });
        self.redraw_marks(ctx, live);
    }

    /// The panel whose time the keyboard changes: the one in use, or else any linked one.
    pub fn timed_panel(&self, number: u32) -> Option<&Panel> {
        let target = self.workspace.window(number)?.target()?;
        let target = self.workspace.panels().find(|panel| panel.id == target)?;
        if target.view.span().is_some() {
            return Some(target);
        }
        let mut others = self.workspace.panels();
        let linked = target.linked && target.view != View::Audit;
        others.find(|panel| linked && panel.linked && panel.view.span().is_some())
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// Whether a panel has nothing but one channel to show.
    pub fn is_mono(&self, panel: PanelId) -> bool {
        self.mono.contains(&panel)
    }

    /// Switches between the live engine and the demo.
    fn connect(&mut self, demo: bool) {
        let (engine, demo) = (self.start)(demo, Arc::clone(&self.waker));
        let mut feed = self.feed.lock().expect("never poisoned");
        let old = feed.replace(engine);
        drop(feed);
        old.into_iter().for_each(|old| self.retired.add(old));
        self.demo = demo;
        self.configured = None;
    }

    fn follow(&mut self, ctx: &Context) {
        self.target = DEFAULT_OUTPUT.to_owned();
        self.requested = None;
        let mut feed = self.feed.lock().expect("never poisoned");
        feed.live.resume();
        feed.send(EngineCommand::FollowDefaultOutput);
        drop(feed);
        self.repaint_all(ctx);
    }

    fn send(&self, command: EngineCommand) {
        let mut feed = self.feed.lock().expect("never poisoned");
        feed.send(command);
    }

    fn local_action(&mut self, ctx: &Context, action: Action) {
        if let Some(reason) = self.obstacle(action, self.in_use) {
            self.notice = Some(Notice::brief(reason));
            return;
        }
        let mut feed = self.feed.lock().expect("never poisoned");
        // Tap phase follows the screen before draining newer data, unlike the arm watermark.
        let shown = feed.live.now();
        // The right edge is exclusive. When scrolling catches up to the input there is no
        // sample at that edge yet, but the last sample inside the displayed strip is valid.
        let displayed = shown.timeline.moment(shown.edge.ceil() - 1.0);
        feed.drain();
        let live = &mut feed.live;
        if live.is_frozen()
            && !matches!(
                action,
                Action::LocalBeats(false) | Action::CompareTime(Mode::Off)
            )
        {
            self.notice = Some(Notice::brief("Resume the linked picture first"));
            drop(feed);
            self.repaint_all(ctx);
            return;
        }
        let analysis = &mut self.document.settings.analysis;
        match action {
            Action::LocalBeats(false) => {
                analysis.local_grid = false;
                live.stop_comparison();
            }
            Action::LocalBeats(true) => analysis.local_grid = true,
            Action::TapTempo | Action::BeatAtCursor | Action::BeatAtAttack => {
                if analysis.local_grid {
                    live.configure_local(analysis.local_time());
                    match action {
                        Action::TapTempo => {
                            let time = ctx.input(|input| input.time);
                            if let Some(bpm) = live.tap_local(time, displayed) {
                                analysis.local_bpm = bpm;
                            }
                            if displayed.is_none() || !live.now().is_running() {
                                self.notice =
                                    Some(Notice::brief("Waiting for a displayed source moment"));
                            }
                        }
                        Action::BeatAtCursor => {
                            let at = self.cursor.filter(|it| it.linked).and_then(|it| it.moment);
                            if !at.is_some_and(|at| live.anchor_cursor(at)) {
                                self.notice = Some(Notice::brief(
                                    "Point at retained audio of the current linked source",
                                ));
                            }
                        }
                        Action::BeatAtAttack if !live.anchor_next() => {
                            self.notice = Some(Notice::brief(
                                "Waiting for a running source and an input stamp",
                            ));
                        }
                        _ => {}
                    }
                } else {
                    self.notice = Some(Notice::brief("Turn on local beats first"));
                }
            }
            Action::CompareTime(Mode::Off) => live.stop_comparison(),
            Action::CompareTime(mode) => {
                live.configure_local(analysis.local_time());
                live.arm_comparison(mode);
                if !self
                    .workspace
                    .panels()
                    .any(|panel| panel.linked && matches!(panel.view, View::Waveform(_)))
                {
                    self.notice = Some(Notice::brief(
                        "Open a linked Waveform to see the comparison",
                    ));
                }
            }
            _ => unreachable!("not a local time action"),
        }
        live.configure_local(analysis.local_time());
        let needed = panels::demand(self.workspace.panels());
        feed.observe(needed);
        drop(feed);
        self.changed();
        self.repaint_all(ctx);
    }

    fn act(&mut self, ctx: &Context, number: u32, action: Action) {
        let locked = self.workspace.locked;
        if locked && action.rearranges() {
            let text = "The layout is locked";
            self.notice = Some(Notice::offering(text, Offer::Unlock));
            return;
        }
        if let Some(reason) = self
            .obstacle(action, number)
            .filter(|_| action.needs_panel() || action.needs_spectrum())
        {
            self.notice = Some(Notice::brief(reason));
            return;
        }
        let Some(window) = self.workspace.window_mut(number) else {
            return;
        };
        let focused = window.target();
        match action {
            Action::LocalSettings => {
                self.overlay = Some((number, Overlay::Preferences(Preferences::local_time())));
            }
            Action::LocalBeats(_)
            | Action::TapTempo
            | Action::BeatAtCursor
            | Action::BeatAtAttack
            | Action::CompareTime(_) => self.local_action(ctx, action),
            Action::Freeze => {
                let mut panels = self.workspace.panels();
                let linked = panels.any(|panel| panel.linked && panel.view != View::Audit);
                if !linked && !self.frozen {
                    let text = "No panel is linked, so there is nothing to freeze";
                    self.notice = Some(Notice::brief(text));
                    return;
                }
                let mut feed = self.feed.lock().expect("never poisoned");
                if feed.live.is_frozen() {
                    feed.live.resume();
                } else if !feed.live.freeze() {
                    let text = if feed.live.now().is_running() {
                        "There is nothing to freeze yet"
                    } else {
                        "Only a running source can be frozen"
                    };
                    self.notice = Some(Notice::brief(text));
                }
                self.frozen = feed.live.is_frozen();
                drop(feed);
                self.repaint_all(ctx);
            }
            Action::Cursor(side) => {
                let feed = Arc::clone(&self.feed);
                let live = &feed.lock().expect("never poisoned").live;
                let panel = focused.and_then(|id| self.workspace.panel_mut(id));
                let Some(panel) = panel else { return };
                let to = panels::step(panel, live, self.cursor.as_ref(), side);
                let Some(panels::CursorStep { moment, hz, pass }) = to else {
                    return;
                };
                // What is found there is known once the panel is drawn. Until then the others keep
                // what they have, so that they move once and not twice.
                let before = self.cursor.filter(|cursor| cursor.panel == panel.id);
                self.cursor = Some(Cursor {
                    moment,
                    hz,
                    pass,
                    panel: panel.id,
                    window: number,
                    linked: panel.linked,
                    by_key: true,
                    found: before.map(Cursor::kept).unwrap_or_default(),
                });
                self.redraw_marks(ctx, live);
            }
            Action::HideCursor => {
                self.cursor = None;
                self.cursor_hidden = true;
                let feed = Arc::clone(&self.feed);
                let live = &feed.lock().expect("never poisoned").live;
                self.redraw_marks(ctx, live);
            }
            Action::LessTime | Action::MoreTime | Action::DefaultTime => {
                let Some(panel) = self.timed_panel(number) else {
                    return;
                };
                let (id, linked) = (panel.id, panel.linked);
                if linked && self.document.settings.analysis.local_grid {
                    if self.frozen {
                        return;
                    }
                    let analysis = &mut self.document.settings.analysis;
                    let old = analysis.local_beats;
                    let new = match action {
                        Action::LessTime => old / 1.25,
                        Action::MoreTime => old * 1.25,
                        _ => local_time::Preferences::default().beats,
                    };
                    let range = local_time::Preferences::SPANS;
                    analysis.local_beats = new.clamp(*range.start(), *range.end());
                    self.changed();
                    self.repaint_all(ctx);
                    return;
                }
                let old = panel.view.span().unwrap_or_default();
                let seconds = match action {
                    Action::LessTime => old / 1.25,
                    Action::MoreTime => old * 1.25,
                    _ => crate::settings::Spectrum::default().seconds,
                };
                // Around the cursor, if it is on screen.
                let feed = Arc::clone(&self.feed);
                let live = &feed.lock().expect("never poisoned").live;
                let mark = panels::mark(panel, live, self.cursor.as_ref());
                let anchor = match mark.time {
                    When::At(position) if live.holds(linked) => Some(position),
                    _ => None,
                };
                self.commands.push(Command::Span(id, seconds, anchor));
            }
            Action::Pan(side) => {
                let span = self.workspace.span().unwrap_or_default();
                let feed = self.feed.lock().expect("never poisoned");
                let signal = feed.live.view();
                let local = signal.local.preferences;
                let span = if local.enabled {
                    60.0 * local.beats / local.bpm
                } else {
                    f64::from(span)
                };
                let samples = span * f64::from(signal.sample_rate()) / 10.0;
                // The same way back.
                let samples = samples.round();
                let towards = if side == Side::Left { -1.0 } else { 1.0 };
                self.commands.push(Command::Pan(towards * samples));
            }
            Action::LinkPanel => {
                let Some(panel) = focused.and_then(|id| self.workspace.panel_mut(id)) else {
                    return;
                };
                panel.linked = !panel.linked;
                let (id, linked) = (panel.id, panel.linked);
                self.workspace.join(id);
                self.offer_undo(if linked {
                    "Panel linked to the others"
                } else {
                    "Panel unlinked: it keeps its own time and does not freeze"
                });
            }
            Action::Channel(channel) => {
                let panel = focused.and_then(|id| self.workspace.panel_mut(id));
                if let Some(own) = panel.and_then(|panel| panel.view.channel_mut()) {
                    *own = channel;
                    self.changed();
                }
            }
            Action::Compare | Action::CaptureReference | Action::ReferenceFile => {
                let Some(id) = self.compared_panel(number, action).map(|it| it.0) else {
                    return;
                };
                match action {
                    Action::CaptureReference => self.capture(self.owner(id), None),
                    Action::ReferenceFile => self.choose(ctx, number, Then::Reference(id)),
                    _ => self.edit_graph(id, |view| view.compare = !view.compare),
                }
            }
            Action::KeepReference | Action::CancelReference => {
                let keep = action == Action::KeepReference;
                let mut feed = self.feed.lock().expect("never poisoned");
                feed.end_capture(keep);
                drop(feed);
                self.repaint_all(ctx);
            }
            Action::NameReference => {
                let panel = self.compared_panel(number, action);
                let Some(id) =
                    panel.and_then(|(_, view)| Some(view.reference.as_ref()?.id.clone()))
                else {
                    return;
                };
                self.ask_name(number, id);
            }
            Action::ResetMeters => self.send(EngineCommand::ResetMeters),
            Action::OpenFile => self.choose(ctx, number, Then::Audit),
            Action::FollowDefault => {
                self.following = true;
                if self.demo {
                    self.connect(false);
                }
                if self.demo {
                    let text = "This version cannot listen to real audio yet";
                    self.notice = Some(Notice::brief(text));
                }
                self.follow(ctx);
            }
            Action::PlayDemo => {
                self.following = false;
                if !self.demo {
                    self.connect(true);
                }
                self.follow(ctx);
            }
            Action::StopSource => {
                self.following = false;
                self.send(EngineCommand::Stop);
            }
            Action::CommandPalette => {
                let open = matches!(&self.overlay, Some((_, Overlay::Launcher(_))));
                let launcher = Overlay::Launcher(Launcher::new(String::new()));
                self.overlay = (!open).then_some((number, launcher));
            }
            Action::Settings => {
                let open = matches!(&self.overlay, Some((_, Overlay::Preferences(_))));
                let preferences = Overlay::Preferences(Preferences::default());
                self.overlay = (!open).then_some((number, preferences));
            }
            Action::Undo | Action::Redo => {
                self.record();
                self.turn = None;
                // Whatever asked for it, also if that was no key.
                self.wheels.values_mut().for_each(Wheel::stop);
                let feed = Arc::clone(&self.feed);
                let now = feed.lock().expect("never poisoned").live.viewpoint();
                let step = if action == Action::Undo {
                    self.history.undo(now)
                } else {
                    self.history.redo(now)
                };
                if let Some((document, place)) = step {
                    self.workspace.apply(&document.current().working());
                    self.workspace.closed.clone_from(&document.closed);
                    self.document = document;
                    // Another frozen picture has nothing to do with it.
                    let same = |place: &_| feed.lock().expect("never poisoned").live.has(*place);
                    if let Some(place) = place.filter(same) {
                        self.look_at(ctx, place.edge);
                    }
                }
                self.notice = None;
            }
            Action::Add(kind) => self.add(number, View::new(kind)),
            Action::PanelOptions => {
                self.options = focused.filter(|_| self.options != focused);
            }
            Action::DuplicatePanel => {
                let panel = focused.and_then(|id| self.workspace.panel_mut(id));
                if let Some((view, linked)) = panel.map(|it| (it.view.clone(), it.linked)) {
                    let panel = Panel {
                        linked,
                        ..Panel::new(view)
                    };
                    self.add_panel(number, panel);
                }
            }
            Action::ClosePanel => {
                if let Some(id) = focused {
                    self.workspace.close_panel(number, id);
                    self.offer_undo("Panel closed");
                }
            }
            Action::ReopenPanel => {
                let reopened = self.workspace.reopen(number);
                self.explain(reopened);
            }
            Action::ResetPanel => {
                if let Some(panel) = focused.and_then(|id| self.workspace.panel_mut(id)) {
                    panel.view = View::new(panel.view.kind());
                    panel.linked = true;
                    let id = panel.id;
                    self.workspace.join(id);
                    self.offer_undo("Panel settings reset");
                }
            }
            Action::Maximize => {
                window.maximized = if window.maximized.is_some() {
                    None
                } else {
                    focused
                };
            }
            Action::FocusNext => {
                let space = window.space();
                let ids: Vec<_> = space.panels().iter().map(|panel| panel.id).collect();
                let at = ids.iter().position(|id| Some(*id) == focused);
                let next = at.map_or(0, |at| (at + 1) % ids.len());
                if let Some(id) = ids.get(next) {
                    self.workspace.focus(number, *id);
                }
            }
            Action::Focus(side) => {
                let space = window.space();
                if let Some(id) = focused.and_then(|id| space.neighbour(id, side)) {
                    self.workspace.focus(number, id);
                }
            }
            Action::Move(side) => {
                if let Some(id) = focused {
                    let moved = self.workspace.edit(number, |space| space.shift(id, side));
                    self.explain(moved);
                }
            }
            Action::Resize(side) => {
                let grow = matches!(side, Side::Right | Side::Below);
                let step = if grow { 0.03 } else { -0.03 };
                if let Some(id) = focused {
                    let resized = self.workspace.resize(number, id, side.axis(), step);
                    self.explain(resized);
                }
            }
            Action::Equalize => {
                let equal = self.workspace.edit(number, |space| space.equalize());
                self.explain(equal);
            }
            Action::LockLayout => {
                self.workspace.locked = !locked;
                let text = if locked {
                    "Layout unlocked"
                } else {
                    "Layout locked"
                };
                self.notice = Some(Notice::brief(text));
            }
            Action::DetachPanel | Action::DetachGroup => {
                let group = action == Action::DetachGroup;
                if let Some(id) = focused {
                    let detached = self.workspace.detach(number, id, group);
                    self.explain(detached);
                }
            }
            Action::ReturnWindow => {
                if !self.workspace.return_window(number) {
                    self.notice = Some(Notice::brief("This is the main window"));
                }
            }
            Action::BareMode => {
                window.bare = !window.bare;
                self.notice = window.bare.then(|| bare_notice(&self.keymap));
            }
            Action::CycleHeaders => {
                let headers = &mut self.document.settings.appearance.headers;
                *headers = match headers {
                    Headers::Shown => Headers::Hover,
                    Headers::Hover => Headers::Hidden,
                    Headers::Hidden => Headers::Shown,
                };
                let text = format!("Panel headers: {}", headers.label().to_lowercase());
                self.notice = Some(Notice::brief(text));
            }
            Action::Layout(index) => {
                if let Some(layout) = self.document.layouts.get(index) {
                    self.commands.push(Command::Layout(layout.name.clone()));
                }
            }
            Action::SaveLayout => {
                self.record();
                if self.document.save() {
                    self.announce("Layout saved".to_owned(), true);
                } else {
                    // Built-in layouts stay as they are; offer a copy instead.
                    self.act(ctx, number, Action::SaveLayoutAs);
                }
            }
            Action::SaveLayoutAs => {
                let current = self.document.current();
                let name = if current.builtin {
                    format!("My {}", current.name.to_lowercase())
                } else {
                    current.name.clone()
                };
                self.prompt(number, Then::SaveAs, name);
            }
            Action::RenameLayout => {
                let current = self.document.current();
                if current.builtin {
                    let text = "Built-in layouts keep their names";
                    let save = Offer::SaveAs(current.name.clone());
                    self.notice = Some(Notice::offering(text, save));
                } else {
                    let name = current.name.clone();
                    self.prompt(number, Then::Rename, name);
                }
            }
            Action::DuplicateLayout => {
                self.record();
                let name = self.document.current().name.clone();
                // A copy has panels of its own, or what is meant for one would reach the other.
                let (copy, ids) = self.workspace.capture().renewed();
                let added = self.document.try_add(&name, copy);
                if let Some(name) = self.explain(added) {
                    self.workspace.renew(&ids);
                    let renew = |id: PanelId| ids.get(&id).copied().unwrap_or(id);
                    self.options = self.options.map(renew);
                    if let Some(cursor) = &mut self.cursor {
                        cursor.panel = renew(cursor.panel);
                    }
                    self.offer_undo(&format!("Created \u{201c}{name}\u{201d}"));
                }
            }
            Action::DeleteLayout => {
                let name = self.document.current().name.clone();
                if let Some(layout) = self.document.delete() {
                    self.workspace.apply(&layout);
                    self.offer_undo(&format!("Deleted \u{201c}{name}\u{201d}"));
                } else {
                    self.notice = Some(Notice::brief("Built-in layouts cannot be deleted"));
                }
            }
            Action::ResetLayout => {
                self.record();
                let modified = self.document.current().is_modified();
                let layout = self.document.reset_layout();
                self.workspace.apply(&layout);
                if modified {
                    self.offer_undo("Layout reset");
                }
            }
            Action::ImportLayout => self.choose(ctx, number, Then::Import),
            Action::ExportLayout => self.choose(ctx, number, Then::Export),
            Action::CycleTheme => {
                let theme = &mut self.document.settings.appearance.theme;
                *theme = match theme {
                    ThemeChoice::System => ThemeChoice::Light,
                    ThemeChoice::Light => ThemeChoice::Dark,
                    ThemeChoice::Dark => ThemeChoice::System,
                };
                let text = format!("Theme: {}", theme.label().to_lowercase());
                self.notice = Some(Notice::brief(text));
            }
            Action::ZoomIn | Action::ZoomOut => {
                let step = if action == Action::ZoomIn { 0.1 } else { -0.1 };
                let scale = &mut self.document.settings.appearance.scale;
                let rounded = ((*scale + step) * 10.0).round() / 10.0;
                *scale = rounded.clamp(*SCALE_RANGE.start(), *SCALE_RANGE.end());
            }
            Action::ZoomReset => self.document.settings.appearance.scale = 1.0,
            Action::ResetSettings => {
                self.document.settings = Default::default();
                self.offer_undo("All settings reset");
            }
            Action::SaveSettings => {
                self.record();
                self.saver.save_now();
                self.announce("Settings saved".to_owned(), false);
            }
            Action::SetAside => {
                self.saver.set_aside();
                self.announce("Settings saved".to_owned(), false);
            }
            Action::Quit => ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close),
        }
    }

    /// Whether no file is being written or read.
    #[cfg(test)]
    pub fn is_at_rest(&self) -> bool {
        self.transfers.is_idle()
    }

    /// The spectrum that an action about references is meant for: the panel in use, or else another
    /// one of the same window. A name is first of all for a reference that has none.
    pub fn compared_panel(&self, number: u32, action: Action) -> Option<(PanelId, &Graph)> {
        let window = self.workspace.window(number)?;
        let spectra = window.dock.iter_all_tabs().filter_map(|(_, panel)| {
            let View::Spectrum(view) = &panel.view else {
                return None;
            };
            Some((panel.id, view))
        });
        let spectra: Vec<_> = spectra.collect();
        let named = action != Action::NameReference;
        let fits = |view: &Graph| named || view.reference.is_some();
        let unnamed = |view: &Graph| {
            let id = view.reference.as_ref().map(|it| &it.id);
            named || id.is_some_and(|id| !self.references.contains_key(id))
        };
        let mut all = spectra.iter();
        let focused = all.find(|(id, view)| Some(*id) == window.target() && fits(view));
        let other = || spectra.iter().find(|(_, view)| unnamed(view));
        focused.or_else(other).or(spectra.first()).copied()
    }

    /// Which panel gets a file that is dropped on a window. Without one it is for an audit.
    fn takes_files(&self, number: u32) -> Option<PanelId> {
        let target = self.workspace.window(number)?.target()?;
        let panel = self.workspace.panels().find(|panel| panel.id == target)?;
        matches!(&panel.view, View::Spectrum(view) if view.compare).then_some(target)
    }

    pub fn edit_graph(&mut self, id: PanelId, change: impl FnOnce(&mut Graph)) {
        if let Some(panel) = self.workspace.panel_mut(id)
            && let View::Spectrum(view) = &mut panel.view
        {
            change(view);
            self.changed();
        }
    }

    /// A panel of the layout on screen.
    pub fn owner(&self, panel: PanelId) -> Owner {
        Owner {
            layout: self.document.current().id,
            panel,
        }
    }

    /// Changes a spectrum wherever it is, but in no other layout than its own.
    fn edit_owner(&mut self, owner: Owner, change: impl FnOnce(&mut Graph)) -> Place {
        let mut is_there = false;
        let change = |panel: &mut Panel| {
            if let View::Spectrum(view) = &mut panel.view {
                change(view);
                is_there = true;
            }
        };
        let name = if self.document.current().id == owner.layout {
            self.workspace.panel_mut(owner.panel).map(change);
            None
        } else {
            self.document.edit_panel(owner, change)
        };
        if !is_there {
            return Place::Gone;
        }
        self.changed();
        name.map_or(Place::Here, Place::Elsewhere)
    }

    /// Has a reference measured for a panel, which compares from then on.
    fn capture(&mut self, owner: Owner, file: Option<PathBuf>) {
        // The layout on screen may have changes of its own that are not recorded yet.
        self.record();
        let mut projection = None;
        self.edit_owner(owner, |view| {
            view.compare = true;
            projection = Some(view.channel.projection());
        });
        let Some(projection) = projection else {
            let text = "Nothing was analysed: the panel that asked for it is gone";
            self.notice = Some(Notice::brief(text));
            return;
        };
        let mut feed = self.feed.lock().expect("never poisoned");
        // Files are always decoded for real, also while the demo plays.
        feed.capture(owner, file, projection, || {
            (self.start)(false, Arc::clone(&self.waker)).0
        });
    }

    /// Attach finished measurements only after the current edit is recorded. Each attachment is
    /// its own undo step; the reference itself stays in the list even if that step is undone.
    fn take_references(&mut self) -> bool {
        let mut changed = false;
        while self.take_reference() {
            changed = true;
        }
        changed
    }

    fn take_reference(&mut self) -> bool {
        let mut feed = self.feed.lock().expect("never poisoned");
        let references = &mut feed.live.references;
        let Some((owner, result)) = references.take_finished() else {
            return false;
        };
        let id = match result {
            Ok(id) => id,
            Err(why) => {
                drop(feed);
                self.tell_failure(owner, &why);
                return true;
            }
        };
        let entry = references
            .find(&id)
            .map(|it| (it.reference(), it.obstacle(), it.profile.end));
        drop(feed);
        let Some((reference, obstacle, end)) = entry else {
            return true;
        };
        let place = self.edit_owner(owner, |view| {
            view.compare = true;
            view.reference = Some(reference);
        });
        self.record();
        if let Some(why) = obstacle {
            self.notice = Some(Notice::brief(why));
            return true;
        }
        let mut text = match place {
            Place::Here => "The reference is ready.".to_owned(),
            Place::Elsewhere(name) => {
                format!("The reference for \u{201c}{name}\u{201d} is ready.")
            }
            Place::Gone => {
                "The reference is ready, but the panel that asked for it is gone.".to_owned()
            }
        };
        if end == ProfileEnd::OpenEnd {
            text += " Its file does not say how long it should be.";
        }
        text += " It is kept once it has a name";
        self.notice = Some(Notice::offering(text, Offer::Name(id)));
        true
    }

    /// Tells why there is no reference, if the panel that says so is not on screen.
    fn tell_failure(&mut self, owner: Owner, why: &str) {
        let mut layouts = self.document.layouts.iter();
        let text = match layouts.find(|it| it.id == owner.layout) {
            Some(layout) if layout.id != self.document.current().id => {
                format!("No reference for \u{201c}{}\u{201d}: {why}", layout.name)
            }
            Some(_) if self.workspace.panels().any(|it| it.id == owner.panel) => return,
            _ => format!("No reference: {why}"),
        };
        self.notice = Some(Notice::brief(text));
    }

    fn add(&mut self, number: u32, view: View) {
        self.add_panel(number, Panel::new(view));
    }

    fn add_panel(&mut self, number: u32, panel: Panel) {
        let view = &panel.view;
        // There is one audit at a time, so a second panel would only show the same.
        if *view == View::Audit
            && let Some(holder) = self.workspace.holder(|panel| panel.view == View::Audit)
        {
            let audit = self.workspace.window(holder).and_then(|window| {
                let mut panels = window.dock.iter_all_tabs().map(|(_, panel)| panel);
                panels.find(|panel| panel.view == View::Audit)
            });
            if let Some(id) = audit.map(|panel| panel.id) {
                self.workspace.focus(holder, id);
            }
            return;
        }
        if let Some(window) = self.workspace.window_mut(number) {
            window.maximized = None;
        }
        let added = self.workspace.add(number, panel);
        self.explain(added);
    }

    fn prompt(&mut self, number: u32, then: Then, text: String) {
        let layout = self.document.current().id;
        let prompt = Prompt::new(then, text).about_layout(Some(layout));
        self.overlay = Some((number, Overlay::Prompt(prompt)));
    }

    fn choose(&mut self, ctx: &Context, number: u32, then: Then) {
        let name = format!("{}.json", self.document.current().name);
        let save_as = (then == Then::Export).then_some(name);
        let answer = self.portal.choose_file(ctx.clone(), then.title(), save_as);
        self.dialog = Some(Dialog {
            then,
            window: number,
            layout: self.document.current().id,
            answer,
        });
    }

    /// Saves what is pending and stops all threads before the process ends.
    fn shut_down(&mut self) {
        self.record();
        self.take_references();
        if !self.saver.finish() {
            eprintln!("klangbild: the last changes are not saved");
        }
        let limit = Duration::from_secs(3);
        if !self.transfers.finish(limit) {
            eprintln!("klangbild: a layout file was not completed");
        }
        if !self.portal.close(limit) {
            eprintln!("klangbild: the desktop portal did not answer in time");
        }
        let retired = std::mem::take(&mut self.retired);
        if !self.pump.shut_down(&self.feed, retired, limit) {
            eprintln!("klangbild: the audio engine did not stop in time");
        }
    }

    /// Copies the arrangement on screen into the document and saves what changed.
    fn record(&mut self) {
        // A new name is no step to undo, but has to be in the file.
        let is_renamed = self.workspace.rename_references(&self.references);
        self.document.record(self.workspace.capture());
        self.document.closed.clone_from(&self.workspace.closed);
        self.saver.record(&mut self.history, &self.document);
        if is_renamed {
            self.saver.renew(&self.document);
        }
        self.check_notice();
    }

    /// Takes a notice away whose button would do something else by now than it says.
    fn check_notice(&mut self) {
        let Some(offer) = self.notice.as_mut().and_then(|it| it.offer.as_mut()) else {
            return;
        };
        let holds = match offer {
            Offer::Undo(step) => *step.get_or_insert(self.history.steps) == self.history.steps,
            Offer::Unlock => self.workspace.locked,
            Offer::SaveAs(name) => *name == self.document.current().name,
            Offer::Name(id) => {
                let feed = self.feed.lock().expect("never poisoned");
                let entry = feed.live.references.find(id);
                entry.is_some_and(|entry| !entry.is_saved())
            }
        };
        if !holds {
            self.notice = None;
        }
    }

    /// Asks for a name of one reference, whatever is in use.
    fn ask_name(&mut self, number: u32, id: String) {
        let feed = self.feed.lock().expect("never poisoned");
        let entry = feed
            .live
            .references
            .find(&id)
            .ok_or("This reference is gone");
        let asked = entry.and_then(|entry| match entry.obstacle() {
            Some(why) => Err(why),
            None => Ok((entry.name.clone(), entry.about())),
        });
        drop(feed);
        if let Some((name, about)) = self.explain(asked) {
            self.naming = Some(id);
            let prompt = Prompt::about(Then::NameReference, name, about);
            self.overlay = Some((number, Overlay::Prompt(prompt)));
        }
    }

    /// Applies the consequences of this pass.
    fn finish(&mut self, ctx: &Context, number: u32) {
        self.check_cursor(ctx);
        let config = self.document.settings.analysis.config();
        if self.configured != Some(config) {
            self.configured = Some(config);
            self.send(EngineCommand::Configure(config));
        }
        // Also for panels that something else hides: they must have no hole when they come back.
        let needed = panels::demand(self.workspace.panels());
        let mut feed = self.feed.lock().expect("never poisoned");
        feed.live
            .configure_local(self.document.settings.analysis.local_time());
        feed.observe(needed);
        drop(feed);
        let input = ctx.input(|input| {
            let moved = |event: &Event| matches!(event, Event::PointerMoved(_));
            input.raw.events.iter().any(|event| !moved(event))
        });
        if input {
            self.changed();
        }
        // One drag or one typed value is one step to undo.
        let is_down = ctx.input(|input| input.pointer.any_down());
        let is_typing = ctx.text_edit_focused();
        // A field that was left open in a window without the keyboard holds up nothing elsewhere.
        if is_down || (is_typing && self.in_use == number) {
            self.held.insert(number);
        } else {
            self.held.remove(&number);
        }
        let workspace = &self.workspace;
        self.held
            .retain(|it| *it == MAIN || workspace.window(*it).is_some());
        if self.settle == 0 || is_typing || !self.held.is_empty() {
            return;
        }
        // Neither does a turn of the wheel end between two notches.
        if let Some(turn) = self.turn {
            let left = turn.last + TURN - ctx.input(|input| input.time);
            if left > 0.0 {
                ctx.request_repaint_after(Duration::from_secs_f64(left));
                return;
            }
            self.turn = None;
        }
        self.settle -= 1;
        ctx.request_repaint();
        if self.settle == 0 {
            self.record();
            self.keymap = Keymap::new(&self.document.settings.shortcuts);
            let panels: HashSet<_> = self.workspace.panels().map(|panel| panel.id).collect();
            if let Some(gpu) = &self.gpu {
                Gpu::retain(gpu, &panels);
            }
            // A message can be meant for the window in use although it came up in this one.
            let told = self.notice.is_some().then_some(self.in_use);
            for other in self.shown.iter().filter(|other| **other != number) {
                if told == Some(*other) || self.shows_change(*other) {
                    ctx.request_repaint_of(viewport_id(*other));
                }
            }
            if self.document != self.spread {
                self.spread = self.document.clone();
            }
        }
    }

    /// Whether something that a window shows of the document changed since all were last drawn.
    fn shows_change(&self, number: u32) -> bool {
        if self.document == self.spread {
            return false;
        }
        let overlay = self.overlay.as_ref().is_some_and(|(at, _)| *at == number);
        // Only the main window shows the name of the layout and whether it is modified.
        let everything = number == MAIN || overlay;
        let (old, new) = (&self.spread, &self.document);
        let drawn = self.drawn.iter().find(|drawn| drawn.window == number);
        let marks = drawn.map_or(&[][..], |drawn| &drawn.marks);
        let on_screen: Vec<_> = marks.iter().map(|(id, _)| *id).collect();
        let own = |document: &Document| {
            let mut windows = document.current().working().windows.into_iter();
            let window = windows.find(|window| window.number == number);
            window.map(|window| window.seen(&on_screen))
        };
        everything || old.settings != new.settings || own(old) != own(new)
    }

    /// Opens, keeps and closes system windows to match the workspace.
    ///
    /// egui keeps a viewport only while its parent declares it in every pass. The main window
    /// gets no passes while it is on a hidden workspace, so every detached window becomes its own
    /// parent, and closes by no longer declaring itself.
    fn sync_windows(&mut self, ctx: &Context, number: u32, shared: &Shared) {
        let windows = self.workspace.windows.iter();
        let wanted: Vec<u32> = windows.map(|window| window.number).collect();
        if self.shown != wanted {
            let gone = self.shown.iter().filter(|shown| !wanted.contains(shown));
            self.leaving.extend(gone);
            self.shown.clone_from(&wanted);
            let mut feed = self.feed.lock().expect("never poisoned");
            feed.set_windows(wanted.iter().map(|number| viewport_id(*number)));
        }
        for window in &mut self.workspace.windows {
            let own = window.number == number;
            if window.number == MAIN || (window.adopted && !own) {
                continue;
            }
            window.adopted |= own;
            let (number, shared) = (window.number, Arc::clone(shared));
            let builder = viewport(number, window.requested);
            ctx.show_viewport_deferred(viewport_id(number), builder, move |ui, _| {
                frame(ui, number, &shared);
            });
        }
        self.leaving.retain(|gone| {
            // A window cannot forget itself; the next one that draws does it.
            if *gone != number && !wanted.contains(gone) {
                forget_viewport(ctx, viewport_id(*gone));
            }
            *gone == number
        });
    }
}

/// Removes a viewport from egui, whatever its parent is.
///
/// egui touches a viewport once more after its last pass. For one that closed itself, that
/// leaves an entry that is its own parent but has nothing to draw, and eframe never stops trying.
/// Two empty passes of its own remove it for good: the first makes it its own child, the second
/// does not declare it. Passes may be nested like this, as egui does for immediate viewports.
fn forget_viewport(ctx: &Context, id: ViewportId) {
    let mut input = ctx.input(|input| input.raw.clone());
    let mut info = input.viewport().clone();
    info.events.clear();
    input.events.clear();
    input.viewports.insert(id, info);
    input.viewport_id = id;
    for declare in [true, false] {
        ctx.begin_pass(input.clone());
        if declare {
            ctx.show_viewport_deferred(id, ViewportBuilder::default(), |_, _| {});
        }
        let mut output = ctx.end_pass();
        // Glyphs that were added in the surrounding pass still have to reach the GPU.
        let textures = std::mem::take(&mut output.textures_delta.set);
        let manager = ctx.tex_manager();
        for (texture, deltas) in textures {
            for delta in deltas {
                manager.write().set(texture, delta);
            }
        }
    }
}

impl Overlay {
    /// Whether it takes the keyboard from everything else.
    fn is_modal(&self) -> bool {
        !matches!(self, Self::Preferences(_))
    }
}

#[cfg(test)]
pub mod tests {
    use eframe::egui::epaint::ClippedShape;
    use klangbild_core::{Channels, Event as EngineEvent};

    use super::*;
    use crate::{
        action::ACTIONS,
        layout::{Kind, Node},
        live::tests::{running, stereo},
        panels::tests::Script,
    };

    /// Runs one pass of a viewport and returns the viewports that remain.
    fn pass(ctx: &Context, id: ViewportId, ui: impl FnMut(&mut Ui)) -> Vec<ViewportId> {
        let mut input = egui::RawInput {
            viewport_id: id,
            ..Default::default()
        };
        input.viewports.insert(id, Default::default());
        let output = ctx.run_ui(input, ui);
        let remaining = output.viewport_output.keys().copied().collect();
        output.drop_without_applying_deltas();
        remaining
    }

    /// An app without a GPU, a portal or a sound, drawn into nothing.
    pub struct Bench {
        pub ctx: Context,
        pub app: App,
        pub folder: PathBuf,
        time: f64,
        /// Of all windows, instead of the usual one.
        pub size: Option<Vec2>,
        /// Physical pixels per point.
        pub scale: f32,
        /// Windows that something wants to have drawn soon. Timers for later do not count.
        asked: Arc<Mutex<HashSet<ViewportId>>>,
        /// Windows that the user or the compositor wants to close.
        pub closing: Vec<u32>,
        /// The same as they get it.
        pub nodes: Vec<(egui::accesskit::NodeId, egui::accesskit::Node)>,
        /// What the last pass told screen readers, if they are switched on: names and values.
        pub spoken: Vec<(String, String)>,
    }

    /// An engine that never sends anything.
    struct Mute;

    impl Engine for Mute {
        fn send(&mut self, _: EngineCommand) {}

        fn poll(&mut self) -> Option<EngineEvent> {
            None
        }
    }

    impl Bench {
        pub fn new(name: &str) -> Self {
            let name = format!("klangbild-app-{name}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let ctx = Context::default();
            ctx.set_embed_viewports(false);
            let path = folder.join("workspace.json");
            let launch = Launch {
                loaded: document::load(&path),
                path,
                vsync: false,
                demo: false,
                start: |demo, _| (Box::new(Mute), demo),
            };
            let app = App::assemble(&ctx, None, Portal::default(), launch);
            let mut bench = Self {
                ctx,
                app,
                folder,
                time: 0.0,
                size: None,
                scale: 1.0,
                asked: Arc::default(),
                spoken: Vec::new(),
                nodes: Vec::new(),
                closing: Vec::new(),
            };
            let asked = Arc::clone(&bench.asked);
            bench.ctx.set_request_repaint_callback(move |request| {
                if request.delay < Duration::from_millis(500) {
                    asked.lock().unwrap().insert(request.viewport_id);
                }
            });
            bench.settle();
            bench
        }

        pub fn file(&self) -> PathBuf {
            self.folder.join("workspace.json")
        }

        /// Draws the main window once and returns when it wants to be drawn again.
        pub fn frame(&mut self) -> Duration {
            self.pass(MAIN, Vec::new()).1
        }

        pub fn feed_lock(&self) -> std::sync::MutexGuard<'_, Feed> {
            self.app.feed.lock().unwrap()
        }

        /// Delivers events of the engine, as the pump does.
        pub fn feed(&mut self, events: Vec<EngineEvent>) {
            let mut script = Script(events.into());
            self.app.feed.lock().unwrap().live.drain(&mut script);
        }

        /// Draws one window with this input. Returns what it painted and when it wants to be
        /// drawn again.
        pub fn pass(&mut self, number: u32, events: Vec<Event>) -> (Vec<ClippedShape>, Duration) {
            let size = if number == MAIN {
                vec2(1280.0, 800.0)
            } else {
                vec2(420.0, 700.0)
            };
            let size = self.size.unwrap_or(size);
            self.time += 0.02;
            self.asked.lock().unwrap().remove(&viewport_id(number));
            let numbers = self.app.shown.iter().chain([&number]);
            let input = egui::RawInput {
                viewport_id: viewport_id(number),
                viewports: numbers
                    .map(|number| {
                        let is_closing = self.closing.contains(number);
                        let close = is_closing.then_some(egui::ViewportEvent::Close);
                        let info = egui::ViewportInfo {
                            events: close.into_iter().collect(),
                            native_pixels_per_point: Some(self.scale),
                            ..Default::default()
                        };
                        (viewport_id(*number), info)
                    })
                    .collect(),
                screen_rect: Some(Rect::from_min_size(Default::default(), size)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let output = self.ctx.run_ui(input, |ui| {
                self.app.frame(ui, number);
                // Keeps the windows known to egui, as `sync_windows` does.
                for other in self.app.shown.iter().filter(|other| **other != MAIN) {
                    let builder = viewport(*other, size);
                    ui.ctx()
                        .show_viewport_deferred(viewport_id(*other), builder, |_, _| {});
                }
            });
            let shapes = output.shapes.clone();
            let update = output.platform_output.accesskit_update.as_ref();
            let nodes = update.into_iter().flat_map(|update| &update.nodes);
            let text = |text: Option<&str>| text.unwrap_or_default().to_owned();
            self.nodes = nodes.clone().cloned().collect();
            self.spoken = nodes
                .map(|(_, node)| (text(node.label()), text(node.value())))
                .collect();
            let delay = output
                .viewport_output
                .get(&viewport_id(number))
                .map_or(Duration::MAX, |output| output.repaint_delay);
            output.drop_without_applying_deltas();
            (shapes, delay)
        }

        /// Whether a window was asked to draw since it last did.
        pub fn is_asked(&self, number: u32) -> bool {
            self.asked.lock().unwrap().contains(&viewport_id(number))
        }

        /// Shows these windows and draws them until nothing changes any longer.
        pub fn arrange(&mut self, layout: serde_json::Value) {
            let mut issues = Vec::new();
            let layout = Layout::parse(&layout, &mut issues).unwrap();
            assert!(issues.is_empty(), "{issues:?}");
            self.app.workspace.apply(&layout);
            self.app.shown = layout.windows.iter().map(|window| window.number).collect();
            let windows = self.app.shown.iter().map(|number| viewport_id(*number));
            self.feed_lock().set_windows(windows);
            self.app.changed();
            self.rest();
        }

        /// Draws all windows until none of them asks for more, and returns whether that happened.
        pub fn rest(&mut self) -> bool {
            for _ in 0..20 {
                for number in self.app.shown.clone() {
                    self.pass(number, Vec::new());
                }
                let asked = |number: &u32| self.is_asked(*number);
                if self.app.settle == 0 && !self.app.shown.iter().any(asked) {
                    return true;
                }
            }
            false
        }

        /// Notices that a setting was changed, as after input.
        pub fn record(&mut self) {
            self.app.changed();
            self.settle();
        }

        /// Draws until all changes are recorded.
        pub fn settle(&mut self) {
            self.frame();
            while self.app.settle > 0 {
                self.frame();
            }
        }

        pub fn act(&mut self, action: Action) {
            self.run(Command::Action(action));
        }

        pub fn run(&mut self, command: Command) {
            self.app.commands.push(command);
            self.settle();
        }

        /// Everything that the app tells at the moment.
        pub fn notice(&self) -> String {
            let problems = self.app.problems.iter().map(|it| &it.text[..]);
            let notice = self.app.notice.as_ref().map(Notice::text);
            let question = self.app.question.as_ref().map(|it| &it.text[..]);
            let texts: Vec<_> = problems.chain(notice).chain(question).collect();
            texts.join("\n")
        }

        /// Asks the app to end, as closing the main window does.
        pub fn quits(&mut self) -> bool {
            self.app.may_quit(&self.ctx)
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            self.app.shut_down();
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    #[test]
    fn a_failed_graphics_card_is_told_once() {
        let mut bench = Bench::new("graphics");
        let failed = Arc::new(AtomicBool::new(false));
        bench.app.gpu_failed = Some(Arc::clone(&failed));
        bench.pass(MAIN, Vec::new());
        assert!(bench.app.problems.is_empty());
        failed.store(true, Relaxed);
        bench.pass(MAIN, Vec::new());
        assert!(bench.app.problems[0].text.contains("graphics card"));
        bench.app.problems.clear();
        bench.pass(MAIN, Vec::new());
        assert!(bench.app.problems.is_empty());
    }

    #[test]
    fn blend_blocks_channel_actions_until_turned_off() {
        use crate::settings::ChannelMode;
        let mut bench = Bench::new("blend-channel-guard");
        let mut panel = Panel::new(View::new(Kind::Spectrogram));
        let id = panel.id;
        if let View::Spectrogram(view) = &mut panel.view {
            view.channel = ChannelMode::Left;
            view.mid_side = true;
        }
        let mut layout = bench.app.workspace.capture();
        layout.windows[0].space.root = Some(Node::tabs(vec![panel]));
        bench.app.workspace.apply(&layout);
        bench.settle();
        let action = Action::Channel(ChannelMode::Right);
        let reason = "Channel choice resumes when Mid + Side is off.";
        assert_eq!(bench.app.obstacle(action, MAIN), Some(reason));
        bench
            .app
            .document
            .settings
            .shortcuts
            .insert("channel-right".into(), Some("Ctrl+J".into()));
        bench.app.keymap = Keymap::new(&bench.app.document.settings.shortcuts);
        let key = Event::Key {
            key: Key::J,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::CTRL,
        };
        bench.pass(MAIN, vec![key.clone()]);
        assert_eq!(bench.notice(), reason);
        bench.run(Command::On(id, action));
        assert_eq!(
            bench.app.workspace.panel_mut(id).unwrap().view.channel(),
            Some(ChannelMode::Left)
        );
        if let View::Spectrogram(view) = &mut bench.app.workspace.panel_mut(id).unwrap().view {
            view.mid_side = false;
        }
        assert_eq!(bench.app.obstacle(action, MAIN), None);
        let mut release = key.clone();
        if let Event::Key { pressed, .. } = &mut release {
            *pressed = false;
        }
        bench.pass(MAIN, vec![release]);
        bench.pass(MAIN, vec![key]);
        assert_eq!(
            bench.app.workspace.panel_mut(id).unwrap().view.channel(),
            Some(ChannelMode::Right)
        );
    }

    #[test]
    fn local_grid_uses_tap_keys_and_restores_the_original_seconds_span() {
        use crate::cursor::tests::{named, tabs};
        use klangbild_core::{Channels, Stamp};
        let mut bench = Bench::new("tap-grid");
        bench.ctx.enable_accesskit();
        bench.arrange(serde_json::json!({"windows": [{"number": 1, "root": tabs("spectrogram")}]}));
        let row = crate::live::tests::row(1, 9600, -22.0);
        bench.feed(vec![
            named("fixture", 1, Channels::Stereo),
            EngineEvent::Spectrum(row),
        ]);
        bench.frame();
        bench.act(Action::LocalBeats(true));
        let key = |pressed| Event::Key {
            key: Key::T,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let start = bench.time;
        let mut edges = Vec::new();
        for i in 0..4 {
            bench.time = start + f64::from(i) * 0.6;
            bench.pass(MAIN, vec![key(true), key(false)]);
            let feed = bench.feed_lock();
            edges.push((feed.live.now().edge, feed.live.now().timeline.end()));
        }
        let grid = {
            let feed = bench.feed_lock();
            let signal = feed.live.now();
            signal.local.grid(signal.timeline.era())
        };
        assert!(
            grid.is_some(),
            "four key taps set phase: {edges:?}; {}",
            bench.notice()
        );
        let anchor = {
            let feed = bench.feed_lock();
            let signal = feed.live.now();
            let grid = grid.unwrap();
            assert!((grid.bpm - 100.0).abs() <= 0.01);
            let native = signal.moment(Stamp {
                epoch: 1,
                frame: 9600,
            });
            assert_eq!(grid.anchor.era, native.era);
            assert!(grid.anchor.frame < signal.timeline.watermark().unwrap().frame);
            grid.anchor
        };
        let seconds = bench.app.workspace.span();
        bench.act(Action::LessTime);
        assert_eq!(bench.app.workspace.span(), seconds);
        assert!(bench.app.document.settings.analysis.local_beats < 4.0);
        assert_eq!(
            bench
                .feed_lock()
                .live
                .now()
                .local
                .grid(Some(anchor.era))
                .unwrap()
                .anchor,
            anchor
        );
        bench.act(Action::LocalBeats(false));
        assert_eq!(bench.app.workspace.span(), seconds);
        assert!(
            bench
                .feed_lock()
                .live
                .now()
                .local
                .grid(Some(anchor.era))
                .is_none()
        );
        let (normal, _) = bench.pass(MAIN, vec![]);
        assert!(!normal.iter().any(
            |it| matches!(&it.shape, egui::Shape::Text(text) if text.galley.text().starts_with("Local ·"))
        ));
    }

    #[test]
    fn actions_say_that_they_need_a_panel() {
        let mut bench = Bench::new("empty");
        // Only a frozen picture can be moved.
        let needs = |action: Action| action.needs_panel() && !matches!(action, Action::Pan(_));
        let needy = || ACTIONS.iter().filter(|entry| needs(entry.action));
        for entry in needy() {
            assert_eq!(bench.app.obstacle(entry.action, MAIN), None, "{}", entry.id);
        }
        while bench.app.workspace.panels().count() > 0 {
            bench.act(Action::ClosePanel);
        }
        let reason = "Open or focus a panel first";
        for entry in needy() {
            bench.app.notice = None;
            let obstacle = bench.app.obstacle(entry.action, MAIN);
            assert_eq!(obstacle, Some(reason), "{}", entry.id);
            // A shortcut does not go through the menu or the palette.
            bench.act(entry.action);
            assert_eq!(bench.notice(), reason, "{}", entry.id);
        }
        assert_eq!(bench.app.workspace.windows.len(), 1);
        assert_eq!(bench.app.obstacle(Action::Add(Kind::Mel), MAIN), None);
        assert_eq!(bench.app.obstacle(Action::Settings, MAIN), None);
    }

    #[test]
    fn only_a_moving_picture_is_drawn_all_the_time() {
        let mut bench = Bench::new("still");
        bench.act(Action::Layout(0));
        let mut layout = bench.app.workspace.capture();
        let stereo_panel = Panel::new(View::new(Kind::Stereo));
        layout.windows[0].space.root = Some(Node::tabs(vec![stereo_panel]));
        bench.app.workspace.apply(&layout);
        bench.settle();
        let mut delay = |events: Vec<EngineEvent>| {
            let mut script = Script(events.into());
            bench.app.feed.lock().unwrap().live.drain(&mut script);
            // Changes of the source are animated for a moment.
            let mut delay = Duration::ZERO;
            for _ in 0..5 {
                delay = bench.frame();
            }
            delay
        };
        let moving = delay(vec![running("output:1.5", 1, Channels::Stereo), stereo(1)]);
        assert!(moving < Duration::from_millis(50), "{moving:?}");
        let meters = EngineEvent::Meters(Default::default());
        let still = delay(vec![
            running("input:1.6", 2, Channels::Mono),
            stereo(2),
            meters,
        ]);
        assert!(still > Duration::from_millis(500), "{still:?}");
    }

    #[test]
    fn undo_and_reopen_do_not_bring_a_panel_back_twice() {
        let mut bench = Bench::new("reopen");
        let kinds = |bench: &Bench| {
            let panels = bench.app.workspace.panels();
            let mut kinds: Vec<_> = panels.map(|panel| panel.view.kind().label()).collect();
            kinds.sort_unstable();
            kinds
        };
        let all = kinds(&bench);
        let window = bench.app.workspace.window(MAIN).unwrap();
        let closed = window.target().unwrap();
        bench.act(Action::ClosePanel);
        assert_eq!(kinds(&bench).len(), all.len() - 1);
        bench.act(Action::Undo);
        assert_eq!(kinds(&bench), all);
        // The panel is on screen again, so it cannot be reopened as well.
        assert!(bench.app.obstacle(Action::ReopenPanel, MAIN).is_some());
        bench.act(Action::ReopenPanel);
        assert_eq!(kinds(&bench), all);

        bench.act(Action::Redo);
        assert_eq!(kinds(&bench).len(), all.len() - 1);
        bench.act(Action::ReopenPanel);
        assert_eq!(kinds(&bench), all);
        assert!(bench.app.workspace.panels().any(|panel| panel.id == closed));
        assert!(bench.app.obstacle(Action::ReopenPanel, MAIN).is_some());
    }

    #[test]
    fn an_export_never_replaces_the_settings_file() {
        use std::os::unix::fs::symlink;
        let mut bench = Bench::new("export-settings");
        let export = |bench: &mut Bench, path: PathBuf| {
            bench.app.problems.clear();
            bench.run(Command::Export(path.clone()));
            assert!(wait_until(Duration::from_secs(5), || {
                bench.frame();
                bench.app.transfers.is_idle()
            }));
            let said = bench.notice();
            assert!(said.contains("settings"), "{}: {said:?}", path.display());
        };
        let (file, folder) = (bench.file(), bench.folder.clone());
        // Also before there is any settings file.
        assert!(!file.exists());
        export(&mut bench, file.clone());
        assert!(!file.exists() || document::import_file(&file).is_err());

        bench.run(Command::SaveAs("Private draft".to_owned()));
        assert!(wait_until(Duration::from_secs(5), || {
            bench.app.saver.is_clean()
        }));
        std::fs::create_dir(folder.join("inner")).unwrap();
        symlink(&folder, folder.join("alias")).unwrap();
        symlink("workspace.json", folder.join("link.json")).unwrap();
        for path in [
            file.clone(),
            folder.join("inner/../workspace.json"),
            folder.join("alias/workspace.json"),
            folder.join("alias/link.json"),
        ] {
            export(&mut bench, path);
            let loaded = document::load(&file);
            assert_eq!(loaded.document, bench.app.document);
            assert_eq!(loaded.document.current().name, "Private draft");
        }

        // The settings can be a link themselves, as some keep them with their other dotfiles.
        let real = folder.join("inner/dotfile.json");
        std::fs::rename(&file, &real).unwrap();
        symlink(&real, &file).unwrap();
        export(&mut bench, real);
        assert_eq!(document::load(&file).document, bench.app.document);

        // Everything else can be written as before, also next to it.
        bench.run(Command::Export(folder.join("other.json")));
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            bench.notice().contains("Exported to")
        }));
        assert!(document::import_file(&folder.join("other.json")).is_ok());
    }

    #[test]
    fn an_export_through_missing_folders_never_replaces_the_settings_file() {
        use std::os::unix::fs::symlink;
        let mut bench = Bench::new("export-missing");
        bench.run(Command::SaveAs("Private draft".to_owned()));
        assert!(bench.quits());
        let (file, folder) = (bench.file(), bench.folder.clone());
        symlink(&folder, folder.join("alias")).unwrap();
        symlink("gone", folder.join("dangling")).unwrap();
        std::fs::hard_link(&file, folder.join("hard.json")).unwrap();
        let state = || {
            let entries = std::fs::read_dir(&folder).unwrap();
            let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
            names.sort();
            let hard = std::fs::read(folder.join("hard.json")).unwrap();
            (std::fs::read(&file).unwrap(), hard, names)
        };
        let before = state();
        // The same folder as seen from the current one.
        let depth = std::env::current_dir().unwrap().components().count() - 1;
        let relative = PathBuf::from("../".repeat(depth)).join(folder.strip_prefix("/").unwrap());
        assert!(relative.is_relative() && relative.join("workspace.json").exists());

        let mut wrong = Vec::new();
        for path in [
            folder.join("new/../workspace.json"),
            folder.join("a/b/c/../../../workspace.json"),
            folder.join("a/../b/../workspace.json"),
            folder.join("alias/new/../workspace.json"),
            relative.join("new/../workspace.json"),
            folder.join("new/../hard.json"),
            folder.join("dangling/../workspace.json"),
            folder.join("dangling/workspace.json"),
        ] {
            bench.app.problems.clear();
            bench.app.question = None;
            bench.run(Command::Export(path.clone()));
            let told = !bench.quits() && bench.notice().contains("was not exported");
            if !told || state() != before {
                wrong.push(path);
            }
            // The next one starts from the same state.
            for name in ["workspace.json", "hard.json"] {
                std::fs::remove_file(folder.join(name)).unwrap();
            }
            std::fs::write(&file, &before.0).unwrap();
            std::fs::hard_link(&file, folder.join("hard.json")).unwrap();
            for name in ["new", "a/b/c", "a/b", "a", "b"] {
                let _ = std::fs::remove_dir(folder.join(name));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");

        // Folders for a file of its own are still created, also from a relative path.
        for path in [
            folder.join("new/deep/mine.json"),
            relative.join("other/../new/mine.json"),
        ] {
            bench.app.problems.clear();
            bench.run(Command::Export(path.clone()));
            assert!(bench.quits(), "{}", bench.notice());
            assert!(document::import_file(&path).is_ok());
        }
        assert_eq!(std::fs::read(&file).unwrap(), before.0);
    }

    /// Exports, waits for the worker and returns what the app says about it.
    fn export_to(bench: &mut Bench, path: &std::path::Path) -> String {
        bench.app.problems.clear();
        bench.app.question = None;
        bench.app.notice = None;
        bench.run(Command::Export(path.to_owned()));
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            bench.app.transfers.is_idle()
        }));
        bench.frame();
        bench.notice()
    }

    #[test]
    fn an_export_replaces_only_an_exported_layout_or_an_empty_file() {
        use std::os::unix::fs::symlink;
        let mut bench = Bench::new("export-content");
        bench.run(Command::SaveAs("Personal".to_owned()));
        assert!(bench.quits());
        let folder = bench.folder.clone();
        let settings = std::fs::read(bench.file()).unwrap();
        let ours = document::export("Ours", &bench.app.workspace.capture());
        let newer = ours.replace("\"klangbild_layout\": 2", "\"klangbild_layout\": 3");
        assert_ne!(newer, ours);

        // Exports with something that another export would not bring back.
        let extra = ours.replacen('{', r#"{ "notes": "mine","#, 1);
        let inside = ours.replacen(r#""locked""#, r#""title": "mine", "locked""#, 1);
        let twice = ours.replacen('{', r#"{ "name": "first","#, 1);

        let others = [
            ("extra.json", extra.as_str()),
            ("inside.json", &inside),
            ("twice.json", &twice),
            ("notes", "private notes"),
            ("data.json", r#"{ "name": "x", "layout": {} }"#),
            ("copy.json", std::str::from_utf8(&settings).unwrap()),
            ("newer.json", &newer),
            ("cut.json", &ours[..ours.len() / 2]),
        ];
        let mut wrong = Vec::new();
        for (name, text) in others {
            let path = folder.join(name);
            std::fs::write(&path, text).unwrap();
            let said = export_to(&mut bench, &path);
            let told = said.contains(&format!("{} was not exported", path.display()));
            if !told || std::fs::read_to_string(&path).unwrap() != text || bench.quits() {
                wrong.push(name.to_owned());
            }
        }
        // Too large to be read, and a link that leads nowhere.
        let large = folder.join("large.json");
        std::fs::File::create(&large)
            .unwrap()
            .set_len(1 << 30)
            .unwrap();
        let dangling = folder.join("dangling.json");
        symlink("nothing.json", &dangling).unwrap();
        for path in [&large, &dangling] {
            let said = export_to(&mut bench, path);
            if !said.contains("was not exported") {
                wrong.push(path.display().to_string());
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert_eq!(std::fs::metadata(&large).unwrap().len(), 1 << 30);
        assert!(std::fs::symlink_metadata(&dangling).unwrap().is_symlink());
        assert_eq!(std::fs::read(bench.file()).unwrap(), settings);

        // A new file, an empty one as a file dialog may leave it, and the same ones again, also
        // without any panel and after another start.
        let empty = folder.join("empty.json");
        std::fs::write(&empty, "").unwrap();
        let targets = [empty, folder.join("mine.json")];
        let export_all = |bench: &mut Bench| {
            for path in &targets {
                let said = export_to(bench, path);
                assert!(said.contains("Exported to"), "{said}");
                let written = std::fs::read_to_string(path).unwrap();
                assert!(written.contains("klangbild_layout"), "{written}");
            }
        };
        export_all(&mut bench);
        export_all(&mut bench);
        while bench.app.workspace.panels().count() > 0 {
            bench.act(Action::ClosePanel);
        }
        export_all(&mut bench);
        export_all(&mut bench);
        assert!(bench.quits(), "{}", bench.notice());
        restart(&mut bench, folder.join("workspace.json"));
        export_all(&mut bench);
        assert!(bench.quits(), "{}", bench.notice());
    }

    #[test]
    fn an_export_path_written_like_a_folder_is_refused_before_anything_happens() {
        let mut bench = Bench::new("export-folder");
        bench.run(Command::SaveAs("Personal".to_owned()));
        assert!(bench.quits());
        let folder = bench.folder.clone();
        let settings = std::fs::read(bench.file()).unwrap();
        // Also a file that an export may replace.
        let ours = document::export("Ours", &bench.app.workspace.capture());
        let notes = folder.join("notes");
        std::fs::write(&notes, &ours).unwrap();
        let before = std::fs::read_dir(&folder).unwrap().count();
        let notes = notes.display();
        let new = folder.join("new");
        let new = new.display();
        let mut wrong = Vec::new();
        for written in [
            format!("{notes}/"),
            format!("{notes}/."),
            format!("{notes}//"),
            format!("{notes}/./"),
            format!("{notes}/.."),
            format!("file://{notes}%2F"),
            format!("{new}/"),
            format!("{new}/deeper/."),
            format!("{new}/deeper/.."),
        ] {
            let path = crate::appearance::parse_path(&written).unwrap();
            let said = export_to(&mut bench, &path);
            if !said.contains("written like a folder") || bench.quits() {
                wrong.push(format!("{written}: {said}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert_eq!(
            std::fs::read(folder.join("notes")).unwrap(),
            ours.as_bytes()
        );
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), before);
        assert_eq!(std::fs::read(bench.file()).unwrap(), settings);
    }

    /// Ends the app and starts it again with these settings.
    fn restart(bench: &mut Bench, path: PathBuf) {
        bench.app.shut_down();
        let launch = Launch {
            loaded: document::load(&path),
            path,
            vsync: false,
            demo: false,
            start: |demo, _| (Box::new(Mute), demo),
        };
        bench.app = App::assemble(&bench.ctx, None, Portal::default(), launch);
        bench.settle();
    }

    /// Whether the app offers to set the settings file aside.
    fn offers_to_set_aside(bench: &Bench) -> bool {
        let mut problems = bench.app.problems.iter();
        problems.any(|problem| matches!(problem.action, Some(("Set aside", _))))
    }

    /// Changes something and asks to quit, which saves. Returns whether the app may end.
    fn change_and_quit(bench: &mut Bench, name: &str) -> bool {
        bench.app.question = None;
        bench.run(Command::SaveAs(name.to_owned()));
        bench.quits()
    }

    #[test]
    fn settings_behind_a_path_that_leads_nowhere_are_not_a_first_start() {
        use std::os::unix::fs::symlink;
        let cases = [
            ("profile", "sub/..", "profile/workspace.json"),
            ("alias", "sub", "alias/../workspace.json"),
        ];
        // Whether the user asks to set the file aside while the path leads nowhere, and once it
        // leads to the settings.
        for (early, late, (link, target, config)) in [false, true]
            .into_iter()
            .flat_map(|early| [false, true].map(|late| (early, late)))
            .flat_map(|(early, late)| cases.map(|case| (early, late, case)))
        {
            let mut bench = Bench::new(&format!("unreached-{link}-{early}-{late}"));
            assert!(change_and_quit(&mut bench, "Personal"));
            let folder = bench.folder.clone();
            let file = bench.file();
            let original = std::fs::read(&file).unwrap();
            let backup = folder.join("workspace.backup-1.json");
            symlink(target, folder.join(link)).unwrap();
            restart(&mut bench, folder.join(config));
            let said = bench.notice();
            assert!(said.contains("cannot be reached"), "{config}: {said}");
            assert!(offers_to_set_aside(&bench), "{config}: {said}");

            let set_aside = |bench: &mut Bench| {
                bench.app.question = None;
                bench.act(Action::SetAside);
                bench.quits()
            };
            if early {
                assert!(!set_aside(&mut bench), "there is nowhere to save to");
                assert_eq!(std::fs::read(&file).unwrap(), original);
            }
            // The export creates the folder, and now the path leads to the settings.
            let rescue = folder.join("sub/layout.json");
            let said = export_to(&mut bench, &rescue);
            assert!(said.contains("Exported to"), "{config}: {said}");
            assert!(folder.join(config).exists());
            // The answer from before was about a path that led nowhere, not about this file.
            assert!(!change_and_quit(&mut bench, "After"), "{config} {early}");
            assert_eq!(std::fs::read(&file).unwrap(), original, "{config}");
            assert!(!backup.exists());

            let wanted = if late {
                assert!(set_aside(&mut bench), "{config}: {}", bench.notice());
                assert_eq!(std::fs::read(&backup).unwrap(), original);
                "After"
            } else {
                "Personal"
            };
            restart(&mut bench, file.clone());
            assert_eq!(bench.app.document.current().name, wanted);
        }
    }

    #[test]
    fn a_settings_link_that_leads_nowhere_is_not_a_first_start() {
        use std::os::unix::fs::symlink;
        // Into a folder that is missing, and to a file that is.
        for target in ["dots/settings.json", "settings.json"] {
            let name = format!("dangling-{}", target.len());
            let mut bench = Bench::new(&name);
            let (folder, file) = (bench.folder.clone(), bench.file());
            symlink(target, &file).unwrap();
            restart(&mut bench, file.clone());
            let said = bench.notice();
            assert!(said.contains("leads nowhere"), "{target}: {said}");
            assert!(offers_to_set_aside(&bench), "{said}");
            assert!(!change_and_quit(&mut bench, "Mine"), "{target}");
            assert!(std::fs::symlink_metadata(&file).unwrap().is_symlink());

            // What the link leads to shows up, as when a drive is mounted.
            let theirs = folder.join(target);
            std::fs::create_dir_all(theirs.parent().unwrap()).unwrap();
            std::fs::write(&theirs, "theirs").unwrap();
            assert!(!change_and_quit(&mut bench, "More"), "{target}");
            assert!(std::fs::symlink_metadata(&file).unwrap().is_symlink());
            assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "theirs");

            // Only the answer replaces it. The link stays, and so does a copy beside the target.
            bench.app.question = None;
            bench.act(Action::SetAside);
            assert!(bench.quits(), "{}", bench.notice());
            assert!(is_link(&file));
            let backup = theirs.with_file_name("settings.backup-1.json");
            assert_eq!(std::fs::read_to_string(backup).unwrap(), "theirs");
            assert_eq!(document::load(&file).document, bench.app.document);
        }
    }

    #[test]
    fn a_file_that_appears_or_changes_during_a_session_is_not_replaced() {
        let mut bench = Bench::new("appears");
        let (folder, file) = (bench.folder.clone(), bench.file());
        // After a first start, and again after the app has saved itself.
        for (round, name) in ["Mine", "More"].into_iter().enumerate() {
            let theirs = format!("theirs {round}");
            std::fs::write(&file, &theirs).unwrap();
            assert!(!change_and_quit(&mut bench, name), "{round}");
            let said = bench.notice();
            assert!(said.contains("has not read"), "{said}");
            assert!(offers_to_set_aside(&bench), "{said}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);
            // Nor later.
            assert!(!change_and_quit(&mut bench, "Later"), "{round}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);

            bench.app.question = None;
            bench.act(Action::SetAside);
            assert!(bench.quits(), "{}", bench.notice());
            let backup = folder.join(format!("workspace.backup-{}.json", round + 1));
            assert_eq!(std::fs::read_to_string(backup).unwrap(), theirs);
            assert_eq!(document::load(&file).document, bench.app.document);
        }
    }

    #[test]
    fn a_path_that_starts_to_lead_elsewhere_replaces_nothing_there() {
        use std::os::unix::fs::symlink;
        let mut bench = Bench::new("retargeted");
        assert!(change_and_quit(&mut bench, "Here"));
        let folder = bench.folder.clone();
        let other = folder.join("other");
        std::fs::create_dir(&other).unwrap();
        let theirs = document::Document::default().to_json();
        std::fs::write(other.join("workspace.json"), &theirs).unwrap();
        let current = folder.join("current");
        symlink(".", &current).unwrap();
        restart(&mut bench, current.join("workspace.json"));
        std::fs::remove_file(&current).unwrap();
        symlink("other", &current).unwrap();
        assert!(!change_and_quit(&mut bench, "Mine"));
        let there = std::fs::read_to_string(other.join("workspace.json")).unwrap();
        assert_eq!(there, theirs);
    }

    #[test]
    fn a_first_start_and_settings_behind_a_link_keep_working() {
        use std::os::unix::fs::symlink;
        let mut bench = Bench::new("usual");
        let (folder, file) = (bench.folder.clone(), bench.file());
        let welcomed = |bench: &Bench| bench.notice().contains("Right-click any panel");
        // A first start, also where the folder is missing.
        for config in [file.clone(), folder.join("new/deeper/workspace.json")] {
            restart(&mut bench, config.clone());
            assert!(welcomed(&bench), "{}", bench.notice());
            assert!(!offers_to_set_aside(&bench));
            for name in ["One", "Two"] {
                assert!(change_and_quit(&mut bench, name), "{}", bench.notice());
            }
            restart(&mut bench, config);
            assert!(!welcomed(&bench));
            assert_eq!(bench.app.document.current().name, "Two");
        }

        std::fs::create_dir(folder.join("dots")).unwrap();
        std::fs::rename(&file, folder.join("dots/settings.json")).unwrap();
        symlink("dots/settings.json", &file).unwrap();
        for name in ["Three", "Four"] {
            restart(&mut bench, file.clone());
            assert!(change_and_quit(&mut bench, name), "{}", bench.notice());
            assert!(change_and_quit(&mut bench, name), "{}", bench.notice());
        }
        restart(&mut bench, file);
        assert_eq!(bench.app.document.current().name, "Four 2");
    }

    #[test]
    fn a_save_never_moves_a_file() {
        let mut bench = Bench::new("kept-by-save");
        let (folder, file) = (bench.folder.clone(), bench.file());
        assert!(change_and_quit(&mut bench, "Mine"));
        std::fs::write(&file, "theirs").unwrap();
        assert!(!change_and_quit(&mut bench, "More"));

        // What "Save settings now" and "Try again" run, again and again.
        for _ in 0..2 {
            bench.app.question = None;
            bench.act(Action::SaveSettings);
            assert!(!bench.quits(), "{}", bench.notice());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "theirs");
            assert!(!folder.join("workspace.backup-1.json").exists());
        }

        // Its own command does, and says where the file is now.
        let action = bench.app.problems.iter().find_map(|problem| problem.action);
        assert_eq!(action, Some(("Set aside", Action::SetAside)));
        bench.app.question = None;
        bench.act(Action::SetAside);
        assert!(bench.quits(), "{}", bench.notice());
        let backup = folder.join("workspace.backup-1.json");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "theirs");
        bench.frame();
        assert!(
            bench.notice().contains("workspace.backup-1.json"),
            "{}",
            bench.notice()
        );

        // With nothing in the way it does nothing, also from a key or the palette.
        let saved = std::fs::read(&file).unwrap();
        bench.act(Action::SetAside);
        assert!(bench.quits());
        assert_eq!(std::fs::read(&file).unwrap(), saved);
        assert!(!folder.join("workspace.backup-2.json").exists());
    }

    /// Runs "Save settings now" and returns what the app says once it knows the outcome.
    fn save_now(bench: &mut Bench) -> String {
        // What was said before would be taken for the answer.
        bench.app.problems.clear();
        bench.app.notice = None;
        bench.app.question = None;
        bench.act(Action::SaveSettings);
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            let said = bench.notice();
            said.contains("Settings saved") || said.contains("Not saved")
        }));
        bench.notice()
    }

    #[test]
    fn save_now_looks_at_the_file_and_tells_what_this_request_did() {
        use std::os::unix::fs::MetadataExt as _;
        let mut bench = Bench::new("save-now");
        let file = bench.file();
        let node = |path: &std::path::Path| std::fs::metadata(path).unwrap().ino();

        // A first start that is left without a change writes nothing.
        assert!(bench.quits());
        restart(&mut bench, file.clone());
        assert!(!file.exists());
        // Unless the user asks for it.
        let said = save_now(&mut bench);
        assert!(said.contains("Settings saved"), "{said}");
        assert_eq!(document::load(&file).document, bench.app.document);

        // Also a file that somebody removed is there again afterwards.
        std::fs::remove_file(&file).unwrap();
        assert!(save_now(&mut bench).contains("Settings saved"));
        assert_eq!(document::load(&file).document, bench.app.document);

        // Leaving without a change writes nothing either.
        let written = node(&file);
        restart(&mut bench, file.clone());
        assert!(bench.quits());
        bench.app.shut_down();
        assert_eq!(node(&file), written);
    }

    #[test]
    fn save_now_does_not_call_a_file_saved_that_holds_something_else() {
        let mut bench = Bench::new("save-now-outside");
        let (folder, file) = (bench.folder.clone(), bench.file());
        assert!(change_and_quit(&mut bench, "Mine"));

        // Changed from outside, and nothing changed here.
        let ours = std::fs::read(&file).unwrap();
        std::fs::write(&file, "theirs").unwrap();
        for _ in 0..2 {
            let said = save_now(&mut bench);
            assert!(said.contains("has not read"), "{said}");
            assert!(!said.contains("Settings saved"), "{said}");
            assert!(offers_to_set_aside(&bench), "{said}");
            assert!(!bench.quits());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "theirs");
        }
        // Once the file is as it was, asking again finds that out.
        std::fs::write(&file, &ours).unwrap();
        let said = save_now(&mut bench);
        assert!(said.contains("Settings saved"), "{said}");
        assert!(!offers_to_set_aside(&bench), "{said}");
        assert!(bench.quits(), "{}", bench.notice());

        // A request that fails says why it did, not why an earlier one did.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let said = save_now(&mut bench);
        assert!(said.contains("Not saved: "), "{said}");
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, "other").unwrap();
        let said = save_now(&mut bench);
        assert!(said.contains("has not read"), "{said}");
        assert!(!folder.join("workspace.backup-1.json").exists());
    }

    #[test]
    fn a_copy_that_was_made_again_is_not_called_set_aside() {
        const LOSSY: &str =
            r#"{"settings":{},"version":2,"layouts":[],"current":"Overview","notes":"mine"}"#;
        let mut bench = Bench::new("copied-again");
        let (folder, file) = (bench.folder.clone(), bench.file());
        std::fs::write(&file, LOSSY).unwrap();
        restart(&mut bench, file.clone());
        // Somebody writes something else into the copy that was announced.
        std::fs::write(folder.join("workspace.backup-1.json"), "other").unwrap();
        bench.app.problems.clear();
        bench.app.notice = None;
        bench.run(Command::SaveAs("Mine".to_owned()));
        assert!(bench.quits(), "{}", bench.notice());
        let second = folder.join("workspace.backup-2.json");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), LOSSY);
        bench.app.poll_saver();
        let said = bench.notice();
        assert!(said.contains(&second.display().to_string()), "{said}");
        assert!(
            said.contains("The original settings are now kept as"),
            "{said}"
        );
        assert!(!said.contains("Set aside"), "{said}");

        // A file that really was set aside is still called that.
        std::fs::write(&file, "theirs").unwrap();
        assert!(save_now(&mut bench).contains("has not read"));
        bench.app.question = None;
        bench.act(Action::SetAside);
        assert!(bench.quits(), "{}", bench.notice());
        bench.app.poll_saver();
        assert!(bench.notice().contains("Set aside"), "{}", bench.notice());
    }

    #[test]
    fn save_now_reads_again_what_could_not_be_read_at_the_start() {
        let mut bench = Bench::new("save-now-protected");
        let file = bench.file();
        std::fs::create_dir(&file).unwrap();
        restart(&mut bench, file.clone());
        let said = save_now(&mut bench);
        assert!(said.contains("Not saved"), "{said}");
        assert!(offers_to_set_aside(&bench), "{said}");

        // Nothing is in the way any longer, so there is nothing to set aside.
        std::fs::remove_dir(&file).unwrap();
        let said = save_now(&mut bench);
        assert!(said.contains("Settings saved"), "{said}");
        assert_eq!(document::load(&file).document, bench.app.document);
    }

    #[test]
    fn a_folder_that_another_writer_holds_is_waited_for_briefly() {
        let mut bench = Bench::new("locked");
        let (folder, file) = (bench.folder.clone(), bench.file());
        assert!(change_and_quit(&mut bench, "Mine"));
        let mine = folder.join("mine.json");
        assert!(export_to(&mut bench, &mine).contains("Exported to"));
        let exported = std::fs::read(&mine).unwrap();
        let names = || std::fs::read_dir(&folder).unwrap().count();
        assert_eq!(names(), 2, "nothing is left behind");

        // As another instance does while it writes, only for much longer.
        let hold = || {
            let lock = std::fs::File::create(folder.join(".klangbild.lock")).unwrap();
            lock.lock().unwrap();
            lock
        };
        let lock = hold();
        let saved = std::fs::read(&file).unwrap();
        let began = Instant::now();
        bench.act(Action::CycleTheme);
        let said = save_now(&mut bench);
        assert!(said.contains("Not saved"), "{said}");
        assert!(said.contains(".klangbild.lock"), "{said}");
        let said = export_to(&mut bench, &mine);
        assert!(said.contains("was not exported"), "{said}");
        assert!(said.contains(".klangbild.lock"), "{said}");
        assert!(!bench.quits());
        assert!(began.elapsed() < Duration::from_secs(8));
        assert_eq!(std::fs::read(&file).unwrap(), saved);
        assert_eq!(std::fs::read(&mine).unwrap(), exported);

        // Setting aside waits for it too.
        std::fs::write(&file, "theirs").unwrap();
        drop(lock);
        assert!(save_now(&mut bench).contains("has not read"));
        let lock = hold();
        bench.app.problems.clear();
        bench.app.question = None;
        bench.act(Action::SetAside);
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            bench.notice().contains(".klangbild.lock")
        }));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "theirs");
        assert!(offers_to_set_aside(&bench));
        assert!(!folder.join("workspace.backup-1.json").exists());

        drop(lock);
        bench.app.question = None;
        bench.act(Action::SetAside);
        assert!(bench.quits(), "{}", bench.notice());
        assert_eq!(document::load(&file).document, bench.app.document);
        assert!(!folder.join(".klangbild.lock").exists());
    }

    fn is_link(path: &std::path::Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|data| data.is_symlink())
    }

    /// Settings in a folder of dotfiles, reached through two links.
    fn linked_settings(name: &str) -> (Bench, PathBuf, PathBuf) {
        use std::os::unix::fs::symlink;
        let mut bench = Bench::new(name);
        let (folder, file) = (bench.folder.clone(), bench.file());
        assert!(change_and_quit(&mut bench, "Mine"));
        let dots = folder.join("dots");
        std::fs::create_dir(&dots).unwrap();
        let target = dots.join("settings.json");
        std::fs::rename(&file, &target).unwrap();
        symlink("dots/settings.json", folder.join("current.json")).unwrap();
        symlink("current.json", &file).unwrap();
        restart(&mut bench, file.clone());
        (bench, file, target)
    }

    #[test]
    fn a_settings_link_stays_a_link_and_what_it_leads_to_is_written() {
        let (mut bench, file, target) = linked_settings("through-link");
        let folder = bench.folder.clone();
        for name in ["Two", "Three"] {
            assert!(change_and_quit(&mut bench, name), "{}", bench.notice());
            assert!(is_link(&file) && is_link(&folder.join("current.json")));
            assert_eq!(document::load(&target).document, bench.app.document);
        }
        bench.act(Action::CycleTheme);
        assert!(save_now(&mut bench).contains("Settings saved"));
        assert!(is_link(&file));
        assert_eq!(document::load(&target).document, bench.app.document);
        restart(&mut bench, file);
        assert_eq!(bench.app.document.current().name, "Three");
        let names = |folder: &std::path::Path| std::fs::read_dir(folder).unwrap().count();
        assert_eq!((names(&folder), names(&folder.join("dots"))), (3, 1));
    }

    #[test]
    fn what_a_settings_link_leads_to_is_kept_like_a_file() {
        use std::os::unix::fs::symlink;
        let (mut bench, file, target) = linked_settings("link-rules");
        let folder = bench.folder.clone();
        let dots = folder.join("dots");
        let read = |path: &std::path::Path| std::fs::read_to_string(path).unwrap();
        let set_aside = |bench: &mut Bench| {
            bench.app.question = None;
            bench.act(Action::SetAside);
            assert!(bench.quits(), "{}", bench.notice());
        };

        // Changed from outside.
        std::fs::write(&target, "theirs").unwrap();
        assert!(!change_and_quit(&mut bench, "Two"));
        assert!(save_now(&mut bench).contains("has not read"));
        assert_eq!(read(&target), "theirs");
        set_aside(&mut bench);
        assert!(is_link(&file));
        assert_eq!(read(&dots.join("settings.backup-1.json")), "theirs");
        assert_eq!(document::load(&target).document, bench.app.document);

        // Led elsewhere, to a file that nobody has read.
        let other = dots.join("other.json");
        std::fs::write(&other, "other").unwrap();
        let ours = read(&target);
        std::fs::remove_file(folder.join("current.json")).unwrap();
        symlink("dots/other.json", folder.join("current.json")).unwrap();
        assert!(!change_and_quit(&mut bench, "Three"));
        assert_eq!((read(&other), read(&target)), ("other".to_owned(), ours));
        std::fs::remove_file(folder.join("current.json")).unwrap();
        symlink("dots/settings.json", folder.join("current.json")).unwrap();
        assert!(
            save_now(&mut bench).contains("Settings saved"),
            "{}",
            bench.notice()
        );

        // Led to a file that is gone: only the answer creates it, and the link stays.
        std::fs::remove_file(&target).unwrap();
        assert!(!change_and_quit(&mut bench, "Four"));
        let said = save_now(&mut bench);
        assert!(said.contains("leads nowhere"), "{said}");
        assert!(!target.exists());
        set_aside(&mut bench);
        assert!(is_link(&file));
        assert_eq!(document::load(&target).document, bench.app.document);

        // With its folder gone there is nowhere to write to, so the link makes way.
        std::fs::remove_dir_all(&dots).unwrap();
        assert!(!change_and_quit(&mut bench, "Five"));
        assert!(save_now(&mut bench).contains("leads nowhere"));
        assert!(!dots.exists());
        set_aside(&mut bench);
        assert!(!is_link(&file));
        assert!(is_link(&folder.join("workspace.backup-1.json")));
        assert_eq!(document::load(&file).document, bench.app.document);
    }

    /// Puts this where the settings are expected, or where a link there leads to.
    fn place(bench: &Bench, link: bool, content: &[u8]) -> PathBuf {
        let mut theirs = bench.file();
        if link {
            std::fs::create_dir(bench.folder.join("dots")).unwrap();
            theirs = bench.folder.join("dots/theirs.json");
            std::os::unix::fs::symlink("dots/theirs.json", bench.file()).unwrap();
        }
        std::fs::write(&theirs, content).unwrap();
        theirs
    }

    /// Every name in the folder of a test and in the one that a link there leads into.
    fn names(folder: &std::path::Path) -> Vec<String> {
        let mut names: Vec<_> = [folder.to_owned(), folder.join("dots")]
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flatten()
            .map(|entry| entry.unwrap().path().display().to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_file_that_klangbild_did_not_write_stays_whatever_is_done() {
        let export = document::export("Mine", &crate::layout::builtin("Stereo").unwrap());
        let cases: [(&str, &[u8], &str); 11] = [
            (
                "workspace",
                br#"{"folders":[{"path":"mix"}],"settings":{"editor.tabSize":3}}"#,
                r#""version": 2, "current", "layouts""#,
            ),
            (
                "partial",
                br#"{ "settings": { "appearance": { "theme": "dark" } } }"#,
                r#""version": 2, "current", "layouts""#,
            ),
            (
                "no-current",
                br#"{ "version": 2, "settings": {}, "layouts": [] }"#,
                r#"lacks "current"."#,
            ),
            (
                "draft-format",
                br#"{ "version": 1, "settings": {}, "layout": {} }"#,
                r#""version": 2, "current", "layouts""#,
            ),
            (
                "newer",
                br#"{ "version": 3, "settings": {}, "current": "Overview", "layouts": [] }"#,
                "format 3",
            ),
            ("object", b"{}", r#""settings""#),
            ("empty", b"", "not JSON"),
            ("broken", b"{ broken", "not JSON"),
            ("list", b"[]", r#""settings""#),
            ("bytes", &[0xff, 0xfe, 0x00, 0x80], "not a text file"),
            ("export", export.as_bytes(), "exported layout"),
        ];
        let mut wrong = Vec::new();
        for ((name, content, reason), link) in cases
            .into_iter()
            .flat_map(|case| [false, true].map(|link| (case, link)))
        {
            let mut bench = Bench::new(&format!("foreign-{name}-{link}"));
            let file = bench.file();
            let theirs = place(&bench, link, content);
            let before = names(&bench.folder);
            let mut check = |when: &str, right: bool, said: String| {
                if !right {
                    wrong.push(format!("{name}, link {link}, {when}: {said}"));
                }
            };
            for start in ["first start", "second start"] {
                restart(&mut bench, file.clone());
                let said = bench.notice();
                let told = said.contains(reason) && offers_to_set_aside(&bench);
                check(start, told, said);
                let said = save_now(&mut bench);
                check(start, said.contains("Not saved"), said);
                let quits = change_and_quit(&mut bench, "Mine");
                check(start, !quits, bench.notice());
                // What is pending is written now, if it may be.
                bench.app.shut_down();
                let kept = std::fs::read(&theirs).unwrap() == content;
                check(start, kept, "the file was replaced".to_owned());
            }
            let same = names(&bench.folder) == before && is_link(&file) == link;
            check("afterwards", same, format!("{:?}", names(&bench.folder)));

            // Only the user's answer moves it, and the bytes are in what it leaves.
            restart(&mut bench, file.clone());
            bench.app.question = None;
            bench.act(Action::SetAside);
            let quits = bench.quits();
            let kept = std::fs::read(theirs.with_extension("backup-1.json"));
            let kept = kept.is_ok_and(|kept| kept == content);
            check("set aside", quits && kept, bench.notice());
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// The settings file that the app writes for one saved layout.
    fn own_settings(name: &str) -> String {
        let mut bench = Bench::new(name);
        assert!(change_and_quit(&mut bench, "Mine"));
        std::fs::read_to_string(bench.file()).unwrap()
    }

    #[test]
    fn what_saving_would_drop_is_copied_before_anything_is_replaced() {
        use serde_json::{Value, json};
        let own = own_settings("own-before-edits");
        let edited = |edit: &dyn Fn(&mut Value)| {
            let mut value: Value = serde_json::from_str(&own).unwrap();
            edit(&mut value);
            serde_json::to_string_pretty(&value).unwrap()
        };
        // The saved layout follows the five built-in ones.
        let panel = "/layouts/5/saved/windows/0/root/first/first/tabs/0/settings";
        let add = |at: &str, key: &str| {
            edited(&|value| value.pointer_mut(at).unwrap()[key] = json!("mine"))
        };
        let cases = [
            ("top", add("", "notes")),
            ("settings", add("/settings", "editor.tabSize")),
            ("appearance", add("/settings/appearance", "font")),
            ("layout", add("/layouts/0", "note")),
            ("window", add("/layouts/5/saved/windows/0", "title")),
            ("panel", add(panel, "hop")),
            ("value", add("/settings/appearance", "accent")),
            (
                "nameless",
                edited(&|value| {
                    let layouts = value["layouts"].as_array_mut().unwrap();
                    layouts.push(json!({ "name": "Half" }));
                }),
            ),
            (
                "builtin",
                edited(&|value| {
                    value["layouts"][0]["saved"] = value["layouts"][5]["saved"].clone()
                }),
            ),
            ("twice", own.replacen('{', r#"{ "current": "Stereo","#, 1)),
            (
                "lookalike",
                r#"{ "version": 2, "settings": { "editor.tabSize": 3 },
                     "current": "Stereo", "layouts": [ { "path": "mix" } ] }"#
                    .to_owned(),
            ),
        ];
        let mut wrong = Vec::new();
        for ((name, content), link) in cases
            .iter()
            .flat_map(|case| [false, true].map(|link| (case, link)))
        {
            let mut bench = Bench::new(&format!("lossy-{name}-{link}"));
            let file = bench.file();
            let copy = bench.folder.join("workspace.backup-1.json");
            let theirs = place(&bench, link, content.as_bytes());
            let held = |path: &std::path::Path| {
                std::fs::read(path).is_ok_and(|bytes| bytes == content.as_bytes())
            };
            let mut check = |when: &str, right: bool, said: String| {
                if !right {
                    wrong.push(format!("{name}, link {link}, {when}: {said}"));
                }
            };
            restart(&mut bench, file.clone());
            let said = bench.notice();
            let told = said.contains(&copy.display().to_string()) && !offers_to_set_aside(&bench);
            check("start", told, said);
            check("copy", held(&copy), "no copy of the bytes".to_owned());
            check("start", held(&theirs), "replaced at the start".to_owned());
            let quits = change_and_quit(&mut bench, "More");
            check("change and quit", quits && !held(&theirs), bench.notice());
            let said = save_now(&mut bench);
            check("save", said.contains("Settings saved"), said);
            restart(&mut bench, file.clone());
            let said = bench.notice();
            check("second start", !said.contains("backup"), said);
            let same = held(&copy) && is_link(&file) == link;
            check("second start", same, format!("{:?}", names(&bench.folder)));
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_copy_moved_back_before_the_first_save_is_not_lost_with_it() {
        let own = own_settings("own-before-restore");
        let lossy = own.replacen('{', r#"{ "notes": "mine","#, 1);
        for link in [false, true] {
            let mut bench = Bench::new(&format!("restored-{link}"));
            let file = bench.file();
            let theirs = place(&bench, link, lossy.as_bytes());
            restart(&mut bench, file);
            let copy = bench.folder.join("workspace.backup-1.json");
            std::fs::rename(&copy, &theirs).unwrap();
            assert!(change_and_quit(&mut bench, "More"), "{}", bench.notice());
            assert_ne!(std::fs::read_to_string(&theirs).unwrap(), lossy);
            let kept = std::fs::read_to_string(&copy).ok();
            assert_eq!(kept.as_ref(), Some(&lossy), "link {link}");
        }
    }

    #[test]
    fn what_the_app_wrote_itself_needs_no_copy() {
        let mut bench = Bench::new("own-windows");
        let numbers = |bench: &Bench| {
            let windows = bench.app.workspace.capture().windows;
            windows
                .iter()
                .map(|window| window.number)
                .collect::<Vec<_>>()
        };
        // A closed window's number is taken again, so the windows are not in the order of theirs.
        bench.act(Action::DetachPanel);
        bench.act(Action::DetachPanel);
        bench
            .app
            .workspace
            .close_window(2, crate::settings::OnClose::ReturnPanels);
        bench.app.changed();
        bench.act(Action::DetachPanel);
        assert_eq!(numbers(&bench), [1, 3, 2]);
        // A name that is cut off right before a space.
        let long = format!("{} {}", "x".repeat(39), "y".repeat(9));
        assert!(change_and_quit(&mut bench, &long), "{}", bench.notice());
        let name = bench.app.document.current().name.clone();
        let file = bench.file();
        let mine = bench.folder.join("mine.json");
        for _ in 0..2 {
            restart(&mut bench, file.clone());
            assert!(!bench.notice().contains("backup"), "{}", bench.notice());
            assert_eq!(bench.app.document.current().name, name);
            assert_eq!(numbers(&bench), [1, 3, 2]);
            for _ in 0..2 {
                let said = export_to(&mut bench, &mine);
                assert!(said.contains("Exported to"), "{said}");
            }
            assert!(change_and_quit(&mut bench, "More"), "{}", bench.notice());
            bench.act(Action::Undo);
        }
    }

    #[test]
    fn an_unusable_file_is_copied_once_however_often_it_is_started_with() {
        use std::os::unix::fs::symlink;
        let mut bench = Bench::new("copies");
        let (folder, file) = (bench.folder.clone(), bench.file());
        let copies = || {
            let names = std::fs::read_dir(&folder).unwrap();
            let mut names: Vec<_> = names
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name.contains("backup"))
                .collect();
            names.sort();
            names
        };
        // Neither is a copy, although both read the same as the file.
        symlink("workspace.json", folder.join("workspace.backup-1.json")).unwrap();
        // Ours, with an entry that saving drops.
        let lossy = |note: &str| {
            let text = document::Document::default().to_json();
            text.replacen('{', &format!("{{ \"note\": \"{note}\","), 1)
        };
        std::fs::write(&file, lossy("mine")).unwrap();
        std::fs::hard_link(&file, folder.join("workspace.backup-2.json")).unwrap();
        for _ in 0..3 {
            restart(&mut bench, file.clone());
            let said = bench.notice();
            assert!(said.contains("workspace.backup-3.json"), "{said}");
            assert!(bench.quits());
        }
        assert_eq!(copies().len(), 3, "{:?}", copies());

        // Another content is another copy, and an earlier one is found behind a gap.
        std::fs::write(&file, lossy("mine again")).unwrap();
        restart(&mut bench, file.clone());
        assert!(bench.notice().contains("workspace.backup-4.json"));
        std::fs::remove_file(folder.join("workspace.backup-1.json")).unwrap();
        for _ in 0..2 {
            restart(&mut bench, file.clone());
            assert!(bench.notice().contains("workspace.backup-4.json"));
        }
        assert_eq!(copies().len(), 3, "{:?}", copies());
    }

    #[test]
    fn quitting_waits_for_the_last_change_and_for_exports() {
        let mut bench = Bench::new("quit");
        let export = bench.folder.join("export.json");
        bench.act(Action::ZoomIn);
        bench.run(Command::Export(export.clone()));
        assert!(bench.quits());
        assert_eq!(document::load(&bench.file()).document, bench.app.document);
        assert!(document::import_file(&export).is_ok());
    }

    #[test]
    fn quitting_does_not_hide_that_the_last_change_is_lost() {
        let mut bench = Bench::new("lost");
        std::fs::create_dir(bench.file()).unwrap();
        bench.act(Action::ZoomIn);
        assert!(!bench.quits());
        assert!(
            bench.notice().starts_with("Not saved: "),
            "{}",
            bench.notice()
        );
        assert!(bench.notice().contains("Quit again"), "{}", bench.notice());
        // Something new is at stake.
        bench.act(Action::ZoomIn);
        assert!(!bench.quits());
        assert!(bench.quits(), "asked twice for the same state");

        // Once the obstacle is gone, the same request succeeds and saves.
        bench.act(Action::ZoomIn);
        std::fs::remove_dir(bench.file()).unwrap();
        assert!(bench.quits());
        assert_eq!(document::load(&bench.file()).document, bench.app.document);
    }

    #[test]
    fn quitting_does_not_hide_a_failed_export() {
        let mut bench = Bench::new("export");
        let folder = bench.folder.join("folder.json");
        std::fs::create_dir(&folder).unwrap();
        bench.run(Command::Export(folder));
        // Whether the failure was reported before or is still on its way.
        assert!(!bench.quits());
        assert!(
            bench.notice().contains("not exported"),
            "{}",
            bench.notice()
        );
    }

    #[test]
    fn a_slow_export_postpones_the_end_until_the_user_insists() {
        let mut bench = Bench::new("slow");
        let (release, gate) = std::sync::mpsc::channel::<()>();
        bench
            .app
            .transfer("/slow.json".into(), Doing::Export, move || {
                let _ = gate.recv_timeout(Duration::from_secs(5));
                Transfer::Exported(Ok(()))
            });
        assert!(!bench.quits());
        assert!(bench.notice().contains("Quit again"), "{}", bench.notice());
        let closes = |bench: &mut Bench| {
            let output = bench.ctx.run_ui(Default::default(), |ui| {
                bench.app.keep_quitting(ui.ctx());
            });
            let commands = output.viewport_output[&ViewportId::ROOT].commands.clone();
            output.drop_without_applying_deltas();
            commands.contains(&ViewportCommand::Close)
        };
        assert!(!closes(&mut bench));
        release.send(()).unwrap();
        assert!(wait_until(Duration::from_secs(5), || closes(&mut bench)));
        assert!(bench.quits());
    }

    /// Starts an export that waits until it is released.
    fn held_export(bench: &mut Bench, name: &str) -> std::sync::mpsc::Sender<()> {
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let path = bench.folder.join(name);
        bench.app.transfer(path.clone(), Doing::Export, move || {
            let _ = gate.recv_timeout(Duration::from_secs(5));
            document::write(&path, "written").unwrap();
            Transfer::Exported(Ok(()))
        });
        release
    }

    #[test]
    fn a_second_quit_drops_only_what_the_first_one_named() {
        let mut bench = Bench::new("consent");
        let rescue = bench.folder.join("rescue.json");
        std::fs::create_dir(bench.file()).unwrap();
        bench.act(Action::ZoomIn);
        assert!(!bench.quits());
        // Whoever reads that nothing can be saved exports the layout instead.
        let release = held_export(&mut bench, "first.json");
        bench.run(Command::Export(rescue.clone()));
        assert!(!bench.quits(), "nobody was asked about the exports");
        assert!(bench.notice().contains("rescue.json"), "{}", bench.notice());
        // They are done by the time of the next answer, which only drops the settings.
        release.send(()).unwrap();
        assert!(wait_until(Duration::from_secs(5), || rescue.exists()));
        assert!(bench.quits());
        assert!(document::import_file(&rescue).is_ok());
    }

    #[test]
    fn work_that_starts_while_the_app_waits_to_end_needs_its_own_answer() {
        let mut bench = Bench::new("waiting");
        let release = held_export(&mut bench, "first.json");
        assert!(!bench.quits());
        let release_second = held_export(&mut bench, "second.json");
        assert!(!bench.quits(), "only the first one was named");
        assert!(bench.notice().contains("second.json"), "{}", bench.notice());
        // Insisting on it leaves at once.
        assert!(bench.quits());
        release.send(()).unwrap();
        release_second.send(()).unwrap();
    }

    #[test]
    fn a_failure_is_told_before_the_app_ends() {
        let mut bench = Bench::new("failure");
        let folder = bench.folder.join("folder.json");
        std::fs::create_dir(&folder).unwrap();
        let missing = bench.folder.join("missing.json");
        for (command, path) in [
            (Command::Export(folder.clone()), folder),
            (Command::Import(missing.clone()), missing),
        ] {
            // The outcome is still on its way when the app is asked to end.
            let ctx = bench.ctx.clone();
            bench.app.run(&ctx, MAIN, command);
            assert!(!bench.quits(), "it ended over {}", path.display());
            let said = bench.notice();
            assert!(said.contains(&*path.to_string_lossy()), "{said}");
            assert!(said.contains("Quit again"), "{said}");
            assert!(bench.quits(), "that was the answer");
            // Another failure is another question.
            bench.app.question = None;
            assert!(!bench.quits());
        }
    }

    #[test]
    fn a_failure_while_the_app_waits_to_end_keeps_it_open() {
        let mut bench = Bench::new("late-failure");
        let (release, gate) = std::sync::mpsc::channel::<()>();
        bench
            .app
            .transfer("/late.json".into(), Doing::Export, move || {
                let _ = gate.recv_timeout(Duration::from_secs(5));
                Transfer::Exported(Err("disk full".to_owned()))
            });
        assert!(!bench.quits());
        assert!(!bench.notice().contains("Failed"), "{}", bench.notice());
        release.send(()).unwrap();
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            bench.app.transfers.is_idle()
        }));
        bench.frame();
        let said = bench.notice();
        assert!(
            said.contains("/late.json was not exported: disk full"),
            "{said}"
        );
        assert!(said.contains("Failed: \u{201c}late.json\u{201d}"), "{said}");
        // A failure that was dismissed is known, and no longer in the way.
        bench.app.problems.clear();
        bench.frame();
        assert!(bench.app.question.is_none());
        assert!(bench.quits());
    }

    #[test]
    fn no_later_message_hides_a_failure() {
        let mut bench = Bench::new("hidden");
        let mut wanted = Vec::new();
        for name in ["a.json", "b.json"] {
            let folder = bench.folder.join(name);
            std::fs::create_dir(&folder).unwrap();
            wanted.push(folder.display().to_string());
            bench.app.commands.push(Command::Export(folder));
        }
        let good = bench.folder.join("good.json");
        bench.app.commands.push(Command::Export(good.clone()));
        bench.app.commands.push(Command::Import(good));
        let text = bench.folder.join("text.json");
        std::fs::write(&text, "no layout").unwrap();
        wanted.push(text.display().to_string());
        bench.app.commands.push(Command::Import(text));
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            bench.app.commands.is_empty() && bench.app.transfers.is_idle()
        }));
        bench.act(Action::CycleTheme);
        let said = bench.notice();
        assert!(
            said.contains("Theme: "),
            "other messages are still shown: {said}"
        );
        for path in &wanted {
            assert!(said.contains(path), "{path} is not in {said}");
        }
    }

    #[test]
    fn a_request_that_finds_no_room_names_its_file() {
        let mut bench = Bench::new("full");
        let release = held_export(&mut bench, "first.json");
        for index in 0..20 {
            let path = bench.folder.join(format!("{index}.json"));
            bench.app.commands.push(Command::Export(path));
        }
        bench.settle();
        bench.act(Action::CycleTheme);
        assert!(bench.notice().contains("19.json"), "{}", bench.notice());
        release.send(()).unwrap();
    }

    #[test]
    fn unsaved_changes_are_told_until_they_are_saved() {
        let mut bench = Bench::new("unsaved");
        std::fs::create_dir(bench.file()).unwrap();
        bench.act(Action::ZoomIn);
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            bench.notice().contains("Not saved: ")
        }));
        let good = bench.folder.join("good.json");
        bench.run(Command::Export(good));
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            bench.notice().contains("Exported to")
        }));
        assert!(bench.notice().contains("Not saved: "), "{}", bench.notice());
        std::fs::remove_dir(bench.file()).unwrap();
        bench.act(Action::SaveSettings);
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            !bench.notice().contains("Not saved: ")
        }));
        assert!(bench.quits());
    }

    #[test]
    fn what_happened_to_the_settings_is_told_until_it_is_read() {
        let folder =
            std::env::temp_dir().join(format!("klangbild-app-start-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let text = document::Document::default().to_json();
        let lossy = text.replacen('{', r#"{ "note": "mine","#, 1);
        std::fs::write(folder.join("workspace.json"), lossy).unwrap();
        let mut bench = Bench::new("start");
        assert!(
            bench.notice().contains("backup-1.json"),
            "{}",
            bench.notice()
        );
        bench.act(Action::CycleTheme);
        assert!(
            bench.notice().contains("backup-1.json"),
            "{}",
            bench.notice()
        );
        // Nothing is lost, so it holds nobody up.
        assert!(bench.quits());
    }

    #[test]
    fn a_file_that_was_chosen_just_before_quitting_is_written() {
        let mut bench = Bench::new("chosen");
        let path = bench.folder.join("chosen.json");
        let (sender, receiver) = std::sync::mpsc::channel();
        bench.app.dialog = Some(Dialog {
            then: Then::Export,
            window: MAIN,
            layout: bench.app.document.current().id,
            answer: receiver,
        });
        sender.send(Ok(Some(path.clone()))).unwrap();
        assert!(bench.quits());
        assert!(document::import_file(&path).is_ok());
    }

    #[test]
    fn saving_as_announces_only_what_is_in_the_file() {
        let mut bench = Bench::new("announce");
        bench.run(Command::SaveAs("Mine".to_owned()));
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            bench.notice().contains("Saved as")
        }));
        assert_eq!(
            document::load(&bench.file()).document.current().name,
            "Mine"
        );

        // Undone in the same moment, so there is nothing to announce.
        bench.app.notice = None;
        bench.app.commands.push(Command::SaveAs("Gone".to_owned()));
        bench.app.commands.push(Command::Action(Action::Undo));
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            assert!(!bench.notice().contains("Gone"), "{}", bench.notice());
            bench.app.saver.is_clean() && bench.app.announce.is_none()
        }));
        let saved = document::load(&bench.file()).document;
        assert!(saved.layouts.iter().all(|layout| layout.name != "Gone"));
    }

    #[test]
    fn a_window_that_closed_itself_leaves_nothing_behind() {
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        let window = viewport_id(2);
        let show = |ui: &mut Ui| {
            let builder = viewport(2, vec2(300.0, 200.0));
            ui.ctx().show_viewport_deferred(window, builder, |_, _| {});
        };

        assert!(pass(&ctx, ViewportId::ROOT, show).contains(&window));
        // It becomes its own parent and then no longer depends on the main window.
        assert!(pass(&ctx, window, show).contains(&window));
        assert!(pass(&ctx, ViewportId::ROOT, |_| {}).contains(&window));

        assert!(!pass(&ctx, window, |_| {}).contains(&window));
        let main = pass(&ctx, ViewportId::ROOT, |ui| {
            forget_viewport(ui.ctx(), window);
        });
        assert_eq!(main, [ViewportId::ROOT]);
        assert_eq!(pass(&ctx, ViewportId::ROOT, |_| {}), [ViewportId::ROOT]);
    }

    #[test]
    fn input_of_a_hidden_main_window_waits_for_it() {
        let input = |viewport_id, events: &[Event]| egui::RawInput {
            viewport_id,
            events: events.to_vec(),
            ..Default::default()
        };
        let (blur, copy, cut) = (Event::WindowFocused(false), Event::Copy, Event::Cut);
        let mut skipped = Skipped::default();
        // A skipped pass of the main window, which eframe then puts before the next input.
        skipped.sort(&mut input(ViewportId::ROOT, std::slice::from_ref(&blur)));
        let mut other = input(viewport_id(2), &[blur.clone(), copy.clone()]);
        skipped.sort(&mut other);
        assert_eq!(other.events, std::slice::from_ref(&copy));
        let mut other = input(viewport_id(2), std::slice::from_ref(&copy));
        skipped.sort(&mut other);
        assert_eq!(other.events, [copy]);
        let mut main = input(ViewportId::ROOT, std::slice::from_ref(&cut));
        skipped.sort(&mut main);
        assert_eq!(main.events, [blur, cut]);
    }

    #[test]
    fn any_window_can_close_another() {
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        let (first, second) = (viewport_id(2), viewport_id(3));
        let show = |id| {
            move |ui: &mut Ui| {
                let builder = viewport(2, vec2(300.0, 200.0));
                ui.ctx().show_viewport_deferred(id, builder, |_, _| {});
            }
        };
        for id in [first, second] {
            pass(&ctx, ViewportId::ROOT, show(id));
            pass(&ctx, id, show(id));
        }
        let remaining = pass(&ctx, first, |ui| {
            show(first)(ui);
            forget_viewport(ui.ctx(), second);
        });
        assert!(remaining.contains(&first) && !remaining.contains(&second));
    }

    #[test]
    fn the_button_of_a_notice_does_nothing_but_what_it_was_offered_for() {
        let mut bench = Bench::new("stale-notice");
        let count = |bench: &Bench| bench.app.workspace.panels().count();
        let before = count(&bench);
        bench.act(Action::ClosePanel);
        assert!(bench.notice().contains("Panel closed"));
        bench.settle();
        assert!(
            bench.notice().contains("Panel closed"),
            "it stays for a while"
        );
        // "Undo" would take this back instead.
        bench.act(Action::ZoomIn);
        assert_eq!(bench.notice(), "");
        assert_eq!(count(&bench), before - 1);

        // What does not add a step leaves it.
        bench.act(Action::ClosePanel);
        bench.act(Action::HideCursor);
        assert!(bench.notice().contains("Panel closed"));
        bench.act(Action::Undo);
        assert_eq!(count(&bench), before - 1);

        // The button would lock it again.
        bench.act(Action::LockLayout);
        bench.act(Action::ClosePanel);
        assert!(bench.notice().contains("is locked"));
        bench.app.workspace.locked = false;
        bench.app.changed();
        bench.settle();
        assert_eq!(bench.notice(), "");

        // And this one would save another layout.
        bench.act(Action::RenameLayout);
        assert!(bench.notice().contains("keep their names"));
        let other = bench.app.document.layouts[1].name.clone();
        bench.run(Command::Layout(other));
        assert_eq!(bench.notice(), "");
    }

    /// A question for a file from a window, as if the desktop had asked it.
    fn asked(bench: &mut Bench, window: u32, then: Then) -> std::sync::mpsc::Sender<Chosen> {
        let (sender, answer) = std::sync::mpsc::channel();
        bench.app.dialog = Some(Dialog {
            then,
            window,
            layout: bench.app.document.current().id,
            answer,
        });
        sender
    }

    fn two_windows(name: &str) -> Bench {
        use serde_json::json;
        let mut bench = Bench::new(name);
        let tab = || json!({ "tabs": [{ "kind": "spectrum" }], "active": 0 });
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": tab() },
            { "number": 2, "root": tab() },
        ] }));
        bench
    }

    #[test]
    fn a_question_for_a_path_opens_in_the_window_that_asked() {
        for (closed, expected) in [(false, 2), (true, MAIN)] {
            let mut bench = two_windows("path-window");
            let panel = bench.app.workspace.window(2).unwrap().target().unwrap();
            let sender = asked(&mut bench, 2, Then::Reference(panel));
            if closed {
                bench.app.workspace.close_panel(2, panel);
                bench.settle();
                assert!(bench.app.workspace.window(2).is_none());
            }
            assert!(sender.send(Err("no portal".to_owned())).is_ok());
            bench.frame();
            let at = bench.app.overlay.as_ref().map(|it| it.0);
            assert_eq!(at, Some(expected));
        }
    }

    #[test]
    fn a_chosen_file_is_for_the_window_and_the_layout_that_asked() {
        let mut bench = two_windows("chosen-window");
        let sender = asked(&mut bench, 2, Then::Audit);
        bench.app.in_use = MAIN;
        assert!(sender.send(Ok(Some("/nonexistent/a.wav".into()))).is_ok());
        bench.settle();
        let holder = bench
            .app
            .workspace
            .holder(|it| matches!(it.view, View::Audit));
        assert_eq!(holder, Some(2));

        // An export is of the layout that it was asked for.
        bench.run(Command::SaveAs("Pair".to_owned()));
        let sender = asked(&mut bench, MAIN, Then::Export);
        bench.run(Command::Layout("Overview".to_owned()));
        let path = bench.folder.join("two.json");
        assert!(sender.send(Ok(Some(path.clone()))).is_ok());
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            bench.app.transfers.is_idle()
        }));
        let (name, ..) = document::import_file(&path).unwrap();
        assert_eq!(name, "Pair");
        // Unless that one is gone.
        bench.run(Command::Layout("Pair".to_owned()));
        let sender = asked(&mut bench, MAIN, Then::Export);
        bench.act(Action::DeleteLayout);
        let path = bench.folder.join("gone.json");
        assert!(sender.send(Ok(Some(path.clone()))).is_ok());
        bench.settle();
        assert!(!path.exists());
        assert!(
            bench.notice().contains("was not exported"),
            "{}",
            bench.notice()
        );
    }

    #[test]
    fn a_question_about_a_layout_goes_with_it() {
        for action in [Action::RenameLayout, Action::SaveLayoutAs] {
            let mut bench = two_windows("rename-other");
            bench.run(Command::SaveAs("Mine".to_owned()));
            // Nothing settles while a question has the keyboard.
            bench.app.commands.push(Command::Action(action));
            for _ in 0..5 {
                bench.frame();
            }
            assert!(
                bench.app.overlay.is_some(),
                "it stays as long as the layout"
            );
            // From the other window, which goes on.
            bench
                .app
                .commands
                .push(Command::Layout("Overview".to_owned()));
            bench.frame();
            assert!(bench.app.overlay.is_none(), "{action:?}");
        }
    }

    #[test]
    fn a_failure_goes_away_when_the_same_works_later() {
        let mut bench = Bench::new("retry-export");
        let done = |bench: &mut Bench| {
            assert!(wait_until(Duration::from_secs(5), || {
                bench.frame();
                bench.app.transfers.is_idle()
            }));
        };
        // A folder in place of the file.
        let path = bench.folder.join("out.json");
        std::fs::create_dir(&path).unwrap();
        bench.run(Command::Export(path.clone()));
        done(&mut bench);
        bench.run(Command::Import(path.clone()));
        done(&mut bench);
        for said in ["was not exported", "was not imported"] {
            assert!(bench.notice().contains(said), "{}", bench.notice());
        }
        // Another file is no answer to that.
        bench.run(Command::Export(bench.folder.join("else.json")));
        done(&mut bench);
        assert!(
            bench.notice().contains("was not exported"),
            "{}",
            bench.notice()
        );
        std::fs::remove_dir(&path).unwrap();
        bench.run(Command::Export(path.clone()));
        done(&mut bench);
        assert!(
            !bench.notice().contains("was not exported"),
            "{}",
            bench.notice()
        );
        assert!(
            bench.notice().contains("was not imported"),
            "{}",
            bench.notice()
        );
        bench.run(Command::Import(path));
        done(&mut bench);
        assert!(!bench.notice().contains("was not"), "{}", bench.notice());
        assert!(bench.quits(), "{}", bench.notice());
    }

    #[test]
    fn a_file_dropped_on_the_audit_layout_is_audited_unless_the_comparison_is_in_use() {
        let mut bench = Bench::new("tasks-drop");
        bench.run(Command::Layout("File audit".to_owned()));
        assert_eq!(bench.app.takes_files(MAIN), None);
        let comparison = bench.app.workspace.panels().nth(1).unwrap().id;
        bench.app.workspace.focus(MAIN, comparison);
        assert_eq!(bench.app.takes_files(MAIN), Some(comparison));
        // Whatever was in use before the switch does not matter.
        bench.run(Command::Layout("Mix".to_owned()));
        bench.run(Command::Layout("File audit".to_owned()));
        assert_eq!(bench.app.takes_files(MAIN), None);
        let path = PathBuf::from("/nonexistent/a.wav");
        bench.run(Command::In(MAIN, Box::new(Command::Audit(path))));
        let audits = bench.app.workspace.panels();
        assert_eq!(audits.filter(|it| it.view == View::Audit).count(), 1);
        // It goes on in other layouts, and is still there afterwards.
        bench.run(Command::Layout("Mix".to_owned()));
        assert!(bench.feed_lock().live.audit.running.is_some());
        bench.run(Command::Layout("File audit".to_owned()));
        assert!(bench.feed_lock().live.audit.running.is_some());
    }

    #[test]
    fn a_window_can_be_as_small_as_a_tile() {
        let least = viewport(MAIN, vec2(260.0, 160.0)).min_inner_size.unwrap();
        assert!(least.x <= 180.0 && least.y <= 96.0, "{least}");
    }

    #[test]
    fn a_window_that_is_not_drawn_closes_all_the_same() {
        use crate::settings::OnClose;
        for on_close in [OnClose::ReturnPanels, OnClose::ClosePanels] {
            let mut bench = Bench::new(&format!("close-hidden-{on_close:?}"));
            bench.app.document.settings.windows.on_close = on_close;
            bench.run(Command::Layout("Master".to_owned()));
            let count = bench.app.workspace.panels().count();
            bench.app.shown = vec![MAIN, 2];
            // It is behind another window, which is the only one that gets any passes.
            bench.closing = vec![2];
            bench.frame();
            bench.closing.clear();
            bench.settle();
            assert!(bench.app.workspace.window(2).is_none());
            let left = bench.app.workspace.panels().count();
            let lost = usize::from(on_close == OnClose::ClosePanels);
            assert_eq!(left, count - lost);
        }
    }

    #[test]
    fn an_answer_that_comes_late_is_for_the_layout_that_asked() {
        let mut bench = two_windows("late-answer");
        bench.run(Command::SaveAs("Pair".to_owned()));
        let panel = bench.app.workspace.window(2).unwrap().target().unwrap();
        // A file that is chosen after a switch is still analysed for the panel that asked.
        let sender = asked(&mut bench, 2, Then::Reference(panel));
        bench.run(Command::Layout("Overview".to_owned()));
        assert!(sender.send(Ok(Some("/nonexistent/a.wav".into()))).is_ok());
        bench.settle();
        assert!(bench.feed_lock().live.references.running.is_some());
        let pair = bench
            .app
            .document
            .layouts
            .iter()
            .find(|it| it.name == "Pair")
            .unwrap();
        let working = pair.working();
        let view = &working
            .panels()
            .iter()
            .find(|it| it.id == panel)
            .unwrap()
            .view;
        assert!(matches!(view, View::Spectrum(it) if it.compare));

        // An export follows its layout to another name.
        bench.run(Command::Layout("Pair".to_owned()));
        let sender = asked(&mut bench, MAIN, Then::Export);
        bench.run(Command::Rename("Couple".to_owned()));
        let path = bench.folder.join("renamed.json");
        assert!(sender.send(Ok(Some(path.clone()))).is_ok());
        assert!(wait_until(Duration::from_secs(5), || {
            bench.frame();
            bench.app.transfers.is_idle()
        }));
        assert_eq!(document::import_file(&path).unwrap().0, "Couple");

        // Without its panel there is nothing to analyse it for, which is told.
        let sender = asked(&mut bench, 2, Then::Reference(panel));
        bench.act(Action::DeleteLayout);
        bench.feed_lock().live.references.cancel();
        assert!(sender.send(Ok(Some("/nonexistent/a.wav".into()))).is_ok());
        bench.settle();
        assert!(bench.feed_lock().live.references.running.is_none());
        assert!(bench.notice().contains("is gone"), "{}", bench.notice());
    }
}
