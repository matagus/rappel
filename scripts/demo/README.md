# Demo recording scripts

Tools used to record `docs/demo.gif` (the README feature walkthrough).
Everything runs against **fake** session stores, so real chats are never
exposed or touched. macOS-only (GTK app + Apple Vision OCR + `screencapture`).

## Files

| File | Purpose |
|---|---|
| `claude_sessions.py` | Generate a fake Claude Code store (`CLAUDE_CONFIG_DIR`). Complements `scripts/demo_sessions.py`, which fakes Pi sessions. |
| `record_demo.py` | Drive the app through every feature while `screencapture` records the window; produces `demo-raw.mov`. |
| `drive.py` | OCR-guided click/type helpers used by `record_demo.py` (also usable standalone: `python3 drive.py state`). |
| `winlist.swift` | List on-screen windows (id, owner, bounds) as JSON via CGWindowList. |
| `ocr.swift` | Apple Vision text recognition with pixel bounding boxes (`--tsv`). |
| `scroll.swift` | Post a scroll-wheel event at the cursor. |

## Prerequisites

```sh
brew install cliclick ffmpeg gifsicle   # screencapture, swiftc, osascript ship with macOS
cargo build --release
```

Grant your terminal **Screen Recording** and **Accessibility** permissions
(System Settings → Privacy & Security); both are needed for window capture
and synthetic clicks.

Compile the Swift helpers into the scratch dir (`/tmp/rappel-demo` by default,
override with `RAPPEL_DEMO_DIR`):

```sh
mkdir -p /tmp/rappel-demo
for f in winlist ocr scroll; do
  swiftc -O scripts/demo/$f.swift -o /tmp/rappel-demo/$f
done
```

## Record

```sh
# 1. Fake stores (Pi + Claude Code)
python3 scripts/demo_sessions.py --out /tmp/rappel-demo-pi
python3 scripts/demo/claude_sessions.py --out /tmp/rappel-demo-claude

# 2. Launch the app against them (isolated prefs via XDG_CONFIG_HOME)
PI_CODING_AGENT_DIR=/tmp/rappel-demo-pi \
CLAUDE_CONFIG_DIR=/tmp/rappel-demo-claude \
XDG_CONFIG_HOME=/tmp/rappel-demo-config \
target/release/rappel &

# 3. Drive + record (~2.5 min; don't touch mouse/keyboard while it runs)
python3 scripts/demo/record_demo.py
```

The script resets filter prefs, walks projects → sessions → transcript,
filters, folds, thinking/error runs, sidebar focus mode, light/dark switch,
search, and delete-with-confirmation, then stops the recorder with SIGINT
(so the `.mov` is finalized).

## Convert to GIF

```sh
cd /tmp/rappel-demo
ffmpeg -y -i demo-raw.mov -vf "fps=10,scale=900:-1:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=128[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5" demo.gif
gifsicle -O3 --lossy=80 demo.gif -o /path/to/rappel/docs/demo.gif
```

Tune `fps`, `scale`, `max_colors`, and `--lossy` for size vs. readability.
The committed GIF is ~4 MB at 900×630, 10 fps.

## Caveats

- Widget locations are found by OCR text; if UI labels change, update the
  needles in `record_demo.py`. A few header buttons (close reader, session
  menu, sidebar toggle) are clicked at fixed offsets from the window origin
  because their icons aren't OCR-readable — adjust if the header layout moves.
- Synthetic Esc/F9 key events and scroll-wheel events were unreliable against
  the GTK macOS backend during recording; the walkthrough uses the equivalent
  buttons instead.
- The delete step removes a session from the **fake** Pi store only; re-run
  `scripts/demo_sessions.py` to restore it before recording again.
