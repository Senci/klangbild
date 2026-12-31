---
title: Rendering and interface
type: concept
updated: 2026-12-31
sources:
  - docs/research/rendering.md
  - docs/research/signal.md
---

# Rendering and interface

Implemented in `crates/klangbild`. Open points are in [status](status.md); which file does what is in [architecture](../architecture.md).

## Structure

- egui handles layout, text and controls. wgpu shaders draw the signals inside the panels.
- **Windows:** detached panels are system windows sharing one GPU device; see [user experience](ux.md). This replaces the research's in-window-only floating.
- **Theme:** `System`, `Light` or `Dark`. System follows the desktop portal's `color-scheme` live. On Hyprland a backend such as the GTK portal must supply it, so handle its absence.
- **Workspace:** versioned JSON under `$XDG_CONFIG_HOME/klangbild/`. Validate on load, write through a temporary file, keep unreadable files. Failed saves are shown and tried again.

## Time axis and history

- **Time axis:** `time.rs` counts samples from the stamps; rows are only storage. Sources are separated by a border without time. Losses, unanalysed and expired parts are kept apart.
- **Pixel columns:** `Strip` divides the picture in whole samples. Picture, pointer, ruler, keys and marks all ask it. A column on a border has no level and no moment, every kept row is in the column of its centre, and a moment outside the picture has no reading.
- **Edges:** the side margins of a plot depend only on its width.
- **Freeze:** holds a snapshot of the picture while the history keeps running. Resuming returns to the live edge without an invented gap.
- **Two series:** the main rows and the bass rows share one time axis, but each has its own rows, rings, gaps and pending edge. A new FFT size drops only the main rows; the bass and the waveform stay. The end of the known audio comes from the FFT size that a row declares, never from the number of its bins, because a row can be without spectra.
- **Channel histories:** one time axis, and one ring of rows for each channel that an open panel uses. Rings consist of blocks that a held picture shares until they change, and its texture is copied on the card, so freezing copies nothing in the app.
- **Wheel:** `wheel.rs` smooths each window by itself, because egui's smoothing cannot be cancelled.

## Pictures

- **Spectrogram:** a ring texture on the GPU. Upload only new rows; scrolling changes an offset. Never re-upload the full texture.
- **Pixels and bins:** `render/scan.rs` works out once, in double precision, which bins each line of pixels shows. Shader, pointer and blend take it from there, because two calculations of the same formula round differently. Every bin is in one line only; one exactly between two lines is in the upper one, and both ends of the range are included. A line never shows less than its own bins. Of equal levels the earliest row wins, then the lowest bin. The table is rebuilt only when range, scale, height, FFT size or rate change.
- **Mid + Side spectrogram:** an optional per-panel blend reuses the Mid and Side ring textures, including held copies; there is no combined history or new FFT. Pair coverage is the intersection of analysed row ranges. At each bin and time, brightness uses the stereo-equivalent mean of the two linear powers, using the [projection normalization](../research/signal.md#projections). Hue goes from blue Mid through neutral equal power to amber Side, with fixed luminance across hues. Compressed pixels retain the pair with the strongest combined power, never independently chosen component maxima; enlarged pixels interpolate paired linear powers. Hover repeats those steps and gives the combined level, both component levels and approximate Side share. At the storage floor balance is undefined. Mono uses its own level in neutral, explicitly without M/S. Missing pairs remain missing. Synthetic tests cover calibration, missing/mono coverage, hover/accessibility, and offscreen Vulkan shader/hover agreement in both themes, compression, interpolation, ring wrap and freeze. Real-desktop performance and screen-reader operation remain **Unverified**.
- **Contrast and tilt:** they change the place in the palette, never a level. Neutral values leave every pixel as it was.
- **Palettes:** quiet levels recede into the background in both themes; the default range is -90 to 0 dBFS.
- Signal colours stay calibrated and separate from interface colours. Never rely on colour alone.
- **Late pictures:** a pass names the rows it needs. Rows overwritten before the upload are drawn as expired, never as other data.
- **Card out of memory:** the panel says so and tries again; the app goes on. This is noted per panel, because panels that share a history have textures of their own.

## Curves

- **Traces:** anti-aliased segments. Afterglow uses two targets that decay by elapsed time, not by frame count.
- **Waveform:** the engine sends extremes and RMS in blocks of up to 32 samples, only while a waveform panel is open. A column shows the extremes of all blocks that touch it, so no peak is lost, but a peak can also show in the next column, and in up to four at one second across a very wide panel. 40 s take 5 MiB. Each lane's reading bounds its absolute peak by the earliest contributing block that reaches that value, using the whole block and rounding the time endpoints outwards. A block can extend past the column. Exact peak timing would require the engine to publish the extremum's sample offset for each projection. While running, the linked cursor line can be about 2 px off; frozen it is exact for the cursor time, not the peak.
- **Spectrum graph:** worked out from the stored rows of the spectrogram, so both agree at every moment and channel. Each pixel shows its strongest bin, for every curve. One list of whole-pixel edges serves drawing and reading. The mean and the maximum use the rows whose centre is less than 500 ms or 1 s old: 44 and 87 rows at 44.1 kHz, where the design's rounding gives 43 and 86. One panel takes about 0.6 ms per frame on the builder's machine, four at FFT 8192 about 1.5 ms.

## Frames

- **Repaint:** only windows that show something that changed. A frozen or idle window requests no frames.
- **Bounded frames:** ticks and bars per frame are capped, whatever the panel size. Every new panel joins the test that paints all panels at many sizes.
- **Tests of picture and pointer** compare the same pixel, not the loudest of its neighbours: that hid swapped pixels.

## Pitfalls

- egui, egui_dock and wgpu versions must match; see [decisions](decisions.md).
- egui/eframe 0.38.1 has bugs with several windows. Two are worked around in the app: a crash when a window closes, and input from a hidden main window reaching another one. One remains: a detached window can lose input when its redraw is more than 250 ms late. Recheck when upgrading.
- winit 0.30 has no file drop on native Wayland; files are opened with `Ctrl+O` or a path.
- Virtual screens may pace vsync at about 1 fps; use `--no-vsync` there.
- Apply the display scale exactly once when sizing GPU targets.

Details and links: [rendering research](../research/rendering.md). What the values mean: [measurements](measurements.md).
