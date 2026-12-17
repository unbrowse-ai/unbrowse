"""ci-scope.py: which of CI's long jobs a pull request's changed files reach. A job is left out only where the table
says it can't read the change; everything else runs."""
import importlib.util
import io
import os
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import yaml

SCRIPT = Path(__file__).parents[1] / "ci-scope.py"
spec = importlib.util.spec_from_file_location("ci_scope", SCRIPT)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
CI = Path(__file__).parents[2] / "workflows/ci.yml"
COVERAGE = Path(__file__).parents[2] / "workflows/coverage.yml"


def runs(*paths, event="pull_request"):
    return {job for job, (run, _) in module.scope(list(paths), event).items() if run}


class ScopeTest(unittest.TestCase):
    def test_anything_but_a_pull_request_runs_every_job(self):
        for event in ("push", "workflow_dispatch", "schedule"):
            self.assertEqual(runs("papers/README.md", event=event), module.ALL, event)

    def test_no_list_of_changed_files_runs_every_job(self):
        self.assertEqual(runs(), module.ALL)

    def test_a_list_cut_short_runs_every_job(self):
        out = io.StringIO()
        with patch.object(sys, "stdin", io.StringIO("papers/README.md\n")), redirect_stdout(out), redirect_stderr(io.StringIO()):
            module.main(["--event", "pull_request", "--complete", "false"])
        self.assertEqual(set(out.getvalue().split()), {f"{job}=true" for job in module.JOBS})

    def test_a_change_to_the_workflows_runs_every_job(self):
        self.assertEqual(runs(".github/workflows/ci.yml"), module.ALL)
        self.assertEqual(runs(".github/scripts/ci-scope.py"), module.ALL)

    def test_a_path_the_table_does_not_name_runs_default_jobs(self):
        # Unlisted paths conservatively reach RUST + scripts + short; explicitly tabled paths reach their exact sets.
        for path in ("TERMS.md", "a-folder-made-tomorrow/x.rs"):
            self.assertEqual(runs(path), module.DEFAULT, path)
        self.assertEqual(runs("docs/GENERALITY.md"), {"scripts"} | module.RUST)
        self.assertEqual(runs("test-banks/popular-sites/run_bank.py"), {"scripts"} | module.RUST)
        self.assertEqual(runs("unbrowse-telemetry/schema.json"), {"short"} | module.RUST)
        self.assertEqual(runs("unbrowse-sdk/python/unbrowse/client.py"), {"sdk_py", "short"} | module.RUST)
        self.assertEqual(runs("unbrowse-sdk/typescript/src/index.ts"), {"sdk_ts", "short", "npm_gate"} | module.RUST)
        self.assertEqual(runs("integrations/openclaw/index.ts"), {"short", "sdk_ts"} | module.RUST)
        self.assertEqual(runs("integrations/hermes/index.py"), {"short", "sdk_py"} | module.RUST)
        self.assertEqual(runs("skills/unbrowse/SKILL.md"), {"short", "sdk_ts", "npm_gate"} | module.RUST)

    def test_a_file_named_like_a_tabled_file_is_not_that_file(self):
        # The table names single files (.gitleaks.toml, agent-api.json); a longer name that merely starts
        # with one is a path the table does not name, so it runs the default jobs, not that file's set.
        self.assertEqual(runs(".gitleaks.toml"), {"scripts"})
        self.assertEqual(runs(".gitleaks.toml.bak"), module.DEFAULT)
        # Under unbrowse-node/ it reaches that folder's jobs, not the SDK jobs agent-api.json itself reaches.
        self.assertEqual(runs("unbrowse-node/agent-api.json.bak"), {"node", "short", "npm_gate"})
        self.assertEqual(runs("CLAUDE.md.bak"), module.DEFAULT)

    def test_the_node_alone_leaves_out_the_contracts_the_window_sdks_scripts_and_engine(self):
        self.assertEqual(runs("unbrowse-node/app/src/main.rs"), {"node", "short", "npm_gate"})

    def test_the_contracts_alone_leave_out_the_rust_jobs(self):
        self.assertEqual(runs("unbrowse-settlement/src/LeanSettlement.sol"), {"settlement", "spec"})
        self.assertEqual(runs("unbrowse-settlement/spec/coins/coins.qnt"), {"settlement", "spec"})

    def test_what_the_node_embeds_from_the_contracts_runs_both(self):
        self.assertEqual(runs("unbrowse-node/app/contracts/runtime.json"), {"settlement", "node", "short", "npm_gate"})
        self.assertIn("settlement", runs("antithesis/test/check_contract_reads.py"))
        self.assertTrue(module.RUST <= runs("antithesis/Dockerfile"))

    def test_the_window_and_its_icons(self):
        self.assertEqual(runs("unbrowse-node/window/src/main.zig"), {"window", "short", "npm_gate"})
        self.assertEqual(runs("unbrowse-node/app/icons/icon.png"), {"window", "node", "short", "npm_gate"})

    def test_the_browser_reaches_the_node(self):
        self.assertEqual(runs("unbrowse-node/crates/browser/src/lib.rs"), {"engine", "node", "short", "npm_gate"})
        self.assertEqual(runs("unbrowse-browser/packages/dashboard/src/app.ts"), {"engine", "node", "short", "npm_gate"})

    def test_the_papers_reach_no_long_job(self):
        self.assertEqual(runs("papers/params.toml"), set())

    def test_one_path_that_reaches_a_job_is_enough(self):
        self.assertEqual(runs("papers/params.toml", "unbrowse-settlement/src/Pool.sol", "unbrowse-node/app/src/a.rs"),
                         {"settlement", "spec", "node", "short", "npm_gate"})

    def test_every_long_job_in_ci_yml_is_gated_with_a_fallback(self):
        jobs = yaml.safe_load(CI.read_text())["jobs"]
        outputs = jobs["scope"]["outputs"]
        self.assertEqual(set(outputs), set(module.JOBS) - {"settlement", "spec", "npm_gate"})
        gated = {name: job for name, job in jobs.items() if "needs.scope" in str(job.get("if", ""))}
        self.assertEqual(set(gated), {"engine", "node", "lint", "window", "scripts", "short", "sdk-typescript", "sdk-python"})
        # The node's lint runs when node is in scope (even on staging PRs where coverage.yml runs node tests).
        self.assertIn("needs.scope.outputs.node == 'true'", gated["lint"]["if"])
        self.assertIn("needs.scope.outputs.node == 'true'", gated["node"]["if"])
        for name, job in gated.items():
            self.assertEqual(job["needs"], "scope", name)
            # A scope job that failed runs the job rather than leaving it out.
            self.assertIn("needs.scope.result != 'success'", job["if"], name)
            self.assertIn("!cancelled()", job["if"], name)

    def test_ci_dispatch_reports_only_its_own_scope_outputs(self):
        scope_job = yaml.safe_load(CI.read_text())["jobs"]["scope"]
        step = next(step for step in scope_job["steps"] if step.get("id") == "scope")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / ".github/scripts/ci-scope.py"
            script.parent.mkdir(parents=True)
            script.symlink_to(SCRIPT.resolve())
            outputs = root / "outputs"
            summary = root / "summary"
            subprocess.run(["bash", "-e", "-c", step["run"]], cwd=root, check=True,
                           env={**os.environ, "EVENT": "workflow_dispatch", "GITHUB_OUTPUT": str(outputs),
                                "GITHUB_STEP_SUMMARY": str(summary)}, capture_output=True, text=True)
            expected = set(scope_job["outputs"])
            self.assertEqual(set(outputs.read_text().splitlines()), {f"{job}=true" for job in expected})
            summary_jobs = {line[2:].split(":", 1)[0] for line in summary.read_text().splitlines()[1:]}
            self.assertEqual(summary_jobs, expected)

    def test_every_part_of_coverage_yml_is_gated_with_a_fallback(self):
        jobs = yaml.safe_load(COVERAGE.read_text())["jobs"]
        self.assertTrue(set(jobs["scope"]["outputs"]) <= set(module.JOBS))
        gated = {name: job for name, job in jobs.items() if "needs.scope.outputs" in str(job.get("if", ""))}
        self.assertEqual({name: job["if"].split("needs.scope.outputs.")[1].split(" ")[0] for name, job in gated.items()},
                         {"rust-node": "node", "rust-browser": "engine", "settlement": "settlement", "window": "window",
                          "sdk-typescript": "sdk_ts", "sdk-python": "sdk_py"})
        for name, job in gated.items():
            self.assertIn("scope", job["needs"] if isinstance(job["needs"], list) else [job["needs"]], name)
            self.assertIn("needs.scope.result != 'success'", job["if"], name)
            self.assertIn("!cancelled()", job["if"], name)
        for name in ("report", "ratchet"):
            run = "\n".join(str(step.get("run", "")) for step in jobs[name]["steps"])
            self.assertIn("--not-reached rust:unbrowse-node", run, name)
            self.assertIn("--not-reached rust:browser-core --not-reached rust:browser-cli", run, name)
            self.assertIn("--not-reached sdk:typescript", run, name)
            self.assertIn("--not-reached sdk:python", run, name)

    def test_the_browser_tests_run_once_on_linux(self):
        # coverage.yml's browser jobs fail when a test fails, and ci.yml's engine job stands down for exactly the
        # events coverage.yml is triggered by.
        coverage = yaml.safe_load(COVERAGE.read_text())
        on = coverage[True]
        self.assertEqual(on["push"]["branches"], ["staging", "release/**"])
        self.assertEqual(on["pull_request"]["branches"], ["staging", "release/**", "main"])
        for step in coverage["jobs"]["rust-browser"]["steps"]:
            run = str(step.get("run", ""))
            if "cargo llvm-cov --locked" in run:
                self.assertIn('exit "$status"', run)
                self.assertNotIn("::warning::", run)
        engine = yaml.safe_load(CI.read_text())["jobs"]["engine"]["if"]
        self.assertIn("!((github.event_name == 'push' && github.ref != 'refs/heads/main') || "
                      "(github.event_name == 'pull_request' && (github.base_ref == 'staging' || github.base_ref == 'main' "
                      "|| startsWith(github.base_ref, 'release/'))))", engine)


class PassedTest(unittest.TestCase):
    """A job that reads a closed set of files is left out once those very files passed, on a push too."""

    def test_a_pass_on_record_leaves_the_job_out_under_any_event(self):
        for event in ("push", "pull_request"):
            got = module.scope([".github/workflows/ci.yml"], event, {"spec": "run 7"})
            self.assertEqual(got["spec"], (False, "every file it reads already passed (run 7)"), event)
            self.assertTrue(got["settlement"][0], event)
            self.assertTrue(all(got[job][0] for job in module.RUST), event)

    def test_a_pass_is_only_read_for_a_job_with_a_closed_set_of_files(self):
        got = module.scope([], "push", {"node": "run 7", "engine": "run 7"})
        self.assertTrue(got["node"][0] and got["engine"][0])

    def test_a_job_no_file_reaches_stays_left_out_for_that_reason(self):
        got = module.scope(["papers/params.toml"], "pull_request", {"spec": "run 7"})
        self.assertEqual(got["spec"], (False, "no changed file reaches it"))

    def test_passes_are_read_from_the_folder_the_cache_restored(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "spec").mkdir()
            (Path(tmp) / "spec/run").write_text("run 9 of abc\n")
            (Path(tmp) / "node").mkdir()
            (Path(tmp) / "node/run").write_text("not a job that can be left out\n")
            self.assertEqual(module.passes(tmp), {"spec": "run 9 of abc"})
            self.assertEqual(module.passes(Path(tmp) / "nowhere"), {})

    def test_every_file_a_job_reads_reaches_it(self):
        # Otherwise a pull request could change a file the job reads and the table would leave the job out.
        # A read under a top folder this checkout doesn't carry is a part the public copy leaves out (the contracts):
        # its jobs run only where the part is, and that repository's run checks it. It is named here, not passed.
        for job, reads in module.READS.items():
            for read in reads:
                if not (CI.parents[2] / Path(read).parts[0]).exists():
                    print(f"not checked here: {job} reads {read}, a part this repository doesn't carry", file=sys.stderr)
                    continue
                self.assertTrue((CI.parents[2] / read).exists(), f"{job} reads {read}, which isn't in the repository")
                path = read + "/any/file" if (CI.parents[2] / read).is_dir() else read
                self.assertIn(job, module.reaches(path), f"{path} doesn't reach {job}")

    def test_the_workflow_and_this_script_are_in_every_key(self):
        for job, reads in module.READS.items():
            self.assertIn(".github/workflows/ci.yml", reads, job)
            self.assertIn(".github/scripts/ci-scope.py", reads, job)

    def test_a_key_follows_the_files_and_nothing_else(self):
        with tempfile.TemporaryDirectory() as tmp:
            git = lambda *a: subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.com", *a], cwd=tmp,
                                            check=True, capture_output=True)
            git("init", "-q")
            for read in module.READS["spec"] + ("docs",):
                file = Path(tmp) / read / "f" if "." not in Path(read).name else Path(tmp) / read
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text("one\n")
            git("add", "-A"); git("commit", "-qm", "one")
            first = module.key("spec", tmp)
            # A file the job doesn't read, in a new commit: the same key.
            (Path(tmp) / "docs/f").write_text("two\n")
            git("add", "-A"); git("commit", "-qm", "two")
            self.assertEqual(module.key("spec", tmp), first)
            # A file it reads: another key.
            (Path(tmp) / "unbrowse-settlement/spec/f").write_text("two\n")
            git("add", "-A"); git("commit", "-qm", "three")
            self.assertNotEqual(module.key("spec", tmp), first)
            # A read that is gone is an error, never a key of less.
            git("rm", "-rq", "unbrowse-settlement/test/coins/fixtures/quint"); git("commit", "-qm", "four")
            with self.assertRaises(SystemExit):
                module.key("spec", tmp)

    def test_ci_yml_reads_and_records_no_pass_now_the_jobs_that_kept_them_left(self):
        jobs = yaml.safe_load(CI.read_text())["jobs"]
        caches = [s for job in jobs.values() for s in job.get("steps", []) if "passed/" in str(s.get("with", {}).get("path", ""))]
        self.assertEqual(caches, [])
        self.assertNotIn("--passed", "\n".join(str(s.get("run", "")) for s in jobs["scope"]["steps"]))

class QaScopeTest(unittest.TestCase):
    def test_non_runtime_folders_only_skip_pr_qa(self):
        for paths in (["docs/README.md"], ["papers/params.toml", "unbrowse-settlement/src/Pool.sol"],
                      ["unbrowse-dashboard/app.ts", "unbrowse-telemetry/schema.json", "unbrowse-rpc/index.ts", "antithesis/Dockerfile"]):
            runs_qa, _ = module.qa_scope(paths, "pull_request")
            self.assertFalse(runs_qa, paths)

    def test_any_runtime_skill_workflow_or_unknown_file_runs_pr_qa(self):
        for path in ("unbrowse-node/app/src/main.rs", "unbrowse-browser/cli/src/main.rs", "unbrowse-node/window/src/main.zig",
                     "skills/unbrowse/SKILL.md", "unbrowse-sdk/typescript/src/index.ts", ".github/workflows/pr-check.yml",
                     ".github/qa/mcp_check.py", "test-banks/gate/slice.json", "AGENTS.md", "new-folder/file.txt"):
            runs_qa, _ = module.qa_scope(["docs/README.md", path], "pull_request")
            self.assertTrue(runs_qa, path)

    def test_empty_incomplete_or_non_pr_runs_qa(self):
        self.assertTrue(module.qa_scope([], "pull_request")[0])
        for event in ("push", "workflow_dispatch", "schedule"):
            self.assertTrue(module.qa_scope(["docs/README.md"], event)[0], event)
        out = io.StringIO()
        with patch.object(sys, "stdin", io.StringIO("docs/README.md\n")), redirect_stdout(out), redirect_stderr(io.StringIO()):
            module.main(["--event", "pull_request", "--complete", "false", "--qa"])
        self.assertEqual(out.getvalue().strip(), "qa=true")
        out = io.StringIO()
        with patch.object(sys, "stdin", io.StringIO("docs/README.md\n")), redirect_stdout(out), redirect_stderr(io.StringIO()):
            module.main(["--event", "pull_request", "--complete", "true", "--qa"])
        self.assertEqual(out.getvalue().strip(), "qa=false")


if __name__ == "__main__":
    unittest.main()
