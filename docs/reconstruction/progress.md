# Reconstruction progress

## Tapestry opacity

Both Vulkan paths preserve the console pixel footprint for positively biased
red-channel opacity masks on texture 1. Checked the [doorway tapestry](../../kiu/analysis/FINDINGS.md#tapestry-opacity-at-higher-resolutions)
at 3× against 1×, including native SSAO on and off. Other masks using this
combiner and other regions remain untested.

## Native only in the menus, 30 December 2026

Random input in 36 menus found kinds of picture that Native only could not draw, some for up to 25 seconds at a time. [r5-frontend.md](r5-frontend.md#native-only) has each cause and fix.

- **After the fixes**: 20 seconds in each of the 36 menus, with the console's menus and with the port's, refused nothing but the black bottom screen for 0.2 seconds as a battle loads. Six more runs of 25 to 40 seconds from File Select, the main menu and Practice Range did the same. All 75 parts of the 25 chapters, 5 seconds each, refused nothing.
- **Held against the emulator** at 2x: the longer shadow of Magnus and Gaol, the first scene after File Select and a How to Play title are 0.03 to 0.6 of 255 apart on average.
- **Not checked**: the AR viewer with a camera, whose picture is black without one, Windows, other graphics cards, whole chapters by hand, and frame times, as the graphics card was busy.

## Facial animation in High Refresh Mode

Chapter 19 Land on the USA build showed a white flash and a split mouth during speech. Both renderers now record a whole mouth expression for each draw. At 144 Hz the six affected native frames and four affected compatibility frames changed. The other 57 frames matched byte for byte. Check other face materials and regions separately. See [Pit’s mouth during dialogue](../../kiu/analysis/FINDINGS.md#pits-mouth-during-dialogue).

## Battle target markers

The native and emulated draw paths share the target triangle size setting before sprite expansion. Chapter 1 Land supplies both item and enemy triangle fixtures. Check for alternate sheets in other chapters and regions.

## R5 text and flat pictures, 28 December 2026

All text the game composes itself, not only dialogue, is now composed again at the picture's size, and flat art is read by a better curve. Texture packs and Dynamic Input Textures work in the native renderer. The world's anisotropy, LOD bias and cutouts no longer reach the pages of Scripted Menus. [ui-rendering.md](ui-rendering.md) has the causes, the rules, the comparisons and the limits.

- At 1× both battle screens compared are the same as before, byte for byte. At 4× nothing outside of flat draws changed.
- Art still has one texel for each console pixel, which only a pack can improve.
- Letters are sharp whatever font is in memory. A save state from another computer gets this computer's font, and a dumped font or words from before the renderer watched are read by their outline. Button symbols have finer sheets of their own, and a pack's font sheet counts as soon as it is loaded.
- Checked with states from a computer with another font, the same font left as if it were a dump, Battle Results drawn while watched, the credits, and a pack's test sheet that loads late.
- Lettering that is a picture in the game's files, such as titles, `SCORE`, digits and the names in the credits, needs a pack.
- Not checked: other languages, a dump from a real console, a pack with a real font, and the two fonts in the game's own files, which were not seen in use.

## R5 battle subtitle clarity, 28 December 2026

Compared the same two ticks from each Chapter 1 checkpoint 2, 3, 4, 5 and 8 before and after replacing the active narration image. At 1600×960 only the subtitle rows changed. The high-resolution mask retained line breaks, fading foreground and drop shadow. Chapter 18 Land Battle also showed sharp one- and two-line dialogue after a local `debugwarp 17 0` with `narrtop`. The initial hand close-up and other languages remain unverified. For a visual check use Upper subtitles in the native preview at 4× or higher. Check a fade, a change of speaker and a two-line message. The shared-font sheet replacement and the narration image have separate paths.

## R5 smooth normals and subdivision, 28 December 2026

The scene pass writes interpolated view-space normals to a separate RGBA8 attachment. Its alpha records validity. SSAO, directional shadow maps, ray-traced shadows and reflections use the resolved normal when coverage and length are sufficient. Missing or zero normals fall back to depth. Rigid and skinned meshes use the same path. Each screen owns its attachment. The extra image costs four bytes per pixel plus four per MSAA sample before resolve.

On RX 6600, `KIU_RENDERER_REQUIRE_GPU=1 cargo test --locked -p kiu-renderer -- --test-threads=2` passed 90 tests. The AO corner test changes only the normals, checks the result at 1×, requested 4× and 1× again, and compares zero normals with missing normals.

For a visual comparison, load a local Chapter 18 checkpoint in the flower field. Capture the front of the girl and then walk toward the fence. Compare shadows off, 8192 shadow maps, RT shadows and SSAO at matching ticks. In a temporary headless replay at 1600×960 with 8× AA requested, four frames with effects disabled matched the previous renderer byte for byte. The hard triangular shadows on the dress and arms softened. A dark shadow on the side of the dress remained with the 8192 map.

Two local subdivision experiments projected edge midpoints using the endpoint normals and interpolated UVs, colors, tangents and joint weights before skinning. Splitting every edge changed 938 vertices and 1,081 triangles to 2,900 vertices and 4,324 triangles and opened a seam across the hair. Splitting only edges shared by two triangles gave 2,219 vertices and 3,643 triangles, closed the visible seam and rounded the chin. Both retained the skirt shadow. Neither variant ships. Check joint deformation, split vertices and frame time across more models before considering an opt-in mode.

## R5 ray-traced character shadows, 28 December 2026

On RX 6600, the Chapter 18 girl cast no visible shadow on the dirt path with the previous skinned receiver mask. A headless replay at 1600×960 compared shadows off, the previous shader and the updated shader at matching ticks. The updated shader restored the ground silhouette and shading on the dress in the flower field. The unshadowed images matched across runs.

To repeat with a local Chapter 18 checkpoint, walk from the flower field to the dirt path and compare the same pose with Shadows off and Ray Traced. Check the front view, the back of the dress, the arms and the ground beside the feet. Run `cargo test --locked -p kiu-renderer rt::tests::` on RT hardware for the synthetic skinned caster and receiver check. Other character scales and the cost of eight samples on skinned surfaces still need wider testing. The 8192 shadow map uses a separate shader and can still show triangular patches.

## R0 — standalone foundations

- `kiu-recon` validates the USA inventory, sparse annotation file, finding references and declared calls. Run [report](tooling.md) for current counts.
- Initial inventory contains 49,236 candidate entries. Six camera functions have analysis records. Zero implementations have been differentially verified or activated through this workbench. Unannotated entries may already have research elsewhere.
- `kiu-engine` owns camera samples, continuity checks and replacement selection policy. Synthetic tests cover cuts, tick discontinuity, Air Battle to Land Battle and routing prerequisites.
- No runtime adapter, isolated execution harness, Ghidra write-back, asset cache, native renderer or SDK is active. The current frontend has no dependency on these crates.

## Next evidence — R1

Use the player captures below for local comparisons. A repeatable continuous run from loading through completion remains open. Capture projected landmarks and identify transition boundaries. Existing Chapter 8 observations are a cross-check only.

The first unresolved R2 question is whether the same submission path yields the active world camera in both battle types. Record pass order and Eye before selecting a sample. See [scene extraction](scene-extraction.md) and the [roadmap](../RECONSTRUCTION_ROADMAP.md).

When updating this page, include the gate, test command or replay recipe, observed result, unsupported cases and next question. Keep private captures local.

## R1 initial warp tests — 26 December 2026

Before the player captures below, the loadable USA slots checked had no active Chapter 1 battle. Slot contents change. Identify a source by digest and verify its stage with `debuglive` before reusing older notes.

In an isolated kiutrace data directory, load the Chapter 15 Air Battle source (SHA-256 prefix `ea8469d18cd`), issue `debugwarp 0 N`, run 360 frames with neutral input and save locally. The three captures under `kiu/trace/reconstruction/state-audit/` are:

| N | File | Observed target | SHA-256 prefix |
| --- | --- | --- | --- |
| 0 | probe0.state | Opening flight | 8c2cc197c977 |
| 1 | probe1.state | Land Battle turning tutorial | 96a6927747df |
| 2 | probe2.state | Twinbellows introduction | f2d77ce8b28c |

Reloading each with the local recompiled library and software rendering gave identical top-screen pixels after ten neutral frames in two independent runs. This checks short replay stability only. Warps inherit the source loadout and bypass natural chapter entry. R1 remains open for an uninterrupted run including the air-to-land transition, Chapter Results and unloading.

## R1 player checkpoints — 26 December 2026

Use the local snapshots in `kiu/trace/reconstruction/ch1-playthrough/` for the USA build. These supersede the warped states for camera comparisons. Check the digest before using any numbered slot. The synchronized folder held older saves at audit time.

| Slot | SHA-256 prefix | Observed after ten neutral frames |
| --- | --- | --- |
| 2 | 4c9e6db1037c | Opening flight, dialogue above the clouds |
| 3 | b4da7100e1b9 | Air Battle over water with multiple targets |
| 4 | 176ad4afaf21 | Air Battle over the city, landing prompt |
| 5 | 45e1f2ed11f0 | Land Battle turning tutorial |
| 6 | 6fab68fb9bf9 | Land Battle outdoors with enemies |
| 7 | 4a51f52b1018 | Red corridor before the boss |
| 8 | f338080b397c | Twinbellows fight |
| 9 | 4c4eb9c32386 | Twinbellows defeat sequence |

The frontend log shows Vulkan at 8× on a Radeon RX 6600, variable-step High Refresh Mode and a 143.98 Hz display. Slot 3 was reloaded and saved again after slot 9, followed by slot 4. The numbered states are independent samples. No continuous input recording was identified.

For each snapshot run two fresh kiutrace processes with separate `KIUTRACE_DATA_DIR` directories, the same local `KIUTRACE_LIB` and default software rendering. The harness and library SHA-256 prefixes were `000a9d6ffeac` and `54d06270e25e`. From `kiu/`, the local scripts `2a.script` through `9b.script` under the capture directory use `load`, `debuglive`, `run 10`, `debuglive` and `shot`. Both screen images matched byte for byte for all eight pairs. This checks short replay stability within the harness. It does not establish Vulkan parity or full-run determinism.

Use slots 3 and 6 for moving targets, 4 and 5 for camera history across the transition, and 7 and 8 for the boss area change.

### Derived checkpoints and limits

Frames below are relative to load in the software harness with neutral input.

- Slot 4 reached a black loading screen by frame 480. The health reading was unavailable at samples 480 through 720 while the stage still said Air Battle. At 840 the stage said Land Battle and the landing was visible. Treat the loading interval as a break in camera history. The stage label alone would miss its start.
- Both screens matched across two runs at each 60-frame sample through 600 and at 600, 720, 840, 960 and 1080 in a second pair of runs. The two serialized states at 600 differed despite matching images. The cause is unverified. The local loading checkpoint `transitiona.state` (prefix `cbf1dbb7fb3d`) reloaded successfully.
- Slot 9 displayed a results tally at frame 480. Both screens matched on two runs at 600. The local `results.state` (prefix `6e6fb45d4abb`) reloaded with 32,180 points and 353 hearts. The stage still reported the boss area on the results screen.

These checks cover the requested checkpoint set. Continuous replay, teardown and the reason for the serialization difference remain unverified. For the next camera probe, check whether a valid world submission stops before the stage changes.

## R2 exploratory camera capture — 26 December 2026

The same camera path runs in Air Battle and Land Battle. The source view
retains world translation. The submitted view has nearly none. Keep both
until the mesh coordinate system is known. See Chapter 1 camera submission
probes in `kiu/analysis/FINDINGS.md` for registers, ordering and measurements.

Run from `kiu/` with a private USA checkpoint. The probe requires interpreter
execution and checks the title and instruction words. Frame indices start
at zero. The observer runs before a host step, so it is a diagnostic trace,
not an instruction retirement guarantee.

```sh
d=trace/reconstruction/ch1-playthrough
cargo build --locked --profile iter -p kiutrace
for mode in cameras run; do
    printf 'load %s/3.state\n%s 3\nshot %s\n' "$d" "$mode" "$mode" > "$d/$mode.script"
    env -u KIUTRACE_LIB KIUTRACE_DATA_DIR="$d/$mode-data" ../target/iter/kiutrace dumps/kiu.cci "$d/$mode.script" "$d"
done
cmp "$d/cameras_top.ppm" "$d/run_top.ppm"
cmp "$d/cameras_bottom.ppm" "$d/run_bottom.ppm"
```

Both images matched after three neutral frames for each of the eight player
slots and both derived checkpoints. Use the normal frame loop for comparisons.
An earlier trial using the instruction tracer's separate cycle deadline gave
different images on nine checkpoints and was discarded.

R2 remains open. Identify the Eye and render target at the actual draw,
then compare two static landmarks and a moving target at matching ticks in
slots 3 and 6. In particular, establish whether vertices already use coordinates
relative to the camera. R1 continuous replay is still outstanding.

## R2 projection comparison — 26 December 2026

The geometric check passed in the USA interpreter for both player fixtures.
R1 continuous replay remains open. This is evidence for camera math in
these captures, not an activated replacement or a claim of full visual parity.

| Fixture | Static landmarks | Moving model candidates | In-bounds vertex samples | Maximum XY error |
| --- | ---: | ---: | ---: | ---: |
| Slot 3 Air Battle | 2 | 5 | 1,760 | 0.002243 px |
| Slot 6 Land Battle | 2 | 2 | 960 | 0.000080 px |

A landmark here is the first vertex of a distinct stationary terrain batch.
For each of four ticks and both Eyes, compare projections from the recovered
source view to post-shader clip positions in 400×240 top-screen pixels.
Require under 0.05 px Euclidean error for every selected sample. The fifth
tick exposes the last transfer. Skip draws queued before the first camera.
This tests the software vertex shader path at slider zero. Stereo separation,
Vulkan, occlusion and general skinning remain untested.

### Reproduce from kiu/

Keep these logs local. Use the default software renderer. Disabling parallel
vertex preparation keeps the trace in draw order.

```sh
set -e
d=trace/reconstruction/ch1-playthrough
cargo build --locked --profile iter -p kiutrace
for slot in 3 6; do
    case "$slot" in 3) phase=air;; 6) phase=land;; esac
    {
        echo "load $d/$slot.state"
        for tick in 1 2 3 4 5; do echo 'cameras 1'; echo fb; done
        echo "shot gpu$slot"
    } > "$d/gpu$slot"
    env -u KIUTRACE_LIB KIUTRACE_DATA_DIR="$d/gpu$slot-data" ZAKURO_SHADE_AHEAD=0 RUST_LOG=vertex_sample=trace \
        ../target/iter/kiutrace dumps/kiu.cci "$d/gpu$slot" "$d" > "$d/gpu$slot.log"
    python3 scripts/check_camera_projection.py "$phase" "$d/gpu$slot.log"
done
```

Both screens matched ordinary five-frame runs byte for byte in both fixtures.
Changing the first Air Battle view translation by nine units failed with a
0.56 px error. Removing the second Land Battle Right Eye event also failed.

Next investigate R3. Associate draws with model and mesh ownership before
sorting, then test draw reordering, occlusion and address reuse. The current
proximity check is useful only for these sparse samples. See Chapter 1 model
and draw projection in `kiu/analysis/FINDINGS.md`.

## R3A and R3B integration — Chapter 1

[Draw ownership](r3-ownership.md) describes the long captures.
[Native identity](r3-identity.md) describes the engine tracker.
The integration check uses the short six-frame capture recipe and compares
five complete recorded ticks across both Eyes. Run the ownership checker
before passing the same logs to the native tracker.

```sh
d=trace/reconstruction/ch1-playthrough
cargo run --locked --profile iter -p kiu-recon --example replay_owners -- air "$d/owners3.log"
cargo run --locked --profile iter -p kiu-recon --example replay_owners -- land "$d/owners6.log"
python3 scripts/r3_identity_log_audit.py "$d/gpu3.log" "$d/gpu6.log"
```

| Slot | Owned scene draws | Mesh matrices checked | Stereo mesh pairs |
| --- | ---: | ---: | ---: |
| Air Battle 3 | 446/446 | 330 | 165 |
| Land Battle 6 | 400/410 | 380 | 190 |

The unowned Land draw runs once per Eye per tick. Keep it on the original
path. Particles are excluded from the matrix and stereo mesh comparisons.
These checks are offline and do not enable new rendering in the frontend.

Use the recording tick for transforms. Replaying GPU commands can happen
later. Within a capture, distinguish mesh parts by asset, shape and submesh,
and keep pass and Eye separate from instance identity. A probe generation
counts observed births only. Zero means the birth predates observation.
The example treats every lifetime as unverified, including positive counters,
so a missed event cannot accidentally carry motion between ticks. Both Eyes
share an ephemeral key during the tick. Delayed draws with an already retired
verified token cannot evict the new occupant. A load resets the probe even
when the restored cycle count is unchanged.

Next verify complete birth and destruction coverage across recorded and
executed lists before enabling persistent identity in an adapter. Decode
vertex and index streams and check material bindings for the first rigid
mesh. Full skeletal palettes, the immediate Land draw, and continuous R1
replay remain open.

## R4 foundations — geometry, scene store, lifetime gate, and headless Vulkan

All additions below remain decoupled from the shipping frontend (`zakuro` has
no dependency on `kiu-engine` or `kiu-renderer`).

- **Verified lifetime coverage gate** (`kiu/crates/kiu-engine/src/lifetime.rs`):
  `LifetimeGate` separates pre-existing objects (`probe_generation == 0`) from
  observed births under continuous coverage, tracks the three R3A-verified
  model classes (`Skeletal`, `StaticModel`, `Particles`), breaks continuity on
  unknown classes / dropped lists / checkpoint loads, retires destroyed tokens
  immediately so delayed draws trigger `StaleLifetimeToken` without displacing
  replacements, and downgrades everything else to `LifetimeProof::Unverified`.
- **Native geometry & scene structures** (`kiu/crates/kiu-engine/src/{geometry,scene}.rs`,
  [r4-geometry-scene.md](r4-geometry-scene.md)):
  adds `ResourceFingerprint`, bounds-checked PICA200/CMDL stream decoders
  (`decode_vec{2,3,4}_stream`, `decode_index_stream`), Vulkan-ready vertex and
  index packers (`UNLIT_VERTEX_LAYOUT`, `STANDARD_VERTEX_LAYOUT`),
  `ResourceStore` fence-deferred retirement + `snapshot_versions`,
  `BonePaletteRange` (max 128 finite 3×4 bones per palette), and decoupled
  `InspectionCamera` + top-screen projection helpers.
- **`replay_scene` trace check** (`kiu/tools/kiu-recon/examples/replay_scene.rs`):
  - Air (`owners3.log`): 5 ticks, 330 mesh draws, 29 meshes, 31 materials, 60 retired resources reclaimed (placeholder geometry).
  - Land (`owners6.log`): 5 ticks, 380 mesh draws, 37 meshes, 36 materials, 73 retired resources reclaimed (placeholder geometry).
- **Headless Vulkan unlit offscreen renderer** (`kiu/crates/kiu-renderer/`):
  uses `ash 0.38` and `naga 30.0.1` (`Capabilities::IMMEDIATES`) with zero
  windowing/frontend coupling. Verified on **AMD Radeon RX 6600 (RADV NAVI23)**
  via `cargo test --locked --profile iter -p kiu-renderer -- --nocapture`:
  GLSL→SPIR-V compilation, MVP match against `project_world_to_clip`,
  depth-ordered overlapping triangles, matching stereo Eyes, frozen-tick
  `InspectionCamera` pan, and fence-gated generation reload/reclamation all
  passed.

Next dependency: the R4A recovery of real vertex buffers, index streams,
mesh layouts, and material bindings to replace placeholder geometry in the
shared R4 acceptance test. Continuous R1
replay and the unidentified immediate Land Battle draw remain open.

## R4A integration & first native Vulkan renders — Chapter 1

Integrated the R4A recovery and merged
[r4-resources-findings.md](r4-resources-findings.md) into `kiu/analysis/FINDINGS.md`
and [r4-resources-usa.json](r4-resources-usa.json) into `kiu/reconstruction/usa.json`
(**44 annotations** total; the texture coordinate probe was left out so `crates/zakuro-gpu`
stays untouched). See [r4-resources.md](r4-resources.md) for the probe and decoder details.

### Updated `replay_scene` & `check_draw_resources.py` checks

| Fixture | Ticks | Mesh draws | Skinned | Textured | Max screen error |
| --- | ---: | ---: | ---: | ---: | ---: |
| Air Battle (slot 3, `meshes3.log`) | 29 | 1,914 | 754 | 1,856 | 0.021301 px |
| Land Battle (slot 6, `meshes6.log`) | 29 | 2,204 | 696 | 2,030 | 0.000285 px |

### Native Vulkan renders (`kiu-renderer`)

Upgraded `kiu/crates/kiu-renderer` with skeletal bone-palette SSBO skinning,
`f64` view×model composition (canceling large world coordinates before `f32`),
albedo texture upload with optional alpha-masking, `Opaque` / `Translucent` /
`DepthOnly` pipelines, and PICA-pivoted upright projection (`z/w` mapped from
`[0, -1]` to Vulkan `[0, 1]`).

Verified on **AMD Radeon RX 6600 (RADV NAVI23)** via
`kiu/crates/kiu-renderer/examples/render_capture.rs` (400×240, tick 0, local
outputs under `kiu/trace/reconstruction/ch1-playthrough/`):

- **Air Battle (`r4_air_*.png`):** 33 draws, 96,000 non-clear px (100.0%),
  48 GPU resources reclaimed. Silhouettes match `meshes3_top.ppm` (Pit, 5
  Monoeyes, flying crate, terrain, water, sky). Off-axis `InspectionCamera`
  moves cleanly across the frozen tick.
- **Land Battle (`r4_land_*.png`):** 38 draws, 96,000 non-clear px (100.0%),
  64 GPU resources reclaimed. Silhouettes match `meshes6_top.ppm` (Pit, 2
  Monoeyes, courtyard buildings, fountain, pot, snake, sky). Off-axis
  `InspectionCamera` (`-40, +35`) views the frozen courtyard from above.

Known unlit visual differences match [r4-resources.md](r4-resources.md):
additive/custom blend modes collapse to standard alpha blend (grey quads in Air
and blue squares on Pit's bow), and TEV combiners, lighting, fog, and per-axis
wrap modes are not yet modeled. Continuous R1 replay and the frontend Vulkan
hook remain open.

## R4B — exact PICA200 blend, depth, alpha, wrap, and TEV combiners

- **Engine state preserved** (`kiu/crates/kiu-engine/src/{geometry,convert,scene}.rs`):
  added `CompareOp`, `BlendOp`, `BlendFactor`, `BlendState`, `WrapMode`,
  `TextureUnitBinding` (3 units), `TevState` (6 stages + buffer color),
  independent `alpha_test` on blended materials, and raw `uv_sets[0..3]` on
  `MeshGeometry`. `missing_resources` and `snapshot_versions` now cover all
  three texture units.
- **Renderer upgraded** (`kiu/crates/kiu-renderer/src/{shader,lib}.rs`):
  - Dynamic pipeline cache keyed by `(CullMode, depth_test, depth_write, color_write, BlendState)` with dynamic `BLEND_CONSTANTS`.
  - Per-axis wrap sampler cache (`Clamp`, `Border`, `Repeat`, `Mirror`) and 3-texture descriptor cache with safe reclamation on texture eviction.
  - 84-byte skinned vertex layout carrying all 3 UV sets (`uv0`, `uv1`, `uv2`) and 336-byte std430 `GpuMaterial` SSBO records.
  - 6-stage PICA200 TEV combiner fragment shader (`UNLIT_FRAGMENT_GLSL`) active on materials that do not depend on unrecovered fragment lighting (`material_uses_tev`); lit materials safely fall back to unlit albedo while retaining exact PICA200 blend, depth, alpha-test, cull, and wrap state.
  - `InspectionCamera` now flips row 1 of its projection inside `render_eye_with_mode` so both orientation and front-face culling match Vulkan natively without post-render pixel flips.
- **Visual check on RX 6600 (`render_capture`):**
  - Air (`r4_air_left.png`, `r4_air_inspect.png`): 33 draws, 59 GPU resources reclaimed. The grey edge quads (`lambert1`) are gone and the off-axis inspection view is upright with intact sky/ocean/cliffs.
  - Land (`r4_land_left.png`, `r4_land_inspect.png`): 38 draws, 89 GPU resources reclaimed. Courtyard, fountain, buildings, trees, Pit, and Monoeyes render upright with intact culling from both cameras.
  - Remaining color differences (`InfoTarget0000` tint, Pit's bow blades, Land buildings/sky/ground, bullet beam) are R6 fragment lighting (`LightPrimary` / `LightSecondary`) and fog.

Next steps: wire `kiu-renderer` behind a default-off experiment for R5 lifecycle
checks (including continuous R1 replay across Air→Land), then recover R6
fragment lighting and fog.

## R4B TEV active-source fix & R5 offline lifecycle/reload harness

- **TEV active-source filtering & PICA200 semantics** (`kiu/crates/kiu-renderer/src/shader.rs`):
  - Updated `material_uses_tev()` to inspect only inputs actually read by each stage's `Operation` (and skip alpha inputs for `Operation::Dot3Rgba`), instead of rejecting materials whose pass-through `Replace(Previous, _, _)` stages leave unused `LightPrimary`/`LightSecondary` fields. This enables 6-stage TEV combiners on 95/151 Air materials and 159/371 Land materials (previously 0).
  - Fixed TEV combiner initialization (`buf = vec4(0.0)`, `next_buf = m.buffer_color`) and `Dot3Rgba` (RGB dot product replicated to RGBA) to match `crates/zakuro-gpu/src/tev.rs`.
  - Exposed read-only GPU cache counters on `UnlitRenderer` (`descriptor_set_count`, `pipeline_count`, `sampler_count`) and cleared fallback descriptor sets on full teardown (`uploaded_meshes` and `uploaded_textures` both empty) so zero descriptor sets leak across battle transitions.
  - Added unit tests `material_uses_tev_ignores_unused_operation_slots` and `tev_active_unlit_renders_constant_tint`.
- **Visual check on AMD Radeon RX 6600 (RADV NAVI23)** (`render_capture`, 400×240, local ignored PNG/PPM outputs):
  - **Air (`r4_air_left.png`, `r4_air_inspect.png`):** 33 draws, 96,000 non-clear px (100.0%), 59 GPU resources reclaimed. `InfoTarget` reticle now renders vibrant green matching `ref_air.png`; sky dome, clouds, grass, Monoeyes, and `lambert1` remain clean with no grey quads.
  - **Land (`r4_land_left.png`, `r4_land_inspect.png`):** 38 draws, 96,000 non-clear px (100.0%), 89 GPU resources reclaimed. `InfoTarget` reticle renders vibrant green and trees show green TEV glow; upright culling is intact in both player and off-axis inspection views. Remaining dark courtyard floor / red fountain / blue bow blades / white shot beam remain R6 fragment lighting (`LightPrimary` / `LightSecondary`) and fog.
- **R5 offline multi-tick lifecycle, fallback & reload harness** (`kiu/crates/kiu-renderer/examples/verify_lifecycle.rs`):
  - Replays all 29 ticks of Air Battle and all 29 ticks of Land Battle through `SceneTracker`, per-Eye `CameraHistory`, `ResourceStore`, and `UnlitRenderer` (400×240, both Eyes, off-axis `InspectionCamera` on first and last tick of each battle).
  - Measured on **AMD Radeon RX 6600 (RADV NAVI23)** (`iter` profile):

| Phase | Ticks | Draws (L / R) | Warmup | Samples | Min | p50 | p95 | p99 | Max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Air Battle (`meshes3.log`) | 29 | 957 / 957 | 2 | 56 | 1.802 ms | 2.368 ms | 2.441 ms | 2.445 ms | 2.487 ms |
| Land Battle (`meshes6.log`) | 29 | 1,102 / 1,102 | 2 | 56 | 1.702 ms | 2.239 ms | 2.338 ms | 2.354 ms | 2.364 ms |

  - **Air→Land transition:** reset per-Eye `CameraHistory`, retired Air generation, reclaimed **59** GPU resources (`uploaded_meshes=0`, `uploaded_textures=0`, `descriptor_sets=0`, `pending=0`), verified empty `CameraHistory` and zero cross-battle `MotionHistory::Valid` draws on Land tick 0.
  - **Compatibility fallback & policy gate:** `ReplacementRegistry` routed `Disabled` and unknown subsystem names to `Route::Original`; a snapshot referencing a missing `MeshKey` returned `Err(RenderError::MissingResources(_))` and the renderer recovered cleanly on the immediately following valid Land snapshot.
  - **Teardown & double reload:** retired Land (**89** GPU resources reclaimed), then ran two full Air→Land reload cycles (`cycles=[(59, 89), (59, 89)]`) with zero handle growth (`pipelines=19->19`, `samplers=5->5`, `live=0`).

Remaining open items: continuous R1 replay across natural Air→Land transition and Chapter Results, live frontend Vulkan presentation hook behind a default-off experiment, Stereo 3D above slider 0, the unidentified immediate Land draw, and R6 fragment lighting/fog.

## R4C fragment lighting & reflections

- **Recovered** ([r4-lighting.md](r4-lighting.md)): the directional light with its specular tables and normal maps, the hemisphere light, the vertex shader's color rule, and sphere, cube and projected coordinates. All 8 slots decode with nothing refused.
- **Engine and renderer:** `kiu_engine::lighting`, `SceneSnapshot::environments`, cube textures and tangents. Vertices are now 108 bytes and `GpuMaterial` records 640. No draw is left out at tick 28 in either battle.
- **Against the emulator** without fog, color filter and HUD, and with cube maps read locally: median difference 2 of 255 in Air and 1 in Land. Outline scores with every effect on: Air 0.30 to 0.40, Land 0.38 to 0.79.
- **Combiner fix:** "add, then multiply" now clamps the sum first.
- 26 deliberate errors in the shader and its packing each fail a test.

Remaining then from R6: fog, mipmaps, particles, the full-screen color filter and circle shadows. `verify_lifecycle` passes with the new captures and with the older ones.

## R4D fog & mipmaps

- **Fog and mipmaps** follow the game, with each unit's own filters, bias and range of levels ([r4-lighting.md](r4-lighting.md)). All 8 slots decode with nothing refused.
- **Against the emulator** with fog on, and without HUD and color filter: 94.5% of Air's pixels and 94.2% of Land's are within 8 of 255. Without this change they were 83.6% and 77.7%.
- **Cost** on an RX 6600: p50 2.44 ms for Air and 2.54 ms for Land, no slower than before. `GpuMaterial` records are now 688 bytes.
- 42 deliberate errors in the shader and renderer, 16 of them new, each fail a test.

Remaining then from R6: particles, the full-screen color filter and circle shadows.

## R4E round shadows & picture filter

- **Round shadows** are the unowned Land draw of R3A. They are `GroundQuad`s at their place among the Eye's draws ([r4-effects.md](r4-effects.md)).
- **The color filter** is nine passes for each Eye: saturation and contrast, a small blurred copy of the bright parts, and in Land a glow. `PictureFilter` holds them and the renderer draws them.
- **Against the emulator** with only the HUD left out: 93.9% of Air's pixels and 94.2% of Land's are within 8 of 255. Without this change 8.5% and 8.3% were.
- **Cost** on an RX 6600, with reading the picture back: p50 3.0 ms for both, 0.4 to 0.6 ms more than before.
- 19 deliberate errors in the new code each fail a test.

Remaining then from R6: particles, target markers and the HUD.

## R5 synthetic Vulkan lifecycle

Integrated the Vulkan startup checks and synthetic lifecycle test with R4E.
Resizing releases picture filter framebuffers and invalidates descriptors that
reference the old color image before replacing it. A regression test renders
with a filter before resizing, after resizing, and after restoring the original
dimensions.

Run `KIU_RENDERER_REQUIRE_GPU=1 cargo test --locked --profile iter -p kiu-renderer -- --nocapture`
on a machine with Vulkan. All 35 tests passed on the Radeon RX 6600 (RADV).
The synthetic test exercises rendering, resize, resource replacement,
missing-resource fallback, recovery and double reload. In the sandbox
without device access, the ordinary suite logged unavailable GPU tests and
strict mode failed at physical-device enumeration as intended.

## R4F particles, target markers & trails

- **What they are.** Three geometry shaders make quads from points. The probe turns the points into `Sprite`s and `Strip`s, and the renderer draws them in the game's order ([r4-effects.md](r4-effects.md)).
- **They face the camera in use**, so they also hold up from an `InspectionCamera`.
- **Corners** are within 0.4 pixels of those the emulated shaders made, for all 14,364 compared.
- **Against the emulator** with only the HUD left out: 97.0% of Air's pixels and 96.3% of Land's are within 8 of 255, from 93.9% and 94.2%.
- **Cost** on an RX 6600, with reading the picture back: p50 3.2 ms for Air and 3.1 ms for Land, up to 0.2 ms more than before.
- 30 deliberate errors in the new code each fail a test.

Remaining then from R6: the HUD, the lens flare, and Pit's fade-in at the start of the flight.

## R4G Pit's fade-in & lens flare

- **Pit was missing from the reference.** The emulator's software rasterizer compares a full depth with one cut down to 24 bits, and drops most of what is drawn twice in one place. The renderer drew him right, except for his bow's blades, which are fixed ([r4-effects.md](r4-effects.md#pits-fade-in)). The emulator's fix is applied, with a test.
- **The lens flare** is a `LensFlare`: the sun's direction and five sprites, added after the picture filter.
- **Against the emulator** with that fix, Air and Land are as before: 97.0% and 96.3% within 8 of 255. Slot 4, with the flare, goes from 71.5% to 84.4%, HUD included.
- **Cost** is unchanged within the noise: p50 3.3 ms for Air and 2.9 ms for Land.
- 23 deliberate errors in the new code each fail a test.

Remaining then from R6: the HUD, and fades of the whole screen.

## R4H The top screen's HUD

- **The HUD, subtitles and slot 9's gray wash** are `OverlayBatch`es: quads in the game's screen pixels with a texture and a material, drawn last ([r4-effects.md](r4-effects.md#the-hud)).
- **Against the emulator** with nothing left out: 95.5% of Air's pixels and 96.6% of Land's are within 8 of 255. Slot 9 goes from 0.4% to 99.1%.
- **Cost**: p50 3.6 ms for Air and 3.4 ms for Land, from 3.3 and 2.9 ms.
- 19 deliberate errors in the new code each fail a test.

Remaining from R6: fades of the whole screen by scripts.

## R5 Live data from the running game

- **The native renderer draws the running game.** `kiu/scripts/play_live.sh STATE` plays a Chapter 1 battle in a window, with keyboard and mouse ([r5-live.md](r5-live.md)). It is in `kiutrace`, not in the port.
- **`kiu-adapter`** is new: it makes scenes from the probe's events, for captures and live. All 16 capture pictures are the same as before, byte for byte.
- **What it cannot draw** is shown as the emulator draws it, such as unknown effects.
- **New effects**: beams, particles that face the camera in a stretched space, and trails with other near planes.
- **Sound, controllers and the bottom screen** work too, with the port's own code. The bottom screen was the emulator's picture at first.
- **The bottom screen is drawn natively** since 27 December 2026, in battles, loading screens and battle results of Chapter 1 ([layout](r4-effects.md#the-bottom-screen)).
- **Loading screens are native on both screens** since 27 December 2026, and so is the pause menu.
- **Not done**: other chapters. The game keeps the console's pace in slot 3 and is 3% to 7% slower in slots 6 and 8.

## R5 presentation checks, 27 December 2026

The standalone `present_preview` example exercises primary routing with a synthetic secondary image. Run `KIU_RENDERER_REQUIRE_GPU=1 cargo run --locked --profile iter -p kiu-renderer --example present_preview` from `kiu/`. On the RX 6600 the bottom marker survived a resize, missing primary resources and recovery. Its center mapped to touch (160, 120) in both dual layouts. The hold policy now discards cached output across scene, shot, Eye and projection changes. A mock test forces failure on the first frame after reload.

All 54 renderer tests passed in strict GPU mode. Another 144 tests passed across the adapter, engine, reconstruction workbench and trace tool. The harness uses its own fixed-aspect placements. The live window has separate routing for each screen. The shipping frontend still uses its existing presenter. Continuous play, manual input and audio remain separate checks.

## R5 frame pacing, 27 December 2026

- **The probe made most refreshes late, by one wait.** It had the emulator's GPU write back a render target that the feed did not use, for about 12.5 ms a picture. Now it does not. [Results and method](r5-pacing.md)
- **Late refreshes with both screens drawn** went from 1,167 to 145 of 1,620, over slots 3, 6 and 8 with scripted input. Without the probe there are none.
- **4,074 pictures of 9 states are the same** before and after.
- **Replay.** `scripts/pace_live.py STATE NAME` from `kiu/`, about a minute a state.
- **Open.** A refresh with a picture and its drawing still take 17 to 20 ms together. Reading unchanged meshes, materials and textures again takes 4 to 4.5 of it.

## R5 dual-screen integration, 27 December 2026

Integrated the [dual-surface harness](r5-dual-surface-check.md). In the live developer window, automatic mode substitutes the emulator bottom image for missing resources, a missing Eye or invalid palette data. Vulkan device and window errors still propagate. Resize remaps an active drag, minimizing releases it, and focus loss clears touch. Feed restart advances the checkpoint identity. The preview drops both cached snapshots when their scene or shot no longer matches the feed.

209 Rust tests passed, including 58 strict renderer tests on RX 6600. The synthetic preview kept the primary native during secondary failure and ended with zero pending retirements on both renderers. This does not establish that the live feed detects every Air to Land transition. Verify that boundary, live touch, audio continuity and two reloads during the uninterrupted run before frontend exposure.

## R5 recovery queue integration, 27 December 2026

Integrated the recovery work, including the earlier reload and input changes. It passed all five groups in `python3 scripts/check_preview_recovery.py --strict-gpu` on RX 6600 and seven Python tests. The 25-reload stress case covers synthetic resource retirement. The shared-store example does not exercise the full asynchronous window sequence. Live transitions, resource retirement on reload, physical controller reconnect and continuous audio still need evidence. The shipping presenter is unchanged.

## R5 asynchronous window recovery

Extended `a_window_shows_a_second_drawn_picture` on a headless Vulkan window. With a pending secondary draw, a missing primary Eye left no primary work submitted. The retry preserved both secondary pixel markers. The test also covers CPU image substitution, resizing and hiding, and dropping the renderer with secondary work outstanding. Fence accounting allows completion of the secondary during resource reclamation. All five strict recovery groups passed on RX 6600. This covers synthetic presentation only. Desktop event delivery and live transitions remain unverified.

## Effects on see-through floors, 28 December 2026

- **The problem.** The checkered floor of the dog's room in Chapter 18 is blended and writes no depth. The depth under it is a pit 235 units lower, so ray-traced shadows of the pit's walls landed on the finished floor.
- **The fix.** `surface.rs` in `kiu-renderer` draws such floors into the resolved depth, the normals and the ray tracing data before the effects run. The game's own depth is used for everything drawn later.
- **What counts as a floor**: a mesh that is not skinned, at least 90% level, alpha-blended without depth writes, and only where its alpha is at least 0.5. See-through walls, slopes and effects do not count.
- **Checked** on nine saved states with 8 samples and ray tracing, and with one sample and a shadow map. Six are the same as before. The river of Chapter 1's flight now also takes the enemies' shadows.

## One answer to what a draw is, 28 December 2026

`kiu_engine::surface` says of each mesh what it is, whether it casts and receives shadows, and how much it reflects, with where each answer comes from. The adapter gives it the game's own names, model class and queue kind. [surfaces.md](surfaces.md) has the evidence, the fields to read and what is still a guess.

- **Same answers as the renderer's own rules**, for 17,974 draws in all 88 parts of the chapters, 35 menus and the saved states.
- **The renderer reads it** and has no such rules of its own any more. 300 pictures of nine saved states are the same to the bit as before.
- **Overrides have one order**: a material's own entry, then its textures', then the game. With a made-up pack in slot 6, reflections change while it is on and are as without it once it is off.
- **Shadows and reflections are apart.** What casts no shadow can still show in a reflection, and the other way round. No pack or setting uses that yet.
- **Not covered:** stereo, other versions of the game, idols other than those of Pit and Orne, and vehicles in play.
