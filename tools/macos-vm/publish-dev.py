#!/usr/bin/env python3
"""Build and publish one first-parent main revision from the Windows host."""

import argparse
import datetime
import hashlib
import io
import json
from pathlib import Path
import plistlib
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import urllib.request


REPO = "tapioaali/RustTube"
REMOTE = f"https://github.com/{REPO}.git"
ANCHOR = "48082f11181aca65732020c22e7ab56b6fdd7056"
ARCHIVE = "RustTube-macos-x86_64.tar.gz"
CHECKSUM = "SHA256SUMS"
MANIFEST = "dev-manifest.json"
PREFIX = "dev-macos-intel-"
VM_HOST = "rusttube-vm"
RESOURCES = "RustTube.app/Contents/Resources/"
BASIC_NOTICES = {
    "LICENSE",
    "LICENSE-ExoPlayer-Apache-2.0",
    "LICENSE-SmartTube-MIT",
}
NOTICE_SOURCE = "third_party/notices"
NOTICE_RESOURCE = RESOURCES + "THIRD-PARTY-NOTICES/"
NOTICE_MANIFEST = NOTICE_RESOURCE + "MANIFEST.tsv"
NOTICE_MAX = 2 * 1024 * 1024
BASE_FILES = {
    "RustTube.app/Contents/Info.plist",
    "RustTube.app/Contents/MacOS/rusttube",
    *(RESOURCES + name for name in BASIC_NOTICES | {"SOURCE_SHA", "rusttube.icns"}),
}


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def text(*args):
    return run(*args, stdout=subprocess.PIPE, text=True).stdout.strip()


def digest(path):
    result = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            result.update(chunk)
    return result.hexdigest()


def parse_notice_manifest(raw):
    try:
        lines = raw.decode("utf-8").splitlines()
    except UnicodeDecodeError as error:
        raise ValueError(f"Invalid third-party notice manifest: {error}")
    if not lines or lines[0] != "path\tbytes\tsha256":
        raise ValueError("Invalid third-party notice manifest header")
    entries = {}
    for line in lines[1:]:
        parts = line.split("\t")
        if len(parts) != 3:
            raise ValueError("Invalid third-party notice manifest row")
        relpath, size_text, digest = parts
        components = relpath.split("/")
        if (not relpath or relpath == "MANIFEST.tsv" or relpath.startswith("/")
                or "\\" in relpath or any(part in ("", ".", "..") for part in components)
                or relpath in entries or not re.fullmatch(r"[0-9]+", size_text)
                or not re.fullmatch(r"[0-9a-f]{64}", digest)):
            raise ValueError(f"Invalid third-party notice manifest entry: {relpath}")
        size = int(size_text)
        if not 0 < size <= NOTICE_MAX:
            raise ValueError(f"Invalid third-party notice file size: {relpath}")
        entries[relpath] = (size, digest)
    if not entries:
        raise ValueError("Empty third-party notice manifest")
    return entries


def source_notice_bundle(sha):
    data = run("git", "archive", "--format=tar", sha, NOTICE_SOURCE,
               stdout=subprocess.PIPE).stdout
    prefix = NOTICE_SOURCE + "/"
    bundle = {}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:") as tar:
        for member in tar:
            if member.isdir():
                continue
            if (not member.name.startswith(prefix) or not member.isfile()
                    or member.issym() or member.islnk() or member.size > NOTICE_MAX):
                raise ValueError(f"Unexpected source notice bundle member: {member.name}")
            relpath = member.name[len(prefix):]
            if relpath in bundle:
                raise ValueError(f"Duplicate source notice bundle member: {relpath}")
            bundle[relpath] = tar.extractfile(member).read(NOTICE_MAX + 1)
            if len(bundle[relpath]) != member.size or len(bundle[relpath]) > NOTICE_MAX:
                raise ValueError(f"Invalid source notice bundle member: {relpath}")
    return bundle


def notice_inventory(sha, bundle=None):
    if bundle is None:
        bundle = source_notice_bundle(sha)
    if "MANIFEST.tsv" not in bundle:
        raise ValueError("Missing third-party notice manifest in source revision")
    manifest_raw = bundle["MANIFEST.tsv"]
    if len(manifest_raw) > NOTICE_MAX:
        raise ValueError("Third-party notice manifest is too large")
    entries = parse_notice_manifest(manifest_raw)
    if set(bundle) != set(entries) | {"MANIFEST.tsv"}:
        raise ValueError("Source notice bundle does not match its manifest")
    for relpath, (size, digest) in entries.items():
        data = bundle[relpath]
        if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f"Source notice bundle hash mismatch: {relpath}")
    files = set(BASE_FILES) | {NOTICE_MANIFEST} | {
        NOTICE_RESOURCE + relpath for relpath in entries
    }
    dirs = set()
    for file in files:
        dirs.update(parent.as_posix() for parent in Path(file).parents if parent.name)
    return manifest_raw, entries, files, dirs


def verify_archive(path, sha, source_bundle=None):
    if source_bundle is None:
        source_bundle = source_notice_bundle(sha)
    manifest_raw, entries, files, dirs = notice_inventory(sha, source_bundle)
    with tarfile.open(path, "r:gz") as archive:
        seen = set()
        for member in archive:
            name = member.name
            directory = name in dirs and member.isdir() and member.size == 0
            regular = (name in files and member.type in {tarfile.REGTYPE, tarfile.AREGTYPE}
                       and not member.mode & 0o7000 and 0 < member.size <= 256 * 1024 * 1024)
            if (name in seen or member.pax_headers or member.offset_data - member.offset != 512
                    or not (directory or regular)):
                raise ValueError(f"Unexpected archive member: {name}")
            if name.startswith(NOTICE_RESOURCE) and member.isfile() and member.size > NOTICE_MAX:
                raise ValueError(f"Oversized notice archive member: {name}")
            seen.add(name)
        if seen != files | dirs:
            raise ValueError("Incomplete bundle or notice inventory")
        if archive.extractfile(RESOURCES + "SOURCE_SHA").read(42) != (sha + "\n").encode():
            raise ValueError("Embedded SOURCE_SHA mismatch")
        plist = plistlib.loads(archive.extractfile("RustTube.app/Contents/Info.plist").read(65537))
        for key, value in {
            "CFBundleIdentifier": "io.github.rusttube.RustTube",
            "CFBundleExecutable": "rusttube",
            "CFBundlePackageType": "APPL",
            "LSMinimumSystemVersion": "11.0",
        }.items():
            if plist.get(key) != value:
                raise ValueError(f"Unexpected bundle {key}")
        executable = archive.extractfile("RustTube.app/Contents/MacOS/rusttube")
        verify_macho(executable)
        for name in BASIC_NOTICES:
            notice = archive.extractfile(RESOURCES + name).read(1024 * 1024)
            source = "LICENSE" if name == "LICENSE" else "third_party/smarttube-subtitles/" + name
            expected = run("git", "show", f"{sha}:{source}", stdout=subprocess.PIPE).stdout
            if notice != expected:
                raise ValueError(f"Notice does not match source revision: {name}")
        actual_manifest = archive.extractfile(NOTICE_MANIFEST).read(NOTICE_MAX + 1)
        if actual_manifest != manifest_raw:
            raise ValueError("Third-party notice manifest does not match source revision")
        for relpath, (size, digest) in entries.items():
            member_path = NOTICE_RESOURCE + relpath
            info = archive.getmember(member_path)
            if info.size != size:
                raise ValueError(f"Third-party notice size mismatch: {relpath}")
            notice = archive.extractfile(info).read(size + 1)
            if (len(notice) != size or hashlib.sha256(notice).hexdigest() != digest
                    or notice != source_bundle[relpath]):
                raise ValueError(f"Third-party notice does not match source revision: {relpath}")


def verify_macho(executable):
    header = executable.read(32)
    if len(header) != 32:
        raise ValueError("Truncated Mach-O header")
    magic, cpu, _, kind, count, size, _, _ = struct.unpack("<8I", header)
    if (magic, cpu, kind) != (0xfeedfacf, 0x01000007, 2):
        raise ValueError("Expected a thin x86_64 Mach-O executable")
    if not 0 < count <= 4096 or not 0 < size <= 1024 * 1024:
        raise ValueError("Invalid Mach-O load command table")
    commands = executable.read(size)
    if len(commands) != size:
        raise ValueError("Truncated Mach-O load commands")
    offset = 0
    baselines = []
    for _ in range(count):
        if offset + 8 > size:
            raise ValueError("Truncated Mach-O load command")
        command, length = struct.unpack_from("<2I", commands, offset)
        if length < 8 or length % 8 or offset + length > size:
            raise ValueError("Invalid Mach-O load command size")
        if command == 0x32 and length >= 24:  # LC_BUILD_VERSION
            baselines.append(struct.unpack_from("<2I", commands, offset + 8))
        offset += length
    if offset != size or baselines != [(1, 0x000B0000)]:
        raise ValueError("Expected macOS 11.0 Mach-O deployment target")


def collect(directory, sha, bash):
    run(bash, "tools/macos-vm/ensure-build-vm.sh", "--host", VM_HOST, "--container", "macos")
    with tempfile.TemporaryFile() as transfer:
        with Path(__file__).with_name("collect-dev-build.sh").open("rb") as script:
            run("ssh", "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10",
                "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3",
                VM_HOST, f"bash -s -- {sha}", stdin=script, stdout=transfer)
        transfer.seek(0)
        expected = {"SOURCE_SHA", ARCHIVE, ARCHIVE + ".sha256"}
        with tarfile.open(fileobj=transfer, mode="r:") as archive:
            for entry in archive:
                maximum = 256 * 1024 * 1024 if entry.name == ARCHIVE else 4096
                if (entry.name not in expected or not entry.isreg() or entry.issparse()
                        or not 0 < entry.size <= maximum):
                    raise ValueError(f"Unexpected VM transfer member: {entry.name}")
                expected.remove(entry.name)
                with (directory / entry.name).open("wb") as target:
                    shutil.copyfileobj(archive.extractfile(entry), target)
        if expected:
            raise ValueError(f"VM transfer missing {expected}")
    if (directory / "SOURCE_SHA").read_text().strip() != sha:
        raise ValueError("VM output SOURCE_SHA mismatch")
    actual = digest(directory / ARCHIVE)
    if (directory / (ARCHIVE + ".sha256")).read_text().split() != [actual, ARCHIVE]:
        raise ValueError("VM output checksum mismatch")
    verify_archive(directory / ARCHIVE, sha)


def api(endpoint, *args):
    return json.loads(text("gh", "api", f"repos/{REPO}/{endpoint}", *args))


def releases(tag):
    pages = text("gh", "api", f"repos/{REPO}/releases?per_page=100", "--paginate", "--slurp")
    matches = [release for page in json.loads(pages) for release in page
               if release.get("tag_name") == tag]
    if len(matches) > 1:
        raise ValueError(f"Ambiguous releases for {tag}")
    return matches[0] if matches else None


def verify_assets(release, directory, *, complete):
    expected = {ARCHIVE, CHECKSUM, MANIFEST}
    seen = set()
    for asset in release["assets"]:
        name = asset["name"]
        if name not in expected or name in seen:
            raise ValueError(f"Unexpected or duplicate release asset: {name}")
        file = directory / name
        if (asset["state"] != "uploaded" or asset["size"] != file.stat().st_size
                or asset.get("digest") != "sha256:" + digest(file)):
            raise ValueError(f"Release asset verification failed: {name}; inspect existing release")
        seen.add(name)
    if complete and seen != expected:
        raise ValueError("Release asset inventory incomplete")
    return expected - seen


def publish(directory, sha):
    tag = PREFIX + sha
    ref = "refs/tags/" + tag
    expected_ref = f"{sha}\t{ref}"
    if not text("git", "ls-remote", "--refs", REMOTE, ref):
        try:
            api("git/refs", "-f", f"ref={ref}", "-f", f"sha={sha}")
        except subprocess.CalledProcessError:
            pass  # Reconcile a concurrently created tag or ambiguous response.
    if text("git", "ls-remote", "--refs", REMOTE, ref) != expected_ref:
        raise ValueError("Missing or unexpected Dev tag target")

    release = releases(tag)
    if release is None:
        try:
            api("releases", "-f", f"tag_name={tag}", "-f", f"target_commitish={sha}",
                "-f", f"name=RustTube Dev Intel {sha}", "-F", "draft=true", "-F", "prerelease=true")
        except subprocess.CalledProcessError:
            pass
        release = releases(tag)
    if not release or not release["prerelease"]:
        raise ValueError("Could not reconcile Dev prerelease")
    for name in sorted(verify_assets(release, directory, complete=not release["draft"])):
        try:
            run("gh", "release", "upload", tag, str(directory / name), "--repo", REPO)
        except subprocess.CalledProcessError:
            release = releases(tag)
            if name in verify_assets(release, directory, complete=False):
                raise
    release = releases(tag)
    verify_assets(release, directory, complete=True)
    if release["draft"]:
        try:
            api(f"releases/{release['id']}", "-X", "PATCH", "-F", "draft=false")
        except subprocess.CalledProcessError:
            pass
    with urllib.request.urlopen(
        f"https://api.github.com/repos/{REPO}/releases/tags/{tag}", timeout=30
    ) as response:
        public = json.load(response)
    if public.get("draft") is not False or public.get("prerelease") is not True:
        raise ValueError("Public prerelease read-back failed")
    verify_assets(public, directory, complete=True)
    if text("git", "ls-remote", "--refs", REMOTE, ref) != expected_ref:
        raise ValueError("Dev tag changed during publication")
    print(public["html_url"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sha")
    parser.add_argument("--staging", type=Path, required=True)
    parser.add_argument("--bash", default="bash")
    parser.add_argument("--redistribution-approval", type=Path,
                        help="Owner-reviewed JSON for this exact archive; see DOCKER-BUILD.md")
    args = parser.parse_args()
    sha = args.sha
    if not re.fullmatch(r"[a-f0-9]{40}", sha):
        parser.error("Expected an exact lowercase 40-hex commit")
    if text("git", "rev-parse", "HEAD") != sha or text("git", "status", "--porcelain"):
        parser.error("Run from a clean checkout of the exact source SHA")
    main_ref = "refs/remotes/rusttube-dev/main"
    run("git", "fetch", REMOTE, f"refs/heads/main:{main_ref}")
    chain = text("git", "rev-list", "--first-parent", "--reverse", main_ref).splitlines()
    if ANCHOR not in chain or sha not in chain or chain.index(sha) < chain.index(ANCHOR):
        raise ValueError("SHA is outside the anchored fork main first-parent chain")
    sequence = chain.index(sha) - chain.index(ANCHOR) + 1
    root = args.staging.resolve()
    root.mkdir(parents=True, exist_ok=True)
    lock = root / (sha + ".lock")
    lock.mkdir()
    try:
        directory = root / sha
        if not directory.exists():
            with tempfile.TemporaryDirectory(prefix=sha + "-", dir=root) as temporary:
                pending = Path(temporary)
                collect(pending, sha, args.bash)
                archive = pending / ARCHIVE
                checksum = digest(archive)
                (pending / CHECKSUM).write_bytes(f"{checksum}  {ARCHIVE}\n".encode())
                manifest = {
                    "schema": 1, "channel": "dev-macos-intel", "sha": sha,
                    "target": "x86_64-apple-darwin", "minimum_os": "11.0",
                    "sequence": sequence,
                    "built_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
                    "asset": {"name": ARCHIVE, "size": archive.stat().st_size, "sha256": checksum},
                }
                (pending / MANIFEST).write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
                pending.rename(directory)
        archive = directory / ARCHIVE
        verify_archive(archive, sha)
        checksum = digest(archive)
        manifest = json.loads((directory / MANIFEST).read_text(encoding="utf-8"))
        if (manifest["sha"] != sha or manifest["sequence"] != sequence
                or manifest["asset"] != {"name": ARCHIVE, "size": archive.stat().st_size, "sha256": checksum}
                or (directory / CHECKSUM).read_bytes() != f"{checksum}  {ARCHIVE}\n".encode()):
            raise ValueError("Retained staging does not match exact build metadata")
        print(f"Verified Intel archive: {archive} SHA256={checksum}", flush=True)
        if not args.redistribution_approval:
            raise ValueError("Public redistribution review missing; exact build retained locally")
        approval = json.loads(args.redistribution_approval.read_text(encoding="utf-8"))
        if (approval.get("sha") != sha or approval.get("archive_sha256") != checksum
                or not isinstance(approval.get("inventory_review"), str)
                or not approval["inventory_review"].strip()):
            raise ValueError("Public redistribution review does not cover this archive")
        publish(directory, sha)
    finally:
        lock.rmdir()


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"Intel Dev build/publication blocked: {error}")
