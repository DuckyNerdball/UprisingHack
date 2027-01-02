"""Checks that the game keeps its speed at any refresh rate.

Plays each saved state for the same guest time at each rate, and compares how fast the values advance that memory
advances steadily (kiutrace `clocks`) with 60 Hz. What times by the clock advances as fast at every rate. What counts
updates advances with the rate, and what depends on it runs fast or slow. Run it from kiu/.
"""
import argparse
import csv
import json
import os
import statistics
import subprocess
import sys
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REFERENCE = 60
# the port runs up to 240 updates a second
RATES = [30, 60, 70, 90, 120, 144, 240]
SLACK = 0.06


def script(state, rate, seconds, hold):
    """The commands of one run. Half a second first, so the state's own refresh doesn't count."""
    lines = [f"load {state}", f"refresh {rate}", "variable 1", f"run {rate // 2}"]
    if hold:
        lines.append(hold)
    return "\n".join([*lines, f"clocks {rate * seconds} clocks"]) + "\n"


def read(path):
    with open(path, newline="") as file:
        return {(row["address"], row["kind"]): float(row["advance"]) for row in csv.DictReader(file)}


def compare(reference, other, rate):
    """How each value both runs advance compares: `same` as fast, `counts` updates, or `other`."""
    kinds = {}
    for key in reference.keys() & other.keys():
        ratio = other[key] / reference[key]
        if abs(ratio - 1) <= SLACK:
            kinds[key] = ("same", ratio)
        elif abs(ratio / (rate / REFERENCE) - 1) <= SLACK:
            kinds[key] = ("counts", ratio)
        else:
            kinds[key] = ("other", ratio)
    return kinds


def speed(kinds):
    """How fast the game runs: the middle of what its fractional values advance by."""
    ratios = [ratio for (_, kind), (_, ratio) in kinds.items() if kind == "float"]
    return statistics.median(ratios) if ratios else None


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("states", type=Path, nargs="+", help="saved states, best in battle")
    parser.add_argument("--library", type=Path, required=True, help="the recompiled library")
    parser.add_argument("--rom", type=Path, default=Path("dumps/kiu.cci"))
    parser.add_argument("--kiutrace", type=Path, default=Path("../target/release/kiutrace"))
    parser.add_argument("--rates", type=int, nargs="+", default=RATES, help="even refresh rates")
    parser.add_argument("--seconds", type=int, default=2)
    parser.add_argument("--hold", default="", help="a kiutrace command to keep input, as `circle 0 1`")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--out", type=Path, default=Path("trace/rates"))
    args = parser.parse_args()

    rates = sorted({REFERENCE, *args.rates})

    def run(job):
        state, rate = job
        folder = args.out.resolve() / f"{state.stem}-{rate}"
        (folder / "lib").mkdir(parents=True, exist_ok=True)
        library = folder / "lib" / args.library.name
        if not library.is_symlink():
            library.symlink_to(args.library.resolve())
        (folder / "clocks.csv").unlink(missing_ok=True)
        (folder / "script.txt").write_text(script(state.resolve(), rate, args.seconds, args.hold))
        # the software renderer takes most of a run
        env = dict(os.environ, KIUTRACE_LIB=str(library), KIUTRACE_DATA_DIR=str(folder / "data"), KIUTRACE_SCALE="1")
        done = subprocess.run([args.kiutrace.resolve(), args.rom.resolve(), folder / "script.txt", folder], env=env, capture_output=True, text=True)
        if done.returncode or not (folder / "clocks.csv").exists():
            sys.exit(f"{folder}: {done.stdout[-500:]}{done.stderr[-500:]}")
        return read(folder / "clocks.csv")

    jobs = [(state, rate) for state in args.states for rate in rates]
    with ThreadPoolExecutor(args.jobs) as pool:
        found = dict(zip(jobs, pool.map(run, jobs)))
    report, wrong = {}, False
    for state in args.states:
        print(f"{state.stem}\n  {'Hz':>5} {'speed':>7} {'same':>6} {'counts':>6} {'other':>6}")
        counting = Counter()
        for rate in rates:
            if rate == REFERENCE:
                continue
            kinds = compare(found[state, REFERENCE], found[state, rate], rate)
            totals = Counter(kind for kind, _ in kinds.values())
            pace = speed(kinds)
            wrong |= pace is None or abs(pace - 1) > SLACK
            counting.update(key for key, (kind, _) in kinds.items() if kind == "counts")
            print(f"  {rate:5} {pace if pace is None else format(pace, '7.3f')} {totals['same']:6} {totals['counts']:6} {totals['other']:6}")
            report.setdefault(state.stem, {})[rate] = {"speed": pace, **totals}
        # at one rate alone it may be chance
        always = sorted(key for key, times in counting.items() if times >= max(2, len(rates) // 2))
        print(f"  {len(always)} count updates: " + " ".join(address for address, _ in always[:12]))
        report[state.stem]["counts"] = [address for address, _ in always]
    (args.out / "report.json").write_text(json.dumps(report, indent=1))
    sys.exit(1 if wrong else 0)


if __name__ == "__main__":
    main()
