#!/usr/bin/env python3
"""App-level acceptance for canceling an in-progress CEF download over MCP.

This drives a real Dozer bundle end to end: isolated daemon + GUI + HOME/state,
a local HTTP fixture, and the bundle's ``dozer-mcp serve`` over stdio. It starts
a deliberately slow attachment download, waits for ``in_progress``, cancels it
through ``browser_v2_cancel_download``, and then proves the page and the
download handler are still usable.

Prerequisites
-------------
* A macOS Dozer bundle built from the current checkout, containing
  ``Contents/MacOS/{dozer,dozerd,dozer-mcp}``. ``scripts/build-macos-app.sh``
  produces one. The script refuses to run when ``dozer``/``dozer-mcp`` are older
  than the CEF/MCP sources they are supposed to contain; set
  ``ALLOW_STALE_BINARY=1`` only for a deliberate audit.
* The bundle's CEF runtime and helper apps. No external Chrome is used.

Isolation
---------
The script never touches the installed app or the real Dozer data directory. It
uses ``DOZER_STATE_DIR`` plus a temporary ``HOME`` under /private/tmp. If the
local app-support layout exists it is used as a template; otherwise a minimal
Web panel layout is synthesized.

Usage
-----
    python3 scripts/cef/run-b09-download-cancel-acceptance.py
    DOZER_APP="/path/Dozer AI Coder.app" KEEP=1 \
        python3 scripts/cef/run-b09-download-cancel-acceptance.py

Environment overrides: ``DOZER_APP``, ``DOZER_B09_CANCEL_STATE`` (state root;
home/fixtures/evidence derive from it), ``DOZER_B09_CANCEL_EVIDENCE``,
``ALLOW_STALE_BINARY=1``, ``KEEP=1`` (leave the isolated state for inspection).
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
    os.environ.get("DOZER_B09_CANCEL_STATE", "/private/tmp/dozer-b09-cancel-state")
).expanduser()
HOME_DIR = Path(os.environ.get("DOZER_B09_CANCEL_HOME", f"{STATE}-home"))
FIXTURES = Path(os.environ.get("DOZER_B09_CANCEL_FIXTURES", f"{STATE}-fixtures"))
EVIDENCE = Path(
    os.environ.get("DOZER_B09_CANCEL_EVIDENCE", f"{STATE}-evidence")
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


class DownloadHandler(SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(FIXTURES), **kwargs)

    def do_GET(self):
        if self.path.startswith("/slow-download"):
            size = 16 * 1024 * 1024
            chunk = 64 * 1024
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header(
                "Content-Disposition", 'attachment; filename="slow-b09.bin"'
            )
            self.send_header("Content-Length", str(size))
            self.end_headers()
            sent = 0
            while sent < size:
                try:
                    self.wfile.write(b"x" * chunk)
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError):
                    return
                sent += chunk
                time.sleep(0.05)
            return
        if self.path.startswith("/small-download"):
            body = b"y" * (100 * 1024)
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header(
                "Content-Disposition", 'attachment; filename="small-b09.bin"'
            )
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass
            return
        super().do_GET()

    def log_message(self, *args):
        pass


def main():
    global server, gui
    cleanup()
    for path in (STATE, HOME_DIR, FIXTURES, EVIDENCE):
        path.mkdir(parents=True, exist_ok=True)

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
    server = ThreadingHTTPServer(("127.0.0.1", 0), DownloadHandler)
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{port}/page.html"
    (FIXTURES / "page.html").write_text(
        "<!doctype html><html><head><title>downloads</title></head><body>"
        "<button id='slow'>Download slow</button>"
        "<button id='small'>Download small</button>"
        "<div id='status'>ready</div>"
        "<script>"
        "slow.addEventListener('click',()=>{"
        "const a=document.createElement('a');a.href='/slow-download';"
        "a.download='slow-b09.bin';document.body.appendChild(a);a.click();"
        "status.textContent='slow requested'});"
        "small.addEventListener('click',()=>{"
        "const a=document.createElement('a');a.href='/small-download';"
        "a.download='small-b09.bin';document.body.appendChild(a);a.click();"
        "status.textContent='small requested'});"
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
    with sqlite3.connect(STATE / "dozer.db") as db:
        db.execute(
            "insert into projects(id,path,name,last_active_ms,created_ms) values(1,?,?,?,?)",
            (str(REPO), "Dozer AI Coder", now, now),
        )
    write_isolated_config()

    gui = subprocess.Popen(
        [str(binaries["dozer"])],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )
    if not wait_for(lambda: log_has("CEF target created"), 90, "CEF target"):
        raise SystemExit(1)

    reply = uds(
        {
            "type": "create_session",
            "name": "shell",
            "command": "/bin/zsh",
            "args": [],
            "cwd": str(REPO),
            "cols": 120,
            "rows": 40,
            "project_id": 1,
        }
    )
    session = (reply.get("session") or {}).get("id")
    if not session:
        print(reply, file=sys.stderr)
        raise SystemExit(1)

    mcp = None
    try:
        mcp = Mcp(session)

        def structured(tool, args=None, timeout=120):
            return mcp.tool(tool, args, timeout).get("structured") or {}

        def navigate(tab_id, target_url):
            out = mcp.tool(
                "browser_use",
                {
                    "tab_id": tab_id,
                    "action": {"kind": "navigate", "url": target_url},
                },
                60,
            )
            print("NAV", tab_id, target_url, str(out)[:200], flush=True)

        def observe():
            return structured("browser_v2_observe")

        def observe_ready(timeout=40):
            deadline = time.time() + timeout
            last = {}
            while time.time() < deadline:
                last = observe()
                if last.get("status") == "completed":
                    return last
                err = (last.get("error") or {}).get("class")
                if err not in (None, "page_not_ready", "target_unavailable"):
                    return last
                time.sleep(0.4)
            return last

        def downloads():
            return structured("browser_v2_downloads").get("downloads") or []

        def find_download(predicate):
            return next((item for item in downloads() if predicate(item)), None)

        def failure_class(report):
            return (report.get("error") or {}).get("class")

        navigate(0, url)
        base = observe_ready()
        check("download fixture observed", base.get("status") == "completed", str(base)[:300])

        result = structured(
            "browser_v2_click", {"role": "button", "name": "Download slow"}
        )
        check("slow download click completes", result.get("status") == "completed",
              str(result)[:300])

        started = wait_for(
            lambda: find_download(lambda item: item.get("state") == "in_progress"),
            25,
            "in-progress download",
        )
        check("slow download enters in_progress", started is not None, str(started))
        if not started:
            raise SystemExit(1)
        download_id = started["download_id"]

        progressed = wait_for(
            lambda: find_download(
                lambda item: item.get("download_id") == download_id
                and item.get("received_bytes", 0) > 0
            ),
            15,
            "download progress",
        )
        check("download reports received bytes before cancel", progressed is not None,
              str(progressed))
        check(
            "slow download reports a positive total",
            bool(progressed and progressed.get("total_bytes", 0) > 0),
            str(progressed),
        )

        canceled = structured(
            "browser_v2_cancel_download", {"download_id": download_id}
        )
        check("cancel download request completes", canceled.get("status") == "completed",
              str(canceled)[:300])

        # CEF can only cancel from on_download_updated, so the request arms the
        # next update; the state change is asynchronous.
        entry = wait_for(
            lambda: find_download(
                lambda item: item.get("download_id") == download_id
                and item.get("state") == "canceled"
            ),
            15,
            "download canceled state",
        )
        check("download reaches canceled state", entry is not None, str(entry))
        check(
            "canceled download stays partial",
            bool(
                entry
                and entry.get("received_bytes", 0) < entry.get("total_bytes", 0)
            ),
            str(entry),
        )

        time.sleep(2)
        later = find_download(lambda item: item.get("download_id") == download_id)
        check("canceled download stays canceled", bool(later and later.get("state") == "canceled"),
              str(later))
        path = (later or {}).get("path")
        if path:
            exists = os.path.exists(path)
            size = os.path.getsize(path) if exists else 0
            check(
                "canceled download leaves no complete file",
                (not exists) or size < later.get("total_bytes", 0),
                f"{path} exists={exists} size={size} total={later.get('total_bytes')}",
            )

        after = observe()
        check("page remains observable after cancel", after.get("status") == "completed",
              str(after)[:300])

        unknown = structured(
            "browser_v2_cancel_download", {"download_id": "does-not-exist"}
        )
        check(
            "unknown download id fails without touching the handler",
            unknown.get("status") == "failed"
            and failure_class(unknown) in ("target_unavailable", "invalid_params"),
            str(unknown)[:300],
        )

        result = structured(
            "browser_v2_click", {"role": "button", "name": "Download small"}
        )
        check("small download click completes", result.get("status") == "completed",
              str(result)[:300])
        small = wait_for(
            lambda: find_download(
                lambda item: item.get("suggested_name") == "small-b09.bin"
                and item.get("state") == "completed"
            ),
            20,
            "small completed download",
        )
        check("a later download still completes after cancel", small is not None,
              str(small))
        if small:
            completed_cancel = structured(
                "browser_v2_cancel_download",
                {"download_id": small["download_id"]},
            )
            check(
                "canceling an already completed download is invalid_params",
                completed_cancel.get("status") == "failed"
                and failure_class(completed_cancel) == "invalid_params",
                str(completed_cancel)[:300],
            )

    finally:
        if mcp:
            mcp.close()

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


if __name__ == "__main__":
    try:
        main()
    finally:
        cleanup()
