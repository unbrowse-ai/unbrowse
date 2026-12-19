#!/usr/bin/env python3
"""Unit tests for the local Mac CI/CD runner (scripts/local-ci)."""

import io
import json
import os
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LOCAL_CI = Path(__file__).resolve().parent


class TestLocalCi(unittest.TestCase):
    def test_list_jobs_covers_ci_surface(self):
        proc = subprocess.run(
            [sys.executable, "-I", str(LOCAL_CI / "run.py"), "--list"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        jobs = {line.split()[0] for line in proc.stdout.splitlines() if line.strip()}
        expected = {"secret", "scripts", "short", "sdk-ts", "sdk-py", "window", "lint", "node", "engine"}
        self.assertTrue(expected.issubset(jobs), f"missing jobs: {expected - jobs}")

    def test_dry_run_all_succeeds_without_running_commands(self):
        proc = subprocess.run(
            [sys.executable, "-I", str(LOCAL_CI / "run.py"), "--dry-run", "--all"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIn("DRY_RUN", proc.stdout)
        self.assertIn("secret_scan.py", proc.stdout)
        self.assertIn("zig build test", proc.stdout)
        self.assertIn("cargo clippy", proc.stdout)

    def test_receipt_gate_blocks_unverified_sha_and_accepts_passing_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            receipt_dir = Path(tmp)
            sha = "a" * 40
            # Missing receipt must fail
            fail = subprocess.run(
                [
                    sys.executable,
                    "-I",
                    str(LOCAL_CI / "run.py"),
                    "--verify-receipt",
                    sha,
                    "--receipt-dir",
                    str(receipt_dir),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(fail.returncode, 0, "unverified SHA must be refused")

            # Failing receipt must also fail
            (receipt_dir / f"{sha}.json").write_text(
                json.dumps({"sha": sha, "ok": False, "all_jobs": True, "jobs": {"secret": {"ok": False}}})
            )
            fail2 = subprocess.run(
                [
                    sys.executable,
                    "-I",
                    str(LOCAL_CI / "run.py"),
                    "--verify-receipt",
                    sha,
                    "--receipt-dir",
                    str(receipt_dir),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(fail2.returncode, 0, "failing receipt must be refused")

            # Passing full receipt must succeed
            (receipt_dir / f"{sha}.json").write_text(
                json.dumps({"sha": sha, "ok": True, "all_jobs": True, "jobs": {"secret": {"ok": True}}})
            )
            ok = subprocess.run(
                [
                    sys.executable,
                    "-I",
                    str(LOCAL_CI / "run.py"),
                    "--verify-receipt",
                    sha,
                    "--receipt-dir",
                    str(receipt_dir),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertEqual(ok.returncode, 0, ok.stderr)
            self.assertIn("LOCAL_CI_RECEIPT_OK", ok.stdout)

    def test_build_deb_produces_valid_debian_archive(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            bins = tmp_path / "bins"
            bins.mkdir()
            for name in ("unbrowse-node", "unb", "agent-browser", "unbrowse-window"):
                p = bins / name
                p.write_bytes(b"#!/bin/sh\necho ok\n")
                p.chmod(0o755)
            out_deb = tmp_path / "unbrowse_13.23.0-rc.9_amd64.deb"
            proc = subprocess.run(
                [
                    sys.executable,
                    "-I",
                    str(LOCAL_CI / "build_deb.py"),
                    "--version",
                    "13.23.0-rc.9",
                    "--arch",
                    "amd64",
                    "--bin-dir",
                    str(bins),
                    "--window-bin",
                    str(bins / "unbrowse-window"),
                    "--out",
                    str(out_deb),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            raw = out_deb.read_bytes()
            self.assertTrue(raw.startswith(b"!<arch>\n"))

            # Parse ar members
            members = {}
            pos = 8
            while pos < len(raw):
                hdr = raw[pos : pos + 60]
                self.assertEqual(len(hdr), 60)
                name = hdr[:16].decode("ascii").strip().rstrip("/")
                size = int(hdr[48:58].decode("ascii").strip())
                payload = raw[pos + 60 : pos + 60 + size]
                members[name] = payload
                pos += 60 + size + (size % 2)

            self.assertEqual(list(members.keys()), ["debian-binary", "control.tar.gz", "data.tar.gz"])
            self.assertEqual(members["debian-binary"], b"2.0\n")

            with tarfile.open(fileobj=io.BytesIO(members["control.tar.gz"]), mode="r:gz") as tf:
                ctrl = tf.extractfile("./control").read().decode("utf-8")
            self.assertIn("Package: unbrowse\n", ctrl)
            self.assertIn("Version: 13.23.0~rc.9\n", ctrl)
            self.assertIn("Architecture: amd64\n", ctrl)

            with tarfile.open(fileobj=io.BytesIO(members["data.tar.gz"]), mode="r:gz") as tf:
                names = set(tf.getnames())
            for expected in (
                "./opt/unbrowse/unbrowse-node",
                "./opt/unbrowse/unb",
                "./opt/unbrowse/agent-browser",
                "./opt/unbrowse/unbrowse-window",
                "./usr/bin/unbrowse",
                "./usr/bin/unb",
                "./usr/bin/unbrowse-node",
                "./usr/bin/unbrowse-window",
                "./usr/share/applications/unbrowse.desktop",
            ):
                self.assertIn(expected, names)

    def test_release_preflight(self):
        release = LOCAL_CI / "release.sh"
        script = release.read_text()
        self.assertIn("check_notary_profile\n", script)
        self.assertLess(script.index("check_unused_version"), script.index("worktree add"))
        self.assertLess(script.rindex("check_unused_version"), script.index("wrangler r2 object put"))
        self.assertLess(script.index("check_notary_profile\n"), script.index("git -C \"$ROOT\" worktree add"))
        self.assertLess(script.index("publish_verified\n"), script.index("gh release create"))
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "SHA256SUMS").write_text("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  app.dmg\n")
            harness = r"""
set -euo pipefail
source "$1"
OUT="$PWD"
TAG=vtest
sleep() { :; }
xcrun() {
    echo "$*" >> attempts
    [ "$(wc -l < attempts)" -ge 2 ] && [ "$2" = history ] && [ "$4" = "$expected" ]
}
curl() {
    case "${!#}" in
      https://unbrowse.ai/releases/vtest/SHA256SUMS) cat SHA256SUMS ;;
      https://unbrowse.ai/releases/vtest/app.dmg) printf %s "$bytes" ;;
      *) return 1 ;;
    esac
}
unset APPLE_API_KEY APPLE_API_KEY_ID APPLE_API_ISSUER
export NOTARY_PROFILE="$2"
expected="$3"
bytes="$4"
: > attempts
check_notary_profile
verify_downloads
"""
            for profile, expected, data, success, attempts in [
                ("", "unbrowse-notary", "abc", True, 2),
                ("custom", "custom", "abc", True, 2),
                ("missing", "custom", "abc", False, 3),
                ("custom", "custom", "bad", False, 2),
            ]:
                p = subprocess.run(["bash", "-c", harness, "test", str(LOCAL_CI / "release_checks.sh"),
                                    profile, expected, data], cwd=root, capture_output=True, text=True)
                self.assertEqual(p.returncode == 0, success, p.stderr)
                self.assertEqual((root / "attempts").read_text().splitlines(),
                                 ["notarytool history --keychain-profile " + (profile or "unbrowse-notary")] * attempts)

    def test_release_refuses_partial_rollout(self):
        harness = r"""
set -euo pipefail
source "$1"
VERSION=1.2.3-rc.1
TAG=v$VERSION
UPLOAD_R2=1
git() { [ "$1" = ls-remote ]; }
curl() {
  case "${!#}" in
    *windows-x64-setup.exe) echo "$windows" ;;
    *) echo 404 ;;
  esac
}
windows="$2"
check_unused_version
"""
        for status in ("200", "403", "503", "404"):
            p = subprocess.run(["bash", "-c", harness, "test", str(LOCAL_CI / "release_checks.sh"),
                                status], capture_output=True, text=True)
            self.assertEqual(p.returncode == 0, status == "404", p.stderr)

    def test_release_script_has_valid_shell_syntax(self):
        proc = subprocess.run(
            ["bash", "-n", str(LOCAL_CI / "release.sh")],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)


if __name__ == "__main__":
    unittest.main()
