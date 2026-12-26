---
title: Status
type: status
updated: 2026-12-26
sources:
  - docs/architecture.md
---

# Status

**Phase:** first build. There is no usable app on `main` yet.

## Now

- [ ] App crate `klangbild`: runs in demo mode; freeze, light palette, Hyprland rules and final checks in progress (branch `build/app`)
- [ ] Flexible layouts, sizes and multiple windows, and impeccable UX, per [user experience](ux.md)

## Next

- [ ] Merge the app and connect it to the engine
- [ ] Final review of the combined code, including the engine fixes
- [ ] Run on Hyprland: detached windows and window rules, fractional scale, live theme switch, frame time, idle load
- [ ] UX review of the running app against [user experience](ux.md)
- [ ] Real screenshots and install steps in the README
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

- [x] Engine: capture, analysis, meters and file audit, independently measured and merged
- [x] VISION 4X benchmark study and product design
- [x] Public repository, MIT license, project name
- [x] Rendering and signal research
- [x] Shared contract `klangbild-core`
- [x] Wiki, agent guide, check script and CI workflow

## Known gaps

- Frame rate, idle load and GPU start-up are **Unverified** on real hardware.
- Capture is tested only in a private PipeWire graph at 48 kHz. Real devices, physical hot-plug and long sessions are **Unverified**.
- True peak at 96 kHz can read more than 1 dB low (1.24 dB for a 32 kHz tone), so it is marked provisional.
- AAC files can decode with extra samples at the end.
