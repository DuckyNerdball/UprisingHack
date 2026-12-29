#!/usr/bin/env python3
"""Writes the list of pipelines that the native renderer makes ahead, from recorded play and the game's files.

    # from kiu/. The runs add every pipeline they use to a file.
    export KIU_PIPELINE_LIST=trace/pipelines.txt KIU_NATIVE_AA=2
    python3 scripts/stress.py run warps combat pauses --probing native --states <folder> --library <library>
    KIU_NATIVE_AO=1 KIU_NATIVE_SHADOWS=rt KIU_NATIVE_RT_REFL=0.15 python3 scripts/stress.py run … (the same)
    ../target/release/kiu-census dumps/kiu.cci --pipelines trace/materials.txt
    python3 scripts/pipeline_list.py trace/materials.txt trace/pipelines.txt

Record with KIU_NATIVE_AA=2 or more: only then can smoothed cuts be told from hard ones. What is in the list already
stays, unless --fresh is given.
"""
import argparse
import collections
from pathlib import Path

LIST = Path(__file__).resolve().parents[1] / "crates" / "kiu-renderer" / "src" / "listed.txt"
HEADER = "# Written by kiu/scripts/pipeline_list.py: pass, shader, alpha test, culling, depth test and write, stencil, colors, blending.\n"


def lines(path: Path) -> list[str]:
    return [line for line in path.read_text().splitlines() if line and not line.startswith("#")]


def merge(materials: list[str], recorded: list[str], known: list[str]) -> list[str]:
    """What was drawn first, the most often recorded before the others, then what only the files have."""
    # those of the other passes follow from the scene's
    counts = collections.Counter(line for line in recorded if line.split()[0] in ("Scene", "Beside", "Filter"))
    drawn = [line for line, _ in sorted(counts.items(), key=lambda item: (-item[1], item[0]))]
    listed = [*drawn, *known, *materials]
    # The game's code makes the effects' materials, which no file has. They differ in how they blend.
    blends = dict.fromkeys(line.split()[8] for line in listed if line.split()[0] == "Scene")
    effects = [f"Scene {shader} Opaque None LessEqual - - rgba {blend}" for blend in blends if blend != "-" for shader in ("SceneUnlit", "Full")]
    return list(dict.fromkeys([*listed, *effects]))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("materials", type=Path, help="what kiu-census --pipelines wrote")
    parser.add_argument("recorded", type=Path, nargs="*", help="what KIU_PIPELINE_LIST named")
    parser.add_argument("--fresh", action="store_true", help="forget what is in the list now")
    parser.add_argument("--out", type=Path, default=LIST)
    args = parser.parse_args()
    known = lines(args.out) if args.out.exists() and not args.fresh else []
    merged = merge(lines(args.materials), [line for path in args.recorded for line in lines(path)], known)
    args.out.write_text(HEADER + "".join(f"{line}\n" for line in merged))
    print(f"{len(merged)} pipelines, {len(set(merged) - set(known))} of them new")


if __name__ == "__main__":
    main()
