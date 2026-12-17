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

    def test_a_bad_check_number_fails_before_any_picture_is_assigned(self):
        for bad in (None, False, True, 0, -1, 1.5, "1", "two", [], {}):
            with self.subTest(number=bad), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                verdict = root / "verdict.json"
                verdict.write_text(json.dumps({"checks": [{"n": bad, "result": "pass"}]}))
                shots = root / "shots"
                self.assertEqual(collect_shots.main(["--verdict", str(verdict), "--shots", str(shots)]), 1)
                self.assertEqual(json.loads((shots / "shots.json").read_text()), {"pass": False, "checks": []})
                self.assertIn("check number", (shots / "shots.md").read_text())


if __name__ == "__main__":
    unittest.main()
