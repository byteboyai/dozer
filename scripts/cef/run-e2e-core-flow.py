#!/usr/bin/env python3
"""T8 end-to-end core flow on a real CEF GUI (spec B01-B12, A05 evidence input).

Isolated state (temp HOME + DOZER_STATE_DIR, ``--use-mock-keychain``), a loopback "shop" site
with cookie sessions and request counters, the bundle's own ``dozer-mcp`` as the agent.

LOGIN IS SCRIPTED, NOT TYPED: the "person" logs in by the browser following
``/login/preset?as=NAME`` (the server sets the session cookie, exactly what a finished login
would leave behind). No keyboard/mouse input is synthesised to type credentials, and no
real-person input is claimed. A password field on the logged-out page only serves the
AwaitingUser detection check. Real login by a human, real Keychain and a real site are listed
as "not tested" in the acceptance document.

Flow (one check per line in results.json, prefixed with the B row it evidences):
  logged out -> login -> same-tab observe -> fill / check / select (by ref) -> submit ->
  wait for the success marker -> screenshot + diagnostics summary; the server saw exactly one
  order. Then: cross-origin frame, open shadow DOM, SPA, popup (same scope cookie), dialog,
  upload + download, long-page and element screenshots.
  Then persistence: close/reopen tab, GUI restart, relocated bundle copy, project 2 isolation
  (restart with project 2 active), back to project 1, logout, cookie expiry.

Usage: python3 scripts/cef/run-e2e-core-flow.py [--app PATH] [--evidence DIR]
"""

import argparse
import json
import os
import shutil
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _e2e as e  # noqa: E402

a = e.a
check, skip, brief = e.check, e.skip, e.brief
RELOCATED = Path("/private/tmp/dozer e2e 重定位/Dozer AI Coder.app")
SESSIONS = {}
APP_REQUESTS = []
BODIES = {"order": [], "upload": []}

FORM = """<h1 id=who>marker-app-authed user:{user}</h1>
<label for=fn>Full name</label><input id=fn>
<label for=em>Email</label><input id=em type=email>
<input type=checkbox id=agree><label for=agree>I agree to terms</label>
<label for=plan>Plan</label><select id=plan><option value=basic>Basic</option><option value=pro>Pro</option><option value=team>Team</option></select>
<button id=submit>Submit order</button>
<p id=status>order-status: idle</p>
<script>
fetch('/api/track').catch(()=>{{}});
document.getElementById('submit').addEventListener('click', async () => {{
  const body = JSON.stringify({{name: fn.value, email: em.value, agree: agree.checked, plan: plan.value}});
  const r = await fetch('/api/order', {{method:'POST', body, headers:{{'Content-Type':'application/json'}}}});
  fetch('/api/track-late').catch(()=>{{}});fetch('/api/track-read').then(r=>r.text());
  const j = await r.json();
  await new Promise(res => setTimeout(res, 400));
  document.getElementById('status').textContent = 'order-status: marker-order-success id=' + j.id;
}});
</script>
<p><a id=receipt target=_blank href="/receipt">Open receipt</a></p>
<p><a href="/extras.html">extras</a></p>"""

LOGGED_OUT = ("<h1>marker-login-required</h1><form onsubmit='return false'><label for=u>User</label><input id=u>"
              "<label for=p>Password</label><input id=p type=password><button>Sign in</button></form>")


def routes(base2):
    def session_of(handler):
        return SESSIONS.get(e.cookies_of(handler).get("sid"))

    def login(handler):
        query = handler.path.split("?", 1)[1] if "?" in handler.path else ""
        params = dict(p.split("=", 1) for p in query.split("&") if "=" in p)
        user, ttl = params.get("as", "A"), int(params.get("ttl", "3600"))
        token = f"tok-{user}-{len(SESSIONS)}"
        SESSIONS[token] = user
        e.redirect(handler, "/app", [("Set-Cookie", f"sid={token}; Path=/; Max-Age={ttl}; HttpOnly")])

    def logout(handler):
        SESSIONS.pop(e.cookies_of(handler).get("sid"), None)
        e.redirect(handler, "/app", [("Set-Cookie", "sid=; Path=/; Max-Age=0")])

    def app_page(handler):
        user = session_of(handler)
        APP_REQUESTS.append((round(time.time(), 1), bool(e.cookies_of(handler).get("sid")), user))
        body = FORM.format(user=user) if user else LOGGED_OUT
        e.reply(handler, 200, "text/html; charset=utf-8", f"<!doctype html><title>shop</title><body>{body}</body>")

    def receipt(handler):
        user = session_of(handler)
        e.reply(handler, 200, "text/html; charset=utf-8",
                f"<!doctype html><title>receipt</title><body><p>marker-receipt user:{user}</p></body>")

    def order(handler):
        BODIES["order"].append(json.loads(handler.body or b"{}"))
        e.reply(handler, 200, "application/json", json.dumps({"id": len(BODIES["order"])}))

    def upload(handler):
        BODIES["upload"].append(handler.body)
        e.reply(handler, 200, "text/plain", "ok")

    def missing(handler):
        e.reply(handler, 404, "text/plain", "nope")

    def hit(handler):
        e.reply(handler, 200, "text/plain", "ok")

    def report(handler):
        body = b"R" * 2048
        e.reply(handler, 200, "application/octet-stream", body,
                [("Content-Disposition", 'attachment; filename="e2e-report.bin"')])

    extras = f"""<h1>marker-extras</h1>
<iframe id=fr src="{base2}/inner.html" width=400 height=120></iframe>
<div id=host></div>
<button onclick="history.pushState({{}}, '', '/spa/two');spa()">Go to page two</button><p id=spa>spa: one</p>
<button id=conf onclick="const r=confirm('Really delete?');fetch('/hit/confirm?ok='+r)">Confirm delete</button>
<label for=file>Attachment</label><input type=file id=file>
<button onclick="const f=document.getElementById('file').files[0];fetch('/api/upload',{{method:'POST',body:f}}).then(()=>document.getElementById('up').textContent='upload: sent '+f.size)">Send file</button>
<p id=up>upload: none</p>
<button onclick="location.href='/report.bin'">Download report</button>
<script>
const root=document.getElementById('host').attachShadow({{mode:'open'}});
root.innerHTML="<button id=sb>Shadow go</button>";
root.getElementById('sb').addEventListener('click',()=>fetch('/hit/shadow'));
function spa(){{setTimeout(()=>{{document.getElementById('spa').textContent='spa: marker-spa-two'}},300)}}
</script>"""
    long_page = ("<style>body{margin:0}</style><h1>marker-long</h1><div id=card style='width:300px;height:120px;"
                 "background:#2a7;color:#fff'>card</div><div style='height:5000px;background:linear-gradient(#f00,#00f)'></div>")
    return {
        "/login/preset": login, "/logout": logout, "/app": app_page, "/receipt": receipt,
        "/api/order": order, "/api/upload": upload, "/api/track": missing, "/api/track-late": missing, "/api/track-read": missing,
        "/hit/shadow": hit, "/hit/confirm": hit, "/report.bin": report,
        "/extras.html": e.page("extras", extras), "/spa/two": e.page("extras", extras),
        "/long.html": e.page("long", long_page),
    }


def inner_routes():
    return {"/inner.html": e.page("inner", "<p>marker-inner</p><button id=pay onclick=\"fetch('/inner/hit')\">Inner pay</button>"),
            "/inner/hit": lambda h_: e.reply(h_, 200, "text/plain", "ok")}


def wait_text(env, text, seconds=20, **extra):
    return env.structured("browser_v2_wait", {"condition": "text_contains", "text": text,
                                              "timeout_ms": int(seconds * 1000), **extra}, seconds + 20)


def page_text_has(env, needle, seconds=15):
    return e.poll(lambda: needle in json.dumps(env.structured("browser_v2_observe", {}, 15), ensure_ascii=False), seconds)


def scenario(env, base, counter, timings, evidence):
    # ---- setup + logged-out state (B11) ---------------------------------------------------
    n = env.first_tab_number()
    check("B12_logged_out_page_is_served_without_a_session",
          env.goto(f"{base}/app", "marker-login-required") is not None)
    state = e.poll(lambda: env.tab_state() == "awaiting_user" and "awaiting_user", 10)
    check("B11_password_page_puts_the_tab_in_awaiting_user", state == "awaiting_user", f"state={env.tab_state()}")
    env.legacy({"kind": "navigate", "url": f"{base}/login/preset?as=A"}, n)
    seen = env.wait_marker("marker-app-authed user:A")
    check("B12_scripted_login_cookie_makes_the_protected_page_valid", seen is not None,
          "login = the server sets the session cookie when the browser follows /login/preset (scripted, not typed)")
    check("B11_authed_page_returns_the_tab_to_idle", e.poll(lambda: env.tab_state() == "idle", 10) is True, f"state={env.tab_state()}")

    # ---- same-tab observe -> fill / check / select -> submit -> wait ---------------------------
    obs = env.structured("browser_v2_observe", {}, 30)
    refs = {name: e.element_ref(obs, name) for name in ("Full name", "Email", "I agree to terms", "Plan", "Submit order")}
    check("B02_observe_lists_the_form_controls_with_refs", all(refs.values()), str({k: bool(v) for k, v in refs.items()}))
    orders0 = counter.get("/api/order")
    r1 = env.structured("browser_v2_fill", {"element": refs["Full name"], "text": "Ada Lovelace"})
    r2 = env.structured("browser_v2_fill", {"element": refs["Email"], "text": "ada@example.test"})
    r3 = env.structured("browser_v2_check", {"element": refs["I agree to terms"], "checked": True})
    r4 = env.structured("browser_v2_select", {"element": refs["Plan"], "values": ["pro"]})
    check("B05_fill_check_select_by_ref_complete", all(r.get("status") == "completed" for r in (r1, r2, r3, r4)),
          " | ".join(brief(r) for r in (r1, r2, r3, r4)))
    check("B05_no_server_request_before_submit", counter.get("/api/order") == orders0)
    click = env.structured("browser_v2_click", {"element": refs["Submit order"]})
    check("B04_submit_click_completes", click.get("status") == "completed", brief(click))
    waited = wait_text(env, "marker-order-success", css="#status")
    check("B06_wait_for_the_success_marker_completes", waited.get("status") == "completed", brief(waited))
    time.sleep(1.0)
    check("B04_submit_reaches_the_server_exactly_once", counter.get("/api/order") - orders0 == 1,
          f"order requests={counter.get('/api/order') - orders0}")
    last = BODIES["order"][-1] if BODIES["order"] else {}
    check("B05_server_received_the_filled_values",
          last == {"name": "Ada Lovelace", "email": "ada@example.test", "agree": True, "plan": "pro"}, str(last))
    shot = env.structured("browser_v2_screenshot", {"capture": "viewport"}, 60)
    path = e.artifact_path(env, shot.get("capture"))
    check("B07_viewport_screenshot_after_submit_is_a_png", shot.get("status") == "completed" and path is not None
          and path.read_bytes()[:8] == b"\x89PNG\r\n\x1a\n", brief(shot))
    if path:
        shutil.copy(path, evidence / "after-submit-viewport.png")
    diag = env.structured("browser_v2_diagnostics", {}, 30).get("diagnostics") or {}
    entries = diag.get("entries") or []
    summary = [x for x in entries if x.get("kind", "").startswith("request")]
    late = [x for x in summary if "/api/track-late" in (x.get("url") or "")]
    early = [x for x in summary if "/api/track" in (x.get("url") or "") and "late" not in x["url"]]
    check("B10_diagnostics_summary_records_the_failed_request_with_status",
          len(late) == 1 and late[0].get("status") == 404 and late[0].get("kind") == "request_failed", str(late[:1]))
    timings["early_load_request_has_summary"] = bool(early)
    read = [x for x in summary if "/api/track-read" in (x.get("url") or "")]
    timings["unread_body_404_has_summary"] = bool(late)
    timings["read_body_404_has_summary"] = bool(read)
    check("B10_diagnostics_never_carry_headers_or_cookies",
          "tok-A" not in json.dumps(entries) and "Cookie" not in json.dumps(entries), "")
    (evidence / "diagnostics-after-submit.json").write_text(json.dumps(diag, indent=2, ensure_ascii=False))
    # the page must not have been re-submitted by anything above
    check("B04_still_exactly_one_order_after_all_follow_up_reads", counter.get("/api/order") - orders0 == 1)

    # ---- popup in the same scope (B01) ------------------------------------------------------------
    tabs_before = len(env.tabs()[0])
    opener = env.active_target()
    click = env.structured("browser_v2_click", {"role": "link", "name": "Open receipt", **env.ids(opener)})
    popup = e.poll(lambda: next((t for t in env.tabs()[0] if "/receipt" in (t.get("url") or "")), None), 25)
    check("B01_target_blank_opens_a_tab_in_the_same_scope",
          popup is not None and len(env.tabs()[0]) == tabs_before + 1, brief(click))
    if popup:
        check("B01_popup_records_its_opener", (popup.get("opener") or {}).get("target_id") == opener["target_id"],
              str(popup.get("opener")))
        seen = env.wait_marker("marker-receipt user:A", popup["target"], timeout=30)
        check("B01_popup_sees_the_session_cookie_of_its_scope", seen is not None, "receipt shows user:A")
        env.legacy({"kind": "close_tab"}, int(popup["tab_id"].split("-")[1]))
        e.poll(lambda: not any("/receipt" in (t.get("url") or "") for t in env.tabs()[0]), 15)

    # ---- extras page: frame, shadow, SPA, dialog, upload/download (B03, B04, B06, B08, B09) -------------
    check("B02_extras_page_loaded", env.goto(f"{base}/extras.html", "marker-extras") is not None)
    frames = env.structured("browser_v2_frames", {}, 30).get("frames") or []
    inner = next((f for f in frames if "inner.html" in (f.get("url") or "")), None)
    check("B03_cross_origin_frame_is_enumerated", inner is not None, str([f.get("url") for f in frames]))
    if inner:
        hits0 = counter.get("/inner/hit")
        res = env.structured("browser_v2_click", {"css": "#pay", "frame": inner.get("frame_id") or inner.get("id")})
        time.sleep(1.0)
        check("B03_click_inside_the_cross_origin_frame_lands_once",
              res.get("status") == "completed" and counter.get("/inner/hit") == hits0 + 1,
              f"{brief(res)} hits={counter.get('/inner/hit') - hits0}")
    hits0 = counter.get("/hit/shadow")
    res = env.structured("browser_v2_click", {"role": "button", "name": "Shadow go"})
    time.sleep(0.8)
    check("B03_click_inside_an_open_shadow_root_lands_once",
          res.get("status") == "completed" and counter.get("/hit/shadow") == hits0 + 1,
          f"{brief(res)} hits={counter.get('/hit/shadow') - hits0}")

    res = env.structured("browser_v2_click", {"role": "button", "name": "Go to page two"})
    w1 = wait_text(env, "marker-spa-two", css="#spa")
    w2 = env.structured("browser_v2_wait", {"condition": "url_matches", "pattern": "/spa/two", "timeout_ms": 10000}, 30)
    check("B06_spa_route_change_is_awaited_by_text_and_url",
          res.get("status") == "completed" and w1.get("status") == "completed" and w2.get("status") == "completed",
          f"{brief(res)} {brief(w1)} {brief(w2)}")
    check("B06_spa_navigation_did_not_reload_the_document", counter.get("/spa/two") == 0,
          f"server saw /spa/two {counter.get('/spa/two')} times")

    hits0 = counter.get("/hit/confirm")
    res = env.structured("browser_v2_click", {"role": "button", "name": "Confirm delete"})
    pending = e.poll(lambda: env.structured("browser_v2_dialogs").get("dialogs"), 15)
    check("B08_confirm_dialog_is_pending_and_listed", res.get("status") == "completed" and bool(pending), brief(res))
    if pending:
        ans = env.structured("browser_v2_dialog", {"dialog_id": pending[0]["dialog_id"], "accept": True})
        time.sleep(1.0)
        check("B08_accepting_the_dialog_lets_the_page_continue_once",
              ans.get("status") == "completed" and counter.get("/hit/confirm") == hits0 + 1, brief(ans))

    root = env.state / "p1"
    payload = b"hello e2e upload\n"
    (root / "e2e-upload.txt").write_bytes(payload)
    up = env.structured("browser_v2_upload", {"css": "#file", "files": [str(root / "e2e-upload.txt")]}, 30)
    sent = env.structured("browser_v2_click", {"role": "button", "name": "Send file"})
    ok = e.poll(lambda: len(BODIES["upload"]) == 1, 10)
    check("B09_upload_inside_the_project_reaches_the_server_once",
          up.get("status") == "completed" and bool(ok) and BODIES["upload"][0] == payload and counter.get("/api/upload") == 1,
          f"{brief(up)} {brief(sent)} uploads={len(BODIES['upload'])}")
    env.structured("browser_v2_click", {"role": "button", "name": "Download report"})
    done = e.poll(lambda: next((d for d in env.structured("browser_v2_downloads").get("downloads") or []
                                if d.get("suggested_name") == "e2e-report.bin" and d.get("state") == "completed"), None), 25)
    dl_path = Path((done or {}).get("path") or "/nonexistent")
    check("B09_download_completes_on_disk_and_is_not_executable",
          bool(done) and dl_path.exists() and dl_path.stat().st_size == 2048 and not os.access(dl_path, os.X_OK), str(done))

    # ---- long page + element screenshots (B07) ----------------------------------------------------------------
    check("B07_long_page_loaded", env.goto(f"{base}/long.html", "marker-long") is not None)
    full = env.structured("browser_v2_screenshot", {"capture": "full_page"}, 120)
    elem = env.structured("browser_v2_screenshot", {"capture": "element", "css": "#card"}, 60)
    fp, ep = e.artifact_path(env, full.get("capture")), e.artifact_path(env, elem.get("capture"))
    fdims = e.png_dims(fp) if fp else (0, 0)
    edims = e.png_dims(ep) if ep else (0, 0)
    check("B07_full_page_capture_covers_the_whole_long_page", full.get("status") == "completed" and fdims[1] >= 5000,
          f"{fdims} {brief(full)}")
    check("B07_element_capture_is_only_the_card",
          elem.get("status") == "completed" and 0 < edims[0] < 800 and 0 < edims[1] < 400, f"{edims} {brief(elem)}")
    for src, name in ((fp, "long-full-page.png"), (ep, "card-element.png")):
        if src:
            shutil.copy(src, evidence / name)

    # ---- persistence B12 ----------------------------------------------------------------------------------------------
    protected = f"{base}/app"
    # (a) close and reopen the tab: a new tab in the same project sees the cookie
    out = env.legacy({"kind": "open_tab", "url": protected})
    new_tab = out.get("tab_id")
    env.legacy({"kind": "select_tab"}, new_tab)
    check("B12_reopened_tab_is_still_logged_in", env.wait_marker("marker-app-authed user:A") is not None)
    for t in env.tabs()[0]:
        if int(t["tab_id"].split("-")[1]) != new_tab:
            env.legacy({"kind": "close_tab"}, int(t["tab_id"].split("-")[1]))
    # (b) restart the GUI (Cmd+Q path so the cookie store is flushed)
    check("B12_gui_quits_gracefully", env.quit_gui())
    env.launch(1)
    check("B12_protected_page_valid_after_gui_restart", env.goto(protected, "marker-app-authed user:A") is not None)
    # (c) the same state started from a copy of the bundle at another path
    check("B12_gui_quits_gracefully_before_relocation", env.quit_gui())
    copy = env.copy_bundle(RELOCATED)
    try:
        env.launch(1, app=copy)
        check("B12_protected_page_valid_from_a_copied_bundle_path",
              env.goto(protected, "marker-app-authed user:A") is not None, str(copy))
        check("B12_relocated_gui_quits_gracefully", env.quit_gui())
    finally:
        env.relocated = copy.parent
    env.launch(2, app=env.original_app)
    # (d) project 2 has its own profile
    check("B12_project_2_does_not_see_project_1_login",
          env.goto(protected, "marker-login-required") is not None)
    env.legacy({"kind": "navigate", "url": f"{base}/login/preset?as=B"}, env.first_tab_number())
    check("B12_project_2_login_is_its_own", env.wait_marker("marker-app-authed user:B") is not None)
    check("B12_project_2_gui_quits_gracefully", env.quit_gui())
    env.launch(1)
    check("B12_project_1_still_sees_its_own_login_not_project_2",
          env.goto(protected, "marker-app-authed user:A") is not None and
          "user:B" not in json.dumps(env.structured("browser_v2_observe", {}, 15)))
    skip("B12_global_scope_isolation",
         "NOT TESTED: the Global (home) browser is not addressable through MCP/v2 (rejected by design, see the broker "
         "script) and opening it needs real GUI input")

    # ---- logout and expiry ---------------------------------------------------------------------------------------------------
    env.legacy({"kind": "navigate", "url": f"{base}/logout"}, env.first_tab_number())
    check("B12_logout_invalidates_the_protected_page", env.wait_marker("marker-login-required") is not None)
    env.legacy({"kind": "navigate", "url": f"{base}/login/preset?as=A&ttl=4"}, env.first_tab_number())
    check("B12_short_lived_login_is_valid_at_first", env.wait_marker("marker-app-authed user:A") is not None)
    time.sleep(6.0)
    env.legacy({"kind": "navigate", "url": protected + "?after-expiry"}, env.first_tab_number())
    check("B12_expired_cookie_invalidates_the_protected_page", env.wait_marker("marker-login-required") is not None)
    timings["server_counts"] = dict(counter.hits)
    timings["app_requests_tail"] = APP_REQUESTS[-6:]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", default=str(e.DEFAULT_APP))
    ap.add_argument("--evidence", default="/private/tmp/dozer-e2e-evidence/core-flow")
    ap.add_argument("--root", default="/private/tmp/dozer-e2e-core-run")
    ap.add_argument("--strings", nargs="*", default=[])
    args = ap.parse_args()
    app, evidence = Path(args.app), Path(args.evidence)
    evidence.mkdir(parents=True, exist_ok=True)
    counter = a.Counter()
    inner_server, base2 = a.serve(inner_routes(), counter)
    server, base = a.serve(routes(base2), counter)
    a.h.shutil.rmtree(args.root, ignore_errors=True)
    env = e.E2E(app, args.root)
    env.original_app = app
    timings = {}
    try:
        with a.gui_lock():
            env.start(1)
            scenario(env, base, counter, timings, evidence)
    except BaseException as error:  # a crashed scenario must still produce evidence
        check("scenario_ran_to_completion", False, repr(error))
        raise
    finally:
        env.save_logs(evidence / "logs")
        env.dispose()
        server.shutdown()
        inner_server.shutdown()
        a.h.shutil.rmtree(args.root, ignore_errors=True)
        if env.relocated:
            a.h.shutil.rmtree(env.relocated, ignore_errors=True)
        ok = a.finish(app, evidence, {"timings": timings, "strings": a.must_contain(app, args.strings)})
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
