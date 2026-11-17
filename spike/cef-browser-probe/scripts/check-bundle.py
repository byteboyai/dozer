#!/usr/bin/env python3
"""Check actual helper bundles and role entitlements; this is not a runtime G1 test."""
from pathlib import Path
import argparse
import plistlib
import re
import subprocess
import sys


def signature(path: Path) -> tuple[int, str | None]:
    result = subprocess.run(["codesign", "-d", "--verbose=2", str(path)],
                            check=True, capture_output=True, text=True)
    flags = re.search(r"flags=0x([0-9a-fA-F]+)", result.stderr)
    team = re.search(r"^TeamIdentifier=(.+)$", result.stderr, re.M)
    assert flags, f"missing code-signature flags: {path}"
    identifier = team.group(1) if team else None
    return int(flags.group(1), 16), None if identifier == "not set" else identifier


def check_bundle(app: Path, signing_mode: str | None = None) -> None:
    framework = app / "Contents/Frameworks/Chromium Embedded Framework.framework"
    assert (framework / "Libraries/libcef_sandbox.dylib").is_file(), "missing sandbox dylib"
    flags, team = signature(app)
    mode = signing_mode or ("adhoc-development" if flags & 0x2 else "signed-hardened")
    if mode == "adhoc-development":
        assert flags & 0x2 and not flags & 0x10000 and team is None, \
            "ad-hoc development must not enable Hardened Runtime without an Apple Team ID"
    else:
        assert not flags & 0x2 and flags & 0x10000 and team, \
            "signed-hardened requires an identity with a Team ID and Hardened Runtime"
    identifiers = set()
    for role in ["", "Alerts", "GPU", "Plugin", "Renderer"]:
        name = "CEF Browser Probe Helper" + (f" ({role})" if role else "")
        helper = app / "Contents/Frameworks" / (name + ".app")
        with (helper / "Contents/Info.plist").open("rb") as f:
            info = plistlib.load(f)
        assert info["CFBundleExecutable"] == name, f"wrong helper executable: {role}"
        assert info["CFBundleName"] == name, f"wrong helper name: {role}"
        assert info["LSMinimumSystemVersion"] == "13.0", "SDK minimum macOS mismatch"
        assert info["CFBundleIdentifier"] not in identifiers, "duplicate bundle identifier"
        identifiers.add(info["CFBundleIdentifier"])
        executable = helper / "Contents/MacOS" / name
        assert executable.is_file(), f"missing helper: {name}"
        symbols = subprocess.run(["nm", "-a", str(executable)], check=True, capture_output=True, text=True).stdout
        assert "winit" not in symbols, f"GUI/winit code linked into subprocess: {name}"
        signed = subprocess.run(["codesign", "-d", "--entitlements", ":-", str(helper)],
                                check=True, capture_output=True)
        entitlements = plistlib.loads(signed.stdout)
        expected = {"com.apple.security.cs.allow-jit": True} if role in {"Renderer", "GPU"} else {}
        assert entitlements == expected, f"unexpected helper entitlements: {name}: {entitlements}"
        helper_flags, helper_team = signature(helper)
        if mode == "adhoc-development":
            assert helper_flags & 0x2 and not helper_flags & 0x10000 and helper_team is None, \
                f"ad-hoc helper has an incompatible Hardened Runtime signature: {name}"
        else:
            assert helper_flags & 0x10000 and helper_team == team, f"helper Team ID/runtime mismatch: {name}"
    for library in [framework, *(framework / "Libraries").glob("*.dylib")]:
        _, library_team = signature(library)
        assert library_team == team, f"Framework/library Team ID mismatch: {library}"
    subprocess.run(["codesign", "--verify", "--deep", "--strict", str(app)], check=True)
    print(f"PASS: five helpers, dedicated entry, entitlements and signatures; mode={mode}")
    if mode == "adhoc-development":
        print("Development probe only: CEF sandbox is separate; this signature is not release validation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--signing-mode", choices=["adhoc-development", "signed-hardened"])
    args = parser.parse_args()
    try:
        check_bundle(args.app, args.signing_mode)
    except (AssertionError, OSError, KeyError, plistlib.InvalidFileException, subprocess.CalledProcessError) as error:
        sys.exit(f"FAIL: bundle preflight: {error}")
