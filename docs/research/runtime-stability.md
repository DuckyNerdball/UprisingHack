# Runtime stability, pacing and CPU time

Research note, 29 December 2026. What made the game freeze or stutter, what was fixed, what it cost before and after,
and what is left. Measured on Linux with a Ryzen CPU, a Radeon RX 6600 and an NVMe disk, with recompiled code and a
release build. [Slow frames](../slow-frames.md) and [stress testing](../stress-testing.md) say how to repeat it.

## What froze the game

| Cause | Where it showed | Worst frame before | Now |
| --- | --- | ---: | ---: |
| The probe took a memory copy for a command list and followed it | one frame of 6.8 s, once, native renderer | 6,815 ms | not seen again |
| The driver compiles native renderer pipelines it has not seen | a battle's first picture and new kinds of material, the first time after a renderer or driver change | 520 ms | 28 ms |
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

The port in a headless compositor, a second or more into Chapter 1's Air Battle, 9 to 12 s a run. The setting is the
Frame Rate; "every refresh" waits for V-Sync.

| Display, setting | Frames a second | p50 | p99 | Work | Waiting for the display, asleep |
| --- | ---: | ---: | ---: | ---: | ---: |
| 60 Hz, every refresh | 60.2 | 16.61 | 18.29 | 3.5 | 13.0 |
| 144 Hz, every refresh | 145.0 | 6.90 | 6.94 | 2.5 | 4.4 |
| 240 Hz, 90 | 90.4 | 11.06 | 11.08 | 2.6 | 8.4 |
| 240 Hz, 120 | 120.7 | 8.29 | 8.29 | 2.5 | 5.8 |
| 240 Hz, uncapped | 235.9 | 4.24 | 4.25 | 2.3 | 1.9 |
| 144 Hz, native renderer at 2x | 145.1 | 6.89 | 6.95 | 3.7 | 3.1 |
| 144 Hz, native renderer at 6x | 92.9 | 10.78 | 11.12 | 4.0 | 0.2, and 6.6 for the GPU |

Nothing limits a frame twice, waits busily or oversleeps. Mouse and controllers are read right before the update that
uses them. At 6x the GPU sets the rate: 8.1 ms a picture, 4.4 of it ray tracing.

**Finished frames piled up.** The swapchain has four images, and with time to spare the game ran until all were taken,
so a turn of the mouse was drawn at once and shown after the two or three pictures before it. The next frame now
begins once the last picture but one is on screen (`VK_KHR_present_wait`; `ZAKURO_PRESENT_WAIT=0` turns it off).

| Reading the input to its picture on screen, p50 | Before | Now |
| --- | ---: | ---: |
| 60 Hz | 66.5 ms | 33.3 ms |
| 144 Hz | 27.6 ms | 13.9 ms |
| 144 Hz, every 2nd refresh | 27.6 ms | 20.8 ms |
| 144 Hz, limited by the GPU | 24.5 ms | 20.8 ms |

One picture stays queued, so a frame may still run late once without a gap. This is the port's part, to the
compositor. A mouse, a real compositor and a display add theirs, which were not measured.

## Native renderer pipelines

With nothing in the driver's cache, as after an update of the port or the driver, the first picture of a battle had to
wait for all of this:

| Made for the first picture | Time |
| --- | ---: |
| Ray-traced shadows and reflections (`RtPass`) | 217 ms, at most 380 |
| The driver's own shaders for acceleration structures, compiled as the first build is recorded | 130 ms |
| Ambient occlusion | 46 ms |
| Color grading with bloom | 41 ms |
| Pipelines for the materials, some 50 in a scene | up to 35 ms each |

The times are with several cases at once, so they are high. They add up to the freeze all the same.

`ahead.rs` now makes all of it on up to four threads as soon as the renderer opens or its settings change, and the
emulator's pictures show until it is done. `listed.txt` says which pipelines: the 258 that the materials in the game's
files ask for (`kiu-census --pipelines`), those seen in all chapters and in menus, and what follows from them by rule.
`scripts/pipeline_list.py` writes it. A pipeline that isn't listed is still made for the picture that needs it, with
all others that it lacks at once.

`stress.py run rapid --probing native --seconds 100`, ten warps at 2x with 2x antialiasing, ambient occlusion and
ray-traced shadows and reflections, 7,000 frames, twice each in opposite order:

| Longest frame | Battle, before | Battle, now | Loading, before | Loading, now |
| --- | ---: | ---: | ---: | ---: |
| Nothing in the driver's cache | 234 and 244 ms | 20 and 21 ms | 402 and 397 ms | 22 and 22 ms |
| All of it in the cache | 21 and 21 ms | 22 and 20 ms | 23 and 23 ms | 25 and 24 ms |

- In the port's window at 6x and 144 Hz, the longest frame of the start of a battle went from 520 to 28 ms.
- Some 870 pipelines and passes take 1 to 2 s with nothing in the cache, and 0.2 s or less with it.
- Pictures are the same, byte for byte, in 3,908 pictures of seven saved states.
- In play that the list was not made from, first 4 of 196 pipelines were missing. They gave two of the rules above.
  Other chapters, inputs and seeds then used 137 and missed none.
- The Vulkan validation layers find nothing wrong with the threads, the render passes or what is left at the end.

To repeat it, set `MESA_SHADER_CACHE_DISABLE=true` and the `KIU_NATIVE_` variables. `KIU_NATIVE_AHEAD=0` has `kiutrace`
make each for the picture that needs it, as before.

## Long runs

| Run | Frames | Longest | Over 50 ms | Memory, a quarter in to the end |
| --- | ---: | ---: | ---: | --- |
| Air Battle, 15 minutes | 63,000 | 63 ms, the first after the load | 1 | 167 to 173 MB |
| 90 debug warps in 15 minutes, all chapters shuffled | 63,000 | 22 ms | 0 | 156 to 130 MB |
| 300 saved states loaded in one process | 42,000 | below | below | 594 to 395 MB |
| Pause menu opened and closed for 10 minutes | 42,000 | below | below | 463 to 186 MB |
| 40 debug warps, native renderer drawing | 28,000 | 18 ms | 0 | 577 to 593 MB, flat from halfway |
| 30 to 240 Hz, and a rate that changes twice a second | 31,097 | 31 ms, the first after the load | 0 | flat |

No run crashed, hung or logged an error, and none kept growing. Resident memory goes down when the system takes the
library's and the dump's pages back.

The saved states and the pause menu ran while another program compiled on all cores, and frames of 100 to 206 ms fall
in the same seconds as its output. 65 states loaded with nothing else running had a longest frame of 35 ms.

**A busy computer still stutters the game.** Its threads have no priority over a compiler's.

## Left to do

- A pipeline that the list lacks costs its picture 20 to 60 ms, once. `KIU_SLOW_FRAMES` shows it as `render` at 11.
- New antialiasing or effects show the emulator's pictures for up to 2 s, the first time.
- A new image for a texture has the native renderer wait for the other screen's picture, at most one GPU frame.
- The first frame after a saved state loads takes 30 to 60 ms, as everything is decoded again.
- The bottom map's fling after a drag is slower above 60 Hz (`0x00A18AA8`), and what waits six updates after a dialogue
  line waits less long (`0x0060E16C`). FINDINGS.md has both.
- One GPU command list of 427 ms was seen once and not repeated.
- Not tested: turning the native renderer on and off over and over, changes of window focus, deaths and retries,
  Windows, and other GPUs.
