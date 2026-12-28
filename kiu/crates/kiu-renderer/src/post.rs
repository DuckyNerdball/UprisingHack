//! Post-processing pass for optional camera-velocity motion blur, radial
//! chromatic aberration, and animated photographic film grain.
//!
//! Runs on the 3D scene buffer after translucent draws and game filters
//! (bloom/flare) and before 2D HUD overlays so menus, reticles, and text stay
//! sharp.

use ash::vk;

use crate::{create_image_and_view, shader, RenderError, COLOR_FORMAT};

const FULLSCREEN_VERT_GLSL: &str = r#"#version 450
layout(location = 0) out vec2 v_uv;
void main() {
    vec2 pos = vec2((gl_VertexIndex == 1) ? 3.0 : -1.0, (gl_VertexIndex == 2) ? 3.0 : -1.0);
    v_uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const POST_FRAG_GLSL: &str = r#"#version 450
layout(set = 0, binding = 0) uniform texture2D u_color;
layout(set = 0, binding = 1) uniform texture2D u_depth;
layout(set = 0, binding = 2) uniform sampler u_linear;
layout(set = 0, binding = 3) uniform sampler u_nearest;

layout(push_constant) uniform PostPush {
    // Maps current Vulkan clip-space (x, y in [-1, 1], z in [0, 1], w = 1)
    // to the previous frame's clip-space for camera-velocity motion blur.
    mat4 curr_to_prev;
    // x = motion blur shutter scale (0 = off)
    // y = chromatic aberration radial strength (0 = off)
    // z = film grain strength (0 = off)
    // w = animated frame seed
    vec4 params;
} pc;

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 out_color;

// Interleaved gradient noise (Jimenez 2014).
float ign(vec2 p) {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

vec3 sample_rgb(vec2 uv, vec2 ca_shift, bool use_ca) {
    if (!use_ca) {
        return texture(sampler2D(u_color, u_linear), clamp(uv, 0.0, 1.0)).rgb;
    }
    float r = texture(sampler2D(u_color, u_linear), clamp(uv + ca_shift, 0.0, 1.0)).r;
    float g = texture(sampler2D(u_color, u_linear), clamp(uv, 0.0, 1.0)).g;
    float b = texture(sampler2D(u_color, u_linear), clamp(uv - ca_shift, 0.0, 1.0)).b;
    return vec3(r, g, b);
}

void main() {
    float mb_strength = pc.params.x;
    float ca_strength = pc.params.y;
    float grain_strength = pc.params.z;
    float frame_seed = pc.params.w;

    vec2 centered = v_uv - vec2(0.5);
    float dist2 = dot(centered, centered);
    bool use_ca = ca_strength > 0.00001;
    vec2 ca_shift = centered * dist2 * ca_strength;

    vec4 base_sample = texture(sampler2D(u_color, u_linear), v_uv);
    vec3 color = sample_rgb(v_uv, ca_shift, use_ca);

    if (mb_strength > 0.0001) {
        float depth = texture(sampler2D(u_depth, u_nearest), v_uv).r;
        vec4 curr_clip = vec4(v_uv * 2.0 - 1.0, depth, 1.0);
        vec4 prev_clip = pc.curr_to_prev * curr_clip;
        if (prev_clip.w > 1e-4) {
            vec2 prev_uv = (prev_clip.xy / prev_clip.w) * 0.5 + 0.5;
            vec2 vel = (v_uv - prev_uv) * mb_strength;
            float speed = length(vel);
            if (speed > 0.0005) {
                const float MAX_BLUR_UV = 0.025;
                if (speed > MAX_BLUR_UV) {
                    vel *= MAX_BLUR_UV / speed;
                }
                const int SAMPLES = 9;
                float jitter = ign(gl_FragCoord.xy + vec2(frame_seed * 13.37, frame_seed * 7.91)) - 0.5;
                vec3 accum = vec3(0.0);
                float weight_sum = 0.0;
                for (int i = 0; i < SAMPLES; ++i) {
                    float t = ((float(i) + 0.5 + jitter) / float(SAMPLES)) - 0.5;
                    vec2 sample_uv = clamp(v_uv + vel * t, 0.0, 1.0);
                    float sd = texture(sampler2D(u_depth, u_nearest), sample_uv).r;
                    // Soft depth-aware weight reduces foreground silhouettes bleeding into far sky.
                    float depth_diff = max(sd - depth, 0.0);
                    float w = 1.0 - smoothstep(0.002, 0.015, depth_diff) * 0.65;
                    accum += sample_rgb(sample_uv, ca_shift, use_ca) * w;
                    weight_sum += w;
                }
                color = accum / max(weight_sum, 1e-4);
            }
        }
    }

    if (grain_strength > 0.0001) {
        vec2 seed_a = gl_FragCoord.xy + vec2(frame_seed * 19.73, frame_seed * 31.17);
        vec2 seed_b = gl_FragCoord.xy + vec2(frame_seed * 43.11 + 17.0, frame_seed * 11.29 + 53.0);
        // Triangular distribution in [-1, 1] for smooth photographic grain.
        float noise = ign(seed_a) - ign(seed_b);
        float lum = dot(color, vec3(0.299, 0.587, 0.114));
        // Stronger in midtones/shadows, gently rolled off in bright highlights.
        float response = 1.0 - smoothstep(0.55, 1.0, lum) * 0.55;
        color = clamp(color + vec3(noise * grain_strength * response), 0.0, 1.0);
    }

    out_color = vec4(color, base_sample.a);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct PostPush {
    curr_to_prev: [f32; 16],
    params: [f32; 4],
}

/// Default strengths when each toggle is enabled.
pub(crate) const MOTION_BLUR_STRENGTH: f32 = 0.32;
pub(crate) const CHROMATIC_ABERRATION_STRENGTH: f32 = 0.012;
pub(crate) const FILM_GRAIN_STRENGTH: f32 = 0.04;

struct PostTargets {
    size: [u32; 2],
    src_image: vk::Image,
    src_memory: vk::DeviceMemory,
    src_view: vk::ImageView,
    depth_only_view: vk::ImageView,
    color_framebuffer: vk::Framebuffer,
}

impl PostTargets {
    #[allow(clippy::too_many_arguments)]
    unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        render_pass: vk::RenderPass,
        color_view: vk::ImageView,
        depth_image: vk::Image,
        depth_format: vk::Format,
        size: [u32; 2],
    ) -> Result<Self, RenderError> {
        let (src_image, src_memory, src_view) = create_image_and_view(
            instance,
            physical_device,
            device,
            size[0],
            size[1],
            1,
            1,
            COLOR_FORMAT,
            vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
            vk::ImageAspectFlags::COLOR,
        )?;

        let depth_only_view = match device.create_image_view(
            &vk::ImageViewCreateInfo::default()
                .image(depth_image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(depth_format)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::DEPTH,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                }),
            None,
        ) {
            Ok(v) => v,
            Err(err) => {
                device.destroy_image_view(src_view, None);
                device.destroy_image(src_image, None);
                device.free_memory(src_memory, None);
                return Err(RenderError::Vulkan(err));
            }
        };

        let color_att = [color_view];
        let color_framebuffer = match device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(render_pass)
                .attachments(&color_att)
                .width(size[0])
                .height(size[1])
                .layers(1),
            None,
        ) {
            Ok(fb) => fb,
            Err(err) => {
                device.destroy_image_view(depth_only_view, None);
                device.destroy_image_view(src_view, None);
                device.destroy_image(src_image, None);
                device.free_memory(src_memory, None);
                return Err(RenderError::Vulkan(err));
            }
        };

        Ok(Self {
            size,
            src_image,
            src_memory,
            src_view,
            depth_only_view,
            color_framebuffer,
        })
    }

    unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_framebuffer(self.color_framebuffer, None);
        device.destroy_image_view(self.depth_only_view, None);
        device.destroy_image_view(self.src_view, None);
        device.destroy_image(self.src_image, None);
        device.free_memory(self.src_memory, None);
    }
}

pub(crate) struct PostPass {
    linear_sampler: vk::Sampler,
    nearest_sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    descriptor_set: vk::DescriptorSet,
    pipeline_layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    pipeline: vk::Pipeline,
    targets: Option<PostTargets>,
    bound_color: vk::ImageView,
    bound_depth: vk::Image,
}

impl PostPass {
    pub unsafe fn new(device: &ash::Device) -> Result<Self, RenderError> {
        let make_sampler = |filter: vk::Filter| -> Result<vk::Sampler, RenderError> {
            Ok(device.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(filter)
                    .min_filter(filter)
                    .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?)
        };
        let linear_sampler = make_sampler(vk::Filter::LINEAR)?;
        let nearest_sampler = make_sampler(vk::Filter::NEAREST)?;

        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(2)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(3)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
            None,
        )?;

        let pool_sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 2,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLER,
                descriptor_count: 2,
            },
        ];
        let descriptor_pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&pool_sizes),
            None,
        )?;
        let set_layouts = [set_layout];
        let descriptor_set = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(descriptor_pool)
                .set_layouts(&set_layouts),
        )?[0];

        let push = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::FRAGMENT,
            offset: 0,
            size: std::mem::size_of::<PostPush>() as u32,
        }];
        let pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&set_layouts)
                .push_constant_ranges(&push),
            None,
        )?;

        let rp_att = [vk::AttachmentDescription::default()
            .format(COLOR_FORMAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)];
        let color_ref = [vk::AttachmentReference {
            attachment: 0,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        }];
        let subpass = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color_ref)];
        let deps = [vk::SubpassDependency::default()
            .src_subpass(0)
            .dst_subpass(vk::SUBPASS_EXTERNAL)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_stage_mask(
                vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::FRAGMENT_SHADER,
            )
            .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::SHADER_READ)];
        let render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&rp_att)
                .subpasses(&subpass)
                .dependencies(&deps),
            None,
        )?;

        let vert_spv = shader::compile_glsl_to_spirv(FULLSCREEN_VERT_GLSL, naga::ShaderStage::Vertex)
            .map_err(RenderError::ShaderCompile)?;
        let frag_spv = shader::compile_glsl_to_spirv(POST_FRAG_GLSL, naga::ShaderStage::Fragment)
            .map_err(RenderError::ShaderCompile)?;
        let vert_module = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&vert_spv),
            None,
        )?;
        let frag_module = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&frag_spv),
            None,
        )?;

        let entry = c"main";
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert_module)
                .name(entry),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag_module)
                .name(entry),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterizer = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blend_att = [vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_att);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_state =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);

        let pipeline_info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&rasterizer)
            .multisample_state(&multisample)
            .color_blend_state(&color_blend)
            .dynamic_state(&dynamic_state)
            .layout(pipeline_layout)
            .render_pass(render_pass)
            .subpass(0);

        let pipeline = device
            .create_graphics_pipelines(vk::PipelineCache::null(), &[pipeline_info], None)
            .map_err(|(_, err)| RenderError::Vulkan(err))?[0];

        device.destroy_shader_module(vert_module, None);
        device.destroy_shader_module(frag_module, None);

        Ok(Self {
            linear_sampler,
            nearest_sampler,
            set_layout,
            descriptor_pool,
            descriptor_set,
            pipeline_layout,
            render_pass,
            pipeline,
            targets: None,
            bound_color: vk::ImageView::null(),
            bound_depth: vk::Image::null(),
        })
    }

    pub unsafe fn drop_targets(&mut self, device: &ash::Device) {
        if let Some(targets) = self.targets.take() {
            targets.destroy(device);
        }
        self.bound_color = vk::ImageView::null();
        self.bound_depth = vk::Image::null();
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn ensure_targets(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        color_view: vk::ImageView,
        depth_image: vk::Image,
        depth_format: vk::Format,
        size: [u32; 2],
    ) -> Result<(), RenderError> {
        let matches = self.targets.as_ref().is_some_and(|t| t.size == size)
            && self.bound_color == color_view
            && self.bound_depth == depth_image;
        if matches {
            return Ok(());
        }
        self.drop_targets(device);
        let targets = PostTargets::new(
            instance,
            physical_device,
            device,
            self.render_pass,
            color_view,
            depth_image,
            depth_format,
            size,
        )?;
        let src_info = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: targets.src_view,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }];
        let depth_info = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: targets.depth_only_view,
            image_layout: vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
        }];
        let linear_info = [vk::DescriptorImageInfo {
            sampler: self.linear_sampler,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        }];
        let nearest_info = [vk::DescriptorImageInfo {
            sampler: self.nearest_sampler,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        }];
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(self.descriptor_set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&src_info),
            vk::WriteDescriptorSet::default()
                .dst_set(self.descriptor_set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&depth_info),
            vk::WriteDescriptorSet::default()
                .dst_set(self.descriptor_set)
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&linear_info),
            vk::WriteDescriptorSet::default()
                .dst_set(self.descriptor_set)
                .dst_binding(3)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&nearest_info),
        ];
        device.update_descriptor_sets(&writes, &[]);
        self.targets = Some(targets);
        self.bound_color = color_view;
        self.bound_depth = depth_image;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn record(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        color_image: vk::Image,
        depth_image: vk::Image,
        curr_to_prev_col_major: &[f32; 16],
        motion_blur: f32,
        chromatic_aberration: f32,
        film_grain: f32,
        frame_seed: f32,
        depth_already_read_only: bool,
    ) {
        let Some(targets) = &self.targets else { return };
        let [w, h] = targets.size;

        // 1. Prepare src_image for copy destination, and ensure depth is readable.
        let src_to_dst = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .src_access_mask(vk::AccessFlags::empty())
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .image(targets.src_image)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            });
        if depth_already_read_only {
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[src_to_dst],
            );
        } else {
            let depth_barrier = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
                .new_layout(vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL)
                .src_access_mask(vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ)
                .image(depth_image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                });
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::LATE_FRAGMENT_TESTS
                    | vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[src_to_dst, depth_barrier],
            );
        }

        // 2. Copy current color_image (TRANSFER_SRC_OPTIMAL) into src_image.
        let region = vk::ImageCopy::default()
            .src_subresource(vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            })
            .dst_subresource(vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            })
            .extent(vk::Extent3D {
                width: w,
                height: h,
                depth: 1,
            });
        device.cmd_copy_image(
            cmd,
            color_image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            targets.src_image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[region],
        );

        // 3. Transition src_image -> SHADER_READ_ONLY_OPTIMAL, color_image -> COLOR_ATTACHMENT_OPTIMAL.
        let src_to_read = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::SHADER_READ)
            .image(targets.src_image)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            });
        let color_to_att = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .src_access_mask(vk::AccessFlags::TRANSFER_READ)
            .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
            .image(color_image)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            });
        device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::FRAGMENT_SHADER
                | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[src_to_read, color_to_att],
        );

        // 4. Fullscreen post-process render pass back into color_image (ends in TRANSFER_SRC_OPTIMAL).
        let rp_begin = vk::RenderPassBeginInfo::default()
            .render_pass(self.render_pass)
            .framebuffer(targets.color_framebuffer)
            .render_area(vk::Rect2D {
                offset: vk::Offset2D { x: 0, y: 0 },
                extent: vk::Extent2D {
                    width: w,
                    height: h,
                },
            });
        device.cmd_begin_render_pass(cmd, &rp_begin, vk::SubpassContents::INLINE);
        device.cmd_set_viewport(
            cmd,
            0,
            &[vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: w as f32,
                height: h as f32,
                min_depth: 0.0,
                max_depth: 1.0,
            }],
        );
        device.cmd_set_scissor(
            cmd,
            0,
            &[vk::Rect2D {
                offset: vk::Offset2D { x: 0, y: 0 },
                extent: vk::Extent2D {
                    width: w,
                    height: h,
                },
            }],
        );
        device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
        device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::GRAPHICS,
            self.pipeline_layout,
            0,
            &[self.descriptor_set],
            &[],
        );
        let push = PostPush {
            curr_to_prev: *curr_to_prev_col_major,
            params: [motion_blur, chromatic_aberration, film_grain, frame_seed],
        };
        let push_bytes = std::slice::from_raw_parts(
            (&push as *const PostPush) as *const u8,
            std::mem::size_of::<PostPush>(),
        );
        device.cmd_push_constants(
            cmd,
            self.pipeline_layout,
            vk::ShaderStageFlags::FRAGMENT,
            0,
            push_bytes,
        );
        device.cmd_draw(cmd, 3, 1, 0, 0);
        device.cmd_end_render_pass(cmd);
    }

    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        self.drop_targets(device);
        device.destroy_pipeline(self.pipeline, None);
        device.destroy_render_pass(self.render_pass, None);
        device.destroy_pipeline_layout(self.pipeline_layout, None);
        device.destroy_descriptor_pool(self.descriptor_pool, None);
        device.destroy_descriptor_set_layout(self.set_layout, None);
        device.destroy_sampler(self.linear_sampler, None);
        device.destroy_sampler(self.nearest_sampler, None);
    }
}

/// Multiplies a row-major 4x4 projection matrix by a row-major 3x4 view matrix
/// (with implicit `[0, 0, 0, 1]` fourth row) in `f64` precision.
pub(crate) fn mul_proj_view_f64(proj: &[f32; 16], view3x4: &[f32; 12]) -> [f64; 16] {
    let view = [
        view3x4[0], view3x4[1], view3x4[2], view3x4[3],
        view3x4[4], view3x4[5], view3x4[6], view3x4[7],
        view3x4[8], view3x4[9], view3x4[10], view3x4[11],
        0.0, 0.0, 0.0, 1.0,
    ];
    let mut out = [0.0f64; 16];
    for r in 0..4 {
        for c in 0..4 {
            let mut sum = 0.0f64;
            for k in 0..4 {
                sum += f64::from(proj[r * 4 + k]) * f64::from(view[k * 4 + c]);
            }
            out[r * 4 + c] = sum;
        }
    }
    out
}

/// Computes the column-major `curr_clip_to_prev_clip = prev_vp * inv(curr_vp)` matrix
/// in `f64` precision, returning `None` if `curr_vp` is singular.
pub(crate) fn curr_to_prev_clip_col_major(
    curr_vp_row_major: &[f64; 16],
    prev_vp_row_major: &[f64; 16],
) -> Option<[f32; 16]> {
    let inv_curr = invert_row_major_f64(curr_vp_row_major)?;
    let mut prod = [0.0f64; 16];
    for r in 0..4 {
        for c in 0..4 {
            let mut sum = 0.0f64;
            for k in 0..4 {
                sum += prev_vp_row_major[r * 4 + k] * inv_curr[k * 4 + c];
            }
            prod[r * 4 + c] = sum;
        }
    }
    // Transpose row-major to GLSL column-major.
    let mut col = [0.0f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            let v = prod[r * 4 + c];
            if !v.is_finite() {
                return None;
            }
            col[c * 4 + r] = v as f32;
        }
    }
    Some(col)
}

fn invert_row_major_f64(m: &[f64; 16]) -> Option<[f64; 16]> {
    let mut aug = [[0.0f64; 8]; 4];
    for r in 0..4 {
        for c in 0..4 {
            aug[r][c] = m[r * 4 + c];
        }
        aug[r][4 + r] = 1.0;
    }
    for col in 0..4 {
        let mut pivot = col;
        let mut best = aug[col][col].abs();
        for (row, rdata) in aug.iter().enumerate().skip(col + 1) {
            let v = rdata[col].abs();
            if v > best {
                best = v;
                pivot = row;
            }
        }
        if best < 1e-12 {
            return None;
        }
        if pivot != col {
            aug.swap(col, pivot);
        }
        let diag = aug[col][col];
        for v in &mut aug[col] {
            *v /= diag;
        }
        for row in 0..4 {
            if row == col {
                continue;
            }
            let factor = aug[row][col];
            if factor != 0.0 {
                for k in 0..8 {
                    aug[row][k] -= factor * aug[col][k];
                }
            }
        }
    }
    let mut inv = [0.0f64; 16];
    for r in 0..4 {
        for c in 0..4 {
            inv[r * 4 + c] = aug[r][4 + c];
        }
    }
    Some(inv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_shaders_compile_to_spirv() {
        shader::compile_glsl_to_spirv(FULLSCREEN_VERT_GLSL, naga::ShaderStage::Vertex)
            .expect("post vertex shader should compile");
        shader::compile_glsl_to_spirv(POST_FRAG_GLSL, naga::ShaderStage::Fragment)
            .expect("post fragment shader should compile");
    }

    #[test]
    fn identical_cameras_produce_identity_reprojection() {
        let vp = [
            1.5, 0.0, 0.0, 0.0,
            0.0, -2.0, 0.0, 0.0,
            0.0, 0.0, -1.01, -0.2,
            0.0, 0.0, -1.0, 0.0,
        ];
        let m = curr_to_prev_clip_col_major(&vp, &vp).expect("invertible");
        for r in 0..4 {
            for c in 0..4 {
                let expected = if r == c { 1.0 } else { 0.0 };
                assert!(
                    (m[c * 4 + r] - expected).abs() < 1e-5,
                    "entry ({r},{c}) = {}, expected {expected}",
                    m[c * 4 + r]
                );
            }
        }
    }
}
