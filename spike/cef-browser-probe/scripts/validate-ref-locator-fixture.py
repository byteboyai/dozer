#!/usr/bin/env python3
"""Validate snapshot-bound refs and v2 locator resolution in the real engine."""
import json
import sys
from pathlib import Path


def payload(base):
    rows = [json.loads(line) for line in (base / "report.jsonl").read_text().splitlines() if line.strip()]
    for row in rows:
        data = row.get("data", {})
        if row.get("event") == "devtools_result" and data.get("method") == "Runtime.evaluate":
            body = json.loads(data["body"])
            value = body["result"]["result"]["value"]
            return json.loads(value) if isinstance(value, str) else value
    raise SystemExit("missing Runtime.evaluate result")


def main():
    base = Path(sys.argv[1]).resolve()
    data = payload(base)
    observation = data.get("observation") or {}
    results = data.get("results") or {}
    print(json.dumps({
        "title": observation.get("title"),
        "elements_total": observation.get("elements_total"),
        "results": {k: {kk: v.get(kk) for kk in ("ok", "code", "node_id", "role", "name", "tag", "editable")}
                    for k, v in results.items()},
    }, ensure_ascii=False))

    checks = {
        "observation ran": observation.get("title") == "CEF Probe Main"
        and observation.get("elements_total") >= 6,
        "ref resolves the snapshot element": results.get("by_ref", {}).get("ok") is True
        and results["by_ref"].get("node_id") == "n1"
        and results["by_ref"].get("role") == "button",
        "disabled ref is not interactable": results.get("disabled", {}).get("code") == "not_interactable",
        "ref from another snapshot is stale": results.get("wrong_snapshot", {}).get("code") == "stale_snapshot",
        "role+name resolves the shadow DOM button": results.get("by_role_name", {}).get("ok") is True
        and results["by_role_name"].get("name") == "Shadow 按钮"
        and results["by_role_name"].get("tag") == "button",
        "label resolves the text input": results.get("by_label", {}).get("ok") is True
        and results["by_label"].get("tag") == "input"
        and results["by_label"].get("editable") is True,
        "css resolves the submit button": results.get("by_css", {}).get("ok") is True
        and results["by_css"].get("tag") == "button",
        "ambiguous css is rejected": results.get("ambiguous", {}).get("code") == "ambiguous_target",
        "role+name resolves inside a same-origin iframe": results.get("by_iframe_role", {}).get("ok") is True
        and results["by_iframe_role"].get("tag") == "button"
        and results["by_iframe_role"].get("name") == "Frame 按钮",
        "iframe ref resolves within its frame": results.get("by_iframe_ref", {}).get("ok") is True
        and results["by_iframe_ref"].get("node_id") == "n7"
        and results["by_iframe_ref"].get("tag") == "button",
    }
    failed = [name for name, ok in checks.items() if not ok]
    for name, ok in checks.items():
        print(("PASS " if ok else "FAIL ") + name)
    print(f"evidence: {base}")
    if failed:
        raise SystemExit(f"{len(failed)} ref/locator checks failed: {failed}")


if __name__ == "__main__":
    main()
