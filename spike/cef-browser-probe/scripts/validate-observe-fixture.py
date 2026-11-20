#!/usr/bin/env python3
"""Validate the v2 observation script output from a real CEF probe run."""
import json
import sys
from pathlib import Path


def rows_of(base):
    return [json.loads(line) for line in (base / "report.jsonl").read_text().splitlines() if line.strip()]


def payload(rows):
    for row in rows:
        data = row.get("data", {})
        if row.get("event") == "devtools_result" and data.get("method") == "Runtime.evaluate":
            body = json.loads(data["body"])
            value = body["result"]["result"]["value"]
            return json.loads(value) if isinstance(value, str) else value
    raise SystemExit("missing Runtime.evaluate result")


def ax_nodes(rows):
    for row in rows:
        data = row.get("data", {})
        if row.get("event") == "devtools_result" and data.get("method") == "Accessibility.getFullAXTree":
            body = json.loads(data["body"])
            return body.get("result", {}).get("nodes", [])
    return []


def main():
    base = Path(sys.argv[1]).resolve()
    rows = rows_of(base)
    page = payload(rows)
    ax = ax_nodes(rows)
    print(json.dumps({
        "title": page.get("title"),
        "url": page.get("url"),
        "frames": [(f.get("frame_id"), f.get("status"), f.get("cross_origin")) for f in page.get("frames", [])],
        "elements_total": page.get("elements_total"),
        "text": (page.get("text") or "")[:60],
    }, ensure_ascii=False))

    frames = page.get("frames") or []
    elements = page.get("elements") or []
    names = {(e.get("role"), e.get("name")) for e in elements}
    same = [f for f in frames if str(f.get("url", "")).endswith("/frame.html")]
    cross = [f for f in frames if ":8124/" in str(f.get("url", ""))]
    main_frame = [f for f in frames if f.get("is_main")]

    iframe_button = [e for e in elements
                     if e.get("role") == "button" and e.get("name") == "Frame 按钮"]
    ax_named = {
        (node.get("role", {}).get("value"), node.get("name", {}).get("value"))
        for node in ax
        if not node.get("ignored")
    }
    ax_disabled = any(
        prop.get("name") == "disabled"
        and (prop.get("value") or {}).get("value") is True
        for node in ax
        for prop in node.get("properties", [])
    )
    checks = {
        "title": page.get("title") == "CEF Probe Main",
        "main frame loaded": len(main_frame) == 1 and main_frame[0].get("status") == "loaded"
        and main_frame[0].get("cross_origin") is False,
        "same-origin frame listed as loaded": len(same) == 1 and same[0].get("status") == "loaded"
        and same[0].get("cross_origin") is False,
        "cross-origin frame is explicit, not dropped": len(cross) == 1
        and cross[0].get("cross_origin") is True
        and cross[0].get("status") == "unavailable:cross_origin",
        "visible text observed": "可见正文" in (page.get("text") or ""),
        "viewport observed": (page.get("viewport") or {}).get("width", 0) > 0,
        "labeled textbox observed": ("textbox", "名字") in names,
        "submit button observed": ("button", "提交") in names,
        "select is a combobox": ("combobox", "选择项") in names,
        "open shadow DOM button observed": ("button", "Shadow 按钮") in names,
        "disabled input is not enabled": any(
            e.get("name") == "blocked" and e.get("enabled") is False for e in elements
        ),
        "same-origin iframe element is attributed to its frame": len(iframe_button) == 1
        and iframe_button[0].get("frame_id") == "frame-1"
        and bool(iframe_button[0].get("frame_document")),
        "AX tree lists the submit button": ("button", "提交") in ax_named,
        "AX tree lists the labeled textbox": ("textbox", "名字") in ax_named,
        "AX tree lists both iframe nodes": ("Iframe", "same origin") in ax_named
        and ("Iframe", "cross origin") in ax_named,
        "AX tree carries disabled state": ax_disabled,
        "page cannot supply host identity": "document_id" not in page and "snapshot_id" not in page,
        "element refs are snapshot-scoped": all(
            isinstance(e.get("node_id"), str) and e["node_id"].startswith("n") for e in elements
        ),
    }
    failed = [name for name, ok in checks.items() if not ok]
    for name, ok in checks.items():
        print(("PASS " if ok else "FAIL ") + name)
    print(f"evidence: {base}")
    if failed:
        raise SystemExit(f"{len(failed)} observe fixture checks failed: {failed}")


if __name__ == "__main__":
    main()
