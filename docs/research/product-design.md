# Klangbild — one event, many views

A mixer should be able to stop on a kick, separate the bass tail from the next attack, compare the sides, and send the meters to a narrow tile without losing the instant under inspection. That is the release scenario. This is a proposal, not current functionality. See `benchmark-vision4x.md` for source-by-source parity and local code locations.

## Decisions and boundaries

1. **Ship a workspace before another instrument.** Make one panel work at arbitrary sizes; let people compose the rest. Unlike the [shared divider][review], resizing a meter must not resize an unrelated pair of plots.
2. **Link by sample, not by proximity.** Keep the fast visual comparison in the [moving example][motion] even after detaching, changing scale or rearranging. Freeze the view, not the measurement.
3. **One source; independent questions.** Compare L and side simultaneously, without a [monitor switch][channels], changing PipeWire routing, or running an analyser per panel. No playback, frequency solo, virtual devices or simultaneous second input.
4. **Show the price of detail.** Label bandwidth, support, delay, units and missing evidence. Replace the unquantified [bass claim][vendor] with a separable-tone test. No cosmetic sharpening, automatic “bad phase” or codec verdicts.
5. **Compare like with like.** Go beyond [captured curves][curves] with native file analysis, visible coverage and signed differences in identical bands. No genre targets, corrective EQ, magic flattening or scores.

Project constraints: `AGENTS.md`, `docs/wiki/{ux,rendering,measurements,decisions,status}.md`, `docs/research/signal.md` and `docs/architecture.md`. Everything below is a design choice or a derived test unless linked. Runtime performance, compositor integration and user preference are UNVERIFIED.

## First run, arrangement and recovery

- One slim strip: **Source · state** at left, **Live / Held · span** centered, **Layout · Add** at right. A source click lists default output, named outputs, app streams, microphones and synthetic demo in separate groups; show rate, layout and activity after selection. Start with a moving, explicitly labeled demo; offer default output as the first action. Never auto-select a microphone.
- Connecting shows the target; silence shows a running sample clock, not a spinner. Lost shows the old label, Retry and Choose source. No graph? Keep Demo and Open file working. A pinned app that disappears requires reselection. Never let a new label describe an old image.
- Each header: descriptive noun, channel selector, optional link letter, local options. Hover or keyboard focus reveals actions without shrinking the plot. A single options popover has common controls first; expand for precision. Live preview, one undo per gesture, per-field reset, reset panel, reset layout, reset preferences separately. Confirm destructive resets.
- Drag a tab: show center to join, edges to split, translucent preview with resulting size; Escape cancels. Duplicate preserves options, not identity. Drag a 1 pt divider via an 8 pt hit area, show both percentages; click its value for exact share of parent, double-click for equal. Lock disables structural edits only. Maximize is a reversible lens, never a saved tree mutation.
- Detach panel or whole tab group using its menu, shortcut, or drop outside when detectable. Each native top-level has a full independent split tree and bare mode. One engine, one device, one session controller. Stable title `Klangbild · 2` from saved window number, never track text. Expose Copy title for compositor rules. Restore contents and requested logical size, not position/workspace; accept assigned dimensions without resizing back (`docs/wiki/ux.md:43–51`).
- Return to the recorded parent slot if still present; otherwise append as a split on the main window's longer axis. Closing a satellite returns its tree by default; optional close-to-reopen stack. If creation fails keep the original tree and focus. Moving between windows is one undo transaction, not close plus add. Don't require cross-surface drag.
- Save a named multi-window draft on each completed edit, including split shares, tab order, view options, group and bare state. Explicit Save updates the baseline; switch preserves drafts. Duplicate, rename, delete with Undo, import as a new name, export portable JSON. Never include source IDs, PCM, paths or private references. Extend `document.rs:20–77` v2 → v3; materialize old factory trees before renaming, migrate fields individually, preserve unreadable originals and write atomically. Use `WindowLayout.number`, not transient `PanelId` (`layout.rs:105–146`).

### Five starting arrangements, not feature bundles

| Shortcut / job | Arrangement in logical points or parent shares | Question and first action |
|---|---|---|
| Ctrl+1 · Mix (default) | 1120×760 requested. Full-width upright spectrum above a full-width spectrogram, 45:55. A 36 pt level strip below both; waveform is a tab beside history. | What persists? Hover a ridge to project its frequency into the graph. Add the waveform below via Split, not a new layout. |
| Ctrl+2 · Bass and sidechain | Waveform 30%, fast history 35%, slow 20–300 Hz history 35%, vertically aligned. Local four-beat span; optional attack comparison. | Is bass returning before the next hit? Compare gain recovery by eye in the mixed input; don't claim access to the sidechain or measure compressor gain reduction. |
| Ctrl+3 · Master | Spectrum in comparison mode over stereo field, 60:40; separate 280×640 meter window for true peak, M/S/I loudness, RMS, hits. | Capture a reference and compare at an explicit trim. Choose targets, never treat a preset as a compliance check. |
| Ctrl+4 · File audit | Report occupies 58% of width; file band profile and saved comparison on the right, no live axis. | Drop a file, inspect coverage and per-channel evidence, optionally build a curve. Explain before pausing live input; cancel safely, retain previous report, offer explicit return to source. No fake file transport. |
| Ctrl+5 · Tile | 260×160 requested, bare single panel, spectrum with level strip; F6 cycles compact tabs for correlation or history. | At a glance: hot peak, broad balance, signal present. B restores chrome; no tiny replicas of the desktop. |

Below 420 pt hide the persistent legend, not units on focus; below 240×110 show a single key value or a clean trace plus state. Offer temporary stacked tabs if siblings cannot fit; never rewrite saved splits. In bare mode a focused edge reveals controls. Test 180×96, 320×180 and 1440×900 at 1×/1.25×/1.5×/2×, both themes. No overlap, inaccessible action or forced minimum; apply display scale once.

## The instruments

- **Frequency history**: calibrated STFT, time rightward, log 30 Hz–min(20 kHz, Nyquist) initially, linear available. Default 12 s, −110…0 dBFS. Separate Mel option retains 80 integrated power bands and their own legend. Keep the 2048/512 fast transform; offer 1024, 4096 and 8192 globally with support preview. A slow bass instance is independent; do not splice differently timed spectra into one seamless image.
- **Spectrum**: conventional horizontal Hz and vertical dB. Live fine line, heavier trailing 500 ms mean, fine dashed 1 s maximum. Toggle each directly in the legend. Optional 24/48/96 peak columns for small views. A persistent-bin underline is opt-in. No animation easing on measured levels. Compare explicitly switches to band power; show average, optional maximum, reference and Δ, never subtract a tone from a band.
- **Wave history**: two signed lanes, ±1.2 initially, zero and ±1 guides, separate strict-over marks. Fit extrema at distance; reveal actual samples and straight connecting segments at close zoom. Optional three-band tint to separate click from body, not pitch detection. Keep **Scope** separate for periodic signals: existing shared L/R or mono edge, Auto/Normal and 20 ms record; local lane choice, zoom and thickness. Scope trigger never repositions history.
- **Stereo field**: equal aspect, orthogonal side/mid guides, labeled signed correlation and optional six width bands. 0.35 s decay adjustable or off. Hover a width band to bracket its extent in frequency views. Negative isn't failure. **Levels**: reorderable full or compact meters; retain channel peaks, true-peak estimate, LUFS states, hits, DC and quiet-block RMS. Add explicit 300 ms RMS instead of an ambiguous VU simulation.
- **File report**: preserve channel identities, progress, sample count, incomplete status, peak evidence, quiet-block statistic and bandwidth/edge caveats. Use `Reading` labels in text: waiting, unavailable with reason, provisional, partial. Don't report a validated LUFS above 48 kHz or conformance at any rate; preserve `signal.md` restrictions and true-peak caveats.
- Spectrogram, Mel, spectrum, waveform and scope each choose Stereo / L / R / Mid / Side. Stereo means mean channel power in spectra and two lanes in time. Keep stereo diagnostics pair-only, and levels/report on physical channels (filter visible channels, never reinterpret LUFS). Mono exposes one Mono lane; remember incompatible choices disabled with a reason. Other layouts: per-channel report only. Never infer M/S from stereo magnitudes.

## One time model, even across windows

- Store a group letter on each view (A by default; Independent opts out of navigation). One session owns the source epoch, per-group visible frame interval `[a,b)`, hover `(epoch,frame,Hz?)`, pinned cursor and optional selection. Convert through the plot's inner rect: `x = left + width × (frame−a)/(b−a)`. Match gutters for stacked plots. Unequal widths share time, not pixels; frequency links pass Hz, not row indices. No links across epochs or to an unrelated file.
- Click the letter to join A/B, create a group or unlink. Preview affected panels by outlining them across windows; toggles for Time and Frequency let two differently zoomed plots share just the cursor. Joining adopts the destination interval; leaving copies it. Undo restores the previous link and viewport. Frequency-range syncing is opt-in; cursors never change another panel's channel or range.
- One consumer drains `Engine::poll` through `None`, indexes by epoch and sample stamp, publishes immutable generations to every viewport. Never poll separately in windows. Wave samples have exact frame indices, FFT rows are centered, meter/stereo ends exclusive, scope uses its start plus fractional trigger. A single snapshot of state per redraw cycle; no feedback loop from remote hover.
- In follow mode use latest input boundary for the common right edge. Leave incomplete FFT support visibly pending on the right; draw each row at its center, never stretch it to “now” or slow the waveform for bass. If only rows are available, infer the boundary from center + N/2. Smooth pan only between known boundaries; no extrapolated samples. Mark missing publications separately from actual input drops; never join across either.
- Hover draws a hairline across histories, a frequency tick in the graph and a local readout with actual sample time, bin center or band edges, value, units and optional nearest note. Preview the spectral slice nearest that time within half a hop, earlier wins ties. A pin keeps the slice while live moves. Mark offscreen pins at the edge. For scope show a cursor only inside the actual record; meters and stereo show their own timestamp, not fictitious historical values.
- Space holds **all** windows including independent panels, clocks, traces and meter snapshots at one session boundary. Retain the last snapshot ending at or before it; show age where different. A held graph follows the held cursor, using only preceding rows. Inspection never resets meters. Status, file jobs and capture progress remain live and clearly separate. New source? Label the held epoch and offer Jump to new source; don't relabel or append to it.
- Pin immutable chunks of the retained horizon on hold; keep consuming into a bounded live ring off the paint path. Resume swaps to the latest generation without replay, blanking the held interval or inventing a capture gap. Expired history is labeled, not zero. Stop releases live PCM and clears held audio after confirmation. No continuous repaint in a held or idle window; wake for user input, state changes or explicit job progress only.
- Target 12 s of shared history; allow up to 40 s subject to budget. At 48 kHz, 12 s raw stereo f32 ≈4.39 MiB; 1125 fast rows × 1105 f32 values ≈4.74 MiB per projection plus ≈2.37 MiB u16 GPU copy. Cap history at 128 MiB CPU and 96 MiB GPU including held/live and reduction buffers. Reserve for hold before granting span, shorten advertised horizon with explanation, then decline extra streams rather than evict a pin. No disk spool.

### Input grammar

| Gesture | Result | Keyboard equivalent |
|---|---|---|
| Hover, click, second click | Preview, pin, unpin. Readout avoids pointer. | F6 next panel, arrows step row/bin (sample on zoomed wave), Enter pin, Esc clear |
| Wheel/pinch in plot | Zoom horizontal axis about pointer; wheel over ruler changes that ruler only. Shift-wheel pans. Suspend follow on historical navigation; no effect behind popovers. | +/− focused axis, Shift+arrows pan, End follow; Ctrl+± reserved for UI scale |
| Drag plot; Shift-drag span | Pan; select and show duration. Selection stays in sample coordinates. | Bracket keys set ends; Z fits selection |
| Double-click ruler/plot/header | Reset that axis / all view axes / maximize or restore; never reset DSP by accident. | 0 fit, M maximize, O options, E equalize |
| Tab menu or drag | Split, reorder, duplicate or detach; keyboard can select destination and share. | Ctrl+D duplicate, Ctrl+N detach, Ctrl+Shift+N group, Ctrl+Shift+M return, Ctrl+Alt+arrows resize |
| Source strip / layout menu | Hold, reopen, undo, command search and every operation above. | Space hold, Ctrl+Shift+T reopen, Ctrl+Z undo, Ctrl+K palette |

Extend `action.rs:82–151`; searchable labels, accessible names and values, visible focus, conflict-checked rebinding. Text input owns keystrokes while editing. Use explicit announcements for pins, errors and completed jobs, not each frame. Reduced motion disables trails, interpolation of scroll position and transitions, never skips measurements.

### Time without a host

Default seconds, continuous. Choose local beats for projection only; enter BPM, tap T, set beat one at the cursor or the next detected attack. Label **Local**, always show seconds too. Span 1/2/4/8 beats or a custom duration; quarter-note beats, optional grouping accent every four. No assumption of DAW playback state. Reset phase after unknown loss.

For hit comparison, arm one-shot or repeat. Keep 30 ms pre-roll, draw a fixed 250 ms span and one previous completed waveform outline; stack previous/current history strips rather than blending heatmaps. Trigger again only after that span completes; show Waiting instead of free-running false matches. Beat mode uses successive selected spans, no pre-roll. Store anchors, not a second capture. Cut MIDI clock for v1: routing, transport loss and drift handling are not worth another clock domain for this task. Revisit only for a demonstrated external transport workflow. [MIDI retrigger][vendor] is a different behavior.

### Reference workflow

1. Spectrum → Compare → **Use next 30 s** or **Analyse file**. Show source, channel, elapsed/eligible coverage, Stop & keep and Cancel. Explain if a file will suspend live analysis; confirm, remember the previous intent, never reopen a vanished input. File jobs must work with PipeWire initialization unavailable. Use native decoded frames, no player or normalization.
2. Show stepped mean, optional thin max edge and subject mean. On hover show both levels, difference in dB and support. An explicit reference offset (0 dB initially, ±24 dB) moves both edges, not the input. Toggle full profile or difference around zero. Outliers are not clipping; no success/failure colour. Never smooth across unsupported bands.
3. Save only after naming. Local versioned profile = method version, projection, rate, window/hop, coverage, supported band powers and user label. Offset belongs to the panel. No raw audio, file path or identifying metadata. Reject invalid arrays/nonfinite powers, differing projections or methods. Show missing reference and Relink after layout import. Partial profiles are viewable but not reusable. Keep prior profile until successful replacement.

## Visual direction: printed instrument, not a glowing console

- Warm neutral surfaces, edge-to-edge rectangular plots, thin separators, no bezel, wordmark footer, central handle or permanent icon strip. Use existing Inter, 13 pt text, 11 pt numeric labels with fixed digit cells, 28 pt headers, 8 pt rhythm. Write channel and state in words when space allows. Simple original line marks plus text; no borrowed artwork.
- Dark: surface `#1B1B1E`, text `#EDEAE4`, focus `#E9A279`. Quiet→loud stops `#131415 #3D3234 #795249 #B17B56 #EABF82 #FFF5CC`. Light: paper `#F6F4EF`, text `#292522`, focus `#8B431B`; ink increases toward peaks: `#FFFDF7 #E3DAC5 #C8B191 #997958 #674334 #281C26`. Also provide monochrome. System follows portal live, manual override; missing portal uses dark with a visible choice.
- Equally spaced sRGB stops, monotone luminance in opposite directions, independent from chrome. Solid/dashed/dotted plus direct line labels, outlined overs, hatched gaps, hollow pending edge. Two-tone cursor remains legible over either endpoint. At actual size target ≥4.5:1 text and ≥3:1 focus on surfaces; base text computes to 14.31:1 dark and 13.82:1 light by [relative luminance](https://www.w3.org/TR/WCAG22/#dfn-relative-luminance) and [ratio](https://www.w3.org/TR/WCAG22/#dfn-contrast-ratio). Recheck composited states.
- Time rows go to shared ring textures, upload deltas only. Preserve extrema with hierarchical max plus validity masks when many bins/rows fit a pixel; no stride sampling (`shaders/history.wgsl:71–77,102–106` currently strides). Hover reports the winning bin/time for a compressed cell; keyboard can inspect individual bins. Use physical pixels once, cull occluded plots, decay by elapsed time, not frame count.

[review]: https://www.musicradar.com/reviews/excite-audio-vision-4x
[motion]: https://images.squarespace-cdn.com/content/v1/61362d681567f64bc6563ba1/4acdd3b9-9d23-4b0c-8b29-803328e8e405/Main-EA.gif
[channels]: https://basicwavez.com/plugin-review-vision-4x-audio-analyzer/
[vendor]: https://www.excite-audio.com/vision
[curves]: https://www.pluginboutique.com/product/2-Effects/25-Spectral-Analysis/9301-VISION-4X

## Contract delta — `klangbild-core/src/lib.rs`

Separate contract commit, no GUI types or new dependencies. Keep `Engine`, `Stamp`, `AnalysisConfig`, default 2048/512, scope and audit structures. Use existing `Arc`, `PathBuf`, `Format` and `Reading`. Add these declarations:

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Projection { #[default] Stereo, Left, Right, Mid, Side, Mono }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Layer { Main, Bass, Compare }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StreamKey { pub projection: Projection, pub layer: Layer }
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Demand { pub streams: Vec<StreamKey>, pub wave: bool, pub attacks: bool }
#[derive(Clone, Debug)]
pub struct WaveBlock {
    pub start: Stamp, pub format: Format, pub gap_before: bool,
    /// Contiguous frames, both components equal for mono. Memory only.
    pub samples: Arc<[[f32; 2]]>,
}
pub const PROFILE_BANDS: usize = 29;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandFrame {
    pub centre: Stamp, pub sample_rate: u32, pub projection: Projection, pub gap_before: bool,
    /// Linear integrated powers; unsupported bands are unavailable.
    pub power: [Reading<f32>; PROFILE_BANDS],
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandStats { pub mean_power: f64, pub max_power: f64 }
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub version: u32, pub format: Format, pub projection: Projection,
    pub frames: u64, pub rows: u64, pub active_rows: u64,
    pub bands: [Reading<BandStats>; PROFILE_BANDS],
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileInput { Live { epoch: u64, frames: u64 }, File(PathBuf) }
#[derive(Clone, Debug)]
pub enum ProfileState {
    Progress { frames: u64, total: Option<u64>, active_rows: u64 },
    Finished(Reading<Arc<Profile>>), Cancelled, Error(String),
}
```

Insert these members into the named existing definitions (a coordinated source change; update exhaustive matches, constructors, demo, fixtures and probe):

```rust
// Status::Running { ... } — identifies the owner even when labels repeat
    epoch: u64,
// SpectrumRow — Main or Bass only
    pub key: StreamKey,
    pub fft_size: usize,
// ChannelMeter — live trailing 300 ms; unavailable for file reports
    pub rms_dbfs: Reading<f32>,
// Command
    Observe(Demand),
    StartProfile { id: u64, input: ProfileInput, projection: Projection },
    FinishProfile(u64),
    CancelProfile(u64),
// Event
    Wave(WaveBlock),
    Bands(Arc<BandFrame>),
    Attack(AttackEvent), // source stamp, estimate or continuity notice, and FIFO loss flags
    Profile { id: u64, state: ProfileState },
```

- Before first Observe, retain existing main stereo/mono publication. Thereafter replace demand with the deduplicated union of visible and pinned views; empty means none. Keep metering and any capture job independent. Share planned transforms by `(epoch,N,H,alignment)`; project complex bins once per requested mode. No DSP or allocation in the callback. Demo must implement the same semantics or return explicit job errors.
- Clarify `SpectrumRow.stft_db`: unfloored tone dBFS, −∞ for zero; floor only on display. Main has N/2+1 bins and existing Mel data (preserve unsupported mask before quantization). Bass starts at DC, stops at min(300 Hz, Nyquist), Mel empty. Compare uses Bands only. Key rings by epoch, stream, rate, N and H. Flush affected series on config change, not meters. Preserve independent width computation if main isn't displayed.
- `Wave` batches up to 512 frames; flush shorter at boundaries. Attack is an estimated timestamp, not beat proof. Bound display queues per key and by bytes, drop oldest with a visible publication hole detected by stamp steps; propagate `gap_before` for audio loss even on eviction. Order by stamp within streams, not arrival across transforms. Coalesce progress, never lose terminal job events. One profile job, unique id, reject busy or stale epoch; Finish closes live early, Cancel discards, Stop cancels. File replaces live only by explicit command. Unknown loss invalidates the segment.
- Layout, cursor, freeze, timebase, trim, graph ballistics and plot colour stay out of core. Use a display worker for cached reductions over received rows, not GPU pixels or paint cadence. Profile aggregation is engine-side before display drops. No new dependency on the app from engine.

## Signal contract and acceptance vectors

Proposed additions to `docs/research/signal.md`, not pass claims. Unless stated: F=48,000 Hz, full windows, f32 FFT, f64 sums, unclipped PCM; `D(p)=10 log10(p)`, `D(0)=−∞`. No window crosses a gap. Pending until enough contiguous support, Unavailable if undefined, Partial for interrupted aggregates. Reset all rolling state on discontinuity. Existing measurements retain their original tolerances.

1. **Projection.** Apply to PCM or complex spectra: M=(L+R)/√2, S=(L−R)/√2. For periodic Hann `w[n]=.5−.5cos(2πn/N)` and unscaled DFT X, d=1 at DC/Nyquist else 2. Tone square `q=(d|X|/Σw)²`; bin power `p=d|X|²/(NΣw²)`. Stereo averages L/R q or p separately; Mel uses p. O(N) per projection/hop. Dual 1500 Hz sine, amplitude .5: stereo −6.0206 dBFS, mid −3.0103, side below −110; invert right to swap M/S without changing stereo. L only: stereo −9.0309, R silent. ±0.02 dB. M/S may exceed unity without input clipping.
2. **Bass.** Independent periodic Hann N=16384 H=2048, full transform, publish bins 0…floor(300N/F) bounded by N/2. Δf=F/N, support=N/F, center lag=N/(2F), cadence=F/H. At 48 kHz: 2.9297 Hz, 341.33 ms, 170.67 ms and 23.4375 rows/s vs 23.4375 Hz, 42.67 ms, 21.33 ms and 93.75/s fast. First complete center frame 8192, then +2048 exactly; 103 bins. No padding or axis trick.
   Periodic Hann's first nulls for a bin-centered complex tone are ±2 bins (cosine shifts by one bin each way); null-to-null 4F/N = 11.71875 Hz here, not a general separation guarantee. [Window background](https://dsprelated.com/freebooks/sasp/Hann_Hanning_Raised_Cosine.html). Two in-phase-at-origin sines 46.875 and 58.59375 Hz, .25 each: local maxima at bins 16 and 20, −12.0412±0.03 dBFS each, bin 18 <−90 dBFS. Short view need not split them. Cost proxy `CN log₂(N)F/H`: +2.55× fast FFT work, not total CPU. Only when requested. Recompute labels at native rate.
3. **Graph.** For every bin recover q=`10^(dB/10)` from unfloored rows. At row t take `D(mean q)` over last max(1,round(.5F/H)) rows and `D(max q)` over last max(1,round(1F/H)); rolling sums and monotone queues, amortized O(bins)/row. Expire exactly; no fake fall. For a test with both counts 2, q=.25,.0625 gives −8.0618 and −6.0206±0.02; after two .0625 rows both −12.0412±0.02. On skipped row reset; no trustworthy held peak across the hole.
   Columns use maximum of each trace over equal log-Hz intervals [low,high), include last edge; no bins ⇒ blank. q=.25 and .0625 in one column ⇒ −6.0206±0.02, not their sum. Optional underline when q≥10⁻⁴ for ceil(.15F/H) consecutive rows: 14 off, 15 on at H=512, one subthreshold row clears. This marks sustained energy, not resonance causality.
4. **Wave.** For pixel i take all samples whose stamps fall in its half-open time cell, min/max after projection. Use mergeable extrema with exact edge samples; empty cells at deep zoom use sample geometry only. Over mark iff any physical |x|>1 in cell; identify the input lane and distinguish a rail hit. One +1.1 impulse in a 1024-sample otherwise silent cell survives 1024:1 reduction as [0,1.1]±1e−6 and one over; +1.0 is not over. O(CF) build, O(pixels log history) query or better.
   **Tint** (off): nearest Main row for the panel projection, sum p over [20,250), [250,2500), [2500,Nyquist] Hz. Recover p from q via `q(Σw)²/(dNΣw²)`; choose strongest band only if ≥60% of total and total ≥10⁻⁸. Otherwise neutral. Keys: low/brick, middle/ochre, high/slate, plus a text label. Stereo tint shared across lanes. .5 sines at 93.75/1500/6000 Hz ⇒ low/middle/high respectively, equal-power low+high or silence ⇒ neutral. No tint in gaps. O(N)/row.
5. **Running RMS.** Per physical channel `D(Σx²/W)` over W=round(.300F), DC included, no sine offset. Rolling O(1)/sample. 1500 Hz .5 sine ⇒ −9.0309±0.01 dBFS; constant .5 ⇒ −6.0206±0.01; silence −∞. Pending until 14,400 samples, including after a gap. Never use quiet-block percentile instead.
6. **Profile v1.** Periodic Hann N=8192 H=2048, native rate, no padding, first window starts at capture start. For j=0…28 integrate p by bin center over `[25·2^(j/3),25·2^((j+1)/3))` Hz. Require full band below or up to Nyquist and ≥1 bin; label sparse support. Active row iff sum of supported powers >10⁻⁶; show eligible/total, no loudness matching. Compute per-band arithmetic mean and max across active rows, in linear power. Require ≥20 active rows. Compare only shared supported bands and identical projection/version; flag differing Hz/bin, never interpolate missing lows.
   `Δ=D(subject mean)−D(reference mean)−trim`; zero on either side ⇒ unavailable difference. Live comparison uses last 30 s of rows, or since reset if shorter, same eligibility; captured profiles use whole requested interval. .5 sine 1500 Hz gives band 17 (1269.92–1600 Hz) −9.0309±0.05 dB power at 44.1/48 kHz. Equal counts .125 and .03125 ⇒ mean −11.0721, max −9.0309±0.02 dB. Subject .125 vs that mean at +2 dB trim ⇒ +0.0412±0.02 dB. Silence/19 active rows at finish ⇒ unavailable; interrupted eligible job ⇒ partial. 30 s at 48 kHz ⇒ 700 complete rows, identical live/file within 0.01 dB under arbitrary packet splits. O(29) aggregate state plus FFT (~1.18× fast work if additional).
7. **Attack estimate.** Nonoverlapping B=round(.005F) frames; e=mean across samples and physical channels of x². Require previous complete block, `e≥10⁻⁴` and `e≥10·max(previous,10⁻¹²)`; timestamp block start, holdoff round(.1F) frames. Worker O(CF), constant state. From silence, .5 step at frame 4800 ⇒ trigger there; repeat after 50 ms ignored, after 150 ms accepted with quiet preceding block. Constant tone of steady block energy or .005 step ⇒ none. Estimate within one 240-frame block for an isolated .5 step; mixed music precision UNVERIFIED. Clear previous state after loss.
8. **Grid, not transport.** Default 120 BPM; accept 30–240. Median of last up to five valid monotonic tap intervals (at least three), reset sequence outside .25–2 s. BPM=60/median seconds. From anchor a, tick k=`a+round(k·60F/BPM)`; don't accumulate rounded periods. Four taps 500 ms apart ⇒ 120±0.01, fourth beat interval ends at +96000 frames. At 48 kHz and 123 BPM tick 7200 ⇒ +168,585,366 frames (±1 frame). Tap anchors latest displayed stamp, not physical input latency. Pin a known frame for precise phase.
9. **Readout and colour, not new audio levels.** For f>0 use [equal temperament](https://phys.unsw.edu.au/jw/notes.html) `m=69+12log₂(f/440)`, cents `100(m−round(m))`. 440 ⇒ A4 0, 445 ⇒ A4 +19.56±0.01 cents, DC none. Label cursor frequency, not detected fundamental. For display only `u=clamp((dB+s·log₂(max(f,20)/1000)−lo)/(hi−lo),0,1)^γ`, s=0 (±3 dB/oct), γ=1 (0.5–2). Show tilt badge and legend at hovered Hz. −55 in [−110,0] ⇒ .5, γ=2 ⇒ .25; s=+3 at 2 kHz shifts colour by +3 dB, numeric level unchanged. CPU/GPU agree within 1/255; a missing row never becomes silence.

## Review order and exit conditions

Each row is one review; contract precedes its consumers. Use synthetic input, headless fixtures and the isolated graph only in automation. Update measurement research, affected wiki and merge handoff per `AGENTS.md`; run `scripts/check.sh`. Real desktop checks require a user-operated session.

| Order | Owner | Deliverable → proof |
|---|---|---|
| P0.1 | App | Wire entry point, demo and existing dock viewer → one moving synthetic plot, add/duplicate/tab, visible focus. |
| P0.2 | App | Transactions for exact sizing, lock, maximize and undo → randomized edit/undo restores the same tree. |
| P0.3 | App | Native viewport adapter over `workspace.rs` → detach group, close/return and failure preserve each panel exactly once. |
| P0.4 | App | Draft persistence, bare mode and adaptive chrome → restart two windows; corrupt one option without losing siblings. |
| P0.5 | Engine | Separate command availability from PipeWire setup → force initialization failure; audit a synthetic WAV and cancel a second. |
| P0.6 | App | Connect one live engine, source states and isolated-graph tests → loss cannot silently select another input. |
| P0.7 | App | Group time transforms, pin, frozen/live chunk swap → impulse at same stamp across unequal windows within one physical pixel, no freeze-created gap. |
| P1.1 | Core | Types and variants above in own commit → compile core, queue consumer migrations together before integration. |
| P1.2 | Engine + demo | Demand, projected Main rows, epochs and keyed eviction → antiphase survives stereo, missing stream marked, no per-panel FFT. |
| P1.3 | App | Keyed histories, selectors, v3 migration → duplicate into Mid/Side, switch to mono and back, preserve draft. |
| P1.4 | Engine | Contiguous Wave publications and RMS → injected block loss, impulse and split-input tests. |
| P1.5 | App | Wave extrema and sample zoom → select an attack, retain it through zoom, detach and hold. |
| P1.6 | App | Upright spectrum and rolling statistics → vector tests, hover slice fixed across different frame rates. |
| P1.7 | Engine | Bass stream → two-tone, timing, inactive cost and overload gates. |
| P1.8 | App | Bass instance and pending support → no invented right edge; ship bass layout in seconds until beat mode lands. |
| P1.9 | Engine | Fixed-band reducer plus live job → profile vectors, busy/stop/gap and dropped-display independence. |
| P1.10 | Engine | Reuse offline decoder for profile job → live/file agreement, cancellation and corrupt file. |
| P1.11 | App | Compare mode, storage and file handoff → relink, coverage, units, signed trim and previous-result recovery. |
| P1.12 | App | Assemble task layouts and their compact fallbacks → start clean, switch away and back with a modified draft; no source or meter reset. |
| P2.1 | App | Display mapping, colour keys and peak-preserving minification → one-bin/one-hop spike survives; theme and contrast snapshots. |
| P2.2 | Engine | Attack detector → block partition, silence, holdoff and gap vectors. |
| P2.3 | App | Local beats and hit comparison → tap and drift vectors, two passes, no change to metering. |
| P2.4 | App | Optional tint, underline and columns → synthetic fixtures above; omit if they reduce tile legibility. |

Release gate: measure `signal.md:35` budgets including 500 ms GUI stall, zero RT allocations/locks/drops, worker p99 <2 ms/hop at 48 kHz and waveform p95 <50 ms excluding intentional support. Verify no continuous redraw held/idle, no duplicate uploads for duplicate views, compositor rule matching, fractional scaling and detach→restart→return on Hyprland. All UNVERIFIED until measured. If over budget disable optional layers explicitly; never relax tolerances or silently change the timebase.
