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

## Settings across versions

Use separate configuration directories to try an older build. Older format-2 builds don't know later built-ins such as Bass or Mix: an edited layout they don't recognize can become a personal layout on save. An unedited, unknown built-in has no draft for the older reader to load. A lossy rewrite requires a byte-for-byte backup; if the writer cannot protect the original, it refuses the rewrite. This does not make old binaries understand newer layouts.

On upgrade, a personal layout's name and edits take precedence over a later built-in of the same name. The current reader cannot tell a converted layout from one you made yourself, so it leaves both cases alone. To recover the original built-in and its draft, close the app and restore the pre-conversion backup with the newer build. Keep a separate copy of the current file first: restoring the whole backup does not merge changes made since the backup. Alternatively, rename the personal layout; the factory layout is available again on the next start.

## Redistribute the Linux build

[Third-party notices](../../THIRD-PARTY-NOTICES.txt) cover the default locked `klangbild` release on `x86_64-unknown-linux-gnu`. The inventory includes normal and build dependencies, even if some contribute no bytes to the executable. It excludes dev-only and other-platform dependencies. Licenses for Inter and egui's built-in fonts are included. System fonts, shared libraries and drivers are not bundled. Review `readelf -d` and any dynamically loaded libraries before changing what the package ships.

After changing `Cargo.lock`, features, assets, target, toolchain or native headers, re-audit the inputs. On native x86-64 Linux, use the pinned toolchain and Python 3.11 or later:

```sh
cargo fetch --locked --target x86_64-unknown-linux-gnu
python3 scripts/third_party_notices.py          # regenerate after reviewing inputs
cargo build --release --locked -p klangbild --message-format=json > build-artifacts.jsonl
python3 scripts/third_party_notices.py --check --build-log build-artifacts.jsonl
```

The generator takes package identities from `cargo tree -e normal,build` and reads license and notice files from Cargo's unpacked sources. The [supplements](../../licenses/upstream/README.md) record versioned upstream texts absent from those sources and inputs to generated bindings. The check compares the notice byte for byte and, if given a build log, compares its `compiler-artifact` package IDs to the inventory. Inspect new embedded data and notices in source, and review license alternatives; metadata alone does not establish redistribution terms. This reproduces the notice for the same inputs, not a byte-identical executable across Linux systems.

For distribution, include `LICENSE` and `THIRD-PARTY-NOTICES.txt` beside the binary or in its license directory. For a `PREFIX` install, use `$prefix/share/licenses/klangbild/{LICENSE,THIRD-PARTY-NOTICES.txt}` under the install prefix (default `~/.local`). Copy `COPYRIGHT-library.html` and the `licenses/` directory from `$(rustc --print sysroot)/share/doc/rust/` under the same license directory's `rust/` subdirectory. Use the exact toolchain that built the binary. The local installer does not copy these files yet; install and uninstall changes belong to the packaging step.

- **Symphonia (MPL 2.0):** The notice gives versioned source URLs and Cargo.lock SHA-256 digests for every selected Symphonia crate. Check that recipients can download them; retain the exact archives with the release if the URLs cannot be kept available. For modified builds, supply the matching MPL-covered source, including your changes. A floating upstream branch is not the matching source.
- **KDE Plasma Wayland protocols (including LGPL 2.1 or later):** The binary contains generated bindings from separately licensed XML. Winit uses the KDE blur bindings. Keep the XML/license notices and exact crate source link. For a binary release, also offer the machine-readable application source and build inputs for that exact binary alongside the download, with no terms forbidding users to modify it for their own use or reverse-engineer to debug those modifications. Verify a recipient can modify the protocol crate, point Cargo at it and rebuild/relink. One way to test this is to vendor the locked graph, point a local `[patch.crates-io]` at an editable copy of `wayland-protocols-plasma` from the exact archive, refresh the path entry in the **test copy** of the lockfile offline, and rebuild offline with the packaged toolchain and build instructions. Do not treat the notice alone as clearance to publish a binary.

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
