import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import check_draw_resources as c

# Three vertices of a position, a texture coordinate, two bones and their weights.
VERTICES = [((0, 0, 0), (1, 2), (0, 1), (50, 50)), ((4, 0, 0), (3, 4), (1, 0), (100, 0)), ((0, 4, 0), (5, 6), (0, 1), (25, 75))]
INDICES = [2, 0, 1]
STRIDE = 20


def attribute(usage, component, count, offset, scale):
    return {"usage": usage, "component": component, "count": count, "offset": offset, "scale": scale}


def turned(x, y, z):
    return [1, 0, 0, x, 0, 1, 0, y, 0, 0, 1, z]


class Scene:
    """One smooth mesh drawn once, with the GPU's record worked out by hand."""

    def __init__(self):
        self.file = b"".join(struct.pack("<3f2h2B2B", *p, *uv, *b, *w) for p, uv, b, w in VERTICES) + struct.pack("<3H", *INDICES)
        self.palette = [turned(0, 0, 0), turned(2, 0, 0)]
        self.mesh = {
            "event": "mesh", "key": "M", "asset": "thing", "stride": STRIDE, "vertices": 3, "offset": [1.0, 0.0, 0.0],
            "constants": [{"usage": "Normal", "value": [0, 0, 1, 0]}],
            "attributes": [attribute("Position", "F32", 3, 0, 1), attribute("Uv0", "I16", 2, 12, 0.5),
                           attribute("BoneIndex", "U8", 2, 16, 1), attribute("BoneWeight", "U8", 2, 18, 0.01)],
            "submeshes": [{"skinning": "Smooth", "bones": [7, 9], "at": 3*STRIDE, "count": 3}],
        }
        self.material = {"event": "material", "key": "A", "name": "skin",
                         "colors": [[0]*4, [0.1, 0.2, 0.3, 1], [0.4, 0.5, 0.6, 1]] + [[0]*4]*8,
                         "coordinates": [{"source": 0, "mapping": 0, "matrix": turned(0.25, 0.5, 0)}]}
        self.draw = {"event": "draw", "frame": 0, "list": 1, "at": "100", "mesh": "M", "material": "A", "submesh": 0, "registers": 5, "inherited": ["040"],
                     "compared": {"indices": 3, "vertices": 3, "values": 27}, "palette": self.palette, "wrong": []}
        self.owner = {"event": "draw", "at": "100", "target": "18080000", "count": 3, "indexed": True, "geometry_shader": False,
                      "model": "1", "kind": "mesh", "name": "thing", "shape": 0, "offset": [0, 0, -10]}
        uniforms = [[0]*4 for _ in range(96)]
        uniforms[c.OFFSET] = [1, 0, 0, 0]
        uniforms[c.SCALES] = [1, 0, 0, 0]
        uniforms[c.SCALES + 1] = [0.5, 0, 0, 0.01]
        uniforms[c.AMBIENT] = [0.1, 0.2, 0.3, 1]
        uniforms[c.DIFFUSE] = [0.4, 0.5, 0.6, 1]
        uniforms[11:14] = [[1, 0, 0, 0.25], [0, 1, 0, 0.5], [0, 0, 1, 0]]
        uniforms[29:35] = [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, -10], [1, 0, 0, 2], [0, 1, 0, 0], [0, 0, 1, -10]]
        uniforms[86:90] = [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 1], [0, 0, -1, 0]]
        uniforms[90:93] = [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0]]
        uniforms[c.EDGE] = [0, 0, 0.999, 1]
        self.uniforms = uniforms
        self.made = None
        self.scene = None
        # each vertex blends a bone at x 0 with one at x 2
        self.clip = {0: [2, 0, -9, 10], 1: [7, 0, -9, 10], 2: [2.5, 4, -9, 10]}

    def check(self):
        order = list(dict.fromkeys(INDICES))
        first = [[0, 0, 0, 0] for _ in range(8)]
        point, uv, bones, _ = VERTICES[order[0]]
        first[0], first[1], first[4], first[7] = [*point, 1], [0, 0, 1, 0], [*uv, 0, 1], [*bones, 0, 1]
        samples = [[[*VERTICES[v][0], 1], self.clip[v]] for v in order]
        log = ["owner " + json.dumps(self.owner)]
        log[:0] = ["resource " + json.dumps(event) for event in (self.mesh, self.material)]
        log += ["resource " + json.dumps(self.draw), f"[TRACE] vertex shader: entry 0, first vertex inputs {first}",
                *([f"[TRACE vertex_coordinates] made={self.made} used=[]"] if self.made else []),
                f"[TRACE] target=18080000 viewport=None count=3 indexed=true uniforms={self.uniforms} samples={samples}",
                "owner " + json.dumps({"event": "executed", "draws": 1, "expected": 1})]
        with tempfile.TemporaryDirectory() as folder:
            Path(folder, "M.mesh").write_bytes(self.file)
            return c.check(log, Path(folder), self.scene)


class DrawResources(unittest.TestCase):
    def refused(self, scene, what):
        with self.assertRaisesRegex(ValueError, what):
            scene.check()

    def test_a_sound_draw(self):
        result = Scene().check()
        self.assertEqual((result["draws"], result["vertices"], result["skinning"], result["inherited"]), (1, 3, {"Smooth": 1}, 1))
        self.assertLess(result["pixels"], 1e-4)

    def test_other_vertex_bytes(self):
        scene = Scene()
        scene.file = scene.file[:2*STRIDE + 12] + b"\x09" + scene.file[2*STRIDE + 13:]
        self.refused(scene, "Uv0")

    def test_other_index_order(self):
        scene = Scene()
        scene.file = scene.file[:3*STRIDE] + struct.pack("<3H", 2, 1, 0)
        self.refused(scene, "vertex 1")

    def test_a_weight_shows_in_the_position(self):
        scene = Scene()
        scene.file = scene.file[:18] + b"\x32\x00" + scene.file[20:]
        self.refused(scene, "px off")

    def test_another_bones_matrix(self):
        scene = Scene()
        scene.draw["palette"] = scene.palette[::-1]
        self.refused(scene, "bone 0")

    def test_a_scale_the_shader_does_not_use(self):
        scene = Scene()
        scene.mesh["attributes"][1]["scale"] = 0.25
        self.refused(scene, "Uv0 scale")

    def test_another_material(self):
        scene = Scene()
        scene.material["colors"][2] = [0.4, 0.5, 0.7, 1]
        self.refused(scene, "diffuse")

    def lit(self):
        scene = Scene()
        scene.uniforms[19] = [0.5, 0.5, 0, 0]
        scene.uniforms[22:25] = [[0.1, 0.2, 0.3, 1], [0.7, 0.8, 0.9, 1], [0, 1, 0, 0.5]]
        scene.material["flags"] = 21
        scene.draw["environment"] = {"view": scene.uniforms[90:93], "hemisphere": scene.uniforms[22:25],
                                     "projector": [*scene.uniforms[11:14], scene.uniforms[19]], "light": {"state": {}, "tables": [None, None]},
                                     "fog": {"state": {}, "table": "F", "rows": scene.uniforms[88:90]}}
        return scene

    def test_the_light_on_a_draw(self):
        self.assertEqual(self.lit().check()["draws"], 1)
        for part, what in (("view", "view"), ("hemisphere", "hemisphere light"), ("projector", "projector")):
            for i in range(3):
                scene = self.lit()
                rows = [list(row) for row in scene.draw["environment"][part]]
                rows[i][1] += 0.01
                scene.draw["environment"][part] = rows
                self.refused(scene, what)
        for i, k in ((0, 1), (2, 3), (3, 0)):
            scene = self.lit()
            scene.uniforms[19] = [0.5, 0.5, 0.25, 0.75]
            scene.draw["environment"]["projector"][3] = scene.uniforms[19]
            second = [*(list(row) for row in scene.uniforms[14:17]), [0.25, 0.75, 0, 0]]
            scene.draw["environment"]["second_projector"] = second
            scene.check()
            second[i][k] += 0.01
            self.refused(scene, "second projector")
        scene = self.lit()
        scene.draw["environment"]["light"] = None
        self.refused(scene, "is lit")

    def test_the_fog_on_a_draw(self):
        for i in range(2):
            scene = self.lit()
            scene.draw["environment"]["fog"]["rows"] = [[0, 0, 1, 1], [0, 0, -1, 0]]
            scene.draw["environment"]["fog"]["rows"][i][2] = 0.5
            self.refused(scene, "fog depth")
        scene = self.lit()
        scene.draw["environment"]["fog"]["table"] = None
        self.refused(scene, "without a table")
        scene = self.lit()
        scene.material["flags"] = 5
        self.refused(scene, "does not use")

    def test_what_the_probe_found_wrong(self):
        scene = Scene()
        scene.draw["wrong"] = ["040: 00000002 not 00000001 in 000000FF"]
        self.refused(scene, "040")

    def replayed(self):
        """The draw as replay_scene writes it, vertices in the order 2, 0, 1."""
        scene = Scene()
        self.row = {"count": 3, "points": [[2.5, 4, 0], [2, 0, 0], [7, 0, 0]], "unit": 0,
                    "uvs": [[2.75, 3.5], [0.75, 1.5], [1.75, 2.5]]}
        scene.scene = {(0, 1, "100"): self.row}
        scene.made = [([1, 1, 1, 1], [uv, [0, 0], [0, 0]]) for uv in self.row["uvs"]]
        return scene

    def test_a_replayed_scene(self):
        self.assertEqual(self.replayed().check()["coordinates"], 1)
        scene = self.replayed()
        scene.made = None
        self.assertEqual(scene.check()["coordinates"], 0)

    def test_a_replayed_scene_with_something_else(self):
        scene = self.replayed()
        self.row["points"][1][0] += 1
        self.refused(scene, "px off")
        for made in (True, False):
            scene = self.replayed()
            self.row["uvs"] = [[2.75, 3.5], [0.75, 1.5], [1.75, 2.6]]
            scene.made = scene.made if made else None
            self.refused(scene, "in the scene")
        scene = self.replayed()
        scene.scene[0, 2, "100"] = self.row
        self.refused(scene, "only in the scene")
        scene = self.replayed()
        scene.scene.clear()
        self.refused(scene, "not in the scene")

    def test_coordinates_the_shader_did_not_make(self):
        scene = self.replayed()
        scene.material["coordinates"][0]["matrix"] = turned(0.25, 0.5, 0)
        scene.made[2][1][0] = [1.75, 2.6]
        self.refused(scene, "vertex 1 texture coordinates")

    def test_only_the_bottom_edge_pulls_vertices(self):
        self.assertEqual(c.snap([-9.995, 0, 0, 10], 0.999)[0], -10)
        for clip in ([9.995, 0, 0, 10], [-9.98, 0, 0, 10], [-10.005, 0, 0, 10], [0, -9.995, 0, 10]):
            self.assertEqual(c.snap(clip, 0.999), clip)


if __name__ == "__main__":
    unittest.main()
