"""Guardrails for the fast, reliable CI architecture (P0+P1+P2+P3, Option A, 2026-12-05)."""
from __future__ import annotations

import pathlib
import unittest

import yaml

ROOT = pathlib.Path(__file__).resolve().parents[3]
WORKFLOWS = ROOT / ".github" / "workflows"


def load(name: str) -> dict:
    doc = yaml.safe_load((WORKFLOWS / name).read_text()) or {}
    if True in doc and "on" not in doc:
        doc["on"] = doc.pop(True)
    return doc


class FastReliableCiTest(unittest.TestCase):
    def test_ci_deduplicates_elsewhere_node_and_python_and_scopes_jobs(self):
        doc = load("ci.yml")
        jobs = doc["jobs"]
        self.assertNotIn("elsewhere", jobs, "Builds on Linux is redundant once Node and Window run on Linux")
        for jname in ("node", "sdk-python", "sdk-typescript", "engine"):
            cond = str(jobs[jname].get("if", ""))
            self.assertIn("github.base_ref == 'staging'", cond, f"ci.yml:{jname} must skip when coverage.yml runs it")
        for jname in ("scripts", "short", "sdk-python", "node", "lint", "window"):
            needs = jobs[jname].get("needs") or []
            needs = [needs] if isinstance(needs, str) else list(needs)
            self.assertIn("scope", needs, f"ci.yml:{jname} must be gated by scope")
            self.assertIn("needs.scope.outputs.", str(jobs[jname].get("if", "")), f"ci.yml:{jname} if must read scope")
        scripts_run = "\n".join(str(s.get("run", "")) for s in jobs["scripts"]["steps"])
        self.assertIn("test-banks/gate", scripts_run, "promotion gate harness tests belong in ci.yml:scripts")
        self.assertIn("staging-2026-11-17", scripts_run, "17 Nov promotion dry run belongs in ci.yml:scripts")

    def test_coverage_deduplicates_micro_jobs_caches_parts_and_enforces_node_tests(self):
        doc = load("coverage.yml")
        jobs = doc["jobs"]
        # Micro-jobs collapsed: no separate behaviour, verdict, or comment jobs
        for gone in ("behaviour", "verdict", "comment"):
            self.assertNotIn(gone, jobs, f"coverage.yml:{gone} should be folded into report/ratchet to eliminate queue hops")
        self.assertIn("report", jobs)
        self.assertIn("ratchet", jobs)
        report_run = "\n".join(str(s.get("run", "")) for s in jobs["report"]["steps"])
        self.assertIn("behaviour_coverage.py", report_run, "behaviour coverage check runs inside coverage.yml:report")
        ratchet_run = "\n".join(str(s.get("run", "")) for s in jobs["ratchet"]["steps"])
        self.assertIn("promotion_gate.py ratchet", ratchet_run)
        self.assertIn("COVERAGE_OK", ratchet_run)

        # rust-node must fail on test failure, run e2e scripts, use fast debuginfo, and have part-cache
        node = jobs["rust-node"]
        node_text = yaml.safe_dump(node)
        self.assertNotIn("some node tests failed under coverage", node_text, "rust-node must fail when tests fail")
        self.assertIn("agent-user-e2e.sh", node_text)
        self.assertIn("connect-e2e.sh", node_text)
        self.assertIn("install-e2e.sh", node_text)
        self.assertIn("legacy-mcp-e2e.sh", node_text)
        self.assertIn("cov-part-node-", node_text, "rust-node needs content-addressed part-cache for fast staging pushes")
        self.assertIn("CARGO_PROFILE_DEV_DEBUG", node_text)

        # SDK coverage jobs are scoped and cached, and sdk-python covers 3.9 + 3.13 + codegen
        for jname, out_key in (("sdk-typescript", "sdk_ts"), ("sdk-python", "sdk_py")):
            j = jobs[jname]
            needs = j.get("needs") or []
            needs = [needs] if isinstance(needs, str) else list(needs)
            self.assertIn("scope", needs, f"coverage.yml:{jname} must be scoped")
            self.assertIn(f"needs.scope.outputs.{out_key}", str(j.get("if", "")))
            self.assertIn("cov-part-", yaml.safe_dump(j), f"coverage.yml:{jname} needs part-cache")
        py_text = yaml.safe_dump(jobs["sdk-python"])
        self.assertIn("3.9.25", py_text)
        self.assertIn("3.13.18", py_text)
        self.assertIn("unbrowse-sdk/codegen/generate.py --check", py_text)

        # Browser CLI uses parallel isolated sharded test runner with retry-once
        browser_text = yaml.safe_dump(jobs["rust-browser"])
        self.assertIn("sharded_rust_tests.py", browser_text)
        self.assertIn("--retry-once", browser_text)

    def test_npm_install_gate_is_scoped_uses_failover_and_gates_billing_locked_os(self):
        doc = load("npm-install-gate.yml")
        jobs = doc["jobs"]
        self.assertIn("scope", jobs, "npm-install-gate.yml must scope itself on PRs")
        self.assertIn("npm-install-linux", jobs)
        linux_runner = str(jobs["npm-install-linux"].get("runs-on", ""))
        self.assertIn("vars.CI_LINUX_LARGE", linux_runner, "Linux npm install gate must use CI_LINUX_LARGE failover")
        cross = jobs.get("npm-install-cross-os")
        self.assertIsNotNone(cross, "cross-OS macOS/Windows rows should be in npm-install-cross-os")
        cross_if = str(cross.get("if", ""))
        self.assertIn("GH_HOSTED_OS_ENABLED", cross_if, "cross-OS hosted runners must be opt-in while GitHub billing is locked")

    def test_pr_agent_checks_option_a_fast_and_residential_slice(self):
        doc = load("pr-agent-checks.yml")
        jobs = doc["jobs"]
        # scope + security + place folded into one preflight job (`place`)
        self.assertNotIn("scope", jobs, "scope should be folded into place preflight job")
        self.assertNotIn("security", jobs, "security test should be folded into place preflight job")
        place_text = yaml.safe_dump(jobs["place"])
        self.assertIn("test_workflow_security.py", place_text)
        self.assertIn("ci-scope.py", place_text)
        self.assertIn("slice=linux-only", place_text, "slice must stay on residential Linux pool, never Boat datacenter IP")

        build_text = yaml.safe_dump(jobs["build"])
        self.assertIn("CARGO_PROFILE_DEV_DEBUG", build_text)
        self.assertIn("strip", build_text, "strip debug symbols from packed build binaries to cut R2 upload/download time")

        slice_text = yaml.safe_dump(jobs["slice"])
        self.assertIn("-ge 4", slice_text, "slice cold wave should run at least 4 rounds concurrently")
        self.assertIn("--again", slice_text, "slice should retry infra tasks once before refusing")

    def test_pr_check_folds_coverage_into_scope_and_uses_fast_debuginfo(self):
        doc = load("pr-check.yml")
        jobs = doc["jobs"]
        self.assertNotIn("coverage", jobs, "Journey coverage should be folded into scope job to save a VM start")
        scope_text = yaml.safe_dump(jobs["scope"])
        self.assertIn("journey_coverage.py", scope_text)
        check_text = yaml.safe_dump(jobs["check"])
        self.assertIn("CARGO_PROFILE_DEV_DEBUG", check_text)

    def test_promotion_gate_workflow_only_runs_release_gate(self):
        doc = load("promotion-gate.yml")
        jobs = doc["jobs"]
        self.assertNotIn("harness", jobs, "harness is folded into ci.yml:scripts")
        self.assertIn("release", jobs)
        on = doc["on"]
        self.assertNotIn("push", on, "promotion-gate.yml only gates PRs into main and manual dispatches")
        self.assertEqual((on.get("pull_request") or {}).get("branches"), ["main"])

    def test_pr_report_does_not_trigger_on_non_pr_workflows(self):
        doc = load("pr-report.yml")
        wfs = set(doc["on"]["workflow_run"]["workflows"])
        for noisy in ("Promotion gate", "QA", "Gate bank", "Bank"):
            self.assertNotIn(noisy, wfs, f"pr-report.yml should not fire on {noisy}")

    def test_self_merge_policy_defines_fresh_scope_groups(self):
        import json
        pol = json.loads((ROOT / ".github/self-merge.json").read_text())
        self.assertIn("fresh_scope_groups", pol, "self-merge.json must define component groups for scoped cell_fresh")
        self.assertGreaterEqual(len(pol["fresh_scope_groups"]), 4)


if __name__ == "__main__":
    unittest.main()
