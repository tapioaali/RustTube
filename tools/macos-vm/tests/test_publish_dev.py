import contextlib
import csv
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import plistlib
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch


MODULE = Path(__file__).resolve().parents[1] / "publish-dev.py"
SPEC = importlib.util.spec_from_file_location("publish_dev", MODULE)
dev = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(dev)
SHA = "a" * 40


def macho(cpu=0x1000007, minimum=0xB0000):
    return struct.pack("<14I", 0xFEEDFACF, cpu, 3, 2, 1, 24, 0, 0,
                       0x32, 24, 1, minimum, 0, 0)


def notice_source():
    payload = {
        "THIRD-PARTY-NOTICES.txt": b"third-party notices fixture\n",
        "COMPONENTS.tsv": b"component_type\tname\ncrate\tfixture\n",
        "LICENSES/fixture.txt": b"fixture license\n",
        "SOURCE/option-ext-0.2.0/src/lib.rs": b"pub fn fixture() {}\n",
    }
    manifest = "path\tbytes\tsha256\n" + "".join(
        f"{path}\t{len(data)}\t{hashlib.sha256(data).hexdigest()}\n"
        for path, data in sorted(payload.items()))
    return dict(payload, **{"MANIFEST.tsv": manifest.encode()})


def basic_source_files():
    return {
        "LICENSE": b"root license\n",
        "third_party/smarttube-subtitles/LICENSE-ExoPlayer-Apache-2.0": b"apache\n",
        "third_party/smarttube-subtitles/LICENSE-SmartTube-MIT": b"smarttube\n",
    }


def make_valid_archive(path, sha, bundle, *, override=None, omit=None):
    basic = basic_source_files()
    payloads = {
        "RustTube.app/Contents/Info.plist": plistlib.dumps({
            "CFBundleIdentifier": "io.github.rusttube.RustTube",
            "CFBundleExecutable": "rusttube",
            "CFBundlePackageType": "APPL",
            "LSMinimumSystemVersion": "11.0",
        }),
        "RustTube.app/Contents/MacOS/rusttube": macho(),
        "RustTube.app/Contents/Resources/rusttube.icns": b"icon\n",
        "RustTube.app/Contents/Resources/SOURCE_SHA": (sha + "\n").encode(),
        "RustTube.app/Contents/Resources/LICENSE": basic["LICENSE"],
        "RustTube.app/Contents/Resources/LICENSE-ExoPlayer-Apache-2.0":
            basic["third_party/smarttube-subtitles/LICENSE-ExoPlayer-Apache-2.0"],
        "RustTube.app/Contents/Resources/LICENSE-SmartTube-MIT":
            basic["third_party/smarttube-subtitles/LICENSE-SmartTube-MIT"],
        "RustTube.app/Contents/Resources/THIRD-PARTY-NOTICES/MANIFEST.tsv":
            bundle["MANIFEST.tsv"],
    }
    for relpath, data in bundle.items():
        if relpath == "MANIFEST.tsv":
            continue
        payloads["RustTube.app/Contents/Resources/THIRD-PARTY-NOTICES/" + relpath] = data
    if override:
        payloads.update(override)
    if omit:
        for name in omit:
            payloads.pop(name, None)
    dirs = set()
    for name in payloads:
        parent = Path(name).parent
        while parent.name:
            dirs.add(parent.as_posix())
            parent = parent.parent
    with tarfile.open(path, "w:gz") as archive:
        for directory in sorted(dirs):
            member = tarfile.TarInfo(directory)
            member.type = tarfile.DIRTYPE
            member.mode = 0o755
            archive.addfile(member)
        for name, data in sorted(payloads.items()):
            member = tarfile.TarInfo(name)
            member.size = len(data)
            member.mode = 0o644
            archive.addfile(member, io.BytesIO(data))


class PublicationTests(unittest.TestCase):
    def test_baseline_and_architecture(self):
        dev.verify_macho(io.BytesIO(macho()))
        for binary in (macho()[:-1], macho(cpu=0x100000C), macho(minimum=0xC0000)):
            with self.assertRaises(ValueError):
                dev.verify_macho(io.BytesIO(binary))

    def test_hostile_members(self):
        executable = "RustTube.app/Contents/MacOS/rusttube"
        for name, kind in (("../outside", tarfile.REGTYPE), ("/absolute", tarfile.REGTYPE),
                           (executable, tarfile.SYMTYPE), (executable, tarfile.LNKTYPE),
                           (executable, tarfile.CHRTYPE), (executable, tarfile.REGTYPE)):
            with self.subTest(name=name, kind=kind), tempfile.TemporaryDirectory() as work:
                path = Path(work) / dev.ARCHIVE
                with tarfile.open(path, "w:gz") as archive:
                    member = tarfile.TarInfo(name)
                    member.type = kind
                    if kind == tarfile.REGTYPE:
                        member.size = 1
                        archive.addfile(member, io.BytesIO(b"x"))
                        archive.addfile(member, io.BytesIO(b"x"))
                    else:
                        archive.addfile(member)
                with self.assertRaisesRegex(ValueError, "Unexpected archive member"):
                    dev.verify_archive(path, SHA, source_bundle=notice_source())

    def test_valid_archive_and_notice_tamper_missing_rejected(self):
        basic = basic_source_files()
        bundle = notice_source()

        def run_git(*args, **kwargs):
            self.assertEqual(args[:2], ("git", "show"))
            source = args[2].split(":", 1)[1]
            return subprocess.CompletedProcess(args, 0, stdout=basic[source])

        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / dev.ARCHIVE
            make_valid_archive(path, SHA, bundle)
            with patch.object(dev, "run", side_effect=run_git):
                dev.verify_archive(path, SHA, source_bundle=bundle)

            # Missing notice payload still passes member-type checks but fails inventory.
            missing = Path(work) / "missing.tar.gz"
            make_valid_archive(missing, SHA, bundle, omit=[
                "RustTube.app/Contents/Resources/THIRD-PARTY-NOTICES/COMPONENTS.tsv"])
            with patch.object(dev, "run", side_effect=run_git):
                with self.assertRaisesRegex(ValueError, "Incomplete bundle or notice inventory"):
                    dev.verify_archive(missing, SHA, source_bundle=bundle)

            # Same-size tampering of a notice payload must fail against the manifest/source.
            tampered_data = bundle["COMPONENTS.tsv"].replace(b"fixture", b"TAMPERX")
            self.assertEqual(len(tampered_data), len(bundle["COMPONENTS.tsv"]))
            tampered = Path(work) / "tampered.tar.gz"
            make_valid_archive(tampered, SHA, bundle, override={
                "RustTube.app/Contents/Resources/THIRD-PARTY-NOTICES/COMPONENTS.tsv": tampered_data})
            with patch.object(dev, "run", side_effect=run_git):
                with self.assertRaisesRegex(ValueError, "does not match source revision"):
                    dev.verify_archive(tampered, SHA, source_bundle=bundle)

            # A tampered archive manifest must fail against the source manifest.
            manifest_tamper = Path(work) / "manifest-tamper.tar.gz"
            fake_manifest = bundle["MANIFEST.tsv"].replace(b"COMPONENTS.tsv\t34", b"COMPONENTS.tsv\t35")
            self.assertNotEqual(fake_manifest, bundle["MANIFEST.tsv"])
            make_valid_archive(manifest_tamper, SHA, bundle, override={
                "RustTube.app/Contents/Resources/THIRD-PARTY-NOTICES/MANIFEST.tsv": fake_manifest})
            with patch.object(dev, "run", side_effect=run_git):
                with self.assertRaisesRegex(ValueError, "manifest does not match source revision"):
                    dev.verify_archive(manifest_tamper, SHA, source_bundle=bundle)

            # A source bundle whose payload no longer matches its manifest is rejected.
            bad_bundle = dict(bundle)
            bad_bundle["COMPONENTS.tsv"] = b"different\n"
            with patch.object(dev, "run", side_effect=run_git):
                with self.assertRaisesRegex(ValueError, "Source notice bundle hash mismatch"):
                    dev.verify_archive(path, SHA, source_bundle=bad_bundle)

    def test_checked_in_notice_bundle_coverage(self):
        repo = Path(__file__).resolve().parents[3]
        notice_dir = repo / "third_party" / "notices"
        manifest = (notice_dir / "MANIFEST.tsv").read_bytes()
        entries = dev.parse_notice_manifest(manifest)
        self.assertGreater(len(entries), 300)
        for relpath, (size, digest) in entries.items():
            data = (notice_dir / relpath).read_bytes()
            self.assertEqual(len(data), size, relpath)
            self.assertEqual(hashlib.sha256(data).hexdigest(), digest, relpath)
        components = (notice_dir / "COMPONENTS.tsv").read_text(encoding="utf-8").splitlines()
        header = components[0].split("\t")
        rows = [dict(zip(header, line.split("\t"))) for line in components[1:]]
        package_rows = [row for row in rows if row["component_type"] in ("crate", "vendor", "repository")]
        self.assertEqual(len(package_rows), 444)
        scopes = {}
        for row in package_rows:
            scopes[row["scope"]] = scopes.get(row["scope"], 0) + 1
        self.assertEqual(scopes, {"runtime": 375, "proc-macro": 30, "build": 39})
        required = {
            "THIRD-PARTY-NOTICES.txt", "COMPONENTS.tsv",
            "NOTICES/LICENSE-LUCIDE", "NOTICES/LICENSE-QUICKJS",
            "NOTICES/LICENSE-RUSQLITE-LIBSQLITE3-SYS",
            "NOTICES/SQLITE-BLESSING.txt", "NOTICES/GPUI-ATTRIBUTION.txt",
            "NOTICES/RING/LICENSE", "NOTICES/RING/LICENSE-BoringSSL",
            "NOTICES/RING/LICENSE-other-bits", "NOTICES/RING/LICENSE-fiat",
            "NOTICES/RING/LICENSE-once_cell-APACHE", "NOTICES/RING/LICENSE-once_cell-MIT",
            "VENDOR/gpui-pre/LICENSE-APACHE", "VENDOR/gpui-pre/PATCHES.md",
            "VENDOR/gpui-pre-apple/LICENSE-APACHE", "VENDOR/gpui-pre-apple/PATCHES.md",
            "SOURCE/option-ext-0.2.0/src/lib.rs", "SOURCE/option-ext-0.2.0/src/impl.rs",
            "SOURCE/option-ext-0.2.0/LICENSE.txt", "SOURCE/option-ext-0.2.0/Cargo.toml",
        }
        self.assertTrue(required.issubset(entries), required - set(entries))
        with open(repo / "docs/experimental/macos-intel-dev-redistribution-166-crates.tsv",
                  newline="", encoding="utf-8") as stream:
            inventory = list(csv.DictReader(stream, delimiter="\t"))
        component_keys = {(row["name"], row["version"], row["scope"], row["checksum"])
                          for row in package_rows}
        inventory_keys = {(row["name"], row["version"], row["scope"], row["checksum"])
                          for row in inventory}
        self.assertEqual(component_keys, inventory_keys)

    def test_partial_release_not_accepted_as_complete(self):
        with tempfile.TemporaryDirectory() as work:
            directory = Path(work)
            (directory / dev.ARCHIVE).write_bytes(b"fixture")
            asset = {"name": dev.ARCHIVE, "size": 7, "state": "uploaded",
                     "digest": "sha256:" + dev.digest(directory / dev.ARCHIVE)}
            release = {"assets": [asset]}
            self.assertEqual(dev.verify_assets(release, directory, complete=False),
                             {dev.CHECKSUM, dev.MANIFEST})
            with self.assertRaisesRegex(ValueError, "incomplete"):
                dev.verify_assets(release, directory, complete=True)
            asset["size"] = 6
            with self.assertRaisesRegex(ValueError, "verification failed"):
                dev.verify_assets(release, directory, complete=False)

    def test_paginated_draft_and_ambiguous_release(self):
        draft = {"tag_name": dev.PREFIX + SHA, "draft": True}
        with patch.object(dev, "text", return_value=json.dumps([[{"tag_name": "v1"}], [draft]])) as read:
            self.assertEqual(dev.releases(dev.PREFIX + SHA), draft)
            self.assertIn("--paginate", read.call_args.args)
        with patch.object(dev, "text", return_value=json.dumps([[draft], [draft]])):
            with self.assertRaisesRegex(ValueError, "Ambiguous"):
                dev.releases(dev.PREFIX + SHA)

    def test_ambiguous_upload_and_promotion_reconcile(self):
        with tempfile.TemporaryDirectory() as work:
            directory = Path(work)
            tag = dev.PREFIX + SHA
            release = {"id": 1, "tag_name": tag, "prerelease": True, "draft": True,
                       "assets": [], "html_url": f"https://github.com/{dev.REPO}/releases/tag/{tag}"}
            for name in (dev.ARCHIVE, dev.CHECKSUM, dev.MANIFEST):
                (directory / name).write_bytes(name.encode())

            def upload(*args, **kwargs):
                path = Path(args[4])
                release["assets"].append({
                    "name": path.name, "size": path.stat().st_size, "state": "uploaded",
                    "digest": "sha256:" + dev.digest(path),
                })
                raise subprocess.CalledProcessError(1, args)

            def promote(*args):
                release["draft"] = False
                raise subprocess.CalledProcessError(1, args)

            output = f"{SHA}\trefs/tags/{tag}"
            with patch.object(dev, "text", return_value=output), \
                 patch.object(dev, "releases", return_value=release), \
                 patch.object(dev, "run", side_effect=upload) as writes, \
                 patch.object(dev, "api", side_effect=promote), \
                 patch.object(dev.urllib.request, "urlopen",
                              side_effect=lambda *a, **k: io.StringIO(json.dumps(release))), \
                 contextlib.redirect_stdout(io.StringIO()):
                dev.publish(directory, SHA)
                dev.publish(directory, SHA)
                self.assertEqual(writes.call_count, 3)

    def test_guest_output_is_exact_and_never_uses_physical_mac(self):
        with tempfile.TemporaryDirectory() as work:
            directory = Path(work)
            transport = io.BytesIO()
            with tarfile.open(fileobj=transport, mode="w") as archive:
                for name, payload in (("SOURCE_SHA", b"b" * 40), (dev.ARCHIVE, b"archive"),
                                      (dev.ARCHIVE + ".sha256", b"sum")):
                    member = tarfile.TarInfo(name)
                    member.size = len(payload)
                    archive.addfile(member, io.BytesIO(payload))

            def capture(*args, **kwargs):
                if args[0] == "ssh":
                    self.assertEqual(args[-2], "rusttube-vm")
                    self.assertEqual(args[-1], f"bash -s -- {SHA}")
                    kwargs["stdout"].write(transport.getvalue())
                else:
                    self.assertEqual(args, ("bash", "tools/macos-vm/ensure-build-vm.sh",
                                            "--host", "rusttube-vm", "--container", "macos"))

            with patch.object(dev, "run", side_effect=capture) as calls:
                with self.assertRaisesRegex(ValueError, "SOURCE_SHA mismatch"):
                    dev.collect(directory, SHA, "bash")
                self.assertEqual(calls.call_count, 2)

    def test_same_sha_lock_and_failed_other_sha_preserve_last_good(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            peer_sha = "b" * 40
            peer_lock = root / (peer_sha + ".lock")
            peer_lock.mkdir()
            last_good = root / dev.ANCHOR
            last_good.mkdir()
            (last_good / dev.ARCHIVE).write_bytes(b"last good")
            with patch.object(sys, "argv", ["publish-dev.py", peer_sha, "--staging", work]), \
                 patch.object(dev, "run"), patch.object(dev, "collect") as collect, \
                 patch.object(dev, "publish") as publish, \
                 patch.object(dev, "text", side_effect=[peer_sha, "", f"{dev.ANCHOR}\n{peer_sha}"]):
                with self.assertRaises(FileExistsError):
                    dev.main()
                collect.assert_not_called()
                publish.assert_not_called()
            with patch.object(sys, "argv", ["publish-dev.py", SHA, "--staging", work]), \
                 patch.object(dev, "run"), patch.object(dev, "publish") as publish, \
                 patch.object(dev, "collect", side_effect=ValueError("build failed")) as collect, \
                 patch.object(dev, "text", side_effect=[SHA, "", f"{dev.ANCHOR}\n{peer_sha}\n{SHA}"]):
                with self.assertRaisesRegex(ValueError, "build failed"):
                    dev.main()
                collect.assert_called_once()
                publish.assert_not_called()
            self.assertTrue(peer_lock.is_dir())
            self.assertFalse((root / (SHA + ".lock")).exists())
            self.assertEqual((last_good / dev.ARCHIVE).read_bytes(), b"last good")


if __name__ == "__main__":
    unittest.main()
