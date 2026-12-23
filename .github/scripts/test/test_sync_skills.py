"""Tests for integrations/sync-skills.py."""
import importlib.util
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("sync_skills", ROOT / "integrations" / "sync-skills.py")
sync_skills = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sync_skills)


class SyncSkills(unittest.TestCase):
    def test_an_argument_that_is_not_check_is_refused_not_read_as_write(self):
        # A mistyped --chek must not rewrite the copies and exit green:
        # the check that was asked for would never name the stale copy.
        for argv in (["--chek"], ["--check", "extra"], ["write"]):
            with self.assertRaises(SystemExit, msg=argv):
                sync_skills.main(argv)


if __name__ == "__main__":
    unittest.main()
