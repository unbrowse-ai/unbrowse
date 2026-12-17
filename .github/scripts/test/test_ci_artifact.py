"""Unit tests for ci_artifact.py parallel multipart upload, fast gzip, and parallel prefix download."""
from __future__ import annotations

import importlib.util
import io
import pathlib
import tarfile
import tempfile
import threading
import unittest
from unittest.mock import patch

ROOT = pathlib.Path(__file__).resolve().parents[3]
SPEC = importlib.util.spec_from_file_location("ci_artifact", ROOT / ".github/scripts/ci_artifact.py")
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


class CiArtifactTest(unittest.TestCase):
    def test_pack_paths_creates_valid_gzip_tarball(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = pathlib.Path(tmp) / "src"
            src.mkdir()
            (src / "a.txt").write_text("hello world\n")
            (src / "sub").mkdir()
            (src / "sub" / "b.txt").write_text("nested\n")
            out = pathlib.Path(tmp) / "out.tar.gz"
            count = MOD.pack_paths([str(src)], out)
            self.assertEqual(count, 2)
            with tarfile.open(out, "r:gz") as tf:
                names = sorted(tf.getnames())
            self.assertEqual(names, ["a.txt", "sub/b.txt"])

    def test_upload_file_parallel_multipart_preserves_part_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            blob = pathlib.Path(tmp) / "big.bin"
            blob.write_bytes(b"A" * 100 + b"B" * 100 + b"C" * 50)
            calls = []
            lock = threading.Lock()

            def fake_request(method, url, token, body=None, content_type="application/json"):
                with lock:
                    calls.append((method, url, len(body) if body else 0))
                if "/multipart/create" in url:
                    return {"uploadId": "up-1"}
                if "/multipart/part" in url:
                    part_num = int(url.split("partNumber=")[1].split("&")[0])
                    return {"partNumber": part_num, "etag": f"etag-{part_num}"}
                if "/multipart/complete" in url:
                    import json
                    payload = json.loads(body.decode())
                    self.assertEqual([p["partNumber"] for p in payload["parts"]], [1, 2, 3])
                    return {"ok": True}
                raise AssertionError(f"unexpected call: {method} {url}")

            with patch.object(MOD, "CHUNK_BYTES", 100), patch.object(MOD, "request_json", side_effect=fake_request):
                MOD.upload_file("https://example.test", "tok", "runs/1/x.tar.gz", blob)
            part_calls = [c for c in calls if "/multipart/part" in c[1]]
            self.assertEqual(len(part_calls), 3)

    def _extract(self, payload, dest):
        class Resp:
            def __init__(self, data):
                self._io = io.BytesIO(data)

            def __enter__(self):
                return self

            def __exit__(self, *exc):
                return False

            def read(self, size=-1):
                return self._io.read(size)

        with patch.object(MOD.urllib.request, "urlopen", return_value=Resp(payload)):
            return MOD.download_and_extract("https://example.test", "tok", "runs/1/x.tar.gz", dest)

    def test_download_refuses_a_member_that_escapes_into_a_sibling_folder(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            buf = io.BytesIO()
            with tarfile.open(fileobj=buf, mode="w:gz") as tf:
                data = b"pwn"
                info = tarfile.TarInfo("../cov-evil/pwn.txt")
                info.size = len(data)
                tf.addfile(info, io.BytesIO(data))
            with self.assertRaises(RuntimeError):
                self._extract(buf.getvalue(), root / "cov")
            self.assertFalse((root / "cov-evil" / "pwn.txt").exists())

    def test_download_refuses_a_member_through_a_planted_symlink(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            outside = root / "outside"
            outside.mkdir()
            buf = io.BytesIO()
            with tarfile.open(fileobj=buf, mode="w:gz") as tf:
                link = tarfile.TarInfo("link")
                link.type = tarfile.SYMTYPE
                link.linkname = "../outside"
                tf.addfile(link)
                data = b"pwn"
                info = tarfile.TarInfo("link/pwn.txt")
                info.size = len(data)
                tf.addfile(info, io.BytesIO(data))
            with self.assertRaises(RuntimeError):
                self._extract(buf.getvalue(), root / "cov")
            self.assertFalse((outside / "pwn.txt").exists())

    def test_get_prefix_downloads_multiple_artifacts_in_parallel(self):
        with tempfile.TemporaryDirectory() as tmp:
            seen = []
            lock = threading.Lock()

            def fake_dl(url_base, token, key, target):
                with lock:
                    seen.append((key, target.name))
                return True

            class Args:
                prefix = "cov-"
                path = tmp
                optional = False
                per_artifact_dir = True

            with (
                patch.object(MOD, "oidc_token", return_value="tok"),
                patch.object(MOD, "base_url", return_value="https://example.test"),
                patch.object(MOD, "run_id", return_value="42"),
                patch.object(MOD, "request_json", return_value={"keys": [{"key": "runs/42/cov-a.tar.gz"}, {"key": "runs/42/cov-b.tar.gz"}]}),
                patch.object(MOD, "download_and_extract", side_effect=fake_dl),
            ):
                rc = MOD.cmd_get_prefix(Args())
            self.assertEqual(rc, 0)
            self.assertEqual(sorted(seen), [("runs/42/cov-a.tar.gz", "cov-a"), ("runs/42/cov-b.tar.gz", "cov-b")])


    def test_a_listed_artifact_that_is_not_there_fails_the_prefix_download(self):
        # A listed key whose download answers 404 (download_and_extract
        # returns False) used to be silently dropped: the prefix download
        # exited 0 with an artifact missing, where cmd_get already fails
        # on exactly that unless --optional was given.
        with tempfile.TemporaryDirectory() as tmp:
            def fake_dl(url_base, token, key, target):
                return key.endswith("cov-a.tar.gz")

            class Args:
                prefix = "cov-"
                path = tmp
                optional = False
                per_artifact_dir = True

            with (
                patch.object(MOD, "oidc_token", return_value="tok"),
                patch.object(MOD, "base_url", return_value="https://example.test"),
                patch.object(MOD, "run_id", return_value="42"),
                patch.object(MOD, "request_json", return_value={"keys": [{"key": "runs/42/cov-a.tar.gz"}, {"key": "runs/42/cov-b.tar.gz"}]}),
                patch.object(MOD, "download_and_extract", side_effect=fake_dl),
            ):
                rc = MOD.cmd_get_prefix(Args())
                Args.optional = True
                rc_optional = MOD.cmd_get_prefix(Args())
            self.assertEqual(rc, 1)
            self.assertEqual(rc_optional, 0)

if __name__ == "__main__":
    unittest.main()
