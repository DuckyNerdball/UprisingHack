"""Check the resources probe against the GPU's own record of the same draws.

Run from kiu/ after capturing a log per docs/reconstruction/r4-resources.md.
Everything here is decoded again from the exported files. It is compared with
the vertex shader's inputs, its uniforms and the positions that came out.
With --scene, so is what replay_scene made of the same draws.
"""
import argparse
import collections
import json
import math
import re
import struct
from pathlib import Path

FIRST = re.compile(r"first vertex inputs (\[\[.+\]\])$")
MADE = re.compile(r"vertex_coordinates\] made=(.+) used=")
SAMPLE = re.compile(r"target=(\w+) viewport=(.+?) count=(\d+) indexed=(\w+) uniforms=(.+) samples=(.+)$")
# The numbers of an attribute's usage are the shader's input registers.
USAGES = ["Position", "Normal", "Tangent", "Color", "Uv0", "Uv1", "Uv2", "BoneIndex", "BoneWeight"]
COMPONENTS = {"I8": "b", "U8": "B", "I16": "h", "F32": "f"}
# Uniform rows of the game's vertex shaders.
OFFSET, SCALES, AMBIENT, DIFFUSE, PALETTE = 6, 7, 20, 21, 29
PROJECTION, VIEW, EDGE = 86, 90, 95
COORDINATES = 11, 14, 17
PROJECTION_OFFSET, HEMISPHERE = 19, 22
# The shader gets 24-bit floats, with 16 bits of fraction.
TOLERANCE = 2**-15
PIXELS = 0.05


def require(condition, message):
    if not condition:
        raise ValueError(message)


def exact(values):
    """The 32-bit floats behind the short decimals of a log. Far from the origin the difference shows."""
    return struct.unpack(f"<{len(values)}f", struct.pack(f"<{len(values)}f", *values))


def near(got, want, what, size=1.0):
    error = max(abs(a - b) / max(abs(b), size) for a, b in zip(got, want, strict=True))
    require(error < TOLERANCE, f"{what} is {got}, not {want}")
    return error


class Mesh:
    def __init__(self, event, data):
        self.event, self.data = event, data
        self.attributes = {a["usage"]: a for a in event["attributes"]}
        self.constants = {c["usage"]: c["value"] for c in event["constants"]}
        self.submeshes = event["submeshes"]
        require(event["stride"] * event["vertices"] == self.submeshes[0]["at"], "the file and its description differ")

    def indices(self, submesh):
        part = self.submeshes[submesh]
        return struct.unpack_from(f"<{part['count']}H", self.data, part["at"])

    def stored(self, vertex, usage):
        """An attribute as the shader gets it, before its scale."""
        if usage in self.constants:
            return self.constants[usage]
        if usage not in self.attributes:
            return None
        a = self.attributes[usage]
        at = vertex * self.event["stride"] + a["offset"]
        value = struct.unpack_from(f"<{a['count']}{COMPONENTS[a['component']]}", self.data, at)
        return [*value, *[0, 0, 0, 1][a["count"]:]]

    def scaled(self, vertex, usage):
        value = self.stored(vertex, usage)
        if usage in self.attributes:
            value = [x * self.attributes[usage]["scale"] for x in value[:self.attributes[usage]["count"]]]
        return value

    def place(self, vertex, submesh, palette):
        """Where the vertex is in the world, moved by its bones."""
        point = [x + o for x, o in zip(self.scaled(vertex, "Position"), self.event["offset"], strict=True)] + [1]
        skinning = self.submeshes[submesh]["skinning"]
        slots, weights = [0], [1]
        if skinning != "Single":
            slots = [int(slot) for slot in self.scaled(vertex, "BoneIndex")]
        if skinning == "Smooth":
            weights = self.scaled(vertex, "BoneWeight")
        else:
            slots = slots[:1]
        moved = [0, 0, 0]
        for slot, weight in zip(slots, weights):
            if weight:
                matrix = palette[slot]
                moved = [m + weight * sum(matrix[i*4 + j] * point[j] for j in range(4)) for i, m in enumerate(moved)]
        return moved


def lists(log):
    """Yield each executed GPU list as the probe's draws and the GPU's record of its draws."""
    draws, record, first, made, descriptions = [], [], None, None, {}
    for line in log:
        if line.startswith("owner "):
            event = json.loads(line[6:])
            if event["event"] == "draw":
                draws.append([event, None])
            elif event["event"] == "executed":
                if event["expected"] is not None:
                    require(event["draws"] == event["expected"], "the GPU drew something else")
                    require(event["draws"] <= len(draws), "a draw was not seen")
                    yield draws[:event["draws"]], record, descriptions
                    draws = draws[event["draws"]:]
                else:
                    draws = []
                record = []
        elif line.startswith("resource "):
            event = json.loads(line[9:])
            if event["event"] == "draw":
                require(draws and draws[-1][0]["at"] == event["at"], "a resource beside another draw")
                draws[-1][1] = event
            elif "key" in event:
                descriptions[event["event"], event["key"]] = event
        elif match := FIRST.search(line):
            first = json.loads(match[1])
        elif match := MADE.search(line):
            made = json.loads(match[1].replace("(", "[").replace(")", "]"))
        elif match := SAMPLE.search(line):
            require(first, "no inputs beside a sample")
            target, _, count, indexed, uniforms, samples = match.groups()
            record.append(((target, int(count), indexed == "true"), first, json.loads(uniforms), json.loads(samples), made))
            first = made = None


def screen(clip):
    x, y, _, w = clip
    return 200 - 200*y/w, 120 - 120*x/w


def snap(clip, limit):
    """The game's vertex shader moves a vertex just inside the bottom of the screen onto the edge, and at no other side."""
    x, y, z, w = clip
    return [-w if -w < x < -limit*w else x, y, z, w]


def transformed(matrix, uv):
    return [matrix[i]*uv[0] + matrix[i + 1]*uv[1] + matrix[i + 3] for i in (0, 4)]


def check_scene(scene, name, resource, mesh, material, order, made):
    """Hold a draw of the replayed scene against the exported files, and return where it puts the vertices."""
    count = len(mesh.indices(resource["submesh"]))
    require(scene["count"] == count and len(scene["points"]) == min(32, len(order)), f"{name} has other triangles in the scene")
    unit = scene["unit"]
    plain = [i for i, c in enumerate(material["coordinates"]) if c["mapping"] == 0]
    require(unit is None or unit in plain, f"{name} has a picture without coordinates")
    if unit is not None:
        coordinate = material["coordinates"][unit]
        for i, vertex in enumerate(order[:32]):
            want = made[i][1][unit] if made else transformed(coordinate["matrix"], mesh.scaled(vertex, f"Uv{coordinate['source']}"))
            near(scene["uvs"][i], want, f"{name} vertex {vertex} texture coordinates in the scene")
    return scene["points"]


def check_draw(owner, resource, mesh, material, record, pixels, snapped, scene=None):
    """Hold one draw's resources against what the vertex shader got and made."""
    _, first, uniforms, samples, made = record
    submesh = resource["submesh"]
    name = f"{owner['name']} shape {owner['shape']}"
    palette = [exact(matrix) for matrix in resource["palette"]]
    offset = exact(owner["offset"])
    worst = 0

    # Vertices, in the order the index buffer first names them.
    order = list(dict.fromkeys(mesh.indices(submesh)))
    require(len(mesh.indices(submesh)) == owner["count"], f"{name} has another index count")
    # The log has the first eight inputs. Bone weights show in where a vertex ends up, below.
    for number, usage in enumerate(USAGES[:len(first)]):
        want = mesh.stored(order[0], usage)
        if want is not None:
            worst = max(worst, near(first[number], want, f"{name} {usage}"))
    require(len(samples) == min(32, len(order)), f"{name} has another vertex count")
    for vertex, (point, _) in zip(order, samples):
        worst = max(worst, near(point, mesh.stored(vertex, "Position"), f"{name} vertex {vertex}"))

    # What the shader applies to them.
    near(uniforms[OFFSET][:3], mesh.event["offset"], f"{name} offset")
    for number, usage in enumerate(USAGES):
        if usage in mesh.attributes and usage != "BoneIndex":
            # row 7 scales position, normal, tangent and color, row 8 the texture coordinates and weight
            row, column = divmod(number if number < 7 else 7, 4)
            near([uniforms[SCALES + row][column]], [mesh.attributes[usage]["scale"]], f"{name} {usage} scale", 1e-6)
    near(uniforms[AMBIENT][:3], material["colors"][1][:3], f"{name} ambient")
    near(uniforms[DIFFUSE][:3], material["colors"][2][:3], f"{name} diffuse")
    for row, coordinate in zip(COORDINATES, material["coordinates"]):
        if coordinate["mapping"] == 0:
            for i in range(2):
                near(uniforms[row + i], coordinate["matrix"][i*4:i*4 + 4], f"{name} texture matrix")
    if made:
        # what the shader gives each texture unit
        for unit, coordinate in enumerate(material["coordinates"]):
            if coordinate["mapping"] == 0:
                for vertex, (_, uvs) in zip(order, made):
                    want = transformed(coordinate["matrix"], mesh.scaled(vertex, f"Uv{coordinate['source']}"))
                    near(uvs[unit], want, f"{name} vertex {vertex} texture coordinates")
    environment = resource.get("environment")
    if environment:
        # what the probe followed in the command lists is what the shader had
        exported = [(environment["view"], range(VIEW, VIEW + 3), "view")]
        if environment["hemisphere"]:
            exported.append((environment["hemisphere"], range(HEMISPHERE, HEMISPHERE + 3), "hemisphere light"))
        if environment["projector"]:
            exported.append((environment["projector"], [*range(COORDINATES[0], COORDINATES[0] + 3), PROJECTION_OFFSET], "projector"))
        second = environment.get("second_projector")
        if second:
            # its offset is the row's other half
            exported.append((second[:3], range(COORDINATES[1], COORDINATES[1] + 3), "second projector"))
            near(uniforms[PROJECTION_OFFSET][2:], second[3][:2], f"{name} second projector")
        fog = environment.get("fog")
        if fog:
            exported.append((fog["rows"], range(PROJECTION + 2, PROJECTION + 4), "fog depth"))
            require(material["flags"] & 16, f"{name} has fog its material does not use")
            require(fog["table"], f"{name} has fog without a table")
        for rows, numbers, what in exported:
            for number, row in zip(numbers, rows, strict=True):
                near(uniforms[number], row, f"{name} {what}")
        require(bool(environment["light"]) == bool(material["flags"] & 1), f"{name} is lit, or its material is")
    # A submesh with no bones of its own follows the model, any other has a slot for each.
    bones = mesh.submeshes[submesh]["bones"]
    require(len(palette) == max(1, len(bones)), f"{name} has {len(palette)} matrices for {len(bones)} bones")
    for slot, matrix in enumerate(palette):
        for i in range(3):
            row = [*matrix[i*4:i*4 + 3], matrix[i*4 + 3] + offset[i]]
            near(uniforms[PALETTE + slot*3 + i], row, f"{name} bone {slot}")

    # From the file to the screen. The camera's place is the offset, so its view only turns.
    tested = 0
    points = [mesh.place(vertex, submesh, palette) for vertex in order[:32]]
    if scene:
        points = check_scene(scene, name, resource, mesh, material, order, made)
    for vertex, point, (_, clip) in zip(order, points, samples):
        if clip[3] <= 0 or max(abs(clip[0]), abs(clip[1])) > clip[3]:
            continue
        world = [x + o for x, o in zip(point, offset, strict=True)] + [1]
        view = [sum(a*b for a, b in zip(uniforms[VIEW + i], world)) for i in range(3)] + [1]
        flat = [sum(a*b for a, b in zip(uniforms[PROJECTION + i], view)) for i in range(4)]
        predicted = snap(flat, uniforms[EDGE][2])
        snapped.append(predicted != flat)
        error = math.dist(screen(predicted), screen(clip))
        require(error < PIXELS, f"{name} vertex {vertex} is {error} px off")
        pixels.append(error)
        tested += 1
    return worst, tested


def check(log, folder, scene=None):
    """`scene` has replay_scene's draws by frame, list and command address."""
    counts = collections.Counter()
    skinning, usages, formats = collections.Counter(), collections.Counter(), collections.Counter()
    pixels, worst, meshes, snapped = [], 0, {}, []
    seen_materials, seen_textures, inherited = set(), {}, 0
    for draws, record, descriptions in lists(log):
        if not any(owner["model"] for owner, _ in draws):
            continue  # nothing of the 3D scene, such as the HUD
        seen = [pair for pair in draws if not pair[0]["geometry_shader"]]
        require([(o["target"], o["count"], o["indexed"]) for o, _ in seen] == [key for key, *_ in record],
                "the probe and the GPU disagree on a list's draws")
        for (owner, resource), one in zip(seen, record, strict=True):
            if not owner["model"] or owner["kind"] != "mesh":
                continue
            require(resource, f"no resource for {owner['name']}")
            require(not resource["wrong"], f"{owner['name']}: {resource['wrong'][:3]}")
            require(resource["mesh"] and resource["compared"], f"no geometry for {owner['name']}")
            key = resource["mesh"]
            if key not in meshes:
                meshes[key] = Mesh(descriptions["mesh", key], (folder / f"{key}.mesh").read_bytes())
                usages.update(list(meshes[key].attributes))
                formats.update(f"{a['component']}x{a['count']}" for a in meshes[key].attributes.values())
            material = descriptions["material", resource["material"]]
            drawn = None
            if scene is not None:
                drawn = scene.pop((resource["frame"], resource["list"], resource["at"]), None)
                require(drawn, f"{owner['name']} is not in the scene")
            error, tested = check_draw(owner, resource, meshes[key], material, one, pixels, snapped, drawn)
            counts["coordinates"] += bool(one[4])
            worst = max(worst, error)
            seen_materials.add(resource["material"])
            counts["draws"] += 1
            counts["values"] += resource["compared"]["values"]
            counts["registers"] += resource["registers"]
            counts["on screen"] += tested > 0
            inherited += bool(resource["inherited"])
            skinning[meshes[key].submeshes[resource["submesh"]]["skinning"]] += tested > 0
        for (kind, key), event in descriptions.items():
            if kind == "texture":
                seen_textures[key] = event
    require(counts["draws"], "no mesh was drawn")
    require(not scene, f"{len(scene or ())} draws are only in the scene")
    return {**counts, "meshes": len(meshes), "materials": len(seen_materials), "textures": len(seen_textures) - (None in seen_textures),
            "skinning": dict(skinning), "usages": dict(usages), "formats": dict(formats), "vertices": len(pixels),
            "pixels": max(pixels, default=0), "worst": worst, "snapped": sum(snapped), "inherited": inherited}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("folder", type=Path, help="where the probe wrote its files")
    parser.add_argument("--scene", type=Path, help="what replay_scene wrote")
    args = parser.parse_args()
    scene = None
    if args.scene:
        rows = [json.loads(line) for line in args.scene.read_text().splitlines()]
        scene = {(row["frame"], row["list"], row["at"]): row for row in rows}
        require(len(scene) == len(rows), "a draw is in the scene twice")
    with args.log.open() as file:
        r = check(file, args.folder, scene)
    if args.scene:
        print(f"the scene's {len(rows)} draws are the same, texture coordinates against "
              + ("the shader's output" if r["coordinates"] == r["draws"] else "the material's matrix"))
    print(f"{r['draws']} mesh draws of {r['meshes']} meshes, {r['materials']} materials and {r['textures']} textures: "
          f"{r['values']} vertex values and {r['registers']} registers equal")
    print(f"{r['vertices']} vertices on screen in {r['on screen']} draws, at most {r['pixels']:.6f} px off, by skinning {r['skinning']}, "
          f"{r['snapped']} at the bottom edge")
    print(f"attributes {r['usages']}, formats {r['formats']}, {r['inherited']} draws use an earlier material's state")
