---
title: Decisions
type: decision
updated: 2026-12-26
sources:
  - docs/research/rendering.md
  - docs/research/signal.md
---

# Decisions

Newest last. To reverse a decision, add a row and mark the old one as replaced.

| # | Date | Decision | Why | Cost or risk |
|---|---|---|---|---|
| 1 | 2026-12-26 | egui, egui_dock and wgpu for the interface | Custom shaders inside draggable panels, native Wayland, accessibility support | The look is ours to design; upgrades can break |
| 2 | 2026-12-26 | wgpu 30, not the newest 31 | egui 0.38 requires 30 | Upgrade egui, egui_dock and wgpu together |
| 3 | 2026-12-26 | PipeWire directly, not cpal | Needs per-application streams and strict control over reconnects | More code of our own |
| 4 | 2026-12-26 | The pseudo-spectrogram is a Mel view next to the exact spectrogram | Cheap overview with more room for low frequencies | Band power, not comparable to tone dBFS |
| 5 | 2026-12-26 | Three crates with a frozen contract | Engine and app can be built and tested separately | Contract changes affect both sides |
| 6 | 2026-12-26 | Name: Klangbild ("sound picture") | Owner's choice; free on crates.io and the AUR when checked | An Android TV app uses the same name |
| 7 | 2026-12-26 | Wiki inside the repository, with a lint | Knowledge changes in the same commit as the code | Needs upkeep with each change |
| 8 | 2026-12-26 | Customization and UX are acceptance criteria | Owner requirement; see [user experience](ux.md) | More settings to design, test and migrate |
| 9 | 2026-12-26 | Panels can detach into real system windows | Owner requirement: multi-window use on Hyprland. Replaces the in-window-only floating proposed in the rendering research | Multi-window rendering and restore need testing on Hyprland |
| 10 | 2026-12-26 | VISION 4X is the feature benchmark | Owner requirement: match its core intent with better UX and more flexibility, without copying its visual design | Wider scope: spectrum graph, reference curves, waveform history and channel modes; needs contract changes |

Evidence: 1 and 2 in [rendering research](../research/rendering.md), 3 and 4 in [signal research](../research/signal.md), 5 in [architecture](../architecture.md).
