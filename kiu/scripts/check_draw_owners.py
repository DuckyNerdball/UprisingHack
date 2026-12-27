"""Check the owners probe against the GPU's own record of the same draws.

Run from kiu/ after capturing a log per docs/reconstruction/r3-ownership.md.
The probe reads the game's memory. The vertex_sample lines come from the vertex
shader's inputs. A wrong owner puts another model's matrix beside the uniforms.
"""
import argparse
import collections
import json
import math
import re
from pathlib import Path

SAMPLE = re.compile(r"target=(\w+) viewport=.+? count=(\d+) indexed=(\w+) uniforms=(.+) samples=")
# The shader gets 24-bit floats, with 16 bits of fraction.
TOLERANCE = 2**-15


def require(condition, message):
    if not condition:
        raise ValueError(message)


def lists(log):
    """Yield each executed GPU list as the probe's draws and the GPU's samples."""
    draws, samples = [], []
    for line in log:
        if line.startswith("owner "):
            event = json.loads(line[6:])
            if event["event"] == "draw":
                draws.append(event)
            elif event["event"] == "executed":
                if event["expected"] is not None:
                    require(event["draws"] == event["expected"], f"the GPU drew {event['draws']} of {event['expected']}")
                    require(event["draws"] == len(draws), "draws lost from the log")
                    yield draws, samples
                draws, samples = [], []
        elif match := SAMPLE.search(line):
            target, count, indexed, uniforms = match.groups()
            samples.append(((target, int(count), indexed == "true"), uniforms))


def part(draw, first_pass=0):
    """What the draw is of, in every frame and both Eyes. Never its place in the list.

    The pass counts from the frame's first. A scene can draw one queue twice, for depth and then color.
    """
    return draw["model"], draw["generation"], draw["mesh"], draw["submesh"], draw["pass"] - first_pass


def compare(draw, uniforms):
    """The largest difference between the owner's matrix and the shader's, over the size of the value."""
    rows = json.loads(uniforms)[29:32]
    worst = 0
    for i in range(3):
        for j in range(4):
            expected = draw["world"][i*4 + j]
            size = abs(expected)
            if j == 3:
                size = max(size, abs(draw["offset"][i]))
                expected += draw["offset"][i]
            require(math.isfinite(rows[i][j]) and math.isfinite(expected), "nonfinite matrix")
            worst = max(worst, abs(rows[i][j] - expected) / max(1, size))
    return worst


def check(log, moving_models=2, ticks=4):
    frames = collections.defaultdict(lambda: {"left": {}, "right": {}})
    worst = checked = total = owned = 0
    unowned = collections.Counter()
    first = {}
    for draws, samples in lists(log):
        scene = [draw for draw in draws if draw["model"]]
        if not scene:
            continue  # nothing of the 3D scene, such as the HUD
        total += len(draws)
        owned += len(scene)
        unowned.update((draw["texture"], draw["count"]) for draw in draws if not draw["model"])
        # The sampler sees the vertex shader's draws only when no geometry shader follows.
        seen = [draw for draw in draws if not draw["geometry_shader"]]
        require([(d["target"], d["count"], d["indexed"]) for d in seen] == [key for key, _ in samples],
                "the probe and the GPU disagree on a list's draws")
        for draw, (_, uniforms) in zip(seen, samples, strict=True):
            if not draw["model"] or draw["kind"] != "mesh":
                continue
            require(draw["world"] and draw["source"] != "00000000", f"no matrix or commands for {part(draw)}")
            error = compare(draw, uniforms)
            require(error < TOLERANCE, f"{draw['name']} {part(draw)} is not what the GPU drew: {error}")
            worst = max(worst, error)
            checked += 1
            key = part(draw, first.setdefault(draw["recorded"], draw["pass"]))
            eye = frames[draw["recorded"]][draw["eye"]]
            require(key not in eye, f"{key} drawn twice for one Eye")
            eye[key] = draw

    recorded = sorted(frames)
    require(len(recorded) >= ticks, f"{len(recorded)} ticks, not {ticks}")
    require(recorded == list(range(recorded[0], recorded[0] + len(recorded))), "ticks missing")
    for frame, eyes in frames.items():
        require(eyes["left"].keys() == eyes["right"].keys(), f"the Eyes differ at {frame}")

    # Follow every part that is there throughout.
    whole = set.intersection(*(set(frames[frame]["left"]) for frame in recorded))
    tracks = {key: [frames[frame]["left"][key] for frame in recorded] for key in whole}
    place = {key: [draw["world"][3::4] for draw in track] for key, track in tracks.items()}
    still = [key for key in whole if all(draw["world"] == tracks[key][0]["world"] for draw in tracks[key])]
    moving = [key for key in whole if math.dist(place[key][0], place[key][-1]) > 0.1]
    shared = collections.defaultdict(set)
    for key in moving:
        shared[tracks[key][0]["asset"], tracks[key][0]["source"]].add(key[0])
    require(still, "no mesh stays still")
    require(len({key[0] for key in moving}) >= moving_models, "too few moving models")
    orders = {tuple(sorted(whole, key=lambda key: tracks[key][i]["order"] + 1000*tracks[key][i]["pass"])) for i in range(len(recorded))}
    return {
        "ticks": len(recorded), "draws": total, "owned": owned, "matrices": checked, "error": worst,
        "still": [tracks[key][0]["name"] for key in still], "moving": len({key[0] for key in moving}),
        "shared": {tracks[key][0]["name"]: len(shared[tracks[key][0]["asset"], tracks[key][0]["source"]])
                   for key in moving if len(shared[tracks[key][0]["asset"], tracks[key][0]["source"]]) > 1},
        "orders": len(orders), "unowned": dict(unowned),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--moving", type=int, default=2, help="how many models must move, 2 by default")
    args = parser.parse_args()
    with args.log.open() as file:
        result = check(file, args.moving)
    print(f"{result['owned']} of {result['draws']} scene draws owned over {result['ticks']} ticks and both Eyes, "
          f"{result['matrices']} matrices, largest error {result['error']:.2e}")
    print(f"{len(result['still'])} meshes still, {result['moving']} models moving, "
          f"moving copies of one mesh: {result['shared']}, draw orders: {result['orders']}")
    print(f"no owner (texture, count): {result['unowned']}")
