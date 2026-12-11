#!/usr/bin/env python3
"""Real-GUI acceptance for docs/superpowers/plans/2026-12-09-browser-agent-usability.md.

Drives a real Dozer bundle (isolated state dir + temp HOME + loopback fixtures) and
reproduces the 2026-12-09 session: folded/hidden browser panel, a rating-system style
menu of href-less <a> tabs with leading spaces, a wrong name, and a 200-element page.

Checks map to the plan:
  Task 1  a missed locator is element_not_found and lists closest candidates
  Task 2  href-less anchors are links; locator_text and role=link both hit; duplicates
          are ambiguous_target
  Task 3  the MCP observe defaults are visible-only, capped, and report truncated
  Task 4  v1 navigate reaches the engine with the panel visible, and says
          panel_not_visible (not dispatched) when the panel is not on screen
  Task 5  initialize ships the browser playbook

Usage
-----
    python3 scripts/cef/run-browser-agent-usability-acceptance.py
    DOZER_APP="/path/Dozer AI Coder.app" KEEP=1 \
        python3 scripts/cef/run-browser-agent-usability-acceptance.py

Environment: DOZER_APP, DOZER_AGENT_USABILITY_STATE (state root; fixtures/evidence derive
from it), ALLOW_STALE_BINARY=1, KEEP=1.
"""

import json
import os
import shutil
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _gui_harness as h  # noqa: E402
import _legacy_browser as legacy_browser  # noqa: E402
import _v2_accept as a  # noqa: E402

DEFAULT_APP = a.REPO.parent / "target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app"
APP = Path(os.environ.get("DOZER_APP", DEFAULT_APP))
STATE = Path(os.environ.get("DOZER_AGENT_USABILITY_STATE", "/private/tmp/dozer-agent-usability"))
EVIDENCE = STATE / "evidence"

TABS_PAGE = """<!doctype html><meta charset="utf-8"><title>tabs</title><body>
<ul class="tabs">
  <li><a> 模型指标</a></li>
  <li><a> 财务分析</a></li>
  <li><a> 财务分析</a></li>
  <li><a> 项目总览</a></li>
</ul>
<button>Save</button>
<script>
for (const link of document.querySelectorAll('li a')) {
  link.addEventListener('click', () => { document.title = 'clicked-' + link.textContent.trim(); });
}
document.querySelector('button').addEventListener('click', () => { document.title = 'clicked-save'; });
</script>
</body>"""


def big_page():
    buttons = "".join(
        "<button{}>应收账款项下的操作按钮 {}</button>".format(
            "" if n % 5 else ' style="display:none"', n
        )
        for n in range(200)
    )
    return f"<!doctype html><meta charset=\"utf-8\"><title>big</title><body><p>marker-big</p>{buttons}</body>"


def structured_size(value):
    return len(json.dumps(value, ensure_ascii=False).encode())


def result_error(tool_out):
    structured = tool_out.get("structured") or {}
    return (structured.get("error") or {}), structured


def observe(run, args=None, target=None):
    payload = dict(args or {})
    if target:
        payload.update({"target_id": target["target_id"], "generation": target["generation"]})
    return run.mcp.tool("browser_v2_observe", payload, 30).get("structured") or {}


def wait_observe(run, marker, target=None, timeout=45):
    deadline = time.time() + timeout
    while time.time() < deadline:
        seen = observe(run, {}, target)
        if marker in json.dumps(seen, ensure_ascii=False):
            return seen
        time.sleep(0.2)
    return None


def main():
    if not APP.exists():
        raise SystemExit(f"bundle not found: {APP} (build it with scripts/build-macos-app.sh)")
    fresh, age = a.freshness(APP)
    if not fresh and os.environ.get("ALLOW_STALE_BINARY") != "1":
        raise SystemExit(f"bundle is older than its sources: {age}")
    a.check("bundle is fresh for this checkout", fresh, age)
    strings = a.must_contain(APP, ["The browser panel is not on screen"])
    a.check(
        "bundle carries this branch's navigation message",
        all(strings.values()),
        strings,
    )

    with a.gui_lock():
        if STATE.exists():
            shutil.rmtree(STATE)
        STATE.mkdir(parents=True)
        run = h.Run(APP, STATE, gui_args=h.gui_app_args())
        try:
            run.fixtures = h.Fixtures(STATE / "fixtures")
            (STATE / "fixtures" / "tabs.html").write_text(TABS_PAGE)
            (STATE / "fixtures" / "big.html").write_text(big_page())
            base = run.fixtures.base
            run.prepare()

            # ---------------- phase A: panel on screen ------------------------------
            run.launch()
            run.open_mcp()

            # Task 5: the initialize result carries the playbook.
            init = run.mcp.initialize_reply
            playbook = ((init.get("result") or {}).get("instructions") or "")
            a.check(
                "initialize ships the browser playbook",
                "browser_v2_targets" in playbook and "element_not_found" in playbook,
                playbook[:160],
            )

            opened = legacy_browser.browser_use(run.mcp, {
                "action": {"kind": "open_tab", "url": base + "/tabs.html"},
            }, 30).get("structured") or {}
            tab = opened.get("tab_id")
            legacy_browser.browser_use(run.mcp, {"tab_id": tab, "action": {"kind": "select_tab"}}, 15)
            a.check("fixture tab opened", tab is not None, opened)
            a.check(
                "page loaded with the rating-system menu",
                wait_observe(run, "模型指标") is not None,
            )

            # Task 2: href-less anchor, leading space, via locator_text.
            clicked = run.mcp.tool("browser_v2_click", {"locator_text": "模型指标"}, 30)
            after = observe(run)
            a.check(
                "locator_text hits an href-less anchor whose label has a leading space",
                (after.get("observation") or {}).get("title") == "clicked-模型指标",
                {"click": clicked.get("structured"), "title": (after.get("observation") or {}).get("title")},
            )

            # Task 2: role=link + name, exact=true, and duplicate names are ambiguous.
            exact = run.mcp.tool("browser_v2_click", {
                "role": "link", "name": "模型指标", "exact": True,
            }, 30)
            a.check(
                "role=link + name + exact hits the same element",
                ((exact.get("structured") or {}).get("status") == "completed"),
                exact.get("structured"),
            )
            ambiguous = run.mcp.tool("browser_v2_click", {
                "role": "link", "name": "财务分析",
            }, 30)
            error, _ = result_error(ambiguous)
            a.check(
                "a duplicated name is ambiguous_target, not a first-match click",
                error.get("class") == "ambiguous_target",
                error,
            )

            # Task 1: a wrong name is element_not_found with candidates.
            missed = run.mcp.tool("browser_v2_click", {
                "role": "link", "name": "模型指標",
            }, 30)
            error, _ = result_error(missed)
            message = error.get("message") or ""
            a.check(
                "a missed locator reports element_not_found (not target_unavailable)",
                error.get("class") == "element_not_found",
                error,
            )
            a.check(
                "the miss lists closest candidates",
                "closest:" in message and "财务" in message,
                message,
            )

            # Task 3: default observe is bounded and self-describing.
            small = observe(run)
            small_obs = small.get("observation") or {}
            a.check(
                "default observe omits the accessibility tree",
                "accessibility" not in small_obs,
                list(small_obs),
            )
            a.check(
                "default observe returns visible elements only",
                all(el.get("visible") for el in small_obs.get("elements") or []),
                [(el.get("name"), el.get("visible")) for el in small_obs.get("elements") or []],
            )

            # Task 4: v2 navigate exists and moves the page.
            navigated = run.mcp.tool("browser_v2_navigate", {"url": base + "/big.html"}, 60)
            a.check(
                "browser_v2_navigate completes and the page changes",
                (navigated.get("structured") or {}).get("status") == "completed"
                and wait_observe(run, "marker-big") is not None,
                navigated.get("structured"),
            )

            big = observe(run)
            big_obs = big.get("observation") or {}
            truncated = [t for t in big_obs.get("truncated") or [] if t.get("kind") == "elements"]
            a.check(
                "a 200-element page is capped at the MCP default and says so",
                bool(truncated)
                and truncated[0].get("returned") == 120
                and truncated[0].get("total") == 200,
                truncated,
            )
            big_bytes = structured_size(big)
            tighter = observe(run, {"max_elements": 50})
            tighter_obs = tighter.get("observation") or {}
            tighter_bytes = structured_size(tighter)
            a.check(
                "max_elements lowers the cap and the output",
                len(tighter_obs.get("elements") or []) <= 50 and tighter_bytes < big_bytes,
                {"default_bytes": big_bytes, "default_elements": len(big_obs.get("elements") or []),
                 "tight_bytes": tighter_bytes, "tight_elements": len(tighter_obs.get("elements") or [])},
            )

            # Task 4 baseline: v1 navigate with the panel visible still dispatches.
            back = legacy_browser.browser_use(run.mcp, {
                "tab_id": tab,
                "action": {"kind": "navigate", "url": base + "/tabs.html"},
            }, 60).get("structured") or {}
            a.check(
                "v1 navigate with the panel on screen dispatches and reaches the page",
                back.get("status") == "dispatched" and wait_observe(run, "模型指标") is not None,
                back,
            )

            # ---------------- phase B: panel not on screen --------------------------
            run.mcp.close()
            run.mcp = None
            run.gui.kill()
            run.gui.wait(timeout=20)
            # The Web panel is no longer in the left or right pane, so no webview
            # spec exists and the engine never gets a target for the tab.
            layout = run.home / "Library/Application Support/ai.byteboy.dozer/panel_layouts.json"
            layout.write_text(json.dumps({"1": {
                "left_view": "Files", "right_view": "Agent",
                "left_collapsed": False, "right_collapsed": False,
            }}))
            run.launch()

            def tabs_ready(mcp):
                out = legacy_browser.browser_use(mcp, {"action": {"kind": "list_tabs"}}, 8).get("structured")
                return isinstance(out, dict) and "tabs" in out

            run.open_mcp(ready=tabs_ready)

            opened = legacy_browser.browser_use(run.mcp, {
                "action": {"kind": "open_tab", "url": base + "/tabs.html"},
            }, 30).get("structured") or {}
            tab = opened.get("tab_id")
            moved = legacy_browser.browser_use(run.mcp, {
                "tab_id": tab,
                "action": {"kind": "navigate", "url": base + "/big.html"},
            }, 30).get("structured") or {}
            code = (moved.get("error") or {}).get("code")
            a.check(
                "v1 navigate with the panel off screen never reports dispatched",
                moved.get("status") != "dispatched",
                moved,
            )
            a.check(
                "the failure is panel_not_visible with the ask-the-person message",
                code == "panel_not_visible" and "not on screen" in json.dumps(moved, ensure_ascii=False),
                moved,
            )
            listed = legacy_browser.browser_use(run.mcp, {"action": {"kind": "list_tabs"}}, 20).get("structured") or {}
            urls = {t.get("tab_id"): t.get("url") for t in listed.get("tabs") or []}
            a.check(
                "the tab keeps its old URL, so the panel and the engine still agree",
                urls.get(tab, "").endswith("/tabs.html"),
                urls,
            )
            v2 = run.mcp.tool("browser_v2_navigate", {"url": base + "/big.html"}, 30)
            v2_error, v2_structured = result_error(v2)
            a.check(
                "v2 navigate never reports success without an engine target",
                bool(v2.get("_rpc_error")) or v2_structured.get("status") != "completed",
                {"rpc_error": v2.get("_rpc_error"), "structured": v2_structured},
            )
        finally:
            run.dispose(keep=os.environ.get("KEEP") == "1")

    ok = a.finish(APP, EVIDENCE, {
        "plan": "docs/superpowers/plans/2026-12-09-browser-agent-usability.md",
        "app_args": h.gui_app_args(),
    })
    raise SystemExit(0 if ok else 1)


if __name__ == "__main__":
    main()
