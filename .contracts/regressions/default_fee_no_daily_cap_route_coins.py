#!/usr/bin/env python3
"""Standing regression contract:
1. Default fee ($0.01 USDC) applies without having to set a fee on chain first.
2. Default sharing removes the 5 listings/day (and 20/day) daily cap when list_per_day is unset.
3. Route coin holdings and UI show what route (description + site) is being shared.
"""
from __future__ import annotations

import os
import pathlib
import re
import shutil
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


def find_zig() -> str:
    found = shutil.which("zig")
    if found:
        return found
    for candidate in (
        pathlib.Path.home() / ".local/zig/zig",
        pathlib.Path.home() / "tools/zig-aarch64-macos-0.17.0/zig",
    ):
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
    raise AssertionError("zig binary not found on PATH or ~/.local/zig/zig")


class DefaultFeeNoDailyCapRouteCoins(unittest.TestCase):
    def test_rust_default_fee_uncapped_autolist_and_route_coin_names(self) -> None:
        for test_name in (
            "default_fee_applies_without_setting_one_on_chain",
            "default_sharing_has_no_daily_listing_cap",
            "route_coin_holdings_carry_route_site_and_description",
        ):
            res = subprocess.run(
                [
                    "cargo",
                    "test",
                    "--manifest-path",
                    str(ROOT / "unbrowse-node/Cargo.toml"),
                    "-p",
                    "unbrowse-node-app",
                    "--bin",
                    "unbrowse-node",
                    test_name,
                    "--",
                    "--nocapture",
                ],
                cwd=ROOT,
                text=True,
                capture_output=True,
                check=False,
            )
            output = res.stdout + res.stderr
            self.assertEqual(res.returncode, 0, f"{test_name} failed:\n{output}")
            m = re.search(r"(\d+)\s+passed;\s+0\s+failed", res.stdout)
            self.assertIsNotNone(m, output)
            assert m is not None
            self.assertGreaterEqual(int(m.group(1)), 1, f"{test_name} matched 0 tests:\n{output}")

    def test_window_zig_tests_and_ui_guarantees(self) -> None:
        zig = find_zig()
        routes_zig = (ROOT / "unbrowse-node/window/src/screens/routes.zig").read_text(encoding="utf-8")
        self.assertNotIn(
            'Your node has no fee yet',
            routes_zig,
            "routes.zig listDialog must use default fee instead of blocking with 'Your node has no fee yet'",
        )
        self.assertNotIn(
            '.disabled = !(n > 0)',
            routes_zig,
            "routes.zig List it button must not be disabled when no on-chain fee was set",
        )
        settings_zig = (ROOT / "unbrowse-node/window/src/screens/settings.zig").read_text(encoding="utf-8")
        self.assertNotIn(
            "else 5",
            settings_zig,
            "settings.zig must not default sharing to 5 listings per day",
        )
        wallet_zig = (ROOT / "unbrowse-node/window/src/screens/wallet.zig").read_text(encoding="utf-8")
        self.assertNotIn(
            "No fee set on the chain",
            wallet_zig,
            "wallet.zig Your price panel must display the default fee instead of 'No fee set on the chain'",
        )
        res = subprocess.run(
            [zig, "build", "test"],
            cwd=ROOT / "unbrowse-node/window",
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

    def test_generated_sdk_and_wire_in_sync(self) -> None:
        res = subprocess.run(
            ["python3", "-I", str(ROOT / "unbrowse-sdk/codegen/generate.py"), "--check"],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)


if __name__ == "__main__":
    unittest.main()
