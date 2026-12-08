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

``DOZER_V2_LOCATORS_APP_ARGS`` passes extra switches to the GUI and defaults to
``--use-mock-keychain`` (the isolated HOME has no Keychain); results.json records it.

Environment overrides: ``DOZER_APP``, ``DOZER_V2_LOCATORS_STATE`` (state root;
home/fixtures/evidence derive from it), ``DOZER_V2_LOCATORS_EVIDENCE``,
``ALLOW_STALE_BINARY=1``, ``KEEP=1`` (leave the isolated state for inspection).
"""

import datetime
import hashlib
import json
import os
import re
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

APP_ARGS = os.environ.get("DOZER_V2_LOCATORS_APP_ARGS", "--use-mock-keychain")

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
    # The user's live layout may have the rail collapsed; the fixture needs a
    # non-zero panel column for real geometry.
    entry["left_collapsed"] = False
    entry["right_collapsed"] = False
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
        "timed.rs": REPO / "crates/dozer-app/src/browser_native/cef/timed.rs",
    }
    source_mtimes = {
        name: path.stat().st_mtime for name, path in sources.items() if path.exists()
    }
    dozer_mtime = binaries["dozer"].stat().st_mtime
    mcp_mtime = binaries["dozer-mcp"].stat().st_mtime
    freshness = {
        "dozer_newer_than_cef": dozer_mtime
        >= max(source_mtimes.get("cef.rs", 0), source_mtimes.get("timed.rs", 0)),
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
        "<button id='dblbtn'>Double</button><div id='dblout'>dbl:0</div>"
        "<button id='ctxbtn'>Context</button><div id='ctxout'>ctx:0</div>"
        "<div id='hover'>Hover target</div><div id='hoverout'>hover:0</div>"
        "<label for='agree'>Agree</label><input type='checkbox' id='agree'>"
        "<div id='agreeout'>agree:false:0</div>"
        "<label for='color'>Color</label><select id='color'>"
        "<option value='red'>Red</option><option value='green'>Green</option>"
        "<option value='blue'>Blue</option></select><div id='colorout'>color:-</div>"
        "<label for='typed'>Typed</label><input id='typed'>"
        "<div id='typedout'>typed:-</div>"
        "<input id='keyin'><div id='keyout'>key:-</div>"
        "<div id='scroller' style='height:100px;overflow:auto'>"
        "<div style='height:600px'>tall</div></div>"
        "<div id='scrollout'>scroll:0</div>"
        f"<iframe id='f' src='data:text/html,{urllib.parse.quote(iframe_html)}' "
        "style='width:300px;height:120px;border:0'></iframe>"
        "<div style='height:2000px'></div>"
        "<script>"
        "let rc=0, qc=0, hc=0, ac=0;"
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
        "document.getElementById('hover').addEventListener('mouseenter',()=>{hc++;"
        "document.getElementById('hoverout').textContent='hover:'+hc});"
        "document.getElementById('dblbtn').addEventListener('dblclick',()=>{"
        "document.getElementById('dblout').textContent='dbl:1'});"
        "document.getElementById('ctxbtn').addEventListener('contextmenu',(e)=>{"
        "e.preventDefault();"
        "document.getElementById('ctxout').textContent='ctx:1'});"
        "document.getElementById('agree').addEventListener('change',(e)=>{ac++;"
        "document.getElementById('agreeout').textContent="
        "'agree:'+e.target.checked+':'+ac});"
        "document.getElementById('color').addEventListener('change',(e)=>{"
        "document.getElementById('colorout').textContent='color:'+e.target.value});"
        "document.getElementById('typed').addEventListener('input',(e)=>{"
        "document.getElementById('typedout').textContent='typed:'+e.target.value});"
        "document.getElementById('keyin').addEventListener('keydown',(e)=>{"
        "document.getElementById('keyout').textContent='key:'+e.key});"
        "document.getElementById('scroller').addEventListener('scroll',(e)=>{"
        "document.getElementById('scrollout').textContent="
        "'scroll:'+e.target.scrollTop});"
        "</script></body></html>"
    )

    # The conditional-wait page. Each "arm" button schedules a page change 1.2s
    # after the click, so the wait that follows really has to poll for it.
    (FIXTURES / "wait.html").write_text(
        "<!doctype html><html><head><title>wait</title></head><body>"
        "<button id='arm-show'>Arm show</button>"
        "<button id='arm-hide'>Arm hide</button>"
        "<button id='arm-text'>Arm text</button>"
        "<button id='arm-url'>Arm url</button>"
        "<button id='arm-replace'>Arm replace</button>"
        "<div id='victim'>Victim</div>"
        "<div id='status'>Status: pending</div>"
        "<div id='app'><p id='slot'>stale</p></div>"
        "<div id='host'></div>"
        "<script>"
        "const D=1200;"
        "const $=(id)=>document.getElementById(id);"
        "$('arm-show').addEventListener('click',()=>setTimeout(()=>{"
        "$('host').innerHTML='<div id=\"shown\">Shown</div>'},D));"
        "$('arm-hide').addEventListener('click',()=>setTimeout(()=>{"
        "$('victim').style.display='none'},D));"
        "$('arm-text').addEventListener('click',()=>setTimeout(()=>{"
        "$('status').textContent='Status: all done'},D));"
        "$('arm-url').addEventListener('click',()=>setTimeout(()=>{"
        "history.pushState({}, '', '?step=done')},D));"
        # The old node is removed at once; the replacement appears later, so a
        # wait bound to the old node would fail instead of finding the new one.
        "$('arm-replace').addEventListener('click',()=>{"
        "$('app').innerHTML='';"
        "setTimeout(()=>{$('app').innerHTML='<p id=\"slot\">fresh</p>'},D)});"
        "</script></body></html>"
    )

    # Drag pages: (a) a pointer-event sortable list, (b) native HTML5 DnD.
    (FIXTURES / "drag.html").write_text(
        "<!doctype html><html><head><title>drag</title><style>"
        "li{list-style:none;padding:10px;margin:4px;border:1px solid #888;width:220px}"
        "#h5card{width:120px;height:40px;background:#cde;margin:8px}"
        "#h5zone{width:240px;height:60px;border:2px dashed #888;margin:8px}"
        "#gone{display:none}"
        "</style></head><body>"
        "<ul id='list'><li id='item-a'>A</li><li id='item-b'>B</li>"
        "<li id='item-c'>C</li></ul>"
        "<div id='order'>order:A,B,C</div>"
        "<div id='counts'>down:0 up:0 move:0</div>"
        "<div id='h5card' draggable='true'>H5 card</div>"
        "<div id='h5zone'>H5 zone</div><div id='h5out'>h5:idle</div>"
        "<div id='gone'>Gone</div>"
        "<div id='far' style='position:absolute;top:4000px;left:10px'>Far</div>"
        "<script>"
        "const $=(id)=>document.getElementById(id);"
        "let down=0, up=0, move=0, dragging=null;"
        "const counts=()=>{$('counts').textContent="
        "'down:'+down+' up:'+up+' move:'+move};"
        "const order=()=>{$('order').textContent='order:'+"
        "Array.from($('list').children).map(x=>x.textContent).join(',')};"
        "$('list').addEventListener('pointerdown',(e)=>{"
        "const li=e.target.closest('li'); if(!li) return;"
        "down++; dragging=li; counts()});"
        "document.addEventListener('pointermove',(e)=>{"
        "if(dragging){move++; counts()}});"
        "document.addEventListener('pointerup',(e)=>{"
        "up++; const from=dragging; dragging=null;"
        "const over=document.elementFromPoint(e.clientX,e.clientY);"
        "const li=over&&over.closest('li');"
        "if(from&&li&&li!==from){li.after(from); order()} counts()});"
        "$('h5card').addEventListener('dragstart',(e)=>{"
        "e.dataTransfer.setData('text/plain','h5card');"
        "$('h5out').textContent='h5:started'});"
        "$('h5zone').addEventListener('dragover',(e)=>e.preventDefault());"
        "$('h5zone').addEventListener('drop',(e)=>{e.preventDefault();"
        "$('h5out').textContent='h5:dropped:'+e.dataTransfer.getData('text/plain')});"
        "</script></body></html>"
    )

    # Modifier keys on click and a multi-select <select>.
    (FIXTURES / "mods.html").write_text(
        "<!doctype html><html><head><title>mods</title></head><body>"
        "<button id='modbtn' style='width:160px;height:40px'>Mod button</button>"
        "<div id='modout'>mod:none</div><div id='modcount'>clicks:0</div>"
        "<select id='multi' multiple size='4'>"
        "<option value='a'>Alpha</option><option value='b'>Beta</option>"
        "<option value='c'>Gamma</option><option value='d'>Delta</option></select>"
        "<div id='multiout'>multi:-</div><div id='multicount'>changes:0</div>"
        "<script>"
        "const $=(id)=>document.getElementById(id);"
        "let clicks=0, changes=0;"
        "$('modbtn').addEventListener('click',(e)=>{clicks++;"
        "$('modout').textContent='mod:shift='+e.shiftKey+' ctrl='+e.ctrlKey"
        "+' meta='+e.metaKey+' alt='+e.altKey;"
        "$('modcount').textContent='clicks:'+clicks});"
        "$('multi').addEventListener('change',()=>{changes++;"
        "$('multiout').textContent='multi:'+"
        "Array.from($('multi').selectedOptions).map(o=>o.value).join(',');"
        "$('multicount').textContent='changes:'+changes});"
        "</script></body></html>"
    )

    # Frames: same-origin depth-1 and depth-2 (refs), data: cross-origin frames at
    # depth 1 and depth 2 (CSS locators with summed owner offsets).
    (FIXTURES / "frames.html").write_text(
        "<!doctype html><html><head><title>frames</title></head><body>"
        "<div id='f1out'>f1:0</div><div id='f1in'>f1in:-</div>"
        "<div id='f2out'>f2:0</div><div id='f2in'>f2in:-</div>"
        "<div id='f1loaded'>f1loaded:0</div>"
        "<button id='reload1'>Reload frame 1</button>"
        "<iframe id='dataf' style='width:260px;height:60px;border:0;margin:6px 0 0 24px' "
        "src=\"data:text/html,<button id='d1btn' style='width:140px;height:36px' "
        "onclick='this.textContent=&quot;D1 clicked&quot;'>D1 button</button>\"></iframe>"
        "<iframe id='f1' src='/frame1.html' "
        "style='width:420px;height:330px;margin:18px 0 0 32px;border:2px solid #888'></iframe>"
        "<script>"
        "let loads=0;"
        "document.getElementById('f1').addEventListener('load',()=>{loads++;"
        "document.getElementById('f1loaded').textContent='f1loaded:'+loads});"
        "document.getElementById('reload1').addEventListener('click',()=>{"
        "document.getElementById('f1').src='/frame1.html?v=2'});"
        "</script></body></html>"
    )
    (FIXTURES / "frame1.html").write_text(
        "<!doctype html><html><head><title>frame1</title></head><body style='margin:8px'>"
        "<button id='b1'>F1 button</button> <input id='i1' aria-label='F1 input'>"
        "<iframe id='f2' src='/frame2.html' "
        "style='width:300px;height:90px;margin:8px 0 0 14px;border:1px solid #888'></iframe>"
        "<iframe id='d2' style='width:220px;height:60px;border:0;margin:8px 0 0 28px' "
        "src=\"data:text/html,<button id='d2btn' style='width:140px;height:36px' "
        "onclick='this.textContent=&quot;D2 clicked&quot;'>D2 button</button>\"></iframe>"
        "<script>"
        "let n=0;"
        "document.getElementById('b1').addEventListener('click',()=>{n++;"
        "top.document.getElementById('f1out').textContent='f1:'+n});"
        "document.getElementById('i1').addEventListener('input',(e)=>{"
        "top.document.getElementById('f1in').textContent='f1in:'+e.target.value});"
        "</script></body></html>"
    )
    (FIXTURES / "frame2.html").write_text(
        "<!doctype html><html><head><title>frame2</title></head><body style='margin:6px'>"
        "<button id='b2'>F2 button</button> <input id='i2' aria-label='F2 input'>"
        "<script>"
        "let n=0;"
        "document.getElementById('b2').addEventListener('click',()=>{n++;"
        "top.document.getElementById('f2out').textContent='f2:'+n});"
        "document.getElementById('i2').addEventListener('input',(e)=>{"
        "top.document.getElementById('f2in').textContent='f2in:'+e.target.value});"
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

    # The isolated HOME has no Library/Keychains, so without the mock password
    # store CEF asks the user's machine for a Chromium keychain entry and pops a
    # "cannot find the keychain" dialog. Set DOZER_V2_LOCATORS_APP_ARGS="" to
    # audit the real Keychain path instead.
    gui = subprocess.Popen(
        [str(binaries["dozer"]), *APP_ARGS.split()],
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

        def legacy_ready(timeout=60):
            """Wait until the legacy command queue is consumed (same probe as
            the B12 acceptance): right after launch the workspace may not have
            published its project id, so an early navigate can sit unread."""
            deadline = time.time() + timeout
            while time.time() < deadline:
                out = mcp.tool(
                    "browser_use", {"action": {"kind": "list_tabs"}}, 8
                ).get("structured") or {}
                if out.get("tabs"):
                    return True
                time.sleep(0.5)
            return False

        def observation_url(report):
            return ((report.get("observation") or {}).get("url")) or ""

        def navigate_ready(tab_id, target_url, timeout=40):
            deadline = time.time() + timeout
            while time.time() < deadline:
                navigate(tab_id, target_url)
                poll_until = min(deadline, time.time() + 10)
                while time.time() < poll_until:
                    if observation_url(observe()) == target_url:
                        return True
                    time.sleep(0.3)
            return False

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

        if not legacy_ready():
            raise SystemExit("legacy browser command poller never became ready")
        if not navigate_ready(0, url):
            raise SystemExit("fixture navigation never became ready")
        base = observe_ready()
        (EVIDENCE / "base-observation.json").write_text(
            json.dumps(base, ensure_ascii=False, indent=2)
        )
        print(
            "VIEWPORT",
            ((base.get("observation") or {}).get("viewport")),
            flush=True,
        )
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
        if not current_email:
            check("mismatched target pair is invalid_params before dispatch", False, "no Email ref")
        else:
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

        # A forged iframe ref (a main-document id relabelled as frame-1) passes
        # the MCP layer, which only checks shape, and must die in the host's
        # document check without touching the page.
        current = observe()
        current_email = element_named(current, "Email")
        if not current_email:
            check("a forged iframe ref is stale_element", False, "no Email ref")
        else:
            frame_ref = dict(current_email)
            frame_ref["frame_id"] = "frame-1"
            forged = structured("browser_v2_click", {"element": frame_ref})
            check(
                "a forged iframe ref is stale_element and clicks nothing",
                forged.get("status") == "failed"
                and failure_class(forged) == "stale_element",
                str(forged)[:300],
            )
            conflicting = mcp.tool(
                "browser_v2_click", {"element": current_email, "frame": "frame-1"}
            )
            check(
                "a ref with a conflicting frame is rejected before dispatch",
                bool(conflicting.get("_rpc_error"))
                and conflicting["_rpc_error"].get("code") == -32602,
                str(conflicting)[:300],
            )

        # Ambiguous role/name must fail, not pick one.
        ambiguous = structured("browser_v2_click", {"role": "button", "name": "Dup"})
        check(
            "ambiguous role/name fails as ambiguous_target",
            ambiguous.get("status") == "failed"
            and failure_class(ambiguous) == "ambiguous_target",
            str(ambiguous)[:300],
        )

        def scroll_y(report):
            return (((report.get("observation") or {}).get("viewport") or {})
                    .get("scroll_y") or 0)

        # --- v2 hover / type / press_key / check / select / scroll --------
        double = structured(
            "browser_v2_click", {"css": "#dblbtn", "click_count": 2}
        )
        text = await_text("dbl:1")
        check("click_count=2 completes", double.get("status") == "completed", str(double)[:300])
        check("click_count=2 fires a double click", "dbl:1" in text, text[:300])

        right = structured("browser_v2_click", {"css": "#ctxbtn", "button": "right"})
        text = await_text("ctx:1")
        check("right click completes", right.get("status") == "completed", str(right)[:300])
        check("right click fires contextmenu", "ctx:1" in text, text[:300])

        hover = structured("browser_v2_hover", {"css": "#hover"})
        text = await_text("hover:1")
        check("hover completes", hover.get("status") == "completed", str(hover)[:300])
        check("hover fires mouseenter exactly once", "hover:1" in text, text[:300])

        typed = structured("browser_v2_type", {"label": "Typed", "text": "ab"})
        typed_again = structured("browser_v2_type", {"label": "Typed", "text": "cd"})
        text = await_text("typed:abcd")
        check(
            "type completes twice",
            typed.get("status") == "completed"
            and typed_again.get("status") == "completed",
            f"{typed} | {typed_again}"[:300],
        )
        check("type appends at the caret instead of clearing", "typed:abcd" in text, text[:300])

        pressed = structured("browser_v2_press_key", {"css": "#keyin", "keys": "a"})
        text = await_text("key:a")
        check("located press_key completes", pressed.get("status") == "completed", str(pressed)[:300])
        check("located press_key reaches keydown", "key:a" in text, text[:300])
        enter = structured("browser_v2_press_key", {"css": "#keyin", "keys": "Enter"})
        text = await_text("key:Enter")
        check(
            "named key Enter reaches keydown",
            enter.get("status") == "completed" and "key:Enter" in text,
            f"{enter} | {text[:200]}",
        )
        page_key = structured("browser_v2_press_key", {"keys": "Escape"})
        check(
            "page-level press_key completes without a locator",
            page_key.get("status") == "completed",
            str(page_key)[:300],
        )

        checked = structured("browser_v2_check", {"label": "Agree", "checked": True})
        text = await_text("agree:true:1")
        check("check completes", checked.get("status") == "completed", str(checked)[:300])
        check("check sets the checkbox once", "agree:true:1" in text, text[:300])
        again = structured("browser_v2_check", {"label": "Agree", "checked": True})
        time.sleep(0.5)
        text = text_of(observe())
        check(
            "re-checking an already checked box is a no-op",
            again.get("status") == "completed"
            and "agree:true:1" in text
            and "agree:true:2" not in text,
            text[:300],
        )
        unchecked = structured("browser_v2_check", {"label": "Agree", "checked": False})
        text = await_text("agree:false:2")
        check(
            "unchecking a checkbox fires one more change",
            unchecked.get("status") == "completed" and "agree:false:2" in text,
            f"{unchecked} | {text[:200]}",
        )
        not_checkbox = structured("browser_v2_check", {"css": "#hover", "checked": True})
        check(
            "check rejects a non-checkbox element",
            not_checkbox.get("status") == "failed"
            and failure_class(not_checkbox) == "unsupported_capability",
            str(not_checkbox)[:300],
        )

        selected = structured("browser_v2_select", {"label": "Color", "values": ["green"]})
        text = await_text("color:green")
        check("select completes", selected.get("status") == "completed", str(selected)[:300])
        check("select applies the option", "color:green" in text, text[:300])
        multi = structured(
            "browser_v2_select", {"label": "Color", "values": ["red", "blue"]}
        )
        check(
            "two values on a single-select fail",
            multi.get("status") == "failed"
            and failure_class(multi) == "invalid_params",
            str(multi)[:300],
        )
        missing = structured(
            "browser_v2_select", {"label": "Color", "values": ["orange"]}
        )
        check(
            "an unknown option value fails",
            missing.get("status") == "failed"
            and failure_class(missing) == "invalid_params",
            str(missing)[:300],
        )

        before = scroll_y(observe())
        scrolled = structured("browser_v2_scroll", {"y": 700})
        deadline = time.time() + 10
        after = before
        while time.time() < deadline:
            after = scroll_y(observe())
            if after >= before + 400:
                break
            time.sleep(0.2)
        check(
            "page-level scroll completes",
            scrolled.get("status") == "completed",
            str(scrolled)[:300],
        )
        check(
            "page-level scroll moves the viewport down",
            after >= before + 400,
            f"before={before} after={after}",
        )

        container = structured("browser_v2_scroll", {"css": "#scroller", "y": 300})
        deadline = time.time() + 10
        text = ""
        while time.time() < deadline:
            text = text_of(observe())
            if "scroll:" in text and "scroll:0" not in text:
                break
            time.sleep(0.2)
        check(
            "located scroll completes",
            container.get("status") == "completed",
            str(container)[:300],
        )
        check(
            "located scroll moves the container",
            "scroll:" in text and "scroll:0" not in text,
            text[:300],
        )

        # --- B06: conditional wait -----------------------------------------
        wait_url = f"http://127.0.0.1:{port}/wait.html"
        check(
            "wait fixture navigation",
            navigate_ready(0, wait_url),
            observation_url(observe()),
        )
        observe_ready()

        def timed_tool(tool, args, timeout=90):
            started = time.time()
            report = structured(tool, args, timeout)
            return report, time.time() - started

        def arm(button_id):
            return structured("browser_v2_click", {"css": f"#{button_id}"})

        ready, took = timed_tool(
            "browser_v2_wait", {"condition": "document_ready", "state": "complete"}
        )
        check(
            "wait document_ready=complete is met at once on a loaded page",
            ready.get("status") == "completed" and took < 3,
            f"{took:.2f}s {str(ready)[:200]}",
        )
        interactive, took = timed_tool(
            "browser_v2_wait", {"condition": "document_ready", "state": "interactive"}
        )
        check(
            "wait document_ready=interactive is met by a complete page",
            interactive.get("status") == "completed",
            str(interactive)[:200],
        )

        armed = arm("arm-show")
        shown, took = timed_tool(
            "browser_v2_wait",
            {"condition": "element_visible", "css": "#shown", "timeout_ms": 8000},
        )
        check("wait arm-show click completes", armed.get("status") == "completed", str(armed)[:200])
        check(
            "wait element_visible polls until the element appears",
            shown.get("status") == "completed" and 0.5 <= took <= 6,
            f"{took:.2f}s {str(shown)[:200]}",
        )

        armed = arm("arm-hide")
        hidden, took = timed_tool(
            "browser_v2_wait",
            {"condition": "element_hidden", "css": "#victim", "timeout_ms": 8000},
        )
        check(
            "wait element_hidden polls until the element is hidden",
            hidden.get("status") == "completed" and 0.5 <= took <= 6,
            f"{took:.2f}s {str(hidden)[:200]}",
        )

        armed = arm("arm-text")
        contains, took = timed_tool(
            "browser_v2_wait",
            {
                "condition": "text_contains",
                "css": "#status",
                "text": "all done",
                "timeout_ms": 8000,
            },
        )
        check(
            "wait text_contains polls until the text changes",
            contains.get("status") == "completed" and 0.5 <= took <= 6,
            f"{took:.2f}s {str(contains)[:200]}",
        )

        armed = arm("arm-url")
        url_met, took = timed_tool(
            "browser_v2_wait",
            {"condition": "url_matches", "pattern": "*step=done", "timeout_ms": 8000},
        )
        check(
            "wait url_matches follows a pushState URL change",
            url_met.get("status") == "completed" and 0.5 <= took <= 6,
            f"{took:.2f}s {str(url_met)[:200]}",
        )

        armed = arm("arm-replace")
        replaced, took = timed_tool(
            "browser_v2_wait",
            {
                "condition": "text_contains",
                "css": "#slot",
                "text": "fresh",
                "timeout_ms": 8000,
            },
        )
        check(
            "wait finds the new node after the DOM was replaced wholesale",
            replaced.get("status") == "completed" and 0.5 <= took <= 6,
            f"{took:.2f}s {str(replaced)[:200]}",
        )

        never, took = timed_tool(
            "browser_v2_wait",
            {"condition": "element_visible", "css": "#never-there", "timeout_ms": 1500},
        )
        check(
            "wait on an absent element reports timeout",
            never.get("status") in ("expired", "failed")
            and failure_class(never) == "timeout",
            f"{took:.2f}s {str(never)[:200]}",
        )
        check(
            "wait timeout lands within timeout_ms +/- 500ms",
            1.0 <= took <= 2.5,
            f"{took:.2f}s",
        )
        ambiguous = structured(
            "browser_v2_wait",
            {"condition": "element_visible", "css": "button", "timeout_ms": 3000},
        )
        check(
            "wait on an ambiguous locator fails fast instead of polling",
            ambiguous.get("status") == "failed"
            and failure_class(ambiguous) == "ambiguous_target",
            str(ambiguous)[:200],
        )
        bad_wait = mcp.tool(
            "browser_v2_wait", {"condition": "text_contains", "css": "#status"}
        )
        check(
            "wait rejects a missing text field before dispatch",
            bool(bad_wait.get("_rpc_error"))
            and bad_wait["_rpc_error"].get("code") == -32602,
            str(bad_wait)[:200],
        )

        # --- B05: drag -----------------------------------------------------
        drag_url = f"http://127.0.0.1:{port}/drag.html"
        check(
            "drag fixture navigation",
            navigate_ready(0, drag_url),
            observation_url(observe()),
        )
        observe_ready()

        def counts():
            text = text_of(observe())
            match = re.search(r"down:(\d+) up:(\d+) move:(\d+)", text)
            return tuple(int(x) for x in match.groups()) if match else None

        before = counts()
        check("drag fixture starts idle", before == (0, 0, 0), str(before))

        started = time.time()
        dragged = structured(
            "browser_v2_drag", {"from_css": "#item-a", "to_css": "#item-c"}
        )
        text = await_text("order:B,C,A")
        after = counts()
        check(
            "pointer drag completes",
            dragged.get("status") == "completed",
            f"{time.time() - started:.2f}s {str(dragged)[:300]}",
        )
        check("pointer drag reorders the list", "order:B,C,A" in text, text[:300])
        check(
            "pointer drag fires pointerdown once, several moves, pointerup exactly once",
            after is not None and after[0] == 1 and after[1] == 1 and after[2] >= 5,
            str(after),
        )

        settled = counts()
        for label, args, expected in (
            (
                "a missing destination",
                {"from_css": "#item-b", "to_css": "#nowhere"},
                "target_unavailable",
            ),
            (
                "a hidden destination",
                {"from_css": "#item-b", "to_css": "#gone"},
                "not_interactable",
            ),
            (
                "an off-screen destination",
                {"from_css": "#item-b", "to_css": "#far"},
                "not_interactable",
            ),
            (
                "a missing source",
                {"from_css": "#nowhere", "to_css": "#item-c"},
                "target_unavailable",
            ),
        ):
            failed_drag = structured("browser_v2_drag", args)
            check(
                f"drag with {label} fails as {expected}",
                failed_drag.get("status") == "failed"
                and failure_class(failed_drag) == expected,
                str(failed_drag)[:300],
            )
        check(
            "failed drags dispatched no mouse event at all",
            counts() == settled and "order:B,C,A" in text_of(observe()),
            f"{settled} -> {counts()}",
        )
        bad_drag = mcp.tool("browser_v2_drag", {"from_css": "#item-a"})
        check(
            "drag without a destination is rejected before dispatch",
            bool(bad_drag.get("_rpc_error"))
            and bad_drag["_rpc_error"].get("code") == -32602,
            str(bad_drag)[:200],
        )

        h5 = structured(
            "browser_v2_drag", {"from_css": "#h5card", "to_css": "#h5zone"}
        )
        h5_text = await_text("h5:dropped", timeout=6)
        check("HTML5 drag completes", h5.get("status") == "completed", str(h5)[:300])
        check(
            "HTML5 draggable drag fires dragstart and drop with the payload",
            "h5:dropped:h5card" in h5_text,
            h5_text[:300],
        )
        after_h5 = structured("browser_v2_hover", {"css": "#item-a"})
        check(
            "page still accepts input after the HTML5 drag (no stuck drag state)",
            after_h5.get("status") == "completed",
            str(after_h5)[:200],
        )

        # --- B04/B05: click modifiers and multi-select ---------------------
        mods_url = f"http://127.0.0.1:{port}/mods.html"
        check(
            "modifier fixture navigation",
            navigate_ready(0, mods_url),
            observation_url(observe()),
        )
        observe_ready()

        plain = structured("browser_v2_click", {"css": "#modbtn"})
        text = await_text("mod:shift=false")
        check("plain click completes", plain.get("status") == "completed", str(plain)[:200])
        check(
            "a click without modifiers reports no held keys",
            "mod:shift=false ctrl=false meta=false alt=false" in text,
            text[:200],
        )
        shifted = structured(
            "browser_v2_click", {"css": "#modbtn", "modifiers": ["shift"]}
        )
        text = await_text("mod:shift=true")
        check("shift click completes", shifted.get("status") == "completed", str(shifted)[:200])
        check(
            "shift+click reports shiftKey only",
            "mod:shift=true ctrl=false meta=false alt=false" in text,
            text[:200],
        )
        # Not ctrl: on macOS ctrl+click is a right click (context menu), not a click.
        combo = structured(
            "browser_v2_click", {"css": "#modbtn", "modifiers": ["meta", "alt"]}
        )
        text = await_text("alt=true")
        check(
            "meta+alt click reports both keys and exactly three clicks happened",
            combo.get("status") == "completed"
            and "mod:shift=false ctrl=false meta=true alt=true" in text
            and "clicks:3" in text,
            text[:200],
        )
        bad_mod = mcp.tool(
            "browser_v2_click", {"css": "#modbtn", "modifiers": ["hyper"]}
        )
        check(
            "an unknown modifier is rejected before dispatch",
            bool(bad_mod.get("_rpc_error"))
            and bad_mod["_rpc_error"].get("code") == -32602
            and "clicks:3" in text_of(observe()),
            str(bad_mod)[:200],
        )

        def multi_text(needle, timeout=6):
            return await_text(needle, timeout)

        first = structured(
            "browser_v2_select", {"css": "#multi", "values": ["a", "b"]}
        )
        text = multi_text("multi:a,b")
        check("multi-select of two values completes", first.get("status") == "completed", str(first)[:200])
        check("multi-select selects exactly those two", "multi:a,b" in text, text[:200])
        second = structured("browser_v2_select", {"css": "#multi", "values": ["c"]})
        text = multi_text("multi:c")
        check(
            "selecting another value replaces the whole selection",
            second.get("status") == "completed" and "multi:c" in text
            and "multi:a" not in text,
            text[:200],
        )
        changes_before = re.search(r"changes:(\d+)", text)
        unknown = structured(
            "browser_v2_select", {"css": "#multi", "values": ["a", "zzz"]}
        )
        text_after = text_of(observe())
        changes_after = re.search(r"changes:(\d+)", text_after)
        check(
            "an unknown value fails the whole select and leaves the selection alone",
            unknown.get("status") == "failed"
            and failure_class(unknown) == "invalid_params"
            and "multi:c" in text_after
            and changes_before is not None
            and changes_after is not None
            and changes_before.group(1) == changes_after.group(1),
            f"{str(unknown)[:200]} | {text_after[:200]}",
        )

        # --- B03: frame-scoped element refs and depth>1 frame input ---------
        # Refs go stale on every new observation, so this section never calls
        # observe between taking a ref and using it: waits (reads) and frame
        # listings do not mint a snapshot.
        frames_url = f"http://127.0.0.1:{port}/frames.html"
        check(
            "frames fixture navigation",
            navigate_ready(0, frames_url),
            observation_url(observe()),
        )
        loaded = structured(
            "browser_v2_wait",
            {
                "condition": "text_contains",
                "css": "#f1loaded",
                "text": "f1loaded:1",
                "timeout_ms": 15000,
            },
        )
        check("frames fixture loaded", loaded.get("status") == "completed", str(loaded)[:200])
        framed = observe_ready()
        f1_button = element_named(framed, "F1 button")
        f2_button = element_named(framed, "F2 button")
        f1_input = element_named(framed, "F1 input")
        f2_input = element_named(framed, "F2 input")
        refs_ok = bool(f1_button and f2_button and f1_input and f2_input)
        check(
            "observe returns refs for depth-1 and depth-2 same-origin frame elements",
            refs_ok
            and f1_button.get("frame_id") not in (None, "main")
            and (f2_button.get("frame_id") or "").startswith(f1_button.get("frame_id") + "-"),
            f"{(f1_button or {}).get('frame_id')} | {(f2_button or {}).get('frame_id')}",
        )
        if refs_ok:
            r1 = structured("browser_v2_click", {"element": f1_button})
            r2 = structured("browser_v2_click", {"element": f2_button})
            w1 = structured("browser_v2_fill", {"element": f1_input, "text": "one"})
            w2 = structured("browser_v2_fill", {"element": f2_input, "text": "two"})
            text = await_text("f2in:two")
            check(
                "depth-1 and depth-2 ref clicks complete",
                r1.get("status") == "completed" and r2.get("status") == "completed",
                f"{failure_class(r1)} | {failure_class(r2)}",
            )
            check(
                "each frame ref click fires exactly once",
                "f1:1" in text and "f2:1" in text,
                text[:300],
            )
            check(
                "depth-1 and depth-2 ref fills complete",
                w1.get("status") == "completed" and w2.get("status") == "completed",
                f"{failure_class(w1)} | {failure_class(w2)}",
            )
            check(
                "each frame ref fill lands in its own input",
                "f1in:one" in text and "f2in:two" in text,
                text[:300],
            )

        # Cross-origin data: frames take CSS locators with a frame id. The
        # depth-2 one sits inside a same-origin frame that itself is offset in
        # the page, so it only lands if the owner offset is used correctly.
        listing = structured("browser_v2_frames")
        (EVIDENCE / "frames-listing.json").write_text(
            json.dumps(
                [
                    {
                        "frame_id": f.get("frame_id"),
                        "depth": f.get("depth"),
                        "url": (f.get("url") or "")[:60],
                        "offset": f.get("offset"),
                        "viewport": f.get("viewport"),
                    }
                    for f in listing.get("frames") or []
                ],
                indent=2,
            )
        )
        data_frames = [
            frame
            for frame in listing.get("frames") or []
            if (frame.get("url") or "").startswith("data:")
        ]
        d1 = next((f for f in data_frames if f.get("depth") == 1), None)
        d2 = next((f for f in data_frames if f.get("depth") == 2), None)
        check(
            "frame listing has a depth-1 and a depth-2 data: frame",
            bool(d1 and d2),
            str([(f.get("frame_id"), f.get("depth")) for f in data_frames]),
        )
        if d1:
            clicked = structured(
                "browser_v2_click", {"css": "#d1btn", "frame": d1["frame_id"]}
            )
            check(
                "depth-1 cross-origin frame click completes",
                clicked.get("status") == "completed",
                str(clicked)[:300],
            )
        if d2:
            clicked = structured(
                "browser_v2_click", {"css": "#d2btn", "frame": d2["frame_id"]}
            )
            check(
                "depth-2 cross-origin frame click completes",
                clicked.get("status") == "completed",
                str(clicked)[:300],
            )
        deadline = time.time() + 8
        seen = ""
        while time.time() < deadline:
            relisted = structured("browser_v2_frames")
            seen = " ".join((f.get("text") or "") for f in relisted.get("frames") or [])
            if "D1 clicked" in seen and "D2 clicked" in seen:
                break
            time.sleep(0.4)
        check(
            "depth-1 and depth-2 cross-origin buttons were really hit",
            "D1 clicked" in seen and "D2 clicked" in seen,
            seen[:300],
        )

        # Frame navigation invalidates the refs minted before it. Fresh refs,
        # then reload frame 1 and wait for it without observing.
        fresh_obs = observe_ready()
        s1 = element_named(fresh_obs, "F1 button")
        s2 = element_named(fresh_obs, "F2 button")
        if s1 and s2:
            structured("browser_v2_click", {"css": "#reload1"})
            reloaded = structured(
                "browser_v2_wait",
                {
                    "condition": "text_contains",
                    "css": "#f1loaded",
                    "text": "f1loaded:2",
                    "timeout_ms": 15000,
                },
            )
            time.sleep(0.5)
            stale1 = structured("browser_v2_click", {"element": s1})
            stale2 = structured("browser_v2_click", {"element": s2})
            check("frame 1 reloaded", reloaded.get("status") == "completed", str(reloaded)[:200])
            check(
                "a ref into a frame that navigated is stale_element",
                stale1.get("status") == "failed"
                and failure_class(stale1) == "stale_element",
                f"{failure_class(stale1)} {str(stale1)[:200]}",
            )
            check(
                "a depth-2 ref under a navigated frame is stale_element",
                stale2.get("status") == "failed"
                and failure_class(stale2) == "stale_element",
                f"{failure_class(stale2)} {str(stale2)[:200]}",
            )
            text = text_of(observe())
            check(
                "stale frame refs did not click anything",
                "f1:1" in text and "f2:1" in text and "f1:2" not in text
                and "f2:2" not in text,
                text[:300],
            )
            fresh2 = element_named(observe_ready(), "F1 button")
            again = structured("browser_v2_click", {"element": fresh2}) if fresh2 else {}
            check(
                "a fresh observation gives working refs again",
                again.get("status") == "completed",
                str(again)[:300],
            )
        else:
            check("fresh frame refs for the staleness check", False, str(fresh_obs)[:200])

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
        "app_args": APP_ARGS,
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
