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

- [ ] Second reading of the shared pixel table and the pointer's new readings, together with the next feature
- [ ] The waveform's reading gives the time of the pixel, not of the peak: up to half a pixel column off, about 0.11 s at 40 s and 180 px
- [ ] A reference that arrives during a drag splits that drag into two undo steps
- [ ] An older version that saves newer settings turns changed built-in layouts into own ones; it makes a backup first
- [ ] A small window moves floating groups for good
- [ ] An MP3 with a length header may lack up to 4096 samples unnoticed
- [ ] A meter reset also empties the stereo field for about 0.1 s
- [ ] Use on a real Hyprland desktop: live system audio, theme switch through the real portal, frame time and idle load
- [ ] Third-party license notices, including the MPL-2.0 terms for Symphonia

## After the first working version

Order and acceptance checks: [product design](../research/product-design.md).

- [ ] Attack detection, local beat grid

## Later

- [ ] More accurate true peak above 48 kHz
- [ ] Loudness above 48 kHz, and validation below it
- [ ] Official EBU test set, before any compliance claim
- [ ] Packaging (AUR) and a first release

## Done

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

- In a nested Hyprland the app drew 60 fps and stopped drawing when frozen or hidden. Frame time and load on a real desktop are **Unverified**.
- Window input can be lost when a detached window redraws late, and there is no file drop on Wayland; see [rendering](rendering.md).
- Capture is tested only in a private PipeWire graph at 48 kHz. Real devices, physical hot-plug and long sessions are **Unverified**.
- True peak at 96 kHz can read more than 1 dB low (1.24 dB for a 32 kHz tone), so it is marked provisional.
- GPU load with 40 s of history and FFT 8192, redraw counts of hidden windows and screen readers are **Unverified**.
- A file read, or saving the settings, that hangs on a slow drive can still delay closing.
- AAC files can decode with extra samples at the end.
