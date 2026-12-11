"""Shared helpers for the CEF release scripts that start a real Dozer GUI.

Used by ``relocation_check.py`` and ``measure-resources.py``. Everything runs against an
isolated ``DOZER_STATE_DIR`` and a temporary ``HOME``; the user's real profile, layout and
Keychain are never read for state (the real layout.json is deliberately NOT copied here,
unlike the older acceptance scripts, so a run cannot be influenced by or leak user data).

Only one real-GUI run may be active on the machine: callers are expected to hold
``/private/tmp/dozer-cef-gui.lock`` (``mkdir`` to acquire, ``rmdir`` to release).
"""

import ctypes
import json
import os
import select
import shutil
import signal
import socket
import sqlite3
import subprocess
import threading
import time
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import _legacy_browser as legacy_browser

REPO = Path(__file__).resolve().parents[2]

_libc = ctypes.CDLL(None)
_responsible = getattr(_libc, "responsibility_get_pid_responsible_for_pid", None)
if _responsible is not None:
    _responsible.argtypes = [ctypes.c_int]
    _responsible.restype = ctypes.c_int


def wait_for(predicate, seconds, label=""):
    deadline = time.time() + seconds
    while time.time() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.2)
    return None


# --------------------------------------------------------------------------- processes
def parse_cputime(text):
    """ps `time` column: [[H:]M:]SS.ss -> seconds."""
    total = 0.0
    for part in text.split(":"):
        total = total * 60 + float(part)
    return total


def ps_table():
    """All processes as dicts: pid, ppid, rss_kb, cpu (%cpu, a decaying average), cpu_s
    (accumulated CPU seconds, what idle-CPU measurements difference), command."""
    out = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,rss=,%cpu=,time=,command="],
        capture_output=True, text=True, check=False,
    ).stdout
    rows = []
    for line in out.splitlines():
        parts = line.split(None, 5)
        if len(parts) < 6:
            continue
        try:
            rows.append({"pid": int(parts[0]), "ppid": int(parts[1]), "rss_kb": int(parts[2]),
                         "cpu": float(parts[3]), "cpu_s": parse_cputime(parts[4]), "command": parts[5]})
        except ValueError:
            continue
    return rows


def owned_by(root_pid, rows, responsible=_responsible):
    """Processes belonging to ``root_pid``: its ppid descendants plus anything macOS
    attributes to it as the responsible process (WebKit XPC services hang off launchd, so
    the parent chain alone would miss them)."""
    by_parent = {}
    for row in rows:
        by_parent.setdefault(row["ppid"], []).append(row)
    owned = {}
    stack = [root_pid]
    root = next((r for r in rows if r["pid"] == root_pid), None)
    if root:
        owned[root_pid] = root
    while stack:
        for child in by_parent.get(stack.pop(), []):
            if child["pid"] not in owned:
                owned[child["pid"]] = child
                stack.append(child["pid"])
    if responsible is not None:
        for row in rows:
            if row["pid"] in owned:
                continue
            try:
                resp = responsible(row["pid"])
            except Exception:
                continue
            if resp == root_pid or resp in owned:
                owned[row["pid"]] = row
    return list(owned.values())


def new_webkit_xpc(rows, pre_pids):
    """WebKit's XPC services (WebContent/GPU/Networking) that appeared after ``pre_pids`` was
    taken. macOS attributes them to the first app with the same bundle id (here possibly the
    user's own, already running, installed Dozer), not to the GUI under test, so neither the
    parent chain nor the responsible pid finds them. This is therefore a heuristic: any WebKit
    service that another app starts during the window is counted too, and the report says so."""
    return [r for r in rows if r["pid"] not in pre_pids and "com.apple.WebKit." in r["command"]]


def split_groups(procs, app_path):
    """Separate the GUI + browser engine processes from the session daemon tree."""
    daemon_roots = {p["pid"] for p in procs if p["command"].startswith(str(app_path / "Contents/MacOS/dozerd"))}
    by_parent = {}
    for p in procs:
        by_parent.setdefault(p["ppid"], []).append(p["pid"])
    daemon = set(daemon_roots)
    stack = list(daemon_roots)
    while stack:
        for child in by_parent.get(stack.pop(), []):
            if child not in daemon:
                daemon.add(child)
                stack.append(child)
    return ([p for p in procs if p["pid"] not in daemon], [p for p in procs if p["pid"] in daemon])


def sum_usage(procs):
    return {"count": len(procs), "rss_mb": round(sum(p["rss_kb"] for p in procs) / 1024, 1),
            "cpu_pct": round(sum(p["cpu"] for p in procs), 1)}


def residue(app_path, state, extra_markers=()):
    """Processes still alive after quit that belong to this run (empty list is the pass
    case). The session daemon is reported separately: it outlives the GUI by design."""
    markers = [f"{app_path}/Contents/", f"user-data-dir={state}", f"DOZER_STATE_DIR={state}", *extra_markers]
    found = []
    me = os.getpid()
    for row in ps_table():
        if row["pid"] == me:
            continue
        if any(m in row["command"] for m in markers):
            found.append({"pid": row["pid"], "command": row["command"][:160]})
    return found


# --------------------------------------------------------------------------- MCP client
class Mcp:
    def __init__(self, app, state, home, session):
        env = dict(os.environ, DOZER_STATE_DIR=str(state), HOME=str(home), DOZER_SESSION_ID=session)
        self.p = subprocess.Popen(
            [str(app / "Contents/MacOS/dozer-mcp"), "serve"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            env=env, text=True, bufsize=1, start_new_session=True,
        )
        self.next_id = 0
        reply = self.request("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                            "clientInfo": {"name": "cef-release", "version": "1.0"}}, 30)
        self.initialize_reply = reply
        if "error" in reply:
            raise RuntimeError(f"initialize failed: {reply}")
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _send(self, msg):
        self.p.stdin.write(json.dumps(msg) + "\n")
        self.p.stdin.flush()

    def _read(self, timeout):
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
            if "id" in msg:
                return msg

    def request(self, method, params=None, timeout=120):
        self.next_id += 1
        rid = self.next_id
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}})
        while True:
            msg = self._read(timeout)
            if msg.get("id") == rid:
                return msg

    def tool(self, name, args=None, timeout=120):
        reply = self.request("tools/call", {"name": name, "arguments": args or {}}, timeout)
        if "error" in reply:
            return {"_rpc_error": reply["error"]}
        result = reply.get("result", {})
        return {"structured": result.get("structuredContent"), "content": result.get("content") or [],
                "is_error": result.get("isError")}

    def close(self):
        try:
            self.p.terminate()
            self.p.wait(timeout=5)
        except Exception:
            self.p.kill()


# --------------------------------------------------------------------------- fixtures
PAGES = {
    "index.html": "<!doctype html><title>fixture home</title><body><p id=m>marker-home</p></body>",
    "p2.html": "<!doctype html><title>fixture 2</title><body><p>marker-p2</p></body>",
    "p3.html": "<!doctype html><title>fixture 3</title><body><p>marker-p3</p><div style='height:3000px'></div></body>",
    "p4.html": "<!doctype html><title>fixture 4</title><body><p>marker-p4</p><canvas width=200 height=100></canvas></body>",
    "p5.html": "<!doctype html><title>fixture 5</title><body><p>marker-p5</p><input id=i></body>",
    "storage.html": ("<!doctype html><title>fixture storage</title><body><p>marker-storage</p><script>"
                     "localStorage.setItem('k', 'v'.repeat(4096));document.cookie='p5=1; max-age=86400; path=/';"
                     "indexedDB.open('p5', 1).onupgradeneeded = e => e.target.result.createObjectStore('kv');"
                     "</script></body>"),
}


class _Handler(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


class Fixtures:
    """Loopback-only fixture server; nothing here reaches the network."""

    def __init__(self, root):
        root.mkdir(parents=True, exist_ok=True)
        for name, body in PAGES.items():
            (root / name).write_text(body)
        handler = lambda *a, **k: _Handler(*a, directory=str(root), **k)  # noqa: E731
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.port = self.server.server_address[1]
        self.base = f"http://127.0.0.1:{self.port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()


# --------------------------------------------------------------------------- isolated GUI
GRACEFUL_QUIT = """import AppKit
let pid = Int32(CommandLine.arguments[1])!
if let app = NSRunningApplication(processIdentifier: pid) {
    _ = app.terminate()
}
"""


def build_quit_tool(dest):
    """Compile the AppKit graceful-quit helper once, so exit timing does not include a
    ``swift`` script start-up."""
    src = dest.with_suffix(".swift")
    src.write_text(GRACEFUL_QUIT)
    subprocess.run(["swiftc", "-O", str(src), "-o", str(dest)], check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return dest


class Run:
    """One isolated Dozer installation: state dir, HOME, a single project, fixtures."""

    def __init__(self, app, root, gui_args=()):
        self.app = Path(app)
        self.root = Path(root)
        self.state = self.root / "state"
        self.home = self.root / "home"
        self.gui_args = list(gui_args)
        self.gui = None
        self.mcp = None
        self.fixtures = None
        self.env = dict(os.environ, DOZER_STATE_DIR=str(self.state), HOME=str(self.home))
        # The caller may have exported these (e.g. a cache-hiding check): keep what it set.
        self.log_marker = (None, 0)

    # -- setup ----------------------------------------------------------------------
    def prepare(self):
        for path in (self.state, self.home):
            path.mkdir(parents=True, exist_ok=True)
        daemon = subprocess.Popen([str(self.app / "Contents/MacOS/dozerd")], env=self.env,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        if not wait_for(lambda: (self.state / "dozerd.sock").exists(), 20):
            daemon.kill()
            raise SystemExit("bootstrap daemon never created its socket")
        time.sleep(1)
        daemon.terminate()
        daemon.wait(timeout=10)
        project = self.state / "p1"
        project.mkdir(exist_ok=True)
        (project / "README.md").write_text("# p1\n")
        subprocess.run(["git", "init", "-q", str(project)], check=True)
        subprocess.run(["git", "-C", str(project), "add", "README.md"], check=True)
        subprocess.run(["git", "-C", str(project), "-c", "user.email=a@example.test", "-c", "user.name=A",
                        "commit", "-qm", "init"], check=True, stdout=subprocess.DEVNULL)
        now = int(time.time() * 1000)
        with sqlite3.connect(self.state / "dozer.db") as db:
            db.execute("insert into projects(id,path,name,last_active_ms,created_ms) values(?,?,?,?,?)",
                       (1, str(project), "p1", now, now))
        self.write_layout()

    def write_layout(self):
        config = self.home / "Library/Application Support/ai.byteboy.dozer"
        config.mkdir(parents=True, exist_ok=True)
        (config / "layout.json").write_text(json.dumps({
            "window_width": 1600.0, "window_height": 1000.0,
            "rail_layout": {"left": ["Project", "Todo", "Files", "CodeHealth", "Database", "Ssh", "Web"],
                            "right": ["Agent", "GroupChat", "Conversations", "GitLog", "Usage"]}}))
        (config / "panel_layouts.json").write_text(json.dumps({"1": {
            "left_view": "Web", "right_view": "Agent", "left_collapsed": False, "right_collapsed": False}}))
        (config / "open_projects.json").write_text(json.dumps({"project_ids": [1], "active_project_id": 1}))

    # -- logs -----------------------------------------------------------------------
    def latest_log(self):
        logs = sorted((self.state / "logs").glob("dozer-app.log.*"))
        return logs[-1] if logs else None

    def log_text(self):
        path = self.latest_log()
        return path.read_text(errors="replace") if path else ""

    # -- GUI lifecycle ----------------------------------------------------------------
    def launch(self, extra_env=None, wrapper=()):
        env = dict(self.env, **(extra_env or {}))
        self.pre_pids = {r["pid"] for r in ps_table()}
        self.t_launch = time.monotonic()
        # -ApplePersistenceIgnoreState: AppKit shows a modal "reopen windows?" prompt after an
        # unclean exit of the same bundle id, which would block a headless run forever.
        self.gui = subprocess.Popen([*wrapper, str(self.app / "Contents/MacOS/dozer"),
                                     "-ApplePersistenceIgnoreState", "YES", *self.gui_args], env=env,
                                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        return self.gui

    def open_mcp(self, timeout=75, ready=None):
        deadline = time.time() + timeout
        last = None
        while time.time() < deadline:
            try:
                reply = self.uds({"type": "create_session", "name": "shell", "command": "/bin/zsh", "args": [],
                                  "cwd": str(self.state / "p1"), "cols": 120, "rows": 40, "project_id": 1})
                session = (reply.get("session") or {}).get("id")
                if not session:
                    last = reply
                    time.sleep(0.3)
                    continue
                mcp = Mcp(self.app, self.state, self.home, session)
                if (ready or self.legacy_ready)(mcp):
                    self.mcp = mcp
                    return mcp
                mcp.close()
                last = "tab list never became available"
            except Exception as error:
                last = error
            time.sleep(0.3)
        raise RuntimeError(f"MCP never became ready: {last}")

    @staticmethod
    def legacy_ready(mcp, timeout=60):
        deadline = time.time() + timeout
        while time.time() < deadline:
            out = legacy_browser.browser_use(mcp, {"action": {"kind": "list_tabs"}}, 8).get("structured") or {}
            if out.get("tabs"):
                return True
            time.sleep(0.5)
        return False

    def uds(self, payload):
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(10)
        sock.connect(str(self.state / "dozerd.sock"))
        sock.sendall((json.dumps(payload) + "\n").encode())
        buf = b""
        while b"\n" not in buf:
            chunk = sock.recv(65536)
            if not chunk:
                break
            buf += chunk
        sock.close()
        return json.loads(buf.split(b"\n")[0])

    def tool(self, name, args=None, timeout=60):
        # `browser_use` is gone from the product; the harness keeps its call shape
        # and runs it on the v2 tools (see `_legacy_browser`).
        if name == "browser_use":
            return legacy_browser.browser_use(self.mcp, args, timeout).get("structured") or {}
        return (self.mcp.tool(name, args, timeout).get("structured") or {})

    def navigate_and_wait(self, tab_id, url, marker, timeout=45):
        """Navigate and poll observe until the page text carries ``marker``."""
        legacy_browser.browser_use(
            self.mcp, {"tab_id": tab_id, "action": {"kind": "navigate", "url": url}}, 60
        )
        deadline = time.time() + timeout
        while time.time() < deadline:
            out = legacy_browser.browser_use(
                self.mcp, {"tab_id": tab_id, "action": {"kind": "observe"}}, 15
            )
            if marker in json.dumps(out.get("structured") or {}, ensure_ascii=False):
                return True
            time.sleep(0.15)
        return False

    def open_tab_and_wait(self, url, marker, timeout=45):
        """open_tab, select it (a background tab is not observable on every engine), wait for
        ``marker`` in its observation. Returns the tab id or None."""
        out = self.tool("browser_use", {"action": {"kind": "open_tab", "url": url}})
        tab_id = out.get("tab_id")
        if tab_id is None:
            return None
        legacy_browser.browser_use(
            self.mcp, {"tab_id": tab_id, "action": {"kind": "select_tab"}}, 15
        )
        deadline = time.time() + timeout
        while time.time() < deadline:
            seen = legacy_browser.browser_use(
                self.mcp, {"tab_id": tab_id, "action": {"kind": "observe"}}, 15
            )
            if marker in json.dumps(seen.get("structured") or {}, ensure_ascii=False):
                return tab_id
            time.sleep(0.15)
        return None

    def quit_graceful(self, quit_tool, timeout=30):
        """AppKit terminate (same path as Cmd+Q). Returns exit milliseconds or None on timeout."""
        if self.mcp is not None:
            self.mcp.close()
            self.mcp = None
        if self.gui is None:
            return None
        start = time.monotonic()
        subprocess.run([str(quit_tool), str(self.gui.pid)], timeout=15, check=False,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            self.gui.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            return None
        return round((time.monotonic() - start) * 1000)

    def kill_everything(self):
        """Force-clean everything this run started; used on every exit path."""
        if self.mcp is not None:
            self.mcp.close()
            self.mcp = None
        if self.gui is not None and self.gui.poll() is None:
            self.gui.kill()
        rows = ps_table()
        victims = set()
        for row in rows:
            if row["pid"] in (os.getpid(), os.getppid()):
                continue
            if f"user-data-dir={self.state}" in row["command"] or f"{self.app}/Contents/" in row["command"]:
                victims.add(row["pid"])
        # also the daemon's PTY shells and any other descendants of the victims
        for pid in list(victims):
            victims.update(p["pid"] for p in owned_by(pid, rows, responsible=None))
        victims.discard(os.getpid())
        victims.discard(os.getppid())
        for pid in victims:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        if self.fixtures is not None:
            self.fixtures.close()
            self.fixtures = None

    def dispose(self, keep=False):
        self.kill_everything()
        if not keep:
            shutil.rmtree(self.root, ignore_errors=True)


def gui_app_args(label="cef"):
    """Extra GUI arguments. The isolated runs use a temp HOME with no login Keychain, so Chromium
    would pop the "cannot find a keychain to store Chromium" dialog; the mock password store
    avoids it. DOZER_MEASURE_APP_ARGS overrides (empty string = real Keychain path). Results
    obtained with the mock store say nothing about real-Keychain cookie persistence. WebKit
    does not take Chromium switches, so that label gets none."""
    if label != "cef":
        return []
    return os.environ.get("DOZER_MEASURE_APP_ARGS", "--use-mock-keychain").split()


def dir_bytes(path):
    total = 0
    for dirpath, _dirs, files in os.walk(path):
        for name in files:
            try:
                total += os.lstat(os.path.join(dirpath, name)).st_size
            except OSError:
                pass
    return total
