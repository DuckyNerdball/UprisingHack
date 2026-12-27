# R5 single-player performance plan

**First goal** — Sustain 60 FPS in the [native frontend preview](r5-frontend.md) on a Radeon RX 6600 at **4× internal resolution**. Then evaluate 120 Hz in High Refresh Mode with gameplay at normal speed. Keep ray tracing, upscaling and multiplayer outside this round.

## Baseline and budget

The December 27 gameplay log showed 35–42 frames emulated and shown per second during slow stretches. Samples took roughly 13–16 ms emulating and 11–13 ms showing. At 40 FPS a frame takes 25 ms, so reaching 60 requires saving about 8.33 ms per frame. These CPU timings include waits. They cannot establish how much GPU work each renderer costs. The preview currently draws the emulator picture as a fallback even when native output succeeds.

| Operation | Target | Screen | Before → after | Acceptance |
| --- | --- | --- | --- | --- |
| Reduce | Frame time | Air Battle | Variable rate → sustained 60 FPS | Pass the 60 FPS checks during flight and effects |
| Reduce | Frame time | Land Battle | Variable rate → sustained 60 FPS | Pass the same checks while turning and moving |
| Reduce | Frame time | Boss encounter | Variable rate → sustained 60 FPS | Pass the same checks during attacks and recovery |

## 1. Establish matched measurements

Use the same revision, device, driver, window dimensions, layout, refresh setting and input sequence for each pair. Record the actual render extents of both screens. Use isolated settings and benchmark data. Keep private inputs and captures local.

- Compare preview off, current preview on and each candidate in the actual frontend. Alternate run order. Use slots 3, 6 and 8 separately. Warm up for 10 seconds and measure 60 seconds three times per case. Report startup and transition stalls separately. If the input path diverges, discard that pair and record why.
- Record emulated frames, shown frames, new native pictures per screen, fallback counts and reasons, elapsed game time, CPU stage times, GPU timestamps where available, fence waits and frame intervals. Report median, p95, p99 and missed deadlines. Keep the two screens separate. Avoid readback during timed runs.
- Run all acceptance comparisons at 4× using an isolated settings copy with `resolution = 4`. Verify 1600×960 for the top screen and 1280×960 for the bottom screen when visible. Test single-screen and Dual Screen Mode separately. Keep window size fixed between candidates. Use 1× and 2× only for scaling diagnostics. The December 27 slow run was logged at 8×. The settings key `resolution` controls internal rendering, while `scale` controls window size. Keep `scale` unchanged.
- Use a separate correctness run for matching frame markers and images. A faster run that drops draws, repeats stale images, falls back more often or changes simulation speed fails.

## 2. Acceptance and rollback

| Gate | Proposed pass criteria for each measured scenario |
| --- | --- |
| 60 FPS at 4× | At least 59.5 FPS emulated and shown on a 60 Hz target in every run. p95 frame work at most 16.67 ms. Fewer than 1% of shown intervals over 25 ms. |
| 120 Hz at 4× (stretch) | Only after 60 passes. At least 119 new pictures per second on a suitable display, p95 work at most 8.33 ms, normal gameplay speed. Report duplicated or interpolated frames separately. |
| Correctness | No new image differences, stale screens, missed touch releases, audio underruns or resource growth. Preview off restores baseline input, output and pacing. |
| Lifecycle | An uninterrupted Chapter 1 run covers landing, Land Battle, boss and results. Verify two reloads and teardown separately. Record native coverage by phase under the [R5 gate](../RECONSTRUCTION_ROADMAP.md#r5-acceptance-log). |

Run from `kiu/` after integration.

```sh
python3 -m unittest scripts/tests/test_check_preview_recovery.py scripts/tests/test_pace_live.py
cargo test --locked --profile iter -p kiu-live
cargo test --locked --profile iter -p zakuro --lib native_preview
python3 scripts/check_preview_recovery.py --strict-gpu
```

Reject regressions and disable the candidate independently of the preview. If 60 FPS remains out of reach, publish the remaining milliseconds by stage and repeat the highest-cost experiment. Keep 120 Hz experimental until measured. Performance results alone do not close R5.

## First 4× frontend samples — December 27

The release executable ran six muted, top-only checkpoint samples on the RX 6600 with neutral replay input, High Refresh Mode and isolated settings. The loader confirmed 4× in all six runs. The table gives the median and lowest logged game FPS from seconds 4 through 14 after launch, using roughly half-second reporting intervals. These are single runs per condition. They do not establish frame-time percentiles, native coverage or sustained 60 FPS. Timed termination excludes shutdown testing.

| Checkpoint | Preview off median / low | Preview on median / low |
| --- | ---: | ---: |
| Air, slot 3 | 91.0 / 72.2 | 90.2 / 34.8 |
| Land, slot 6 | 124.8 / 53.7 | 119.7 / 93.7 |
| Boss, slot 8 | 141.0 / 131.4 | 97.3 / 88.4 |

Prioritize replaying slot 3 across the slowdown at 12.98 seconds. The 34.8 FPS interval averaged 25.0 ms emulating and 3.7 ms showing. Split simulation, probe and GPU waits before attributing the slowdown. Repeat slot 8 to check the median cost of preview. Use the matched protocol above before accepting any optimization.

## Repeated 4× checks — Air and boss

On December 27, the same RX 6600 ran two more comparisons per checkpoint with the order reversed for the second pair. Each run used the release binary (SHA-256 prefix `2657825b7ee1`), top screen only, muted audio, isolated settings, neutral replay and High Refresh Mode. The logs confirmed 4× and the requested preview setting. Each process ran for about 20 seconds before timed shutdown.

The figures below use the same reporting intervals for each metric, ending between seconds 4 and 20. FPS is the time-weighted mean of the logged rates. The low is the lowest roughly half-second rate. Stage times weight the logged means by estimated frame count. They include CPU waits. These short samples cannot establish per-frame p95, native coverage, shutdown behavior or full acceptance.

| Checkpoint and pair | Off FPS | On FPS | On low | On emulation / presentation (ms) |
| --- | ---: | ---: | ---: | ---: |
| Air 1 | 144.0 | 73.1 | 47.2 | 12.01 / 1.64 |
| Air 2 | 144.0 | 127.9 | 108.3 | 7.25 / 0.55 |
| Boss 1 | 141.0 | 96.6 | 85.7 | 9.89 / 0.46 |
| Boss 2 | 142.7 | 97.2 | 86.5 | 9.82 / 0.46 |

Air 1 had 14 of 32 intervals below 60 FPS with preview enabled, totaling about 7.1 seconds. Air 2 had none. The worst intervals occurred at 11.80 and 12.57 seconds, respectively. A consistent performance cliff at second 13 is unconfirmed. Capture slow and fast runs with matching scene markers before assigning a cause.

The boss comparison consistently costs about 3.2–3.3 ms more per frame with preview enabled. Off, the emulation stage took 6.73 and 6.30 ms. On, it took 9.89 and 9.82 ms. Use this stable comparison to separate probe time from GPU waits inside emulation. Record presentation route per surface so fallback cannot pass as an optimization.

## Frontend timing follow-up — December 27

Release binary `32f5a4553a55` ran four muted 4× top-only samples with [timing enabled](r5-frontend.md#measuring-the-frontend), using the same neutral input and seconds 4–20. Times are CPU wall milliseconds per frame. Probe includes lists and explicit sync. Native fence waits occur during presentation.

| Run | Mean FPS | Probe | Lists | Explicit sync | Native fence | Top fresh / reused / fallback |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Boss 1 | 96.8 | 1.76 | 1.104 | 0.049 | 0.005 | 1564 / 0 / 0 |
| Air 1 | 128.2 | 1.47 | 0.967 | 0.034 | 0.005 | 2056 / 8 / 0 |
| Air 2 | 126.3 | 1.47 | 0.960 | 0.035 | 0.005 | 2032 / 4 / 0 |
| Boss 2 | 96.2 | 1.75 | 1.074 | 0.046 | 0.005 | 1551 / 0 / 0 |

No interval fell below 60 FPS. The intermittent Air slowdown remains unexplained. Command lists consistently account for over 60% of measured probe time. Profile list traversal first. The game bucket still contains emulator GPU waits and per-step dispatch, so the remaining boss cost cannot yet be attributed to either. These measurements do not establish GPU execution time or dual-screen performance.

## Command-list changes and verification

The texture synchronization scan now decodes materials without constructing a register map for tracing. It borrows texture face addresses directly. The uniform collector retains its scratch allocation across register resets. Lighting and fog tables reuse a key only after the full table is available. A changed word invalidates its own table. The probe checks residency before reuse because a stage transition can retire the adapter copy independently.

The release trace tool loaded slots 3, 6, 8 and 3 in order with 90 refreshes each, using `pace 90 draw slotN.csv check`. Both runs used the recompiled library and a 4× emulator setting. The trace tool's own comparison targets are fixed at 800×480 and 640×480. All 714 image digests matched in sequence, including refresh indices and dimensions. Cycle, instruction, list and draw totals matched for each segment.

| Trace sample | Earlier list p50 (ms) | New list p50 (ms) |
| --- | ---: | ---: |
| Air after reload | 1.748 | 1.414 |
| Land | 2.206 | 1.335 |
| Boss | 2.421 | 1.580 |

Medians use refreshes 10–89 of the last visit to each slot. This is a correctness run with readback and a single timing pair. Other stages also varied, so these deltas are indicative. They are not frontend FPS estimates.

The short frontend comparison used `32f5a4553a55` and `cc958a31d73c` with preview timing enabled and core host timing disabled. The measurements cover samples ending in seconds 4–16, with isolated 4× settings, neutral input and the top screen visible. Every measured request drew a fresh native picture.

| Checkpoint | Earlier → new list ms/frame | Earlier → new mean FPS |
| --- | ---: | ---: |
| Air | 1.718 → 1.346 | 76.5 → 79.0 |
| Boss | 1.738 → 0.849 | 60.8 → 73.2 |

The Air comparison had similar costs outside list processing. The boss comparison also saw the game bucket change from 12.36 to 10.82 ms, so do not attribute the entire FPS difference to this patch. Earlier runs of the same baseline were faster than either build in this pair. Repeat under controlled load before drawing conclusions about sustained performance.

### Remaining host overhead

Separate boss runs with `KIU_HOST_TIMING=1` gave the following CPU wall milliseconds per emulation call. These spans can overlap. Timing individual interpreter steps costs extra, so use this as a guide to the next experiment.

| Preview | Interpreted | Hooks | Compiled | System calls | GPU commands within calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| Off | 0.047 | 0.101 | 3.155 | 4.316 | 2.443 |
| On | 1.449 | 1.091 | 1.905 | 2.081 | 1.384 |

The largest increases are interpretation and hook processing. CPU time in GPU command submission fell in this pair. The next diagnostic should count interpreted instructions and hook invocations per frame without per-step clock reads. Compare preview off and on at matched scene markers. Check the frequency of fallback to interpretation before changing probe coverage.

## Compiled preview hooks, redundant-top skip, and batched texture uploads — December 27

1. **In-place compiled hooks**: Pinned the 32 USA preview sites into `PinnedHooks` and `stamp()` (`crates/zakuro/src/recompile.rs`), wired `Observation` / `run_frame_with_hooks` through `recompiled::hook()` with a read-only fast path (`aim_mouse::is_hook_address`), and kept selective interpreter fallback for older libraries. In the 90-refresh `kiutrace` check (714 image digests matched identically, 0 single-instruction fallbacks inside recompiled code):
   - Air (slot 3): `1,981,413 → 36,462` interpreted instructions (**97.4606% → 99.9534%** native)
   - Land (slot 6): `1,932,961 → 84,783` interpreted instructions (**97.9386% → 99.9098%** native)
   - Boss (slot 8): `2,567,589 → 97,504` interpreted instructions (**97.3050% → 99.8980%** native)
2. **Command-list scanning**: Replaced `BTreeMap`s for fixed attributes, shader uniforms, lighting LUTs and fog LUT in `kiu-live/src/resources.rs` with fixed arrays/bitsets, added `Material::decode_textures` + texture-register dirty tracking in `read_by()`, and replaced the `write_register` byte loop with a mask LUT.
3. **Skipping redundant emulator top-screen draws**: Added `Gpu::set_extra_unseen_target` (`crates/zakuro-gpu/src/lib.rs`) and skipped emulator `LEFT_EYE` (`0x18080000`, `0x011FF100`) draws in `NativePreview` while a valid native top picture is live (controlled by `KIU_PREVIEW_SKIP_EMU_TOP`, default on; `=0` restores dual-render). Removing emulator GPU contention dropped native `fence` waits from `0.51–1.03 ms` to `0.005 ms` without needing extra in-flight renderer slots (a prototype `own_spare` double-buffer caused 3–14 ms vblank stalls under dual-render and was reverted).
4. **Batched in-command-buffer texture uploads**: Added a persistent grow-only `staging_buffer` per `Work` slot in `kiu-renderer` and recorded all layout transitions and `cmd_copy_buffer_to_image` calls at the start of the frame's own command buffer before `cmd_begin_render_pass`, removing mid-frame `vkWaitForFences` drains. All 714 `kiutrace` digests matched identically, and total upload CPU time dropped 6–10× (`upload_max`: `57.65 → 5.53 ms` Land, `47.11 → 4.51 ms` Boss, `13.30 → 3.66 ms` Air).

4× RX 6600 live frontend samples (muted, top-only, neutral replay, High Refresh Mode, seconds 4–13, `32 in-place, 0 fallback`):

| Checkpoint | Median FPS (min) | Emulating | `game` | `lists` | `fence` | `upload` median (max) | Top `[fresh/reused/fb]` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Boss (`skip=0`, dual-render) | 97.9 (89.5) | 9.00 ms | 7.65 ms | 0.62 ms | 0.529 ms | — | `939 / 0 / 0` |
| Boss (`skip=1`, batched upload) | 143.9 (51.7) | 4.60 ms | 3.29 ms | 0.63 ms | 0.005 ms | 0.016 ms (0.036 ms) | `1260 / 12 / 0` |
| Air (`skip=1`, batched upload) | 143.9 (143.8) | 3.30 ms | 2.17 ms | 0.63 ms | 0.005 ms | 0.013 ms (0.025 ms) | `1441 / 0 / 0` |
| Land (`skip=1`, batched upload) | 144.0 (143.9) | 5.00 ms | 3.72 ms | 0.65 ms | 0.005 ms | 0.015 ms (0.030 ms) | `1444 / 0 / 0` |
