#!/usr/bin/env python3
"""Standing regression contract for Unbrowse's built-in age-encrypted fallback keystore.

Verifies that when no working OS keystore is available (headless Linux, container, VM, or
explicit scratch-home fallback), unbrowse-core + unbrowse-node store the root key and seed
words in an audited open-source age v0.13 encrypted keystore (`keystore.age`), never as a
plaintext `root.key`, supporting both zero-config machine-sealed mode and hardened
`UNBROWSE_KEYSTORE_PASSPHRASE` scrypt mode, seamlessly migrating legacy plaintext `root.key`.
"""
from __future__ import annotations

import pathlib
import re
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


def run_cargo(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["cargo", "test", "--manifest-path", str(ROOT / "unbrowse-node/Cargo.toml"), *args],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
    )


class AgeEncryptedFallbackKeystore(unittest.TestCase):
    def test_core_depends_on_audited_age_crate(self) -> None:
        cargo_toml = (ROOT / "unbrowse-node/crates/core/Cargo.toml").read_text(encoding="utf-8")
        self.assertRegex(
            cargo_toml,
            r'(?m)^age\s*=\s*\{[^}]*version\s*=\s*"0\.13',
            "unbrowse-core must depend on age 0.13 for the built-in encrypted fallback keystore",
        )

    def test_install_and_antithesis_scripts_recognize_keystore_age(self) -> None:
        install_check = (ROOT / "scripts/install-check/install-check.sh").read_text(encoding="utf-8")
        self.assertIn(
            "keystore.age",
            install_check,
            "install-check.sh must accept keystore.age for release scratch-home fallback nodes",
        )
        antithesis = (ROOT / "antithesis/node/entrypoint.sh").read_text(encoding="utf-8")
        self.assertIn(
            "keystore.age",
            antithesis,
            "antithesis/node/entrypoint.sh must treat keystore.age as an already-seeded node home",
        )

    def test_unbrowse_core_age_store_tests_pass(self) -> None:
        res = run_cargo("-p", "unbrowse-core", "age_store_", "--", "--nocapture")
        output = res.stdout + res.stderr
        self.assertEqual(res.returncode, 0, output)
        m = re.search(r"(\d+)\s+passed;\s+0\s+failed", res.stdout)
        self.assertIsNotNone(m, output)
        assert m is not None
        self.assertGreaterEqual(int(m.group(1)), 4, output)

    def test_unbrowse_node_release_age_fallback_tests_pass(self) -> None:
        res = run_cargo(
            "-p",
            "unbrowse-node-app",
            "--bin",
            "unbrowse-node",
            "age_fallback_keystore",
            "--",
            "--nocapture",
        )
        output = res.stdout + res.stderr
        self.assertEqual(res.returncode, 0, output)
        m = re.search(r"(\d+)\s+passed;\s+0\s+failed", res.stdout)
        self.assertIsNotNone(m, output)
        assert m is not None
        self.assertGreaterEqual(int(m.group(1)), 2, output)


if __name__ == "__main__":
    unittest.main()
