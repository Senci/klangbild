#!/usr/bin/env bash
# The single quality gate, used locally and in CI.
set -euo pipefail
cd "$(dirname "$0")/.."

python3 scripts/wiki_lint.py
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
