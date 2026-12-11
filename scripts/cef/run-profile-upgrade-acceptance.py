#!/usr/bin/env python3
"""Old bundle -> new bundle profile continuity (P5 Task 4, Step 5).

Usage:
  run-profile-upgrade-acceptance.py "<OLD.app>" "<NEW.app>" [--out results.json]

Both bundles are DOZER_CEF=1 builds from SEPARATE CARGO_TARGET_DIRs (a shared target dir
produced mixed bundles on 2026-12-04, so the script checks the artefacts by `strings`):
the old one must NOT contain the profile-marker code, the new one must.

Flow, one isolated DOZER_STATE_DIR/HOME, --use-mock-keychain, loopback "protected page" fixture
(a cookie set by /login decides what /protected says):
  1. OLD bundle logs in, quits gracefully.
  2. NEW bundle starts on the same state: still logged in, marker `profiles/.dozer-profile.json`
     written (format 1), `Cookies` file under a profile dir, no "Cannot create profile at path".
  3. OLD bundle starts on the upgraded state again (new -> old). Recorded, NOT asserted as safe:
     the old build has no marker logic, so it cannot be protected; rollback = restore the
     pre-upgrade profile backup. We only assert the old build leaves the marker untouched.
  4. Marker rewritten to format 99: NEW bundle must show the unavailable state (log line, no
     crash) and leave the marker byte-for-byte untouched.

Requires the caller to hold /private/tmp/dozer-cef-gui.lock.
"""

import argparse
import json
import plistlib
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _gui_harness as h  # noqa: E402
import _legacy_browser as legacy_browser  # noqa: E402

RESULTS = []
MARKER_NAME = ".dozer-profile.json"


def check(name, ok, detail=""):
    RESULTS.append({"name": name, "ok": bool(ok), "detail": detail})
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""))
    return ok


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        cookie = self.headers.get("Cookie", "")
        headers = []
        if self.path.startswith("/login"):
            headers.append(("Set-Cookie", "dozer_sid=logged-in-42; Max-Age=86400; Path=/"))
            body = "<title>login</title><p>login-page</p>"
        elif self.path.startswith("/protected"):
            ok = "dozer_sid=logged-in-42" in cookie
            body = f"<title>protected</title><p>{'STATE-LOGGED-IN' if ok else 'STATE-LOGGED-OUT'}</p>"
        else:
            body = "<title>x</title>"
        data = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        for k, v in headers:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)


def strings_has(binary, needle):
    out = subprocess.run(["strings", "-a", str(binary)], capture_output=True, text=True).stdout
    return needle in out


def plist_version(app):
    return plistlib.loads((app / "Contents/Info.plist").read_bytes()).get("CFBundleShortVersionString")


def git(*args):
    return subprocess.run(["git", "-C", str(h.REPO), *args], capture_output=True, text=True).stdout.strip()


def stop_daemon(app):
    """The session daemon outlives the GUI by design; an upgrade replaces it, so end the
    previous bundle's daemon before the next bundle starts on the same state."""
    for row in h.ps_table():
        if f"{app}/Contents/MacOS/dozerd" in row["command"]:
            subprocess.run(["kill", str(row["pid"])], check=False)
    time.sleep(1.5)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("old")
    ap.add_argument("new")
    ap.add_argument("--out")
    args = ap.parse_args()
    old, new = Path(args.old).resolve(), Path(args.new).resolve()

    check("old bundle lacks the profile-marker code (strings)", not strings_has(old / "Contents/MacOS/dozer", MARKER_NAME))
    check("new bundle has the profile-marker code (strings)", strings_has(new / "Contents/MacOS/dozer", MARKER_NAME))
    ov, nv = plist_version(old), plist_version(new)
    print(f"old Info.plist version {ov}, new {nv}")

    scratch = Path(tempfile.mkdtemp(prefix="dozer-profup-"))
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    quit_tool = h.build_quit_tool(scratch / "quit-app")
    run = h.Run(old, scratch / "run", gui_args=h.gui_app_args("cef"))
    marker = run.state / "browser/cef/profiles" / MARKER_NAME

    def browse(app, expect, tag):
        run.app = app
        gui = run.launch()
        ok = h.wait_for(lambda: "CEF target created" in run.log_text() or gui.poll() is not None, 120)
        if not ok or gui.poll() is not None:
            check(f"{tag}: GUI up with a CEF target", False, f"rc={gui.returncode}")
            return None
        run.open_mcp()
        tab = run.open_tab_and_wait(base + "/protected", "STATE-")
        seen = None
        if tab is not None:
            out = legacy_browser.browser_use(run.mcp, {"tab_id": tab, "action": {"kind": "observe"}}, 15)
            body = json.dumps(out.get("structured") or {}, ensure_ascii=False)
            seen = "STATE-LOGGED-IN" if "STATE-LOGGED-IN" in body else "STATE-LOGGED-OUT" if "STATE-LOGGED-OUT" in body else None
        check(f"{tag}: protected page shows {expect}", seen == expect, f"saw {seen}")
        return tab

    try:
        run.prepare()

        # 1. OLD logs in.
        run.app = old
        gui = run.launch()
        h.wait_for(lambda: "CEF target created" in run.log_text() or gui.poll() is not None, 120)
        run.open_mcp()
        tab = run.open_tab_and_wait(base + "/login", "login-page")
        check("old: login page loaded", tab is not None)
        tab2 = run.open_tab_and_wait(base + "/protected", "STATE-LOGGED-IN")
        check("old: logged in (cookie set)", tab2 is not None)
        check("old: no marker written by the old build", not marker.exists())
        check("old: graceful quit", run.quit_graceful(quit_tool) is not None)
        time.sleep(2)
        stop_daemon(old)
        logs_old = run.log_text()

        # 2. NEW on the same state.
        browse(new, "STATE-LOGGED-IN", "new after old")
        text = run.log_text()
        check("new: marker written with format 1", marker.exists() and json.loads(marker.read_text()).get("format") == 1,
              marker.read_text() if marker.exists() else "missing")
        cookies = list((run.state / "browser/cef/profiles").glob("*/Cookies")) + list((run.state / "browser/cef/profiles").glob("*/*/Cookies"))
        check("new: a profile Cookies file exists (not off-the-record)", bool(cookies), str([str(c.relative_to(run.state)) for c in cookies]))
        check("new: log has no 'Cannot create profile at path'", "Cannot create profile at path" not in text and "Cannot create profile at path" not in logs_old)
        chromium_log = run.state / "logs/dozer-cef.log"
        if chromium_log.exists():
            check("new: dozer-cef.log has no 'Cannot create profile at path'", "Cannot create profile at path" not in chromium_log.read_text(errors="replace"))
        check("new: graceful quit", run.quit_graceful(quit_tool) is not None)
        time.sleep(2)
        stop_daemon(new)

        # 3. new -> old: record only.
        marker_before = marker.read_text()
        run.app = old
        gui = run.launch()
        h.wait_for(lambda: "CEF target created" in run.log_text() or gui.poll() is not None, 120)
        run.open_mcp()
        tab = run.open_tab_and_wait(base + "/protected", "STATE-")
        out = legacy_browser.browser_use(run.mcp, {"tab_id": tab, "action": {"kind": "observe"}}, 15) if tab is not None else {}
        body = json.dumps(out.get("structured") or {}, ensure_ascii=False)
        print("  new->old observation (not asserted):", "STATE-LOGGED-IN" if "STATE-LOGGED-IN" in body else "other")
        check("old on upgraded state: marker untouched (old build is blind to it - KNOWN LIMITATION)", marker.read_text() == marker_before)
        check("old: graceful quit", run.quit_graceful(quit_tool) is not None)
        time.sleep(2)
        stop_daemon(old)

        # 4. NEW refuses a newer-format profile.
        newer = json.dumps({"format": 99, "cef_version": "999.0.0", "written_by": "9.9.9"})
        marker.write_text(newer)
        before = run.log_text()
        run.app = new
        gui = run.launch()
        h.wait_for(lambda: run.log_text().count("CEF 初始化失败") > before.count("CEF 初始化失败") or gui.poll() is not None, 90)
        after = run.log_text()
        line = next((l for l in after.splitlines()[::-1] if "CEF 初始化失败" in l), "")
        check("new: newer-format profile -> unavailable, GUI alive", "newer Dozer" in line and gui.poll() is None, f"rc={gui.returncode} {line[:200]}")
        check("new: newer-format marker left byte-for-byte untouched", marker.read_text() == newer and not (marker.parent / (MARKER_NAME + ".bak")).exists())
        check("new: graceful quit", run.quit_graceful(quit_tool) is not None)
    finally:
        run.kill_everything()
        server.shutdown()

    failed = [r for r in RESULTS if not r["ok"]]
    summary = {"old": str(old), "old_version": ov, "new": str(new), "new_version": nv,
               "git_commit": git("rev-parse", "--short", "HEAD"), "git_dirty": bool(git("status", "--porcelain")),
               "binaries_newer_than_sources": (new / "Contents/MacOS/dozer").stat().st_mtime
               >= max((h.REPO / f).stat().st_mtime for f in git("ls-files", "crates", "Cargo.toml", "Cargo.lock").splitlines() if (h.REPO / f).exists()),
               "results": RESULTS, "failed": len(failed), "date": time.strftime("%Y-%m-%d %H:%M:%S")}
    if args.out:
        Path(args.out).write_text(json.dumps(summary, ensure_ascii=False, indent=2))
    print(f"git_commit={summary['git_commit']} git_dirty={summary['git_dirty']} binaries_newer_than_sources={summary['binaries_newer_than_sources']}")
    print(f"{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
    shutil.rmtree(scratch, ignore_errors=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
