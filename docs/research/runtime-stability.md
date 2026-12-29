# Runtime stability, pacing and CPU time

Research note, 29 December 2026. What made the game freeze or stutter, what was fixed, what it cost before and after,
and what is left. Measured on Linux with a Ryzen CPU, a Radeon RX 6600 and an NVMe disk, with recompiled code and a
release build. [Slow frames](../slow-frames.md) and [stress testing](../stress-testing.md) say how to repeat it.

## What froze the game

| Cause | Where it showed | Worst frame before | Now |
| --- | --- | ---: | ---: |
| The probe took a memory copy for a command list and followed it | one frame of 6.8 s, once, native renderer | 6,815 ms | not seen again |
| **The driver compiles a native renderer pipeline it has not seen** | a new kind of material, the first time after a renderer or driver change | 80 to 280 ms | **open** |
| The recompiled library is read from the disk as the game reaches it | the first battle after a boot | 118 ms | 32 ms |
| The dump is read from the disk as the game asks for it | loading, 180 ms once with a busy disk | 11 ms | 5 ms |
| Textures decoded a texel at a time, by the emulator and by the probe | scene starts | 62 ms | 37 ms |
| Functions the game needs often were compiled without optimization | everywhere, most in Land Battles and loading | | see below |
| Shader variants translated in the picture that needs them | a new kind of material, every session | 8 ms | 4 ms |

The 6.8 s frame is explained by what the code did with such a copy, and was not repeated at that length. The rest were
repeated at will.

## Before and after

`stress.py run warps combat`, every part of every chapter and seven saved states, 34,440 frames at 70 Hz with the
probe on. The library went from the old list of hot functions to the new one. Times are without GPU waits.

| | p50 | p95 | p99 | Max | Over 16.67 ms | Over 33.33 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Battle, before | 3.54 | 6.50 | 11.96 | 58.54 | 47 | 7 |
| Battle, now | 3.02 | 5.25 | 8.32 | 43.17 | 16 | 4 |
| Loading, menus, before | 1.61 | 14.60 | 16.51 | 59.40 | 161 | 6 |
| Loading, menus, now | 1.24 | 3.92 | 6.30 | 33.68 | 9 | 1 |

The frames over 33 ms are the first after a saved state is loaded, which a chapter played through never has, and one
at the start of Chapter 21.

CPU time a frame with the old and the new list, the same guest instructions run in both:

| | Before | Now |
| --- | ---: | ---: |
| Air Battle, Chapter 1 | 3.29 ms | 2.31 ms |
| Land Battle, slot 6 | 4.52 ms | 3.20 ms |
| Land Battle, slot 8 | 3.87 ms | 3.07 ms |
| Loading Chapter 4 | 2.42 ms | 0.99 ms |
| Slot 2 | 2.24 ms | 2.24 ms |
| Slot 3 | 2.94 ms | 3.03 ms |

Slot 3 is 3% slower in this test. Sampled, the library's own share went down there as well, so it is likely how the
rest falls into the CPU's caches, but that was not shown.

## Where the CPU time goes

245,000 samples, a ms each, over all chapters and states: 42% is the game's code, the rest the emulator, the driver
and the C library. 99.95% of instructions run recompiled. Before the new list, 62% of the game's share was in functions
compiled without optimization and the helpers those call for each memory access. `cpu_profile.py --cold` lists what is
missing from the list. 1,000 functions held 97% of it.

## Speed and refresh rate

`rate_check.py` compares the game's clocks with time passed.

| Refresh rate | Game speed before | Now |
| --- | ---: | ---: |
| 30 to 144 Hz | 1.000 | 1.000 |
| 240 Hz | 1.003 | 1.000 to 1.003 |
| 360 Hz | 1.504 | runs at 240 |

- **Above 240 Hz the game ran fast**, because its step can not be shorter than a quarter of a console frame. Updates
  now stay 1/240 s apart. The step is not clamped harder.
- **Flicking the stick to dash failed at 120 Hz and up.** Pad samples were timed as 1/60 s each. They take the step now.
- Compared this way: the game's clocks, the counters of whole updates, and the flick. Firing rates, invincibility, projectiles
  and cutscenes run on those clocks, but were not each compared at every rate.

## Pacing and latency

