#!/usr/bin/env python3
"""Read, rebuild and extend Kid Icarus: Uprising's Scripted Menu archives
(stdlib only). Works on the player's own dump: nothing from the game is
kept here.

A menu is `us/menu/NNN.zrc`: LZ11 around a darc holding four darcs:
  json.arc  json/00.json  a PSLB property list: one entry per body (its
            class, animations, name), body 0 the Screen's controller with
            helpMes_ (hint label per body), selectIconParams_ (cursor
            graph) and UpperBgBodyParams_ (top picture per body)
  mdl.arc   mdl/NN.bcres  one CGFX model per body, found by name
  bind.arc  bind/00.bcres the Screen's textures (a textures-only CGFX)
  bin.arc   bin/00.bin    NODE_PATH_DATA: each model's nodes and hit quads

usage:
  kiu_menu.py check <romfs dir | rom.cci>
      rebuild every menu archive and report any that differ
  kiu_menu.py add-row <romfs dir | rom.cci> <mod dir> [--menu 190]
      [--source guide] [--name pcrow] [--model MenOptionControlBt0010]
      [--texture MenOptionPcRow000000000000] [--hint Opt_ctl__015]
      [--toward lead --by 0.5]
      copies a Row: its model under a new name drawing a copy of the
      source's label atlas, its node paths, and its body, hint and place
      in the cursor graph after the source, then writes
      <mod dir>/romfs/us/menu/<menu>.zrc
"""
import argparse
import copy
import os
import struct
import sys

# --- LZ11 ---------------------------------------------------------------

def lz11_decompress(d):
    assert d[0] == 0x11, "not LZ11"
    n = int.from_bytes(d[1:4], "little"); p = 4
    if n == 0:
        n = int.from_bytes(d[4:8], "little"); p = 8
    o = bytearray()
    while len(o) < n:
        flags = d[p]; p += 1
        for bit in range(8):
            if len(o) >= n:
                break
            if not flags & (0x80 >> bit):
                o.append(d[p]); p += 1
                continue
            b = d[p]; kind = b >> 4
            if kind == 0:
                length = (((b & 0xF) << 4) | (d[p + 1] >> 4)) + 0x11
                disp = (((d[p + 1] & 0xF) << 8) | d[p + 2]) + 1; p += 3
            elif kind == 1:
                length = (((b & 0xF) << 12) | (d[p + 1] << 4) | (d[p + 2] >> 4)) + 0x111
                disp = (((d[p + 2] & 0xF) << 8) | d[p + 3]) + 1; p += 4
            else:
                length = kind + 1
                disp = (((b & 0xF) << 8) | d[p + 1]) + 1; p += 2
            for _ in range(length):
                o.append(o[-disp])
    return bytes(o)


def lz11_compress(d):
    """greedy, 32 candidates a position: valid LZ11, not Nintendo's bytes"""
    n = len(d)
    out = bytearray([0x11]) + (n.to_bytes(3, "little") if 0 < n < 0x1000000 else bytes(3) + n.to_bytes(4, "little"))
    heads = {}
    i = 0
    while i < n:
        flag_at = len(out); out.append(0); flags = 0
        for bit in range(8):
            if i >= n:
                break
            best = dist = 0
            key = d[i:i + 3]
            if len(key) == 3:
                for j in reversed(heads.get(key, [])[-32:]):
                    if i - j > 0x1000:
                        break
                    length = 3
                    while i + length < n and length < 0x10110 and d[j + length] == d[i + length]:
                        length += 1
                    if length > best:
                        best, dist = length, i - j
            if best >= 3:
                flags |= 0x80 >> bit; disp = dist - 1
                if best <= 0x10:
                    out += bytes([((best - 1) << 4) | (disp >> 8), disp & 0xFF])
                elif best <= 0x110:
                    x = best - 0x11
                    out += bytes([x >> 4, ((x & 0xF) << 4) | (disp >> 8), disp & 0xFF])
                else:
                    x = best - 0x111
                    out += bytes([0x10 | (x >> 12), (x >> 4) & 0xFF, ((x & 0xF) << 4) | (disp >> 8), disp & 0xFF])
                step = best
            else:
                out.append(d[i]); step = 1
            for q in range(i, min(i + step, n - 2)):
                heads.setdefault(d[q:q + 3], []).append(q)
            i += step
        out[flag_at] = flags
    return bytes(out)

# --- darc ---------------------------------------------------------------

def darc_read(d):
    """{path: bytes} in archive order"""
    assert d[:4] == b"darc", "not a darc"
    table, _, _ = struct.unpack_from("<III", d, 0x10)
    t = d[table:]
    count = struct.unpack_from("<I", t, 8)[0]
    names = count * 12

    def name(o):
        s = e = names + o
        while t[e:e + 2] != b"\0\0":
            e += 2
        return t[s:e].decode("utf-16le")
    out = {}; path = []; ends = []
    for i in range(count):
        no, off, size = struct.unpack_from("<III", t, i * 12)
        while ends and i >= ends[-1]:
            ends.pop(); path.pop()
        if no >> 24:
            path.append(name(no & 0xFFFFFF)); ends.append(size)
        else:
            out["/".join(path + [name(no)]).strip("/")] = d[off:off + size]
    return out


def darc_write(folder, files, align=0x80):
    """one folder of files, as every menu archive is laid out"""
    names = bytearray(b"\0\0"); offsets = []
    for n in [folder] + [f for f, _ in files]:
        offsets.append(len(names)); names += n.encode("utf-16le") + b"\0\0"
    count = 2 + len(files)
    table_len = count * 12 + len(names)
    data = (0x1C + table_len + align - 1) & ~(align - 1)
    table = struct.pack("<III", 0x01000000, 0, count) + struct.pack("<III", 0x01000000 | offsets[0], 0, count)
    body = bytearray(); pos = data
    for (_, blob), o in zip(files, offsets[1:]):
        pad = -pos % align
        body += bytes(pad); pos += pad
        table += struct.pack("<III", o, pos, len(blob))
        body += blob; pos += len(blob)
    head = b"darc" + struct.pack("<HHIIIII", 0xFEFF, 0x1C, 0x01000000, data + len(body), 0x1C, table_len, data)
    out = bytearray(head + table + names)
    out += bytes(data - len(out))
    return bytes(out + body)

# --- PSLB ---------------------------------------------------------------

class F32(float):
    """a float kept as its exact bits"""
    def __new__(cls, bits):
        v = float.__new__(cls, struct.unpack("<f", struct.pack("<I", bits))[0])
        v.bits = bits
        return v


def pslb_read(d):
    """(16-byte header, value); objects are dicts in file order"""
    assert d[:4] == b"PSLB", "not PSLB"
    p = 0x10

    def u32():
        nonlocal p
        v = struct.unpack_from("<I", d, p)[0]; p += 4
        return v

    def text():
        nonlocal p
        n = u32(); v = d[p:p + n].decode(); p += n
        return v

    def value():
        nonlocal p
        kind = d[p]; p += 1
        if kind == 5:
            return {text(): value() for _ in range(u32())}
        if kind == 6:
            return [value() for _ in range(u32())]
        if kind == 1:
            return text()
        if kind == 2:
            return struct.unpack("<i", struct.pack("<I", u32()))[0]
        if kind == 3:
            return F32(u32())
        if kind == 4:
            p += 1
            return bool(d[p - 1])
        raise ValueError(f"PSLB type {kind} at {p - 1:#x}")
    v = value()
    assert p == len(d), "PSLB trailing bytes"
    return d[:0x10], v


def pslb_write(head, v):
    out = bytearray(head)

    def text(x):
        b = x.encode(); out.extend(struct.pack("<I", len(b)) + b)

    def value(x):
        if isinstance(x, bool):
            out.extend(bytes([4, int(x)]))
        elif isinstance(x, dict):
            out.extend(b"\5" + struct.pack("<I", len(x)))
            for k, y in x.items():
                text(k); value(y)
        elif isinstance(x, list):
            out.extend(b"\6" + struct.pack("<I", len(x)))
            for y in x:
                value(y)
        elif isinstance(x, str):
            out.append(1); text(x)
        elif isinstance(x, F32):
            out.extend(b"\3" + struct.pack("<I", x.bits))
        elif isinstance(x, float):
            out.extend(b"\3" + struct.pack("<f", x))
        elif isinstance(x, int):
            out.extend(b"\2" + struct.pack("<i", x))
        else:
            raise TypeError(type(x))
    value(v)
    return bytes(out)

# --- NODE_PATH_DATA -----------------------------------------------------

def nodepath_read(b):
    """models: [name, [[node name, a, flags, hit quad offset, extra offset]]];
    the offsets are into verts and extra"""
    assert b[:15] == b"NODE_PATH_DATA_", "not NODE_PATH_DATA"
    nm, _, nv, _, _, mo, _, vo, ao, so = struct.unpack_from("<10I", b, 0x20)

    def text(o):
        return b[o:b.index(b"\0", o)].decode()
    models = []
    for i in range(nm):
        name, count, nodes = struct.unpack_from("<3I", b, mo + i * 12)
        rows = []
        for k in range(count):
            n, a, flags, v1, v2 = struct.unpack_from("<5I", b, nodes + k * 0x14)
            rows.append([text(n), a, flags, v1 - vo, v2 - ao])
        models.append([text(name), rows])
    return dict(head=b[:0x20], models=models, verts=b[vo:ao], extra=b[ao:so], nverts=nv)


def nodepath_write(d):
    models = d["models"]
    nm = len(models); nn = sum(len(m[1]) for m in models)
    mo = 0x48; no = mo + nm * 12; vo = no + nn * 0x14
    ao = vo + len(d["verts"]); so = ao + len(d["extra"])
    strings = bytearray()

    def text(s):
        o = so + len(strings)
        strings.extend(s.encode() + b"\0")
        strings.extend(bytes(-len(strings) % 4))
        return o
    model_table = bytearray(); node_table = bytearray(); at = no
    for name, rows in models:
        model_table += struct.pack("<3I", text(name), len(rows), at)
        for n, a, flags, v1, v2 in rows:
            node_table += struct.pack("<5I", text(n), a, flags, v1 + vo, v2 + ao); at += 0x14
    out = bytearray(d["head"]) + struct.pack("<10I", nm, nn, d["nverts"], len(strings), len(d["verts"]), mo, no, vo, ao, so)
    return bytes(out + model_table + node_table + d["verts"] + d["extra"] + strings)

# --- CGFX textures ------------------------------------------------------

def patricia(names):
    """the CGFX DICT nodes (reference bit, left, right) for names, root first"""
    names = [n.encode() for n in names]
    longest = max(len(n) for n in names)

    def bit(name, b):
        if name is None or b >> 3 >= len(name):
            return 0
        return (name[b >> 3] >> (b & 7)) & 1
    nodes = [[0xFFFFFFFF, 0, 0, None]]
    for name in names:
        b = longest * 8 - 1
        root = 0; cur = nodes[0][1]
        while nodes[root][0] > nodes[cur][0]:
            root = cur; cur = nodes[cur][2] if bit(name, nodes[cur][0]) else nodes[cur][1]
        while bit(nodes[cur][3], b) == bit(name, b):
            b -= 1
        root = 0; cur = nodes[0][1]
        while nodes[root][0] > nodes[cur][0] > b:
            root = cur; cur = nodes[cur][2] if bit(name, nodes[cur][0]) else nodes[cur][1]
        n = len(nodes); side = bit(name, b)
        nodes.append([b, cur if side else n, n if side else cur, name])
        if bit(name, nodes[root][0]):
            nodes[root][2] = n
        else:
            nodes[root][1] = n
    return [(r, left, right) for r, left, right, _ in nodes]


TXOB = 0x5C


def textures_read(c):
    """[[name, 0x5C-byte TXOB, pixels]] from a textures-only CGFX"""
    assert c[:4] == b"CGFX", "not CGFX"
    head = struct.unpack_from("<H", c, 6)[0]
    slot = head + 8 + 8
    count, rel = struct.unpack_from("<Ii", c, slot)
    d = slot + 4 + rel
    assert c[d:d + 4] == b"DICT"
    out = []
    for i in range(1, count + 1):
        e = d + 0xC + i * 0x10
        name_at = e + 8 + struct.unpack_from("<i", c, e + 8)[0]
        p = e + 12 + struct.unpack_from("<i", c, e + 12)[0]
        txob = c[p:p + TXOB]
        if struct.unpack_from("<I", txob, 0)[0] != 0x20000011:
            raise NotImplementedError("only 2D image textures (a cube map's TXOB is laid out differently)")
        size = struct.unpack_from("<I", txob, 0x44)[0]
        pixels_at = p + 0x48 + struct.unpack_from("<i", txob, 0x48)[0]
        out.append([c[name_at:c.index(b"\0", name_at)].decode(), txob, c[pixels_at:pixels_at + size]])
    return out


def textures_write(texs, revision=0x05000000):
    n = len(texs)
    data = 0x14; dct = data + 8 + 16 * 8; tx = dct + 0xC + (n + 1) * 0x10
    strs = tx + n * TXOB
    names = bytearray(); name_at = []
    for name, _, _ in texs:
        name_at.append(strs + len(names)); names += name.encode() + b"\0"
    imag = ((strs + len(names) + 8 + 0x7F) & ~0x7F) - 8
    pixels = bytearray(); pixels_at = []
    for _, _, px in texs:
        pixels += bytes(-(imag + 8 + len(pixels)) % 0x80)
        pixels_at.append(imag + 8 + len(pixels)); pixels += px
    out = bytearray(imag)
    out[data:data + 4] = b"DATA"; struct.pack_into("<I", out, data + 4, imag - data)
    struct.pack_into("<Ii", out, data + 16, n, dct - (data + 20))
    out[dct:dct + 4] = b"DICT"; struct.pack_into("<Ii", out, dct + 4, 0xC + (n + 1) * 0x10, n)
    for i, (r, left, right) in enumerate(patricia([t[0] for t in texs])):
        e = dct + 0xC + i * 0x10
        struct.pack_into("<IHH", out, e, r, left, right)
        if i:
            struct.pack_into("<ii", out, e + 8, name_at[i - 1] - (e + 8), tx + (i - 1) * TXOB - (e + 12))
    for i, (_, txob, px) in enumerate(texs):
        p = tx + i * TXOB; t = bytearray(txob)
        struct.pack_into("<i", t, 0xC, name_at[i] - (p + 0xC))
        struct.pack_into("<I", t, 0x44, len(px))
        struct.pack_into("<i", t, 0x48, pixels_at[i] - (p + 0x48))
        out[p:p + TXOB] = t
    out[strs:strs + len(names)] = names
    out += b"IMAG" + struct.pack("<I", 8 + len(pixels)) + pixels
    struct.pack_into("<4sHHIII", out, 0, b"CGFX", 0xFEFF, 0x14, revision, len(out), 2)
    return bytes(out)

# --- RomFS --------------------------------------------------------------

class RomFS:
    """files of an extracted RomFS folder, or of a decrypted CCI's RomFS"""
    def __init__(self, path):
        self.dir = path if os.path.isdir(path) else None
        self.files = {}
        if self.dir:
            return
        self.f = open(path, "rb")
        ncsd = self.f.read(0x200)
        assert ncsd[0x100:0x104] == b"NCSD", "not a folder or CCI"
        base = struct.unpack_from("<I", ncsd, 0x120)[0] * 0x200
        self.f.seek(base); ncch = self.f.read(0x200)
        assert ncch[0x18F] & 0x04, "the CCI is encrypted"
        romfs = base + struct.unpack_from("<I", ncch, 0x1B0)[0] * 0x200
        self.f.seek(romfs); ivfc = self.f.read(0x60)
        assert ivfc[:4] == b"IVFC"
        block = 1 << struct.unpack_from("<I", ivfc, 0x4C)[0]
        level3 = romfs + ((0x60 + struct.unpack_from("<I", ivfc, 8)[0] + block - 1) & ~(block - 1))
        self.f.seek(level3)
        _, _, _, dmo, dml, _, _, fmo, fml, fdo = struct.unpack("<10I", self.f.read(0x28))
        self.f.seek(level3 + dmo); dirs = self.f.read(dml)
        self.f.seek(level3 + fmo); files = self.f.read(fml)

        def walk(at, path):
            _, _, child, file, _, nl = struct.unpack_from("<6I", dirs, at)
            here = (path + "/" + dirs[at + 0x18:at + 0x18 + nl].decode("utf-16le")) if at else ""
            while file != 0xFFFFFFFF:
                _, sibling, off, size, _, fl = struct.unpack_from("<IIQQII", files, file)
                name = files[file + 0x20:file + 0x20 + fl].decode("utf-16le")
                self.files[(here + "/" + name).lstrip("/")] = (level3 + fdo + off, size)
                file = sibling
            while child != 0xFFFFFFFF:
                walk(child, here); child = struct.unpack_from("<I", dirs, child + 4)[0]
        walk(0, "")

    def names(self, prefix):
        if self.dir:
            root = os.path.join(self.dir, prefix)
            return sorted(prefix + n for n in os.listdir(root)) if os.path.isdir(root) else []
        return sorted(n for n in self.files if n.startswith(prefix))

    def read(self, name):
        if self.dir:
            with open(os.path.join(self.dir, name), "rb") as f:
                return f.read()
        off, size = self.files[name]
        self.f.seek(off)
        return self.f.read(size)

# --- menus --------------------------------------------------------------

def menu_read(zrc):
    """{part: {file name: bytes}} for an LZ11 menu archive, parts in archive order"""
    outer = darc_read(lz11_decompress(zrc))
    menu = {}
    for path, blob in outer.items():
        part = path.split("/")[-1][:-4]
        menu[part] = {k.split("/")[-1]: v for k, v in darc_read(blob).items()}
    return menu


def menu_bytes(menu):
    inner = [(part + ".arc", darc_write(part, list(files.items()))) for part, files in menu.items()]
    return darc_write("menu", inner)


def check(romfs):
    bad = 0; seen = 0; skipped = 0
    for name in romfs.names("us/menu/"):
        if not name.endswith(".zrc"):
            continue
        raw = lz11_decompress(romfs.read(name))
        try:
            menu = menu_read(romfs.read(name))
        except AssertionError:
            continue
        seen += 1
        problems = []
        if menu_bytes(menu) != raw:
            problems.append("darc")
        for file, blob in menu.get("json", {}).items():
            if pslb_write(*pslb_read(blob)) != blob:
                problems.append("json/" + file)
        for file, blob in menu.get("bin", {}).items():
            if blob.startswith(b"NODE_PATH") and nodepath_write(nodepath_read(blob)) != blob:
                problems.append("bin/" + file)
        for file, blob in menu.get("bind", {}).items():
            try:
                texs = textures_read(blob)
            except NotImplementedError:
                skipped += 1
                continue
            if textures_write(texs, struct.unpack_from("<I", blob, 8)[0]) != blob:
                problems.append("bind/" + file)
        if problems:
            bad += 1
            print(name, "differs:", ", ".join(problems))
    print(f"{seen} menu archives, {bad} differ, {skipped} texture files with a cube map not rebuilt")
    return bad == 0


def body_name(entry):
    return next(p["bodyName_"] for p in entry["params_"] if "bodyName_" in p)


def rename(value, old, new):
    if isinstance(value, dict):
        return {k: rename(v, old, new) for k, v in value.items()}
    if isinstance(value, list):
        return [rename(v, old, new) for v in value]
    if isinstance(value, str):
        return value.replace(old, new)
    return value


def model_of(entries, body):
    entry = next(e for e in entries if body_name(e) == body)
    return next(f["name0"].split("__")[0] for p in entry["params_"] if "funcs_" in p
                for calls in p["funcs_"].values() for f in calls if "name0" in f)


def moved(blob, other, by):
    """blob with each float that differs from other's moved by `by` times
    the difference: two Rows of one Screen are the same model but for where
    they stand (bone translations and animation keys), so a Row can be put
    a fraction or a multiple of the way to another. Much smaller differences
    are how a label sits in its frame, which stays blob's (menu.rs)"""
    assert len(blob) == len(other), "the Rows' models differ in size"
    out = bytearray(blob)
    differing = []
    for o in range(0, len(blob) - 3, 4):
        a = struct.unpack_from("<f", blob, o)[0]; b = struct.unpack_from("<f", other, o)[0]
        if a != b and abs(a) < 1000 and abs(b) < 1000 and (a == 0 or abs(a) > 1e-6) and (b == 0 or abs(b) > 1e-6):
            differing.append((o, a, b - a))
    step = max((abs(d) for _, _, d in differing), default=0)
    small = [abs(d) for _, _, d in differing if abs(d) < step / 2]
    for o, a, d in differing:
        if abs(d) < step / 2:
            continue
        if any(abs(abs(d) + s - step) < 1e-3 for s in small):
            d = step if d > 0 else -step
        struct.pack_into("<f", out, o, a + by * d)
    return bytes(out)


TOP_FILES = 25  # mdl.arc files from 25 on are the top screen's


def add_row(menu, source, name, model, texture, help_label, toward=None, by=0.0):
    head, root = pslb_read(menu["json"]["00.json"])
    entries = root["menuParams_"]
    src = next(e for e in entries if body_name(e) == source)
    old_model = model_of(entries, source)
    toward_model = model_of(entries, toward) if toward else None
    assert len(old_model) == len(model), f"{model} must be as long as {old_model}"
    entry = rename(copy.deepcopy(src), old_model, model)
    for p in entry["params_"]:
        if "bodyName_" in p:
            p["bodyName_"] = name
    # Bodies, NODE_PATH models and model files go in one order, and a file
    # numbered 25 or more is a top-screen model: the copy goes after the
    # last model of its source's screen, at the same place in all three.
    nodes = nodepath_read(menu["bin"]["00.bin"])
    number = {m[0]: int(k.split(".")[0]) for k, v in menu["mdl"].items()
              for m in nodes["models"] if m[0].encode() + b"\0" in v}
    top = number[old_model] >= TOP_FILES
    screen = [n for n in number.values() if (n >= TOP_FILES) == top]
    file_number = max(screen) + 1
    assert file_number not in {int(k.split(".")[0]) for k in menu["mdl"]}, f"no free model file after {max(screen):02d}"
    assert top or file_number < TOP_FILES, "the bottom screen's model files are full"
    at = 1 + max(i for i, m in enumerate(nodes["models"]) if m[0] in number and number[m[0]] < file_number)
    entries.insert(1 + at, entry)

    control = entries[0]["params_"][0]
    if help_label:
        control["helpMes_"][name] = {"text_": help_label}
    elif source in control["helpMes_"]:
        control["helpMes_"][name] = copy.deepcopy(control["helpMes_"][source])
    links = control["selectIconParams_"]
    here = next(link for link in links if link["bodyName_"] == source)
    below = here.get("downBodyName_")
    here["downBodyName_"] = name
    new = {"bodyName_": name, "upBodyName_": source}
    if below:
        new["downBodyName_"] = below
        for link in links:
            if link["bodyName_"] == below and link.get("upBodyName_") == source:
                link["upBodyName_"] = name
    links.append(new)
    pictures = control.get("UpperBgBodyParams_", [])
    for pic in list(pictures):
        if pic["bodyName_"] == source:
            pictures.append({"bodyName_": name, "exclusiveBodyName_": pic["exclusiveBodyName_"]})
            break
    menu["json"]["00.json"] = pslb_write(head, root)

    # the model, drawing a texture of its own named like the source's atlas
    mdl_name, blob = next((k, v) for k, v in menu["mdl"].items() if old_model.encode() + b"\0" in v)
    texs = textures_read(menu["bind"]["00.bcres"])
    atlas = next(t for t in texs if t[0].encode() + b"\0" in blob and t[0].endswith("_Lang00000"))
    assert len(texture) == len(atlas[0]), f"{texture} must be as long as {atlas[0]}"
    if toward_model:
        other = next(v for v in menu["mdl"].values() if toward_model.encode() + b"\0" in v)
        # compare like with like: the other Row under the source's names
        blob = moved(blob, other.replace(toward_model.encode(), old_model.encode()), by)
    clone = blob.replace(old_model.encode(), model.encode()).replace(atlas[0].encode() + b"\0", texture.encode() + b"\0")
    menu["mdl"][f"{file_number:02d}.bcres"] = clone
    menu["mdl"] = dict(sorted(menu["mdl"].items()))
    texs.append([texture, atlas[1], atlas[2]])
    menu["bind"]["00.bcres"] = textures_write(texs, struct.unpack_from("<I", menu["bind"]["00.bcres"], 8)[0])

    src_model = next(m for m in nodes["models"] if m[0] == old_model)
    copied = [model, [[model if row[0] == old_model else row[0]] + row[1:] for row in copy.deepcopy(src_model[1])]]
    nodes["models"].insert(at, copied)
    menu["bin"]["00.bin"] = nodepath_write(nodes)
    return old_model, mdl_name


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("check"); c.add_argument("rom")
    a = sub.add_parser("add-row")
    a.add_argument("rom"); a.add_argument("mod")
    a.add_argument("--menu", default="190")
    a.add_argument("--source", default="guide")
    a.add_argument("--name", default="pcrow")
    a.add_argument("--model", default="MenOptionControlBt0010")
    a.add_argument("--texture", default="MenOptionPcRow000000000000")
    a.add_argument("--hint", dest="help_label", default=None)
    a.add_argument("--toward", help="another Row (body name) to place the copy relative to")
    a.add_argument("--by", type=float, default=0.0, help="0 stays on the source, 1 lands on --toward, 2 one step past it")
    args = ap.parse_args()
    romfs = RomFS(args.rom)
    if args.cmd == "check":
        sys.exit(0 if check(romfs) else 1)
    path = f"us/menu/{args.menu}.zrc"
    menu = menu_read(romfs.read(path))
    texture = args.texture.ljust(26, "0")
    old_model, mdl_name = add_row(menu, args.source, args.name, args.model, texture, args.help_label, args.toward, args.by)
    out = os.path.join(args.mod, "romfs", path)
    os.makedirs(os.path.dirname(out), exist_ok=True)
    with open(out, "wb") as f:
        f.write(lz11_compress(menu_bytes(menu)))
    print(f"{path}: {args.name} copies {args.source} ({old_model}, {mdl_name}) as {args.model}, texture {texture} -> {out}")


if __name__ == "__main__":
    main()
