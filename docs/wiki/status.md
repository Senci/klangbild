---
title: Status
type: status
updated: 2026-12-28
sources:
  - docs/architecture.md
---

# Status

**Phase:** first working version. The app runs from source with live audio; there is no release yet.

## Now

- [ ] Owner tries the app on the real desktop and reports what feels awkward

## Next

- [ ] Use on a real Hyprland desktop: live system audio, theme switch through the real portal, frame time and idle load
- [ ] Before distributing binaries, package notices and matching build inputs and verify a recipient can relink the KDE bindings; see [development](development.md#redistribute-the-linux-build)

## Later

- [ ] More accurate true peak above 48 kHz
- [ ] Loudness above 48 kHz, and validation below it
- [ ] Official EBU test set, before any compliance claim
- [ ] Packaging (AUR) and a first release

## Done

- [x] Estimated attacks, a local beat grid and comparison of two hits or consecutive beat spans; see [controls](ux.md#local-beats-and-hit-comparison)
- [x] Independent pixel and pointer checks; waveform readings separate cursor time from the window containing a peak
- [x] Floating groups retain their requested geometry. A reference arriving during a drag has its own undo step.
- [x] MP3 audits check declared packet counts. Resetting meters preserves stereo history.
- [x] Linux third-party notices, including Symphonia's MPL 2.0 terms and source links
- [x] Contrast and tilt for the colours of spectrogram, Mel, bass and the Mid + Side blend
- [x] The pointer names the bin and the row that a level comes from
- [x] Layouts by task: Mix, Bass, Master, File audit and Tile
- [x] References: compare the input with a captured or analysed track, per third octave
- [x] Musical note, octave and cents for the crosshair frequency
- [x] Optional Mid + Side spectrogram blend with stereo level and component readings
- [x] Per-channel analysis buffers reserve their full window; solid spectrum curves reuse their points
- [x] Live integrated LUFS reading requests a reset of all live meters, with scope explained
- [x] Bass view with an analysis of its own, and a layout for it
- [x] Spectrum graph with 500 ms mean and 1 s maximum, linked to moment and frequency
- [x] Waveform panel with running RMS on the shared time axis; texts for screen readers on every plot
- [x] Only files that Klangbild wrote are read and replaced as settings; a copy is kept if saving would drop anything
- [x] Channel choice per panel: stereo, left, right, mid or side, also for hidden panels; two-finger zoom
- [x] "Save settings now" reports only what it did, "Set aside" is its own command, Klangbild's own writers take turns, and a linked settings file stays a link
- [x] Linked cursor, freeze and time zoom across panels and windows
- [x] Exports replace only exported layouts or empty files; settings that nobody has read are never replaced; quitting drops only what it names; failures stay visible
- [x] All findings of the final review and of the second look at the fixes
- [x] Install and update script with launcher entry and icon
- [x] App: panels, separate windows, layouts, themes and demo, connected to the engine
- [x] Engine: capture, analysis, meters and file audit, independently measured and merged
- [x] VISION 4X benchmark study and product design
- [x] Public repository, MIT license, project name
- [x] Rendering and signal research
- [x] Shared contract `klangbild-core`
- [x] Wiki, agent guide, check script and CI workflow

## Known gaps

- Attack estimates are not proof of beats. Accuracy on mixed music is unverified. Comparisons require retained history.
- Older builds can save edited built-ins they do not recognize as personal layouts. See [settings across versions](development.md#settings-across-versions) for backup and recovery.
- In a nested Hyprland the app drew 60 fps and stopped drawing when frozen or hidden. Frame time and load on a real desktop are **Unverified**.
- Window input can be lost when a detached window redraws late, and there is no file drop on Wayland; see [rendering](rendering.md).
- Capture is tested only in a private PipeWire graph at 48 kHz. Real devices, physical hot-plug and long sessions are **Unverified**.
- True peak at 96 kHz can read more than 1 dB low (1.24 dB for a 32 kHz tone), so it is marked provisional.
- GPU load with 40 s of history and FFT 8192, redraw counts of hidden windows and screen readers are **Unverified**.
- A file read, or saving the settings, that hangs on a slow drive can still delay closing.
- AAC files can decode with extra samples at the end.
