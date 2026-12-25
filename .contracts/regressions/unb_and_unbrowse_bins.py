#!/usr/bin/env python3
"""Regression guard for Bug 1 (grokbot): both `unb` and `unbrowse` commands are exposed on PATH
across npm, Python, and Linux .deb installs, and invoking `unb` via the SDK wrapper never
self-recurses when no native binary directory is present.
"""
from __future__ import annotations

import json
import pathlib
import subprocess
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


class UnbAndUnbrowseBins(unittest.TestCase):
    def test_npm_package_exposes_both_unbrowse_and_unb(self) -> None:
        pkg = json.loads((ROOT / "unbrowse-sdk/typescript/package.json").read_text(encoding="utf-8"))
        bins = pkg.get("bin") or {}
        self.assertEqual(bins.get("unbrowse"), "dist/cli.js")
        self.assertEqual(bins.get("unb"), "dist/cli.js")

    def test_python_package_exposes_both_unbrowse_and_unb(self) -> None:
        text = (ROOT / "unbrowse-sdk/python/pyproject.toml").read_text(encoding="utf-8")
        scripts = text.split("[project.scripts]", 1)[1].split("\n[", 1)[0]
        self.assertIn('unbrowse = "unbrowse.cli:main"', scripts)
        self.assertIn('unb = "unbrowse.cli:main"', scripts)

    def test_linux_deb_symlinks_both_unb_and_unbrowse(self) -> None:
        script = (ROOT / ".github/scripts/package-linux-deb.sh").read_text(encoding="utf-8")
        self.assertIn('ln -s "/opt/unbrowse/unb" "$pkg/usr/bin/unbrowse"', script)

    def test_ts_and_python_cli_self_recursion_guards_pass(self) -> None:
        ts_build = subprocess.run(
            ["npm", "run", "build"],
            cwd=ROOT / "unbrowse-sdk/typescript",
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(ts_build.returncode, 0, ts_build.stdout + ts_build.stderr)
        ts_test = subprocess.run(
            ["node", "--test", "--test-timeout=10000", "test/cli-mcp.test.mjs", "test/cli-run.test.mjs"],
            cwd=ROOT / "unbrowse-sdk/typescript",
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(ts_test.returncode, 0, ts_test.stdout + ts_test.stderr)
        py_test = subprocess.run(
            [
                sys.executable,
                "-m",
                "unittest",
                "tests.test_cli_main.Cli.test_with_no_programs_folder_the_program_is_the_one_on_the_path_else_its_bare_name",
                "tests.test_cli_main.Cli.test_unb_wrapper_on_path_never_self_execs_when_no_programs_folder_exists",
                "tests.test_cli_main.Cli.test_a_program_that_is_not_there_is_said_plainly_with_the_exit_code_127",
                "tests.test_cli_main.Cli.test_start_and_the_nodes_own_commands_run_unbrowse_node_the_rest_run_unb",
            ],
            cwd=ROOT / "unbrowse-sdk/python",
            text=True,
            capture_output=True,
            check=False,
            env={**__import__("os").environ, "PYTHONPATH": str(ROOT / "unbrowse-sdk/python/src")},
        )
        self.assertEqual(py_test.returncode, 0, py_test.stdout + py_test.stderr)


if __name__ == "__main__":
    unittest.main()
