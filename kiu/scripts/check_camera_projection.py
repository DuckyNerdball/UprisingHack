"""Compare Chapter 1 world projections to actual PICA vertex outputs.

Run from kiu/ after capturing the two local logs per docs/reconstruction/progress.md.
Draw sizes and palette layouts below describe these specific checkpoints only.
"""
import argparse
import json
import math
import re
from pathlib import Path

# Draw counts identify two distinct terrain batches per fixture.
FIXTURES = {"air": ((2928, 891), 5), "land": ((3843, 843), 2)}
TARGETS = {"18080000": "left", "18000000": "right"}
DRAW = re.compile(r"target=(\w+) viewport=Some\(\(0.0, 0.0, 240.0, 400.0\)\) "
                  r"count=(\d+) indexed=true uniforms=(.+) samples=(.+)")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def transform(rows, point):
    return [sum(x*y for x, y in zip(row, point, strict=True)) for row in rows]


def rows(values):
    return [values[i:i+4] for i in range(0, len(values), 4)]


def screen(clip):
    # Pivoted LCD axes, upright 400x240 top screen.
    x, y, _, w = clip
    require(w > 0, "point behind camera")
    return 200 - 200*y/w, 120 - 120*x/w


def check(path, fixture):
    terrain, enemies = FIXTURES[fixture]
    ticks = {}
    frame = None
    errors = []
    tracks = {}
    landmarks = {}
    transfers = {}
    with path.open() as log:
        for line in log:
            if line.startswith("camera "):
                _, tick, tag, key, *_ = line.split()
                if tag == "source":
                    frame = int(tick)
                    require(frame == len(ticks), "expected one camera per tick")
                    ticks[frame] = {"left": set(), "right": set()}
                    view = rows(json.loads(line[line.index("["):]))
                    models = {}
                    eyes = {}
                    center = projection = camera = None
                elif int(tick) != frame:
                    raise ValueError("camera event outside its frame")
                elif tag == "transform":
                    center = json.loads(line[line.index("["):])[3::4]
                elif tag == "submit":
                    camera = key
                    projection = rows(json.loads(line[line.rindex("["):]))
                elif tag == "eye":
                    require(key not in eyes and line.split()[4] == camera, "unexpected eye event")
                    eyes[key] = camera
                continue
            if line.startswith("model "):
                _, tick, instance, asset, matrix = line.split(maxsplit=4)
                require(int(tick) == frame, "model outside its frame")
                models[instance, asset] = json.loads(matrix)[3::4]
                continue
            if " transfer " in line:
                src, _, dst = line.split()[-3:]
                transfers[src] = dst
            if " top format " in line and frame is not None and frame > 0:
                # Scanout follows submission. The transfer starts inside each target.
                for target, eye in TARGETS.items():
                    src = f"{int(target, 16)+0x1C000:08X}"
                    require(transfers.get(src) == line.split(eye+" 0x")[1][:8],
                            f"unexpected {eye} transfer")
                ticks[frame-1]["scanout"] = True
                transfers.clear()
            match = DRAW.search(line)
            if not match or frame is None:
                continue  # ignore draws queued before the checkpoint
            target, count, uniforms, samples = match.groups()
            count = int(count)
            if target not in TARGETS or count not in (*terrain, 540):
                continue
            eye = TARGETS[target]
            require(camera and eyes.get(eye) == camera, "eye and camera disagree")
            u = json.loads(uniforms)
            require(max(abs(u[90+i][j]-view[i][j]) for i in range(3) for j in range(3)) < 1e-5,
                    "draw and source rotation disagree")
            moving = count == 540
            if moving:
                # A nearby model origin is a cross-check, not a persistent identity.
                origin = [r[3]+c for r, c in zip(u[29:32], center)]
                candidates = [key for key, pos in models.items() if math.dist(pos, origin) < 10]
                require(len(candidates) == 1, "ambiguous moving instance")
                key = candidates[0]
                tracks.setdefault(key, {})[frame] = models[key]
            else:
                key = count
            seen = ticks[frame][eye]
            require(key not in seen, f"duplicate draw {key}")
            seen.add(key)
            tested = 0
            for index, (point, clip) in enumerate(json.loads(samples)):
                if clip[3] <= 0 or max(abs(clip[0]), abs(clip[1])) > clip[3]:
                    continue
                if moving:
                    # This vertex subset uses the first camera-relative palette matrix.
                    relative = transform(u[29:32], point)
                    point = [x+c for x, c in zip(relative, center)] + [1]
                elif index == 0:
                    require(landmarks.setdefault(count, point) == point, "terrain point moved")
                predicted = transform(projection, transform(view, point) + [1])
                error = math.dist(screen(predicted), screen(clip))
                require(error < 0.05, f"{frame} {eye} {key} vertex {index}: {error} px")
                errors.append(error)
                tested += 1
            require(tested and (moving or count in landmarks), "no in-bounds sample or landmark")
    # The fifth source begins a new submission that has not yet been consumed.
    require(len(ticks) == 5 and len(tracks) == enemies and len(landmarks) == 2,
            "expected five ticks and the fixture's full set of targets")
    for frame in range(4):
        observed = ticks[frame]
        require(observed.get("scanout") and observed["left"] == observed["right"]
                == set(terrain) | set(tracks), f"incomplete draw set at tick {frame}")
    for positions in tracks.values():
        require(math.dist(positions[0], positions[3]) > 0.1, "stationary target")
    print(f"{fixture}: {len(errors)} vertex samples, {enemies} moving models, "
          f"two landmarks, both eyes, max error {max(errors):.6f} px")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", choices=FIXTURES)
    parser.add_argument("log", type=Path)
    args = parser.parse_args()
    check(args.log, args.fixture)
