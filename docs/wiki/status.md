---
title: Status
type: status
updated: 2026-12-31
sources:
  - docs/architecture.md
---

# Status

**Phase:** first working version, version 0.1.0. The app runs from source with live audio; there is no tagged release and no package yet.

The planned views and the workspace are built. What is missing is use on a real desktop, a few precision gaps, and packaging. The [log](log.md) says when each part came; the [roadmap](roadmap.md) says what the design still leaves open.

## Now

- [ ] Owner tries the app on the real desktop and reports what feels awkward

## Next

- [ ] Use on a real Hyprland desktop: live system audio, theme switch through the real portal, frame time and idle load
- [ ] Before distributing binaries, package notices and matching build inputs and verify a recipient can relink the KDE bindings; see [development](development.md#redistribute-the-linux-build)
- [ ] Choose the next features from the [roadmap](roadmap.md#ideas)

## Later

- [ ] More accurate true peak above 48 kHz
- [ ] Loudness above 48 kHz, and validation below it
- [ ] Official EBU test set, before any compliance claim
- [ ] Packaging (AUR) and a first release

## Works

| Area | What there is |
|---|---|
| Sources | System output, single applications, inputs and a demo signal; see [capture](capture.md) |
| Views | Spectrogram, Mel, bass, spectrum graph, waveform, oscilloscope, stereo field, meters and file audit; see [views](views.md) |
| Inspecting | Linked cursor, freeze and zoom across panels and windows; exact bin, row and note under the pointer; a channel choice per panel; Mid + Side blend; contrast and tilt |
| Comparing | References per third octave from live audio or files; two hits or two beat spans on a local grid |
| Workspace | Split, tabbed, floating and detached panels, named layouts, five of them by task, undo, import and export; see [user experience](ux.md) |
| Files | Settings and exports never replace content that Klangbild does not know |
| Delivery | One check script for local use and CI, user install with launcher entry, third-party notices for the Linux build |

## Checked

- The feature work up to pull request 24 has been reviewed by a second model, including the fixes that older log entries call unread. The reviews used synthetic audio.
- `scripts/check.sh` on 2026-12-31: 718 tests pass, 14 are ignored because they are measurements or need the private graph.
- Tests run on synthetic signals, a private PipeWire graph and a virtual screen. Nothing below marked **Unverified** is covered by them.

## Known gaps

**Never tried on real hardware**

- In a nested Hyprland the app drew 60 fps and stopped drawing when frozen or hidden. Frame time and load on a real desktop are **Unverified**.
- Capture is tested only in a private PipeWire graph at 48 kHz. Real devices, physical hot-plug and long sessions are **Unverified**.
- GPU load with 40 s of history and FFT 8192, redraw counts of hidden windows, touch devices and screen readers are **Unverified**.

**Measurements**

- Attack estimates are not proof of beats. Accuracy on mixed music is **Unverified**. Comparisons require retained history.
- True peak at 96 kHz can read more than 1 dB low (1.24 dB for a 32 kHz tone), so it is marked provisional.
- A waveform peak is known to a block of up to 32 samples, not to the sample; see [rendering](rendering.md#curves).
- AAC files can decode with extra samples at the end.

**Interface and files**

- Window input can be lost when a detached window redraws late, and there is no file drop on Wayland; see [rendering](rendering.md#pitfalls).
- Unfreezing five channels at FFT 8192 after a long freeze can stutter once, for about 50 ms.
- A file read, or saving the settings, that hangs on a slow drive can still delay closing.
- Older builds can save edited built-ins they do not recognize as personal layouts. See [settings across versions](development.md#settings-across-versions) for backup and recovery.
