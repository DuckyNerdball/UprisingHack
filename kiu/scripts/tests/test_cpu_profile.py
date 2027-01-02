import sys
import unittest
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import cpu_profile


class CpuProfile(unittest.TestCase):
    def test_functions_missing_from_the_hot_list_come_most_sampled_first(self):
        counts = Counter({("a.so", "f_00100048"): 9, ("a.so", "f_00200000"): 2, ("a.so", "f_00300000"): 5, ("a.so", "f_00400000"): 1, ("a.so", "mem_read32_in"): 50})
        self.assertEqual(cpu_profile.cold(counts, {0x00100048}), [(5, 0x00300000), (2, 0x00200000)])


if __name__ == "__main__":
    unittest.main()
