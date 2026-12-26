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

- [ ] App crate `klangbild`: panels, GPU views, themes, layouts, demo mode (branch `build/app`)
- [ ] Flexible layouts, sizes and multiple windows, and impeccable UX, per [user experience](ux.md)
- [ ] Engine crate `klangbild-engine`: built; review asked for changes, fixes in progress ([pull request 1](https://github.com/Senci/klangbild/pull/1), branch `build/engine`)
- [ ] Engine fixes: nine review findings, plus commands being ignored when PipeWire cannot be initialized
- [ ] Benchmark study of VISION 4X and the resulting product design

## Next

- [ ] Extend the contract, engine and app from the product design
- [ ] Merge both branches and connect the engine to the app
- [ ] Verify measurements independently against the [signal research](../research/signal.md)
- [ ] Final review of the combined code
- [ ] Run on Hyprland: detached windows and window rules, fractional scale, live theme switch, frame time, idle load
- [ ] UX review of the running app against [user experience](ux.md)
- [ ] Real screenshots and install steps in the README
- [ ] Third-party license notices, including the MPL-2.0 terms for Symphonia

## Later

- [ ] Loudness above 48 kHz, and validation below it
- [ ] Official EBU test set, before any compliance claim
- [ ] Packaging (AUR) and a first release

## Done

- [x] Public repository, MIT license, project name
- [x] Rendering and signal research
- [x] Shared contract `klangbild-core`
- [x] Wiki, agent guide, check script and CI workflow

## Known gaps

- Frame rate, idle load and GPU start-up are **Unverified** on real hardware.
- Capture is tested only in a private PipeWire graph at 48 kHz. Real devices, physical hot-plug and long sessions are **Unverified**.
- True peak at 96 kHz can read more than 1 dB low (1.24 dB for a 32 kHz tone), so it will be marked provisional above 48 kHz.
- AAC files can decode with extra samples at the end.
