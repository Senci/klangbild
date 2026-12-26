# Klangbild: agent guide

Rust desktop app for Linux (Hyprland first) that visualizes and audits audio signals. MIT, public.

## Start here

1. [Status](docs/wiki/status.md): what works, what is in progress, what is next.
2. [Wiki index](docs/wiki/index.md): open only the pages your task needs.
3. [Architecture](docs/architecture.md): which crate owns what.

## Commands

- `scripts/check.sh` runs everything CI runs: format, clippy, tests, wiki lint. It must pass before a commit.
- `cargo test -p <crate> <name>` for a quick loop.
- `scripts/install.sh` builds and installs the app for the current user.

## Rules

- `klangbild-core` is the contract between the engine and the app. Change it deliberately, in its own commit.
- The audio callback never allocates, locks, logs or waits.
- Formulas and tolerances come from `docs/research/signal.md`. Never loosen a tolerance to make a test pass.
- Show uncertainty through `Reading`. Never present a heuristic as proof, or claim EBU compliance.
- Never record the user's live audio, change their audio devices, or open windows on their desktop during tests. See [development](docs/wiki/development.md).
- High customizability and impeccable UX are acceptance criteria. Follow [user experience](docs/wiki/ux.md).
- Dependencies must allow distribution with an MIT app. Pin direct versions exactly.
- Use Conventional Commits. Never commit secrets, recordings or machine-specific paths.

## Keep the wiki true

In the same commit as a change that alters behavior, status or a decision:

- update the affected wiki page and its `updated` date;
- update `docs/wiki/status.md`;
- append one entry to `docs/wiki/log.md`.

After a merge to `main`, update the installed copy; see [development](docs/wiki/development.md).

Working in a parallel worktree? Leave `status.md` and `log.md` to whoever merges, and list the updates in your handoff. Conventions: [SCHEMA](docs/wiki/SCHEMA.md).
