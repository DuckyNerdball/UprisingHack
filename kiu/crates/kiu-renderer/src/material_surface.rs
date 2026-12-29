//! Dedicated material and surface property buffer interface (`R8G8_UNORM`).
//!
//! Replaces the legacy packing of `is_skinned` and `reflectivity` into the scene
//! color buffer's alpha channel (`out_color.a`), preserving true PICA200 alpha and
//! providing full 8-bit reflectivity at half the memory footprint and bandwidth of
//! `R8G8B8A8_UNORM`.
//!
//! # Channel Layout (`u_material`)
//! - `R`: `reflectivity` (`0.0..=1.0`, full 8-bit precision; `0.0` for background/non-reflective)
//! - `G`: `is_skinned` (`1.0` for skeletal/character meshes, `0.0` for rigid/background)
//!
//! # Where it comes from
//! [`kiu_engine::surface::Surface`] says what each draw is, and `lib.rs` maps it to
//! [`SurfaceClassification`]. No rule about materials belongs here.

use ash::vk;

/// Vulkan format for the dedicated 1x resolved (and optional MSAA) material buffer.
pub(crate) const MATERIAL_FORMAT: vk::Format = vk::Format::R8G8_UNORM;

/// Bit flags packed into `GpuMaterial.fog.w` and decoded by `SCENE_FRAGMENT_GLSL`.
pub(crate) const SURFACE_FLAG_SKINNED: u32 = 1 << 0;
pub(crate) const SURFACE_FLAG_TRANSPARENT_FLOOR: u32 = 1 << 1;
pub(crate) const SURFACE_FLAG_VALID: u32 = 1 << 2;

/// Renderer-consumed per-draw surface properties written to the material G-buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceClassification {
    /// Surface reflectivity in `0.0..=1.0` (written to `u_material.r`).
    pub reflectivity: f32,
    /// `true` for skeletal/character geometry (written to `u_material.g`).
    pub is_skinned: bool,
    /// `true` for see-through reflective floors such as Chapter 18's glass floor.
    pub is_transparent_floor: bool,
}

impl SurfaceClassification {
    /// Encodes surface flags for `GpuMaterial.fog.w`.
    pub(crate) fn pack_flags(self) -> u32 {
        let mut flags = SURFACE_FLAG_VALID;
        if self.is_skinned {
            flags |= SURFACE_FLAG_SKINNED;
        }
        if self.is_transparent_floor {
            flags |= SURFACE_FLAG_TRANSPARENT_FLOOR;
        }
        flags
    }

    /// Clamped reflectivity in `0.0..=1.0`.
    pub(crate) fn clamped_reflectivity(self) -> f32 {
        if self.reflectivity.is_finite() {
            self.reflectivity.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GpuPass, ProjectionMode, UnlitRenderer};
    use kiu_engine::geometry::{
        AlphaMode, BlendState, CoordinateSpace, CullMode, MaterialKey, MaterialResource,
        MeshGeometry, MeshGeometryDesc, ResourceVersion, Topology,
    };
    use kiu_engine::identity::{
        AssetKey, Eye, HistoryInvalidation, InstanceId, InstanceMeshKey, MeshKey, MeshPart,
        MotionHistory, SceneGeneration,
    };
    use kiu_engine::scene::{
        GpuFenceToken, RenderPassKind, ResourceStore, SceneInstanceDraw, SceneSnapshotBuilder,
    };
    use kiu_engine::{Battle, CameraSample, Shot};

    #[test]
    fn surface_classification_packs_flags_and_clamps_reflectivity() {
        let c = SurfaceClassification {
            reflectivity: 1.5,
            is_skinned: true,
            is_transparent_floor: false,
        };
        assert_eq!(c.pack_flags(), SURFACE_FLAG_VALID | SURFACE_FLAG_SKINNED);
        assert_eq!(c.clamped_reflectivity(), 1.0);

        let floor = SurfaceClassification {
            reflectivity: 0.42,
            is_skinned: false,
            is_transparent_floor: true,
        };
        assert_eq!(
            floor.pack_flags(),
            SURFACE_FLAG_VALID | SURFACE_FLAG_TRANSPARENT_FLOOR
        );
        assert!((floor.clamped_reflectivity() - 0.42).abs() < 1e-6);

        let nan = SurfaceClassification {
            reflectivity: f32::NAN,
            is_skinned: false,
            is_transparent_floor: false,
        };
        assert_eq!(nan.clamped_reflectivity(), 0.0);
    }

    #[test]
    fn lazy_material_buffer_msaa_resize_post_and_gpu_timer_lifecycle() {
        let mut renderer = match UnlitRenderer::new(64, 64) {
            Ok(r) => r,
            Err(err) if err.is_device_unavailable() => return,
            Err(err) => panic!("unexpected headless startup failure: {err}"),
        };

        // Zero normal/material/readback buffer allocation when enhancements and CPU readback are unused.
        assert!(!renderer.with_normal);
        assert!(renderer.normal.is_none());
        assert!(!renderer.with_material);
        assert!(renderer.material_target.is_none());
        assert_eq!(renderer.readback_buffer, vk::Buffer::null());

        let mut store = ResourceStore::new();
        let generation = SceneGeneration(1);
        let fence = GpuFenceToken(1);
        let mesh_key = MeshKey {
            asset: AssetKey(1),
            part: MeshPart(0),
        };
        let desc = MeshGeometryDesc {
            key: mesh_key,
            version: ResourceVersion(1),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-2.0, -2.0, -3.0],
                [2.0, -2.0, -3.0],
                [0.0, 2.0, -3.0],
            ],
            normals: Some(vec![[0.0, 0.0, 1.0]; 3]),
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2],
        };
        store.upsert_mesh(generation, MeshGeometry::new(desc).unwrap(), fence);

        let mat_key = MaterialKey(1);
        let mut mat = MaterialResource::new(
            mat_key,
            ResourceVersion(1),
            [0.25, 0.5, 0.75, 0.8],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        mat.blend = BlendState::OPAQUE;
        store.upsert_material(generation, mat, fence);

        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let proj = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, -1.01, -0.2,
            0.0, 0.0, -1.0, 0.0,
        ];
        let mut builder = SceneSnapshotBuilder::new(generation, shot, 1);
        builder
            .set_eye_camera(
                Eye::Left,
                CameraSample {
                    shot,
                    tick: 1,
                    view: identity,
                    projection: proj,
                },
            )
            .unwrap();
        builder
            .push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(1),
                        mesh: mesh_key,
                    },
                    material: Some(mat_key),
                    pass_kind: RenderPassKind::Opaque,
                    pass_index: 0,
                    transform: identity,
                    motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                    world_bounds: None,
                    skin_palette: None,
                    previous_skin_palette: None,
                    environment: None,
                },
                Some(&store),
            )
            .unwrap();
        let snapshot = builder.build().unwrap();

        // 1. Baseline render (all enhancements off): normal, material, depth store, and scratch stay unallocated.
        let base_frame = renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                None,
            )
            .expect("baseline render");
        assert!(!renderer.with_normal);
        assert!(renderer.normal.is_none());
        assert!(!renderer.with_material);
        assert!(renderer.material_target.is_none());
        assert!(!renderer.with_depth_store);
        assert!(renderer.scratch_color.is_none());
        let base_mem = renderer.gpu_memory_stats();
        assert_eq!(base_mem.gbuffer_bytes, 0);
        assert_eq!(base_mem.msaa_bytes, 0);
        assert_eq!(base_mem.scratch_bytes, 0);
        assert!(base_mem.color_bytes > 0 && base_mem.total_bytes >= base_mem.color_bytes);
        let center_px = base_frame.pixel(32, 32);
        // True PICA alpha (0.8 * 255 = 204) is preserved.
        assert!(
            (i32::from(center_px[3]) - 204).abs() <= 2,
            "expected preserved alpha ~204, got {}",
            center_px[3]
        );

        // GPU timer readback should be finite when supported.
        let timings = renderer.last_gpu_timings();
        if timings.supported {
            assert!(timings.total_ms >= 0.0 && timings.total_ms.is_finite());
            assert!(timings.pass_ms(GpuPass::Opaque).is_finite());
        }

        // 2. Enable all post-processing toggles + AO + MSAA switch + resize.
        renderer.set_ambient_occlusion(1.0);
        renderer.set_motion_blur(true);
        renderer.set_chromatic_aberration(true);
        renderer.set_film_grain(true);
        let _ = renderer.set_anti_aliasing(4).expect("set 4x MSAA");
        renderer.resize(96, 64).expect("resize with MSAA + post");

        // 3. If RT is supported, enabling RT lazily allocates material buffer and still preserves color alpha.
        if renderer.supports_ray_tracing() {
            renderer.set_ray_traced_shadows(true);
            renderer.set_ray_traced_reflections(0.5);
            let rt_frame = renderer
                .render_eye_with_mode(
                    &mut store,
                    &snapshot,
                    Eye::Left,
                    [0.0, 0.0, 0.0, 1.0],
                    ProjectionMode::VulkanStandard,
                    None,
                )
                .expect("RT + MSAA + AO + post render");
            assert!(renderer.with_material);
            assert!(renderer.material_target.is_some());
            assert!(renderer.with_depth_store);
            assert!(renderer.scratch_color.is_some());
            let rt_mem = renderer.gpu_memory_stats();
            assert!(rt_mem.gbuffer_bytes > 0);
            assert!(rt_mem.scratch_bytes > 0);
            // Bottom screen stays lightweight (1x ColorOnly, no MSAA/normal/material) even while top screen uses MSAA+RT.
            renderer
                .draw_for_shaders(
                    &mut store,
                    &snapshot,
                    Eye::Left,
                    [0.0, 0.0, 0.0, 1.0],
                    ProjectionMode::VulkanStandard,
                    crate::Sampled::Beside,
                    [64, 64],
                )
                .expect("beside render under MSAA + RT");
            let sec = renderer.second.as_ref().expect("second target allocated");
            assert!(sec.targets.smooth.is_none(), "bottom screen must stay 1x");
            assert!(sec.targets.normal.is_none(), "bottom screen must not allocate normal");
            assert!(sec.targets.material.is_none(), "bottom screen must not allocate material");
            let rt_px = rt_frame.pixel(48, 32);
            assert!(
                (i32::from(rt_px[3]) - 204).abs() <= 2,
                "RT material buffer must not overwrite color alpha; got {}",
                rt_px[3]
            );

            // Disabling RT frees the material buffer on next frame; normal remains while AO is on.
            renderer.set_ray_traced_shadows(false);
            renderer.set_ray_traced_reflections(0.0);
            renderer
                .render_eye_with_mode(
                    &mut store,
                    &snapshot,
                    Eye::Left,
                    [0.0, 0.0, 0.0, 1.0],
                    ProjectionMode::VulkanStandard,
                    None,
                )
                .expect("post-RT disable render");
            assert!(!renderer.with_material);
            assert!(renderer.material_target.is_none());
            assert!(renderer.with_normal);
            assert!(renderer.normal.is_some());

            // Disabling AO and post-processing frees normal, depth-store, and shared scratch.
            renderer.set_ambient_occlusion(0.0);
            renderer.set_motion_blur(false);
            renderer.set_chromatic_aberration(false);
            renderer.set_film_grain(false);
            renderer
                .render_eye_with_mode(
                    &mut store,
                    &snapshot,
                    Eye::Left,
                    [0.0, 0.0, 0.0, 1.0],
                    ProjectionMode::VulkanStandard,
                    None,
                )
                .expect("post-AO/post disable render");
            assert!(!renderer.with_normal);
            assert!(renderer.normal.is_none());
            assert!(!renderer.with_depth_store);
            assert!(renderer.scratch_color.is_none());
            let clean_mem = renderer.gpu_memory_stats();
            assert_eq!(clean_mem.gbuffer_bytes, 0);
            assert_eq!(clean_mem.scratch_bytes, 0);
        }

        // 4. Switch back to 1x MSAA, resize back, and retire resources cleanly.
        renderer.set_anti_aliasing(1).expect("back to 1x MSAA");
        renderer.resize(64, 64).expect("resize back to 64x64");
        store.retire_generation(generation, renderer.last_fence());
        let reclaimed = renderer.reclaim_retired(&mut store);
        assert!(reclaimed >= 1, "retired mesh should be reclaimed");
    }

    #[test]
    #[ignore = "prints exact Vulkan GPU memory footprint at 4x/6x/8x for benchmark documentation"]
    fn measure_gpu_memory_footprint_at_4x_6x_8x() {
        let mut store = ResourceStore::new();
        let generation = SceneGeneration(1);
        let fence = GpuFenceToken(1);
        let mesh_key = MeshKey {
            asset: AssetKey(1),
            part: MeshPart(0),
        };
        let desc = MeshGeometryDesc {
            key: mesh_key,
            version: ResourceVersion(1),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![[-2.0, -2.0, -3.0], [2.0, -2.0, -3.0], [0.0, 2.0, -3.0]],
            normals: Some(vec![[0.0, 0.0, 1.0]; 3]),
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2],
        };
        store.upsert_mesh(generation, MeshGeometry::new(desc).unwrap(), fence);
        let mat_key = MaterialKey(1);
        let mut mat = MaterialResource::new(
            mat_key,
            ResourceVersion(1),
            [0.5, 0.5, 0.5, 1.0],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        mat.blend = BlendState::OPAQUE;
        store.upsert_material(generation, mat, fence);
        let trans_key = MaterialKey(2);
        let mut trans = MaterialResource::new(
            trans_key,
            ResourceVersion(1),
            [0.5, 0.5, 0.5, 0.5],
            None,
            AlphaMode::Blend,
            CullMode::None,
            false,
        )
        .unwrap();
        trans.blend = BlendState::ALPHA_BLEND;
        store.upsert_material(generation, trans, fence);

        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let proj = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, -1.01, -0.2,
            0.0, 0.0, -1.0, 0.0,
        ];
        let mut builder = SceneSnapshotBuilder::new(generation, shot, 1);
        builder
            .set_eye_camera(
                Eye::Left,
                CameraSample {
                    shot,
                    tick: 1,
                    view: identity,
                    projection: proj,
                },
            )
            .unwrap();
        for (inst, mk, kind) in [
            (1, mat_key, RenderPassKind::Opaque),
            (2, trans_key, RenderPassKind::Translucent),
        ] {
            builder
                .push_draw(
                    Eye::Left,
                    SceneInstanceDraw {
                        key: InstanceMeshKey {
                            instance: InstanceId(inst),
                            mesh: mesh_key,
                        },
                        material: Some(mk),
                        pass_kind: kind,
                        pass_index: inst as u32,
                        transform: identity,
                        motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                        world_bounds: None,
                        skin_palette: None,
                        previous_skin_palette: None,
                        environment: None,
                    },
                    Some(&store),
                )
                .unwrap();
        }
        let snapshot = builder.build().unwrap();

        let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
        println!(
            "{:<18} {:>5} {:>6} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>8}",
            "preset", "scale", "screen", "color", "depth", "gbuf", "msaa", "scratch", "effects", "beside", "total_MB"
        );
        for &scale in &[4u32, 6, 8] {
            let top_w = 400 * scale;
            let top_h = 240 * scale;
            let bot_w = 320 * scale;
            let bot_h = 240 * scale;
            for &(name, aa, ao, sh, rt, post, dual) in &[
                ("baseline", 1u32, 0.0f32, 0u32, false, false, false),
                ("baseline", 1, 0.0, 0, false, false, true),
                ("msaa4", 4, 0.0, 0, false, false, false),
                ("msaa8", 8, 0.0, 0, false, false, false),
                ("raster_enhanced", 4, 1.0, 2048, false, true, false),
                ("max_practical", 4, 1.0, 0, true, true, false),
                ("max_practical", 4, 1.0, 0, true, true, true),
            ] {
                let mut r = match UnlitRenderer::new(top_w, top_h) {
                    Ok(r) => r,
                    Err(e) if e.is_device_unavailable() => return,
                    Err(e) => panic!("{e}"),
                };
                let _ = r.set_anti_aliasing(aa);
                r.set_ambient_occlusion(ao);
                r.set_shadow_resolution(sh);
                if rt && r.supports_ray_tracing() {
                    r.set_ray_traced_shadows(true);
                    r.set_ray_traced_reflections(1.0);
                }
                r.set_motion_blur(post);
                r.set_chromatic_aberration(post);
                r.set_film_grain(post);
                r.render_eye_headless(
                    &mut store,
                    &snapshot,
                    Eye::Left,
                    [0.0, 0.0, 0.0, 1.0],
                    ProjectionMode::VulkanStandard,
                )
                .expect("top render");
                if dual {
                    r.draw_for_shaders(
                        &mut store,
                        &snapshot,
                        Eye::Left,
                        [0.0, 0.0, 0.0, 1.0],
                        ProjectionMode::VulkanStandard,
                        crate::Sampled::Beside,
                        [bot_w, bot_h],
                    )
                    .expect("beside render");
                }
                r.finish().expect("finish");
                let m = r.gpu_memory_stats();
                println!(
                    "{:<18} {:>4}x {:>6} {:>7.2} {:>7.2} {:>7.2} {:>7.2} {:>7.2} {:>7.2} {:>7.2} {:>8.2}",
                    name,
                    scale,
                    if dual { "both" } else { "top" },
                    mb(m.color_bytes),
                    mb(m.depth_bytes),
                    mb(m.gbuffer_bytes),
                    mb(m.msaa_bytes),
                    mb(m.scratch_bytes),
                    mb(m.effects_bytes + m.rt_accel_bytes),
                    mb(m.beside_bytes),
                    mb(m.total_bytes),
                );
            }
        }
    }
}
