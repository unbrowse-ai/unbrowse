"""behaviour_coverage.py: what it counts, what it leaves out, and what it refuses."""
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import behaviour_coverage as bc  # noqa: E402

SRC = """fn serve() {
    let a = 1;
    let b = 2;
}

#[cfg(test)]
mod tests {
    #[test]
    fn t() {}
}
"""


SRC_AFTER = """fn serve() {
    let a = 1;
}

#[cfg(test)]
mod tests {
    #[test]
    fn t() { let _s = "}"; }
}

fn serve_more() {
    let b = 2;
}

#[cfg(test)]
#[path = "more_tests.rs"]
mod more_tests;

fn serve_last() {
    let c = 3;
}
"""


def tree(lcov_hits, src=SRC):
    root = tempfile.mkdtemp()
    os.makedirs(os.path.join(root, "unbrowse-node/app/src/api"))
    with open(os.path.join(root, "unbrowse-node/app/src/api/goal.rs"), "w") as f:
        f.write(src)
    lcov = os.path.join(root, "b.lcov")
    with open(lcov, "w") as f:
        f.write("SF:/runner/work/x/unbrowse-node/app/src/api/goal.rs\n")
        for n, c in lcov_hits.items():
            f.write(f"DA:{n},{c}\n")
        f.write("end_of_record\nSF:/runner/work/x/unbrowse-node/app/src/other.rs\nDA:1,0\nend_of_record\n")
    return root, lcov


CONFIG = {"paths": ["unbrowse-node/app/src/api/goal.rs"], "tests": ["api::tests::a"], "changed_floor": 80}
DIFF = """diff --git a/unbrowse-node/app/src/api/goal.rs b/unbrowse-node/app/src/api/goal.rs
--- a/unbrowse-node/app/src/api/goal.rs
+++ b/unbrowse-node/app/src/api/goal.rs
@@ -2,0 +2,2 @@
+    let a = 1;
+    let b = 2;
"""


class BehaviourCoverage(unittest.TestCase):
    def test_in_file_unit_tests_are_not_the_serving_path(self):
        self.assertEqual(bc.test_module_ranges(SRC), [(6, 10)])
        root, lcov = tree({1: 1, 2: 1, 3: 0, 9: 0})
        hits = bc.read_lcov(lcov, root, CONFIG["paths"])
        self.assertEqual(hits, {"unbrowse-node/app/src/api/goal.rs": {1: True, 2: True, 3: False}})

    def test_raw_literals_and_unicode_separators_do_not_move_the_end_of_a_test_module(self):
        for literal in ('r"ends with a backslash\\"', 'br"trailing\\"', 'cr#"a " }"#', '"a\u2028b"'):
            with self.subTest(literal=literal):
                src = ('const S: &str = "regular";\n#[cfg(test)]\nmod tests {\n'
                       f'    fn check() {{ let _ = {literal}; }}\n'
                       '}\nfn serve() {}\n')
                self.assertEqual(bc.test_module_ranges(src), [(2, 5)])

    def test_production_after_a_test_module_is_still_the_serving_path(self):
        root, lcov = tree({1: 1, 2: 1, 3: 1, 5: 1, 6: 1, 7: 1, 8: 1, 9: 1, 11: 1, 12: 1, 13: 1, 15: 1, 16: 1, 17: 1, 19: 1, 20: 1, 21: 1}, src=SRC_AFTER)
        hits = bc.read_lcov(lcov, root, CONFIG["paths"])
        path = CONFIG["paths"][0]
        self.assertEqual(set(hits[path]), {1, 2, 3, 11, 12, 13, 19, 20, 21})
        self.assertTrue(all(hits[path].values()))
        hits[path][12] = False
        problems, _ = bc.judge(CONFIG, hits, root, "test api::tests::a ... ok\n", {path: {12}})
        self.assertTrue(any("goal.rs: 12" in p for p in problems), problems)

    def test_a_change_no_behaviour_test_runs_is_refused_by_line(self):
        root, lcov = tree({1: 1, 2: 1, 3: 0})
        hits = bc.read_lcov(lcov, root, CONFIG["paths"])
        problems, report = bc.judge(CONFIG, hits, root, "test api::tests::a ... ok\n", bc.parse_diff(DIFF))
        self.assertEqual(report["changed"]["covered"], 1)
        self.assertEqual(report["changed"]["total"], 2)
        self.assertEqual(len(problems), 1)
        self.assertIn("goal.rs: 3", problems[0])

    def test_a_change_the_behaviour_suite_runs_passes(self):
        root, lcov = tree({1: 1, 2: 1, 3: 4})
        hits = bc.read_lcov(lcov, root, CONFIG["paths"])
        problems, _ = bc.judge(CONFIG, hits, root, "test api::tests::a ... ok\n", bc.parse_diff(DIFF))
        self.assertEqual(problems, [])

    def test_a_changed_serving_file_the_report_never_mentions_counts_as_not_run(self):
        # The behaviour report holds goal.rs alone: run.rs was not compiled into the suite, or the
        # report lost it. Its changed lines are not lines the suite ran, so they count against the
        # floor instead of vanishing from both sides of it.
        root, lcov = tree({1: 1, 2: 1, 3: 1})
        with open(os.path.join(root, "unbrowse-node/app/src/run.rs"), "w") as f:
            f.write(SRC)
        cfg = dict(CONFIG, paths=CONFIG["paths"] + ["unbrowse-node/app/src/run.rs"])
        hits = bc.read_lcov(lcov, root, cfg["paths"])
        changed = {"unbrowse-node/app/src/api/goal.rs": {2, 3}, "unbrowse-node/app/src/run.rs": {2, 3}}
        problems, report = bc.judge(cfg, hits, root, "test api::tests::a ... ok\n", changed)
        self.assertEqual(report["changed"]["covered"], 2)
        self.assertEqual(report["changed"]["total"], 4)
        self.assertEqual(len(problems), 1)
        self.assertIn("run.rs: 2-3", problems[0])

    def test_a_listed_test_that_did_not_pass_is_refused(self):
        root, lcov = tree({1: 1})
        hits = bc.read_lcov(lcov, root, CONFIG["paths"])
        problems, _ = bc.judge(CONFIG, hits, root, "test api::tests::a ... FAILED\n")
        self.assertTrue(any("api::tests::a did not pass" in p for p in problems), problems)

    def test_nothing_ran_is_unmeasured_never_a_pass(self):
        root, lcov = tree({1: 0, 2: 0})
        hits = bc.read_lcov(lcov, root, CONFIG["paths"])
        problems, _ = bc.judge(CONFIG, hits, root)
        self.assertTrue(any(p.startswith("UNMEASURED") for p in problems), problems)
        problems, _ = bc.judge(CONFIG, {}, root)
        self.assertTrue(any(p.startswith("UNMEASURED") for p in problems), problems)

    def test_a_path_that_names_no_file_is_refused(self):
        root, lcov = tree({1: 1})
        cfg = dict(CONFIG, paths=CONFIG["paths"] + ["unbrowse-node/app/src/gone.rs"])
        problems, _ = bc.judge(cfg, bc.read_lcov(lcov, root, cfg["paths"]), root)
        self.assertTrue(any("gone.rs" in p for p in problems), problems)

    def test_the_repositorys_config_names_files_that_exist(self):
        repo = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))
        cfg = bc.json.load(open(os.path.join(repo, ".github", "behaviour.json")))
        for p in cfg["paths"]:
            self.assertTrue(bc.glob.glob(os.path.join(repo, p)), p)
        self.assertEqual(len(cfg["tests"]), len(set(cfg["tests"])), "a test listed twice")


if __name__ == "__main__":
    unittest.main()
