//! Screen-space ambient occlusion (half-res depth-based horizon AO + full-res
//! edge-aware bilateral composite) applied between 3D scene draws and overlays.

use ash::vk;

use crate::{create_image_and_view, shader, RenderError, COLOR_FORMAT};

const AO_FORMAT: vk::Format = vk::Format::R8_UNORM;

const FULLSCREEN_VERT_GLSL: &str = r#"#version 450
layout(location = 0) out vec2 v_uv;
void main() {
    vec2 pos = vec2((gl_VertexIndex == 1) ? 3.0 : -1.0, (gl_VertexIndex == 2) ? 3.0 : -1.0);
    v_uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const AO_FRAG_GLSL: &str = r#"#version 450
layout(set = 0, binding = 0) uniform texture2D u_depth;
layout(set = 0, binding = 2) uniform texture2D u_normal;
layout(set = 0, binding = 1) uniform sampler u_nearest;

layout(push_constant) uniform AoPush {
    mat4 inv_proj;
    vec4 params; // x = world radius, y = bias, z = intensity, w = max_px_radius
} pc;

layout(location = 0) in vec2 v_uv;
layout(location = 0) out float out_ao;

vec3 view_pos(vec2 uv, float d) {
    vec4 clip = vec4(uv * 2.0 - 1.0, d, 1.0);
    vec4 v = pc.inv_proj * clip;
    return v.xyz / max(abs(v.w), 1e-6) * (v.w < 0.0 ? -1.0 : 1.0);
}

// Interleaved gradient noise for per-pixel sample rotation.
float ign(vec2 p) {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

void main() {
    float center_d = texture(sampler2D(u_depth, u_nearest), v_uv).r;
    if (center_d >= 0.9999 || center_d <= 0.0001) {
        out_ao = 1.0;
        return;
    }

    vec2 depth_size = vec2(textureSize(sampler2D(u_depth, u_nearest), 0));
    vec2 inv_size = 1.0 / depth_size;

    vec3 p = view_pos(v_uv, center_d);
    float dL = texture(sampler2D(u_depth, u_nearest), v_uv - vec2(inv_size.x, 0.0)).r;
    float dR = texture(sampler2D(u_depth, u_nearest), v_uv + vec2(inv_size.x, 0.0)).r;
    float dU = texture(sampler2D(u_depth, u_nearest), v_uv - vec2(0.0, inv_size.y)).r;
    float dD = texture(sampler2D(u_depth, u_nearest), v_uv + vec2(0.0, inv_size.y)).r;

    vec3 pL = view_pos(v_uv - vec2(inv_size.x, 0.0), dL);
    vec3 pR = view_pos(v_uv + vec2(inv_size.x, 0.0), dR);
    vec3 pU = view_pos(v_uv - vec2(0.0, inv_size.y), dU);
    vec3 pD = view_pos(v_uv + vec2(0.0, inv_size.y), dD);

    vec3 dx = (abs(pR.z - p.z) < abs(p.z - pL.z)) ? (pR - p) : (p - pL);
    vec3 dy = (abs(pD.z - p.z) < abs(p.z - pU.z)) ? (pD - p) : (p - pU);
    // Mixed coverage at a silhouette can resolve normals from another surface.
    vec4 encoded = texture(sampler2D(u_normal, u_nearest), v_uv);
    vec3 smooth_n = encoded.xyz * 2.0 - 1.0;
    vec3 n = (encoded.a > 0.99 && dot(smooth_n, smooth_n) > 0.5) ? smooth_n : cross(dx, dy);
    float n_len = length(n);
    if (n_len < 1e-6) {
        out_ao = 1.0;
        return;
    }
    n /= n_len;
    if (dot(n, -p) < 0.0) {
        n = -n;
    }

    float radius = pc.params.x;
    float bias = pc.params.y;
    float intensity = pc.params.z;

    // Fade AO out smoothly at far distances so skyboxes and distant backdrops
    // never get darkened by depth-buffer quantization or facet seams.
    float view_z = max(abs(p.z), 0.1);
    const float FAR_FADE_START = 120.0;
    const float FAR_FADE_END = 350.0;
    float dist_fade = smoothstep(FAR_FADE_END, FAR_FADE_START, view_z);
    if (dist_fade <= 0.001) {
        out_ao = 1.0;
        return;
    }

    // Project a small world-space radius to screen-space UV radius.
    float proj_scale = max(length(dx), length(dy));
    float raw_px = radius / max(proj_scale, 1e-4);
    if (raw_px < 1.0) {
        out_ao = 1.0;
        return;
    }
    float px_radius = clamp(raw_px, 1.0, pc.params.w);
    // Keep screen-space radius bounded relative to distance so far geometry doesn't over-darken.
    px_radius = min(px_radius, pc.params.w * clamp(40.0 / view_z, 0.15, 1.0));
    vec2 uv_radius = px_radius * inv_size;

    float base_angle = ign(gl_FragCoord.xy) * 6.2831853;
    float jitter = fract(ign(gl_FragCoord.xy + vec2(17.0, 31.0)));

    const int DIRS = 6;
    const int STEPS = 2;
    float occ = 0.0;
    float valid = 0.0;

    for (int d = 0; d < DIRS; ++d) {
        float angle = base_angle + float(d) * (6.2831853 / float(DIRS));
        vec2 dir = vec2(cos(angle), sin(angle));
        for (int s = 1; s <= STEPS; ++s) {
            float frac = (float(s) - 0.5 + 0.5 * jitter) / float(STEPS);
            vec2 sample_uv = v_uv + dir * (uv_radius * frac);
            if (sample_uv.x < 0.0 || sample_uv.x > 1.0 || sample_uv.y < 0.0 || sample_uv.y > 1.0) {
                continue;
            }
            float sd = texture(sampler2D(u_depth, u_nearest), sample_uv).r;
            if (sd >= 0.9999) {
                valid += 1.0;
                continue;
            }
            vec3 sp = view_pos(sample_uv, sd);
            if (abs(sp.z) >= FAR_FADE_END) {
                valid += 1.0;
                continue;
            }
            vec3 diff = sp - p;
            float dist = length(diff);
            if (dist < 1e-4) {
                valid += 1.0;
                continue;
            }
            float ndotv = dot(n, diff / dist);
            float range_falloff = smoothstep(radius * 1.5, 0.0, dist);
            float horizon = max(ndotv - bias, 0.0);
            occ += horizon * range_falloff;
            valid += 1.0;
        }
    }

    float avg = (valid > 0.0) ? (occ / valid) : 0.0;
    float ao = clamp(1.0 - avg * intensity * dist_fade, 0.0, 1.0);
    out_ao = pow(ao, 1.25);
}
"#;

const COMPOSITE_FRAG_GLSL: &str = r#"#version 450
layout(set = 0, binding = 0) uniform texture2D u_ao;
layout(set = 0, binding = 1) uniform texture2D u_depth;
layout(set = 0, binding = 2) uniform sampler u_linear;
layout(set = 0, binding = 3) uniform sampler u_nearest;

layout(push_constant) uniform CompositePush {
    vec4 params; // xy = 1 / full_size, z = depth_sharpness, w = strength
} pc;

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 out_color;

void main() {
    float center_d = texture(sampler2D(u_depth, u_nearest), v_uv).r;
    if (center_d >= 0.9999 || center_d <= 0.0001) {
        out_color = vec4(1.0);
        return;
    }

    vec2 step_uv = pc.params.xy * 1.5;
    float sharpness = pc.params.z;

    float sum = 0.0;
    float wsum = 0.0;
    for (int y = -1; y <= 1; ++y) {
        for (int x = -1; x <= 1; ++x) {
            vec2 off = vec2(float(x), float(y)) * step_uv;
            vec2 uv = clamp(v_uv + off, vec2(0.0), vec2(1.0));
            float sd = texture(sampler2D(u_depth, u_nearest), uv).r;
            float ao = texture(sampler2D(u_ao, u_linear), uv).r;
            float spatial = (x == 0 && y == 0) ? 1.0 : ((x == 0 || y == 0) ? 0.6 : 0.35);
            float depth_w = exp(-abs(sd - center_d) * sharpness);
            float w = spatial * depth_w;
            sum += ao * w;
            wsum += w;
        }
    }

    float blurred = (wsum > 1e-5) ? (sum / wsum) : 1.0;
    float final_ao = mix(1.0, blurred, clamp(pc.params.w, 0.0, 2.0));
    out_color = vec4(final_ao, final_ao, final_ao, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct AoPush {
    inv_proj: [f32; 16],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CompositePush {
    params: [f32; 4],
}

struct AoTargets {
    size: [u32; 2],
    half_size: [u32; 2],
    depth_only_view: vk::ImageView,
    ao_image: vk::Image,
    ao_memory: vk::DeviceMemory,
    ao_view: vk::ImageView,
    ao_framebuffer: vk::Framebuffer,
    color_framebuffer: vk::Framebuffer,
}

impl AoTargets {
    unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        ao_render_pass: vk::RenderPass,
        composite_render_pass: vk::RenderPass,
        color_view: vk::ImageView,
        depth_image: vk::Image,
        depth_format: vk::Format,
        size: [u32; 2],
    ) -> Result<Self, RenderError> {
        let half_size = [(size[0] / 2).max(1), (size[1] / 2).max(1)];
        let depth_only_view = device.create_image_view(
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
        )?;
        let (ao_image, ao_memory, ao_view) = match create_image_and_view(
            instance,
            physical_device,
            device,
            half_size[0],
            half_size[1],
            1,
            1,
            AO_FORMAT,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            vk::ImageAspectFlags::COLOR,
        ) {
            Ok(triple) => triple,
            Err(err) => {
                device.destroy_image_view(depth_only_view, None);
                return Err(err);
            }
        };
        let ao_attachments = [ao_view];
        let ao_framebuffer = match device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(ao_render_pass)
                .attachments(&ao_attachments)
                .width(half_size[0])
                .height(half_size[1])
                .layers(1),
            None,
        ) {
            Ok(fb) => fb,
            Err(err) => {
                device.destroy_image_view(ao_view, None);
                device.destroy_image(ao_image, None);
                device.free_memory(ao_memory, None);
                device.destroy_image_view(depth_only_view, None);
                return Err(RenderError::Vulkan(err));
            }
        };
        let color_attachments = [color_view];
        let color_framebuffer = match device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(composite_render_pass)
                .attachments(&color_attachments)
                .width(size[0])
                .height(size[1])
                .layers(1),
            None,
        ) {
            Ok(fb) => fb,
            Err(err) => {
                device.destroy_framebuffer(ao_framebuffer, None);
                device.destroy_image_view(ao_view, None);
                device.destroy_image(ao_image, None);
                device.free_memory(ao_memory, None);
                device.destroy_image_view(depth_only_view, None);
                return Err(RenderError::Vulkan(err));
            }
        };
        Ok(Self {
            size,
            half_size,
            depth_only_view,
            ao_image,
            ao_memory,
            ao_view,
            ao_framebuffer,
            color_framebuffer,
        })
    }

    unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_framebuffer(self.color_framebuffer, None);
        device.destroy_framebuffer(self.ao_framebuffer, None);
        device.destroy_image_view(self.ao_view, None);
        device.destroy_image(self.ao_image, None);
        device.free_memory(self.ao_memory, None);
        device.destroy_image_view(self.depth_only_view, None);
    }
}

pub(crate) struct AoPass {
    nearest_sampler: vk::Sampler,
    linear_sampler: vk::Sampler,
    ao_set_layout: vk::DescriptorSetLayout,
    composite_set_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    ao_set: vk::DescriptorSet,
    composite_set: vk::DescriptorSet,
    ao_pipeline_layout: vk::PipelineLayout,
    composite_pipeline_layout: vk::PipelineLayout,
    ao_render_pass: vk::RenderPass,
    composite_render_pass: vk::RenderPass,
    ao_pipeline: vk::Pipeline,
    composite_pipeline: vk::Pipeline,
    targets: Option<AoTargets>,
    bound_color: vk::ImageView,
    bound_depth: vk::Image,
}

impl AoPass {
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
        let nearest_sampler = make_sampler(vk::Filter::NEAREST)?;
        let linear_sampler = make_sampler(vk::Filter::LINEAR)?;

        let ao_bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(2)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let ao_set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&ao_bindings),
            None,
        )?;

        let composite_bindings = [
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
        let composite_set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&composite_bindings),
            None,
        )?;

        let pool_sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 4,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLER,
                descriptor_count: 4,
            },
        ];
        let descriptor_pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(2)
                .pool_sizes(&pool_sizes),
            None,
        )?;
        let set_layouts = [ao_set_layout, composite_set_layout];
        let sets = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(descriptor_pool)
                .set_layouts(&set_layouts),
        )?;
        let (ao_set, composite_set) = (sets[0], sets[1]);

        let ao_push = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::FRAGMENT,
            offset: 0,
            size: std::mem::size_of::<AoPush>() as u32,
        }];
        let ao_layouts = [ao_set_layout];
        let ao_pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&ao_layouts)
                .push_constant_ranges(&ao_push),
            None,
        )?;

        let comp_push = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::FRAGMENT,
            offset: 0,
            size: std::mem::size_of::<CompositePush>() as u32,
        }];
        let comp_layouts = [composite_set_layout];
        let composite_pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&comp_layouts)
                .push_constant_ranges(&comp_push),
            None,
        )?;

        let ao_rp_att = [vk::AttachmentDescription::default()
            .format(AO_FORMAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let ao_color_ref = [vk::AttachmentReference {
            attachment: 0,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        }];
        let ao_subpass = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&ao_color_ref)];
        let ao_deps = [vk::SubpassDependency::default()
            .src_subpass(0)
            .dst_subpass(vk::SUBPASS_EXTERNAL)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_stage_mask(vk::PipelineStageFlags::FRAGMENT_SHADER)
            .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
            .dst_access_mask(vk::AccessFlags::SHADER_READ)];
        let ao_render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&ao_rp_att)
                .subpasses(&ao_subpass)
                .dependencies(&ao_deps),
            None,
        )?;

        let comp_rp_att = [vk::AttachmentDescription::default()
            .format(COLOR_FORMAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)];
        let comp_color_ref = [vk::AttachmentReference {
            attachment: 0,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        }];
        let comp_subpass = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&comp_color_ref)];
        let comp_deps = [vk::SubpassDependency::default()
            .src_subpass(0)
            .dst_subpass(vk::SUBPASS_EXTERNAL)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_stage_mask(
                vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::FRAGMENT_SHADER,
            )
            .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::SHADER_READ)];
        let composite_render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&comp_rp_att)
                .subpasses(&comp_subpass)
                .dependencies(&comp_deps),
            None,
        )?;

        let vert_spv = shader::compile_glsl_to_spirv(FULLSCREEN_VERT_GLSL, naga::ShaderStage::Vertex)
            .map_err(RenderError::ShaderCompile)?;
        let ao_spv = shader::compile_glsl_to_spirv(AO_FRAG_GLSL, naga::ShaderStage::Fragment)
            .map_err(RenderError::ShaderCompile)?;
        let comp_spv =
            shader::compile_glsl_to_spirv(COMPOSITE_FRAG_GLSL, naga::ShaderStage::Fragment)
                .map_err(RenderError::ShaderCompile)?;

        let vert_mod = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&vert_spv),
            None,
        )?;
        let ao_mod = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&ao_spv),
            None,
        )?;
        let comp_mod = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&comp_spv),
            None,
        )?;

        let make_pipeline = |frag_mod: vk::ShaderModule,
                             layout: vk::PipelineLayout,
                             render_pass: vk::RenderPass,
                             blend: vk::PipelineColorBlendAttachmentState|
         -> Result<vk::Pipeline, RenderError> {
            let entry = c"main";
            let stages = [
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(vert_mod)
                    .name(entry),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(frag_mod)
                    .name(entry),
            ];
            let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
            let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
                .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let viewport = vk::PipelineViewportStateCreateInfo::default()
                .viewport_count(1)
                .scissor_count(1);
            let raster = vk::PipelineRasterizationStateCreateInfo::default()
                .polygon_mode(vk::PolygonMode::FILL)
                .cull_mode(vk::CullModeFlags::NONE)
                .line_width(1.0);
            let multisample = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let blend_attachments = [blend];
            let color_blend = vk::PipelineColorBlendStateCreateInfo::default()
                .attachments(&blend_attachments);
            let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
            let dynamic = vk::PipelineDynamicStateCreateInfo::default()
                .dynamic_states(&dynamic_states);
            let info = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&multisample)
                .color_blend_state(&color_blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .render_pass(render_pass)
                .subpass(0);
            let pipes = device
                .create_graphics_pipelines(vk::PipelineCache::null(), &[info], None)
                .map_err(|(_, err)| RenderError::Vulkan(err))?;
            Ok(pipes[0])
        };

        let ao_blend = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(false)
            .color_write_mask(vk::ColorComponentFlags::R);
        let comp_blend = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .color_blend_op(vk::BlendOp::ADD)
            .src_color_blend_factor(vk::BlendFactor::ZERO)
            .dst_color_blend_factor(vk::BlendFactor::SRC_COLOR)
            .alpha_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ZERO)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE)
            .color_write_mask(vk::ColorComponentFlags::RGBA);

        let ao_pipeline = make_pipeline(ao_mod, ao_pipeline_layout, ao_render_pass, ao_blend);
        let composite_pipeline = make_pipeline(
            comp_mod,
            composite_pipeline_layout,
            composite_render_pass,
            comp_blend,
        );
        device.destroy_shader_module(vert_mod, None);
        device.destroy_shader_module(ao_mod, None);
        device.destroy_shader_module(comp_mod, None);

        Ok(Self {
            nearest_sampler,
            linear_sampler,
            ao_set_layout,
            composite_set_layout,
            descriptor_pool,
            ao_set,
            composite_set,
            ao_pipeline_layout,
            composite_pipeline_layout,
            ao_render_pass,
            composite_render_pass,
            ao_pipeline: ao_pipeline?,
            composite_pipeline: composite_pipeline?,
            targets: None,
            bound_color: vk::ImageView::null(),
            bound_depth: vk::Image::null(),
        })
    }

    pub unsafe fn drop_targets(&mut self, device: &ash::Device) {
        if let Some(old) = self.targets.take() {
            old.destroy(device);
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
        normal_view: vk::ImageView,
        depth_format: vk::Format,
        size: [u32; 2],
    ) -> Result<(), RenderError> {
        let matches = self
            .targets
            .as_ref()
            .is_some_and(|t| t.size == size)
            && self.bound_color == color_view
            && self.bound_depth == depth_image;
        if matches {
            return Ok(());
        }
        self.drop_targets(device);
        let targets = AoTargets::new(
            instance,
            physical_device,
            device,
            self.ao_render_pass,
            self.composite_render_pass,
            color_view,
            depth_image,
            depth_format,
            size,
        )?;
        let depth_info = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: targets.depth_only_view,
            image_layout: vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
        }];
        let ao_info = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: targets.ao_view,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }];
        let nearest_info = [vk::DescriptorImageInfo {
            sampler: self.nearest_sampler,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        }];
        let linear_info = [vk::DescriptorImageInfo {
            sampler: self.linear_sampler,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        }];
        let normal_info = [vk::DescriptorImageInfo::default()
            .image_view(normal_view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(self.ao_set)
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&normal_info),
            vk::WriteDescriptorSet::default()
                .dst_set(self.ao_set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&depth_info),
            vk::WriteDescriptorSet::default()
                .dst_set(self.ao_set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&nearest_info),
            vk::WriteDescriptorSet::default()
                .dst_set(self.composite_set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&ao_info),
            vk::WriteDescriptorSet::default()
                .dst_set(self.composite_set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&depth_info),
            vk::WriteDescriptorSet::default()
                .dst_set(self.composite_set)
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&linear_info),
            vk::WriteDescriptorSet::default()
                .dst_set(self.composite_set)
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
        proj_col_major: &[f32; 16],
        strength: f32,
        depth_already_read_only: bool,
    ) {
        let Some(targets) = &self.targets else { return };
        let Some(inv_proj) = invert_mat4(proj_col_major) else {
            return;
        };

        // Transition depth from attachment to read-only (unless already transitioned by
        // an earlier pass such as directional shadows), and color from TRANSFER_SRC_OPTIMAL
        // to COLOR_ATTACHMENT_OPTIMAL.
        let color_barrier = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
            .dst_access_mask(
                vk::AccessFlags::COLOR_ATTACHMENT_READ
                    | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            )
            .image(color_image)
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
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[color_barrier],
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
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[depth_barrier, color_barrier],
            );
        }

        // Pass 1: half-res horizon AO
        let [hw, hh] = targets.half_size;
        device.cmd_begin_render_pass(
            cmd,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.ao_render_pass)
                .framebuffer(targets.ao_framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D { x: 0, y: 0 },
                    extent: vk::Extent2D {
                        width: hw,
                        height: hh,
                    },
                }),
            vk::SubpassContents::INLINE,
        );
        device.cmd_set_viewport(
            cmd,
            0,
            &[vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: hw as f32,
                height: hh as f32,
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
                    width: hw,
                    height: hh,
                },
            }],
        );
        device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.ao_pipeline);
        device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::GRAPHICS,
            self.ao_pipeline_layout,
            0,
            &[self.ao_set],
            &[],
        );
        let ao_push = AoPush {
            inv_proj,
            params: [18.0, 0.12, 1.35, 36.0],
        };
        let ao_bytes = std::slice::from_raw_parts(
            (&ao_push as *const AoPush) as *const u8,
            std::mem::size_of::<AoPush>(),
        );
        device.cmd_push_constants(
            cmd,
            self.ao_pipeline_layout,
            vk::ShaderStageFlags::FRAGMENT,
            0,
            ao_bytes,
        );
        device.cmd_draw(cmd, 3, 1, 0, 0);
        device.cmd_end_render_pass(cmd);

        // Pass 2: full-res bilateral blur + multiplicative composite into color_image
        let [fw, fh] = targets.size;
        device.cmd_begin_render_pass(
            cmd,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.composite_render_pass)
                .framebuffer(targets.color_framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D { x: 0, y: 0 },
                    extent: vk::Extent2D {
                        width: fw,
                        height: fh,
                    },
                }),
            vk::SubpassContents::INLINE,
        );
        device.cmd_set_viewport(
            cmd,
            0,
            &[vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: fw as f32,
                height: fh as f32,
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
                    width: fw,
                    height: fh,
                },
            }],
        );
        device.cmd_bind_pipeline(
            cmd,
            vk::PipelineBindPoint::GRAPHICS,
            self.composite_pipeline,
        );
        device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::GRAPHICS,
            self.composite_pipeline_layout,
            0,
            &[self.composite_set],
            &[],
        );
        let comp_push = CompositePush {
            params: [1.0 / fw as f32, 1.0 / fh as f32, 600.0, strength],
        };
        let comp_bytes = std::slice::from_raw_parts(
            (&comp_push as *const CompositePush) as *const u8,
            std::mem::size_of::<CompositePush>(),
        );
        device.cmd_push_constants(
            cmd,
            self.composite_pipeline_layout,
            vk::ShaderStageFlags::FRAGMENT,
            0,
            comp_bytes,
        );
        device.cmd_draw(cmd, 3, 1, 0, 0);
        device.cmd_end_render_pass(cmd);
    }

    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        self.drop_targets(device);
        device.destroy_pipeline(self.composite_pipeline, None);
        device.destroy_pipeline(self.ao_pipeline, None);
        device.destroy_render_pass(self.composite_render_pass, None);
        device.destroy_render_pass(self.ao_render_pass, None);
        device.destroy_pipeline_layout(self.composite_pipeline_layout, None);
        device.destroy_pipeline_layout(self.ao_pipeline_layout, None);
        device.destroy_descriptor_pool(self.descriptor_pool, None);
        device.destroy_descriptor_set_layout(self.composite_set_layout, None);
        device.destroy_descriptor_set_layout(self.ao_set_layout, None);
        device.destroy_sampler(self.linear_sampler, None);
        device.destroy_sampler(self.nearest_sampler, None);
    }
}

/// General 4×4 matrix inverse (column-major), returning `None` if singular.
pub(crate) fn invert_mat4(m: &[f32; 16]) -> Option<[f32; 16]> {
    let mut inv = [0.0f64; 16];
    let m: [f64; 16] = m.map(f64::from);

    inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
        + m[9] * m[7] * m[14]
        + m[13] * m[6] * m[11]
        - m[13] * m[7] * m[10];
    inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
        - m[8] * m[7] * m[14]
        - m[12] * m[6] * m[11]
        + m[12] * m[7] * m[10];
    inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
        + m[8] * m[7] * m[13]
        + m[12] * m[5] * m[11]
        - m[12] * m[7] * m[9];
    inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
        - m[8] * m[6] * m[13]
        - m[12] * m[5] * m[10]
        + m[12] * m[6] * m[9];

    inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
        - m[9] * m[3] * m[14]
        - m[13] * m[2] * m[11]
        + m[13] * m[3] * m[10];
    inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
        + m[8] * m[3] * m[14]
        + m[12] * m[2] * m[11]
        - m[12] * m[3] * m[10];
    inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
        - m[8] * m[3] * m[13]
        - m[12] * m[1] * m[11]
        + m[12] * m[3] * m[9];
    inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
        + m[8] * m[2] * m[13]
        + m[12] * m[1] * m[10]
        - m[12] * m[2] * m[9];

    inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
        + m[5] * m[3] * m[14]
        + m[13] * m[2] * m[7]
        - m[13] * m[3] * m[6];
    inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
        - m[4] * m[3] * m[14]
        - m[12] * m[2] * m[7]
        + m[12] * m[3] * m[6];
    inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
        + m[4] * m[3] * m[13]
        + m[12] * m[1] * m[7]
        - m[12] * m[3] * m[5];
    inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
        - m[4] * m[2] * m[13]
        - m[12] * m[1] * m[6]
        + m[12] * m[2] * m[5];

    inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
        - m[5] * m[3] * m[10]
        - m[9] * m[2] * m[7]
        + m[9] * m[3] * m[6];
    inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
        + m[4] * m[3] * m[10]
        + m[8] * m[2] * m[7]
        - m[8] * m[3] * m[6];
    inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
        - m[4] * m[3] * m[9]
        - m[8] * m[1] * m[7]
        + m[8] * m[3] * m[5];
    inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
        + m[4] * m[2] * m[9]
        + m[8] * m[1] * m[6]
        - m[8] * m[2] * m[5];

    let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    let mut out = [0.0f32; 16];
    for i in 0..16 {
        let v = (inv[i] * inv_det) as f32;
        if !v.is_finite() {
            return None;
        }
        out[i] = v;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProjectionMode, UnlitRenderer};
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
    fn ao_shaders_compile_to_spirv() {
        let v = shader::compile_glsl_to_spirv(FULLSCREEN_VERT_GLSL, naga::ShaderStage::Vertex)
            .expect("fullscreen vertex shader");
        let a = shader::compile_glsl_to_spirv(AO_FRAG_GLSL, naga::ShaderStage::Fragment)
            .expect("ao fragment shader");
        let c = shader::compile_glsl_to_spirv(COMPOSITE_FRAG_GLSL, naga::ShaderStage::Fragment)
            .expect("composite fragment shader");
        assert!(!v.is_empty() && !a.is_empty() && !c.is_empty());
    }

    #[test]
    fn invert_mat4_round_trips_perspective() {
        let proj: [f32; 16] = [
            1.5, 0.0, 0.0, 0.0,
            0.0, 2.0, 0.0, 0.0,
            0.0, 0.0, -1.01, -1.0,
            0.0, 0.0, -0.2, 0.0,
        ];
        let inv = invert_mat4(&proj).expect("invertible perspective");
        for col in 0..4 {
            for row in 0..4 {
                let mut sum = 0.0f32;
                for k in 0..4 {
                    sum += proj[k * 4 + row] * inv[col * 4 + k];
                }
                let expected = if row == col { 1.0 } else { 0.0 };
                assert!((sum - expected).abs() < 1e-4, "({row},{col}) = {sum}");
            }
        }
    }

    #[test]
    fn ambient_occlusion_darkens_crevice_and_preserves_sky() {
        let Ok(mut renderer) = UnlitRenderer::new(64, 64) else {
            return;
        };
        let mut store = ResourceStore::new();
        let generation = SceneGeneration(1);
        let fence = GpuFenceToken(0);

        let mesh_key = MeshKey {
            asset: AssetKey(1),
            part: MeshPart(0),
        };
        // Two perpendicular white walls forming a 90-degree vertical corner facing the camera.
        let mut corner = MeshGeometryDesc {
            key: mesh_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                // Left wall receding into corner at (0, y, -40)
                [-20.0, -15.0, -20.0],
                [0.0, -15.0, -40.0],
                [0.0, 15.0, -40.0],
                [-20.0, 15.0, -20.0],
                // Right wall rising from corner at (0, y, -40)
                [0.0, -15.0, -40.0],
                [20.0, -15.0, -20.0],
                [20.0, 15.0, -20.0],
                [0.0, 15.0, -40.0],
            ],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
        };
        let mesh = MeshGeometry::new(corner.clone()).unwrap();
        store.upsert_mesh(generation, mesh, fence);

        let mut mat = MaterialResource::new(
            MaterialKey(1),
            ResourceVersion(0),
            [1.0, 1.0, 1.0, 1.0],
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
        let mut builder = SceneSnapshotBuilder::new(generation, shot, 1);
        let camera = CameraSample {
            shot,
            tick: 1,
            view: [
                1.0, 0.0, 0.0, 0.0,
                0.0, 1.0, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0,
            ],
            projection: [
                1.5, 0.0, 0.0, 0.0,
                0.0, 1.5, 0.0, 0.0,
                0.0, 0.0, -1.01, -2.0,
                0.0, 0.0, -1.0, 0.0,
            ],
        };
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        builder
            .push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(1),
                        mesh: mesh_key,
                    },
                    material: Some(MaterialKey(1)),
                    pass_kind: RenderPassKind::Opaque,
                    pass_index: 0,
                    transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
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
        let sky = [0.2, 0.4, 0.8, 1.0];

        renderer.set_ambient_occlusion(0.0);
        let without = renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                sky,
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();

        renderer.set_ambient_occlusion(1.0);
        let with_ao = renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                sky,
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();

        // Sky pixel near top edge must be unchanged.
        assert_eq!(with_ao.pixel(32, 1), without.pixel(32, 1));
        // Crevice at center (32, 32) should be darker with AO enabled.
        let flat_luma = without.pixel(32, 32)[0];
        let ao_luma = with_ao.pixel(32, 32)[0];
        assert!(
            ao_luma < flat_luma,
            "expected crevice to darken: without={flat_luma}, with_ao={ao_luma}"
        );

        // Same depth and material, but normals turn continuously across the
        // crease. Changing just this stream must affect AO after both resolves.
        let mut render = |samples, normals| {
            renderer.set_anti_aliasing(samples).unwrap();
            corner.normals = normals;
            let mesh = MeshGeometry::new(corner.clone()).unwrap();
            store.upsert_mesh(generation, mesh, renderer.last_fence());
            renderer.render_eye_with_mode(
                &mut store, &snapshot, Eye::Left, sky, ProjectionMode::VulkanStandard, None,
            ).unwrap()
        };
        for samples in [1, 4, 1] {
            let fallback = render(samples, None);
            let zero = render(samples, Some(vec![[0.0; 3]; 8]));
            assert_eq!(fallback.rgba8, zero.rgba8);
            let smooth = render(samples, Some(vec![
                [0.7, 0.0, 0.7], [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], [0.7, 0.0, 0.7],
                [0.0, 0.0, 1.0], [-0.7, 0.0, 0.7], [-0.7, 0.0, 0.7], [0.0, 0.0, 1.0],
            ]));
            assert_eq!(smooth.pixel(32, 1), without.pixel(32, 1));
            assert!((26..38).any(|x| smooth.pixel(x, 32) != fallback.pixel(x, 32)),
                "AO ignored the authored normals with {samples} requested samples");
        }
    }

    #[test]
    fn ambient_occlusion_skips_distant_skybox_geometry() {
        let Ok(mut renderer) = UnlitRenderer::new(64, 64) else {
            return;
        };
        let mut store = ResourceStore::new();
        let generation = SceneGeneration(1);
        let fence = GpuFenceToken(0);

        let mesh_key = MeshKey {
            asset: AssetKey(2),
            part: MeshPart(0),
        };
        // Large 90-degree vertical skybox corner far from the camera (z = -500..-800),
        // well inside the far clip plane (10000) so depth < 0.9999.
        let mesh = MeshGeometry::new(MeshGeometryDesc {
            key: mesh_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-600.0, -500.0, -500.0],
                [0.0, -500.0, -800.0],
                [0.0, 500.0, -800.0],
                [-600.0, 500.0, -500.0],
                [0.0, -500.0, -800.0],
                [600.0, -500.0, -500.0],
                [600.0, 500.0, -500.0],
                [0.0, 500.0, -800.0],
            ],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
        })
        .unwrap();
        store.upsert_mesh(generation, mesh, fence);

        let mut mat = MaterialResource::new(
            MaterialKey(2),
            ResourceVersion(0),
            [1.0, 1.0, 1.0, 1.0],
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
            battle: Battle::Air,
        };
        let mut builder = SceneSnapshotBuilder::new(generation, shot, 1);
        let near = 2.0f32;
        let far = 10_000.0f32;
        let camera = CameraSample {
            shot,
            tick: 1,
            view: [
                1.0, 0.0, 0.0, 0.0,
                0.0, 1.0, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0,
            ],
            projection: [
                1.5, 0.0, 0.0, 0.0,
                0.0, 1.5, 0.0, 0.0,
                0.0, 0.0, -(far + near) / (far - near), -(2.0 * far * near) / (far - near),
                0.0, 0.0, -1.0, 0.0,
            ],
        };
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        builder
            .push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(2),
                        mesh: mesh_key,
                    },
                    material: Some(MaterialKey(2)),
                    pass_kind: RenderPassKind::Opaque,
                    pass_index: 0,
                    transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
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
        let sky = [0.2, 0.4, 0.8, 1.0];

        renderer.set_ambient_occlusion(0.0);
        let without = renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                sky,
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();

        renderer.set_ambient_occlusion(1.5);
        let with_ao = renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                sky,
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();

        assert_eq!(with_ao.pixel(32, 32), without.pixel(32, 32));
        assert_eq!(with_ao.pixel(16, 32), without.pixel(16, 32));
    }
}
