#!/usr/bin/env python3
"""Takeover / awaiting-user acceptance for the native Browser Use v2 path (spec A06, A07).

Real Dozer bundle, isolated daemon + GUI + MCP, loopback fixtures, temporary HOME and
DOZER_STATE_DIR (``--use-mock-keychain``). The "person" is a SYNTHETIC NSEvent click
delivered through ``NSApplication.sendEvent`` when ``<state>/user-input.trigger`` appears
(``DOZER_CEF_AUTOTEST_USER_INPUT_FILE``). That proves the takeover state machine and the
cancellation paths; it is NOT hardware input. Real keyboard / mouse / trackpad takeover is
a manual checklist (docs/superpowers/reviews/2026-12-05-cef-g2-manual-matrix.md).

Checks: wait cancelled by input; queued click after input is refused; drag button released
under input; tab state transitions; certificate error -> awaiting_user (observe does not
unlock it, navigating away does); beforeunload stays handleable by the agent (recorded).

Requires the caller to hold /private/tmp/dozer-cef-gui.lock. Usage:
    python3 scripts/cef/run-takeover-acceptance.py [--app PATH] [--evidence DIR] [--drag-attempts N]
"""

import argparse
import importlib.util
import json
import os
import random
import ssl
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import _gui_harness as h  # noqa: E402
import _legacy_browser as legacy_browser  # noqa: E402

_spec = importlib.util.spec_from_file_location("broker_acceptance", HERE / "run-broker-acceptance.py")
broker = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(broker)

check, skip, git = broker.check, broker.skip, broker.git
run_v2, v2_request, err_class, css_target = broker.run_v2, broker.v2_request, broker.err_class, broker.css_target
OBSERVE = {"kind": "observe", "all_frames": False, "include_shadow_dom": False}

EVENTS = broker.Counter()
PAGES = {
    "/takeover.html": (
        "<!doctype html><title>takeover</title><body style='margin:0'>"
        "<ul id='list' style='margin:0;padding:0'>"
        "<li id='item-a' style='list-style:none;width:160px;height:40px;border:1px solid #888'>A</li>"
        "<li id='item-b' style='list-style:none;width:160px;height:40px;border:1px solid #888'>B</li>"
        "<li id='item-c' style='list-style:none;width:160px;height:40px;border:1px solid #888'>C</li></ul>"
        "<button id='hit' style='width:140px;height:40px'"
        " onclick=\"fetch('/ev/click?'+Date.now())\">Hit</button><p>marker-takeover</p>"
        "<script>"
        "const L=document.getElementById('list');"
        "L.addEventListener('pointerdown',()=>fetch('/ev/down?'+Date.now(),{keepalive:true}));"
        "document.addEventListener('pointerup',(e)=>{if(window.__drag)fetch('/ev/up?'+Date.now(),{keepalive:true});});"
        "L.addEventListener('pointerdown',()=>{window.__drag=true});"
        "document.addEventListener('pointerup',()=>{window.__drag=false});"
        "</script></body>"
    ),
    "/plain.html": "<!doctype html><title>plain</title><p>marker-plain</p>",
    "/unload.html": ("<!doctype html><title>unload</title><button id='b'>x</button><p>marker-unload</p><script>"
                     "addEventListener('beforeunload',e=>{e.preventDefault();e.returnValue='sure?'});</script>"),
}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):  # noqa: N802
        if self.path.startswith("/ev/"):
            EVENTS.add(self.path.split("?")[0])
            self.send_response(204)
            self.end_headers()
            return
        body = PAGES.get(self.path.split("?")[0], "<!doctype html><p>marker-root</p>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def tab_state(state):
    tabs, _ = broker_tabs(state)
    return tabs[0].get("state") if tabs else None


def broker_tabs(state):
    result = run_v2(state, v2_request(1, {"kind": "tab_list"}), 20)
    return result.get("tabs") or [], result


def press_user_input(state, timeout=6.0):
    """Ask the GUI for one synthetic user click; True once it was delivered (file consumed)."""
    trigger = state / "user-input.trigger"
    trigger.write_text("1")
    deadline = time.time() + timeout
    while time.time() < deadline:
        if not trigger.exists():
            return True
        time.sleep(0.02)
    trigger.unlink(missing_ok=True)
    return False


def observe_target(state, target):
    return run_v2(state, v2_request(1, OBSERVE, target, timeout_ms=20_000), 30)


def wait_state(state, wanted, timeout=6.0):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        last = tab_state(state)
        if last == wanted:
            return last
        time.sleep(0.15)
    return last


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", default=os.environ.get("DOZER_APP", str(broker.DEFAULT_APP)))
    ap.add_argument("--evidence", default="/private/tmp/dozer-takeover-evidence")
    ap.add_argument("--drag-attempts", type=int, default=30)
    args = ap.parse_args()
    app = Path(args.app)
    evidence = Path(args.evidence)
    evidence.mkdir(parents=True, exist_ok=True)

    status = git("status", "--porcelain")
    fresh, fresh_detail = broker.freshness(app)
    commit = git("rev-parse", "HEAD")
    print(f"commit {commit[:10]} dirty={bool(status)} binaries_newer_than_sources={fresh} {fresh_detail}")

    http = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=http.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{http.server_address[1]}"
    cert = Path("/private/tmp/dozer-takeover-cert")
    cert.mkdir(exist_ok=True)
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", str(cert / "k.pem"),
                    "-out", str(cert / "c.pem"), "-days", "1", "-subj", "/CN=127.0.0.1",
                    "-addext", "subjectAltName=IP:127.0.0.1"], check=True, capture_output=True)
    https = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert / "c.pem", cert / "k.pem")
    https.socket = ctx.wrap_socket(https.socket, server_side=True)
    threading.Thread(target=https.serve_forever, daemon=True).start()
    secure = f"https://127.0.0.1:{https.server_address[1]}"

    root = Path("/private/tmp/dozer-takeover-run")
    h.shutil.rmtree(root, ignore_errors=True)
    env = broker.Env(app, root, base)
    env.prepare()
    state = env.state
    try:
        env.run.launch(extra_env={"DOZER_CEF_AUTOTEST_USER_INPUT_FILE": str(state / "user-input.trigger")})
        env.gui = env.run.gui
        scenario(env, state, base, secure, args.drag_attempts)
    finally:
        env.dispose()
        http.shutdown()
        https.shutdown()
        h.shutil.rmtree(root, ignore_errors=True)

    passed = sum(1 for c in broker.checks if c["ok"])
    skipped = sum(1 for c in broker.checks if c.get("skipped"))
    total = len(broker.checks) - skipped
    results = {"git_commit": commit, "git_dirty": bool(status), "git_status": status,
               "binaries_newer_than_sources": fresh, "binary_age_vs_newest_source_s": fresh_detail,
               "app": str(app), "input_kind": "synthetic NSEvent (NOT hardware)", "passed": passed,
               "total": total, "skipped": skipped, "checks": broker.checks}
    (evidence / "results.json").write_text(json.dumps(results, indent=2, ensure_ascii=False))
    print(f"\n{passed}/{total} passed ({skipped} skipped); evidence {evidence / 'results.json'}")
    sys.exit(0 if passed == total else 1)


def scenario(env, state, base, secure, args_attempts=30):
    try:
        mcp = env.run.open_mcp(timeout=90)
    except Exception as error:
        check("setup_mcp_ready", False, error)
        return
    page = env.navigate(mcp, 0, f"{base}/takeover.html", "marker-takeover")
    check("setup_fixture_page_loaded", page is not None)
    if page is None:
        return
    target = env.first_target(1)
    check("initial_tab_state_is_idle", wait_state(state, "idle") == "idle")

    # ---- wait cancelled by user input --------------------------------------------------
    holder = {}

    def long_wait():
        t0 = time.time()
        holder["r"] = mcp.tool("browser_v2_wait", {"condition": "url_matches", "pattern": "zzz-never-matches",
                                                    "timeout_ms": 45000}, 90)
        holder["t"] = time.time() - t0

    th = threading.Thread(target=long_wait)
    th.start()
    time.sleep(2.0)
    delivered = press_user_input(state)
    t_input = time.time()
    th.join(timeout=30)
    waited = (holder.get("r") or {}).get("structured") or {}
    since_input = time.time() - t_input
    check("user_input_cancels_an_inflight_wait_as_user_interrupted",
          delivered and err_class(waited) == "user_interrupted" and since_input < 5,
          f"delivered={delivered} class={err_class(waited)} status={waited.get('status')} {since_input:.2f}s after input")
    check("tab_state_is_user_taking_over_after_input", wait_state(state, "user_taking_over") == "user_taking_over",
          f"state={tab_state(state)}")

    # ---- writes need a fresh observe -----------------------------------------------------
    clicks0 = EVENTS.get("/ev/click")
    refused = run_v2(state, v2_request(1, {"kind": "click", "target": css_target("#hit")}, target), 30)
    time.sleep(0.5)
    check("write_after_takeover_is_refused_without_side_effect",
          err_class(refused) == "user_interrupted" and EVENTS.get("/ev/click") == clicks0,
          f"class={err_class(refused)} page_clicks_delta={EVENTS.get('/ev/click') - clicks0}")
    seen = observe_target(state, target)
    check("observe_after_takeover_succeeds_and_returns_to_idle",
          seen.get("status") == "completed" and wait_state(state, "idle") == "idle",
          f"observe={seen.get('status')} state={tab_state(state)}")
    again = run_v2(state, v2_request(1, {"kind": "click", "target": css_target("#hit")}, target), 30)
    time.sleep(0.8)
    check("write_after_fresh_observe_runs_once",
          again.get("status") == "completed" and EVENTS.get("/ev/click") == clicks0 + 1,
          f"click={again.get('status')} page_clicks_delta={EVENTS.get('/ev/click') - clicks0}")

    # ---- queued write behind a wait: input cancels the wait, the write must be refused ---
    queued = {}
    blocker = threading.Thread(target=lambda: queued.__setitem__("wait", run_v2(
        state, v2_request(1, broker.wait_never(30_000), target, timeout_ms=40_000), 60)))
    blocker.start()
    time.sleep(1.5)
    writer = threading.Thread(target=lambda: queued.__setitem__("click", run_v2(
        state, v2_request(1, {"kind": "click", "target": css_target("#hit")}, target, timeout_ms=40_000), 60)))
    writer.start()
    time.sleep(0.8)
    clicks1 = EVENTS.get("/ev/click")
    press_user_input(state)
    blocker.join(timeout=30)
    writer.join(timeout=30)
    time.sleep(0.5)
    check("queued_click_behind_a_cancelled_wait_is_refused",
          err_class(queued.get("wait")) == "user_interrupted" and err_class(queued.get("click")) == "user_interrupted"
          and EVENTS.get("/ev/click") == clicks1,
          f"wait={err_class(queued.get('wait'))} click={err_class(queued.get('click'))} "
          f"page_clicks_delta={EVENTS.get('/ev/click') - clicks1}")
    observe_target(state, target)

    # ---- drag under input -----------------------------------------------------------------
    drag_under_input(state, target, mcp, attempts=args_attempts)
    observe_target(state, target)  # the last attempt may have left the page in takeover

    # ---- certificate error -> awaiting_user -------------------------------------------------
    env.navigate(mcp, 0, f"{secure}/", "Your connection is not private", timeout=25)
    cert_state = wait_state(state, "awaiting_user", 8)
    check("awaiting_user_on_certificate_error", cert_state == "awaiting_user", f"state={cert_state}")
    seen = observe_target(state, env.first_target(1))
    still = tab_state(state)
    blocked = run_v2(state, v2_request(1, {"kind": "click", "target": css_target("#hit")}, env.first_target(1)), 30)
    check("observing_the_certificate_page_does_not_unlock_writes",
          still == "awaiting_user" and err_class(blocked) == "user_interrupted",
          f"observe={seen.get('status')} state={still} write={err_class(blocked)}")
    legacy_browser.browser_use(mcp, {"tab_id": 0, "action": {"kind": "navigate", "url": f"{base}/plain.html"}}, 60)
    cleared = wait_state(state, "idle", 10)
    check("awaiting_user_clears_when_the_page_navigates_away", cleared == "idle", f"state={cleared}")

    # ---- beforeunload: agent-handleable, NOT awaiting_user (recorded) ----------------------
    env.navigate(mcp, 0, f"{base}/unload.html", "marker-unload")
    mcp.tool("browser_v2_click", {"css": "#b"}, 20)
    legacy_browser.browser_use(mcp, {"tab_id": 0, "action": {"kind": "navigate", "url": f"{base}/plain.html"}}, 30)
    time.sleep(2.5)
    dialogs = (mcp.tool("browser_v2_dialogs", {}, 20).get("structured") or {}).get("dialogs") or []
    unload = next((d for d in dialogs if d.get("kind") == "before_unload"), None)
    state_now = tab_state(state)
    handled = None
    if unload:
        handled = mcp.tool("browser_v2_dialog", {"dialog_id": unload["dialog_id"], "accept": True}, 20).get("structured") or {}
    check("beforeunload_is_listed_and_agent_handleable_not_awaiting_user",
          unload is not None and state_now != "awaiting_user" and (handled or {}).get("status") == "completed",
          f"dialog={'before_unload' if unload else None} tab_state={state_now} handled={(handled or {}).get('status')}")


def drag_under_input(state, target, mcp, attempts):
    """Press synthetic input at a random moment of a drag, many times. A drag is ~150 ms long, so
    only some attempts land mid-flight; every attempt must leave the page with its button up."""
    interrupted = completed = other = 0
    unbalanced = []
    for i in range(attempts):
        observe_target(state, target)
        down0, up0 = EVENTS.get("/ev/down"), EVENTS.get("/ev/up")
        out = {}

        def do_drag():
            out["r"] = mcp.tool("browser_v2_drag", {"from_css": "#item-a", "to_css": "#item-c"}, 60).get("structured") or {}

        th = threading.Thread(target=do_drag)
        th.start()
        time.sleep(random.uniform(0.0, 0.35))
        press_user_input(state, timeout=2.0)
        th.join(timeout=30)
        time.sleep(0.4)
        cls = err_class(out.get("r"))
        if cls == "user_interrupted":
            interrupted += 1
        elif (out.get("r") or {}).get("status") == "completed":
            completed += 1
        else:
            other += 1
        if EVENTS.get("/ev/down") - down0 != EVENTS.get("/ev/up") - up0:
            unbalanced.append(i)
    check("drag_under_input_never_leaves_the_button_down",
          not unbalanced and other == 0,
          f"attempts={attempts} interrupted_mid_drag={interrupted} completed={completed} other={other} "
          f"unbalanced_attempts={unbalanced}")
    if interrupted == 0:
        skip("drag_interrupted_mid_flight_observed",
             f"NOT OBSERVED: none of {attempts} randomly timed inputs landed mid-drag; release-on-cancel is only "
             "covered by drag.rs unit tests (abort_releases_at_the_last_pointer_position)")
    else:
        check("drag_interrupted_mid_flight_observed", True, f"{interrupted}/{attempts} landed mid-drag and released")


if __name__ == "__main__":
    main()
