#!/usr/bin/env python3
"""Record the Rappel demo GIF: drive the UI while screencapture records the window rect.

Everything is OCR-guided; pauses are generous so each step reads clearly.
macOS-only. See scripts/demo/README.md for setup (demo stores, Swift helpers,
cliclick). Run with the app already launched against the demo stores:

    PI_CODING_AGENT_DIR=/tmp/rappel-demo-pi \
    CLAUDE_CONFIG_DIR=/tmp/rappel-demo-claude \
    XDG_CONFIG_HOME=/tmp/rappel-demo-config \
    target/release/rappel &
    python3 scripts/demo/record_demo.py

Produces $RAPPEL_DEMO_DIR/demo-raw.mov (default /tmp/rappel-demo). Convert:

    ffmpeg -i demo-raw.mov -vf "fps=10,scale=900:-1:flags=lanczos,split[s0][s1];\
[s0]palettegen=max_colors=128[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5" demo.gif
    gifsicle -O3 --lossy=80 demo.gif -o docs/demo.gif
"""
import json
import os
import signal
import subprocess
import time

import drive

DEMO = drive.DEMO
CONFIG = os.environ.get("RAPPEL_DEMO_CONFIG", "/tmp/rappel-demo-config")
OUT_MOV = f"{DEMO}/demo-raw.mov"


def log(msg):
    print(f"[{time.strftime('%H:%M:%S')}] {msg}", flush=True)


def pause(s):
    time.sleep(s)


def click_text(w, rows, needle, exact=False, after=1.6, fy=0.5, fx=0.5, y_min=0):
    cands = [r for r in rows if ((r[4] == needle) if exact else (needle.lower() in r[4].lower())) and r[1] >= y_min]
    if not cands:
        raise SystemExit(f"NOT FOUND: {needle!r}")
    drive.click(w, cands[0], fx=fx, fy=fy, pause=after)
    return cands[0]


def fresh_state(name="s"):
    return drive.state(name)


def close_reader(w):
    # X button in content header (right side, before menu)
    drive.click_pt(w["x"] + 950, w["y"] + 22, pause=1.4)


def main():
    os.makedirs(DEMO, exist_ok=True)
    # Reset prefs to defaults so chips are all on.
    prefs_dir = f"{CONFIG}/rappel"
    os.makedirs(prefs_dir, exist_ok=True)
    with open(f"{prefs_dir}/prefs.json", "w") as fh:
        json.dump({"prompts": True, "narration": True, "tools": True, "thinking": True,
                   "errors_only": False, "hidden_tools": []}, fh)
    try:
        os.remove(f"{prefs_dir}/nav.json")
    except FileNotFoundError:
        pass

    w = drive.rappel_window()
    log(f"window {w['id']} at {w['x']},{w['y']} {w['w']}x{w['h']}")

    # Start recording (window rect, retina 2x). -k shows clicks.
    rec = subprocess.Popen([
        "screencapture", "-x", "-v", "-k",
        "-R", f"{w['x']},{w['y']},{w['w']},{w['h']}",
        OUT_MOV,
    ])
    pause(2.0)  # let recorder spin up; opening frame shows the projects home

    try:
        # 1. Home: projects list. Hold.
        log("1 home")
        pause(3.0)

        # 2. Drill into trailmap-web -> sessions list (Pi + Claude chips visible)
        log("2 project sessions")
        w, rows = fresh_state()
        click_text(w, rows, "trailmap-web", exact=True, after=2.6)

        # 3. Open the Claude Code offline-tiles session -> reader with markdown/code/table
        log("3 reader claude")
        w, rows = fresh_state()
        click_text(w, rows, "Cache map tiles", after=3.0)

        # 4. Metadata row hold (models, duration, counts, tokens)
        log("4 metadata")
        pause(2.5)

        # 5. Expand all -> tool runs unfold
        log("5 expand all")
        w, rows = fresh_state()
        click_text(w, rows, "Expand all", exact=True, after=2.8)

        # 6. Collapse all back
        log("6 collapse all")
        w, rows = fresh_state()
        click_text(w, rows, "Collapse all", exact=True, after=2.0)

        # 7. Filters popover: show advanced filters, toggle errors-only off/on
        log("7 filters popover")
        w, rows = fresh_state()
        click_text(w, rows, "Filters", after=1.8)
        w, rows = fresh_state()
        click_text(w, rows, "Only runs with errors", after=1.8)
        w, rows = fresh_state()
        click_text(w, rows, "Only runs with errors", after=1.4)
        w, rows = fresh_state()
        click_text(w, rows, "Filters", after=1.4)

        # 8. Role chips: hide Narration, show it again
        log("8 narration chip")
        w, rows = fresh_state()
        click_text(w, rows, "Narration", exact=True, after=2.0)
        w, rows = fresh_state()
        click_text(w, rows, "Narration", exact=True, after=1.6)

        # 9. Hide sidebar (focus mode), then restore
        log("9 sidebar toggle")
        drive.click_pt(w["x"] + 298, w["y"] + 22, pause=2.2)
        w, rows = fresh_state()
        show = [r for r in rows if r[4] in (">", "»", "›")]
        if show:
            drive.click(w, show[0], pause=2.0)
        else:
            drive.click_pt(w["x"] + 24, w["y"] + 22, pause=2.0)

        # 10. Close reader, open Pi dark-flash session (2 prompts, cost in metadata)
        log("10 pi reader")
        w = drive.rappel_window()
        close_reader(w)
        w, rows = fresh_state()
        click_text(w, rows, "flashes white", after=2.6)

        # 11. Light/dark: switch system appearance while reading
        log("11 light mode")
        subprocess.run(["osascript", "-e",
                        'tell application "System Events" to tell appearance preferences to set dark mode to false'],
                       check=True)
        pause(3.0)
        log("11 dark mode")
        subprocess.run(["osascript", "-e",
                        'tell application "System Events" to tell appearance preferences to set dark mode to true'],
                       check=True)
        pause(2.6)

        # 12. Close reader; open ledger-cli CSV session (error run + thinking)
        log("12 csv session")
        w = drive.rappel_window()
        close_reader(w)
        w, rows = fresh_state()
        click_text(w, rows, "ledger-cli", exact=True, after=1.6)
        w, rows = fresh_state()
        click_text(w, rows, "CSV importer", after=2.6)

        # 13. Expand all -> failed bash run visible
        log("13 expand error")
        w, rows = fresh_state()
        click_text(w, rows, "Expand all", exact=True, after=2.6)

        # 14. Open the failed run to show error output
        log("14 error output")
        w, rows = fresh_state()
        click_text(w, rows, "bash failed", after=2.6)

        # 15. Errors-only filter via popover
        log("15 errors only")
        w, rows = fresh_state()
        click_text(w, rows, "Filters", after=1.6)
        w, rows = fresh_state()
        click_text(w, rows, "Only runs with errors", after=2.4)
        w, rows = fresh_state()
        click_text(w, rows, "Only runs with errors", after=1.4)
        w, rows = fresh_state()
        click_text(w, rows, "Filters", after=1.4)

        # 16. Thinking fold: open json-flag session, expand thinking
        log("16 thinking")
        w = drive.rappel_window()
        close_reader(w)
        w, rows = fresh_state()
        click_text(w, rows, "--json output flag", after=2.4)
        w, rows = fresh_state()
        th = [r for r in rows if r[4] == "Thinking" and r[1] > 200]
        if th:
            drive.click(w, th[0], pause=2.6)
        w, rows = fresh_state()
        click_text(w, rows, "Expand all", exact=True, after=2.4)

        # 17. Search: full-text across harnesses
        log("17 search")
        w = drive.rappel_window()
        close_reader(w)
        drive.click_pt(w["x"] + 155, w["y"] + 68, pause=0.8)
        drive.type_text("nginx", pause=2.4)
        w, rows = fresh_state()
        click_text(w, rows, "All results", after=2.2)

        # 18. Open the Grafana match, then delete it (dialog + confirm)
        log("18 delete")
        w, rows = fresh_state()
        click_text(w, rows, "Put Grafana behind nginx", after=2.4)
        drive.click_pt(w["x"] + 980, w["y"] + 22, pause=1.6)  # session menu
        w, rows = fresh_state()
        click_text(w, rows, "Delete session", after=2.2)
        w, rows = fresh_state()
        dels = [r for r in rows if r[4] == "Delete" and r[1] > 700]
        if dels:
            drive.click(w, dels[0], pause=2.6)

        # 19. Clear search -> back home; final hold
        log("19 home")
        drive.click_pt(w["x"] + 155, w["y"] + 68, pause=0.5)
        subprocess.run(["cliclick", "kd:cmd", "t:a", "ku:cmd", "kp:delete"], check=True)
        pause(2.0)
        fresh_state()
        pause(3.0)
        log("done")
    finally:
        # SIGINT lets screencapture finalize the .mov; SIGTERM loses the file.
        rec.send_signal(signal.SIGINT)
        try:
            rec.wait(timeout=15)
        except subprocess.TimeoutExpired:
            rec.kill()
        log(f"recording saved: {OUT_MOV}")


if __name__ == "__main__":
    main()
