#!/usr/bin/env python3
"""CEF engine-unavailable -> retry acceptance (P1 Task 3, Step 5).

Copies a DOZER_CEF=1 bundle, deletes its CEF Framework, launches it with an isolated
DOZER_STATE_DIR / HOME and --use-mock-keychain, and asserts:
  1. no crash, a readable "CEF 初始化失败 ... framework is missing" log line (unavailable state);
  2. MCP browser_v2_targets answers (no target) while unavailable instead of hanging;
  3. a retry while the framework is STILL missing fails again, once (no runtime built);
  4. after restoring the framework, one retry recovers: "CEF 初始化成功" + "CEF target created";
  5. a second retry request after recovery is a no-op (exactly the retries we asked for);
  6. browser_v2_targets lists a target after recovery; graceful quit leaves no residue.

The retry is triggered through DOZER_CEF_AUTOTEST_RETRY_FILE (the panel's Retry button
sends the same `retry_engine` call; synthetic clicks cannot reach iced widgets). What the
panel actually draws is NOT asserted here: see the visual steps in the acceptance notes.

Requires the caller to hold /private/tmp/dozer-cef-gui.lock. Usage:
  run-engine-unavailable-acceptance.py "<bundle.app>" [--out results.json]
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _gui_harness as h  # noqa: E402

RESULTS = []
FRAMEWORK = "Contents/Frameworks/Chromium Embedded Framework.framework"


def check(name, ok, detail=""):
    RESULTS.append({"name": name, "ok": bool(ok), "detail": detail})
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""))
    return ok


def git(*args):
    return subprocess.run(["git", "-C", str(h.REPO), *args], capture_output=True, text=True).stdout.strip()


def count(text, needle):
    return sum(1 for line in text.splitlines() if needle in line)


def newest_source_mtime():
    files = git("ls-files", "crates", "Cargo.toml", "Cargo.lock").splitlines()
    return max((h.REPO / f).stat().st_mtime for f in files if (h.REPO / f).exists())


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("app")
    ap.add_argument("--out")
    args = ap.parse_args()
    src = Path(args.app).resolve()
    scratch = Path(tempfile.mkdtemp(prefix="dozer-unavail-"))
    copy = scratch / "bundle" / src.name
    copy.parent.mkdir()
    subprocess.run(["ditto", str(src), str(copy)], check=True)
    pristine = scratch / "pristine.framework"
    subprocess.run(["ditto", str(copy / FRAMEWORK), str(pristine)], check=True)
    shutil.rmtree(copy / FRAMEWORK)
    check("framework removed from the bundle copy", not (copy / FRAMEWORK).exists())

    retry_file = scratch / "retry-now"
    quit_tool = h.build_quit_tool(scratch / "quit-app")
    run = h.Run(copy, scratch / "run", gui_args=h.gui_app_args("cef"))
    try:
        run.prepare()
        run.fixtures = h.Fixtures(scratch / "fixtures")
        gui = run.launch(extra_env={"DOZER_CEF_AUTOTEST_RETRY_FILE": str(retry_file)})

        saw = h.wait_for(lambda: "CEF 初始化失败" in run.log_text() or gui.poll() is not None, 60)
        text = run.log_text()
        check("GUI alive after the missing framework (unavailable, no abort)", saw and gui.poll() is None, f"rc={gui.returncode}")
        line = next((l for l in text.splitlines() if "CEF 初始化失败" in l), "")
        check("log names the missing framework readably", "framework is missing" in line, line[:240])
        check("init failure logged once (sticky, no per-frame retry loop)", count(text, "CEF 初始化失败") == 1, str(count(text, "CEF 初始化失败")))

        # MCP while unavailable: must answer, not hang/crash.
        mcp_ok = False
        try:
            run.open_mcp(timeout=20)
        except Exception:
            mcp_ok = None  # legacy tab list needs a CEF target; fall back to a bare MCP session
        if run.mcp is None:
            reply = run.uds({"type": "create_session", "name": "shell", "command": "/bin/zsh", "args": [],
                             "cwd": str(run.state / "p1"), "cols": 120, "rows": 40, "project_id": 1})
            session = (reply.get("session") or {}).get("id")
            if session:
                run.mcp = h.Mcp(copy, run.state, run.home, session)
        if run.mcp is not None:
            out = run.mcp.tool("browser_v2_targets", {}, 30)
            body = json.dumps(out.get("structured") or out, ensure_ascii=False)
            mcp_ok = "_rpc_error" not in out
            check("browser_v2_targets answers while unavailable", mcp_ok, body[:300])
            check("no target is listed while unavailable", "target-" not in body and '"target_id"' not in body, body[:300])
        else:
            check("browser_v2_targets answers while unavailable", False, "could not open an MCP session")

        # Retry while the framework is still missing: fails again, exactly one more attempt.
        retry_file.write_text("1")
        h.wait_for(lambda: count(run.log_text(), "CEF 初始化失败") >= 2 or gui.poll() is not None, 30)
        text = run.log_text()
        check("retry with the framework still missing fails again, once",
              count(text, "CEF 初始化失败") == 2 and count(text, "CEF 引擎重试") == 1 and gui.poll() is None,
              f"fail={count(text, 'CEF 初始化失败')} retry={count(text, 'CEF 引擎重试')} rc={gui.returncode}")

        # Fix the install, retry: recovers.
        subprocess.run(["ditto", str(pristine), str(copy / FRAMEWORK)], check=True)
        retry_file.write_text("1")
        up = h.wait_for(lambda: "CEF target created" in run.log_text() or gui.poll() is not None, 120)
        text = run.log_text()
        check("retry after restoring the framework recovers", up and "CEF 初始化成功" in text and gui.poll() is None,
              f"rc={gui.returncode}")
        check("recovery used exactly 2 retries total", count(text, "CEF 引擎重试") == 2, str(count(text, "CEF 引擎重试")))

        # A further retry request while healthy is a no-op.
        retry_file.write_text("1")
        time.sleep(4)
        text = run.log_text()
        check("retry while healthy builds nothing", count(text, "CEF 引擎重试") == 2 and count(text, "CEF autotest: retry requested") == 3,
              f"retry={count(text, 'CEF 引擎重试')} requested={count(text, 'CEF autotest: retry requested')}")

        if run.mcp is not None:
            out = run.mcp.tool("browser_v2_targets", {}, 30)
            body = json.dumps(out.get("structured") or out, ensure_ascii=False)
            check("browser_v2_targets lists a target after recovery", '"target' in body and not out.get("is_error"), body[:400])
        exit_ms = run.quit_graceful(quit_tool)
        check("graceful quit", exit_ms is not None, str(exit_ms))
        time.sleep(2)
        procs = h.owned_by(gui.pid, h.ps_table()) if gui.poll() is None else []
        check("no residue after quit", not [p for p in procs if str(copy) in p["command"]])
    finally:
        run.kill_everything()

    head = git("rev-parse", "--short", "HEAD")
    dirty = bool(git("status", "--porcelain"))
    binary = src / "Contents/MacOS/dozer"
    newer = binary.stat().st_mtime >= newest_source_mtime() if binary.exists() else False
    failed = [r for r in RESULTS if not r["ok"]]
    summary = {"app": str(src), "git_commit": head, "git_dirty": dirty, "binaries_newer_than_sources": newer,
               "app_args": run.gui_args, "results": RESULTS, "failed": len(failed),
               "date": time.strftime("%Y-%m-%d %H:%M:%S")}
    if args.out:
        Path(args.out).write_text(json.dumps(summary, ensure_ascii=False, indent=2))
    print(f"git_commit={head} git_dirty={dirty} binaries_newer_than_sources={newer}")
    print(f"{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
    shutil.rmtree(scratch, ignore_errors=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
