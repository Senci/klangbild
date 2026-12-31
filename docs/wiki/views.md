---
title: Views
type: concept
updated: 2026-12-31
sources:
  - docs/research/product-design.md
  - docs/research/signal.md
---

# Views

What each view shows and how it behaves for a user. The rules behind them are in [user experience](ux.md), the meaning of the numbers in [measurements](measurements.md), and the drawing in [rendering](rendering.md).

## All views

- Pictures with a time axis and the same width have the same left and right edge, whatever their height or labels, so a moment is in the same column of all of them.
- Every plot has a text for screen readers: what is shown, from when, and the reading at the cursor. It uses the words and times of the panel itself and leaves out what is hidden there. An old reading gives its age and is never called live; there is no duration across two sources.

## Linked time

- Readings name the bin and the row that the level comes from, with frequency, nearest equal-tempered note, octave and signed cents (A4 = 440 Hz, middle C = C4), and time. This is the middle of an analysis bin, not a detected pitch. Between two bins they say "between 94 and 117 Hz" and give the note of the cursor, named as such. Zero frequency has no note. The crosshair stays at the pointer; linked views go to what was found there.
- Pointing at a moment or frequency marks it in every linked panel and window. The value shown always belongs to the pixel and the moment pointed at.
- Freeze and time zoom are shared. The wheel or `+`, `-` and `0` zoom, Shift with the wheel or the left and right arrows moves a frozen picture, Escape hides the cursor until the pointer moves.
- `L` or the link button in the header gives a panel its own time. Without room for the button, the panel menu and the key remain; titles come first.
- Each reading says which moment it is from, as an offset. "held" appears once, in the header. A trace that waits for its trigger shows its age. Nothing is called live without a running source, and a connecting source cannot be frozen.
- Undo restores the span and the place, and ends a gliding wheel.
- A key the user chose always wins over a new default.

## Local beats and hit comparison

Open **Local time and comparison** from the command palette (`Ctrl+K`), the linked panel options, or **Settings → Local time**. Turn on **Local beats** to add a quarter-note ruler without losing seconds. Enter 30–240 BPM or tap `T` four or more times; the accepted tempo anchors at the displayed moment. Point at the linked signal and use `Shift+T` to set beat one there, or choose **Set beat one at the next estimated attack**. Use 1, 2, 4, 8 beats or enter a custom span. The shortcuts can be rebound. An unlinked panel still uses its own seconds.

With a linked **Waveform**, choose **Compare hits: arm one shot**, **Compare hits: arm repeat**, or **Compare consecutive beat spans**. One shot collects one new hit each time you arm it; repeat waits for the current 250 ms span to end before accepting the next estimate. Beat comparison needs beat one first. In the comparison the previous waveform is an outline; the two history strips are separate. Point at a strip to inspect its own source-relative time. The left/right arrows stay in the selected pass even where its audio overlaps the other pass. Up/down move to the same offset in the previous/current pass. The cursor mark and spoken reading follow that selection. Choose **Close time comparison** to keep the grid, or **Return to seconds** to leave both modes and get back your original seconds spans.

Tempo, span, grouping and the grid switch can be saved; phase, pending attacks and comparison ranges are session-only. After interruption, wait for audio to resume, then set phase or re-arm as needed. This also works if you returned to seconds during the interruption. A source/format change also needs a fresh phase or arm. A held picture does not acquire new passes or phase. The usual wheel zoom changes seconds in seconds mode; in Local mode use the span setting or the linked time keys (`+`, `-`, `0`).

## Channels

- Spectrogram, Mel, bass, spectrum graph, waveform and oscilloscope each show stereo, left, right, mid or side, chosen in the options, the menu or the palette, with undo. Stereo is the default and looks as before.
- The channel leads the title and every reading, except for stereo. Time for which a channel was not computed says so, for example "Side was not analysed"; it is never filled in.
- Titles and names in the plot follow what is in view, not the newest source: "Mono", or "Side, Mono" for a mixed picture. The name of an earlier source stays readable while its end is out of view, and the toolbar names a frozen source only if that holds for every linked panel on screen. Otherwise it tells the picture and its end apart, for example "Frozen: Mic, end: DAW".
- Mono audio belongs to every channel choice, so changing it never hides mono audio. The choice is disabled only if the newest source is mono and no stereo part is in view.
- While pictures look back, meters, stereo field and oscilloscope say from when their reading is.
- Panels behind a tab or a maximized panel keep their history.
- Two fingers zoom the picture they were put down on, around the point between them.

## Mid + Side blend

- Spectrogram options offer a **Mid + Side blend**, off by default and saved per panel.
- While it is on, channel selection is unavailable in options, the panel menu, palette and shortcuts; the controls explain that it resumes when the blend is off.
- Turning it off restores the unchanged channel choice and palette; Mel is unaffected.
- Its blue–neutral–amber legend explains balance and stereo-mean brightness.
- Tiny tiles omit the legend but retain the title and hover explanation.
- Mono is named as mono, never as measured equal Mid/Side.
- See [rendering](rendering.md) for pairing and missing-data behavior.

## Waveform

- Peaks with the running RMS (300 ms) inside, on the same time axis as the spectrogram, with the same cursor, freeze, zoom, link and channel choice. Stereo has two lanes.
- Samples at full scale have a thin bar at the edge of the lane, samples above it a thick one. Mid and side have none, because they can pass 1 without clipping; their reading names an input that is too high, for example "Left input over full scale".
- Lost audio is hatched and never joined over. Scale (linear or dB) and gain are options with undo.
- The arrow keys reach both ends of what the waveform holds and skip gaps. Narrow readings wrap between peak and RMS, never between number and unit.
- A peak reading gives a **peak window** in seconds from the source's start, not an exact instant. It bounds a sample with that peak in the blocks used to draw the column. **Cursor** is a separate time: linked panels follow it and read their own columns, even at different widths or scales. Screen readers hear the same distinction.
- The help and the options explain peaks, RMS and marks.
- The panel is added from the menu or the palette; no existing layout changes.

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

## Mel and meters

- Mel bands without data are hatched, and the pointer says so.
- In a live, unheld meters panel, the integrated LUFS reading is a button: click it or focus and activate it to request a reset of all live meters. Its hover text names the scope; a brief "Reset requested" is not an acknowledgement. The existing Reset meters action and its configurable shortcut remain available.
