import contextlib
import importlib.util
import io
import json
from pathlib import Path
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
                    dev.verify_archive(path, SHA)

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
