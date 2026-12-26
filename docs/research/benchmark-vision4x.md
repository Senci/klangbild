# VISION 4X as a benchmark for Klangbild

The useful unit is one event, not four instruments. Find a bass hit, check whether its tail overlaps the next one, see which frequencies persist, then check what happens in stereo. Preserve that short path. Don't reproduce the dashboard.

Scope: full edition. Documentation, pictures and user reports, not a plug-in test. No installer or binary obtained. Source keys below link to URLs; page numbers refer to the supplied PDF. “UNVERIFIED” means the evidence doesn't settle it, not that the feature is absent.

## Evidence key

- [E][e] Excite product page; [P][p] Plugin Boutique listing (including supplied cache); [M][m] manual pp. 1–4, including figures. The [FAQ][f] manual link returned the same PDF byte for byte.
- [F][f] Excite revision history (through 1.2.2 on the page); [K][k] KVR's August 2023 report on 1.1.0. Prefer these over the earlier manual on changes.
- [R][r] MusicRadar, Jon Musgrave, April 2023; [B][b] Basic Wavez, Imaginate, January 2024. [G][g] Gearspace discussion; [U][u] AudioSEX discussion. Reports are attributed, not population estimates.
- [UI][ui], [frequency history][sg], [bars][ba], [wave][wa], [phase][ph]: all five gallery JPEGs inspected. GIF links below are the actual media from [E][e], not the similar retailer encodes.

## Control inventory

| Area | Interaction and consequence | Evidence / limits |
|---|---|---|
| Workspace | Four simultaneous plots, plus two level meters. Single resizable host surface; drag shared intersection to trade width and height, collapse to two or one; rotate arrangement 90° for an upright spectrum. | [M pp.2–3][m] [R][r] [B][b] [resize GIF][move]. “Windows” in [E][e] does not establish independent OS windows, duplicate views or arbitrary docking: UNVERIFIED. |
| Settings | Lower-left gear opens advanced controls; Tab added in 1.1.0. Drag numeric boxes or click and type a value. Help text advertised. | [M pp.2–4][m] [F][f] [P][p] |
| Presets | Factory choices including Noisia's; user menu, save as and set current state as default. Default loading from preferences restored in 1.1.0. | [M p.3][m] [E][e] [B][b] [F][f]. Exactly which geometry survives a host restart: UNVERIFIED. |
| Channel | General selector for stereo, L, R, mid, side. Listen can make monitored audio follow that selection instead of hearing the full mix. | [E][e] [B][b] [R][r]. [M p.3][m] lists only stereo/L/R. M/S normalization and independent panel routing UNVERIFIED. |
| Inspection | Play/pause freezes displays and meters; wheel/trackpad zoom and scroll; crosshair, bottom hover readout for frequency/pitch, note detuning, dB and time or musical position. | [M p.2][m] [P][p] [R][r] [wave][wa]. Exact modifier map, stored duration, background collection and sample-accurate cursor linkage UNVERIFIED. |
| Time base | Factor selects a duration or musical fraction; multiplier repeats it (1/1 × 4 for four bars in the manual). Continuous scroll or redraw a looping span with overlay. | [M p.3][m] [E][e]. No inference about how old passes decay. |
| Transport | Sync follows DAW playback and only analyses during playback per manual. Trigger restarts on received MIDI; useful for comparing attacks. | [M p.3][m] [E][e]. Not evidence of MIDI clock following, note filtering, audio onset detection or hostless tempo lock. |
| Spectrogram | Time across, frequency up, level encoded by colour. Hz bounds focus the band; dB bounds set visible threshold and brightness. Freeze, scroll and zoom into the history. | [M p.3][m] [E][e] [still][sg]. Nonuniform frequency spacing visible; exact warp UNVERIFIED. |
| FFT | Transient 2048 for timing; All-round **4098 as printed** for compromise; Harmonic 8192 for frequency detail. | [M p.4][m] [E][e]. Actual middle size UNVERIFIED; don't silently change it to 4096. Window, overlap, scaling and latency UNVERIFIED. |
| Low end | Advertised as enhanced. There is substantial vertical room below 100 Hz and distinct bright ridges; this demonstrates legibility, not two-tone discrimination. | [E][e] [still][sg]. Multirate DSP, effective bandwidth and comparative superiority UNVERIFIED. |
| Colour | Ten maps. Map Curve redistributes the ramp; Map Bias emphasizes high or low frequencies in brightness, independently of visible Hz/dB bounds. Figure shows separate sloped and horizontal editors. | [E][e] [M p.3][m] [R][r] [B][b]. Descriptions differ on what Curve operates on; axes, function, pivot and units UNVERIFIED. |
| Spectrum shape | Bar count from 4 through 120 then line; movement time 1–2000 ms; peak-hold duration before separate markers fall. Flatten toggle in advanced settings from 1.1.0. | [M p.4][m] [R][r] [F][f] [bars][ba]. Bucket reduction, fall law, flatten compensation and an independent rolling live average UNVERIFIED. |
| Persistence | Spectrum Highlight can use grey or mapped colour. Gate sets the level criterion; Time is required sustain per manual, not necessarily fade time. | [M p.4][m] [E][e] [B][b]. Figure examples: 60 bars, 686 ms speed, 1 ms hold, 100 ms sustain, −36.7 dB gate; not established defaults. |
| Factory references | Select a genre; reviewers count 17. Average and maximum lines, shaded interval and red excess. Vendor says based on hundreds of tracks; manual warns mastered levels may not suit a mix. | [E][e] [M p.4][m] [R][r] [B][b] [animation][bars]. Corpus, normalization and statistic definitions UNVERIFIED. Don't treat the ribbon as a standardized dynamic-range measurement. |
| User references | From 1.1.0 add via settings → Reference → User → + Add Curve; run audio through the analyser to capture. Shift-drag to move curves vertically. | [K][k] [F][f] [P][p]. [R][r]'s earlier lack of generation is outdated. Direct file analysis/import, aggregation and save format UNVERIFIED. |
| Waveform | Magnify two lanes to inspect envelopes or cycles. Highlight selects grey vs mapped pitch information; Headroom scales vertically and adds marks for excursions above 0 dB. | [M p.4][m] [E][e] [wave][wa]. [B][b] also describes intensity. Frequency estimator, separation from level, decimation and intersample detection UNVERIFIED. |
| Level meters | Adjacent VU and RMS, VU Speed control (2000 ms in figure); VU hover text and RMS accuracy update in 1.1.0. | [M pp.2,4][m] [F][f]. [B][b] calls them dBFS/RMS. RMS coupling to speed, reference level, weighting and integration windows UNVERIFIED. |
| Stereo | Oscilloscopic goniometer plus horizontal −1…0…+1 correlation indicator. Gain Highlight advertised; no separate tuning controls documented in supplied manual. | [E][e] [phase][ph] [R][r] [B][b]. Correlation formula/window, persistence and brightness rule UNVERIFIED. |

## What the pictures teach

I rendered all four PDF pages and inspected the settings figures separately. For each GIF, ffmpeg extracted six frames starting at zero, row-major in a 2×3 sheet. Strides below are frame indices, not elapsed milliseconds. Observations and design judgments, not measurements of rendering speed.

| Media / stride | What changes or stays put | Takeaway |
|---|---|---|
| [Main][main] / 27, [UI][ui], [M p.2][m] | A dark interruption travels left above a thinning in both wave lanes. Attacks form vertical strokes; sustained tones form horizontal lines. Sideways bar tips meet the same frequency ruler as the image. | The eye can travel straight down for timing or across for energy. Preserve those correspondences even when the plots are no longer adjacent. |
| [Movement][move] / 18 | The divider moves left and up, then back. Wave and image keep a common width while the stereo trace gains space. | A single drag is efficient, but enlarging one analysis also reflows unrelated plots. The little corner controls and meter scales become hard to find. |
| [Sync][sync] / 11 | A blank field fills from the left with evenly spaced descending ridges; wave packets appear at matching horizontal positions. The bar fill retreats while marks remain. | A stationary origin beats scrolling for comparing successive hits. This shows alignment, not an actual host clock or a measured phase error. |
| [Colour][colour] / 8, [spectrogram][sg] | Similar stacks of thin harmonics remain visible under successive ramps. Dark valleys separate attacks; the brightest low bands broaden into near-white strips in the still. | Luminance separation does the heavy lifting. Once hot regions merge, extra hues cannot tell the peaks apart; provide a visible ceiling and actual levels. |
| [Freeze][freeze] / 15 | The same sequence of strikes stays in place while much of the weaker texture disappears and returns. | Re-mapping a held image is useful. The frames don't establish which control was used or prove increased resolution. |
| [Graph][bars] / 15, [bars][ba] | Broad rectangles become thin columns, then a ragged continuous profile. A smooth band stays behind them. Detached dashes preserve an older contour; small excess caps stand out. | Separate current, recent maximum and comparison by shape. In the dense view fills compete; avoid colouring an entire trace as a verdict. |
| [Wave][wave] / 19, [still][wa] | Four decays become two, one, then individually spaced cycles in both lanes. The attack is brighter than the tail. | Keep the onset anchored through zoom. A sequence of triggered scope snapshots cannot substitute for continuous history. |
| [Stereo][phase] / 15, [still][ph] | Bright angular paths change inclination against faint guides. The small bottom marker crosses zero and changes colour; the still shows faint and strong strokes. | Path shape conveys structure; a labeled signed number would survive shrinking better. A still cannot identify the persistence model. |

## Friction worth designing against

- [MusicRadar][r] liked focus ranges, colour consistency and genre comparisons but found all panes together CPU-heavy, level/correlation controls limited and no integrated standalone player. [Excite][f] later reported threading, metering and GPU-warning changes. Present load, regressions and current player support UNVERIFIED.
- [Basic Wavez][b] valued a consistent set of instruments and references, preferred an upright graph, wanted adjustable stereo persistence and considered price a possible hurdle. These are preferences, not failures.
- [Gearspace][g] includes reports of Logic crashes, CPU spikes on older hardware, sluggish controller response in a multi-monitor setup, surprise that Listen changed audio and confusion getting standalone input. Other posters report no graphics problem; one saw improvement with presets. Causality and incidence UNVERIFIED.
- [AudioSEX][u] includes an ergonomics complaint without a reproducible task. Treat as weak evidence. Test whether a new user can find the source, recover a hidden plot, and compare the same hit without opening global settings.

## Snapshot of Klangbild, read only

`main` 0f954ce: contract and research, not a shipped app. Below, A = `build/app` e3eed81 plus the in-progress untracked `crates/klangbild/src/`; D = `build/engine` 909656e, `crates/klangbild-engine/src/`; C = `crates/klangbild-core/src/lib.rs` (identical across trees). Paths are local evidence. No runtime claims.

- A `main.rs:1` was an empty entry point; `Cargo.toml:12` depends on core, not the live engine. `demo.rs:40–68` implements Engine. Panel code, menu declarations and state transitions below are **not** end-to-end availability.
- C `82–118,139–161,222–241` has one analysis configuration, a combined-channel tone/Mel row, scope records and nonblocking command/events. D `events.rs:66–109` caps rows at 256 and coalesces snapshots. A `live.rs:200–221,254–280` skips incoming plots while frozen and infers holes on return.
- D `worker.rs:112–132`, `audit.rs:29–52,169–195`: file audit replaces live analysis and returns a report. `capture/mod.rs:780–794` returns before command attachment on setup failure, distinct from retrying a failed connection. See `docs/wiki/status.md:15–27,45–49` for integration and validation gates.

## Parity and cuts

P0 = foundation before more plots; P1 = useful comparison workflow; P2 = targeted refinements; cut = intentionally not a clone. Column two links to the evidence above.

| Feature | VISION 4X | Klangbild now (code, not shipped) | Target | Priority |
|---|---|---|---|---|
| Arrangement and sizes | [Coupled dividers, rotation][r] | A `layout.rs:165,521–532`, `window.rs:47–95`: tree, tabs, shares, maximize intent | Wire split, exact %, duplicate, lock, undo and compact mode | P0 |
| Multiple windows | [One surface documented][r] | A `workspace.rs:217–299`: detach/return/close model | Real restorable Hyprland windows, one engine/device | P0 |
| Presets | [Factory/user/default][m] | A `layout.rs:751–825`, `document.rs:20–78,271–293`: five built-ins, drafts, exchange, history | Task layouts, scoped reset, durable drafts | P0 |
| Input | [Standalone routing friction][g] | D `lib.rs:38–73`, `capture/mod.rs:564–587`; A `demo.rs:34` | Picker, signal state, no silent fallback, offline without PipeWire | P0 |
| Freeze, zoom, hover | [Inspect history][p] | A `panels/spectrum.rs:133–169` local hover, `live.rs:209` freeze discards updates | Cross-window sample cursor, pin, pan, uninterrupted resume | P0 |
| Time–frequency | [Three FFT modes][m] | D `analysis/spectrum.rs:139–165,265–294`; A `settings.rs:57,129–145,165–194` 1024/2048/4096/8192 global; log/linear and Mel | Keep calibration, name support in ms and Hz; visible gaps | P0 |
| Projection | [Five global modes][e] | D `analysis/spectrum.rs:151–165` stereo power and internal M/S; A `settings.rs:43,85–92` trigger L/R only | Independent display projection; no audio routing | P1 |
| Wave history | [Two lanes and colour][wa] | C `154–161`; D `analysis/scope.rs:35–57`; A `panels/scope.rs:28–45` short triggered records only | Contiguous extrema, sample zoom, overs; optional band tint | P1 |
| Spectrum | [Bars/line, hold, sustain][m] | A `panels/mod.rs:36–45` no graph; STFT available | Upright trace, linear-domain average, finite peak trail, optional bars | P1 |
| Reference | [Factory and captured][p] | C `211–231` audit only, no curves | Own live/file statistics, interval and signed differences | P1 |
| Low end | [Enhanced claim][e] | D `analysis/mod.rs:31–33` accepts up to 16384; one shared FFT | Independent slow bass view with explicit delay | P1 |
| Time comparison | [Host, loop, MIDI event][e] | D `analysis/scope.rs:83–96` edge trigger only | Local beat grid, tap, attack-aligned passes | P2 |
| Contrast | [Ten maps, curve, bias][e] | A `settings.rs:37,165–178`, `shaders/history.wgsl:117` four palettes, linear level mapping | Calibrated key, reversible contrast and tilt | P2 |
| Levels | [VU, RMS, overs][m] | C `174–201`, A `settings.rs:46–54,270–286` peaks, LUFS, hits, quiet RMS ≠ running RMS | Add explicit running RMS; retain uncertainty; no faux VU | P1 |
| Stereo | [Trace and correlation][ph] | D `analysis/mod.rs:190–216`; A `settings.rs:238–259` width bands, gain, decay | Retain, expose band focus and signed compact readout | P0 |
| File work | [Earlier player limitation][r] | D `audit.rs:169–195`; A `panels/audit.rs:21` report UI | Audit plus file comparison without playback | P1 |
| Listening and genre targets | [Listen][b], [mastered presets][m] | C `109–118` neither | No output path, opaque targets or copied curves | Cut |

[e]: https://www.excite-audio.com/vision
[p]: https://www.pluginboutique.com/product/2-Effects/25-Spectral-Analysis/9301-VISION-4X
[m]: https://static1.squarespace.com/static/61362d681567f64bc6563ba1/t/6473287668830d4fa7891315/1685268598884/VISION_4X_-_User_Manual.pdf
[f]: https://www.excite-audio.com/faq
[k]: https://www.kvraudio.com/news/excite-audio-updates-motion-harmonic-to-v1-0-1-and-vision-4x-to-v1-1-0-58526
[r]: https://www.musicradar.com/reviews/excite-audio-vision-4x
[b]: https://basicwavez.com/plugin-review-vision-4x-audio-analyzer/
[g]: https://gearspace.com/threads/excite-audio-announces-vision-4x-a-plugin-collaboration-with-noisia.1395032/
[u]: https://audiosex.pro/threads/vision-4x-analyzer.71507/
[ui]: https://banners.pluginboutique.com/7qkujef77wusjfbabpvvsyihxjo3
[sg]: https://banners.pluginboutique.com/7ssafirokhehp2o14if5j6mqwp27
[ba]: https://banners.pluginboutique.com/b4uajq0y47wi2543r55dipgkyev3
[wa]: https://banners.pluginboutique.com/h957ko0kkng04thlctzi44lipsa1
[ph]: https://banners.pluginboutique.com/ws6074f7jyi4a4ats38lyn9cgrbz
[main]: https://images.squarespace-cdn.com/content/v1/61362d681567f64bc6563ba1/4acdd3b9-9d23-4b0c-8b29-803328e8e405/Main-EA.gif
[move]: https://images.squarespace-cdn.com/content/v1/61362d681567f64bc6563ba1/65110365-29be-4ab2-9cf1-082c9c0a9fe7/movement-full+quality.gif
[sync]: https://images.squarespace-cdn.com/content/v1/61362d681567f64bc6563ba1/ed81ebf0-feaf-4987-9742-1772a51cf793/sync-full+quality.gif
[colour]: https://images.squarespace-cdn.com/content/v1/61362d681567f64bc6563ba1/53074392-d000-4ece-81d6-be5829d3a4b2/spectrogram-full+quality-v3.gif
[freeze]: https://images.squarespace-cdn.com/content/v1/61362d681567f64bc6563ba1/055ac027-a572-4b79-ada8-b12c23be32e6/Freeze-full+quality.gif
[bars]: https://images.squarespace-cdn.com/content/v1/61362d681567f64bc6563ba1/2b69787b-ef86-425e-a4bd-3fbaace7f29a/bargraph-high+quality.gif
[wave]: https://images.squarespace-cdn.com/content/v1/61362d681567f64bc6563ba1/bbff2b65-25df-42a4-91a5-2f4c40fb1e03/waveform.gif
[phase]: https://images.squarespace-cdn.com/content/v1/61362d681567f64bc6563ba1/e9b8e575-1264-41f4-92e7-71d2be395ba1/PCM-gif.gif
