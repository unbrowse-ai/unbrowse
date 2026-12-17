#!/usr/bin/env python3
"""Regression guard: onboarding includes optional Sign up and Log in across both CLI and GUI."""
from __future__ import annotations

import os
import pathlib
import shutil
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


def find_zig() -> str:
    found = shutil.which("zig")
    if found:
        return found
    local = pathlib.Path.home() / ".local" / "zig" / "zig"
    if local.exists():
        return str(local)
    raise AssertionError("zig binary not found on PATH or ~/.local/zig/zig")


class OnboardingOptionalSignUpLogin(unittest.TestCase):
    def test_node_and_cli_optional_signup_login_tests_pass(self) -> None:
        for filt in [
            "link_start_mode_appends_signup_or_login_to_fragment",
            "onboard_interactive_offers_signup_login_and_skip",
            "onboard_non_interactive_and_headless_skip_account_cleanly",
            "cli_routes_sign_up_and_login_commands",
            "the_agent_api_manifest_is_current",
        ]:
            proc = subprocess.run(
                [
                    "cargo",
                    "test",
                    "--manifest-path",
                    str(ROOT / "unbrowse-node/Cargo.toml"),
                    "-p",
                    "unbrowse-node-app",
                    "--bin",
                    "unbrowse-node",
                    filt,
                    "--",
                    "--nocapture",
                ],
                cwd=ROOT,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, f"{filt} failed:\n{proc.stdout}\n{proc.stderr}")
            self.assertNotIn("0 passed; 0 failed", proc.stdout, f"{filt} matched 0 tests:\n{proc.stdout}")

    def test_sdk_cli_routes_signup_and_login_and_codegen_is_current(self) -> None:
        ts_cli = (ROOT / "unbrowse-sdk/typescript/src/cli.ts").read_text()
        py_cli = (ROOT / "unbrowse-sdk/python/src/unbrowse/cli.py").read_text()
        for label, text in [("ts", ts_cli), ("py", py_cli)]:
            self.assertIn('"sign-up"', text, f"{label} cli missing sign-up command")
            self.assertIn('"login"', text, f"{label} cli missing login command")

        codegen = subprocess.run(
            ["python3", "-I", str(ROOT / "unbrowse-sdk/codegen/generate.py"), "--check"],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(codegen.returncode, 0, codegen.stdout + codegen.stderr)

    def test_gui_window_onboarding_signup_login_and_skip_tests_pass(self) -> None:
        sign_in_zig = (ROOT / "unbrowse-node/window/src/screens/sign_in.zig").read_text()
        self.assertIn("Sign up", sign_in_zig)
        self.assertIn("Log in", sign_in_zig)
        self.assertIn("Skip for now", sign_in_zig)

        zig = find_zig()
        env = os.environ.copy()
        proc = subprocess.run(
            [zig, "build", "test"],
            cwd=ROOT / "unbrowse-node/window",
            env=env,
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)


if __name__ == "__main__":
    unittest.main()
