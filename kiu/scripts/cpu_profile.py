#!/usr/bin/env python3
"""Name the samples kiutrace's `sample on` and `sample <file>` took of the game's thread.

    python3 scripts/cpu_profile.py trace/prof/out/land.samples [--most 30]

The recompiled library's functions carry the game's addresses in their names. Needs binutils' `nm` and `readelf`.
"""

from __future__ import annotations

import argparse
import bisect
import collections
import re
import subprocess
from pathlib import Path


def text_shift(file: str) -> int:
    """What to add to an offset in the file for the address its symbols use, for its code."""
    listing = subprocess.run(["readelf", "-lW", file], capture_output=True, text=True).stdout
    for line in listing.splitlines():
        words = line.split()
        if words[:1] == ["LOAD"] and "E" in "".join(words[6:-1]):
            return int(words[2], 16) - int(words[1], 16)
    return 0


def symbols(file: str) -> tuple[list[int], list[str]]:
    listing = subprocess.run(["nm", "-C", "--defined-only", "-n", file], capture_output=True, text=True).stdout
    places, names = [], []
    for line in listing.splitlines():
        match = re.match(r"([0-9a-f]+) [tTwW] (.*)", line)
        if match:
            places.append(int(match[1], 16))
            names.append(re.sub(r"::h[0-9a-f]{16}$", "", match[2]))
    return places, names


def named(samples: list[tuple[str, int, int]]) -> collections.Counter:
    by_file = collections.defaultdict(list)
    for file, offset, count in samples:
        by_file[file].append((offset, count))
    result: collections.Counter = collections.Counter()
    for file, places in by_file.items():
        starts, names, shift = [], [], 0
        if file.startswith("/") and Path(file).exists():
            starts, names = symbols(file)
            shift = text_shift(file)
        for offset, count in places:
            i = bisect.bisect_right(starts, offset + shift) - 1
            result[Path(file).name, names[i] if i >= 0 else "?"] += count
    return result


def cold(counts: collections.Counter, hot: set[int], least: int = 2) -> list[tuple[int, int]]:
    """The game's functions sampled at least so often that the hot list lacks, which compile without optimizing."""
    found = []
    for (_, name), count in counts.items():
        match = re.match(r"f_([0-9A-F]{8})$", name)
        if match and count >= least and int(match[1], 16) not in hot:
            found.append((count, int(match[1], 16)))
    return sorted(found, reverse=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("samples", type=Path, nargs="+")
    parser.add_argument("--most", type=int, default=30)
    parser.add_argument("--cold", type=Path, metavar="HOT_FUNCTIONS", help="list the functions to add to this list instead")
    args = parser.parse_args()
    samples = []
    for path in args.samples:
        for line in path.read_text().splitlines():
            file, offset, count = line.split("\t")
            samples.append((file, int(offset, 16), int(count)))
    counts = named(samples)
    if args.cold:
        hot = {int(line, 16) for line in args.cold.read_text().splitlines() if re.match(r"[0-9A-F]{8}$", line)}
        for count, address in cold(counts, hot):
            print(f"{address:08X} # {count}")
        return
    total = sum(counts.values()) or 1
    print(f"{total} samples")
    files: collections.Counter = collections.Counter()
    for (file, _), count in counts.items():
        files[file] += count
    for file, count in files.most_common(8):
        print(f"  {100 * count / total:5.1f}%  {file}")
    print()
    for (file, name), count in counts.most_common(args.most):
        print(f"  {100 * count / total:5.1f}% {count:6}  {name[:110]}  [{file[:24]}]")


if __name__ == "__main__":
    main()
