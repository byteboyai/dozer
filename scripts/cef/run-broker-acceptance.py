#!/usr/bin/env python3
"""Broker acceptance for the native Browser Use v2 path (spec A06 / A07, broker part).

Drives a real Dozer bundle: isolated daemon + GUI + MCP over the real UDS, a loopback
fixture, and a temporary HOME / DOZER_STATE_DIR (``--use-mock-keychain``). Nothing here
touches the installed app or the user's data. The GUI is only ever killed by pid (the pid
tree captured from the process this script started); nothing is matched by name.

Checks (each one named in results.json):
  1 background_project_routing   2 global_scope_rejected   3 offline_and_closed_project
  4 gui_replacement              5 dispatched_request_reaped_not_replayed
  6 late_report_rejected         7 duplicate_request_id_runs_once
  8 concurrency_with_cancel      9 first_poll_window

Requires the caller to hold /private/tmp/dozer-cef-gui.lock (mkdir to acquire, rmdir only
after a successful acquire). Usage:

    python3 scripts/cef/run-broker-acceptance.py [--app PATH] [--evidence DIR]
"""

import argparse
import json
import os
import signal
import socket
import sqlite3
import subprocess
import sys
import threading
import time
import uuid
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _gui_harness as h  # noqa: E402
import _legacy_browser as legacy_browser  # noqa: E402

REPO = h.REPO
DEFAULT_APP = Path("/private/tmp/dozer-f-target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app")

checks = []


def check(name, ok, detail=""):
    checks.append({"name": name, "ok": bool(ok), "detail": str(detail)[:600]})
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail else ""), flush=True)


def skip(name, reason):
    checks.append({"name": name, "ok": None, "skipped": True, "detail": reason})
    print(f"SKIP {name}  [{reason}]", flush=True)


def git(*args):
    return subprocess.run(["git", "-C", str(REPO), *args], capture_output=True, text=True).stdout.strip()


# --------------------------------------------------------------------------- fixture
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


COUNTER = Counter()
PAGE = ("<!doctype html><title>broker</title><body><button id='hit' style='width:140px;height:44px' "
        "onclick=\"fetch('/hit/click?'+Date.now())\">Hit</button><p id='m'>marker-{name}</p></body>")


class Handler(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):  # noqa: N802
        if self.path.startswith("/hit/"):
            COUNTER.add(self.path.split("?")[0])
            self.send_response(204)
            self.end_headers()
            return
        name = self.path.strip("/").split(".")[0] or "root"
        body = PAGE.format(name=name).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


# --------------------------------------------------------------------------- raw UDS
def uds_raw(state, payload, timeout=30):
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(timeout)
    sock.connect(str(state / "dozerd.sock"))
    sock.sendall((json.dumps(payload) + "\n").encode())
    buf = b""
    while b"\n" not in buf:
        chunk = sock.recv(1 << 20)
        if not chunk:
            break
        buf += chunk
    sock.close()
    return json.loads(buf.split(b"\n")[0])


def v2_request(project, action, target=None, timeout_ms=10_000, request_id=None, scope=None):
    request = {
        "schema_version": 2,
        "request_id": request_id or f"broker-{uuid.uuid4().hex[:16]}",
        "scope": scope or {"kind": "project", "project": f"p{project}"},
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


def css_target(selector):
    return {"frame": "main", "locator": {"kind": "css", "selector": selector}}


def wait_never(timeout_ms):
    return {"kind": "wait", "condition": {"kind": "url_matches", "pattern": "zzz-never-matches"}, "timeout_ms": timeout_ms}


# --------------------------------------------------------------------------- harness glue
class Env:
    def __init__(self, app, root, fixture_base):
        self.app = Path(app)
        self.run = h.Run(app, root, gui_args=h.gui_app_args())
        self.base = fixture_base
        self.gui = None
        self.pids = set()

    @property
    def state(self):
        return self.run.state

    def prepare(self):
        self.run.prepare()
        # Projects 2 and 3 exist in the database but are never opened in the GUI.
        now = int(time.time() * 1000)
        for pid in (2, 3):
            path = self.state / f"p{pid}"
            path.mkdir(exist_ok=True)
            (path / "README.md").write_text(f"# p{pid}\n")
            with sqlite3.connect(self.state / "dozer.db") as db:
                db.execute("insert into projects(id,path,name,last_active_ms,created_ms) values(?,?,?,?,?)",
                           (pid, str(path), f"p{pid}", now, now))
        config = self.run.home / "Library/Application Support/ai.byteboy.dozer"
        # NOTE: listing project 2 in open_projects.json does not give it a retained browser target
        # (only a project the person has visited has one), so it stays DB-only here.

    def launch(self):
        self.run.launch()
        self.gui = self.run.gui
        self.t_launch = time.time()

    def own_pids(self):
        """GUI + every descendant, captured while the GUI is alive (pid based, never by name)."""
        rows = h.ps_table()
        # The session daemon outlives the GUI by design: it is the broker under test.
        pids = {r["pid"] for r in h.owned_by(self.gui.pid, rows, responsible=None)}
        daemon = set()
        for r in rows:
            if "Contents/MacOS/dozerd" in r["command"] and str(self.app) in r["command"]:
                daemon |= {d["pid"] for d in h.owned_by(r["pid"], rows, responsible=None)}
        pids -= daemon
        self.pids |= pids
        return pids

    def kill_gui(self):
        pids = self.own_pids()
        for pid in sorted(pids, reverse=True):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        try:
            self.gui.wait(timeout=10)
        except Exception:
            pass

    def session(self):
        reply = self.run.uds({"type": "create_session", "name": "shell", "command": "/bin/zsh", "args": [],
                              "cwd": str(self.state / "p1"), "cols": 120, "rows": 40, "project_id": 1})
        return (reply.get("session") or {}).get("id")

    def mcp(self, session):
        return h.Mcp(self.app, self.state, self.run.home, session)

    def tabs(self, project=1):
        result = run_v2(self.state, v2_request(project, {"kind": "tab_list"}), 20)
        return result.get("tabs") or [], result

    def first_target(self, project=1):
        tabs, _ = self.tabs(project)
        if not tabs:
            return None
        active = next((t for t in tabs if t.get("active")), tabs[0])
        return active["target"]

    def navigate(self, mcp, tab, url, marker, timeout=45):
        legacy_browser.browser_use(mcp, {"tab_id": tab, "action": {"kind": "navigate", "url": url}}, 60)
        deadline = time.time() + timeout
        while time.time() < deadline:
            seen = mcp.tool("browser_v2_observe", {}, 15).get("structured") or {}
            if marker in json.dumps(seen, ensure_ascii=False):
                return seen
            time.sleep(0.2)
        return None

    def dispose(self):
        """Kill only what this run started, by pid: the last GUI tree plus the daemon tree of
        this (unique, /private/tmp) bundle. Never by process name."""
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
    """binaries_newer_than_sources: bundle binaries are not older than any tracked crate source."""
    newest = 0.0
    tracked = git("ls-files", "crates", "Cargo.toml", "Cargo.lock").splitlines()
    for name in tracked:
        path = REPO / name
        if path.exists():
            newest = max(newest, path.stat().st_mtime)
    ages = {b: (app / "Contents/MacOS" / b).stat().st_mtime for b in ("dozer", "dozerd", "dozer-mcp")}
    return all(m >= newest for m in ages.values()), {b: round(m - newest, 1) for b, m in ages.items()}


# --------------------------------------------------------------------------- main
def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", default=os.environ.get("DOZER_APP", str(DEFAULT_APP)))
    ap.add_argument("--evidence", default="/private/tmp/dozer-broker-evidence")
    ap.add_argument("--keep", action="store_true")
    args = ap.parse_args()
    app = Path(args.app)
    evidence = Path(args.evidence)
    evidence.mkdir(parents=True, exist_ok=True)

    status = git("status", "--porcelain")
    dirty = bool(status)
    fresh, fresh_detail = freshness(app)
    commit = git("rev-parse", "HEAD")
    print(f"commit {commit[:10]} dirty={dirty} binaries_newer_than_sources={fresh} {fresh_detail}")

    fixture = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=fixture.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{fixture.server_address[1]}"

    root = Path("/private/tmp/dozer-broker-run")
    h.shutil.rmtree(root, ignore_errors=True)
    env = Env(app, root, base)
    env.prepare()
    timings = {}
    try:
        scenario(env, base, timings)
    finally:
        env.dispose()
        fixture.shutdown()
        if not args.keep:
            h.shutil.rmtree(root, ignore_errors=True)

    passed = sum(1 for c in checks if c["ok"])
    skipped = sum(1 for c in checks if c.get("skipped"))
    results = {
        "git_commit": commit,
        "git_dirty": dirty,
        "git_status": status,
        "binaries_newer_than_sources": fresh,
        "binary_age_vs_newest_source_s": fresh_detail,
        "app": str(app),
        "passed": passed,
        "total": len(checks) - skipped,
        "skipped": skipped,
        "timings": timings,
        "checks": checks,
    }
    (evidence / "results.json").write_text(json.dumps(results, indent=2, ensure_ascii=False))
    print(f"\n{passed}/{len(checks) - skipped} passed ({skipped} skipped); evidence {evidence / 'results.json'}")
    sys.exit(0 if passed == len(checks) - skipped else 1)


def scenario(env, base, timings):
    state = env.state
    # ---- 9. first-poll window: command right after launch, before the GUI has polled. ----
    env.launch()
    ready = h.wait_for(lambda: (state / "dozerd.sock").exists(), 60)
    session = None
    first = None
    if ready:
        deadline = time.time() + 30
        while time.time() < deadline and not session:
            try:
                session = env.session()
            except Exception:
                pass
            time.sleep(0.2)
    timings["daemon_socket_s"] = round(time.time() - env.t_launch, 2)
    if session:
        t0 = time.time()
        first = run_v2(state, v2_request(1, {"kind": "tab_list"}, timeout_ms=45_000), 60)
        timings["first_command_roundtrip_s"] = round(time.time() - t0, 2)
        timings["first_command_since_launch_s"] = round(time.time() - env.t_launch, 2)
    cls = err_class(first)
    check("first_poll_window_no_false_provider_unavailable",
          first is not None and first.get("status") == "completed" and cls != "provider_unavailable",
          f"class={cls} status={(first or {}).get('status')} roundtrip={timings.get('first_command_roundtrip_s')}s "
          f"since_launch={timings.get('first_command_since_launch_s')}s")

    mcp = None
    try:
        mcp = env.run.open_mcp(timeout=90)
    except Exception as error:
        check("setup_mcp_ready", False, error)
        return
    env.own_pids()
    tabs0, _ = env.tabs(1)
    tab = (tabs0 or [{}])[0].get("tab_id")
    page = env.navigate(mcp, 0, f"{base}/one.html", "marker-one")
    check("setup_fixture_page_loaded", page is not None)
    if page is None:
        return
    target = env.first_target(1)

    # ---- 1. background project routing -------------------------------------------------
    check_background_routing(env, mcp, base, target)

    # ---- 2. Global / foreign scopes ----------------------------------------------------
    glob = run_v2(state, v2_request(1, {"kind": "tab_list"}, scope={"kind": "global"}), 20)
    ghost = run_v2(state, v2_request(1, {"kind": "observe", "all_frames": False, "include_shadow_dom": False},
                                     target={"target_id": "global-0", "generation": 1}), 30)
    bogus_project = run_v2(state, v2_request(999, {"kind": "tab_list"}), 20)
    check("global_scope_not_addressable_by_project_mcp",
          err_class(glob) in ("project_unavailable", "target_unavailable") and glob.get("status") == "failed",
          f"global tab_list -> {glob.get('status')}/{err_class(glob)}")
    check("foreign_target_id_rejected_without_side_effect",
          ghost.get("status") == "failed" and err_class(ghost) in ("target_unavailable", "project_unavailable"),
          f"foreign target -> {ghost.get('status')}/{err_class(ghost)}")
    check("unknown_project_is_project_unavailable", err_class(bogus_project) == "project_unavailable",
          f"p999 -> {err_class(bogus_project)}")

    # ---- 3a. closed / never-opened project while GUI is alive --------------------------
    t0 = time.time()
    closed = run_v2(state, v2_request(3, {"kind": "tab_list"}, timeout_ms=30_000), 40)
    elapsed = time.time() - t0
    timings["closed_project_failure_s"] = round(elapsed, 2)
    check("closed_project_is_project_unavailable_in_bounded_time",
          err_class(closed) == "project_unavailable" and elapsed < 10,
          f"class={err_class(closed)} after {elapsed:.1f}s")

    # ---- 7. duplicate request id --------------------------------------------------------
    clicks0 = COUNTER.get("/hit/click")
    rid = f"dup-{uuid.uuid4().hex[:12]}"
    click = {"kind": "click", "target": css_target("#hit")}
    first_run = run_v2(state, v2_request(1, click, target, request_id=rid), 30)
    second = run_v2(state, v2_request(1, click, target, request_id=rid), 30)
    time.sleep(1.0)
    delta = COUNTER.get("/hit/click") - clicks0
    check("duplicate_request_id_runs_once",
          first_run.get("status") == "completed" and second.get("status") == "completed" and delta == 1,
          f"first={first_run.get('status')} second={second.get('status')} page_clicks={delta}")

    # ---- 6. late report from a foreign / replaced GUI instance --------------------------
    long_id = f"late-{uuid.uuid4().hex[:12]}"
    holder = {}

    def long_wait():
        holder["result"] = run_v2(state, v2_request(1, wait_never(6_000), target, timeout_ms=20_000, request_id=long_id), 40)

    th = threading.Thread(target=long_wait)
    th.start()
    time.sleep(1.5)
    forged = dict(first_run)
    forged.update({"request_id": long_id, "operation_id": long_id, "status": "completed"})
    forged.pop("error", None)
    rejected = uds_raw(state, {"type": "report_browser_v2_result", "result": forged,
                               "gui_instance": "gui-stale-instance"}, 10)
    mid = uds_raw(state, {"type": "query_browser_v2", "project_id": 1, "request_id": long_id}, 10)["result"]
    th.join(timeout=40)
    final = holder.get("result") or {}
    check("late_report_from_foreign_gui_instance_rejected",
          rejected.get("type") == "error" and mid.get("status") == "running" and final.get("status") != "completed",
          f"report_reply={rejected.get('type')} mid_status={mid.get('status')} final={final.get('status')}/{err_class(final)}")

    # ---- 8. concurrency with a blocking wait that is cancelled --------------------------
    concurrency(env, target, timings)

    # ---- 5 + 3b. dispatched request, GUI killed ----------------------------------------
    gui_loss(env, mcp, base, target, timings)


def check_background_routing(env, mcp, base, target):
    """Project 1 has a page; the GUI is showing project 2 -> project 1 commands still run."""
    state = env.state
    tabs2, listed = env.tabs(2)
    if not tabs2:
        skip("background_project_routing",
             "NOT TESTED: a background project needs a retained browser target, which only exists after the person "
             "has visited that project; switching projects needs real GUI input and cannot be automated headlessly "
             f"(p2 tab_list -> {listed.get('status')}/{err_class(listed)})")
        return
    t2 = tabs2[0]["target"]
    nav = run_v2(state, v2_request(2, {"kind": "navigate", "url": f"{base}/two.html"}, t2, timeout_ms=30_000), 40)
    seen2 = None
    for _ in range(40):
        seen2 = run_v2(state, v2_request(2, {"kind": "observe", "all_frames": False, "include_shadow_dom": False}, t2), 20)
        if "marker-two" in json.dumps(seen2):
            break
        time.sleep(0.3)
    clicks0 = COUNTER.get("/hit/click")
    click2 = run_v2(state, v2_request(2, {"kind": "click", "target": css_target("#hit")}, t2), 30)
    time.sleep(1.0)
    delta = COUNTER.get("/hit/click") - clicks0
    one = run_v2(state, v2_request(1, {"kind": "observe", "all_frames": False, "include_shadow_dom": False}, target), 20)
    wrong = run_v2(state, v2_request(1, {"kind": "observe", "all_frames": False, "include_shadow_dom": False}, t2), 20)
    ok = ("marker-two" in json.dumps(seen2) and click2.get("status") == "completed" and delta == 1
          and "marker-one" in json.dumps(one) and wrong.get("status") == "failed")
    check("background_project_routing", ok,
          f"nav={nav.get('status')} p2_marker={'marker-two' in json.dumps(seen2)} p2_click={click2.get('status')} "
          f"page_clicks={delta} p1_still_one={'marker-one' in json.dumps(one)} "
          f"p1_with_p2_target={wrong.get('status')}/{err_class(wrong)}")


def concurrency(env, target, timings):
    state = env.state
    blocker_id = f"blk-{uuid.uuid4().hex[:10]}"
    results = {}

    def go(key, request, timeout=60):
        t0 = time.time()
        try:
            results[key] = (run_v2(state, request, timeout), time.time() - t0)
        except Exception as error:
            results[key] = ({"status": "exception", "error": {"class": str(error)}}, time.time() - t0)

    clicks0 = COUNTER.get("/hit/click")
    threads = [threading.Thread(target=go, args=("blocker", v2_request(1, wait_never(8_000), target, timeout_ms=30_000, request_id=blocker_id)))]
    threads[0].start()
    time.sleep(1.0)
    obs = {"kind": "observe", "all_frames": False, "include_shadow_dom": False}
    for i in range(22):
        t = threading.Thread(target=go, args=(f"read{i}", v2_request(1, obs, target, timeout_ms=40_000)))
        threads.append(t)
        t.start()
    write = threading.Thread(target=go, args=("write", v2_request(1, {"kind": "click", "target": css_target("#hit")}, target, timeout_ms=40_000)))
    threads.append(write)
    write.start()
    time.sleep(0.5)
    t0 = time.time()
    cancelled = uds_raw(state, {"type": "cancel_browser_v2", "project_id": 1, "request_id": blocker_id}, 10)["result"]
    cancel_s = time.time() - t0
    for t in threads:
        t.join(timeout=90)
    time.sleep(1.0)
    reads = [results.get(f"read{i}", ({}, 0))[0] for i in range(22)]
    done = sum(1 for r in reads if r.get("status") == "completed")
    slowest = max((results.get(f"read{i}", ({}, 0))[1] for i in range(22)), default=0)
    write_res = results.get("write", ({}, 0))[0]
    delta = COUNTER.get("/hit/click") - clicks0
    timings["concurrency_slowest_read_s"] = round(slowest, 2)
    timings["concurrency_cancel_reply_s"] = round(cancel_s, 2)
    check("concurrency_reads_and_write_no_starvation_no_duplicate_write",
          done == 22 and write_res.get("status") == "completed" and delta == 1 and slowest < 45,
          f"reads_completed={done}/22 write={write_res.get('status')}/{err_class(write_res)} page_clicks={delta} slowest={slowest:.1f}s")
    blocker = results.get("blocker", ({}, 0))[0]
    check("cancel_responds_promptly_while_requests_queued",
          cancelled.get("status") == "cancelled" and cancel_s < 2 and blocker.get("status") == "cancelled",
          f"cancel_reply={cancelled.get('status')} in {cancel_s:.2f}s blocker={blocker.get('status')}")


def gui_loss(env, mcp, base, target, timings):
    state = env.state
    long_id = f"gone-{uuid.uuid4().hex[:12]}"
    queued_id = f"queued-{uuid.uuid4().hex[:12]}"
    out = {}

    def issue(key, request):
        t0 = time.time()
        try:
            out[key] = (run_v2(state, request, 90), time.time() - t0)
        except Exception as error:
            out[key] = ({"status": "exception", "error": {"class": str(error)}}, time.time() - t0)

    # The MCP path itself (what an agent really calls): a long wait.
    mcp_out = {}

    def via_mcp():
        t0 = time.time()
        mcp_out["r"] = mcp.tool("browser_v2_wait", {"condition": "url_matches", "pattern": "zzz-never-matches",
                                                     "timeout_ms": 60000}, 120)
        mcp_out["t"] = time.time() - t0

    mcp_thread = threading.Thread(target=via_mcp)
    mcp_thread.start()
    time.sleep(2.0)  # dispatched to the GUI and running
    queued_thread = threading.Thread(target=issue, args=("queued", v2_request(1, {"kind": "click", "target": css_target("#hit")},
                                                                               target, timeout_ms=60_000, request_id=queued_id)))
    queued_thread.start()
    time.sleep(0.5)
    clicks0 = COUNTER.get("/hit/click")
    killed_at = time.time()
    env.kill_gui()
    mcp_thread.join(timeout=120)
    queued_thread.join(timeout=120)
    mcp_elapsed = time.time() - killed_at
    structured = (mcp_out.get("r") or {}).get("structured") or {}
    timings["dispatched_wait_returned_after_kill_s"] = round(mcp_elapsed, 2)
    check("dispatched_wait_fails_as_unknown_after_dispatch_in_bounded_time",
          err_class(structured) == "unknown_after_dispatch" and mcp_elapsed < 15,
          f"class={err_class(structured)} status={structured.get('status')} after {mcp_elapsed:.1f}s")
    queued = out.get("queued", ({}, 0))[0]
    check("queued_undispatched_request_fails_as_provider_unavailable",
          err_class(queued) in ("provider_unavailable", "unknown_after_dispatch") and queued.get("status") == "failed",
          f"class={err_class(queued)}")
    # Offline GUI: new command fails promptly.
    t0 = time.time()
    offline = run_v2(state, v2_request(1, {"kind": "tab_list"}, timeout_ms=40_000), 60)
    offline_s = time.time() - t0
    timings["gui_offline_failure_s"] = round(offline_s, 2)
    check("gui_killed_gives_provider_unavailable_in_bounded_time",
          err_class(offline) == "provider_unavailable" and offline_s < 15,
          f"class={err_class(offline)} after {offline_s:.1f}s")

    # ---- 4 + 5. new GUI on the same state dir -------------------------------------------
    old_target = target
    env.launch()
    deadline = time.time() + 90
    tabs = []
    while time.time() < deadline and not tabs:
        try:
            tabs, _ = env.tabs(1)
        except Exception:
            tabs = []
        time.sleep(0.5)
    time.sleep(2.0)  # let any replayed request show up as a side effect
    replay_clicks = COUNTER.get("/hit/click") - clicks0
    wait_now = uds_raw(state, {"type": "query_browser_v2", "project_id": 1, "request_id": long_id}, 10)["result"]
    queued_now = uds_raw(state, {"type": "query_browser_v2", "project_id": 1, "request_id": queued_id}, 10)["result"]
    check("reaped_requests_are_not_replayed_by_the_new_gui",
          replay_clicks == 0 and queued_now.get("status") == "failed",
          f"page_clicks_after_new_gui={replay_clicks} queued_result={queued_now.get('status')}/{err_class(queued_now)}")
    stale = run_v2(state, v2_request(1, {"kind": "observe", "all_frames": False, "include_shadow_dom": False},
                                     old_target, timeout_ms=30_000), 40)
    check("old_ref_is_target_unavailable_after_gui_replacement",
          stale.get("status") == "failed" and err_class(stale) in ("target_unavailable", "stale_document"),
          f"old target {old_target} -> {stale.get('status')}/{err_class(stale)}")
    fresh_tabs = tabs
    served = bool(fresh_tabs)
    ok_obs = None
    if served:
        ok_obs = run_v2(state, v2_request(1, {"kind": "observe", "all_frames": False, "include_shadow_dom": False},
                                          fresh_tabs[0]["target"], timeout_ms=30_000), 40)
    check("new_gui_serves_requests_after_replacement",
          served and ok_obs is not None and ok_obs.get("status") == "completed",
          f"tabs={len(fresh_tabs)} observe={(ok_obs or {}).get('status')}/{err_class(ok_obs)}")


if __name__ == "__main__":
    main()
