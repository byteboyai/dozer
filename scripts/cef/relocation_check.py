#!/usr/bin/env python3
"""A08: relocated, offline launch of a DOZER_CEF=1 bundle (driver for run-relocation-check.sh).

Steps (each prints PASS/FAIL; any FAIL makes the exit status non-zero):
  1. ditto the bundle to ``/private/tmp/dozer 重定位测试/Dozer AI Coder.app`` (space + CJK).
  2. Make the SDK cache unreachable: CEF_PATH/CEF_DIR cleared, HOME is a temp dir, and
     the real cache directories are denied read access by a sandbox-exec profile.
  3. Launch against an isolated DOZER_STATE_DIR with outbound network denied except
     loopback (sandbox-exec). If sandbox-exec cannot host the app (CEF's own helper
     sandbox may conflict) the run is repeated unwrapped and degraded to connection
     sampling with lsof; the report says which mode was used.
  4. Navigate a loopback fixture and read it back; call ``browser_v2_targets`` through
     the bundle's dozer-mcp.
  5. Quit gracefully; assert no residue (same pgrep-style check as check-exit-residue.sh;
     that script comes from the P1 branch, so the check is inlined here).

``--break-framework`` instead deletes the CEF Framework from the relocated copy and asserts
the app neither crashes nor hangs and logs a readable missing-resource error.

Requires the caller to hold /private/tmp/dozer-cef-gui.lock (only one real GUI at a time).
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _gui_harness as h  # noqa: E402

DEST_DIR = Path("/private/tmp/dozer 重定位测试")
RESULTS = []


def check(name, ok, detail=""):
    RESULTS.append({"name": name, "ok": bool(ok), "detail": detail})
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""), flush=True)
    return bool(ok)


def sdk_cache_candidates():
    home = Path.home()
    paths = [home / "Library/Caches/dozer/cef-sdk", home / ".cache/cef", home / ".local/share/cef"]
    for var in ("CEF_PATH", "CEF_DIR", "DOZER_CEF_SDK_CACHE"):
        if os.environ.get(var):
            paths.append(Path(os.environ[var]))
    return [p for p in paths]


def write_profile(path, caches, port):
    deny_files = "\n".join(f'(deny file-read* (subpath "{c}"))' for c in caches)
    path.write_text(
        "(version 1)\n(allow default)\n"
        "(deny network-outbound)\n"
        f'(allow network-outbound (remote ip "localhost:{port}"))\n'
        "(allow network-outbound (remote unix-socket))\n" + deny_files + "\n"
    )


def sandbox_exec_works(profile):
    r = subprocess.run(["sandbox-exec", "-f", str(profile), "/usr/bin/true"], capture_output=True, text=True)
    return r.returncode == 0


def positive_controls(profile, caches, fixture_url):
    """Prove the profile really denies what we claim before trusting the launch under it."""
    r = subprocess.run(["sandbox-exec", "-f", str(profile), "curl", "-sS", "-m", "6", "-o", "/dev/null",
                        "--noproxy", "*", "https://example.com/"], capture_output=True, text=True)
    check("control: direct outbound internet is blocked under the profile", r.returncode != 0, r.stderr[:120])
    # with the machine's own proxy env (a loopback HTTP proxy here) the proxy port must be blocked too
    r = subprocess.run(["sandbox-exec", "-f", str(profile), "curl", "-sS", "-m", "6", "-o", "/dev/null",
                        "https://example.com/"], capture_output=True, text=True)
    check("control: internet through the loopback proxy is blocked under the profile", r.returncode != 0, r.stderr[:120])
    r = subprocess.run(["sandbox-exec", "-f", str(profile), "curl", "-sS", "-m", "6", "-o", "/dev/null",
                        fixture_url], capture_output=True, text=True)
    check("control: loopback fixture is reachable under the profile", r.returncode == 0, r.stderr[:120])
    existing = [c for c in caches if c.exists()]
    if existing:
        probe = next((p for p in existing[0].rglob("*") if p.is_file()), None)
        if probe is not None:
            r = subprocess.run(["sandbox-exec", "-f", str(profile), "/bin/cat", str(probe)],
                               capture_output=True, text=True)
            check("control: SDK cache files are unreadable under the profile", r.returncode != 0, probe.name)


def conn_sample(pids):
    """Non-loopback internet sockets owned by ``pids`` right now."""
    if not pids:
        return []
    out = subprocess.run(["lsof", "-nP", "-i", "-a", "-p", ",".join(str(p) for p in pids)],
                         capture_output=True, text=True).stdout
    bad = []
    for line in out.splitlines()[1:]:
        peers = re.findall(r"->([^\s]+)", line)
        for peer in peers:
            host = peer.rsplit(":", 1)[0].strip("[]")
            if host not in ("127.0.0.1", "::1", "localhost"):
                bad.append(line.strip())
    return bad


def sandbox_hosts_cef(run, profile, extra_env):
    """Launch a throwaway setup under sandbox-exec and see whether CEF actually works there
    (helpers start AND a loopback page loads and reads back through MCP). CEF applies its own
    seatbelt profile in the helpers; whether that survives an outer sandbox-exec is exactly
    what the plan said to find out. Returns (works, detail)."""
    probe = h.Run(run.app, run.root.parent / "probe", gui_args=run.gui_args)
    try:
        probe.prepare()
        gui = probe.launch(extra_env=extra_env, wrapper=("sandbox-exec", "-f", str(profile)))
        helpers = bool(h.wait_for(lambda: any("Dozer CEF Helper" in p["command"]
                                              for p in h.owned_by(gui.pid, h.ps_table())), 45))
        try:
            probe.open_mcp(timeout=45)
            loaded = probe.navigate_and_wait(0, run.fixtures.base + "/index.html", "marker-home", timeout=30)
            return loaded, f"helpers_started={helpers}, page_loaded={loaded}"
        except Exception as error:  # noqa: BLE001
            return False, f"helpers_started={helpers}, mcp/navigation failed: {str(error)[:120]}"
    finally:
        probe.dispose()


class Sampler(threading.Thread):
    """Samples the app's open internet sockets once a second for the whole run."""

    def __init__(self, pid):
        super().__init__(daemon=True)
        self.pid, self.stop_flag, self.bad, self.samples = pid, threading.Event(), [], 0

    def run(self):
        while not self.stop_flag.is_set():
            self.bad += conn_sample([p["pid"] for p in h.owned_by(self.pid, h.ps_table())])
            self.samples += 1
            self.stop_flag.wait(1.0)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("app")
    ap.add_argument("--break-framework", action="store_true")
    ap.add_argument("--mode", choices=["auto", "sandbox", "sample"], default="auto")
    ap.add_argument("--out", help="write the results as JSON here")
    ap.add_argument("--keep", action="store_true")
    args = ap.parse_args()

    src = Path(args.app).resolve()
    if not (src / "Contents/MacOS/dozer").exists():
        sys.exit(f"{src} is not an app bundle")
    scratch = Path(tempfile.mkdtemp(prefix="dozer-reloc-"))
    relocated = DEST_DIR / src.name
    if DEST_DIR.exists():
        shutil.rmtree(DEST_DIR)
    DEST_DIR.mkdir(parents=True)
    subprocess.run(["ditto", str(src), str(relocated)], check=True)
    check("relocated copy exists in a path with a space and CJK", (relocated / "Contents/MacOS/dozer").exists(), str(relocated))

    quit_tool = h.build_quit_tool(scratch / "quit-app")
    run = h.Run(relocated, scratch / "run", gui_args=h.gui_app_args("cef"))
    caches = sdk_cache_candidates()
    # The real cache must not be visible through HOME either (run.home is a temp dir).
    check("temp HOME has no SDK cache", not (run.home / "Library/Caches/dozer/cef-sdk").exists())
    profile = scratch / "offline.sb"
    extra_env = {"CEF_PATH": "", "CEF_DIR": "", "DOZER_CEF_SDK_CACHE": ""}
    mode_used = None
    try:
        run.prepare()
        run.fixtures = h.Fixtures(scratch / "fixtures")
        # Only the fixture's loopback port is reachable: this machine routes the internet
        # through a loopback HTTP proxy, so "any loopback" would not be offline at all.
        write_profile(profile, caches, run.fixtures.port)
        if args.break_framework:
            fw = relocated / "Contents/Frameworks/Chromium Embedded Framework.framework"
            shutil.rmtree(fw)
            check("framework removed from the relocated copy", not fw.exists())
        mode = args.mode
        wrapper = ()
        if mode in ("auto", "sandbox") and sandbox_exec_works(profile):
            positive_controls(profile, caches, run.fixtures.base + "/index.html")
            hosts, detail = (True, "") if args.break_framework else sandbox_hosts_cef(run, profile, extra_env)
            print(f"sandbox-exec hosting probe: {'works' if hosts else 'CONFLICT'} ({detail})")
            if mode == "sandbox":
                check("sandbox-exec can host a working CEF", hosts, detail)
            if hosts:
                wrapper = ("sandbox-exec", "-f", str(profile))
                mode_used = "sandbox-exec (outbound denied except the fixture port; SDK cache read denied)"
        if not wrapper:
            mode_used = ("DEGRADED: sandbox-exec cannot host CEF (helper processes never start under it), "
                         "so offline is evidenced by 1 Hz lsof sampling of every owned process, not by a denied network")
        print(f"offline mode: {mode_used}")
        gui = run.launch(extra_env=extra_env, wrapper=wrapper)
        sampler = Sampler(gui.pid)
        sampler.start()

        if args.break_framework:
            time.sleep(25)
            alive = gui.poll() is None
            text = run.log_text()
            check("app did not crash on a missing framework", alive or gui.returncode == 0, f"rc={gui.returncode}")
            hits = [l for l in text.splitlines() if re.search(r"cef|framework", l, re.I) and re.search(r"warn|error", l, re.I)]
            check("log has a readable CEF-unavailable error", bool(hits), "no matching WARN/ERROR line" if not hits else hits[0][:200])
            if hits:
                print("  log:", hits[0][:240])
            sampler.stop_flag.set()
            exit_ms = run.quit_graceful(quit_tool) if alive else 0
            check("app exits cleanly after the failure", exit_ms is not None)
        else:
            up = h.wait_for(lambda: "CEF target created" in run.log_text() or gui.poll() is not None, 120)
            check("CEF target created", up and gui.poll() is None, f"rc={gui.returncode}")
            if gui.poll() is None:
                run.open_mcp()
                ok = run.navigate_and_wait(0, run.fixtures.base + "/index.html", "marker-home")
                check("loopback fixture navigated and read back", ok)
                targets = run.mcp.tool("browser_v2_targets", {}, 30)
                text = json.dumps(targets.get("structured") or targets, ensure_ascii=False)
                check("browser_v2_targets returns a target", '"target' in text and not targets.get("is_error"), text[:700])
                procs = h.owned_by(gui.pid, h.ps_table())
                gui_group, _ = h.split_groups(procs, relocated)
                helpers = [p for p in gui_group if "Dozer CEF Helper" in p["command"]]
                check("CEF helper processes run from the relocated bundle",
                      bool(helpers) and all(str(relocated) in p["command"] for p in helpers), f"{len(helpers)} helpers")
                time.sleep(5)
                sampler.stop_flag.set()
                sampler.join(5)
                check(f"no non-loopback connections in {sampler.samples} lsof samples (1 Hz, whole run)",
                      not sampler.bad and sampler.samples >= 5, "; ".join(sampler.bad[:2]))
                opened = subprocess.run(["lsof", "-nP", "-p", ",".join(str(p["pid"]) for p in procs)],
                                        capture_output=True, text=True).stdout
                leaked = [c for c in caches if str(c) in opened]
                check("no open file under an SDK cache path", not leaked, str(leaked))
            exit_ms = run.quit_graceful(quit_tool)
            check("graceful quit completes", exit_ms is not None, f"{exit_ms} ms")

        time.sleep(2)
        left = [r for r in h.residue(relocated, run.state) if "dozerd" not in r["command"]]
        daemon_left = [r for r in h.residue(relocated, run.state) if "dozerd" in r["command"]]
        check("no GUI/helper processes left after exit", not left, json.dumps(left)[:300])
        print(f"info: session daemon still running after GUI exit (by design): {len(daemon_left)} process(es)")
    except BaseException as error:  # noqa: BLE001 - report then fall through to cleanup
        check("run completed without an exception", False, repr(error)[:300])
    finally:
        run.dispose(keep=args.keep)
        shutil.rmtree(DEST_DIR, ignore_errors=True)
        if args.keep:
            print(f"KEEP: scratch left at {scratch}")
        else:
            shutil.rmtree(scratch, ignore_errors=True)
        leftover = [r for r in h.residue(relocated, run.state)]
        check("cleanup left nothing running", not leftover, json.dumps(leftover)[:200])

    failed = [r for r in RESULTS if not r["ok"]]
    summary = {"app": str(src), "app_args": run.gui_args, "keychain": "mock password store" if "--use-mock-keychain" in run.gui_args else "default", "mode": mode_used, "break_framework": args.break_framework,
               "results": RESULTS, "failed": len(failed),
               "date": time.strftime("%Y-%m-%d %H:%M:%S"),
               "commit": subprocess.run(["git", "-C", str(h.REPO), "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip()}
    if args.out:
        Path(args.out).write_text(json.dumps(summary, ensure_ascii=False, indent=2))
    print(f"{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
