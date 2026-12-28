//! Directional shadow mapping (depth-only skinned caster pass with CPU frustum
//! culling + screen-space 3×3 PCF shadow composite) applied between 3D draws
//! and overlays.

use ash::vk;
use kiu_engine::geometry::Aabb;

use crate::{create_image_and_view, shader, GpuMesh, RenderError, COLOR_FORMAT};

const SHADOW_DEPTH_FORMAT: vk::Format = vk::Format::D32_SFLOAT;

const SHADOW_VERT_GLSL: &str = r#"#version 450
layout(location = 0) in vec3 in_pos;
layout(location = 5) in uvec4 in_joints;
layout(location = 6) in vec4 in_weights;

layout(set = 0, binding = 0) readonly buffer Bones {
    mat4 mats[];
} bones;

layout(push_constant) uniform ShadowPush {
    mat4 light_vp;
    uvec4 meta; // x = bone_offset
} pc;

void main() {
    vec4 local = vec4(in_pos, 1.0);
    vec3 view_pos = vec3(0.0);
    for (int i = 0; i < 4; ++i) {
        float w = in_weights[i];
        if (w != 0.0) {
            mat4 bone = bones.mats[pc.meta.x + in_joints[i]];
            view_pos += w * (bone * local).xyz;
        }
    }
    gl_Position = pc.light_vp * vec4(view_pos, 1.0);
}
"#;

const FULLSCREEN_VERT_GLSL: &str = r#"#version 450
layout(location = 0) out vec2 v_uv;
void main() {
    vec2 pos = vec2((gl_VertexIndex == 1) ? 3.0 : -1.0, (gl_VertexIndex == 2) ? 3.0 : -1.0);
    v_uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const SHADOW_APPLY_FRAG_GLSL: &str = r#"#version 450
layout(set = 0, binding = 0) uniform texture2D u_depth;
layout(set = 0, binding = 3) uniform texture2D u_normal;
layout(set = 0, binding = 1) uniform texture2D u_shadow;
layout(set = 0, binding = 2) uniform sampler u_nearest;

layout(push_constant) uniform ShadowApplyPush {
    mat4 inv_proj;
    mat4 light_vp;
    vec4 light_dir; // xyz = unit dir toward sun in view space, w = shadow darkness (0..1)
    vec4 params;    // x = 1 / shadow_res, y = depth_bias, z = normal_offset, w = unused
} pc;

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 out_color;

vec3 view_pos(vec2 uv, float d) {
    vec4 clip = vec4(uv * 2.0 - 1.0, d, 1.0);
    vec4 v = pc.inv_proj * clip;
    return v.xyz / max(abs(v.w), 1e-6) * (v.w < 0.0 ? -1.0 : 1.0);
}

void main() {
    float center_d = texture(sampler2D(u_depth, u_nearest), v_uv).r;
    if (center_d >= 0.9999 || center_d <= 0.0001) {
        out_color = vec4(1.0);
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
    if (n_len > 1e-6) {
        n /= n_len;
        if (dot(n, -p) < 0.0) {
            n = -n;
        }
    } else {
        n = vec3(0.0, 0.0, 1.0);
    }

    // Offset slightly along the surface normal to prevent self-shadowing acne without peter-panning.
    float ndotl = dot(n, pc.light_dir.xyz);
    vec3 biased_p = p + n * (pc.params.z * (1.0 - 0.5 * clamp(ndotl, 0.0, 1.0)));
    vec4 lclip = pc.light_vp * vec4(biased_p, 1.0);
    vec3 lndc = lclip.xyz / max(abs(lclip.w), 1e-6);
    vec2 suv = lndc.xy * 0.5 + 0.5;
    float sz = lndc.z;

    if (suv.x <= 0.0 || suv.x >= 1.0 || suv.y <= 0.0 || suv.y >= 1.0 || sz <= 0.0 || sz >= 1.0) {
        out_color = vec4(1.0);
        return;
    }

    // Smoothly fade shadows near the outer border of the shadow box and on surfaces
    // already facing away from the sun (avoiding double-darkening PICA-shaded backsides).
    vec2 edge = min(suv, 1.0 - suv);
    float fade = smoothstep(0.0, 0.12, min(edge.x, edge.y)) * smoothstep(0.05, 0.25, ndotl);
    if (fade <= 0.001) {
        out_color = vec4(1.0);
        return;
    }
    float texel = pc.params.x;
    float bias = pc.params.y * (1.0 + (1.0 - clamp(ndotl, 0.0, 1.0)));

    float occluded = 0.0;
    for (int y = -1; y <= 1; ++y) {
        for (int x = -1; x <= 1; ++x) {
            float sd = texture(sampler2D(u_shadow, u_nearest), suv + vec2(float(x), float(y)) * texel).r;
            occluded += (sz - bias > sd) ? 1.0 : 0.0;
        }
    }
    occluded *= (1.0 / 9.0);

    float lit = 1.0 - occluded * pc.light_dir.w * fade;
    out_color = vec4(lit, lit, lit, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct ShadowPush {
    light_vp: [f32; 16],
    meta: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ShadowApplyPush {
    inv_proj: [f32; 16],
    light_vp: [f32; 16],
    light_dir: [f32; 4],
    params: [f32; 4],
}

/// One opaque mesh draw eligible to cast shadows.
pub(crate) struct ShadowCaster<'a> {
    pub mesh: &'a GpuMesh,
    pub bone_offset: u32,
}

struct ShadowMapTarget {
    resolution: u32,
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    framebuffer: vk::Framebuffer,
}

impl ShadowMapTarget {
    unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        render_pass: vk::RenderPass,
        resolution: u32,
    ) -> Result<Self, RenderError> {
        let (image, memory, view) = create_image_and_view(
            instance,
            physical_device,
            device,
            resolution,
            resolution,
            1,
            1,
            SHADOW_DEPTH_FORMAT,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            vk::ImageAspectFlags::DEPTH,
        )?;
        let attachments = [view];
        let framebuffer = match device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(render_pass)
                .attachments(&attachments)
                .width(resolution)
                .height(resolution)
                .layers(1),
            None,
        ) {
            Ok(fb) => fb,
            Err(err) => {
                device.destroy_image_view(view, None);
                device.destroy_image(image, None);
                device.free_memory(memory, None);
                return Err(RenderError::Vulkan(err));
            }
        };
        Ok(Self {
            resolution,
            image,
            memory,
            view,
            framebuffer,
        })
    }

    unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_framebuffer(self.framebuffer, None);
        device.destroy_image_view(self.view, None);
        device.destroy_image(self.image, None);
        device.free_memory(self.memory, None);
    }
}

struct ApplyTargets {
    size: [u32; 2],
    depth_only_view: vk::ImageView,
    color_framebuffer: vk::Framebuffer,
    bound_color: vk::ImageView,
    bound_depth: vk::Image,
}

impl ApplyTargets {
    unsafe fn new(
        device: &ash::Device,
        apply_render_pass: vk::RenderPass,
        color_view: vk::ImageView,
        depth_image: vk::Image,
        depth_format: vk::Format,
        size: [u32; 2],
    ) -> Result<Self, RenderError> {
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
        let attachments = [color_view];
        let color_framebuffer = match device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(apply_render_pass)
                .attachments(&attachments)
                .width(size[0])
                .height(size[1])
                .layers(1),
            None,
        ) {
            Ok(fb) => fb,
            Err(err) => {
                device.destroy_image_view(depth_only_view, None);
                return Err(RenderError::Vulkan(err));
            }
        };
        Ok(Self {
            size,
            depth_only_view,
            color_framebuffer,
            bound_color: color_view,
            bound_depth: depth_image,
        })
    }

    unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_framebuffer(self.color_framebuffer, None);
        device.destroy_image_view(self.depth_only_view, None);
    }
}

pub(crate) struct ShadowPass {
    nearest_sampler: vk::Sampler,
    depth_set_layout: vk::DescriptorSetLayout,
    apply_set_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    depth_set: vk::DescriptorSet,
    apply_set: vk::DescriptorSet,
    depth_pipeline_layout: vk::PipelineLayout,
    apply_pipeline_layout: vk::PipelineLayout,
    depth_render_pass: vk::RenderPass,
    apply_render_pass: vk::RenderPass,
    depth_pipeline: vk::Pipeline,
    apply_pipeline: vk::Pipeline,
    map: Option<ShadowMapTarget>,
    apply: Option<ApplyTargets>,
    bound_bone_buffer: vk::Buffer,
    bound_bone_bytes: usize,
}

impl ShadowPass {
    pub unsafe fn new(device: &ash::Device) -> Result<Self, RenderError> {
        let nearest_sampler = device.create_sampler(
            &vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::NEAREST)
                .min_filter(vk::Filter::NEAREST)
                .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
            None,
        )?;

        let depth_bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::VERTEX)];
        let depth_set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&depth_bindings),
            None,
        )?;

        let apply_bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(3)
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
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(2)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let apply_set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&apply_bindings),
            None,
        )?;

        let pool_sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: 1,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 3,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLER,
                descriptor_count: 1,
            },
        ];
        let descriptor_pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(2)
                .pool_sizes(&pool_sizes),
            None,
        )?;
        let set_layouts = [depth_set_layout, apply_set_layout];
        let sets = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(descriptor_pool)
                .set_layouts(&set_layouts),
        )?;
        let (depth_set, apply_set) = (sets[0], sets[1]);

        let depth_push = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::VERTEX,
            offset: 0,
            size: std::mem::size_of::<ShadowPush>() as u32,
        }];
        let depth_layouts = [depth_set_layout];
        let depth_pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&depth_layouts)
                .push_constant_ranges(&depth_push),
            None,
        )?;

        let apply_push = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::FRAGMENT,
            offset: 0,
            size: std::mem::size_of::<ShadowApplyPush>() as u32,
        }];
        let apply_layouts = [apply_set_layout];
        let apply_pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&apply_layouts)
                .push_constant_ranges(&apply_push),
            None,
        )?;

        // Depth-only shadow map render pass
        let depth_att = [vk::AttachmentDescription::default()
            .format(SHADOW_DEPTH_FORMAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL)];
        let depth_ref = vk::AttachmentReference {
            attachment: 0,
            layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
        };
        let depth_subpass = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .depth_stencil_attachment(&depth_ref)];
        let depth_deps = [vk::SubpassDependency::default()
            .src_subpass(0)
            .dst_subpass(vk::SUBPASS_EXTERNAL)
            .src_stage_mask(
                vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                    | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            )
            .dst_stage_mask(vk::PipelineStageFlags::FRAGMENT_SHADER)
            .src_access_mask(vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE)
            .dst_access_mask(vk::AccessFlags::SHADER_READ)];
        let depth_render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&depth_att)
                .subpasses(&depth_subpass)
                .dependencies(&depth_deps),
            None,
        )?;

        // Multiplicative fullscreen shadow composite render pass
        let apply_att = [vk::AttachmentDescription::default()
            .format(COLOR_FORMAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)];
        let apply_color_ref = [vk::AttachmentReference {
            attachment: 0,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        }];
        let apply_subpass = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&apply_color_ref)];
        let apply_deps = [vk::SubpassDependency::default()
            .src_subpass(0)
            .dst_subpass(vk::SUBPASS_EXTERNAL)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_stage_mask(
                vk::PipelineStageFlags::TRANSFER
                    | vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            )
            .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
            .dst_access_mask(
                vk::AccessFlags::TRANSFER_READ
                    | vk::AccessFlags::SHADER_READ
                    | vk::AccessFlags::COLOR_ATTACHMENT_READ
                    | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            )];
        let apply_render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&apply_att)
                .subpasses(&apply_subpass)
                .dependencies(&apply_deps),
            None,
        )?;

        let shadow_vert_spv =
            shader::compile_glsl_to_spirv(SHADOW_VERT_GLSL, naga::ShaderStage::Vertex)
                .map_err(RenderError::ShaderCompile)?;
        let fs_vert_spv =
            shader::compile_glsl_to_spirv(FULLSCREEN_VERT_GLSL, naga::ShaderStage::Vertex)
                .map_err(RenderError::ShaderCompile)?;
        let apply_frag_spv =
            shader::compile_glsl_to_spirv(SHADOW_APPLY_FRAG_GLSL, naga::ShaderStage::Fragment)
                .map_err(RenderError::ShaderCompile)?;

        let shadow_vert_mod = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&shadow_vert_spv),
            None,
        )?;
        let fs_vert_mod = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&fs_vert_spv),
            None,
        )?;
        let apply_frag_mod = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&apply_frag_spv),
            None,
        )?;

        let entry = c"main";
        let depth_stages = [vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(shadow_vert_mod)
            .name(entry)];
        let bindings = [vk::VertexInputBindingDescription {
            binding: 0,
            stride: shader::SKINNED_VERTEX_STRIDE,
            input_rate: vk::VertexInputRate::VERTEX,
        }];
        let attrs = [
            vk::VertexInputAttributeDescription {
                location: 0,
                binding: 0,
                format: vk::Format::R32G32B32_SFLOAT,
                offset: 0,
            },
            vk::VertexInputAttributeDescription {
                location: 5,
                binding: 0,
                format: vk::Format::R32G32B32A32_UINT,
                offset: 52,
            },
            vk::VertexInputAttributeDescription {
                location: 6,
                binding: 0,
                format: vk::Format::R32G32B32A32_SFLOAT,
                offset: 68,
            },
        ];
        let depth_vi = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&bindings)
            .vertex_attribute_descriptions(&attrs);
        let ia = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let vp = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let depth_raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .depth_bias_enable(true)
            .depth_bias_constant_factor(2.0)
            .depth_bias_slope_factor(3.0)
            .line_width(1.0);
        let msaa = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth_ds = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::LESS_OR_EQUAL);
        let dyn_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dyn_info =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dyn_states);
        let depth_pipe_info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&depth_stages)
            .vertex_input_state(&depth_vi)
            .input_assembly_state(&ia)
            .viewport_state(&vp)
            .rasterization_state(&depth_raster)
            .multisample_state(&msaa)
            .depth_stencil_state(&depth_ds)
            .dynamic_state(&dyn_info)
            .layout(depth_pipeline_layout)
            .render_pass(depth_render_pass)
            .subpass(0);
        let depth_pipeline = device
            .create_graphics_pipelines(vk::PipelineCache::null(), &[depth_pipe_info], None)
            .map_err(|(_, err)| RenderError::Vulkan(err))
            .map(|v| v[0]);

        let apply_stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(fs_vert_mod)
                .name(entry),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(apply_frag_mod)
                .name(entry),
        ];
        let empty_vi = vk::PipelineVertexInputStateCreateInfo::default();
        let apply_raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.0);
        let apply_blend = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .color_blend_op(vk::BlendOp::ADD)
            .src_color_blend_factor(vk::BlendFactor::ZERO)
            .dst_color_blend_factor(vk::BlendFactor::SRC_COLOR)
            .alpha_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ZERO)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let apply_cb =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&apply_blend);
        let apply_pipe_info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&apply_stages)
            .vertex_input_state(&empty_vi)
            .input_assembly_state(&ia)
            .viewport_state(&vp)
            .rasterization_state(&apply_raster)
            .multisample_state(&msaa)
            .color_blend_state(&apply_cb)
            .dynamic_state(&dyn_info)
            .layout(apply_pipeline_layout)
            .render_pass(apply_render_pass)
            .subpass(0);
        let apply_pipeline = device
            .create_graphics_pipelines(vk::PipelineCache::null(), &[apply_pipe_info], None)
            .map_err(|(_, err)| RenderError::Vulkan(err))
            .map(|v| v[0]);

        device.destroy_shader_module(shadow_vert_mod, None);
        device.destroy_shader_module(fs_vert_mod, None);
        device.destroy_shader_module(apply_frag_mod, None);

        Ok(Self {
            nearest_sampler,
            depth_set_layout,
            apply_set_layout,
            descriptor_pool,
            depth_set,
            apply_set,
            depth_pipeline_layout,
            apply_pipeline_layout,
            depth_render_pass,
            apply_render_pass,
            depth_pipeline: depth_pipeline?,
            apply_pipeline: apply_pipeline?,
            map: None,
            apply: None,
            bound_bone_buffer: vk::Buffer::null(),
            bound_bone_bytes: 0,
        })
    }

    pub unsafe fn drop_apply_targets(&mut self, device: &ash::Device) {
        if let Some(old) = self.apply.take() {
            old.destroy(device);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn ensure_resources(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        resolution: u32,
        bone_buffer: vk::Buffer,
        bone_bytes: usize,
        color_view: vk::ImageView,
        depth_image: vk::Image,
        normal_view: vk::ImageView,
        depth_format: vk::Format,
        size: [u32; 2],
    ) -> Result<(), RenderError> {
        let mut update_apply = false;
        if self.map.as_ref().is_none_or(|m| m.resolution != resolution) {
            if let Some(old) = self.map.take() {
                old.destroy(device);
            }
            self.map = Some(ShadowMapTarget::new(
                instance,
                physical_device,
                device,
                self.depth_render_pass,
                resolution,
            )?);
            update_apply = true;
        }
        let apply_matches = self.apply.as_ref().is_some_and(|a| {
            a.size == size && a.bound_color == color_view && a.bound_depth == depth_image
        });
        if !apply_matches {
            self.drop_apply_targets(device);
            self.apply = Some(ApplyTargets::new(
                device,
                self.apply_render_pass,
                color_view,
                depth_image,
                depth_format,
                size,
            )?);
            update_apply = true;
        }
        if self.bound_bone_buffer != bone_buffer || self.bound_bone_bytes != bone_bytes {
            let info = [vk::DescriptorBufferInfo {
                buffer: bone_buffer,
                offset: 0,
                range: bone_bytes.max(64) as vk::DeviceSize,
            }];
            let write = [vk::WriteDescriptorSet::default()
                .dst_set(self.depth_set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&info)];
            device.update_descriptor_sets(&write, &[]);
            self.bound_bone_buffer = bone_buffer;
            self.bound_bone_bytes = bone_bytes;
        }
        if update_apply {
            if let (Some(map), Some(apply)) = (&self.map, &self.apply) {
                let depth_info = [vk::DescriptorImageInfo {
                    sampler: vk::Sampler::null(),
                    image_view: apply.depth_only_view,
                    image_layout: vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
                }];
                let shadow_info = [vk::DescriptorImageInfo {
                    sampler: vk::Sampler::null(),
                    image_view: map.view,
                    image_layout: vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
                }];
                let sampler_info = [vk::DescriptorImageInfo {
                    sampler: self.nearest_sampler,
                    image_view: vk::ImageView::null(),
                    image_layout: vk::ImageLayout::UNDEFINED,
                }];
                let normal_info = [vk::DescriptorImageInfo::default()
                    .image_view(normal_view)
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
                let writes = [
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.apply_set)
                        .dst_binding(3)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&normal_info),
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.apply_set)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&depth_info),
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.apply_set)
                        .dst_binding(1)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&shadow_info),
                    vk::WriteDescriptorSet::default()
                        .dst_set(self.apply_set)
                        .dst_binding(2)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(&sampler_info),
                ];
                device.update_descriptor_sets(&writes, &[]);
            }
        }
        Ok(())
    }

    pub unsafe fn record_depth_pass(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        light_vp: &[f32; 16],
        casters: &[ShadowCaster<'_>],
    ) {
        let Some(map) = &self.map else { return };
        let clear = [vk::ClearValue {
            depth_stencil: vk::ClearDepthStencilValue {
                depth: 1.0,
                stencil: 0,
            },
        }];
        device.cmd_begin_render_pass(
            cmd,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.depth_render_pass)
                .framebuffer(map.framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D { x: 0, y: 0 },
                    extent: vk::Extent2D {
                        width: map.resolution,
                        height: map.resolution,
                    },
                })
                .clear_values(&clear),
            vk::SubpassContents::INLINE,
        );
        device.cmd_set_viewport(
            cmd,
            0,
            &[vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: map.resolution as f32,
                height: map.resolution as f32,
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
                    width: map.resolution,
                    height: map.resolution,
                },
            }],
        );
        device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.depth_pipeline);
        device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::GRAPHICS,
            self.depth_pipeline_layout,
            0,
            &[self.depth_set],
            &[],
        );
        for caster in casters {
            let push = ShadowPush {
                light_vp: *light_vp,
                meta: [caster.bone_offset, 0, 0, 0],
            };
            let bytes = std::slice::from_raw_parts(
                (&push as *const ShadowPush) as *const u8,
                std::mem::size_of::<ShadowPush>(),
            );
            device.cmd_push_constants(
                cmd,
                self.depth_pipeline_layout,
                vk::ShaderStageFlags::VERTEX,
                0,
                bytes,
            );
            device.cmd_bind_vertex_buffers(cmd, 0, &[caster.mesh.vertex_buffer], &[0]);
            device.cmd_bind_index_buffer(cmd, caster.mesh.index_buffer, 0, vk::IndexType::UINT32);
            device.cmd_draw_indexed(cmd, caster.mesh.index_count, 1, 0, 0, 0);
        }
        device.cmd_end_render_pass(cmd);
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn record_apply_pass(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        color_image: vk::Image,
        depth_image: vk::Image,
        proj_col_major: &[f32; 16],
        light_vp: &[f32; 16],
        light_dir_view: [f32; 3],
    ) {
        let (Some(map), Some(apply)) = (&self.map, &self.apply) else {
            return;
        };
        let Some(inv_proj) = crate::ao::invert_mat4(proj_col_major) else {
            return;
        };
        let barriers = [
            vk::ImageMemoryBarrier::default()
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
                }),
            vk::ImageMemoryBarrier::default()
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
                }),
        ];
        device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::LATE_FRAGMENT_TESTS
                | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::PipelineStageFlags::FRAGMENT_SHADER
                | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &barriers,
        );

        let [fw, fh] = apply.size;
        device.cmd_begin_render_pass(
            cmd,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.apply_render_pass)
                .framebuffer(apply.color_framebuffer)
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
        device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.apply_pipeline);
        device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::GRAPHICS,
            self.apply_pipeline_layout,
            0,
            &[self.apply_set],
            &[],
        );
        let normal_offset = (360.0 / map.resolution as f32 * 1.25).clamp(0.08, 0.45);
        let push = ShadowApplyPush {
            inv_proj,
            light_vp: *light_vp,
            light_dir: [light_dir_view[0], light_dir_view[1], light_dir_view[2], 0.48],
            params: [1.0 / map.resolution as f32, 0.00045, normal_offset, 0.0],
        };
        let bytes = std::slice::from_raw_parts(
            (&push as *const ShadowApplyPush) as *const u8,
            std::mem::size_of::<ShadowApplyPush>(),
        );
        device.cmd_push_constants(
            cmd,
            self.apply_pipeline_layout,
            vk::ShaderStageFlags::FRAGMENT,
            0,
            bytes,
        );
        device.cmd_draw(cmd, 3, 1, 0, 0);
        device.cmd_end_render_pass(cmd);
    }

    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        self.drop_apply_targets(device);
        if let Some(map) = self.map.take() {
            map.destroy(device);
        }
        device.destroy_pipeline(self.apply_pipeline, None);
        device.destroy_pipeline(self.depth_pipeline, None);
        device.destroy_render_pass(self.apply_render_pass, None);
        device.destroy_render_pass(self.depth_render_pass, None);
        device.destroy_pipeline_layout(self.apply_pipeline_layout, None);
        device.destroy_pipeline_layout(self.depth_pipeline_layout, None);
        device.destroy_descriptor_pool(self.descriptor_pool, None);
        device.destroy_descriptor_set_layout(self.apply_set_layout, None);
        device.destroy_descriptor_set_layout(self.depth_set_layout, None);
        device.destroy_sampler(self.nearest_sampler, None);
    }
}

fn normalize3(v: [f32; 3]) -> Option<[f32; 3]> {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-6 && len.is_finite() {
        Some([v[0] / len, v[1] / len, v[2] / len])
    } else {
        None
    }
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Builds a column-major orthographic light-view-projection matrix in camera view space
/// (Vulkan `[0, 1]` depth) with world-locked axes so turning the camera never rotates shadows.
pub(crate) fn build_light_vp(
    light_dir_view: [f32; 3],
    world_up_view: [f32; 3],
    world_north_view: [f32; 3],
    center_view: [f32; 3],
    half_extent: f32,
    depth_half: f32,
    resolution: u32,
) -> Option<[f32; 16]> {
    // light_dir_view points toward the sun; light rays travel along -light_dir_view.
    let l = normalize3(light_dir_view)?;
    let forward = [-l[0], -l[1], -l[2]];
    let up_hint = if dot3(forward, world_up_view).abs() > 0.95 {
        world_north_view
    } else {
        world_up_view
    };
    let right = normalize3(cross3(forward, up_hint))?;
    let up = cross3(right, forward);

    // Project center into light axes and snap to shadow texel grid.
    let texel = (2.0 * half_extent) / resolution.max(1) as f32;
    let cx = (dot3(right, center_view) / texel).round() * texel;
    let cy = (dot3(up, center_view) / texel).round() * texel;
    let cz = dot3(forward, center_view);

    let sx = 1.0 / half_extent;
    // Flip Y for Vulkan clip space (+Y down) so UV (0,0) matches top-left.
    let sy = -1.0 / half_extent;
    let sz = 1.0 / (2.0 * depth_half);
    let near_z = cz - depth_half;

    // Column-major: col c is [r0, r1, r2, r3]
    // x_ndc = (dot(right, p) - cx) * sx
    // y_ndc = (dot(up, p) - cy) * sy
    // z_ndc = (dot(forward, p) - near_z) * sz  in [0, 1]
    Some([
        right[0] * sx,
        up[0] * sy,
        forward[0] * sz,
        0.0,
        right[1] * sx,
        up[1] * sy,
        forward[1] * sz,
        0.0,
        right[2] * sx,
        up[2] * sy,
        forward[2] * sz,
        0.0,
        -cx * sx,
        -cy * sy,
        -near_z * sz,
        1.0,
    ])
}

/// CPU frustum cull for a rigid mesh against the orthographic shadow volume.
pub(crate) fn in_shadow_frustum(
    light_vp: &[f32; 16],
    bone_col_major: &[f32; 16],
    bounds: Aabb,
) -> bool {
    let corners = [
        [bounds.min[0], bounds.min[1], bounds.min[2]],
        [bounds.max[0], bounds.min[1], bounds.min[2]],
        [bounds.min[0], bounds.max[1], bounds.min[2]],
        [bounds.max[0], bounds.max[1], bounds.min[2]],
        [bounds.min[0], bounds.min[1], bounds.max[2]],
        [bounds.max[0], bounds.min[1], bounds.max[2]],
        [bounds.min[0], bounds.max[1], bounds.max[2]],
        [bounds.max[0], bounds.max[1], bounds.max[2]],
    ];
    let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut min_z, mut max_z) = (f32::INFINITY, f32::NEG_INFINITY);
    for c in corners {
        let vx = bone_col_major[0] * c[0]
            + bone_col_major[4] * c[1]
            + bone_col_major[8] * c[2]
            + bone_col_major[12];
        let vy = bone_col_major[1] * c[0]
            + bone_col_major[5] * c[1]
            + bone_col_major[9] * c[2]
            + bone_col_major[13];
        let vz = bone_col_major[2] * c[0]
            + bone_col_major[6] * c[1]
            + bone_col_major[10] * c[2]
            + bone_col_major[14];
        let lx = light_vp[0] * vx + light_vp[4] * vy + light_vp[8] * vz + light_vp[12];
        let ly = light_vp[1] * vx + light_vp[5] * vy + light_vp[9] * vz + light_vp[13];
        let lz = light_vp[2] * vx + light_vp[6] * vy + light_vp[10] * vz + light_vp[14];
        min_x = min_x.min(lx);
        max_x = max_x.max(lx);
        min_y = min_y.min(ly);
        max_y = max_y.max(ly);
        min_z = min_z.min(lz);
        max_z = max_z.max(lz);
    }
    max_x >= -1.0 && min_x <= 1.0 && max_y >= -1.0 && min_y <= 1.0 && max_z >= 0.0 && min_z <= 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_shaders_compile_to_spirv() {
        let sv = shader::compile_glsl_to_spirv(SHADOW_VERT_GLSL, naga::ShaderStage::Vertex)
            .expect("shadow vertex shader");
        let fv = shader::compile_glsl_to_spirv(FULLSCREEN_VERT_GLSL, naga::ShaderStage::Vertex)
            .expect("fullscreen vertex shader");
        let af = shader::compile_glsl_to_spirv(SHADOW_APPLY_FRAG_GLSL, naga::ShaderStage::Fragment)
            .expect("shadow apply fragment shader");
        assert!(!sv.is_empty() && !fv.is_empty() && !af.is_empty());
    }

    #[test]
    fn frustum_cull_accepts_inside_and_rejects_outside() {
        let light_vp = build_light_vp(
            [0.0, 1.0, 0.2],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.0, -50.0],
            100.0,
            200.0,
            1024,
        )
        .expect("valid light_vp");
        let identity = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let inside = Aabb {
            min: [-5.0, -5.0, -55.0],
            max: [5.0, 5.0, -45.0],
        };
        let far_outside = Aabb {
            min: [500.0, 500.0, -55.0],
            max: [510.0, 510.0, -45.0],
        };
        assert!(in_shadow_frustum(&light_vp, &identity, inside));
        assert!(!in_shadow_frustum(&light_vp, &identity, far_outside));
    }
}
