"""window_coverage.py writes the Zig window's line for the coverage comment (coverage.yml's `window` job).

A report whose counts cannot be a coverage reading — more lines covered than exist, a negative count, or a
value that is not a whole number at all — is unreadable, so the line says UNMEASURED, never a percentage
outside 0-100 that a reader would take for a measurement."""
import importlib.util
import json
import pathlib
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("window_coverage", HERE.parent / "window_coverage.py")
window_coverage = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(window_coverage)


def line_for(report):
    with tempfile.TemporaryDirectory() as tmp:
        path = pathlib.Path(tmp) / "window.json"
        path.write_text(json.dumps(report), encoding="utf-8")
        return window_coverage.line(str(path))


class AWindowCoverageLine(unittest.TestCase):
    def test_a_real_reading_is_reported_as_a_percentage(self):
        self.assertEqual(line_for({"covered_lines": 75, "total_lines": 100}),
                         "Zig window (reported apart): 75.00% (75 / 100 lines).")
        self.assertEqual(line_for({"covered_lines": 100, "total_lines": 100}),
                         "Zig window (reported apart): 100.00% (100 / 100 lines).")
        self.assertEqual(line_for({"covered_lines": 0, "total_lines": 100}),
                         "Zig window (reported apart): 0.00% (0 / 100 lines).")

    def test_counts_that_cannot_be_a_reading_are_unmeasured_never_a_percentage(self):
        for report in ({"covered_lines": 150, "total_lines": 100},
                       {"covered_lines": -5, "total_lines": 100},
                       {"covered_lines": True, "total_lines": 100},
                       {"covered_lines": 1.9, "total_lines": 100},
                       {"covered_lines": "75", "total_lines": 100}):
            self.assertEqual(line_for(report), "Zig window (reported apart): UNMEASURED.", report)


if __name__ == "__main__":
    unittest.main()
