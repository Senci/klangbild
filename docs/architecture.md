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

Decisions and evidence: [rendering](research/rendering.md), [signal](research/signal.md).
