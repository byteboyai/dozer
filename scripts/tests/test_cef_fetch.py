"""Exercise scripts/cef/fetch-cef.sh failure paths offline against a fake manifest and archive.

The script is driven only through its documented overrides (CEF_MANIFEST, CEF_CACHE_DIR,
CEF_BASE_URL, CEF_FETCH_ATTEMPTS); nothing here touches the network or the real SDK cache.
"""
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "cef" / "fetch-cef.sh"
NAME = "cef_binary_9.0.0+gdeadbee+chromium-9.0.0.1_macosarm64_minimal.tar.bz2"
API_VERSION = 900
API_HASH = "0123456789abcdef0123456789abcdef01234567"


def build_archive(api_hash=API_HASH):
    """A tiny tar.bz2 shaped like the real CEF minimal distribution."""
    top = NAME[: -len(".tar.bz2")]
    header = (
        f'#if defined(OS_WIN)\n#define CEF_API_HASH_{API_VERSION} "ffffffffffffffffffffffffffffffffffffffff"\n'
        f'#elif defined(OS_MAC)\n#define CEF_API_HASH_{API_VERSION} "{api_hash}"\n'
        f'#elif defined(OS_LINUX)\n#define CEF_API_HASH_{API_VERSION} "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"\n#endif\n'
    ).encode()
    files = {
        f"{top}/Release/Chromium Embedded Framework.framework/Chromium Embedded Framework": b"fake-binary",
        f"{top}/include/cef_api_versions.h": header,
        f"{top}/CREDITS.html": b"<html></html>",
        f"{top}/CMakeLists.txt": b"",
    }
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:bz2") as tar:
        for path, data in files.items():
            info = tarfile.TarInfo(path)
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
    return buf.getvalue()


class FetchCefTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="fetch-cef-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.serve = self.root / "serve"
        self.cache = self.root / "cache"
        self.serve.mkdir()
        self.good = build_archive()

    def manifest(self, archive=None, platform="macosarm64", key="macosarm64_minimal", api_hash=API_HASH):
        archive = self.good if archive is None else archive
        data = {
            "platform": platform,
            "cef_version": "9.0.0+gdeadbee+chromium-9.0.0.1",
            "cache_version": "9.0.0",
            "chromium_version": "9.0.0.1",
            "api_version": API_VERSION,
            "api_hash_macosarm64": api_hash,
            "archives": {
                key: {
                    "name": NAME,
                    "sha1": hashlib.sha1(archive).hexdigest(),
                    "sha256": hashlib.sha256(archive).hexdigest(),
                    "size": len(archive),
                }
            },
        }
        path = self.root / "manifest.json"
        path.write_text(json.dumps(data))
        return path

    def run_fetch(self, manifest, served=None):
        if served is not None:
            (self.serve / NAME).write_bytes(served)
        env = dict(
            os.environ,
            CEF_MANIFEST=str(manifest),
            CEF_CACHE_DIR=str(self.cache),
            CEF_BASE_URL=self.serve.as_uri(),
            CEF_FETCH_ATTEMPTS="1",
            CEF_CURL_RETRY="0",
        )
        env.pop("DOZER_CEF_SDK_CACHE", None)
        return subprocess.run(["bash", str(SCRIPT)], env=env, capture_output=True, text=True, timeout=60)

    def cef_dir(self):
        return self.cache / "9.0.0" / "cef_macos_aarch64"

    def test_happy_path_extracts_and_writes_archive_json(self):
        result = self.run_fetch(self.manifest(), served=self.good)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), str(self.cef_dir()))
        self.assertTrue((self.cef_dir() / "archive.json").is_file())
        self.assertTrue((self.cef_dir() / "Chromium Embedded Framework.framework" / "Chromium Embedded Framework").is_file())

    def test_sha256_mismatch_fails_nonzero(self):
        bad = bytearray(self.good)
        bad[-1] ^= 0xFF  # same size, different content
        result = self.run_fetch(self.manifest(), served=bytes(bad))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("sha256 mismatch", result.stderr)
        self.assertFalse((self.cef_dir() / "Chromium Embedded Framework.framework").exists())
        # the rejected archive must not stay where a later run would trust or resume it
        self.assertFalse((self.cache / "9.0.0" / NAME).exists())

    def test_corrupt_cache_is_moved_aside_and_redownloaded(self):
        (self.cache / "9.0.0").mkdir(parents=True)
        (self.cache / "9.0.0" / NAME).write_bytes(b"half a download")
        result = self.run_fetch(self.manifest(), served=self.good)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("moving it aside", result.stderr)
        moved = list((self.cache / "9.0.0").glob(NAME + ".corrupted.*"))
        self.assertEqual(len(moved), 1)
        self.assertEqual(moved[0].read_bytes(), b"half a download")
        self.assertTrue((self.cef_dir() / "archive.json").is_file())

    def test_truncated_download_is_rejected(self):
        result = self.run_fetch(self.manifest(), served=self.good[: len(self.good) // 2])
        self.assertNotEqual(result.returncode, 0)
        self.assertRegex(result.stderr, "sha256 mismatch|size mismatch")
        self.assertFalse((self.cef_dir() / "Chromium Embedded Framework.framework").exists())

    def test_missing_remote_archive_fails_nonzero(self):
        result = self.run_fetch(self.manifest())  # nothing served
        self.assertNotEqual(result.returncode, 0)

    def test_wrong_arch_manifest_is_rejected(self):
        result = self.run_fetch(self.manifest(platform="macosx64"), served=self.good)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not macosarm64", result.stderr)

    def test_manifest_without_arm64_archive_is_rejected(self):
        result = self.run_fetch(self.manifest(key="macosx64_minimal"), served=self.good)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("macosarm64_minimal", result.stderr)

    def test_api_hash_mismatch_is_reported(self):
        # the archive's macOS hash differs from what the manifest pins
        other = build_archive(api_hash="f" * 40)
        result = self.run_fetch(self.manifest(archive=other), served=other)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("api hash mismatch", result.stderr)


if __name__ == "__main__":
    unittest.main()
