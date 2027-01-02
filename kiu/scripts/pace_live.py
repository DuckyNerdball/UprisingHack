#!/usr/bin/env python3
"""Measures the live preview's frame pacing with the probe off and on, from the same save state and inputs.

    scripts/pace_live.py STATE NAME            run and report (about a minute)
    scripts/pace_live.py --report NAME         report on an earlier run
    scripts/pace_live.py --table FILE.csv      report on one table, as KIUTRACE_PACE has `play` write

Run it from kiu/ with nothing else busy. docs/reconstruction/r5-pacing.md explains the parts.
"""
import argparse
import csv
import math
import os
import re
import subprocess
import sys
from pathlib import Path

MODES = ["off", "sites", "probe", "draw"]
PARTS = ["game", "sites", "models", "materials", "lists", "sync", "textures", "adapter"]
WAITS = ["draw", "fence", "upload", "acquire", "present"]
WORK = re.compile(r"the game did (.*?);")


def at(values, share):
    """The nearest-rank percentile, as kiutrace gives it."""
    values = sorted(values)
    return values[max(math.ceil(len(values) * share), 1) - 1] if values else math.nan


def spread(values):
    return f"{at(values, 0.5):.2f} / {at(values, 0.95):.2f}"


def read(path, warmup):
    with open(path, newline="") as file:
        rows = [{key: float(value or 0) for key, value in row.items()} for row in csv.DictReader(file)]
    for row in rows:
        # older tables have it in the models
        row.setdefault("materials", 0.0)
    return rows[warmup:]


def refresh(row):
    return sum(row[part] for part in PARTS)


def pictured(rows):
    """The refreshes in which the game finished a picture."""
    return {int(row["refresh"]) for row in rows if row["made"] + row["refused"] > 0}


def summarize(rows, busy):
    """`busy` are the refreshes to give the parts of, since the others have next to no work."""
    chosen = [row for row in rows if int(row["refresh"]) in busy]
    return {
        "refreshes": len(rows),
        "late": sum(row["behind"] > 0 for row in rows),
        "behind": max((row["behind"] for row in rows), default=0.0),
        "all": [refresh(row) for row in rows],
        "busy": [refresh(row) for row in chosen],
        "parts": {part: [row[part] for row in chosen] for part in PARTS},
        "waits": {wait: [row[wait] for row in chosen if row["draw"] > 0] for wait in WAITS},
    }


def report(tables):
    """`tables` has the summary of each mode. Times are p50 / p95 in ms."""
    names = list(tables)
    lines = ["| | " + " | ".join(names) + " |", "| --- |" + " ---: |" * len(names)]

    def line(name, values):
        lines.append(f"| {name} | " + " | ".join(values) + " |")

    line("late refreshes", [f"{t['late']} of {t['refreshes']}" for t in tables.values()])
    line("furthest behind, ms", [f"{t['behind']:.1f}" for t in tables.values()])
    line("any refresh", [spread(t["all"]) for t in tables.values()])
    line("one with a picture", [spread(t["busy"]) for t in tables.values()])
    for part in PARTS:
        line(f"- {part}", [spread(t["parts"][part]) if any(t["parts"][part]) else "" for t in tables.values()])
    for wait in WAITS:
        name = "drawing, after it" if wait == "draw" else f"- {wait}"
        line(name, [spread(t["waits"][wait]) if any(t["waits"][wait]) else "" for t in tables.values()])
    return "\n".join(lines)


def same_work(works):
    return len(set(works)) == 1


def run(options, folder):
    state = Path(options.state).resolve()
    library = Path(os.environ.get("KIUTRACE_LIB", Path.home() / ".local/share/3dsrecomp/0004000000030100.so"))
    if not library.is_file():
        sys.exit(f"no recompiled code at {library}, and interpreted code says nothing about pacing")
    (folder / "data").mkdir(parents=True, exist_ok=True)
    # a script cannot name a path with spaces
    link = folder / "pace.state"
    link.unlink(missing_ok=True)
    link.symlink_to(state)
    environment = os.environ | {
        "KIUTRACE_LIB": str(library),
        "KIUTRACE_SCALE": os.environ.get("KIUTRACE_SCALE", "1"),
        "KIUTRACE_DATA_DIR": str((folder / "data").resolve()),
        "ZAKURO_SHADE_AHEAD": "0",
    }
    works = []
    for turn in range(options.repeats):
        # there and back, so that no mode is always the first
        for mode in options.modes if turn % 2 == 0 else options.modes[::-1]:
            script = folder / f"{mode}{turn}.script"
            script.write_text(f"load {link}\npace {options.refreshes} {mode} {mode}{turn}.csv seq={options.sequence}\n")
            (folder / f"{mode}{turn}.csv").unlink(missing_ok=True)
            command = [options.kiutrace, options.rom, script, folder]
            done = subprocess.run(command, env=environment, capture_output=True, text=True)
            (folder / f"{mode}{turn}.log").write_text(done.stdout + done.stderr)
            work = WORK.search(done.stdout)
            if done.returncode or not work or not (folder / f"{mode}{turn}.csv").is_file():
                sys.exit(f"{mode} failed, see {folder / f'{mode}{turn}.log'}")
            print(f"{mode}: {work[1]}", flush=True)
            works.append(work[1])
    (folder / "work.txt").write_text("\n".join(works) + "\n")


def report_folder(folder, warmup):
    works = (folder / "work.txt").read_text().splitlines()
    print("\nEvery run did the same work." if same_work(works) else "\nNOT COMPARABLE: the runs did different work.")
    runs = {mode: [read(path, warmup) for path in sorted(folder.glob(f"{mode}[0-9]*.csv"))] for mode in MODES}
    runs = {mode: tables for mode, tables in runs.items() if tables}
    # the game does the same in all of them, but only the probe tells which refreshes had a picture
    busy = pictured((runs.get("draw") or runs["probe"])[0])
    print(report({mode: summarize([row for rows in tables for row in rows], busy) for mode, tables in runs.items()}))
    for mode, tables in runs.items():
        print(f"{mode}, late in each run: {', '.join(str(summarize(rows, busy)['late']) for rows in tables)}")
    return same_work(works)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("state", nargs="?")
    parser.add_argument("name", nargs="?")
    parser.add_argument("--report", metavar="NAME")
    parser.add_argument("--table", metavar="FILE")
    parser.add_argument("--refreshes", type=int, default=330, help="the default is one round of the inputs")
    parser.add_argument("--repeats", type=int, default=2)
    parser.add_argument("--modes", nargs="+", choices=MODES, default=MODES, help="probe or draw must be one of them")
    parser.add_argument("--warmup", type=int, default=60, help="refreshes to leave out")
    parser.add_argument("--sequence", default="scripts/timing_sequence_default.seq")
    parser.add_argument("--rom", default=os.environ.get("KIU_ROM", "dumps/kiu.cci"))
    parser.add_argument("--kiutrace", default="../target/release/kiutrace")
    options = parser.parse_args()
    if options.table:
        rows = read(options.table, options.warmup)
        print(report({"play": summarize(rows, pictured(rows))}))
        return
    if not {"probe", "draw"} & set(options.modes):
        parser.error("without probe or draw nothing tells which refreshes had a picture")
    name = options.report or options.name
    if not name or not (options.report or options.state):
        parser.error("give a state and a name, or --report")
    folder = Path("trace/pace") / name
    if not options.report:
        run(options, folder)
    if not report_folder(folder, options.warmup):
        sys.exit(1)


if __name__ == "__main__":
    main()
