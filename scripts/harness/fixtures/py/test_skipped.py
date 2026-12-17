import unittest


class Skipped(unittest.TestCase):
    @unittest.skip("not here")
    def test_never_runs(self):
        self.assertTrue(True)
