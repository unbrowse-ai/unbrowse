"""CI's macOS Node job makes and removes a real OS user (scripts/agent-user-e2e.sh), which needs passwordless sudo: a
throwaway hosted Mac has it, the owner's own Mac does not and must not. Lewis, 29 Nov 2026, on Gitea's Mac runner (his
laptop): "Skip it there, loudly". Where sudo asks for a password the step does not run the test: it says so as a
warning and in the job summary, and passes; where sudo needs none, the test runs as before. The Linux version of the
test (Builds on Linux) runs either way.

The step's own script is read from ci.yml and run with stand-in `sudo`, `cargo` and `sh`, so this tests what CI runs.
"""
from __future__ import annotations

import os
import pathlib
import subprocess
import tempfile
import unittest

import yaml

ROOT = pathlib.Path(__file__).resolve().parents[3]
STEP = "Agents' OS user, end to end"


def step_script() -> str:
    doc = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
    for step in doc["jobs"]["node"]["steps"]:
        if step.get("name") == STEP:
            return step["run"]
    raise AssertionError(f"ci.yml's node job has no step named {STEP!r}")


def run(sudo_works: bool) -> tuple[subprocess.CompletedProcess, str, str]:
    with tempfile.TemporaryDirectory() as tmp:
        bin_dir = pathlib.Path(tmp, "bin")
        bin_dir.mkdir()
        log = pathlib.Path(tmp, "ran")
        summary = pathlib.Path(tmp, "summary")
        stubs = {
            "sudo": f"#!/bin/sh\n[ \"$1\" = -n ] && exit {0 if sudo_works else 1}\nexit 1\n",
            "cargo": f"#!/bin/sh\necho \"cargo $*\" >> {log}\n",
            "sh": f"#!/bin/sh\necho \"sh $*\" >> {log}\n",
        }
        for name, text in stubs.items():
            path = bin_dir / name
            path.write_text(text)
            path.chmod(0o755)
        env = {"PATH": f"{bin_dir}:/usr/bin:/bin", "GITHUB_STEP_SUMMARY": str(summary), "HOME": tmp}
        done = subprocess.run(["/bin/bash", "-e", "-c", step_script()], env=env, capture_output=True, text=True,
                              cwd=tmp)
        return done, log.read_text() if log.exists() else "", summary.read_text() if summary.exists() else ""


class TheOsUserTestNeedsAThrowawayMachine(unittest.TestCase):
    def test_without_passwordless_sudo_it_is_not_run_and_says_so(self):
        done, ran, summary = run(sudo_works=False)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(ran, "", "the OS user test ran on a machine whose sudo asks for a password")
        self.assertIn("::warning::", done.stdout + done.stderr)
        self.assertIn("NOT RUN", summary)

    def test_with_passwordless_sudo_it_runs_as_before(self):
        done, ran, summary = run(sudo_works=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("cargo build --locked -p unbrowse-node-app --bins", ran)
        self.assertIn("sh scripts/agent-user-e2e.sh target/debug/unbrowse-node", ran)
        self.assertNotIn("NOT RUN", summary)


if __name__ == "__main__":
    unittest.main()
