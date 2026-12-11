#!/usr/bin/env python3
"""Smoke test of Browser Use v2 on public, login-free websites.

Per site: navigate, observe, viewport screenshot, and where it makes sense one interaction
checked through the page's resulting URL or text. Needs the network; a failure can be the
site's doing, so every failure keeps enough detail to tell the two apart.

Isolated DOZER_STATE_DIR + temporary HOME + mock keychain. Hold /private/tmp/dozer-cef-gui.lock.

    python3 scripts/cef/run-public-sites-smoke.py --app PATH [--evidence DIR] [--only NAME]
"""

import argparse
import base64
import importlib.util
import json
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import _gui_harness as h  # noqa: E402
import _legacy_browser as legacy_browser  # noqa: E402

_spec = importlib.util.spec_from_file_location("broker_acceptance", HERE / "run-broker-acceptance.py")
broker = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(broker)
check, git = broker.check, broker.git

# (name, url, expected url fragment, steps); a step is (tool, args, (kind, expected)).
SITES = [
    ("example", "https://example.com/", "example.com",
     [("browser_v2_click", {"css": "a"}, ("url", "iana.org"))]),
    ("wikipedia", "https://en.wikipedia.org/wiki/Main_Page", "wikipedia.org",
     # Narrow viewports collapse the search box behind a toggle.
     [("browser_v2_click", {"css": "a.search-toggle"}, None),
      ("browser_v2_fill", {"css": "#searchform input[name=search]", "text": "Rust programming language"}, None),
      ("browser_v2_press_key", {"css": "#searchform input[name=search]", "keys": "Enter"}, ("url", "Rust"))]),
    ("github", "https://github.com/rust-lang/rust", "github.com/rust-lang/rust",
     [("browser_v2_click", {"css": "a[data-tab-item=issues]"}, ("url", "/issues"))]),
    ("mdn", "https://developer.mozilla.org/en-US/docs/Web/API", "developer.mozilla.org", []),
    ("hackernews", "https://news.ycombinator.com/", "news.ycombinator.com",
     [("browser_v2_click", {"css": "a[href=newest]"}, ("url", "newest"))]),
    ("httpbin_form", "https://httpbin.org/forms/post", "httpbin.org",
     [("browser_v2_fill", {"css": "input[name=custname]", "text": "smoke"}, None),
      ("browser_v2_check", {"css": "input[value=medium]", "checked": True}, None),
      ("browser_v2_click", {"css": "form button"}, ("text", '"custname": "smoke"'))]),
    ("herokuapp_dropdown", "https://the-internet.herokuapp.com/dropdown", "dropdown",
     [("browser_v2_select", {"css": "#dropdown", "values": ["2"]}, None)]),
    ("herokuapp_dynamic", "https://the-internet.herokuapp.com/dynamic_loading/2", "dynamic_loading",
     [("browser_v2_click", {"css": "#start button"}, ("text", "Hello World!"))]),
    ("react", "https://react.dev/learn", "react.dev", []),
    ("baidu", "https://www.baidu.com/", "baidu.com", []),
    ("bilibili", "https://www.bilibili.com/", "bilibili.com", []),
]


def scenario(env, evidence, only):
    mcp = env.run.open_mcp(timeout=90)

    retried = []  # tools answered with page_not_ready and repeated, as the error asks

    def call(name, args, timeout=45):
        started = time.time()
        try:
            reply = mcp.tool(name, args, timeout)
        except TimeoutError:
            return {"status": "mcp_timeout"}, [], round(time.time() - started, 2)
        body = reply.get("structured") or reply.get("_rpc_error") or {}
        if (body.get("error") or {}).get("class") == "page_not_ready" and time.time() - started < 15:
            retried.append(name)
            time.sleep(0.5)
            return call(name, args, timeout)
        return body, reply.get("content") or [], round(time.time() - started, 2)

    def observe():
        body, _, took = call("browser_v2_observe", {})
        return body, body.get("observation") or {}, took

    def wait_page(kind, expected, seconds=25):
        deadline = time.time() + seconds
        while True:
            _, seen, _ = observe()
            value = seen.get("url", "") if kind == "url" else (seen.get("text") or {}).get("text", "")
            if expected in value or time.time() > deadline:
                return expected in value, seen
            time.sleep(0.5)

    def describe(body):
        error = body.get("error") or {}
        return f"status={body.get('status')} error={error.get('class')} {error.get('message', '')}"

    for name, url, fragment, steps in SITES:
        if only and name != only:
            continue
        started = time.time()
        legacy_browser.browser_use(mcp, {"tab_id": 0, "action": {"kind": "navigate", "url": url}}, 60)
        loaded, seen = wait_page("url", fragment, 40)
        deadline = time.time() + 20
        while loaded and seen.get("loading") and time.time() < deadline:
            time.sleep(0.5)
            _, seen, _ = observe()
        check(f"{name}_navigate", loaded, f"{round(time.time() - started, 1)}s url={seen.get('url')}")
        if not loaded:
            continue

        body, seen, took = observe()
        text = (seen.get("text") or {}).get("text", "")
        check(f"{name}_observe", body.get("status") == "completed" and bool(text),
              f"{describe(body)} {took}s title={seen.get('title')} elements={len(seen.get('elements') or [])} "
              f"frames={len(seen.get('frames') or [])} loading={seen.get('loading')} "
              f"truncated={seen.get('truncated')}")

        body, content, took = call("browser_v2_screenshot", {"capture": "viewport"}, 60)
        image = next((c for c in content if c.get("type") == "image"), None)
        if image:
            (evidence / f"{name}.png").write_bytes(base64.b64decode(image["data"]))
        check(f"{name}_screenshot", body.get("status") == "completed" and image is not None,
              f"{describe(body)} {took}s")

        for index, (tool, args, expect) in enumerate(steps, 1):
            body, _, took = call(tool, args)
            ok, detail = body.get("status") == "completed", f"{describe(body)} {took}s"
            if expect:
                met, seen = wait_page(*expect)
                ok = met
                detail += f" expected {expect[0]}~{expect[1]!r} met={met} url={seen.get('url')}"
            check(f"{name}_step{index}_{tool.removeprefix('browser_v2_')}", ok, detail)
        if retried:
            print(f"NOTE {name}: page_not_ready retries {retried}", flush=True)
            retried.clear()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", required=True)
    ap.add_argument("--evidence", default="/private/tmp/dozer-public-sites-evidence")
    ap.add_argument("--only")
    args = ap.parse_args()
    app, evidence = Path(args.app), Path(args.evidence)
    evidence.mkdir(parents=True, exist_ok=True)
    status, commit = git("status", "--porcelain"), git("rev-parse", "HEAD")

    lock = Path("/private/tmp/dozer-cef-gui.lock")
    lock.mkdir()
    root = Path("/private/tmp/dozer-public-sites-run")
    h.shutil.rmtree(root, ignore_errors=True)
    env = broker.Env(app, root, "")
    try:
        env.prepare()
        env.launch()
        scenario(env, evidence, args.only)
    finally:
        env.dispose()
        h.shutil.rmtree(root, ignore_errors=True)
        lock.rmdir()

    passed = sum(1 for c in broker.checks if c["ok"])
    (evidence / "results.json").write_text(json.dumps(
        {"git_commit": commit, "git_dirty": bool(status), "git_status": status, "app": str(app),
         "passed": passed, "total": len(broker.checks), "checks": broker.checks}, indent=2, ensure_ascii=False))
    print(f"\n{passed}/{len(broker.checks)} passed; evidence {evidence / 'results.json'}")
    sys.exit(0 if passed == len(broker.checks) else 1)


if __name__ == "__main__":
    main()
