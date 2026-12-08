#!/usr/bin/env python3
"""Can a hidden page receive Browser Use input? (background-project plan, Task 1).

A non-selected tab of the same project is a hidden page, and v2 tools already reach it with
an explicit target, so it answers the question without any product change. Every action is
checked through the page's own report of what happened, not through the tool's status.

Isolated DOZER_STATE_DIR + temporary HOME + mock keychain. Hold /private/tmp/dozer-cef-gui.lock.

    python3 scripts/cef/run-hidden-input-acceptance.py --app PATH [--evidence DIR]
"""

import argparse
import importlib.util
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import _gui_harness as h  # noqa: E402

_spec = importlib.util.spec_from_file_location("broker_acceptance", HERE / "run-broker-acceptance.py")
broker = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(broker)
check, git = broker.check, broker.git

PAGE = """<!doctype html><meta charset="utf-8"><title>hidden</title><body style="margin:0">
<button id="b">hit</button><input id="f"><input id="t"><input id="k">
<select id="s"><option value="a">a</option><option value="b">b</option></select>
<div id="src" style="width:60px;height:40px;background:#888">src</div>
<div id="dst" style="width:60px;height:40px;background:#ccc">dst</div>
<button id="later">later</button>
<p id="out">marker-hidden</p><p id="raf">raf-pending</p><p id="timer">timer-pending</p>
<div style="height:3000px"></div>
<script>
let clicks=0, keys='', drag='none', down=false;
const show=()=>{out.textContent=`marker-hidden clicks=${clicks} f=${f.value} t=${t.value} keys=${keys} s=${s.value} drag=${drag} y=${Math.round(scrollY)} vis=${document.visibilityState}`};
b.onclick=()=>{clicks++;show()};
[f,t,s].forEach(e=>{e.oninput=show;e.onchange=show});
k.onkeydown=e=>{keys+=e.key;show()};
src.onpointerdown=()=>{down=true};
document.addEventListener('pointerup',e=>{if(down){drag=e.target.id||'other';down=false;show()}},true);
addEventListener('scroll',show);
document.addEventListener('visibilitychange',show);
later.onclick=()=>{requestAnimationFrame(()=>{raf.textContent='raf-done'});setTimeout(()=>{timer.textContent='timer-done'},500)};
show();
</script>"""


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):  # noqa: N802
        body = (PAGE if self.path.startswith("/hidden") else "<!doctype html><p>marker-front</p>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def scenario(env, base):
    mcp = env.run.open_mcp(timeout=90)
    check("setup_fixture_page_loaded", env.navigate(mcp, 0, f"{base}/hidden.html", "marker-hidden"))
    hidden = env.first_target(1)
    front = env.run.open_tab_and_wait(f"{base}/front.html", "marker-front")
    check("setup_second_tab_in_front", front is not None and front != 0, f"front={front}")
    at = {"target_id": hidden["target_id"], "generation": hidden["generation"]}

    def call(name, args, timeout=40):
        started = time.time()
        reply = mcp.tool(name, {**args, **at}, timeout)
        body = reply.get("structured") or reply.get("_rpc_error") or {}
        return body, round(time.time() - started, 2)

    def page_text():
        body, _ = call("browser_v2_observe", {})
        return ((body.get("observation") or {}).get("text") or {}).get("text", "")

    def act(label, name, args, expect):
        body, took = call(name, args)
        deadline = time.time() + 5
        text = page_text()
        while expect not in text and time.time() < deadline:
            time.sleep(0.2)
            text = page_text()
        line = next((l for l in text.splitlines() if l.startswith("marker-hidden")), text[:200])
        check(label, body.get("status") == "completed" and expect in text,
              f"status={body.get('status')} error={(body.get('error') or {}).get('class')} {took}s page={line}")

    check("observe_hidden_page", "marker-hidden" in page_text(), page_text()[:200])
    # The first request starts rendering the page off screen, so it reports itself visible.
    act("click", "browser_v2_click", {"css": "#b"}, "vis=visible")
    act("click_counted", "browser_v2_hover", {"css": "#b"}, "clicks=1")
    act("fill", "browser_v2_fill", {"css": "#f", "text": "filled"}, "f=filled")
    act("type", "browser_v2_type", {"css": "#t", "text": "typed"}, "t=typed")
    act("press_key", "browser_v2_press_key", {"css": "#k", "keys": "x"}, "keys=x")
    act("select", "browser_v2_select", {"css": "#s", "values": ["b"]}, "s=b")
    act("drag", "browser_v2_drag", {"from_css": "#src", "to_css": "#dst"}, "drag=dst")
    act("timers", "browser_v2_click", {"css": "#later"}, "timer-done")
    body, took = call("browser_v2_wait", {"condition": "text_contains", "css": "#raf", "text": "raf-done",
                                          "timeout_ms": 5000})
    check("animation_frame_runs", body.get("status") == "completed", f"status={body.get('status')} {took}s")
    act("scroll", "browser_v2_scroll", {"y": 400}, "y=400")
    body, _ = call("browser_v2_screenshot", {})
    refused = "target_unavailable" in json.dumps(body)
    check("hidden_capture_still_refused", refused, json.dumps(body)[:200])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", required=True)
    ap.add_argument("--evidence", default="/private/tmp/dozer-hidden-input-evidence")
    args = ap.parse_args()
    app, evidence = Path(args.app), Path(args.evidence)
    evidence.mkdir(parents=True, exist_ok=True)
    status, commit = git("status", "--porcelain"), git("rev-parse", "HEAD")

    http = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=http.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{http.server_address[1]}"
    root = Path("/private/tmp/dozer-hidden-input-run")
    h.shutil.rmtree(root, ignore_errors=True)
    env = broker.Env(app, root, base)
    env.prepare()
    try:
        env.launch()
        scenario(env, base)
    finally:
        env.dispose()
        http.shutdown()
        h.shutil.rmtree(root, ignore_errors=True)

    passed = sum(1 for c in broker.checks if c["ok"])
    (evidence / "results.json").write_text(json.dumps(
        {"git_commit": commit, "git_dirty": bool(status), "git_status": status, "app": str(app),
         "passed": passed, "total": len(broker.checks), "checks": broker.checks}, indent=2, ensure_ascii=False))
    print(f"\n{passed}/{len(broker.checks)} passed; evidence {evidence / 'results.json'}")
    sys.exit(0 if passed == len(broker.checks) else 1)


if __name__ == "__main__":
    main()
