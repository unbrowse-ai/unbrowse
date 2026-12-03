#!/usr/bin/env python3
"""Standing regression for release/X.Y RC blockers:
1. e2e_recording_cursor_uses_page_coordinates_for_oopif runs in Coverage, browser (cli) (NOT skipped in
   tests-not-run.tsv, which would drop rust:browser-cli coverage below the ratchet) and waits for a captured frame
   plus >100ms post-hover settle before stopping recording so -sseof -0.1 does not race the hover.
2. release.yml runs installers + installer-device-test on `channel == 'preproduction'` and jobs.release.if matches
   `channel == 'preproduction'` (produced by steps.next) so RCs actually build installers and publish.
3. checks_green.py sha supports --branch and --ignore-workflow so preproduction RCs require CI + Coverage + Promotion gate
   on the release branch without being blocked by staging's QA run or multi-hour Gate bank / Gate 1k promotion benchmarks,
   while production tags on main ignore zero workflows.
"""
from __future__ import annotations

import json
import os
import pathlib
import re
import stat
import subprocess
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
CHECKS_GREEN = ROOT / ".github/scripts/checks_green.py"
RELEASE_YML = ROOT / ".github/workflows/release.yml"
NOT_RUN_TSV = ROOT / "unbrowse-browser/cli/src/native/unbrowse/tests-not-run.tsv"
E2E_TESTS_RS = ROOT / "unbrowse-browser/cli/src/native/e2e_tests.rs"


def fake_gh(folder: pathlib.Path, runs: list[dict]) -> dict[str, str]:
    payload = folder / "runs.json"
    payload.write_text(json.dumps({"workflow_runs": runs}), encoding="utf-8")
    gh = folder / "gh"
    gh.write_text(
        f"""#!/usr/bin/env python3
import json, sys
data = json.load(open({str(payload)!r}))
for r in data["workflow_runs"]:
    print(json.dumps(r))
""",
        encoding="utf-8",
    )
    gh.chmod(gh.stat().st_mode | stat.S_IEXEC)
    return {**os.environ, "PATH": f"{folder}:{os.environ.get('PATH', '')}"}


class RcReleaseBlockersTest(unittest.TestCase):
    def test_oopif_recording_cursor_test_runs_and_settles_before_stop(self) -> None:
        tsv = NOT_RUN_TSV.read_text(encoding="utf-8")
        self.assertNotIn(
            "e2e_recording_cursor_uses_page_coordinates_for_oopif",
            tsv,
            "Skipping e2e_recording_cursor_uses_page_coordinates_for_oopif drops rust:browser-cli below the coverage ratchet",
        )
        src = E2E_TESTS_RS.read_text(encoding="utf-8")
        start = src.index("async fn e2e_recording_cursor_uses_page_coordinates_for_oopif()")
        end = src.index("\n#[tokio::test]", start + 1)
        body = src[start:end]
        self.assertIn(
            "shared_captured_count",
            body,
            "test must wait for an initial captured frame before hovering",
        )
        # Must hold longer than the 100ms -sseof -0.1 seek window after hover completes.
        after_hover = body[body.rindex('"action":"hover"') :]
        stop_idx = after_hover.index('"action":"recording_stop"')
        sleeps = [int(m) for m in re.findall(r"Duration::from_millis\((\d+)\)", after_hover[:stop_idx])]
        self.assertTrue(
            any(ms >= 250 for ms in sleeps),
            f"post-hover settle sleep must give margin over -sseof -0.1 (>=250ms), got {sleeps}",
        )

    def test_release_yml_runs_installers_and_publishes_preproduction_channel(self) -> None:
        text = RELEASE_YML.read_text(encoding="utf-8")
        self.assertIn("channel=preproduction", text)
        installers_block = text[text.index("\n  installers:\n") : text.index("\n  installer-device-test:\n")]
        self.assertIn(
            "needs.version.outputs.channel == 'preproduction'",
            installers_block,
            "installers job must run on channel == 'preproduction' so RC prereleases include installers",
        )
        device_block = text[text.index("\n  installer-device-test:\n") : text.index("\n  sign-manifest:\n")]
        self.assertIn(
            "needs.version.outputs.channel == 'preproduction'",
            device_block,
            "installer-device-test job must run on channel == 'preproduction' so jobs.release is not skipped",
        )
        rel_block = text[text.index("\n  release:\n") : text.index("\n  verify-packages:\n")]
        self.assertIn("needs.version.outputs.channel == 'preproduction'", rel_block)

    def test_checks_green_sha_branch_and_ignore_workflow(self) -> None:
        runs = [
            {"id": 1, "name": "CI", "head_branch": "release/13.22", "status": "completed", "conclusion": "success", "created_at": "2026-12-01T18:00:00Z", "html_url": "https://x/1"},
            {"id": 2, "name": "Coverage", "head_branch": "release/13.22", "status": "completed", "conclusion": "success", "created_at": "2026-12-01T18:00:00Z", "html_url": "https://x/2"},
            {"id": 3, "name": "Promotion gate", "head_branch": "release/13.22", "status": "completed", "conclusion": "success", "created_at": "2026-12-01T18:00:00Z", "html_url": "https://x/3"},
            {"id": 4, "name": "Gate 1k", "head_branch": "release/13.22", "status": "completed", "conclusion": "failure", "created_at": "2026-12-01T18:00:00Z", "html_url": "https://x/4"},
            {"id": 5, "name": "Gate bank", "head_branch": "release/13.22", "status": "in_progress", "conclusion": None, "created_at": "2026-12-01T18:00:00Z", "html_url": "https://x/5"},
            {"id": 6, "name": "QA", "head_branch": "staging", "status": "completed", "conclusion": "failure", "created_at": "2026-12-01T18:00:00Z", "html_url": "https://x/6"},
        ]
        with tempfile.TemporaryDirectory() as tmp:
            env = fake_gh(pathlib.Path(tmp), runs)
            # Without flags (production mode): must refuse!
            r_prod = subprocess.run(
                [sys.executable, "-I", str(CHECKS_GREEN), "sha", "--repo", "o/r", "--sha", "a" * 40, "--wait", "0"],
                env=env, capture_output=True, text=True, check=False,
            )
            self.assertEqual(r_prod.returncode, 1)
            self.assertIn("Gate 1k", r_prod.stderr)
            self.assertIn("QA", r_prod.stderr)

            # With --branch release/13.22, --require-workflow CI/Coverage/Promotion gate, and --ignore-workflow Gate 1k / Gate bank: must pass!
            r_rc = subprocess.run(
                [
                    sys.executable, "-I", str(CHECKS_GREEN), "sha",
                    "--repo", "o/r", "--sha", "a" * 40, "--wait", "0",
                    "--branch", "release/13.22",
                    "--require-workflow", "CI",
                    "--require-workflow", "Coverage",
                    "--require-workflow", "Promotion gate",
                    "--ignore-workflow", "Gate 1k",
                    "--ignore-workflow", "Gate bank",
                ],
                env=env, capture_output=True, text=True, check=False,
            )
            self.assertEqual(r_rc.returncode, 0, r_rc.stderr + r_rc.stdout)

            # If Coverage is MISSING on release/13.22, RC mode MUST REFUSE (fail closed)!
            runs_missing_cov = [r for r in runs if r["name"] != "Coverage"]
            env_missing = fake_gh(pathlib.Path(tmp), runs_missing_cov)
            r_missing = subprocess.run(
                [
                    sys.executable, "-I", str(CHECKS_GREEN), "sha",
                    "--repo", "o/r", "--sha", "a" * 40, "--wait", "0",
                    "--branch", "release/13.22",
                    "--require-workflow", "CI",
                    "--require-workflow", "Coverage",
                    "--require-workflow", "Promotion gate",
                    "--ignore-workflow", "Gate 1k",
                    "--ignore-workflow", "Gate bank",
                ],
                env=env_missing, capture_output=True, text=True, check=False,
            )
            self.assertEqual(r_missing.returncode, 1)
            self.assertIn("Coverage: missing", r_missing.stderr)

            # If Coverage fails on release/13.22, RC mode MUST STILL REFUSE!
            runs_bad_cov = [dict(r, conclusion="failure") if r["name"] == "Coverage" else r for r in runs]
            env_bad = fake_gh(pathlib.Path(tmp), runs_bad_cov)
            r_bad = subprocess.run(
                [
                    sys.executable, "-I", str(CHECKS_GREEN), "sha",
                    "--repo", "o/r", "--sha", "a" * 40, "--wait", "0",
                    "--branch", "release/13.22",
                    "--require-workflow", "CI",
                    "--require-workflow", "Coverage",
                    "--require-workflow", "Promotion gate",
                    "--ignore-workflow", "Gate 1k",
                    "--ignore-workflow", "Gate bank",
                ],
                env=env_bad, capture_output=True, text=True, check=False,
            )
            self.assertEqual(r_bad.returncode, 1)
            self.assertIn("Coverage", r_bad.stderr)

    def test_release_yml_scopes_rc_ignores_and_prerelease_links(self) -> None:
        text = RELEASE_YML.read_text(encoding="utf-8")
        step = text[text.index("- name: Every check on this commit is green") : text.index("- name: Npm has every package")]
        self.assertIn('if [ "$CHANNEL" = preproduction ]', step)
        self.assertIn('--require-workflow "CI"', step)
        self.assertIn('--require-workflow "Coverage"', step)
        self.assertIn('--require-workflow "Promotion gate"', step)
        self.assertIn('--ignore-workflow "Gate 1k"', step)
        self.assertIn('--ignore-workflow "Gate bank"', step)
        self.assertIn("--branch", step)
        rel_block = text[text.index("\n  release:\n") : text.index("\n  verify-packages:\n")]
        self.assertIn('releases/download/v$VERSION', rel_block)
        self.assertIn('$DOWNLOAD_BASE/Unbrowse-macos-arm64.dmg', rel_block)


if __name__ == "__main__":
    unittest.main()
