# <img src="assets/logo.svg" alt="Rappel logo" width="48" height="48" align="middle"> Rappel

*Retrace every climb your agent made.*

[![Website](https://img.shields.io/badge/website-matagus.github.io%2Frappel-3584e4)](https://matagus.github.io/rappel/)
[![CI](https://github.com/matagus/rappel/actions/workflows/ci.yml/badge.svg)](https://github.com/matagus/rappel/actions/workflows/ci.yml)
[![Security audit](https://github.com/matagus/rappel/actions/workflows/audit.yml/badge.svg)](https://github.com/matagus/rappel/actions/workflows/audit.yml)
[![Release](https://img.shields.io/github/v/release/matagus/rappel?sort=semver)](https://github.com/matagus/rappel/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](Cargo.toml)
[![Rust 1.92+](https://img.shields.io/badge/rust-1.92%2B-orange.svg)](https://www.rust-lang.org)

A small desktop app ([GTK4](https://gtk.org) +
[libadwaita](https://gnome.pages.gitlab.gnome.org/libadwaita/)) for browsing the sessions your coding
agent harness leaves on disk. [Pi](https://pi.dev),
[Claude Code](https://claude.com/claude-code) and
[Codex CLI](https://github.com/openai/codex) are supported today; more
harnesses are coming.

<p align="center">
  <img src="docs/project-and-session-list.png" alt="Rappel project list and session list with search and per-session Pi/Claude Code badges" width="49%">
  <img src="docs/session-view.png" alt="Rappel session view showing a transcript with prompts, replies, thinking folds, tool runs, syntax-highlighted code and the session sidebar" width="49%">
</p>
<p align="center">
  <img src="docs/search-results.png" alt="Rappel full-text search for restic showing matching sessions across Pi and Claude Code with per-project match counts" width="49%">
  <img src="docs/keyboard-shortcuts.png" alt="Rappel keyboard shortcuts dialog listing navigation and application shortcuts" width="49%">
</p>

## Why Rappel?

Your agent harness leaves raw JSONL transcripts scattered on disk — Rappel turns that trail into a searchable, browsable history of what you asked, what the agent did, and what it cost.

## Features

- **Find anything fast** — full-text search across every session, prompts and replies alike.
- **Drill down, walk back** — projects → sessions → transcript, with match counts and Esc to retrace.
- **Read the whole climb** — prompts, replies, thinking and tool runs, filterable by role or tool; attached screenshots and markdown images render inline.
- **Know what it cost** — models, duration, message counts and token totals per session.
- **Feels native** — markdown rendering with syntax-highlighted code blocks, system light/dark, accessibility-aware; delete sessions from disk.

## Install

### macOS (Homebrew)

```sh
brew tap matagus/tap
brew install rappel
```

This installs a prebuilt bottle — no Rust toolchain needed. Launch from the
terminal with `rappel`, or open the app bundle:

```sh
open "$(brew --prefix)/share/Rappel.app"
```

> **Note:** macOS only. Linux/Homebrew is Tier 3 and unsupported by the
> bottle workflow.

### From source (macOS / Linux)

Rappel is a GUI app, so it needs GTK4 and libadwaita system libraries
before building. libadwaita 1.8+ is recommended (the shortcuts dialog and
the document font for replies use it); on older versions the app falls back
gracefully.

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

---

[Contributing](CONTRIBUTING.md) · [License: MIT](Cargo.toml) · [Issues](https://github.com/matagus/rappel/issues)
