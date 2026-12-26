---
title: Rendering and interface
type: concept
updated: 2026-12-26
sources:
  - docs/research/rendering.md
---

# Rendering and interface

Implemented in `crates/klangbild`. Open points are in [status](status.md).

- egui handles layout, text and controls. wgpu shaders draw the signals inside the panels.
- **Spectrogram:** a ring texture on the GPU. Upload only new rows; scrolling changes an offset. Never re-upload the full texture.
- **Traces:** anti-aliased segments. Afterglow uses two targets that decay by elapsed time, not by frame count.
- **Freeze:** holds a snapshot of the picture while the history keeps running. Resuming returns to the live edge without an invented gap.
- **Hover:** the pointer repeats the shader's steps, so it reads what is drawn. Change both together; a test compares them on Vulkan.
- **Palettes:** quiet levels recede into the background in both themes; the default range is -90 to 0 dBFS.
- **Repaint:** only windows that show something that changed. A frozen or idle window requests no frames.
- **Bounded frames:** ticks and bars per frame are capped, whatever the panel size. Every new panel joins the test that paints all panels at many sizes.
- **Windows:** detached panels are system windows sharing one GPU device; see [user experience](ux.md). This replaces the research's in-window-only floating.
- **Theme:** `System`, `Light` or `Dark`. System follows the desktop portal's `color-scheme` live. On Hyprland a backend such as the GTK portal must supply it, so handle its absence.
- **Workspace:** versioned JSON under `$XDG_CONFIG_HOME/klangbild/`. Validate on load, write through a temporary file, keep unreadable files. Failed saves are shown and tried again.
- Signal colours stay calibrated and separate from interface colours. Never rely on colour alone.

## Pitfalls

- egui, egui_dock and wgpu versions must match; see [decisions](decisions.md).
- egui/eframe 0.38.1 has bugs with several windows. Two are worked around in the app: a crash when a window closes, and input from a hidden main window reaching another one. One remains: a detached window can lose input when its redraw is more than 250 ms late. Recheck when upgrading.
- winit 0.30 has no file drop on native Wayland; files are opened with `Ctrl+O` or a path.
- Virtual screens may pace vsync at about 1 fps; use `--no-vsync` there.
- Apply the display scale exactly once when sizing GPU targets.

Details and links: [rendering research](../research/rendering.md). What the values mean: [measurements](measurements.md).
