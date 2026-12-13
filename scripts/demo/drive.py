#!/usr/bin/env python3
"""Drive the Rappel demo UI: OCR-locate widgets, click/type with pauses.

macOS-only helper for record_demo.py. Widget positions come from Apple Vision
OCR over a window screenshot (image pixels, 2x on Retina); the window origin
comes from CGWindowList in points, so screen_pt = origin + px/2.

Requires the compiled Swift helpers (see scripts/demo/README.md):
winlist, ocr, scroll — plus `cliclick` and `screencapture`.
"""
import json
import os
import subprocess
import sys
import time

# Scratch dir for screenshots/helpers; override with RAPPEL_DEMO_DIR.
DEMO = os.environ.get("RAPPEL_DEMO_DIR", "/tmp/rappel-demo")
WIN_NAME = "Rappel"


def windows():
    out = subprocess.run([f"{DEMO}/winlist"], capture_output=True, text=True, check=True).stdout
    return json.loads(out)


def activate():
    subprocess.run(["osascript", "-e",
                    'tell application "System Events" to tell process "rappel" to set frontmost to true'],
                   check=True, capture_output=True)
    time.sleep(0.6)


def rappel_window():
    activate()
    for w in windows():
        if w["owner"] == "rappel" and w["name"] == WIN_NAME and w["layer"] == 0:
            return w
    raise SystemExit("rappel window not found")


def shot(name="state"):
    w = rappel_window()
    path = f"{DEMO}/{name}.png"
    subprocess.run(["screencapture", "-x", "-o", "-l", str(w["id"]), path], check=True)
    return w, path


def ocr(path):
    out = subprocess.run([f"{DEMO}/ocr", path, "--tsv"], capture_output=True, text=True, check=True).stdout
    rows = []
    for line in out.splitlines():
        parts = line.split("\t")
        if len(parts) == 5:
            x, y, w, h, text = parts
            rows.append((int(x), int(y), int(w), int(h), text))
    return rows


def find(rows, needle, exact=False):
    for r in rows:
        t = r[4]
        if (t == needle) if exact else (needle.lower() in t.lower()):
            return r
    return None


def pt(w, row, fx=0.5, fy=0.5):
    x, y, rw, rh, _ = row
    return (round(w["x"] + (x + rw * fx) / 2), round(w["y"] + (y + rh * fy) / 2))


def click(w, row, fx=0.5, fy=0.5, pause=1.0):
    x, y = pt(w, row, fx, fy)
    subprocess.run(["cliclick", f"m:{x},{y}", "w:250", f"c:{x},{y}"], check=True)
    time.sleep(pause)


def click_pt(x, y, pause=1.0):
    subprocess.run(["cliclick", f"m:{x},{y}", "w:250", f"c:{x},{y}"], check=True)
    time.sleep(pause)


def keys(*cmds, pause=0.8):
    subprocess.run(["cliclick", *cmds], check=True)
    time.sleep(pause)


def type_text(text, pause=1.0):
    subprocess.run(["cliclick", f"t:{text}"], check=True)
    time.sleep(pause)


def scroll(x, y, amount, pause=1.2):
    # positive dy scrolls content down (toward the end); verify visually
    subprocess.run(["cliclick", f"m:{x},{y}", "w:200"], check=True)
    subprocess.run([f"{DEMO}/scroll", str(amount)], check=True)
    time.sleep(pause)


def state(name="state"):
    w, path = shot(name)
    rows = ocr(path)
    print(f"--- {name} (win {w['id']} at {w['x']},{w['y']}) ---")
    for r in rows:
        print(f"  [{r[0]},{r[1]} {r[2]}x{r[3]}] {r[4]}")
    return w, rows


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else "state"
    if cmd == "state":
        state(sys.argv[2] if len(sys.argv) > 2 else "state")
    elif cmd == "click":
        w, path = shot("pre")
        rows = ocr(path)
        row = find(rows, sys.argv[2], exact="--exact" in sys.argv)
        if not row:
            raise SystemExit(f"not found: {sys.argv[2]}")
        click(w, row)
        state("post")
