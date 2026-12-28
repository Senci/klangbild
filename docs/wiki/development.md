---
title: Development
type: guide
updated: 2026-12-28
sources:
  - docs/research/rendering.md
  - docs/research/signal.md
---

# Development

## Setup

`rust-toolchain.toml` pins Rust. The engine also needs the PipeWire development files, `pkg-config` and `clang`. The app needs a working Vulkan driver.

## Check

`scripts/check.sh` is the single gate, locally and in CI. It needs `python3` for the wiki lint and nothing beyond its standard library.

Clippy checks all targets, including tests, and treats warnings as errors. The workspace also checks for redundant clones, repeated vectors that lose reserved capacity, `dbg!` and `todo!`. Test buffer capacity directly when it matters: Clippy can miss a repeat count known only at runtime.

Reproduce unbounded memory use only under a hard limit, for example `systemd-run --user --scope -p MemoryMax=2G -p MemorySwapMax=0`.

Start the app in tests with `DBUS_SESSION_BUS_ADDRESS` pointing nowhere. With the user's session bus, a file command opens the portal's dialog on the real desktop, even if the app itself runs on another screen.

## Keep the installed copy current

After merging to `main` with green CI, run `scripts/install.sh` from an up-to-date `main` if `~/.local/share/klangbild/commit` exists. That file names the installed commit. A running app keeps its old version until it is restarted.

## Test safely

- **Audio:** use synthetic signals. Test capture in an isolated PipeWire graph with `crates/klangbild-engine/tests/isolated-graph.sh`; never record the user's output or microphone, change default devices or restart audio services.
- **Interface:** run on a separate or virtual display, not the user's desktop. Check `DISPLAY` and `WAYLAND_DISPLAY` first.
- **Numbers:** every measurement has acceptance values in the [signal research](../research/signal.md). Report a mismatch; do not widen the tolerance.

To see the real app with synthetic audio, run it inside the private graph of `isolated-graph.sh`, on a virtual display. `--demo` needs no audio at all.

## Work in parallel

- One git worktree and branch per worker, one crate per worker.
- `klangbild-core` stays frozen while both sides are being built.
- Whoever merges updates [status](status.md) and [log](log.md), so that parallel branches do not conflict there.
- A handoff states what works, exact check results, what was not verified and which wiki pages need changes.
