#!/usr/bin/env python3
"""Regression guard for Bug 2 (grokbot): on a headless Linux host with no Secret Service / keyring,
FileStore passes over an unavailable legacy OS keystore during migration so ~/.unbrowse/root.key
and the node's first agent key are created cleanly, while still refusing an explicit owner refusal.
"""
from __future__ import annotations

import pathlib
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


class HeadlessLinuxKeystoreFallback(unittest.TestCase):
    def test_filestore_and_root_store_headless_fallback_tests_pass(self) -> None:
        core = subprocess.run(
            [
                "cargo",
                "test",
                "--manifest-path",
                str(ROOT / "unbrowse-node/Cargo.toml"),
                "-p",
                "unbrowse-core",
                "a_file_store_passes_over_an_unavailable_migration_keystore",
                "--",
                "--nocapture",
            ],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(core.returncode, 0, core.stdout + core.stderr)
        self.assertIn("1 passed", core.stdout, core.stdout + core.stderr)

        refusal = subprocess.run(
            [
                "cargo",
                "test",
                "--manifest-path",
                str(ROOT / "unbrowse-node/Cargo.toml"),
                "-p",
                "unbrowse-core",
                "a_file_store_refuses_when_the_owner_cancels_migration",
                "--",
                "--nocapture",
            ],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(refusal.returncode, 0, refusal.stdout + refusal.stderr)
        self.assertIn("1 passed", refusal.stdout, refusal.stdout + refusal.stderr)

        app = subprocess.run(
            [
                "cargo",
                "test",
                "--manifest-path",
                str(ROOT / "unbrowse-node/Cargo.toml"),
                "-p",
                "unbrowse-node-app",
                "--bin",
                "unbrowse-node",
                "an_unreliable_keystore_is_not_asked_to_migrate_a_file_key",
                "--",
                "--nocapture",
            ],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(app.returncode, 0, app.stdout + app.stderr)
        self.assertIn("1 passed", app.stdout, app.stdout + app.stderr)


if __name__ == "__main__":
    unittest.main()
