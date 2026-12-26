# Klangbild rendering decision · 2026-12-26

**Use eframe/egui 0.38.1, egui_dock 0.23.0 and egui-wgpu on wgpu 30.0.2 (Vulkan/WGSL).** One native Wayland window, one shared device and queue. Let egui lay out, label and clip panels; let shaders draw the signal. Do not turn sample streams into widgets or add a second vector renderer.

The deciding combination is a [clipped render-pass hook with a preparation stage][callback], [serializable, draggable split/tab trees][dock] and [AccessKit integration][access]. The cost is rebuilding immediate-mode UI on active frames, designing our own visual language and coordinating breaking upgrades. The alternative with the closest GPU fit is iced; its [accessibility work is still open][iced-a11y], and a pane grid alone is not our tab workspace.

## Evidence and lock boundary

Checked crates.io release records (links on names; publication dates UTC, not commit dates), GitHub releases/source and versioned API docs. Last column links to GitHub repository metadata: `pushed_at` snapshot, UTC, all unarchived. This indicates activity, not a maintenance guarantee. **M/A** = MIT OR Apache-2.0; **A** = Apache-2.0. Versions below are current stable unless qualified.

| Package | Version · published | License | Last push |
|---|---|---|---|
| [egui](https://crates.io/api/v1/crates/egui/0.38.1), [eframe](https://crates.io/api/v1/crates/eframe/0.38.1), [egui-wgpu](https://crates.io/api/v1/crates/egui-wgpu/0.38.1), [egui-winit](https://crates.io/api/v1/crates/egui-winit/0.38.1) | [0.38.1](https://github.com/emilk/egui/releases/tag/0.38.1) · 2026-12-15 | M/A | [12-18](https://api.github.com/repos/emilk/egui) |
| [egui_dock](https://crates.io/api/v1/crates/egui_dock/0.23.0) | 0.23.0 · 2026-12-02 | MIT | [12-02](https://api.github.com/repos/anhosh/egui_dock) |
| [wgpu](https://crates.io/api/v1/crates/wgpu/31.0.1) | [31.0.1](https://github.com/gfx-rs/wgpu/releases/tag/v31.0.1) · 2026-12-05 | M/A | [12-26](https://api.github.com/repos/gfx-rs/wgpu) |
| [wgpu](https://crates.io/api/v1/crates/wgpu/30.0.2), [naga](https://crates.io/api/v1/crates/naga/30.0.2) (selected line) | [30.0.2](https://github.com/gfx-rs/wgpu/releases/tag/v30.0.2) · 2026-11-12 | M/A | [12-26](https://api.github.com/repos/gfx-rs/wgpu) |
| [winit](https://crates.io/api/v1/crates/winit/0.30.13) | [0.30.13](https://github.com/rust-windowing/winit/releases/tag/v0.30.13) · 2026-03-02 | A | [12-22](https://api.github.com/repos/rust-windowing/winit) |
| [ashpd](https://crates.io/api/v1/crates/ashpd/0.14.3) | 0.14.3 · 2026-11-21 | MIT | [12-26](https://api.github.com/repos/bilelmoussaoui/ashpd) |
| [futures-lite](https://crates.io/api/v1/crates/futures-lite/2.7.0) | 2.7.0 · 2026-12-02 | M/A | [12-25](https://api.github.com/repos/smol-rs/futures-lite) |
| [serde](https://crates.io/api/v1/crates/serde/1.0.230) | 1.0.230 · 2026-12-08 | M/A | [12-24](https://api.github.com/repos/serde-rs/serde) |
| [serde_json](https://crates.io/api/v1/crates/serde_json/1.0.157) | 1.0.157 · 2026-12-07 | M/A | [12-07](https://api.github.com/repos/serde-rs/json) |
| [iced](https://crates.io/api/v1/crates/iced/0.14.0), [iced_wgpu](https://crates.io/api/v1/crates/iced_wgpu/0.14.0) | [0.14.0](https://github.com/iced-rs/iced/releases/tag/0.14.0) · 2025-12-07 | MIT | [12-23](https://api.github.com/repos/iced-rs/iced) |
| [gpui](https://crates.io/api/v1/crates/gpui/0.3.0), [gpui_platform_linux](https://crates.io/api/v1/crates/gpui_platform_linux/0.3.0) | 0.3.0 · 2026-12-09 | A | [12-26](https://api.github.com/repos/zed-industries/gpui) |
| [slint](https://crates.io/api/v1/crates/slint/1.19.1) | [1.19.1](https://github.com/slint-ui/slint/releases/tag/v1.19.1) · 2026-11-24 | GPL-3.0-only OR Slint Royalty-free 2.0 OR Slint Software 3.0 | [12-25](https://api.github.com/repos/slint-ui/slint) |
| [vello](https://crates.io/api/v1/crates/vello/0.12.1), [vello_gpu](https://crates.io/api/v1/crates/vello_gpu/0.5.0) | [0.12.1](https://github.com/linebender/vello/releases/tag/v0.12.1), 0.5.0 · 2026-12-07 | M/A | [12-21](https://api.github.com/repos/linebender/vello) |

### Exact direct dependencies built together

```toml
[dependencies]
eframe = { version = "=0.38.1", default-features = false, features = ["accesskit", "default_fonts", "wayland", "wgpu_no_default_features"] }
egui_dock = { version = "=0.23.0", features = ["serde"] }
wgpu = { version = "=30.0.2", default-features = false, features = ["std", "wgsl", "vulkan"] }
ashpd = { version = "=0.14.3", default-features = false, features = ["async-io", "settings"] }
futures-lite = "=2.7.0"
serde = { version = "=1.0.230", features = ["derive"] }
serde_json = "=1.0.157"

[build-dependencies] # spike: validate embedded WGSL before linking
naga = { version = "=30.0.2", features = ["wgsl-in"] }
```

Use `eframe::{egui, egui_wgpu}`. [egui-wgpu's manifest](https://docs.rs/crate/egui-wgpu/0.38.1/source/Cargo.toml) requires wgpu 30.0 and winit 0.30.13, not the newest [wgpu major][wgpu-policy]. [eframe features](https://docs.rs/crate/eframe/0.38.1/features) plus [explicit Vulkan](https://docs.rs/crate/wgpu/30.0.2/features) keep the GPU stack narrow. The locked Linux build resolved a single egui/egui-wgpu/egui-winit 0.38.1 family, one wgpu 30.0.2 and winit 0.30.13. Preserve the application lockfile and upgrade these together. Vulkan adapter availability is **UNVERIFIED**; report an actionable initialization error rather than silently switching renderers.

**Distribution:** I inspected `cargo tree --locked --offline -e normal,build --prefix none --format '{p} {l}'` on x86_64 Linux. No mandatory copyleft found in the selected graph. Choose Apache-2.0 for [self_cell](https://crates.io/api/v1/crates/self_cell/1.3.0) where offered alongside GPL; honor both licenses for [dpi](https://crates.io/api/v1/crates/dpi/0.1.2). Keep Klangbild MIT; ship third-party copyrights, applicable license texts and NOTICE material ([MIT](https://opensource.org/license/mit), [Apache §4](https://www.apache.org/licenses/LICENSE-2.0), [ISC](https://spdx.org/licenses/ISC.html), [Unicode](https://spdx.org/licenses/Unicode-3.0.html), [Zlib](https://spdx.org/licenses/Zlib.html)). [Bundled fonts](https://crates.io/api/v1/crates/epaint_default_fonts/0.38.1) also require [OFL](https://openfontlicense.org/open-font-license-official-text/) and [Ubuntu font](https://canonical.com/legal/font-licence) terms; distribute unmodified with notices, not as MIT assets. Recheck final packaged assets and lockfile before shipping; those are **UNVERIFIED**.

## Why this stack

These are integration assessments, not benchmarks. **UNVERIFIED for every candidate:** real Hz, jitter, idle CPU/GPU, mixed-DPI appearance and screen-reader behavior on Hyprland. The entries below compare supported mechanisms and what we would still have to build. “Ring” means the incremental upload described at the end; “trails” means an explicit two-target decay pass, not a toolkit effect.

| Candidate | Panel shader, scrolling history, AA + persistence | Native Wayland, fractional scale, idle policy | Text, controls, accessibility, API risk |
|---|---|---|---|
| **egui + egui_dock** | [Prepare + paint][callback] gives direct queue/encoder access then a [scissored viewport][renderer]. Ring sampled directly in the UI pass; only trails need offscreen targets. | [winit fractional events][fractional] → [egui points][scale]. [Wait when clean][idle]; repeated UI layout while live. | [Per-section shaping][text], [styleable controls][style] and [AccessKit][access]. Custom polish and plot semantics are ours. [Upstream expects breaks][egui]. |
| iced | [Shader](https://docs.rs/iced/0.14.0/iced/widget/shader/) + [Primitive](https://docs.rs/iced_wgpu/0.14.0/iced_wgpu/primitive/trait.Primitive.html) supports ring, direct draw or encoded AA/trail passes. Tied to [wgpu 27](https://docs.rs/crate/iced_wgpu/0.14.0/source/Cargo.toml). | [Wayland](https://docs.rs/crate/iced/0.14.0/features), [winit 0.30](https://docs.rs/crate/iced_winit/0.14.1/source/Cargo.toml) with [scale changes](https://docs.rs/crate/iced_winit/0.14.1/source/src/window/state.rs); [waits](https://docs.rs/crate/iced_winit/0.14.1/source/src/lib.rs) without redraw requests. | [Advanced shaping](https://docs.rs/iced/0.14.0/iced/widget/text/enum.Shaping.html), [draggable PaneGrid](https://docs.rs/iced/0.14.0/iced/widget/pane_grid/struct.PaneGrid.html); add tab groups and persistence. [Experimental](https://github.com/iced-rs/iced/tree/0.14.0), [assistive technology gap][iced-a11y]. |
| GPUI | [Window](https://docs.rs/gpui/0.3.0/gpui/struct.Window.html) exposes path/image painting. [Surface painting is Apple-gated][gpui-paint]. Public Linux queue/encoder hook for a ring, custom AA and trails **UNVERIFIED**; do not assume one from internal wgpu use. | [Native fractional-scale handler and AccessKit Unix adapter][gpui-linux]. [Notify-driven views][gpui]; stop animation requests when idle. | [Cosmic text](https://docs.rs/crate/gpui_platform_linux/0.3.0/source/src/linux/platform.rs), [flex styling, pre-1.0 churn and no MSRV guarantee][gpui]. Attractive for bespoke controls; GPU boundary is the blocker. |
| Slint | [BeforeRendering → wgpu texture → Image](https://github.com/slint-ui/slint/tree/v1.19.1/examples/wgpu_texture) fits ring and AA/trails but adds a panel texture/composite. [wgpu-30 API explicitly unstable][slint-features] despite 1.x. | Select [winit/Wayland][slint-features]; [scale event](https://docs.rs/crate/i-slint-backend-winit/1.19.1/source/winitwindowadapter.rs), [idle wait and AccessKit](https://docs.rs/crate/i-slint-backend-winit/1.19.1/source/event_loop.rs). Stop continuous redraw. | [Styled text](https://docs.rs/slint/1.19.1/slint/) and [declarative widgets](https://github.com/slint-ui/slint/blob/v1.19.1/examples/gallery/gallery.slint). Desktop distribution possible with [specific attribution](https://github.com/slint-ui/slint/blob/v1.19.1/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md); avoid this added obligation and custom docking work. |
| winit + raw wgpu, with/without Vello | Own ring, passes, scissors and feedback. [Vello](https://docs.rs/vello/0.12.1/vello/) adds [area/MSAA paths](https://docs.rs/vello/0.12.1/vello/enum.AaConfig.html), not persistence. Both [compute](https://docs.rs/crate/vello/0.12.1/source/Cargo.toml) and [vello_gpu](https://docs.rs/crate/vello_gpu/0.5.0/source/Cargo.toml) use wgpu 30; standalone raw could use 31. | [winit Wayland][fractional]; own DPI math, [Wait](https://docs.rs/winit/0.30.13/winit/event_loop/enum.ControlFlow.html), invalidation and pacing. | Glyph drawing is not a UI: supply text layout, controls, docking, focus and [AT-SPI bridge][atspi]. [Compute renderer experimental, newer GPU renderer maturing](https://github.com/linebender/vello/tree/v0.12.1); [wgpu breaking cadence][wgpu-policy]. |

## Compile-only evidence

Scratch: a local scratch project (not part of the repository). Rust 1.99.0, edition 2024, Linux x86_64, dev profile with debug info off.

- `cargo build -j 3` produced a linked binary. After replacing a deprecated ID constructor, `cargo fmt --check && cargo build --locked --offline -j 3` exited **0**; final incremental build: `Finished dev profile [unoptimized] target(s) in 1.67s`. `file` identified an x86-64 ELF PIE. The sole final Cargo warning was the build script's explicit `scope.wgsl parsed and validated by Naga` ([validator](https://docs.rs/naga/30.0.2/naga/valid/struct.Validator.html)).
- `run_native` creates one root; `DockState::new(vec![1])` supplies one draggable Scope tab. `TabViewer::ui` schedules a clipped [callback](https://docs.rs/egui-wgpu/0.38.1/egui_wgpu/struct.Callback.html). One pipeline uses the actual target format and draws a full-panel triangle with a WGSL `fwidth`-smoothed sine trace. Portal stream and layout JSON helpers also type-checked; they were not invoked.
- No binary launch, window, GPU interaction or portal call. **UNVERIFIED:** runtime pipeline creation, visual output, dragging, JSON round-trip, live portal delivery and performance. The spike is not a streaming or persistence implementation.

## Workspace, appearance and frame policy

**Docking.** Use [DockArea + DockState<PanelId>][dock] with a stable numeric ID per instance, not a title or instrument type. Keep a separate registry of panel kind, source and view settings. Allow splits, tab reordering and in-window floating surfaces, not new OS windows. Disable plot scrollbars via [TabViewer](https://docs.rs/egui_dock/0.23.0/egui_dock/widgets/tab_viewer/trait.TabViewer.html). Offer keyboard commands for focus, move, split, close, reopen and reset; don't require dragging.

**Restore.** Store a versioned [JSON](https://docs.rs/serde_json/1.0.157/serde_json/) envelope in [`$XDG_CONFIG_HOME/klangbild/workspace.json`](https://specifications.freedesktop.org/basedir/latest/) (fallback `~/.config`). Include the [serde dock tree][dock-serde], dock schema version, panel registry, theme preference and zoom; exclude GPU handles and samples. Debounce saves after edits/drag end, write a sibling temporary file and rename; flush on clean exit. Validate schema, tree bounds, active indices, split ratios and unique IDs before use. Clamp floating rects to the new logical viewport. Migrate known versions; preserve unreadable files and offer a default layout. Test old fixtures before upgrading dock.

**System theme by default.** Persist `System | Light | Dark`, not the resolved color. Hyprland [ships `default=hyprland;gtk`](https://github.com/hyprwm/Hyprland/blob/v0.57.2/assets/hyprland-portals.conf); [XDPH's interface list](https://github.com/hyprwm/xdg-desktop-portal-hyprland/blob/main/hyprland.portal) omits Settings. A [GTK Settings backend](https://github.com/flatpak/xdg-desktop-portal-gtk/blob/main/src/settings.c) can supply it. Do not assume the user's backend exists or infer appearance from wallpaper.

1. On a cancellable worker, use [futures-lite block_on](https://docs.rs/futures-lite/2.7.0/futures_lite/future/fn.block_on.html) with [ashpd Settings](https://docs.rs/ashpd/0.14.3/ashpd/desktop/settings/struct.Settings.html). Subscribe via `receive_color_scheme_changed()` **before** `color_scheme()`; coalesce queued updates and re-read on startup races. [This version calls legacy `Read`](https://docs.rs/crate/ashpd/0.14.3/source/src/desktop/settings.rs), not `ReadOne`; handle errors.
2. [Portal spec](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Settings.html): `org.freedesktop.appearance` / `color-scheme`, `SettingChanged`; 1 dark, 2 light, 0/unknown no preference. Choose dark on no preference; retain last good result on disconnect, otherwise dark. Retry with capped backoff and resubscribe, never poll per frame.
3. Cache updates even during manual override. Only if the effective theme changes, wake the UI via [request_repaint][context], apply explicit Light/Dark with `set_theme` and refresh shader palette uniforms. Switching back to System uses the cached preference immediately.

**Polish.** Define paired [styles][style] with `set_style_of` [per theme][context]: graphite/porcelain surfaces, one teal action accent, separate amber warnings, visible focus outlines, aligned mono numeric readouts and restrained grid lines. Keep calibrated intensity colors independent of chrome. Pair color with symbols/values. Give plots [named roles and text summaries][access] for peak, correlation, clipping and cursor coordinates; throttle announcements separately from rendering.

**Wayland and refresh.** The locked tree also enables X11; [winit prefers Wayland when advertised](https://github.com/rust-windowing/winit/blob/v0.30.13/src/platform_impl/linux/mod.rs#L738-L772). Accept compositor sizing. Lay out in points; derive physical target extents from the same rounded edges as [PaintCallbackInfo](https://docs.rs/egui/0.38.1/egui/struct.PaintCallbackInfo.html), including zoom exactly once. Rebuild only size-dependent targets on scale/tiling changes; skip zero area. Keep [HIGH_THROUGHPUT: AutoVsync, desired latency 2](https://github.com/emilk/egui/blob/0.38.1/crates/egui-wgpu/src/lib.rs#L83-L100) initially; [present mode](https://docs.rs/wgpu/30.0.2/wgpu/enum.PresentMode.html) is not an FPS guarantee.

While visible and scrolling or decaying, request the next repaint, not a fixed 60 Hz timer. Coalesce producer wakes with a pending flag; clear then recheck for new data to avoid missed wakes. Suppress inactive tabs and known occlusion; after freeze or negligible trails, stop requesting frames and [let eframe wait][idle]. Test mixed 125/150% outputs, tiling during capture, stalled producers, idle wakeups and p99 CPU/GPU frame time against 6.94 ms at 144 Hz and 4.17 ms at 240 Hz. These are budgets, not results.

## Proposed modules and render data flow

```text
src/app.rs                 eframe lifecycle, visibility, repaint arbitration
src/ui/{dock,panels,style}.rs   workspace commands, controls, accessible summaries
src/platform/appearance.rs     portal worker + preference reducer
src/config/workspace.rs        schema, migrations, validated atomic save
src/analysis/bridge.rs         bounded timestamped batches + latest snapshots
src/render/{mod,history,trace}.rs  callback resources, rings, trail targets
src/render/shaders/{history,trace,decay}.wgsl
```

1. Audio callback → preallocated bounded queue → analysis worker. Never block audio on UI/GPU. Publish sequenced spectrum/pseudo-spectrum rows and timestamped XY/scope batches; use latest snapshots for scalar meters only. Track overruns and mark gaps, never silently compress missing time.
2. UI drains once per presented update into an immutable frame packet. Each visible tab schedules a callback. In [prepare][callback], keep pipelines and shared rings by source/analysis configuration and trail targets by panel ID; deduplicate uploads by sequence across tabs and repeated UI passes. Use the existing encoder and queue, not another device or a submit per panel.
3. **History:** allocate a persistent [`R16Uint`](https://docs.rs/wgpu/30.0.2/wgpu/enum.TextureFormat.html) texture, `COPY_DST | TEXTURE_BINDING`, width = bins, height = history slots. Quantize a fixed calibrated dB range, independent of display gain. Each new time column on screen is one contiguous texture **row**. Batch `k` new rows at `head` with [Queue::write_texture](https://docs.rs/wgpu/30.0.2/wgpu/struct.Queue.html#method.write_texture); split only at wrap. Set `head = (head + k) % capacity`. No history scroll-copy, CPU colorization or per-frame texture registration.
4. In `paint`, map screen X to age, Y to bin; newest row = `(head + capacity - 1) % capacity`. Wrap each valid age separately with [WGSL `textureLoad`](https://www.w3.org/TR/WGSL/), blank invalid history, interpolate by fractional audio time and apply a palette LUT. Between hops change only time uniforms. For 2,048 bins × 4,096 slots, four new rows cost **16 KiB vs 16 MiB** of payload. Resize changes mapping, not history. On overrun retain newest bounded rows and flag discontinuity; rebuild only on incompatible analysis format/device changes.
5. **Scope/goniometer:** upload new points, not raster images. Preserve extrema per physical X bucket for dense scopes; keep XY order for stereo. Expand segments to quads with round caps, compute distance coverage with [WGSL derivatives](https://www.w3.org/TR/WGSL/#fwidth). In `prepare`, decay linear intensity A → B by `exp(-Δt/τ)`, add only unseen time-weighted segments to B, then swap. Never sample the active attachment. Clear on discontinuity/resize; stop below a visibility threshold. In [paint][renderer], tone-map the result inside the panel, then draw egui cursors, ticks and labels above it.

[callback]: https://docs.rs/egui-wgpu/0.38.1/egui_wgpu/trait.CallbackTrait.html
[renderer]: https://github.com/emilk/egui/blob/0.38.1/crates/egui-wgpu/src/renderer.rs#L580-L689
[dock]: https://docs.rs/egui_dock/0.23.0/egui_dock/
[dock-serde]: https://docs.rs/crate/egui_dock/0.23.0/source/src/dock_state/mod.rs
[access]: https://github.com/emilk/egui/blob/0.38.1/docs/accessibility.md
[atspi]: https://github.com/AccessKit/accesskit#readme
[egui]: https://github.com/emilk/egui/tree/0.38.1
[text]: https://github.com/emilk/egui/blob/0.38.1/crates/epaint/src/text/text_layout_types.rs#L330-L332
[style]: https://docs.rs/egui/0.38.1/egui/style/struct.Style.html
[context]: https://docs.rs/egui/0.38.1/egui/struct.Context.html
[idle]: https://github.com/emilk/egui/blob/0.38.1/crates/eframe/src/native/run.rs#L296-L305
[scale]: https://github.com/emilk/egui/blob/0.38.1/crates/egui-winit/src/lib.rs#L383-L390
[fractional]: https://github.com/rust-windowing/winit/blob/v0.30.13/src/platform_impl/linux/wayland/types/wp_fractional_scaling.rs#L62-L75
[wgpu-policy]: https://github.com/gfx-rs/wgpu/tree/v31.0.1
[iced-a11y]: https://github.com/iced-rs/iced/issues/552
[gpui]: https://github.com/zed-industries/gpui/tree/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9
[gpui-paint]: https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui/src/window.rs#L6031-L6039
[gpui-linux]: https://docs.rs/crate/gpui_platform_linux/0.3.0/source/src/linux/wayland/window.rs
[slint-features]: https://github.com/slint-ui/slint/blob/v1.19.1/api/rs/slint/Cargo.toml
