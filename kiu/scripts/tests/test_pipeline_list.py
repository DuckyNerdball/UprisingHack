import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import pipeline_list


class Merge(unittest.TestCase):
    def test_what_is_drawn_most_comes_first_and_nothing_twice(self):
        rest = " Opaque Back Less write - rgba -"
        a, b, c, d, e, m, old = (name + rest for name in ("Scene Full", "Beside Full", "Filter Full", "Translucent Full", "Surface Full", "Scene Flat2D", "Scene SceneUnlit"))
        self.assertEqual(pipeline_list.merge([m, a], [b, a, a, c, d, e], [old, b]), [a, b, c, old, m])

    def test_effects_blend_in_every_way_that_is_known(self):
        line = "Scene Full Opaque Back Less - - rgba Add:SrcAlpha:One:Add:One:Zero"
        effect = "Opaque None LessEqual - - rgba Add:SrcAlpha:One:Add:One:Zero"
        self.assertEqual(pipeline_list.merge([line], [], []), [line, f"Scene SceneUnlit {effect}", f"Scene Full {effect}"])


if __name__ == "__main__":
    unittest.main()
