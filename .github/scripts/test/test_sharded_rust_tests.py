"""Unit tests for sharded_rust_tests.py parallel worker isolation and retry-once behavior."""
from __future__ import annotations

import importlib.util
import os
import pathlib
import stat
import tempfile
import unittest
from unittest.mock import patch

ROOT = pathlib.Path(__file__).resolve().parents[3]
SPEC = importlib.util.spec_from_file_location("sharded_rust_tests", ROOT / ".github/scripts/sharded_rust_tests.py")
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


def make_fake_test_bin(directory: pathlib.Path, state_dir: pathlib.Path) -> pathlib.Path:
    """Fake Rust test binary: 6 ignored tests, one flaky on first try, one always failing if FAIL_PERM=1."""
    bin_path = directory / "fake-test-bin"
    script = f"""#!/usr/bin/env python3
import os, pathlib, sys
args = sys.argv[1:]
state = pathlib.Path({str(state_dir)!r})
if "--list" in args:
    for i in range(6):
        print(f"e2e::case_{{i}}: test")
    print("e2e::skipped_case: test")
    sys.exit(0)
# Record TMPDIR isolation
tests = [a for a in args if not a.startswith("-")]
(state / f"tmp_{{os.getpid()}}").write_text(os.environ.get("TMPDIR", ""))
failed = False
for t in tests:
    if t == "e2e::case_2":
        marker = state / "flaky_once"
        if not marker.exists():
            marker.write_text("1")
            print(f"test {{t}} ... FAILED")
            failed = True
            continue
    if t == "e2e::case_4" and os.environ.get("FAIL_PERM") == "1":
        print(f"test {{t}} ... FAILED")
        failed = True
        continue
    print(f"test {{t}} ... ok")
sys.exit(1 if failed else 0)
"""
    bin_path.write_text(script, encoding="utf-8")
    bin_path.chmod(bin_path.stat().st_mode | stat.S_IEXEC)
    return bin_path


class ShardedRustTestsTest(unittest.TestCase):
    def test_a_named_skip_file_that_is_not_there_is_refused_not_ignored(self):
        # coverage.yml names tests-not-run.tsv explicitly: if it moves, the known-failing tests it
        # lists must not quietly run (ci.yml's grep of the same file fails loudly when it is gone).
        with tempfile.TemporaryDirectory() as tmp:
            missing = pathlib.Path(tmp) / "tests-not-run.tsv"
            with self.assertRaisesRegex(FileNotFoundError, "tests-not-run"):
                MOD.load_skips(missing, [])
            with self.assertRaisesRegex(FileNotFoundError, "skip file"):
                MOD.load_skips(pathlib.Path(tmp), [])

    def test_parallel_sharding_isolates_tmpdir_and_retries_flake_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            state = root / "state"
            state.mkdir()
            skip_file = root / "skips.tsv"
            skip_file.write_text("# comment\ne2e::skipped_case\treason\n", encoding="utf-8")
            fake = make_fake_test_bin(root, state)
            log = root / "out.log"

            skips = MOD.load_skips(skip_file, [])
            tests = MOD.discover_tests(str(fake), skips)
            self.assertEqual(len(tests), 6)
            self.assertNotIn("e2e::skipped_case", tests)

            rc, initial, final = MOD.run_sharded(str(fake), tests, jobs=3, retry_once=True, log_path=log)
            self.assertEqual(rc, 0, log.read_text())
            self.assertEqual(initial, ["e2e::case_2"])
            self.assertEqual(final, [])
            tmpdirs = [p.read_text() for p in state.glob("tmp_*")]
            self.assertGreaterEqual(len(tmpdirs), 3)
            self.assertEqual(len(set(tmpdirs)), len(tmpdirs), "each worker gets its own isolated TMPDIR")

    def test_persistent_failure_still_fails_after_retry(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            state = root / "state"
            state.mkdir()
            fake = make_fake_test_bin(root, state)
            old = os.environ.get("FAIL_PERM")
            os.environ["FAIL_PERM"] = "1"
            try:
                tests = MOD.discover_tests(str(fake), {"e2e::skipped_case"})
                rc, initial, final = MOD.run_sharded(str(fake), tests, jobs=3, retry_once=True, log_path=root / "out.log")
            finally:
                if old is None:
                    os.environ.pop("FAIL_PERM", None)
                else:
                    os.environ["FAIL_PERM"] = old
            self.assertEqual(rc, 1)
            self.assertIn("e2e::case_4", initial)
            self.assertEqual(final, ["e2e::case_4"])

    def test_a_started_test_that_aborts_is_retried_and_cannot_pass_on_a_partial_line(self):
        names = ["a", "b", "c"]
        outputs = [(-6, "test a ... ok\ntest b ... "), (-6, "test b ... ")]
        with patch.object(MOD, "run_batch", side_effect=outputs) as run:
            result = MOD.run_sharded("fake", names, jobs=1, retry_once=True)
        self.assertEqual(run.call_args.args[1], ["b", "c"])
        self.assertEqual(result, (1, ["b", "c"], ["b", "c"]))

    def test_retry_requires_every_result_even_when_the_process_exits_zero(self):
        outputs = [(1, "test a ... FAILED\n"), (0, "test a ... ok\ntest b ... ")]
        with patch.object(MOD, "run_batch", side_effect=outputs):
            result = MOD.run_sharded("fake", ["a", "b"], jobs=1, retry_once=True)
        self.assertEqual(result, (1, ["a", "b"], ["b"]))

    def test_a_nonzero_exit_with_only_ok_lines_cannot_be_cleared_by_another_shard(self):
        def batch(binary, tests, *, cwd):
            return (1, "test a ... ok\n") if tests == ["a"] else (1, "test b ... FAILED\n")
        with patch.object(MOD, "run_batch", side_effect=batch):
            result = MOD.run_sharded("fake", ["a", "b"], jobs=2)
        self.assertEqual(result, (1, ["a", "b"], ["a", "b"]))

    def test_a_test_the_aborted_shard_never_reported_is_retried_not_passed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            runs = root / "runs.txt"
            fake = root / "fake-test-bin"
            fake.write_text(
                "#!/usr/bin/env python3\n"
                "import pathlib, sys\n"
                f"runs = pathlib.Path({str(runs)!r})\n"
                "tests = [a for a in sys.argv[1:] if not a.startswith('-')]\n"
                "with runs.open('a', encoding='utf-8') as fh:\n"
                "    fh.write(' '.join(tests) + '\\n')\n"
                "if runs.read_text(encoding='utf-8').count('\\n') == 1:\n"
                "    print(f'test {tests[0]} ... FAILED', flush=True)\n"
                "    sys.exit(2)\n"
                "for name in tests:\n"
                "    print(f'test {name} ... ok')\n",
                encoding="utf-8",
            )
            fake.chmod(fake.stat().st_mode | stat.S_IEXEC)
            tests = ["e2e::a", "e2e::b", "e2e::c"]
            rc, initial, final = MOD.run_sharded(
                str(fake), tests, jobs=1, retry_once=True, log_path=root / "out.log"
            )
            self.assertEqual(initial, tests)
            self.assertEqual(
                runs.read_text(encoding="utf-8").splitlines(),
                ["e2e::a e2e::b e2e::c", "e2e::a e2e::b e2e::c"],
            )
            self.assertEqual((rc, final), (0, []))

    def test_stderr_output_during_a_passing_test_does_not_corrupt_its_result_line(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            fake = root / "fake-test-bin"
            fake.write_text(
                "#!/usr/bin/env python3\n"
                "import sys\n"
                "tests = [a for a in sys.argv[1:] if not a.startswith('-')]\n"
                "failed = False\n"
                "for name in tests:\n"
                "    if name == 'e2e::inspect':\n"
                "        sys.stdout.write(f'test {name} ... ')\n"
                "        sys.stdout.flush()\n"
                "        sys.stderr.write('[inspect] Failed to open browser: No such file or directory\\n')\n"
                "        sys.stderr.flush()\n"
                "        sys.stdout.write('ok\\n')\n"
                "        sys.stdout.flush()\n"
                "    elif name == 'e2e::spoof':\n"
                "        sys.stderr.write(f'test {name} ... ok\\n')\n"
                "        sys.stderr.flush()\n"
                "        sys.stdout.write(f'test {name} ... FAILED\\n')\n"
                "        sys.stdout.flush()\n"
                "        failed = True\n"
                "sys.exit(1 if failed else 0)\n",
                encoding="utf-8",
            )
            fake.chmod(fake.stat().st_mode | stat.S_IEXEC)
            log = root / "out.log"
            rc, initial, final = MOD.run_sharded(
                str(fake), ["e2e::inspect"], jobs=1, retry_once=True, log_path=log
            )
            self.assertEqual((rc, initial, final), (0, [], []))
            self.assertIn("[inspect] Failed to open browser", log.read_text(encoding="utf-8"))

            rc2, initial2, final2 = MOD.run_sharded(
                str(fake), ["e2e::spoof"], jobs=1, retry_once=False, log_path=root / "spoof.log"
            )
            self.assertEqual((rc2, initial2, final2), (1, ["e2e::spoof"], ["e2e::spoof"]))


if __name__ == "__main__":
    unittest.main()
