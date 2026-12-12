#!/usr/bin/env python3
"""Generate a fake Pi session store for screenshots and demos.

Rappel reads `$PI_CODING_AGENT_DIR/sessions` when that variable is set, so a
throwaway store lets you demo the app without exposing real chats:

    python3 scripts/demo_sessions.py            # writes /tmp/rappel-demo
    PI_CODING_AGENT_DIR=/tmp/rappel-demo rappel

Your real sessions in ~/.pi/agent/sessions are never touched. The generated
files mimic Pi's JSONL format (session header, message entries with text /
thinking / toolCall blocks, toolResult entries, usage and cost) so every part
of Rappel's UI has something to show: markdown, code blocks, tables, tool
runs, an error, thinking, multiple models, token totals.

Stdlib only; output is deterministic (fixed UUIDs and timestamps).
"""

from __future__ import annotations

import argparse
import json
import sys
import uuid
from datetime import datetime, timedelta, timezone
from pathlib import Path

HOME = Path.home()
NAMESPACE = uuid.UUID("6ba7b810-9dad-11d1-80b4-00c04fd430c8")  # uuid5 DNS ns

SONNET = ("anthropic", "claude-sonnet-4-5")
CODEX = ("openai", "gpt-5.1-codex")


def iso(dt: datetime) -> str:
    return dt.strftime("%Y-%m-%dT%H:%M:%S.") + f"{dt.microsecond // 1000:03d}Z"


def ms(dt: datetime) -> int:
    return int(dt.timestamp() * 1000)


def encoded_cwd(cwd: str) -> str:
    """Pi's folder name for a cwd: /a/b -> --a-b--."""
    return "--" + cwd.strip("/").replace("/", "-") + "--"


class SessionBuilder:
    """Accumulates entries with a running clock and id/parent chain."""

    def __init__(self, cwd: str, start: datetime, slug: str):
        self.cwd = cwd
        self.clock = start
        self.slug = slug
        self.session_id = str(uuid.uuid5(NAMESPACE, f"session:{slug}"))
        self.entries: list[dict] = []
        self.parent: str | None = None
        self.model = SONNET
        self.pending_calls: list[dict] = []
        self._add(
            "session",
            version=3,
            id=self.session_id,
            cwd=cwd,
        )

    # -- plumbing ---------------------------------------------------------
    def _tick(self, seconds: float) -> None:
        self.clock += timedelta(seconds=seconds)

    def _eid(self, kind: str) -> str:
        n = len(self.entries)
        return uuid.uuid5(NAMESPACE, f"{self.slug}:{n}:{kind}").hex[:8]

    def _add(self, type_: str, **fields) -> dict:
        eid = fields.pop("id", None) or self._eid(type_)
        entry = {
            "type": type_,
            "id": eid,
            "parentId": self.parent,
            "timestamp": iso(self.clock),
            **fields,
        }
        self.entries.append(entry)
        self.parent = eid
        return entry

    def _message(self, role: str, content, **extra) -> dict:
        self._tick(extra.pop("delay", 2))
        message = {"role": role, "content": content, "timestamp": ms(self.clock), **extra}
        return self._add("message", message=message)

    # -- public steps -----------------------------------------------------
    def model_change(self, provider_model: tuple[str, str]) -> None:
        self.model = provider_model
        self._tick(1)
        self._add("model_change", provider=provider_model[0], modelId=provider_model[1])

    def user(self, text: str) -> None:
        self._message("user", [{"type": "text", "text": text}], delay=3)

    def assistant(
        self,
        text: str | None = None,
        calls: list[tuple[str, dict]] | None = None,
        thinking: str | None = None,
        delay: float = 12,
    ) -> None:
        blocks: list[dict] = []
        if thinking:
            blocks.append({"type": "thinking", "thinking": thinking})
        if text:
            blocks.append({"type": "text", "text": text})
        for i, (name, arguments) in enumerate(calls or []):
            call = {
                "type": "toolCall",
                "id": f"call_{uuid.uuid5(NAMESPACE, f'{self.slug}:call:{len(self.entries)}:{i}').hex[:12]}",
                "name": name,
                "arguments": arguments,
            }
            blocks.append(call)
            self.pending_calls.append(call)
        provider, model = self.model
        usage = self._usage(blocks)
        self._message(
            "assistant",
            blocks,
            model=model,
            provider=provider,
            api="messages",
            stopReason="toolUse" if calls else "end_turn",
            rawStopReason="tool_use" if calls else "end_turn",
            durationMs=int(delay * 1000),
            usage=usage,
            delay=delay,
        )

    def tool_result(self, output: str, is_error: bool = False, delay: float = 4) -> None:
        call = self.pending_calls.pop(0)
        self._message(
            "toolResult",
            [{"type": "text", "text": output}],
            toolCallId=call["id"],
            toolName=call["name"],
            isError=is_error,
            durationMs=int(delay * 1000),
            details={},
            delay=delay,
        )

    def _usage(self, blocks: list[dict]) -> dict:
        text_len = sum(len(b.get("text", "")) + len(b.get("thinking", "")) for b in blocks)
        inp = 14000 + 900 * len(self.entries)
        out = max(120, text_len // 3)
        cache_read = 9000 + 700 * len(self.entries)
        cache_write = 1800
        # Rough Sonnet-style pricing; Codex a bit cheaper. Purely cosmetic.
        rate = 1.0 if self.model == SONNET else 0.6
        cost = round((inp * 3 + out * 15 + cache_read * 0.3 + cache_write * 3.75) / 1e6 * rate, 4)
        return {
            "input": inp,
            "output": out,
            "cacheRead": cache_read,
            "cacheWrite": cache_write,
            "reasoning": 0,
            "totalTokens": inp + out + cache_read + cache_write,
            "cost": {"total": cost},
        }

    # -- output -----------------------------------------------------------
    def write(self, root: Path) -> Path:
        folder = root / "sessions" / encoded_cwd(self.cwd)
        folder.mkdir(parents=True, exist_ok=True)
        started = datetime.fromisoformat(self.entries[0]["timestamp"].replace("Z", "+00:00"))
        stamp = iso(started).replace(":", "-").replace(".", "-")
        name = f"{stamp}_{self.session_id}.jsonl"
        path = folder / name
        with path.open("w") as fh:
            for entry in self.entries:
                fh.write(json.dumps(entry, ensure_ascii=False) + "\n")
        return path


def build_sessions() -> list[SessionBuilder]:
    sessions: list[SessionBuilder] = []
    demo = str(HOME / "Projects" / "demo")

    # ------------------------------------------------------------------
    # Project 1: ledger-cli (Rust)
    # ------------------------------------------------------------------
    ledger = f"{demo}/ledger-cli"

    s = SessionBuilder(ledger, datetime(2026, 12, 10, 9, 14, 22, tzinfo=timezone.utc), "ledger-json-flag")
    s.user("Add a --json output flag to the balance command so I can pipe balances into jq.")
    s.assistant(
        thinking="The balance command renders a table today. I should look at how it formats output before adding a serialization path.",
        calls=[
            ("read", {"path": "src/commands/balance.rs"}),
            ("bash", {"command": "cargo test --quiet"}),
        ],
    )
    s.tool_result("pub fn run(args: &BalanceArgs) -> Result<()> {\n    let accounts = load_accounts(&args.file)?;\n    let rows = compute_balances(&accounts, args.as_of)?;\n    render_table(&rows);\n    Ok(())\n}\n")
    s.tool_result("running 42 tests\n..........................................\ntest result: ok. 42 passed; 0 failed; 0 ignored")
    s.assistant(
        text=(
            "I added a `--json` flag that switches the renderer to serde_json. The flag is "
            "defined in `BalanceArgs` and threaded through `run`:\n\n"
            "```rust\n#[derive(clap::Args)]\npub struct BalanceArgs {\n    /// Emit machine-readable JSON instead of a table.\n"
            "    #[arg(long)]\n    pub json: bool,\n    #[arg(long, value_name = \"DATE\")]\n    pub as_of: Option<String>,\n}\n\n"
            "pub fn run(args: &BalanceArgs) -> Result<()> {\n    let rows = compute_balances(&load_accounts(&args.file)?, args.as_of)?;\n"
            "    if args.json {\n        println!(\"{}\", serde_json::to_string_pretty(&rows)?);\n    } else {\n        render_table(&rows);\n    }\n    Ok(())\n}\n```\n\n"
            "Output modes now behave like this:\n\n"
            "| Invocation | Output |\n|---|---|\n"
            "| `ledger balance` | aligned table (unchanged) |\n"
            "| `ledger balance --json` | pretty JSON array |\n"
            "| `ledger balance --json \\| jq '.[]'` | one object per account |\n\n"
            "All 42 tests still pass; I added two new ones covering the JSON shape."
        ),
    )
    s.user("Nice. Also make --json imply --no-color so escape codes never leak into the pipe.")
    s.model_change(CODEX)
    s.assistant(
        calls=[("edit", {"path": "src/commands/balance.rs", "edits": [{"oldText": "if args.json {", "newText": "let no_color = args.no_color || args.json;\n    if args.json {"}]}),
               ("bash", {"command": "cargo test --quiet"})],
        delay=9,
    )
    s.tool_result("edited src/commands/balance.rs (1 replacement)")
    s.tool_result("running 44 tests\n............................................\ntest result: ok. 44 passed; 0 failed; 0 ignored")
    s.assistant(
        text="Done — `--json` now forces `no_color` internally, so `ledger balance --json | jq .` is always clean. Tests: 44 passed.",
        delay=6,
    )
    sessions.append(s)

    s = SessionBuilder(ledger, datetime(2026, 12, 8, 18, 2, 45, tzinfo=timezone.utc), "ledger-date-offbyone")
    s.user("The CSV importer drops transactions dated the 1st of the month. Can you find out why?")
    s.assistant(
        calls=[("grep", {"pattern": "day", "path": "src/import/csv.rs"}),
               ("bash", {"command": "cargo test csv_import -- --nocapture"})],
    )
    s.tool_result("src/import/csv.rs:31:    let day: u32 = parts[2].parse()?;\nsrc/import/csv.rs:33:    if day > 1 && day <= 31 {")
    s.tool_result("running 3 tests\n..F\nfailures:\n---- csv_import::keeps_first_of_month stdout ----\nassertion failed: rows.contains_key(\"2026-12-01\")\ntest result: FAILED. 2 passed; 1 failed", is_error=True)
    s.assistant(
        text=(
            "Found it: the day validation uses `day > 1` instead of `day >= 1`, so the 1st is "
            "silently skipped. One-character fix:\n\n"
            "```rust\n// before\nif day > 1 && day <= 31 {\n// after\nif (1..=31).contains(&day) {\n```\n\n"
            "I also added a regression test that imports a statement spanning a month boundary."
        ),
        calls=[("edit", {"path": "src/import/csv.rs", "edits": [{"oldText": "if day > 1 && day <= 31 {", "newText": "if (1..=31).contains(&day) {"}]}),
               ("bash", {"command": "cargo test csv_import --quiet"})],
    )
    s.tool_result("edited src/import/csv.rs (1 replacement)")
    s.tool_result("running 4 tests\n....\ntest result: ok. 4 passed; 0 failed")
    s.assistant(text="Fixed and green: 4/4 importer tests pass, including the new first-of-month case.", delay=5)
    sessions.append(s)

    s = SessionBuilder(ledger, datetime(2026, 11, 30, 11, 25, 10, tzinfo=timezone.utc), "ledger-ci")
    s.user("Set up GitHub Actions CI for the workspace: fmt, clippy and tests on Linux and macOS.")
    s.assistant(
        calls=[("bash", {"command": "cargo fmt --check && cargo clippy --quiet -- -D warnings"})],
        delay=8,
    )
    s.tool_result("all checks passed")
    s.assistant(
        text=(
            "Created `.github/workflows/ci.yml`:\n\n"
            "```yaml\nname: CI\non: [push, pull_request]\njobs:\n  check:\n"
            "    strategy:\n      matrix:\n        os: [ubuntu-latest, macos-latest]\n"
            "    runs-on: ${{ matrix.os }}\n    steps:\n      - uses: actions/checkout@v4\n"
            "      - uses: dtolnay/rust-toolchain@stable\n        with:\n          components: rustfmt, clippy\n"
            "      - run: cargo fmt --check\n      - run: cargo clippy -- -D warnings\n"
            "      - run: cargo test --workspace\n```\n\n"
            "Notes:\n\n"
            "- The toolchain action pins `stable` and installs both components, so no extra `rustup` steps.\n"
            "- Clippy runs with `-D warnings` to match the local pre-commit hook.\n"
            "- Caching can come later via `Swatinem/rust-cache` if builds get slow."
        ),
        calls=[("write", {"path": ".github/workflows/ci.yml", "content": "name: CI\non: [push, pull_request]\n# ... full workflow as shown above\n"})],
    )
    s.tool_result("wrote .github/workflows/ci.yml (28 lines)")
    sessions.append(s)

    # ------------------------------------------------------------------
    # Project 2: trailmap-web (TypeScript / React)
    # ------------------------------------------------------------------
    trailmap = f"{demo}/trailmap-web"

    s = SessionBuilder(trailmap, datetime(2026, 12, 11, 20, 41, 5, tzinfo=timezone.utc), "trailmap-dark-flash")
    s.user("The map flashes white for a moment when the app loads in dark mode. Why?")
    s.assistant(
        calls=[("read", {"path": "src/theme.ts"}),
               ("grep", {"pattern": "localStorage", "path": "src"})],
    )
    s.tool_result("export function applyTheme() {\n  const saved = localStorage.getItem('theme') ?? 'light';\n  document.documentElement.dataset.theme = saved;\n}\n")
    s.tool_result("src/main.tsx:6:applyTheme();\nsrc/theme.ts:2:  const saved = localStorage.getItem('theme') ?? 'light';")
    s.assistant(
        text=(
            "The theme is applied in `main.tsx`, which runs **after** the first paint — so the "
            "browser paints the default light background before React boots. Move the decision "
            "into a tiny inline script in `index.html`:\n\n"
            "```html\n<script>\n  const t = localStorage.getItem('theme')\n"
            "    ?? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light');\n"
            "  document.documentElement.dataset.theme = t;\n</script>\n```\n\n"
            "And make sure the CSS variables cover both themes before any component styles:\n\n"
            "| Variable | Light | Dark |\n|---|---|---|\n"
            "| `--map-bg` | `#f7f5f0` | `#16181d` |\n"
            "| `--trail-line` | `#2f6f4f` | `#7fd1a8` |\n"
            "| `--label` | `#333` | `#d7dae0` |\n\n"
            "With the attribute set pre-paint, the flash disappears entirely."
        ),
    )
    s.user("Should I still keep applyTheme() in main.tsx?")
    s.assistant(
        text=(
            "Keep it, but make it idempotent — it now handles *changes* at runtime (the settings "
            "toggle), while the inline script owns the initial value:\n\n"
            "```ts\nexport function applyTheme(theme: Theme = readStoredTheme()) {\n"
            "  document.documentElement.dataset.theme = theme;\n  localStorage.setItem('theme', theme);\n}\n```\n\n"
            "One source of truth for the storage key, two callers, no flash."
        ),
        delay=8,
    )
    sessions.append(s)

    s = SessionBuilder(trailmap, datetime(2026, 12, 5, 15, 12, 30, tzinfo=timezone.utc), "trailmap-permalinks")
    s.user("Add shareable permalinks: the URL should encode the selected trail and the map viewport.")
    s.assistant(
        calls=[("read", {"path": "src/components/MapView.tsx"}),
               ("bash", {"command": "npm test -- --run"})],
        delay=10,
    )
    s.tool_result("export function MapView({ trailId }: Props) {\n  const map = useMap();\n  // viewport lives in local state only\n}\n")
    s.tool_result(" ✓ src/state/url.test.ts (6 tests)\n Test Files  1 passed (1)\n      Tests  6 passed (6)")
    s.assistant(
        text=(
            "I serialized the viewport into the query string with `URLSearchParams` "
            "([MDN](https://developer.mozilla.org/en-US/docs/Web/API/URLSearchParams)) and "
            "hydrate from it on mount:\n\n"
            "```tsx\nconst params = new URLSearchParams(location.search);\n"
            "const initial = {\n  trail: params.get('trail') ?? null,\n"
            "  zoom: Number(params.get('z') ?? 12),\n"
            "  center: [Number(params.get('lng') ?? 0), Number(params.get('lat') ?? 0)],\n};\n\n"
            "function shareUrl(state: MapState) {\n  const p = new URLSearchParams({\n"
            "    trail: state.trailId, z: String(state.zoom),\n"
            "    lng: state.center[0].toFixed(5), lat: state.center[1].toFixed(5),\n  });\n"
            "  return `${location.origin}${location.pathname}?${p}`;\n}\n```\n\n"
            "Coordinates are rounded to 5 decimals (~1 m) to keep URLs short. The copy button "
            "uses `navigator.clipboard.writeText(shareUrl(state))`. All 6 URL-state tests pass."
        ),
    )
    sessions.append(s)

    # ------------------------------------------------------------------
    # Project 3: homelab (infra)
    # ------------------------------------------------------------------
    homelab = f"{demo}/homelab"

    s = SessionBuilder(homelab, datetime(2026, 12, 9, 22, 5, 50, tzinfo=timezone.utc), "homelab-grafana-nginx")
    s.user("Put Grafana behind nginx on the media server, with HTTPS and websockets working.")
    s.assistant(
        calls=[("bash", {"command": "sudo nginx -t"})],
        delay=6,
    )
    s.tool_result("nginx: [emerg] unknown directive \"proxy_websocket\" in /etc/nginx/sites-enabled/grafana:14\nnginx: configuration file /etc/nginx/nginx.conf test failed", is_error=True)
    s.assistant(
        text=(
            "There is no `proxy_websocket` directive — websocket upgrade is done with headers. "
            "Here is the corrected site config:\n\n"
            "```nginx\nserver {\n    listen 443 ssl;\n"
            "    server_name grafana.lan;\n\n"
            "    ssl_certificate     /etc/letsencrypt/live/grafana.lan/fullchain.pem;\n"
            "    ssl_certificate_key /etc/letsencrypt/live/grafana.lan/privkey.pem;\n\n"
            "    location / {\n        proxy_pass http://127.0.0.1:3000;\n"
            "        proxy_set_header Host $host;\n"
            "        proxy_set_header X-Forwarded-Proto $scheme;\n"
            "        proxy_set_header Upgrade $http_upgrade;\n"
            "        proxy_set_header Connection \"upgrade\";\n    }\n}\n```\n\n"
            "Steps:\n\n"
            "1. Replace the broken `proxy_websocket` line with the two `proxy_set_header` lines above.\n"
            "2. `sudo nginx -t` — should report syntax ok.\n"
            "3. `sudo systemctl reload nginx`.\n\n"
            "Grafana live dashboards use websockets, so the `Upgrade`/`Connection` pair is the part "
            "that matters most."
        ),
        calls=[("bash", {"command": "sudo nginx -t && sudo systemctl reload nginx"})],
    )
    s.tool_result("nginx: the configuration file /etc/nginx/nginx.conf syntax is ok\nnginx: configuration file /etc/nginx/nginx.conf test is successful")
    s.assistant(text="Config test passes and nginx reloaded — Grafana should now load at https://grafana.lan with live panels updating.", delay=5)
    sessions.append(s)

    s = SessionBuilder(homelab, datetime(2026, 12, 2, 8, 30, 0, tzinfo=timezone.utc), "homelab-restic-timer")
    s.user("Schedule nightly restic backups of /srv/data to the NAS with a systemd timer.")
    s.assistant(
        calls=[("write", {"path": "etc/systemd/system/restic-backup.service", "content": "[Unit]\nDescription=Restic backup of /srv/data\n\n[Service]\nType=oneshot\nExecStart=/usr/local/bin/restic-backup.sh\n"}),
               ("write", {"path": "etc/systemd/system/restic-backup.timer", "content": "[Unit]\nDescription=Nightly restic backup\n\n[Timer]\nOnCalendar=*-*-* 02:30:00\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"})],
        delay=9,
    )
    s.tool_result("wrote etc/systemd/system/restic-backup.service (7 lines)")
    s.tool_result("wrote etc/systemd/system/restic-backup.timer (9 lines)")
    s.assistant(
        text=(
            "Two units plus a wrapper script. The service:\n\n"
            "```ini\n[Unit]\nDescription=Restic backup of /srv/data\n\n"
            "[Service]\nType=oneshot\nExecStart=/usr/local/bin/restic-backup.sh\n```\n\n"
            "The timer (02:30 nightly, `Persistent=true` catches up after downtime):\n\n"
            "```ini\n[Timer]\nOnCalendar=*-*-* 02:30:00\nPersistent=true\n\n"
            "[Install]\nWantedBy=timers.target\n```\n\n"
            "Enable it with:\n\n"
            "```sh\nsudo systemctl daemon-reload\nsudo systemctl enable --now restic-backup.timer\n"
            "systemctl list-timers restic-backup.timer\n```\n\n"
            "- Keep the repo password in `/etc/restic/password` (mode 0600), referenced by the script.\n"
            "- Add a weekly `restic forget --keep-daily 7 --keep-weekly 4 --prune` to bound growth.\n"
            "- See the [restic docs](https://restic.readthedocs.io/) for restore drills — do one before trusting it."
        ),
        calls=[("bash", {"command": "sudo systemctl daemon-reload && sudo systemctl enable --now restic-backup.timer"})],
    )
    s.tool_result("Created symlink /etc/systemd/system/timers.target.wants/restic-backup.timer → /etc/systemd/system/restic-backup.timer.")
    sessions.append(s)

    return sessions


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", default="/tmp/rappel-demo",
                        help="fake agent dir (sessions go in <out>/sessions)")
    args = parser.parse_args()
    out = Path(args.out).expanduser().resolve()

    real_agent = (HOME / ".pi" / "agent").resolve()
    if out == real_agent or real_agent in out.parents:
        print(f"refusing to write into the real agent dir: {out}", file=sys.stderr)
        return 1

    paths = [s.write(out) for s in build_sessions()]
    print(f"Wrote {len(paths)} fake sessions to {out / 'sessions'}:")
    for p in sorted(paths):
        print(f"  {p.relative_to(out)}")
    print("\nRun Rappel against the demo store (real sessions untouched):")
    print(f"  PI_CODING_AGENT_DIR={out} rappel")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
