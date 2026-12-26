//! GPU drawing of the signals, inside egui's render pass.
//!
//! All windows share one device and one [`Gpu`]. Resources are keyed by panel.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use eframe::{
    egui::{Color32, PaintCallback, PaintCallbackInfo, Rect, Theme},
    egui_wgpu::{self, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor},
};
use wgpu::util::DeviceExt as _;

use crate::{
    layout::PanelId,
    live::{HISTORY, Ring},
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
        generation: u32,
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
    stft: Option<HistoryTexture>,
    mel: Option<HistoryTexture>,
    panels: HashMap<PanelId, PanelResources>,
}

impl Gpu {
    /// Creates the pipelines and hands them to egui's renderer, which all windows share.
    pub fn install(state: &RenderState) {
        let gpu = Self::new(&state.device, &state.queue, state.target_format);
        state.renderer.write().callback_resources.insert(gpu);
    }

    /// Frees what closed panels used.
    pub fn retain(state: &RenderState, panels: &HashSet<PanelId>) {
        let mut renderer = state.renderer.write();
        if let Some(gpu) = renderer.callback_resources.get_mut::<Self>() {
            gpu.panels.retain(|id, _| panels.contains(id));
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
            stft: None,
            mel: None,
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
    ring: Arc<Mutex<Ring>>,
    view: HistoryView,
}

pub fn history(
    rect: Rect,
    panel: PanelId,
    source: Source,
    ring: &Arc<Mutex<Ring>>,
    view: HistoryView,
) -> PaintCallback {
    let ring = Arc::clone(ring);
    egui_wgpu::Callback::new_paint_callback(
        rect,
        HistoryPaint {
            panel,
            source,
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
        {
            let ring = self.ring.lock().expect("never poisoned");
            HistoryTexture::sync(slot, &ring, device, queue);
        }
        let texture = slot.as_ref().expect("just synced");
        let current = match gpu.panels.get(&self.panel) {
            Some(PanelResources::History { generation, .. }) => *generation == texture.generation,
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
                generation: texture.generation,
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
