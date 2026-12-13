#!/usr/bin/env python3
"""Generate a fake Claude Code session store for screenshots and demos.

Complements scripts/demo_sessions.py (which fakes Pi sessions). Writes JSONL
under <out>/projects/<encoded-cwd>/, matching what Rappel's ClaudeStore reads:

    python3 scripts/demo/claude_sessions.py          # writes /tmp/rappel-demo-claude
    CLAUDE_CONFIG_DIR=/tmp/rappel-demo-claude rappel

Real sessions in ~/.claude/projects are never touched.
"""
import argparse
import json
import uuid
from datetime import datetime, timedelta, timezone
from pathlib import Path

NS = uuid.UUID("6ba7b810-9dad-11d1-80b4-00c04fd430c8")
MODEL = "claude-sonnet-4-5"


def encoded_cwd(cwd: str) -> str:
    return "-" + cwd.strip("/").replace("/", "-").replace(".", "-")


class Session:
    def __init__(self, cwd: str, start: datetime, slug: str):
        self.cwd = cwd
        self.clock = start
        self.slug = slug
        self.sid = str(uuid.uuid5(NS, f"claude-session:{slug}"))
        self.lines = []
        self.pending = []

    def ts(self) -> str:
        return self.clock.strftime("%Y-%m-%dT%H:%M:%S.") + f"{self.clock.microsecond // 1000:03d}Z"

    def tick(self, secs: float):
        self.clock += timedelta(seconds=secs)

    def add(self, entry_type: str, content, delay: float, model=None, usage=None):
        self.tick(delay)
        msg = {"role": "user" if entry_type == "user" else "assistant", "content": content}
        if model:
            msg["model"] = model
        if usage:
            msg["usage"] = usage
        self.lines.append({
            "type": entry_type,
            "timestamp": self.ts(),
            "cwd": self.cwd,
            "sessionId": self.sid,
            "message": msg,
        })

    def usage(self, out_tokens: int):
        n = len(self.lines)
        inp = 12000 + 800 * n
        cache_read = 8000 + 600 * n
        return {
            "input_tokens": inp,
            "output_tokens": out_tokens,
            "cache_read_input_tokens": cache_read,
            "cache_creation_input_tokens": 1500,
        }

    def user(self, text: str):
        self.add("user", text, 3)

    def assistant(self, text=None, thinking=None, calls=None, delay=10):
        blocks = []
        if thinking:
            blocks.append({"type": "thinking", "thinking": thinking})
        if text:
            blocks.append({"type": "text", "text": text})
        for i, (name, inp) in enumerate(calls or []):
            call = {
                "type": "tool_use",
                "id": f"toolu_{uuid.uuid5(NS, f'{self.slug}:{len(self.lines)}:{i}').hex[:20]}",
                "name": name,
                "input": inp,
            }
            blocks.append(call)
            self.pending.append(call)
        out = max(120, sum(len(b.get("text", "")) + len(b.get("thinking", "")) for b in blocks) // 3)
        self.add("assistant", blocks, delay, model=MODEL, usage=self.usage(out))

    def result(self, output: str, is_error=False, delay=4):
        call = self.pending.pop(0)
        self.add("user", [{
            "type": "tool_result",
            "tool_use_id": call["id"],
            "content": [{"type": "text", "text": output}],
            "is_error": is_error,
        }], delay)

    def write(self, root: Path) -> Path:
        folder = root / "projects" / encoded_cwd(self.cwd)
        folder.mkdir(parents=True, exist_ok=True)
        path = folder / f"{self.sid}.jsonl"
        with path.open("w") as fh:
            for line in self.lines:
                fh.write(json.dumps(line, ensure_ascii=False) + "\n")
        return path


def build_sessions() -> list[Session]:
    sessions = []
    demo = str(Path.home() / "Projects" / "demo")
    trailmap = f"{demo}/trailmap-web"

    s = Session(trailmap, datetime(2026, 12, 12, 16, 20, 0, tzinfo=timezone.utc), "trailmap-offline-tiles")
    s.user("Cache map tiles so trails still render when the phone has no signal.")
    s.assistant(
        thinking="The tile layer fetches from the CDN on every pan. A service worker with a cache-first strategy for tile URLs would fix this without touching the map code.",
        calls=[("Read", {"file_path": "src/map/tiles.ts"}), ("Grep", {"pattern": "tileUrl", "path": "src"})],
        delay=9,
    )
    s.result("export const tileUrl = (z: number, x: number, y: number) =>\n  `https://tiles.trailmap.dev/${z}/${x}/${y}.png`;\n")
    s.result("src/map/tiles.ts:1:export const tileUrl = ...\nsrc/map/Layer.tsx:14:  const url = tileUrl(z, x, y);")
    s.assistant(
        text=(
            "Register a service worker that intercepts tile requests and serves them "
            "**cache-first**, falling back to the network:\n\n"
            "```js\n// public/sw.js\nconst TILES = 'trailmap-tiles-v1';\n\n"
            "self.addEventListener('fetch', (event) => {\n"
            "  const url = new URL(event.request.url);\n"
            "  if (url.hostname !== 'tiles.trailmap.dev') return;\n"
            "  event.respondWith(\n"
            "    caches.open(TILES).then(async (cache) => {\n"
            "      const hit = await cache.match(event.request);\n"
            "      if (hit) return hit;\n"
            "      const res = await fetch(event.request);\n"
            "      cache.put(event.request, res.clone());\n"
            "      return res;\n"
            "    })\n"
            "  );\n"
            "});\n```\n\n"
            "| Concern | Choice |\n|---|---|\n"
            "| Strategy | cache-first (tiles are immutable) |\n"
            "| Eviction | cap at 500 tiles, LRU by last access |\n"
            "| Precache | zoom 0–10 for the user's saved regions |\n\n"
            "Offline pans now hit the cache; only unseen tiles need signal."
        ),
        calls=[("Write", {"file_path": "public/sw.js", "content": "// service worker as above\n"})],
        delay=14,
    )
    s.result("File created successfully at: public/sw.js")
    s.assistant(text="Registered the worker in `main.tsx`. Saved regions precache on first load — try airplane mode and pan around.", delay=6)
    sessions.append(s)

    homelab = f"{demo}/homelab"
    s = Session(homelab, datetime(2026, 12, 10, 9, 5, 0, tzinfo=timezone.utc), "homelab-backups")
    s.user("Set up nightly restic backups of the media server to Backblaze B2.")
    s.assistant(
        calls=[("Bash", {"command": "restic version && ls /etc/restic"})],
        delay=7,
    )
    s.result("restic 0.17.3 compiled with go1.23.4 on linux/arm64\nls: cannot access '/etc/restic': No such file or directory", is_error=True)
    s.assistant(
        text=(
            "Restic is installed but unconfigured. Create the repo env and a systemd timer:\n\n"
            "```bash\n"
            "export RESTIC_REPOSITORY=b2:media-backups-homelab\n"
            "export RESTIC_PASSWORD_FILE=/etc/restic/password\n"
            "restic init\n```\n\n"
            "Then a nightly `restic backup /srv/media --exclude-caches` unit plus "
            "`restic forget --keep-daily 7 --keep-weekly 4 --prune` on Sundays."
        ),
        calls=[("Bash", {"command": "sudo mkdir -p /etc/restic && sudo systemctl enable --now restic-backup.timer"})],
        delay=11,
    )
    s.result("Created symlink /etc/systemd/system/timers.target.wants/restic-backup.timer → /etc/systemd/system/restic-backup.timer.")
    s.assistant(text="Timer armed — first snapshot runs tonight at 02:30. Check with `systemctl list-timers restic*`.", delay=5)
    sessions.append(s)

    return sessions


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", default="/tmp/rappel-demo-claude",
                        help="fake Claude config dir (sessions go in <out>/projects)")
    args = parser.parse_args()
    out = Path(args.out).expanduser().resolve()
    paths = [s.write(out) for s in build_sessions()]
    print(f"Wrote {len(paths)} fake Claude Code sessions to {out / 'projects'}:")
    for p in sorted(paths):
        print(f"  {p.relative_to(out)}")
    print("\nRun Rappel against the demo store (real sessions untouched):")
    print(f"  CLAUDE_CONFIG_DIR={out} rappel")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
