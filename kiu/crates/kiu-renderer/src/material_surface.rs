//! Dedicated material and surface property buffer interface (`R8G8B8A8_UNORM`).
//!
//! Replaces the legacy packing of `is_skinned` and `reflectivity` into the scene
//! color buffer's alpha channel (`out_color.a`), preserving true PICA200 alpha and
//! providing full 8-bit reflectivity plus room for unified surface classification.
//!
//! # Channel Layout (`u_material`)
//! - `R`: `reflectivity` (`0.0..=1.0`, full 8-bit precision)
//! - `G`: `is_skinned` (`1.0` for skeletal/character meshes, `0.0` for rigid geometry)
//! - `B`: `surface_kind` (`0.0` opaque, `0.5` transparent floor; reserved for unified surface classes)
//! - `A`: `valid` (`1.0` when written by a classified surface, `0.0` for background/uncovered)
//!
//! # Integration with Unified Surface Classification
//! This module intentionally defines only the renderer's consumer representation
//! ([`SurfaceClassification`]). When `kiu-engine` / `kiu-adapter` / `kiu-live`
//! exposes unified per-draw surface classification, map it directly into
//! [`SurfaceClassification`] here rather than duplicating classification rules.

use ash::vk;
use kiu_engine::geometry::MaterialResource;
use kiu_engine::lighting::DrawEnvironment;
use kiu_engine::material::Mapping;

/// Vulkan format for the dedicated 1x resolved (and optional MSAA) material buffer.
pub(crate) const MATERIAL_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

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

    /// Temporary fallback adapter deriving surface properties from PICA200 material state
    /// and texture-pack overrides until `kiu-engine` provides unified surface classification.
    pub(crate) fn from_pica_fallback(
        mat: Option<&MaterialResource>,
        environment: Option<&DrawEnvironment>,
        pack_reflectivity: Option<f32>,
        is_skinned: bool,
        is_transparent_floor: bool,
    ) -> Self {
        let reflectivity = pack_reflectivity
            .unwrap_or_else(|| auto_pica_reflectivity(mat, environment));
        Self {
            reflectivity: reflectivity.clamp(0.0, 1.0),
            is_skinned,
            is_transparent_floor,
        }
    }
}

/// Estimates RT reflectivity (`0.0..=1.0`) from the game's own PICA200 material state:
/// cube/sphere environment mapping and specular/Fresnel lighting strength.
pub(crate) fn auto_pica_reflectivity(
    mat: Option<&MaterialResource>,
    env: Option<&DrawEnvironment>,
) -> f32 {
    let mut refl = 0.0f32;
    if let Some(m) = mat {
        for binding in m.texture_units.iter().flatten() {
            if binding.cube {
                refl = refl.max(0.85);
            } else {
                match binding.mapping {
                    Mapping::Cube => refl = refl.max(0.80),
                    Mapping::Sphere => refl = refl.max(0.70),
                    _ => {}
                }
            }
        }
    }
    if let Some(light) = env.and_then(|e| e.light.as_ref()) {
        let d0_on = light.lookups[0].is_some();
        let d1_on = light.lookups[1].is_some();
        let fresnel_on = light.lookups[2].is_some() && (light.fresnel[0] || light.fresnel[1]);
        let rr_on = light.lookups[3].is_some();
        let mut max_spec = 0.0f32;
        for src in &light.sources {
            let luma = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
            if d0_on {
                max_spec = max_spec.max(luma(src.specular[0]));
            }
            if d1_on || rr_on {
                max_spec = max_spec.max(luma(src.specular[1]));
            }
        }
        if max_spec > 0.22 {
            let boost = if fresnel_on || rr_on { 1.25 } else { 1.0 };
            refl = refl.max(((max_spec - 0.18) * 0.90 * boost).clamp(0.0, 0.75));
        }
    }
    refl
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

        // Zero material buffer allocation when enhancements are disabled.
        assert!(!renderer.with_material);
        assert!(renderer.material_target.is_none());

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

        // 1. Baseline render (all enhancements off): material buffer stays unallocated.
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
        assert!(!renderer.with_material);
        assert!(renderer.material_target.is_none());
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
            let rt_px = rt_frame.pixel(48, 32);
            assert!(
                (i32::from(rt_px[3]) - 204).abs() <= 2,
                "RT material buffer must not overwrite color alpha; got {}",
                rt_px[3]
            );

            // Disabling RT frees the material buffer on next frame.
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
        }

        // 4. Switch back to 1x MSAA, resize back, and retire resources cleanly.
        renderer.set_anti_aliasing(1).expect("back to 1x MSAA");
        renderer.resize(64, 64).expect("resize back to 64x64");
        store.retire_generation(generation, renderer.last_fence());
        let reclaimed = renderer.reclaim_retired(&mut store);
        assert!(reclaimed >= 1, "retired mesh should be reclaimed");
    }
}
