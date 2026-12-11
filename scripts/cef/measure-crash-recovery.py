#!/usr/bin/env python3
"""A10: browser crash recovery and exit residue on a real CEF GUI.

    measure-crash-recovery.py --app <App.app> --out result.json [--rounds 3]

Isolated DOZER_STATE_DIR + temporary HOME + --use-mock-keychain, loopback fixture, AppKit
graceful quit. The renderer helper of THIS run is SIGKILLed by pid (never by name); then:
  fail_fast_ms   kill -> a v2 observe answers with a non-completed status
  recovery_ms    kill -> the same tab shows the marker again after a reload
After the rounds the GUI quits gracefully and scripts/cef/check-exit-residue.sh is run with
DOZER_RESIDUE_PATTERN restricted to THIS bundle's path (the user's own installed Dozer must
not be reported as residue). The session daemon outliving the GUI is by design; it is
killed by the harness and the script is run a second time.

Requires the caller to hold /private/tmp/dozer-cef-gui.lock.
"""
import argparse
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _gui_harness as h  # noqa: E402
import _legacy_browser as legacy_browser  # noqa: E402

RESIDUE_SH = h.REPO / "scripts/cef/check-exit-residue.sh"


def renderer_pids(run):
    rows = h.ps_table()
    return [r["pid"] for r in h.owned_by(run.gui.pid, rows, responsible=None) if "--type=renderer" in r["command"]]


def residue_script(app):
    pattern = re.escape(str(app)) + r"/Contents/MacOS/(dozer|dozerd)$|" + re.escape(str(app)) + r"/Contents/Frameworks/.*/Contents/MacOS/Dozer CEF Helper"
    env = dict(os.environ, DOZER_RESIDUE_PATTERN=pattern)
    p = subprocess.run(["bash", str(RESIDUE_SH)], env=env, capture_output=True, text=True)
    return {"rc": p.returncode, "out": p.stdout.strip()[:400]}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--rounds", type=int, default=3)
    args = ap.parse_args()
    app = Path(args.app).resolve()
    scratch = Path(tempfile.mkdtemp(prefix="dozer-crash-"))
    result = {"app": str(app), "rounds": []}
    run = h.Run(app, scratch / "run", gui_args=h.gui_app_args("cef"))
    result["app_args"] = run.gui_args
    try:
        quit_tool = h.build_quit_tool(scratch / "quit-app")
        run.prepare()
        run.fixtures = h.Fixtures(scratch / "fixtures")
        base = run.fixtures.base
        run.launch()
        run.open_mcp()
        assert run.navigate_and_wait(0, base + "/index.html", "marker-home", timeout=45), "first page never observed"
        for i in range(args.rounds):
            pids = renderer_pids(run)
            t0 = time.monotonic()
            for pid in pids:
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            rec = {"killed_pids": pids}
            first = None
            while time.monotonic() - t0 < 20:
                out = run.tool("browser_v2_observe", {}, 30)
                if out.get("status") != "completed":
                    first = out
                    rec["fail_fast_ms"] = round((time.monotonic() - t0) * 1000)
                    rec["fail_class"] = ((first.get("error") or {}).get("class")) or str(first.get("status"))
                    break
                time.sleep(0.1)
            # reload the same tab until the marker is back
            ok = False
            deadline = time.monotonic() + 45
            while time.monotonic() < deadline:
                legacy_browser.browser_use(run.mcp, {"tab_id": 0, "action": {"kind": "reload"}}, 30)
                end = time.monotonic() + 4
                while time.monotonic() < end:
                    seen = legacy_browser.browser_use(run.mcp, {"tab_id": 0, "action": {"kind": "observe"}}, 15)
                    if "marker-home" in json.dumps(seen.get("structured") or {}, ensure_ascii=False):
                        ok = True
                        break
                    time.sleep(0.15)
                if ok:
                    break
            rec["recovered"] = ok
            rec["recovery_ms"] = round((time.monotonic() - t0) * 1000) if ok else None
            rec["gui_alive"] = run.gui.poll() is None
            rec["renderer_pids_after"] = renderer_pids(run)
            result["rounds"].append(rec)
            time.sleep(2)
        result["exit_ms"] = run.quit_graceful(quit_tool)
        time.sleep(2)
        result["residue_after_quit_harness"] = [r for r in h.residue(app, run.state) if "dozerd" not in r["command"]]
        result["residue_script_after_quit"] = residue_script(app)
        result["daemon_after_exit"] = len([r for r in h.residue(app, run.state) if "dozerd" in r["command"]])
    except BaseException as error:  # evidence even on failure
        result["error"] = repr(error)
    finally:
        run.dispose()
        time.sleep(1)
        result["residue_script_after_cleanup"] = residue_script(app)
    result["date"] = time.strftime("%Y-%m-%d %H:%M:%S")
    result["commit"] = subprocess.run(["git", "-C", str(h.REPO), "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip()
    result["git_dirty"] = bool(subprocess.run(["git", "-C", str(h.REPO), "status", "--porcelain"], capture_output=True, text=True).stdout.strip())
    Path(args.out).write_text(json.dumps(result, ensure_ascii=False, indent=2))
    print(json.dumps(result, ensure_ascii=False, indent=2))
    sys.exit(1 if result.get("error") else 0)


if __name__ == "__main__":
    main()
