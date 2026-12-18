#!/usr/bin/env bash
# Regenerate the optimized images for the landing page (site/).
#
# Dependencies: python3 with Pillow, cwebp, avifenc, rsvg-convert.
# The social card (site/assets/og.jpg) additionally needs a headless
# Chromium/Chrome binary; override discovery with CHROME=/path/to/binary.
#
# Usage: scripts/build-site-assets.sh
set -euo pipefail
cd "$(dirname "$0")/.."

IMG=site/assets/img
mkdir -p "$IMG"

echo "==> Resizing screenshots (1600w, 800w)"
python3 - <<'PY'
from PIL import Image
from pathlib import Path

shots = [
    "project-and-session-list",
    "session-view",
    "search-results",
    "keyboard-shortcuts",
]
out = Path("site/assets/img")
for name in shots:
    im = Image.open(f"docs/{name}.png").convert("RGB")
    for w in (1600, 800):
        h = round(im.height * w / im.width)
        im.resize((w, h), Image.LANCZOS).save(out / f"{name}-{w}.png", optimize=True)
PY

echo "==> Encoding WebP + AVIF"
for png in "$IMG"/*.png; do
  base="${png%.png}"
  cwebp -quiet -q 82 "$png" -o "$base.webp"
  avifenc -q 58 -s 6 "$png" "$base.avif" >/dev/null
done

echo "==> Logo + favicons"
cp assets/logo.svg site/assets/logo.svg
cp assets/logo.svg site/favicon.svg
rsvg-convert -w 180 -h 180 assets/logo.svg -o site/assets/apple-touch-icon.png
rsvg-convert -w 32  -h 32  assets/logo.svg -o site/assets/favicon-32.png
rsvg-convert -w 192 -h 192 assets/logo.svg -o site/assets/icon-192.png
rsvg-convert -w 512 -h 512 assets/logo.svg -o site/assets/icon-512.png

echo "==> Social card (1200x630)"
CHROME="${CHROME:-}"
if [ -z "$CHROME" ]; then
  for candidate in \
    chromium chromium-browser google-chrome google-chrome-stable \
    "$HOME"/Library/Caches/ms-playwright/chromium_headless_shell-*/chrome-headless-shell-mac-arm64/chrome-headless-shell \
    "$HOME"/Library/Caches/ms-playwright/chromium-*/chrome-mac-arm64/Chromium.app/Contents/MacOS/Chromium \
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"; do
    if command -v "$candidate" >/dev/null 2>&1; then CHROME="$(command -v "$candidate")"; break; fi
    if [ -x "$candidate" ]; then CHROME="$candidate"; break; fi
  done
fi
if [ -n "$CHROME" ]; then
  "$CHROME" --headless --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
    --window-size=1200,630 --virtual-time-budget=5000 \
    --screenshot="$PWD/site/assets/og.png" "file://$PWD/scripts/og-card.html" 2>/dev/null
  python3 - <<'PY'
from PIL import Image
im = Image.open("site/assets/og.png").convert("RGB")
assert im.size == (1200, 630), f"unexpected social card size: {im.size}"
im.save("site/assets/og.jpg", quality=88, optimize=True)
PY
  rm site/assets/og.png
else
  echo "warning: no Chrome/Chromium found; skipping social card (set CHROME=...)" >&2
fi

echo "==> Done. Assets in site/assets/"
