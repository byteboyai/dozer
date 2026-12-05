#!/usr/bin/env python3
"""B08 dialog-pending queue release + B07 capture after park / over the size limit.

Real CEF GUI, isolated state (temp HOME + DOZER_STATE_DIR, ``--use-mock-keychain``), loopback
fixture with request counters. Every timing is recorded in ``results.json`` (``timings``) so the
first run doubles as the baseline measurement.

B08 (a JS dialog blocks the renderer; nothing the page does can answer a CDP command):
  * observe / click / fill / screenshot (viewport and full-page) sent while an ``alert`` is
    pending: each must return a failed result within its budget, the message must say a dialog
    is blocking the page, and no page side effect may happen;
  * ``browser_v2_dialogs`` stays answerable;
  * after the dialog is answered, the same target serves observe/click/capture again;
  * the same after the runtime's 30 s auto-cancel (nobody answers).
B07:
  * a screenshot of a parked (background) tab reads back that tab's real pixels (solid colour
    checked), or fails with a clear ``target_unavailable``;
  * a full-page capture of a very tall page either completes within the 8 MiB budget or is
    refused with a stated reason, never an over-limit artifact on disk.

Usage: python3 scripts/cef/run-b07-b08-queue-acceptance.py [--app PATH] [--evidence DIR] [--skip-auto-cancel]
"""

import argparse
import json
import struct
import sys
import time
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _v2_accept as a  # noqa: E402

DEFAULT_APP = Path("/private/tmp/dozer-g-target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app")
check = a.check
SCREENSHOT_CAP = 8 * 1024 * 1024
TALL_HEIGHTS = (4000, 8000, 12000, 60000)
BUDGET_S = 12.0  # generous ceiling: the product budgets are 1-3 s, the request deadline is 10 s


HIT_LOG = []


def hit_route(counter):
    def route(handler):
        HIT_LOG.append(round(time.time(), 2))
        handler.send_response(204)
        handler.end_headers()
    return route


def routes(counter):
    r = {
        "/dialog.html": a.html(
            "dialog",
            "<p id=m>marker-dialog-ready</p>"
            "<button id=alert onclick=\"setTimeout(()=>{alert('hold');"
            "document.getElementById('m').textContent='marker-after-alert'},50)\">Show alert</button> "
            "<button id=hit onclick=\"fetch('/hit/click').then(()=>document.getElementById('m').textContent='marker-hit')\">Hit</button> "
            "<input id=name aria-label=Name>"),
        "/hit/click": hit_route(counter),
        "/red.html": a.html("red", "<style>html,body{margin:0;background:#ff0000;height:100%}</style><p>marker-red</p>"),
        "/green.html": a.html("green", "<style>html,body{margin:0;background:#00ff00;height:100%}</style><p>marker-green</p>"),
        "/blue.html": a.html("blue", "<style>html,body{margin:0;background:#0000ff;height:100%}</style><p>marker-blue</p>"),
    }
    for height in TALL_HEIGHTS:
        r[f"/tall{height}.html"] = a.html(
            f"tall {height}", "<style>html,body{margin:0}</style><p>marker-tall</p>"
            f"<div style='height:{height}px;background:linear-gradient(#f00,#00f)'></div>")
    return r


def png_info(path):
    """(width, height, pixel(x,y)) for an 8-bit non-interlaced RGB/RGBA PNG."""
    data = Path(path).read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    pos, idat, width = 8, b"", 0
    height = 0
    ctype = 6
    while pos < len(data):
        length, kind = struct.unpack(">I4s", data[pos:pos + 8])
        chunk = data[pos + 8:pos + 8 + length]
        if kind == b"IHDR":
            width, height, depth, ctype, _, _, interlace = struct.unpack(">IIBBBBB", chunk)
            assert depth == 8 and interlace == 0 and ctype in (2, 6), (depth, ctype, interlace)
        elif kind == b"IDAT":
            idat += chunk
        pos += 12 + length
    bpp = 4 if ctype == 6 else 3
    raw = zlib.decompress(idat)
    stride = width * bpp
    rows, prev = [], bytearray(stride)
    for y in range(height):
        base = y * (stride + 1)
        f = raw[base]
        line = bytearray(raw[base + 1:base + 1 + stride])
        for i in range(stride):
            left = line[i - bpp] if i >= bpp else 0
            up = prev[i]
            ul = prev[i - bpp] if i >= bpp else 0
            if f == 1:
                line[i] = (line[i] + left) & 255
            elif f == 2:
                line[i] = (line[i] + up) & 255
            elif f == 3:
                line[i] = (line[i] + ((left + up) >> 1)) & 255
            elif f == 4:
                p = left + up - ul
                pa, pb, pc = abs(p - left), abs(p - up), abs(p - ul)
                pred = left if pa <= pb and pa <= pc else (up if pb <= pc else ul)
                line[i] = (line[i] + pred) & 255
        rows.append(line)
        prev = line

    def pixel(x, y):
        return tuple(rows[y][x * bpp:x * bpp + 3])

    return width, height, pixel


def artifact_path(env, capture):
    rel = capture.get("artifact", "")
    matches = list(env.state.glob(f"**/{Path(rel).name}")) if rel else []
    return matches[0] if matches else None


def timed(fn):
    t0 = time.time()
    out = fn()
    return out, round(time.time() - t0, 2)


def brief(result):
    return f"{result.get('status')}/{a.err_class(result)}: {a.err_message(result)[:120]}"


def mentions_dialog(result):
    return "dialog" in a.err_message(result).lower()


def open_dialog(env, timings, label):
    """Click Show alert and wait until the dialog is pending."""
    click = env.structured("browser_v2_click", {"role": "button", "name": "Show alert"})
    deadline = time.time() + 15
    pending = []
    while time.time() < deadline:
        pending = env.structured("browser_v2_dialogs").get("dialogs") or []
        if pending:
            break
        time.sleep(0.15)
    return click, pending


def scenario(env, base, counter, timings, skip_auto):
    env.legacy({"kind": "navigate", "url": f"{base}/dialog.html"}, int(env.tabs()[0][0]["tab_id"].split("-")[1]))
    check("dialog_fixture_loaded", env.wait_marker("marker-dialog-ready") is not None)
    target = env.active_target()
    ids = {"target_id": target["target_id"], "generation": target["generation"]}

    # ---------------- B08: commands while the dialog is pending -----------------------
    click, pending = open_dialog(env, timings, "first")
    check("alert_becomes_pending", len(pending) == 1, f"click={click.get('status')} pending={len(pending)}")
    if not pending:
        return
    dialog_id = pending[0]["dialog_id"]
    hits0 = counter.get("/hit/click")

    def mark(name):
        timings.setdefault("marks", {})[name] = round(time.time(), 2)

    mark("dialog_pending")
    mark("observe")
    observe, t = timed(lambda: env.structured("browser_v2_observe", ids, 60))
    timings["observe_during_dialog_s"] = t
    timings["observe_during_dialog"] = brief(observe)
    check("observe_during_dialog_fails_within_budget", observe.get("status") != "completed" and t < BUDGET_S,
          f"{t}s {brief(observe)}")
    check("observe_during_dialog_names_the_dialog", mentions_dialog(observe), brief(observe))

    mark("click_during")
    click2, t = timed(lambda: env.structured("browser_v2_click", {"role": "button", "name": "Hit", **ids}, 60))
    timings["click_during_dialog_s"] = t
    timings["click_during_dialog"] = brief(click2)
    check("click_during_dialog_fails_within_budget", click2.get("status") != "completed" and t < BUDGET_S,
          f"{t}s {brief(click2)}")
    check("click_during_dialog_names_the_dialog", mentions_dialog(click2), brief(click2))

    mark("fill")
    fill, t = timed(lambda: env.structured("browser_v2_fill", {"role": "textbox", "name": "Name", "text": "x", **ids}, 60))
    timings["fill_during_dialog_s"] = t
    timings["fill_during_dialog"] = brief(fill)
    check("fill_during_dialog_fails_within_budget", fill.get("status") != "completed" and t < BUDGET_S,
          f"{t}s {brief(fill)}")

    mark("viewport_capture")
    shot, t = timed(lambda: env.structured("browser_v2_screenshot", {"capture": "viewport", **ids}, 60))
    timings["viewport_capture_during_dialog_s"] = t
    timings["viewport_capture_during_dialog"] = brief(shot)
    check("viewport_capture_during_dialog_returns_within_budget", t < BUDGET_S, f"{t}s {brief(shot)}")
    check("viewport_capture_during_dialog_names_the_dialog_if_it_fails",
          shot.get("status") == "completed" or mentions_dialog(shot), brief(shot))

    mark("full_capture")
    full, t = timed(lambda: env.structured("browser_v2_screenshot", {"capture": "full_page", **ids}, 60))
    timings["full_page_capture_during_dialog_s"] = t
    timings["full_page_capture_during_dialog"] = brief(full)
    check("full_page_capture_during_dialog_returns_within_budget", t < BUDGET_S, f"{t}s {brief(full)}")

    lst, t = timed(lambda: env.structured("browser_v2_dialogs"))
    check("dialog_list_stays_answerable", len(lst.get("dialogs") or []) == 1 and t < 3, f"{t}s")
    check("no_page_side_effect_while_blocked", counter.get("/hit/click") == hits0,
          f"hit requests {hits0}->{counter.get('/hit/click')}")

    answered = env.structured("browser_v2_dialog", {"dialog_id": dialog_id, "accept": True})
    check("dialog_answer_completes", answered.get("status") == "completed", brief(answered))
    seen, t = timed(lambda: env.wait_marker("marker-after-alert", timeout=20))
    timings["observe_after_answer_s"] = t
    check("queue_recovers_after_dialog_is_handled", seen is not None, f"{t}s")
    mark("click_after_recovery")
    ok_click = env.structured("browser_v2_click", {"role": "button", "name": "Hit", **ids}, 60)
    check("click_works_after_dialog_handled", ok_click.get("status") == "completed", brief(ok_click))
    deadline = time.time() + 10
    while time.time() < deadline and counter.get("/hit/click") <= hits0:
        time.sleep(0.2)
    check("click_after_recovery_lands_exactly_once", counter.get("/hit/click") == hits0 + 1,
          f"hit requests {hits0}->{counter.get('/hit/click')}")
    ok_shot = env.structured("browser_v2_screenshot", {"capture": "viewport", **ids}, 60)
    check("capture_works_after_dialog_handled", ok_shot.get("status") == "completed", brief(ok_shot))

    # ---------------- B08: auto-cancel recovery -----------------------------------------
    if skip_auto:
        a.skip("queue_recovers_after_dialog_auto_cancel", "--skip-auto-cancel")
    else:
        env.legacy({"kind": "navigate", "url": f"{base}/dialog.html"}, int(env.tabs()[0][0]["tab_id"].split("-")[1]))
        env.wait_marker("marker-dialog-ready")
        click, pending = open_dialog(env, timings, "auto")
        check("second_alert_becomes_pending", len(pending) == 1)
        t0 = time.time()
        gone = None
        while time.time() - t0 < 60:
            now = env.structured("browser_v2_dialogs").get("dialogs") or []
            if not now:
                gone = time.time() - t0
                break
            time.sleep(1)
        timings["auto_cancel_after_s"] = round(gone, 1) if gone else None
        check("unanswered_dialog_is_auto_cancelled", gone is not None and 25 <= gone <= 45, f"{gone}")
        seen = env.wait_marker("marker-after-alert", timeout=20)
        check("queue_recovers_after_dialog_auto_cancel", seen is not None)
        post = env.structured("browser_v2_click", {"role": "button", "name": "Hit", **ids}, 60)
        check("click_works_after_auto_cancel", post.get("status") == "completed", brief(post))

    # ---------------- B07: capture after park ---------------------------------------------
    first = env.tabs()[0][0]
    first_n = int(first["tab_id"].split("-")[1])
    env.legacy({"kind": "navigate", "url": f"{base}/red.html"}, first_n)
    check("red_page_loaded", env.wait_marker("marker-red") is not None)
    out = env.legacy({"kind": "open_tab", "url": f"{base}/blue.html"})
    blue_n = out.get("tab_id")
    env.legacy({"kind": "select_tab"}, blue_n)
    check("blue_page_loaded", env.wait_marker("marker-blue") is not None)
    env.legacy({"kind": "select_tab"}, first_n)  # blue is now the parked tab (was shown, then hidden)
    time.sleep(1.5)

    def tab(n):
        return next((t for t in env.tabs()[0] if t["tab_id"] == f"tab-{n}"), None)

    def centre_of(tab_entry):
        bt = tab_entry["target"]
        shot = env.structured("browser_v2_screenshot", {"capture": "viewport", "target_id": bt["target_id"],
                                                        "generation": bt["generation"]}, 60)
        if shot.get("status") != "completed":
            return shot, None
        width, height, pixel = png_info(artifact_path(env, shot["capture"]))
        return shot, pixel(width // 2, height // 2)

    def colour_ok(rgb, want):
        r, g, b = rgb
        return {"red": r > 200 and g < 60 and b < 60, "green": g > 200 and r < 60 and b < 60,
                "blue": b > 200 and r < 60 and g < 60}[want]

    def park_check(name, tab_entry, want):
        shot, rgb = centre_of(tab_entry)
        if rgb is not None:
            timings[f"{name}_centre"] = list(rgb)
            check(name, colour_ok(rgb, want), f"expected {want}, centre={rgb}")
        else:
            check(name, a.err_class(shot) == "target_unavailable" and bool(a.err_message(shot)),
                  f"refused: {brief(shot)}")

    blue_tab = tab(blue_n)
    check("parked_tab_is_listed_and_inactive", blue_tab is not None and not blue_tab.get("active"), str(blue_tab))
    if blue_tab:
        park_check("capture_after_park_reads_back_or_fails_clearly", blue_tab, "blue")
        # A tab that was never shown (opened in the background).
        out = env.legacy({"kind": "open_tab", "url": f"{base}/green.html"})
        green_n = out.get("tab_id")
        time.sleep(2.0)
        green_tab = tab(green_n)
        check("background_tab_is_listed", green_tab is not None, str(green_tab))
        if green_tab:
            park_check("capture_of_a_never_shown_tab_reads_back_or_fails_clearly", green_tab, "green")
        # Unparking restores the original pixels too.
        env.legacy({"kind": "select_tab"}, blue_n)
        time.sleep(1.5)
        park_check("capture_after_unpark_reads_back_the_unparked_page", tab(blue_n), "blue")
        env.legacy({"kind": "select_tab"}, first_n)
        time.sleep(1.0)
        park_check("capture_of_the_active_page_reads_back", tab(first_n), "red")
    timings["surface_visible_log"] = [line[-90:] for line in env.run.log_text().splitlines() if "surface visible" in line][-12:]

    # ---------------- B07: tall full-page captures ---------------------------------------
    for height in TALL_HEIGHTS:
        env.legacy({"kind": "navigate", "url": f"{base}/tall{height}.html"}, first_n)
        check(f"tall_{height}_page_loaded", env.wait_marker("marker-tall", timeout=30) is not None)
        time.sleep(0.5)
        before = {p.name for p in env.state.glob("**/screenshots/*")}
        shot, t = timed(lambda: env.structured("browser_v2_screenshot", {"capture": "full_page"}, 120))
        timings[f"tall_{height}_s"] = t
        timings[f"tall_{height}"] = brief(shot)
        new_files = [p for p in env.state.glob("**/screenshots/*") if p.name not in before]
        if shot.get("status") == "completed":
            cap = shot.get("capture") or {}
            timings[f"tall_{height}_dims"] = [cap.get("width"), cap.get("height"), cap.get("bytes")]
            check(f"full_page_{height}_completes_within_the_byte_budget",
                  cap.get("bytes", 0) <= SCREENSHOT_CAP and all(p.stat().st_size <= SCREENSHOT_CAP for p in new_files),
                  f"{cap.get('width')}x{cap.get('height')} {cap.get('bytes')}B in {t}s truncated={cap.get('truncated')}")
        else:
            msg = a.err_message(shot).lower()
            check(f"full_page_{height}_over_limit_is_refused_with_the_reason",
                  t < 30 and ("pixel" in msg or "too large" in msg or "limit" in msg or "bytes" in msg)
                  and not any(p.suffix in (".png", ".jpg") for p in new_files),
                  f"{t}s {brief(shot)} files={[p.name for p in new_files]}")
        check(f"no_partial_artifact_after_the_{height}_capture",
              not any(p.suffix == ".part" for p in env.state.glob("**/screenshots/*")))
        after = env.structured("browser_v2_observe", {}, 30)
        check(f"target_still_usable_after_the_{height}_capture", after.get("status") == "completed", brief(after))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", default=str(DEFAULT_APP))
    ap.add_argument("--evidence", default="/private/tmp/dozer-b07-b08-evidence")
    ap.add_argument("--root", default="/private/tmp/dozer-b07-b08-run")
    ap.add_argument("--skip-auto-cancel", action="store_true")
    ap.add_argument("--strings", nargs="*", default=[])
    args = ap.parse_args()
    app = Path(args.app)
    counter = a.Counter()
    server, base = a.serve(routes(counter), counter)
    a.h.shutil.rmtree(args.root, ignore_errors=True)
    env = a.Env(app, args.root)
    timings = {"hit_log": HIT_LOG}
    try:
        with a.gui_lock():
            env.start()
            scenario(env, base, counter, timings, args.skip_auto_cancel)
    finally:
        env.dispose()
        server.shutdown()
        a.h.shutil.rmtree(args.root, ignore_errors=True)
        ok = a.finish(app, args.evidence, {"timings": timings, "strings": a.must_contain(app, args.strings)})
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
