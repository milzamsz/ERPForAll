#!/usr/bin/env python3
"""Offline contract tests for the native release downloader."""
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("fetch_release", Path(__file__).with_name("fetch-release.py"))
fetch = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fetch)

TAG = "v1.0.0-rc.1"
REV = "a" * 40
VERSION = "1.0.0-rc.g" + REV[:12]
PREFIX = f"erpforall-{VERSION}-linux-amd64"
NATIVE = PREFIX + ".tar.gz"
FILES = {"bin/erp": b"fixture", "addons/base/manifest.toml": b"name='base'", "assets/manifest.json": b"{}",
         "SOURCE_REVISION": REV.encode(), "RELEASE_CANDIDATE": VERSION.encode()}


def bundle(files=FILES, extra=None, executable=True):
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w:gz") as archive:
        for key, data in files.items():
            entry = tarfile.TarInfo(PREFIX + "/" + key)
            entry.size = len(data)
            entry.mode = 0o755 if executable and key == "bin/erp" else 0o644
            archive.addfile(entry, io.BytesIO(data))
        if extra:
            archive.addfile(extra, io.BytesIO(b""))
    return out.getvalue()


def asset(name, data):
    return {"name": name, "size": len(data), "digest": "sha256:" + hashlib.sha256(data).hexdigest()}


class PlatformTest(unittest.TestCase):
    def test_only_matching_native_archive_is_selected(self):
        targets = {
            ("Linux", "x86_64"): "linux-amd64",
            ("Linux", "aarch64"): "linux-arm64",
            ("Linux", "arm64"): "linux-arm64",
            ("Darwin", "arm64"): "macos-arm64",
            ("Darwin", "x86_64"): "macos-amd64",
        }
        for (system, machine), target in targets.items():
            with self.subTest(system=system, machine=machine), patch.object(
                fetch.platform, "system", return_value=system
            ), patch.object(fetch.platform, "machine", return_value=machine):
                for arch in set(targets.values()):
                    name = f"erpforall-1.2.1-{arch}.tar.gz"
                    self.assertEqual(bool(fetch.native_asset(name)), arch == target)
                self.assertFalse(fetch.native_asset("erpforall-1.2.1-linux-amd64.docker.tar.gz"))
        with patch.object(fetch.platform, "machine", return_value="i686"):
            with self.assertRaises(ValueError):
                fetch.native_platform()


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        host = patch.object(fetch, "native_platform", return_value="linux-amd64")
        host.start()
        self.addCleanup(host.stop)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dest = Path(tmp.name) / "package"

    def remote(self, blob, sums=None, corrupt_digest=None):
        if sums is None:
            sums = (hashlib.sha256(blob).hexdigest() + "  " + NATIVE + "\n").encode()
        assets = [asset(NATIVE, blob), asset("SHA256SUMS", sums)]
        for item in assets:
            if item["name"] == corrupt_digest:
                item["digest"] = "sha256:" + "0" * 64
        release = {"draft": False, "tag_name": TAG, "prerelease": True, "assets": assets,
                   "published_at": "2026-01-02T00:00:00Z"}
        base = "https://github.com/" + fetch.REPO + "/releases/download/" + TAG + "/"
        responses = {fetch.API + "/tags/" + TAG: json.dumps(release).encode(), base + "SHA256SUMS": sums,
                     base + NATIVE: blob}
        return patch.object(fetch, "urlopen", side_effect=lambda request, timeout: io.BytesIO(responses[request.full_url]))

    def test_install_and_offline_reuse(self):
        self.dest.mkdir()
        with self.remote(bundle()) as remote:
            result = fetch.install(self.dest, TAG)
            self.assertEqual(remote.call_count, 3)
            self.assertEqual(result["source_revision"], REV)
            self.assertTrue((self.dest / "bin/erp").stat().st_mode & 0o111)
        with patch.object(fetch, "urlopen", side_effect=AssertionError("unexpected network")):
            self.assertEqual(fetch.install(self.dest, None), result)
            self.assertEqual(fetch.install(self.dest, TAG), result)
            with self.assertRaisesRegex(ValueError, "requested"):
                fetch.install(self.dest, "v1.0.0-rc.2")
            (self.dest / "assets/manifest.json").unlink()
            with self.assertRaisesRegex(ValueError, "manifest"):
                fetch.install(self.dest, TAG)

    def test_dual_platform_release_chooses_the_mac_archive(self):
        version = "1.0.0"
        tag = "v" + version
        prefix = "erpforall-1.0.0-macos-arm64"
        name = prefix + ".tar.gz"
        files = dict(FILES, RELEASE_VERSION=version.encode())
        del files["RELEASE_CANDIDATE"]
        with patch.object(sys.modules[__name__], "PREFIX", prefix):
            blob = bundle(files)
        sums = (hashlib.sha256(blob).hexdigest() + "  " + name + "\n").encode()
        assets = [asset("erpforall-1.0.0-linux-amd64.tar.gz", b"linux"), asset(name, blob),
                  asset("SHA256SUMS", sums)]
        base = "https://github.com/" + fetch.REPO + "/releases/download/" + tag + "/"
        responses = {base + name: blob, base + "SHA256SUMS": sums}
        release = {"tag_name": tag, "draft": False, "assets": assets}
        with patch.object(fetch, "native_platform", return_value="macos-arm64"), \
                patch.object(fetch, "public_json", return_value=release), \
                patch.object(fetch, "urlopen", side_effect=lambda req, **kw: io.BytesIO(responses[req.full_url])):
            self.assertEqual(fetch.install(self.dest, tag)["asset"], name)
        with self.assertRaises(ValueError):
            fetch.install(self.dest, tag)

    def test_stable_per_architecture_and_mismatched_tags(self):
        for arch in ("linux-amd64", "linux-arm64", "macos-arm64", "macos-amd64"):
            with patch.object(fetch, "native_platform", return_value=arch):
                name = f"erpforall-1.0.0-{arch}.tar.gz"
                self.assertEqual(fetch.distribution(name, "v1.0.0"), "1.0.0")
                with self.assertRaises(ValueError):
                    fetch.distribution(name.replace("1.0.0", "1.0.0-rc.3"), "v1.0.0")
                if arch == "macos-arm64":
                    self.assertFalse(fetch.native_asset(NATIVE))

    def test_stable_preferred_across_pages(self):
        def release(date, filename=NATIVE, draft=False, prerelease=False):
            return {"published_at": date, "assets": [{"name": filename}], "draft": draft, "prerelease": prerelease}
        old = release("2026-01-01")
        newest = release("2026-01-10", prerelease=True)
        pages = [[old] * 100, [release("2026-01-14", draft=True), release("2026-01-13", "source.tar.gz"), newest]]
        with patch.object(fetch, "public_json", side_effect=pages):
            self.assertEqual(fetch.select_release(None), old)
        with patch.object(fetch, "public_json", return_value=[newest]):
            self.assertEqual(fetch.select_release(None), newest)

    def test_integrity_and_checksum_filename(self):
        blob = bundle()
        checksum = hashlib.sha256(blob).hexdigest().encode()
        for options in ({"corrupt_digest": NATIVE}, {"corrupt_digest": "SHA256SUMS"},
                        {"sums": b"0" * 64 + b"  " + NATIVE.encode()},
                        {"sums": checksum + b"  renamed.tar.gz"},
                        {"sums": (checksum + b"  " + NATIVE.encode() + b"\n") * 2}):
            with self.subTest(options=list(options)), self.remote(blob, **options), self.assertRaises(ValueError):
                fetch.install(self.dest, TAG)
            self.assertFalse(self.dest.exists())

    def test_reject_unsafe_archive_members(self):
        link = tarfile.TarInfo(PREFIX + "/link")
        link.type, link.linkname = tarfile.SYMTYPE, "bin/erp"
        hardlink = tarfile.TarInfo(PREFIX + "/another")
        hardlink.type, hardlink.linkname = tarfile.LNKTYPE, PREFIX + "/bin/erp"
        for member in (link, hardlink, tarfile.TarInfo(PREFIX + "/../unexpected"), tarfile.TarInfo("/foreign"),
                       tarfile.TarInfo("other-root/file"), tarfile.TarInfo(PREFIX + "/bin/erp")):
            with self.subTest(member=member.name), self.remote(bundle(extra=member)), self.assertRaises((ValueError, OSError)):
                fetch.install(self.dest, TAG)
            self.assertEqual(list(self.dest.parent.iterdir()), [])

    def test_incomplete_or_mismatched_packages_are_not_activated(self):
        without_manifest = dict(FILES)
        del without_manifest["assets/manifest.json"]
        for blob in (bundle(without_manifest), bundle(dict(FILES, SOURCE_REVISION=b"b" * 40)),
                     bundle(dict(FILES, RELEASE_CANDIDATE=b"wrong")), bundle(executable=False)):
            with self.remote(blob), self.assertRaises(ValueError):
                fetch.install(self.dest, TAG)
            self.assertFalse(self.dest.exists())

    def test_unmanaged_destination_and_symlinks_are_preserved(self):
        self.dest.mkdir()
        (self.dest / "keep").write_text("untouched")
        link = self.dest.parent / "alias"
        link.symlink_to(self.dest)
        with patch.object(fetch, "urlopen", side_effect=AssertionError("unexpected network")):
            for path in (link, self.dest, Path("relative")):
                with self.assertRaises(ValueError):
                    fetch.install(path, TAG)
        self.assertEqual((self.dest / "keep").read_text(), "untouched")


if __name__ == "__main__":
    unittest.main()
