# Native Vulkan Render Pipeline (`kiu-renderer`)

Architecture reference for the modular Vulkan rendering pipeline in `kiu/crates/kiu-renderer/`.

## Module Responsibilities

| Pipeline Responsibility | Module | Notes |
| --- | --- | --- |
| Geometry & skeletal animation | `shader.rs`, `lib.rs` (`GpuMesh`, bone SSBO) | 108-byte interleaved skinned vertices (`SKINNED_VERTEX_STRIDE`), `f64` view-model bone matrices, mip generation (`mips.rs`). |
| Opaque rendering | `lib.rs` (`create_scene_pass`, `create_smooth_pass`) | Main scene render pass (1x or 2x/4x/8x MSAA with Vulkan 1.2 `SAMPLE_ZERO` depth/stencil resolve). |
| Depth & smooth normal buffers | `lib.rs`, `shader.rs` | Lazily-allocated `out_normal` (`location = 1`, `R8G8B8A8_UNORM`) stores interpolated skinned view-space normals (`a = 1.0` valid, `a = 0.0` missing/uncovered). Zero GPU memory or write/resolve bandwidth used when SSAO, shadow maps, and RT are all disabled. |
| Material & surface information | `material_surface.rs` | Dedicated lazily-allocated `R8G8B8A8_UNORM` material G-buffer (`location = 2`), replacing legacy `out_color.a` packing. Zero GPU memory allocated when no effect reads it. |
| Transparent floor surface pass | `surface.rs` (`SurfacePass`) | Re-draws level see-through floors (e.g. Chapter 18 glass floor) into resolved depth, smooth normals, and material G-buffer without writing `color_image`. Preserves and restores 1x depth for trailing translucent draws. |
| Directional shadow maps | `shadow.rs` (`ShadowPass`) | Depth-only skinned caster pass (`D32_SFLOAT`) with CPU frustum culling + full-res 3×3 PCF screen-space composite. |
| Ray-traced shadows & reflections | `rt.rs` (`RtPass`) | Optional `VK_KHR_acceleration_structure` + `VK_KHR_ray_query`. Static rigid BLAS cache + per-frame compute-skinned BLAS + TLAS, whose instance masks tell shadow rays (`0x01`, `casts_shadow`) from reflection rays (`0x02`, `visible_to_rays`). Traces half-res `R8_UNORM` RT shadows + full-res edge-aware depth/normal/skinned bilateral upsample above 640px with adaptive 4→8 skinned sampling; lazily allocates `scene_copy_image` only when reflections are enabled. |
| Ambient occlusion | `ao.rs` (`AoPass`) | Half-res horizon-based SSAO + full-res edge-aware bilateral composite using smooth normals and depth. |
| Transparency & particles | `translucent.rs` (`TranslucentPass`) | Post-effect scene pass (`LOAD` color & depth). Under MSAA, seeds MSAA color from the composited 1x buffer via fullscreen copy (`TranslucentMsaaSeed`), tests against preserved MSAA depth, and resolves back to 1x `color_image`. |
| Game filters & lens flare | `filter.rs` (`FilterImages`) | PICA200 `PictureFilter` passes (bloom, glow, screen-space flares). |
| Post-processing | `post.rs` (`PostPass`) | Single fullscreen pass for optional camera-velocity motion blur (`f64` `prev_vp * inv(curr_vp)`), radial chromatic aberration, and animated triangular film grain. Runs after game filters and before 2D HUD overlays. |
| Text & flat pictures | `ui.rs`, `filter.rs`, `lib.rs` | Chooses the source, filter and curve for each `UiKind` apart from the world's settings, and composes the game's text again at the output's resolution. 2D overlays are drawn last at that resolution, with a UV inset (`inset_overlay_uvs`). See [ui-rendering.md](ui-rendering.md). |
| Final presentation | `window.rs`, `present.rs`, `lib.rs` | Blit to swapchain (`ToWindow`), transition to `GENERAL` for host presenter (`ToShaders`), or readback (`ToReadback`). |
| Shared pass utilities & layout tracking | `pass_util.rs` | Shared `FULLSCREEN_VERT_GLSL`, clamp samplers, depth-only views, viewport/scissor setup, `invert_mat4`, barrier builder, and `FrameLayoutState`. |
| GPU performance instrumentation | `gpu_timer.rs` (`GpuTimer`) | Vulkan timestamp query pool measuring 13 pipeline stages + total GPU frame time, read back after fence completion with zero extra stalls. Exposed in the F7 Debug window and `KIU_PREVIEW_TIMING=1` logs. |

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
10. **Translucent & Particle Pass** (`GpuPass::Translucent`, if `opaque_end < scene_draws`) — draws `scene[opaque_end..]` over composited color + preserved depth. Under 1x, transitions `depth_image` back to `DEPTH_STENCIL_ATTACHMENT_OPTIMAL` (`layouts.mark_depth_attachment()`); under MSAA, reads `smooth.depth` and leaves 1x `depth_image` untouched.
11. **Game Filter Passes & Flare** (`GpuPass::Filters`) — draws bloom/flare; leaves `color_image` in `TRANSFER_SRC_OPTIMAL`.
12. **Post-Processing Pass** (`GpuPass::Post`, if motion blur / chromatic aberration / film grain enabled) — respects `layouts.depth_is_read_only()`, copies `color_image` -> internal `src_image`, renders fullscreen post pass back into `color_image` (`TRANSFER_SRC_OPTIMAL`).
13. **2D HUD Overlays** (`GpuPass::Overlays`) — draws sharp HUD/reticles/subtitles on top of finished 3D frame.
14. **Presentation / Shader Handoff / Readback** (`GpuPass::Present`).

## Dedicated Material G-Buffer & Unified Classification Interface

`material_surface::SurfaceClassification` is the single renderer-side consumer interface for per-draw surface metadata:

- `R`: `reflectivity` (`0.0..=1.0`, full 8-bit precision)
- `G`: `is_skinned` (`1.0` skeletal character, `0.0` rigid)
- `B`: `surface_kind` (`0.0` opaque, `0.5` transparent floor; reserved for unified surface classes)
- `A`: `valid` (`1.0` written, `0.0` cleared/background)

`out_color.a` is never overwritten with RT metadata. `material_target` (and `smooth.material` under MSAA) is only allocated when an active effect reads it (`with_material == true`) and is destroyed automatically when those effects are turned off, resized, or when the renderer is dropped.

It is filled from the `Surface` that `kiu_engine::surface` gives each draw. [surfaces.md](surfaces.md) says what that knows and where from. Rules about materials belong there, not in the renderer.

## Dual-Screen & Non-RT Compatibility

- `draw_beside` (bottom screen) temporarily disables 3D screen-space effects (`ao_strength`, `shadow_resolution`, `rt_shadows`, `rt_reflections`, `motion_blur`, `chromatic_aberration`, `film_grain`) and detaches `gpu_timer`, while keeping `in_beside = true` so the shared `render_pass` is never torn down per frame.
- Non-RT GPUs keep `ray_tracing = false`: `with_material` stays `false` (0 extra VRAM), `rt_pass` is never created, and all non-RT passes (MSAA, AF, smooth normals, shadow maps, SSAO, post-processing) work identically.
