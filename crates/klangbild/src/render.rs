//! GPU drawing of the signals, inside egui's render pass.
//!
//! All windows share one device and one [`Gpu`]. Resources are keyed by panel.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use eframe::{
    egui::{Color32, Context, PaintCallback, PaintCallbackInfo, Rect, Theme, ViewportId},
    egui_wgpu::{self, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor},
};
use futures_lite::future::block_on;
use wgpu::util::DeviceExt as _;

use crate::{
    layout::PanelId,
    live::{HISTORY, Ring},
    settings::{Choice as _, Palette},
    slice::POWERS,
    theme::{LUT, lut},
    time::Column,
};

const LIGHT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

mod mid_side;
mod scan;
pub use mid_side::{PairReading, colour as mid_side_colour};
#[cfg(test)]
pub use scan::BUILT;
pub use scan::{Bins, Scan, Source};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct HistoryView {
    pub size: [f32; 2],
    pub level_scale: f32,
    pub level_offset: f32,
    pub palette: u32,
    /// How the brightness differs from the level: more of the palette per octave above 1 kHz, and an
    /// exponent. The pointer reads levels, so it does not need them.
    pub tilt: f32,
    pub contrast: f32,
    pub _padding: u32,
    pub gap: [f32; 4],
    /// Mid + Side blend enabled, light theme enabled.
    pub blend: [f32; 2],
    pub _more_padding: [f32; 2],
}

const SLOTS: u32 = HISTORY as u32;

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
        lines: wgpu::Texture,
        /// What `lines` has. It only changes with the range or the height of the picture.
        scan: Option<Arc<Scan>>,
        bind_group: wgpu::BindGroup,
        /// Which of the textures it is bound to.
        ring: Weak<Mutex<Ring>>,
        side: Weak<Mutex<Ring>>,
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
    /// See [`POWERS`].
    powers: wgpu::TextureView,
    histories: Vec<HistoryTexture>,
    panels: HashMap<(PanelId, u8), PanelResources>,
    /// Set when something failed that no picture tells about.
    failed: Arc<AtomicBool>,
}

/// Makes something on the graphics card, or `None` if it has no memory for it. Without this, wgpu
/// would end the app.
fn attempt<T>(device: &wgpu::Device, make: impl FnOnce() -> T) -> Option<T> {
    let invalid = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let made = make();
    let errors = [memory.pop(), invalid.pop()].map(block_on);
    errors.iter().all(Option::is_none).then_some(made)
}

impl Gpu {
    /// Creates the pipelines and hands them to egui's renderer, which all windows share. Returns
    /// what is set as soon as the card fails in a way that no picture tells about.
    pub fn install(state: &RenderState, ctx: &Context) -> Arc<AtomicBool> {
        let gpu = Self::new(&state.device, &state.queue, state.target_format);
        let failed = Arc::clone(&gpu.failed);
        let tell = {
            let (failed, ctx) = (Arc::clone(&failed), ctx.clone());
            move |what: &str| {
                if !failed.swap(true, Relaxed) {
                    eprintln!("klangbild: the graphics card failed: {what}");
                    ctx.request_repaint();
                }
            }
        };
        let lost = tell.clone();
        let device = &state.device;
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| tell(&error.to_string())));
        device.set_device_lost_callback(move |reason, what| {
            if reason != wgpu::DeviceLostReason::Destroyed {
                lost(&what);
            }
        });
        state.renderer.write().callback_resources.insert(gpu);
        failed
    }

    /// Frees what closed panels used, and histories that are gone.
    pub fn retain(state: &RenderState, panels: &HashSet<PanelId>) {
        let mut renderer = state.renderer.write();
        if let Some(gpu) = renderer.callback_resources.get_mut::<Self>() {
            gpu.panels.retain(|(id, _), _| panels.contains(id));
            gpu.forget();
        }
    }

    /// Frees the histories that no signal has any longer. The panels bound to them can be hidden
    /// and would keep them alive.
    fn forget(&mut self) {
        let is_held = |ring: &Weak<_>| ring.strong_count() > 0;
        self.histories.retain(|history| is_held(&history.ring));
        self.panels.retain(|_, panel| match panel {
            PanelResources::History { ring, side, .. } => is_held(ring) && is_held(side),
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
        let history_layout = bindings(device, &[None, uint, float, uint, uint, uint, float]);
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

        let powers = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("powers"),
                size: extent(256, 256),
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                ..texture_defaults()
            },
            wgpu::wgt::TextureDataOrder::LayerMajor,
            cast_slice(&POWERS),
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
            powers: powers.create_view(&Default::default()),
            histories: Vec::new(),
            panels: HashMap::new(),
            failed: Arc::default(),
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

/// A buffer for one value, which has to be written before each use.
fn uniform<T: Pod>(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: size_of::<T>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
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

impl Gpu {
    /// Upload each projection only once, shared by ordinary and blended panels alike.
    fn fetch_history(
        &mut self,
        source: &Arc<Mutex<Ring>>,
        total: u64,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Option<()> {
        let own = Arc::downgrade(source);
        let ring = source.lock().expect("never poisoned");
        let known = self.histories.iter().position(|it| it.ring.ptr_eq(&own));
        let mut history = match known {
            Some(at) => self.histories.swap_remove(at),
            None => HistoryTexture::new(source, ring.bins(), device)?,
        };
        let original = self.histories.iter().find(|it| ring.is_copy_of(&it.ring));
        let ready = history.sync(&ring, total, original, device, queue);
        self.histories.push(history);
        ready.then_some(())
    }
}

impl HistoryTexture {
    fn new(ring: &Arc<Mutex<Ring>>, bins: usize, device: &wgpu::Device) -> Option<Self> {
        let size = extent(bins as u32, SLOTS);
        let texture = attempt(device, || {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("history"),
                size,
                usage: wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                ..texture_defaults()
            })
        })?;
        Some(Self {
            ring: Arc::downgrade(ring),
            view: texture.create_view(&Default::default()),
            texture,
            seen: 0,
            complete_from: 0,
        })
    }

    /// Fetches the rows up to `until` that this texture has not seen yet. A new one for a held
    /// picture gets them from the texture of the ring that this one is a copy of, which takes the
    /// card almost no time. Returns whether there was memory for that.
    fn sync(
        &mut self,
        ring: &Ring,
        until: u64,
        original: Option<&Self>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> bool {
        let slots = HISTORY as u64;
        let oldest = ring.total().saturating_sub(slots);
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut missing = self.seen..until;
        let mut complete_from = self.complete_from;
        let usable = |it: &&Self| it.seen > oldest && it.complete_from <= oldest;
        if let Some(original) = original.filter(usable).filter(|_| self.seen == 0) {
            let (from, to) = (&original.texture, &self.texture);
            encoder.copy_texture_to_texture(from.as_image_copy(), to.as_image_copy(), to.size());
            missing = if original.seen <= until {
                original.seen..until
            } else {
                // Newer rows have the places of these ones there.
                oldest..original.seen.saturating_sub(slots).min(until)
            };
        } else if self.seen < oldest.min(until) {
            complete_from = oldest;
        }
        let missing = ring.unseen(missing.start, missing.end);
        if !self.upload(ring, missing, &mut encoder, device) {
            return false;
        }
        queue.submit([encoder.finish()]);
        self.complete_from = complete_from;
        self.seen = self.seen.max(until);
        true
    }

    /// Queue writes would do the same, but without memory for them the whole device is lost.
    fn upload(
        &self,
        ring: &Ring,
        slots: [Range<usize>; 2],
        encoder: &mut wgpu::CommandEncoder,
        device: &wgpu::Device,
    ) -> bool {
        let count: usize = slots.iter().map(ExactSizeIterator::len).sum();
        if count == 0 {
            return true;
        }
        let width = ring.bins() * size_of::<u16>();
        let stride = width.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let buffer = attempt(device, || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rows"),
                size: (count * stride) as u64,
                usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: true,
            })
        });
        let Some(buffer) = buffer else {
            return false;
        };
        let Ok(mut mapped) = buffer.get_mapped_range_mut(..) else {
            return false;
        };
        let mut at = 0;
        for slots in slots {
            if slots.is_empty() {
                continue;
            }
            let mut origin = self.texture.as_image_copy();
            origin.origin.y = slots.start as u32;
            let source = wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: at as u64,
                    bytes_per_row: Some(stride as u32),
                    rows_per_image: None,
                },
            };
            let size = extent(ring.bins() as u32, slots.len() as u32);
            encoder.copy_buffer_to_texture(source, origin, size);
            let mut left = slots;
            while !left.is_empty() {
                let (rows, count) = ring.rows(&left);
                for row in rows.chunks_exact(ring.bins()) {
                    mapped
                        .slice(at..at + width)
                        .copy_from_slice(cast_slice(row));
                    at += stride;
                }
                left.start += count;
            }
        }
        drop(mapped);
        buffer.unmap();
        true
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

/// What a picture shows in each of its columns or lines, for the shader.
fn list_texture(device: &wgpu::Device, length: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("columns or lines"),
        size: extent(length, 1),
        format: wgpu::TextureFormat::Rgba32Uint,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        ..texture_defaults()
    })
}

/// Writes all of such a list.
fn write_list<T: Pod>(queue: &wgpu::Queue, texture: &wgpu::Texture, list: &[T]) {
    let size = extent(list.len() as u32, 1);
    let layout = wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(size.width * size_of::<T>() as u32),
        rows_per_image: None,
    };
    queue.write_texture(texture.as_image_copy(), cast_slice(list), layout, size);
}

impl Lines {
    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Self {
        let uniform = uniform::<TraceView>(device);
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
            let size = segments.len().next_power_of_two();
            let Some(buffer) = attempt(device, || Self::buffer(device, size)) else {
                self.count = 0;
                return;
            };
            self.segments = buffer;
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
        let uniform = uniform::<PhosphorView>(device);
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
    /// A comparison draws two independent strips in one panel (normal history uses slot 0).
    pub strip: u8,
    pub ring: Arc<Mutex<Ring>>,
    /// Reuses the existing Side history; no combined CPU/GPU history is built.
    pub side: Option<Arc<Mutex<Ring>>>,
    /// Rows in the ring at that time.
    pub total: u64,
    pub columns: Vec<Column>,
    pub scan: Arc<Scan>,
    pub view: HistoryView,
    /// Whether the panel says that there is no memory for the picture, and where to ask for another
    /// frame when that is no longer right.
    pub refused: bool,
    pub window: (Context, ViewportId),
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
        let ready = self.fetch(gpu, device, queue);
        if !ready {
            // Otherwise it would go on showing what it did before.
            gpu.panels.remove(&(self.panel, self.strip));
        }
        let mut ring = self.ring.lock().expect("never poisoned");
        if ready {
            ring.refused.remove(&(self.panel, self.strip));
        } else {
            ring.refused.insert((self.panel, self.strip));
        }
        drop(ring);
        if ready == self.refused {
            let (ctx, window) = &self.window;
            ctx.request_repaint_of(*window);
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
        if let Some(PanelResources::History { bind_group, .. }) =
            gpu.panels.get(&(self.panel, self.strip))
        {
            pass.set_pipeline(&gpu.history_pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

impl HistoryPaint {
    /// Brings everything to the card that the picture needs, or returns `false` if it does not fit.
    fn fetch(&self, gpu: &mut Gpu, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        let own = Arc::downgrade(&self.ring);
        let side_ring = self.side.as_ref().unwrap_or(&self.ring);
        let side_own = Arc::downgrade(side_ring);
        let Some(()) = gpu.fetch_history(&self.ring, self.total, device, queue) else {
            return false;
        };
        // Fetching the second history may reorder the vector. Find both again afterwards.
        if !Arc::ptr_eq(&self.ring, side_ring)
            && gpu
                .fetch_history(side_ring, self.total, device, queue)
                .is_none()
        {
            return false;
        }
        let history = gpu
            .histories
            .iter()
            .find(|it| it.ring.ptr_eq(&own))
            .unwrap();
        let side = gpu
            .histories
            .iter()
            .find(|it| it.ring.ptr_eq(&side_own))
            .unwrap();
        let checked = history.check(&self.columns, self.total);
        let checked = side.check(&checked, self.total);

        let width = self.columns.len().max(1) as u32;
        let height = self.scan.lines.len() as u32;
        let current = matches!(
            gpu.panels.get(&(self.panel, self.strip)),
            Some(PanelResources::History { ring, side, columns, lines, .. })
                if ring.ptr_eq(&own)
                    && side.ptr_eq(&side_own)
                    && [columns.width(), lines.width()] == [width, height]
        );
        if !current {
            let resources = attempt(device, || {
                let uniform = uniform::<HistoryView>(device);
                let [columns, lines] = [width, height].map(|it| list_texture(device, it));
                let bind_group = bind(
                    device,
                    &gpu.history_layout,
                    &[
                        uniform.as_entire_binding(),
                        wgpu::BindingResource::TextureView(&history.view),
                        wgpu::BindingResource::TextureView(&gpu.palettes),
                        wgpu::BindingResource::TextureView(
                            &columns.create_view(&Default::default()),
                        ),
                        wgpu::BindingResource::TextureView(&side.view),
                        wgpu::BindingResource::TextureView(&lines.create_view(&Default::default())),
                        wgpu::BindingResource::TextureView(&gpu.powers),
                    ],
                );
                PanelResources::History {
                    uniform,
                    columns,
                    lines,
                    scan: None,
                    bind_group,
                    ring: own,
                    side: side_own,
                }
            });
            let Some(resources) = resources else {
                return false;
            };
            gpu.panels.insert((self.panel, self.strip), resources);
        }
        if let Some(PanelResources::History {
            uniform,
            columns,
            lines,
            scan,
            ..
        }) = gpu.panels.get_mut(&(self.panel, self.strip))
        {
            queue.write_buffer(uniform, 0, bytes_of(&self.view));
            write_list(queue, columns, &checked);
            let is_known = |scan: &Arc<Scan>| Arc::ptr_eq(scan, &self.scan);
            if !scan.as_ref().is_some_and(is_known) {
                write_list(queue, lines, &self.scan.lines);
                *scan = Some(Arc::clone(&self.scan));
            }
        }
        true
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
        if !matches!(
            gpu.panels.get(&(self.panel, 0)),
            Some(PanelResources::Lines(_))
        ) {
            let Some(lines) = attempt(device, || Lines::new(device, &gpu.trace_layout)) else {
                gpu.failed.store(true, Relaxed);
                return Vec::new();
            };
            gpu.panels
                .insert((self.panel, 0), PanelResources::Lines(lines));
        }
        if let Some(PanelResources::Lines(lines)) = gpu.panels.get_mut(&(self.panel, 0)) {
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
        if let Some(PanelResources::Lines(lines)) = gpu.panels.get(&(self.panel, 0)) {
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
            gpu.panels.get(&(self.panel, 0)),
            Some(PanelResources::Phosphor(phosphor)) if phosphor.size == self.size
        );
        if !current {
            let phosphor = attempt(device, || Phosphor::new(gpu, device, self.size));
            let Some(phosphor) = phosphor else {
                gpu.panels.remove(&(self.panel, 0));
                gpu.failed.store(true, Relaxed);
                return Vec::new();
            };
            gpu.panels.insert(
                (self.panel, 0),
                PanelResources::Phosphor(Box::new(phosphor)),
            );
        }
        let Some(PanelResources::Phosphor(phosphor)) = gpu.panels.get_mut(&(self.panel, 0)) else {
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
        if let Some(PanelResources::Phosphor(phosphor)) = gpu.panels.get(&(self.panel, 0)) {
            pass.set_pipeline(&gpu.present_pipeline);
            pass.set_bind_group(0, &phosphor.targets[phosphor.current].1, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    use super::*;
    use klangbild_core::Series;

    use crate::axis::FrequencyAxis;
    use crate::live::{Layer, Peak, tests::asked};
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
            Self::with(|_| {})
        }

        fn with(change: impl Fn(&mut wgpu::Limits)) -> Option<Self> {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN,
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let adapter = instance.request_adapter(&Default::default());
            let adapter = futures_lite::future::block_on(adapter).ok()?;
            let mut descriptor = wgpu::DeviceDescriptor::default();
            change(&mut descriptor.required_limits);
            let device = adapter.request_device(&descriptor);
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
            self.draw_rgb(paint)
                .iter()
                .map(|rgb| rgb.iter().map(|v| u32::from(*v)).sum())
                .collect()
        }

        /// What one drawing takes on the card, in milliseconds: the least of some attempts.
        fn time(&mut self, paint: &HistoryPaint, size: [u32; 2], times: u32) -> f64 {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                size: extent(size[0], size[1]),
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                ..texture_defaults()
            });
            let target = texture.create_view(&Default::default());
            let mut least = f64::MAX;
            for _ in 0..6 {
                let screen = ScreenDescriptor {
                    size_in_pixels: size,
                    pixels_per_point: 1.0,
                };
                let mut encoder = self.device.create_command_encoder(&Default::default());
                let resources = &mut self.resources;
                paint.prepare(&self.device, &self.queue, &screen, &mut encoder, resources);
                let area = Rect::from_min_size(Default::default(), size.map(|it| it as f32).into());
                for _ in 0..times {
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
                    let info = PaintCallbackInfo {
                        viewport: area,
                        clip_rect: area,
                        pixels_per_point: 1.0,
                        screen_size_px: size,
                    };
                    paint.paint(info, &mut pass, resources);
                }
                let wait = wgpu::PollType::wait_indefinitely;
                self.device.poll(wait()).unwrap();
                let start = std::time::Instant::now();
                self.queue.submit([encoder.finish()]);
                self.device.poll(wait()).unwrap();
                least = least.min(start.elapsed().as_secs_f64() * 1000.0 / f64::from(times));
            }
            least
        }

        fn draw_rgb(&mut self, paint: &HistoryPaint) -> Vec<[u8; 3]> {
            self.draw_rgb_after(paint, &[])
        }

        fn draw_rgb_after(&mut self, paint: &HistoryPaint, also: &[&HistoryPaint]) -> Vec<[u8; 3]> {
            let height = paint.view.size[1] as usize;
            let size = [WIDTH as u32, height as u32];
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
            for next in also {
                next.prepare(&self.device, &self.queue, &screen, &mut encoder, resources);
            }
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
            let area = Rect::from_min_size(Default::default(), size.map(|it| it as f32).into());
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
                size: 256 * height as u64,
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
            let pixels = (0..height).flat_map(|y| line(y).as_chunks::<4>().0);
            pixels.map(|pixel| [pixel[0], pixel[1], pixel[2]]).collect()
        }
    }

    fn view() -> HistoryView {
        let (low, high) = crate::live::STORED_DB;
        let range = 100.0;
        HistoryView {
            size: [WIDTH as f32, HEIGHT as f32],
            level_scale: (high - low) / 65_535.0 / range,
            level_offset: (low + 100.0) / range,
            palette: palette_row(Palette::ALL[0], Theme::Dark),
            tilt: 0.0,
            contrast: 1.0,
            gap: [0.3, 0.3, 0.3, 0.35],
            ..HistoryView::zeroed()
        }
    }

    /// A picture as high as the others whose lowest and highest frequency are given in bins.
    fn scan([min, max]: [f32; 2], count: usize) -> Arc<Scan> {
        let axis = FrequencyAxis::Linear { min, max };
        let bins = Bins {
            axis,
            count,
            fft: 1,
            rate: 1,
        };
        Arc::new(Scan::new(bins, HEIGHT))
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
            self.timeline
                .push(Series::Main, centre, std::mem::take(&mut self.lost));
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
                ring: Ring::hold(&self.ring),
                timeline: self.timeline.clone(),
                ..*self
            }
        }

        /// The end of the history, so many rows behind the newest one.
        fn picture(&self, rows_per_px: f64, lag: f64, view: HistoryView) -> HistoryPaint {
            let step = rows_per_px * HOP as f64;
            let edge = self.timeline.end() - lag * HOP as f64;
            let bins = self.ring.lock().unwrap().bins();
            HistoryPaint {
                panel: 1,
                strip: 0,
                scan: scan([0.0, bins as f32], bins),
                ring: Arc::clone(&self.ring),
                side: None,
                total: self.ring.lock().unwrap().total(),
                columns: self
                    .timeline
                    .columns(Series::Main, &Strip::new(edge, step * WIDTH as f64, WIDTH)),
                view,
                refused: false,
                window: (Context::default(), ViewportId::ROOT),
            }
        }
    }

    fn read(paint: &HistoryPaint, x: f32, y: f32) -> Peak {
        let ring = paint.ring.lock().unwrap();
        let pixel = [x as usize, y as usize];
        paint.scan.read(&ring, &paint.columns, pixel).peak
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
    fn mid_side_gpu_uses_mean_power_and_a_neutral_equal_hue() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let luma = |rgb: [u8; 3]| {
            0.2126 * f32::from(rgb[0]) + 0.7152 * f32::from(rgb[1]) + 0.0722 * f32::from(rgb[2])
        };
        for light in [false, true] {
            let mut colours = Vec::new();
            // Same stereo-equivalent mean level: pure Mid, equal, pure Side.
            for (mid, side) in [(-3.0103, -110.0), (-6.0206, -6.0206), (-110.0, -3.0103)] {
                let mut m = History::new(BINS);
                let mut s = History::new(BINS);
                for _ in 0..WIDTH {
                    m.push(&[mid; BINS]);
                    s.push(&[side; BINS]);
                }
                let mut paint = m.picture(1.0, 0.0, view());
                paint.side = Some(Arc::clone(&s.ring));
                paint.view.blend = [1.0, f32::from(light)];
                colours.push(screen.draw_rgb(&paint)[WIDTH * HEIGHT / 2]);
            }
            let [mid, equal, side] = colours.as_slice() else {
                unreachable!()
            };
            assert!(mid[2] > mid[0], "Mid is blue: {colours:?}");
            assert!(side[0] > side[2], "Side is amber: {colours:?}");
            assert!(
                equal[0].abs_diff(equal[2]) <= 1,
                "equal is neutral: {colours:?}"
            );
            assert!((luma(*mid) - luma(*equal)).abs() < 1.5, "{colours:?}");
            assert!((luma(*side) - luma(*equal)).abs() < 1.5, "{colours:?}");
        }
    }

    #[test]
    fn mid_side_gpu_matches_hover_for_compression_interpolation_wrap_and_freeze() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let (mut m, mut s) = (History::new(BINS), History::new(BINS));
        // Wrap the GPU ring. Distinct Mid/Side ridges at different times AND frequencies.
        for row in 0..HISTORY + 160 {
            let mid: Vec<_> = (0..BINS)
                .map(|bin| {
                    if bin == row % BINS {
                        -3.0
                    } else {
                        -55.0 - (bin % 7) as f32
                    }
                })
                .collect();
            let side: Vec<_> = (0..BINS)
                .map(|bin| {
                    if bin == (row + 1) % BINS {
                        -4.0
                    } else {
                        -65.0 - (bin % 5) as f32
                    }
                })
                .collect();
            m.push(&mid);
            s.push(&side);
        }
        for light in [false, true] {
            for per_px in [0.35, 1.0, 7.0] {
                for axis in [[0.0, BINS as f32], [20.1, 20.8]] {
                    let mut view = view();
                    view.blend = [1.0, f32::from(light)];
                    let mut paint = m.picture(per_px, 3.2, view);
                    paint.scan = scan(axis, BINS);
                    paint.side = Some(Arc::clone(&s.ring));
                    let pixels = screen.draw_rgb(&paint);
                    let mid = m.ring.lock().unwrap();
                    let side = s.ring.lock().unwrap();
                    for y in 0..HEIGHT {
                        for x in 0..WIDTH {
                            let read = paint.scan.read_pair(&mid, &side, &paint.columns, [x, y]);
                            let db = read.peak.level.unwrap();
                            let stored = 1.0 + (db + 110.0) * (65534.0 / 130.0);
                            let unit =
                                (stored * view.level_scale + view.level_offset).clamp(0.0, 1.0);
                            let expected =
                                mid_side_colour(read.side_fraction.unwrap_or(0.5), unit, light);
                            for (actual, expected) in pixels[y * WIDTH + x].iter().zip(expected) {
                                assert!(
                                    (f32::from(*actual) - expected * 255.0).abs() < 1.5,
                                    "{light} {per_px} {axis:?} {x},{y}: {:?} {expected}",
                                    pixels[y * WIDTH + x]
                                );
                            }
                        }
                    }
                }
            }
        }
        let (held_m, held_s) = (m.hold(), s.hold());
        let mut held = held_m.picture(2.0, 1.0, view());
        held.view.blend = [1.0, 0.0];
        held.side = Some(Arc::clone(&held_s.ring));
        let before = screen.draw_rgb(&held);
        for _ in 0..HISTORY + 1 {
            m.push(&[-90.0; BINS]);
            s.push(&[-2.0; BINS]);
        }
        assert_eq!(
            screen.draw_rgb(&held),
            before,
            "both held histories stay fixed"
        );
        let mut fresh = Screen::new().unwrap();
        assert_eq!(
            fresh.draw_rgb(&held),
            before,
            "held copy uploads both histories correctly"
        );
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

    #[test]
    fn a_picture_without_memory_says_so_and_ends_nothing() {
        // Too small for any history. For the app that is the same as a full card.
        let Some(mut small) = Screen::with(|limits| limits.max_texture_dimension_2d = 1024) else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let history = history(WIDTH, 3, Some(9));
        let refused = |history: &History| !history.ring.lock().unwrap().refused.is_empty();
        for _ in 0..3 {
            let pixels = small.draw(&history.picture(1.0, 0.0, view()));
            assert!(pixels.iter().all(|pixel| *pixel == 0), "nothing is drawn");
            assert!(refused(&history));
        }
        // It is there as soon as there is memory.
        let mut large = Screen::new().unwrap();
        let pixels = large.draw(&history.picture(1.0, 0.0, view()));
        assert!(pixels.iter().any(|pixel| *pixel != pixels[0]));
        assert!(!refused(&history));
    }

    #[test]
    fn a_refused_panel_says_nothing_about_another_one_with_the_same_history() {
        use std::sync::atomic::AtomicUsize;

        let requests = Arc::new(AtomicUsize::new(0));
        let ctx = Context::default();
        let count = Arc::clone(&requests);
        ctx.set_request_repaint_callback(move |_| {
            count.fetch_add(1, Relaxed);
        });
        // The histories fit, but not the columns of a picture that is wider than this.
        let limit = |limits: &mut wgpu::Limits| limits.max_texture_dimension_2d = HISTORY as u32;
        for order in [[1, 2], [2, 1]] {
            let Some(mut screen) = Screen::with(limit) else {
                eprintln!("skipped: no Vulkan device");
                return;
            };
            let history = history(WIDTH, 3, Some(9));
            let refused = |panel: PanelId| {
                let ring = history.ring.lock().unwrap();
                ring.refused.contains(&(panel, 0))
            };
            // The second panel gets too wide, and narrow again.
            for (pass, wide) in [true, true, true, false, false, true, true]
                .iter()
                .enumerate()
            {
                // As in the app: all panels are laid out before the first one is drawn.
                let told = order.map(refused);
                // Until egui itself needs no more frames.
                for _ in 0..4 {
                    ctx.run_ui(Default::default(), |_| {})
                        .drop_without_applying_deltas();
                }
                requests.store(0, Relaxed);
                for (panel, told) in order.into_iter().zip(told) {
                    let mut paint = history.picture(1.0, 0.0, view());
                    (paint.panel, paint.refused) = (panel, told);
                    paint.window.0 = ctx.clone();
                    if panel == 2 && *wide {
                        paint.columns.resize(HISTORY + 1, Column::default());
                    }
                    let shown = screen.draw(&paint).iter().any(|pixel| *pixel != 0);
                    let what = format!("{order:?}, pass {pass}, panel {panel}");
                    assert_eq!(shown, panel == 1 || !wide, "{what}");
                }
                assert_eq!(order.map(refused), order.map(|it| it == 2 && *wide));
                // Another frame is needed only if what was said is no longer right.
                let changed = [0, 3, 5].contains(&pass);
                assert_eq!(
                    requests.load(Relaxed) > 0,
                    changed,
                    "{order:?}, pass {pass}"
                );
            }
        }
    }

    #[test]
    fn quick_changes_leave_nothing_of_the_past_on_the_card() {
        use klangbild_core::{Channels, Event, Projection};

        use crate::{
            live::{
                Live,
                tests::{row_of, running},
            },
            panels::tests::Script,
        };

        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let mut live = Live::new();
        live.want(&asked(&Projection::ALL));
        live.drain(&mut Script(
            [running("output:1.5", 1, Channels::Stereo)].into(),
        ));
        let (mut frame, mut size, mut seed) = (100_000, 2048, 3_u32);
        let mut random = |below: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % below
        };
        let mut shown = [Projection::Stereo; 3];
        let (mut epoch, mut channels) = (1, Channels::Stereo);
        for step in 0..160 {
            match random(7) {
                0 => size = [1024, 2048, 4096, 8192][random(4) as usize],
                1 if live.is_frozen() => live.resume(),
                // Refused before the first row.
                1 => drop(live.freeze()),
                2 => {
                    epoch += 1;
                    channels = [Channels::Mono, Channels::Stereo][random(2) as usize];
                    live.drain(&mut Script([running("output:1.5", epoch, channels)].into()));
                }
                _ => shown[random(3) as usize] = Projection::ALL[random(5) as usize],
            }
            live.want(&asked(&shown));
            for _ in 0..random(60) + 1 {
                let mut levels = shown
                    .map(|it| (it, -80.0 + 15.0 * it as u8 as f32))
                    .to_vec();
                if channels == Channels::Mono {
                    levels = vec![(Projection::Stereo, -12.0)];
                }
                let mut row = row_of(epoch, frame, &levels);
                row.fft_size = size;
                for spectrum in &mut row.spectra {
                    let level = spectrum.stft_db[0];
                    spectrum.stft_db = vec![level; size / 2 + 1].into();
                }
                live.drain(&mut Script([Event::Spectrum(row)].into()));
                frame += 512;
            }
            let mut fresh = Screen::new().unwrap();
            // The last panel has a time of its own and goes on while the others are held.
            for (panel, projection) in shown.into_iter().enumerate() {
                let signal = live.seen(panel < 2);
                let strip = Strip::new(signal.timeline.end(), 48_000.0, WIDTH);
                let ring = Arc::clone(signal.ring(projection, Layer::Stft));
                let (total, bins) = {
                    let ring = ring.lock().unwrap();
                    (ring.total(), ring.bins())
                };
                let paint = HistoryPaint {
                    panel: panel as PanelId + 1,
                    strip: 0,
                    ring,
                    side: None,
                    total,
                    columns: signal.columns(projection, Layer::Stft, &strip).0,
                    scan: scan([0.0, bins as f32], bins),
                    view: view(),
                    refused: false,
                    window: (Context::default(), ViewportId::ROOT),
                };
                assert_eq!(
                    screen.draw(&paint),
                    fresh.draw(&paint),
                    "{step}, {projection:?}"
                );
            }
            let gpu: &Gpu = screen.resources.get().unwrap();
            let gone = |it: &&HistoryTexture| it.ring.strong_count() == 0;
            assert_eq!(gpu.histories.iter().filter(gone).count(), 0, "{step}");
            assert!(gpu.histories.len() <= 10 && gpu.panels.len() <= 3);
        }
    }

    #[test]
    fn a_failed_attempt_leaves_the_device_working() {
        // The one that computes on the processor, so that no card has to be full for this.
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds {
                for_resource_creation: Some(100),
                for_device_loss: None,
            },
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapters = block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
        let is_cpu = |it: &wgpu::Adapter| it.get_info().device_type == wgpu::DeviceType::Cpu;
        let Some(adapter) = adapters.into_iter().find(is_cpu) else {
            eprintln!("skipped: no Vulkan on the processor");
            return;
        };
        let descriptor = wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        };
        let (device, queue) = block_on(adapter.request_device(&descriptor)).unwrap();
        let lost = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&lost);
        device.set_device_lost_callback(move |_, _| flag.store(true, Relaxed));
        // 1 TiB, which is refused before anything is reserved.
        let side = device.limits().max_texture_dimension_2d.min(16_384);
        let large = || {
            device.create_texture(&wgpu::TextureDescriptor {
                size: wgpu::Extent3d {
                    depth_or_array_layers: 256,
                    ..extent(side, side)
                },
                format: wgpu::TextureFormat::Rgba32Uint,
                usage: wgpu::TextureUsages::COPY_DST,
                ..texture_defaults()
            })
        };
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        drop(large());
        let error = block_on(memory.pop());
        assert!(
            matches!(error, Some(wgpu::Error::OutOfMemory { .. })),
            "{error:?}"
        );
        assert!(attempt(&device, large).is_none());
        assert!(attempt(&device, || uniform::<HistoryView>(&device)).is_some());
        queue.submit([]);
        assert!(!lost.load(Relaxed));
    }

    #[test]
    fn a_held_picture_is_the_same_whenever_the_card_gets_it() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let level = |row: usize| [-100.0 + (row * 37 % 97) as f32; BINS];
        // Before and after the ring is full.
        for rows in [500, HISTORY + 700] {
            // Rows that the card did not have when the picture was held, and those that it got
            // of the running one before it had to draw the held one.
            for (late, more) in [(0, 0), (30, 0), (0, 3), (0, 900), (200, HISTORY + 10)] {
                let mut live = History::new(BINS);
                (0..rows - late).for_each(|row| live.push(&level(row)));
                screen.draw(&live.picture(1.0, 0.0, view()));
                (rows - late..rows).for_each(|row| live.push(&level(row)));
                let held = live.hold();
                if more > 0 {
                    (0..more).for_each(|row| live.push(&level(row + 11)));
                    screen.draw(&live.picture(1.0, 0.0, view()));
                }
                // Drawn from the beginning by a card that knows nothing.
                let mut fresh = Screen::new().unwrap();
                // The oldest rows that a picture still shows.
                let oldest = rows.min(crate::time::KEPT as usize) - WIDTH;
                for lag in [0, 40, 1000, oldest].map(|lag| lag.min(oldest)) {
                    let picture = || held.picture(1.0, lag as f64, view());
                    let what = format!("{rows} rows, {late} late, {more} more, lag {lag}");
                    assert_eq!(screen.draw(&picture()), fresh.draw(&picture()), "{what}");
                }
            }
        }
    }

    /// `cargo test --release -p klangbild holding_takes -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement, not a check"]
    fn how_long_holding_takes_with_five_channels() {
        use std::time::Instant;

        use klangbild_core::{Channels, Event, Projection};

        use crate::{
            live::{
                Live,
                tests::{row_of, running},
            },
            panels::tests::Script,
        };

        let Some(mut screen) = Screen::new() else {
            panic!("no Vulkan device");
        };
        for (fft_size, seconds) in [(2048, 12.0), (8192, 12.0), (8192, 40.0)] {
            let mut live = Live::new();
            live.want(&asked(&Projection::ALL));
            let mut frame = 100_000;
            let mut play = |live: &mut Live, rows: usize| {
                let rows = (0..rows).map(|_| {
                    let mut row = row_of(1, frame, &Projection::ALL.map(|it| (it, -20.0)));
                    row.fft_size = fft_size;
                    for spectrum in &mut row.spectra {
                        spectrum.stft_db = vec![-20.0; fft_size / 2 + 1].into();
                    }
                    frame += 512;
                    Event::Spectrum(row)
                });
                let start = Instant::now();
                live.drain(&mut Script(rows.collect()));
                start.elapsed()
            };
            live.drain(&mut Script(
                [running("output:1.5", 1, Channels::Stereo)].into(),
            ));
            for _ in 0..HISTORY / 64 + 1 {
                play(&mut live, 64);
            }
            let mut draw = |live: &Live, linked: bool| {
                let signal = live.seen(linked);
                let encoder = Default::default();
                let mut encoder = screen.device.create_command_encoder(&encoder);
                let strip = Strip::new(signal.timeline.end(), seconds * 48_000.0, 1000);
                let area = ScreenDescriptor {
                    size_in_pixels: [1000, 200],
                    pixels_per_point: 1.0,
                };
                let start = Instant::now();
                for (panel, projection) in (1..).zip(Projection::ALL) {
                    let ring = Arc::clone(signal.ring(projection, Layer::Stft));
                    let (total, bins) = {
                        let ring = ring.lock().unwrap();
                        (ring.total(), ring.bins())
                    };
                    let paint = HistoryPaint {
                        panel,
                        strip: 0,
                        total,
                        ring,
                        side: None,
                        columns: signal.columns(projection, Layer::Stft, &strip).0,
                        scan: scan([0.0, bins as f32], bins),
                        view: view(),
                        refused: false,
                        window: (Context::default(), ViewportId::ROOT),
                    };
                    let resources = &mut screen.resources;
                    paint.prepare(
                        &screen.device,
                        &screen.queue,
                        &area,
                        &mut encoder,
                        resources,
                    );
                }
                screen.queue.submit([encoder.finish()]);
                let took = start.elapsed();
                screen
                    .device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .unwrap();
                (took, start.elapsed())
            };
            println!("FFT {fft_size}, {seconds} s, five channels");
            println!("  first picture: {:.1?}", draw(&live, true));
            play(&mut live, 2);
            println!("  next picture: {:.1?}", draw(&live, true));
            for held_for in [2, 1000, HISTORY] {
                let start = Instant::now();
                assert!(live.freeze());
                let froze = start.elapsed();
                let first = draw(&live, true);
                let wrote = play(&mut live, 2);
                println!("  freeze {froze:.1?}, picture {first:.1?}, next rows {wrote:.1?}");
                play(&mut live, held_for);
                let start = Instant::now();
                live.resume();
                let resumed = start.elapsed();
                let picture = draw(&live, true);
                println!("  after {held_for} rows: resume {resumed:.1?}, picture {picture:.1?}");
            }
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
                let mut paint = history.picture(rows_per_px, 0.37, view());
                paint.scan = scan([low, high], BINS);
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
                history
                    .timeline
                    .push(Series::Main, Moment { era, frame }, row.lost);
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
                    let columns =
                        history.timeline.columns(Series::Main, &strip)[first..drawn].to_vec();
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
            let mut paint = history.picture(1.0, 0.0, view());
            paint.scan = scan([low, high], BINS);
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
            let mut paint = history.picture(rows_per_px, 0.0, view());
            paint.scan = scan([bin, bin], 3);
            let peak = read(&paint, x, 4.5);
            let note = peak.note().map(|note| format!(", {note}"));
            peak.text("dBFS") + &note.unwrap_or_default()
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

    /// Bins with nothing in them but one loud one, in every row.
    fn one_bin(bin: usize) -> History {
        let mut history = History::new(BINS);
        for _ in 0..WIDTH {
            let mut levels = [-80.0; BINS];
            levels[bin] = -5.0;
            history.push(&levels);
        }
        history
    }

    #[test]
    fn a_loud_bin_is_as_bright_as_it_is_at_every_zoom() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let history = one_bin(30);
        let silent = History::new(BINS);
        for _ in 0..WIDTH {
            silent.ring.lock().unwrap().push(&[-110.0; BINS]);
        }
        let mut faults = Vec::new();
        for blend in [0.0, 1.0] {
            let draw = |screen: &mut Screen, history: &History, axis| {
                let mut paint = history.picture(1.0, 0.0, view());
                paint.scan = scan(axis, BINS);
                paint.view.blend[0] = blend;
                paint.side = (blend == 1.0).then(|| Arc::clone(&silent.ring));
                let pixels = screen.draw(&paint);
                // The pointer reads the same.
                let ring = paint.ring.lock().unwrap();
                let read = |y| {
                    let peak = if blend == 1.0 {
                        let side = silent.ring.lock().unwrap();
                        paint
                            .scan
                            .read_pair(&ring, &side, &paint.columns, [8, y])
                            .peak
                    } else {
                        paint.scan.read(&ring, &paint.columns, [8, y]).peak
                    };
                    peak.level.unwrap()
                };
                let level = (0..HEIGHT).map(read).fold(f32::MIN, f32::max);
                let brightest = (0..HEIGHT).map(|y| pixels[y * WIDTH + 8]).max();
                (brightest.unwrap(), level)
            };
            // So large that a pixel is on the bin itself.
            let (bright, level) = draw(&mut screen, &history, [29.98, 30.02]);
            for bins_per_px in [0.05, 0.3, 0.5, 0.75, 0.95, 0.999, 1.0, 1.01, 1.7, 3.0] {
                for phase in 0..20 {
                    let low = 30.0 - bins_per_px * (3.0 + phase as f32 / 20.0);
                    let axis = [low, low + bins_per_px * HEIGHT as f32];
                    let (brightest, read) = draw(&mut screen, &history, axis);
                    if brightest + 2 < bright || (read - level).abs() > 0.1 {
                        faults.push((blend, bins_per_px, phase, brightest, bright, read));
                    }
                }
            }
        }
        let worst = faults.iter().min_by(|a, b| a.5.total_cmp(&b.5));
        assert!(
            faults.is_empty(),
            "{} of 400: worst {worst:?}",
            faults.len()
        );
    }

    /// `cargo test --release -p klangbild drawing_takes -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement, not a check"]
    fn drawing_takes() {
        const TIMES: u32 = 200;
        let mut screen = Screen::new().unwrap();
        println!("{:?}", screen.device.adapter_info().name);
        for (bins, height) in [(1025, 900), (4097, 900), (4097, 1800)] {
            for axis in [
                FrequencyAxis::Log {
                    min: 30.0,
                    max: 20_000.0,
                },
                FrequencyAxis::Mel {
                    min: 30.0,
                    max: 20_000.0,
                },
            ] {
                let kind = Bins {
                    axis,
                    count: bins,
                    fft: 2 * (bins - 1),
                    rate: 48_000,
                };
                let start = std::time::Instant::now();
                (0..100).for_each(|_| drop(std::hint::black_box(Scan::new(kind, height))));
                let took = start.elapsed().as_secs_f64() * 10.0;
                println!("the table for {height} lines, {axis:?}: {took:.3} ms");
            }
        }
        for bins in [1025, 4097] {
            let (mut mid, mut side) = (History::new(bins), History::new(bins));
            for row in 0..HISTORY {
                let levels = |by: usize| {
                    let level = |bin: usize| -90.0 + ((row * 7 + bin * by) % 80) as f32;
                    (0..bins).map(level).collect::<Vec<_>>()
                };
                mid.push(&levels(13));
                side.push(&levels(29));
            }
            for (size, seconds) in [
                ([1440_u32, 900], 12.0),
                ([1440, 900], 40.0),
                ([180, 96], 12.0),
            ] {
                for (blend, tilt) in [(0.0, 0.0), (0.0, 0.03), (1.0, 0.0), (1.0, 0.03)] {
                    let view = HistoryView {
                        tilt,
                        contrast: if tilt == 0.0 { 1.0 } else { 0.5 },
                        size: size.map(|it| it as f32),
                        blend: [blend, 0.0],
                        ..view()
                    };
                    let strip =
                        Strip::new(mid.timeline.end(), seconds * 48_000.0, size[0] as usize);
                    let kind = Bins {
                        axis: FrequencyAxis::Log {
                            min: 30.0,
                            max: 20_000.0,
                        },
                        count: bins,
                        fft: 2 * (bins - 1),
                        rate: 48_000,
                    };
                    let paint = HistoryPaint {
                        scan: Arc::new(Scan::new(kind, size[1] as usize)),
                        columns: mid.timeline.columns(Series::Main, &strip),
                        side: (blend == 1.0).then(|| Arc::clone(&side.ring)),
                        ..mid.picture(1.0, 0.0, view)
                    };
                    let took = screen.time(&paint, size, TIMES);
                    let mapped = if tilt == 0.0 {
                        ""
                    } else {
                        ", tilt and contrast"
                    };
                    println!(
                        "{bins} bins, {size:?}, {seconds} s, blend {blend}{mapped}: {took:.3} ms"
                    );
                }
            }
        }
    }

    #[test]
    fn a_loud_hop_is_as_bright_as_it_is_at_every_zoom() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let rows = 40 * WIDTH;
        let (quiet, silent) = (history(rows, usize::MAX, None), {
            let mut silent = History::new(BINS);
            (0..rows).for_each(|_| silent.push(&[-110.0; BINS]));
            silent
        });
        for blend in [0.0, 1.0] {
            for per_px in [0.04, 0.3, 0.7, 0.99, 1.0, 1.3, 5.0, 23.0, 39.9] {
                for phase in 0..12 {
                    let back = (per_px * 7.0) as usize + phase;
                    let special = history(rows, rows - 1 - back, Some(33));
                    // Its centre is some pixels away from the edge.
                    let lag = (back as f64 + 0.5 - per_px * 7.3).max(0.0);
                    let mut draw = |history: &History| {
                        let mut paint = history.picture(per_px, lag, view());
                        paint.view.blend[0] = blend;
                        paint.side = (blend == 1.0).then(|| Arc::clone(&silent.ring));
                        screen.draw(&paint).into_iter().max().unwrap()
                    };
                    // The same one, but in every row.
                    let mut all = History::new(BINS);
                    for _ in 0..rows {
                        let mut levels = [-80.0; BINS];
                        levels[33] = -5.0;
                        all.push(&levels);
                    }
                    let (bright, dark) = (draw(&all), draw(&quiet));
                    let found = draw(&special);
                    assert!(bright > dark + 100, "{bright} {dark}");
                    assert!(
                        found + 2 >= bright,
                        "{blend} {per_px} {phase}: {found} of {bright}"
                    );
                }
            }
        }
    }

    /// The real shader for tests of whole pictures, with nothing but levels in them.
    pub struct Picture(Screen);

    impl Picture {
        pub const SIZE: [usize; 2] = [WIDTH, HEIGHT];

        pub fn new() -> Option<Self> {
            Screen::new().map(Self)
        }

        /// For each pixel the level that can be read there, the share of Side, and its colour.
        pub fn draw(
            &mut self,
            view: HistoryView,
            scan: Scan,
            bins: usize,
            level: impl Fn(usize, usize) -> f32,
        ) -> Vec<(f32, Option<f32>, [u8; 3])> {
            let (mut own, mut side) = (History::new(bins), History::new(bins));
            for row in 0..WIDTH {
                own.push(&(0..bins).map(|bin| level(bin, row)).collect::<Vec<_>>());
                side.push(&(0..bins).map(|bin| level(bin + 3, row)).collect::<Vec<_>>());
            }
            let mut paint = own.picture(1.0, 0.0, view);
            paint.scan = Arc::new(scan);
            let is_blended = view.blend[0] == 1.0;
            paint.side = is_blended.then(|| Arc::clone(&side.ring));
            let pixels = self.0.draw_rgb(&paint);
            let (own, side) = (own.ring.lock().unwrap(), side.ring.lock().unwrap());
            let read = |(at, pixel): (usize, [u8; 3])| {
                let at = [at % WIDTH, at / WIDTH];
                if is_blended {
                    let read = paint.scan.read_pair(&own, &side, &paint.columns, at);
                    (read.peak.level.unwrap(), read.side_fraction, pixel)
                } else {
                    let read = paint.scan.read(&own, &paint.columns, at).peak;
                    (read.level.unwrap(), None, pixel)
                }
            };
            pixels.into_iter().enumerate().map(read).collect()
        }
    }

    #[test]
    fn local_stacked_history_strips_keep_distinct_pixels_on_one_gpu_ring() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let mut history = History::new(BINS);
        for row in 0..2 * WIDTH {
            let mut power = [-90.0; BINS];
            if row == 3 {
                power[9] = -12.0;
            }
            if row == WIDTH + 11 {
                power[43] = -3.0;
            }
            history.push(&power);
        }
        let mut previous = history.picture(1.0, WIDTH as f64, view());
        let mut current = history.picture(1.0, 0.0, view());
        previous.strip = 1;
        current.strip = 2;
        let before = screen.draw_rgb(&previous);
        let now = screen.draw_rgb(&current);
        assert_ne!(before, now);
        assert_eq!(screen.draw_rgb_after(&previous, &[&current]), before);
        assert_eq!(screen.draw_rgb_after(&current, &[&previous]), now);
        assert_eq!(screen.resources.get::<Gpu>().unwrap().histories.len(), 1);
        // Negative control: if both callbacks used the same slot, the later prepare would replace
        // the earlier callback's column lookup even though both still use the same history ring.
        current.strip = previous.strip;
        assert_eq!(screen.draw_rgb_after(&previous, &[&current]), now);
    }

    #[test]
    fn missing_data_looks_the_same_whatever_the_colours_are() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        // A lost row, bins without data, and the time after the end.
        let mut history = History::new(BINS);
        for row in 0..WIDTH {
            if row == 5 {
                history.lose(HOP);
                continue;
            }
            let supported: Vec<_> = (0..BINS).map(|bin| bin > 20).collect();
            history.push_supported(&[-30.0; BINS], &supported);
        }
        let mut draw = |contrast, tilt| {
            let view = HistoryView {
                tilt,
                contrast,
                ..view()
            };
            let mut paint = history.picture(1.0, -2.0, view);
            // Around 1 kHz, so that a tilt has an effect up and down.
            let kind = Bins {
                axis: FrequencyAxis::Linear {
                    min: 0.0,
                    max: 4000.0,
                },
                count: BINS,
                fft: BINS,
                rate: 4000,
            };
            paint.scan = Arc::new(Scan::new(kind, HEIGHT));
            let ring = history.ring.lock().unwrap();
            let read = |at| {
                paint
                    .scan
                    .read(&ring, &paint.columns, [at % WIDTH, at / WIDTH])
            };
            let is_missing: Vec<_> = (0..WIDTH * HEIGHT)
                .map(|at| read(at).peak.level.is_none())
                .collect();
            drop(ring);
            (screen.draw_rgb(&paint), is_missing)
        };
        let (usual, is_missing) = draw(1.0, 0.0);
        assert!(is_missing.iter().filter(|it| **it).count() > 2 * HEIGHT);
        for (contrast, tilt) in [(0.5, 0.03), (2.0, -0.03), (0.5, -0.03), (1.0, 0.03)] {
            let (pixels, _) = draw(contrast, tilt);
            let mut changed = 0;
            for (at, is_missing) in is_missing.iter().enumerate() {
                if *is_missing {
                    assert_eq!(pixels[at], usual[at], "{contrast} {tilt} at {at}");
                } else {
                    changed += usize::from(pixels[at] != usual[at]);
                }
            }
            assert!(changed > 20, "{contrast} {tilt}: {changed}");
        }
    }

    #[test]
    fn pairs_that_are_equally_loud_are_decided_as_the_pointer_does() {
        let Some(mut screen) = Screen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        // Mid alone and Side alone take turns, by bin and by row, with the same power. Then levels
        // of all kinds, of which some are equal only as sums.
        let levels: [fn(usize, usize) -> [f32; 2]; 3] = [
            |row, bin| {
                if (row + bin) % 2 == 0 {
                    [-10.0, -110.0]
                } else {
                    [-110.0, -10.0]
                }
            },
            |row, bin| {
                if row / 3 % 2 == 0 && bin % 3 > 0 {
                    [-10.0, -30.0]
                } else {
                    [-30.0, -10.0]
                }
            },
            |row, bin| {
                [(row * 7 + bin * 13) % 5, (row * 11 + bin * 3) % 5].map(|it| -10.0 - it as f32)
            },
        ];
        let (mut checked, mut worst) = (0, 0.0_f32);
        for level in levels {
            let (mut mid, mut side) = (History::new(BINS), History::new(BINS));
            for row in 0..400 {
                mid.push(&(0..BINS).map(|bin| level(row, bin)[0]).collect::<Vec<_>>());
                side.push(&(0..BINS).map(|bin| level(row, bin)[1]).collect::<Vec<_>>());
            }
            for per_px in [0.09, 0.5, 1.0, 2.6, 17.0] {
                for (low, wide) in [
                    (0.0, 60.0),
                    (3.3, 41.7),
                    (10.0, 8.0),
                    (10.25, 4.0),
                    (7.1, 0.9),
                ] {
                    let mut paint = mid.picture(per_px, 1.3, view());
                    paint.view.blend = [1.0, 0.0];
                    paint.side = Some(Arc::clone(&side.ring));
                    paint.scan = scan([low, low + wide], BINS);
                    let pixels = screen.draw_rgb(&paint);
                    let (mid, side) = (mid.ring.lock().unwrap(), side.ring.lock().unwrap());
                    for (at, pixel) in pixels.into_iter().enumerate() {
                        let at = [at % WIDTH, at / WIDTH];
                        let read = paint.scan.read_pair(&mid, &side, &paint.columns, at);
                        let unit = (read.peak.level.unwrap() + 100.0) / 100.0;
                        let expected = mid_side_colour(read.side_fraction.unwrap(), unit, false);
                        for (is, expected) in pixel.into_iter().zip(expected) {
                            worst = worst.max((f32::from(is) - expected * 255.0).abs());
                        }
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked == 3 * 25 * WIDTH * HEIGHT && worst < 1.5, "{worst}");
    }

    #[test]
    fn of_equal_levels_it_is_always_the_earliest_row_and_the_lowest_bin() {
        let (mut mid, mut side) = (History::new(BINS), History::new(BINS));
        for row in 0..4 * WIDTH {
            // Mid and Side change places, so that the pairs are equal only as sums.
            let is_even = row % 2 == 0;
            let [a, b] = if is_even {
                [-10.0, -30.0]
            } else {
                [-30.0, -10.0]
            };
            mid.push(&[a; BINS]);
            side.push(&[b; BINS]);
        }
        let mut paint = mid.picture(4.0, 0.0, view());
        paint.scan = scan([0.0, 4.0 * HEIGHT as f32], BINS);
        let (own, other) = (mid.ring.lock().unwrap(), side.ring.lock().unwrap());
        let mut checked = 0;
        for x in 1..WIDTH - 1 {
            for y in 0..HEIGHT {
                let line = paint.scan.line(y);
                if line.own().is_empty() {
                    continue;
                }
                // The other way round it is the first row in which Mid is the louder one.
                let first = (0..paint.columns[x].count).find(|after| {
                    own.stored((paint.columns[x].first + after) % SLOTS, 0)
                        > other.stored((paint.columns[x].first + after) % SLOTS, 0)
                });
                let read = paint
                    .scan
                    .read(&own, &paint.columns, [x, y])
                    .source
                    .unwrap();
                assert_eq!(
                    (read.row, read.bins),
                    (first, [line.own().start; 2]),
                    "{x} {y}"
                );
                let read = paint.scan.read_pair(&own, &other, &paint.columns, [x, y]);
                let read = read.source.unwrap();
                assert_eq!(
                    (read.row, read.bins),
                    (Some(0), [line.own().start; 2]),
                    "{x} {y}"
                );
                checked += 1;
            }
        }
        assert!(checked > 20, "{checked}");
    }
}
