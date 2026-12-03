"""Guardrails keeping GitHub Actions VM starts, cost, and artifact storage bounded."""
from __future__ import annotations

import pathlib
import re
import unittest

import yaml

ROOT = pathlib.Path(__file__).resolve().parents[3]
WORKFLOWS = ROOT / ".github" / "workflows"


def load(name: str) -> dict:
    doc = yaml.safe_load((WORKFLOWS / name).read_text()) or {}
    if True in doc and "on" not in doc:
        doc["on"] = doc.pop(True)
    return doc


class CiVmEfficiencyTest(unittest.TestCase):
    def test_qa_shards_use_linux_pool_not_mac(self):
        for wf in ("pr-agent-checks.yml", "qa.yml"):
            text = (WORKFLOWS / wf).read_text()
            for shard in ("qa1", "qa2", "qa3", "qa4"):
                self.assertIn(f"{shard}=linux", text, f"{wf} should place {shard} on linux pool before Boat fallback")
                self.assertNotIn(f"{shard}=mac", text, f"{wf} must not place {shard} on mac (overflows 1 Mac to paid VMs)")

    def test_ci_avoids_duplicate_sdk_vms(self):
        doc = load("ci.yml")
        py = doc["jobs"]["sdk-python"]
        self.assertNotIn("strategy", py, "ci.yml sdk-python should run Python versions in one VM, not a multi-VM matrix")
        ts_if = str(doc["jobs"]["sdk-typescript"].get("if", ""))
        self.assertIn("github.base_ref == 'staging'", ts_if, "ci.yml sdk-typescript should skip when coverage.yml already runs it")

    def test_pr_report_and_steward_avoid_vm_storms(self):
        report_if = str(load("pr-report.yml")["jobs"]["report"].get("if", ""))
        self.assertIn("startup_failure", report_if, "pr-report.yml must skip startup_failure runs")
        self.assertIn("skipped", report_if, "pr-report.yml must skip skipped runs")

        steward = load("opencode-steward.yml")
        self.assertTrue(
            steward.get("concurrency", {}).get("cancel-in-progress") is True,
            "opencode-steward.yml must cancel superseded runs",
        )
        place_if = str(steward["jobs"]["place"].get("if", ""))
        self.assertIn("OPENCODE_STEWARD", place_if, "opencode-steward.yml place job must skip when OPENCODE_STEWARD == 'off'")

    def test_workflows_cancel_superseded_runs(self):
        for wf in (
            "promotion-gate.yml",
            "main-source-guard.yml",
            "pr-closed.yml",
            "dashboard.yml",
            "dashboard-post.yml",
            "gate-bank.yml",
        ):
            doc = load(wf)
            conc = doc.get("concurrency")
            self.assertIsInstance(conc, dict, f"{wf} must declare concurrency")
            self.assertTrue(conc.get("cancel-in-progress") is True, f"{wf} must set cancel-in-progress: true")
            if wf == "gate-bank.yml":
                self.assertIn("github.event_name", str(conc.get("group", "")), "gate-bank.yml must separate schedule from push")

    def test_transient_artifact_uploads_cap_retention_days(self):
        for wf in (
            "bank.yml",
            "pr-agent-checks.yml",
            "pr-check.yml",
            "qa.yml",
            "installers-device-test.yml",
        ):
            doc = load(wf)
            for jname, job in (doc.get("jobs") or {}).items():
                for step in job.get("steps") or []:
                    if not isinstance(step, dict):
                        continue
                    if str(step.get("uses", "")).startswith("actions/upload-artifact@"):
                        ret = (step.get("with") or {}).get("retention-days")
                        self.assertIsNotNone(ret, f"{wf} job {jname} upload-artifact missing retention-days (defaults to 90d)")
                        self.assertLessEqual(int(ret), 30, f"{wf} job {jname} retention-days={ret} exceeds 30d")

    def test_linux_qa_starts_xvfb_when_display_unset(self):
        for wf in ("pr-agent-checks.yml", "qa.yml"):
            text = (WORKFLOWS / wf).read_text()
            self.assertIn("Xvfb -displayfd", text, f"{wf} must start Xvfb when DISPLAY is unset on Linux")
            self.assertIn('echo "DISPLAY=$DISPLAY" >> "$GITHUB_ENV"', text, f"{wf} must export DISPLAY to GITHUB_ENV")


if __name__ == "__main__":
    unittest.main()
