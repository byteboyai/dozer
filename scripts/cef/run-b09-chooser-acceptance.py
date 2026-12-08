#!/usr/bin/env python3
"""B09 file chooser, permission prompts and the transfer failure paths on a real CEF GUI.

Isolated state, loopback fixture. Drives the MCP tools an agent uses.

* File chooser: an agent click that makes the page open ``<input type=file>`` must not leave a
  native chooser behind and must not hang the target; the page gets a ``cancel`` event, later
  commands work, and the sanctioned route (``browser_v2_upload``, project-rooted) still fills
  the input. A human click outside an agent action is not touched (not automatable: marked
  skipped, covered by the manual step in the acceptance doc).
* Permission prompts (geolocation / notifications / camera): recorded as observed. Camera is
  already denied by CEF. Geolocation and notifications never get a page callback; the host has
  no CDP way to deny them (Browser.setPermission cannot find CEF's per-scope browser context),
  so they are reported as "needs bytehost" and written up in
  docs/superpowers/reviews/2026-12-05-bytehost-needs-file-chooser-and-permissions.md.
* Transfer regressions: upload outside the project / through a symlink / a directory / a
  non-file input / too many files are refused; a small download completes; an in-progress one
  cancels without leaving a complete file.

Usage: python3 scripts/cef/run-b09-chooser-acceptance.py [--app PATH] [--evidence DIR] [--strings S ...]
"""

import argparse
import json
import os
import re
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _v2_accept as a  # noqa: E402

DEFAULT_APP = Path("/private/tmp/dozer-g-target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app")
check = a.check
PAGE = """<!doctype html><title>chooser</title><body><p id=m>marker-chooser</p>
<input type=file id=f aria-label="Pick file">
<button id=pick onclick="document.getElementById('f').click()">Open picker</button>
<button id=fsa onclick="fsa()">Open FSA picker</button>
<button id=geo onclick="geo()">Geo</button> <button id=notif onclick="notif()">Notify</button>
<button id=cam onclick="cam()">Camera</button> <button id=plain onclick="L('plain-click')">Plain</button>
<button id=dl onclick="location.href='/small-download'">Download</button>
<button id=slow onclick="location.href='/slow-download'">Slow</button>
<p id=log>log:</p>
<script>
const L = (s) => { document.getElementById('log').textContent += s + ';'; };
const f = document.getElementById('f');
f.addEventListener('change', () => L('change:' + f.files.length));
f.addEventListener('cancel', () => L('cancel'));
async function fsa() { try { await showOpenFilePicker(); L('fsa-ok'); } catch (e) { L('fsa:' + e.name); } }
function geo() { navigator.geolocation.getCurrentPosition(() => L('geo:granted'), e => L('geo:denied-' + e.code)); }
function notif() { Notification.requestPermission().then(r => L('notif:' + r)); }
async function cam() { try { await navigator.mediaDevices.getUserMedia({video: true}); L('cam:granted'); } catch (e) { L('cam:' + e.name); } }
</script></body>"""


def routes():
    def small(handler):
        body = b"y" * (100 * 1024)
        handler.send_response(200)
        handler.send_header("Content-Type", "application/octet-stream")
        handler.send_header("Content-Disposition", 'attachment; filename="small-b09.bin"')
        handler.send_header("Content-Length", str(len(body)))
        handler.end_headers()
        handler.wfile.write(body)

    def slow(handler):
        size, chunk = 16 * 1024 * 1024, 64 * 1024
        handler.send_response(200)
        handler.send_header("Content-Type", "application/octet-stream")
        handler.send_header("Content-Disposition", 'attachment; filename="slow-b09.bin"')
        handler.send_header("Content-Length", str(size))
        handler.end_headers()
        sent = 0
        while sent < size:
            handler.wfile.write(b"x" * chunk)
            handler.wfile.flush()
            sent += chunk
            time.sleep(0.05)

    return {"/chooser.html": (200, "text/html; charset=utf-8", PAGE), "/small-download": small, "/slow-download": slow}


def page_log(env, target=None, wait_for=None, timeout=6.0):
    """The page's own event log text, polled until ``wait_for`` appears or the timeout passes."""
    deadline = time.time() + timeout
    args = {}
    if target:
        args = {"target_id": target["target_id"], "generation": target["generation"]}
    text = ""
    while time.time() < deadline:
        seen = env.structured("browser_v2_observe", args, 15)
        blob = json.dumps(seen, ensure_ascii=False)
        match = re.search(r'log:[^"\\]*', blob)
        text = match.group(0) if match else ""
        if wait_for and wait_for in text:
            return text
        if not wait_for:
            return text
        time.sleep(0.25)
    return text


WINDOWS_SWIFT = """import CoreGraphics
import Foundation
let pid = Int32(CommandLine.arguments[1])!
let list = (CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]]) ?? []
var rows: [[String: Any]] = []
for w in list where (w[kCGWindowOwnerPID as String] as? Int32) == pid {
    let b = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
    rows.append(["layer": w[kCGWindowLayer as String] ?? 0, "onscreen": w[kCGWindowIsOnscreen as String] ?? false,
                 "w": b["Width"] ?? 0, "h": b["Height"] ?? 0, "name": w[kCGWindowName as String] ?? ""])
}
let data = try! JSONSerialization.data(withJSONObject: rows)
print(String(data: data, encoding: .utf8)!)
"""
_windows_tool = []


def native_windows(pid):
    """Windows (layer, size, onscreen) the GUI process owns right now: a native chooser sheet or
    panel left behind by the engine shows up here as an extra onscreen window."""
    import subprocess
    if not _windows_tool:
        src = Path("/private/tmp/dozer-g-scratch/windows_of_pid.swift")
        src.write_text(WINDOWS_SWIFT)
        out = Path("/private/tmp/dozer-g-scratch/windows_of_pid")
        subprocess.run(["swiftc", "-O", str(src), "-o", str(out)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        _windows_tool.append(out)
    out = subprocess.run([str(_windows_tool[0]), str(pid)], capture_output=True, text=True).stdout
    try:
        return [w for w in json.loads(out) if w.get("onscreen")]
    except ValueError:
        return []


def timed(fn):
    t0 = time.time()
    out = fn()
    return out, round(time.time() - t0, 2)


def brief(result):
    return f"{result.get('status')}/{a.err_class(result)}: {a.err_message(result)[:140]}"


def scenario(env, base):
    root = env.state / "p1"
    (root / "up.txt").write_text("hello upload")
    outside = Path("/private/tmp/dozer-g-scratch/b09-outside.txt")
    outside.parent.mkdir(parents=True, exist_ok=True)
    outside.write_text("outside the project")
    link = root / "escape.txt"
    if link.exists() or link.is_symlink():
        link.unlink()
    os.symlink(outside, link)
    (root / "subdir").mkdir(exist_ok=True)

    first = env.tabs()[0][0]
    n = int(first["tab_id"].split("-")[1])
    env.legacy({"kind": "navigate", "url": f"{base}/chooser.html"}, n)
    check("chooser_fixture_loaded", env.wait_marker("marker-chooser") is not None)
    target = env.active_target()
    ids = {"target_id": target["target_id"], "generation": target["generation"]}
    timings = {}

    # ---------------- native file chooser ------------------------------------------------
    windows_before = native_windows(env.gui.pid)
    click = env.structured("browser_v2_click", {"role": "button", "name": "Open picker", **ids}, 30)
    check("picker_click_completes", click.get("status") == "completed", brief(click))
    log = page_log(env, target, wait_for="cancel", timeout=6)
    timings["picker_log"] = log
    check("agent_opened_chooser_gives_the_page_a_cancel", "cancel;" in log, log)
    check("agent_opened_chooser_selects_nothing", "change:" not in log, log)
    time.sleep(1.0)
    windows_after = native_windows(env.gui.pid)
    timings["windows_before_after"] = [len(windows_before), len(windows_after)]
    timings["windows_after"] = windows_after
    check("no_native_chooser_window_is_left_behind", len(windows_after) <= len(windows_before),
          f"onscreen windows {len(windows_before)} -> {len(windows_after)}: {windows_after}")
    obs, t = timed(lambda: env.structured("browser_v2_observe", ids, 30))
    timings["observe_after_chooser_s"] = t
    check("target_queue_is_not_blocked_by_the_chooser", obs.get("status") == "completed" and t < 5, f"{t}s {brief(obs)}")
    plain = env.structured("browser_v2_click", {"role": "button", "name": "Plain", **ids}, 30)
    check("click_works_after_the_chooser", plain.get("status") == "completed", brief(plain))
    check("page_still_runs_after_the_chooser", "plain-click;" in page_log(env, target, wait_for="plain-click"))

    # the same through the input element itself, twice in a row
    for i in (1, 2):
        click = env.structured("browser_v2_click", {"css": "#f", **ids}, 30)
        check(f"direct_input_click_{i}_completes", click.get("status") == "completed", brief(click))
    log = page_log(env, target, wait_for=None)
    check("repeated_choosers_each_cancel", log.count("cancel;") >= 3, log)

    # the sanctioned route still works
    up = env.structured("browser_v2_upload", {"css": "#f", "files": [str(root / "up.txt")], **ids}, 30)
    check("upload_inside_the_project_completes", up.get("status") == "completed", brief(up))
    check("upload_fires_change_with_one_file", "change:1;" in page_log(env, target, wait_for="change:1"))

    # showOpenFilePicker: informational (does it hang the target?)
    env.structured("browser_v2_click", {"role": "button", "name": "Open FSA picker", **ids}, 30)
    log = page_log(env, target, wait_for="fsa", timeout=5)
    timings["fsa_log"] = log[-120:]
    obs, t = timed(lambda: env.structured("browser_v2_observe", ids, 30))
    check("show_open_file_picker_never_blocks_the_target", obs.get("status") == "completed" and t < 5, f"{t}s page_log_tail={log[-60:]}")

    a.skip("human_click_still_opens_the_native_chooser",
           "needs a real person at the keyboard: the interception is armed only while an agent action runs; verified by manual step")

    # ---------------- permission prompts ----------------------------------------------------
    for name, button, ok_marker in (("geolocation", "Geo", "geo:"), ("notifications", "Notify", "notif:"), ("camera", "Camera", "cam:")):
        env.structured("browser_v2_click", {"role": "button", "name": button, **ids}, 30)
        log = page_log(env, target, wait_for=ok_marker, timeout=5)
        answered = ok_marker in log.split("cancel;")[-1] or (ok_marker in log)
        verdict = [part for part in log.split(";") if part.startswith(ok_marker)]
        timings[f"permission_{name}"] = verdict or "no page callback within 5 s"
        denied = bool(verdict) and all("granted" not in v for v in verdict)
        if denied:
            check(f"permission_{name}_is_denied_for_the_page", True, str(verdict))
        elif verdict:
            check(f"permission_{name}_is_denied_for_the_page", False, f"page was told {verdict}")
        else:
            a.skip(f"permission_{name}_is_denied_for_the_page",
                   "needs bytehost: no page callback within 5 s, the prompt stays pending; CDP Browser.setPermission "
                   "cannot find CEF's per-scope browser context (docs/superpowers/reviews/"
                   "2026-12-05-bytehost-needs-file-chooser-and-permissions.md)")

    # ---------------- transfer failure paths (regression) -------------------------------------
    def refused(name, files, css="#f"):
        raw = env.mcp.tool("browser_v2_upload", {"css": css, "files": files, **ids}, 30)
        out = raw.get("structured") or {}
        rejected = bool(raw.get("is_error")) or raw.get("_rpc_error") is not None or out.get("status") == "failed"
        text = brief(out) if out else str(raw.get("content") or raw)[:200]
        check(name, rejected and out.get("status") != "completed", text)

    refused("upload_outside_the_project_is_refused", [str(outside)])
    refused("upload_through_a_symlink_escape_is_refused", [str(link)])
    refused("upload_of_a_directory_is_refused", [str(root / "subdir")])
    refused("upload_of_a_missing_file_is_refused", [str(root / "does-not-exist.txt")])
    refused("upload_into_a_non_file_input_is_refused", [str(root / "up.txt")], css="#pick")
    refused("upload_of_more_than_eight_files_is_refused", [str(root / "up.txt")] * 9)
    refused("upload_with_no_files_is_refused", [])
    log = page_log(env, target, wait_for=None)
    check("refused_uploads_changed_nothing", log.count("change:") == 1, log)

    env.structured("browser_v2_click", {"role": "button", "name": "Download", **ids}, 30)
    deadline = time.time() + 20
    done = None
    while time.time() < deadline and not done:
        for d in env.structured("browser_v2_downloads").get("downloads") or []:
            if d.get("suggested_name") == "small-b09.bin" and d.get("state") == "completed":
                done = d
        time.sleep(0.3)
    check("small_download_completes", done is not None, str(done))
    if done:
        path = Path(done.get("path") or "")
        check("completed_download_is_on_disk_and_not_executable",
              path.exists() and path.stat().st_size == 100 * 1024 and not os.access(path, os.X_OK), str(path))

    env.structured("browser_v2_click", {"role": "button", "name": "Slow", **ids}, 30)
    deadline = time.time() + 20
    started = None
    while time.time() < deadline and not started:
        for d in env.structured("browser_v2_downloads").get("downloads") or []:
            if d.get("suggested_name") == "slow-b09.bin" and d.get("state") == "in_progress" and d.get("received_bytes", 0) > 0:
                started = d
        time.sleep(0.3)
    check("slow_download_is_in_progress", started is not None, str(started))
    if started:
        out = env.structured("browser_v2_cancel_download", {"download_id": started["download_id"]}, 30)
        check("cancel_download_completes", out.get("status") == "completed", brief(out))
        deadline = time.time() + 15
        final = None
        while time.time() < deadline and not final:
            for d in env.structured("browser_v2_downloads").get("downloads") or []:
                if d.get("download_id") == started["download_id"] and d.get("state") == "canceled":
                    final = d
            time.sleep(0.3)
        check("download_reaches_canceled", final is not None, str(final))
        if final and final.get("path"):
            p = Path(final["path"])
            check("canceled_download_leaves_no_complete_file",
                  (not p.exists()) or p.stat().st_size < final.get("total_bytes", 1), f"{p} exists={p.exists()}")
    return timings


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", default=str(DEFAULT_APP))
    ap.add_argument("--evidence", default="/private/tmp/dozer-b09-chooser-evidence")
    ap.add_argument("--root", default="/private/tmp/dozer-b09-chooser-run")
    ap.add_argument("--strings", nargs="*", default=[])
    ap.add_argument("--log-grep", default="", help="copy GUI log lines containing this text into the evidence")
    args = ap.parse_args()
    app = Path(args.app)
    counter = a.Counter()
    server, base = a.serve(routes(), counter)
    a.h.shutil.rmtree(args.root, ignore_errors=True)
    env = a.Env(app, args.root)
    timings = {}
    try:
        with a.gui_lock():
            env.start()
            timings = scenario(env, base) or {}
            if args.log_grep:
                timings["gui_log"] = [line[-400:] for line in env.run.log_text().splitlines() if args.log_grep in line][-60:]
    finally:
        env.dispose()
        server.shutdown()
        a.h.shutil.rmtree(args.root, ignore_errors=True)
        ok = a.finish(app, args.evidence, {"timings": timings, "strings": a.must_contain(app, args.strings)})
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
