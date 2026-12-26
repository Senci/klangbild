---
title: Capture and threading
type: concept
updated: 2026-12-26
sources:
  - docs/research/signal.md
---

# Capture and threading

Specification; the implementation is in progress, see [status](status.md).

- **Path:** PipeWire callback, lock-free ring, analysis worker, bounded event queue, interface.
- **Callback:** copies samples into preallocated blocks. No allocation, locks, logging or waiting.
- **Overload:** when the ring is full the newest audio is dropped and counted. When the interface is slow only display events are dropped.
- **Epoch:** changes with every source or format change. Analysis never spans a gap or an epoch.

## Sources

- System output is captured from one sink's monitor, never from "all sinks".
- Applications are chosen by stream, not by display name.
- When a source disappears, show `Lost`. Never switch to another source silently, least of all to a microphone.
- The connection serial is not a lasting identity; do not save it as a preference.
- Live capture accepts mono or front left/right only. Files with more channels get per-channel audits.

## Pitfalls

- Do not set `stream.monitor=true`: PipeWire 1.6.12 then configures peak resampling and normalization.
- Register the audio callback with its own state. Sharing it with control callbacks is unsafe in the Rust bindings.
- AAC files may decode to more samples than the original; exact trimming is **Unverified**.

Details and links: [signal research](../research/signal.md). What is computed next: [measurements](measurements.md).
