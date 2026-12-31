---
title: Log
type: log
updated: 2026-12-31
sources: []
---

# Log

Oldest first. Append at the bottom; the format is in the [schema](SCHEMA.md).

## 2026-12-26 | setup | Repository created

- Published as Phasewright, public and MIT-licensed (commit `6ed349b`).

## 2026-12-26 | research | Rendering stack chosen

- Astra 6.3 compared egui, iced, GPUI, Slint and raw wgpu, and recommended egui with wgpu: [research](../research/rendering.md).
- A test project compiled and its shader validated. No window was opened.

## 2026-12-26 | research | Capture and signal processing specified

- Sol 6.2 defined capture, formulas and tolerances: [research](../research/signal.md).
- Four probe tests passed. Capture was tried in an isolated PipeWire graph with synthetic tones.

## 2026-12-26 | decision | Renamed to Klangbild

- The owner chose the name. Repository, documents and project folder were renamed (commit `73940d9`).

## 2026-12-26 | build | Shared contract added

- `klangbild-core` defines the types and the `Engine` trait (commit `51921be`).

## 2026-12-26 | build | App and engine started in parallel

- Opus 5.6 builds the app on `build/app`; Sonnet 5.6 builds the engine on `build/engine`.

## 2026-12-26 | docs | Wiki and agent setup added

- Added this wiki, `AGENTS.md`, a pinned toolchain, `scripts/check.sh`, the wiki lint and CI.

## 2026-12-26 | decision | Customization and UX made acceptance criteria

- Owner requirement, recorded in [user experience](ux.md) while the app was being built.

## 2026-12-26 | decision | Layout and multiple windows come first

- The owner clarified that customization mainly means arrangement, sizes and multi-window use on Hyprland: [user experience](ux.md).

## 2026-12-26 | build | Engine built, one bug found by CI

- Sonnet 5.6 finished capture, analysis, meters and file audit. 53 tests and the private-graph capture test pass locally.
- CI failed one test: without PipeWire's client configuration the engine stops handling commands. Reproduced locally; fix pending.
- Sol 6.2 started an independent review of measurements, threading and behaviour.

## 2026-12-26 | research | VISION 4X benchmark study started

- The owner set VISION 4X as the benchmark, to be surpassed without copying its design. Astra 6.3 is studying the manual, screenshots, GIFs and reviews.

## 2026-12-26 | verify | Engine review: changes required

- Sol 6.2 compared the engine with independent NumPy and FFmpeg references. Spectrum, Mel, trigger, stereo, sample peak, clipping and integrated loudness matched.
- Nine problems were reproduced. The most serious: a pinned device could be replaced by another with the same name, a named pipe could block shutdown, and extreme sample rates could crash the engine.
- Measured in a release build: about 2 % of one CPU core for live analysis; a 20-minute file audited in 7.5 s.
- The 15,750 Hz reading for a 16 kHz cutoff follows from the 250 Hz bands and is within tolerance.

## 2026-12-26 | research | VISION 4X benchmark and product design finished

- Astra 6.3 reviewed the manual, screenshots, GIF frames and reviews; the plugin itself was not run. Results: [benchmark](../research/benchmark-vision4x.md), [product design](../research/product-design.md).
- Adopted as decisions 11 to 17, with one change: first start follows the system output instead of the demo.

## 2026-12-26 | verify | Engine fixes confirmed and merged

- Sonnet 5.6 fixed all nine review findings and the start-up bug, each with a regression test. CI passes with 75 tests ([pull request 1](https://github.com/Senci/klangbild/pull/1)).
- Sol 6.2 repeated its live measurements on the fixed build without regressions. The provider's safety filter then stopped its run, so the lead reran the remaining reproductions with Sol's test programs. All ten fixes held.
- An independent code review of the fixes is still open and is part of the final review.

## 2026-12-26 | build | App runs in demo mode

- Opus 5.6 built the panels, separate windows, layouts, themes, command palette and demo signal. The lead ran it in both themes and with two windows.
- Its report lists the open work: freeze drops data, final checks, screenshots and tested Hyprland rules.

## 2026-12-26 | build | App finished for the first version and connected to the engine

- Opus 5.6 fixed freeze, the light palette, narrow meters and settings notices, and tested the [Hyprland rules](../hyprland.md) in a nested Hyprland 0.57.2.
- The lead merged both parts and ran the real app in a private PipeWire graph: a 1.5 kHz test tone showed the right frequency, level and stereo position, and silence and a lost output were shown clearly.
- README now has screenshots and instructions for running from source.

## 2026-12-26 | release | Installed on the owner's Omarchy desktop

- `scripts/install.sh` builds and installs for the current user. Agents rerun it after every merge to `main`.

## 2026-12-26 | verify | Final review: changes required

- Astra 6.3 used the app with mouse, keyboard and synthetic audio and read the code. It found two blockers, eight serious and seven medium problems, listed in [status](status.md).
- 146 tests had passed without catching them, so each fix needs a test that paints or operates the real interface.
- Fixed first and released alone: small tiles with meters could freeze the app and use memory without limit.
- Before linked cursors: history needs a time index with epochs and gaps, and cursors must use time and frequency, not pixels.

## 2026-12-26 | build | Findings of the final review fixed

- Opus 5.6 fixed the app and Sonnet 5.6 the engine, with regression tests. 107 app and 82 engine tests pass.
- The lead reran the reviewer's reproductions for sources, file audits, small windows and saved layouts on the combined build, with synthetic audio on a virtual screen.
- For most fixes the new test was not run against the old code. No second model has read the fixes yet.
- One early test of the freeze ran without a memory limit while the computer ran out of memory. Reproduce unbounded memory use only under a hard limit.

## 2026-12-26 | verify | Second look at the fixes: changes required

- Astra 6.3 read the fixes and tested them in scratch copies. Both blockers and seven other findings are fixed; eight are only partly fixed, and some fixes brought new problems, listed in [status](status.md).
- Some regression tests stayed green with the old fault restored. Check a new test against the fault it is meant to catch.

## 2026-12-26 | verify | Second round of fixes confirmed

- Opus 5.6 and Sonnet 5.6 fixed the open findings and saw the new tests fail on the old behaviour. 129 app and 85 engine tests pass.
- Sonnet also found that a malformed WAV or AIFF file could end the analysis thread. Now only that audit fails.
- The lead ran Astra's 14 scratch tests against the result: all pass, ten had failed before. Four were adapted, two to replaced functions and two to accept a clean refusal.
- The race between two exports is covered only by Opus's own tests.

## 2026-12-26 | verify | Linked time and the second round of fixes reviewed: changes required

- Opus 5.6 built the linked cursor, freeze and zoom. Astra 6.3 reviewed it and the previous fixes: 15 findings, 12 in linked time and 3 in saving and exporting, all listed in [status](status.md) or the pull request.
- The order of exports and the audit request IDs held up. The saving faults are on `main`, so they are fixed and released first.
- Main lesson for linked time: rows are storage, not time. Gaps that are not a whole number of rows made the axis drift.

## 2026-12-26 | verify | Saving faults fixed

- Opus 5.6 fixed the three saving faults and saw the main tests fail first; two checks were written together with the fix.
- The lead ran Astra's five scratch probes for saving and exporting: all pass, four had failed. They were adapted only to changed function signatures. 141 app and 85 engine tests pass.
- No second model has read these fixes yet.

## 2026-12-27 | verify | Second review of linked time and of the saving fixes: changes required

- Opus 5.6 rebuilt the history on audio time stamps. Astra 6.3 confirmed 11 of the 15 earlier findings as fixed and 4 as partly fixed, and found 13 new points, one of them on `main`.
- On `main`, the protection of the settings file compared paths before the export created missing folders. Compare the destination after creating its folder, and treat an unknown destination as unsafe.
- In linked time, the drift is gone. What is left is mostly about pixels that cover a border, a loss or a single loud row.

## 2026-12-27 | verify | Settings protected against exports through missing folders

- Opus 5.6 fixed the gap and saw the test fail first for 6 of 8 paths. The same order of steps was wrong when loading settings and when setting them aside; both are fixed.
- The lead ran Astra's unchanged overwrite test: the settings stay as they are and the export is refused. 144 app and 85 engine tests pass.

## 2026-12-27 | verify | Release check of linked time: not yet

- Opus 5.6 fixed findings 2 to 13 of the second review. Astra 6.3 confirmed 12 of 13 as fixed and one as partly fixed.
- Three new findings block linked time: a row exactly on the right edge, a rounding error that invents a source change at some widths, and a pan right after undo.
- Two more ways to lose a file were found on `main`. Comparing paths kept missing cases, so exports get a rule about content instead: they may only replace an exported layout or an empty file.

## 2026-12-27 | verify | Files are protected by content, not by path

- Sonnet 5.6 replaced the path rules for exports and saving. Six of the seven new tests failed on the old code; one is a guard.
- The lead ran Astra's unchanged probes: both ways to lose a file are closed. 151 app and 85 engine tests pass.
- No second model has read this change yet.

## 2026-12-27 | release | Linked time

- Opus 5.6 built it and Astra 6.3 reviewed it four times. All findings but touch pinch and a touchpad detail are fixed; the lead reran Astra's probes after each round.
- The last review advised against a release because of touch pinch. The lead released it as a known gap; see decision 30.
- The same review confirmed that the two known ways to lose a file are closed, and found four more points about saving, listed in [status](status.md).
- 218 app and 86 engine tests pass. Not verified: a real Hyprland desktop, real audio devices, touch devices.

## 2026-12-27 | verify | Four saving points fixed

- Sonnet 5.6 fixed them and saw every new test fail on the old code first.
- The lead ran Astra's probes: links stay links, and 50 simultaneous saves lost no layout. The probe for "Save settings now" was rewritten, because it demanded the old behaviour. 227 app and 86 engine tests pass.
- Not verified: network drives. No second model has read this change yet.

## 2026-12-27 | verify | Files of other programs are no longer taken for settings

- Astra 6.3 confirmed the four earlier saving fixes and found that a file with a key such as `settings` was replaced without a copy. Sonnet 5.6 fixed this and two rare cases around "Set aside" and the lock file.
- The lead ran Astra's three probes unchanged: every original survives. A copy of the owner's settings loads and saves without a notice or an extra file. 232 app and 86 engine tests pass.
- No second model has read this change yet.

## 2026-12-27 | build | Channel choice per panel

- Opus 5.6 built it and fixed touch and touchpad zoom. The lead reran Astra's touch and wheel probes unchanged: all pass.
- The lead's brief had left gaps in hidden panels and a tight memory limit; both were corrected before the review. 252 app and 91 engine tests pass.
- Not verified: a full graphics card, touch devices, a real Hyprland desktop and real audio.

## 2026-12-27 | verify | Channel choice reviewed: mono history corrected

- Astra 6.3 confirmed the levels, held pictures, hidden panels and touch input, and found two wrong statements about mono audio in the history. Opus 5.6 fixed both, a wrong warning about graphics memory, and the same kind of fault in toolbar, meters and oscilloscope.
- Merged with the file protection: 266 app and 91 engine tests pass.

## 2026-12-27 | verify | The copy of the original outlives the first save

- Astra 6.3 confirmed that files of other programs are safe, and found that a copy moved back over the settings could be lost with the next save. Sonnet 5.6 fixed this and very long file names.
- The lead ran Astra's restore case unchanged: one exact original is left. The case for long names was rewritten, because it demanded the old refusal. 236 app and 86 engine tests pass.
- Review rounds now find ever rarer cases. These fixes are released after the reviewer's cases pass; the next full review comes with the waveform view.

## 2026-12-27 | release | Channel choice

- The release check confirmed the earlier fixes and found one more wrong source name, in the toolbar. Opus 5.6 fixed it and three small points.
- Released after the lead ran the reviewer's cases on the merged code. The last change has not been read by a second model; that comes with the waveform view.

## 2026-12-27 | build | Waveform with running RMS

- Opus 5.6 built contract, engine and panel, and checked its tests with 33 deliberate faults. 291 app and 103 engine tests pass.
- It also fixed a cut-off label and a misleading message about copies, and gave every plot a text for screen readers.
- Not verified: a real screen reader, a real Hyprland desktop, real audio.

## 2026-12-27 | release | Waveform

- Astra 6.3 passed the released fixes for the kept copy of settings and the toolbar, and found four blockers in the waveform: edges that depended on the height, clipping words on mid and side, wrong times for screen readers, and arrow keys that got stuck.
- Opus 5.6 fixed them and the small points. The lead ran Astra's 11 cases on the result, with a check added for the columns: all give the right result, and the stacked case was repeated in the real app.
- The last fixes have not been read by a second model.

## 2026-12-27 | build | Spectrum graph

- Opus 5.6 built it without a contract change and checked its tests with 18 deliberate faults. 324 app and 104 engine tests pass.
- The lead played two known tones through the real engine in a private PipeWire graph: stereo, left and side read the expected levels.
- Not verified: real audio devices, a real Hyprland desktop, a real screen reader.

## 2026-12-27 | release | Spectrum graph

- Astra 6.3 confirmed the levels in 31,000 comparisons with its own calculation (worst error 0.001 dB) and passed the last waveform fixes. It found six blockers in how the graph chose column, moment and channel, and in the legend under a hover header.
- Opus 5.6 fixed them with one decision per frame, and the small points. The lead ran 12 of Astra's cases on the result: all give the right result. In one, the check of the printed frequency was replaced by the position of the dot, because names have more digits now.
- The last fixes have not been read by a second model.

## 2026-12-27 | build | Bass view

- Opus 5.6 built contract, engine, panel and layout, and checked its tests with 23 deliberate faults. 359 app and 114 engine tests pass.
- The lead played two tones 11.7 Hz apart through the real engine in a private PipeWire graph: two lines in the bass view, one pulsing band in the spectrogram.
- Not verified: real audio devices, a real Hyprland desktop, a real screen reader, GPU load.

## 2026-12-28 | build | Live loudness reset

- The live integrated reading requests the existing meter reset, with hover scope, keyboard focus and brief request feedback. The worker starts fresh measurements without restarting the stream.
- Tested with synthetic input and a headless UI; real audio, a desktop and a screen reader were not tested.

## 2026-12-28 | build | Analysis buffers and spectrum drawing

- Reserve each channel separately for the FFT and bandwidth meter. Tests check the capacity for mono and stereo.
- Draw the mean first without sorting a temporary list. Solid curves hand their points to the painter without copying; a test checks allocation reuse.
- Added [workspace Clippy checks](development.md#check). No claim about overall frame time or live CPU load.

## 2026-12-28 | build | Mid + Side spectrogram

- Added a per-panel blend with paired Mid and Side readings, a balance legend and stereo-mean brightness. Mono is labelled separately. See [rendering](rendering.md).

## 2026-12-28 | build | Musical crosshair

- Spectrogram, Mel and spectrum graph readings now relate cursor frequency to the nearest note. This is a conversion, not pitch detection.

## 2026-12-28 | release | Bass view

- Astra 6.3 confirmed the levels in 9,048 comparisons and passed the last spectrum graph fixes. It found three blockers: a time axis that could end after the audio, a narrow frequency range that was not kept, and a loss mark erased by a change of the FFT size.
- Opus 5.6 fixed them and merged the branch with the notes, the Mid + Side blend and the meter reset, which another session had released meanwhile. It also fixed missing names of mono parts in the blend and a divider that moved when a panel's menu opened.
- The lead ran 12 of Astra's cases on the merged code; one needed a new field. All give the right result. Range, notes and two close tones were checked in the real app. The help of the blend no longer covers the picture; it stays on the legend and in the options.
- The last fixes and the merge have not been read by a second model.

## 2026-12-28 | build | References

- Opus 5.6 built contract, engine and comparison. 39 of 40 deliberate faults were caught by tests. 416 app, 144 engine and 2 core tests pass.
- The lead analysed a generated WAV file and compared it with known tones through the real engine: +6.0 and -6.0 dB, as calculated. The saved levels were within 0.001 dB.
- One test run of the lead used the user's session bus and may have opened a file dialog on the real desktop; tests are cut off from it now.
- Not verified: real audio devices, a real Hyprland desktop, real file drop, compressed files as references.

## 2026-12-28 | release | References

- Astra 6.3 confirmed the band levels within 0.0014 dB and passed the bass fixes, the notes, the Mid + Side blend and the meter reset. It found four blockers in the references: averages across a break, audio after the cursor, a notice that named another reference, and long names that could not be read back.
- Opus 5.6 fixed them and eight smaller points. It also fixed released faults: MP3s without a length header were measured only in part, an intact piped WAV was called damaged, and some file commands could act on another layout or window than the one that asked.
- The lead ran 10 of Astra's cases on the final code, compared known tones again (+6.0 dB as calculated), and clicked "Name…" in the real app with another reference in focus.
- These last fixes have not been read by a second model.

## 2026-12-28 | release | Small windows keep the split shares

- Astra 6.3 found in the review of the task layouts that a very small window changed the user's split shares for good. The lead reproduced it in the released version at 320x240 and 260x160.
- Opus 5.6 fixed it. The lead repeated the test with a copy of real settings at five sizes: nothing changes, and a divider moved on purpose is still saved.
- Astra passed the fixes after the references review.
- This fix has not been read by a second model.

## 2026-12-28 | release | Layouts by task

- Opus 5.6 built the layouts. Astra 6.3 passed the values and old settings, and found three blockers: overwritten split shares (released before as a fix of its own), references that reached a copy of the layout, and options outside very small windows.
- Opus 5.6 fixed them, one undo step per drag, and layout names in the palette.
- The lead ran 10 of Astra's cases on the final code, with one call adapted to its new signature, and repeated the wrong-layout case, the palette and the smallest window in the real app with a copy of real settings.
- These last fixes have not been read by a second model.

## 2026-12-28 | release | Contrast, tilt and exact readings

- Opus 5.6 built contrast and tilt. Astra 6.3 passed the colours, the split shares and the last layout fixes, but blocked the release: picture and pointer could disagree by one pixel, squeezed pictures named the wrong note or time, and tones exactly at the ends of the range faded. The last two were in released versions.
- The lead had reported no remaining level error after a check that only looked for the loudest pixel nearby. That was wrong; the check now looks at every pixel.
- Opus 5.6 fixed all three. In the lead's check, 36 combinations of tone, range, size and scale each have exactly one pixel that reads the tone, with its level, frequency and note. Astra's cases for the pointer pass unchanged; those for the shader need the old interface and were not run.
- The new table and readings have not been read by a second model.

## 2026-12-28 | build | Local time and comparison

- Sol added source-stamped attack estimates in the worker, then an optional local grid, tap tempo and comparisons of hits or consecutive beat spans. These are display tools, not transport sync.
- Waveforms bound peaks separately from the cursor. Floating groups retain their requested size and position. A reference no longer splits a drag. MP3 audits check packet counts and meter resets leave stereo history intact.
- Astra independently checked these earlier fixes and the pixel table from the previous entry. It found three issues in comparison: an interruption could stay latched, missing waveform data could pair nonadjacent beats, and overlapping hits trapped the cursor. Sol added regression tests and corrected all three.
- The lead exercised two synthetic hits in a private PipeWire graph on an isolated screen and returned to seconds. The Linux notice inventory matched 315 registry packages. Real desktop use and binary redistribution remain separate checks.
- Astra passed the scoped fixes. The lead reran all 14 independent probes unchanged, checked navigation over overlapping hits in the app, and supplied the missing audible meter event in a waveform test whose silent-source overlay appeared under load. The same deliberate pause reproduced the failure before the fixture change and passed afterwards.

## 2026-12-31 | docs | Wiki reorganized from the session history

- Read all sessions since the start again. Added what was only said there: the [roadmap](roadmap.md) with design coverage and 44 open ideas, decisions 53 to 60, and a [checklist](development.md#test-what-reviews-keep-finding) of faults that reviews keep finding.
- [Views](views.md) is split from [user experience](ux.md), [rendering](rendering.md) and [measurements](measurements.md) are grouped, and [status](status.md) lists the present instead of a history. The [architecture](../architecture.md) maps tasks to source files.
- Corrected: pinch zoom, still called broken in decision 30, was fixed with the channel choice. Entries above that say no second model had read a fix are superseded by the later reviews.
- The wiki lint also checks anchors. README has a key table and pictures of the Mix and Bass layouts, taken from the demo signal on a virtual screen.
