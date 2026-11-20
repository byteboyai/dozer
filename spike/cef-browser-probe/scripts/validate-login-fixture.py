#!/usr/bin/env python3
"""Read body text from one probe run and require a single initialize event."""
import json
import re
import sys
from pathlib import Path


def run_state(base, name, scope_segment, keychain_mode=None):
    rows = [
        json.loads(line)
        for line in (base / name / "report.jsonl").read_text().splitlines()
        if line.strip()
    ]
    initialized = [row["data"] for row in rows if row.get("event") == "initialize"]
    if len(initialized) != 1:
        raise SystemExit(f"{name}: expected exactly one initialize event")
    actual = initialized[0]
    if keychain_mode is not None and actual.get("keychain_mode") != keychain_mode:
        raise SystemExit(f"{name}: expected {keychain_mode} Keychain evidence")
    root = base / "profile-a" if name != "run4" else base / "profile-b"
    expected = root / "browser/cef/profiles" / scope_segment
    if actual.get("scope") != scope_segment or Path(actual.get("profile", "")).resolve() != expected:
        raise SystemExit(f"{name}: scope/profile mismatch; expected {scope_segment} at {expected}")
    for row in rows:
        data = row.get("data", {})
        if row["event"] == "devtools_result" and data.get("method") == "Runtime.evaluate":
            body = json.loads(data["body"])
            return json.loads(body["result"]["result"]["value"])
    raise SystemExit(f"missing Runtime.evaluate result in {name}")


def main():
    base = Path(sys.argv[1]).resolve()
    scope = sys.argv[2]
    if scope == "global":
        segment = "global"
    elif scope.startswith("project:") and re.fullmatch(r"[A-Za-z0-9_-]{1,96}", scope[8:]):
        segment = "project-" + scope[8:]
    else:
        raise SystemExit("invalid scope: expected global or project:<key>")

    keychain_mode = sys.argv[3] if len(sys.argv) > 3 else None
    if keychain_mode not in (None, "mock", "system"):
        raise SystemExit("invalid Keychain mode")
    states = {name: run_state(base, name, segment, keychain_mode) for name in ("run1", "run2", "run3", "run4")}
    for name, value in states.items():
        print(name, json.dumps({"href": value.get("href"), "text": value.get("text")}, ensure_ascii=False))

    checks = {
        "run1 protected page starts logged out": "LOGIN REQUIRED" in states["run1"]["text"],
        "run1 hit /protected": states["run1"]["href"].endswith("/protected"),
        "run2 login sets the cookie": "WELCOME LOGIN OK" in states["run2"]["text"],
        "run3 stayed logged in across restart": "WELCOME SESSION VALID" in states["run3"]["text"],
        "run3 stayed on /protected": states["run3"]["href"].endswith("/protected"),
        "run4 fresh profile does not inherit the login": "LOGIN REQUIRED" in states["run4"]["text"],
    }
    failed = [name for name, ok in checks.items() if not ok]
    for name, ok in checks.items():
        print(("PASS " if ok else "FAIL ") + name)
    print(f"evidence: {base}")
    if failed:
        raise SystemExit(f"{len(failed)} login fixture checks failed: {failed}")


if __name__ == "__main__":
    main()
