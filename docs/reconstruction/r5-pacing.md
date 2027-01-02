# R5: frame pacing of the live preview

**The game alone keeps the console's pace, and with the probe it does not.** Most of that is one wait. While shots or effects are on screen, the probe has the emulator's GPU write a render target back to memory, about 12.5 ms for each picture, and nothing used what was written. **That wait is fixed.** The tables are from before, except where they say otherwise.

Refreshes late, of 540, with both screens drawn:

| | Before | Now |
| --- | ---: | ---: |
| Slot 3, Air | 204 | 4 |
| Slot 6, Land | 476 | 85 |
| Slot 8, Twinbellows | 487 | 56 |

## Before the fix

Measured on 27 December 2026 with a Radeon RX 6600, a release build, recompiled code, and `KIUTRACE_SCALE=1`. Each column is 2 runs of 330 refreshes, less 60 for warmup in each. A refresh has 16.7 ms.

| Refreshes late, of 540 | off | sites | probe | draw |
| --- | ---: | ---: | ---: | ---: |
| Slot 3, Air | 0 | 0 | 140 | 204 |
| Slot 6, Land | 0 | 0 | 429 | 476 |
| Slot 8, Twinbellows | 0 | 0 | 412 | 487 |

- **off**: the game and the emulator, without a probe
- **sites**: without a probe too, but the functions it stops in are interpreted
- **probe**: all of the probe and the adapter, with scenes made and not drawn
- **draw**: both screens are drawn too, at 800x480 and 640x480, without a window

A late refresh was done after the next one was due, the rule that `play` has. Every run of a slot did the same cycles, command lists and draws, so the columns are of the same work.

## Where the time goes

p50 / p95 in ms, of the refreshes in which the game finished a picture. That is two of three. The rest take about 0.5 ms.

| Part | Slot 3 | Slot 6 | Slot 8 |
| --- | ---: | ---: | ---: |
| Whole refresh, off | 2.74 / 3.51 | 4.89 / 5.83 | 3.74 / 4.71 |
| Whole refresh, sites | 4.87 / 5.78 | 7.03 / 7.90 | 6.15 / 7.64 |
| **Whole refresh, draw** | **11.22 / 23.93** | **26.22 / 29.19** | **25.46 / 26.45** |
| Simulation: `game` | 5.03 / 6.17 | 8.03 / 9.05 | 6.87 / 7.75 |
| Probe: `sync`, the write-back | 0.01 / 13.14 | 12.39 / 13.84 | 13.33 / 13.97 |
| Probe: `models`, reading meshes and materials | 2.09 / 2.19 | 2.60 / 2.92 | 2.41 / 2.49 |
| Probe: `textures`, reading and hashing them | 1.83 / 1.96 | 1.87 / 2.02 | 1.57 / 1.74 |
| Probe: `lists`, following command lists | 1.12 / 1.29 | 1.12 / 1.31 | 1.13 / 1.45 |
| Probe: `sites`, the rest of it | 0.15 / 0.18 | 0.17 / 0.19 | 0.17 / 0.21 |
| Adapter | 0.19 / 0.23 | 0.21 / 0.27 | 0.21 / 0.25 |
| Drawing, after the refresh | 6.37 / 7.85 | 5.60 / 7.97 | 5.85 / 9.70 |
| Of that, waiting for Vulkan's fence | 4.59 / 6.08 | 3.63 / 4.74 | 4.11 / 7.03 |

The parts do not overlap, except that the fence is in the drawing. `game` has the emulator and the probe's look at each step in it. Drawing has the copy to the CPU, which a window does not need.

**In a window** of 800 by 960, in a headless compositor and without input, slot 8 had 255 of 270 refreshes late and slot 6 had 139. `sync` had a p50 of 13.40 ms in slot 8, and a p95 of 15.04 in slot 6. Getting an image of the window and handing it over took less than 0.1 ms.

## The bottleneck

- **What is read.** The bloom's command list samples the render target at physical `18000000`, 256x512 and 512 KB. The emulator reports it by its virtual address, `1F000000`.
- **Why it is read.** `Resources::read_by` leaves out what is in `pictures`, the targets of the current scene. In the list that was traced, only `18080000` was there.
- **What it costs.** The emulator must finish all drawing it was given before the bytes come. Over 600 of its batches, 114 such calls took 1,434 ms. Of that, 68 ms was converting and storing pixels. Nearly all of the rest was waiting for the GPU.
- **What it gives.** In 45 refreshes of slot 6 with 9 such waits, the live feed never asked for a texture in the first megabyte of video memory.
- **When.** In slot 6 it starts 0.03 s after the first shots are fired, stops, and comes back with later input. It was seen to follow the action, and which effect turns it on was not looked into. That is probably why runs without input show little of it.

## The fix

`Resources::unowned` does without a draw that is neither sprites, nor flat on a screen, nor a pass over a known picture, and reads none of its textures. `read_by` now knows such a draw by the same rule (`is_left_out`) and does not have its textures written back. It goes by what the draw is, not by the address, so a texture that is put where a picture was is still read. A draw that may be a mesh's is never left out, and captures to a log are as before.

p50 / p95 in ms, with both screens drawn:

| | Slot 3 | Slot 6 | Slot 8 |
| --- | ---: | ---: | ---: |
| Refresh with a picture, before | 11.22 / 23.93 | 26.22 / 29.19 | 25.46 / 26.45 |
| Refresh with a picture, now | 10.21 / 11.54 | 13.25 / 14.42 | 11.73 / 13.88 |
| Drawing after it, before | 6.37 / 7.85 | 5.60 / 7.97 | 5.85 / 9.70 |
| Drawing after it, now | 7.23 / 10.38 | 5.58 / 7.05 | 6.96 / 8.08 |

About 1 ms moved to the drawing in slots 3 and 8. In the window, slot 6 went from 139 to 55 late of 270, and slot 8 from 255 to 25. The sound ran dry 5 and 3 times before, and not at all now.

**The pictures are the same.** Slots 2 to 9 and `transitiona`, 340 refreshes each with the scripted input, gave 4,074 pictures of both screens with the same digests before and after. The old build waited over 3 ms in 78 to 208 refreshes of each state, and the new one in 0 to 4, so the runs did go through what changed. The emulator's last screens are the same too.

**What is left.** A refresh and its drawing take 17 to 20 ms together when there is a picture, over the 16.7 there are. The refresh after a pair of pictures has little to do and makes up for it, so the preview keeps up on average but is up to some ms late. Next are `models` and `textures`, 4 to 4.5 ms together, for reading and hashing again what mostly did not change, and the wait for the fence, 4 to 6 ms.

## Reproduce

From `kiu/`, with nothing else busy. A state takes about a minute.

```sh
cargo build --release --locked -p kiutrace
scripts/pace_live.py PATH/TO/battle.state NAME
scripts/pace_live.py --report NAME
```

It runs each mode in a process of its own, there and back, and says so if the runs did different work. The inputs are `timing_sequence_default.seq`. For the window, set `KIUTRACE_PACE=FILE.csv` when using `play`, and give the file to `--table`. To compare pictures, add `check` to `pace ... draw`, which prints a digest of each and does not keep the pace.

The timers: 60 refreshes each of slots 3 and 6 gave 158 pictures, the same byte for byte as before the timers. `live 300` in slot 3 took 10.5 ms a refresh with and without them.

## Limits

- The GPU's clock was looked at once, during a run of slot 6: 1,085 of 2,750 MHz. A game that waits between refreshes may keep it low, and waits for the GPU are longer then.
- The first 60 refreshes make pipelines and can fall over 100 ms behind. They are not in the tables.
- One computer, three states of Chapter 1, and one Eye.
- `play` takes no scripted input, so the window was measured without any.
- GPU time was not measured by itself, only how long the CPU waited.
