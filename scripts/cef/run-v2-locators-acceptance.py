#!/usr/bin/env python3
"""App-level acceptance for MCP v2 element-ref/role/name/label/text locators.

This drives a real Dozer bundle end to end: isolated daemon + GUI + HOME/state,
a local HTTP fixture, and the bundle's ``dozer-mcp serve`` over stdio. It checks
that ref click/fill fires exactly once, that role/name/label/text locators reach
the page, and that stale refs / half target pairs / iframe refs are rejected
without side effects.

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
    python3 scripts/cef/run-v2-locators-acceptance.py
    DOZER_APP="/path/Dozer AI Coder.app" KEEP=1 \
        python3 scripts/cef/run-v2-locators-acceptance.py

Environment overrides: ``DOZER_APP``, ``DOZER_V2_LOCATORS_STATE`` (state root;
home/fixtures/evidence derive from it), ``DOZER_V2_LOCATORS_EVIDENCE``,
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
import urllib.parse
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
DEFAULT_APP = (
    REPO.parent / "target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app"
)
APP = Path(os.environ.get("DOZER_APP", DEFAULT_APP)).expanduser()
STATE = Path(
    os.environ.get("DOZER_V2_LOCATORS_STATE", "/private/tmp/dozer-v2-locators-state")
).expanduser()
HOME_DIR = Path(os.environ.get("DOZER_V2_LOCATORS_HOME", f"{STATE}-home"))
FIXTURES = Path(os.environ.get("DOZER_V2_LOCATORS_FIXTURES", f"{STATE}-fixtures"))
EVIDENCE = Path(
    os.environ.get("DOZER_V2_LOCATORS_EVIDENCE", f"{STATE}-evidence")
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


class FixtureHandler(SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(FIXTURES), **kwargs)

    def log_message(self, *args):
        pass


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
    dozer_mtime = binaries["dozer"].stat().st_mtime
    mcp_mtime = binaries["dozer-mcp"].stat().st_mtime
    freshness = {
        "dozer_newer_than_cef": dozer_mtime >= source_mtimes.get("cef.rs", 0),
        "dozer_mcp_newer_than_server": mcp_mtime >= source_mtimes.get("server.rs", 0),
    }
    if not all(freshness.values()) and os.environ.get("ALLOW_STALE_BINARY") != "1":
        raise SystemExit(
            "bundle binaries are older than the sources they should contain: "
            f"{freshness}; rebuild or set ALLOW_STALE_BINARY=1"
        )

    started_at = utc_now()
    server = ThreadingHTTPServer(("127.0.0.1", 0), FixtureHandler)
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{port}/locators.html"

    iframe_html = (
        "<button id='ib' style='width:120px;height:40px'>Frame button</button>"
    )
    (FIXTURES / "locators.html").write_text(
        "<!doctype html><html><head><title>locators</title></head><body>"
        "<button id='refbtn'>Ref button</button><div id='refout'>ref:0</div>"
        "<button id='rolebtn'>Role button</button><div id='roleout'>role:0</div>"
        "<button>Dup</button><button>Dup</button>"
        "<label for='email'>Email</label><input id='email'>"
        "<div id='emailout'>email:-</div>"
        "<label for='msg'>Message</label><textarea id='msg'></textarea>"
        "<div id='msgout'>msg:-</div>"
        "<div id='ce' contenteditable='true'>Editable text</div>"
        "<div id='ceout'>ce:-</div>"
        f"<iframe id='f' src='data:text/html,{urllib.parse.quote(iframe_html)}' "
        "style='width:300px;height:120px;border:0'></iframe>"
        "<script>"
        "let rc=0, qc=0;"
        "refbtn.addEventListener('click',()=>{rc++;"
        "document.getElementById('refout').textContent='ref:'+rc});"
        "rolebtn.addEventListener('click',()=>{qc++;"
        "document.getElementById('roleout').textContent='role:'+qc});"
        "email.addEventListener('input',()=>{"
        "document.getElementById('emailout').textContent='email:'+email.value});"
        "msg.addEventListener('input',()=>{"
        "document.getElementById('msgout').textContent='msg:'+msg.value});"
        "ce.addEventListener('input',()=>{"
        "document.getElementById('ceout').textContent='ce:'+ce.innerText});"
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

        def text_of(report):
            return (
                ((report.get("observation") or {}).get("text") or {}).get("text")
                or ""
            )

        def await_text(needle, timeout=10):
            deadline = time.time() + timeout
            last = ""
            while time.time() < deadline:
                last = text_of(observe())
                if needle in last:
                    return last
                time.sleep(0.2)
            return last

        def elements(report):
            return (report.get("observation") or {}).get("elements") or []

        def element_named(report, name):
            for item in elements(report):
                if item.get("name") == name:
                    return item.get("element")
            return None

        def failure_class(report):
            return (report.get("error") or {}).get("class")

        navigate(0, url)
        base = observe_ready()
        check("locator fixture observed", base.get("status") == "completed", str(base)[:300])
        names = [item.get("name") for item in elements(base)]
        check(
            "observe returns named elements",
            "Ref button" in names and "Email" in names and "Editable text" in names,
            str(names),
        )
        frames = structured("browser_v2_frames")
        check(
            "cross-origin data: frame is enumerated, not silently dropped",
            any(
                (frame.get("url") or "").startswith("data:")
                for frame in frames.get("frames") or []
            ),
            str(frames.get("frames"))[:300],
        )

        ref_button = element_named(base, "Ref button")
        email_ref = element_named(base, "Email")
        ce_ref = element_named(base, "Editable text")
        check(
            "observe elements carry target/document/snapshot refs",
            bool(
                ref_button
                and ref_button.get("target", {}).get("target_id")
                and ref_button.get("document_id")
                and ref_button.get("snapshot_id")
                and ref_button.get("node_id")
            ),
            str(ref_button),
        )

        # Element refs: no target_id/generation; the ref is self-describing.
        result = structured("browser_v2_click", {"element": ref_button})
        check("element-ref click completes", result.get("status") == "completed", str(result)[:300])
        result = structured(
            "browser_v2_fill", {"element": email_ref, "text": "ref@example.com"}
        )
        check("element-ref fill completes", result.get("status") == "completed", str(result)[:300])
        result = structured(
            "browser_v2_fill", {"element": ce_ref, "text": "ref contenteditable"}
        )
        check(
            "element-ref fill works on contenteditable",
            result.get("status") == "completed",
            str(result)[:300],
        )
        text = await_text("email:ref@example.com")
        check("element-ref click fires exactly once", "ref:1" in text, text[:300])
        check("element-ref fill reaches the input", "email:ref@example.com" in text, text[:300])
        check(
            "element-ref fill reaches contenteditable",
            "ce:ref contenteditable" in text,
            text[:300],
        )

        # Role/name, label and text locators.
        result = structured("browser_v2_click", {"role": "button", "name": "Role button"})
        check("role/name click completes", result.get("status") == "completed", str(result)[:300])
        result = structured(
            "browser_v2_fill",
            {"role": "textbox", "name": "Email", "text": "role@example.com"},
        )
        check("role/name fill completes", result.get("status") == "completed", str(result)[:300])
        result = structured("browser_v2_fill", {"label": "Message", "text": "label message"})
        check("label fill completes", result.get("status") == "completed", str(result)[:300])
        result = structured(
            "browser_v2_fill", {"locator_text": "Editable text", "text": "text locator"}
        )
        check(
            "text locator fill completes", result.get("status") == "completed", str(result)[:300]
        )
        text = await_text("msg:label message")
        check("role/name click fires exactly once", "role:1" in text, text[:300])
        check("role/name fill reaches the input", "email:role@example.com" in text, text[:300])
        check("label fill reaches the textarea", "msg:label message" in text, text[:300])
        check(
            "text locator fill replaces contenteditable text",
            "ce:text locator" in text,
            text[:300],
        )

        # Old refs must be rejected after a new observation.
        stale = structured("browser_v2_click", {"element": ref_button})
        check(
            "a ref from an older observation is stale_document",
            stale.get("status") == "failed"
            and failure_class(stale) == "stale_document",
            str(stale)[:300],
        )
        check(
            "stale ref did not fire a second click",
            "ref:1" in text_of(observe()),
            "",
        )

        # A ref plus a mismatched target pair must not silently retarget.
        current = observe()
        current_email = element_named(current, "Email")
        bad = mcp.tool(
            "browser_v2_click",
            {
                "element": current_email,
                "target_id": current_email["target"]["target_id"],
                "generation": current_email["target"]["generation"] + 1,
            },
        )
        check(
            "mismatched target pair is invalid_params before dispatch",
            bool(bad.get("_rpc_error")) and bad["_rpc_error"].get("code") == -32602,
            str(bad)[:300],
        )

        # iframe refs are explicitly unsupported in this slice. The observe
        # path does not emit cross-origin frame elements, so use a synthetic
        # ref to exercise the MCP guard without touching the engine.
        current = observe()
        current_email = element_named(current, "Email")
        frame_ref = dict(current_email)
        frame_ref["frame_id"] = "frame-1"
        bad = mcp.tool("browser_v2_click", {"element": frame_ref})
        check(
            "iframe element ref is rejected as main-frame only",
            bool(bad.get("_rpc_error")) and bad["_rpc_error"].get("code") == -32602,
            str(bad)[:300],
        )

        # Ambiguous role/name must fail, not pick one.
        ambiguous = structured("browser_v2_click", {"role": "button", "name": "Dup"})
        check(
            "ambiguous role/name fails as ambiguous_target",
            ambiguous.get("status") == "failed"
            and failure_class(ambiguous) == "ambiguous_target",
            str(ambiguous)[:300],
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
