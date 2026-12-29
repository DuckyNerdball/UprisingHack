# Native Renderer Performance Benchmarks & Regression Workflow

Methodology, RX 6600 benchmark results, ranked architectural bottlenecks, optimization measurements, and repeatable regression testing for the native Vulkan renderer (`kiu-renderer`).

## 1. Instrumentation Architecture

### GPU Profiler (`kiu/crates/kiu-renderer/src/gpu_timer.rs`)

- **Sparse-pass safety**: Reads timestamp queries using `VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT` (never `WAIT_BIT`), collecting after fence completion (`finish_own` / `finish_beside`) with zero added GPU stalls or heap allocations.
- **Inactive vs measured-zero distinction**: `GpuTimings` carries `written_mask` and `active_mask` bitmasks alongside `passes_ms`. `GpuStatsAccumulator` tracks `active_frames`, `sample_count`, and `zero_count` per pass, reporting `inactive` (`active_frames == 0`) separately from `measured_zero` (`sample_count > 0 && zero_count == sample_count`).
- **Wraparound & backwards-timestamp safety**: `elapsed_ticks` masks both endpoints with `valid_mask` and rejects backwards timestamps whose modular delta exceeds half the counter range.
- **Deduplication**: `sample_seq` increments strictly on fresh valid collections; `GpuStatsAccumulator` ignores stale/duplicate reads.
- **Non-overlapping pass measurements**: `begin_pass` and `end_pass` both latch at `BOTTOM_OF_PIPE` (which adds no execution barrier in Vulkan while avoiding early `TOP_OF_PIPE` CP-prefetch overlap). `total_ms` is always measured from `[FRAME_START_QUERY (TOP_OF_PIPE), FRAME_END_QUERY (BOTTOM_OF_PIPE)]`, never by summing individual passes, and `overlap_detected` / `max_overlap_ms` verify overlap across every frame (`0` overlapping frames observed across all 13,200 RX 6600 frames).
- **Dual-screen isolation**: `second_work` owns an independent cloned timestamp `GpuTimer` pool (`beside_gpu_timings()` / `last_beside_gpu_timings()`), keeping top-screen and bottom-screen GPU metrics completely separate.

### CPU & End-to-End Instrumentation

- **Simulation & probe** (`kiu-live/src/watch.rs`): Non-overlapping stopwatch buckets (`game`, `sites`, `models`, `materials`, `lists`, `sync`, `textures`, `adapter`).
- **Renderer CPU & waits** (`kiu-renderer/src/lib.rs`, `RendererCpuTimings`): Separates CPU execution (`resource_upload_ms`, `scene_prep_ms`, `descriptors_ms`, `pipelines_ms`, `rt_prep_ms`, `cmd_record_ms`, `submit_ms`) from CPU waiting (`fence_wait_ms`, `acquire_wait_ms`, `present_wait_ms`), plus per-frame draw counts (`opaque`, `translucent`, `flat`, `filter`, `overlay`), upload counts, and pipeline/descriptor cache hits & misses.
- **Runtime Debug View**: F7 Debug window (`NativePreview::routes()`) displays smoothed top/bottom GPU pass summaries and renderer CPU exec/wait/draw/cache-miss readouts with zero per-frame allocations.
- **Machine-readable output**:
  - `kiutrace live`: `KIU_BENCH_JSON=<path>` (schema v1 summary JSON) and `KIU_BENCH_CSV=<path>` (per-frame time series).
  - `UprisingHack` live frontend: `KIU_PREVIEW_TIMING=1` + `KIU_PREVIEW_BENCH_JSON=<path>` (JSONL per interval).

## 2. Representative Benchmark Suite & Methodology

Script: [`kiu/scripts/bench_native.py`](../../kiu/scripts/bench_native.py) (unit tests: [`kiu/scripts/tests/test_bench_native.py`](../../kiu/scripts/tests/test_bench_native.py)).

- **Hardware tested**: AMD Ryzen 5 5600 (6C/12T), AMD Radeon RX 6600 (`RADV NAVI23`), Vulkan 1.4.363 (Mesa 26.3.3), Linux 7.4.0.
- **Sampling protocol**: 330 refreshes per case (`30` warmup frames excluded + `300` steady-state measured frames). Headless mode uses `render_eye_headless` (`Goes::Nowhere`, no PCIe readback stall) for top screen and `Sampled::Beside` for bottom screen (avoiding per-frame render-target resize teardown).
- **Verified workloads** (each verified via draw counts, mesh counts, and 157 captured PPM screenshots):

| Workload | Category | Resident Meshes / Textures | Mean Draws (`opq / flt / hud`) |
| --- | --- | ---: | ---: |
| `ch1_air` (`3.state`) | Air combat + river water + bloom | 29 / 49 | 47.2 / 9.0 / 7.0 |
| `ch1_air_large` (`2.state`) | Large environment vista | 64 / 42 | 84.0 / 9.0 / 7.0 |
| `ch1_land` (`6.state`) | Busy ground combat | 37 / 69 | 42.0 / 9.0 / 7.0 |
| `ch1_boss` (`8.state`) | Particle/flame-heavy boss arena | 45 / 63 | 60.6 / 10.0 / 7.3 |
| `ch1_transition` (`transitiona.state`) | Air-to-land loading & transition | 0–39 / 3–51 | 0–46 / 0–9 / 13.0 |
| `ch1_results` (`results.state`) | UI-heavy Scripted Menu over 3D | 35 / 45 | 46.0 / 9.0 / 23.0 |
| `menu_options` (`categories-options.state`) | Options Scripted Menu over 3D | 71 / 64 | 96.0 / 9.0 / 4.0 |

### Limitations

- **Chapter 18 states**: Local workspace `kiu/trace/` currently contains Chapter 1 playthrough, transition, results, and menu states; no local Chapter 18 `.state` files were present on disk. Adding Chapter 18 dialogue/gameplay workloads requires only adding entries to `WORKLOADS` in `kiu/scripts/bench_native.py`.
- **Stereo 3D**: `native_preview::refused()` currently disables native preview when Stereo 3D is active (`"not with Stereo 3D"`), so stereo native rendering is not yet benchmarkable.
- **Headless vs live windowed**: Headless `kiutrace` runs `KIUTRACE_SCALE=1` with `KIU_PREVIEW_SKIP_EMU_TOP=1` and synchronous `finish()` per refresh; CPU wait times in `kiutrace` include synchronous fence waits against emulator bottom-screen GPU work. Live windowed presentation (`UprisingHack` with `KIU_PREVIEW_TIMING=1` and `KIU_PREVIEW_BENCH_JSON`) pipelines frames asynchronously (previous frontend quiet measurements achieved 144 FPS capped / 211–315 FPS uncapped at 4× on this RX 6600; see [`r5-performance.md`](r5-performance.md)).

## 3. RX 6600 Baseline Results (40 Cases, 300 Steady Frames Each)

### 3.1 Workload & Dual-Screen Matrix (4× = 1600×960 top, 1280×960 bottom)

| Workload | Screens | GPU Top p50 / p95 (ms) | `opaque` p50 | `filters` p50 | `overlays` p50 | GPU Bottom p50 / p95 (ms) | Renderer CPU p50 (ms) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `ch1_air` | top | 2.760 / 3.027 | 1.77 | 0.81 | 0.19 | — | 0.53 |
| `ch1_air` | both | 2.713 / 2.923 | 1.75 | 0.81 | 0.18 | 1.25 / 1.35 | 0.58 |
| `ch1_air_large` | top | 4.395 / 4.764 | 3.45 | 0.80 | 0.14 | — | 0.50 |
| `ch1_land` | top | 2.682 / 3.080 | 1.64 | 0.81 | 0.14 | — | 0.42 |
| `ch1_land` | both | 2.671 / 3.034 | 1.67 | 0.79 | 0.13 | 0.87 / 0.93 | 0.42 |
| `ch1_boss` | top | 3.529 / 4.408 | 2.23 | 1.12 | 0.18 | — | 0.72 |
| `ch1_boss` | both | 3.717 / 6.657 | 2.35 | 1.15 | 0.18 | 0.61 / 0.85 | 0.74 |
| `ch1_transition` | both | 2.965 / 3.293 | 1.63 | 1.18 | 0.16 | 0.98 / 1.15 | 0.58 |
| `ch1_results` | both | 4.226 / 5.362 | 2.36 | 0.77 | **1.16** | 0.93 / 1.07 | 0.73 |
| `menu_options` | both | 2.877 / 2.972 | 1.90 | 0.80 | 0.16 | **1.48 / 1.56** | 0.75 |

### 3.2 Resolution Scaling (Top Screen Only, Baseline)

| Workload | 1× (400×240) | 2× (800×480) | 4× (1600×960) | 8× (3200×1920) | 4×→8× Ratio |
| --- | ---: | ---: | ---: | ---: | ---: |
| `ch1_air` GPU p50 / p95 | 0.607 / 0.732 | 1.053 / 1.163 | 2.760 / 3.027 | 9.125 / 9.856 | 3.31× |
| `ch1_land` GPU p50 / p95 | 0.703 / 0.819 | 1.106 / 1.296 | 2.682 / 3.080 | 8.885 / 10.154 | 3.31× |
| `ch1_boss` GPU p50 / p95 | 0.729 / 0.823 | 1.303 / 1.555 | 3.529 / 4.408 | 12.924 / 16.154 | 3.66× |

`opaque` and `filters` scale 3.3×–3.9× from 4× to 8× (4× pixel area), confirming they are **fragment-shader and memory-bandwidth bound**, not vertex- or CPU-bound.

### 3.3 Feature & Quality Matrix (4× Top Screen Only)

| Preset | `ch1_land` p50 / p95 (ms) | `ch1_air` p50 / p95 (ms) | `ch1_boss` p50 / p95 (ms) | Primary Added Pass Cost (`ch1_land` / `ch1_boss`) |
| --- | ---: | ---: | ---: | --- |
| `baseline` | 2.682 / 3.080 | 2.760 / 3.027 | 3.529 / 4.408 | — |
| `af16` | 2.707 / 3.095 | — | — | +0.025 ms (negligible) |
| `msaa4` | 3.129 / 3.532 | 3.103 / 3.356 | 3.973 / 4.903 | `opaque` +0.43–0.50 ms |
| `msaa8` | 3.819 / 4.230 | — | — | `opaque` +1.19 ms |
| `ssao` | 2.908 / 3.291 | 3.002 / 3.230 | 3.712 / 4.586 | `ao` 0.16–0.21 ms (+ `surface` 0.24 ms in Air) |
| `shadow_2048` | 2.784 / 3.176 | 2.948 / 3.363 | 3.686 / 4.461 | `shadow_map` 0.02–0.05 ms + `shadow_apply` 0.09–0.10 ms |
| `rt_shadows` | 5.406 / 5.968 | — | — | `rt_build` 0.41 ms + `rt_apply` **2.46 ms** |
| `rt_reflections` | 3.197 / 3.675 | — | — | `rt_build` 0.40 ms + `rt_apply` 0.36 ms |
| `rt_combined` | 5.681 / 6.300 | 4.721 / 6.031 | **11.776 / 16.100** | `rt_build` 0.40–0.42 ms + `rt_apply` **2.83 / 7.78 ms** |
| `post` | 2.731 / 3.136 | — | — | `post` 0.07–0.22 ms |
| `max_practical` | 6.928 / 7.504 | 5.850 / 7.033 | **12.884 / 17.550** | Combined RT + 4× MSAA + SSAO + Post |

## 4. Ranked Architectural Bottlenecks & Recommendations

1. **Full-Resolution 4–8 SPP Ray-Traced Shadow Queries (`rt_apply`: 2.46–7.86 ms p50, 11.40 ms p95 in Boss)**
   - *Cause*: `rt.rs` traces 4 closest-hit rays/pixel on rigid surfaces and 8 closest-hit rays/pixel on skinned meshes at full 1600×960 resolution. When a large skinned boss (Twinbellows) fills the viewport, `rt_apply` alone consumes 7.8–11.4 ms, pushing `max_practical` p95 past the 16.67 ms 60 FPS GPU budget.
   - *Recommendation*: Evaluate half-resolution RT shadows with edge-aware bilateral upsampling (same pattern already used by `ao.rs`), or temporal accumulation / 1–2 SPP with spatial denoising.
2. **Main Fragment Uber-Shader & Normal Attachment Overhead in `opaque` (1.64–3.45 ms at 4×; 5.17–8.06 ms at 8×)**
   - *Cause*: Every opaque/translucent/filter/overlay fragment runs the unified 6-stage TEV + directional/hemisphere lighting + fog + normal-map uber-shader (`SCENE_FRAGMENT_GLSL`), and the main render pass unconditionally writes the `R8G8B8A8_UNORM` smooth-normal attachment even when no screen-space effect (AO, shadows, RT) is active.
   - *Recommendation*: Specialize a lightweight fast-path fragment shader for 2D overlays/filters and unlit/simple TEV draws, and lazily allocate `normal` (like `material_target`) when no effect reads it.
3. **Full-Resolution Intermediate Bloom/Glow Filter Passes (`filters`: 0.79–1.18 ms at 4×; 2.83–4.34 ms at 8×)**
   - *Cause*: `FilterImages` copies the entire `color_image` (`cmd_copy_image` at full 4×/8× resolution) and runs 9–10 filter passes using the full scene uber-shader with broad `MEMORY_WRITE -> MEMORY_READ|WRITE` barriers.
   - *Recommendation*: Specialize a minimal filter fragment shader and tighten barrier stage/access masks.
4. **Per-Batch Render Passes & Redundant Barriers in Flat/Overlay Rendering (`overlays`: 0.16–1.16 ms top, 0.61–1.48 ms bottom)**
   - *Cause*: Previously, `Overlays` called `FilterImages::begin()` (re-clearing all filter work images unnecessarily) and opened/closed a separate `vkCmdBeginRenderPass` + full-pipeline barrier for every single overlay batch (up to 23 render passes in `ch1_results` and 15+ on the bottom screen).
   - *Status*: **Fixed in Phase 4** (commit `3e90a968`).
5. **Emulator & Command-List CPU Time (`game`: 4.6–10.5 ms, `lists`: 1.3–2.2 ms vs Renderer CPU `0.42–0.75 ms`)**
   - *Cause*: At 1×–4× baseline without RT, the pipeline is strictly CPU-bound in recompiled game execution and PICA command-list scanning; native renderer CPU work is under 0.75 ms/frame with near-zero steady-state pipeline/descriptor misses.

## 5. Phase 4 Optimization Before-and-After Measurements

### 5.1 Pass Coalescing & Zero-Copy Bone Upload (`3e90a968`)

Commit `3e90a968` coalesced consecutive `FilterImages` passes sharing the same target without intermediate dependencies, added `FilterImages::begin_overlays()` to avoid clearing filter work images during overlays, skipped redundant `SHADER_READ_ONLY_OPTIMAL` read-after-read barriers, and eliminated the temporary `Vec<u8>` copy when uploading `frame_bones`.

- **Correctness**: 102/102 `kiu-renderer` unit tests passed; **157/157** captured PPM screenshots across all 7 workloads matched **byte-for-byte** (`0` mismatches).
- **RX 6600 Before → After (300 steady frames at 4×)**:

| Case | `overlays` p50 (ms) | `gpu_top` p50 (ms) | `gpu_bottom` p50 (ms) |
| --- | ---: | ---: | ---: |
| `ch1_air` (top) | 0.187 → **0.119** (-36.5%) | 2.760 → **2.472** (-10.5%) | — |
| `ch1_air` (both) | 0.183 → **0.119** (-34.9%) | 2.713 → **2.473** (-8.8%) | 1.252 → **1.086** (-13.3%) |
| `ch1_land` (top) | 0.135 → **0.075** (-44.2%) | 2.682 → **2.619** (-2.4%) | — |
| `ch1_boss` (top) | 0.177 → **0.117** (-34.2%) | 3.529 → **3.378** (-4.3%) | — |
| `ch1_transition` (both) | 0.163 → **0.098** (-40.0%) | 2.965 → **2.764** (-6.8%) | 0.979 → **0.885** (-9.6%) |
| `ch1_results` (both) | 1.159 → **0.934** (-19.4%) | 4.226 → **4.004** (-5.3%) | 0.932 → **0.869** (-6.7%) |

### 5.2 RT Shadow Sampling & Unnecessary Full-Resolution Attachments (`9fdf9280`, `027af8ba`)

#### Full-Resolution Attachment Audit & Savings

| Attachment | Size at 4× (1600×960) | Size at 8× (3200×1920) | Previous Behavior | New Behavior (`9fdf9280` / `027af8ba`) |
| --- | ---: | ---: | --- | --- |
| `normal` + MSAA `smooth.normal` (`R8G8B8A8`) | 6.1 MB (1×), 30.7 MB (4× AA), **55.3 MB** (8× AA) | 24.6 MB (1×), 122.9 MB (4× AA), **221.2 MB** (8× AA) | Always allocated, written, and resolved | **Lazy (`with_normal`)** — allocated only when SSAO, shadow maps, or RT are active |
| `readback_buffer` (host-visible RGBA8) | 6.1 MB top + 4.9 MB bottom | 24.6 MB top + 19.7 MB bottom | Eagerly allocated & zero-filled on startup and every resize | **Lazy (`ensure_readback_buffer`)** — allocated only on `Goes::ToCpu` |
| `RtPass::scene_copy_image` (`R8G8B8A8`) | 6.1 MB | 24.6 MB | Always allocated with RT, and redundantly copied during RT shadows | **Lazy (`ApplyTargets::refl`)** — allocated & copied only when RT reflections are active |
| `FilterImages::copy` (`R8G8B8A8`) | 6.1 MB top + 4.9 MB bottom | 24.6 MB top + 19.7 MB bottom | Always allocated even for overlay-only/bottom screen | **Lazy (`ensure_copy`)** — allocated only when a filter pass reads `Image::Picture` |
| `material_target`, `PostPass::src_image`, `TranslucentPass::seed_image`, `SurfacePass::kept_depth`, `AoPass::ao_image` (half-res) | — | — | Already lazy / conditional on active effects | Verified no unnecessary allocation |

#### RT Shadow Optimizations (`9fdf9280`)

- Removed the unused `copy_color_to_scene` inside `if do_shadows` (eliminating an entire full-res image copy + 2 barriers per frame under RT shadows, and removing a duplicate copy under combined RT).
- Added half-resolution (`(w+1)/2 × (h+1)/2`, `R8_UNORM`) RT shadow tracing + full-resolution 3×3 depth/normal/skinned-boundary bilateral upsampling & multiplicative composite for output widths `> 640px` (`2×/4×/8×`), keeping direct 1:1 full-res tracing at `<= 640px` (`1×` and unit tests).
- Skipped 4 redundant neighbor `view_pos()` matrix transforms when smooth normals are valid (using a lightweight linear-Z helper for `edge_jump`).
- Added deterministic adaptive 4→8 sample refinement on skinned characters: 4 evenly spaced primary rays run first; the 4 interleaved refinement rays run only on penumbra/contact boundaries where primary rays disagree or hit close folds.

#### Verification & RX 6600 Before → After (300 steady frames at 4×)

- **Tests & visual check**: 112/112 `kiu-renderer` unit tests pass (including `half_res_rt_shadow_darkens_occluded_floor_without_allocating_refl_copy` and extended lazy normal/material/readback lifecycle assertions). Side-by-side 4× RT screenshots (`ch1_air`, `ch1_land`, `ch1_boss`) show crisp silhouettes with no haloing (98.3%–98.9% of pixels within 16/255 of full-res reference; mean diff 0.70–1.12/255).

| Case (4× Top Screen) | `opaque` p50 (ms) | `rt_apply` p50 / p95 (ms) | `gpu_top` p50 (ms) | `gpu_top` p95 (ms) |
| --- | ---: | ---: | ---: | ---: |
| `ch1_land` baseline | 1.64 → **1.57** | — | 2.68 → **2.57** (-4.3%) | 3.08 → **2.92** (-5.3%) |
| `ch1_land` 4× MSAA | 2.14 → **1.95** (-8.9%) | — | 3.13 → **2.93** (-6.5%) | 3.53 → **3.30** (-6.5%) |
| `ch1_land` 8× MSAA | 2.83 → **2.52** (-11.0%) | — | 3.82 → **3.55** (-7.0%) | 4.23 → **3.91** (-7.6%) |
| `ch1_air` baseline | 1.77 → **1.65** (-6.8%) | — | 2.76 → **2.58** (-6.4%) | 3.03 → **2.83** (-6.6%) |
| `ch1_air` 4× MSAA | 2.14 → **2.00** (-6.5%) | — | 3.10 → **2.94** (-5.2%) | 3.36 → **3.18** (-5.1%) |
| `ch1_land` RT shadows | 1.50 → **1.41** | 2.46 / 2.84 → **1.16 / 1.46** (-53%) | 5.41 → **4.08** (-24.6%) | 5.97 → **4.43** (-25.7%) |
| `ch1_land` RT combined | 1.48 → **1.42** | 2.83 / 3.18 → **1.53 / 1.80** (-46%) | 5.68 → **4.43** (-22.1%) | 6.30 → **4.83** (-23.4%) |
| `ch1_land` max practical | 2.09 → **2.01** | 2.99 / 3.31 → **1.61 / 1.94** (-46%) | 6.93 → **5.49** (-20.7%) | 7.50 → **5.94** (-20.8%) |
| `ch1_air` RT combined | 1.27 → **1.23** | 1.45 / 2.42 → **0.97 / 1.30** (-33%) | 4.72 → **4.19** (-11.3%) | 6.03 → **4.87** (-19.3%) |
| `ch1_boss` RT combined | 2.05 → 2.09 | 7.78 / 11.13 → **3.22 / 4.55** (-59%) | 11.78 → **7.26** (-38.4%) | 16.10 → **9.64** (-40.1%) |
| `ch1_boss` max practical | 2.60 → 2.67 | 7.86 / 11.40 → **3.33 / 4.68** (-58%) | 12.88 → **8.42** (-34.7%) | 17.55 → **10.98** (-37.4%) |

## 6. Repeatable Regression Workflow

Run from `kiu/` after building `cargo build --release --locked -p kiutrace`:

```sh
# 1. Verify workloads (draws, meshes, screenshots)
python3 scripts/bench_native.py run --suite verify --out trace/bench/verify

# 2. Run fast regression suite (30 warmup + 300 steady frames across 7 cases)
python3 scripts/bench_native.py run --suite quick --out trace/bench/candidate

# 3. Compare against a saved baseline (exits non-zero on regression)
python3 scripts/bench_native.py compare \
    trace/bench/rx6600-baseline/suite.json \
    trace/bench/candidate/suite.json \
    --fail-on-regression

# 4. Run full 40-case matrix (workloads + 1x/2x/4x/8x scaling + all feature presets)
python3 scripts/bench_native.py run --suite full --out trace/bench/rx6600-full --csv
```

Default regression thresholds: `> +5%` on frame p50/p95, CPU exec p50, or GPU total p50/p95; `> +10%` on any active GPU pass p50 (minimum `+0.05 ms` to ignore sub-50µs noise). Also reports frame-time standard deviation spikes and CPU-bound ↔ GPU-bound shifts.
