//! Motion vectors: for each pixel, how far what it shows was from there in the picture before.
//!
//! The scene's depth and the two cameras give that for all that stands still. Meshes that moved, or
//! whose bones did, are then drawn once more, with both places of each vertex. They are seen where they
//! have the depth that the scene has, which also leaves out what their materials cut away.
//!
//! A vector is what to add to a place in the picture, from 0 to 1 across it, to get to the place before.
//! See-through things that write no depth have the motion of what is behind them.

use ash::vk;

use crate::pass_util::{
    create_clamp_sampler, create_depth_only_view, image_barrier, set_fullscreen_viewport_scissor,
    DEPTH_STENCIL_RANGE, FULLSCREEN_VERT_GLSL,
};
use crate::{create_image_and_view, destroy_scene_image, shader, GpuMesh, RenderError, SceneImage};

pub(crate) const MOTION_FORMAT: vk::Format = vk::Format::R16G16_SFLOAT;

const CAMERA_FRAG_GLSL: &str = r#"#version 450
layout(set = 0, binding = 1) uniform texture2D u_depth;
layout(set = 0, binding = 2) uniform sampler u_nearest;

layout(push_constant) uniform MotionPush {
    mat4 matrix; // from this picture's clip space to that of the one before
    uvec4 meta;
} pc;

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec2 out_motion;

void main() {
    float depth = textureLod(sampler2D(u_depth, u_nearest), v_uv, 0.0).r;
    vec4 before = pc.matrix * vec4(v_uv * 2.0 - 1.0, depth, 1.0);
    out_motion = before.w > 1e-4 ? before.xy / before.w * 0.5 + 0.5 - v_uv : vec2(0.0);
}
"#;

const MESH_VERT_GLSL: &str = r#"#version 450
layout(location = 0) in vec3 in_pos;
layout(location = 5) in uvec4 in_joints;
layout(location = 6) in vec4 in_weights;

layout(set = 0, binding = 0) readonly buffer Bones {
    mat4 mats[];
} bones;

layout(push_constant) uniform MotionPush {
    mat4 matrix; // the projection
    uvec4 meta; // x = where the bones are, y = where those of the picture before are, which project too
} pc;

layout(location = 0) out vec4 v_before;

void main() {
    vec4 local = vec4(in_pos, 1.0);
    vec3 view_pos = vec3(0.0);
    vec4 before = vec4(0.0);
    for (int i = 0; i < 4; ++i) {
        float w = in_weights[i];
        if (w != 0.0) {
            mat4 bone = bones.mats[pc.meta.x + in_joints[i]];
            view_pos += w * (bone * local).xyz;
            mat4 old = bones.mats[pc.meta.y + in_joints[i]];
            before += w * (old * local);
        }
    }
    gl_Position = pc.matrix * vec4(view_pos, 1.0);
    v_before = before;
}
"#;

const MESH_FRAG_GLSL: &str = r#"#version 450
layout(set = 0, binding = 1) uniform texture2D u_depth;
layout(set = 0, binding = 2) uniform sampler u_nearest;

layout(push_constant) uniform MotionPush {
    mat4 matrix;
    uvec4 meta; // z, w = the picture's size
} pc;

layout(location = 0) in vec4 v_before;
layout(location = 0) out vec2 out_motion;

void main() {
    vec2 uv = gl_FragCoord.xy / vec2(pc.meta.zw);
    float slope = fwidth(gl_FragCoord.z);
    float depth = textureLod(sampler2D(u_depth, u_nearest), uv, 0.0).r;
    // the scene's depth may be that of one of several samples, up to half a pixel away
    if (abs(depth - gl_FragCoord.z) > slope + 2e-6 || v_before.w < 1e-4) {
        discard;
    }
    out_motion = v_before.xy / v_before.w * 0.5 + 0.5 - uv;
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct MotionPush {
    matrix: [f32; 16],
    bones: [u32; 4],
}

const BOTH_STAGES: vk::ShaderStageFlags =
    vk::ShaderStageFlags::from_raw(vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw());

/// A mesh that is not where it was.
pub(crate) struct Moved<'a> {
    pub mesh: &'a GpuMesh,
    pub projection: [f32; 16],
    pub bone_offset: u32,
    pub before_offset: u32,
}

struct Targets {
    image: SceneImage,
    framebuffer: vk::Framebuffer,
    depth_view: vk::ImageView,
    size: [u32; 2],
    depth_image: vk::Image,
}

pub(crate) struct MotionPass {
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    descriptor_set: vk::DescriptorSet,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    camera_pipeline: vk::Pipeline,
    mesh_pipeline: vk::Pipeline,
    targets: Option<Targets>,
}

impl MotionPass {
    pub unsafe fn new(device: &ash::Device) -> Result<Self, RenderError> {
        let sampler = create_clamp_sampler(device, vk::Filter::NEAREST)?;
        let binding = |number, kind, stage| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(number)
                .descriptor_type(kind)
                .descriptor_count(1)
                .stage_flags(stage)
        };
        let kinds = [
            vk::DescriptorType::STORAGE_BUFFER,
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::DescriptorType::SAMPLER,
        ];
        let bindings = [
            binding(0, kinds[0], vk::ShaderStageFlags::VERTEX),
            binding(1, kinds[1], vk::ShaderStageFlags::FRAGMENT),
            binding(2, kinds[2], vk::ShaderStageFlags::FRAGMENT),
        ];
        let set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
            None,
        )?;
        let sizes = kinds.map(|ty| vk::DescriptorPoolSize { ty, descriptor_count: 1 });
        let descriptor_pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes),
            None,
        )?;
        let set_layouts = [set_layout];
        let descriptor_set = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(descriptor_pool)
                .set_layouts(&set_layouts),
        )?[0];
        let push = [vk::PushConstantRange {
            stage_flags: BOTH_STAGES,
            offset: 0,
            size: std::mem::size_of::<MotionPush>() as u32,
        }];
        let layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&set_layouts)
                .push_constant_ranges(&push),
            None,
        )?;

        let attachments = [vk::AttachmentDescription::default()
            .format(MOTION_FORMAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            // the camera's motion is drawn over all of it
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let color = [vk::AttachmentReference {
            attachment: 0,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        }];
        let subpasses = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color)];
        let readers = vk::PipelineStageFlags::FRAGMENT_SHADER
            | vk::PipelineStageFlags::COMPUTE_SHADER
            | vk::PipelineStageFlags::TRANSFER;
        let drawn = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT;
        let dependencies = [
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                .src_stage_mask(readers | drawn)
                .dst_stage_mask(drawn)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(drawn)
                .dst_stage_mask(readers)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ),
        ];
        let render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&attachments)
                .subpasses(&subpasses)
                .dependencies(&dependencies),
            None,
        )?;

        let bindings = [vk::VertexInputBindingDescription {
            binding: 0,
            stride: shader::SKINNED_VERTEX_STRIDE,
            input_rate: vk::VertexInputRate::VERTEX,
        }];
        let attribute = |location, format, offset| vk::VertexInputAttributeDescription { location, binding: 0, format, offset };
        let attributes = [
            attribute(0, vk::Format::R32G32B32_SFLOAT, 0),
            attribute(5, vk::Format::R32G32B32A32_UINT, 52),
            attribute(6, vk::Format::R32G32B32A32_SFLOAT, 68),
        ];
        let vertices = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&bindings)
            .vertex_attribute_descriptions(&attributes);
        let camera_pipeline = create_pipeline(
            device,
            layout,
            render_pass,
            [FULLSCREEN_VERT_GLSL, CAMERA_FRAG_GLSL],
            &vk::PipelineVertexInputStateCreateInfo::default(),
        )?;
        let shaders = [MESH_VERT_GLSL, MESH_FRAG_GLSL];
        let mesh_pipeline = create_pipeline(device, layout, render_pass, shaders, &vertices)?;

        Ok(Self {
            sampler,
            set_layout,
            descriptor_pool,
            descriptor_set,
            layout,
            render_pass,
            camera_pipeline,
            mesh_pipeline,
            targets: None,
        })
    }

    /// Makes what is missing for a picture of this size with this depth. Nothing may be under way.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn ensure_targets(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        depth_image: vk::Image,
        depth_format: vk::Format,
        bones: vk::Buffer,
        size: [u32; 2],
    ) -> Result<(), RenderError> {
        // a buffer that replaced a smaller one may have the same handle
        let buffer = [vk::DescriptorBufferInfo { buffer: bones, offset: 0, range: vk::WHOLE_SIZE }];
        let set = self.descriptor_set;
        let write = |binding, kind| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding)
                .descriptor_type(kind)
        };
        let names_bones = write(0, vk::DescriptorType::STORAGE_BUFFER).buffer_info(&buffer);
        device.update_descriptor_sets(&[names_bones], &[]);
        let is_same = |t: &Targets| t.size == size && t.depth_image == depth_image;
        if self.targets.as_ref().is_some_and(is_same) {
            return Ok(());
        }
        self.drop_targets(device);
        let image = create_image_and_view(
            instance,
            physical_device,
            device,
            size[0],
            size[1],
            1,
            1,
            MOTION_FORMAT,
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageAspectFlags::COLOR,
        )?;
        let views = [image.2];
        let framebuffer = device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(self.render_pass)
                .attachments(&views)
                .width(size[0])
                .height(size[1])
                .layers(1),
            None,
        );
        let framebuffer = match framebuffer {
            Ok(framebuffer) => framebuffer,
            Err(error) => {
                destroy_scene_image(device, image);
                return Err(error.into());
            }
        };
        let depth_view = match create_depth_only_view(device, depth_image, depth_format) {
            Ok(view) => view,
            Err(error) => {
                device.destroy_framebuffer(framebuffer, None);
                destroy_scene_image(device, image);
                return Err(error);
            }
        };
        let depth = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: depth_view,
            image_layout: vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
        }];
        let sampler = [vk::DescriptorImageInfo { sampler: self.sampler, ..Default::default() }];
        let writes = [
            write(1, vk::DescriptorType::SAMPLED_IMAGE).image_info(&depth),
            write(2, vk::DescriptorType::SAMPLER).image_info(&sampler),
        ];
        device.update_descriptor_sets(&writes, &[]);
        self.targets = Some(Targets { image, framebuffer, depth_view, size, depth_image });
        Ok(())
    }

    /// The vectors are readable by shaders after this, and so is the depth.
    pub unsafe fn record(
        &self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        now_to_before: &[f32; 16],
        moved: &[Moved<'_>],
        depth_is_read_only: bool,
    ) {
        let Some(targets) = &self.targets else { return };
        if !depth_is_read_only {
            let barrier = image_barrier(
                targets.depth_image,
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
                vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                vk::AccessFlags::SHADER_READ,
                DEPTH_STENCIL_RANGE,
            );
            device.cmd_pipeline_barrier(
                commands,
                // the depth of several samples is resolved as colors are
                vk::PipelineStageFlags::LATE_FRAGMENT_TESTS
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier],
            );
        }
        let [width, height] = targets.size;
        device.cmd_begin_render_pass(
            commands,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.render_pass)
                .framebuffer(targets.framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D { width, height },
                }),
            vk::SubpassContents::INLINE,
        );
        set_fullscreen_viewport_scissor(device, commands, targets.size);
        let graphics = vk::PipelineBindPoint::GRAPHICS;
        device.cmd_bind_descriptor_sets(commands, graphics, self.layout, 0, &[self.descriptor_set], &[]);
        let push = |push: MotionPush| {
            let bytes = std::slice::from_raw_parts((&raw const push).cast::<u8>(), std::mem::size_of::<MotionPush>());
            device.cmd_push_constants(commands, self.layout, BOTH_STAGES, 0, bytes);
        };
        device.cmd_bind_pipeline(commands, graphics, self.camera_pipeline);
        push(MotionPush { matrix: *now_to_before, bones: [0, 0, width, height] });
        device.cmd_draw(commands, 3, 1, 0, 0);
        if !moved.is_empty() {
            device.cmd_bind_pipeline(commands, graphics, self.mesh_pipeline);
        }
        for draw in moved {
            push(MotionPush {
                matrix: draw.projection,
                bones: [draw.bone_offset, draw.before_offset, width, height],
            });
            device.cmd_bind_vertex_buffers(commands, 0, &[draw.mesh.vertex_buffer], &[0]);
            device.cmd_bind_index_buffer(commands, draw.mesh.index_buffer, 0, vk::IndexType::UINT32);
            device.cmd_draw_indexed(commands, draw.mesh.index_count, 1, 0, 0, 0);
        }
        device.cmd_end_render_pass(commands);
    }

    /// The image with the vectors, and its size.
    pub fn image(&self) -> Option<(vk::Image, [u32; 2])> {
        self.targets.as_ref().map(|targets| (targets.image.0, targets.size))
    }

    pub fn view(&self) -> Option<vk::ImageView> {
        self.targets.as_ref().map(|targets| targets.image.2)
    }

    pub unsafe fn memory_bytes(&self, device: &ash::Device) -> u64 {
        self.image().map_or(0, |(image, _)| device.get_image_memory_requirements(image).size)
    }

    pub unsafe fn drop_targets(&mut self, device: &ash::Device) {
        if let Some(targets) = self.targets.take() {
            device.destroy_framebuffer(targets.framebuffer, None);
            device.destroy_image_view(targets.depth_view, None);
            destroy_scene_image(device, targets.image);
        }
    }

    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        self.drop_targets(device);
        device.destroy_pipeline(self.camera_pipeline, None);
        device.destroy_pipeline(self.mesh_pipeline, None);
        device.destroy_render_pass(self.render_pass, None);
        device.destroy_pipeline_layout(self.layout, None);
        device.destroy_descriptor_pool(self.descriptor_pool, None);
        device.destroy_descriptor_set_layout(self.set_layout, None);
        device.destroy_sampler(self.sampler, None);
    }
}

/// A pipeline that draws vectors over what is there. It culls and tests nothing itself.
unsafe fn create_pipeline(
    device: &ash::Device,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    [vertex, fragment]: [&str; 2],
    vertices: &vk::PipelineVertexInputStateCreateInfo<'_>,
) -> Result<vk::Pipeline, RenderError> {
    let module = |source, stage| -> Result<vk::ShaderModule, RenderError> {
        let words = shader::compile_glsl_to_spirv(source, stage).map_err(RenderError::ShaderCompile)?;
        Ok(device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)?)
    };
    let vertex = module(vertex, naga::ShaderStage::Vertex)?;
    let fragment = match module(fragment, naga::ShaderStage::Fragment) {
        Ok(fragment) => fragment,
        Err(error) => {
            device.destroy_shader_module(vertex, None);
            return Err(error);
        }
    };
    let stage = |stage, module| {
        vk::PipelineShaderStageCreateInfo::default().stage(stage).module(module).name(c"main")
    };
    let stages = [
        stage(vk::ShaderStageFlags::VERTEX, vertex),
        stage(vk::ShaderStageFlags::FRAGMENT, fragment),
    ];
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .line_width(1.0);
    let samples = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let writes = [vk::PipelineColorBlendAttachmentState::default()
        .color_write_mask(vk::ColorComponentFlags::R | vk::ColorComponentFlags::G)];
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&writes);
    let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic);
    let info = vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(vertices)
        .input_assembly_state(&assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&samples)
        .color_blend_state(&blend)
        .dynamic_state(&dynamic)
        .layout(layout)
        .render_pass(render_pass)
        .subpass(0);
    let made = device.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None);
    device.destroy_shader_module(vertex, None);
    device.destroy_shader_module(fragment, None);
    Ok(made.map_err(|(_, error)| RenderError::Vulkan(error))?[0])
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::{ProjectionMode, Sampled, UnlitRenderer};
    use kiu_engine::geometry::*;
    use kiu_engine::identity::*;
    use kiu_engine::scene::*;
    use kiu_engine::{Battle, CameraSample, Shot};

    const SIDE: u32 = 64;
    const MIDDLE: usize = 32 * 64 + 32;
    const CORNER: usize = 6 * 64 + 6;

    fn at(x: f32) -> [f32; 12] {
        [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]
    }

    /// A wall 20 away, and a smaller square in front of it or behind, in the middle of the picture.
    #[derive(Clone, Copy)]
    pub(crate) struct Scene {
        pub tick: u64,
        /// how far to the right everything is for the camera
        pub view: f32,
        pub distance: f32,
        /// where the square is, and where it was in which picture
        pub now: f32,
        pub before: Option<(u64, f32)>,
        pub skinned: bool,
        pub alpha: f32,
        pub menu: bool,
    }

    pub(crate) const STILL: Scene = Scene {
        tick: 1,
        view: 0.0,
        distance: 10.0,
        now: 0.0,
        before: None,
        skinned: false,
        alpha: 1.0,
        menu: false,
    };

    impl Scene {
        pub(crate) fn make(self) -> (ResourceStore, SceneSnapshot) {
            let (generation, fence) = (SceneGeneration(1), GpuFenceToken(0));
            let shot = Shot { generation: 1, battle: Battle::Land };
            let mut store = ResourceStore::new();
            let mut builder = SceneSnapshotBuilder::new(generation, shot, self.tick);
            builder.set_menu(self.menu);
            let camera = CameraSample {
                shot,
                tick: self.tick,
                view: at(self.view),
                projection: [
                    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, -1.01, -2.0, 0.0, 0.0, -1.0, 0.0,
                ],
            };
            builder.set_eye_camera(Eye::Left, camera).unwrap();
            for (number, half, distance) in [(1, 40.0, 20.0), (2, 3.0, self.distance)] {
                let is_square = number == 2;
                let mesh = MeshKey { asset: AssetKey(number), part: MeshPart(0) };
                let skinned = is_square && self.skinned;
                let geometry = MeshGeometry::new(MeshGeometryDesc {
                    key: mesh,
                    version: ResourceVersion(0),
                    coordinate_space: CoordinateSpace::Local,
                    topology: Topology::Triangles,
                    positions: [[-half, -half], [half, -half], [half, half], [-half, half]]
                        .map(|[x, y]| [x, y, -distance])
                        .to_vec(),
                    normals: None,
                    uv0: None,
                    colors: None,
                    skin_weights: skinned.then(|| vec![SkinWeights { joints: [1, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] }; 4]),
                    indices: vec![0, 1, 2, 0, 2, 3],
                });
                store.upsert_mesh(generation, geometry.unwrap(), fence);
                let key = MaterialKey(number);
                let color = if is_square { [1.0, 1.0, 1.0, self.alpha] } else { [0.2, 0.2, 0.2, 1.0] };
                let mode = AlphaMode::Mask { cutoff: 0.5 };
                let material =
                    MaterialResource::new(key, ResourceVersion(0), color, None, mode, CullMode::None, true);
                store.upsert_material(generation, material.unwrap(), fence);
                let (now, before) = if is_square { (self.now, self.before) } else { (0.0, None) };
                // bones say where a skinned mesh is, and its own place nothing
                let place = |x| at(if skinned { 0.0 } else { x });
                let mut bones = |x| builder.push_bone_palette(&[at(99.0), at(x)]).unwrap();
                let skin_palette = skinned.then(|| bones(now));
                let previous_skin_palette = before.filter(|_| skinned).map(|(_, x)| bones(x));
                let draw = SceneInstanceDraw {
                    key: InstanceMeshKey { instance: InstanceId(number), mesh },
                    material: Some(key),
                    pass_kind: RenderPassKind::Opaque,
                    pass_index: 0,
                    transform: place(now),
                    motion: match before {
                        Some((previous_tick, x)) => MotionHistory::Valid { previous_tick, previous_transform: place(x) },
                        None => MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                    },
                    world_bounds: None,
                    skin_palette,
                    previous_skin_palette,
                    environment: None,
                };
                builder.push_draw(Eye::Left, draw, Some(&store)).unwrap();
            }
            (store, builder.build().unwrap())
        }

        pub(crate) fn draw(self, renderer: &mut UnlitRenderer) -> Vec<u8> {
            let (mut store, snapshot) = self.make();
            let mode = ProjectionMode::VulkanStandard;
            let made = renderer.render_eye_with_mode(&mut store, &snapshot, Eye::Left, [0.0, 0.0, 0.0, 1.0], mode, None);
            made.unwrap().rgba8
        }
    }

    /// The vectors in the middle and in a corner of the second of these pictures.
    fn vectors(samples: u32, first: Scene, second: Scene) -> Option<[[f32; 2]; 2]> {
        let mut renderer = UnlitRenderer::new(SIDE, SIDE).ok()?;
        renderer.set_anti_aliasing(samples).unwrap();
        renderer.set_motion_vectors(true);
        first.draw(&mut renderer);
        second.draw(&mut renderer);
        let vectors = renderer.read_motion_vectors().unwrap().expect("vectors");
        assert_eq!(vectors.len(), (SIDE * SIDE) as usize);
        Some([vectors[MIDDLE], vectors[CORNER]])
    }

    fn check(what: &str, first: Scene, second: Scene, [middle, corner]: [f32; 2]) {
        for samples in [1, 2] {
            let Some(got) = vectors(samples, first, second) else { return };
            for (got, x) in got.into_iter().zip([middle, corner]) {
                assert!(
                    (got[0] - x).abs() < 2e-5 && got[1].abs() < 2e-5,
                    "{what}, {samples} samples: {got:?} instead of {x}"
                );
            }
        }
    }

    #[test]
    fn a_vector_leads_to_where_a_mesh_was() {
        let next = Scene { tick: 2, ..STILL };
        // one to the right at a distance of 10 is a twentieth of the picture
        let moved = Scene { now: 1.0, before: Some((1, 0.0)), ..next };
        for skinned in [false, true] {
            let (first, moved) = (Scene { skinned, ..STILL }, Scene { skinned, ..moved });
            check("a mesh moved", first, moved, [-0.05, 0.0]);
            let still = Scene { before: Some((1, 0.0)), skinned, ..next };
            check("nothing moved", first, still, [0.0, 0.0]);
        }
    }

    #[test]
    fn a_camera_moves_what_is_near_more() {
        let next = Scene { tick: 2, view: 1.0, ..STILL };
        check("the camera moved", STILL, Scene { before: Some((1, 0.0)), ..next }, [-0.05, -0.025]);
        check("a new mesh", STILL, next, [-0.05, -0.025]);
        let along = Scene { now: -1.0, before: Some((1, 0.0)), ..next };
        check("a mesh went with the camera", STILL, along, [0.0, -0.025]);
    }

    #[test]
    fn what_is_not_seen_has_no_motion() {
        let moved = Scene { tick: 2, now: 1.0, before: Some((1, 0.0)), ..STILL };
        let hidden = |scene| Scene { distance: 21.0, ..scene };
        check("behind the wall", hidden(STILL), hidden(moved), [0.0, 0.0]);
        let faint = |scene| Scene { alpha: 0.2, ..scene };
        check("cut away", faint(STILL), faint(moved), [0.0, 0.0]);
    }

    #[test]
    fn only_the_picture_before_counts() {
        let moved = Scene { tick: 3, now: 1.0, before: Some((2, 0.0)), ..STILL };
        check("the one before was not drawn", STILL, moved, [0.0, 0.0]);
        // drawing the same picture again does not move it
        let moved = Scene { tick: 2, now: 1.0, view: 1.0, before: Some((1, 0.0)), ..STILL };
        check("the same picture again", moved, moved, [0.0, 0.0]);
    }

    #[test]
    fn there_are_none_without_a_battle_or_when_off() {
        let Ok(mut renderer) = UnlitRenderer::new(SIDE, SIDE) else { return };
        STILL.draw(&mut renderer);
        assert!(renderer.read_motion_vectors().unwrap().is_none());
        renderer.set_motion_vectors(true);
        STILL.draw(&mut renderer);
        assert!(renderer.read_motion_vectors().unwrap().is_some());
        Scene { menu: true, ..STILL }.draw(&mut renderer);
        assert!(renderer.read_motion_vectors().unwrap().is_none());
    }

    #[test]
    fn they_leave_the_picture_as_it_is() {
        for samples in [1, 2] {
            let Ok(mut renderer) = UnlitRenderer::new(SIDE, SIDE) else { return };
            renderer.set_anti_aliasing(samples).unwrap();
            let moved = Scene { tick: 2, now: 1.0, before: Some((1, 0.0)), ..STILL };
            let mut both = |renderer: &mut UnlitRenderer| [STILL.draw(renderer), moved.draw(renderer)];
            let without = both(&mut renderer);
            renderer.set_motion_vectors(true);
            assert!(without == both(&mut renderer), "{samples} samples");
        }
    }

    #[test]
    fn the_bottom_screen_does_not_end_the_motion_of_the_top_one() {
        let second = |below: bool, blur: bool| {
            let mut renderer = UnlitRenderer::new(SIDE, SIDE).ok()?;
            renderer.set_motion_blur(blur);
            STILL.draw(&mut renderer);
            if below {
                let (mut store, below) = Scene { tick: 9, menu: true, ..STILL }.make();
                let (mode, size) = (ProjectionMode::VulkanStandard, [SIDE, SIDE]);
                renderer
                    .draw_for_shaders(&mut store, &below, Eye::Left, [0.0; 4], mode, Sampled::Beside, size)
                    .unwrap();
            }
            Some(Scene { tick: 2, view: 1.0, ..STILL }.draw(&mut renderer))
        };
        let Some(alone) = second(false, true) else { return };
        assert!(Some(&alone) != second(false, false).as_ref(), "it does not blur");
        assert!(Some(&alone) == second(true, true).as_ref(), "it blurs less with a bottom screen");
    }
}
