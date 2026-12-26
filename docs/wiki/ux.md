---
title: User experience and customization
type: concept
updated: 2026-12-26
sources:
  - docs/research/rendering.md
---

# User experience and customization

Owner requirement: **a highly customizable interface and impeccable UX.** Treat both as acceptance criteria, not polish for later.

## Principles

- **Good before configured.** Defaults must look finished and work without opening settings.
- **Close to the thing.** Each panel holds its own options; global settings hold only what is global.
- **Immediate and reversible.** Changes preview live, need no restart or Apply button, and can be undone or reset per setting, per panel and globally.
- **Quiet.** Advanced options are one step away and never crowd the signal.
- **Forgiving.** Closing a panel, switching a layout or importing a file never loses work silently.
- **Honest.** Empty, connecting, lost, provisional and error states say what happened and what to do next.
- **Reachable.** Every action works by keyboard and appears in the command palette. Focus is visible, labels are accessible, reduced motion is respected.

## What can be customized

| Area | Options |
|---|---|
| Layout | Split, tab, float and resize panels; several panels of one kind with their own settings; named layouts to save, rename, duplicate, delete, import and export |
| Panels | Ranges, scales, speed, palette, grid, labels, trace width, afterglow, visible readouts |
| Appearance | System, light or dark; accent; signal palettes; interface scale; density; panel headers shown, on hover or hidden |
| Controls | Rebindable shortcuts with conflict warnings |
| Meters | Which readings appear, their order, targets and warning levels |

Settings are readable, versioned files. Unknown or invalid values fall back one by one, never by discarding the whole file.

## Acceptance

- A first-time user sees a moving signal and can change source, theme and layout without help.
- Rearranging, restarting and resetting behave exactly as expected.
- Everything stays usable in a narrow tiled window, at fractional scale and in both themes.

Technical side: [rendering](rendering.md). Progress: [status](status.md).
