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

- [ ] Owner tries the app on the real desktop and reports what feels awkward

## Next

- [ ] Review the kept copy of settings and the toolbar's source names, together with the waveform view
- [ ] Accessibility text for the plots: what is shown, from when, and the reading at the cursor
- [ ] Stereo field: the label "Side energy by band" is cut off in a narrow panel
- [ ] Use on a real Hyprland desktop: live system audio, theme switch through the real portal, frame time and idle load
- [ ] Third-party license notices, including the MPL-2.0 terms for Symphonia

## After the first working version

Order and acceptance checks: [product design](../research/product-design.md).

- [ ] Contract additions: channel modes, waveform blocks, bass stream, reference profiles, RMS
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
