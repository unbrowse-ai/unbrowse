"""place_jobs.py: an agent job goes to a free local runner, and to a hosted machine whenever none is free (UNB-166)."""

import importlib.util
import io
import json
import os
import tempfile
import unittest
from contextlib import redirect_stdout
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("place_jobs", ROOT / ".github/scripts/place_jobs.py")
pj = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pj)

MAC = ["self-hosted", "macOS", "ARM64", "lewis-mbp"]
LINUX = ["self-hosted", "linux", "x64"]
NOW = datetime(2026, 11, 21, 12, 0, tzinfo=timezone.utc)
REPO = "o/r"
CORE = "unbrowse-ai/unbrowse-core"
PUBLIC = "unbrowse-ai/unbrowse"


def ago(minutes):
    return (NOW - timedelta(minutes=minutes)).strftime("%Y-%m-%dT%H:%M:%SZ")


def api(runs):
    """A fake repository API: `runs` is {run_id: (status, [job, ...])}."""
    def get(path):
        if "/actions/runs?status=" in path:
            status = path.split("status=")[1].split("&")[0]
            return {"workflow_runs": [{"id": rid} for rid, (s, _) in runs.items() if s == status]}
        rid = int(path.split("/actions/runs/")[1].split("/")[0])
        return {"jobs": runs[rid][1]}
    return get


def runners(*rows):
    def get(path):
        assert path.endswith("/actions/runners?per_page=100"), path
        return {"runners": [{"status": s, "busy": b, "labels": [{"name": n} for n in labels]} for s, b, labels in rows]}
    return get


def paged_runners(calls):
    """An idle Mac follows a full page of Linux runners."""
    path = f"/repos/{REPO}/actions/runners?per_page=100"
    pages = {path: [LINUX] * 100, path + "&page=2": [MAC]}

    def get(url):
        calls.append(url)
        rows = [{"status": "online", "busy": False, "labels": [{"name": n} for n in labels]}
                for labels in pages.pop(url)]
        return {"total_count": 101, "runners": rows}
    return get


class PoolState(unittest.TestCase):
    def test_paginated_inventory_must_not_count_a_runner_twice(self):
        first = [{"id": i} for i in range(100)]
        pages = iter([first, [first[0]]])
        with self.assertRaises(ValueError):
            pj._collect_runners(lambda _: {"total_count": 101, "runners": next(pages)}, REPO)

    def test_boolean_is_not_a_runner_count(self):
        with self.assertRaises(ValueError):
            pj._collect_runners(lambda _: {"total_count": True, "runners": [{"id": 1}]}, REPO)

    def test_a_free_mac_beyond_the_first_hundred_is_counted(self):
        calls = []
        inventory = paged_runners(calls)

        free, _ = pj.pool_state(MAC, api({}), REPO, 1, NOW, inventory)
        self.assertEqual(free, 1)
        self.assertEqual(len(calls), 2)

    def test_incomplete_inventory_is_unreadable(self):
        def inventory(path):
            return {"total_count": 101, "runners": []}

        with self.assertRaises(ValueError):
            pj.pool_state(MAC, api({}), REPO, 1, NOW, inventory)

    def test_an_idle_mac_with_nothing_waiting_is_free(self):
        free, _ = pj.pool_state(MAC, api({}), REPO, 1, NOW, runners(("online", False, MAC)))
        self.assertEqual(free, 1)

    def test_a_busy_or_offline_mac_is_not_free(self):
        self.assertEqual(pj.pool_state(MAC, api({}), REPO, 1, NOW, runners(("online", True, MAC)))[0], 0)
        self.assertEqual(pj.pool_state(MAC, api({}), REPO, 1, NOW, runners(("offline", False, MAC)))[0], 0)

    def test_a_job_already_waiting_takes_the_idle_runner_first(self):
        waiting = {7: ("queued", [{"status": "queued", "labels": MAC, "created_at": ago(1)}])}
        self.assertEqual(pj.pool_state(MAC, api(waiting), REPO, 1, NOW, runners(("online", False, MAC)))[0], 0)

    def test_a_linux_runner_is_not_a_mac(self):
        self.assertEqual(pj.pool_state(MAC, api({}), REPO, 1, NOW, runners(("online", False, LINUX)))[0], 0)

    def test_labels_match_without_case(self):
        waiting = {7: ("queued", [{"status": "queued", "labels": ["self-hosted", "macos", "arm64", "lewis-mbp"], "created_at": ago(1)}])}
        free, why = pj.pool_state(MAC, api(waiting), REPO, 1, NOW, None, slots=1)
        self.assertEqual(free, 0, why)

    def test_this_runs_own_jobs_are_not_counted(self):
        own = {1: ("in_progress", [{"status": "in_progress", "labels": MAC}])}
        self.assertEqual(pj.pool_state(MAC, api(own), REPO, 1, NOW, None, slots=1)[0], 1)

    def test_without_the_runner_token_slots_less_running_and_waiting(self):
        runs = {7: ("in_progress", [{"status": "in_progress", "labels": LINUX}, {"status": "queued", "labels": LINUX, "created_at": ago(2)}])}
        self.assertEqual(pj.pool_state(LINUX, api(runs), REPO, 1, NOW, None, slots=4)[0], 2)

    def test_without_the_runner_token_a_wait_with_nothing_running_means_the_pool_is_asleep(self):
        runs = {7: ("queued", [{"status": "queued", "labels": LINUX, "created_at": ago(3)}])}
        free, why = pj.pool_state(LINUX, api(runs), REPO, 1, NOW, None, slots=4)
        self.assertEqual(free, 0)
        self.assertIn("asleep", why)
        # A wait of seconds is a runner picking the job up, not a pool asleep.
        runs = {7: ("queued", [{"status": "queued", "labels": LINUX, "created_at": ago(0.5)}])}
        self.assertEqual(pj.pool_state(LINUX, api(runs), REPO, 1, NOW, None, slots=4)[0], 3)

    def test_without_the_runner_token_a_long_wait_means_the_pool_is_not_answering(self):
        runs = {7: ("queued", [{"status": "queued", "labels": MAC, "created_at": ago(25)}]),
                8: ("in_progress", [{"status": "in_progress", "labels": MAC}])}
        free, why = pj.pool_state(MAC, api(runs), REPO, 1, NOW, None, slots=4)
        self.assertEqual(free, 0)
        self.assertIn("waited", why)

    def test_hosted_only_workflows_skip_jobs_queries(self):
        queried = []
        def get(path):
            queried.append(path)
            if "/actions/runs?status=in_progress" in path:
                return {"workflow_runs": [
                    {"id": 10, "path": ".github/workflows/pr-report.yml"},
                    {"id": 11, "path": ".github/workflows/ci.yml"},
                    {"id": 12, "path": ".github/workflows/pr-agent-checks.yml"},
                ]}
            if "/actions/runs?status=queued" in path:
                return {"workflow_runs": []}
            if "/actions/runs/12/jobs" in path:
                return {"jobs": [{"status": "in_progress", "labels": MAC}]}
            raise AssertionError(f"should not query hosted-only run: {path}")
        free, _ = pj.pool_state(MAC, get, REPO, 1, NOW, None, slots=1)
        self.assertEqual(free, 0)
        self.assertEqual([p for p in queried if "/jobs" in p], [f"/repos/{REPO}/actions/runs/12/jobs?filter=latest&per_page=100"])


class Place(unittest.TestCase):
    def test_one_free_mac_takes_the_first_job_asked_and_the_rest_go_to_a_hosted_mac(self):
        placed, _ = pj.place([("qa", "mac"), ("check", "mac"), ("slice", "mac")], {"mac": MAC}, {"mac": (1, "")}, False)
        self.assertEqual(placed, {"qa": MAC, "check": pj.FALLBACK["mac"], "slice": pj.FALLBACK["mac"]})

    def test_a_fork_never_gets_a_local_runner(self):
        placed, why = pj.place([("qa", "mac"), ("skills", "linux")], {"mac": MAC, "linux": LINUX}, {"mac": (9, ""), "linux": (9, "")}, True)
        self.assertEqual(placed, {"qa": pj.FALLBACK["mac"], "skills": pj.FALLBACK["linux"]})
        self.assertIn("fork", why["qa"])

    def test_no_pool_set_means_a_hosted_machine(self):
        placed, _ = pj.place([("qa", "mac")], {"mac": None}, {"mac": (0, "")}, False)
        self.assertEqual(placed["qa"], pj.FALLBACK["mac"])

    def test_an_unknown_pool_is_refused(self):
        with self.assertRaises(ValueError):
            pj.place([("qa", "windows")], {}, {}, False)


class TheSliceRunsOnlyOnLewissMac(unittest.TestCase):
    """Lewis, 28 Nov 2026: "run slices only on my Mac". A `mac-only` job (the gate bank's slice) goes to Lewis's Mac
    (OWN_MAC) whatever the pool's state, and waits for it: on a hosted Mac (a data centre's address) Ticketmaster and
    Carousell refuse the slice's tasks and its gate says PROMOTION_REFUSED (PR #945, run 46116646462)."""

    def test_a_busy_mac_keeps_the_slice_and_the_qa_shards_go_hosted(self):
        placed, why = pj.place([("slice", "mac-only"), ("qa1", "mac")], {"mac": MAC, "mac-only": MAC},
                               {"mac": (0, "busy")}, False)
        self.assertEqual(placed, {"slice": MAC, "qa1": pj.FALLBACK["mac"]})
        self.assertIn("waits", why["slice"])

    def test_a_free_mac_goes_to_the_slice_first_so_no_qa_shard_queues_beside_it(self):
        placed, _ = pj.place([("slice", "mac-only"), ("qa4", "mac"), ("qa1", "mac")], {"mac": MAC, "mac-only": MAC},
                             {"mac": (1, "idle")}, False)
        self.assertEqual(placed, {"slice": MAC, "qa4": pj.FALLBACK["mac"], "qa1": pj.FALLBACK["mac"]})

    def test_with_no_mac_pool_for_the_rest_the_slice_still_goes_to_the_mac(self):
        # qa.yml on a push: MAC_POOL is empty (only the nightly run puts QA shards on the Mac).
        placed, _ = pj.place([("slice", "mac-only"), ("qa1", "mac")], {"mac": None, "mac-only": MAC}, {}, False)
        self.assertEqual(placed, {"slice": MAC, "qa1": pj.FALLBACK["mac"]})

    def test_it_is_never_a_hosted_machine(self):
        for state in [(0, ""), (1, ""), (5, "")]:
            placed, _ = pj.place([("slice", "mac-only")], {"mac": MAC, "mac-only": MAC}, {"mac": state}, False)
            self.assertEqual(placed["slice"], MAC)
            self.assertNotIn(placed["slice"], pj.FALLBACK.values())

    def test_a_fork_or_no_own_mac_is_refused_never_sent_to_a_hosted_mac(self):
        with self.assertRaisesRegex(ValueError, "only on Lewis's Mac"):
            pj.place([("slice", "mac-only")], {"mac": MAC, "mac-only": MAC}, {"mac": (1, "")}, True)
        with self.assertRaisesRegex(ValueError, "only on Lewis's Mac"):
            pj.place([("slice", "mac-only")], {"mac": MAC, "mac-only": None}, {"mac": (1, "")}, False)

    def test_main_places_the_slice_on_the_mac_when_nothing_can_be_read(self):
        # No GH_TOKEN: every other job goes to its hosted fallback, the slice to the Mac all the same.
        env = {"GITHUB_REPOSITORY": REPO, "MAC_POOL": json.dumps(MAC), "OWN_MAC": json.dumps(MAC)}
        placed, out, summary = Main.run_main(self, ["slice=mac-only", "qa1=mac", "skills=linux"], env)
        self.assertEqual(placed, {"slice": MAC, "qa1": pj.FALLBACK["mac"], "skills": pj.FALLBACK["linux"]})
        self.assertIn(f"slice={json.dumps(MAC)}", out)
        self.assertIn("| slice |", summary)

    def test_main_places_the_slice_on_the_mac_when_it_is_asleep_or_busy(self):
        asleep = {7: ("queued", [{"status": "queued", "labels": MAC, "created_at": ago(30)}])}
        real = pj._http
        pj._http = lambda token: api(asleep)
        try:
            env = {"GITHUB_REPOSITORY": REPO, "GH_TOKEN": "x", "MAC_POOL": json.dumps(MAC), "OWN_MAC": json.dumps(MAC)}
            placed, _, _ = Main.run_main(self, ["slice=mac-only", "qa1=mac"], env)
        finally:
            pj._http = real
        self.assertEqual(placed, {"slice": MAC, "qa1": pj.FALLBACK["mac"]})

    def test_main_refuses_when_no_own_mac_is_set_or_it_is_not_self_hosted(self):
        # In unbrowse-core (or with no repository named), so the gate can never drop silently.
        for repo in [CORE, None]:
            for own in ["", json.dumps("macos-15"), json.dumps(["macos-15"])]:
                env = {"OWN_MAC": own, "GITHUB_OUTPUT": os.devnull}
                if repo:
                    env["GITHUB_REPOSITORY"] = repo
                with self.subTest(repo=repo, own=own), self.assertRaises(SystemExit), redirect_stdout(io.StringIO()):
                    pj.main(["slice=mac-only"], env)


class ThePublicMirrorSkipsTheSlice(unittest.TestCase):
    """The public mirror (unbrowse-ai/unbrowse) syncs a tree core already gated and cannot reach lewis-mbp, so it has
    no own Mac: its sync pull request #238 (run 46133074358) failed placement with "none is set here: None". There the
    slice is skipped with a notice, never run on a hosted Mac; in core a missing Mac still fails loudly."""

    def test_core_with_no_own_mac_fails(self):
        out = io.StringIO()
        with self.assertRaises(SystemExit), redirect_stdout(out):
            pj.main(["slice=mac-only", "qa1=mac"], {"GITHUB_REPOSITORY": CORE, "GITHUB_OUTPUT": os.devnull})
        self.assertIn("::error::", out.getvalue())

    def test_another_repo_with_no_own_mac_skips_the_slice(self):
        env = {"GITHUB_REPOSITORY": PUBLIC}
        placed, out, summary = Main.run_main(self, ["slice=mac-only", "qa1=mac", "skills=linux"], env)
        self.assertIsNone(placed["slice"])
        self.assertEqual(placed["qa1"], pj.FALLBACK["mac"])
        self.assertIn("slice=\n", out, "an empty output, which the slice job's `if` reads as skipped")
        self.assertIn("gate slice skipped: this repo has no own Mac; the same tree was gated in unbrowse-ai/unbrowse-core", summary)

    def test_the_skip_is_said_as_a_notice(self):
        with tempfile.TemporaryDirectory() as d, redirect_stdout(io.StringIO()) as said:
            pj.main(["slice=mac-only"], {"GITHUB_REPOSITORY": PUBLIC, "GITHUB_OUTPUT": os.path.join(d, "o")})
        self.assertIn("::notice::gate slice skipped", said.getvalue())

    def test_core_with_a_mac_gets_the_self_hosted_labels(self):
        placed, out, _ = Main.run_main(self, ["slice=mac-only"], {"GITHUB_REPOSITORY": CORE, "OWN_MAC": json.dumps(MAC)})
        self.assertEqual(placed["slice"], MAC)
        self.assertIn(f"slice={json.dumps(MAC)}", out)

    def test_another_repo_with_a_mac_still_runs_it_there_and_never_on_a_hosted_one(self):
        placed, _, _ = Main.run_main(self, ["slice=mac-only"], {"GITHUB_REPOSITORY": PUBLIC, "OWN_MAC": json.dumps(MAC)})
        self.assertEqual(placed["slice"], MAC)
        for own in [json.dumps("macos-15"), json.dumps(["macos-15"])]:
            with self.subTest(own=own):
                placed, _, _ = Main.run_main(self, ["slice=mac-only"], {"GITHUB_REPOSITORY": PUBLIC, "OWN_MAC": own})
                self.assertIsNone(placed["slice"])

    def test_a_fork_is_refused_on_any_repo(self):
        for repo in [CORE, PUBLIC]:
            with self.subTest(repo=repo), self.assertRaises(SystemExit), redirect_stdout(io.StringIO()):
                pj.main(["slice=mac-only"], {"GITHUB_REPOSITORY": repo, "FORK": "true", "OWN_MAC": json.dumps(MAC),
                                             "GITHUB_OUTPUT": os.devnull})


class TheSliceRunsOnlyOnResidentialLinuxPool(unittest.TestCase):
    """`linux-only` keeps the gate bank slice on Lewis's residential Linux pool (OWN_LINUX, vars.LINUX_POOL), never a
    Boat datacenter IP and never Lewis's Mac."""

    def test_busy_linux_pool_keeps_slice_and_qa_overflows_to_boat(self):
        placed, why = pj.place(
            [("slice", "linux-only"), ("qa1", "linux")],
            {"linux": LINUX, "linux-only": LINUX},
            {"linux": (0, "busy")},
            False,
        )
        self.assertEqual(placed, {"slice": LINUX, "qa1": pj.FALLBACK["linux"]})
        self.assertIn("waits", why["slice"])

    def test_free_linux_pool_decrements_slot_for_slice_first(self):
        placed, _ = pj.place(
            [("slice", "linux-only"), ("qa1", "linux")],
            {"linux": LINUX, "linux-only": LINUX},
            {"linux": (1, "idle")},
            False,
        )
        self.assertEqual(placed, {"slice": LINUX, "qa1": pj.FALLBACK["linux"]})

    def test_fork_or_missing_own_linux_refused_in_core_and_skipped_in_mirror(self):
        with self.assertRaisesRegex(ValueError, "residential Linux pool"):
            pj.place([("slice", "linux-only")], {"linux": LINUX, "linux-only": LINUX}, {"linux": (1, "")}, True)
        with self.assertRaisesRegex(ValueError, "residential Linux pool"):
            pj.place([("slice", "linux-only")], {"linux": LINUX, "linux-only": None}, {"linux": (1, "")}, False, repo=CORE)
        placed, why = pj.place([("slice", "linux-only")], {"linux": LINUX, "linux-only": None}, {"linux": (1, "")}, False, repo=PUBLIC)
        self.assertIsNone(placed["slice"])
        self.assertIn("gate slice skipped", why["slice"])

    def test_main_places_linux_only_even_without_gh_token(self):
        env = {"GITHUB_REPOSITORY": CORE, "OWN_LINUX": json.dumps(LINUX), "LINUX_POOL": json.dumps(LINUX)}
        placed, out, summary = Main.run_main(self, ["slice=linux-only", "qa1=linux"], env)
        self.assertEqual(placed, {"slice": LINUX, "qa1": pj.FALLBACK["linux"]})
        self.assertIn(f"slice={json.dumps(LINUX)}", out)
        self.assertIn("| slice |", summary)


class Main(unittest.TestCase):
    def run_main(self, argv, env):
        with tempfile.TemporaryDirectory() as d:
            out, summary = os.path.join(d, "out"), os.path.join(d, "summary")
            env = dict(env, GITHUB_OUTPUT=out, GITHUB_STEP_SUMMARY=summary)
            with redirect_stdout(io.StringIO()):
                placed = pj.main(argv, env)
            return placed, Path(out).read_text(), Path(summary).read_text()

    def test_both_pools_share_one_paginated_inventory(self):
        calls = []
        inventory = paged_runners(calls)

        env = {"GITHUB_REPOSITORY": REPO, "GH_TOKEN": "jobs", "RUNNER_READ_TOKEN": "inventory", "MAC_POOL": json.dumps(MAC)}
        with patch.object(pj, "_http", side_effect=lambda token: inventory if token == "inventory" else api({})):
            placed, _, _ = self.run_main(["docs=linux", "writes=mac"], env)
        self.assertEqual(placed, {"docs": LINUX, "writes": MAC})
        self.assertEqual(len(calls), 2)

    def test_anything_unreadable_sends_every_job_to_a_hosted_machine(self):
        # No GH_TOKEN: the read fails, and the jobs still get a machine that starts.
        placed, out, summary = self.run_main(["qa=mac", "skills=linux"], {"GITHUB_REPOSITORY": REPO, "MAC_POOL": json.dumps(MAC)})
        self.assertEqual(placed, {"qa": pj.FALLBACK["mac"], "skills": pj.FALLBACK["linux"]})
        self.assertIn(f"qa={json.dumps(pj.FALLBACK['mac'])}", out)
        self.assertIn("| qa |", summary)

    def test_each_output_is_json_runs_on_can_read(self):
        _, out, _ = self.run_main(["qa=mac"], {"FORK": "true", "MAC_POOL": json.dumps(MAC), "GITHUB_REPOSITORY": REPO, "GH_TOKEN": "x"})
        key, _, value = out.strip().partition("=")
        self.assertEqual(key, "qa")
        self.assertEqual(json.loads(value), pj.FALLBACK["mac"])

    def test_a_bad_argument_is_refused(self):
        with self.assertRaises(SystemExit):
            pj.main(["qa"], {})

    def test_the_mac_pool_variable_reads_as_the_workflows_wrote_it(self):
        self.assertEqual(pj._labels('["self-hosted","macOS","ARM64","lewis-mbp"]'), MAC)
        self.assertIsNone(pj._labels(""))
        with self.assertRaises(ValueError):
            pj._labels("[1]")

    def test_a_blank_runner_label_is_no_pool_not_a_job_queued_for_a_label_nobody_has(self):
        # A pool variable with an empty label in it (`["self-hosted", ""]`)
        # used to read as a label list: without the runner token its slots
        # read free, so the job was placed on labels no runner can ever
        # carry and queued for good, instead of the hosted fallback every
        # unreadable pool gets (and a mac-only job waited instead of being
        # refused or skipped, saying why). A blank label is not a pool.
        for spec in ('["self-hosted", ""]', '["self-hosted", "  "]', '" "'):
            with self.assertRaises(ValueError, msg=spec):
                pj._labels(spec)
        self.assertEqual(pj._labels('[" self-hosted ", "macOS"]'), ["self-hosted", "macOS"])

    def test_fallback_linux_override_routes_overflow_when_boat_capped_but_never_for_forks(self):
        steam = ["self-hosted", "Linux", "X64", "steam-machine"]
        placed, _, _ = self.run_main(
            ["qa=linux", "skills=linux"],
            {"GITHUB_REPOSITORY": CORE, "FALLBACK_LINUX": json.dumps(steam)},
        )
        self.assertEqual(placed, {"qa": steam, "skills": steam})
        # A fork PR always falls back to hosted Boat, even when FALLBACK_LINUX is set to steam-machine.
        fork_placed, _, _ = self.run_main(
            ["qa=linux", "skills=linux"],
            {"GITHUB_REPOSITORY": CORE, "FORK": "true", "FALLBACK_LINUX": json.dumps(steam)},
        )
        self.assertEqual(fork_placed, {"qa": pj.FALLBACK["linux"], "skills": pj.FALLBACK["linux"]})

    def test_the_linux_fallback_override_never_places_a_mac_job(self):
        # bank.yml asks for hard_sites=linux and writes=mac in one run, with
        # FALLBACK_LINUX set: the override is the Linux fallback only, so a
        # Mac job with no free Mac keeps the Mac fallback, never Linux labels.
        steam = ["self-hosted", "Linux", "X64", "steam-machine"]
        placed, _, _ = self.run_main(
            ["hard_sites=linux", "writes=mac"],
            {"GITHUB_REPOSITORY": CORE, "FALLBACK_LINUX": json.dumps(steam)},
        )
        self.assertEqual(placed, {"hard_sites": steam, "writes": pj.FALLBACK["mac"]})


if __name__ == "__main__":
    unittest.main()
