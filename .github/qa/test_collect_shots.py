"""Collecting a picture of every QA check: a verdict of another shape fails, it does not crash (UNB-235)."""
import json
import tempfile
import unittest
from pathlib import Path

import collect_shots


class CollectShotsTest(unittest.TestCase):
    def test_a_verdict_that_is_not_an_object_listing_checks_fails_with_a_report(self):
        for verdict in ([], "pass", {"checks": "check 1"}, {"checks": ["check 1"]}):
            with self.subTest(verdict=verdict):
                folder = Path(tempfile.mkdtemp())
                (folder / "qa-verdict.json").write_text(json.dumps(verdict))
                code = collect_shots.main(["--verdict", str(folder / "qa-verdict.json"), "--shots", str(folder / "shots")])
                self.assertEqual(code, 1)
                self.assertEqual(json.loads((folder / "shots" / "shots.json").read_text()), {"pass": False, "checks": []})
                self.assertIn("the verdict is not an object listing checks", (folder / "shots" / "shots.md").read_text())


if __name__ == "__main__":
    unittest.main()
