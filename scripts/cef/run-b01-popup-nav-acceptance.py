#!/usr/bin/env python3
"""B01 acceptance: navigation history and popup/new-window mapping on a real CEF GUI.

Drives an isolated Dozer bundle (temp HOME + DOZER_STATE_DIR, ``--use-mock-keychain``) with a
loopback fixture that counts requests:

* history: back / forward / reload through the exposed MCP surface (``browser_v2_back`` /
  ``browser_v2_forward`` / ``browser_v2_reload``, driven by ``_legacy_browser`` in the same
  v1-shaped call the script was written against); ``stop`` is exposed nowhere, so it is
  reported as not covered (see the SKIP line);
* ``target=_blank`` link and ``window.open`` from a *real CDP click* (user gesture) each open a
  new tab in the same scope profile (same cookie jar), listed by ``browser_v2_targets`` with an
  ``opener`` pointing at the source target; the popup is observable and its identity is not
  mixed with the opener's;
* closing the opener leaves the popup (and its recorded opener) intact;
* a silent ``window.open`` (no gesture) is blocked and recorded, no tab is created.

Usage: python3 scripts/cef/run-b01-popup-nav-acceptance.py [--app PATH] [--evidence DIR]
Holds /private/tmp/dozer-cef-gui.lock (mkdir to acquire) for the whole run.
"""

import argparse
import json
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _v2_accept as a  # noqa: E402

DEFAULT_APP = Path("/private/tmp/dozer-g-target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app")
check = a.check


def cookie_page(title, marker, extra=""):
    def route(handler):
        body = (f"<!doctype html><title>{title}</title><body><p id=m>{marker}</p>{extra}"
                "<p id=c></p><script>document.getElementById('c').textContent='cookie:'+document.cookie</script>"
                "</body>").encode()
        handler.send_response(200)
        handler.send_header("Content-Type", "text/html; charset=utf-8")
        handler.send_header("Content-Length", str(len(body)))
        handler.send_header("Cache-Control", "no-store")
        handler.end_headers()
        handler.wfile.write(body)
    return route


def opener_route(handler):
    body = ("<!doctype html><title>opener</title><body><p id=m>marker-opener</p>"
            "<a id=blank target=_blank href='/popup-blank.html'>Open blank</a> "
            "<button id=wo onclick=\"window.open('/popup-script.html')\">Open script</button>"
            "<p id=c></p><script>document.getElementById('c').textContent='cookie:'+document.cookie</script>"
            "</body>").encode()
    handler.send_response(200)
    handler.send_header("Content-Type", "text/html; charset=utf-8")
    handler.send_header("Set-Cookie", "b01=1; Path=/; Max-Age=3600")
    handler.send_header("Content-Length", str(len(body)))
    handler.send_header("Cache-Control", "no-store")
    handler.end_headers()
    handler.wfile.write(body)


def routes():
    r = {f"/hist/{n}": a.html(f"hist {n}", f"<p>marker-hist-{n}</p>") for n in (1, 2, 3)}
    r["/opener.html"] = opener_route
    r["/popup-blank.html"] = cookie_page("popup blank", "marker-popup-blank")
    r["/popup-script.html"] = cookie_page("popup script", "marker-popup-script")
    r["/popup-silent.html"] = cookie_page("popup silent", "marker-popup-silent")
    r["/silent.html"] = a.html("silent", "<p>marker-silent</p><script>setTimeout(()=>window.open('/popup-silent.html'),300)</script>")
    return r


def tab_of(tabs, needle):
    return next((t for t in tabs if needle in (t.get("url") or "")), None)


def wait_tab(env, needle, timeout=30):
    deadline = time.time() + timeout
    while time.time() < deadline:
        tabs, _ = env.tabs()
        found = tab_of(tabs, needle)
        if found:
            return found, tabs
        time.sleep(0.3)
    return None, env.tabs()[0]


def tab_num(tab):
    return int(tab["tab_id"].split("-")[1])


def scenario(env, base, counter):
    tabs, _ = env.tabs()
    check("tab_list_has_the_initial_tab", len(tabs) >= 1, f"tabs={len(tabs)}")
    first = tabs[0]
    first_n = tab_num(first)
    env.legacy({"kind": "select_tab"}, first_n)

    # ---- history ------------------------------------------------------------------
    for n in (1, 2, 3):
        env.legacy({"kind": "navigate", "url": f"{base}/hist/{n}"}, first_n)
        seen = env.wait_marker(f"marker-hist-{n}")
        check(f"history_navigate_{n}", seen is not None)

    def current_url():
        tabs_now, _ = env.tabs()
        t = next((x for x in tabs_now if tab_num(x) == first_n), None)
        return (t or {}).get("url", "")

    env.legacy({"kind": "back"}, first_n)
    seen = env.wait_marker("marker-hist-2", timeout=20)
    check("history_back_shows_previous_page", seen is not None and current_url().endswith("/hist/2"), current_url())
    env.legacy({"kind": "forward"}, first_n)
    seen = env.wait_marker("marker-hist-3", timeout=20)
    check("history_forward_shows_next_page", seen is not None and current_url().endswith("/hist/3"), current_url())
    before = counter.get("/hist/3")
    env.legacy({"kind": "reload"}, first_n)
    deadline = time.time() + 20
    while time.time() < deadline and counter.get("/hist/3") <= before:
        time.sleep(0.2)
    reloaded = counter.get("/hist/3") - before
    check("history_reload_refetches_exactly_once", reloaded == 1, f"extra /hist/3 requests={reloaded}")
    seen = env.wait_marker("marker-hist-3", timeout=20)
    check("history_reload_keeps_the_page", seen is not None and current_url().endswith("/hist/3"))
    stop = a.run_v2(env.state, a.v2_request(1, {"kind": "stop"}, env.active_target()), 20)
    a.skip("history_stop",
           f"stop is not exposed by any MCP tool and the native v2 path does not wire it "
           f"(v2 stop -> {stop.get('status')}/{a.err_class(stop)}): a gap, not covered")

    # ---- popups from a real click --------------------------------------------------
    env.legacy({"kind": "navigate", "url": f"{base}/opener.html"}, first_n)
    check("opener_page_loaded", env.wait_marker("marker-opener") is not None)
    tabs, _ = env.tabs()
    opener_tab = next(t for t in tabs if tab_num(t) == first_n)
    opener_target = opener_tab["target"]
    n_before = len(tabs)
    opener_cookie_seen = env.wait_marker("cookie:b01=1", timeout=10) is not None
    check("opener_has_the_scope_cookie", opener_cookie_seen)

    click = env.structured("browser_v2_click", {"role": "link", "name": "Open blank",
                                                "target_id": opener_target["target_id"],
                                                "generation": opener_target["generation"]})
    check("target_blank_click_completes", click.get("status") == "completed", f"{click.get('status')}/{a.err_class(click)}")
    popup, tabs = wait_tab(env, "/popup-blank.html")
    check("target_blank_opens_a_new_tab", popup is not None and len(tabs) == n_before + 1,
          f"tabs {n_before}->{len(tabs)}")
    if popup:
        check("target_blank_popup_records_its_opener",
              (popup.get("opener") or {}).get("target_id") == opener_target["target_id"],
              f"opener={popup.get('opener')} expected={opener_target['target_id']}")
        check("popup_is_a_different_target", popup["target"]["target_id"] != opener_target["target_id"])
        seen = env.wait_marker("marker-popup-blank", popup["target"], timeout=30)
        check("popup_is_observable_with_its_own_identity",
              seen is not None and "marker-opener" not in json.dumps(seen), "")
        check("popup_shares_the_scope_profile", seen is not None and "cookie:b01=1" in json.dumps(seen),
              "cookie set by the opener's origin is visible in the popup")
        tabs_now, _ = env.tabs()
        opener_now = next((t for t in tabs_now if tab_num(t) == first_n), None)
        opener_seen = env.wait_marker("marker-opener", opener_now["target"] if opener_now else None, timeout=15)
        check("opener_is_still_the_opener_page", opener_seen is not None and "marker-popup-blank" not in json.dumps(opener_seen))
    else:
        for name in ("target_blank_popup_records_its_opener", "popup_is_a_different_target",
                     "popup_is_observable_with_its_own_identity", "popup_shares_the_scope_profile",
                     "opener_is_still_the_opener_page"):
            check(name, False, "no popup tab")

    click = env.structured("browser_v2_click", {"role": "button", "name": "Open script",
                                                "target_id": opener_target["target_id"],
                                                "generation": opener_target["generation"]})
    check("window_open_click_completes", click.get("status") == "completed", f"{click.get('status')}/{a.err_class(click)}")
    popup2, tabs = wait_tab(env, "/popup-script.html")
    check("window_open_with_gesture_opens_a_new_tab", popup2 is not None, f"tabs={len(tabs)}")
    if popup2:
        check("window_open_popup_records_its_opener",
              (popup2.get("opener") or {}).get("target_id") == opener_target["target_id"],
              f"opener={popup2.get('opener')}")
        seen = env.wait_marker("marker-popup-script", popup2["target"], timeout=30)
        check("window_open_popup_is_observable", seen is not None)

    dialogs = env.structured("browser_v2_dialogs")
    recorded = {p.get("url", "").rsplit("/", 1)[-1]: p for p in (dialogs.get("popups") or [])}
    check("gesture_popups_are_recorded_with_their_opener",
          all((recorded.get(n) or {}).get("opener", {}).get("target_id") == opener_target["target_id"]
              for n in ("popup-blank.html", "popup-script.html")), f"popups={dialogs.get('popups')}")

    # ---- closing the opener keeps the popups ------------------------------------------
    env.legacy({"kind": "close_tab"}, first_n)
    deadline = time.time() + 20
    tabs = []
    while time.time() < deadline:
        tabs, _ = env.tabs()
        if not any(tab_num(t) == first_n for t in tabs):
            break
        time.sleep(0.3)
    check("opener_tab_closed", not any(tab_num(t) == first_n for t in tabs), f"tabs={[t['tab_id'] for t in tabs]}")
    survivor = tab_of(tabs, "/popup-blank.html")
    check("closing_the_opener_keeps_the_popup", survivor is not None, f"tabs={[t.get('url') for t in tabs]}")
    if survivor:
        check("popup_keeps_its_recorded_opener_after_close",
              (survivor.get("opener") or {}).get("target_id") == opener_target["target_id"], f"{survivor.get('opener')}")
        seen = env.wait_marker("marker-popup-blank", survivor["target"], timeout=20)
        check("popup_still_observable_after_opener_closed", seen is not None)

    # ---- silent popup is blocked (Chromium's popup blocker drops it before OnBeforePopup, so it is
    # not even recorded: nothing is created and the page is never requested) -----------------------------------------
    n_before = len(tabs)
    out = env.legacy({"kind": "open_tab", "url": f"{base}/silent.html"})
    env.legacy({"kind": "select_tab"}, out.get("tab_id"))
    check("silent_fixture_loaded", env.wait_marker("marker-silent") is not None)
    time.sleep(2.5)
    tabs, _ = env.tabs()
    silent_tab = tab_of(tabs, "/silent.html")
    new_silent = tab_of(tabs, "/popup-silent.html")
    check("silent_window_open_creates_no_tab", silent_tab is not None and new_silent is None and len(tabs) == n_before + 1,
          f"tabs={[t.get('url') for t in tabs]}")
    check("silent_popup_page_never_requested", env_counter(counter, "/popup-silent.html") == 0,
          f"server saw {counter.get('/popup-silent.html')} requests")


def env_counter(counter, path):
    return counter.get(path)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", default=str(DEFAULT_APP))
    ap.add_argument("--evidence", default="/private/tmp/dozer-b01-evidence")
    ap.add_argument("--root", default="/private/tmp/dozer-b01-run")
    args = ap.parse_args()
    app = Path(args.app)
    counter = a.Counter()
    server, base = a.serve(routes(), counter)
    a.h.shutil.rmtree(args.root, ignore_errors=True)
    env = a.Env(app, args.root)
    ok = False
    try:
        with a.gui_lock():
            env.start()
            scenario(env, base, counter)
    finally:
        env.dispose()
        server.shutdown()
        a.h.shutil.rmtree(args.root, ignore_errors=True)
        ok = a.finish(app, args.evidence, {"strings": a.must_contain(app, ["CEF popup tab linked to its opener"])})
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
