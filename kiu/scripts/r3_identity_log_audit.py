"""Offline audit of R2 reconstruction logs for R3B identity and lifetime assumptions.

Reads existing kiutrace GPU logs (e.g. gpu3.log, gpu6.log) read-only and reports
what can and cannot be inferred about asset sharing, instance multiplicity, draw
ownership, stereo Eye pairing, and lifetime continuity.
"""
import argparse
import json
import math
import re
from collections import Counter, defaultdict
from pathlib import Path

TARGETS = {"18080000": "left", "18000000": "right"}
DRAW_RE = re.compile(
    r"target=(\w+) viewport=Some\(\(([^)]+)\)\) count=(\d+) indexed=(\w+)"
)


def audit_log(path: Path) -> dict:
    cur_tick = None
    models_by_tick = defaultdict(list)
    pos_by_tick = defaultdict(dict)
    draws_by_tick = defaultdict(lambda: {"left": [], "right": []})

    with path.open() as log:
        for line in log:
            if line.startswith("camera "):
                parts = line.split()
                if len(parts) >= 3 and parts[2] == "source":
                    cur_tick = int(parts[1])
            elif line.startswith("model "):
                _, tick_s, inst, asset, matrix = line.split(maxsplit=4)
                tick = int(tick_s)
                pos = json.loads(matrix)[3::4]
                models_by_tick[tick].append((inst, asset))
                pos_by_tick[tick][inst] = (asset, pos)
            elif "vertex_sample" in line and cur_tick is not None:
                match = DRAW_RE.search(line)
                if not match:
                    continue
                target, viewport, count, indexed = match.groups()
                if viewport != "0.0, 0.0, 240.0, 400.0" or target not in TARGETS:
                    continue
                eye = TARGETS[target]
                draws_by_tick[cur_tick][eye].append((int(count), indexed == "true"))

    ticks = sorted(models_by_tick)
    draw_ticks = [t for t in ticks if draws_by_tick[t]["left"] or draws_by_tick[t]["right"]]

    # Asset sharing on first tick.
    first_tick = ticks[0]
    by_asset = defaultdict(list)
    for inst, asset in models_by_tick[first_tick]:
        by_asset[asset].append(inst)
    shared_assets = {a: insts for a, insts in by_asset.items() if len(insts) > 1}

    # Persistence and order across ticks.
    inst_sets = [set(i for i, _ in models_by_tick[t]) for t in ticks]
    union_insts = set().union(*inst_sets)
    always_present = set.intersection(*inst_sets)
    order_constant = all(
        [i for i, _ in models_by_tick[t]] == [i for i, _ in models_by_tick[first_tick]]
        for t in ticks
    )

    # Asset stability per raw instance address.
    assets_per_inst = defaultdict(set)
    for t in ticks:
        for inst, asset in models_by_tick[t]:
            assets_per_inst[inst].add(asset)
    multi_asset_insts = {i: sorted(s) for i, s in assets_per_inst.items() if len(s) > 1}

    # Origin motion between first and last tick.
    moving = 0
    static = 0
    last_tick = ticks[-1]
    for inst in always_present:
        dist = math.dist(pos_by_tick[first_tick][inst][1], pos_by_tick[last_tick][inst][1])
        if dist > 1e-4:
            moving += 1
        else:
            static += 1

    # Draw multiplicity and Eye parity on draw ticks.
    eye_sequences_match = all(
        draws_by_tick[t]["left"] == draws_by_tick[t]["right"] for t in draw_ticks
    )
    draw_order_constant = all(
        draws_by_tick[t]["left"] == draws_by_tick[draw_ticks[0]]["left"] for t in draw_ticks
    )
    first_left_counts = Counter(draws_by_tick[draw_ticks[0]]["left"])
    duplicated_signatures = {
        f"{cnt}:{'idx' if idx else 'raw'}": n
        for (cnt, idx), n in first_left_counts.items()
        if n > 1
    }

    return {
        "file": str(path),
        "ticks": len(ticks),
        "draw_ticks": len(draw_ticks),
        "models_per_tick": len(models_by_tick[first_tick]),
        "unique_instances_total": len(union_insts),
        "always_present_instances": len(always_present),
        "unique_assets_tick0": len(by_asset),
        "shared_assets": {a: len(insts) for a, insts in shared_assets.items()},
        "moving_instances": moving,
        "static_instances": static,
        "model_order_constant": order_constant,
        "multi_asset_instances": multi_asset_insts,
        "draws_per_eye_tick0": len(draws_by_tick[draw_ticks[0]]["left"]),
        "unique_draw_signatures_tick0": len(first_left_counts),
        "duplicated_draw_signatures_tick0": duplicated_signatures,
        "eye_draw_sequences_identical": eye_sequences_match,
        "draw_order_constant_across_ticks": draw_order_constant,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="+", type=Path, help="Paths to gpu*.log files")
    parser.add_argument("--json", action="store_true", help="Emit JSON summary")
    args = parser.parse_args()

    results = [audit_log(p) for p in args.logs]
    if args.json:
        print(json.dumps(results, indent=2, sort_keys=True))
        return

    for r in results:
        print(f"=== {Path(r['file']).name} ===")
        print(
            f"  ticks={r['ticks']} (with draws={r['draw_ticks']}), "
            f"models/tick={r['models_per_tick']}, "
            f"always_present={r['always_present_instances']}/{r['unique_instances_total']}"
        )
        print(
            f"  unique_assets={r['unique_assets_tick0']}, "
            f"shared_assets={r['shared_assets']}, "
            f"moving={r['moving_instances']}, static={r['static_instances']}"
        )
        print(
            f"  draws/eye={r['draws_per_eye_tick0']}, "
            f"unique_(count,indexed)={r['unique_draw_signatures_tick0']}, "
            f"duplicated_signatures={len(r['duplicated_draw_signatures_tick0'])}"
        )
        print(
            f"  eye_sequences_identical={r['eye_draw_sequences_identical']}, "
            f"model_order_constant={r['model_order_constant']}, "
            f"draw_order_constant={r['draw_order_constant_across_ticks']}, "
            f"multi_asset_instances={len(r['multi_asset_instances'])}"
        )


if __name__ == "__main__":
    main()
