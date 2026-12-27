---
title: Status
type: status
updated: 2026-12-27
sources:
  - docs/architecture.md
---

# Status

**Phase:** first working version. The app runs from source with live audio; there is no release yet.

## Now

- [ ] Two ways left to lose a file, fixed first
    - [ ] Exporting to a path written like a folder, such as `notes/`, replaces a regular file `notes`
    - [ ] Settings behind a link that leads nowhere count as a first start, and can be replaced later without a backup
- [ ] Linked cursor, freeze and time zoom on `feat/linked-time`: the release check left 3 findings that block and 2 that can wait
- [ ] Owner tries the app on the real desktop and reports what feels awkward

## Next

- [ ] An unusable settings file is copied again at every start until something is saved; keep one copy
- [ ] Narrow meters panel: the momentary reading overlaps the short-term label at about 125 px width
- [ ] Use on a real Hyprland desktop: live system audio, theme switch through the real portal, frame time and idle load
- [ ] Third-party license notices, including the MPL-2.0 terms for Symphonia

## After the first working version

Order and acceptance checks: [product design](../research/product-design.md).

- [ ] Linked cursor, zoom and freeze across panels and windows, without interrupting measurement
- [ ] Contract additions: channel modes, waveform blocks, bass stream, reference profiles, RMS
- [ ] Channel choice per panel
- [ ] Scrolling waveform and running RMS
- [ ] Spectrum graph with average and peak hold
- [ ] Bass view with higher frequency resolution
- [ ] Reference curves captured from live audio or a file
- [ ] Layouts by task: mix, bass, master, file audit, small tile
- [ ] Contrast and tilt controls, attack detection, local beat grid

## Later

- [ ] More accurate true peak above 48 kHz
- [ ] Loudness above 48 kHz, and validation below it
- [ ] Official EBU test set, before any compliance claim
- [ ] Packaging (AUR) and a first release

## Done

- [x] Exports never replace the settings, also through links and missing folders; quitting drops only what it names; failures stay visible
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
