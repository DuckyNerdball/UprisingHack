"""Check APK contents, then emulate only the synthetic ARM64 test program."""
import hashlib
import io
from pathlib import Path
import struct
import sys
import zipfile

from elftools.elf.elffile import ELFFile
from unicorn import Uc, UC_ARCH_ARM64, UC_MODE_ARM, UC_HOOK_CODE
from unicorn.arm64_const import (
    UC_ARM64_REG_LR, UC_ARM64_REG_PC, UC_ARM64_REG_SP,
    UC_ARM64_REG_X0, UC_ARM64_REG_X1, UC_ARM64_REG_X2,
)

# --check-game verifies the packaged ABI and digest without executing game code.
game = len(sys.argv) == 4 and sys.argv[2] == "--check-game"
private = game or len(sys.argv) == 3
with zipfile.ZipFile(sys.argv[1]) as apk:
    abi = "x86_64" if "lib/x86_64/libuprising_android.so" in apk.namelist() else "arm64-v8a"
    machine = {"x86_64": "EM_X86_64", "arm64-v8a": "EM_AARCH64"}[abi]
    runtime = ELFFile(io.BytesIO(apk.read(f"lib/{abi}/libuprising_android.so")))
    assert runtime["e_machine"] == machine
    marker, = runtime.get_section_by_name(".dynsym").get_symbol_by_name("UPRISING_DUMP_SHA256")
    section = runtime.get_section(marker["st_shndx"])
    offset = marker["st_value"] - section["sh_addr"]
    expected = bytes(64)
    local = f"lib/{abi}/libuprising_code.so"
    assert (local in apk.namelist()) == private
    if private:
        digest = hashlib.sha256()
        with Path(sys.argv[-1]).open("rb") as source:
            for block in iter(lambda: source.read(1024 * 1024), b""):
                digest.update(block)
        expected = digest.hexdigest().encode()
    assert section.data()[offset:offset + 64] == expected
    elf = ELFFile(io.BytesIO(apk.read(local if private else "lib/arm64-v8a/libuprising_sample.so")))
assert elf["e_machine"] == machine
if game:
    exports = elf.get_section_by_name(".dynsym")
    for name in ("recomp_abi", "recomp_entry_count", "recomp_entries", "recomp_origins"):
        assert exports.get_symbol_by_name(name), name
    for segment in elf.iter_segments(type="PT_LOAD"):
        assert segment["p_align"] >= 16384
    print(f"Verified {abi} runtime, dump SHA-256, code exports and 16 KB alignment")
    sys.exit(0)
assert abi == "arm64-v8a"
base, stack, memset, stop = 0x100000, 0x300000, 0x400000, 0x400004
cpu = Uc(UC_ARCH_ARM64, UC_MODE_ARM)
cpu.mem_map(base, 0x100000)
cpu.mem_map(stack, 0x10000)
cpu.mem_map(memset, 0x1000)
for segment in elf.iter_segments(type="PT_LOAD"):
    cpu.mem_write(base + segment["p_vaddr"], segment.data())

symbols = elf.get_section_by_name(".dynsym")
for section in [".rela.dyn", ".rela.plt"]:
    for rel in elf.get_section_by_name(section).iter_relocations():
        symbol = symbols.get_symbol(rel["r_info_sym"])
        if rel["r_info_type"] == 1027:  # R_AARCH64_RELATIVE
            address = base + rel["r_addend"]
        elif rel["r_info_type"] == 1025:  # R_AARCH64_GLOB_DAT
            address = base + symbol["st_value"] + rel["r_addend"]
        elif symbol.name == "memset":
            address = memset
        else:
            continue  # Unused Android runtime imports stay unmapped.
        cpu.mem_write(base + rel["r_offset"], struct.pack("<Q", address))


def zero_context(uc, address, size, data):
    count = uc.reg_read(UC_ARM64_REG_X2)
    assert count < 0x10000 and uc.reg_read(UC_ARM64_REG_X1) == 0
    uc.mem_write(uc.reg_read(UC_ARM64_REG_X0), bytes(count))
    uc.reg_write(UC_ARM64_REG_PC, uc.reg_read(UC_ARM64_REG_LR))


cpu.hook_add(UC_HOOK_CODE, zero_context, begin=memset, end=memset)
cpu.reg_write(UC_ARM64_REG_SP, stack + 0x10000)
cpu.reg_write(UC_ARM64_REG_LR, stop)
if private:
    entries, = symbols.get_symbol_by_name("recomp_entries")
    pc, address = struct.unpack("<I4xQ", cpu.mem_read(base + entries["st_value"], 16))
    assert pc == 0x100000
    # ABI 9 Context starts with 16 registers, eight flag bytes and the budget.
    cpu.mem_write(stack, struct.pack("<14I2I8xi", *([0] * 14), 0x200000, pc, 10))
    cpu.reg_write(UC_ARM64_REG_X0, stack)
else:
    entry, = symbols.get_symbol_by_name("Java_io_github_patricksmill_uprising_MainActivity_runSample")
    address = base + entry["st_value"]
cpu.emu_start(address, stop, count=10000)
assert cpu.reg_read(UC_ARM64_REG_PC) == stop
if private:
    assert cpu.reg_read(UC_ARM64_REG_X0) == 0x200000
    assert struct.unpack("<I", cpu.mem_read(stack, 4))[0] == 42
    assert struct.unpack("<i", cpu.mem_read(stack + 72, 4))[0] == 8
else:
    assert cpu.reg_read(UC_ARM64_REG_X0) == 42
print("Recompiled ARM sample returned 42 from the packaged ARM64 library")
