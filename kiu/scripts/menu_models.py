#!/usr/bin/env python3
"""List each Scripted Menu's model names, which `cargo test` checks the
Layer lists against (crates/zakuro-core/src/aim_mouse/menu_top/menu_models.rs).
Names only: nothing else from the game is written.

usage: menu_models.py <romfs dir | rom.cci> [-o <file>]
       menu_models.py <romfs dir | rom.cci> --check

A menu's file is `us/menu/NNN.zrc`: MENUID NN, then 0 or, for a variant of
the same menu, another digit. One line per MENUID: the models of the bottom
screen, `|`, then the top's, each in file order. `--check` compares with the
committed list instead of writing it.
"""
import argparse
import os
import re
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import kiu_menu  # noqa: E402

LIST = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "crates", "zakuro-core", "src", "aim_mouse", "menu_top", "menu_models.txt")
HEAD = "# MENUID bottom models | top models. Written by kiu/scripts/menu_models.py; do not edit.\n"


def model_names(c):
    """the names in a CGFX's model dictionary"""
    slot = struct.unpack_from("<H", c, 6)[0] + 8
    count, offset = struct.unpack_from("<Ii", c, slot)
    names = []
    for i in range(1, count + 1):
        at = slot + 4 + offset + 12 + i * 16 + 8
        at += struct.unpack_from("<i", c, at)[0]
        names.append(c[at:c.index(b"\0", at)].decode())
    return names


def listing(romfs):
    menus = {}
    for path in romfs.names("us/menu/"):
        number = re.search(r"/(\d\d)\d\.zrc$", path)
        if not number:
            continue
        screens = menus.setdefault(int(number[1]), ([], []))
        for file, blob in kiu_menu.menu_read(romfs.read(path))["mdl"].items():
            side = screens[int(file[:2]) >= kiu_menu.TOP_FILES]
            side += [name for name in model_names(blob) if name not in side]
    return HEAD + "".join(f"{menu} {' '.join(bottom)} | {' '.join(top)}\n" for menu, (bottom, top) in sorted(menus.items()))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("dump")
    parser.add_argument("-o", "--output", default=LIST)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    text = listing(kiu_menu.RomFS(args.dump))
    if args.check:
        with open(args.output, encoding="utf-8") as file:
            same = file.read() == text
        print("the list matches the dump" if same else "the list differs from the dump")
        return 0 if same else 1
    with open(args.output, "w", encoding="utf-8", newline="\n") as file:
        file.write(text)
    print(f"{text.count(chr(10)) - 1} menus -> {os.path.normpath(args.output)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
