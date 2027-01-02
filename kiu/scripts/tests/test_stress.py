import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import stress

COLUMNS = "refresh,game,sites,models,materials,lists,sync,textures,adapter,behind,interpreted,made,refused,draw,fence,upload,acquire,present,battle,gpu_wait"


class Stress(unittest.TestCase):
    def test_a_seed_gives_the_same_input(self):
        self.assertEqual(stress.sequence(3, 10), stress.sequence(3, 10))
        self.assertNotEqual(stress.sequence(3, 10), stress.sequence(4, 10))

    def test_percentiles_are_nearest_rank(self):
        values = [float(i) for i in range(1, 101)]
        self.assertEqual([stress.percentile(values, part) for part in (50, 95, 99, 100)], [50, 95, 99, 100])
        self.assertEqual(stress.percentile([7.0], 99), 7)
        self.assertEqual(stress.percentile([], 99), 0)

    def test_gpu_waits_and_loading_are_apart(self):
        rows = [COLUMNS, "0,40,0,0,0,1,0,0,2,0,5,1,0,,0,0,0,0,1,30", "1,60,0,0,0,0,0,0,0,0,7,0,0,1.5,0,0,0,0,0,0"]
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "a.csv"
            path.write_text("\n".join(rows) + "\n")
            table = stress.read_table(path)
        self.assertEqual((table["battle"], table["rest"], table["gpu_wait"], table["interpreted"]), ([13.0], [61.5], [30.0, 0.0], 12))
        self.assertEqual(table["worst"], {"ms": 61.5, "refresh": 1, "part": "game"})

    def test_frames_over_a_limit_are_counted(self):
        self.assertEqual(stress.distribution([1, 20, 40, 60, 120])["over"], {"16.67": 4, "33.33": 3, "50": 2, "100": 1})

    def test_each_scenario_makes_cases(self):
        with tempfile.TemporaryDirectory() as folder:
            (Path(folder) / "1.state").touch()
            setup = stress.Setup(Path(folder), 20, 70, 1, "probe")
            for scenario in stress.SCENARIOS.values():
                cases = scenario(setup)
                self.assertTrue(cases and all(case.lines[0].startswith("load ") for case in cases))
                self.assertEqual(len({case.name for case in cases}), len(cases))


if __name__ == "__main__":
    unittest.main()
