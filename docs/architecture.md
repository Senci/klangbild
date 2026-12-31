# Architecture

| Crate | Owns |
|---|---|
| `klangbild-core` | Shared types and the `Engine` trait. The contract; change it deliberately. |
| `klangbild-engine` | PipeWire capture, file decoding, analysis, audits. `klangbild_engine::start(waker) -> impl Engine`. No GUI dependencies. |
| `klangbild` | The desktop app: eframe/egui, egui_dock, wgpu views, themes, workspace, and a synthetic demo `Engine`. |

Data flow: PipeWire callback -> lock-free `rtrb` ring -> analysis worker -> bounded event queue -> UI -> GPU.

- The audio callback never allocates, locks, logs or waits.
- A slow UI drops display events, never audio. Lost audio is counted and shown.
- The spectrogram lives in a GPU ring texture; only new rows are uploaded.
- An idle or frozen window requests no frames.
- Measurements carry `Reading`, so the UI can show pending, provisional and partial values honestly.
- The app sends one `Demand`, the union of what open panels need. Nothing else is computed or published.

## Threads

| Thread | Does |
|---|---|
| PipeWire data thread | Copies samples into the ring (`capture/rt.rs`) |
| Control | Owns the PipeWire loop, picks sources, orders all commands (`capture/mod.rs`) |
| Analysis | Drains the ring or audits a file, fills the event queue (`worker.rs`) |
| Profile | Measures a reference file beside the live analysis (`profile.rs`) |
| Interface | Polls events, lays out and draws every window |
| Transfers | Reads and writes exported layouts and references, one after the other (`transfer.rs`) |
| Settings | Saves the settings file (`document.rs`) |
| Portal | Follows the desktop theme and opens file dialogs, so nothing blocks the interface (`appearance.rs`) |

## Where to change what

Each file starts with a comment that says what it owns. Read that first.

| Task | Engine (`crates/klangbild-engine/src`) | App (`crates/klangbild/src`) |
|---|---|---|
| Sources and reconnecting | `capture/graph.rs`, `capture/mod.rs` | `chrome.rs`, `live.rs` |
| Spectra, Mel, width, bass | `analysis/spectrum.rs`, `analysis/bass.rs` | `panels/spectrum.rs`, `render.rs`, `render/scan.rs`, `axis.rs` |
| Spectrum graph | none; it reads the stored rows | `slice.rs`, `panels/graph.rs` |
| Waveform | `analysis/wave.rs` | `wave.rs`, `panels/waveform.rs` |
| Meters and loudness | `analysis/levels.rs`, `analysis/loudness.rs` | `panels/meters.rs` |
| Stereo field, oscilloscope | `analysis/stereo.rs`, `analysis/scope.rs` | `panels/stereo.rs`, `panels/scope.rs` |
| File audit | `audit.rs`, `analysis/bandwidth.rs` | `panels/audit.rs` |
| References | `analysis/bands.rs`, `profile.rs` | `reference.rs`, `panels/compare.rs` |
| Attacks, beats, two passes | `attack.rs` | `local_time.rs`, `panels/temporal.rs` |
| Time axis, cursor, zoom | none | `time.rs`, `cursor.rs`, `wheel.rs`, `panels/history.rs` |
| Layouts, windows, split shares | none | `layout.rs`, `workspace.rs`, `window.rs`, `shares.rs` |
| Settings, saving, undo | none | `settings.rs`, `document.rs`, `lenient.rs`, `transfer.rs` |
| Actions, shortcuts, palette | none | `action.rs`, `launcher.rs`, `app.rs` |
| Look and themes | none | `theme.rs`, `appearance.rs`, `widgets.rs` |
| Texts for screen readers | none | `panels/spoken.rs` |

A new kind of data touches all three crates: extend `Demand` and `Event` in the contract first, then the engine, the demo in `demo.rs`, and the app.

Decisions and evidence: [rendering](research/rendering.md), [signal](research/signal.md). Reasons: [decisions](wiki/decisions.md).
