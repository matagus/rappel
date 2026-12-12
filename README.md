# Rappel

*Retrace every climb your agent made.*

[![CI](https://github.com/matagus/rappel/actions/workflows/ci.yml/badge.svg)](https://github.com/matagus/rappel/actions/workflows/ci.yml)
[![Security audit](https://github.com/matagus/rappel/actions/workflows/audit.yml/badge.svg)](https://github.com/matagus/rappel/actions/workflows/audit.yml)
[![Release](https://img.shields.io/github/v/release/matagus/rappel?sort=semver)](https://github.com/matagus/rappel/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](Cargo.toml)
[![Rust 1.92+](https://img.shields.io/badge/rust-1.92%2B-orange.svg)](https://www.rust-lang.org)

A small desktop app ([GTK4](https://gtk.org) +
[libadwaita](https://gnome.pages.gitlab.gnome.org/libadwaita/)) for browsing the sessions your coding
agent harness leaves on disk. [Pi](https://pi.dev) is supported today; more
harnesses are coming.

<p align="center">
  <img src="docs/screenshot.png" alt="Rappel reading a session transcript: metadata row, role filters, and markdown with code blocks" width="49%">
  <img src="docs/sessions.png" alt="Drilling into a project's sessions from the sidebar" width="49%">
</p>

## Features

- **Search** across all sessions — matches both your prompts and the model's
  replies.
- **Drill-down navigation**: the sidebar lists your projects (session
  count + last activity, newest first); clicking one opens its sessions in
  the main pane, and clicking a session opens the transcript. A back button
  (or Esc) walks back out. Searching keeps only projects with matches in
  the sidebar, each with its match count, under an **All results (N)** row;
  picking a project shows its matching sessions in the main pane. The last
  open project is remembered between runs.
- **Transcript view**: the full conversation — prompts, replies, thinking
  and tool runs.
- **Session metadata**: a compact row above the transcript with models,
  duration, prompt/reply/tool counts, and token totals with cost when the
  session logged them.
- **Role filters** in the transcript: toggle Prompts / Narration / Tools /
  Thinking chips. Thinking and tool output start folded.
- **Tool filters**: narrow to a specific tool name, or show only runs with
  errors.
- **Rich rendering**: markdown with framed code blocks and tables; URLs open
  in your browser, file paths reveal the file in your file manager.
- **Delete sessions** from disk via the session menu (with confirmation).
- Follows the system light/dark style (on macOS, set Appearance to Light
  or Dark — [Auto isn't detected](https://gitlab.gnome.org/GNOME/libadwaita/-/blob/main/src/adw-settings-impl-macos.c)).
  Switching Appearance while the app is running restyles it live.
- **Accessibility**: macOS **Reduce motion** disables the transcript's
  expand/collapse animations; **Increase contrast** strengthens borders
  and dimmed text. Both are followed live (`src/appearance.rs`).
- The accent stays Adwaita blue: libadwaita's macOS backend does not read
  the system accent colour (`NSColor.controlAccentColor`), so there is
  nothing to pick up until upstream exposes it.

## Install

Rappel is a GUI app, so it needs GTK4 and libadwaita system libraries
before `cargo install` can build it.

On macOS:

```sh
brew install gtk4 libadwaita pkgconf
cargo install rappel
rappel
```

On Debian/Ubuntu:

```sh
sudo apt install libgtk-4-dev libadwaita-1-dev pkgconf
cargo install rappel
```

Dependencies: [Rust](https://rustup.rs) 1.92+ and
[pkgconf](https://github.com/pkgconf/pkgconf).

## Develop

```sh
git clone https://github.com/matagus/rappel
cd rappel
cargo run --release
```

Pi sessions are read from `~/.pi/agent/sessions` (or
`$PI_CODING_AGENT_DIR/sessions`).
