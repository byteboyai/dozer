#!/usr/bin/env python3
"""Exercise real dyld validation without initializing CEF, sandbox or any GUI.

The negative control changes only a temporary copy of a helper to ad-hoc +
Hardened Runtime. No trust settings, certificates or Keychain ACLs are changed.
"""
from pathlib import Path
import argparse
import plistlib
import shutil
import subprocess
import tempfile


def test_loading(app: Path) -> None:
    name = "CEF Browser Probe Helper"
    helper = app / "Contents/Frameworks" / (name + ".app")
    executable = helper / "Contents/MacOS" / name
    result = subprocess.run([str(executable), "--probe-load-sandbox-library"],
                            capture_output=True, text=True, timeout=15)
    assert result.returncode == 0, f"signed helper cannot load sandbox library: {result.stderr}"
    assert "sandbox library loaded" in result.stderr
    print("PASS: bundled helper dynamically loads libcef_sandbox.dylib")

    with tempfile.TemporaryDirectory(prefix="cef-library-control-") as temp:
        frameworks = Path(temp) / "Control.app/Contents/Frameworks"
        frameworks.mkdir(parents=True)
        control = frameworks / (name + ".app")
        shutil.copytree(helper, control)
        (frameworks / "Chromium Embedded Framework.framework").symlink_to(
            app / "Contents/Frameworks/Chromium Embedded Framework.framework", target_is_directory=True)
        entitlements = Path(temp) / "empty.plist"
        with entitlements.open("wb") as file:
            plistlib.dump({}, file)
        subprocess.run(["codesign", "--force", "--sign", "-", "--options", "runtime",
                        "--entitlements", str(entitlements), str(control)],
                       check=True, capture_output=True)
        result = subprocess.run([str(control / "Contents/MacOS" / name), "--probe-load-sandbox-library"],
                                capture_output=True, text=True, timeout=15)
        assert result.returncode != 0 and "different Team IDs" in result.stderr, \
            f"negative control did not reproduce library-validation denial: {result.stderr}"
        print("PASS: ad-hoc + Hardened Runtime negative control is rejected by dyld")
    print("This checks library loading only; CEF sandbox, HTTP and G1 are not validated here")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    args = parser.parse_args()
    test_loading(args.app.resolve())
