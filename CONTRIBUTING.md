# Contributing

## Development setup

```sh
git clone https://github.com/matagus/rappel
cd rappel
cargo run --release
```

Pi sessions are read from `~/.pi/agent/sessions` (or
`$PI_CODING_AGENT_DIR/sessions`). Claude Code sessions are read from
`~/.claude/projects` (or `$CLAUDE_CONFIG_DIR/projects`). Codex sessions
are read from `~/.codex/sessions` (or `$CODEX_HOME/sessions`).

## Code layout

The package builds two crates from `src/`:

- **Lib (`src/lib.rs`)** — headless core: `sessions/` (one adapter per
  harness plus the shared model), `transcript` (grouping events into
  display items) and `file_paths` (linkifying local paths). No GTK widgets.
- **Bin (`src/main.rs`)** — the GTK app: `ui/` (the window split into
  sidebar/reader/signals, markdown rendering, syntax highlighting, shell,
  appearance) and `prefs` (persisted filters and navigation context).

## Platform notes (macOS)

- Appearance: set Light or Dark explicitly — [Auto isn't detected](https://gitlab.gnome.org/GNOME/libadwaita/-/blob/main/src/adw-settings-impl-macos.c)
  by libadwaita's macOS backend. Switching Appearance while the app runs
  restyles it live.
- Accessibility: **Reduce motion** disables the transcript's expand/collapse
  animations; **Increase contrast** strengthens borders and dimmed text.
  Both are followed live (`src/ui/appearance.rs`).
- The accent stays Adwaita blue: the macOS backend does not read the system
  accent colour (`NSColor.controlAccentColor`) until upstream exposes it.

## Pre-commit hooks

Local gates mirror CI (fmt, clippy, MSRV 1.92 check, `cargo audit`,
`cargo deny`). On **push**, a coverage gate runs the test suite once and
fails if total line coverage drops below the floor pinned in
`scripts/coverage-gate.sh` or any function's CRAP score rises above
`.cargo-crap-baseline.json` (same regression rule as the CRAP workflow).
One-time setup:

```sh
pip install pre-commit          # or: brew install pre-commit
rustup toolchain install 1.92 --profile minimal
rustup component add llvm-tools-preview
cargo install cargo-audit cargo-llvm-cov cargo-crap --locked
pre-commit install --install-hooks --hook-type pre-push
```

Run all hooks manually with `pre-commit run --all-files` (coverage gate:
`pre-commit run coverage-gate --hook-stage pre-push --all-files`); refresh
pinned versions with `pre-commit autoupdate`. After intentionally improving
coverage, regenerate the baseline and bump the floor as described at the
top of `scripts/coverage-gate.sh`.
