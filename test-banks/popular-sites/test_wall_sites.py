"""The 50-wall bank holds 50 walls, each one a case the runner can read.

Run: python3 -m unittest test_wall_sites
"""
import json
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
WALLS = HERE / "wall-sites-50.json"
STAGING = HERE / "staging-hard-sites.json"


class WallSites(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.doc = json.loads(WALLS.read_text())
        cls.cases = cls.doc["cases"]

    def test_it_is_fifty_walls(self):
        self.assertEqual(len(self.cases), 50)

    def test_no_site_is_counted_twice(self):
        sites = [c["site"] for c in self.cases]
        self.assertEqual(len(set(sites)), 50, [s for s in sites if sites.count(s) > 1])

    def test_every_case_says_which_wall_it_meets_and_where_that_was_seen(self):
        for c in self.cases:
            self.assertTrue(c.get("wall", "").strip(), c["site"])
            self.assertTrue(c.get("wall_evidence", "").strip(), c["site"])

    def test_every_case_is_a_case_run_bank_can_read(self):
        for c in self.cases:
            self.assertTrue(c.get("goal", "").strip(), c["site"])
            self.assertIn("{q}", c.get("url", ""), c["site"])
            self.assertTrue(c.get("values"), c["site"])
            self.assertTrue(all(isinstance(v, str) and v.strip() for v in c["values"]), c["site"])

    def test_the_staging_thirty_are_all_here_unchanged(self):
        staging = {c["site"]: c for c in json.loads(STAGING.read_text())["cases"]}
        here = {c["site"]: c for c in self.cases}
        missing = [s for s in staging if s not in here]
        self.assertEqual(missing, [], "every staging hard site is one of the fifty")
        for site, case in staging.items():
            for key in ("goal", "url", "values"):
                self.assertEqual(here[site][key], case[key], f"{site}'s {key} is the staging case's")


if __name__ == "__main__":
    unittest.main()
