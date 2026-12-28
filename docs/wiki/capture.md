---
title: Capture and threading
type: concept
updated: 2026-12-28
sources:
  - docs/research/signal.md
---

# Capture and threading

Implemented in `klangbild-engine`. Open points are in [status](status.md).

- **Path:** PipeWire callback, lock-free ring, analysis worker, bounded event queue, interface.
- **Callback:** copies samples into preallocated blocks. No allocation, locks, logging or waiting.
- **Overload:** when the ring is full the newest audio is dropped and counted. When the interface is slow only display events are dropped.
- **Epoch:** changes with every source or format change, even when the same format returns. Each new epoch needs a newly verified connection. `Status::Running` names the captured source and its epoch. Analysis never spans a gap or an epoch.

`Demand::attacks` opts into source-stamped estimates and loss notices via `Event::Attack`. If a loss was already announced, the first real audio after it still delivers its resume even when estimates are off. Consumers must not treat a missed publication alone as lost audio.

## Sources

- System output is captured from one sink's monitor, never from "all sinks".
- Applications are chosen by stream, not by display name.
- A chosen device reconnects by itself only when its hardware identity matches exactly and uniquely. Virtual devices, a changed profile and usually another USB port need a new selection.
- When a source disappears, show `Lost`. Never switch to another source silently, least of all to a microphone.
- The connection serial is not a lasting identity; do not save it as a preference.
- Live capture accepts mono or front left/right only. Files with more channels get per-channel audits.

## Without PipeWire

If PipeWire is missing or broken, the status says capture is unavailable and the engine keeps retrying. File audits, Stop and shutdown keep working.

## Limits

- Sample rates from 8 to 768 kHz are accepted; others are refused before any memory is reserved.
- Waiting commands and results are bounded: the newest source command, setting and audit result win.
- A loss is shown at once, even when no more audio follows. This includes samples that are not finite numbers.
- Live and demo use a 64-event attack FIFO independent of display rows. The next retained event carries a missed-publication flag if older events were evicted, and separately remembers any evicted audio-loss notice. The app uses the current native input watermark to arm prospectively. Treat a pending-loss stamp as a watermark, not a physical boundary; it immediately invalidates live comparison and phase. A resume locates an already reported interruption without announcing it twice. Source/format changes retire the old epoch.
- Every audit carries an `AuditId` chosen by the app and returned with each of its events. Match results by ID, never by path. An audit replaced by a newer command has no result.
- A decoder that crashes on a malformed file fails only that audit. This needs unwinding, so never set `panic = "abort"`.
- A failed file audit reports `AuditFailed` with its path; `Error` is only for capture.
- An audit can be stopped at every read, also while it searches a damaged file.
- MP3 audits check the first frame's declared Xing, Info or VBRI packet count against the decoded stream. Encoder delay and padding are trimmed from the programme as declared, not treated as missing samples. A shortfall against the declared count makes the audit partial, even if the missing packet held only padding. Without a confirmed count, an otherwise clean EOF is reported as an unverified end; a bitrate-based duration estimate is not proof of completeness.
- Only regular files can be audited. A read that hangs on a slow network drive can still delay closing.

## Pitfalls

- Do not set `stream.monitor=true`: PipeWire 1.6.12 then configures peak resampling and normalization.
- Register the audio callback with its own state. Sharing it with control callbacks is unsafe in the Rust bindings.
- AAC files may decode to more samples than the original; exact trimming is **Unverified**.

Details and links: [signal research](../research/signal.md). What is computed next: [measurements](measurements.md).
