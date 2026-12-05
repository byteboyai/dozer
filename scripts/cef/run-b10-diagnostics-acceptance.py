#!/usr/bin/env python3
"""B10 diagnostics acceptance: request summaries, time filter, dedupe, redaction.

Real CEF GUI, isolated state, loopback fixture. The page emits console messages (one of
them twice in the same tick on purpose), a thrown error, a 200, a 404, a slow 200 and a
request that carries secrets in its URL, headers, cookie and body. Everything is read back
through the MCP tool ``browser_v2_diagnostics`` (what an agent calls).

Asserted:
  * request records carry ``status`` / ``duration_ms`` / ``resource_type``;
  * ``since_ms`` / ``until_ms`` (closed-open ``[since, until)``, same clock as ``at_ms``);
  * a console message is counted once although CEF reports it through both
    ``Runtime.consoleAPICalled`` and ``Log.entryAdded``; a message the page really logs
    twice is still counted twice;
  * 50 entries per page, newest first, ``truncated``, ``dropped`` once the 256-entry ring is full;
  * no header/cookie/body value and no URL credential or token reaches the MCP output;
  * the old kind filters keep working.
Not automated here (marked skipped): reading diagnostics of a *background project's* target
(needs a second project opened by hand, same limitation as the P3 broker check).

Usage: python3 scripts/cef/run-b10-diagnostics-acceptance.py [--app PATH] [--evidence DIR] [--strings S ...]
"""

import argparse
import json
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _v2_accept as a  # noqa: E402

DEFAULT_APP = Path("/private/tmp/dozer-g-target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app")
check = a.check
SECRETS = ["SECRET-BEARER-123", "SECRET-COOKIE-456", "SECRET-HEADER-789", "SECRET-BODY-000", "u:p@", "token=abc", "frag-secret"]


def routes(base_ref):
    def secret_api(handler):
        body = b"SECRET-BODY-000"
        handler.send_response(500)
        handler.send_header("Content-Type", "text/plain")
        handler.send_header("X-Secret", "SECRET-HEADER-789")
        handler.send_header("Set-Cookie", "sid=SECRET-COOKIE-456; Path=/")
        handler.send_header("Content-Length", str(len(body)))
        handler.end_headers()
        handler.wfile.write(body)

    def slow(handler):
        time.sleep(1.6)
        body = b"slow"
        handler.send_response(200)
        handler.send_header("Content-Type", "text/plain")
        handler.send_header("Content-Length", str(len(body)))
        handler.end_headers()
        handler.wfile.write(body)

    def missing(handler):
        body = b"nope"
        handler.send_response(404)
        handler.send_header("Content-Type", "text/plain")
        handler.send_header("Content-Length", str(len(body)))
        handler.end_headers()
        handler.wfile.write(body)

    page = """<!doctype html><title>diag</title><body><p id=m>marker-diag</p>
<button id=burst onclick="burst(300)">Burst</button>
<button id=late onclick="late()">Late</button>
<script>
console.log('b10-once-marker');
console.log('b10-twice-marker'); console.log('b10-twice-marker');
console.warn('b10-warn-marker');
setTimeout(() => { throw new Error('b10-page-error'); }, 50);
fetch('/ok.txt').then(r => r.text());
fetch('/missing.txt').then(r => r.text());
fetch('/slow.txt').then(r => r.text());
fetch('/secret-api?token=abc&keep=1', {headers: {Authorization: 'Bearer SECRET-BEARER-123'}, credentials: 'include'}).then(r => r.text());
const img = new Image(); img.src = 'http://u:p@' + location.host + '/img.png?token=abc#frag-secret';
function burst(n) { for (let i = 0; i < n; i++) console.log('b10-bulk-' + i); }
function late() { console.log('b10-late-marker'); fetch('/late.txt?x=1').then(r => r.text()); }
</script></body>"""
    return {
        "/diag.html": (200, "text/html; charset=utf-8", page),
        "/ok.txt": (200, "text/plain", "ok"),
        "/late.txt": (200, "text/plain", "late"),
        "/missing.txt": missing,
        "/slow.txt": slow,
        "/secret-api": secret_api,
    }


def all_entries(env, target, kind=None, **extra):
    """Every page of diagnostics, newest first, plus the first page's envelope."""
    entries, first, page = [], None, 0
    while True:
        args = {"target_id": target["target_id"], "generation": target["generation"], "page": page, **extra}
        if kind:
            args["kind"] = kind
        out = env.structured("browser_v2_diagnostics", args, 30)
        diag = out.get("diagnostics") or {}
        if first is None:
            first = out
        entries += diag.get("entries") or []
        if not diag.get("truncated") or page > 10:
            return entries, first
        page += 1


def scenario(env, base):
    first = env.tabs()[0][0]
    n = int(first["tab_id"].split("-")[1])
    env.legacy({"kind": "navigate", "url": f"{base}/diag.html"}, n)
    check("diag_fixture_loaded", env.wait_marker("marker-diag") is not None)
    time.sleep(3.5)  # slow request (1.6 s) + the thrown error settle
    target = env.active_target()

    entries, env_first = all_entries(env, target)
    diag = (env_first.get("diagnostics") or {})
    text = json.dumps(entries)

    once = [e for e in entries if "b10-once-marker" in e["message"]]
    twice = [e for e in entries if "b10-twice-marker" in e["message"]]
    check("console_message_is_not_counted_twice", len(once) == 1, f"b10-once-marker entries={len(once)}")
    check("a_message_logged_twice_by_the_page_counts_twice", len(twice) == 2, f"b10-twice-marker entries={len(twice)}")
    check("page_error_is_recorded", any(e["kind"] == "page_error" and "b10-page-error" in e["message"] for e in entries))

    requests = [e for e in entries if e["kind"].startswith("request")]
    by_url = lambda frag: [e for e in requests if frag in (e.get("url") or "")]  # noqa: E731
    missing = by_url("/missing.txt")
    check("404_request_is_recorded_with_status", len(missing) == 1 and missing[0].get("status") == 404,
          f"{missing}")
    check("request_summary_carries_resource_type", bool(missing) and bool(missing[0].get("resource_type")), f"{missing[:1]}")
    check("request_summary_carries_duration", bool(missing) and isinstance(missing[0].get("duration_ms"), int), f"{missing[:1]}")
    slow = by_url("/slow.txt")
    check("slow_request_is_recorded_with_its_duration",
          len(slow) == 1 and (slow[0].get("duration_ms") or 0) >= 1400 and slow[0].get("status") == 200, f"{slow}")
    check("fast_successful_request_is_not_noise", not by_url("/ok.txt"), f"{by_url('/ok.txt')}")
    check("old_entries_without_summary_fields_are_unchanged",
          all("status" not in e and "duration_ms" not in e for e in entries if e["kind"] in ("console", "page_error")))

    # ---- redaction / no headers or bodies ------------------------------------------------
    leaked = [s for s in SECRETS if s in text]
    check("secrets_never_reach_the_mcp_output", not leaked, f"leaked={leaked}")
    cred_req = [e for e in requests if "/img.png" in (e.get("url") or "")]
    check("credentialed_url_is_redacted_in_the_summary",
          all("u:p@" not in (e.get("url") or "") and "token=abc" not in (e.get("url") or "") for e in cred_req),
          f"{[e.get('url') for e in cred_req]}")
    api = by_url("/secret-api")
    check("sensitive_query_values_are_redacted_in_summaries",
          len(api) == 1 and api[0].get("status") == 500 and "token=redacted" in api[0]["url"] and "keep=1" in api[0]["url"],
          f"{[(e.get('url'), e.get('status')) for e in api]}")
    check("entries_carry_only_the_documented_fields",
          all(set(e) <= {"at_ms", "kind", "message", "url", "detail", "status", "duration_ms", "resource_type"} for e in entries))

    # ---- time filter ----------------------------------------------------------------------
    t_mid = int(time.time() * 1000)
    time.sleep(1.2)
    env.structured("browser_v2_click", {"role": "button", "name": "Late"}, 30)
    time.sleep(1.5)
    t_end = int(time.time() * 1000) + 1
    ids = {"target_id": target["target_id"], "generation": target["generation"]}
    since, _ = all_entries(env, target, since_ms=t_mid)
    until, _ = all_entries(env, target, until_ms=t_mid)
    check("since_ms_keeps_only_later_entries",
          any("b10-late-marker" in e["message"] for e in since) and all(e["at_ms"] >= t_mid for e in since) and
          not any("b10-once-marker" in e["message"] for e in since), f"{len(since)} entries")
    check("until_ms_keeps_only_earlier_entries",
          any("b10-once-marker" in e["message"] for e in until) and all(e["at_ms"] < t_mid for e in until) and
          not any("b10-late-marker" in e["message"] for e in until), f"{len(until)} entries")
    window, _ = all_entries(env, target, since_ms=t_mid, until_ms=t_end)
    check("since_and_until_form_a_closed_open_window", all(t_mid <= e["at_ms"] < t_end for e in window) and bool(window))
    empty, _ = all_entries(env, target, since_ms=t_end + 10_000)
    check("a_window_after_everything_is_empty", empty == [])
    bad = env.mcp.tool("browser_v2_diagnostics", {**ids, "since_ms": 20, "until_ms": 10}, 30)
    check("inverted_window_is_invalid_params",
          bool(bad.get("is_error")) or bad.get("_rpc_error") is not None or
          a.err_class(bad.get("structured")) == "invalid_params", str(bad)[:200])

    # ---- old filters, pagination, dropped ------------------------------------------------
    errs, _ = all_entries(env, target, kind="page_error")
    check("kind_filter_still_works", errs and all(e["kind"] == "page_error" for e in errs))
    net, _ = all_entries(env, target, kind="request_failed")
    check("request_failed_filter_keeps_only_failures", net and all(e["kind"] == "request_failed" for e in net),
          f"kinds={sorted({e['kind'] for e in net})}")
    env.structured("browser_v2_click", {"role": "button", "name": "Burst"}, 30)
    time.sleep(2.5)
    page0 = env.structured("browser_v2_diagnostics", {**ids, "page": 0}, 30).get("diagnostics") or {}
    page1 = env.structured("browser_v2_diagnostics", {**ids, "page": 1}, 30).get("diagnostics") or {}
    check("page_is_fifty_entries_newest_first",
          len(page0.get("entries") or []) == 50 and page0.get("truncated") is True and
          all((page0["entries"][i]["at_ms"] >= page0["entries"][i + 1]["at_ms"]) for i in range(49)),
          f"page0={len(page0.get('entries') or [])}")
    check("second_page_continues_after_the_first",
          bool(page1.get("entries")) and page1["entries"][0]["at_ms"] <= page0["entries"][-1]["at_ms"])
    check("ring_overflow_reports_dropped", (page0.get("dropped") or 0) > 0, f"dropped={page0.get('dropped')}")
    check("request_count_is_reported", (page0.get("requests") or 0) >= 6, f"requests={page0.get('requests')}")

    a.skip("background_project_target_diagnostics",
           "needs a second project opened in the GUI; the harness cannot create one (same limit as the P3 broker check 1)")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", default=str(DEFAULT_APP))
    ap.add_argument("--evidence", default="/private/tmp/dozer-b10-evidence")
    ap.add_argument("--root", default="/private/tmp/dozer-b10-run")
    ap.add_argument("--strings", nargs="*", default=[])
    args = ap.parse_args()
    app = Path(args.app)
    counter = a.Counter()
    server, base = a.serve(routes(None), counter)
    a.h.shutil.rmtree(args.root, ignore_errors=True)
    env = a.Env(app, args.root)
    try:
        with a.gui_lock():
            env.start()
            scenario(env, base)
    finally:
        env.dispose()
        server.shutdown()
        a.h.shutil.rmtree(args.root, ignore_errors=True)
        ok = a.finish(app, args.evidence, {"strings": a.must_contain(app, args.strings)})
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
