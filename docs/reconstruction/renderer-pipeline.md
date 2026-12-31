# Native Vulkan Render Pipeline (`kiu-renderer`)

Architecture reference for the modular Vulkan rendering pipeline in `kiu/crates/kiu-renderer/`.

## Module Responsibilities

| Pipeline Responsibility | Module | Notes |
| --- | --- | --- |
| Geometry & skeletal animation | `shader.rs`, `lib.rs` (`GpuMesh`, bone SSBO) | 108-byte interleaved skinned vertices (`SKINNED_VERTEX_STRIDE`), `f64` view-model bone matrices, mip generation (`mips.rs`). |
| Opaque rendering & shader specialization | `lib.rs` (`create_scene_pass`, `create_smooth_pass`), `shader.rs` | Main scene render pass (1× or 2×/4×/8× MSAA). Bounded shader specialization (`Flat2D`, `Flat2DSmooth`, `SceneUnlit`, `Full`, `FullSmooth` × `Opaque`/`Discard`/`AlphaToCoverage` × `ColorOnly`/`ColorNormal`/`ColorNormalMaterial`) eliminates `discard`/`SampleMask`/unused TEV/lighting overhead for opaque and unlit draws, enabling hardware Early-Z/Hi-Z while preserving `Full` as fallback. Direct uniform-indexed SSBO reads avoid per-pixel `GpuMaterial` copies. |
| Depth & smooth normal buffers | `lib.rs`, `shader.rs` | Lazily-allocated `out_normal` (`location = 1`, `R8G8B8A8_UNORM`) stores interpolated skinned view-space normals (`a = 1.0` valid, `a = 0.0` missing/uncovered). Conditional depth store (`with_depth_store`) sets 1× depth `DONT_CARE`, marks MSAA `smooth.depth` `TRANSIENT_ATTACHMENT`, and omits MSAA depth resolve when no post-opaque effect reads depth; stencil resolve is always `NONE`. |
| Material & surface information | `material_surface.rs` | Dedicated lazily-allocated compact `R8G8_UNORM` material G-buffer (`location = 2`: `R` = reflectivity, `G` = `is_skinned`), halving material VRAM and resolve bandwidth while preserving true `out_color.a`. Zero GPU memory allocated when no effect reads it. |
| Shared scratch color copy | `lib.rs`, `rt.rs`, `translucent.rs`, `post.rs` | Single lazily-allocated full-resolution `scratch_color` (`R8G8B8A8_UNORM`) shared sequentially across `RtPass` reflections, MSAA `TranslucentPass` seeding, and `PostPass` (eliminating 2 redundant full-res copies). |
| Transparent floor surface pass | `surface.rs` (`SurfacePass`) | Re-draws level see-through floors (e.g. Chapter 18 glass floor) into resolved depth, smooth normals, and material G-buffer without writing `color_image`. Preserves and restores 1x depth for trailing translucent draws. |
| Directional shadow maps | `shadow.rs` (`ShadowPass`) | Depth-only skinned caster pass (`D32_SFLOAT`) with CPU frustum culling + full-res 3×3 PCF screen-space composite; skips 4 neighbor depth fetches and `view_pos()` transforms when smooth normals are valid. |
| Ray-traced shadows & reflections | `rt.rs` (`RtPass`) | Optional `VK_KHR_acceleration_structure` + `VK_KHR_ray_query`. Static rigid BLAS cache + per-frame compute-skinned BLAS + TLAS, whose instance masks tell shadow rays (`0x01`, `casts_shadow`) from reflection rays (`0x02`, `visible_to_rays`). Traces half-res RT shadows (one ray a pixel, then every ray for the pixels whose neighbors disagree, packed by compute) + full-res texel-center-aligned 3×3 depth/normal/skinned bilateral upsample above 640px with adaptive 4→8 skinned sampling (`set_rt_shadows_full_res(true)` or `KIU_NATIVE_RT_SHADOW_FULL_RES=1` selects the full-res reference path). RT reflections reuse shared `scratch_color` and skip neighbor depth fetches when smooth normals are valid. |
| Ambient occlusion | `ao.rs` (`AoPass`) | Half-res horizon-based SSAO (early-outs on distant geometry before fetching normals/neighbors and computes analytical tangent-plane pixel footprints when smooth normals are valid) + full-res edge-aware bilateral composite reusing center depth. |
| Motion vectors | `motion.rs` (`MotionPass`), `kiu-adapter/src/motion.rs` (`History`) | Made for upscaling, off without it. `R16G16_SFLOAT` at the size the scene is drawn: what to add to a place in the picture (0 to 1) to get to where it was in the picture before. See [Motion vectors](#motion-vectors). |
| Upscaling | `fsr.rs` (`Upscaler`), `fsr/*.spv` | Off by default. AMD's FSR 3.1.4: seven of its compute shaders and two of the port's own make the full picture out of a smaller one and those before it. See [Upscaling](#upscaling). |
| Transparency & particles | `translucent.rs` (`TranslucentPass`) | Post-effect scene pass (`LOAD` color & depth). Under MSAA, seeds MSAA color from shared `scratch_color` via fullscreen copy (`TranslucentMsaaSeed`), tests against preserved MSAA depth, and resolves back to 1x `color_image`. |
| Game filters & lens flare | `filter.rs` (`FilterImages`), `shader.rs` | PICA200 `PictureFilter` passes (bloom, glow, screen-space flares). Uses direct `color_image` sampling for `Picture -> Work` downsamples, `DONT_CARE` overwrite render passes, skipped redundant work clears, exact layout-transition barriers, in-place compute (`INPLACE_FILTER_COMP_GLSL`) for 1:1 `Picture -> Picture` passes, and fused bloom compute (`FUSED_BLOOM_COMP_GLSL`) combining 1D per-channel color-grading LUTs with the final bloom composite (`FilterImages::copy` stays unallocated on standard chains). |
| Post-processing | `post.rs` (`PostPass`) | Single fullscreen pass reusing shared `scratch_color` for optional camera-velocity motion blur (`f64` `prev_vp * inv(curr_vp)`), radial chromatic aberration (reusing center sample green channel and avoiding wasted center CA fetches on blurred pixels), and animated triangular film grain. Runs after game filters and before 2D HUD overlays; skips depth layout transitions when motion blur is inactive. |
| Bottom screen target | `lib.rs` (`TargetPass::Beside`, `beside_render_pass`) | Dedicated lightweight 1× `ColorOnly` render pass (`depth` `DONT_CARE`, no MSAA, no normal/material G-buffers) for the secondary (bottom) screen so dual-screen play never allocates top-screen MSAA or G-buffer attachments on the bottom screen. |
| Text & flat pictures | `ui.rs`, `filter.rs`, `lib.rs` | Chooses the source, filter and curve for each `UiKind` apart from the world's settings, and composes the game's text again at the output's resolution. 2D overlays are drawn last at that resolution, with a UV inset (`inset_overlay_uvs`). See [ui-rendering.md](ui-rendering.md). |
| Final presentation | `window.rs`, `present.rs`, `lib.rs` | Blit to swapchain (`ToWindow`), transition to `GENERAL` for host presenter (`ToShaders`), or readback (`ToReadback`). |
| Shared pass utilities & layout tracking | `pass_util.rs` | Shared `FULLSCREEN_VERT_GLSL`, clamp samplers, depth-only views, viewport/scissor setup, `invert_mat4`, barrier builder, and `FrameLayoutState`. |
| Pipelines ahead of the pictures | `ahead.rs` (`Ahead`), `listed.rs`, `listed.txt` | Threads make every listed pipeline and the effects' passes when the renderer opens or its settings change (`make_pipelines_ahead`), with render passes of their own. Missing ones are made together for the picture that needs them. After a new material state, blend or `PipelineKey` field, run `kiu/scripts/pipeline_list.py`. |
| GPU performance & memory instrumentation | `gpu_timer.rs` (`GpuTimer`), `lib.rs` (`GpuMemoryStats`) | Vulkan timestamp query pool measuring 15 pipeline stages + total GPU frame time, read back after fence completion with zero extra stalls. `UnlitRenderer::gpu_memory_stats()` reports exact per-category Vulkan device memory usage (`color`, `depth`, `gbuffer`, `msaa`, `scratch`, `effects`, `rt_accel`, `beside`, `assets`, `frame_buffers`). Exposed in the F7 Debug window and `KIU_PREVIEW_TIMING=1` logs. |

## Frame Pass Order & Layout Contract

Every frame tracks live resolved-image layouts explicitly through `pass_util::FrameLayoutState`:

1. **Texture Uploads** (`GpuPass::Upload`) — staged `UNDEFINED -> TRANSFER_DST_OPTIMAL -> SHADER_READ_ONLY_OPTIMAL`.
   - Then text whose words or size are new is composed into its own images (`FilterImages::begin_composed`). It has no timer of its own and counts only toward the total.
2. **RT Acceleration Structure Build** (`GpuPass::RtBuild`, if RT active) — compute skinning + BLAS/TLAS build.
3. **Shadow Map Depth Pass** (`GpuPass::ShadowMap`, if shadow maps active) — renders casters into `D32_SFLOAT` shadow map.
4. **Main Opaque Scene Pass** (`GpuPass::Opaque`) — clears and draws `scene[..opaque_end]`. Ends with:
   - `color_image`: `TRANSFER_SRC_OPTIMAL`
   - `depth_image`: `DEPTH_STENCIL_ATTACHMENT_OPTIMAL`
   - `normal`: `SHADER_READ_ONLY_OPTIMAL`
   - `material_target` (if allocated): `SHADER_READ_ONLY_OPTIMAL`
5. **See-Through Floor Surface Pass** (`GpuPass::Surface`, if level transparent floors exist and effects read depth) — keeps 1x depth if needed, writes floor depth/normals/material (`color_write = [false; 4]`), leaves layouts unchanged.
6. **Shadow Map Apply** (`GpuPass::ShadowApply`) → transitions `depth_image` to `DEPTH_STENCIL_READ_ONLY_OPTIMAL`, marks `layouts.mark_depth_read_only()`.
7. **RT Shadows & Reflections Apply** (`GpuPass::RtApply`) → respects `layouts.depth_is_read_only()`, transitions if needed, marks `layouts.mark_depth_read_only()`.
8. **SSAO** (`GpuPass::Ao`) → respects `layouts.depth_is_read_only()`, transitions if needed, marks `layouts.mark_depth_read_only()`.
9. **Restore Kept Depth** (1x + transparent floors) → `surface.record_put_back(..., layouts.depth)` restores original scene depth into `DEPTH_STENCIL_READ_ONLY_OPTIMAL`.
10. **Motion Vectors** (`GpuPass::Motion`, if `set_motion_vectors` or upscaling is on, in battle) → reads the depth of what is drawn so far, transitions it if needed, marks `layouts.mark_depth_read_only()`. Its image ends in `SHADER_READ_ONLY_OPTIMAL`.
11. **Translucent & Particle Pass** (`GpuPass::Translucent`, if `opaque_end < scene_draws`) — draws `scene[opaque_end..]` over composited color + preserved depth. Under 1x, transitions `depth_image` back to `DEPTH_STENCIL_ATTACHMENT_OPTIMAL` (`layouts.mark_depth_attachment()`); under MSAA, reads `smooth.depth` and leaves 1x `depth_image` untouched.
12. **Upscaling** (`GpuPass::Upscale`, if on, in battle) → reads color, depth and motion vectors, and leaves the full picture in an image of its own in `TRANSFER_SRC_OPTIMAL`. All after it use `UnlitRenderer::picture()`, not `color_image`. Marks `layouts.mark_depth_read_only()`.
13. **Game Filter Passes & Flare** (`GpuPass::Filters`) — fuses 1D color-grading LUT into the bloom downsample and final in-place compute composite (`VK_IMAGE_USAGE_STORAGE_BIT` on `color_image`), avoiding full-resolution copies on standard bloom chains; leaves `color_image` in `TRANSFER_SRC_OPTIMAL`.
14. **Post-Processing Pass** (`GpuPass::Post`, if motion blur / chromatic aberration / film grain / HDR enabled) — respects `layouts.depth_is_read_only()` (skipping depth transition when motion blur is off), copies `color_image` -> shared `scratch_color`, renders fullscreen post pass back into `color_image` (`TRANSFER_SRC_OPTIMAL`).
15. **2D HUD Overlays** (`GpuPass::Overlays`) — draws sharp HUD/reticles/subtitles on top of finished 3D frame.
16. **Presentation / Shader Handoff / Readback** (`GpuPass::Present`).

## Motion vectors

Upscaling needs them and turns them on, as `UnlitRenderer::set_motion_vectors` does without it, and `Feed::follows_motion` has the scenes say where each mesh was. Both must be on.

- **What links two pictures**: the model's address, how often a model was made there, its asset, and the part of which mesh. The address alone could be another object's. The `pass` number is no help, as it goes up with every picture. If a model draws the same part several times, their order tells them apart, and if their number changes, none has a past.
- **Two steps**: the depth and both cameras give the motion of all that stands still. Meshes that moved, or whose bones did, are drawn over that where they have the scene's depth, which leaves out what is hidden or cut away.
- **Only the last picture drawn counts**. If a mesh's past is of another picture, it gets the camera's motion.
- **They do not have**: effects, sprites and see-through meshes (the motion of what is behind them), textures that move on a mesh, and the HUD. Menus have none at all.

`KIU_NATIVE_MOTION=1` has `kiutrace` make them, and `live <n> shot` then writes a `.motion` file beside each picture: two 32-bit floats a pixel, in rows from the top.

**Checked** by making each picture out of the one before with them, 37 pairs a checkpoint of Chapter 1 at 2x, without effects and HUD. Pixels that are off by more than 16 of 255, of those that move by half a pixel or more:

| Checkpoint | As it was | With the vectors |
| --- | ---: | ---: |
| Air, slot 3 | 25.5% | 6.6% |
| Land, slot 6 | 17.0% | 6.5% |
| Boss, slot 8 | 34.2% | 7.6% |

What is left is edges, what was hidden before, and textures that move. In about 600 pictures 53 of 22,443 draws had no known past, mostly those that had just appeared. The pictures themselves are the same with the vectors on. They take about 0.1 ms of the graphics card at 5x (RX 6600) and 0.03 ms of the CPU.

## HDR

`HdrSettings` (`UnlitRenderer::set_hdr`) makes the top screen's color images `R16G16B16A16_SFLOAT`. The bottom screen stays `R8G8B8A8_UNORM`. With HDR off, every format, shader path and byte is as before.

- **Encoding**: the picture stays sRGB-encoded, where `1.0` is paper white and more is brighter. The game's art, fog and blending were made for encoded values, so nothing is linearized while drawing. The presenter decodes it (`ScreenTransfer::ExtendedSrgb`) and encodes it for the display: HDR10 PQ, or scRGB, which is the default on Windows. `ZAKURO_HDR_FORMAT=pq` or `scrgb` picks one.
- **What goes past white**: additive draws, the glow and flare where they are added to the picture, and solid draws whose last combiner stage only adds (`flags.x` bit 16).
- **What must not**, or dark areas light up:
  - A blended draw's own color. It is faded by its alpha, so a color of 3.0 lights everything that shows through it.
  - The small pictures the glow is made in (`HDR_READS_SDR`). They are drawn exactly as without HDR.
- **Post-processing pass**: always runs with HDR. It adds the highlight boost, rolls off to `peak_nits / paper_white_nits`, and clamps alpha to `1.0`, because overlays masked by a larger alpha turn negative. Menus are clamped to paper white.
- **Overlays** blend over the encoded picture as in SDR. `ui_nits` makes the battle HUD brighter or darker, not menus.
- **Known difference**: a draw that subtracts can leave a color below zero until something is added to it, where 8 bits would have stopped at zero.

`KIU_NATIVE_HDR=1` turns it on for `kiutrace live`, which then also writes each picture of linear light as a `.pfm`. Compare it with the `.ppm` of a run without HDR: dim areas should match.

## Dedicated Material G-Buffer & Unified Classification Interface

`material_surface::SurfaceClassification` is the single renderer-side consumer interface for per-draw surface metadata, stored in a compact `R8G8_UNORM` attachment (`material_target`, plus MSAA `smooth.material` when active):

- `R`: `reflectivity` (`0.0..=1.0`, full 8-bit precision; `0.0` for background or non-reflective surfaces)
- `G`: `is_skinned` (`1.0` skeletal character, `0.0` rigid/background)

`out_color.a` is never overwritten with RT metadata. `material_target` (and `smooth.material` under MSAA) is only allocated when an active effect reads it (`with_material == true`) and is destroyed automatically when those effects are turned off, resized, or when the renderer is dropped.

It is filled from the `Surface` that `kiu_engine::surface` gives each draw. [surfaces.md](surfaces.md) says what that knows and where from. Rules about materials belong there, not in the renderer.

## Dual-Screen & Non-RT Compatibility

- `draw_second` (bottom screen) uses its own lazy 1× `ColorOnly` `beside_render_pass` (`TargetPass::Beside`, depth `DONT_CARE`, no MSAA/normal/material attachments) and disables 3D screen-space effects (`ao_strength`, `shadow_resolution`, `rt_shadows`, `rt_reflections`, `motion_blur`, `chromatic_aberration`, `film_grain`), so dual-screen rendering never allocates top-screen MSAA or G-buffer targets on the bottom screen and allows flat bottom-screen UI draws to stay on the `Flat2D` shader path.
- Non-RT GPUs keep `ray_tracing = false`: `with_material` stays `false` (0 extra VRAM), `rt_pass` is never created, and all non-RT passes (shader specialization, fused bloom, MSAA, AF, smooth normals, shadow maps, SSAO, post-processing) work identically.

## Upscaling

`UnlitRenderer::set_upscaling` has battles drawn 1.5 (Quality), 1.7 (Balanced) or 2 (Performance) times smaller on each side and made as large as the picture by FSR 3.1.4. `Feed::follows_motion` must be on.

- **Two sizes**: `width` and `height` are what the scene is drawn at, `shown` is the picture. Everything up to the see-through draws uses the first, and glow, flare, post-processing, HUD and text the second. Menus and the bottom screen are drawn at full size, so the images are made anew between a battle and a menu (`fit_targets`).
- **Antialiasing** is left out of what is upscaled: with 2 samples the picture is no closer to one drawn at 10x, and takes 0.2 to 0.3 ms more. Menus keep it, so the scene's render pass changes with the size, and `make_pipelines_ahead` makes the pipelines of both.
- **Jitter**: each picture is drawn a part of a pixel aside (`fsr::jitter`). The scene's projections, the ones that read its depth, and the past places of moved meshes are all shifted alike, so what stands still has no motion. The camera that the next picture compares with is not shifted.
- **Textures** are read as sharp as at full size (`upscaled_bias`), on top of the LOD bias setting. AMD advises one level sharper still, which changed nothing with the game's textures and could make a texture pack's sparkle.
- **See-through things** have no motion of their own. The scene is copied before they are drawn, and where they change it by 4% or more, the new picture counts more.
- **Cuts**: nothing older is used after another scene, shot or eye, a menu, a change of size, or a camera that turned over 30 degrees at once.
- **The last step** is the port's own: AMD's sharpening (RCAS), which also carries the picture's alpha along for the glow and the HUD.
- **Shaders**: `kiu/scripts/fsr_shaders.sh` fetches the FidelityFX SDK 1.1.4, the last with Vulkan shaders, and compiles them into `src/fsr/`. It corrects the format of the luma history. AMD's license is beside them and goes into the packages.
- **Needs** `shaderStorageImageExtendedFormats`. Without it the setting is not offered.

`KIU_NATIVE_FSR` sets it for `kiutrace` and the program: `off`, `quality`, `balanced` or `performance`.
