//! GPU drawing of the signals, inside egui's render pass.
//!
//! All windows share one device and one [`Gpu`]. Resources are keyed by panel.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, Weak},
};

use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use eframe::{
    egui::{Color32, PaintCallback, PaintCallbackInfo, Rect, Theme},
    egui_wgpu::{self, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor},
};
use wgpu::util::DeviceExt as _;

use crate::{
    layout::PanelId,
    live::{HISTORY, Peak, Ring, UNSUPPORTED, dequantize},
    settings::{Choice as _, Palette},
    theme::{LUT, lut},
    time::Column,
};

const LIGHT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct HistoryView {
    pub size: [f32; 2],
    pub axis: [f32; 2],
    pub bin_scale: f32,
    pub bin_offset: f32,
    pub level_scale: f32,
    pub level_offset: f32,
    pub logarithmic: u32,
    pub palette: u32,
    pub _padding: [f32; 2],
    pub gap: [f32; 4],
}

impl HistoryView {
    /// What a pixel shows, counted from the top left. The same steps as in the shader.
    pub fn read(&self, ring: &Ring, columns: &[Column], [x, y]: [usize; 2]) -> Peak {
        let y = y as f32;
        let (low, high) = (self.bin_at(y + 1.0), self.bin_at(y));
        let column = columns.get(x).copied();
        let column = column.unwrap_or_default();
        let row = |after: u32| row_level(ring, (column.first + after) % SLOTS, low, high);
        let mut level = (0..column.count).map(row).reduce(f32::max);
        if column.toward != 0.0
            && let Some(near) = level.filter(|level| *level > 0.0)
        {
            let far = row(if column.toward > 0.0 { 1 } else { SLOTS - 1 });
            if far > 0.0 {
                level = Some(near + (far - near) * column.toward.abs());
            }
        }
        Peak {
            level: level.filter(|level| *level > 0.0).map(dequantize),
            gap: column.gap(),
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
}

const SLOTS: u32 = HISTORY as u32;

/// As in the shader: 0 if there is no data for these bins.
fn row_level(ring: &Ring, slot: u32, low: f32, high: f32) -> f32 {
    let last = ring.bins() as i64 - 1;
    let stored = |bin: i64| ring.stored(slot, bin.clamp(0, last) as usize);
    let level = |stored: u16| {
        if stored <= UNSUPPORTED {
            0.0
        } else {
            f32::from(stored)
        }
    };
    if high - low < 1.0 {
        let centre = (low + high) * 0.5;
        let part = centre - centre.floor();
        let base = centre.floor() as i64;
        let (a, b) = (level(stored(base)), level(stored(base + 1)));
        return if a == 0.0 || b == 0.0 {
            if part < 0.5 { a } else { b }
        } else {
            a + (b - a) * part
        };
    }
    let first = (low.ceil() as i64).clamp(0, last);
    let end = (high.ceil() as i64 - 1).clamp(first, last);
    let loudest = (first..=end).map(stored).max();
    loudest.map_or(0.0, level)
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

/// The rows of one ring on the GPU. A frozen picture has a ring of its own, so there are at most two
/// of them for each kind of history.
struct HistoryTexture {
    ring: Weak<Mutex<Ring>>,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// Rows uploaded so far.
    seen: u64,
    /// Some rows before this one were overwritten in the ring before they could be uploaded.
    complete_from: u64,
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
        columns: wgpu::Texture,
        bind_group: wgpu::BindGroup,
        /// Which of the textures it is bound to.
        ring: Weak<Mutex<Ring>>,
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
    histories: Vec<HistoryTexture>,
    panels: HashMap<PanelId, PanelResources>,
}

impl Gpu {
    /// Creates the pipelines and hands them to egui's renderer, which all windows share.
    pub fn install(state: &RenderState) {
        let gpu = Self::new(&state.device, &state.queue, state.target_format);
        state.renderer.write().callback_resources.insert(gpu);
    }

    /// Frees what closed panels used, and histories that are gone.
    pub fn retain(state: &RenderState, panels: &HashSet<PanelId>) {
        let mut renderer = state.renderer.write();
        if let Some(gpu) = renderer.callback_resources.get_mut::<Self>() {
            gpu.panels.retain(|id, _| panels.contains(id));
            gpu.forget();
        }
    }

    /// Frees the histories that no signal has any longer. The panels bound to them can be hidden
    /// and would keep them alive.
    fn forget(&mut self) {
        let is_held = |ring: &Weak<_>| ring.strong_count() > 0;
        self.histories.retain(|history| is_held(&history.ring));
        self.panels.retain(|_, panel| match panel {
            PanelResources::History { ring, .. } => is_held(ring),
            _ => true,
        });
    }

    fn new(device: &wgpu::Device, queue: &wgpu::Queue, target: wgpu::TextureFormat) -> Self {
        let module = |source| device.create_shader_module(source);
        let history = module(wgpu::include_wgsl!("shaders/history.wgsl"));
        let trace = module(wgpu::include_wgsl!("shaders/trace.wgsl"));
        let phosphor = module(wgpu::include_wgsl!("shaders/phosphor.wgsl"));

        let uint = Some(wgpu::TextureSampleType::Uint);
        let float = Some(wgpu::TextureSampleType::Float { filterable: false });
        let history_layout = bindings(device, &[None, uint, float, uint]);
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
            histories: Vec::new(),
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
    fn new(ring: &Arc<Mutex<Ring>>, bins: usize, device: &wgpu::Device) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("history"),
            size: extent(bins as u32, SLOTS),
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            ..texture_defaults()
        });
        Self {
            ring: Arc::downgrade(ring),
            view: texture.create_view(&Default::default()),
            texture,
            seen: 0,
            complete_from: 0,
        }
    }

    /// Uploads the rows up to `until` that this texture has not seen yet.
    fn sync(&mut self, ring: &Ring, until: u64, queue: &wgpu::Queue) {
        let oldest = ring.total().saturating_sub(HISTORY as u64);
        if self.seen < oldest.min(until) {
            self.complete_from = oldest;
        }
        for range in ring.unseen(self.seen, until) {
            if range.is_empty() {
                continue;
            }
            let mut origin = self.texture.as_image_copy();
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
        self.seen = self.seen.max(until);
    }

    /// The columns of a picture made when the ring had `total` rows. Those whose rows are no longer
    /// there are marked, because other rows have their place now. A window has to wait for the GPU
    /// very long for that, and its next picture is complete again.
    fn check(&self, columns: &[Column], total: u64) -> Vec<Column> {
        let slots = u64::from(SLOTS);
        let last = total.saturating_sub(1);
        let is_kept = |column: &Column| {
            let back = (last % slots + slots - u64::from(column.first)) % slots;
            let first = last.saturating_sub(back + u64::from(column.toward < 0.0));
            first >= self.complete_from && first + slots >= self.seen
        };
        let check = |column: &Column| {
            if column.count == 0 || is_kept(column) {
                *column
            } else {
                Column::forgotten()
            }
        };
        columns.iter().map(check).collect()
    }
}

/// What a picture shows in each of its columns, for the shader.
fn columns_texture(device: &wgpu::Device, width: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("columns"),
        size: extent(width, 1),
        format: wgpu::TextureFormat::Rgba32Uint,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        ..texture_defaults()
    })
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

/// A picture of the history as it was when the panel was drawn. Rows that arrive before the GPU gets
/// it do not change it.
pub struct HistoryPaint {
    pub panel: PanelId,
    pub ring: Arc<Mutex<Ring>>,
    /// Rows in the ring at that time.
    pub total: u64,
    pub columns: Vec<Column>,
    pub view: HistoryView,
}

impl HistoryPaint {
    pub fn callback(self, rect: Rect) -> PaintCallback {
        egui_wgpu::Callback::new_paint_callback(rect, self)
    }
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
        gpu.forget();
        let own = Arc::downgrade(&self.ring);
        let known = |history: &HistoryTexture| history.ring.ptr_eq(&own);
        let at = gpu.histories.iter().position(known);
        let ring = self.ring.lock().expect("never poisoned");
        let at = at.unwrap_or_else(|| {
            let history = HistoryTexture::new(&self.ring, ring.bins(), device);
            gpu.histories.push(history);
            gpu.histories.len() - 1
        });
        let history = &mut gpu.histories[at];
        history.sync(&ring, self.total, queue);
        drop(ring);
        let checked = history.check(&self.columns, self.total);

        let width = self.columns.len().max(1) as u32;
        let current = matches!(
            gpu.panels.get(&self.panel),
            Some(PanelResources::History { ring, columns, .. })
                if ring.ptr_eq(&own) && columns.width() == width
        );
        if !current {
            let uniform = uniform(device, &self.view);
            let columns = columns_texture(device, width);
            let bind_group = bind(
                device,
                &gpu.history_layout,
                &[
                    uniform.as_entire_binding(),
                    wgpu::BindingResource::TextureView(&history.view),
                    wgpu::BindingResource::TextureView(&gpu.palettes),
                    wgpu::BindingResource::TextureView(&columns.create_view(&Default::default())),
                ],
            );
            let resources = PanelResources::History {
                uniform,
                columns,
                bind_group,
                ring: own,
            };
            gpu.panels.insert(self.panel, resources);
        }
        if let Some(PanelResources::History {
            uniform, columns, ..
        }) = gpu.panels.get(&self.panel)
        {
            queue.write_buffer(uniform, 0, bytes_of(&self.view));
            let size = extent(self.columns.len() as u32, 1);
            let layout = wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * size_of::<Column>() as u32),
                rows_per_image: None,
            };
            let bytes = cast_slice(&checked);
            queue.write_texture(columns.as_image_copy(), bytes, layout, size);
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
    use crate::time::{Era, Gap, Moment, Strip, Timeline};

    const WIDTH: usize = 16;
    const HEIGHT: usize = 8;
    const BINS: usize = 60;

    /// A real device, or `None` without Vulkan.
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

        /// Draws with the real shader and returns the brightness of every pixel, row by row.
        fn draw(&mut self, paint: &HistoryPaint) -> Vec<u32> {
            let size = [WIDTH as u32, HEIGHT as u32];
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                size: extent(size[0], size[1]),
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                ..texture_defaults()
            });
            let target = texture.create_view(&Default::default());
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

    fn view() -> HistoryView {
        let (low, high) = crate::live::STORED_DB;
        let range = 100.0;
        HistoryView {
            size: [WIDTH as f32, HEIGHT as f32],
            axis: [0.0, BINS as f32],
            bin_scale: 1.0,
            bin_offset: 0.0,
            level_scale: (high - low) / 65_535.0 / range,
            level_offset: (low + 100.0) / range,
            logarithmic: 0,
            palette: palette_row(Palette::ALL[0], Theme::Dark),
            _padding: [0.0; 2],
            gap: [0.3, 0.3, 0.3, 0.35],
        }
    }

    const HOP: u64 = 512;

    /// Rows with their times. Each one covers exactly one hop.
    struct History {
        ring: Arc<Mutex<Ring>>,
        timeline: Timeline,
        /// Sample at which the next row starts.
        next: u64,
        lost: bool,
    }

    impl History {
        fn new(bins: usize) -> Self {
            Self {
                ring: Arc::new(Mutex::new(Ring::new(bins, 0))),
                timeline: Timeline::new(HOP as usize, HOP as usize, 48_000),
                next: 0,
                lost: false,
            }
        }

        fn push(&mut self, levels: &[f32]) {
            self.push_supported(levels, &[]);
        }

        fn push_supported(&mut self, levels: &[f32], supported: &[bool]) {
            let centre = Moment {
                era: Default::default(),
                frame: self.next + HOP / 2,
            };
            self.timeline.push(centre, std::mem::take(&mut self.lost));
            self.ring.lock().unwrap().push_supported(levels, supported);
            self.next += HOP;
        }

        fn lose(&mut self, samples: u64) {
            self.next += samples;
            self.lost = true;
        }

        /// A copy that later rows do not change, as when the picture is frozen.
        fn hold(&self) -> Self {
            Self {
                ring: Arc::new(Mutex::new(self.ring.lock().unwrap().clone())),
                timeline: self.timeline.clone(),
                ..*self
            }
        }

        /// The end of the history, so many rows behind the newest one.
        fn picture(&self, rows_per_px: f64, lag: f64, view: HistoryView) -> HistoryPaint {
            let step = rows_per_px * HOP as f64;
            let edge = self.timeline.end() - lag * HOP as f64;
            HistoryPaint {
                panel: 1,
                ring: Arc::clone(&self.ring),
                total: self.ring.lock().unwrap().total(),
                columns: self
                    .timeline
                    .columns(&Strip::new(edge, step * WIDTH as f64, WIDTH)),
                view,
            }
        }
    }

    fn read(paint: &HistoryPaint, x: f32, y: f32) -> Peak {
        let ring = paint.ring.lock().unwrap();
        let pixel = [x as usize, y as usize];
        paint.view.read(&ring, &paint.columns, pixel)
    }

    /// A quiet history with one loud value, or with one lost row.
    fn history(rows: usize, special: usize, loud_bin: Option<usize>) -> History {
        let mut history = History::new(BINS);
        for row in 0..rows {
            let mut levels = [-80.0; BINS];
            match loud_bin {
                Some(bin) if row == special => levels[bin] = -5.0,
                None if row == special => {
                    history.lose(HOP);
                    continue;
                }
                _ => {}
            }
            history.push(&levels);
        }
        history
    }

    #[test]
    fn a_compressed_picture_keeps_every_peak_and_every_gap() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let per_px = 12;
        let rows = WIDTH * per_px;
        let picture = |history: &History| history.picture(per_px as f64, 0.0, view());
        let quiet = screen.draw(&picture(&history(rows, usize::MAX, None)))[0];
        for phase in 0..2 * per_px {
            let row = rows / 2 + phase;
            // A peak at every place within a pixel, in time and in frequency.
            let bin = 21 + phase % 16;
            let peak = picture(&history(rows, row, Some(bin)));
            let pixels = screen.draw(&peak);
            let changed: Vec<_> = (0..pixels.len())
                .filter(|at| pixels[*at] != quiet)
                .collect();
            assert_eq!(changed.len(), 1, "row {row}, bin {bin}: {changed:?}");
            let (x, y) = (changed[0] % WIDTH, changed[0] / WIDTH);
            // The pointer reads the same pixel.
            let read = |paint| read(paint, x as f32 + 0.5, y as f32 + 0.5);
            let reading = read(&peak);
            assert_eq!(reading.level.map(f32::round), Some(-5.0));
            assert_eq!(reading.gap, None);

            // One lost row marks its whole column, and only that.
            let gap = picture(&history(rows, row, None));
            let pixels = screen.draw(&gap);
            for (at, pixel) in pixels.iter().enumerate() {
                assert_eq!(*pixel != quiet, at % WIDTH == x, "row {row}, pixel {at}");
            }
            assert_eq!(read(&gap).gap, Some(Gap::Lost));
        }
    }

    /// The brightness of flat pictures with these levels.
    fn brightness(screen: &mut Screen, levels: &[f32]) -> Vec<u32> {
        let mut found = Vec::new();
        for levels in levels.chunks(WIDTH) {
            let mut history = History::new(BINS);
            for column in 0..WIDTH {
                history.push(&[levels.get(column).copied().unwrap_or(-80.0); BINS]);
            }
            let pixels = screen.draw(&history.picture(1.0, 0.0, view()));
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
        // Loud and quiet neighbours, losses that are no whole rows and some bins without data.
        let mut history = History::new(BINS);
        let supported: Vec<bool> = (0..BINS).map(|bin| !(20..23).contains(&bin)).collect();
        for row in 0..200usize {
            let level = |bin: usize| -90.0 + ((row * 37 + bin * 53) % 83) as f32;
            let levels: Vec<f32> = (0..BINS).map(level).collect();
            if row % 23 == 7 {
                history.lose(311 + 7 * row as u64);
            }
            history.push_supported(&levels, &supported);
        }
        let (mut levels, mut drawn) = (Vec::new(), Vec::new());
        for rows_per_px in [0.23, 0.9, 1.0, 1.7, 12.0] {
            for (low, high) in [(0.0, 60.0), (2.0, 6.1), (10.3, 19.2), (18.0, 25.0)] {
                let view = HistoryView {
                    axis: [low, high],
                    ..view()
                };
                let paint = history.picture(rows_per_px, 0.37, view);
                for (at, pixel) in screen.draw(&paint).into_iter().enumerate() {
                    let (x, y) = (at % WIDTH, at / WIDTH);
                    let reading = read(&paint, x as f32 + 0.5, y as f32 + 0.5);
                    if let (Some(level), None) = (reading.level, reading.gap) {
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
    fn every_loud_row_is_drawn_where_the_pointer_reads_it() {
        use crate::time::tests::{Scene, Seen};
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let scene = Scene::new();
        // The same rows twice, so that all that differs is what the loud ones are drawn as.
        let [loud, quiet] = [-5.0, -80.0].map(|level| {
            let mut history = History::new(BINS);
            history.timeline = Timeline::new(512, 2048, 48_000);
            for row in &scene.rows {
                let epoch = row.epoch;
                let era = Era { engine: 0, epoch };
                let frame = row.frame;
                history.timeline.push(Moment { era, frame }, row.lost);
                let level = if row.loud { level } else { -80.0 };
                history.ring.lock().unwrap().push(&[level; BINS]);
            }
            history
        });
        let mut faults = std::collections::BTreeMap::new();
        for (width, seconds) in [(97, 40.0), (200, 40.0), (200, 4.0), (333, 1.9), (1000, 4.0)] {
            let span = seconds * 48_000.0;
            let strip = Strip::new(scene.end, span, width);
            let mut drawn = 0;
            for x in scene.columns(span, width) {
                if x < drawn {
                    continue;
                }
                // As much as fits on the screen, from there on.
                let first = x.min(width - WIDTH);
                drawn = first + WIDTH;
                let [loud, quiet] = [&loud, &quiet].map(|history| {
                    let columns = history.timeline.columns(&strip)[first..drawn].to_vec();
                    let paint = HistoryPaint {
                        columns,
                        ..history.picture(1.0, 0.0, view())
                    };
                    (screen.draw(&paint), paint)
                });
                for column in 0..WIDTH {
                    let place = |y: usize| y * WIDTH + column;
                    let differs = (0..HEIGHT).any(|y| loud.0[place(y)] != quiet.0[place(y)]);
                    let level = |paint| read(paint, column as f32, 4.0).level;
                    let reads = level(&loud.1) != level(&quiet.1);
                    let seen = scene.seen(scene.column(span, width, first + column));
                    let fault = match seen {
                        Seen::Border if differs || level(&loud.1).is_some() => {
                            "a level on the border"
                        }
                        Seen::Row(true) if !differs => "a loud row that is not drawn",
                        Seen::Row(false) if differs => "a loud row where there is none",
                        _ if differs != reads => "a pixel that is read differently",
                        _ => continue,
                    };
                    *faults.entry(fault).or_insert(0) += 1;
                }
            }
        }
        assert!(faults.is_empty(), "{faults:?}");
    }

    #[test]
    fn a_frozen_picture_and_a_running_one_do_not_mix() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let level = |row: usize| [-(((row * 7) % 80) as f32); BINS];
        let mut running = History::new(BINS);
        (0..HISTORY + 50).for_each(|row| running.push(&level(row)));
        let picture = |history: &History| history.picture(1.0, 0.0, view());
        let held = running.hold();
        let before = screen.draw(&picture(&held));
        // The running signal overwrites every row, also those of the held picture.
        (0..HISTORY + 3).for_each(|row| running.push(&level(row * 3 + 1)));
        let after = screen.draw(&picture(&running));
        assert_ne!(after, before);
        // The same panel is linked again, then the picture resumes.
        assert_eq!(screen.draw(&picture(&held)), before);
        assert_eq!(screen.draw(&picture(&running)), after);
        let mut fresh = Screen::new().expect("there was one");
        assert_eq!(fresh.draw(&picture(&running)), after);
    }

    #[test]
    fn a_picture_shows_the_moment_it_was_made_for() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let level = |row: usize| [-(((row * 7) % 80) as f32); BINS];
        let mut running = History::new(BINS);
        (0..80).for_each(|row| running.push(&level(row)));
        let picture = |history: &History| history.picture(1.0, 0.0, view());
        // The window was drawn, then the picture was frozen, and more rows arrive before the GPU
        // gets to the pass.
        let waiting = picture(&running);
        let held = running.hold();
        (80..90).for_each(|row| running.push(&level(row)));
        let shown = screen.draw(&waiting);
        assert_eq!(screen.draw(&picture(&held)), shown);
        assert_ne!(screen.draw(&picture(&running)), shown);
        // Two windows can also be prepared the other way round.
        assert_eq!(screen.draw(&waiting), shown);
        let newest = screen.draw(&picture(&running));
        assert_eq!(Screen::new().unwrap().draw(&picture(&running)), newest);
    }

    #[test]
    fn a_picture_that_comes_too_late_shows_no_rows_of_another_time() {
        use crate::time::KEPT;
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let lag = (KEPT as usize - WIDTH) as f64;
        let mut blank = history(WIDTH, 0, Some(4)).picture(1.0, 0.0, view());
        blank.columns.fill(Column::forgotten());
        let blank = screen.draw(&blank)[0];
        // The GPU has none of the rows, or some of them from an earlier picture.
        for known in [0, 300] {
            for late in [0, 256, 257, 262, 400, HISTORY] {
                let mut history = history(HISTORY, 256, Some(4));
                if known > 0 {
                    let mut earlier = history.picture(1.0, 0.0, view());
                    earlier.total = known;
                    screen.draw(&earlier);
                }
                let waiting = history.picture(1.0, lag, view());
                let expected = screen.draw(&history.hold().picture(1.0, lag, view()));
                (0..late).for_each(|_| history.push(&[-30.0; BINS]));
                let drawn = screen.draw(&waiting);
                let mut missing = 0;
                for (at, (drawn, expected)) in drawn.iter().zip(&expected).enumerate() {
                    missing += usize::from(*drawn == blank);
                    let fine = drawn == expected || *drawn == blank;
                    assert!(fine, "{late} rows late, pixel {at}: {drawn} for {expected}");
                }
                // The first column shows row 256, the oldest one that is kept. As many rows as came
                // late are overwritten, which does no harm to those that the GPU has already.
                let gone = late as u64 > known.max(256);
                assert_eq!(missing > 0, gone, "{known} known, {late} late: {missing}");
                // The next picture has everything again.
                let next = screen.draw(&history.picture(1.0, 0.0, view()));
                let fresh = Screen::new()
                    .unwrap()
                    .draw(&history.picture(1.0, 0.0, view()));
                assert_eq!(next, fresh);
            }
        }
    }

    #[test]
    fn hidden_panels_keep_no_history_alive() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        // Five tabs, of which only one is drawn between two changes of the format.
        let mut kept = Vec::new();
        for panel in 1..=5 {
            let history = history(20 + panel as usize, 3, Some(4));
            let paint = HistoryPaint {
                panel,
                ..history.picture(1.0, 0.0, view())
            };
            screen.draw(&paint);
            kept = vec![history];
        }
        let count = |screen: &mut Screen| {
            let gpu = screen.resources.get_mut::<Gpu>().unwrap();
            gpu.forget();
            let bound = |panel: &&PanelResources| matches!(panel, PanelResources::History { .. });
            let bound = gpu.panels.values().filter(bound).count();
            (gpu.histories.len(), bound)
        };
        assert_eq!(count(&mut screen), (1, 1));
        // A frozen picture needs a second one, until it resumes.
        let held = kept[0].hold();
        screen.draw(&held.picture(1.0, 0.0, view()));
        assert_eq!(count(&mut screen).0, 2);
        drop(held);
        assert_eq!(count(&mut screen).0, 1);
    }

    #[test]
    fn a_band_without_data_is_neither_silent_nor_missing() {
        let mut history = History::new(BINS);
        let supported: Vec<bool> = (0..BINS).map(|bin| bin >= 30).collect();
        for _ in 0..WIDTH {
            history.push_supported(&[f32::NEG_INFINITY; BINS], &supported);
        }
        for (low, high) in [(0.0, 60.0), (28.0, 32.0)] {
            let view = HistoryView {
                axis: [low, high],
                ..view()
            };
            let paint = history.picture(1.0, 0.0, view);
            let above = read(&paint, 3.5, 0.5).text("dB in band");
            let below = read(&paint, 3.5, 7.5).text("dB in band");
            assert_eq!(above, "\u{2264} \u{2212}110 dB in band");
            assert_eq!(below, "no data at this FFT size");
        }
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let pixels = screen.draw(&history.picture(1.0, 0.0, view()));
        let (above, below) = pixels.split_at(WIDTH * 4);
        assert!(
            above.iter().all(|pixel| *pixel == above[0]),
            "silence is flat"
        );
        assert!(below.contains(&0), "the background shows");
        assert!(below.iter().any(|pixel| *pixel > 0), "with lines on it");
    }

    #[test]
    fn kinds_of_missing_time_look_different_and_none_looks_silent() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let flat = |lost: bool| {
            let mut history = History::new(BINS);
            history.push(&[-120.0; BINS]);
            history.next += 100 * HOP;
            history.lost = lost;
            history.push(&[-120.0; BINS]);
            history
        };
        let inside = |history: &History| history.picture(1.0, 40.0, view());
        let lost = screen.draw(&inside(&flat(true)));
        let unanalysed = screen.draw(&inside(&flat(false)));
        let mut pending = flat(false);
        pending.timeline.heard(Moment {
            era: Default::default(),
            frame: pending.next + 100 * HOP,
        });
        let pending = screen.draw(&inside(&pending));
        let silent = screen.draw(&history(WIDTH, 0, Some(0)).picture(1.0, 0.0, view()));
        let kinds = [lost, unanalysed, pending, silent];
        for (index, kind) in kinds.iter().enumerate() {
            assert!(kinds[..index].iter().all(|other| other != kind), "{index}");
        }
        assert!(kinds[2].iter().all(|pixel| *pixel == kinds[2][0]), "calm");
        // Outside of all known time there is only the background.
        let nothing = History::new(BINS).picture(1.0, 0.0, view());
        assert!(screen.draw(&nothing).iter().all(|pixel| *pixel == 0));
    }

    #[test]
    fn silence_is_read_as_a_bound_instead_of_a_number() {
        let mut history = History::new(3);
        history.push(&[f32::NEG_INFINITY, -140.0, -42.04]);
        // Every pixel shows only this bin, and one or two rows.
        let read = |history: &History, bin: f32, rows_per_px: f64, x: f32| {
            let view = HistoryView {
                axis: [bin, bin],
                ..view()
            };
            read(&history.picture(rows_per_px, 0.0, view), x, 4.5).text("dBFS")
        };
        assert_eq!(read(&history, 0.0, 1.0, 15.5), "\u{2264} \u{2212}110 dBFS");
        assert_eq!(
            read(&history, 1.0, 1.0, 15.5),
            read(&history, 0.0, 1.0, 15.5)
        );
        assert_eq!(read(&history, 2.0, 1.0, 15.5), "\u{2212}42.0 dBFS");
        assert_eq!(read(&history, 0.0, 1.0, 9.5), "no data");
        history.lose(HOP);
        history.push(&[-50.0; 3]);
        history.push(&[-50.0; 3]);
        assert_eq!(
            read(&history, 2.0, 1.0, 13.5),
            "analysis gap with input loss"
        );
        assert_eq!(
            read(&history, 2.0, 2.0, 14.5),
            "\u{2212}42.0 dBFS, beside a gap with input loss"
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
