#!/usr/bin/env python3
"""Repeatable stress runs of the game: long frames, memory growth and stops.

Each scenario is a kiutrace script made from a seed, so a run can be repeated exactly. Runs keep the
players' files out of it: they use a copy of the data folder and a link to the recompiled library.

Usage (from `kiu/`):
    python3 scripts/stress.py list
    python3 scripts/stress.py run --states ~/states --library ~/lib/0004000000030100.so combat warps
    python3 scripts/stress.py report trace/stress/<run>
    python3 scripts/stress.py compare trace/stress/<before> trace/stress/<after>

docs/stress-testing.md explains the scenarios and the report.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import csv
import json
import math
import os
import random
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
KIU_DIR = REPO_ROOT / "kiu"
PARTS = ("game", "sites", "models", "materials", "lists", "sync", "textures", "adapter")
OVER_MS = (16.67, 33.33, 50.0, 100.0)
CHAPTERS = 25
RUNNING: set[int] = set()
MOST_PARTS = 3


def sequence(seed: int, seconds: float) -> str:
    """Input as a player's in a battle: aiming in sweeps, moving, firing in bursts, dodges and powers."""
    chance = random.Random(seed)
    lines, at = [], 0.0
    while at < seconds:
        length = chance.uniform(0.25, 0.9)
        lines.append(f"{at:.2f} {length:.2f} aim {chance.randint(-500, 500)} {chance.randint(-180, 180)}")
        lines.append(f"{at:.2f} {length:.2f} circle {chance.uniform(-1, 1):.2f} {chance.uniform(-0.6, 1):.2f}")
        if chance.random() < 0.8:
            lines.append(f"{at:.2f} {length * chance.uniform(0.3, 1):.2f} hold L")
        if chance.random() < 0.2:
            lines.append(f"{at:.2f} 0.05 dodge")
        if chance.random() < 0.06:
            lines.append(f"{at:.2f} 0.05 power")
        at += length
    return "\n".join(lines) + "\n"


def presses(seed: int, seconds: float) -> str:
    """Input that goes through menus: one button at a time, sometimes a touch."""
    chance = random.Random(seed)
    lines, at = [], 0.3
    while at < seconds:
        if chance.random() < 0.15:
            lines.append(f"{at:.2f} 0.10 touch {chance.randrange(320)} {chance.randrange(240)}")
        else:
            # more goes on than back
            lines.append(f"{at:.2f} 0.10 hold {chance.choice(['A', 'A', 'A', 'B', 'UP', 'DOWN', 'LEFT', 'RIGHT', 'L', 'R'])}")
        at += chance.uniform(0.35, 0.8)
    return "\n".join(lines) + "\n"


@dataclass
class Case:
    """One process: a kiutrace script and the input files it names."""

    name: str
    lines: list[str]
    sequences: dict[str, str] = field(default_factory=dict)
    timeout: float = 600.0


@dataclass
class Setup:
    states: Path
    seconds: float
    rate: float
    seed: int
    probing: str
    look: tuple[str, ...] = ()

    def begin(self, state: Path | str, rate: float | None = None) -> list[str]:
        return [f"load {state}", f"refresh {rate or self.rate:g}", "variable 1", "fullhealth 1", "invincible 1", *self.look]

    def frames(self, seconds: float, rate: float | None = None) -> int:
        return max(1, round(seconds * (rate or self.rate)))

    def saved(self) -> list[Path]:
        found = sorted(self.states.glob("*.state"))
        if not found:
            raise SystemExit(f"no .state files in {self.states}")
        return found


def combat(setup: Setup) -> list[Case]:
    """each saved state played on with firing, aiming, dodges and powers"""
    cases = []
    for i, state in enumerate(setup.saved()):
        lines = setup.begin(state) + [f"pace {setup.frames(setup.seconds)} {setup.probing} combat-{state.stem}.csv seq={{dir}}/play.seq check"]
        cases.append(Case(f"combat-{state.stem}", lines, {"play.seq": sequence(setup.seed + i, 60)}))
    return cases


def menus(setup: Setup) -> list[Case]:
    """goes through menus from each saved state, which should be in one, with random buttons and touches"""
    cases = []
    for i, state in enumerate(setup.saved()):
        lines = setup.begin(state) + [f"pace {setup.frames(setup.seconds)} {setup.probing} menus-{state.stem}.csv seq={{dir}}/menu.seq check"]
        cases.append(Case(f"menus-{state.stem}", lines, {"menu.seq": presses(setup.seed + i, 60)}))
    return cases


def warps(setup: Setup) -> list[Case]:
    """every part of every chapter entered by a debug warp, with its loading"""
    cases = []
    for chapter in range(CHAPTERS):
        lines = setup.begin(setup.saved()[0]) + ["run 40"]
        for part in range(MOST_PARTS):
            lines += [f"debugwarp {chapter} {part}", f"pace {setup.frames(setup.seconds)} {setup.probing} warp-{chapter + 1:02}-{part}.csv seq={{dir}}/play.seq check"]
        cases.append(Case(f"warp-{chapter + 1:02}", lines, {"play.seq": sequence(setup.seed + chapter, 60)}))
    return cases


def rapid(setup: Setup) -> list[Case]:
    """warps close together through chapters in a shuffled order, for what a load leaves behind"""
    chance = random.Random(setup.seed)
    lines = setup.begin(setup.saved()[0]) + ["run 40"]
    each = 10.0
    for i in range(max(1, round(setup.seconds / each))):
        lines += [f"debugwarp {chance.randrange(CHAPTERS)} 0", f"pace {setup.frames(each)} {setup.probing} rapid-{i:03}.csv seq={{dir}}/play.seq check"]
    return [Case("rapid", lines, {"play.seq": sequence(setup.seed, 60)}, timeout=max(600.0, setup.seconds * 4))]


def reloads(setup: Setup) -> list[Case]:
    """saved states loaded over and over, one after another in one process"""
    states = setup.saved()
    lines = []
    each = 2.0
    for i in range(max(len(states), round(setup.seconds / each))):
        lines += setup.begin(states[i % len(states)]) + [f"pace {setup.frames(each)} {setup.probing} reload-{i:03}.csv seq={{dir}}/play.seq check"]
    return [Case("reloads", lines, {"play.seq": sequence(setup.seed, 60)}, timeout=max(600.0, setup.seconds * 4))]


def pauses(setup: Setup) -> list[Case]:
    """the pause menu opened and closed over and over in a battle"""
    lines = setup.begin(setup.saved()[0])
    pause = "\n".join(f"{at:.2f} 0.10 hold START" for at in (1.0, 2.5)) + "\n"
    lines.append(f"pace {setup.frames(setup.seconds)} {setup.probing} pauses.csv seq={{dir}}/pause.seq check")
    return [Case("pauses", lines, {"pause.seq": pause})]


def rates(setup: Setup) -> list[Case]:
    """a state at fixed refresh rates, and with the rate changing twice a second"""
    chance = random.Random(setup.seed)
    state = setup.saved()[0]
    cases = []
    for rate in (30, 60, 70, 90, 120, 144, 240):
        lines = setup.begin(state, rate) + [f"pace {setup.frames(setup.seconds, rate)} {setup.probing} rate-{rate}.csv seq={{dir}}/play.seq check"]
        cases.append(Case(f"rate-{rate}", lines, {"play.seq": sequence(setup.seed, 60)}))
    lines = setup.begin(state)
    for i in range(max(1, round(setup.seconds * 2))):
        rate = chance.choice((30, 45, 60, 72, 90, 120, 144, 165, 240))
        lines += [f"refresh {rate}", f"pace {setup.frames(0.5, rate)} {setup.probing} changing-{i:03}.csv seq={{dir}}/play.seq check"]
    cases.append(Case("rate-changing", lines, {"play.seq": sequence(setup.seed, 60)}))
    return cases


SCENARIOS = {case.__name__: case for case in (combat, warps, rapid, reloads, pauses, menus, rates)}


def percentile(ordered: list[float], part: float) -> float:
    """Nearest rank, of values already in order."""
    return ordered[max(0, math.ceil(len(ordered) * part / 100) - 1)] if ordered else 0.0


def distribution(times: list[float]) -> dict:
    ordered = sorted(times)
    result = {"frames": len(ordered), "p50": percentile(ordered, 50), "p95": percentile(ordered, 95), "p99": percentile(ordered, 99), "max": ordered[-1] if ordered else 0.0}
    result["over"] = {f"{limit:g}": sum(time > limit for time in ordered) for limit in OVER_MS}
    return result


def read_table(path: Path) -> dict:
    """A table `pace` wrote, as frame times in and out of battle and the worst frame."""
    battle, rest, waits, worst, interpreted = [], [], [], (0.0, 0, ""), 0
    with path.open(newline="") as file:
        for row in csv.DictReader(file):
            waited = float(row.get("gpu_wait") or 0)
            # the GPU may be shared with other programs, so its waits are counted apart
            row["game"] = float(row["game"]) - waited
            time_ms = sum(float(row[part]) for part in PARTS) + float(row["draw"] or 0)
            waits.append(waited)
            (battle if row["battle"] == "1" else rest).append(time_ms)
            interpreted += int(row["interpreted"])
            if time_ms > worst[0]:
                part = max(PARTS + ("draw",), key=lambda name: float(row[name] or 0))
                worst = (time_ms, int(row["refresh"]), part)
    return {"battle": battle, "rest": rest, "gpu_wait": waits, "worst": {"ms": worst[0], "refresh": worst[1], "part": worst[2]}, "interpreted": interpreted}


def memory_kb(pid: int) -> int:
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1])
    except OSError:
        pass
    return 0


def gpu_use() -> dict[tuple[str, str], int]:
    """Nanoseconds of GPU time each program of this user has had, by process and client."""
    used = {}
    for path in Path("/proc").glob("[0-9]*/fdinfo/*"):
        try:
            text = path.read_text()
        except OSError:
            continue
        if "drm-engine-gfx" in text:
            words = dict(line.split(":", 1) for line in text.splitlines() if ":" in line)
            used[path.parts[2], words.get("drm-client-id", "").strip()] = sum(int(words.get(engine, "0").split()[0]) for engine in ("drm-engine-gfx", "drm-engine-compute"))
    return used


def run_case(case: Case, args: argparse.Namespace, out: Path) -> dict:
    folder = out / case.name
    folder.mkdir(parents=True)
    # the hints file is written beside the library, so the players' own stays as it is
    library = folder / "lib"
    library.mkdir()
    source = args.library.resolve()
    (library / source.name).symlink_to(source)
    data = folder / "data"
    if args.data:
        shutil.copytree(args.data, data)
    else:
        data.mkdir()
    for name, text in case.sequences.items():
        (folder / name).write_text(text)
    script = folder / "script.txt"
    lines = [f"sample {'slow' if args.sample == 'slow' else 'on'}", *case.lines, f"sample {args.sample}.samples"] if args.sample else case.lines
    script.write_text("\n".join(lines).replace("{dir}", str(folder)) + "\n")
    cache = args.cache.expanduser().resolve() if args.cache else folder / "cache"
    cache.mkdir(parents=True, exist_ok=True)
    env = os.environ | {
        # the pipelines the emulator keeps; empty, a run is a player's first
        "XDG_CACHE_HOME": str(cache),
        "KIUTRACE_LIB": str(library / source.name),
        "KIUTRACE_DATA_DIR": str(data),
        "KIUTRACE_SCALE": str(args.scale),
        "KIUTRACE_DIRECT": "1",
        "KIU_SLOW_FRAMES": str(args.slow),
        "KIU_SLOW_FRAMES_FILE": str(folder / "slow-frames.jsonl"),
    }
    began = time.monotonic()
    used = gpu_use()
    samples: list[tuple[float, int]] = []
    stopped = None
    with (folder / "run.log").open("w") as log:
        process = subprocess.Popen([str(args.kiutrace), str(args.rom), str(script), str(folder / "out")], stdout=log, stderr=subprocess.STDOUT, env=env)
        RUNNING.add(process.pid)
        while process.poll() is None:
            samples.append((time.monotonic() - began, memory_kb(process.pid)))
            if time.monotonic() - began > case.timeout:
                process.kill()
                process.wait()
                stopped = "timed out"
                break
            time.sleep(0.5)
    if stopped is None and process.returncode != 0:
        stopped = f"exit code {process.returncode}"
    # this run's own processes are gone by now or are other cases', which --jobs already warns of
    ours = {str(pid) for pid in RUNNING}
    others = sum(ns - used.get(key, ns) for key, ns in gpu_use().items() if key[0] not in ours)
    log_text = (folder / "run.log").read_text(errors="replace")
    if stopped is None and "stopped:" in log_text:
        stopped = next(line for line in log_text.splitlines() if "stopped:" in line)
    shutil.rmtree(data)
    shutil.rmtree(folder / "cache", ignore_errors=True)
    (folder / "memory.csv").write_text("seconds,kb\n" + "".join(f"{at:.1f},{kb}\n" for at, kb in samples))
    result = {"name": case.name, "seconds": round(time.monotonic() - began, 1), "stopped": stopped, "others_gpu": round(others / 1e7 / (time.monotonic() - began), 1), "errors": log_text.count("ERROR"), "memory_kb": samples}
    (folder / "result.json").write_text(json.dumps(result))
    return result


def summarize(out: Path) -> dict:
    cases = []
    all_battle, all_rest, all_waits = [], [], []
    for path in sorted(out.glob("*/result.json")):
        result = json.loads(path.read_text())
        segments = {}
        for table in sorted((path.parent / "out").glob("*.csv")):
            read = read_table(table)
            all_battle += read["battle"]
            all_rest += read["rest"]
            all_waits += read["gpu_wait"]
            segments[table.stem] = {"battle": distribution(read["battle"]), "rest": distribution(read["rest"]), "worst": read["worst"], "interpreted": read["interpreted"]}
        memory = [kb for _, kb in result.pop("memory_kb") if kb]
        # after the first quarter, which has the boot and the first loads
        settled = memory[len(memory) // 4 :]
        slow = path.parent / "slow-frames.jsonl"
        lines = slow.read_text().splitlines() if slow.exists() else []
        cases.append(result | {
            "memory_mb": {"mean": round(sum(memory) / max(1, len(memory)) / 1024), "peak": round(max(memory, default=0) / 1024), "after_quarter": round((settled or [0])[0] / 1024), "end": round((settled or [0])[-1] / 1024)},
            "slow_frames": sum('"event":"slow"' in line for line in lines),
            "stuck": sum('"event":"stuck"' in line for line in lines),
            "segments": segments,
        })
    return {"battle": distribution(all_battle), "rest": distribution(all_rest), "gpu_wait": distribution(all_waits), "cases": cases}


def show(summary: dict) -> None:
    def line(name: str, d: dict) -> str:
        over = " ".join(f"{d['over'][key]:>5}" for key in d["over"])
        return f"{name:<18} {d['frames']:>7} {d['p50']:>7.2f} {d['p95']:>7.2f} {d['p99']:>7.2f} {d['max']:>8.2f}  {over}"

    print(f"{'':<18} {'frames':>7} {'p50':>7} {'p95':>7} {'p99':>7} {'max':>8}  over " + " ".join(f"{limit:g}" for limit in OVER_MS) + " ms")
    print(line("battle", summary["battle"]))
    print(line("loading, menus", summary["rest"]))
    print(line("GPU wait, apart", summary["gpu_wait"]))
    worst = sorted(((segment["worst"], name) for case in summary["cases"] for name, segment in case["segments"].items()), key=lambda item: -item[0]["ms"])
    busiest = max((case.get("others_gpu", 0) for case in summary["cases"]), default=0)
    if busiest > 5:
        print(f"other programs used up to {busiest:.0f}% of the GPU during a case: don't compare its GPU waits")
    print("\nworst frames, without GPU waits")
    for frame, name in worst[:15]:
        print(f"  {name:<18} {frame['ms']:>8.2f} ms, refresh {frame['refresh']}, most in {frame['part']}")
    print("\nmemory in MB, and what went wrong")
    for case in summary["cases"]:
        memory = case["memory_mb"]
        print(f"  {case['name']:<18} mean {memory['mean']}, peak {memory['peak']}, {memory['after_quarter']} -> {memory['end']}; {case['slow_frames']} slow, {case['stuck']} stuck, {case['errors']} errors, {case['stopped'] or 'finished'} in {case['seconds']} s")


def compare(before: dict, after: dict) -> None:
    for name in ("battle", "rest"):
        a, b = before[name], after[name]
        print(f"{name}: " + ", ".join(f"{key} {a[key]:.2f} -> {b[key]:.2f} ms" for key in ("p50", "p95", "p99", "max")))
        print("  over " + ", ".join(f"{limit} ms: {a['over'][limit]} -> {b['over'][limit]}" for limit in a["over"]))
    earlier = {name: segment for case in before["cases"] for name, segment in case["segments"].items()}
    changes = []
    for case in after["cases"]:
        for name, segment in case["segments"].items():
            if name in earlier:
                changes.append((segment["worst"]["ms"] - earlier[name]["worst"]["ms"], name, earlier[name]["worst"]["ms"], segment["worst"]["ms"]))
    changes.sort()
    for _, name, a, b in changes[:8] + changes[-4:] if len(changes) > 12 else changes:
        print(f"  {name:<18} worst {a:.2f} -> {b:.2f} ms")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("list")
    run = commands.add_parser("run")
    run.add_argument("scenarios", nargs="+", choices=sorted(SCENARIOS))
    run.add_argument("--states", type=Path, required=True, help="a folder of .state files, the first in a battle")
    run.add_argument("--library", type=Path, required=True, help="the recompiled library")
    run.add_argument("--data", type=Path, help="a data folder to run on a copy of")
    run.add_argument("--rom", type=Path, default=KIU_DIR / "dumps" / "kiu.cci")
    run.add_argument("--kiutrace", type=Path, default=REPO_ROOT / "target" / "release" / "kiutrace")
    run.add_argument("--out", type=Path, default=KIU_DIR / "trace" / "stress" / time.strftime("%Y%m%d-%H%M%S"))
    run.add_argument("--seconds", type=float, default=10.0, help="of the game's time, for each part of a scenario")
    run.add_argument("--rate", type=float, default=70.0)
    run.add_argument("--seed", type=int, default=1)
    run.add_argument("--scale", type=int, default=1)
    run.add_argument("--slow", type=float, default=16.67, help="ms a frame may take before it is recorded")
    run.add_argument("--probing", choices=("off", "sites", "probe", "draw", "native"), default="probe")
    run.add_argument("--top-menus", action="store_true", help="the port's menus on the top screen, as players see them, and not the console's")
    run.add_argument("--jobs", type=int, default=1, help="processes at once; more than one makes the times less exact")
    run.add_argument("--cache", type=Path, help="keep compiled pipelines here between runs; without it every case starts with none")
    run.add_argument("--sample", choices=("slow", "all"), help="sample what the slow frames ran, or all, for cpu_profile.py")
    run.add_argument("--only", nargs="*", default=[], help="run just the cases with these names")
    for name in ("report", "compare"):
        command = commands.add_parser(name)
        command.add_argument("runs", type=Path, nargs="+" if name == "report" else 2)
    args = parser.parse_args()

    if args.command == "list":
        for name, scenario in SCENARIOS.items():
            print(f"{name:<9} {scenario.__doc__}")
        return 0
    if args.command == "report":
        for path in args.runs:
            show(summarize(path))
        return 0
    if args.command == "compare":
        compare(*(summarize(path) for path in args.runs))
        return 0
    args.states, args.rom, args.kiutrace, args.out = (path.expanduser().resolve() for path in (args.states, args.rom, args.kiutrace, args.out))
    setup = Setup(args.states, args.seconds, args.rate, args.seed, args.probing, ("menutop 1", "portlook") if args.top_menus else ())
    cases = [case for name in args.scenarios for case in SCENARIOS[name](setup) if not args.only or case.name in args.only]
    if not cases:
        raise SystemExit("no such cases")
    args.out.mkdir(parents=True)
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda case: run_case(case, args, args.out), cases))
    summary = summarize(args.out)
    (args.out / "summary.json").write_text(json.dumps(summary, indent=1))
    show(summary)
    print(f"\n{args.out}")
    return 1 if any(result["stopped"] for result in results) else 0


if __name__ == "__main__":
    sys.exit(main())
