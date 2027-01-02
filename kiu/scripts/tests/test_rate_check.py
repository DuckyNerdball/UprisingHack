import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import rate_check


class RateCheck(unittest.TestCase):
    def test_clocks_and_update_counts_are_told_apart(self):
        reference = {("A", "float"): 120.0, ("B", "whole"): 120.0, ("C", "float"): 2.0, ("D", "float"): 1.0}
        fast = {("A", "float"): 121.0, ("B", "whole"): 288.0, ("C", "float"): 3.0}
        kinds = rate_check.compare(reference, fast, 144)
        self.assertEqual({key[0]: kind for key, (kind, _) in kinds.items()}, {"A": "same", "B": "counts", "C": "other"})

    def test_the_speed_is_what_most_fractions_advance_by(self):
        kinds = {("A", "float"): ("same", 1.0), ("B", "float"): ("other", 2.0), ("C", "float"): ("other", 2.0), ("D", "whole"): ("counts", 8.0)}
        self.assertEqual(rate_check.speed(kinds), 2.0)
        self.assertIsNone(rate_check.speed({}))

    def test_every_rate_plays_the_same_time(self):
        self.assertIn("run 72\nclocks 288 clocks", rate_check.script("a", 144, 2, ""))
        self.assertIn("run 15\ncircle 0 1\nclocks 60 clocks", rate_check.script("a", 30, 2, "circle 0 1"))


if __name__ == "__main__":
    unittest.main()
