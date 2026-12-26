#!/usr/bin/env python3
"""Walks a fresh boot to every Scripted Menu it knows a way to and captures
both screens, so two builds' menus can be compared picture by picture.

usage: menu_check.py capture <kiutrace> <out dir> [--lib FILE] [--rom FILE] [--saves DIR]
                     [--native] [--gpu N] [--wide ASPECT] [--only NAME,...] [--jobs N]
       menu_check.py compare <dir a> <dir b>

capture boots the game once, saves the Main Menu and the Solo Hub, and
walks to each Screen from there by touches and buttons on the game's own
bottom screen. States are made by the build being checked, never kept: a
state of another build can hold an older memory layout, which leaves the
Controls page black. Each Screen must show its MENUID, or it is reported
and the exit status is 1. The save needs the Screens unlocked, and is
copied first, so the one given is never written.

  --lib     the recompiled game (.so); the interpreter is much slower
  --saves   a data folder with user/savedata, as KIUTRACE_DATA_DIR
  --native  the two native screens, rather than the port's top screen menus
  --gpu N   draw on the GPU at scale N, one run at a time; without it the
            CPU draws, --jobs runs at once
  --wide    the top screen's aspect, 1.7778 for 16:9, captured squeezed
            into 400 pixels as the game draws it; needs --gpu

compare lists the captures that differ or that only one side has, and
exits 1 when there are any, those of UNSTEADY apart.
"""
import argparse
import concurrent.futures
import os
import re
import shutil
import subprocess
import sys

KIU = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
A = ["hold A", "run 6", "hold", "run 170"]
LOAD = ["run 200"]


def touch(x, y, wait=40):
    """Touch a Control: it outlines, or activates the one already outlined."""
    return [f"touch {x} {y}", "run 6", "untouch", f"run {wait}"]


def use(x, y):
    """Outline a Control that is not outlined yet, and activate it."""
    return touch(x, y) + A


# pages several routes pass through, saved once: name: (where from, steps)
JUNCTIONS = {
    "main": ("title", A + A),
    "hub": ("main", A),
    "options": ("main", use(150, 216)),
    "other": ("options", use(230, 196)),
    "vault": ("main", use(60, 140)),
    "altar": ("hub", use(262, 134)),
    "gear": ("hub", use(252, 216)),
}

# name: (where from, steps, MENUID)
ROUTES = {
    "file-select": ("title", A, 2),
    "main-menu": ("main", [], 4),
    "options": ("options", [], 17),
    "controls": ("options", A + LOAD, 19),
    # by button: the game's touch areas do not follow the page's five Rows
    "reticle-camera": ("options", A + LOAD + ["hold DOWN", "run 6", "hold", "run 40"] + A, 25),
    "volume": ("options", use(140, 126), 21),
    "other": ("other", [], 22),
    "profile": ("other", A, 39),
    "profile-yes-no": ("other", A + A, 45),
    # Yes opens the software keyboard for the name first
    "birthday-entry": ("other", A + A + use(186, 54) + ["run 100", "type Pit", "run 250"], 45),
    "subtitles": ("other", use(160, 88), 23),
    "spotpass-dialog": ("other", touch(190, 150, 200), 22),
    "hidden-options": ("other", use(240, 208), 24),
    "vault": ("vault", [], 16),
    "idols": ("vault", A, 46),
    "music-gallery": ("vault", use(232, 50), 38),
    "power-portrait": ("vault", use(62, 150), 47),
    "offering": ("vault", use(162, 144), 48),
    "idol-toss-vault": ("vault", use(266, 144), 44),
    "records": ("vault", use(192, 216), 36),
    "together": ("main", use(230, 136), 15),
    "solo-hub": ("hub", [], 3),
    "chapter-select": ("hub", A, 1),
    "fiends-cauldron": ("hub", A + A + ["run 60"], 5),
    # a battle left alone until Pit falls
    "im-finished": ("hub", A + A + A + A + ["run 3500"], 51),
    "practice-range": ("hub", use(42, 166), 10),
    "idol-toss-solo": ("hub", use(132, 204), 44),
    "treasure-hunt": ("hub", use(282, 40), 13),
    "arms-altar": ("altar", [], 11),
    "redeem-hearts": ("altar", A, 12),
    "convert-to-hearts": ("altar", use(74, 144), 37),
    "fuse-weapons": ("altar", use(248, 90), 26),
    "gear": ("gear", [], 14),
    "categories": ("gear", A, 42),
    "weapons": ("gear", A + A, 43),
    "powers": ("gear", use(250, 170), 18),
}

# captures that differ between two runs of one build: the pot's soup, after
# a whole battle. compare prints them, and does not fail on them.
UNSTEADY = {"im-finished"}


def run(args, script, out):
    """Run a script with a copy of the saves of its own; its printed lines."""
    os.makedirs(out, exist_ok=True)
    data = os.path.join(out, "data")
    shutil.rmtree(data, ignore_errors=True)
    if args.saves:
        shutil.copytree(args.saves, data)
    else:
        os.makedirs(data)
    path = os.path.join(out, "script.txt")
    with open(path, "w") as file:
        file.write("\n".join(script) + "\n")
    env = dict(os.environ, KIUTRACE_DATA_DIR=data)
    env.pop("KIUTRACE_SCALE", None)
    if args.lib:
        env["KIUTRACE_LIB"] = args.lib
    if args.gpu:
        env["KIUTRACE_SCALE"] = str(args.gpu)
    try:
        done = subprocess.run([args.kiutrace, args.rom, path, out], env=env, text=True, errors="replace",
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600)
        text, status = done.stdout, done.returncode
    except subprocess.TimeoutExpired as late:
        text, status = (late.stdout or b"").decode(errors="replace") + "\ntimed out", 1
    with open(os.path.join(out, "log.txt"), "w") as file:
        file.write(text)
    shutil.rmtree(data, ignore_errors=True)
    return text, status


def capture(args):
    names = args.only.split(",") if args.only else list(ROUTES)
    unknown = [name for name in names if name not in ROUTES]
    if unknown:
        sys.exit(f"no route to: {', '.join(unknown)}")
    if args.wide and not args.gpu:
        sys.exit("--wide needs --gpu")
    out = os.path.abspath(args.out)
    if os.path.isdir(out) and os.listdir(out):
        sys.exit(f"{out} is not empty")
    work = os.path.join(out, "work")
    at = lambda name: os.path.join(work, name + ".state")
    boot = ["menutop 0", "run 300", f"save {at('title')}"]
    for name, (start, steps) in JUNCTIONS.items():
        boot += [f"load {at(start)}", "run 20", *steps, f"save {at(name)}"]
    text, status = run(args, boot, os.path.join(work, "boot"))
    if status or not all(os.path.exists(at(name)) for name in JUNCTIONS):
        sys.exit(f"the boot failed: {text[-600:]}")

    look = ["menutop 0"] if args.native else ["menutop 1", "portlook"]
    if args.wide:
        look = [f"wide {args.wide}"] + look
    shot = "shotscaled" if args.gpu else "shot"

    def one(name):
        start, steps, menu = ROUTES[name]
        script = [f"load {at(start)}", "menutop 0", "run 20", *steps, *look, "run 30", f"{shot} {name}", "menuid"]
        folder = os.path.join(work, name)
        text, status = run(args, script, folder)
        shown = re.findall(r"menuid (?:Some\((\d+)\)|None)", text)
        problem = None
        if status:
            problem = f"kiutrace failed, see {folder}/log.txt"
        elif not shown or shown[-1] != str(menu):
            problem = f"expected MENUID {menu}, the game shows {shown[-1] or 'none' if shown else 'nothing'}"
        black = True
        for screen in ("top", "bottom"):
            path = os.path.join(folder, f"{name}_{screen}.ppm")
            if os.path.exists(path):
                with open(path, "rb") as file:
                    black = black and not any(file.read().split(b"\n", 3)[3])
                os.replace(path, os.path.join(out, os.path.basename(path)))
        if not problem and black:
            problem = "both screens are black"
        return name, problem

    failed = 0
    with concurrent.futures.ThreadPoolExecutor(1 if args.gpu else args.jobs) as pool:
        for name, problem in pool.map(one, names):
            failed += bool(problem)
            print(f"{name}: {problem or 'ok'}", flush=True)
    if not failed:
        shutil.rmtree(work)
    print(f"{len(names) - failed} of {len(names)} Screens captured")
    return bool(failed)


def compare(args):
    pictures = [{f for f in os.listdir(d) if f.endswith(".ppm")} for d in (args.a, args.b)]
    if not pictures[0] | pictures[1]:
        sys.exit("no captures to compare")
    bad = moving = 0
    for name in sorted(pictures[0] | pictures[1]):
        if name not in pictures[0] or name not in pictures[1]:
            bad += 1
            print(f"{name}: only in {args.a if name in pictures[0] else args.b}")
            continue
        a, b = (open(os.path.join(d, name), "rb").read().split(b"\n", 3) for d in (args.a, args.b))
        if a[1] != b[1]:
            bad += 1
            print(f"{name}: {a[1].decode()} against {b[1].decode()}")
        elif a[3] != b[3]:
            unsteady = name.rsplit("_", 1)[0] in UNSTEADY
            bad += not unsteady
            moving += unsteady
            width, a, b = int(a[1].split()[0]), a[3], b[3]
            at = [i // 3 for i in range(0, len(a), 3) if a[i:i + 3] != b[i:i + 3]]
            xs, ys = [i % width for i in at], [i // width for i in at]
            print(f"{name}: {len(at)} pixels differ, x {min(xs)}..{max(xs)}, y {min(ys)}..{max(ys)}"
                  + (" (differs by itself, look at it)" if unsteady else ""))
    print(f"{len(pictures[0] | pictures[1]) - bad - moving} of {len(pictures[0] | pictures[1])} pictures identical")
    return bool(bad)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    take = commands.add_parser("capture")
    take.add_argument("kiutrace")
    take.add_argument("out")
    take.add_argument("--lib")
    take.add_argument("--rom", default=os.path.join(KIU, "dumps", "kiu.cci"))
    take.add_argument("--saves")
    take.add_argument("--native", action="store_true")
    take.add_argument("--gpu", type=int, default=0)
    take.add_argument("--wide", type=float)
    take.add_argument("--only")
    take.add_argument("--jobs", type=int, default=4)
    take.set_defaults(run=capture)
    match = commands.add_parser("compare")
    match.add_argument("a")
    match.add_argument("b")
    match.set_defaults(run=compare)
    args = parser.parse_args()
    sys.exit(args.run(args))


if __name__ == "__main__":
    main()
