# R5: what reading unchanged resources costs

**Reading, hashing and decoding meshes and textures again takes about 4 ms of each refresh with a picture. Nearly all of it can go.** Holding what was read against a kept copy is never stale and about 20 to 40 times cheaper when nothing changed. The live probe [does this now](#integration). The costs in the game below are from before.

Measured on 27 December 2026 with a Radeon RX 6600 and release builds. The source was `ab0e9a56` with the reconstruction work on top. It has `Feed::view_identity`, `PresentationRouter::present_dual_frame` and `pace_live.py`.

## Cost in the game

p50 / p95 in ms, of the refreshes with a picture. 540 refreshes for each slot after warmup, with scripted input and both screens drawn.

| | Slot 3 | Slot 6 | Slot 8 |
| --- | ---: | ---: | ---: |
| Meshes and materials | 2.11 / 2.23 | 2.61 / 2.94 | 2.43 / 2.56 |
| Textures | 1.81 / 1.94 | 1.87 / 2.01 | 1.54 / 1.76 |

**Missing instrumentation.** Meshes and materials share one number in the timers that are there. The integration patch splits them: materials are 0.11 to 0.13 ms at the median, so nearly all of it is meshes. The bytes that the game's own resources have are not counted anywhere.

## The candidate

It is in `kiutrace/src/kept.rs`.

- **Textures.** The bytes are kept with their key. If memory still has the same bytes, the key is the same.
- **Meshes.** All that the decoder reads is written down: each word with its address, and each block. If every read would give the same again, so would the decoder. That covers pointers and formats as well as vertices.
- **All bytes are compared at each use.** Nothing is concluded from addresses, time, or writes that were seen.
- What was not used for 240 pictures is dropped.

## Synthetic benchmark

2 MiB of memory with made-up resources. A mesh here is a header with a size and a pointer, and half its room in bytes. 100 rounds for each case, and in each round every resource is read by both strategies, which take turns in going first. Each kept key must be what always reading gives, or the run stops.

- **ms** are p50 / p95 of a whole round.
- **KiB** are read from guest memory in a round, to copy or to compare. The words of mesh headers are not in it.
- **By address** is a strategy that takes what was at an address once for what is there now. It is only there to show that the check finds stale keys.

| Resources | Case | Always | Kept | Always, KiB | Kept, KiB | Kept, stale | By address, stale |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 512 textures in 4 KiB | unchanged | 1.93 / 1.98 | 0.05 / 0.05 | 2048 | 2048 | 0 | 0 of 51200 |
| 512 textures in 4 KiB | a byte of each changed | 1.93 / 1.93 | 1.98 / 2.00 | 2048 | 4096 | 0 | 51200 of 51200 |
| 512 textures in 4 KiB | a byte of one in 32 changed | 1.93 / 1.94 | 0.11 / 0.12 | 2048 | 2112 | 0 | 1600 of 51200 |
| 512 textures in 4 KiB | reloaded with the same | 1.93 / 1.94 | 0.05 / 0.06 | 2048 | 2048 | 0 | 0 of 51200 |
| 512 textures in 4 KiB | reloaded with others, and back | 1.93 / 1.94 | 1.97 / 1.98 | 2048 | 4096 | 0 | 25600 of 51200 |
| 32 textures in 64 KiB | unchanged | 1.93 / 1.93 | 0.05 / 0.05 | 2048 | 2048 | 0 | 0 of 3200 |
| 32 textures in 64 KiB | a byte of each changed | 1.93 / 1.93 | 1.96 / 1.97 | 2048 | 3142 | 0 | 3200 of 3200 |
| 32 textures in 64 KiB | a byte of one in 32 changed | 1.93 / 1.93 | 0.11 / 0.11 | 2048 | 2082 | 0 | 100 of 3200 |
| 32 textures in 64 KiB | reloaded with the same | 1.93 / 1.93 | 0.05 / 0.05 | 2048 | 2048 | 0 | 0 of 3200 |
| 32 textures in 64 KiB | reloaded with others, and back | 1.93 / 1.94 | 1.94 / 1.95 | 2048 | 2176 | 0 | 1600 of 3200 |
| 4 textures in 512 KiB | unchanged | 1.94 / 1.94 | 0.05 / 0.05 | 2048 | 2048 | 0 | 0 of 400 |
| 4 textures in 512 KiB | a byte of each changed | 1.94 / 1.94 | 1.96 / 1.99 | 2048 | 2922 | 0 | 400 of 400 |
| 4 textures in 512 KiB | a byte of one in 32 changed | 1.94 / 1.94 | 0.52 / 0.53 | 2048 | 2266 | 0 | 100 of 400 |
| 4 textures in 512 KiB | reloaded with the same | 1.94 / 1.94 | 0.05 / 0.05 | 2048 | 2048 | 0 | 0 of 400 |
| 4 textures in 512 KiB | reloaded with others, and back | 1.94 / 1.95 | 1.94 / 1.95 | 2048 | 2064 | 0 | 200 of 400 |
| 512 meshes in 4 KiB | unchanged | 1.00 / 1.01 | 0.04 / 0.04 | 1024 | 1024 | 0 | 0 of 51200 |
| 512 meshes in 4 KiB | a byte of each changed | 1.00 / 1.00 | 1.05 / 1.05 | 1024 | 2048 | 0 | 51200 of 51200 |
| 512 meshes in 4 KiB | a byte of one in 32 changed | 1.00 / 1.01 | 0.08 / 0.08 | 1024 | 1056 | 0 | 1600 of 51200 |
| 512 meshes in 4 KiB | only the pointers changed | 1.02 / 1.02 | 1.04 / 1.04 | 1024 | 1024 | 0 | 25600 of 51200 |
| 512 meshes in 4 KiB | reloaded with the same | 1.01 / 1.01 | 0.04 / 0.05 | 1024 | 1024 | 0 | 0 of 51200 |
| 512 meshes in 4 KiB | reloaded with others, and back | 1.02 / 1.10 | 1.04 / 1.12 | 1024 | 2048 | 0 | 25600 of 51200 |
| 32 meshes in 64 KiB | unchanged | 0.98 / 0.98 | 0.02 / 0.03 | 1024 | 1024 | 0 | 0 of 3200 |
| 32 meshes in 64 KiB | a byte of each changed | 0.98 / 0.98 | 1.00 / 1.01 | 1024 | 1605 | 0 | 3200 of 3200 |
| 32 meshes in 64 KiB | a byte of one in 32 changed | 0.98 / 0.98 | 0.06 / 0.06 | 1024 | 1042 | 0 | 100 of 3200 |
| 32 meshes in 64 KiB | only the pointers changed | 0.98 / 0.98 | 0.99 / 0.99 | 1024 | 1024 | 0 | 1600 of 3200 |
| 32 meshes in 64 KiB | reloaded with the same | 0.98 / 0.99 | 0.03 / 0.03 | 1024 | 1024 | 0 | 0 of 3200 |
| 32 meshes in 64 KiB | reloaded with others, and back | 0.98 / 0.98 | 0.99 / 0.99 | 1024 | 1151 | 0 | 1600 of 3200 |
| 4 meshes in 512 KiB | unchanged | 0.99 / 0.99 | 0.02 / 0.03 | 1024 | 1024 | 0 | 0 of 400 |
| 4 meshes in 512 KiB | a byte of each changed | 0.98 / 0.99 | 1.00 / 1.01 | 1024 | 1549 | 0 | 400 of 400 |
| 4 meshes in 512 KiB | a byte of one in 32 changed | 0.98 / 0.99 | 0.27 / 0.27 | 1024 | 1155 | 0 | 100 of 400 |
| 4 meshes in 512 KiB | only the pointers changed | 0.98 / 0.99 | 0.99 / 0.99 | 1024 | 1024 | 0 | 200 of 400 |
| 4 meshes in 512 KiB | reloaded with the same | 0.99 / 0.99 | 0.02 / 0.03 | 1024 | 1024 | 0 | 0 of 400 |
| 4 meshes in 512 KiB | reloaded with others, and back | 0.99 / 0.99 | 0.99 / 0.99 | 1024 | 1039 | 0 | 200 of 400 |

**Result.** Keeping gave no stale key in 3,300 rounds. Going by address did in every case with changes, and is **rejected**. When all changes, keeping costs up to 5% more, for reading twice. In the game nearly nothing changes from picture to picture.

A shorter form of the check is an ordinary test, `kept_keys_are_never_stale_and_those_by_address_are`. Others change each byte in and around what was read, and make missing memory appear.

## Integration

The live probe uses it, through `resources.rs` and a read-only `Memory::plain_page` in `zakuro-core`. It adds the `materials` timer. p50 / p95 in ms:

| | Slot 3 before | now | Slot 6 before | now | Slot 8 before | now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Late, of 540 | 4 | 2 | 78 | 0 | 41 | 6 |
| Whole refresh | 10.44 / 11.84 | 6.86 / 8.27 | 13.26 / 14.42 | 9.04 / 10.06 | 11.87 / 14.39 | 8.14 / 10.26 |
| Meshes | 2.11 / 2.23 (with materials) | 0.03 / 0.04 | 2.61 / 2.94 (with materials) | 0.05 / 0.06 | 2.43 / 2.56 (with materials) | 0.04 / 0.05 |
| Materials | | 0.11 / 0.12 | | 0.13 / 0.15 | | 0.13 / 0.14 |
| Textures | 1.81 / 1.94 | 0.07 / 0.09 | 1.87 / 2.01 | 0.07 / 0.09 | 1.54 / 1.76 | 0.06 / 0.08 |
| Drawing, after it | 7.06 / 9.75 | 8.86 / 11.62 | 5.97 / 7.88 | 8.64 / 11.36 | 6.43 / 7.72 | 8.53 / 10.41 |
| Of that, waiting for the fence | 4.74 / 6.77 | 6.10 / 8.87 | 3.44 / 4.95 | 6.21 / 7.82 | 4.36 / 5.99 | 6.38 / 8.73 |


**About half of the gain moves to the drawing.** The refresh is 3.6 to 4.2 ms shorter, and the drawing 1.8 to 2.7 ms longer, mostly in the wait for the GPU. The two together still take 15.7 to 17.7 ms at the median. Why the wait grows was not measured. It is probably for the emulator's drawing of the same picture.

4,739 pictures have the same digests with and without it: slots 2 to 9 and `transitiona`, and one process that loads slots 3, 6, 3, 8 and 6 in turn. After that the test benchmark and its helpers changed, and no live code but where `hash` can be seen from. Slot 6 and the run of reloads were compared again then, and are the same.

## In the window

`play` at 800 by 960 with the native view, in a headless compositor and without input. 2 runs of 330 refreshes for each, less 60 for warmup, before and after the integration patch. p50 / p95 in ms, of the refreshes with a picture:

| | Slot 3 before | now | Slot 6 before | now | Slot 8 before | now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Late, of 540 | 0 | 0 | 82 | 0 | 35 | 6 |
| Whole refresh | 10.03 / 10.99 | 6.39 / 7.28 | 12.90 / 14.18 | 8.51 / 9.51 | 11.49 / 13.06 | 7.91 / 9.22 |
| Drawing, after it | 7.12 / 8.90 | 8.94 / 10.93 | 6.83 / 9.15 | 9.68 / 12.43 | 7.45 / 9.01 | 9.65 / 11.56 |
| Of that, waiting for the fence | 5.00 / 6.90 | 6.71 / 8.99 | 4.68 / 6.89 | 7.32 / 9.73 | 5.41 / 6.85 | 7.65 / 9.50 |

All pictures were native. Late refreshes in the warmup are not in the table: the new build had 3 to 29 in each run with them. The sound ran dry once in 6 runs before, and not in 6 now.

These times are with `play` given a name, which reads each picture back from the GPU and so waits for it. Showing pictures does not need that. See [the GPU wait](#the-gpu-wait).

The most memory the process had was 480 to 484 MiB in all runs, before and after. That peak may be from loading, so it only shows that the kept copies do not raise it.

## The GPU wait

The renderer waited 5 to 8 ms for the GPU for each picture, and hardly for its own drawing. In slot 6, with GPU timestamps:

| p50 in ms | Waited | Own GPU time |
| --- | ---: | ---: |
| Bottom picture, the emulator drawing on the GPU | 6.90 | 0.41 |
| Bottom picture, the emulator drawing on the CPU | 1.20 | 1.07 |

The emulator draws the same pictures on the same GPU with a device of its own. The renderer's first drawing of each picture has to wait behind that. A faster probe hands it over sooner, and so waits longer.

Two things made the CPU wait too:

- `draw_beside` waited for the bottom picture before the top one was begun. It no longer does.
- `play` with a name reads every picture back. `play_live.sh` gave one, and so did the runs above. It now gives `-`, which is no name.

Both have to go. 2 runs of 330 refreshes for each, less 60 for warmup, p50 / p95 in ms:

| | Slot 3 before | now | Slot 6 before | now | Slot 8 before | now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Drawing, both waits | 9.59 / 10.92 | | 10.13 / 13.90 | | 10.92 / 12.32 | |
| Drawing, no readback | 6.57 / 8.67 | 0.39 / 0.48 | 6.39 / 9.48 | 0.41 / 5.32 | 6.19 / 8.17 | 0.40 / 0.47 |
| Of that, the fence | 6.16 / 8.23 | 0.01 / 0.01 | 5.76 / 8.96 | 0.01 / 0.01 | 5.55 / 7.66 | 0.01 / 0.01 |
| Late, of 540, no readback | 0 | 0 | 0 | 0 | 2 | 2 |

- "Before" and "now" are without and with the change to `draw_beside`. With readback, that change alone only takes the fence from 7.47, 7.72 and 7.68 to 6.31, 6.23 and 7.12.
- This frees the CPU. The GPU has as much to do as before, so a picture is not on the display 6 ms sooner. That goes away when the emulator no longer draws what the renderer draws.
- Late refreshes did not change: drawing comes after a refresh is done and mostly fit before the next.
- The p95 of slot 6 is uploads of new meshes or textures: 22 of its 360 pictures took over 1 ms, most of it uploading. That was not changed.

Every picture of the window in slots 3, 6, 8 and `transitiona`, 330 refreshes each, is the same with the old and the new renderer. All 219 refreshes with a picture agree in each. A few are shown a second time, at the start or the end, and which ones varies between runs of the same build.

`a_window_keeps_two_pictures_apart_that_share_a_texture` replaces and retires a texture while the bottom picture is under way. It refuses three deliberate errors: destroying a replaced texture or a retired one without the wait, and keeping descriptor sets of a replaced one.

## Tests

| Command | Result |
| --- | --- |
| `python3 -m unittest scripts/tests/test_pace_live.py` | 3 passed |
| `cargo test --locked --profile iter -p kiu-adapter -p kiu-engine -p kiu-recon -p kiutrace` | 156 passed, and the benchmark is skipped |
| `KIU_RENDERER_REQUIRE_GPU=1 cargo test --locked --profile iter -p kiu-renderer` | 59 passed, with the change for the GPU wait |

The first two pass with the integration patch as well.

## Reproduce

From `kiu/`. The benchmark needs no game data and takes a few seconds.

```sh
cargo test --release --locked -p kiutrace reuse_costs -- --ignored --nocapture
scripts/pace_live.py PATH/TO/battle.state NAME --modes draw
```

`--modes` is new and runs only some of the four.

## Not verified

- The window on a real display and with input, and the exact memory that the kept copies take.
- Other chapters, and the uninterrupted run from Air to Land. `transitiona` has the loading and the landing only.
- The lighting tables are still hashed for each draw, somewhere in the 1.1 ms of `lists`.
