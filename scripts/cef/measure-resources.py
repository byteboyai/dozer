#!/usr/bin/env python3
"""A10 / T0: collect size, start-up, memory, CPU, process-count, exit and profile numbers.

    measure-resources.py --app <App.app> --label <cef|webkit> --out run.json
    measure-resources.py --aggregate a.json b.json c.json --out median.json
    measure-resources.py --self-check

One run per invocation (the caller repeats it and aggregates with --aggregate, which takes
the per-key median). Each run uses an isolated DOZER_STATE_DIR and a temporary HOME, a
loopback fixture server (no real sites), and the AppKit graceful quit (same path as Cmd+Q).

Definitions (identical for both labels, so only the browser engine differs):
  cold_start_ms   process launch -> the fixture page's marker observed through dozer-mcp
                  (includes the MCP bring-up, which is the same on both builds). "Cold" means a
                  fresh state directory; the OS file cache cannot be purged without root, so
                  the first run after a build is not a true cold-disk start.
  warm_start_ms   the same measurement for an immediate second launch on the same state.
  rss_mb / cpu_idle_pct / process_count
                  GUI + browser-engine processes: ppid descendants plus whatever macOS
                  attributes to the GUI as responsible process (WebKit's XPC services hang off
                  launchd, so the parent chain alone would miss them). The session daemon
                  (dozerd and its PTY shells) is reported separately as daemon_*.
                  CPU is the difference of accumulated CPU seconds over a fixed window, not
                  ps's decaying %cpu. 1 tab and 5 tabs are each measured after a settle period.
  WebKit attribution (DOZER_MEASURE_WEBKIT_ATTRIBUTION, label webkit only):
                  `heuristic` (default) counts every WebKit XPC service that appeared after launch,
                  which can include other apps' services. `environment` keeps only the services
                  whose launchd environment has this run's temporary HOME (`launchctl print pid/N`;
                  XPC services inherit the launching app's environment), so the user's own running
                  Dozer and other WebKit apps are excluded. NOTE: macOS's responsible-pid and
                  bundle-id tricks do NOT work here (the services are attributed to the user's
                  already-running installed Dozer even for a copy with another CFBundleIdentifier).
  engine_all      every counted engine process with its own CPU/RSS, so attribution can be audited.
  exit_ms         AppKit terminate -> GUI process gone.
  residue         processes of this run still alive 2 s after exit (the daemon excluded: it
                  outlives the GUI by design and is cleaned up by the harness).

Requires the caller to hold /private/tmp/dozer-cef-gui.lock.
"""

import argparse
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _gui_harness as h  # noqa: E402
import _legacy_browser as legacy_browser  # noqa: E402

SETTLE_S = 30
WINDOW_S = 15


def webkit_home_is(pid, home):
    out = subprocess.run(["launchctl", "print", f"pid/{pid}"], capture_output=True, text=True).stdout
    marker = f"{Path(home).parent.parent.name}/run/home"
    return any(line.strip().startswith("HOME =>") and marker in line for line in out.splitlines())


def usage_window(run, label, app, seconds):
    """CPU seconds consumed over ``seconds`` plus the RSS at the end, per process group."""
    gui_pid = run.gui.pid

    def snapshot():
        rows = h.ps_table()
        procs = h.owned_by(gui_pid, rows)
        engine, daemon = h.split_groups(procs, app)
        if label == "webkit" and os.environ.get("DOZER_MEASURE_WEBKIT_ATTRIBUTION", "heuristic") == "environment":
            # WebKit XPC services inherit the launching app's environment (HOME) in launchd, so
            # `launchctl print pid/N` identifies the ones that belong to THIS run's temp HOME,
            # and nothing started by other apps (the user's own Dozer, browsers) is counted.
            seen = {p["pid"] for p in engine}
            engine = engine + [r for r in h.new_webkit_xpc(rows, run.pre_pids)
                               if r["pid"] not in seen and webkit_home_is(r["pid"], run.home)]
        elif label == "webkit" and os.environ.get("DOZER_MEASURE_WEBKIT_ATTRIBUTION", "heuristic") == "heuristic":
            # WebKit's XPC services are not descendants and not attributed to this GUI (see
            # new_webkit_xpc), so add the ones that appeared after launch.
            seen = {p["pid"] for p in engine}
            engine = engine + [r for r in h.new_webkit_xpc(rows, run.pre_pids) if r["pid"] not in seen]
        return engine, daemon

    e1, d1 = snapshot()
    load0 = os.getloadavg()
    t1 = time.monotonic()
    time.sleep(seconds)
    e2, d2 = snapshot()
    wall = time.monotonic() - t1
    stats = {"engine": group_stats(e1, e2, wall), "daemon": group_stats(d1, d2, wall),
             "loadavg_before_after": [round(load0[0], 2), round(os.getloadavg()[0], 2)]}
    # per-process breakdown (top 4 by CPU) so a heuristic group can be audited by eye
    prev = {p["pid"]: p["cpu_s"] for p in e1}
    top = sorted(e2, key=lambda p: -(p["cpu_s"] - prev.get(p["pid"], 0.0)))[:4]
    stats["engine_all"] = [{"pid": p["pid"], "cmd": p["command"].split("/")[-1][:48],
                            "cpu_pct": round(100 * (p["cpu_s"] - prev.get(p["pid"], 0.0)) / wall, 1),
                            "rss_mb": round(p["rss_kb"] / 1024, 1)} for p in e2]
    stats["engine_top"] = [{"pid": p["pid"], "cmd": p["command"].split("/")[-1][:48],
                            "cpu_pct": round(100 * (p["cpu_s"] - prev.get(p["pid"], 0.0)) / wall, 1),
                            "rss_mb": round(p["rss_kb"] / 1024, 1)} for p in top]
    return stats


def group_stats(before, after, wall):
    prev = {p["pid"]: p["cpu_s"] for p in before}
    cpu_s = sum(max(0.0, p["cpu_s"] - prev.get(p["pid"], 0.0)) for p in after)
    return {"count": len(after), "rss_mb": round(sum(p["rss_kb"] for p in after) / 1024, 1),
            "cpu_pct": round(100 * cpu_s / wall, 2)}


def measure_launch(run, label, base, marker_wait=45):
    t0 = time.monotonic()
    run.launch()
    run.open_mcp()
    mcp_ready = (time.monotonic() - t0) * 1000
    ok = run.navigate_and_wait(0, base + "/index.html", "marker-home", timeout=marker_wait)
    ms = (time.monotonic() - t0) * 1000
    return (round(ms) if ok else None), round(mcp_ready)


def one_run(app, label, scratch, quit_tool):
    result = {"label": label, "app": str(app)}
    app_bytes = h.dir_bytes(app)
    result["bundle_bytes"] = app_bytes
    zip_path = scratch / "bundle.zip"
    subprocess.run(["ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", str(app), str(zip_path)], check=True)
    result["zip_bytes"] = zip_path.stat().st_size
    zip_path.unlink()
    fw = app / "Contents/Frameworks"
    result["cef_bytes"] = h.dir_bytes(fw) if fw.exists() else 0

    run = h.Run(app, scratch / "run", gui_args=h.gui_app_args(label))
    result["app_args"] = run.gui_args
    result["keychain"] = "mock password store" if "--use-mock-keychain" in run.gui_args else "default"
    try:
        run.prepare()
        run.fixtures = h.Fixtures(scratch / "fixtures")
        base = run.fixtures.base
        data_dirs = lambda: {  # noqa: E731
            "state_data_bytes": h.dir_bytes(run.state) - h.dir_bytes(run.state / "logs") - h.dir_bytes(run.state / "p1"),
            "home_library_bytes": h.dir_bytes(run.home / "Library"),
        }
        result["profile_initial"] = data_dirs()

        cold, mcp_ready = measure_launch(run, label, base)
        result["cold_start_ms"], result["cold_mcp_ready_ms"] = cold, mcp_ready
        if cold is None:
            result["error"] = "first page never observed"
            return result
        gui_pid = run.gui.pid

        time.sleep(SETTLE_S)
        w = usage_window(run, label, app, WINDOW_S)
        result["tabs_1"] = w
        for i, page in enumerate(("p2", "p3", "p4", "p5"), start=2):
            tab = run.open_tab_and_wait(f"{base}/{page}.html", f"marker-{page}")
            if tab is None:
                result.setdefault("warnings", []).append(f"tab for {page} not observed")
        time.sleep(SETTLE_S)
        w = usage_window(run, label, app, WINDOW_S)
        result["tabs_5"] = w
        result["tabs_5"]["tabs_listed"] = len(run.tool("browser_use", {"action": {"kind": "list_tabs"}}).get("tabs") or [])

        run.navigate_and_wait(0, base + "/storage.html", "marker-storage")
        time.sleep(3)
        result["profile_after_login"] = data_dirs()

        exit_ms = run.quit_graceful(quit_tool)
        result["exit_ms"] = exit_ms
        time.sleep(2)
        result["residue"] = [r for r in h.residue(app, run.state) if "dozerd" not in r["command"]]
        result["daemon_after_exit"] = len([r for r in h.residue(app, run.state) if "dozerd" in r["command"]])
        run.kill_everything_keep_fixtures = None

        # warm start: same state, immediately again
        run.fixtures = run.fixtures or h.Fixtures(scratch / "fixtures")
        warm, warm_mcp = measure_launch(run, label, base)
        result["warm_start_ms"], result["warm_mcp_ready_ms"] = warm, warm_mcp
        exit2 = run.quit_graceful(quit_tool)
        result["exit_ms_second"] = exit2
        time.sleep(2)
        result["residue_second"] = [r for r in h.residue(app, run.state) if "dozerd" not in r["command"]]
    finally:
        run.dispose()
        result["cleanup_left"] = h.residue(app, run.state)
    return result


def aggregate(paths):
    runs = [json.loads(Path(p).read_text()) for p in paths]

    def merge(values):
        if all(isinstance(v, dict) for v in values):
            keys = set().union(*values)
            return {k: merge([v[k] for v in values if k in v]) for k in sorted(keys)}
        nums = [v for v in values if isinstance(v, (int, float)) and not isinstance(v, bool)]
        if nums and len(nums) == len(values):
            return {"median": statistics.median(nums), "min": min(nums), "max": max(nums), "n": len(nums)}
        return values if len(set(map(json.dumps, values))) > 1 else values[0]

    out = merge(runs)
    out["runs"] = len(runs)
    return out


def self_check():
    """Offline check of the process-tree, CPU-window and residue logic against fake processes."""
    import signal
    failures = []

    def expect(name, ok):
        print(("PASS " if ok else "FAIL ") + name)
        if not ok:
            failures.append(name)

    marker = f"dozer-selfcheck-{os.getpid()}"
    # parent -> {idle child, busy child}
    parent = subprocess.Popen([sys.executable, "-c",
        "import subprocess,sys,time\n"
        f"idle=subprocess.Popen(['sleep','60'])\n"
        f"busy=subprocess.Popen([sys.executable,'-c','while True: pass','user-data-dir={marker}'])\n"
        "time.sleep(60)", marker])
    try:
        time.sleep(1.5)
        rows = h.ps_table()
        owned = h.owned_by(parent.pid, rows, responsible=None)
        expect("owned_by finds the parent and both children", len(owned) == 3)
        group = h.sum_usage(owned)
        expect("sum_usage counts 3 processes", group["count"] == 3)
        expect("sum_usage rss is the sum of the parts", abs(group["rss_mb"] - round(sum(p["rss_kb"] for p in owned) / 1024, 1)) < 0.2)
        # the daemon split: pretend the parent is a dozerd root
        fake_app = Path("/nonexistent/App.app")
        eng, dae = h.split_groups(owned, fake_app)
        expect("split_groups keeps everything in the engine group when no dozerd is present", len(eng) == 3 and not dae)

        before = h.owned_by(parent.pid, h.ps_table(), responsible=None)
        t = time.monotonic()
        time.sleep(3)
        after = h.owned_by(parent.pid, h.ps_table(), responsible=None)
        stats = group_stats(before, after, time.monotonic() - t)
        expect(f"cpu window sees the busy child (~100%, got {stats['cpu_pct']})", 60 <= stats["cpu_pct"] <= 140)

        expect("residue() finds a process carrying the run marker", any(marker in r["command"] for r in h.residue(fake_app, Path(marker))))
    finally:
        for pid in [p["pid"] for p in h.owned_by(parent.pid, h.ps_table(), responsible=None)]:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
    time.sleep(0.5)
    expect("residue() no longer reports the killed marker process", not any(
        f"user-data-dir={marker}" in r["command"] for r in h.residue(Path("/nonexistent/App.app"), Path(marker))))

    agg = aggregate_fixture()
    expect("aggregate takes per-key medians", agg["tabs_1"]["engine"]["rss_mb"]["median"] == 200 and agg["cold_start_ms"]["median"] == 2000)
    return 1 if failures else 0


def aggregate_fixture():
    with tempfile.TemporaryDirectory() as d:
        paths = []
        for i, (rss, cold) in enumerate(((100, 1000), (200, 2000), (900, 3000))):
            p = Path(d) / f"{i}.json"
            p.write_text(json.dumps({"cold_start_ms": cold, "tabs_1": {"engine": {"rss_mb": rss}}, "label": "x"}))
            paths.append(p)
        return aggregate(paths)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app")
    ap.add_argument("--label", choices=["cef", "webkit"])
    ap.add_argument("--out")
    ap.add_argument("--aggregate", nargs="+")
    ap.add_argument("--self-check", action="store_true")
    args = ap.parse_args()

    if args.self_check:
        sys.exit(self_check())
    if args.aggregate:
        data = aggregate(args.aggregate)
        text = json.dumps(data, ensure_ascii=False, indent=2)
        if args.out:
            Path(args.out).write_text(text)
        print(text)
        return
    if not (args.app and args.label and args.out):
        ap.error("--app, --label and --out are required for a measurement run")

    app = Path(args.app).resolve()
    scratch = Path(tempfile.mkdtemp(prefix="dozer-measure-"))
    try:
        quit_tool = h.build_quit_tool(scratch / "quit-app")
        result = one_run(app, args.label, scratch, quit_tool)
    finally:
        import shutil
        shutil.rmtree(scratch, ignore_errors=True)
    result["date"] = time.strftime("%Y-%m-%d %H:%M:%S")
    result["commit"] = subprocess.run(["git", "-C", str(h.REPO), "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip()
    result["git_dirty"] = bool(subprocess.run(["git", "-C", str(h.REPO), "status", "--porcelain"], capture_output=True, text=True).stdout.strip())
    Path(args.out).write_text(json.dumps(result, ensure_ascii=False, indent=2))
    print(json.dumps(result, ensure_ascii=False, indent=2))
    sys.exit(0 if not result.get("error") else 1)


if __name__ == "__main__":
    main()
