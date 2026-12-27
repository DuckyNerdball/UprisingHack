import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import pace_live

# as before materials had a column of their own
HEADER = "refresh,game,sites,models,lists,sync,textures,adapter,behind,interpreted,made,refused,draw,fence,upload,acquire,present"


def table(*rows):
    with tempfile.NamedTemporaryFile("w", suffix=".csv") as file:
        file.write("\n".join([HEADER, *rows]) + "\n")
        file.flush()
        return pace_live.read(file.name, 1)


class PaceLive(unittest.TestCase):
    def test_percentiles_are_measured_values(self):
        self.assertEqual(pace_live.at([4, 1, 3, 2], 0.5), 2)
        self.assertEqual(pace_live.at(range(1, 101), 0.95), 95)
        self.assertEqual(pace_live.at([7], 0.95), 7)

    def test_warmup_is_left_out_and_parts_are_of_refreshes_with_pictures(self):
        rows = table(
            "0,900,0,0,0,0,0,0,800,1,1,0,,0,0,0,0",
            "1,5,1,2,0,8,0,0,0,1,2,0,3,1.5,0,0,0",
            "2,0.5,0,0,0,0,0,0,2.5,1,0,0,,0,0,0,0",
            "3,6,1,2,0,9,0,0,0,1,0,1,,0,0,0,0",
        )
        busy = pace_live.pictured(rows)
        self.assertEqual(busy, {1, 3})
        summary = pace_live.summarize(rows, busy)
        self.assertEqual((summary["refreshes"], summary["late"], summary["behind"]), (3, 1, 2.5))
        self.assertEqual(summary["busy"], [16, 18])
        self.assertEqual(summary["parts"]["sync"], [8, 9])
        # a refused picture was not drawn, so it has no time for that
        self.assertEqual(summary["waits"]["fence"], [1.5])
        self.assertIn("| - sync | 8.00 / 9.00 |", pace_live.report({"draw": summary}))

    def test_runs_that_differ_are_not_compared(self):
        self.assertTrue(pace_live.same_work(["5 cycles", "5 cycles"]))
        self.assertFalse(pace_live.same_work(["5 cycles", "6 cycles"]))


if __name__ == "__main__":
    unittest.main()
