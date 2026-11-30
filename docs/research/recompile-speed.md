# Recompile speed: how other static recomps build, rebuild and mod

Research note, 2026-11-30. Question: how do the fastest and most mature static recompilation projects handle
(a) compile time of the generated code, (b) incremental rebuilds, and (c) code mods without recompiling the whole game?
How does UprisingHack compare? It recompiles on the player's machine and takes about an hour on a 4-thread CPU
([issue #28](https://github.com/patricksmill/UprisingHack/issues/28) reports "about 90 minutes" on an i5 7400).

**How to read the citations.** Source links are pinned to the commit that was read, and line anchors point at the
code. **Verified** means the claim was checked in the code or build files. **Asserted** means only a README, doc, PR
body or issue says it, and nothing in the repo measures or enforces it. Pinned commits:

| Repo | Commit |
| --- | --- |
| N64Recomp/N64Recomp | `598ce20` |
| N64Recomp/N64ModernRuntime | `e4342ae` |
| Zelda64Recomp/Zelda64Recomp | `b65c482` |
| hedge-dev/XenonRecomp | `ddd128b` |
| hedge-dev/UnleashedRecomp | `4d0ca15` |
| rexglue/rexglue-sdk | `880528c` |
| ran-j/PS2Recomp | `ccc1655` |
| peiikai/LASRecomp | `7685039` |
| TGP482/XboxXBERecomp | `4a07436` |
| n0madic/Resistance3-recomp | `79b95ec` |
| Zexyen/Witch-Time | `03048b0` |
| OpenSmash-Ultimate/ssbu-recomp | `73b0923` |
| Producdevity/gc-recomp | `b6f9530` |

## Summary

- **The mature projects don't solve player-side compile time because they don't have it.** Zelda64Recomp and
  Unleashed Recompiled ship prebuilt executables with the game code compiled in, and leave out only the assets. Their
  CI pulls the game binary from a private repository and uses ccache. None of them publishes build times.
- **N64Recomp's mod system is the reference design for changing code without rebuilding the base.** A mod is MIPS
  code. At load time it is recompiled to native code with sljit (the "live recompiler"). The runtime then overwrites
  the entry of each replaced native function with an absolute jump to the new code. Hooks work by regenerating only
  the hooked base functions, from ROM bytes, with the hook calls inserted.
- **Projects that compile on the player's machine (all from 2026) have converged on a common toolkit:**
  - a bundled clang/lld (or `zig cc`);
  - `-O1` for game code;
  - file cuts that stay put across changes;
  - an object cache keyed by content hash (source + flags + compiler + headers);
  - resumable builds;
  - biggest-file-first scheduling;
  - special handling for giant functions.
- **LASRecomp is the closest analogue** to UprisingHack and has all of the above in one place.
- **Local measurement on our biggest file (`code109.c`, 4.3 MB):** clang is slower than gcc on it, not faster.
  CodeGen Prepare alone takes 74% of clang's time. Taking only the one 98,772-line function out of the optimiser
  (`optnone`) makes the file compile in 28 s instead of 322 s with clang `-O2`, and in 51 s instead of 240 s with gcc
  `-O2`. The 32 functions over 20,000 lines, not the compiler, decide the long tail of our build.

## UprisingHack today (given, not re-derived)

- **What gets built:** 3dsrecomp generates C on the player's machine from their ROM, and the player's compiler builds
  it into a DLL. The compiler is MinGW gcc first on Windows, or clang / zig cc. The output is 526 `.c` files totalling
  about 678 MB, plus a 25.6 MB `entries.c`. Flags: `-O2 -ffp-contract=off -fno-math-errno`.
- **How files are cut:** files are filled in order, with a new file every 5,000 instructions. One changed function
  therefore shifts every later file.
- **No cache:** there is no object cache, and every recompile rebuilds every file.
- **Typical file times:** a 1.2 MB file takes 9.3 s with gcc `-O2`, 4.3 s with gcc `-O1` and 3.7 s with clang `-O2`.
- **Biggest file:** the 4.3 MB file takes about 115–124 s with gcc `-O2`. One 98,772-line function dominates it.
- **Interpreter fallback:** the runtime hashes each function's source bytes. A changed function goes stale and falls
  back to the interpreter, so a recompile affects performance, not correctness.
- **No precompiled code:** the game's code is never distributed. The player supplies the ROM.

Measured for this note, from the local generated tree (`~/.cache/3dsrecomp/0004000000030100/`):

| Generated tree | Value |
| --- | --- |
| Functions | 48,175 |
| Total lines | 20.6 M |
| Functions over 5,000 lines | 205 (2.59 M lines, 12.5% of all lines) |
| Functions over 20,000 lines | 32 (1.33 M lines) |
| Functions over 50,000 lines | 7 |

The biggest functions:

| Function | Lines | File |
| --- | --- | --- |
| `f_0037459C` | 98,772 | `code109.c` |
| `f_0044C424` | 85,699 | `code140.c` |
| `f_00522C28` | 76,892 | `code175.c` |
| `f_004F10CC` | 58,244 | `code167.c` |

## Project by project

### N64Recomp, N64ModernRuntime, Zelda64Recomp

**Who compiles: the developer.** The README says "prebuilt binaries (which do not contain game assets) can be found
in the Releases section" and that the repo "and its releases do not contain game assets"
([README L10](https://github.com/Zelda64Recomp/Zelda64Recomp/blob/b65c482ed672258eb684ab94a4e8c8aa662615ee/README.md?plain=1#L10),
[L141](https://github.com/Zelda64Recomp/Zelda64Recomp/blob/b65c482ed672258eb684ab94a4e8c8aa662615ee/README.md?plain=1#L141)).
So the compiled game code ships, and only assets are left out (asserted). Verified in CI:

- the workflow clones a private repo through the secret `ZRE_REPO_WITH_PAT` (presumably the ROM);
- it runs `./N64Recomp us.rev1.toml`;
- it builds with clang-17 under Ninja, with `ccache-action` keyed on the N64Recomp commit.

See [validate.yml L47-L91](https://github.com/Zelda64Recomp/Zelda64Recomp/blob/b65c482ed672258eb684ab94a4e8c8aa662615ee/.github/workflows/validate.yml#L47-L91).

**Compiler and flags (verified).** The `RecompiledFuncs` static library adds only `-fno-strict-aliasing` and warning
switches. Optimisation comes from `CMAKE_BUILD_TYPE` (Release)
([CMakeLists.txt L68-L88](https://github.com/Zelda64Recomp/Zelda64Recomp/blob/b65c482ed672258eb684ab94a4e8c8aa662615ee/CMakeLists.txt#L68-L88)).
BUILDING.md recommends clang with `-DCMAKE_BUILD_TYPE=Release`
([BUILDING.md L68](https://github.com/Zelda64Recomp/Zelda64Recomp/blob/b65c482ed672258eb684ab94a4e8c8aa662615ee/BUILDING.md?plain=1#L68)).
Every generated function is marked `RECOMP_FUNC`, which turns off inter-procedural optimisation so that functions can
be interposed at runtime. On clang that is `extern inline __attribute__((weak,noinline))`. On gcc it is
`__attribute__((noipa, optimize("rounding-math")))`
([recomp.h L10-L34](https://github.com/N64Recomp/N64Recomp/blob/598ce2080004a5672d604dceadbda436045307b7/include/recomp.h#L10-L34)).
[PR #88](https://github.com/N64Recomp/N64Recomp/pull/88) explains the reason: interposition "will be used for runtime
patches".

**How output is split (verified).**

- **Default:** `functions_per_output_file` defaults to 50
  ([config.cpp L435-L445](https://github.com/N64Recomp/N64Recomp/blob/598ce2080004a5672d604dceadbda436045307b7/src/config.cpp#L435-L445)).
  Files are `funcs_<n>.c`, filled in function-index order, with a new one after every 50 functions
  ([main.cpp L613-L660](https://github.com/N64Recomp/N64Recomp/blob/598ce2080004a5672d604dceadbda436045307b7/src/main.cpp#L613-L660),
  [L772-L783](https://github.com/N64Recomp/N64Recomp/blob/598ce2080004a5672d604dceadbda436045307b7/src/main.cpp#L772-L783)).
  Like ours, an inserted or removed function shifts every later file. These files are always rewritten.
- **`functions_per_output_file = 1`:** each function goes to `<name>.c`. The writer writes to a `.tmp` file, compares
  it byte for byte with the existing file, and keeps the old file (and its mtime) when they are identical
  ([main.cpp L91-L148](https://github.com/N64Recomp/N64Recomp/blob/598ce2080004a5672d604dceadbda436045307b7/src/main.cpp#L91-L148)).
  This layout is stable and incremental. The cost is one file per function, which
  [PR #88](https://github.com/N64Recomp/N64Recomp/pull/88) moved away from because of "filesystem overhead".
- **Measured build times:** none published. None were found in the README, the PRs or the workflows.

**Incremental patches (verified + asserted).** The base project's own patches are C compiled to a MIPS ELF. N64Recomp
recompiles that ELF in `single_file_output` mode into one `patches.c`, built as its own `PatchesLib`
([patches.toml](https://github.com/Zelda64Recomp/Zelda64Recomp/blob/b65c482ed672258eb684ab94a4e8c8aa662615ee/patches.toml),
[CMakeLists.txt L90-L147](https://github.com/Zelda64Recomp/Zelda64Recomp/blob/b65c482ed672258eb684ab94a4e8c8aa662615ee/CMakeLists.txt#L90-L147)).
The README describes the original trick: link the patch objects before the static library of the base output, so
the linker takes the patched symbols first. It "saves a tremendous amount of time while iterating on patches"
([N64Recomp README L36-L41](https://github.com/N64Recomp/N64Recomp/blob/598ce2080004a5672d604dceadbda436045307b7/README.md?plain=1#L36-L41)).
Today the patches are registered at runtime from the patch binary instead
([register_patches.cpp](https://github.com/Zelda64Recomp/Zelda64Recomp/blob/b65c482ed672258eb684ab94a4e8c8aa662615ee/src/main/register_patches.cpp)).

**Mods without rebuilding the base (verified).**

- **What a mod is:** an `.nrm` file is a zip holding `mod_binary.bin` (MIPS code) and `mod_syms.bin`. RecompModTool
  produces it from a mod ELF
  ([RecompModTool/main.cpp L21-L22](https://github.com/N64Recomp/N64Recomp/blob/598ce2080004a5672d604dceadbda436045307b7/RecompModTool/main.cpp#L21-L22),
  [mod_manifest.cpp L21-L72](https://github.com/N64Recomp/N64ModernRuntime/blob/e4342ae030a9d94aa97a81aafd3368ed7daa74df/librecomp/src/mod_manifest.cpp#L21-L72)).
- **Load-time compile:** the runtime recompiles the mod with the "live recompiler", which is a second N64Recomp
  backend that emits machine code through [sljit](https://github.com/zherczeg/sljit)
  ([live_generator.cpp](https://github.com/N64Recomp/N64Recomp/blob/598ce2080004a5672d604dceadbda436045307b7/LiveRecomp/live_generator.cpp),
  [mods.cpp L479-L524](https://github.com/N64Recomp/N64ModernRuntime/blob/e4342ae030a9d94aa97a81aafd3368ed7daa74df/librecomp/src/mods.cpp#L479-L524)).
  [PR #114](https://github.com/N64Recomp/N64Recomp/pull/114) says "performance is expected to be slower than the C
  recompiler" but fast enough (asserted, no numbers). It also gives the reason for the design: modders ship no
  platform binaries, and recompiler bug fixes reach old mods.
- **Offline mods are for development only:** an `.offline.nrm` mod loads a prebuilt DLL instead. The comment says it
  "isn't meant to be used by end users", and such mods cannot be hooked
  ([mods.cpp L2376-L2392](https://github.com/N64Recomp/N64ModernRuntime/blob/e4342ae030a9d94aa97a81aafd3368ed7daa74df/librecomp/src/mods.cpp#L2376-L2392)).
- **Replacing a function:** `patch_func` unprotects the native function's entry. On x86-64 it writes
  `movabs rax, <new>; jmp rax`; on ARM64 it writes `ldr x2, #8; br x2; .quad <new>`. The replaced bytes are saved so
  the patch can be undone on unload
  ([mods.cpp L558-L600](https://github.com/N64Recomp/N64ModernRuntime/blob/e4342ae030a9d94aa97a81aafd3368ed7daa74df/librecomp/src/mods.cpp#L558-L600),
  [L2630-L2655](https://github.com/N64Recomp/N64ModernRuntime/blob/e4342ae030a9d94aa97a81aafd3368ed7daa74df/librecomp/src/mods.cpp#L2630-L2655)).
  Callers inside the base library keep calling the original symbol, and the detour catches them.
- **Hooks:** for each hooked base function, the runtime builds a "regenerated list" of the function's ROM range and
  relocations. It runs the live recompiler on just those functions, with entry and return hook calls inserted and
  `use_lookup_for_all_function_calls = true`, then detours the native originals to the regenerated copies
  ([mods.cpp L1309-L1335](https://github.com/N64Recomp/N64ModernRuntime/blob/e4342ae030a9d94aa97a81aafd3368ed7daa74df/librecomp/src/mods.cpp#L1309-L1335),
  [L1912-L2072](https://github.com/N64Recomp/N64ModernRuntime/blob/e4342ae030a9d94aa97a81aafd3368ed7daa74df/librecomp/src/mods.cpp#L1912-L2072)).
  A function with ROM size 0 (natively reimplemented) can't be hooked
  ([L1937-L1947](https://github.com/N64Recomp/N64ModernRuntime/blob/e4342ae030a9d94aa97a81aafd3368ed7daa74df/librecomp/src/mods.cpp#L1937-L1947)).
- **Indirect calls:** they go through `get_function(addr)`, an `unordered_map` from vram to function pointer
  ([overlays.cpp L39](https://github.com/N64Recomp/N64ModernRuntime/blob/e4342ae030a9d94aa97a81aafd3368ed7daa74df/librecomp/src/overlays.cpp#L39),
  [L368-L375](https://github.com/N64Recomp/N64ModernRuntime/blob/e4342ae030a9d94aa97a81aafd3368ed7daa74df/librecomp/src/overlays.cpp#L368-L375)).
- **Conflict rules** ([modding docs](https://hackmd.io/fMDiGEJ9TBSjomuZZOgzNg), asserted, partly visible in
  `ModConflict` / `BaseRecompConflict` in mods.cpp):
  - two mods replacing one function are incompatible;
  - replacing a function the base recomp patched fails to load;
  - any number of mods may hook the same function.

### XenonRecomp, Unleashed Recompiled

**Who compiles: the developer.** Players download a release and supply the game files to its installer
([README L77-L79](https://github.com/hedge-dev/UnleashedRecomp/blob/4d0ca156021e67ff9412d0ec3c1beb34bcee5b8a/README.md?plain=1#L77-L79),
asserted). CI checks the game files out of a private repo (`ASSET_REPO`) and uses ccache
([validate.yml L34-L65](https://github.com/hedge-dev/UnleashedRecomp/blob/4d0ca156021e67ff9412d0ec3c1beb34bcee5b8a/.github/workflows/validate.yml#L34-L65),
verified).

**Compiler and flags (verified).**

- **clang only:** the README says compilers other than Clang "are not recommended, including for recompilation
  output" ([XenonRecomp README L254](https://github.com/hedge-dev/XenonRecomp/blob/ddd128bcca99fe8bfbb99bea583c972351fa6ace/README.md?plain=1#L254)).
- **Presets:** clang-cl and lld-link on Windows. Release presets turn on `CMAKE_INTERPROCEDURAL_OPTIMIZATION` (LTO)
  ([CMakePresets.json L58](https://github.com/hedge-dev/UnleashedRecomp/blob/4d0ca156021e67ff9412d0ec3c1beb34bcee5b8a/CMakePresets.json#L58)).
- **Generated code flags:** `-fno-strict-aliasing` and `-ffp-model=strict`.
- **Precompiled header:** the generated declarations header `ppc_recomp_shared.h` is a PCH
  ([UnleashedRecompLib/CMakeLists.txt L3-L11](https://github.com/hedge-dev/UnleashedRecomp/blob/4d0ca156021e67ff9412d0ec3c1beb34bcee5b8a/UnleashedRecompLib/CMakeLists.txt#L3-L11),
  [L86](https://github.com/hedge-dev/UnleashedRecomp/blob/4d0ca156021e67ff9412d0ec3c1beb34bcee5b8a/UnleashedRecompLib/CMakeLists.txt#L86)).
- **Build-time advice:** the docs recommend RelWithDebInfo "for faster compile times" and warn that "the initial
  compilation may take a while"
  ([BUILDING.md L73-L80](https://github.com/hedge-dev/UnleashedRecomp/blob/4d0ca156021e67ff9412d0ec3c1beb34bcee5b8a/docs/BUILDING.md?plain=1#L73-L80)).
  No numbers are published.

**How output is split (verified).**

- **Fixed cut:** a new `ppc_recomp.<n>.cpp` every 256 functions, in function order
  ([recompiler.cpp L2605-L2619](https://github.com/hedge-dev/XenonRecomp/blob/ddd128bcca99fe8bfbb99bea583c972351fa6ace/XenonRecomp/recompiler.cpp#L2605-L2619)).
  Unleashed hard-codes 261 of them in CMake
  ([L24-L26](https://github.com/hedge-dev/UnleashedRecomp/blob/4d0ca156021e67ff9412d0ec3c1beb34bcee5b8a/UnleashedRecompLib/CMakeLists.txt#L24-L26)).
- **Unchanged files keep their mtime:** before writing, XenonRecomp compares the new text with the existing file
  (size, then XXH3-128) and skips the write when they match. The comment says this is "to not trigger recompilation"
  ([L2622-L2667](https://github.com/hedge-dev/XenonRecomp/blob/ddd128bcca99fe8bfbb99bea583c972351fa6ace/XenonRecomp/recompiler.cpp#L2622-L2667)).
  An added function still shifts later files, as in ours.

**Mods and patches (verified).**

- **Weak-symbol overrides:** each function is emitted as `__imp__sub_X` plus a weak alias `sub_X`, so a strong
  `PPC_FUNC(sub_X)` in the project overrides it at link time and can still call the original
  ([recompiler.cpp L2385-L2388](https://github.com/hedge-dev/XenonRecomp/blob/ddd128bcca99fe8bfbb99bea583c972351fa6ace/XenonRecomp/recompiler.cpp#L2385-L2388),
  [ppc_context.h L27-L30](https://github.com/hedge-dev/XenonRecomp/blob/ddd128bcca99fe8bfbb99bea583c972351fa6ace/XenonUtils/ppc_context.h#L27-L30)).
- **Mid-asm hooks:** these are calls the recompiler inserts at configured addresses, with options to return or jump
  afterwards ([README L207-L236](https://github.com/hedge-dev/XenonRecomp/blob/ddd128bcca99fe8bfbb99bea583c972351fa6ace/README.md?plain=1#L207-L236),
  [recompiler.cpp L436-L448](https://github.com/hedge-dev/XenonRecomp/blob/ddd128bcca99fe8bfbb99bea583c972351fa6ace/XenonRecomp/recompiler.cpp#L436-L448)).
  Unleashed's `SWA.toml` has 191 `midasm_hook` lines, and its sources hold 90 `PPC_FUNC_IMPL` overrides (counted at
  the pinned commit).
- **No player code mods:** all of the above is resolved at link time and needs a rebuild. Players get no code mods.
  The README says "code modding is currently not possible", because "everyone can build and fork Unleashed
  Recompiled on their own, which makes the method of targeting a single executable essentially impossible"
  ([README L218](https://github.com/hedge-dev/UnleashedRecomp/blob/4d0ca156021e67ff9412d0ec3c1beb34bcee5b8a/README.md?plain=1#L218),
  [L238-L244](https://github.com/hedge-dev/UnleashedRecomp/blob/4d0ca156021e67ff9412d0ec3c1beb34bcee5b8a/README.md?plain=1#L238-L244)).

### rexglue-sdk (XenonRecomp lineage)

**Stable partitioning (verified).** `OutputPartition` pins each guest function to an output file by address, in a
sidecar `codegen.partition.json`:

- the file count persists, so "growth alone does not reshuffle files";
- new functions go to the bucket with the fewest bytes;
- each bucket is sorted by address;
- only a changed byte budget repartitions from scratch.

See [output_partition.h L36-L60](https://github.com/rexglue/rexglue-sdk/blob/880528c898c3b2ba5feb6d8869a5f53112fd1f95/src/codegen/output_partition.h#L36-L60)
and [output_partition.cpp L91-L139](https://github.com/rexglue/rexglue-sdk/blob/880528c898c3b2ba5feb6d8869a5f53112fd1f95/src/codegen/output_partition.cpp#L91-L139).
The default budget is 1 MiB of source per file
([codegen_context.h L41](https://github.com/rexglue/rexglue-sdk/blob/880528c898c3b2ba5feb6d8869a5f53112fd1f95/src/codegen/codegen_context.h#L41)),
and a function bigger than the budget only warns
([codegen_writer.cpp L368-L371](https://github.com/rexglue/rexglue-sdk/blob/880528c898c3b2ba5feb6d8869a5f53112fd1f95/src/codegen/codegen_writer.cpp#L368-L371)).
Unchanged files are not rewritten and keep their mtime, and tests cover this
([codegen_writer_test.cpp L143-L171](https://github.com/rexglue/rexglue-sdk/blob/880528c898c3b2ba5feb6d8869a5f53112fd1f95/tests/unit/codegen/codegen_writer_test.cpp#L143-L171)).

**Optimisation levels (verified).** The optimisation level of generated code is its own CMake setting
(`REXGLUE_RECOMP_OPTIMIZATION`, O0 to O3). Debug builds default to O1
([rexglue_recomp_options.cmake L9-L95](https://github.com/rexglue/rexglue-sdk/blob/880528c898c3b2ba5feb6d8869a5f53112fd1f95/cmake/rexglue_recomp_options.cmake#L9-L95)).

### PS2Recomp

- **Who compiles:** the developer (README build instructions; not a player flow).
- **Output layout:** one file per function, named by symbol and address (`<name>_0x<addr>.cpp`, stable), or one
  combined file
  ([ps2_recompiler.cpp L1453-L1455](https://github.com/ran-j/PS2Recomp/blob/ccc1655f4fe015b1615eb1a5d63e15acf6d69561/ps2xRecomp/src/lib/ps2_recompiler.cpp#L1453-L1455),
  [L2425-L2446](https://github.com/ran-j/PS2Recomp/blob/ccc1655f4fe015b1615eb1a5d63e15acf6d69561/ps2xRecomp/src/lib/ps2_recompiler.cpp#L2425-L2446)).
- **Writes:** files are always rewritten, with no skip when unchanged
  ([L2389-L2401](https://github.com/ran-j/PS2Recomp/blob/ccc1655f4fe015b1615eb1a5d63e15acf6d69561/ps2xRecomp/src/lib/ps2_recompiler.cpp#L2389-L2401)).
- **Build speed-ups:** CMake turns on sccache by default (a content-hash cache, so rewritten-but-identical files still
  hit). It also uses a unity build with batches of 32 and a PCH of the runtime and generated headers
  ([ps2xRuntime/CMakeLists.txt L8-L32](https://github.com/ran-j/PS2Recomp/blob/ccc1655f4fe015b1615eb1a5d63e15acf6d69561/ps2xRuntime/CMakeLists.txt#L8-L32),
  [L467-L494](https://github.com/ran-j/PS2Recomp/blob/ccc1655f4fe015b1615eb1a5d63e15acf6d69561/ps2xRuntime/CMakeLists.txt#L467-L494)).
- **LTO:** Release turns on LTO, but iteration builds can turn it off: "ThinLTO over thousands of generated functions
  needs many GB per link"
  ([ReleaseMode.cmake L37-L48](https://github.com/ran-j/PS2Recomp/blob/ccc1655f4fe015b1615eb1a5d63e15acf6d69561/ps2xRuntime/cmake/ReleaseMode.cmake#L37-L48)).

### Projects that compile on the player's machine

All of the projects below ship no game code and build it from the player's dump. Most of them are recent and
unofficial. Treat their claims as one data point each.

**LASRecomp** (Link's Awakening, Switch) is the closest match to UprisingHack:

- **Who compiles:** "Release builds hold none of the game's code: the start screen builds it on each player's
  machine", using a bundled `zig cc`
  ([README L164-L167](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/README.md?plain=1#L164-L167)).
- **Flags (verified):** `-O1 -g0 -fno-strict-aliasing -fvisibility=hidden -mllvm -disable-licm-promotion`.
  The Makefile comment measures LICM on the files that hold one giant function: "12 and 11 minutes at -O1 on a Steam
  Deck, 33 and 56 s without the promotion"
  ([Makefile L72-L76](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/Makefile#L72-L76),
  [gamebuild.c L28-L29](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/runtime/gamebuild.c#L28-L29)).
  This was measured by the author on their own code. See the local measurement below: it does not carry over to ours.
- **Stable cuts (verified):** file boundaries are saved per module build ID in `tools/chunk_bounds.py`. "With cuts
  that stay put, a change to one function changes only its own file"
  ([chunk_bounds.py L1-L9](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/tools/chunk_bounds.py#L1-L9)).
  New cuts are made by size (at most 1,500 functions, about 1.5 MB of C), and "a big function gets a file of its own
  (they compile in parallel)". Unchanged files are not rewritten
  ([gen.py L525-L534](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/tools/gen.py#L525-L534),
  [L546-L548](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/tools/gen.py#L546-L548),
  [L649-L693](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/tools/gen.py#L649-L693)).
- **Build cache (verified):** "inputs are hashed, never identified by timestamps alone". The cache spec contains:
  - the flags;
  - the target;
  - the headers;
  - the compiler, identified by its contents, so moving the app does not discard objects.

  Each object is reused when the SHA-256 of its source matches. "Generator/input changes retain compiled objects and
  invalidate only generated source receipts"
  ([build_cache.h](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/runtime/build_cache.h),
  [gamebuild.c L680-L696](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/runtime/gamebuild.c#L680-L696),
  [L853-L876](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/runtime/gamebuild.c#L853-L876)).
- **Resume (verified + asserted):** a cancelled build keeps completed files and resumes on the next start
  ([README L229-L233](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/README.md?plain=1#L229-L233)).
- **Hot/cold (verified, Android only):** functions not in a list of functions seen in play sessions (12,867 lines,
  `tools/hot_functions.txt`) get `__attribute__((optnone, noinline))`. The comment claims this is "about 2.3x faster
  to compile" for those functions. The code sits inside `#ifdef __ANDROID__`
  ([gamebuild.c L205-L300](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/runtime/gamebuild.c#L205-L300),
  [L855-L856](https://github.com/peiikai/LASRecomp/blob/768503946a9877144ca0e3897f52945a5e68fb67/runtime/gamebuild.c#L855-L856)).

**XboxXBERecomp** (original Xbox, tool and template):

- **Who compiles:** a release "builds the recompiled code into `<exe>.dll` on the first start", with a bundled clang
  and LLD ([README L54](https://github.com/TGP482/XboxXBERecomp/blob/4a07436b53b8b7ce2a9b06b0f06f6f14fdf48294/README.md?plain=1#L54)).
- **Flags (verified):** `-O2 -march=x86-64-v2`
  ([game_code.cpp L50-L56](https://github.com/TGP482/XboxXBERecomp/blob/4a07436b53b8b7ce2a9b06b0f06f6f14fdf48294/runtime/app/game_code.cpp#L50-L56)).
- **Scheduling (verified):** jobs run "the biggest files first". The number of parallel jobs is
  `min(cores, available RAM / 512 MB)`
  ([L245-L251](https://github.com/TGP482/XboxXBERecomp/blob/4a07436b53b8b7ce2a9b06b0f06f6f14fdf48294/runtime/app/game_code.cpp#L245-L251),
  [L362-L370](https://github.com/TGP482/XboxXBERecomp/blob/4a07436b53b8b7ce2a9b06b0f06f6f14fdf48294/runtime/app/game_code.cpp#L362-L370)).
- **Staleness (verified):**
  - each object is skipped when it is newer than its source and the shared inputs (mtime-based);
  - the finished DLL is stamped with the XBE's size, time and SHA-1.

  See [L149-L156](https://github.com/TGP482/XboxXBERecomp/blob/4a07436b53b8b7ce2a9b06b0f06f6f14fdf48294/runtime/app/game_code.cpp#L149-L156)
  and [L218-L243](https://github.com/TGP482/XboxXBERecomp/blob/4a07436b53b8b7ce2a9b06b0f06f6f14fdf48294/runtime/app/game_code.cpp#L218-L243).

**Resistance3-recomp** (PS3):

- **Object cache (verified):** each unit's key is
  `sha256(source bytes + compiler driver and flags + SDK ABI hash)`. The module (200 MB) is "relinked only when an
  object changed"
  ([module.py L84-L127](https://github.com/n0madic/Resistance3-recomp/blob/79b95eccce7aac5c918337629ed183c01b6a6747/launcher/r3_launcher/module.py#L84-L127)).
- **Flags:** `-O3` for PPU code and `-O2` for SPU code
  ([L30-L31](https://github.com/n0madic/Resistance3-recomp/blob/79b95eccce7aac5c918337629ed183c01b6a6747/launcher/r3_launcher/module.py#L30-L31)).
- **Build time:** "a few minutes" on first run (asserted,
  [README L50](https://github.com/n0madic/Resistance3-recomp/blob/79b95eccce7aac5c918337629ed183c01b6a6747/README.md?plain=1#L50)).

**Witch-Time** (Bayonetta 3, Switch):

- **Who compiles:** releases bundle LLVM (clang and lld), so the player's PC compiles the game code
  ([README L53](https://github.com/Zexyen/Witch-Time/blob/03048b04dd8ca8923663137111f232c2012b88c4/README.md?plain=1#L53)).
- **Resumable steps:** the setup steps can be resumed (`--from`, `--status`)
  ([L140](https://github.com/Zexyen/Witch-Time/blob/03048b04dd8ca8923663137111f232c2012b88c4/README.md?plain=1#L140)).
- **Flags (verified):** the player's tables are built at `-O1`
  ([link.rs L267-L275](https://github.com/Zexyen/Witch-Time/blob/03048b04dd8ca8923663137111f232c2012b88c4/tools/wtbuild/src/link.rs#L267-L275)).

**ssbu-recomp** (Smash Ultimate, Switch):

- **Flags (asserted):** "clang -O1", and "functions over 20,000 statements stay unoptimised, 180 s per file"
  ([BUILDING.md L192](https://github.com/OpenSmash-Ultimate/ssbu-recomp/blob/73b09238416f9dd23427ab813bc1eb84d95269ef/BUILDING.md?plain=1#L192)).
  The threshold was not found in the tools.
- **Build time (asserted):** "about 45 minutes"
  ([CONTRIBUTING.md L81](https://github.com/OpenSmash-Ultimate/ssbu-recomp/blob/73b09238416f9dd23427ab813bc1eb84d95269ef/CONTRIBUTING.md?plain=1#L81)).

**gc-recomp** (GameCube):

- **No C compiler on the player's machine:** at first launch, a direct AArch64 backend (gcbe) translates the
  player's disc and caches the result, checked against the DOL's SHA-1 and the translator version. The C path is
  kept for differential testing
  ([README L1-L8](https://github.com/Producdevity/gc-recomp/blob/b6f9530d4c484c2fd08009a3e7ff22ce8b8cc578/README.md?plain=1#L1-L8),
  [L49-L54](https://github.com/Producdevity/gc-recomp/blob/b6f9530d4c484c2fd08009a3e7ff22ce8b8cc578/README.md?plain=1#L49-L58)).
- **Native replacements:** SDK functions are replaced "wherever a function has the same length and hash", the same
  idea as our source-byte hashing.

**uc2-recomp**: [issue #35](https://github.com/ClydeyEXE/uc2-recomp/issues/35) (open, a proposal) plans:

- a first-launch build into a cache "keyed by the XBE hash and recompiler version";
- a split between runtime and game-code DLLs, so runtime updates need no recompile;
- "lighter optimisation for cold files".

Today it takes "30-60 minutes"
([README L29](https://github.com/ClydeyEXE/uc2-recomp/blob/1cc76068076dc2d7443283b0076e96890fae585d/README.md?plain=1#L29)).

## Local measurement: our biggest file

`code109.c` (4.3 MB, holds the 98,772-line `f_0037459C`) from the local generated tree. Setup:

- Linux (WSL2), 12 hardware threads;
- gcc 16.2.1 and clang 22.1.8;
- `-c -ffp-contract=off -fno-math-errno -w`.

Runs went 4–6 at a time, so absolute times are inflated against a quiet machine. Earlier quiet runs gave 115–124 s
for gcc `-O2`. Compare rows within a batch.

| Variant | Wall time | Batch |
| --- | --- | --- |
| gcc `-O2` | 240 s | A (6 parallel) |
| gcc `-O1` | 167 s | A |
| clang `-O2` | 322 s | A |
| clang `-O1` | 320 s | A |
| clang `-O2 -mllvm -disable-licm-promotion` | 322 s | A |
| clang `-O1 -mllvm -disable-licm-promotion` | 324 s | A |
| gcc `-O1` (with `-ftime-report`) | 127 s | B (4 parallel) |
| clang `-O1` (with `-ftime-report`) | 182 s | B |
| gcc `-O0` | 58 s | B |
| **clang `-O0`** | **6.6 s** | B |
| clang `-O1 -mllvm -cgpp-huge-func=1000` | 252 s | C (4 parallel) |
| clang `-O1 -mllvm -disable-cgp-branch-opts` | 253 s | C |
| **clang `-O2`, only `f_0037459C` marked `optnone`** | **28 s** | D (4 parallel) |
| clang `-O1`, only `f_0037459C` marked `optnone` | 28 s | D |
| **gcc `-O2`, only `f_0037459C` marked `optimize("O0")`** | **51 s** | D |
| gcc `-O1`, only `f_0037459C` marked `optimize("O0")` | 47 s | D |

Where the time goes:

- **clang `-O1`:** CodeGen Prepare takes 74.4% (133 s of 179 s), and the greedy register allocator 8.5%. LICM does
  not show up, so LASRecomp's flag does nothing here.
- **gcc `-O1`:** "tree SSA incremental" takes 34% (43 s of 127 s), and parsing 10%.

**Demoting the one giant function does most of the work.** With only `f_0037459C` taken out of the optimiser, and
the other 399 functions in the file still at `-O2`:

| Compiler | Before | After | Speed-up |
| --- | --- | --- | --- |
| clang | 322 s | 28 s | about 11x |
| gcc | 240 s | 51 s | about 4.7x |

The "before" and "after" runs come from batches with different contention (6 vs 4 parallel jobs), so the ratios are
rough. They are far larger than that noise.

- **clang is the better tool for this:** its `optnone` uses the `-O0` code generator, which is why the whole file at
  `-O0` takes only 6.6 s.
- **gcc's `-O0` is itself slow on this function:** 58 s for the whole file.
- **gcc's attribute is not a supported production tool:** the
  [GCC manual](https://gcc.gnu.org/onlinedocs/gcc/Common-Function-Attributes.html) says the `optimize` attribute is
  for debugging, not production code.

Not measured: how fast `f_0037459C` runs at `-O0` compared with `-O2`. Measure that on the bench before shipping a
size threshold.

## What UprisingHack could borrow

Ranked by expected payoff for this project: player-side builds, a 4-thread CPU in issue #28, an existing interpreter
fallback, and an issue whose stated pain is recompiling after every update.

**1. Give giant functions their own files and take them out of the optimiser (candidate 2, refined). Payoff: very
high for the first build, and cheap.**

- **The evidence:** demoting `f_0037459C` alone cut `code109.c` from 322 s to 28 s (clang `-O2`) and from 240 s to
  51 s (gcc `-O2`). 32 functions are over 20,000 lines, and 205 over 5,000 lines hold 12.5% of all generated
  lines. ssbu-recomp leaves functions over 20,000 statements unoptimised, and LASRecomp gives big functions their own
  file so they compile in parallel.
- **Why it matters on 4 threads:** a few dozen files of 2–5 minutes each sit on the critical path, so these files
  matter far more than their share of lines.
- **The change is small:** 3dsrecomp already knows each function's size. It can emit `optnone` (clang) above a line
  threshold and give each such function its own file.
- **Caveats:**
  - Whether these giant functions are hot at runtime is unknown. Profile them before demoting them.
  - LICM is not our problem: CodeGen Prepare (clang) and SSA updating (gcc) are.
  - Switching the whole build to clang is not a clear win on its own. clang is faster on typical files (3.7 s vs
    9.3 s) and slower on the giant ones. Once the giant functions are demoted, clang wins on both, and its `optnone`
    is cheap where gcc's `-O0` is not.
  - gcc `-O1` is a cheap global step: 4.3 s vs 9.3 s on a typical file. Whether it costs frame rate must be checked
    on the bench.

**2. Stable file partitioning + a content-hash object cache (candidate 3). Payoff: very high for updates and mods.**

- **Why:** issue #28's complaint is "each update will require me to recompile the game code again". Today one changed
  function shifts every later 5,000-instruction file, and nothing is cached, so every update costs the full hour.
- **What to borrow:**
  - **Pin the cuts:** pin each function to a file by guest address. Use rexglue's persisted address-to-file map
    (new functions go to the least-full file), or LASRecomp's saved boundary addresses per build ID.
  - **Skip unchanged writes:** don't rewrite unchanged files, as N64Recomp (in one-function-per-file mode), XenonRecomp, rexglue
    and LASRecomp do.
  - **Cache by content:** key each object by SHA-256 of the source, flags, compiler identity (its bytes, not its
    path) and the shared headers. Resistance3 and LASRecomp do this.
- **Mtime is not enough:** an mtime check would miss a reinstall into a new folder. Hashing is what makes caches
  survive app updates.
- **Expected result:** an update that touches overrides or a handful of functions recompiles a handful of files, and
  the first build is unchanged.
- **Cost:** moderate. It touches the 3dsrecomp generator (cut placement) and the zakuro build driver (hashing).
  `entries.c` (25.6 MB) needs the same treatment or it becomes the new floor: split it too, or make it data rather
  than code.

**3. Biggest-first scheduling and all cores, in the foreground (candidate 1). Payoff: medium, and cheap.**

- **What to borrow:** XboxXBERecomp sorts jobs by size, largest first, and sizes the pool as `min(cores, free RAM /
  512 MB)`. With 526 jobs and a 2-minute straggler, starting the straggler last can add most of its time to the wall
  clock.
- **Limit:** on a 4-thread CPU, "more cores" can't go past 4. What it can do is make sure the build uses all 4, at
  normal priority, with the longest files first.
- **Memory:** gcc needs about 1.3 GB for `code109.c` at `-O2` (measured above), so a RAM-aware job count matters on
  8 GB machines.

**4. Hot functions first, play while it builds (candidate 5). Payoff: high for perceived wait. Cost: moderate to high.**

- **Our advantage:** UprisingHack already has what none of the surveyed projects has, a correct interpreter fallback
  for any function without native code. That makes a progressive build possible:
  1. start the game on the interpreter;
  2. compile a hot list first (LASRecomp's `hot_functions.txt` approach, from play-session traces; `kiutrace`
     already exists);
  3. install the native code as it lands.
- **The hard part:** swapping code into a running process. Two options:
  - load several DLLs and repoint the dispatch table;
  - use N64ModernRuntime's entry-detour `patch_func`.
- **Cheaper middle ground:** build hot files at `-O2` and the cold rest with `optnone` (LASRecomp, Android only).
  This cuts total build time without any runtime swapping.

**5. An overlay library holding only a mod's changed functions (candidate 4). Payoff: medium, mostly for mods and
override iteration.**

- **The model:** N64ModernRuntime shows the pattern. Compile only the new functions, then redirect the old entry
  points with a 12-byte absolute jump (x86-64), keeping the replaced bytes so the patch can be undone. Indirect calls
  go through a lookup table.
- **Our version:** the runtime already detects stale functions by hash. An overlay DLL built from just the stale
  functions would take seconds and bring modded functions back to native speed, without touching the base DLL.
  - **Lookup:** its functions can be registered in the same lookup the runtime uses for stale functions.
  - **Direct calls:** callers inside the base DLL still need the entry detour, or need calls to go through the table.
- **Interposition safety:** N64Recomp marks every function `noipa` (gcc) or weak/noinline (clang). Without that,
  gcc may inline or clone a function at its call sites, and those copies would keep the old code. We would need the
  same.
- **Lower payoff than 1–2:** this only helps when something changes. Item 1 covers most of that case too.

**6. A direct machine-code backend for mods or cold code (new). Payoff: long-term, high cost.**

- **What others do:** N64Recomp's sljit live recompiler and gc-recomp's gcbe skip the C compiler entirely.
- **Why it is long-term:** for UprisingHack this would be a third execution tier between the interpreter and the
  gcc/clang DLL. It needs a second backend in 3dsrecomp. It is only worth it if items 1–4 leave the first build still
  too slow.

**7. Smaller wins (new).**

- **Resumable builds** (LASRecomp, Witch-Time): with a content-hash cache this comes almost for free. A cancelled
  hour is not lost.
- **Precompiled header** for `recomp.h` / `functions.h` (Unleashed, PS2Recomp): helps only if header parsing shows up.
  Not measured here. gcc's parse phase was 10% of `code109.c`, most of it the function body itself.
- **No LTO over generated code:** PS2Recomp notes ThinLTO over the generated functions "needs many GB per link".

### Not found

- No build-time numbers from N64Recomp, Zelda64Recomp, XenonRecomp or Unleashed Recompiled.
- No mod system that hot-patches C-compiled overlays for player use: N64Recomp keeps offline DLL mods for
  development.
- No evidence that any surveyed project combines an interpreter fallback with a background native build.
