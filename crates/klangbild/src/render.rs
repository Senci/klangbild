//! GPU drawing of the signals, inside egui's render pass.
//!
//! All windows share one device and one [`Gpu`]. Resources are keyed by panel.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use eframe::{
    egui::{Color32, PaintCallback, PaintCallbackInfo, Rect, Theme},
    egui_wgpu::{self, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor},
};
use wgpu::util::DeviceExt as _;

use crate::{
    layout::PanelId,
    live::{HISTORY, MISSING, Peak, Ring, UNSUPPORTED, dequantize},
    settings::{Choice as _, Palette},
    theme::{LUT, lut},
};

const LIGHT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct HistoryView {
    pub size: [f32; 2],
    pub rows_per_px: f32,
    pub lag: f32,
    pub axis: [f32; 2],
    pub bin_scale: f32,
    pub bin_offset: f32,
    pub level_scale: f32,
    pub level_offset: f32,
    pub newest: u32,
    pub valid: u32,
    pub logarithmic: u32,
    pub palette: u32,
    pub _padding: [f32; 2],
    pub gap: [f32; 4],
}

impl HistoryView {
    /// What the pixel at `x`, `y` shows, counted from the top left. The same steps as in the
    /// shader.
    pub fn read(&self, ring: &Ring, x: f32, y: f32) -> Peak {
        let (x, y) = (x.floor(), y.floor());
        let (low, high) = (self.bin_at(y + 1.0), self.bin_at(y));
        let row = |age: i64| row_level(ring, age, low, high);
        let mut level = None;
        let mut missing = false;
        if self.rows_per_px < 1.0 {
            let age = self.age_at(x + 0.5);
            let base = age.floor();
            let near = if age - base < 0.5 { base } else { base + 1.0 };
            level = row(near as i64);
            missing = level.is_some_and(|level| level < 0.0);
            let far = row((2.0 * base + 1.0 - near) as i64);
            if let (Some(near_level), Some(far_level)) = (level, far)
                && near_level > 0.0
                && far_level > 0.0
            {
                level = Some(near_level + (far_level - near_level) * (age - near).abs());
            }
        } else {
            let first = self.age_at(x + 1.0).ceil() as i64;
            let end = self.age_at(x).ceil() as i64;
            for held in (first..end).filter_map(row) {
                level = Some(level.unwrap_or(held).max(held));
                missing |= held < 0.0;
            }
        }
        Peak {
            level: level.filter(|level| *level > 0.0).map(dequantize),
            missing,
            unsupported: level == Some(0.0),
        }
    }

    fn bin_at(&self, y: f32) -> f32 {
        let unit = 1.0 - y / self.size[1];
        let value = self.axis[0] + (self.axis[1] - self.axis[0]) * unit;
        let value = if self.logarithmic == 1 {
            value.exp()
        } else {
            value
        };
        value * self.bin_scale + self.bin_offset
    }

    fn age_at(&self, x: f32) -> f32 {
        (self.size[0] - x) * self.rows_per_px + self.lag - 0.5
    }
}

/// As in the shader, but `None` for a row that is not held.
fn row_level(ring: &Ring, age: i64, low: f32, high: f32) -> Option<f32> {
    let last = ring.bins() as i64 - 1;
    let stored = |bin: i64| ring.stored(age, bin.clamp(0, last) as usize);
    if high - low < 1.0 {
        let centre = (low + high) * 0.5;
        let base = centre.floor();
        let part = centre - base;
        let (a, b) = (stored(base as i64)?, stored(base as i64 + 1)?);
        return Some(match (a, b) {
            (MISSING, _) => -1.0,
            (UNSUPPORTED, _) | (_, UNSUPPORTED) => {
                let nearest = if part < 0.5 { a } else { b };
                if nearest == UNSUPPORTED {
                    0.0
                } else {
                    f32::from(nearest)
                }
            }
            (a, b) => f32::from(a) + (f32::from(b) - f32::from(a)) * part,
        });
    }
    let first = (low.ceil() as i64).clamp(0, last);
    let end = (high.ceil() as i64 - 1).clamp(first, last);
    let loudest = (first..=end).filter_map(stored).max()?;
    Some(match loudest {
        MISSING => -1.0,
        UNSUPPORTED => 0.0,
        loudest => f32::from(loudest),
    })
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TraceView {
    size: [f32; 2],
    half_width: f32,
    _padding: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PhosphorView {
    color: [f32; 4],
    hot: [f32; 4],
    fade: [f32; 4],
}

/// A line in physical pixels from the panel's top left corner.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Segment {
    pub from: [f32; 2],
    pub to: [f32; 2],
    pub color: [f32; 4],
}

/// Row of the palette texture.
pub fn palette_row(palette: Palette, theme: Theme) -> u32 {
    2 * palette as u32 + u32::from(theme == Theme::Light)
}

pub fn premultiplied(color: Color32) -> [f32; 4] {
    color.to_normalized_gamma_f32()
}

struct HistoryTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    generation: u32,
    seen: u64,
    /// Different for every texture, so that panels notice when theirs was replaced.
    id: u64,
}

struct Lines {
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    segments: wgpu::Buffer,
    count: u32,
}

struct Phosphor {
    size: [u32; 2],
    lines: Lines,
    uniform: wgpu::Buffer,
    /// Views of the two targets and the bind groups that read them.
    targets: [(wgpu::TextureView, wgpu::BindGroup); 2],
    current: usize,
}

enum PanelResources {
    History {
        uniform: wgpu::Buffer,
        bind_group: wgpu::BindGroup,
        texture: u64,
    },
    Lines(Lines),
    Phosphor(Box<Phosphor>),
}

pub struct Gpu {
    history_pipeline: wgpu::RenderPipeline,
    trace_pipeline: wgpu::RenderPipeline,
    light_pipeline: wgpu::RenderPipeline,
    decay_pipeline: wgpu::RenderPipeline,
    present_pipeline: wgpu::RenderPipeline,
    history_layout: wgpu::BindGroupLayout,
    trace_layout: wgpu::BindGroupLayout,
    phosphor_layout: wgpu::BindGroupLayout,
    palettes: wgpu::TextureView,
    /// For the signal on screen, and for panels that go on while that is frozen.
    stft: [Option<HistoryTexture>; 2],
    mel: [Option<HistoryTexture>; 2],
    panels: HashMap<PanelId, PanelResources>,
}

impl Gpu {
    /// Creates the pipelines and hands them to egui's renderer, which all windows share.
    pub fn install(state: &RenderState) {
        let gpu = Self::new(&state.device, &state.queue, state.target_format);
        state.renderer.write().callback_resources.insert(gpu);
    }

    /// Frees what closed panels used, and what is only needed while the picture is frozen.
    pub fn retain(state: &RenderState, panels: &HashSet<PanelId>, frozen: bool) {
        let mut renderer = state.renderer.write();
        if let Some(gpu) = renderer.callback_resources.get_mut::<Self>() {
            gpu.panels.retain(|id, _| panels.contains(id));
            if !frozen {
                gpu.stft[1] = None;
                gpu.mel[1] = None;
            }
        }
    }

    fn new(device: &wgpu::Device, queue: &wgpu::Queue, target: wgpu::TextureFormat) -> Self {
        let module = |source| device.create_shader_module(source);
        let history = module(wgpu::include_wgsl!("shaders/history.wgsl"));
        let trace = module(wgpu::include_wgsl!("shaders/trace.wgsl"));
        let phosphor = module(wgpu::include_wgsl!("shaders/phosphor.wgsl"));

        let uint = Some(wgpu::TextureSampleType::Uint);
        let float = Some(wgpu::TextureSampleType::Float { filterable: false });
        let history_layout = bindings(device, &[None, uint, float]);
        let trace_layout = bindings(device, &[None]);
        let phosphor_layout = bindings(device, &[None, float]);

        let over = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let add = wgpu::BlendState {
            color: add,
            alpha: add,
        };
        let segment = [Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<Segment>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4],
        })];
        let pipeline = |label, layout, module, vertex, fragment, buffers: &[_], format, blend| {
            let strip = !buffers.is_empty();
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vertex),
                    buffers,
                    compilation_options: Default::default(),
                },
                primitive: wgpu::PrimitiveState {
                    topology: if strip {
                        wgpu::PrimitiveTopology::TriangleStrip
                    } else {
                        wgpu::PrimitiveTopology::TriangleList
                    },
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fragment),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };

        let rows: Vec<[u8; 4]> = Palette::ALL
            .iter()
            .flat_map(|palette| [(*palette, Theme::Dark), (*palette, Theme::Light)])
            .flat_map(|(palette, theme)| lut(palette, theme))
            .map(|color| color.to_array())
            .collect();
        let palettes = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("palettes"),
                size: extent(LUT as u32, 2 * Palette::ALL.len() as u32),
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                ..texture_defaults()
            },
            wgpu::wgt::TextureDataOrder::LayerMajor,
            cast_slice(&rows),
        );

        Self {
            history_pipeline: pipeline(
                "history",
                &history_layout,
                &history,
                "vertex",
                "fragment",
                &[],
                target,
                Some(over),
            ),
            trace_pipeline: pipeline(
                "trace",
                &trace_layout,
                &trace,
                "vertex",
                "fragment",
                &segment,
                target,
                Some(over),
            ),
            light_pipeline: pipeline(
                "light",
                &trace_layout,
                &trace,
                "vertex",
                "fragment",
                &segment,
                LIGHT_FORMAT,
                Some(add),
            ),
            decay_pipeline: pipeline(
                "decay",
                &phosphor_layout,
                &phosphor,
                "vertex",
                "decay",
                &[],
                LIGHT_FORMAT,
                None,
            ),
            present_pipeline: pipeline(
                "present",
                &phosphor_layout,
                &phosphor,
                "screen",
                "present",
                &[],
                target,
                Some(over),
            ),
            history_layout,
            trace_layout,
            phosphor_layout,
            palettes: palettes.create_view(&Default::default()),
            stft: [None, None],
            mel: [None, None],
            panels: HashMap::new(),
        }
    }
}

fn extent(width: u32, height: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

fn texture_defaults() -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: None,
        size: extent(1, 1),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R16Uint,
        usage: wgpu::TextureUsages::empty(),
        view_formats: &[],
    }
}

fn uniform<T: Pod>(device: &wgpu::Device, value: &T) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytes_of(value),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    })
}

/// Fragment-visible bindings: `None` is a uniform buffer, otherwise a texture.
fn bindings(
    device: &wgpu::Device,
    kinds: &[Option<wgpu::TextureSampleType>],
) -> wgpu::BindGroupLayout {
    let entries: Vec<_> = (0..)
        .zip(kinds)
        .map(|(binding, kind)| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: match *kind {
                None => wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                Some(sample_type) => wgpu::BindingType::Texture {
                    sample_type,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
            },
            count: None,
        })
        .collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &entries,
    })
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    resources: &[wgpu::BindingResource<'_>],
) -> wgpu::BindGroup {
    let entries: Vec<_> = (0..)
        .zip(resources)
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding,
            resource: resource.clone(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &entries,
    })
}

impl HistoryTexture {
    /// Uploads the rows this texture has not seen yet.
    fn sync(slot: &mut Option<Self>, ring: &Ring, device: &wgpu::Device, queue: &wgpu::Queue) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let current = slot
            .as_ref()
            .is_some_and(|history| history.generation == ring.generation);
        if !current {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("history"),
                size: extent(ring.bins() as u32, HISTORY as u32),
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                ..texture_defaults()
            });
            *slot = Some(Self {
                view: texture.create_view(&Default::default()),
                texture,
                generation: ring.generation,
                seen: 0,
                id: NEXT.fetch_add(1, Ordering::Relaxed),
            });
        }
        let history = slot.as_mut().expect("just created");
        for range in ring.unseen(history.seen) {
            if range.is_empty() {
                continue;
            }
            let mut origin = history.texture.as_image_copy();
            origin.origin.y = range.start as u32;
            queue.write_texture(
                origin,
                cast_slice(ring.rows(&range)),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(2 * ring.bins() as u32),
                    rows_per_image: None,
                },
                extent(ring.bins() as u32, range.len() as u32),
            );
        }
        history.seen = ring.total();
    }
}

impl Lines {
    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Self {
        let uniform = uniform(device, &TraceView::zeroed());
        Self {
            bind_group: bind(device, layout, &[uniform.as_entire_binding()]),
            uniform,
            segments: Self::buffer(device, 1024),
            count: 0,
        }
    }

    fn buffer(device: &wgpu::Device, segments: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("segments"),
            size: (segments * size_of::<Segment>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: [f32; 2],
        width: f32,
        segments: &[Segment],
    ) {
        let bytes: &[u8] = cast_slice(segments);
        if self.segments.size() < bytes.len() as u64 {
            self.segments = Self::buffer(device, segments.len().next_power_of_two());
        }
        queue.write_buffer(&self.segments, 0, bytes);
        self.count = segments.len() as u32;
        let view = TraceView {
            size,
            half_width: width / 2.0,
            _padding: 0.0,
        };
        queue.write_buffer(&self.uniform, 0, bytes_of(&view));
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline) {
        if self.count > 0 {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, self.segments.slice(..));
            pass.draw(0..4, 0..self.count);
        }
    }
}

impl Phosphor {
    fn new(gpu: &Gpu, device: &wgpu::Device, size: [u32; 2]) -> Self {
        let uniform = uniform(device, &PhosphorView::zeroed());
        let target = || {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("phosphor"),
                size: extent(size[0], size[1]),
                format: LIGHT_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                ..texture_defaults()
            });
            let view = texture.create_view(&Default::default());
            let resources = [
                uniform.as_entire_binding(),
                wgpu::BindingResource::TextureView(&view),
            ];
            let bind_group = bind(device, &gpu.phosphor_layout, &resources);
            (view, bind_group)
        };
        Self {
            size,
            lines: Lines::new(device, &gpu.trace_layout),
            targets: [target(), target()],
            uniform,
            current: 0,
        }
    }
}

pub enum Source {
    Stft,
    Mel,
}

struct HistoryPaint {
    panel: PanelId,
    source: Source,
    /// Whether it shows the running signal while others are frozen.
    beside: bool,
    ring: Arc<Mutex<Ring>>,
    view: HistoryView,
}

pub fn history(
    rect: Rect,
    panel: PanelId,
    source: Source,
    beside: bool,
    ring: &Arc<Mutex<Ring>>,
    view: HistoryView,
) -> PaintCallback {
    let ring = Arc::clone(ring);
    egui_wgpu::Callback::new_paint_callback(
        rect,
        HistoryPaint {
            panel,
            source,
            beside,
            ring,
            view,
        },
    )
}

impl CallbackTrait for HistoryPaint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _: &ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let gpu: &mut Gpu = resources.get_mut().expect("installed at start");
        let slot = match self.source {
            Source::Stft => &mut gpu.stft,
            Source::Mel => &mut gpu.mel,
        };
        let slot = &mut slot[usize::from(self.beside)];
        {
            let ring = self.ring.lock().expect("never poisoned");
            HistoryTexture::sync(slot, &ring, device, queue);
        }
        let texture = slot.as_ref().expect("just synced");
        let current = match gpu.panels.get(&self.panel) {
            Some(PanelResources::History { texture: id, .. }) => *id == texture.id,
            _ => false,
        };
        if !current {
            let uniform = uniform(device, &self.view);
            let bind_group = bind(
                device,
                &gpu.history_layout,
                &[
                    uniform.as_entire_binding(),
                    wgpu::BindingResource::TextureView(&texture.view),
                    wgpu::BindingResource::TextureView(&gpu.palettes),
                ],
            );
            let resources = PanelResources::History {
                uniform,
                bind_group,
                texture: texture.id,
            };
            gpu.panels.insert(self.panel, resources);
        }
        if let Some(PanelResources::History { uniform, .. }) = gpu.panels.get(&self.panel) {
            queue.write_buffer(uniform, 0, bytes_of(&self.view));
        }
        Vec::new()
    }

    fn paint(
        &self,
        _: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let gpu: &Gpu = resources.get().expect("installed at start");
        if let Some(PanelResources::History { bind_group, .. }) = gpu.panels.get(&self.panel) {
            pass.set_pipeline(&gpu.history_pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

struct TracePaint {
    panel: PanelId,
    size: [f32; 2],
    width: f32,
    segments: Vec<Segment>,
}

/// Draws lines straight into the window. `width` and segments are in physical pixels.
pub fn trace(
    rect: Rect,
    panel: PanelId,
    size: [f32; 2],
    width: f32,
    segments: Vec<Segment>,
) -> PaintCallback {
    egui_wgpu::Callback::new_paint_callback(
        rect,
        TracePaint {
            panel,
            size,
            width,
            segments,
        },
    )
}

impl CallbackTrait for TracePaint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _: &ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let gpu: &mut Gpu = resources.get_mut().expect("installed at start");
        if !matches!(gpu.panels.get(&self.panel), Some(PanelResources::Lines(_))) {
            let lines = Lines::new(device, &gpu.trace_layout);
            gpu.panels.insert(self.panel, PanelResources::Lines(lines));
        }
        if let Some(PanelResources::Lines(lines)) = gpu.panels.get_mut(&self.panel) {
            lines.update(device, queue, self.size, self.width, &self.segments);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let gpu: &Gpu = resources.get().expect("installed at start");
        if let Some(PanelResources::Lines(lines)) = gpu.panels.get(&self.panel) {
            lines.draw(pass, &gpu.trace_pipeline);
        }
    }
}

pub struct PhosphorPaint {
    pub panel: PanelId,
    /// Physical pixels.
    pub size: [u32; 2],
    pub width: f32,
    /// New light only; earlier light stays in the target. Not premultiplied: x is the amount.
    pub segments: Vec<Segment>,
    /// Share of the earlier light that remains; 1 when nothing moves.
    pub fade: f32,
    pub color: Color32,
    pub hot: Color32,
}

impl PhosphorPaint {
    pub fn callback(self, rect: Rect) -> PaintCallback {
        egui_wgpu::Callback::new_paint_callback(rect, self)
    }
}

impl CallbackTrait for PhosphorPaint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _: &ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let gpu: &mut Gpu = resources.get_mut().expect("installed at start");
        let current = matches!(
            gpu.panels.get(&self.panel),
            Some(PanelResources::Phosphor(phosphor)) if phosphor.size == self.size
        );
        if !current {
            let phosphor = Phosphor::new(gpu, device, self.size);
            gpu.panels
                .insert(self.panel, PanelResources::Phosphor(Box::new(phosphor)));
        }
        let Some(PanelResources::Phosphor(phosphor)) = gpu.panels.get_mut(&self.panel) else {
            return Vec::new();
        };
        let view = PhosphorView {
            color: premultiplied(self.color),
            hot: premultiplied(self.hot),
            fade: [self.fade; 4],
        };
        queue.write_buffer(&phosphor.uniform, 0, bytes_of(&view));
        if self.fade == 1.0 && self.segments.is_empty() {
            return Vec::new();
        }

        let size = self.size.map(|side| side as f32);
        let lines = &mut phosphor.lines;
        lines.update(device, queue, size, self.width, &self.segments);
        let next = 1 - phosphor.current;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("phosphor"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &phosphor.targets[next].0,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&gpu.decay_pipeline);
        pass.set_bind_group(0, &phosphor.targets[phosphor.current].1, &[]);
        pass.draw(0..3, 0..1);
        lines.draw(&mut pass, &gpu.light_pipeline);
        drop(pass);
        phosphor.current = next;
        Vec::new()
    }

    fn paint(
        &self,
        _: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let gpu: &Gpu = resources.get().expect("installed at start");
        if let Some(PanelResources::Phosphor(phosphor)) = gpu.panels.get(&self.panel) {
            pass.set_pipeline(&gpu.present_pipeline);
            pass.set_bind_group(0, &phosphor.targets[phosphor.current].1, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    use super::*;

    const WIDTH: usize = 16;
    const HEIGHT: usize = 8;
    const BINS: usize = 60;

    /// Draws a ring with the real shader and returns the brightness of every pixel, row by row.
    /// `None` without a Vulkan device.
    struct Screen {
        device: wgpu::Device,
        queue: wgpu::Queue,
        resources: CallbackResources,
    }

    impl Screen {
        fn new() -> Option<Self> {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN,
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let adapter = instance.request_adapter(&Default::default());
            let adapter = futures_lite::future::block_on(adapter).ok()?;
            let device = adapter.request_device(&Default::default());
            let (device, queue) = futures_lite::future::block_on(device).ok()?;
            let mut resources = CallbackResources::default();
            let format = wgpu::TextureFormat::Rgba8Unorm;
            resources.insert(Gpu::new(&device, &queue, format));
            Some(Self {
                device,
                queue,
                resources,
            })
        }

        fn draw(&mut self, ring: &Arc<Mutex<Ring>>, view: HistoryView) -> Vec<u32> {
            // Each ring is a new one.
            self.resources.get_mut::<Gpu>().unwrap().stft = [None, None];
            self.resources.get_mut::<Gpu>().unwrap().panels.clear();
            self.draw_again(ring, view, false)
        }

        /// With what earlier pictures left on the GPU.
        fn draw_again(
            &mut self,
            ring: &Arc<Mutex<Ring>>,
            view: HistoryView,
            beside: bool,
        ) -> Vec<u32> {
            let size = [WIDTH as u32, HEIGHT as u32];
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                size: extent(size[0], size[1]),
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                ..texture_defaults()
            });
            let target = texture.create_view(&Default::default());
            let paint = HistoryPaint {
                panel: 1,
                source: Source::Stft,
                beside,
                ring: Arc::clone(ring),
                view,
            };
            let screen = ScreenDescriptor {
                size_in_pixels: size,
                pixels_per_point: 1.0,
            };
            let mut encoder = self.device.create_command_encoder(&Default::default());
            let resources = &mut self.resources;
            paint.prepare(&self.device, &self.queue, &screen, &mut encoder, resources);
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Default::default(),
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            let area = Rect::from_min_size(Default::default(), [16.0, 8.0].into());
            let info = PaintCallbackInfo {
                viewport: area,
                clip_rect: area,
                pixels_per_point: 1.0,
                screen_size_px: size,
            };
            paint.paint(info, &mut pass, resources);
            drop(pass);
            // Rows of a copy are aligned to 256 bytes.
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 256 * HEIGHT as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: None,
                    },
                },
                extent(size[0], size[1]),
            );
            self.queue.submit([encoder.finish()]);
            buffer.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            let bytes = buffer.get_mapped_range(..).unwrap();
            let line = |y: usize| &bytes[256 * y..][..4 * WIDTH];
            let pixels = (0..HEIGHT).flat_map(|y| line(y).as_chunks::<4>().0);
            pixels
                .map(|pixel| pixel[..3].iter().map(|part| u32::from(*part)).sum())
                .collect()
        }
    }

    fn view(rows: usize, rows_per_px: f32) -> HistoryView {
        let (low, high) = crate::live::STORED_DB;
        let range = 100.0;
        HistoryView {
            size: [WIDTH as f32, HEIGHT as f32],
            rows_per_px,
            lag: 0.0,
            axis: [0.0, BINS as f32],
            bin_scale: 1.0,
            bin_offset: 0.0,
            level_scale: (high - low) / 65_535.0 / range,
            level_offset: (low + 100.0) / range,
            newest: rows as u32 - 1,
            valid: rows as u32,
            logarithmic: 0,
            palette: palette_row(Palette::ALL[0], Theme::Dark),
            _padding: [0.0; 2],
            gap: [0.3, 0.3, 0.3, 0.35],
        }
    }

    /// A quiet ring with one loud value, or with one missing row.
    fn ring(rows: usize, special: usize, loud_bin: Option<usize>) -> Arc<Mutex<Ring>> {
        let mut ring = Ring::new(BINS, 1);
        for row in 0..rows {
            let mut levels = [-80.0; BINS];
            match loud_bin {
                Some(bin) if row == special => levels[bin] = -5.0,
                None if row == special => {
                    ring.push_gap(1);
                    continue;
                }
                _ => {}
            }
            ring.push(&levels);
        }
        Arc::new(Mutex::new(ring))
    }

    #[test]
    fn a_compressed_picture_keeps_every_peak_and_every_gap() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let per_px = 12;
        let rows = WIDTH * per_px;
        let view = view(rows, per_px as f32);
        let quiet = screen.draw(&ring(rows, usize::MAX, None), view)[0];
        for phase in 0..2 * per_px {
            let row = rows / 2 + phase;
            // A peak at every place within a pixel, in time and in frequency.
            let bin = 21 + phase % 16;
            let peak = ring(rows, row, Some(bin));
            let pixels = screen.draw(&peak, view);
            let changed: Vec<_> = (0..pixels.len())
                .filter(|at| pixels[*at] != quiet)
                .collect();
            assert_eq!(changed.len(), 1, "row {row}, bin {bin}: {changed:?}");
            let (x, y) = (changed[0] % WIDTH, changed[0] / WIDTH);
            // The pointer reads the same pixel.
            let read = |ring: &Arc<Mutex<Ring>>| {
                let ring = ring.lock().unwrap();
                view.read(&ring, x as f32 + 0.5, y as f32 + 0.5)
            };
            let reading = read(&peak);
            assert_eq!(reading.level.map(f32::round), Some(-5.0));
            assert!(!reading.missing);

            // One missing row marks its whole column, and only that.
            let gap = ring(rows, row, None);
            let pixels = screen.draw(&gap, view);
            for (at, pixel) in pixels.iter().enumerate() {
                assert_eq!(*pixel != quiet, at % WIDTH == x, "row {row}, pixel {at}");
            }
            assert!(read(&gap).missing);
        }
    }

    /// The brightness of flat pictures with these levels.
    fn brightness(screen: &mut Screen, levels: &[f32]) -> Vec<u32> {
        let mut found = Vec::new();
        for levels in levels.chunks(WIDTH) {
            let mut ring = Ring::new(BINS, 1);
            for column in 0..WIDTH {
                ring.push(&[levels.get(column).copied().unwrap_or(-80.0); BINS]);
            }
            let pixels = screen.draw(&Arc::new(Mutex::new(ring)), view(WIDTH, 1.0));
            found.extend(&pixels[..levels.len()]);
        }
        found
    }

    #[test]
    fn the_pointer_reads_what_is_drawn_at_every_magnification() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        // Loud and quiet neighbours, a missing row and some bins without data.
        let mut ring = Ring::new(BINS, 1);
        let supported: Vec<bool> = (0..BINS).map(|bin| !(20..23).contains(&bin)).collect();
        for row in 0..200usize {
            let level = |bin: usize| -90.0 + ((row * 37 + bin * 53) % 83) as f32;
            let levels: Vec<f32> = (0..BINS).map(level).collect();
            if row % 23 == 7 {
                ring.push_gap(1);
            } else {
                ring.push_supported(&levels, &supported);
            }
        }
        let ring = Arc::new(Mutex::new(ring));
        let (mut levels, mut drawn) = (Vec::new(), Vec::new());
        for rows_per_px in [0.23, 0.9, 1.0, 1.7, 12.0] {
            for (low, high) in [(0.0, 60.0), (2.0, 6.1), (10.3, 19.2), (18.0, 25.0)] {
                let view = HistoryView {
                    axis: [low, high],
                    lag: 0.37,
                    ..view(200, rows_per_px)
                };
                let pixels = screen.draw(&ring, view);
                let ring = ring.lock().unwrap();
                for (at, pixel) in pixels.into_iter().enumerate() {
                    let (x, y) = (at % WIDTH, at / WIDTH);
                    let reading = view.read(&ring, x as f32 + 0.5, y as f32 + 0.5);
                    let clean = reading.level.filter(|_| !reading.missing);
                    if let Some(level) = clean {
                        levels.push(level);
                        drawn.push((pixel, rows_per_px, low, x, y));
                    }
                }
            }
        }
        assert!(levels.len() > 1000, "{}", levels.len());
        let expected = brightness(&mut screen, &levels);
        for ((drawn, expected), level) in drawn.iter().zip(expected).zip(levels) {
            let error = drawn.0.abs_diff(expected);
            assert!(error <= 4, "{level} dB is {expected}, but drawn {drawn:?}");
        }
    }

    #[test]
    fn a_frozen_picture_and_a_running_one_do_not_mix() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let level = |row: usize| [-(((row * 7) % 80) as f32); BINS];
        let mut ring = Ring::new(BINS, 1);
        (0..HISTORY + 50).for_each(|row| ring.push(&level(row)));
        let picture = |ring: &Ring| HistoryView {
            newest: ((ring.total() - 1) % HISTORY as u64) as u32,
            valid: HISTORY as u32,
            ..view(1, 1.0)
        };
        let held = (Arc::new(Mutex::new(ring.clone())), picture(&ring));
        let before = screen.draw(&held.0, held.1);
        // The running signal overwrites every row, also those of the held picture.
        (0..HISTORY + 3).for_each(|row| ring.push(&level(row * 3 + 1)));
        let running = (Arc::new(Mutex::new(ring.clone())), picture(&ring));
        let beside = screen.draw_again(&running.0, running.1, true);
        assert_ne!(beside, before);
        // The same panel is linked again, then the picture resumes.
        assert_eq!(screen.draw_again(&held.0, held.1, false), before);
        assert_eq!(screen.draw_again(&running.0, running.1, false), beside);
        assert_eq!(screen.draw(&running.0, running.1), beside);
    }

    #[test]
    fn a_band_without_data_is_neither_silent_nor_missing() {
        let mut ring = Ring::new(BINS, 1);
        let supported: Vec<bool> = (0..BINS).map(|bin| bin >= 30).collect();
        for _ in 0..WIDTH {
            ring.push_supported(&[f32::NEG_INFINITY; BINS], &supported);
        }
        for (low, high) in [(0.0, 60.0), (28.0, 32.0)] {
            let view = HistoryView {
                axis: [low, high],
                ..view(WIDTH, 1.0)
            };
            let above = view.read(&ring, 3.5, 0.5).text("dB in band");
            let below = view.read(&ring, 3.5, 7.5).text("dB in band");
            assert_eq!(above, "\u{2264} \u{2212}110 dB in band");
            assert_eq!(below, "no data at this FFT size");
        }
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let pixels = screen.draw(&Arc::new(Mutex::new(ring)), view(WIDTH, 1.0));
        let (above, below) = pixels.split_at(WIDTH * 4);
        assert!(
            above.iter().all(|pixel| *pixel == above[0]),
            "silence is flat"
        );
        assert!(below.contains(&0), "the background shows");
        assert!(below.iter().any(|pixel| *pixel > 0), "with lines on it");
    }

    #[test]
    fn silence_is_read_as_a_bound_instead_of_a_number() {
        let mut ring = Ring::new(3, 1);
        ring.push(&[f32::NEG_INFINITY, -140.0, -42.04]);
        // Every pixel shows only this bin, and one or two rows.
        let read = |ring: &Ring, bin: f32, rows_per_px: f32, x: f32| {
            let view = HistoryView {
                axis: [bin, bin],
                ..view(1, rows_per_px)
            };
            view.read(ring, x, 4.5).text("dBFS")
        };
        assert_eq!(read(&ring, 0.0, 1.0, 15.5), "\u{2264} \u{2212}110 dBFS");
        assert_eq!(read(&ring, 1.0, 1.0, 15.5), read(&ring, 0.0, 1.0, 15.5));
        assert_eq!(read(&ring, 2.0, 1.0, 15.5), "\u{2212}42.0 dBFS");
        assert_eq!(read(&ring, 0.0, 1.0, 9.5), "no data");
        ring.push_gap(1);
        assert_eq!(read(&ring, 2.0, 1.0, 15.5), "missing");
        assert_eq!(
            read(&ring, 2.0, 2.0, 15.5),
            "\u{2212}42.0 dBFS, partly missing"
        );
    }

    #[test]
    fn shaders_are_valid() {
        for (name, source) in [
            ("history", include_str!("shaders/history.wgsl")),
            ("trace", include_str!("shaders/trace.wgsl")),
            ("phosphor", include_str!("shaders/phosphor.wgsl")),
        ] {
            let module = naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|error| panic!("{name}: {}", error.emit_to_string(source)));
            let mut validator = Validator::new(ValidationFlags::all(), Capabilities::empty());
            if let Err(error) = validator.validate(&module) {
                panic!("{name}: {}", error.emit_to_string(source));
            }
        }
    }
}
