import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import check_draw_owners

TARGETS = {"left": "18080000", "right": "18000000"}


def scene(ticks=4):
    """Two moving copies of one mesh and one still mesh, drawn in both Eyes."""
    log = []
    for tick in range(ticks):
        parts = [("A", "enemy", [tick, 0, 0]), ("B", "enemy", [0, tick, 5]), ("C", "ground", [9, 9, 9])]
        for eye, target in TARGETS.items():
            draws, samples = [], []
            for order, (model, name, at) in enumerate(parts):
                world = [1, 0, 0, at[0], 0, 1, 0, at[1], 0, 0, 1, at[2]]
                draws.append({
                    "event": "draw", "target": target, "count": 30, "indexed": True, "geometry_shader": False,
                    "texture": "0", "eye": eye, "recorded": tick, "submesh": 0, "source": name, "pass": 1,
                    "kind": "mesh", "order": order, "model": model, "generation": 0, "asset": name, "name": name,
                    "mesh": model, "world": world, "offset": [-1, -2, -3],
                })
                rows = [[0, 0, 0, 0]] * 29 + [[*world[i*4:i*4 + 3], at[i] - (i + 1)] for i in range(3)]
                samples.append(f"[TRACE] target={target} viewport=Some((0.0, 0.0)) count=30 indexed=true uniforms={rows} samples=[]")
            log.append([draws, samples])
    return log


def lines(log):
    for draws, samples in log:
        yield from ("owner " + json.dumps(draw) for draw in draws)
        yield from samples
        yield "owner " + json.dumps({"event": "executed", "draws": len(draws), "expected": len(draws)})


class DrawOwners(unittest.TestCase):
    def test_a_sound_log(self):
        result = check_draw_owners.check(lines(scene()))
        self.assertEqual((result["owned"], result["draws"], result["matrices"]), (24, 24, 24))
        self.assertEqual((result["still"], result["moving"], result["shared"]), (["ground"], 2, {"enemy": 2}))

    def test_nonfinite_matrix(self):
        log = scene()
        log[0][0][0]["world"][0] = float("nan")
        with self.assertRaisesRegex(ValueError, "nonfinite matrix"):
            check_draw_owners.check(lines(log))

    def test_two_copies_swapped(self):
        log = scene()
        first, second, _ = log[4][0]
        for field in ("model", "mesh", "world"):
            first[field], second[field] = second[field], first[field]
        with self.assertRaisesRegex(ValueError, "not what the GPU drew"):
            check_draw_owners.check(lines(log))

    def test_an_eye_without_a_draw(self):
        log = scene()
        del log[3][0][0], log[3][1][0]
        with self.assertRaisesRegex(ValueError, "Eyes differ"):
            check_draw_owners.check(lines(log))

    def test_a_draw_the_gpu_did_not_make(self):
        log = scene()
        del log[3][1][0]
        with self.assertRaisesRegex(ValueError, "disagree"):
            check_draw_owners.check(lines(log))

    def test_reordered_draws_keep_their_owners(self):
        log = scene()
        for draws, samples in log[4:]:
            draws.reverse()
            samples.reverse()
            for order, draw in enumerate(draws):
                draw["order"] = order
        self.assertEqual(check_draw_owners.check(lines(log))["orders"], 2)


if __name__ == "__main__":
    unittest.main()
