"""Unit tests for `.github/scripts/runner_failover.py`."""
from __future__ import annotations

import importlib.util
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("runner_failover", ROOT / ".github/scripts/runner_failover.py")
rf = importlib.util.module_from_spec(spec)
spec.loader.exec_module(rf)


class BoatHealthTest(unittest.TestCase):
    def test_real_capped_boat_payload_with_can_start_true_is_unavailable(self):
        # Real Boat payload shape observed 2026-12-04: canStart stays true even while startWindowFull caps new jobs.
        payload = {
            "canStart": True,
            "blockedReason": None,
            "startBlockedReason": None,
            "startWindowFull": {"cause": "cap", "freesAt": "2026-12-04T09:37:40.876Z", "limit": 840},
            "starts": {"day": {"limit": 840, "remaining": 0, "used": 3387}, "hour": {"limit": 210, "remaining": 210, "used": 0}, "unlimited": False},
            "keepGoing": {"enabled": True, "capReached": True, "capDollars": 400, "usedDollars": 399.99},
            "wallet": {"balanceDollars": 0},
        }
        ok, why = rf.boat_is_available(payload)
        self.assertFalse(ok)
        self.assertIn("startWindowFull", why)

    def test_healthy_boat_with_headroom_is_available(self):
        payload = {
            "canStart": True,
            "blockedReason": None,
            "startBlockedReason": None,
            "startWindowFull": None,
            "starts": {"day": {"limit": 840, "remaining": 400, "used": 440}, "hour": {"limit": 210, "remaining": 150, "used": 60}, "unlimited": False},
            "keepGoing": {"enabled": True, "capReached": True},
            "wallet": {"balanceDollars": 0},
        }
        ok, why = rf.boat_is_available(payload)
        self.assertTrue(ok, why)

    def test_low_day_headroom_without_overage_or_wallet_trips_failover(self):
        payload = {
            "canStart": True,
            "startWindowFull": None,
            "starts": {"day": {"limit": 840, "remaining": 5, "used": 835}, "hour": {"limit": 210, "remaining": 50, "used": 10}, "unlimited": False},
            "keepGoing": {"enabled": True, "capReached": True},
            "wallet": {"balanceDollars": 0},
        }
        ok, why = rf.boat_is_available(payload, min_day_headroom=10)
        self.assertFalse(ok)
        self.assertIn("headroom", why)

    def test_low_day_headroom_with_wallet_funds_remains_available(self):
        payload = {
            "canStart": True,
            "startWindowFull": None,
            "starts": {"day": {"limit": 840, "remaining": 0, "used": 840}, "hour": {"limit": 210, "remaining": 50, "used": 10}, "unlimited": False},
            "keepGoing": {"enabled": True, "capReached": True},
            "wallet": {"balanceDollars": 20},
        }
        ok, why = rf.boat_is_available(payload, min_day_headroom=10)
        self.assertTrue(ok, why)

    def test_count_online_steam_matches_case_insensitively(self):
        runners = [
            {"status": "online", "busy": False, "labels": [{"name": "self-hosted"}, {"name": "Linux"}, {"name": "X64"}, {"name": "steam-machine"}]},
            {"status": "online", "busy": True, "labels": [{"name": "self-hosted"}, {"name": "linux"}, {"name": "x64"}, {"name": "steam-machine"}]},
            {"status": "offline", "busy": False, "labels": [{"name": "self-hosted"}, {"name": "Linux"}, {"name": "X64"}, {"name": "steam-machine"}]},
            {"status": "online", "busy": False, "labels": [{"name": "self-hosted"}, {"name": "macOS"}, {"name": "ARM64"}, {"name": "local-mac"}]},
        ]
        self.assertEqual(rf.count_online_steam(runners), (2, 1))


class SteamProbeTest(unittest.TestCase):
    def test_partial_or_repeated_pages_do_not_report_an_idle_runner(self):
        import json
        from types import SimpleNamespace
        from unittest import mock

        first = [{"id": i, "status": "online", "busy": False,
                  "labels": [{"name": name} for name in rf.STEAM_LABELS]} for i in range(100)]
        for total, tail in [(101, []), (101, [first[0]]), (102, [{"id": 100}])]:
            with self.subTest(total=total, tail=len(tail)):
                pages = [SimpleNamespace(returncode=0, stdout=json.dumps({"total_count": count, "runners": batch}))
                         for count, batch in [(101, first), (total, tail)]]
                with mock.patch.object(rf.subprocess, "run", side_effect=pages):
                    online, idle, heavy, why = rf.probe_steam("gh", "owner/repo")
                self.assertEqual((online, idle, heavy), (0, 0, 0))
                self.assertIn("probe error", why)

    def test_a_steam_runner_past_the_first_page_is_counted_not_read_as_offline(self):
        import json
        import types
        from unittest import mock

        def runner(labels):
            return {"status": "online", "busy": False, "labels": [{"name": n} for n in labels]}

        first = [runner(["self-hosted", "Linux", "X64", "other"]) for _ in range(100)]
        second = [runner(["self-hosted", "Linux", "X64", "steam-machine"])]
        pages = [
            types.SimpleNamespace(returncode=0, stdout=json.dumps({"total_count": 101, "runners": first}), stderr=""),
            types.SimpleNamespace(returncode=0, stdout=json.dumps({"total_count": 101, "runners": second}), stderr=""),
        ]
        with mock.patch.object(rf.subprocess, "run", side_effect=pages) as run:
            online, idle, heavy, _why = rf.probe_steam("gh", "owner/repo")
        self.assertEqual((online, idle, heavy), (1, 1, 0))
        self.assertEqual(run.call_count, 2)
        self.assertIn("page=2", run.call_args_list[1].args[0][2])


class FailoverDecisionTest(unittest.TestCase):
    def test_steady_steam_small_boat_heavy(self):
        cur = {"CI_LINUX_SMALL": rf.STEAM_JSON, "CI_LINUX_MEDIUM": rf.BOAT_MEDIUM_JSON, "CI_LINUX_LARGE": rf.BOAT_LARGE_JSON}
        desired, streak, _ = rf.decide_targets(True, 4, cur, 2)
        self.assertEqual(desired, cur)
        self.assertEqual(streak, 2)

    def test_boat_capped_immediately_fails_all_tiers_to_steam(self):
        cur = {"CI_LINUX_SMALL": rf.STEAM_JSON, "CI_LINUX_MEDIUM": rf.BOAT_MEDIUM_JSON, "CI_LINUX_LARGE": rf.BOAT_LARGE_JSON}
        desired, streak, why = rf.decide_targets(False, 4, cur, 2)
        self.assertEqual(desired, {"CI_LINUX_SMALL": rf.STEAM_JSON, "CI_LINUX_MEDIUM": rf.STEAM_JSON, "CI_LINUX_LARGE": rf.STEAM_JSON})
        self.assertEqual(streak, 0)
        self.assertIn("failover->steam", why)

    def test_boat_capped_isolates_heavy_tiers_to_steam_heavy_slot_when_available(self):
        cur = {"CI_LINUX_SMALL": rf.STEAM_JSON, "CI_LINUX_MEDIUM": rf.BOAT_MEDIUM_JSON, "CI_LINUX_LARGE": rf.BOAT_LARGE_JSON}
        desired, streak, why = rf.decide_targets(False, 4, cur, 2, steam_heavy_online=1)
        self.assertEqual(
            desired,
            {"CI_LINUX_SMALL": rf.STEAM_JSON, "CI_LINUX_MEDIUM": rf.STEAM_HEAVY_JSON, "CI_LINUX_LARGE": rf.STEAM_HEAVY_JSON},
        )
        self.assertEqual(streak, 0)
        self.assertIn("1 heavy slot", why)
        # While slot 1 briefly restarts between ephemeral jobs (steam_heavy_online=0, slots 2-4 online), keep heavy pinned.
        d_restarting, _, _ = rf.decide_targets(False, 3, desired, 0, steam_heavy_online=0)
        self.assertEqual(d_restarting, desired)

    def test_single_heavy_label_matches_exactly_and_without_case(self):
        for label in ('"Steam-Machine-Heavy"', 'steam-machine-heavy'):
            with self.subTest(label=label):
                self.assertTrue(rf._is_steam(label))
                self.assertTrue(rf._is_steam_heavy(label))
        for value in ('"steam-machine-heavy-old"', '{"note": "steam-machine-heavy"}',
                      '["steam-machine-heavy", false]'):
            with self.subTest(value=value):
                self.assertFalse(rf._is_steam_heavy(value))
                self.assertFalse(rf._is_steam(value))

    def test_heavy_pin_survives_repo_var_formatting_while_slot_restarts(self):
        # The CI_LINUX_* variables are free-form: the same heavy labels with
        # different spacing, order or case still pin medium/large to heavy
        # while the heavy slot restarts.
        cur = {
            "CI_LINUX_SMALL": rf.STEAM_JSON,
            "CI_LINUX_MEDIUM": '["Steam-Machine-Heavy", "self-hosted", "Linux", "X64"]',
            "CI_LINUX_LARGE": '[ "self-hosted" , "Linux" , "X64" , "steam-machine-heavy" ]',
        }
        desired, streak, _ = rf.decide_targets(False, 3, cur, 0, steam_heavy_online=0)
        self.assertEqual(desired["CI_LINUX_MEDIUM"], rf.STEAM_HEAVY_JSON)
        self.assertEqual(desired["CI_LINUX_LARGE"], rf.STEAM_HEAVY_JSON)
        self.assertEqual(streak, 0)

    def test_boat_recovery_requires_two_consecutive_healthy_probes(self):
        cur = {"CI_LINUX_SMALL": rf.STEAM_JSON, "CI_LINUX_MEDIUM": rf.STEAM_JSON, "CI_LINUX_LARGE": rf.STEAM_JSON}
        # First healthy probe: hold heavy on Steam, streak 0 -> 1.
        d1, s1, why1 = rf.decide_targets(True, 4, cur, 0, recovery_hysteresis=2)
        self.assertEqual(d1, cur)
        self.assertEqual(s1, 1)
        self.assertIn("hysteresis", why1)
        # Second healthy probe: return medium/large to Boat, keep small on Steam.
        d2, s2, _ = rf.decide_targets(True, 4, d1, s1, recovery_hysteresis=2)
        self.assertEqual(d2, {"CI_LINUX_SMALL": rf.STEAM_JSON, "CI_LINUX_MEDIUM": rf.BOAT_MEDIUM_JSON, "CI_LINUX_LARGE": rf.BOAT_LARGE_JSON})
        self.assertEqual(s2, 2)

    def test_steam_offline_immediately_fails_all_tiers_to_boat(self):
        cur = {"CI_LINUX_SMALL": rf.STEAM_JSON, "CI_LINUX_MEDIUM": rf.BOAT_MEDIUM_JSON, "CI_LINUX_LARGE": rf.BOAT_LARGE_JSON}
        desired, streak, why = rf.decide_targets(True, 0, cur, 0)
        self.assertEqual(desired, {"CI_LINUX_SMALL": rf.BOAT_SMALL_JSON, "CI_LINUX_MEDIUM": rf.BOAT_MEDIUM_JSON, "CI_LINUX_LARGE": rf.BOAT_LARGE_JSON})
        self.assertEqual(streak, 2)
        self.assertIn("failover->boat", why)

    def test_both_unavailable_holds_current_state_without_writes(self):
        cur = {"CI_LINUX_SMALL": rf.STEAM_JSON, "CI_LINUX_MEDIUM": rf.STEAM_JSON, "CI_LINUX_LARGE": rf.STEAM_JSON}
        desired, streak, why = rf.decide_targets(False, 0, cur, 1)
        self.assertEqual(desired, cur)
        self.assertEqual(streak, 0)
        self.assertIn("hold", why)


class StateFileTest(unittest.TestCase):
    def test_a_state_file_that_is_not_the_saved_shape_starts_over_not_stops_the_controller(self):
        import json
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "state.json"
            for text in ("[]", '"streak"', "3", "null"):
                path.write_text(text, encoding="utf-8")
                self.assertEqual(rf.load_state(path), {}, text)
            path.write_text(json.dumps({"boat_recovery_streak": 2}), encoding="utf-8")
            self.assertEqual(rf.recovery_streak(rf.load_state(path)), 2)
        for state in ({}, {"boat_recovery_streak": None}, {"boat_recovery_streak": "2"},
                      {"boat_recovery_streak": -1}, {"boat_recovery_streak": True}):
            self.assertEqual(rf.recovery_streak(state), 0, state)


if __name__ == "__main__":
    unittest.main()
