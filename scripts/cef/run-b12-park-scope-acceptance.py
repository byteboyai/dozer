#!/usr/bin/env python3
"""App-level acceptance for B12 tab park/unpark and project scope isolation.

This drives a real Dozer bundle end to end: isolated daemon + GUI + HOME/state,
a local HTTP fixture, and the bundle's ``dozer-mcp serve`` over stdio.

Part 1 keeps one project active: it fills a form, scrolls a tall page, opens a
second tab, switches away and back, and asserts the unsubmitted value, scroll
position, target and document survive the park/unpark. Closing the second tab
must leave tab 0 intact.

Part 2 uses two projects with separate CEF profiles. Project 1 stores a value in
localStorage, IndexedDB and a cookie; restarting the GUI with project 2 active
must show a fresh store, then project 2 stores its own value. Restarting back to
project 1 must show A (not B), and back to project 2 must show B (not A).

Prerequisites and isolation are the same as
``scripts/cef/run-v2-locators-acceptance.py``: a current bundle, no external
Chrome, and a temporary ``DOZER_STATE_DIR`` plus ``HOME``.

Usage
-----
    python3 scripts/cef/run-b12-park-scope-acceptance.py
    DOZER_APP="/path/Dozer AI Coder.app" KEEP=1 \
        python3 scripts/cef/run-b12-park-scope-acceptance.py

Environment overrides: ``DOZER_APP``, ``DOZER_B12_STATE`` (state root;
home/fixtures/evidence derive from it), ``DOZER_B12_EVIDENCE``,
``ALLOW_STALE_BINARY=1``, ``KEEP=1`` (leave the isolated state for inspection).
``DOZER_B12_APP_ARGS`` passes extra CEF/Chromium switches to the GUI. It
defaults to ``--use-mock-keychain`` because ad-hoc/isolated bundles otherwise
drop persistent cookies; set it to the empty string to audit the real Keychain.
``DOZER_B12_KEYCHAIN=isolated|linked`` (default ``isolated``) controls Keychain
availability. ``linked`` keeps HOME isolated but symlinks
``Library/Keychains`` (and ``Library/Preferences/com.apple.security.plist`` if
present) to the real home's, so Chromium's "Safe Storage" item is available.
That prompts for Keychain access on first use and is meant to be run by a human
at the desktop together with ``DOZER_B12_APP_ARGS=""``. ``--self-check`` verifies
the link/cleanup logic against a throwaway fake home and touches nothing else.
``DOZER_B12_EXIT=sigterm`` restarts through SIGTERM instead of the default
AppKit graceful quit; it exists only to retest the 2026-11-27 cookie result.
"""

import datetime
import hashlib
import json
import os
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import threading
import time
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
DEFAULT_APP = (
    REPO.parent / "target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app"
)
APP = Path(os.environ.get("DOZER_APP", DEFAULT_APP)).expanduser()
STATE = Path(
    os.environ.get("DOZER_B12_STATE", "/private/tmp/dozer-b12-park-scope-state")
).expanduser()
HOME_DIR = Path(os.environ.get("DOZER_B12_HOME", f"{STATE}-home"))
FIXTURES = Path(os.environ.get("DOZER_B12_FIXTURES", f"{STATE}-fixtures"))
EVIDENCE = Path(os.environ.get("DOZER_B12_EVIDENCE", f"{STATE}-evidence"))

KEYCHAIN_MODE = os.environ.get("DOZER_B12_KEYCHAIN", "isolated")
if KEYCHAIN_MODE not in ("isolated", "linked"):
    raise SystemExit(
        f"DOZER_B12_KEYCHAIN must be isolated or linked, got {KEYCHAIN_MODE!r}"
    )

# Paths (relative to HOME) that linked mode may symlink to the real home.
KEYCHAIN_LINKS = (
    "Library/Keychains",
    "Library/Preferences/com.apple.security.plist",
)

checks = []
server = None
gui = None


def check(name, ok, detail=""):
    checks.append({"name": name, "ok": bool(ok), "detail": detail})
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""))


def wait_for(predicate, seconds, label):
    deadline = time.time() + seconds
    while time.time() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.2)
    print(f"timeout waiting for {label}", file=sys.stderr)
    return None


def uds(payload):
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.connect(str(STATE / "dozerd.sock"))
    sock.sendall((json.dumps(payload) + "\n").encode())
    buf = b""
    while b"\n" not in buf:
        chunk = sock.recv(65536)
        if not chunk:
            break
        buf += chunk
    sock.close()
    return json.loads(buf.split(b"\n")[0])


def log_has(text):
    logs = sorted((STATE / "logs").glob("dozer-app.log.*"))
    return bool(logs) and text in logs[-1].read_text(errors="replace")


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def file_meta(path):
    stat = path.stat()
    return {
        "path": str(path),
        "bytes": stat.st_size,
        "mtime": datetime.datetime.fromtimestamp(stat.st_mtime).isoformat(
            timespec="seconds"
        ),
        "sha256": sha256(path),
    }


def utc_now():
    return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")


def git(*args):
    try:
        return subprocess.run(
            ["git", "-C", str(REPO), *args],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return ""


class Mcp:
    def __init__(self, session):
        env = dict(
            os.environ,
            DOZER_STATE_DIR=str(STATE),
            HOME=str(HOME_DIR),
            DOZER_SESSION_ID=session,
        )
        self.p = subprocess.Popen(
            [str(APP / "Contents/MacOS/dozer-mcp"), "serve"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            text=True,
            bufsize=1,
            start_new_session=True,
        )
        self.next_id = 0
        self.initialize()

    def _send(self, msg):
        self.p.stdin.write(json.dumps(msg) + "\n")
        self.p.stdin.flush()

    def _read(self, timeout):
        import select

        deadline = time.time() + timeout
        while True:
            remaining = deadline - time.time()
            if remaining <= 0:
                raise TimeoutError("mcp response timeout")
            ready, _, _ = select.select([self.p.stdout], [], [], remaining)
            if not ready:
                continue
            line = self.p.stdout.readline()
            if not line:
                err = self.p.stderr.read() if self.p.poll() is not None else ""
                raise RuntimeError(f"mcp exited: {err[-800:]}")
            msg = json.loads(line)
            if "id" not in msg:
                continue
            return msg

    def request(self, method, params=None, timeout=120):
        self.next_id += 1
        rid = self.next_id
        self._send(
            {"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}}
        )
        while True:
            msg = self._read(timeout)
            if msg.get("id") == rid:
                return msg

    def initialize(self):
        reply = self.request(
            "initialize",
            {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "v2-locators", "version": "1.0"},
            },
            timeout=30,
        )
        if "error" in reply:
            raise RuntimeError(f"initialize failed: {reply}")
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def tool(self, name, args=None, timeout=120):
        reply = self.request(
            "tools/call", {"name": name, "arguments": args or {}}, timeout
        )
        if "error" in reply:
            return {"_rpc_error": reply["error"]}
        result = reply.get("result", {})
        return {
            "structured": result.get("structuredContent"),
            "content": result.get("content") or [],
            "is_error": result.get("isError"),
        }

    def close(self):
        try:
            self.p.terminate()
            self.p.wait(timeout=5)
        except Exception:
            self.p.kill()


def link_keychain(home_dir, real_home):
    """Symlink the real Keychain files into the isolated HOME.

    Only the Keychains dir and the security plist are linked; HOME itself stays
    isolated. Sources that do not exist are skipped (no dangling links).
    Returns the list of created links.
    """
    created = []
    for rel in KEYCHAIN_LINKS:
        src = Path(real_home) / rel
        dst = Path(home_dir) / rel
        if not src.exists():
            continue
        dst.parent.mkdir(parents=True, exist_ok=True)
        if dst.is_symlink():
            dst.unlink()
        elif dst.exists():
            raise SystemExit(f"refusing to replace non-link {dst} with a Keychain link")
        dst.symlink_to(src)
        created.append(dst)
    return created


def unlink_keychain_links(home_dir):
    """Remove Keychain symlinks (never their targets) before any rmtree."""
    for rel in KEYCHAIN_LINKS:
        dst = Path(home_dir) / rel
        if dst.is_symlink():
            dst.unlink()


def cleanup():
    global server, gui
    if server is not None:
        server.shutdown()
        server.server_close()
        server = None
    if gui is not None:
        gui.terminate()
        try:
            gui.wait(timeout=10)
        except subprocess.TimeoutExpired:
            gui.kill()
        gui = None
    subprocess.run(["pkill", "-f", f"user-data-dir={STATE}"], check=False)
    out = subprocess.run(
        ["lsof", "-nP", "-U"],
        capture_output=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    ).stdout
    for line in out.splitlines():
        if str(STATE / "dozerd.sock") in line:
            try:
                os.kill(int(line.split()[1]), signal.SIGTERM)
            except Exception:
                pass
    # Always drop Keychain links first so no rmtree can ever reach the real
    # Keychain directory, even if a future rmtree follows links.
    unlink_keychain_links(HOME_DIR)
    if os.environ.get("KEEP"):
        print(f"KEEP=1: leaving {STATE}")
        return
    shutil.rmtree(STATE, ignore_errors=True)
    shutil.rmtree(HOME_DIR, ignore_errors=True)
    shutil.rmtree(FIXTURES, ignore_errors=True)
    # Keep EVIDENCE: results.json is the deliverable of a run.


def write_isolated_config():
    """Seed enough UI state for the GUI to open project 1 with the Web panel."""
    isolated = HOME_DIR / "Library/Application Support/ai.byteboy.dozer"
    isolated.mkdir(parents=True, exist_ok=True)
    real = Path.home() / "Library/Application Support/ai.byteboy.dozer"

    if (real / "layout.json").exists():
        shutil.copy(real / "layout.json", isolated / "layout.json")
    else:
        (isolated / "layout.json").write_text(
            json.dumps(
                {
                    "window_width": 1600.0,
                    "window_height": 1000.0,
                    "rail_layout": {
                        "left": [
                            "Project",
                            "Todo",
                            "Files",
                            "CodeHealth",
                            "Database",
                            "Ssh",
                            "Web",
                        ],
                        "right": [
                            "Agent",
                            "GroupChat",
                            "Conversations",
                            "GitLog",
                            "Usage",
                        ],
                    },
                }
            )
        )

    panels = {}
    if (real / "panel_layouts.json").exists():
        try:
            panels = json.loads((real / "panel_layouts.json").read_text())
        except (OSError, ValueError):
            panels = {}
    entry = panels.get("1") or {
        "left_view": "Web",
        "right_view": "Agent",
        "left_collapsed": False,
        "right_collapsed": False,
    }
    entry["left_view"] = "Web"
    entry["right_view"] = "Agent"
    (isolated / "panel_layouts.json").write_text(json.dumps({"1": entry}))
    (isolated / "open_projects.json").write_text(
        json.dumps({"project_ids": [1], "active_project_id": 1})
    )


class B12Handler(SimpleHTTPRequestHandler):
    """Serve the fixtures, adding a persistent cookie for `storage.html?set=X`."""

    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(FIXTURES), **kwargs)

    def do_GET(self):
        if self.path.startswith("/init"):
            set_value = None
            if "?" in self.path:
                for part in self.path.split("?", 1)[1].split("&"):
                    key, _, value = part.partition("=")
                    if key == "scope":
                        set_value = value
            self.send_response(302)
            if set_value:
                self.send_header(
                    "Set-Cookie",
                    f"b12_scope={set_value}; Path=/; Max-Age=86400",
                )
            self.send_header("Location", f"/storage.html?set={set_value or ''}")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        super().do_GET()

    def log_message(self, *args):
        pass


def write_config(active):
    """Rewrite the UI state so the next GUI launch activates ``active``."""
    config = HOME_DIR / "Library/Application Support/ai.byteboy.dozer"
    config.mkdir(parents=True, exist_ok=True)
    real = Path.home() / "Library/Application Support/ai.byteboy.dozer"
    if (real / "layout.json").exists():
        shutil.copy(real / "layout.json", config / "layout.json")
    else:
        (config / "layout.json").write_text(
            json.dumps(
                {
                    "window_width": 1600.0,
                    "window_height": 1000.0,
                    "rail_layout": {
                        "left": [
                            "Project",
                            "Todo",
                            "Files",
                            "CodeHealth",
                            "Database",
                            "Ssh",
                            "Web",
                        ],
                        "right": [
                            "Agent",
                            "GroupChat",
                            "Conversations",
                            "GitLog",
                            "Usage",
                        ],
                    },
                }
            )
        )
    source_panels = {}
    if (real / "panel_layouts.json").exists():
        try:
            source_panels = json.loads((real / "panel_layouts.json").read_text())
        except (OSError, ValueError):
            source_panels = {}
    template = source_panels.get("1") or {
        "left_view": "Web",
        "right_view": "Agent",
        "left_collapsed": False,
        "right_collapsed": False,
    }
    panels = {}
    for pid in ("1", "2"):
        entry = dict(template)
        entry["left_view"] = "Web"
        entry["right_view"] = "Agent"
        # The user's live layout may have the rail collapsed; the fixture needs
        # a non-zero panel column for real geometry.
        entry["left_collapsed"] = False
        entry["right_collapsed"] = False
        panels[pid] = entry
    (config / "panel_layouts.json").write_text(json.dumps(panels))
    # Keep only the active project open. Two simultaneously open projects make
    # the legacy command poller (the tab/scroll path) pick the wrong project id,
    # which is a T7 background-routing concern, not what this B12 fixture tests.
    (config / "open_projects.json").write_text(
        json.dumps({"project_ids": [active], "active_project_id": active})
    )


GRACEFUL_QUIT = """import AppKit
let pid = Int32(CommandLine.arguments[1])!
if let app = NSRunningApplication(processIdentifier: pid) {
    _ = app.terminate()
}
"""


def stop_gui(gui, mcp):
    if mcp is not None:
        mcp.close()
    if gui is not None:
        if os.environ.get("DOZER_B12_EXIT") == "sigterm":
            # Reproduction knob for the 2026-11-27 persistence run: SIGTERM
            # bypasses winit's `exiting`, so CEF does not flush its cookie store.
            # Keep the default graceful path below; this mode exists only to
            # retest whether the exit method explains that run's cookie result.
            gui.terminate()
            try:
                gui.wait(timeout=20)
            except subprocess.TimeoutExpired:
                gui.kill()
        else:
            # SIGTERM bypasses winit's `exiting`, so CEF does not flush its cookie
            # store. Ask the specific process to terminate through AppKit instead;
            # this is the same graceful path as Cmd+Q and does not touch the
            # installed app.
            quit_script = STATE / "graceful-quit.swift"
            quit_script.write_text(GRACEFUL_QUIT)
            try:
                subprocess.run(
                    ["swift", str(quit_script), str(gui.pid)],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    timeout=30,
                    check=False,
                )
            except (OSError, subprocess.TimeoutExpired):
                pass
            try:
                gui.wait(timeout=20)
            except subprocess.TimeoutExpired:
                gui.terminate()
                try:
                    gui.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    gui.kill()
    # Let a daemon owned by the old GUI either exit or settle before the next
    # launch; the next connection retries below.
    time.sleep(1)


def latest_log():
    logs = sorted((STATE / "logs").glob("dozer-app.log.*"))
    return logs[-1] if logs else None


def log_state():
    path = latest_log()
    return (path, path.stat().st_size if path else 0)


def log_has_since(state, text):
    path = latest_log()
    if path is None:
        return False
    old_path, old_size = state
    if path != old_path:
        return text in path.read_text(errors="replace")
    with open(path, "rb") as handle:
        if old_size:
            handle.seek(old_size)
        return text.encode() in handle.read()


def launch_gui(binaries, active):
    write_config(active)
    env = dict(os.environ, DOZER_STATE_DIR=str(STATE), HOME=str(HOME_DIR))
    before = log_state()
    # CEF uses the host Keychain for cookie encryption. Ad-hoc/isolated bundles
    # report "Encryption is not available" and silently drop persistent
    # cookies; the mock password store isolates the profile-level cookie test
    # from that environment limitation. Set DOZER_B12_APP_ARGS="" to audit the
    # real Keychain path instead.
    extra = os.environ.get("DOZER_B12_APP_ARGS", "--use-mock-keychain").split()
    gui = subprocess.Popen(
        [str(binaries["dozer"]), *extra],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )
    # The legacy tab/scroll command poller uses the workspace's project id, so
    # wait for the workspace and its CEF target before driving it.
    if not wait_for(
        lambda: log_has_since(before, "CEF target created"), 90, "CEF target"
    ):
        gui.terminate()
        raise SystemExit("the app did not create a CEF target")
    return gui


def legacy_ready(mcp, timeout=60):
    """Wait until the legacy command queue is actually being consumed.

    Right after launch the workspace may not have published its project id yet;
    a navigate queued in that window waits until the first real command. A
    list_tabs round-trip is the cheapest readiness probe.
    """
    deadline = time.time() + timeout
    while time.time() < deadline:
        out = mcp.tool(
            "browser_use", {"action": {"kind": "list_tabs"}}, 8
        ).get("structured") or {}
        if out.get("tabs"):
            return True
        time.sleep(0.5)
    return False


def open_mcp(project_id, timeout=75):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        try:
            reply = uds(
                {
                    "type": "create_session",
                    "name": "shell",
                    "command": "/bin/zsh",
                    "args": [],
                    "cwd": str(REPO),
                    "cols": 120,
                    "rows": 40,
                    "project_id": project_id,
                }
            )
            session = (reply.get("session") or {}).get("id")
            if not session:
                last = reply
                time.sleep(0.3)
                continue
            mcp = Mcp(session)
            if legacy_ready(mcp):
                return mcp
            mcp.close()
            last = "legacy command poller not ready"
        except Exception as error:  # stale socket / daemon still starting
            last = error
        time.sleep(0.3)
    raise SystemExit(f"project {project_id} MCP never became ready: {last}")


def main():
    global server, gui
    cleanup()
    for path in (STATE, HOME_DIR, FIXTURES, EVIDENCE):
        path.mkdir(parents=True, exist_ok=True)
    if KEYCHAIN_MODE == "linked":
        for link in link_keychain(HOME_DIR, Path.home()):
            print(f"linked Keychain: {link} -> {link.resolve()}")
    print(f"keychain mode: {KEYCHAIN_MODE}")

    binaries = {
        name: APP / "Contents/MacOS" / name
        for name in ("dozer", "dozerd", "dozer-mcp")
    }
    missing = [str(path) for path in binaries.values() if not path.exists()]
    if missing:
        raise SystemExit(f"bundle is missing {missing}; set DOZER_APP or build it")
    meta = {name: file_meta(path) for name, path in binaries.items()}
    version = subprocess.run(
        [
            "/usr/libexec/PlistBuddy",
            "-c",
            "Print :CFBundleShortVersionString",
            str(APP / "Contents/Info.plist"),
        ],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    print(f"bundle version: {version}")
    print(f"dozer:     {meta['dozer']['mtime']}  {meta['dozer']['sha256'][:16]}")
    print(f"dozer-mcp: {meta['dozer-mcp']['mtime']}  {meta['dozer-mcp']['sha256'][:16]}")

    sources = {
        "cef.rs": REPO / "crates/dozer-app/src/browser_native/cef.rs",
        "server.rs": REPO / "crates/dozer-mcp/src/server.rs",
    }
    source_mtimes = {
        name: path.stat().st_mtime for name, path in sources.items() if path.exists()
    }
    freshness = {
        "dozer_newer_than_cef": binaries["dozer"].stat().st_mtime
        >= source_mtimes.get("cef.rs", 0),
        "dozer_mcp_newer_than_server": binaries["dozer-mcp"].stat().st_mtime
        >= source_mtimes.get("server.rs", 0),
    }
    if not all(freshness.values()) and os.environ.get("ALLOW_STALE_BINARY") != "1":
        raise SystemExit(
            "bundle binaries are older than the sources they should contain: "
            f"{freshness}; rebuild or set ALLOW_STALE_BINARY=1"
        )

    started_at = utc_now()
    server = ThreadingHTTPServer(("127.0.0.1", 0), B12Handler)
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{port}"
    form_url = f"{base}/form.html"
    other_url = f"{base}/other.html"
    storage_read = f"{base}/storage.html"
    storage_set_a = f"{base}/init?scope=A"
    storage_set_b = f"{base}/init?scope=B"

    (FIXTURES / "form.html").write_text(
        "<!doctype html><html><head><title>form</title></head><body "
        "style='margin:0'>"
        "<input id='name' style='position:absolute;top:40px;left:40px' "
        "oninput=\"document.getElementById('mirror').textContent="
        "'mirror:'+this.value\">"
        "<div id='mirror' style='position:absolute;top:90px;left:40px'>mirror:</div>"
        "<div style='height:4000px'></div>"
        "</body></html>"
    )
    (FIXTURES / "other.html").write_text(
        "<!doctype html><html><head><title>other</title></head>"
        "<body><p>other tab</p></body></html>"
    )
    (FIXTURES / "storage.html").write_text(
        "<!doctype html><html><head><title>B12 storage</title></head><body>"
        "<div id='out'>loading</div>"
        "<script>"
        "(async () => {"
        "  const set = new URLSearchParams(location.search).get('set');"
        "  if (set) {"
        "    localStorage.setItem('b12_scope', set);"
        "    document.cookie = 'b12_js=' + set + '; max-age=86400; path=/';"
        "    await new Promise((resolve, reject) => {"
        "      const req = indexedDB.open('b12', 1);"
        "      req.onupgradeneeded = () => req.result.createObjectStore('kv');"
        "      req.onsuccess = () => {"
        "        const tx = req.result.transaction('kv', 'readwrite');"
        "        tx.objectStore('kv').put(set, 'scope');"
        "        tx.oncomplete = resolve;"
        "        tx.onerror = () => reject(tx.error);"
        "      };"
        "      req.onerror = () => reject(req.error);"
        "    });"
        "  }"
        "  const ls = localStorage.getItem('b12_scope') || 'none';"
        "  const ck = (document.cookie.match(/(?:^|; )b12_scope=([^;]*)/) || [])[1] || 'none';"
        "  const jsck = (document.cookie.match(/(?:^|; )b12_js=([^;]*)/) || [])[1] || 'none';"
        "  const idb = await new Promise((resolve) => {"
        "    const req = indexedDB.open('b12', 1);"
        "    req.onupgradeneeded = () => req.result.createObjectStore('kv');"
        "    req.onsuccess = () => {"
        "      const tx = req.result.transaction('kv', 'readonly');"
        "      const get = tx.objectStore('kv').get('scope');"
        "      get.onsuccess = () => resolve(get.result || 'none');"
        "      get.onerror = () => resolve('error');"
        "    };"
        "    req.onerror = () => resolve('error');"
        "  });"
        "  document.getElementById('out').textContent ="
        "    'ls:' + ls + ';cookie:' + ck + ';jsck:' + jsck + ';idb:' + idb;"
        "})();"
        "</script></body></html>"
    )

    env = dict(os.environ, DOZER_STATE_DIR=str(STATE), HOME=str(HOME_DIR))
    daemon = subprocess.Popen(
        [str(binaries["dozerd"])],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )
    if not wait_for(lambda: (STATE / "dozerd.sock").exists(), 20, "bootstrap daemon"):
        raise SystemExit(1)
    time.sleep(1)
    daemon.terminate()
    daemon.wait(timeout=10)

    now = int(time.time() * 1000)
    for project_id, name in ((1, "p1"), (2, "p2")):
        # A tiny real git repository, not an empty directory: an empty path can
        # leave the workspace in Stub and the legacy tab/scroll command poller
        # idle. Every project path must be unique (projects.path is UNIQUE).
        project_dir = STATE / name
        project_dir.mkdir(exist_ok=True)
        (project_dir / "README.md").write_text(f"# {name}\n")
        subprocess.run(["git", "init", "-q", str(project_dir)], check=True)
        for args in (
            ["add", "README.md"],
            [
                "-c",
                "user.email=b12@example.test",
                "-c",
                "user.name=B12",
                "commit",
                "-qm",
                "init",
            ],
        ):
            subprocess.run(
                ["git", "-C", str(project_dir), *args],
                check=True,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        with sqlite3.connect(STATE / "dozer.db") as db:
            db.execute(
                "insert into projects(id,path,name,last_active_ms,created_ms) "
                "values(?,?,?,?,?)",
                (project_id, str(project_dir), name, now, now),
            )

    def structured(mcp, tool, args=None, timeout=120):
        return mcp.tool(tool, args, timeout).get("structured") or {}

    def observe(mcp):
        return structured(mcp, "browser_v2_observe")

    def observe_ready(mcp, timeout=40):
        deadline = time.time() + timeout
        last = {}
        while time.time() < deadline:
            last = observe(mcp)
            if last.get("status") == "completed":
                return last
            err = (last.get("error") or {}).get("class")
            if err not in (None, "page_not_ready", "target_unavailable"):
                return last
            time.sleep(0.3)
        return last

    def text_of(report):
        return (
            ((report.get("observation") or {}).get("text") or {}).get("text")
            or ""
        )

    def await_text(mcp, needle, timeout=15):
        deadline = time.time() + timeout
        last = ""
        while time.time() < deadline:
            last = text_of(observe(mcp))
            if needle in last:
                return last
            time.sleep(0.2)
        return last

    def scroll_y(mcp):
        return (
            ((observe(mcp).get("observation") or {}).get("viewport") or {})
            .get("scroll_y", 0)
        )

    def navigate(mcp, tab_id, url):
        return mcp.tool(
            "browser_use",
            {"tab_id": tab_id, "action": {"kind": "navigate", "url": url}},
            60,
        )

    def navigate_ready(mcp, tab_id, url, timeout=45):
        navigate(mcp, tab_id, url)
        return observe_ready(mcp, timeout)

    def tabs(mcp):
        out = structured(mcp, "browser_use", {"action": {"kind": "list_tabs"}})
        return out.get("tabs") or []

    mcp1 = None
    mcp2 = None
    try:
        gui = launch_gui(binaries, 1)
        mcp1 = open_mcp(1)

        # --- Part 1: tab park/unpark -------------------------------------
        first = navigate_ready(mcp1, 0, form_url)
        check("form fixture observed", first.get("status") == "completed",
              str(first)[:300])
        filled = structured(
            mcp1, "browser_v2_fill", {"css": "#name", "text": "parked value"}
        )
        check("form fill completes", filled.get("status") == "completed",
              str(filled)[:300])
        mirror = await_text(mcp1, "mirror:parked value")
        check("form value reached the page", "mirror:parked value" in mirror,
              mirror[:300])

        legacy = structured(
            mcp1,
            "browser_use",
            {"tab_id": 0, "action": {"kind": "observe"}},
        )
        document_id = legacy.get("document_id")
        check("legacy observe returns a document id", bool(document_id),
              str(legacy)[:300])
        scrolled = structured(
            mcp1,
            "browser_use",
            {
                "tab_id": 0,
                "action": {
                    "kind": "scroll",
                    "document_id": document_id or "",
                    "x": 0,
                    "y": 900,
                },
            },
            60,
        )
        check("scroll action dispatches", scrolled.get("status") == "dispatched",
              str(scrolled)[:300])
        wait_for(lambda: scroll_y(mcp1) >= 700, 10, "scroll position")
        before_switch = scroll_y(mcp1)
        check("scroll position reached", before_switch >= 700, str(before_switch))

        baseline = observe(mcp1)
        baseline_observation = baseline.get("observation") or {}
        first_target = baseline_observation.get("target")
        first_document = baseline_observation.get("document_id")

        opened = structured(
            mcp1,
            "browser_use",
            {"action": {"kind": "open_tab", "url": other_url}},
        )
        check("second tab opens", opened.get("status") == "dispatched",
              str(opened)[:300])
        listed = tabs(mcp1)
        second_tab = next(
            (tab["tab_id"] for tab in listed if tab.get("tab_id") != 0), None
        )
        check("two tabs exist", second_tab is not None, str(listed))

        # Switch to the second tab, then back to tab 0.
        mcp1.tool(
            "browser_use", {"tab_id": second_tab, "action": {"kind": "select_tab"}}
        )
        mcp1.tool(
            "browser_use", {"tab_id": 0, "action": {"kind": "select_tab"}}
        )
        after = observe_ready(mcp1)
        after_observation = after.get("observation") or {}
        after_text = text_of(after)
        after_scroll = (after_observation.get("viewport") or {}).get("scroll_y", 0)
        check("switching tabs preserves the unsubmitted value",
              "mirror:parked value" in after_text, after_text[:300])
        check("switching tabs preserves scroll position", after_scroll >= 700,
              str(after_scroll))
        check("switching tabs preserves target generation",
              after_observation.get("target") == first_target,
              f"{after_observation.get('target')} != {first_target}")
        check("switching tabs preserves the document",
              after_observation.get("document_id") == first_document,
              f"{after_observation.get('document_id')} != {first_document}")

        # A second round away and back must be just as stable.
        mcp1.tool(
            "browser_use", {"tab_id": second_tab, "action": {"kind": "select_tab"}}
        )
        time.sleep(0.5)
        mcp1.tool(
            "browser_use", {"tab_id": 0, "action": {"kind": "select_tab"}}
        )
        again = observe_ready(mcp1)
        again_text = text_of(again)
        again_scroll = ((again.get("observation") or {}).get("viewport") or {}).get(
            "scroll_y", 0
        )
        check("a second park/unpark keeps the value",
              "mirror:parked value" in again_text, again_text[:300])
        check("a second park/unpark keeps the scroll", again_scroll >= 700,
              str(again_scroll))

        mcp1.tool(
            "browser_use", {"tab_id": second_tab, "action": {"kind": "close_tab"}}
        )
        after_close = observe_ready(mcp1)
        after_close_text = text_of(after_close)
        check("closing the second tab leaves tab 0 intact",
              "mirror:parked value" in after_close_text, after_close_text[:300])

        # --- Part 2: project scope isolation ------------------------------
        navigate_ready(mcp1, 0, storage_set_a)
        text_a = await_text(mcp1, "ls:A")
        check("project 1 stores localStorage/IndexedDB/cookie",
              "ls:A" in text_a and "cookie:A" in text_a and "jsck:A" in text_a
              and "idb:A" in text_a, text_a[:300])
        # Give CEF's cookie store a moment to flush before stopping the GUI.
        time.sleep(5)

        stop_gui(gui, mcp1)
        mcp1 = None
        gui = launch_gui(binaries, 2)
        mcp2 = open_mcp(2)
        navigate_ready(mcp2, 0, storage_read)
        fresh = await_text(mcp2, "ls:none")
        check("project 2 starts with a fresh profile",
              "ls:none" in fresh and "cookie:none" in fresh
              and "jsck:none" in fresh and "idb:none" in fresh, fresh[:300])
        navigate_ready(mcp2, 0, storage_set_b)
        text_b = await_text(mcp2, "ls:B")
        check("project 2 stores its own localStorage/IndexedDB/cookie",
              "ls:B" in text_b and "cookie:B" in text_b and "jsck:B" in text_b
              and "idb:B" in text_b, text_b[:300])
        time.sleep(5)

        stop_gui(gui, mcp2)
        mcp2 = None
        gui = launch_gui(binaries, 1)
        mcp1 = open_mcp(1)
        navigate_ready(mcp1, 0, storage_read)
        back_a = await_text(mcp1, "ls:A")
        check("project 1 survives a restart and is not contaminated by B",
              "ls:A" in back_a and "ls:B" not in back_a and "idb:A" in back_a,
              back_a[:300])
        check("project 1 cookie survives the restart and is not B",
              "cookie:A" in back_a and "jsck:A" in back_a
              and "cookie:B" not in back_a and "jsck:B" not in back_a, back_a[:300])

        stop_gui(gui, mcp1)
        mcp1 = None
        gui = launch_gui(binaries, 2)
        mcp2 = open_mcp(2)
        navigate_ready(mcp2, 0, storage_read)
        back_b = await_text(mcp2, "ls:B")
        check("project 2 survives a restart and is not contaminated by A",
              "ls:B" in back_b and "ls:A" not in back_b and "idb:B" in back_b,
              back_b[:300])
        check("project 2 cookie survives the restart and is not A",
              "cookie:B" in back_b and "jsck:B" in back_b
              and "cookie:A" not in back_b and "jsck:A" not in back_b, back_b[:300])

        profile1 = STATE / "browser/cef/profiles/project-p1"
        profile2 = STATE / "browser/cef/profiles/project-p2"
        check("project profiles are separate directories",
              profile1.is_dir() and profile2.is_dir() and profile1 != profile2,
              f"{profile1} | {profile2}")

    finally:
        if mcp1 is not None:
            mcp1.close()
            mcp1 = None
        if mcp2 is not None:
            mcp2.close()
            mcp2 = None
        if gui is not None:
            stop_gui(gui, None)
            gui = None

    failed = [c["name"] for c in checks if not c["ok"]]
    report = {
        "bundle_version": version,
        "started_at": started_at,
        "finished_at": utc_now(),
        "git_commit": git("rev-parse", "HEAD"),
        "git_dirty": bool(git("status", "--porcelain")),
        "binaries": meta,
        "sources": {name: str(path) for name, path in sources.items()},
        "binaries_newer_than_sources": freshness,
        "app_args": os.environ.get("DOZER_B12_APP_ARGS", "--use-mock-keychain"),
        "exit_mode": os.environ.get("DOZER_B12_EXIT", "graceful"),
        "keychain_mode": KEYCHAIN_MODE,
        "checks": checks,
        "passed": len(checks) - len(failed),
        "total": len(checks),
    }
    (EVIDENCE / "results.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2)
    )
    print(f"evidence: {EVIDENCE / 'results.json'}")
    print(f"{report['passed']}/{report['total']} checks passed")
    if failed:
        print("failed:", failed, file=sys.stderr)
        raise SystemExit(1)


def self_check():
    """Prove link_keychain/cleanup never touch a "real" home, using a fake one."""
    global STATE, HOME_DIR, FIXTURES
    import tempfile

    os.environ.pop("KEEP", None)
    base = Path(tempfile.mkdtemp(prefix="b12-selfcheck-"))
    try:
        fake_real = base / "fake-real-home"
        keychains = fake_real / "Library/Keychains"
        prefs = fake_real / "Library/Preferences"
        keychains.mkdir(parents=True)
        prefs.mkdir(parents=True)
        (keychains / "login.keychain-db").write_text("secret-keychain")
        (prefs / "com.apple.security.plist").write_text("secret-plist")
        STATE = base / "state"
        HOME_DIR = base / "state-home"
        FIXTURES = base / "state-fixtures"
        for path in (STATE, HOME_DIR, FIXTURES):
            path.mkdir()

        linked = link_keychain(HOME_DIR, fake_real)
        kc = HOME_DIR / "Library/Keychains"
        pl = HOME_DIR / "Library/Preferences/com.apple.security.plist"
        check("self: Keychains link points at the fake real home",
              kc.is_symlink() and kc.resolve() == keychains.resolve(), str(kc))
        check("self: security plist link points at the fake real home",
              pl.is_symlink() and pl.resolve() == (prefs / "com.apple.security.plist").resolve(),
              str(pl))
        check("self: link_keychain reports both links", len(linked) == 2, str(linked))
        check("self: HOME_DIR itself is not a symlink", not HOME_DIR.is_symlink())
        link_keychain(HOME_DIR, fake_real)  # idempotent
        check("self: link_keychain is idempotent", kc.is_symlink() and pl.is_symlink())

        cleanup()
        check("self: cleanup removed the isolated home", not HOME_DIR.exists())
        check("self: real Keychains dir survives cleanup", keychains.is_dir())
        check("self: real Keychains content unchanged",
              (keychains / "login.keychain-db").read_text() == "secret-keychain")
        check("self: real plist content unchanged",
              (prefs / "com.apple.security.plist").read_text() == "secret-plist")

        # Missing sources must not create dangling links.
        empty_real = base / "empty-real"
        empty_real.mkdir()
        HOME_DIR.mkdir()
        check("self: nothing is linked when the real home has no Keychains",
              link_keychain(HOME_DIR, empty_real) == [])
        shutil.rmtree(HOME_DIR)
    finally:
        shutil.rmtree(base, ignore_errors=True)
    failed = [c["name"] for c in checks if not c["ok"]]
    print(f"self-check: {len(checks) - len(failed)}/{len(checks)} passed")
    raise SystemExit(1 if failed else 0)


if __name__ == "__main__":
    if "--self-check" in sys.argv[1:]:
        self_check()
    try:
        main()
    finally:
        cleanup()
