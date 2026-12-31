---
title: User experience and customization
type: concept
updated: 2026-12-31
sources:
  - docs/research/rendering.md
  - docs/research/benchmark-vision4x.md
  - docs/research/product-design.md
---

# User experience and customization

Owner requirement: **a highly customizable interface and impeccable UX.** Treat both as acceptance criteria, not polish for later.

Customization means **layout first**: arrangement, sizes and multiple windows, especially on Hyprland. Colours and other options come second.

What each view shows and how it behaves is in [views](views.md).

## Benchmark

Excite Audio VISION 4X is the owner's benchmark for spectral analysis. The [study](../research/benchmark-vision4x.md) and the resulting [product design](../research/product-design.md) hold the details. Match its usefulness, then go further in UX, modularity, customization and practical value. Keep the intent; do not copy its look, palettes, names or text.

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
| Arrangement | Split, tab and resize panels freely; several panels of one kind with their own settings; maximize one panel temporarily; lock a layout against accidental changes |
| Sizes | Drag dividers, or set equal and exact proportions; small minimum sizes, with panels that simplify as they shrink |
| Windows | Detach any panel or tab group into its own system window and bring it back; each window holds a full layout of its own |
| Layouts | Named layouts covering all windows: save, rename, duplicate, delete, import, export, switch by shortcut |
| Panels | Ranges, scales, speed, palette, grid, labels, trace width, afterglow, visible readouts |
| Appearance | System, light or dark; accent; signal palettes; interface scale; density; panel headers shown, on hover or hidden |
| Controls | Rebindable shortcuts with conflict warnings |
| Meters | Which readings appear, their order, targets and warning levels |

Limits: 48 panels, 16 windows and 8 nested levels per layout. A change beyond them is undone, never saved in part. All layouts together may take 4 MB; the app refuses to write more than it can read back. An imported layout whose proportions cannot be kept is refused with a reason.

Commands that need a panel give that reason when none is focused.

## Saving and files

If something would be lost on quitting, such as an unsaved change, an unfinished file or a failure nobody dismissed, the app stays open and names it. Quitting again drops exactly what was named; anything newer is asked about first. Failures name their file and stay until they are resolved or dismissed.

Klangbild never replaces a file whose content it does not know: exports only replace exported layouts or empty files, and settings changed from outside stay until the user chooses "Set aside".

A settings file is read only if it holds `version`, `settings`, `current` and `layouts`, as every released version wrote them. Broken, partial and foreign files stay where they are, and the app says what is missing. If saving would drop or change anything in one of our own files, a checked copy is made first and its path is shown. The copy has to exist right before the first replacement; if it is gone, it is made again, and without one nothing is replaced.

"Save settings now" writes or compares the file and never moves it. Only "Set aside the settings file" moves a file away, and it says where to. A settings file that is a link stays one, and its target follows the same rules. If the target of a link is missing, only "Set aside" creates it.

Settings are readable, versioned files. Unknown or invalid values fall back one by one, never by discarding the whole file.

## Layouts by task

- Mix, Bass, Master, File audit and Tile are starting points to drag around, not modes. Master opens its meters in a second window; Tile is one bare graph. Overview stays the default.
- They come after the user's own layouts and give way to one of the same name. The menu says what each is for. Switching never resets the source, the meters, a running capture or an audit.
- In the palette the exact name of a layout comes first, with its shortcut.
- A reference goes to the panel and layout that asked for it. "Save as" takes a running capture along; a duplicate does not.
- A reference that finishes during a drag is attached after the drag settles, as a separate undo step. Undoing the attachment leaves the measurement in the reference list.

## Windows on Hyprland

- A small window shows split panels with shares that fit, but keeps the ones the user set. They come back when there is room again. Only moving a divider, resetting a share or changing the arrangement changes them.
- Floating groups inside a window fit temporarily, too. Saving while the window is small keeps their requested rectangles. Deliberately moving or resizing a group saves the parts of its rectangle that were edited.
- In very small windows options, dialogs and notices scroll as a whole, so that every control can be reached.
- One drag of a divider is one undo step, however many windows are open.
- Detached panels are real top-level windows, so Hyprland can tile, float, group, pin and move them between workspaces and monitors.
- Each window has a stable, distinct app ID or title for window rules, documented for users. Titles do not change with the signal.
- A bare mode hides all chrome, so a tiled window shows only the signal.
- All windows share one engine, one set of settings and one GPU device. Closing a detached window returns its panels or closes them, as the user chooses; it never stops the app unexpectedly.
- Wayland does not let an app place its own windows. Restore windows, contents and requested sizes; leave position and workspace to Hyprland rules, and give examples.
- Follow the tile size the compositor assigns. Never fight it with large minimum sizes.

## Acceptance

- A first-time user sees a moving signal and can change source, theme and layout without help.
- Detach, tile, move to another workspace, reattach and restart work on Hyprland without losing panels or settings.
- Rearranging, restarting and resetting behave exactly as expected.
- Everything stays usable in a narrow tiled window, at fractional scale and in both themes.

Technical side: [rendering](rendering.md). Progress: [status](status.md).
