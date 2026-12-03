"""Run the browser test step from ci.yml with a recorder in place of Cargo."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[3]
STEP = "Test the engine's walks in a real browser"
GITEA_RUNNER = "steam-machine-gitea-1"


def workflow_step():
    workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
    return next(step for step in workflow["jobs"]["engine"]["steps"] if step.get("name") == STEP)


class BrowserEngineTempTests(unittest.TestCase):
    def run_step(self, runner, status=0):
        step = workflow_step()
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            home, incoming, bin_dir = (root / name for name in ("home", "incoming", "bin"))
            for path in (home, incoming, bin_dir):
                path.mkdir()
            cargo = bin_dir / "cargo"
            cargo.write_text(
                '#!/bin/bash\n'
                'test -d "$TMPDIR" || exit 91\n'
                'touch "$TMPDIR/chrome-profile-marker"\n'
                'printf "%s\\n%s\\n" "$TMPDIR" "$*"\n'
                'exit "$BROWSER_TEST_CARGO_STATUS"\n'
            )
            cargo.chmod(0o755)
            env = {
                **os.environ,
                "PATH": f"{bin_dir}:/usr/bin:/bin",
                "HOME": str(home),
                "TMPDIR": str(incoming),
                "BROWSER_TEST_CARGO_STATUS": str(status),
                **{
                    key: runner if value == "${{ runner.name }}" else str(value)
                    for key, value in step.get("env", {}).items()
                },
            }
            result = subprocess.run(
                ["/bin/bash", "-e", "-c", step["run"]],
                env=env, capture_output=True, text=True, check=False,
            )
            self.assertEqual(result.returncode, status, result.stderr)
            tmpdir, command = result.stdout.splitlines()
            self.assertEqual(command, "test --locked -- --ignored --test-threads=1 --skip windows_process")
            used = Path(tmpdir)
            if runner == GITEA_RUNNER:
                self.assertEqual(used.parent, home, "browser used the runner's mounted temp directory")
                self.assertFalse(used.exists(), "the browser test profile directory was left behind")
            else:
                self.assertEqual(used, incoming)
                self.assertTrue(incoming.is_dir())

    def test_gitea_runs_real_browser_tests_in_container_local_temp(self):
        self.run_step(GITEA_RUNNER)

    def test_gitea_cleans_temp_after_a_failed_browser_test(self):
        self.run_step(GITEA_RUNNER, status=42)

    def test_other_runners_keep_their_temporary_directory(self):
        self.run_step("sengi-engine-runner")


if __name__ == "__main__":
    unittest.main()
