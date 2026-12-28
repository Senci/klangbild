//! The control thread: PipeWire registry, default metadata and the lifetime of
//! the one capture stream. Also the single ordering point for commands.
//!
//! PipeWire callbacks only record facts. All decisions happen in
//! [`Control::reconcile`], which runs between loop iterations, so no stream is
//! ever created or destroyed from inside one of its own callbacks.

pub(crate) mod graph;
pub(crate) mod rt;

use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashMap,
    io::Cursor,
    mem,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use klangbild_core::{
    AuditId, Channels, Command, Event, Format, ProfileId, ProfileSource, SourceId, SourceInfo,
    SourceKind, Status,
};
use pipewire::{
    self as pw,
    context::ContextRc,
    core::CoreRc,
    device::Device,
    loop_::Timeout,
    main_loop::MainLoopRc,
    metadata::Metadata,
    node::Node as NodeProxy,
    registry::{GlobalObject, RegistryRc},
    spa::{
        self,
        buffer::{
            ChunkFlags,
            meta::{MetaHeader, MetaHeaderFlags},
        },
        param::{
            ParamType,
            audio::{AudioFormat, AudioInfoRaw, AudioInfoRawFlags},
            format::{MediaSubtype, MediaType},
            format_utils,
        },
        pod::{Object, Pod, Property, Value, serialize::PodSerializer},
        utils::{Direction, Id, SpaTypes, dict::DictRef},
    },
    stream::{StreamFlags, StreamListener, StreamRc, StreamState},
    types::ObjectType,
};

use crate::{
    analysis::check_rate,
    events::Events,
    mailbox::{Mailbox, Pending},
    profile::FileJobs,
    worker::Job,
};
use graph::{Graph, Identity, Intent, Linked, Node, OWN_PREFIX, Resolution, classify};
use rt::{Broken, RtWriter, StreamShared};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RECONNECT_DELAY: Duration = Duration::from_secs(2);
/// `-EPIPE`: the daemon is gone.
const BROKEN_PIPE: i32 = -32;

/// Commands waiting for the control thread. It sleeps in the PipeWire loop,
/// which a condition variable cannot wake, so posting also signals the loop.
pub(crate) struct Inbox {
    mailbox: Mailbox<Command>,
    signal: pw::channel::Sender<()>,
    /// A signal is on its way; at most one is ever queued.
    signalled: AtomicBool,
}

impl Inbox {
    pub fn new() -> (Arc<Self>, pw::channel::Receiver<()>) {
        let (signal, signals) = pw::channel::channel();
        let inbox = Self {
            mailbox: Mailbox::default(),
            signal,
            signalled: AtomicBool::new(false),
        };
        (Arc::new(inbox), signals)
    }

    pub fn send(&self, command: Command) {
        self.post(|pending| match command {
            Command::Configure(config) => pending.configure = Some(config),
            Command::Observe(demand) => pending.observe = Some(demand),
            Command::ResetMeters => pending.reset_meters = true,
            Command::CaptureProfile {
                id,
                from,
                projection,
            } => pending.profiles.start(id, from, projection),
            Command::EndProfile { id, keep } => pending.profiles.end(id, keep),
            source => pending.source = Some(source),
        });
    }

    pub fn shutdown(&self) {
        self.post(|pending| pending.shutdown = true);
    }

    fn post(&self, change: impl FnOnce(&mut Pending<Command>)) {
        self.mailbox.post(change);
        if !self.signalled.swap(true, Ordering::SeqCst) {
            // The receiver lives as long as the control thread.
            let _ = self.signal.send(());
        }
    }
}

/// What the registry callbacks have learned.
#[derive(Default)]
struct Seen {
    graph: RefCell<Graph>,
    /// Bound proxies with their listeners, by global id.
    proxies: RefCell<HashMap<u32, Box<dyn Any>>>,
    sync: Cell<Option<spa::utils::result::AsyncSeq>>,
    /// Two roundtrips: one for the globals, one for what binding them yields.
    roundtrips: Cell<u8>,
    changed: Cell<bool>,
    lost: Cell<bool>,
}

struct Connection {
    seen: Rc<Seen>,
    _registry_listener: pw::registry::Listener,
    _core_listener: pw::core::Listener,
    _registry: RegistryRc,
    core: CoreRc,
}

impl Connection {
    /// `number` counts the connections made so far.
    fn open(context: &ContextRc, number: u32) -> Result<Self, pw::Error> {
        let core = context.connect_rc(None)?;
        let registry = core.get_registry_rc()?;
        let seen = Rc::new(Seen::default());
        seen.graph.borrow_mut().connection = number;

        let core_listener = core
            .add_listener_local()
            .done({
                let (seen, core) = (seen.clone(), core.downgrade());
                move |id, seq| {
                    if id != pw::core::PW_ID_CORE || seen.sync.get() != Some(seq) {
                        return;
                    }
                    seen.roundtrips.set(seen.roundtrips.get() + 1);
                    if seen.roundtrips.get() == 1
                        && let Some(core) = core.upgrade()
                    {
                        seen.sync.set(core.sync(0).ok());
                    }
                    seen.changed.set(true);
                }
            })
            .error({
                let seen = seen.clone();
                move |id, _, result, _| {
                    if id == pw::core::PW_ID_CORE && result == BROKEN_PIPE {
                        seen.lost.set(true);
                    }
                }
            })
            .register();

        let registry_listener = registry
            .add_listener_local()
            .global({
                let (seen, registry) = (seen.clone(), registry.downgrade());
                move |global| {
                    if let Some(registry) = registry.upgrade() {
                        add_global(&seen, &registry, global);
                    }
                }
            })
            .global_remove({
                let seen = seen.clone();
                move |id| {
                    seen.proxies.borrow_mut().remove(&id);
                    if seen.graph.borrow_mut().remove(id) {
                        seen.changed.set(true);
                    }
                }
            })
            .register();

        seen.sync.set(Some(core.sync(0)?));
        Ok(Self {
            seen,
            _registry_listener: registry_listener,
            _core_listener: core_listener,
            _registry: registry,
            core,
        })
    }

    fn synced(&self) -> bool {
        self.seen.roundtrips.get() >= 2
    }
}

fn add_global(seen: &Rc<Seen>, registry: &RegistryRc, global: &GlobalObject<&DictRef>) {
    let Some(props) = global.props else { return };
    let id = global.id;
    match global.type_ {
        ObjectType::Node => {
            let name = props.get("node.name").unwrap_or_default();
            let class = props.get("media.class").unwrap_or_default();
            let Some(kinds) = classify(class, name, props.get("node.link-group").is_some()) else {
                return;
            };
            let Some(serial) = props.get("object.serial").and_then(|s| s.parse().ok()) else {
                return;
            };
            let node = Node {
                serial,
                kinds,
                name: name.into(),
                description: props
                    .get("node.description")
                    .or_else(|| props.get("node.nick"))
                    .map(Into::into),
                app_name: props.get("application.name").map(Into::into),
                media_name: props.get("media.name").map(Into::into),
                outputs: 0,
                identity: Identity::read(|key| props.get(key)),
                device: props.get("device.id").and_then(|v| v.parse().ok()),
            };
            seen.graph.borrow_mut().nodes.insert(id, node);
            seen.changed.set(true);
            // The registry carries only a few properties; the bound node has all.
            if let Ok(proxy) = registry.bind::<NodeProxy, _>(global) {
                watch_node(seen, id, proxy);
            }
        }
        ObjectType::Device if props.get("media.class") == Some("Audio/Device") => {
            if let Ok(device) = registry.bind::<Device, _>(global) {
                watch_device(seen, id, device);
            }
        }
        ObjectType::Link => {
            let end = |key| props.get(key).and_then(|v: &str| v.parse().ok());
            if let (Some(output), Some(input)) = (end("link.output.node"), end("link.input.node")) {
                seen.graph.borrow_mut().links.insert(id, (output, input));
                seen.changed.set(true);
            }
        }
        ObjectType::Metadata if props.get("metadata.name") == Some("default") => {
            if let Ok(metadata) = registry.bind::<Metadata, _>(global) {
                watch_defaults(seen, id, metadata);
            }
        }
        ObjectType::Port if props.get("port.direction") == Some("out") => {
            let node = props.get("node.id").and_then(|v| v.parse().ok());
            if let (Some(node), Some(channel)) = (node, props.get("audio.channel")) {
                let port = (node, channel.into());
                seen.graph.borrow_mut().ports.insert(id, port);
                seen.changed.set(true);
            }
        }
        _ => {}
    }
}

fn watch_node(seen: &Rc<Seen>, id: u32, proxy: NodeProxy) {
    let weak = Rc::downgrade(seen);
    let listener = proxy
        .add_listener_local()
        .info(move |info| {
            let Some(seen) = weak.upgrade() else { return };
            let mut graph = seen.graph.borrow_mut();
            let Some(node) = graph.nodes.get_mut(&id) else {
                return;
            };
            let props = info.props();
            let get = |key| props.and_then(|p| p.get(key));
            // A link group only shows up here, after the global.
            if get("node.link-group").is_some() && node.kinds == [SourceKind::Application] {
                graph.nodes.remove(&id);
                seen.changed.set(true);
                return;
            }
            let mut updated = node.clone();
            updated.outputs = info.n_output_ports();
            updated
                .identity
                .update(Identity::read(|key| props.and_then(|p| p.get(key))));
            if let Some(device) = get("device.id").and_then(|v| v.parse().ok()) {
                updated.device = Some(device);
            }
            if let Some(v) = get("application.name") {
                updated.app_name = Some(v.into());
            }
            if let Some(v) = get("media.name") {
                updated.media_name = Some(v.into());
            }
            if let Some(v) = get("node.description") {
                updated.description = Some(v.into());
            }
            if updated != *node {
                *node = updated;
                seen.changed.set(true);
            }
        })
        .register();
    // The listener is declared first so that it is removed before its proxy.
    seen.proxies
        .borrow_mut()
        .insert(id, Box::new((listener, proxy)));
}

/// The hardware serial and bus path live on the device, not on its nodes.
fn watch_device(seen: &Rc<Seen>, id: u32, device: Device) {
    let weak = Rc::downgrade(seen);
    let listener = device
        .add_listener_local()
        .info(move |info| {
            let (Some(seen), Some(props)) = (weak.upgrade(), info.props()) else {
                return;
            };
            let identity = Identity::read(|key| props.get(key));
            let mut graph = seen.graph.borrow_mut();
            graph.devices.entry(id).or_default().update(identity);
            seen.changed.set(true);
        })
        .register();
    seen.proxies
        .borrow_mut()
        .insert(id, Box::new((listener, device)));
}

fn watch_defaults(seen: &Rc<Seen>, id: u32, metadata: Metadata) {
    let weak = Rc::downgrade(seen);
    let listener = metadata
        .add_listener_local()
        .property(move |subject, key, _, value| {
            let Some(seen) = weak.upgrade() else { return 0 };
            // The defaults live on the core object. Other subjects are cleared
            // whenever their object disappears.
            if subject != pw::core::PW_ID_CORE {
                return 0;
            }
            let name = value
                .and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok())
                .and_then(|v| v.get("name")?.as_str().map(str::to_owned));
            let mut graph = seen.graph.borrow_mut();
            match key {
                Some("default.audio.sink") => graph.default_sink = name,
                Some("default.audio.source") => graph.default_source = name,
                None => (graph.default_sink, graph.default_source) = (None, None),
                _ => return 0,
            }
            seen.changed.set(true);
            0
        })
        .register();
    seen.proxies
        .borrow_mut()
        .insert(id, Box::new((listener, metadata)));
}

/// Facts reported by the stream's control callbacks.
#[derive(Default)]
struct StreamFacts {
    /// Negotiated `(rate, channels)`, or why it cannot be used.
    format: RefCell<Option<Result<(u32, u32), String>>>,
    /// Counts changes of `format`, so that one which is undone before
    /// [`Control::reconcile`] looks is not missed. A verification holds only for
    /// the revision it saw.
    revision: Cell<u64>,
    error: RefCell<Option<String>>,
}

impl StreamFacts {
    fn negotiated(&self, format: Option<Result<(u32, u32), String>>, shared: &StreamShared) {
        if *self.format.borrow() == format {
            return;
        }
        // Stop before anything in a different layout is read.
        shared.ready.store(false, Ordering::Release);
        self.revision.set(self.revision.get() + 1);
        *self.format.borrow_mut() = format;
    }
}

/// One capture stream. Field order is drop order: listeners before the stream.
struct Session {
    _process: StreamListener<RtWriter>,
    _control: StreamListener<Rc<StreamFacts>>,
    stream: StreamRc,
    facts: Rc<StreamFacts>,
    shared: Arc<StreamShared>,
    serial: u64,
    label: String,
    /// Channel count requested, from the source's ports.
    channels: u32,
    opened: Instant,
    /// The format revision published with `Status::Running`.
    running: Option<u64>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.ready.store(false, Ordering::Release);
        // Removes the node from the data loop before the callbacks are freed.
        let _ = self.stream.disconnect();
    }
}

fn pod_bytes(object: Object) -> Vec<u8> {
    PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(object))
        .expect("serializing into memory")
        .0
        .into_inner()
}

/// Ask for the buffer header, which carries discontinuity flags.
fn header_meta() -> Vec<u8> {
    pod_bytes(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_ParamMeta,
        id: spa::sys::SPA_PARAM_Meta,
        properties: vec![
            Property::new(
                spa::sys::SPA_PARAM_META_type,
                Value::Id(Id(spa::sys::SPA_META_Header)),
            ),
            Property::new(
                spa::sys::SPA_PARAM_META_size,
                Value::Int(mem::size_of::<spa::sys::spa_meta_header>() as i32),
            ),
        ],
    })
}

/// Only unambiguous mono and FL/FR are captured; nothing is downmixed.
fn parse_format(param: &Pod) -> Option<Result<(u32, u32), String>> {
    let (media, subtype) = format_utils::parse_format(param).ok()?;
    if media != MediaType::Audio || subtype != MediaSubtype::Raw {
        return None;
    }
    let mut info = AudioInfoRaw::new();
    info.parse(param).ok()?;
    let channels = info.channels();
    let positions = info.position();
    let positioned = !info.flags().contains(AudioInfoRawFlags::UNPOSITIONED);
    let layout = match channels {
        1 => positions[..1] == POSITIONS_MONO,
        2 => positions[..2] == POSITIONS_STEREO,
        _ => false,
    };
    Some(if info.format() != AudioFormat::F32LE {
        Err("the source did not negotiate 32-bit float audio".into())
    } else if let Err(error) = check_rate(info.rate()) {
        Err(error)
    } else if !(positioned && layout) {
        Err(unsupported(channels as usize))
    } else {
        Ok((info.rate(), channels))
    })
}

const POSITIONS_MONO: [u32; 1] = [spa::sys::SPA_AUDIO_CHANNEL_MONO];
const POSITIONS_STEREO: [u32; 2] = [
    spa::sys::SPA_AUDIO_CHANNEL_FL,
    spa::sys::SPA_AUDIO_CHANNEL_FR,
];

fn unsupported(channels: usize) -> String {
    format!("unsupported channel layout ({channels} channels); only mono and FL/FR are captured")
}

fn process(stream: &pw::stream::Stream, writer: &mut RtWriter) {
    #[cfg(test)]
    let _guard = crate::alloc_check::Guard::new();
    // Bounded, so a misbehaving server cannot hold the data thread.
    for _ in 0..4 {
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return;
        };
        let header = buffer
            .find_meta::<MetaHeader>()
            .map(MetaHeader::flags)
            .unwrap_or(MetaHeaderFlags::empty());
        let Some(data) = buffer
            .datas_mut()
            .first_mut()
            .filter(|data| !data.as_raw().chunk.is_null())
        else {
            writer.unreadable();
            continue;
        };
        let chunk = data.chunk();
        let (offset, size, stride) = (chunk.offset(), chunk.size(), chunk.stride());
        let broken = Broken {
            corrupted: chunk.flags().contains(ChunkFlags::CORRUPTED)
                || header.contains(MetaHeaderFlags::CORRUPTED),
            discontinuity: header.contains(MetaHeaderFlags::DISCONT),
        };
        match data.data() {
            Some(bytes) => writer.chunk(bytes, offset, size, stride, broken),
            None => writer.unreadable(),
        }
    }
}

fn open_stream(
    core: &CoreRc,
    node: &Node,
    kind: SourceKind,
    channels: u32,
    writer: RtWriter,
    shared: Arc<StreamShared>,
) -> Result<Session, pw::Error> {
    let serial = node.serial.to_string();
    let mut props = pw::properties::properties! {
        "media.type" => "Audio",
        "media.category" => "Capture",
        "media.role" => "Music",
        "application.name" => "Klangbild",
        "node.name" => format!("{OWN_PREFIX}.capture"),
        "node.description" => "Klangbild capture",
        "node.max-latency" => "4096/48000",
        "node.dont-fallback" => "true",
        "node.dont-reconnect" => "true",
        "node.dont-move" => "true",
        "node.follow-default-target" => "false",
        "state.restore-target" => "false",
        "stream.dont-remix" => "true",
    };
    props.insert("target.object", serial);
    if kind == SourceKind::Output {
        props.insert("stream.capture.sink", "true");
    }
    let stream = StreamRc::new(core.clone(), "klangbild capture", props)?;

    let facts = Rc::new(StreamFacts::default());
    let control = stream
        .add_local_listener_with_user_data(facts.clone())
        .state_changed(|_, facts, old, new| {
            let error = match new {
                StreamState::Error(message) => message,
                StreamState::Unconnected if old != StreamState::Unconnected => {
                    "disconnected by PipeWire".into()
                }
                _ => return,
            };
            facts.error.borrow_mut().get_or_insert(error);
        })
        .param_changed({
            let shared = shared.clone();
            move |stream, facts, id, param| {
                if id != ParamType::Format.as_raw() {
                    return;
                }
                let format = param.and_then(parse_format);
                if matches!(format, Some(Ok(_))) {
                    let meta = header_meta();
                    if let Some(meta) = Pod::from_bytes(&meta) {
                        let _ = stream.update_params(&mut [meta]);
                    }
                }
                facts.negotiated(format, &shared);
            }
        })
        .register()?;

    // A process-only listener: its state is touched by the data thread alone.
    let process = stream
        .add_local_listener_with_user_data(writer)
        .process(process)
        .register()?;

    // The source's own layout, so that nothing is remixed; the rate is left to
    // the graph.
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_channels(channels);
    let mut positions = info.position();
    match channels {
        1 => positions[..1].copy_from_slice(&POSITIONS_MONO),
        _ => positions[..2].copy_from_slice(&POSITIONS_STEREO),
    }
    info.set_position(positions);
    let format = pod_bytes(Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    });
    let format = Pod::from_bytes(&format).expect("a freshly serialized pod");
    stream.connect(
        Direction::Input,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
        &mut [format],
    )?;

    Ok(Session {
        _process: process,
        _control: control,
        stream,
        facts,
        shared,
        serial: node.serial,
        label: node.label(kind),
        channels,
        opened: Instant::now(),
        running: None,
    })
}

struct Control {
    events: Arc<Events>,
    jobs: Arc<Mailbox<Job>>,
    intent: Intent,
    session: Option<Session>,
    /// Node instance that failed; not retried until the user chooses again.
    failed: Option<u64>,
    /// Node instance whose ports are not all known yet, and since when.
    waiting: Option<(u64, Instant)>,
    /// Label already reported as lost.
    lost: Option<String>,
    /// Why capture is unavailable, while it is.
    problem: Option<String>,
    /// The last command asked for a file audit, whose statuses are the worker's.
    auditing: bool,
    sources: Vec<SourceInfo>,
    files: FileJobs,
    /// The newest live job that no file job has replaced.
    live_profile: Option<ProfileId>,
}

/// However the control thread ends, the analysis thread must end too.
impl Drop for Control {
    fn drop(&mut self) {
        self.end_session();
        self.jobs.post(|pending| pending.shutdown = true);
    }
}

impl Control {
    fn status(&self, status: Status) {
        self.events.push(Event::Status(status));
    }

    fn job(&self, job: Job) {
        self.jobs.post(|pending| pending.source = Some(job));
    }

    /// Destroys the stream and discards whatever the old session still produces,
    /// including a running audit.
    fn end_session(&mut self) {
        self.session = None;
        self.waiting = None;
        self.events.next_epoch();
        self.job(Job::Stop);
    }

    fn choose(&mut self, intent: Intent) {
        self.end_session();
        self.intent = intent;
        self.failed = None;
        self.lost = None;
        self.auditing = false;
    }

    fn report_problem(&self) {
        let why = self
            .problem
            .as_deref()
            .unwrap_or("PipeWire is not reachable");
        self.status(Status::Error(format!("capture is unavailable: {why}")));
    }

    /// Reports a problem once, until it changes or is over.
    fn unavailable(&mut self, why: String) {
        if self.problem.as_ref() != Some(&why) {
            self.problem = Some(why);
            self.report_problem();
        }
    }

    fn recovered(&mut self) {
        // With a selection, the connection attempt reports the progress.
        if self.problem.take().is_some() && self.intent == Intent::Idle && !self.auditing {
            self.status(Status::Idle);
        }
    }

    /// Acts on what has arrived; false to shut down.
    fn handle(&mut self, pending: Pending<Command>, connection: Option<&Connection>) -> bool {
        if pending.shutdown {
            return false;
        }
        if let Some(config) = pending.configure {
            self.command(Command::Configure(config), connection);
        }
        if let Some(demand) = pending.observe {
            self.command(Command::Observe(demand), connection);
        }
        if let Some(command) = pending.source {
            self.command(command, connection);
        }
        if pending.reset_meters {
            self.command(Command::ResetMeters, connection);
        }
        if let Some((id, from, projection)) = pending.profiles.start {
            let start = Command::CaptureProfile {
                id,
                from,
                projection,
            };
            self.command(start, connection);
        }
        if let Some((id, keep)) = pending.profiles.end {
            self.command(Command::EndProfile { id, keep }, connection);
        }
        true
    }

    fn command(&mut self, command: Command, connection: Option<&Connection>) {
        match command {
            Command::FollowDefaultOutput => {
                self.choose(Intent::DefaultOutput);
                if connection.is_none() {
                    self.report_problem();
                }
            }
            Command::Select(id) => self.select(&id, connection),
            Command::AuditFile { id, path } => self.audit(id, path),
            Command::Stop => {
                self.choose(Intent::Idle);
                self.status(Status::Idle);
            }
            Command::ResetMeters => self.jobs.post(|pending| pending.reset_meters = true),
            Command::Configure(config) => {
                self.jobs.post(|pending| pending.configure = Some(config));
            }
            Command::Observe(demand) => {
                self.jobs.post(|pending| pending.observe = Some(demand));
            }
            Command::CaptureProfile {
                id,
                from: ProfileSource::File(path),
                projection,
            } => {
                // There is one job at a time. The other thread only listens to its ID.
                if let Some(live) = self.live_profile.take() {
                    self.jobs.post(|pending| pending.profiles.end(live, false));
                }
                self.files.start(id, path, projection, &self.events);
            }
            Command::CaptureProfile {
                id,
                from,
                projection,
            } => {
                self.files.cancel();
                self.live_profile = Some(id);
                self.jobs
                    .post(|pending| pending.profiles.start(id, from, projection));
            }
            Command::EndProfile { id, keep } => {
                self.files.end(id, keep);
                self.jobs.post(|pending| pending.profiles.end(id, keep));
            }
        }
    }

    fn select(&mut self, id: &SourceId, connection: Option<&Connection>) {
        let Some(connection) = connection else {
            self.choose(Intent::Idle);
            return self.report_problem();
        };
        let pinned = connection.seen.graph.borrow().pin(id);
        match pinned {
            Some(intent) => self.choose(intent),
            None => {
                self.choose(Intent::Idle);
                self.status(Status::Error("that source is no longer available".into()));
            }
        }
    }

    fn audit(&mut self, id: AuditId, path: PathBuf) {
        self.choose(Intent::Idle);
        self.auditing = true;
        let epoch = self.events.epoch();
        self.job(Job::Audit { epoch, id, path });
    }

    fn fail(&mut self, serial: u64, message: String) {
        self.end_session();
        self.failed = Some(serial);
        self.status(Status::Error(message));
    }

    fn publish_sources(&mut self, sources: Vec<SourceInfo>) {
        if sources != self.sources {
            self.sources.clone_from(&sources);
            self.events.push(Event::Sources(sources));
        }
    }

    /// Makes the stream match the selection and the graph.
    fn reconcile(&mut self, connection: &Connection) {
        if !connection.synced() {
            return;
        }
        let seen = &connection.seen;
        if seen.changed.take() {
            let sources = seen.graph.borrow().sources();
            self.publish_sources(sources);
        }
        let graph = seen.graph.borrow();
        let (global, kind) = match graph.resolve(&self.intent) {
            None => return,
            Some(Resolution::Missing(label)) => {
                if self.session.is_some() || self.waiting.is_some() {
                    self.end_session();
                }
                if self.lost.as_ref() != Some(&label) {
                    self.lost = Some(label.clone());
                    self.status(Status::Lost { label });
                }
                return;
            }
            Some(Resolution::Target(global, kind)) => (global, kind),
        };
        graph.follow(&mut self.intent, global);
        let node = &graph.nodes[&global];
        // A failure only concerns that node: another target, and later a return
        // to this one, gets a fresh attempt.
        if self.failed.is_some_and(|serial| serial != node.serial) {
            self.failed = None;
        }
        if self.failed == Some(node.serial) {
            return;
        }

        if self.session.as_ref().map(|s| s.serial) != Some(node.serial) {
            let channels = match graph.layout(global) {
                None => return self.wait_for_ports(node.serial, &node.label(kind)),
                Some(Err(channels)) => {
                    let message = format!("{}: {}", node.label(kind), unsupported(channels));
                    return self.fail(node.serial, message);
                }
                Some(Ok(channels)) => channels,
            };
            let announced = self.waiting.is_some_and(|(s, _)| s == node.serial);
            self.end_session();
            self.lost = None;
            if !announced {
                self.status(Status::Connecting);
            }
            let shared = Arc::<StreamShared>::default();
            let (writer, blocks) = RtWriter::new(shared.clone());
            self.job(Job::Stream {
                epoch: self.events.epoch(),
                blocks,
                shared: shared.clone(),
            });
            match open_stream(&connection.core, node, kind, channels, writer, shared) {
                Ok(session) => self.session = Some(session),
                Err(error) => self.fail(node.serial, format!("cannot open capture: {error}")),
            }
            return;
        }

        let Some(session) = &mut self.session else {
            return;
        };
        let serial = session.serial;
        let error = session.facts.error.borrow().clone();
        if let Some(error) = error {
            let message = format!("{}: {error}", session.label);
            return self.fail(serial, message);
        }
        // The source was reconfigured: open a stream that matches it.
        if graph
            .layout(global)
            .is_some_and(|layout| layout != Ok(session.channels))
        {
            return self.end_session();
        }
        let format = session.facts.format.borrow().clone();
        match format {
            Some(Err(message)) => {
                let message = format!("{}: {message}", session.label);
                return self.fail(serial, message);
            }
            // Renegotiated, even if back to the same format: the next pass opens
            // a stream that is verified again, with a new epoch.
            _ if session
                .running
                .is_some_and(|seen| seen != session.facts.revision.get()) =>
            {
                return self.end_session();
            }
            Some(Ok((rate, channels))) => {
                match graph.linked(session.stream.node_id(), global, channels as usize) {
                    Linked::Foreign => {
                        let message =
                            format!("{}: PipeWire linked a different source", session.label);
                        return self.fail(serial, message);
                    }
                    Linked::Verified if session.running.is_none() => {
                        session.running = Some(session.facts.revision.get());
                        let label = match self.intent {
                            Intent::DefaultOutput => format!("Default output: {}", session.label),
                            _ => session.label.clone(),
                        };
                        let shared = session.shared.clone();
                        shared.rate.store(rate, Ordering::Relaxed);
                        shared.channels.store(channels, Ordering::Relaxed);
                        let source = graph.id(node, kind);
                        let epoch = self.events.epoch();
                        self.status(Status::Running {
                            label,
                            source,
                            epoch,
                            format: Format {
                                sample_rate: rate,
                                channels: if channels == 1 {
                                    Channels::Mono
                                } else {
                                    Channels::Stereo
                                },
                            },
                        });
                        shared.ready.store(true, Ordering::Release);
                    }
                    // The links went away under a running stream.
                    Linked::Pending if session.running.is_some() => return self.end_session(),
                    Linked::Verified | Linked::Pending => {}
                }
            }
            None => {}
        }
        if let Some(session) = &self.session
            && session.running.is_none()
            && session.opened.elapsed() > CONNECT_TIMEOUT
        {
            let message = format!("no verified connection to {}", session.label);
            self.fail(serial, message);
        }
    }

    /// Announces the connection attempt and gives the ports time to appear.
    fn wait_for_ports(&mut self, serial: u64, label: &str) {
        match self.waiting {
            Some((waiting, since)) if waiting == serial => {
                if since.elapsed() > CONNECT_TIMEOUT {
                    self.fail(serial, format!("{label}: no audio ports to capture"));
                }
            }
            _ => {
                self.end_session();
                self.lost = None;
                self.status(Status::Connecting);
                self.waiting = Some((serial, Instant::now()));
            }
        }
    }

    fn disconnected(&mut self) {
        self.failed = None;
        self.publish_sources(Vec::new());
        self.problem = Some("lost the connection to PipeWire".into());
        let label = match &mut self.intent {
            Intent::Idle => None,
            Intent::DefaultOutput => Some("Default output".to_owned()),
            // Serials restart with the daemon; only the identity can tell.
            Intent::Pinned { serial, label, .. } => {
                *serial = u64::MAX;
                Some(label.clone())
            }
        };
        match label {
            Some(label) => {
                // Without a selection there is no session, and a running file
                // audit must not be cancelled.
                self.end_session();
                self.lost = Some(label.clone());
                self.status(Status::Lost { label });
            }
            None => self.report_problem(),
        }
    }
}

/// Sets PipeWire up, retrying for as long as that fails, and serves commands
/// meanwhile: audits do not need it. `None` to shut down.
fn set_up(control: &mut Control, inbox: &Inbox) -> Option<(ContextRc, MainLoopRc)> {
    loop {
        let setup = MainLoopRc::new(None)
            .and_then(|mainloop| Ok((ContextRc::new(&mainloop, None)?, mainloop)));
        match setup {
            Ok(setup) => return Some(setup),
            Err(error) => control.unavailable(format!("cannot initialize PipeWire: {error}")),
        }
        let retry_at = Instant::now() + RECONNECT_DELAY;
        while let Some(wait) = retry_at.checked_duration_since(Instant::now()) {
            if !control.handle(inbox.mailbox.wait(Some(wait)), None) {
                return None;
            }
        }
    }
}

pub(crate) fn run(
    inbox: Arc<Inbox>,
    signals: pw::channel::Receiver<()>,
    events: Arc<Events>,
    jobs: Arc<Mailbox<Job>>,
) {
    pw::init();
    // Built first: dropping it stops the analysis thread on every exit.
    let mut control = Control {
        events,
        jobs,
        intent: Intent::Idle,
        session: None,
        failed: None,
        waiting: None,
        lost: None,
        problem: None,
        auditing: false,
        sources: Vec::new(),
        files: FileJobs::default(),
        live_profile: None,
    };
    let Some((context, mainloop)) = set_up(&mut control, &inbox) else {
        return;
    };
    let _signals = signals.attach(mainloop.loop_(), {
        let inbox = inbox.clone();
        move |()| inbox.signalled.store(false, Ordering::SeqCst)
    });

    let mut connection: Option<Connection> = None;
    let mut retry_at = Instant::now();
    let mut connections = 0;
    loop {
        if connection.is_none() && Instant::now() >= retry_at {
            match Connection::open(&context, connections + 1) {
                Ok(new) => {
                    connections += 1;
                    connection = Some(new);
                    control.recovered();
                }
                Err(error) => {
                    retry_at = Instant::now() + RECONNECT_DELAY;
                    control.unavailable(format!("PipeWire is not reachable: {error}"));
                }
            }
        }
        let timeout = if connection.is_none() {
            Timeout::Finite(RECONNECT_DELAY)
        } else if control.waiting.is_some()
            || control
                .session
                .as_ref()
                .is_some_and(|s| s.running.is_none())
        {
            Timeout::Finite(Duration::from_millis(100))
        } else {
            Timeout::Infinite
        };
        mainloop.loop_().iterate(timeout);

        if !control.handle(inbox.mailbox.take(), connection.as_ref()) {
            return;
        }
        if let Some(current) = &connection {
            if current.seen.lost.get() {
                control.disconnected();
                connection = None;
                retry_at = Instant::now() + RECONNECT_DELAY;
            } else {
                control.reconcile(current);
            }
        }
    }
}

#[cfg(test)]
mod live_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn negotiated(rate: u32) -> Result<(u32, u32), String> {
        let mut info = AudioInfoRaw::new();
        info.set_format(AudioFormat::F32LE);
        info.set_rate(rate);
        info.set_channels(1);
        let mut positions = info.position();
        positions[..1].copy_from_slice(&POSITIONS_MONO);
        info.set_position(positions);
        let bytes = pod_bytes(Object {
            type_: SpaTypes::ObjectParamFormat.as_raw(),
            id: ParamType::Format.as_raw(),
            properties: {
                let mut properties: Vec<Property> = info.into();
                for (key, id) in [
                    (spa::sys::SPA_FORMAT_mediaType, MediaType::Audio.as_raw()),
                    (
                        spa::sys::SPA_FORMAT_mediaSubtype,
                        MediaSubtype::Raw.as_raw(),
                    ),
                ] {
                    properties.insert(0, Property::new(key, Value::Id(Id(id))));
                }
                properties
            },
        });
        parse_format(Pod::from_bytes(&bytes).unwrap()).expect("an audio format")
    }

    #[test]
    fn a_format_that_returns_still_needs_a_new_verification() {
        let (facts, shared) = (StreamFacts::default(), StreamShared::default());
        let a = Some(Ok((48_000, 2)));
        facts.negotiated(a.clone(), &shared);
        for between in [None, Some(Ok((44_100, 2)))] {
            shared.ready.store(true, Ordering::Release);
            let verified = facts.revision.get();
            // Announcing the same format again changes nothing.
            facts.negotiated(a.clone(), &shared);
            assert!(shared.ready.load(Ordering::Acquire));
            assert_eq!(facts.revision.get(), verified);
            // Gone and back before anyone looked.
            facts.negotiated(between, &shared);
            facts.negotiated(a.clone(), &shared);
            assert!(!shared.ready.load(Ordering::Acquire));
            assert_ne!(facts.revision.get(), verified);
        }
    }

    #[test]
    fn negotiated_sample_rates_are_checked() {
        assert_eq!(negotiated(48_000), Ok((48_000, 1)));
        assert_eq!(negotiated(8_000), Ok((8_000, 1)));
        assert_eq!(negotiated(768_000), Ok((768_000, 1)));
        for rate in [400, 1_000_000] {
            let error = negotiated(rate).unwrap_err();
            assert!(error.contains("sample rate"), "{rate}: {error}");
        }
    }
}
