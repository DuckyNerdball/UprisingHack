"""menu_check's comparison and its route table, without the game."""
import contextlib
import io
from pathlib import Path
import sys
import tempfile
import types
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import menu_check as m  # noqa: E402


def picture(folder, name, pixels, size=b"4 2"):
    Path(folder, name).write_bytes(b"P6\n" + size + b"\n255\n" + bytes(pixels))


class Compare(unittest.TestCase):
    def compare(self, a, b):
        with tempfile.TemporaryDirectory() as left, tempfile.TemporaryDirectory() as right:
            for folder, pictures in ((left, a), (right, b)):
                for name, pixels in pictures.items():
                    picture(folder, name, pixels)
            with contextlib.redirect_stdout(io.StringIO()) as said:
                bad = m.compare(types.SimpleNamespace(a=left, b=right))
        return bad, said.getvalue()

    def test_same(self):
        # 10 is a line feed: pixel data must not be cut at one
        self.assertFalse(self.compare({"a_top.ppm": [10] * 24}, {"a_top.ppm": [10] * 24})[0])

    def test_one_pixel(self):
        changed = [10] * 24
        changed[6 * 3 + 1] = 11
        bad, said = self.compare({"a_top.ppm": [10] * 24}, {"a_top.ppm": changed})
        self.assertTrue(bad)
        self.assertIn("1 pixels differ, x 2..2, y 1..1", said)

    def test_missing(self):
        bad, said = self.compare({"a_top.ppm": [0] * 24, "b_top.ppm": [0] * 24}, {"a_top.ppm": [0] * 24})
        self.assertTrue(bad)
        self.assertIn("b_top.ppm: only in", said)


class Routes(unittest.TestCase):
    def test_start_from_saved_pages(self):
        known = {"title"}
        for name, (start, _) in m.JUNCTIONS.items():
            self.assertIn(start, known, name)
            known.add(name)
        for name, (start, _, _) in m.ROUTES.items():
            self.assertIn(start, known, name)


if __name__ == "__main__":
    unittest.main()
