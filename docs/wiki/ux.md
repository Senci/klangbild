---
title: User experience and customization
type: concept
updated: 2026-12-28
sources:
  - docs/research/rendering.md
  - docs/research/benchmark-vision4x.md
  - docs/research/product-design.md
---

# User experience and customization

Owner requirement: **a highly customizable interface and impeccable UX.** Treat both as acceptance criteria, not polish for later.

Customization means **layout first**: arrangement, sizes and multiple windows, especially on Hyprland. Colours and other options come second.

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

If something would be lost on quitting, such as an unsaved change, an unfinished file or a failure nobody dismissed, the app stays open and names it. Quitting again drops exactly what was named; anything newer is asked about first. Failures name their file and stay until they are resolved or dismissed.

Mel bands without data are hatched, and the pointer says so. Commands that need a panel give that reason when none is focused.

In a live, unheld meters panel, the integrated LUFS reading is a button: click it or focus and activate it to request a reset of all live meters. Its hover text names the scope; a brief "Reset requested" is not an acknowledgement. The existing Reset meters action and its configurable shortcut remain available.

Klangbild never replaces a file whose content it does not know: exports only replace exported layouts or empty files, and settings changed from outside stay until the user chooses "Set aside".

A settings file is read only if it holds `version`, `settings`, `current` and `layouts`, as every released version wrote them. Broken, partial and foreign files stay where they are, and the app says what is missing. If saving would drop or change anything in one of our own files, a checked copy is made first and its path is shown. The copy has to exist right before the first replacement; if it is gone, it is made again, and without one nothing is replaced.

"Save settings now" writes or compares the file and never moves it. Only "Set aside the settings file" moves a file away, and it says where to. A settings file that is a link stays one, and its target follows the same rules. If the target of a link is missing, only "Set aside" creates it.

Settings are readable, versioned files. Unknown or invalid values fall back one by one, never by discarding the whole file.

## Linked time

- Readings name the bin and the row that the level comes from, with frequency, nearest equal-tempered note, octave and signed cents (A4 = 440 Hz, middle C = C4), and time. This is the middle of an analysis bin, not a detected pitch. Between two bins they say "between 94 and 117 Hz" and give the note of the cursor, named as such. Zero frequency has no note. The crosshair stays at the pointer; linked views go to what was found there.
- Pointing at a moment or frequency marks it in every linked panel and window. The value shown always belongs to the pixel and the moment pointed at.
- Freeze and time zoom are shared. The wheel or `+`, `-` and `0` zoom, Shift with the wheel or the left and right arrows moves a frozen picture, Escape hides the cursor until the pointer moves.
- `L` or the link button in the header gives a panel its own time. Without room for the button, the panel menu and the key remain; titles come first.
- Each reading says which moment it is from, as an offset. "held" appears once, in the header. A trace that waits for its trigger shows its age. Nothing is called live without a running source, and a connecting source cannot be frozen.
- Undo restores the span and the place, and ends a gliding wheel.
- A key the user chose always wins over a new default.

### Local beats and hit comparison

Open **Local time and comparison** from the command palette (`Ctrl+K`), the linked panel options, or **Settings → Local time**. Turn on **Local beats** to add a quarter-note ruler without losing seconds. Enter 30–240 BPM or tap `T` four or more times; the accepted tempo anchors at the displayed moment. Point at the linked signal and use `Shift+T` to set beat one there, or choose **Set beat one at the next estimated attack**. Use 1, 2, 4, 8 beats or enter a custom span. The shortcuts can be rebound. An unlinked panel still uses its own seconds.

With a linked **Waveform**, choose **Compare hits: arm one shot**, **Compare hits: arm repeat**, or **Compare consecutive beat spans**. One shot collects one new hit each time you arm it; repeat waits for the current 250 ms span to end before accepting the next estimate. Beat comparison needs beat one first. In the comparison the previous waveform is an outline; the two history strips are separate. Point at a strip to inspect its own source-relative time. The left/right arrows stay in the selected pass even where its audio overlaps the other pass. Up/down move to the same offset in the previous/current pass. The cursor mark and spoken reading follow that selection. Choose **Close time comparison** to keep the grid, or **Return to seconds** to leave both modes and get back your original seconds spans.

Tempo, span, grouping and the grid switch can be saved; phase, pending attacks and comparison ranges are session-only. After interruption, wait for audio to resume, then set phase or re-arm as needed. This also works if you returned to seconds during the interruption. A source/format change also needs a fresh phase or arm. A held picture does not acquire new passes or phase. The usual wheel zoom changes seconds in seconds mode; in Local mode use the span setting or the linked time keys (`+`, `-`, `0`).

## Channels

- Spectrogram options also offer **Mid + Side blend**, off by default and saved per panel. While it is on, channel selection is unavailable in options, the panel menu, palette and shortcuts; the controls explain that it resumes when the blend is off. Turning it off restores the unchanged channel choice and palette; Mel is unaffected. Its blue–neutral–amber legend explains balance and stereo-mean brightness. Tiny tiles omit the legend but retain the title and hover explanation. Mono is named as mono, never as measured equal Mid/Side. See [rendering](rendering.md) for pairing and missing-data behavior.
- Spectrogram, Mel and oscilloscope each show stereo, left, right, mid or side, chosen in the options, the menu or the palette, with undo. Stereo is the default and looks as before.
- The channel leads the title and every reading, except for stereo. Time for which a channel was not computed says so, for example "Side was not analysed"; it is never filled in.
- Titles and names in the plot follow what is in view, not the newest source: "Mono", or "Side, Mono" for a mixed picture. The name of an earlier source stays readable while its end is out of view, and the toolbar names a frozen source only if that holds for every linked panel on screen. Otherwise it tells the picture and its end apart, for example "Frozen: Mic, end: DAW".
- Mono audio belongs to every channel choice, so changing it never hides mono audio. The choice is disabled only if the newest source is mono and no stereo part is in view.
- While pictures look back, meters, stereo field and oscilloscope say from when their reading is.
- Panels behind a tab or a maximized panel keep their history.
- Two fingers zoom the picture they were put down on, around the point between them.

## Waveform

- Peaks with the running RMS (300 ms) inside, on the same time axis as the spectrogram, with the same cursor, freeze, zoom, link and channel choice. Stereo has two lanes.
- Samples at full scale have a thin bar at the edge of the lane, samples above it a thick one. Mid and side have none, because they can pass 1 without clipping; their reading names an input that is too high, for example "Left input over full scale".
- Lost audio is hatched and never joined over. Scale (linear or dB) and gain are options with undo.
- The arrow keys reach both ends of what the waveform holds and skip gaps. Narrow readings wrap between peak and RMS, never between number and unit.
- A peak reading gives a **peak window** in seconds from the source's start, not an exact instant. It bounds a sample with that peak in the blocks used to draw the column. **Cursor** is a separate time: linked panels follow it and read their own columns, even at different widths or scales. Screen readers hear the same distinction.
- The help and the options explain peaks, RMS and marks.
- The panel is added from the menu or the palette; no existing layout changes.

Pictures with a time axis and the same width have the same left and right edge, whatever their height or labels, so a moment is in the same column of all of them.

Every plot has a text for screen readers: what is shown, from when, and the reading at the cursor. It uses the words and times of the panel itself and leaves out what is hidden there. An old reading gives its age and is never called live; there is no duration across two sources.

## Contrast and tilt

- In the options of spectrogram, Mel and bass, beside the level range. They change colours only: levels in readings stay, and with tilt the reading adds the level that the colour stands for.
- A panel with tilt says so, also in the smallest size. The colour scale is that of the frequency at the pointer, or of 1 kHz (bass: 300 Hz) without one.

## Spectrum graph

- Level over frequency for one moment: a fine line for the moment, a heavy one for the mean power of the 500 ms before it, a dashed one for the maximum of the second before it. A click in the legend below the axis switches each, with undo. A header that appears on hover never covers a control or a note. Mean and maximum never reach across a gap or another source, and say "not ready" until they are full.
- Pointing at a time elsewhere shows the spectrum of that moment; the legend then says "Moment" and the age is shown. Title and channel are those of the spectrum on screen. A chosen moment that is no longer kept says so, without values, until Escape or a new choice; it never turns into live values. Pointing in the graph marks the frequency elsewhere. Left and right move in time, up and down in frequency.
- The reading names the bin, or says "nearest bin" where a pixel has none. 24, 48 or 96 columns show the peak in each; the chosen one is shaded, with a dot at its peak bin. Different bins never print as the same frequency.
- In very small tiles, readings drop RMS first, then notes; level, time and the whole name of the source stay.

## Bass

- 20 to 300 Hz with 2.9 Hz per bin at 48 kHz, on the shared time axis. It separates notes that are one band in the spectrogram, and says what that costs: "0.17 s behind input, 0.34 s window". Readings name the note; above the last bin they name the nearest one.
- The part at the right that cannot be analysed yet is shown as pending; in a frozen picture it says "not analysed before the freeze". It is no gap. Bass and spectrogram are never joined into one picture.
- Cursor, freeze, zoom, own time, channels and names follow the rules of the other histories. The spectrum graph keeps reading the spectrogram's rows.
- Every view with a frequency axis shows exactly the range that is set; if the source cannot show it, the options say what is shown.
- After a change of the FFT size a line marks where the older rows were cleared, and a frozen picture names its own size.
- The built-in layout "Bass" stacks waveform, spectrogram and bass. It comes after the user's layouts and gives way to one of the same name.

## Compare with a reference

- "Compare" in the spectrum graph switches to levels per third octave: the mean of the last 30 s of the input as a heavy line, the reference dashed, its maximum as a thin line. "Difference" shows input minus reference around zero. There are no verdict colours.
- A reference comes from the next 30 s of the input or from a file. It is only in memory until it has a name. An interrupted capture can be viewed but not kept.
- The offset moves the reference, never the input, and belongs to the panel. The reading gives the band, its number of bins, both levels and the difference.
- The input's mean is one unbroken run, and its label gives the length of that run. Before a cursor it holds nothing after the cursor.
- Small panels keep a label with name and time that opens the options. Differences beyond the axis get a mark. Bands with up to 4 bins say that nearby notes can spill into them.
- The button of a notice acts on what the notice is about, whatever has the focus. A path form opens in the window that asked for it.
- Only the same channel and method are compared; otherwise the panel says why not. A missing reference is named, and another can be chosen.

## Layouts by task

- Mix, Bass, Master, File audit and Tile are starting points to drag around, not modes. Master opens its meters in a second window; Tile is one bare graph. Overview stays the default.
- They come after the user's own layouts and give way to one of the same name. The menu says what each is for. Switching never resets the source, the meters, a running capture or an audit.
- In the palette the exact name of a layout comes first, with its shortcut.
- A reference goes to the panel and layout that asked for it. "Save as" takes a running capture along; a duplicate does not.
- In very small windows options, dialogs and notices scroll as a whole, so that every control can be reached.
- One drag of a divider is one undo step, however many windows are open.
- A reference that finishes during a drag is attached after the drag settles, as a separate undo step. Undoing the attachment leaves the measurement in the reference list.

## Windows on Hyprland

- A small window shows split panels with shares that fit, but keeps the ones the user set. They come back when there is room again. Only moving a divider, resetting a share or changing the arrangement changes them.
- Floating groups inside a window fit temporarily, too. Saving while the window is small keeps their requested rectangles. Deliberately moving or resizing a group saves the parts of its rectangle that were edited.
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
