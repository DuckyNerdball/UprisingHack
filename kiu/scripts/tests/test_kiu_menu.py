"""kiu_menu's archive formats round-trip; with KIU_ROM set (a decrypted CCI
or an extracted RomFS folder), every menu archive of the dump rebuilds
byte for byte."""
import os
from pathlib import Path
import random
import struct
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import kiu_menu as k  # noqa: E402


def lookup(nodes, names, name):
    """walks a CGFX DICT the way the game does; the entry index or None"""
    def bit(b):
        n = name.encode()
        return (n[b >> 3] >> (b & 7)) & 1 if b >> 3 < len(n) else 0
    prev, cur = 0, nodes[0][1]
    while nodes[cur][0] < nodes[prev][0]:
        prev, cur = cur, nodes[cur][2] if bit(nodes[cur][0]) else nodes[cur][1]
    return cur if cur and names[cur - 1] == name else None


class Formats(unittest.TestCase):
    def test_lz11(self):
        rng = random.Random(1)
        for data in [b"", b"a", bytes(5000), bytes(rng.randrange(4) for _ in range(70000)), os.urandom(3000)]:
            self.assertEqual(k.lz11_decompress(k.lz11_compress(data)), data)

    def test_darc(self):
        files = [("00.bcres", b"x" * 100), ("01.bcres", b"y"), ("40.bcres", b"")]
        blob = k.darc_write("mdl", files)
        self.assertEqual(k.darc_read(blob), {"mdl/" + n: d for n, d in files})
        self.assertEqual(k.darc_write("mdl", files), blob)

    def test_pslb(self):
        value = {"menuID_": "MENUID_X", "list": [1, -2, k.F32(0x3F800000), True, False, {"a": "b"}], "f": 0.5}
        head = b"PSLB" + bytes(12)
        blob = k.pslb_write(head, value)
        again = k.pslb_read(blob)
        self.assertEqual(again, (head, value))
        self.assertEqual(k.pslb_write(*again), blob)

    def test_patricia_finds_every_name(self):
        names = ["MenCmnBack0002", "MenCmnBg03", "MenOptionSousaBt_Lang00000", "MenOptionPcRow000000000000", "stone", "stoneR"]
        nodes = k.patricia(names)
        for i, name in enumerate(names):
            self.assertEqual(lookup(nodes, names, name), i + 1)
        self.assertIsNone(lookup(nodes, names, "missing"))

    def test_textures(self):
        txob = bytearray(k.TXOB)
        struct.pack_into("<I", txob, 0, 0x20000011)
        txob[4:8] = b"TXOB"
        texs = [["one", bytes(txob), b"\1" * 0x100], ["two", bytes(txob), b"\2" * 0x80]]
        blob = k.textures_write(texs)
        back = k.textures_read(blob)
        self.assertEqual([(n, p) for n, _, p in back], [("one", b"\1" * 0x100), ("two", b"\2" * 0x80)])
        self.assertEqual(k.textures_write(back), blob)

    def test_nodepath(self):
        d = dict(head=b"NODE_PATH_DATA_\0" + bytes(16), nverts=4,
                 models=[["ModelA", [["ModelA", 0, 0, 0, 0], ["NN_B0001", 0, 4, 0x30, 0]]], ["ModelB", [["ModelB", 2, 0, 0, 0x34]]]],
                 verts=bytes(0x60), extra=bytes(0x68))
        blob = k.nodepath_write(d)
        self.assertEqual(k.nodepath_write(k.nodepath_read(blob)), blob)
        self.assertEqual(k.nodepath_read(blob)["models"], d["models"])


@unittest.skipUnless(os.environ.get("KIU_ROM"), "set KIU_ROM to a decrypted CCI or RomFS folder")
class Dump(unittest.TestCase):
    def test_every_menu_rebuilds(self):
        self.assertTrue(k.check(k.RomFS(os.environ["KIU_ROM"])))

    def test_add_row(self):
        romfs = k.RomFS(os.environ["KIU_ROM"])
        menu = k.menu_read(romfs.read("us/menu/190.zrc"))
        k.add_row(menu, "guide", "pcrow", "MenOptionControlBt0010", "MenOptionPcRow000000000000", None)
        again = k.menu_read(k.lz11_compress(k.menu_bytes(menu)))
        _, root = k.pslb_read(again["json"]["00.json"])
        self.assertIn("pcrow", [k.body_name(e) for e in root["menuParams_"]])
        self.assertIn("MenOptionControlBt0010", [m[0] for m in k.nodepath_read(again["bin"]["00.bin"])["models"]])
        self.assertIn("MenOptionPcRow000000000000", [t[0] for t in k.textures_read(again["bind"]["00.bcres"])])


if __name__ == "__main__":
    unittest.main()
