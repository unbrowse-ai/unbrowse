"""The goals measure (scripts/goals/measure.py): no number improves by failing.

A task that errors before its first (or warm) time is recorded is a row with only its error.
It has no answer, so it counts at the no-answer floor in the time medians like any other
unanswered task; leaving it out would let a fast failure improve the goal it failed.
"""
import importlib.util
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("goals_measure", ROOT / "scripts/goals/measure.py")
measure = importlib.util.module_from_spec(spec)
spec.loader.exec_module(measure)


def summarize(rows):
    return measure.summarize(rows, idle=0, after=0, idle_res=0, after_res=0)


class GoalsMeasure(unittest.TestCase):
    def test_a_task_that_errors_before_any_time_counts_at_the_floor_not_out_of_the_median(self):
        out = summarize([
            {"site": "a.example", "first_s": 2, "first_ok": True, "warm_ms": 500,
             "warm_ok": True, "warm_how": "called", "warm_bytes": 100},
            {"site": "b.example", "error": "TimeoutError: the call timed out"},
        ])
        self.assertEqual(out["first_reply_s"], 61.0)   # median of 2 and the 120 s floor
        self.assertEqual(out["warm_call_ms"], 15250)   # median of 500 and the 30 s floor

    def test_a_task_that_errors_on_the_warm_call_counts_at_the_warm_floor(self):
        out = summarize([
            {"site": "a.example", "first_s": 2, "first_ok": True, "warm_ms": 500,
             "warm_ok": True, "warm_how": "called", "warm_bytes": 100},
            {"site": "b.example", "first_s": 4, "first_ok": True, "error": "ConnectionError: refused"},
            {"site": "c.example", "error": "TimeoutError: set aside", "set_aside": True},
        ])
        self.assertEqual(out["first_reply_s"], 3.0)    # the set-aside task stays out, as before
        self.assertEqual(out["warm_call_ms"], 15250)


if __name__ == "__main__":
    unittest.main()
