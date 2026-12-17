#!/usr/bin/env python3
"""Install a verified native Linux or macOS release into an installation-specific directory."""
import argparse
import fcntl
import hashlib
from http.client import HTTPException
import io
import json
import os
import platform
from pathlib import Path
import re
import shutil
import sys
import tarfile
import tempfile
from urllib.error import URLError
from urllib.parse import quote
from urllib.request import Request, urlopen

REPO = "IndoERP/ERPForAll"
API = f"https://api.github.com/repos/{REPO}/releases"
TAG = re.compile(r"v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?")
NATIVE = re.compile(r"erpforall-([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?)-(?:linux|macos)-(?:amd64|arm64)\.tar\.gz")
SHA256 = re.compile(r"[0-9a-f]{64}")
RECEIPT = ".erpforall-release.json"


def native_platform():
    host = (platform.system(), platform.machine())
    supported = {
        ("Linux", "x86_64"): "linux-amd64",
        ("Linux", "aarch64"): "linux-arm64",
        ("Linux", "arm64"): "linux-arm64",
        ("Darwin", "arm64"): "macos-arm64",
        ("Darwin", "x86_64"): "macos-amd64",
    }
    if host not in supported:
        raise ValueError(f"No native binary for {host[0]} {host[1]}")
    return supported[host]


def native_asset(name):
    return name.endswith(f"-{native_platform()}.tar.gz") and NATIVE.fullmatch(name)


def public_json(url):
    req = Request(url, headers={"Accept": "application/vnd.github+json", "User-Agent": "ERPForAll-release"})
    with urlopen(req, timeout=45) as response:
        return json.load(response)


def select_release(tag):
    if tag:
        release = public_json(f"{API}/tags/{quote(tag, safe='')}")
        if release["tag_name"] != tag or release["draft"]:
            raise ValueError("The requested tag is not a public release")
        return release
    page = 1
    newest = None
    while True:
        releases = public_json(f"{API}?per_page=100&page={page}")
        for release in releases:
            if release["draft"] or not any(native_asset(a["name"]) for a in release["assets"]):
                continue
            # Prefer stable releases even when a newer RC is available.
            if newest is None or (not release["prerelease"], release["published_at"]) > (
                    not newest["prerelease"], newest["published_at"]):
                newest = release
        if len(releases) < 100:
            break
        page += 1
    if newest is None:
        raise ValueError(f"No public release provides a {native_platform()} bundle")
    return newest


def download(tag, asset, output):
    name = asset["name"]
    url = f"https://github.com/{REPO}/releases/download/{quote(tag, safe='')}/{quote(name, safe='')}"
    digest = hashlib.sha256()
    count = 0
    with urlopen(Request(url, headers={"User-Agent": "ERPForAll-release"}), timeout=60) as response:
        while chunk := response.read(1024 * 1024):
            count += len(chunk)
            if count > asset["size"]:
                raise ValueError(f"{name} exceeds the published asset size")
            output.write(chunk)
            digest.update(chunk)
    actual = digest.hexdigest()
    if count != asset["size"]:
        raise ValueError(f"Incomplete download of {name}")
    if asset.get("digest") is not None and asset["digest"] != "sha256:" + actual:
        raise ValueError(f"GitHub digest mismatch for {name}")
    return actual


def expected_checksum(tag, sums, name):
    if not 0 < sums["size"] <= 1024 * 1024:
        raise ValueError("Invalid SHA256SUMS asset size")
    output = io.BytesIO()
    download(tag, sums, output)
    matches = re.findall(r"^([a-f0-9]{64}) [ *]" + re.escape(name) + r"$",
                         output.getvalue().decode("utf-8"), re.MULTILINE)
    if len(matches) != 1:
        raise ValueError(f"Expected one exact entry for {name} in SHA256SUMS")
    return matches[0]


def unpack(archive, root, prefix):
    # Create only directories and regular files. Never apply archive owners, links or special mode bits.
    with tarfile.open(archive, "r|gz") as bundle:
        for entry in bundle:
            parts = entry.name.split("/")
            if (parts[0] != prefix or any(p in ("", ".", "..") for p in parts)
                    or "\\" in entry.name or any(ord(c) < 32 for c in entry.name)):
                raise ValueError(f"Unexpected bundle path: {entry.name!r}")
            path = root.joinpath(*parts[1:])
            if entry.isdir():
                path.mkdir(parents=True, exist_ok=True)
            elif entry.type in (tarfile.REGTYPE, tarfile.AREGTYPE) and path != root:
                path.parent.mkdir(parents=True, exist_ok=True)
                with bundle.extractfile(entry) as src, path.open("xb") as dest:
                    shutil.copyfileobj(src, dest, 1024 * 1024)
                path.chmod(0o755 if entry.mode & 0o111 else 0o644)
            else:
                raise ValueError(f"Unsupported bundle member: {entry.name!r}")


def validate_layout(root, version):
    for name in ("bin", "addons", "addons/base", "assets"):
        path = root / name
        if path.is_symlink() or not path.is_dir():
            raise ValueError(f"Missing or invalid package directory: {name}")
    marker_file = "RELEASE_CANDIDATE" if "-" in version else "RELEASE_VERSION"
    for name in ("bin/erp", "assets/manifest.json", "addons/base/manifest.toml", "SOURCE_REVISION", marker_file):
        path = root / name
        if path.is_symlink() or not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"Missing or invalid package file: {name}")
    if not os.access(root / "bin/erp", os.X_OK):
        raise ValueError("The packaged ERP binary is not executable")
    revision = (root / "SOURCE_REVISION").read_text().strip()
    marker = (root / marker_file).read_text().strip()
    if marker != version or not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise ValueError("Invalid package version or source revision")
    if ".g" in marker and not marker.endswith(".g" + revision[:12]):
        raise ValueError("The package version and source revision disagree")
    return revision


def distribution(name, tag):
    match = native_asset(name)
    if not match or match.group(1).split("-", 1)[0] != tag[1:].split("-", 1)[0]:
        raise ValueError("Native asset name does not match the public release version")
    if "-" not in tag and match.group(1) != tag[1:]:
        raise ValueError("A stable release requires a matching stable binary")
    return match.group(1)


def reuse(root, tag):
    receipt = root / RECEIPT
    if receipt.is_symlink() or not receipt.is_file():
        raise ValueError("Existing destination is not a managed release directory")
    data = json.loads(receipt.read_text())
    if not TAG.fullmatch(data["tag"]) or not SHA256.fullmatch(data["sha256"]):
        raise ValueError("Invalid download receipt")
    if tag and tag != data["tag"]:
        raise ValueError(f"Destination holds {data['tag']}, requested {tag}; use a different destination")
    revision = validate_layout(root, distribution(data["asset"], data["tag"]))
    if revision != data["source_revision"]:
        raise ValueError("Installed package differs from its download receipt")
    return data


def install(root, tag):
    if not root.is_absolute() or root == root.parent or ".." in root.parts:
        raise ValueError("--dest must be an absolute package directory")
    if tag is not None and not TAG.fullmatch(tag):
        raise ValueError("Invalid release tag")
    root.parent.mkdir(parents=True, exist_ok=True)
    lock = os.open(root.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        # Serialize simultaneous first installs before downloading the same package twice.
        fcntl.flock(lock, fcntl.LOCK_EX)
        if root.is_symlink() or (root.exists() and not root.is_dir()):
            raise ValueError("Destination is not a regular directory")
        if root.is_dir() and any(root.iterdir()):
            return reuse(root, tag)
        release = select_release(tag)
        tag = release["tag_name"]
        if not TAG.fullmatch(tag):
            raise ValueError("Unsupported public release tag")
        assets = release["assets"]
        native = [a for a in assets if native_asset(a["name"])]
        sums = [a for a in assets if a["name"] == "SHA256SUMS"]
        if len(native) != 1 or len(sums) != 1:
            raise ValueError(f"Expected one {native_platform()} bundle and one SHA256SUMS")
        asset = native[0]
        name = asset["name"]
        version = distribution(name, tag)
        expected = expected_checksum(tag, sums[0], name)
        with tempfile.TemporaryDirectory(prefix=".erpforall-fetch-", dir=root.parent) as tmp:
            archive = Path(tmp) / "bundle.tar.gz"
            package = Path(tmp) / "package"
            with archive.open("xb") as output:
                actual = download(tag, asset, output)
            if actual != expected:
                raise ValueError(f"SHA256SUMS mismatch for {name}")
            package.mkdir()
            unpack(archive, package, name[:-len(".tar.gz")])
            revision = validate_layout(package, version)
            receipt = {"tag": tag, "asset": name, "sha256": actual, "source_revision": revision}
            with (package / RECEIPT).open("x") as output:
                json.dump(receipt, output, indent=2)
                output.write("\n")
            package.rename(root)
            return receipt
    finally:
        os.close(lock)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dest", type=Path, required=True)
    parser.add_argument("--tag", help="Public release tag, including prereleases such as v1.0.0-rc.1")
    args = parser.parse_args()
    try:
        release = install(args.dest, args.tag)
    except (OSError, URLError, HTTPException, ValueError, KeyError, TypeError, tarfile.TarError, EOFError) as exc:
        parser.exit(1, f"Cannot install ERPForAll release: {exc}\n")
    print(f"ERPForAll {release['tag']} ({release['source_revision'][:12]}) ready at {args.dest}")


if __name__ == "__main__":
    main()
