---
title: Rendering and interface
type: concept
updated: 2026-12-26
sources:
  - docs/research/rendering.md
---

# Rendering and interface

Specification; the implementation is in progress, see [status](status.md).

- egui handles layout, text and controls. wgpu shaders draw the signals inside the panels.
- **Spectrogram:** a ring texture on the GPU. Upload only new rows; scrolling changes an offset. Never re-upload the full texture.
- **Traces:** anti-aliased segments. Afterglow uses two targets that decay by elapsed time, not by frame count.
- **Repaint:** only while something visible is moving. A frozen or idle window requests no frames.
- **Windows:** detached panels are system windows sharing one GPU device; see [user experience](ux.md). This replaces the research's in-window-only floating.
- **Theme:** `System`, `Light` or `Dark`. System follows the desktop portal's `color-scheme` live. On Hyprland a backend such as the GTK portal must supply it, so handle its absence.
- **Workspace:** versioned JSON under `$XDG_CONFIG_HOME/klangbild/`. Validate on load, write through a temporary file, keep unreadable files.
- Signal colours stay calibrated and separate from interface colours. Never rely on colour alone.

## Pitfalls

- egui, egui_dock and wgpu versions must match; see [decisions](decisions.md).
- Apply the display scale exactly once when sizing GPU targets.

Details and links: [rendering research](../research/rendering.md). What the values mean: [measurements](measurements.md).
