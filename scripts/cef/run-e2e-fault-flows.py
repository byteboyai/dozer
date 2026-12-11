#!/usr/bin/env python3
"""T8 end-to-end fault flows on a real CEF GUI (spec B04-B06, B11, B12, A05/A06 evidence input).

Isolated state (temp HOME + DOZER_STATE_DIR, ``--use-mock-keychain``), loopback site whose
every side effect is a counted request. Each fault verifies the FINAL STATE and the SIDE-EFFECT
COUNT, not just an error message:

  1 stale: ref after the DOM node was replaced; old ref after navigating away and back;
           a page that replaces the button every 20 ms (click lands once or fails, never twice)
  2 user input mid-operation (SYNTHETIC NSEvent via the GUI autotest hook, NOT hardware)
  3 navigation timeout (server never answers)
  4 renderer crash: the helper process of the isolated GUI is SIGKILLed by pid while a click
    (busy page) / a wait is in flight
  5 MCP client disconnected mid-operation (the dozer-mcp pid is killed)
  6 GUI killed by pid mid-operation, then relaunched (nothing is replayed)
  7 project closed (only the other project open) and the same tab number in two projects

Nothing is matched by process name; only pids this run started are signalled.
Usage: python3 scripts/cef/run-e2e-fault-flows.py [--app PATH] [--evidence DIR]
"""

import argparse
import json
import os
import signal
import sys
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _e2e as e  # noqa: E402
import _legacy_browser as legacy_browser  # noqa: E402

a = e.a
check, skip, brief = e.check, e.skip, e.brief
css_target = lambda sel: {"frame": "main", "locator": {"kind": "css", "selector": sel}}  # noqa: E731
STALE = ("stale_element", "stale_document")


def hit(handler):
    e.reply(handler, 200, "text/plain", "ok")


def hang(handler):
    time.sleep(25)
    e.reply(handler, 200, "text/html", "<!doctype html><p>marker-hang-late</p>")


def routes():
    pay = ("<h1>marker-pay</h1><div id=wrap><button id=pay>Pay</button></div><button id=swap>Swap</button>"
           "<script>"
           "function bind(b){b.addEventListener('click',()=>fetch('/hit/pay'))}"
           "bind(document.getElementById('pay'));"
           "document.getElementById('swap').addEventListener('click',()=>{const n=document.createElement('button');"
           "n.id='pay';n.textContent='Pay';bind(n);document.getElementById('wrap').replaceChildren(n)});"
           "</script>")
    churn = ("<h1>marker-churn</h1><div id=wrap><button id=pay>Pay</button></div><script>"
             "function bind(b){b.addEventListener('click',()=>fetch('/hit/churn'))}"
             "function mk(){const n=document.createElement('button');n.id='pay';n.textContent='Pay';bind(n);"
             "document.getElementById('wrap').replaceChildren(n)}mk();setInterval(mk,20);</script>")
    busy = ("<h1>marker-busy</h1><button id=slow>Slow pay</button><input id=name aria-label=Name><script>"
            "document.getElementById('slow').addEventListener('click',()=>{fetch('/hit/slowpay');"
            "const t=Date.now();while(Date.now()-t<6000){}fetch('/hit/after')});</script>")
    typing = ("<h1>marker-typing</h1><input id=name aria-label=Name><button id=go>Go</button><script>"
              "document.getElementById('go').addEventListener('click',()=>fetch('/hit/go'));</script>")
    return {
        "/pay.html": e.page("pay", pay), "/churn.html": e.page("churn", churn), "/busy.html": e.page("busy", busy),
        "/typing.html": e.page("typing", typing), "/ok.html": e.page("ok", "<h1>marker-ok</h1><p>fine</p>"),
        "/hang.html": hang, "/hit/pay": hit, "/hit/churn": hit, "/hit/slowpay": hit, "/hit/after": hit, "/hit/go": hit,
    }


def ref(report, name):
    return e.element_ref(report, name)


def recover(env, base, why):
    """Bring the first tab back to a known good page; True once observe shows it."""
    env.legacy({"kind": "navigate", "url": f"{base}/ok.html"}, env.first_tab_number())
    return env.wait_marker("marker-ok", timeout=40) is not None


def section_stale(env, base, counter):
    check("stale_pay_page_loaded", env.goto(f"{base}/pay.html", "marker-pay") is not None)
    obs = env.structured("browser_v2_observe", {}, 30)
    pay_ref, swap_ref = ref(obs, "Pay"), ref(obs, "Swap")
    check("stale_observe_has_refs", bool(pay_ref and swap_ref))
    swap = env.structured("browser_v2_click", {"element": swap_ref})
    check("stale_page_replaced_the_pay_node", swap.get("status") == "completed", brief(swap))
    time.sleep(0.5)
    hits0 = counter.get("/hit/pay")
    old = env.structured("browser_v2_click", {"element": pay_ref})
    time.sleep(0.8)
    check("B04_click_on_a_ref_of_a_replaced_node_is_stale_and_has_no_effect",
          old.get("status") == "failed" and a.err_class(old) in STALE and counter.get("/hit/pay") == hits0,
          f"{brief(old)} page_hits_delta={counter.get('/hit/pay') - hits0}")
    fresh = env.structured("browser_v2_observe", {}, 30)
    again = env.structured("browser_v2_click", {"element": ref(fresh, "Pay")})
    time.sleep(0.8)
    check("B04_relocated_click_after_stale_lands_exactly_once",
          again.get("status") == "completed" and counter.get("/hit/pay") == hits0 + 1,
          f"{brief(again)} page_hits_delta={counter.get('/hit/pay') - hits0}")

    # old ref replayed after navigating away and back
    keep = ref(env.structured("browser_v2_observe", {}, 30), "Pay")
    recover(env, base, "stale")
    env.goto(f"{base}/pay.html", "marker-pay")
    hits1 = counter.get("/hit/pay")
    replay = env.structured("browser_v2_click", {"element": keep})
    time.sleep(0.8)
    check("A05_old_ref_replayed_after_navigation_is_stale_and_count_unchanged",
          replay.get("status") == "failed" and a.err_class(replay) in STALE and counter.get("/hit/pay") == hits1,
          f"{brief(replay)} page_hits_delta={counter.get('/hit/pay') - hits1}")

    # the page replaces the button every 20 ms: a click lands at most once per attempt
    check("churn_page_loaded", env.goto(f"{base}/churn.html", "marker-churn") is not None)
    completed = failed = 0
    classes = set()
    hits_before = counter.get("/hit/churn")
    for _ in range(8):
        r = env.structured("browser_v2_click", {"role": "button", "name": "Pay"}, 30)
        if r.get("status") == "completed":
            completed += 1
        else:
            failed += 1
            classes.add(a.err_class(r))
        time.sleep(0.15)
    time.sleep(0.8)
    landed = counter.get("/hit/churn") - hits_before
    check("B04_clicks_on_a_churning_dom_never_land_more_than_once_each",
          landed <= completed and completed + failed == 8 and classes <= {"stale_element", "stale_document", "not_interactable", "ambiguous_target", "target_unavailable"},
          f"completed={completed} failed={failed} classes={sorted(map(str, classes))} landed={landed}")
    check("B04_churn_page_stays_usable", env.structured("browser_v2_observe", {}, 30).get("status") == "completed")


def section_user_input(env, base, counter):
    check("user_typing_page_loaded", env.goto(f"{base}/typing.html", "marker-typing") is not None)
    hits0 = counter.get("/hit/go")
    holder = {}
    th = threading.Thread(target=lambda: holder.__setitem__("wait", env.structured(
        "browser_v2_wait", {"condition": "url_matches", "pattern": "zzz-never", "timeout_ms": 30000}, 60)))
    th.start()
    time.sleep(1.5)
    delivered = env.press_user_input()
    th.join(timeout=20)
    check("B11_user_input_cancels_an_in_flight_wait", delivered and a.err_class(holder.get("wait")) == "user_interrupted",
          f"delivered={delivered} {brief(holder.get('wait') or {})}")
    refused = env.structured("browser_v2_click", {"css": "#go"})
    time.sleep(0.6)
    check("B11_write_after_the_user_touched_the_page_is_refused_without_effect",
          a.err_class(refused) == "user_interrupted" and counter.get("/hit/go") == hits0,
          f"{brief(refused)} page_hits_delta={counter.get('/hit/go') - hits0}")
    # the user starts typing in the middle of an agent's long type
    long_text = "x" * 400
    out = {}
    th = threading.Thread(target=lambda: out.__setitem__("t", env.structured(
        "browser_v2_type", {"css": "#name", "text": long_text}, 60)))
    env.structured("browser_v2_observe", {}, 30)
    th.start()
    time.sleep(0.05)
    env.press_user_input(timeout=3.0)
    th.join(timeout=30)
    check("B11_user_input_during_a_type_ends_it_cleanly_with_no_submit",
          out.get("t", {}).get("status") in ("completed", "failed") and counter.get("/hit/go") == hits0,
          f"{brief(out.get('t') or {})} go_hits_delta={counter.get('/hit/go') - hits0}")
    seen = env.structured("browser_v2_observe", {}, 30)
    check("B11_observe_hands_the_tab_back_to_the_agent",
          seen.get("status") == "completed" and e.poll(lambda: env.tab_state() == "idle", 8) is True, f"state={env.tab_state()}")
    again = env.structured("browser_v2_click", {"css": "#go"})
    time.sleep(0.6)
    check("B11_next_agent_click_after_a_fresh_observe_lands_once",
          again.get("status") == "completed" and counter.get("/hit/go") == hits0 + 1,
          f"{brief(again)} page_hits_delta={counter.get('/hit/go') - hits0}")


def section_nav_timeout(env, base, counter, timings):
    # The native v2 wire has no navigate yet (unsupported_capability); an agent navigates through
    # the legacy `browser_use` tool, which only dispatches (status "dispatched"). What an agent can
    # observe of a navigation that never answers is therefore: the server saw the request once,
    # reads on the loading page fail fast as page_not_ready (not a hang), the tab is not stuck.
    out = legacy_browser.browser_use(env.mcp, {"tab_id": env.first_tab_number(),
                                       "action": {"kind": "navigate", "url": f"{base}/hang.html"}}, 30)
    timings["navigation_dispatch"] = json.dumps(out.get("structured"))[:200]
    seen = e.poll(lambda: counter.get("/hang.html") >= 1, 15)
    check("B06_hanging_page_is_requested_by_the_navigation", bool(seen), f"requests={counter.get('/hang.html')}")
    t0 = time.time()
    obs = env.structured("browser_v2_observe", {}, 60)
    took = round(time.time() - t0, 1)
    timings["navigation_timeout_observe"] = f"{took}s {brief(obs)}"
    check("B06_observe_during_a_navigation_that_never_answers_fails_fast_as_page_not_ready",
          obs.get("status") != "completed" and a.err_class(obs) == "page_not_ready" and took < 10,
          f"{took}s {brief(obs)}")
    time.sleep(2.0)
    check("B06_hanging_page_was_requested_exactly_once", counter.get("/hang.html") == 1,
          f"requests={counter.get('/hang.html')}")
    check("B06_tab_is_usable_after_the_navigation_timeout", recover(env, base, "nav"))
    check("B06_tab_state_is_idle_after_the_timeout", e.poll(lambda: env.tab_state() == "idle", 10) is True,
          f"state={env.tab_state()}")


def kill_renderers(env):
    pids = env.renderer_pids()
    for pid in pids:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    return pids


def section_renderer_crash(env, base, counter, timings):
    # round 1: a click whose handler keeps the renderer busy for 6 s (the click itself is
    # acknowledged by the browser process within ~1 s), then the renderer dies mid-handler
    check("crash_busy_page_loaded", env.goto(f"{base}/busy.html", "marker-busy") is not None)
    hits0, after0 = counter.get("/hit/slowpay"), counter.get("/hit/after")
    click = env.structured("browser_v2_click", {"css": "#slow"}, 60)
    time.sleep(0.5)
    pids = kill_renderers(env)
    timings["renderer_crash_click"] = {"killed_pids": pids, "click": brief(click)}
    check("A05_renderer_crash_found_a_renderer_to_kill", bool(pids), f"pids={pids}")
    check("A05_click_before_the_crash_was_acknowledged_once", click.get("status") == "completed", brief(click))
    t0 = time.time()
    first = env.structured("browser_v2_observe", {}, 60)
    took = round(time.time() - t0, 1)
    timings["renderer_crash_observe_right_after"] = f"{took}s {brief(first)}"
    check("A05_observe_after_a_crash_fails_fast_as_target_unavailable",
          first.get("status") != "completed" and a.err_class(first) == "target_unavailable" and took < 5,
          f"{took}s {brief(first)}")
    time.sleep(2.0)
    check("A05_crashed_page_never_finished_its_handler_and_nothing_replayed",
          counter.get("/hit/slowpay") - hits0 == 1 and counter.get("/hit/after") == after0,
          f"slowpay_delta={counter.get('/hit/slowpay') - hits0} after_delta={counter.get('/hit/after') - after0}")
    check("A05_gui_survives_a_renderer_crash", env.gui.poll() is None)
    check("A05_same_tab_recovers_after_the_crash", recover(env, base, "crash1"))
    check("A05_tab_state_is_idle_after_recovery", e.poll(lambda: env.tab_state() == "idle", 10) is True, f"state={env.tab_state()}")
    # round 2: a long wait in flight
    holder = {}
    th = threading.Thread(target=lambda: holder.__setitem__("r", env.structured(
        "browser_v2_wait", {"condition": "url_matches", "pattern": "zzz-never", "timeout_ms": 40000}, 90)))
    t0 = time.time()
    th.start()
    time.sleep(1.5)
    pids = kill_renderers(env)
    th.join(timeout=60)
    took = round(time.time() - t0, 1)
    res = holder.get("r") or {}
    timings["renderer_crash_wait"] = {"killed_pids": pids, "seconds": took, "result": brief(res)}
    check("A05_in_flight_wait_ends_clearly_within_budget_after_a_crash",
          res.get("status") != "completed" and a.err_class(res) == "target_unavailable"
          and took < 15, f"{took}s {brief(res)}")
    # The tab shows /ok.html already, and the engine ignores a same-URL navigation: the way back
    # is a reload (the error text says "navigate or reload").
    env.legacy({"kind": "reload"}, env.first_tab_number())
    check("A05_same_tab_recovers_after_the_second_crash_by_reload",
          env.wait_marker("marker-ok", timeout=40) is not None)
    obs = env.structured("browser_v2_click", {"css": "body"}, 30)
    check("A05_write_works_again_after_recovery", obs.get("status") == "completed", brief(obs))


def section_mcp_disconnect(env, base, counter, timings):
    check("disconnect_busy_page_loaded", env.goto(f"{base}/busy.html", "marker-busy") is not None)
    hits0 = counter.get("/hit/slowpay")
    old_mcp = env.mcp
    th = threading.Thread(target=lambda: env.mcp.tool("browser_v2_click", {"css": "#slow"}, 60))
    th.start()
    time.sleep(1.2)
    os.kill(old_mcp.p.pid, signal.SIGKILL)  # the client disappears mid-operation
    th.join(timeout=20)
    time.sleep(1.0)
    check("B06_client_disconnect_does_not_replay_the_click", counter.get("/hit/slowpay") - hits0 == 1,
          f"slowpay_delta={counter.get('/hit/slowpay') - hits0}")
    env.mcp = None
    t0 = time.time()
    env.mcp = env.open_project_mcp(env.project)
    # the busy handler holds the renderer for ~6 s; the next observe has to come back after that
    seen = e.poll(lambda: "marker-busy" in json.dumps(env.structured("browser_v2_observe", {}, 20)), 40)
    timings["mcp_disconnect_recovery_s"] = round(time.time() - t0, 1)
    check("B06_new_client_can_observe_the_same_tab_after_the_disconnect", bool(seen), f"{timings['mcp_disconnect_recovery_s']}s")
    check("B06_tab_state_is_idle_after_the_disconnect", e.poll(lambda: env.tab_state() == "idle", 15) is True,
          f"state={env.tab_state()}")
    # a never-ending wait whose client disappears must not hold the queue until its own timeout
    waiter = env.mcp
    th = threading.Thread(target=lambda: waiter.tool("browser_v2_wait", {
        "condition": "url_matches", "pattern": "zzz-never", "timeout_ms": 60000}, 90))
    th.start()
    time.sleep(1.5)
    os.kill(waiter.p.pid, signal.SIGKILL)
    th.join(timeout=20)
    env.mcp = env.open_project_mcp(env.project)
    t0 = time.time()
    ok = env.structured("browser_v2_click", {"css": "body"}, 90)
    took = round(time.time() - t0, 1)
    timings["orphan_wait_blocks_next_write_s"] = took
    check("B06_orphaned_wait_does_not_block_the_next_command_for_its_whole_timeout",
          ok.get("status") == "completed" and took < 20, f"{took}s {brief(ok)}")


def section_gui_kill(env, base, counter, timings):
    check("kill_busy_page_loaded", env.goto(f"{base}/busy.html", "marker-busy") is not None)
    hits0, after0 = counter.get("/hit/slowpay"), counter.get("/hit/after")
    target = env.active_target()
    # a write that completed before the GUI dies: it must not run again with its request id
    rid = f"fault-kill-{int(time.time())}"
    done = env.v2({"kind": "click", "target": css_target("#slow")}, target, request_id=rid, timeout_ms=30000, timeout=60)
    check("A06_click_acknowledged_before_the_kill", done.get("status") == "completed", brief(done))
    # a read in flight when the GUI is SIGKILLed
    holder = {}
    th = threading.Thread(target=lambda: holder.__setitem__("r", env.v2(
        {"kind": "wait", "condition": {"kind": "url_matches", "pattern": "zzz-never"}, "timeout_ms": 30000},
        target, timeout_ms=40000, timeout=60)))
    th.start()
    time.sleep(1.5)
    t0 = time.time()
    env.kill_gui()
    th.join(timeout=45)
    took = round(time.time() - t0, 1)
    res = holder.get("r") or {}
    timings["gui_kill_in_flight"] = f"{took}s {brief(res)}"
    check("A06_in_flight_wait_ends_unknown_after_dispatch_in_bounded_time_when_the_gui_dies",
          res.get("status") != "completed" and a.err_class(res) in ("unknown_after_dispatch", "provider_unavailable") and took < 20,
          f"{took}s {brief(res)}")
    env.mcp = None
    env.launch(1)
    time.sleep(4.0)
    check("A06_nothing_is_replayed_after_the_gui_comes_back",
          counter.get("/hit/slowpay") - hits0 == 1 and counter.get("/hit/after") == after0,
          f"slowpay_delta={counter.get('/hit/slowpay') - hits0} after_delta={counter.get('/hit/after') - after0}")
    again = a.run_v2(env.state, a.v2_request(1, {"kind": "tab_list"}), 30)
    check("A06_relaunched_gui_serves_the_project_again", again.get("status") == "completed", brief(again))
    old = env.v2({"kind": "click", "target": css_target("#slow")}, target, request_id=rid, timeout_ms=10000, timeout=30)
    time.sleep(1.0)
    check("A06_the_old_request_id_does_not_run_a_second_time",
          counter.get("/hit/slowpay") - hits0 == 1, f"{brief(old)} slowpay_delta={counter.get('/hit/slowpay') - hits0}")
    fresh_id = env.v2({"kind": "click", "target": css_target("#slow")}, target, timeout_ms=10000, timeout=30)
    time.sleep(1.0)
    check("A06_old_target_ref_is_rejected_by_the_new_gui_instance_without_effect",
          fresh_id.get("status") == "failed" and counter.get("/hit/slowpay") - hits0 == 1,
          f"{brief(fresh_id)} slowpay_delta={counter.get('/hit/slowpay') - hits0}")


def section_projects(env, base, counter, timings):
    # project 1 is up: remember its tab and target
    check("projects_ok_page_loaded", env.goto(f"{base}/pay.html", "marker-pay") is not None)
    tabs1, _ = env.tabs()
    t1 = tabs1[0]
    env.quit_gui()
    env.launch(2)
    check("projects_project_2_loaded_pay_page", env.goto(f"{base}/pay.html", "marker-pay") is not None)
    tabs2, _ = env.tabs()
    t2 = tabs2[0]
    timings["tab_ids"] = {"p1": t1["tab_id"], "p2": t2["tab_id"], "p1_target": t1["target"]["target_id"],
                          "p2_target": t2["target"]["target_id"]}
    check("B12_both_projects_use_the_same_tab_number", t1["tab_id"] == t2["tab_id"], f"{t1['tab_id']} vs {t2['tab_id']}")
    check("B12_same_tab_number_has_a_different_target_per_project",
          t1["target"]["target_id"] != t2["target"]["target_id"], f"{t1['target']} vs {t2['target']}")
    hits0 = counter.get("/hit/pay")
    cross = env.v2({"kind": "click", "target": css_target("#pay")}, t1["target"], project=2, timeout_ms=10000)
    time.sleep(0.8)
    check("B12_a_project_1_target_cannot_drive_a_project_2_page",
          cross.get("status") == "failed" and counter.get("/hit/pay") == hits0,
          f"{brief(cross)} page_hits_delta={counter.get('/hit/pay') - hits0}")
    t0 = time.time()
    closed = env.v2({"kind": "tab_list"}, project=1, timeout_ms=30000, timeout=40)
    took = round(time.time() - t0, 1)
    check("B12_closed_project_1_is_project_unavailable_in_bounded_time",
          a.err_class(closed) == "project_unavailable" and took < 10, f"{took}s {brief(closed)}")
    own = env.v2({"kind": "click", "target": css_target("#pay")}, t2["target"], project=2)
    time.sleep(0.8)
    check("B12_project_2_still_works_with_its_own_target",
          own.get("status") == "completed" and counter.get("/hit/pay") == hits0 + 1,
          f"{brief(own)} page_hits_delta={counter.get('/hit/pay') - hits0}")
    # back to project 1: project 2 is the closed one now
    env.quit_gui()
    env.launch(1)
    closed2 = env.v2({"kind": "tab_list"}, project=2, timeout_ms=30000, timeout=40)
    check("B12_closed_project_2_is_project_unavailable", a.err_class(closed2) == "project_unavailable", brief(closed2))
    stale_t2 = env.v2({"kind": "click", "target": css_target("#pay")}, t2["target"], project=1, timeout_ms=10000)
    time.sleep(0.6)
    check("B12_project_2_target_cannot_drive_project_1", stale_t2.get("status") == "failed" and counter.get("/hit/pay") == hits0 + 1,
          f"{brief(stale_t2)} page_hits_delta={counter.get('/hit/pay') - hits0}")


def scenario(env, base, counter, timings, only=()):
    sections = (("stale", lambda: section_stale(env, base, counter)),
                ("user_input", lambda: section_user_input(env, base, counter)),
                ("nav_timeout", lambda: section_nav_timeout(env, base, counter, timings)),
                ("renderer_crash", lambda: section_renderer_crash(env, base, counter, timings)),
                ("mcp_disconnect", lambda: section_mcp_disconnect(env, base, counter, timings)),
                ("gui_kill", lambda: section_gui_kill(env, base, counter, timings)),
                ("projects", lambda: section_projects(env, base, counter, timings)))
    for name, fn in sections:
        if only and name not in only:
            continue
        try:
            fn()
        except Exception as error:  # one broken section must not hide the others
            check(f"section_{name}_ran_to_completion", False, repr(error))
            try:
                if env.gui.poll() is not None:
                    env.launch(1)
                recover(env, base, name)
            except Exception as again:
                check(f"section_{name}_environment_recovered", False, repr(again))
    skip("B11_user_typing_with_real_hardware", "NOT TESTED: needs a person at the keyboard (P3 hardware list)")
    skip("B12_gui_project_close_by_clicking_the_tab",
         "NOT TESTED: closing a project tab needs real GUI input; approximated by relaunching with only the other project open")
    timings["server_counts"] = dict(counter.hits)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", default=str(e.DEFAULT_APP))
    ap.add_argument("--evidence", default="/private/tmp/dozer-e2e-evidence/fault-flows")
    ap.add_argument("--root", default="/private/tmp/dozer-e2e-fault-run")
    ap.add_argument("--strings", nargs="*", default=[])
    ap.add_argument("--sections", default="", help="comma separated subset (debugging only)")
    args = ap.parse_args()
    app, evidence = Path(args.app), Path(args.evidence)
    evidence.mkdir(parents=True, exist_ok=True)
    counter = a.Counter()
    server, base = a.serve(routes(), counter)
    a.h.shutil.rmtree(args.root, ignore_errors=True)
    env = e.E2E(app, args.root)
    timings = {}
    try:
        with a.gui_lock():
            env.start(1)
            scenario(env, base, counter, timings, tuple(filter(None, args.sections.split(","))))
    except BaseException as error:
        check("scenario_ran_to_completion", False, repr(error))
        raise
    finally:
        env.save_logs(evidence / "logs")
        env.dispose()
        server.shutdown()
        a.h.shutil.rmtree(args.root, ignore_errors=True)
        ok = a.finish(app, evidence, {"timings": timings, "strings": a.must_contain(app, args.strings)})
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
