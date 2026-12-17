"""The secret scan CI runs on every push and pull request (.github/scripts/secret_scan.py, UNB-383).

What a person saw (5 Dec 2026 scrub): core's tree is copied to the public unbrowse-ai/unbrowse, and before this guard
nothing stopped a key, a home folder or the Cloudflare account's workers.dev name (the owner's mail account) from being
committed and synced. The account name sat in .deploy/manifest.json and a workflow; a home folder in a contract script.
These tests plant each kind in a throwaway repository and require the scan to fail on it, and require the real tree to
pass. The planted values are put together at run time, so this file holds none of them."""
import hashlib
import importlib.util
import io
import os
import pathlib
import platform
import re
import subprocess
import tarfile
import tempfile
import unittest
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("secret_scan", ROOT / ".github/scripts/secret_scan.py")
secret_scan = importlib.util.module_from_spec(spec)
spec.loader.exec_module(secret_scan)

# A GitHub token's shape, made up: random-looking, never issued.
FAKE_TOKEN = "gh" + "p_" + "R8kq2Vw7Zt5Lm9Xc3Bn6Hj1Pd4Fs0Ga8Ye2Ku"
FAKE_HOME = "/home/" + "deck" + "/work/unbrowse-core/target"
FAKE_ACCOUNT = "https://dash-staging." + "ownersmail9x" + ".workers.dev"


def repo(top, files):
    top.mkdir(parents=True)
    subprocess.run(["git", "init", "-q"], cwd=top, check=True)
    (top / ".gitleaks.toml").write_text((ROOT / ".gitleaks.toml").read_text())
    for name, text in files.items():
        (top / name).parent.mkdir(parents=True, exist_ok=True)
        (top / name).write_text(text)
    subprocess.run(["git", "add", "-A"], cwd=top, check=True)
    return top


class CachedGitleaks(unittest.TestCase):
    def test_a_cached_gitleaks_that_is_not_the_pinned_version_is_fetched_again(self):
        with tempfile.TemporaryDirectory() as tmp:
            cache = pathlib.Path(tmp) / "unbrowse-gitleaks" / secret_scan.VERSION
            cache.mkdir(parents=True)
            binary = cache / "gitleaks"
            binary.write_text("#!/bin/sh\necho 0.0.0\n")
            binary.chmod(0o755)
            fresh = ("#!/bin/sh\necho " + secret_scan.VERSION + "\n").encode()
            archive = io.BytesIO()
            with tarfile.open(fileobj=archive, mode="w:gz") as tar:
                info = tarfile.TarInfo("gitleaks")
                info.size = len(fresh)
                info.mode = 0o755
                tar.addfile(info, io.BytesIO(fresh))
            payload = archive.getvalue()
            fetched = []

            def fetch(url, timeout=None):
                fetched.append(url)
                return io.BytesIO(payload)

            key = (platform.system(), platform.machine())
            with mock.patch.dict(os.environ, {"XDG_CACHE_HOME": tmp}), \
                    mock.patch.dict(secret_scan.SHA256, {key: ("linux_x64", hashlib.sha256(payload).hexdigest())}), \
                    mock.patch.object(secret_scan.shutil, "which", return_value=None), \
                    mock.patch.object(secret_scan.urllib.request, "urlopen", fetch):
                os.environ.pop("GITLEAKS", None)
                got = secret_scan.gitleaks()
            self.assertTrue(fetched, "pinned download was not fetched again")
            self.assertEqual(got, str(binary))
            self.assertEqual(binary.read_bytes(), fresh)


class SecretScan(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = secret_scan.gitleaks()

    def scan(self, files):
        with tempfile.TemporaryDirectory() as tmp:
            return secret_scan.scan(repo(pathlib.Path(tmp) / "r", files), self.binary)

    def test_the_tracked_tree_holds_no_secret(self):
        lines, ok = secret_scan.scan(ROOT, self.binary)
        self.assertTrue(ok, "\n" + "\n".join(lines))

    def test_a_key_committed_to_core_fails_the_scan_before_it_can_sync_public(self):
        lines, ok = self.scan({"src/config.js": f'const token = "{FAKE_TOKEN}";\n', "README.md": "nothing here\n"})
        self.assertFalse(ok)
        self.assertTrue(lines and all(l.startswith("src/config.js:1: ") for l in lines), lines)
        self.assertTrue(any(re.match(r"src/config\.js:1: github-pat \(fingerprint [0-9a-f]{12}\)", l) for l in lines), lines)
        self.assertNotIn(FAKE_TOKEN, "\n".join(lines), "a finding never prints the value")

    def test_a_home_folder_and_the_accounts_workers_dev_name_fail_the_scan(self):
        lines, ok = self.scan({"run.sh": f"ln -s {FAKE_HOME} target\n", "deploy.json": f'{{"url": "{FAKE_ACCOUNT}"}}\n'})
        self.assertFalse(ok)
        self.assertEqual(sorted(l.split(" (")[0] for l in lines),
                         ["deploy.json:1: workers-dev-account", "run.sh:1: home-folder"])

    def test_placeholders_pass(self):
        lines, ok = self.scan({"doc.md": "https://w.$CF_WORKERS_SUBDOMAIN.workers.dev and https://w.example.workers.dev "
                                         "and /Users/runner/work and /home/user/.config\n"})
        self.assertTrue(ok, lines)

    def test_a_known_fake_passes_only_with_its_reason_and_a_stale_line_is_named(self):
        files = {"t/test_x.py": f'TOKEN = "{FAKE_TOKEN}"\n'}
        lines, ok = self.scan(files)
        keys = [re.sub(r"^([^:]+):\d+: (\S+) \(fingerprint ([0-9a-f]+)\).*", r"\1:\2:\3", l) for l in lines]
        self.assertFalse(ok)
        lines, ok = self.scan({**files, ".github/secret-scan-allowlist": "".join(f"{k}\tmade up for this test\n" for k in keys)})
        self.assertTrue(ok, lines)
        lines, ok = self.scan({**files, ".github/secret-scan-allowlist": "".join(f"{k}\n" for k in keys)})
        self.assertFalse(ok)
        self.assertTrue(any("with a reason" in l for l in lines), lines)
        lines, ok = self.scan({"a.txt": "x\n", ".github/secret-scan-allowlist": "gone.py:jwt:0123456789ab\tit was made up once\n"})
        self.assertTrue(ok)
        self.assertTrue(any("matches nothing now" in l for l in lines), lines)

    def test_only_tracked_files_are_read(self):
        with tempfile.TemporaryDirectory() as tmp:
            top = repo(pathlib.Path(tmp) / "r", {"a.txt": "x\n"})
            (top / "build.log").write_text(f"token={FAKE_TOKEN}\n")  # untracked, as target/ and node_modules are
            lines, ok = secret_scan.scan(top, self.binary)
            self.assertTrue(ok, lines)

    def test_tracked_symlinks_and_large_files_are_scanned(self):
        with tempfile.TemporaryDirectory() as tmp:
            top = repo(pathlib.Path(tmp) / "r", {"a.txt": "x\n"})
            (top / "link_home").symlink_to(FAKE_HOME)
            (top / "link_token").symlink_to(f"../{FAKE_TOKEN}")
            outside = pathlib.Path(tmp) / "outside.txt"
            outside.write_text(f'TOKEN = "{FAKE_TOKEN}"\n')
            (top / "link_outside").symlink_to("../outside.txt")
            (top / "big.txt").write_text(("a" * 6_000_000) + f'\nTOKEN = "{FAKE_TOKEN}"\n')
            subprocess.run(["git", "add", "-A"], cwd=top, check=True)
            lines, ok = secret_scan.scan(top, self.binary)
            self.assertFalse(ok)
            joined = "\n".join(lines)
            self.assertIn("link_home:1: home-folder", joined)
            self.assertIn("link_token:1: github-pat", joined)
            self.assertNotIn("link_outside", joined, "untracked symlink targets must not be read or copied")
            self.assertIn("big.txt:2: github-pat", joined)


if __name__ == "__main__":
    unittest.main()
