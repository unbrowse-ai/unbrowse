#!/usr/bin/env python3
"""Standing regression check: `unb do` parses `--browser auto|if_present|never` into the /v1/do JSON body."""

from __future__ import annotations

import os
import re
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class UnbDoBrowserFlagTests(unittest.TestCase):
    def test_unb_do_browser_policy_unit_tests_run_and_pass(self) -> None:
        manifest = ROOT / "unbrowse-node" / "Cargo.toml"
        res = subprocess.run(
            [
                "cargo",
                "test",
                "--manifest-path",
                str(manifest),
                "-p",
                "unbrowse-node-app",
                "--bin",
                "unb",
                "do_can_pass_its_browser_policy",
            ],
            cwd=ROOT,
            env=os.environ.copy(),
            text=True,
            capture_output=True,
        )
        self.assertEqual(res.returncode, 0, f"unb do browser tests failed:\n{res.stdout}\n{res.stderr}")
        m = re.search(r"test result: ok\. (\d+) passed; 0 failed;", res.stdout)
        self.assertIsNotNone(m, f"missing cargo test summary:\n{res.stdout}")
        assert m is not None
        self.assertGreaterEqual(
            int(m.group(1)),
            1,
            f"expected >=1 unb do browser policy test to run, got {m.group(1)}:\n{res.stdout}",
        )

    def test_unb_usage_and_cli_docs_mention_do_browser_flag(self) -> None:
        unb_rs = (ROOT / "unbrowse-node" / "app" / "src" / "bin" / "unb.rs").read_text(encoding="utf-8")
        self.assertRegex(
            unb_rs,
            r'"do"\s*=>\s*"[^"]*--browser auto\|if_present\|never',
            "unb do --help must document --browser auto|if_present|never",
        )
        cli_md = (ROOT / "docs" / "CLI.md").read_text(encoding="utf-8")
        self.assertRegex(
            cli_md,
            r"unb do[^\n]*--browser auto\\?\|if_present\\?\|never",
            "docs/CLI.md must document --browser on unb do",
        )

    def test_npm_install_gate_uses_async_spawn_for_in_process_fixture_server(self) -> None:
        gate = (ROOT / ".github" / "scripts" / "npm-install-gate.mjs").read_text(encoding="utf-8")
        self.assertIn(
            'await runCmdAsync(unbrowseLive, ["do",',
            gate,
            "npm-install-gate.mjs must not block its own event loop with spawnSync while fixtureServer serves unbrowse do",
        )

    def test_connect_e2e_expects_exit_2_without_terminal(self) -> None:
        script = (ROOT / "unbrowse-node" / "scripts" / "connect-e2e.sh").read_text(encoding="utf-8")
        self.assertIn(
            '[ "$rc" -eq 2 ]',
            script,
            "connect-e2e.sh must assert exit 2 when `unb connect` runs without a terminal or --yes (UNB-372)",
        )


if __name__ == "__main__":
    unittest.main(verbosity=2)
