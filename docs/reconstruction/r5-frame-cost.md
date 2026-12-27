# R5: what an interactive frame costs

`kiu-renderer`'s `bench_frame` example times the renderer from outside, with an original scene and no game data. **The bottleneck it found is fixed.** The tables below are from before that, except where they say otherwise.

## Result

**Most of a frame was the CPU copying the finished picture out of uncached memory.** At 1280 by 720 that was about 10.8 of 13.2 ms. The buffer is now cached, which makes the copy 30 times faster. [A window](r5-window.md) does not need it at all.

Full frame, p50 / p95 in ms, of 200 frames after 30 for warmup:

| Size | Before | Now, with a cached buffer |
| --- | ---: | ---: |
| 400x240 | 1.97 / 2.02 | 0.83 / 0.88 |
| 800x480 | 5.89 / 6.05 | 1.52 / 1.57 |
| 1280x720 | 13.21 / 13.74 | 2.70 / 2.77 |

Frames of the game's captures at 400x240 go from p50 3.6 and 3.4 ms (Air and Land) to 1.6 and 1.5 ms.

Measured on an AMD Radeon RX 6600 (RADV NAVI23, Mesa 26.3.3) with a release build. Each full frame's checksum is the same in both columns.

## What is timed

`render_eye` prepares the frame, submits it, waits for the GPU and reads the picture back, in one call. **Every whole-frame time is all of that combined.** The time of a pass group is the difference between two such frames of the same round, one with the group and one without. So it is an estimate of what the group adds, on CPU and GPU together.

Each round draws every stage once, and a different one goes first each time. One Eye is drawn. The scene has:

- **geometry**: 41 textured draws with about 43,000 triangles
- **transparent**: 3 blended spheres and a sheet
- **postprocessing**: 4 passes, two of them to small images
- **overlay**: 7 batches with 73 quads

It has no bones, lights, fog or new uploads, so a frame of the game costs more. What the groups cost next to each other also depends on this scene.

## Pass groups

p50 / p95 in ms:

| | 400x240 | 800x480 | 1280x720 |
| --- | ---: | ---: | ---: |
| cleared picture | 1.34 / 1.37 | 4.78 / 4.83 | 11.26 / 11.57 |
| + geometry | 0.12 / 0.15 | 0.17 / 0.28 | 0.22 / 0.39 |
| + transparent | 0.02 / 0.04 | 0.02 / 0.18 | 0.05 / 0.25 |
| + postprocessing | 0.30 / 0.32 | 0.70 / 0.90 | 1.46 / 1.70 |
| + overlay | 0.22 / 0.26 | 0.22 / 0.39 | 0.25 / 0.72 |

Building the full snapshot takes 0.01 ms more and is not in these.

## Two surfaces

The second is an original 320x240 picture. The two are drawn one after the other. This stands in for presenting two surfaces: there is no window or swapchain, so it is not the cost of showing them.

| p50 / p95 in ms | 400x240 | 800x480 | 1280x720 |
| --- | ---: | ---: | ---: |
| the primary alone | 2.59 / 2.63 | 5.93 / 6.00 | 13.24 / 13.51 |
| both, a renderer each | 3.99 / 4.11 | 7.71 / 7.84 | 15.06 / 15.52 |
| of which the second | 1.45 / 1.48 | 1.78 / 1.82 | 1.80 / 2.16 |
| both, one renderer resized twice a frame | 4.84 / 4.89 | 8.46 / 8.66 | 16.01 / 16.62 |

- With the cached buffer, the second surface takes 0.4 to 0.5 ms.
- At 400x240 the same frame took 1.97 ms in one renderer and 2.59 ms in another. Reading the same kind of memory also varied in the separate test, from 1.1 to 1.7 ms between runs. With the cached buffer the difference is 0.84 against 1.00 ms. The reason was not looked into.

## Resizing

One renderer goes through the three sizes 20 times, with 5 frames at each. Resizing takes 0.17, 0.30 and 0.59 ms. The first frame after it is 0.36 ms slower than later ones at 400x240, 0.14 at 800x480, and no different at 1280x720. The counts of pipelines, samplers and descriptor sets do not grow.

## The bottleneck

`create_host_buffer` in `kiu-renderer/src/lib.rs` took the first memory type that is host visible and coherent for every buffer. Here that is type 2, which is not cached. That is good for what the CPU writes, but the readback buffer is read. The benchmark repeats the end of a frame on a device of its own, once for each kind of memory. At 1280x720:

| Memory | GPU clear, copy and wait | CPU copy, p50 / p95 |
| --- | ---: | ---: |
| type 2: host visible, coherent (the renderer's before) | 0.44 ms | 10.79 / 10.91 ms |
| type 5: the same, and cached (the renderer's now) | 0.44 ms | 0.35 / 0.36 ms |
| type 3: device local, host visible, coherent | 0.21 ms | 1706 / 1724 ms |

- The CPU copy of type 2 is nearly all of the cleared picture's 11.26 ms.
- The renderer now asks for cached memory for the readback buffer, and falls back to the first choice.
- On a device that lists type 3's kind first and has no cached kind, a frame would still take over a second. No such device was tested.

What is left at 1280x720 is mostly postprocessing, at 1.4 ms.

## Checks

A run ends with an error if any picture is not the expected one:

- Each stage's first picture must have the expected counts of draws and passes and change enough of the picture before it. All but postprocessing are also checked for a known color at a known place.
- Each stage's check must refuse the picture of the stage before.
- Every frame after that, in every test, must have the same checksum.

Three deliberate errors in the renderer were each refused: leaving out the last overlay after 60 frames, leaving out a draw after 60 frames while still counting it, and leaving out a filter pass.

## Needs a hook in the renderer

- GPU time of each pass group: timestamp queries around them.
- Preparing, submitting, waiting and reading back as separate times.

## Reproduce

From the repository:

```sh
cargo build --release --locked -p kiu-renderer --example bench_frame
./target/release/examples/bench_frame
```

It takes about 70 seconds. `--size 1280x720` (may be repeated), `--samples 200`, `--warmup 30` and `--pictures FOLDER` change what it does. Close other programs that use the GPU first.
