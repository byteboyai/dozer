#!/usr/bin/env python3
"""Validate persistence and the actual CEF scope used in each probe run."""
import json, sys
from pathlib import Path

import re

base = Path(sys.argv[1]).resolve()
scope = sys.argv[2]
if scope == "global":
    segment = "global"
elif scope.startswith("project:") and re.fullmatch(r"[A-Za-z0-9_-]{1,96}", scope[8:]):
    segment = "project-" + scope[8:]
else:
    raise SystemExit("invalid scope: expected global or project:<key>")
def state(name):
    rows = [json.loads(line) for line in (base / name / "report.jsonl").read_text().splitlines()]
    initialized = [row["data"] for row in rows if row.get("event") == "initialize"]
    if len(initialized) != 1:
        raise SystemExit(f"{name}: expected exactly one initialize event")
    actual = initialized[0]
    root = base / ("profile-b" if name == "run3" else "profile-a")
    expected = root / "browser/cef/profiles" / segment
    if actual.get("scope") != segment or Path(actual.get("profile", "")).resolve() != expected:
        raise SystemExit(f"{name}: scope/profile mismatch; expected {segment} at {expected}")
    for row in rows:
        data = row.get("data", {})
        if row["event"] == "devtools_result" and data.get("method") == "Runtime.evaluate":
            body = json.loads(data["body"])
            return json.loads(body["result"]["result"]["value"])
    raise SystemExit(f"missing Runtime.evaluate result in {name}")

r1, r2, r3 = state("run1"), state("run2"), state("run3")
for name, value in (("run1", r1), ("run2", r2), ("run3", r3)):
    print(name, json.dumps({k: value.get(k) for k in (
        "pageRuns", "setMode", "cookie", "localStorage", "idbPrevious")}, ensure_ascii=False))

checks = {
    "run1 wrote persistent cookie": "probe_persistent=1" in r1["cookie"],
    "run1 wrote session cookie": "probe_session=1" in r1["cookie"],
    "run2 kept both cookies across restart": (
        "probe_persistent=1" in r2["cookie"] and "probe_session=1" in r2["cookie"]
    ),
    "run2 kept LocalStorage": r2["localStorage"] == "kept",
    "run2 saw run1 IndexedDB value": r2["idbPrevious"] not in (None, "", "none"),
    "run2 page counter reached 2": r2["pageRuns"] == 2,
    "run3 fresh profile has no cookies": not r3["cookie"],
    "run3 fresh profile has no LocalStorage": r3["localStorage"] is None,
    "run3 fresh profile has no IndexedDB": r3["idbPrevious"] == "none",
    "run3 page counter is 1": r3["pageRuns"] == 1,
}
failed = [name for name, ok in checks.items() if not ok]
for name, ok in checks.items():
    print(("PASS " if ok else "FAIL ") + name)
print(f"evidence: {base}")
if failed:
    raise SystemExit(f"{len(failed)} profile fixture checks failed: {failed}")
