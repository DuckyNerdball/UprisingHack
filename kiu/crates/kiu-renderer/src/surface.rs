//! See-through floors as surfaces for the screen-space effects.
//!
//! The game draws some floors blended and without writing depth, over a pit that fakes their
//! reflection (the first room of Chapter 18's dog). The scene's depth is then the pit's, and shadows
//! and ambient occlusion worked out from it would land on the finished floor. Before those effects
//! run, this pass draws such floors once more, into the resolved depth, the normals, and the alpha
//! that ray tracing keeps its surface data in. The picture's colors stay as they are.
//!
//! What the game draws after the effects must still be tested against the game's own depth. With
//! several samples that is another image. With one it is the same, so it is kept and put back.

use ash::vk;

use crate::{create_image_and_view, destroy_scene_image, RenderError, SceneImage, COLOR_FORMAT};

/// The least alpha at which a see-through floor is what the effects shade, not what is below it.
pub(crate) const LEAST_ALPHA: f32 = 0.5;

/// The least share of a mesh's area that lies level for it to be a floor.
const LEAST_LEVEL_SHARE: f32 = 0.9;

/// The share of a mesh's area that is square to each of its axes, within about 18 degrees.
pub(crate) fn square_shares(positions: &[[f32; 3]], indices: &[u32]) -> [f32; 3] {
    let (mut shares, mut all) = ([0.0f32; 3], 0.0f32);
    for corners in indices.as_chunks::<3>().0 {
        let [a, b, c] = [0, 1, 2].map(|i| positions[corners[i] as usize]);
        let u: [f32; 3] = std::array::from_fn(|i| b[i] - a[i]);
        let v: [f32; 3] = std::array::from_fn(|i| c[i] - a[i]);
        let normal = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let area = normal.iter().map(|n| n * n).sum::<f32>().sqrt();
        all += area;
        for (share, n) in shares.iter_mut().zip(normal) {
            if n.abs() > 0.95 * area {
                *share += area;
            }
        }
    }
    shares.map(|share| if all > 0.0 { share / all } else { 0.0 })
}

/// Whether a mesh with these [`square_shares`] lies level in the world. `up` is the row of its
/// transform (none if it is in the world already) that makes the world's height.
pub(crate) fn lies_level(shares: [f32; 3], up: Option<[f32; 3]>) -> bool {
    let up = up.unwrap_or([0.0, 1.0, 0.0]);
    let length = up.iter().map(|n| n * n).sum::<f32>().sqrt();
    shares
        .iter()
        .zip(up)
        .any(|(&share, n)| share >= LEAST_LEVEL_SHARE && n.abs() > 0.95 * length)
}

/// Draws see-through floors into the resolved depth, normals, and optional material G-buffer. See the module.
pub(crate) struct SurfacePass {
    pub(crate) render_pass: vk::RenderPass,
    pub(crate) with_material: bool,
    framebuffer: Option<(vk::Framebuffer, [vk::ImageView; 4])>,
    /// the game's own depth while the effects read the floors'
    kept: Option<(SceneImage, [u32; 2])>,
}

const DEPTH_AND_STENCIL: vk::ImageAspectFlags = vk::ImageAspectFlags::from_raw(
    vk::ImageAspectFlags::DEPTH.as_raw() | vk::ImageAspectFlags::STENCIL.as_raw(),
);

impl SurfacePass {
    pub(crate) unsafe fn new(
        device: &ash::Device,
        depth_format: vk::Format,
        with_material: bool,
    ) -> Result<Self, RenderError> {
        let kept = |format, layout| {
            vk::AttachmentDescription::default()
                .format(format)
                .samples(vk::SampleCountFlags::TYPE_1)
                .load_op(vk::AttachmentLoadOp::LOAD)
                .store_op(vk::AttachmentStoreOp::STORE)
                .stencil_load_op(vk::AttachmentLoadOp::LOAD)
                .stencil_store_op(vk::AttachmentStoreOp::STORE)
                .initial_layout(layout)
                .final_layout(layout)
        };
        // each is left as the scene's pass leaves it
        let mut attachments = vec![
            kept(COLOR_FORMAT, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
            kept(depth_format, vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL),
            kept(COLOR_FORMAT, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
        ];
        let mut colors = vec![
            vk::AttachmentReference {
                attachment: 0,
                layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            },
            vk::AttachmentReference {
                attachment: 2,
                layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            },
        ];
        if with_material {
            attachments.push(kept(
                crate::material_surface::MATERIAL_FORMAT,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            ));
            colors.push(vk::AttachmentReference {
                attachment: 3,
                layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            });
        }
        let depth = vk::AttachmentReference {
            attachment: 1,
            layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
        };
        let subpasses = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&colors)
            .depth_stencil_attachment(&depth)];
        let tests = vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
            | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
        let drawn = vk::AccessFlags::COLOR_ATTACHMENT_READ
            | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE;
        let written = vk::AccessFlags::COLOR_ATTACHMENT_WRITE
            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE;
        let dependencies = [
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                .src_stage_mask(
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | tests
                        | vk::PipelineStageFlags::TRANSFER,
                )
                .src_access_mask(written)
                .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | tests)
                .dst_access_mask(drawn),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | tests)
                .src_access_mask(written)
                .dst_stage_mask(
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | tests
                        | vk::PipelineStageFlags::FRAGMENT_SHADER
                        | vk::PipelineStageFlags::TRANSFER,
                )
                .dst_access_mask(
                    drawn | vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ,
                ),
        ];
        let render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&attachments)
                .subpasses(&subpasses)
                .dependencies(&dependencies),
            None,
        )?;
        Ok(Self {
            render_pass,
            with_material,
            framebuffer: None,
            kept: None,
        })
    }

    /// Makes what is missing for the picture's `[color, depth, normal]` and optional `material`.
    /// `keep` also makes the image for [`Self::record_keep`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn ensure_targets(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        views: [vk::ImageView; 3],
        material_view: Option<vk::ImageView>,
        depth_format: vk::Format,
        [width, height]: [u32; 2],
        keep: bool,
    ) -> Result<(), RenderError> {
        let key = [
            views[0],
            views[1],
            views[2],
            material_view.unwrap_or(vk::ImageView::null()),
        ];
        if self.framebuffer.is_none_or(|(_, bound)| bound != key) {
            if let Some((old, _)) = self.framebuffer.take() {
                device.destroy_framebuffer(old, None);
            }
            let fb_views = if self.with_material {
                &key[..4]
            } else {
                &key[..3]
            };
            let framebuffer = device.create_framebuffer(
                &vk::FramebufferCreateInfo::default()
                    .render_pass(self.render_pass)
                    .attachments(fb_views)
                    .width(width)
                    .height(height)
                    .layers(1),
                None,
            )?;
            self.framebuffer = Some((framebuffer, key));
        }
        if keep && self.kept.is_none_or(|(_, size)| size != [width, height]) {
            if let Some((old, _)) = self.kept.take() {
                destroy_scene_image(device, old);
            }
            let image = create_image_and_view(
                instance,
                physical_device,
                device,
                width,
                height,
                1,
                1,
                depth_format,
                // a view needs a use besides copies
                vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST
                    | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
                DEPTH_AND_STENCIL,
            )?;
            self.kept = Some((image, [width, height]));
        }
        Ok(())
    }

    /// Begins the pass. The scene's viewport and scissor stay set.
    pub(crate) unsafe fn begin(
        &self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        [width, height]: [u32; 2],
    ) {
        let Some((framebuffer, _)) = self.framebuffer else {
            return;
        };
        device.cmd_begin_render_pass(
            commands,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.render_pass)
                .framebuffer(framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D { width, height },
                }),
            vk::SubpassContents::INLINE,
        );
    }

    /// Copies the depth that the scene's pass left, which stays an attachment.
    pub(crate) unsafe fn record_keep(
        &self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        depth: vk::Image,
    ) {
        let Some(((kept, ..), size)) = self.kept else {
            return;
        };
        let attachment = vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL;
        copy_depth(device, commands, (depth, attachment), kept, vk::ImageLayout::UNDEFINED, attachment, size);
    }

    /// Puts the kept depth back once the effects have read the floors', to be read or drawn against.
    pub(crate) unsafe fn record_put_back(
        &self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        depth: vk::Image,
        current_layout: vk::ImageLayout,
    ) {
        let Some(((kept, ..), size)) = self.kept else {
            return;
        };
        let read = vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL;
        let from = (kept, vk::ImageLayout::TRANSFER_DST_OPTIMAL);
        copy_depth(device, commands, from, depth, current_layout, read, size);
    }

    pub(crate) unsafe fn drop_targets(&mut self, device: &ash::Device) {
        if let Some((framebuffer, _)) = self.framebuffer.take() {
            device.destroy_framebuffer(framebuffer, None);
        }
        if let Some((kept, _)) = self.kept.take() {
            destroy_scene_image(device, kept);
        }
    }

    pub(crate) unsafe fn destroy(&mut self, device: &ash::Device) {
        self.drop_targets(device);
        device.destroy_render_pass(self.render_pass, None);
    }
}

/// Copies all of a depth image. The one that the scene draws to (the source when keeping, the target
/// when putting back) ends in `after`, and the other as the copy leaves it.
unsafe fn copy_depth(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    (from, from_layout): (vk::Image, vk::ImageLayout),
    to: vk::Image,
    to_layout: vk::ImageLayout,
    after: vk::ImageLayout,
    [width, height]: [u32; 2],
) {
    let keeping = to_layout == vk::ImageLayout::UNDEFINED;
    let change = |image, old, new| {
        vk::ImageMemoryBarrier::default()
            .image(image)
            .old_layout(old)
            .new_layout(new)
            .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
            .dst_access_mask(vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: DEPTH_AND_STENCIL,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            })
    };
    let users = vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
        | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS
        | vk::PipelineStageFlags::FRAGMENT_SHADER;
    let (source, target) = (
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
    );
    device.cmd_pipeline_barrier(
        commands,
        users | vk::PipelineStageFlags::TRANSFER,
        vk::PipelineStageFlags::TRANSFER,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[change(from, from_layout, source), change(to, to_layout, target)],
    );
    let layers = vk::ImageSubresourceLayers {
        aspect_mask: DEPTH_AND_STENCIL,
        mip_level: 0,
        base_array_layer: 0,
        layer_count: 1,
    };
    let region = vk::ImageCopy::default()
        .src_subresource(layers)
        .dst_subresource(layers)
        .extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        });
    device.cmd_copy_image(commands, from, source, to, target, &[region]);
    let done = if keeping {
        change(from, source, after)
    } else {
        change(to, target, after)
    };
    device.cmd_pipeline_barrier(
        commands,
        vk::PipelineStageFlags::TRANSFER,
        users,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[done],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProjectionMode, UnlitRenderer};
    use kiu_engine::{Battle, CameraSample, Shot};
    use kiu_engine::geometry::*;
    use kiu_engine::identity::*;
    use kiu_engine::scene::*;

    const WHOLE: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];

    #[test]
    fn only_level_meshes_are_floors() {
        let quad = [0, 1, 2, 0, 2, 3];
        let floor = [[0.0, 5.0, 0.0], [9.0, 5.0, 0.0], [9.0, 5.0, 9.0], [0.0, 5.0, 9.0]];
        let wall = [[0.0, 0.0, 5.0], [9.0, 0.0, 5.0], [9.0, 9.0, 5.0], [0.0, 9.0, 5.0]];
        let slope = [[0.0, 0.0, 0.0], [9.0, 0.0, 0.0], [9.0, 9.0, 9.0], [0.0, 9.0, 9.0]];
        assert!(lies_level(square_shares(&floor, &quad), None));
        assert!(!lies_level(square_shares(&wall, &quad), None));
        assert!(!lies_level(square_shares(&slope, &quad), None));
        // a model that is laid down by its transform, at another size
        assert!(lies_level(square_shares(&wall, &quad), Some([0.0, 0.0, 2.0])));
        assert!(!lies_level(square_shares(&floor, &quad), Some([0.0, 0.0, 2.0])));
        assert!(!lies_level(square_shares(&[], &[]), None));
    }

    /// Red of each pixel of a room whose floor is see-through and `alpha` solid, over a pit with a
    /// lid in it that shades its bottom. `late` is drawn after the effects, under the floor.
    fn room(renderer: &mut UnlitRenderer, alpha: f32, late: bool) -> Vec<u8> {
        let mut store = ResourceStore::new();
        let (generation, fence) = (SceneGeneration(1), GpuFenceToken(0));
        let level = |y: f32, [left, right]: [f32; 2], [near, far]: [f32; 2]| {
            vec![[left, y, near], [right, y, near], [right, y, far], [left, y, far]]
        };
        let opaque = (AlphaMode::Opaque, RenderPassKind::Opaque);
        let blended = (AlphaMode::Blend, RenderPassKind::Translucent);
        let mut parts = vec![
            // bottom, lid, floor, and something solid in front that comes after the floor
            (level(-60.0, [-300.0, 300.0], [-5.0, -400.0]), [1.0; 4], opaque),
            (level(-40.0, [-40.0, 40.0], [-40.0, -120.0]), [1.0; 4], opaque),
            (level(-10.0, [-300.0, 300.0], [-5.0, -400.0]), [1.0, 1.0, 1.0, alpha], blended),
            (level(-9.0, [-2.0, 2.0], [-12.0, -13.0]), [1.0; 4], opaque),
        ];
        if late {
            let under = level(-20.0, [-300.0, 300.0], [-5.0, -400.0]);
            parts.push((under, [0.0, 0.0, 0.0, 1.0], blended));
        }
        let shot = Shot { generation: 1, battle: Battle::Land };
        let mut builder = SceneSnapshotBuilder::new(generation, shot, 1);
        let camera = CameraSample {
            shot,
            tick: 1,
            // looks down a little
            view: [1.0, 0.0, 0.0, 0.0, 0.0, 0.94, -0.34, 0.0, 0.0, 0.34, 0.94, 0.0],
            projection: [
                1.2, 0.0, 0.0, 0.0, 0.0, 1.2, 0.0, 0.0, 0.0, 0.0, -1.01, -2.0, 0.0, 0.0, -1.0, 0.0,
            ],
        };
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        for (i, (positions, color, (mode, pass_kind))) in parts.into_iter().enumerate() {
            let mesh = MeshKey { asset: AssetKey(70 + i as u64), part: MeshPart(0) };
            let geometry = MeshGeometry::new(MeshGeometryDesc {
                key: mesh,
                version: ResourceVersion(0),
                coordinate_space: CoordinateSpace::World,
                topology: Topology::Triangles,
                positions,
                normals: None,
                uv0: None,
                colors: None,
                skin_weights: None,
                indices: vec![0, 1, 2, 0, 2, 3],
            });
            store.upsert_mesh(generation, geometry.unwrap(), fence);
            let key = MaterialKey(70 + i as u64);
            let solid = matches!(pass_kind, RenderPassKind::Opaque);
            let material =
                MaterialResource::new(key, ResourceVersion(0), color, None, mode, CullMode::None, solid);
            let mut material = material.unwrap();
            if solid {
                material.blend = BlendState::OPAQUE;
            }
            store.upsert_material(generation, material, fence);
            let draw = SceneInstanceDraw {
                key: InstanceMeshKey { instance: InstanceId(i as u64 + 1), mesh },
                material: Some(key),
                pass_kind,
                pass_index: 0,
                transform: WHOLE,
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                world_bounds: None,
                skin_palette: None,
                previous_skin_palette: None,
                environment: None,
            };
            builder.push_draw(Eye::Left, draw, Some(&store)).unwrap();
        }
        let snapshot = builder.build().unwrap();
        let mode = ProjectionMode::VulkanStandard;
        let picture = renderer
            .render_eye_with_mode(&mut store, &snapshot, Eye::Left, [0.0, 0.0, 0.0, 1.0], mode, None)
            .unwrap();
        (0..64 * 64).map(|i| picture.pixel(i % 64, i / 64)[0]).collect()
    }

    /// How many pixels an effect makes darker by more than a little.
    fn darker(plain: &[u8], shaded: &[u8]) -> usize {
        plain.iter().zip(shaded).filter(|(a, b)| a.saturating_sub(**b) > 12).count()
    }

    #[test]
    fn a_pit_does_not_shade_the_see_through_floor_over_it() {
        for samples in [1, 4] {
            for traced in [false, true] {
                let Ok(mut renderer) = UnlitRenderer::new(64, 64) else {
                    return;
                };
                if !renderer.independent_blend || (traced && !renderer.supports_ray_tracing()) {
                    continue;
                }
                renderer.set_anti_aliasing(samples).unwrap();
                let turn = |renderer: &mut UnlitRenderer, on: bool| {
                    renderer.set_ray_traced_shadows(on && traced);
                    renderer.set_shadow_resolution(if on && !traced { 2048 } else { 0 });
                };
                let mut change = |alpha| {
                    turn(&mut renderer, false);
                    let plain = room(&mut renderer, alpha, false);
                    turn(&mut renderer, true);
                    darker(&plain, &room(&mut renderer, alpha, false))
                };
                // the few are the shadow of what is over the floor
                let (faint, solid) = (change(0.2), change(0.9));
                assert!(
                    faint > 100 && solid < faint / 4,
                    "{samples} samples, traced {traced}: {faint} pixels under a faint floor, {solid} on a solid one"
                );
            }
        }
    }

    #[test]
    fn a_floor_for_the_effects_hides_nothing_drawn_after_them() {
        for samples in [1, 4] {
            let Ok(mut renderer) = UnlitRenderer::new(64, 64) else {
                return;
            };
            renderer.set_anti_aliasing(samples).unwrap();
            // over the floor's edge the game shows it, as it tests against the pit
            let plain = room(&mut renderer, 0.9, true);
            renderer.set_ambient_occlusion(0.01);
            let shaded = room(&mut renderer, 0.9, true);
            let bright = |picture: &[u8]| picture.iter().filter(|&&red| red > 128).count();
            let (without, late) = (bright(&room(&mut renderer, 0.9, false)), bright(&plain));
            assert!(late * 3 < without, "{samples} samples: {late} of {without} are left by the late layer");
            assert_eq!(late, bright(&shaded), "{samples} samples");
        }
    }
}
