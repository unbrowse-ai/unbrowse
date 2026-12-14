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


    def test_an_artifact_member_outside_the_folder_is_not_extracted(self):
        # The check used to compare paths as text, so a sibling folder
        # whose name begins with the destination's (`dest-evil` beside
        # `dest`) passed it, and a symlink member pointing out was never
        # read at all: the member after it wrote through the link. Both
        # archives must be refused whole, with nothing written outside.
        def archive(members):
            buf = io.BytesIO()
            with tarfile.open(fileobj=buf, mode="w:gz") as tf:
                for name, data, link in members:
                    info = tarfile.TarInfo(name)
                    if link is not None:
                        info.type = tarfile.SYMTYPE
                        info.linkname = link
                        tf.addfile(info)
                    else:
                        info.size = len(data)
                        tf.addfile(info, io.BytesIO(data))
            return buf.getvalue()

        with tempfile.TemporaryDirectory() as tmp:
            base = pathlib.Path(tmp)
            cases = [
                ([("../dest-evil/pwn.txt", b"pwn", None)], base / "dest-evil" / "pwn.txt"),
                ([("link", None, str(base / "outside")), ("link/pwn.txt", b"pwn", None)],
                 base / "outside" / "pwn.txt"),
            ]
            for members, escaped in cases:
                dest = base / "dest"
                dest.mkdir(exist_ok=True)
                with patch.object(MOD.urllib.request, "urlopen",
                                  return_value=io.BytesIO(archive(members))):
                    with self.assertRaises(RuntimeError):
                        MOD.download_and_extract("https://example.test", None,
                                                 "runs/1/x.tar.gz", dest)
                self.assertFalse(escaped.exists(), f"{escaped} was written outside the folder")
            # An ordinary artifact, a link inside it included, still lands.
            dest = base / "plain"
            good = archive([("a.txt", b"hello\n", None), ("link", None, "a.txt")])
            with patch.object(MOD.urllib.request, "urlopen", return_value=io.BytesIO(good)):
                self.assertTrue(MOD.download_and_extract("https://example.test", None,
                                                         "runs/1/x.tar.gz", dest))
            self.assertEqual((dest / "a.txt").read_text(), "hello\n")


if __name__ == "__main__":
    unittest.main()
