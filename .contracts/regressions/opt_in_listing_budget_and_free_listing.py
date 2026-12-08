#!/usr/bin/env python3
"""Standing regression contract for decide.listing-budget-opt-in:
1. Opt-in daily USDC listing budget (`listing_budget_usdc_per_day`) is unset/unlimited by default,
   bounds total daily listing spend (coin dev-buy + listing gas) when set, and asks the owner only
   when raising or removing a set budget (not when opting in or tightening).
2. A $0 wallet (no money) or a wallet whose daily listing budget is spent still lists routes for
   free without dev-buy or upfront spend so contributors earn USDC directly.
3. Quint model (`spec/app/coin_auto_stake.qnt`) proves all invariants including the opt-in daily
   listing budget and free listing with $0 / exhausted budget.
4. Window UI (Zig), `agent-api.json`, `wire.zig`, and TS/Python SDK bindings stay in sync.
"""
from __future__ import annotations

import os
import pathlib
import re
import shutil
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


def find_bin(name: str, extra: tuple[pathlib.Path, ...]) -> str:
    found = shutil.which(name)
    if found:
        return found
    for candidate in extra:
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
    raise AssertionError(f"{name} binary not found on PATH or known locations")


class OptInListingBudgetAndFreeListing(unittest.TestCase):
    def test_quint_listing_budget_invariants(self) -> None:
        spec = ROOT / "spec/app/coin_auto_stake.qnt"
        text = spec.read_text(encoding="utf-8")
        for sym in (
            "daily_listing_budget_respected",
            "zero_money_or_exhausted_budget_lists_free",
            "listing_budget_usdc",
        ):
            self.assertIn(sym, text, f"spec/app/coin_auto_stake.qnt must model {sym}")
        quint = find_bin(
            "quint",
            (
                pathlib.Path.home() / ".nvm/versions/node/v22.23.3/bin/quint",
                pathlib.Path.home() / ".local/bin/quint",
            ),
        )
        res = subprocess.run(
            [
                quint,
                "run",
                str(spec),
                "--invariant=all_invariants",
                "--max-samples=2000",
                "--max-steps=20",
            ],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )
        output = res.stdout + res.stderr
        self.assertEqual(res.returncode, 0, f"quint invariant check failed:\n{output}")
        self.assertIn("[ok]", output, f"quint did not report [ok]:\n{output}")

    def test_rust_opt_in_listing_budget_and_free_listing(self) -> None:
        for test_name in (
            "listing_budget_is_opt_in_unlimited_by_default_and_tightening_needs_no_prompt",
            "listing_spend_ledger_caps_dev_buy_and_gas_and_resets_next_day",
            "zero_money_or_spent_budget_lists_free_without_upfront_spend",
            "share_cli_and_status_expose_opt_in_listing_budget",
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

    def test_window_zig_listing_budget_ui(self) -> None:
        zig = find_bin(
            "zig",
            (
                pathlib.Path.home() / ".local/zig/zig",
                pathlib.Path.home() / "tools/zig-aarch64-macos-0.17.0/zig",
            ),
        )
        settings_zig = (ROOT / "unbrowse-node/window/src/screens/settings.zig").read_text(encoding="utf-8")
        self.assertIn(
            "listing_budget_usdc_per_day",
            settings_zig,
            "settings.zig must expose the opt-in daily route-listing USDC budget",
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
