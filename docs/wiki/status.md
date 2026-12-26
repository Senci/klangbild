---
title: Status
type: status
updated: 2026-12-26
sources:
  - docs/architecture.md
---

# Status

**Phase:** first working version. The app runs from source with live audio; there is no release yet.

## Now

- [ ] Fix the findings of the final review; the first one, a freeze in very small tiles, is fixed
    - [ ] A demo result can appear under a real file's name after switching sources
    - [ ] Undo is not saved, deeply nested layouts lose panels on reload, and failed saves are not shown
    - [ ] Outputs with the same name both look selected
    - [ ] File audit hides channels in small panels and keeps an old result after a failure
    - [ ] Settings and some controls are cut off in small tiles
    - [ ] Smaller engine, repaint and spectrogram findings

## Next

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
- AAC files can decode with extra samples at the end.
