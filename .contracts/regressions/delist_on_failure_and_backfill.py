#!/usr/bin/env python3
"""Standing regression contract for decide.delist-on-failure-and-backfill-listing:
1. Quint model (`spec/app/route_listing_lifecycle.qnt`) typechecks, holds all safety invariants
   (auto-delist on failure, no relist while failing, manual opt-out preserved, coin.no-expiry,
   possible_commit never delists, explicit enable skips 24h preview stall), and proves reachability
   of offline backfill, funding coin backfill, and post-repair recovery relist.
2. Targeted Rust tests in `unbrowse-node-app` verify:
   - failing live own route auto-delists, stops local serving immediately (`listed_today`), refuses
     auto-relist while `consecutive_failures > 0`, and recovers to eligible once passing again
     (while manual delist remains `OptedOut` and `Route::shown()` stays wire-schema clean);
   - routes learned while off the network backfill once network/sharing turn on without a 24h
     preview stall on explicit enable;
   - explicit network/sharing enable and wallet funding wake the background listing/coin loop.
3. Wiring checks verify `claim_loop` wakes on `autolist::WAKE` and `FUNDED`, `autolist::tick`
   calls `withdraw_failed`, and both agent (`api/call.rs`) and owner (`main.rs::call_route`) paths
   trigger `autolist::delist_failed` on real call failures (`!ok && !possible_commit`).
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


class DelistOnFailureAndBackfill(unittest.TestCase):
    def test_quint_lifecycle_invariants_and_reachability(self) -> None:
        spec = ROOT / "spec/app/route_listing_lifecycle.qnt"
        self.assertTrue(spec.is_file(), f"missing Quint spec: {spec}")
        quint = find_bin(
            "quint",
            (
                pathlib.Path.home() / ".nvm/versions/node/v22.23.3/bin/quint",
                pathlib.Path.home() / ".local/bin/quint",
            ),
        )
        tc = subprocess.run([quint, "typecheck", str(spec)], cwd=ROOT, text=True, capture_output=True, check=False)
        self.assertEqual(tc.returncode, 0, f"quint typecheck failed:\n{tc.stdout}{tc.stderr}")

        sim = subprocess.run(
            [quint, "run", str(spec), "--verbosity=1", "--invariant=all_invariants", "--max-samples=2000", "--max-steps=30"],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )
        out = sim.stdout + sim.stderr
        self.assertEqual(sim.returncode, 0, f"quint all_invariants failed:\n{out}")
        self.assertIn("[ok]", out, f"quint did not report [ok]:\n{out}")

        for witness in (
            "witness_offline_backfill_impossible",
            "witness_funding_coin_backfill_impossible",
            "witness_failure_recovery_relist_impossible",
            "witness_manual_below_threshold_recovery_impossible",
        ):
            w = subprocess.run(
                [quint, "run", str(spec), "--verbosity=0", f"--invariant={witness}", "--max-samples=2000", "--max-steps=35"],
                cwd=ROOT,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertNotEqual(w.returncode, 0, f"{witness} was never violated — behavior appears unreachable!")

    def test_wiring_delist_and_backfill_wake(self) -> None:
        main_rs = (ROOT / "unbrowse-node/app/src/main.rs").read_text(encoding="utf-8")
        call_rs = (ROOT / "unbrowse-node/app/src/api/call.rs").read_text(encoding="utf-8")
        autolist_rs = (ROOT / "unbrowse-node/app/src/autolist.rs").read_text(encoding="utf-8")
        share_rs = (ROOT / "unbrowse-node/app/src/share.rs").read_text(encoding="utf-8")
        run_rs = (ROOT / "unbrowse-node/app/src/run.rs").read_text(encoding="utf-8")

        self.assertIn("withdraw_failed(node).await", autolist_rs, "autolist::tick must call withdraw_failed(node).await")
        self.assertIn("pub static WAKE:", autolist_rs, "autolist must expose WAKE Notify for immediate backfill")
        self.assertIn("!r.auto_delisted_failure", autolist_rs, "autolist::plan must waive Used threshold/preview on failure recovery")
        self.assertIn("this_pass_entries", autolist_rs, "autolist::tick must exempt auto_delisted_failure recoveries from list_per_day")
        self.assertIn("delist_failed", call_rs, "api/call.rs must trigger autolist::delist_failed on own live route failure")
        self.assertIn("delist_failed", main_rs, "main.rs::call_route must trigger autolist::delist_failed on own live route failure")
        self.assertIn("can_restore_in_flight", main_rs, "main.rs::delist_route_for must restore in-flight recovered routes immediately")
        self.assertIn("wait_external_funding", main_rs, "claim_loop must wake on external wallet transfers while waiting for funds")
        self.assertIn("autolist::WAKE.notified()", main_rs, "claim_loop must select on autolist::WAKE.notified()")
        self.assertIn("FUNDED.notified()", main_rs, "claim_loop must wake on FUNDED.notified()")
        self.assertIn("consecutive_failures == 0", share_rs, "share::listed_today must stop serving failing routes immediately")
        self.assertIn("has_pending_delist", share_rs, "share::held must not serve historical entries queued for withdrawal")
        self.assertIn("note_pending_manual_relist", main_rs, "manual list_route must clear stale auto_relist so late confirm honours owner relist")
        self.assertIn("FailureStanding::VerifiedOwnAnswers", run_rs, "failure_stands may only be set when recheck verified the route's own input still works")

    def test_rust_delist_on_failure_and_backfill_behaviors(self) -> None:
        tests = (
            "failed_live_route_auto_delists_and_blocks_relist_until_recovered",
            "pre_network_routes_backfill_when_network_turns_on_without_preview_stall",
            "funding_and_enable_wake_background_backfill_loop",
            "delist_failed_withdraw_failed_and_share_route_handle_edge_cases",
            "is_locally_live_skips_deleted_and_delisted_routes",
            "save_settings_accept_terms_and_cli_enable_approve_preview_and_wake_backfill",
            "default_held_recheck_404_still_counts_as_failure_and_delists",
            "late_relist_honours_manual_opt_out_override_and_skips_pending_historical_entry",
        )
        env = os.environ.copy()
        env.setdefault("CARGO_INCREMENTAL", "0")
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
                "--",
                *tests,
            ],
            cwd=ROOT,
            env=env,
            text=True,
            capture_output=True,
            check=False,
        )
        output = res.stdout + res.stderr
        self.assertEqual(res.returncode, 0, f"cargo test failed:\n{output}")
        m = re.search(r"(\d+)\s+passed;\s+0\s+failed", res.stdout)
        self.assertIsNotNone(m, f"missing cargo test summary:\n{output}")
        assert m is not None
        self.assertGreaterEqual(int(m.group(1)), len(tests), f"expected >= {len(tests)} passed:\n{output}")
        for test_name in tests:
            self.assertIn(f"{test_name} ... ok", res.stdout, f"{test_name} did not pass:\n{output}")


if __name__ == "__main__":
    unittest.main()
