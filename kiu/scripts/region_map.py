#!/usr/bin/env python3
"""Maps code addresses of Kid Icarus: Uprising USA Rev 1 (0004000000030100,
the build this port targets) to another build: the European one
(0004000000030200, --build eur, the default) or the Japanese one
(0004000000030000, --build jpn). EUR below stands for whichever it is.

usage:
  region_map.py build USA_CODE EUR_CODE [--build B] [-o segments.json]
  region_map.py map   USA_CODE EUR_CODE ADDR... [--build B] [-s segments.json]
  region_map.py check USA_CODE EUR_CODE [FINDINGS.md] [--build B] [-s segments.json]
  region_map.py rust  USA_CODE EUR_CODE [hooks.md] [--build B] [-s segments.json] [-o eur.rs]

USA_CODE and EUR_CODE are each build's code.bin (or the text segment read
from memory, 0x00100000 up). Only the text segment is read.

build  Finds every 4-word run (no branches, at most one zero word) that
       occurs once in each build, and groups the runs by their shift
       (USA address - EUR address). A segment is a stretch of EUR text
       between runs of one shift. Prints the segment count and the words
       covered by each shift; -o saves the segments.
map    Each ADDR (hex, USA) becomes an EUR address, with the words and a
       context score: of the 17 words from 8 before to 8 after, how many
       are equal, are the same branch to a target that maps too, or are a
       pointer into rodata, data or bss whose pair is known. A word in a
       block the linker moved is tried at every known shift.
       An address from 0x00C96000 up (rodata, data, bss) is looked up in the
       pointers read in mapped code instead: its EUR value and how many
       reads agree.
check  Reads the table under "## European build (EUR)" (or the build's own
       heading) in FINDINGS.md and
       maps each USA address: the EUR address, the words and the score
       (at least 14 of 17; data rows: the literal count) must match. Exits
       1 on any miss.
rust   Writes the range table the port's hooks translate USA addresses by
       (crates/zakuro-core/src/aim_mouse/region/eur.rs or jpn.rs): the text
       segments as lookup reads them, rodata by the pointers to it, data and
       bss by the build's layout (BUILDS), and around each address in
       kiu/analysis/eur-hooks.md (jpn-hooks.md) the ranges miss, the block its
       words agree over. Every hook address must translate to its row's
       address and back, or nothing is written and it exits 1. The full
       code.bin of each build is read, not only the text.
"""
import bisect
import collections
import json
import os
import re
import struct
import sys

BASE = 0x00100000
TEXT_MAX = 0x00C96000      # rodata starts here in both builds
DATA_MAX = 0x00F40000      # past data and bss
MIN_SCORE = 14
RODATA_END = 0x00D32000   # data starts here in every build
DATA_SIZE = 0x31C78        # the USA build's data
BSS_END = 0x00F36000       # data and bss end at 0x00F35D28 in every build, rounded to a page

# what differs by build. data: where the USA data segment's words are in the
# build, (USA start, USA end, delta), checked word for word by `rust`; data_bss:
# the ranges data and bss translate by, from the same layout and the pointers
# mapped code reads (kiu/analysis/jpn-hooks.md, Method)
BUILDS = {
    "eur": dict(name="European", heading="## European build (EUR)", hooks="eur-hooks.md", table="EUR",
                data=[(RODATA_END, RODATA_END + DATA_SIZE, 0)],
                data_bss=[(RODATA_END, BSS_END, 0)], drop_lone_reads=False),
    "jpn": dict(name="Japanese", heading="## Japanese build (JPN)", hooks="jpn-hooks.md", table="JPN",
                # a table of floats and string pointers from 0x00D49A48 is laid out
                # apart, 0x68 bytes shorter; bss is back where it is from a page-aligned
                # object at 0x00DC5000
                data=[(RODATA_END, 0x00D49A48, 0), (0x00D49DE4, RODATA_END + DATA_SIZE, -0x68)],
                data_bss=[(RODATA_END, 0x00D49A48, 0), (0x00D49DE4, 0x00DC5000, -0x68), (0x00DC5000, BSS_END, 0)],
                drop_lone_reads=True),
}
BUILD = BUILDS["eur"]


def load(path):
    """The text segment's words: code.bin from its start, up to rodata."""
    with open(path, "rb") as f:
        b = f.read(TEXT_MAX - BASE)
    b = b[:len(b) // 4 * 4]
    return struct.unpack("<%dI" % (len(b) // 4), b)


def text_words(w):
    """Words in use: the text segment ends at its last nonzero word."""
    n = len(w)
    while n and w[n - 1] == 0:
        n -= 1
    return n


def isbr(w):
    return (w >> 25) & 7 == 5 and (w >> 28) != 0xF


def brtarget(at, w):
    off = w & 0xFFFFFF
    if off & 0x800000:
        off -= 0x1000000
    return at + 8 + off * 4


def build(E, U):
    """Segments [eur_first_index, eur_last_index, shift_words], USA = EUR + shift."""
    def keys(W):
        d = collections.defaultdict(list)
        for i in range(text_words(W) - 3):
            k = W[i:i + 4]
            if any(isbr(x) for x in k) or k.count(0) > 1:
                continue
            d[k].append(i)
        return d
    kE, kU = keys(E), keys(U)
    anchors = sorted((li[0], kU[k][0] - li[0]) for k, li in kE.items()
                     if len(li) == 1 and len(kU.get(k, ())) == 1)
    # drop a lone anchor whose shift no neighbour shares
    good = [a for j, a in enumerate(anchors)
            if (j > 0 and anchors[j - 1][1] == a[1])
            or (j + 1 < len(anchors) and anchors[j + 1][1] == a[1])]
    segs = []
    for i, s in good:
        if segs and segs[-1][2] == s:
            segs[-1][1] = i
        else:
            segs.append([i, i, s])
    return segs, len(anchors), len(good)


class Map:
    def __init__(self, E, U, segs):
        self.E, self.U, self.segs = E, U, segs
        self.inv = sorted((a + s, b + s, s) for a, b, s in segs)
        self.starts = [x[0] for x in self.inv]
        self.shifts = {x[2] for x in self.inv}
        # rodata/data/bss pointers read in mapped code, EUR value -> USA value
        votes = collections.defaultdict(collections.Counter)
        for a, b, s in segs:
            for i in range(a, b + 1):
                e = E[i]
                if 0xC96000 <= e < DATA_MAX and i + s < len(U):
                    votes[e][U[i + s] - e] += 1
        self.pairs = {e: e + c.most_common(1)[0][0] for e, c in votes.items()}
        # USA value -> [(EUR value, reads agreeing, reads)]
        self.rev = collections.defaultdict(list)
        for e, c in votes.items():
            d, n = c.most_common(1)[0]
            self.rev[e + d].append((e, n, sum(c.values())))

    def usa_to_eur(self, ua):
        """(EUR address, "in" | "gap-same" | "gap") by the segments alone."""
        i = (ua - BASE) // 4
        j = bisect.bisect_right(self.starts, i) - 1
        if j < 0:
            return ua, "before"
        a, b, s = self.inv[j]
        how = "in" if i <= b else (
            "gap-same" if j + 1 < len(self.inv) and self.inv[j + 1][2] == s else "gap")
        return BASE + (i - s) * 4, how

    def _word(self, W, addr):
        i = (addr - BASE) // 4
        return W[i] if 0 <= i < len(W) else None

    def _corresponds(self, ea, ua):
        """Two code addresses correspond: by the segments, or 8 words around
        match (branches at the same places, the other words equal)."""
        if self.usa_to_eur(ua)[0] == ea:
            return True
        n = t = 0
        for k in range(8):
            e, u = self._word(self.E, ea + 4 * k), self._word(self.U, ua + 4 * k)
            if e is None or u is None or isbr(e) != isbr(u):
                return False
            if not isbr(e) and not 0xC96000 <= e < DATA_MAX:
                t += 1
                n += e == u
        return n == t and t >= 3

    def same(self, ea, ua):
        e, u = self._word(self.E, ea), self._word(self.U, ua)
        if e is None or u is None:
            return False
        if isbr(e) and isbr(u):
            return (e >> 24) == (u >> 24) and self._corresponds(brtarget(ea, e), brtarget(ua, u))
        if e == u:
            return True
        return 0xC96000 <= e < DATA_MAX and self.pairs.get(e) == u

    def score(self, ea, ua):
        return sum(self.same(ea + 4 * k, ua + 4 * k) for k in range(-8, 9))

    def lookup(self, ua):
        """(eur address, how, context score 0..17, usa word, eur word)."""
        ea, how = self.usa_to_eur(ua)
        n = self.score(ea, ua)
        if how != "in":       # a block the linker moved: try each known shift
            for s in sorted(self.shifts):
                c = ua - 4 * s
                k = self.score(c, ua) if BASE + 64 < c < TEXT_MAX else 0
                if k > n:
                    ea, how, n = c, "by-shift", k
        return ea, how, n, self._word(self.U, ua), self._word(self.E, ea)


def data_lookup(m, ua):
    """A rodata, data or bss address: its EUR pair from the pointers read in
    mapped code, as [(EUR address, "literal n/t")]."""
    return [(e, f"literal {n}/{t}") for e, n, t in m.rev.get(ua, [])]


def segments_json(m):
    return [{"eur": BASE + a * 4, "eur_end": BASE + b * 4, "usa_minus_eur": s * 4}
            for a, b, s in m.segs]


def get_map(args, opts):
    E, U = load(args[1]), load(args[0])
    if "-s" in opts:
        with open(opts["-s"]) as f:
            segs = [[(d["eur"] - BASE) // 4, (d["eur_end"] - BASE) // 4,
                     d["usa_minus_eur"] // 4] for d in json.load(f)]
    else:
        segs = build(E, U)[0]
    return Map(E, U, segs)


def cmd_build(args, opts):
    E, U = load(args[1]), load(args[0])
    segs, na, ng = build(E, U)
    print(f"text words: USA {text_words(U)}, EUR {text_words(E)}")
    print(f"anchors {na}, kept {ng}, segments {len(segs)}")
    cov = collections.Counter()
    for a, b, s in segs:
        cov[s * 4] += b - a + 1
    print(f"anchor words by shift (USA - EUR), top 10 of {len(cov)}:")
    for k, v in cov.most_common(10):
        print(f"  {'-' if k < 0 else '+'}{abs(k):#x}  {v}")
    if "-o" in opts:
        with open(opts["-o"], "w") as f:
            json.dump(segments_json(Map(E, U, segs)), f, indent=1)
        print("saved", opts["-o"])
    return 0


def cmd_map(args, opts):
    m = get_map(args, opts)
    miss = 0
    for a in args[2:]:
        ua = int(a, 16)
        if ua >= TEXT_MAX:
            r = data_lookup(m, ua)
            print(f"USA {ua:#010x} -> " + (", ".join(f"EUR {e:#010x} ({w})" for e, w in r) or "no literal reads it"))
            continue
        ea, how, n, u, e = m.lookup(ua)
        if u is None or e is None:
            print(f"USA {ua:#010x}: outside the text segment "
                  f"({BASE:#010x} to {TEXT_MAX:#010x}) of the dumps")
            miss = 1
            continue
        print(f"USA {ua:#010x} {u:08X} -> EUR {ea:#010x} {e:08X}  {how}  context {n}/17")
    return miss


def table_rows(path):
    inside, rows = False, []
    for line in open(path, encoding="utf-8"):
        if line.startswith("## "):
            inside = line.startswith(BUILD["heading"])
        if inside:
            c = [x.strip() for x in line.strip().strip("|").split("|")]
            if len(c) >= 4 and re.fullmatch(r"0x[0-9A-Fa-f]+", c[0]) and re.fullmatch(r"0x[0-9A-Fa-f]+", c[1]):
                rows.append(c)
    return rows


def cmd_check(args, opts):
    here = os.path.dirname(os.path.abspath(__file__))
    md = args[2] if len(args) > 2 else os.path.join(here, "..", "analysis", "FINDINGS.md")
    rows = table_rows(md)
    if not rows:
        print(f"no rows under '{BUILD['heading']}' in", md)
        return 1
    m = get_map(args, opts)
    bad = 0
    for usa, eur, word, ctx, what in (r[:5] for r in rows):
        ua, want = int(usa, 16), int(eur, 16)
        if ua >= TEXT_MAX:     # data: the paired literals
            r = data_lookup(m, ua)
            ok = any(e == want and w == ctx for e, w in r)
            bad += not ok
            print(f"{'ok  ' if ok else 'FAIL'} {usa} -> {eur}  {ctx}" + ("" if ok else f"  got {r}"))
            continue
        ea, how, n, u, e = m.lookup(ua)
        words = [int(x, 16) for x in word.replace("/", " ").split()]
        wu, we = words[0], words[-1]
        problems = []
        if ea != want:
            problems.append(f"maps to {ea:#x}")
        if (u, e) != (wu, we):
            problems.append(f"words {u:08X} / {e:08X}")
        if n < MIN_SCORE or f"{n}/17" != ctx:
            problems.append(f"context {n}/17")
        bad += bool(problems)
        print(f"{'ok  ' if not problems else 'FAIL'} {usa} -> {eur}  {n}/17  {how}"
              + ("  " + "; ".join(problems) if problems else ""))
    print(f"{len(rows) - bad}/{len(rows)} rows verified")
    return 1 if bad else 0


def hook_rows(path):
    """(USA, EUR) of every address in eur-hooks.md's (jpn-hooks.md's) text, rodata, data and bss tables."""
    rows, inside = [], False
    for line in open(path, encoding="utf-8"):
        if line.startswith("## "):
            inside = line.strip() in ("## Text", "## Rodata", "## Data and bss")
        c = [x.strip() for x in line.strip().strip("|").split("|")]
        if inside and len(c) >= 2 and re.fullmatch(r"0x[0-9A-F]{8}", c[0]) and re.fullmatch(r"0x[0-9A-F]{8}", c[1]):
            rows.append((int(c[0], 16), int(c[1], 16)))
    return rows


def flatten(ranges):
    """[start, end) USA ranges, a later start winning until its end, as the
    segments' lookup reads them; ranges are (start, end, delta)"""
    out = []
    for start, end, delta in sorted(ranges):
        while out and out[-1][1] > start:     # the earlier one stops where this starts
            s, e, d = out.pop()
            if s < start:
                out.append((s, start, d))
            if e > end:                       # and goes on after it
                out.append((start, end, delta))
                start, end, delta = end, e, d
        out.append((start, end, delta))
    return [r for r in out if r[0] < r[1]]


def override(ranges, block):
    """ranges with block (start, end, delta) laid over them"""
    s0, e0, d0 = block
    out = []
    for s, e, d in ranges:
        if e <= s0 or s >= e0:
            out.append((s, e, d))
            continue
        if s < s0:
            out.append((s, s0, d))
        if e > e0:
            out.append((e0, e, d))
    out.append(block)
    return sorted(out)


def lookup_ranges(ranges, a):
    i = bisect.bisect_right([r[0] for r in ranges], a) - 1
    if i >= 0 and a < ranges[i][1]:
        return a + ranges[i][2]
    return None


def cmd_rust(args, opts):
    """the range table the hooks translate USA addresses by, as Rust"""
    here = os.path.dirname(os.path.abspath(__file__))
    hooks = args[2] if len(args) > 2 else os.path.join(here, "..", "analysis", BUILD["hooks"])
    m = get_map(args, opts)
    # text: the segments, as their lookup reads them (the last one starting at or before an address, up to its end)
    text = []
    for j, (a, b, s) in enumerate(m.inv):
        end = min(b + 1, m.inv[j + 1][0]) if j + 1 < len(m.inv) else b + 1
        if a < end:
            text.append((BASE + a * 4, BASE + end * 4, -s * 4))
    text = flatten(text)
    # rodata: the pointers read in mapped code and held in data, USA -> EUR; a run of one delta is a range
    full = lambda p: open(p, "rb").read()
    ub, eb = full(args[0]), full(args[1])
    du, de = [], []
    for start, end, delta in BUILD["data"]:
        n = (end - start) // 4
        du += struct.unpack_from("<%dI" % n, ub, start - BASE)
        de += struct.unpack_from("<%dI" % n, eb, start + delta - BASE)
    # the layout holds: every data word the same, or a pointer in both
    pointer = lambda v: BASE <= v < BSS_END
    off = [(x, y) for x, y in zip(du, de) if x != y and not (pointer(x) and pointer(y))]
    if len(off) > 1:
        print(f"FAIL the data layout: {len(off)} words differ that are not pointers", file=sys.stderr)
        return 1
    pairs = collections.defaultdict(collections.Counter)
    for uv, lst in m.rev.items():
        for ev, k, _ in lst:
            if TEXT_MAX <= uv < RODATA_END:
                pairs[uv][ev - uv] += k
    for x, y in zip(du, de):
        if TEXT_MAX <= x < RODATA_END and TEXT_MAX <= y < RODATA_END:
            pairs[x][y - x] += 1
    # a lone pair one read gives, at a delta neither neighbour has while they share
    # one, is code the segments pair wrongly (a gap), not rodata that moved; the
    # Japanese segments have such gaps enough to land one on a hook address's
    # way back. the European table keeps them, as it was checked in the game
    keys = sorted(pairs) if BUILD["drop_lone_reads"] else []
    for j in range(1, len(keys) - 1):
        top = lambda k: pairs[k].most_common(1)[0][0]
        here = pairs[keys[j]]
        if sum(here.values()) == 1 and top(keys[j - 1]) == top(keys[j + 1]) != top(keys[j]):
            pairs[keys[j]] = collections.Counter({top(keys[j - 1]): 0})
    ro, run = [], None
    for uv in sorted(pairs):
        d = pairs[uv].most_common(1)[0][0]
        if run and run[2] == d:
            run[1] = uv + 4
        else:
            if run:
                ro.append(tuple(run))
            run = [uv, uv + 4, d]
    if run:
        ro.append(tuple(run))
    # between two runs of one delta, the gap takes it too; between two deltas, nothing is known
    merged = []
    for r in ro:
        if merged and merged[-1][2] == r[2]:
            merged[-1] = (merged[-1][0], r[1], r[2])
        else:
            merged.append(r)
    ranges = flatten(text + merged + BUILD["data_bss"])
    # each hook address the ranges miss or get wrong: the block around it at its own delta, as far as its words agree
    rows = hook_rows(hooks)
    blocks = 0
    for ua, ea in rows:
        if lookup_ranges(ranges, ua) == ea:
            continue
        d = ea - ua
        if ua < TEXT_MAX:
            same = lambda k: m.same(ea + 4 * k, ua + 4 * k)
        else:
            same = lambda k: m._word(m.U, ua + 4 * k) is not None and False
            same = lambda k, ub=ub, eb=eb: ub[ua - BASE + 4 * k:ua - BASE + 4 * k + 4] == eb[ea - BASE + 4 * k:ea - BASE + 4 * k + 4]
        lo = 0
        while same(lo - 1) or same(lo - 2):
            lo -= 1
        hi = 0
        while same(hi + 1) or same(hi + 2):
            hi += 1
        ranges = override(sorted(ranges), (ua + 4 * lo, ua + 4 * (hi + 1), d))
        blocks += 1
    ranges = sorted(ranges)
    bad = [(u, e, lookup_ranges(ranges, u)) for u, e in rows if lookup_ranges(ranges, u) != e]
    for u, e, got in bad:
        print(f"FAIL {u:#010x}: wants {e:#010x}, the ranges give {got}", file=sys.stderr)
    # the other way: where two ranges land on the same European bytes (a string
    # table whose strings differ in length, a block moved into a segment), the
    # smaller, more particular one wins
    back = []
    for s, e, d in sorted(ranges, key=lambda r: r[0] - r[1]):
        back = override(back, (s + d, e + d, -d))
    back = sorted(back)
    for u, e in rows:
        if lookup_ranges(back, e) != u:
            print(f"FAIL {e:#010x} goes back to {lookup_ranges(back, e)}, not {u:#010x}", file=sys.stderr)
            bad.append(None)
    if bad:
        return 1
    out = opts.get("-o")
    data_line = ("/// and data and bss where they are in both" if BUILD["data_bss"] == [(RODATA_END, BSS_END, 0)]
                 else "/// and data and bss by the build's layout")
    flag = "" if BUILD is BUILDS["eur"] else f" --build {next(k for k, v in BUILDS.items() if v is BUILD)}"
    lines = [
        f"//! generated by `kiu/scripts/region_map.py rust{flag}` from the two builds' code.bin and",
        f"//! kiu/analysis/{BUILD['hooks']}; regenerate it, don't edit it.",
        "",
        f"/// the {BUILD['name']} build's address of a USA one is the address plus the delta of",
        "/// the range it is in, [start, end), sorted: the text segments region_map anchors,",
        "/// the blocks the linker moved around hooked code, rodata by the pointers to it,",
        data_line,
        f"pub(super) const USA_TO_{BUILD['table']}: &[(u32, u32, i32)] = &[",
    ] + [f"    (0x{s:08X}, 0x{e:08X}, {d}),"for s, e, d in ranges] + [
        "];",
        "",
        f"/// the same ranges the other way, by the {BUILD['name']} address",
        f"pub(super) const {BUILD['table']}_TO_USA: &[(u32, u32, i32)] = &[",
    ] + [f"    (0x{s:08X}, 0x{e:08X}, {d})," for s, e, d in back] + ["];", ""]
    text_out = "\n".join(lines)
    if out:
        with open(out, "w", encoding="utf-8", newline="\n") as f:
            f.write(text_out)
    else:
        sys.stdout.write(text_out)
    print(f"{len(ranges)} ranges ({len(text)} text, {len(merged)} rodata, {blocks} blocks around hook addresses), "
          f"{len(rows)} hook addresses checked", file=sys.stderr)
    return 0


def main(argv):
    global BUILD
    if not argv or argv[0] not in ("build", "map", "check", "rust"):
        print(__doc__)
        return 2
    cmd, rest, args, opts = argv[0], argv[1:], [], {}
    it = iter(rest)
    for a in it:
        if a in ("-o", "-s", "--build"):
            opts[a] = next(it, None)
            if opts[a] is None:
                print(f"{a} needs a filename\n")
                print(__doc__)
                return 2
        else:
            args.append(a)
    if len(args) < 2 or opts.get("--build", "eur") not in BUILDS:
        print(__doc__)
        return 2
    BUILD = BUILDS[opts.get("--build", "eur")]
    return {"build": cmd_build, "map": cmd_map, "check": cmd_check, "rust": cmd_rust}[cmd](args, opts)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
