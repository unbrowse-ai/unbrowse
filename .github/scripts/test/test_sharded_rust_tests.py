"""Unit tests for sharded_rust_tests.py parallel worker isolation and retry-once behavior."""
from __future__ import annotations

import importlib.util
import os
import pathlib
import stat
import tempfile
import unittest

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


if __name__ == "__main__":
    unittest.main()
