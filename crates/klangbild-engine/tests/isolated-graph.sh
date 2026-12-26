#!/usr/bin/env bash
# Runs the live capture test against a private PipeWire + WirePlumber instance
# with synthetic tones. The session's audio graph, defaults and devices are not
# touched: everything lives in a temporary runtime directory.
#
#   crates/klangbild-engine/tests/isolated-graph.sh [command...]
#
# With a command, runs that inside the private graph instead of the test.
set -euo pipefail
cd "$(dirname "$0")/.."

if (($# == 0)); then
    cargo test -p klangbild-engine --lib -j 4 --no-run
    set -- cargo test -p klangbild-engine --lib -j 4 -- --ignored --nocapture --test-threads=1 live_
fi

base="$(mktemp -d "${TMPDIR:-/tmp}/klangbild-graph.XXXXXX")"
mkdir -p "$base"/{runtime,config,state,cache,data}
chmod 700 "$base/runtime"
export XDG_RUNTIME_DIR="$base/runtime" PIPEWIRE_RUNTIME_DIR="$base/runtime" \
    XDG_CONFIG_HOME="$base/config" XDG_STATE_HOME="$base/state" \
    XDG_CACHE_HOME="$base/cache" XDG_DATA_HOME="$base/data" \
    PIPEWIRE_REMOTE=pipewire-0 KLANGBILD_ISOLATED_GRAPH="$base"
# Services on the private bus must not mount anything into the runtime directory.
export GIO_USE_VFS=local GIO_USE_VOLUME_MONITOR=unix GVFS_DISABLE_FUSE=1
unset PULSE_SERVER

daemon=""
session=""
cleanup() {
    [[ -z $session ]] || kill -- "-$session" 2>/dev/null || true
    [[ -z $daemon ]] || kill "$daemon" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$base"
}
trap cleanup EXIT

pipewire >"$base/pipewire.log" 2>&1 &
daemon="$!"
export KLANGBILD_PIPEWIRE_PID="$daemon"
for _ in {1..50}; do
    [[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]] && break
    sleep .1
done
[[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]]
# Policy only: no hardware monitors. A private bus keeps it off the session's.
# WirePlumber exits with its daemon; the loop brings it back when the test
# restarts PipeWire. Its own process group, so that cleanup gets all of it.
setsid dbus-run-session -- bash -c '
    while true; do wireplumber --profile policy; sleep .2; done
' >"$base/wireplumber.log" 2>&1 &
session="$!"
sleep 1

"$@"
