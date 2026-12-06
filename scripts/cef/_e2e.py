"""Shared plumbing for the T8 end-to-end scripts (``run-e2e-core-flow.py``, ``run-e2e-fault-flows.py``).

Builds on ``_v2_accept`` (GUI lock, raw v2 client, counters, evidence record) and
``_gui_harness`` (isolated GUI + daemon + MCP). Adds what only an end-to-end run needs:

* ``E2E``: two projects in one isolated state dir; the GUI can be restarted with either
  project active (graceful AppKit quit, a SIGKILL-by-pid, or from a relocated bundle copy).
  The GUI is launched with ``DOZER_CEF_AUTOTEST_USER_INPUT_FILE`` so the script can deliver ONE
  SYNTHETIC user click (not hardware input; real keyboard/mouse takeover stays a manual item).
* small HTTP helpers for a stateful loopback site (cookies, JSON bodies).

Nothing here matches a process by name: only pids started by this run are signalled.
"""

import json
import os
import signal
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _v2_accept as a  # noqa: E402

h = a.h
check, skip = a.check, a.skip
DEFAULT_APP = Path("/private/tmp/dozer-h-target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app")
OBSERVE = {"kind": "observe", "all_frames": False, "include_shadow_dom": False}


# --------------------------------------------------------------------------- http helpers
def cookies_of(handler):
    out = {}
    for part in (handler.headers.get("Cookie") or "").split(";"):
        key, _, value = part.strip().partition("=")
        if key:
            out[key] = value
    return out


def reply(handler, status, ctype, body, headers=()):
    data = body.encode() if isinstance(body, str) else body
    handler.send_response(status)
    handler.send_header("Content-Type", ctype)
    handler.send_header("Content-Length", str(len(data)))
    handler.send_header("Cache-Control", "no-store")
    for key, value in headers:
        handler.send_header(key, value)
    handler.end_headers()
    handler.wfile.write(data)


def redirect(handler, location, headers=()):
    handler.send_response(302)
    handler.send_header("Location", location)
    handler.send_header("Content-Length", "0")
    handler.send_header("Cache-Control", "no-store")
    for key, value in headers:
        handler.send_header(key, value)
    handler.end_headers()


def page(title, body, status=200):
    return lambda handler: reply(handler, status, "text/html; charset=utf-8",
                                 f"<!doctype html><title>{title}</title><body>{body}</body>")


# --------------------------------------------------------------------------- the environment
class E2E(a.Env):
    """Isolated Dozer with projects 1 and 2 (both in the DB; one open in the GUI at a time)."""

    def __init__(self, app, root):
        super().__init__(app, root)
        self.project = 1
        self.gui_log = []
        self.relocated = None
        self.quit_tool = None

    # ---- setup ------------------------------------------------------------------------
    def start(self, project=1):
        self.run.prepare()
        now = int(time.time() * 1000)
        path = self.state / "p2"
        path.mkdir(exist_ok=True)
        (path / "README.md").write_text("# p2\n")
        with sqlite3.connect(self.state / "dozer.db") as db:
            db.execute("insert into projects(id,path,name,last_active_ms,created_ms) values(?,?,?,?,?)",
                       (2, str(path), "p2", now, now))
        self.quit_tool = h.build_quit_tool(self.root / "graceful-quit")
        return self.launch(project)

    def write_config(self, active):
        config = self.run.home / "Library/Application Support/ai.byteboy.dozer"
        config.mkdir(parents=True, exist_ok=True)
        panels = {pid: {"left_view": "Web", "right_view": "Agent", "left_collapsed": False,
                        "right_collapsed": False} for pid in ("1", "2")}
        (config / "panel_layouts.json").write_text(json.dumps(panels))
        # Only the active project is open: with two open, the legacy tab poller picks the wrong
        # project (a known T7 background-routing limit), which is not what these scripts test.
        (config / "open_projects.json").write_text(json.dumps({"project_ids": [active], "active_project_id": active}))

    def launch(self, project, app=None):
        """(Re)start the GUI with ``project`` active and open an MCP session bound to it."""
        self.project = project
        if app is not None:
            self.app = Path(app)
            self.run.app = Path(app)
        self.write_config(project)
        self.run.launch(extra_env={"DOZER_CEF_AUTOTEST_USER_INPUT_FILE": str(self.state / "user-input.trigger")})
        self.gui = self.run.gui
        self.mcp = self.open_project_mcp(project)
        self.own_pids()
        return self.mcp

    def open_project_mcp(self, project, timeout=90):
        deadline = time.time() + timeout
        last = None
        while time.time() < deadline:
            try:
                reply_ = self.run.uds({"type": "create_session", "name": "shell", "command": "/bin/zsh", "args": [],
                                       "cwd": str(self.state / f"p{project}"), "cols": 120, "rows": 40,
                                       "project_id": project})
                session = (reply_.get("session") or {}).get("id")
                if not session:
                    last = reply_
                    time.sleep(0.3)
                    continue
                mcp = h.Mcp(self.app, self.state, self.run.home, session)
                if h.Run.legacy_ready(mcp):
                    return mcp
                mcp.close()
                last = "tab list never became available"
            except Exception as error:  # daemon still starting
                last = error
            time.sleep(0.3)
        raise RuntimeError(f"project {project} MCP never became ready: {last}")

    # ---- addressing -------------------------------------------------------------------
    def tabs(self, project=None):
        result = a.run_v2(self.state, a.v2_request(project or self.project, {"kind": "tab_list"}), 20)
        return result.get("tabs") or [], result

    def v2(self, action, target=None, project=None, timeout_ms=10_000, request_id=None, timeout=40):
        return a.run_v2(self.state, a.v2_request(project or self.project, action, target, timeout_ms=timeout_ms,
                                                 request_id=request_id), timeout)

    def ids(self, target=None):
        t = target or self.active_target()
        return {"target_id": t["target_id"], "generation": t["generation"]}

    def first_tab_number(self):
        return int(self.tabs()[0][0]["tab_id"].split("-")[1])

    def goto(self, url, marker, tab=None, timeout=45):
        """Legacy navigate on the first (or given) tab, then wait for ``marker`` in observe."""
        n = self.first_tab_number() if tab is None else tab
        self.legacy({"kind": "navigate", "url": url}, n)
        return self.wait_marker(marker, timeout=timeout)

    def tab_state(self, project=None):
        tabs, _ = self.tabs(project)
        return tabs[0].get("state") if tabs else None

    def press_user_input(self, timeout=6.0):
        """One SYNTHETIC user click (NSEvent via the GUI's autotest hook); True once delivered."""
        trigger = self.state / "user-input.trigger"
        trigger.write_text("1")
        deadline = time.time() + timeout
        while time.time() < deadline:
            if not trigger.exists():
                return True
            time.sleep(0.02)
        trigger.unlink(missing_ok=True)
        return False

    # ---- lifecycle --------------------------------------------------------------------
    def quit_gui(self, timeout=30):
        """AppKit terminate (Cmd+Q path: flushes cookies). Falls back to a pid SIGKILL."""
        if self.mcp is not None:
            self.mcp.close()
            self.mcp = None
        pid = self.gui.pid
        subprocess.run([str(self.quit_tool), str(pid)], timeout=15, check=False,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            self.gui.wait(timeout=timeout)
            return True
        except subprocess.TimeoutExpired:
            self.kill_gui()
            return False

    def kill_gui(self):
        """SIGKILL the GUI tree this run started (pids only); the session daemon is left alone."""
        pids = self.own_pids()
        rows = h.ps_table()
        daemon = set()
        for r in rows:
            # Only the daemon of THIS run's bundle: the person's own Dozer (and anything started
            # from a terminal inside it) is a dozerd descendant too and must never be touched.
            if "Contents/MacOS/dozerd" in r["command"] and str(self.app) in r["command"]:
                daemon |= {d["pid"] for d in h.owned_by(r["pid"], rows, responsible=None)}
        for pid in sorted(pids - daemon, reverse=True):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        try:
            self.gui.wait(timeout=10)
        except Exception:
            pass

    def renderer_pids(self):
        """Renderer helper processes of the GUI this run started (pid-based)."""
        rows = h.ps_table()
        return [r["pid"] for r in h.owned_by(self.gui.pid, rows, responsible=None) if "--type=renderer" in r["command"]]

    def copy_bundle(self, dest):
        """ditto the bundle to ``dest`` (a different path, with a space and CJK)."""
        dest = Path(dest)
        if dest.exists():
            h.shutil.rmtree(dest, ignore_errors=True)
        dest.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["ditto", str(self.app), str(dest)], check=True)
        return dest

    def save_logs(self, dest):
        """Copy the isolated run's logs into the evidence dir (the state dir is deleted after)."""
        dest = Path(dest)
        dest.mkdir(parents=True, exist_ok=True)
        for log in sorted((self.state / "logs").glob("*")):
            try:
                h.shutil.copy(log, dest / log.name)
            except OSError:
                pass

    def gui_log_lines(self, needle):
        return [line for line in self.run.log_text().splitlines() if needle in line]


def png_dims(path):
    data = Path(path).read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    return int.from_bytes(data[16:20], "big"), int.from_bytes(data[20:24], "big")


def artifact_path(env, capture):
    rel = (capture or {}).get("artifact", "")
    matches = list(env.state.glob(f"**/{Path(rel).name}")) if rel else []
    return matches[0] if matches else None


def brief(result):
    return f"{result.get('status')}/{a.err_class(result)}: {a.err_message(result)[:120]}"


def element_ref(report, name):
    for item in (report.get("observation") or {}).get("elements") or []:
        if item.get("name") == name:
            return item.get("element")
    return None


def poll(predicate, seconds, step=0.2):
    deadline = time.time() + seconds
    value = None
    while time.time() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(step)
    return value
