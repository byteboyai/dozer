"""Shared plumbing for the P4 CEF acceptance scripts (B01, B07/B08, B09, B10).

Builds on ``_gui_harness`` (isolated GUI + daemon + MCP): adds the GUI lock, a raw v2 UDS
client (the only way to send actions the MCP tool surface does not expose), a fixture server
with request counters, a pid-only cleanup, and the evidence record
(``git_dirty`` / ``binaries_newer_than_sources`` / commit).

Nothing here matches processes by name: only pids this run started (plus the daemon tree of
its own, unique bundle path) are ever signalled.
"""

import json
import os
import signal
import socket
import subprocess
import sys
import threading
import time
import uuid
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _gui_harness as h  # noqa: E402
import _legacy_browser as legacy_browser  # noqa: E402

REPO = h.REPO
LOCK = Path("/private/tmp/dozer-cef-gui.lock")

CHECKS = []


def check(name, ok, detail=""):
    CHECKS.append({"name": name, "ok": bool(ok), "detail": str(detail)[:800]})
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail else ""), flush=True)


def skip(name, reason):
    CHECKS.append({"name": name, "ok": None, "skipped": True, "detail": reason})
    print(f"SKIP {name}  [{reason}]", flush=True)


def git(*args):
    return subprocess.run(["git", "-C", str(REPO), *args], capture_output=True, text=True).stdout.strip()


@contextmanager
def gui_lock(wait_s=3600):
    """mkdir-acquire /private/tmp/dozer-cef-gui.lock; rmdir only after a successful acquire."""
    deadline = time.time() + wait_s
    acquired = False
    while time.time() < deadline:
        try:
            os.mkdir(LOCK)
            acquired = True
            break
        except FileExistsError:
            print("waiting for the GUI lock ...", flush=True)
            time.sleep(10)
    if not acquired:
        raise SystemExit("could not acquire the GUI lock")
    try:
        yield
    finally:
        os.rmdir(LOCK)


# --------------------------------------------------------------------------- fixtures
class Counter:
    def __init__(self):
        self.lock = threading.Lock()
        self.hits = {}

    def add(self, key):
        with self.lock:
            self.hits[key] = self.hits.get(key, 0) + 1

    def get(self, key):
        with self.lock:
            return self.hits.get(key, 0)


def serve(routes, counter):
    """Loopback fixture. ``routes`` maps a path to ``(status, content_type, body_bytes)`` or a
    callable ``(handler) -> None`` that writes the whole response. Every request is counted by
    its path (no query)."""

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_GET(self):  # noqa: N802
            path = self.path.split("?")[0]
            counter.add(path)
            route = routes.get(path)
            if route is None:
                body = b"not found"
                self.send_response(404)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            if callable(route):
                try:
                    route(self)
                except (BrokenPipeError, ConnectionResetError):
                    pass
                return
            status, ctype, body = route
            if isinstance(body, str):
                body = body.encode()
            self.send_response(status)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):  # noqa: N802
            # Counted and routed like GET; the (bounded) body is exposed as ``handler.body``.
            length = min(int(self.headers.get("Content-Length") or 0), 32 * 1024 * 1024)
            self.body = self.rfile.read(length) if length else b""
            self.do_GET()

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, f"http://127.0.0.1:{server.server_address[1]}"


def html(title, body):
    return (200, "text/html; charset=utf-8", f"<!doctype html><title>{title}</title><body>{body}</body>")


# --------------------------------------------------------------------------- raw v2
def uds_raw(state, payload, timeout=30):
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(timeout)
    sock.connect(str(Path(state) / "dozerd.sock"))
    sock.sendall((json.dumps(payload) + "\n").encode())
    buf = b""
    while b"\n" not in buf:
        chunk = sock.recv(1 << 20)
        if not chunk:
            break
        buf += chunk
    sock.close()
    return json.loads(buf.split(b"\n")[0])


def v2_request(project, action, target=None, timeout_ms=10_000, request_id=None):
    request = {
        "schema_version": 2,
        "request_id": request_id or f"p4-{uuid.uuid4().hex[:16]}",
        "scope": {"kind": "project", "project": f"p{project}"},
        "action": action,
        "deadline_ms": int(time.time() * 1000) + timeout_ms,
    }
    if target:
        request["target"] = target
    return request


def run_v2(state, request, timeout=40):
    reply = uds_raw(state, {"type": "run_browser_v2", "request": request}, timeout)
    return reply.get("result") or reply


def err_class(result):
    return ((result or {}).get("error") or {}).get("class")


def err_message(result):
    return ((result or {}).get("error") or {}).get("message") or ""


# --------------------------------------------------------------------------- run
class Env:
    """One isolated Dozer: state dir, temp HOME, project 1, GUI + MCP (mock keychain)."""

    def __init__(self, app, root):
        self.app = Path(app)
        self.run = h.Run(app, root, gui_args=h.gui_app_args())
        self.root = Path(root)
        self.gui = None
        self.mcp = None
        self.pids = set()

    @property
    def state(self):
        return self.run.state

    def start(self):
        self.run.prepare()
        self.run.launch()
        self.gui = self.run.gui
        self.mcp = self.run.open_mcp()
        return self.mcp

    def structured(self, tool, args=None, timeout=60):
        return self.mcp.tool(tool, args or {}, timeout).get("structured") or {}

    def tabs(self):
        result = run_v2(self.state, v2_request(1, {"kind": "tab_list"}), 20)
        return result.get("tabs") or [], result

    def active_target(self):
        tabs, _ = self.tabs()
        active = next((t for t in tabs if t.get("active")), tabs[0] if tabs else None)
        return active["target"] if active else None

    def legacy(self, action, tab_id=None, timeout=60):
        """A v1-shaped browser call, run through the v2 tools (``_legacy_browser``)."""
        args = {"action": action}
        if tab_id is not None:
            args["tab_id"] = tab_id
        return legacy_browser.browser_use(self.mcp, args, timeout).get("structured") or {}

    def wait_marker(self, marker, target=None, timeout=45):
        """Poll ``browser_v2_observe`` until the page text carries ``marker``."""
        deadline = time.time() + timeout
        args = {}
        if target:
            args = {"target_id": target["target_id"], "generation": target["generation"]}
        while time.time() < deadline:
            seen = self.structured("browser_v2_observe", args, 15)
            if marker in json.dumps(seen, ensure_ascii=False):
                return seen
            time.sleep(0.2)
        return None

    def own_pids(self):
        rows = h.ps_table()
        pids = {r["pid"] for r in h.owned_by(self.gui.pid, rows, responsible=None)}
        self.pids |= pids
        return pids

    def dispose(self):
        """Kill only what this run started, by pid; never by process name."""
        if self.mcp is not None:
            self.mcp.close()
            self.mcp = None
        rows = h.ps_table()
        victims = set(self.pids)
        if self.gui is not None and self.gui.poll() is None:
            victims |= {r["pid"] for r in h.owned_by(self.gui.pid, rows, responsible=None)}
        for r in rows:
            if "Contents/MacOS/dozerd" in r["command"] and str(self.app) in r["command"]:
                victims |= {d["pid"] for d in h.owned_by(r["pid"], rows, responsible=None)}
        victims.discard(os.getpid())
        for pid in sorted(victims, reverse=True):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass


def freshness(app):
    """Bundle binaries not older than any tracked crate source."""
    newest = 0.0
    for name in git("ls-files", "crates", "Cargo.toml", "Cargo.lock").splitlines():
        path = REPO / name
        if path.exists():
            newest = max(newest, path.stat().st_mtime)
    ages = {b: (Path(app) / "Contents/MacOS" / b).stat().st_mtime for b in ("dozer", "dozerd", "dozer-mcp")}
    return all(m >= newest for m in ages.values()), {b: round(m - newest, 1) for b, m in ages.items()}


def must_contain(app, strings):
    """`strings` check that the GUI binary carries this task's new strings (no mixed bundle)."""
    out = subprocess.run(["strings", str(Path(app) / "Contents/MacOS/dozer")], capture_output=True, text=True).stdout
    return {s: (s in out) for s in strings}


def finish(app, evidence, extra=None):
    evidence = Path(evidence)
    evidence.mkdir(parents=True, exist_ok=True)
    status = git("status", "--porcelain")
    fresh, detail = freshness(app)
    passed = sum(1 for c in CHECKS if c["ok"])
    skipped = sum(1 for c in CHECKS if c.get("skipped"))
    total = len(CHECKS) - skipped
    results = {
        "git_commit": git("rev-parse", "HEAD"),
        "git_dirty": bool(status),
        "git_status": status,
        "binaries_newer_than_sources": fresh,
        "binary_age_vs_newest_source_s": detail,
        "app": str(app),
        "passed": passed,
        "total": total,
        "skipped": skipped,
        "checks": CHECKS,
        **(extra or {}),
    }
    (evidence / "results.json").write_text(json.dumps(results, indent=2, ensure_ascii=False))
    print(f"\n{passed}/{total} passed ({skipped} skipped); git_dirty={results['git_dirty']} "
          f"binaries_newer_than_sources={fresh}; evidence {evidence / 'results.json'}")
    return passed == total
