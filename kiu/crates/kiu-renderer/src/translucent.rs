//! Secondary scene render pass (`LOAD` color and depth) that draws translucent
//! geometry and particles over the resolved opaque color and depth buffers
//! after screen-space shadow, RT, and AO compositing.
//!
//! When MSAA is active (`samples > 1`), seeds the MSAA color buffer from the
//! composited 1x image via a fullscreen copy pass, tests against the preserved
//! MSAA depth buffer, and resolves back to `color_image`.

use ash::vk;

use crate::pass_util::{create_clamp_sampler, image_barrier, COLOR_RANGE};
use crate::{create_image_and_view, shader, RenderError, Smooth, COLOR_FORMAT};

const TRANSLUCENT_SEED_VERT_GLSL: &str = r#"#version 450
void main() {
    vec2 pos = vec2((gl_VertexIndex == 1) ? 3.0 : -1.0, (gl_VertexIndex == 2) ? 3.0 : -1.0);
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const TRANSLUCENT_SEED_FRAG_GLSL: &str = r#"#version 450
layout(set = 0, binding = 0) uniform texture2D u_prev;
layout(set = 0, binding = 1) uniform sampler u_nearest;
layout(location = 0) out vec4 out_color;
void main() {
    out_color = texelFetch(sampler2D(u_prev, u_nearest), ivec2(gl_FragCoord.xy), 0);
}
"#;

struct TranslucentMsaaSeed {
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    sampler: vk::Sampler,
    copy_image: vk::Image,
    copy_memory: vk::DeviceMemory,
    copy_view: vk::ImageView,
    copy_size: [u32; 2],
}

pub(crate) struct TranslucentPass {
    pub(crate) samples: vk::SampleCountFlags,
    pub(crate) render_pass: vk::RenderPass,
    framebuffer: Option<(vk::Framebuffer, vk::ImageView, vk::ImageView, vk::ImageView)>,
    seed: Option<TranslucentMsaaSeed>,
}

impl TranslucentPass {
    pub(crate) unsafe fn new(
        device: &ash::Device,
        depth_format: vk::Format,
        samples: vk::SampleCountFlags,
    ) -> Result<Self, RenderError> {
        if samples == vk::SampleCountFlags::TYPE_1 {
            let attachments = [
                vk::AttachmentDescription::default()
                    .format(COLOR_FORMAT)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .load_op(vk::AttachmentLoadOp::LOAD)
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
                    .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
                    .initial_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                    .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
                vk::AttachmentDescription::default()
                    .format(depth_format)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .load_op(vk::AttachmentLoadOp::LOAD)
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .stencil_load_op(vk::AttachmentLoadOp::LOAD)
                    .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
                    .initial_layout(vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL)
                    .final_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL),
            ];
            let color_ref = [vk::AttachmentReference {
                attachment: 0,
                layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            }];
            let depth_ref = vk::AttachmentReference {
                attachment: 1,
                layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            };
            let subpasses = [vk::SubpassDescription::default()
                .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
                .color_attachments(&color_ref)
                .depth_stencil_attachment(&depth_ref)];
            let deps = [
                vk::SubpassDependency::default()
                    .src_subpass(vk::SUBPASS_EXTERNAL)
                    .dst_subpass(0)
                    .src_stage_mask(
                        vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                            | vk::PipelineStageFlags::FRAGMENT_SHADER,
                    )
                    .dst_stage_mask(
                        vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                            | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
                    )
                    .src_access_mask(
                        vk::AccessFlags::COLOR_ATTACHMENT_WRITE | vk::AccessFlags::SHADER_READ,
                    )
                    .dst_access_mask(
                        vk::AccessFlags::COLOR_ATTACHMENT_READ
                            | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    ),
                vk::SubpassDependency::default()
                    .src_subpass(0)
                    .dst_subpass(vk::SUBPASS_EXTERNAL)
                    .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                    .dst_stage_mask(
                        vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::FRAGMENT_SHADER,
                    )
                    .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                    .dst_access_mask(
                        vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::SHADER_READ,
                    ),
            ];
            let render_pass = device.create_render_pass(
                &vk::RenderPassCreateInfo::default()
                    .attachments(&attachments)
                    .subpasses(&subpasses)
                    .dependencies(&deps),
                None,
            )?;
            return Ok(Self {
                samples,
                render_pass,
                framebuffer: None,
                seed: None,
            });
        }

        // MSAA translucent pass:
        // 0 = smooth.color (MSAA, seeded by fullscreen copy, resolved to 2)
        // 1 = smooth.depth (MSAA, loaded from opaque pass)
        // 2 = color_image (1x resolve target, TRANSFER_SRC_OPTIMAL)
        let attachments = [
            vk::AttachmentDescription::default()
                .format(COLOR_FORMAT)
                .samples(samples)
                .load_op(vk::AttachmentLoadOp::DONT_CARE)
                .store_op(vk::AttachmentStoreOp::DONT_CARE)
                .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
                .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .final_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL),
            vk::AttachmentDescription::default()
                .format(depth_format)
                .samples(samples)
                .load_op(vk::AttachmentLoadOp::LOAD)
                .store_op(vk::AttachmentStoreOp::DONT_CARE)
                .stencil_load_op(vk::AttachmentLoadOp::LOAD)
                .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
                .initial_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
                .final_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL),
            vk::AttachmentDescription::default()
                .format(COLOR_FORMAT)
                .samples(vk::SampleCountFlags::TYPE_1)
                .load_op(vk::AttachmentLoadOp::DONT_CARE)
                .store_op(vk::AttachmentStoreOp::STORE)
                .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
                .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
        ];
        let color_ref = [vk::AttachmentReference {
            attachment: 0,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        }];
        let depth_ref = vk::AttachmentReference {
            attachment: 1,
            layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
        };
        let resolve_ref = [vk::AttachmentReference {
            attachment: 2,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        }];
        let subpasses = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color_ref)
            .depth_stencil_attachment(&depth_ref)
            .resolve_attachments(&resolve_ref)];
        let deps = [
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                .src_stage_mask(
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS
                        | vk::PipelineStageFlags::TRANSFER,
                )
                .dst_stage_mask(
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                        | vk::PipelineStageFlags::FRAGMENT_SHADER,
                )
                .src_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE
                        | vk::AccessFlags::TRANSFER_WRITE,
                )
                .dst_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE
                        | vk::AccessFlags::SHADER_READ,
                ),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .dst_stage_mask(
                    vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::FRAGMENT_SHADER,
                )
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::SHADER_READ),
        ];
        let render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&attachments)
                .subpasses(&subpasses)
                .dependencies(&deps),
            None,
        )?;

        let bindings = [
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
        let set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
            None,
        )?;
        let pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]),
            None,
        )?;
        let vert_words =
            shader::compile_glsl_to_spirv(TRANSLUCENT_SEED_VERT_GLSL, naga::ShaderStage::Vertex)
                .map_err(RenderError::ShaderCompile)?;
        let frag_words =
            shader::compile_glsl_to_spirv(TRANSLUCENT_SEED_FRAG_GLSL, naga::ShaderStage::Fragment)
                .map_err(RenderError::ShaderCompile)?;
        let vert_mod = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&vert_words),
            None,
        )?;
        let frag_mod = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&frag_words),
            None,
        )?;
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
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterizer = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisampling =
            vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(samples);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(false)
            .depth_write_enable(false);
        let blend_att = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(false)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let color_blending =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_att);
        let dyn_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_state =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dyn_states);
        let pipeline = device
            .create_graphics_pipelines(
                vk::PipelineCache::null(),
                &[vk::GraphicsPipelineCreateInfo::default()
                    .stages(&stages)
                    .vertex_input_state(&vertex_input)
                    .input_assembly_state(&input_assembly)
                    .viewport_state(&viewport_state)
                    .rasterization_state(&rasterizer)
                    .multisample_state(&multisampling)
                    .depth_stencil_state(&depth_stencil)
                    .color_blend_state(&color_blending)
                    .dynamic_state(&dynamic_state)
                    .layout(pipeline_layout)
                    .render_pass(render_pass)
                    .subpass(0)],
                None,
            )
            .map_err(|(_, e)| RenderError::Vulkan(e))?[0];
        device.destroy_shader_module(vert_mod, None);
        device.destroy_shader_module(frag_mod, None);

        let sampler = create_clamp_sampler(device, vk::Filter::NEAREST)?;
        let pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&[
                    vk::DescriptorPoolSize {
                        ty: vk::DescriptorType::SAMPLED_IMAGE,
                        descriptor_count: 1,
                    },
                    vk::DescriptorPoolSize {
                        ty: vk::DescriptorType::SAMPLER,
                        descriptor_count: 1,
                    },
                ]),
            None,
        )?;
        let set = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(pool)
                .set_layouts(&[set_layout]),
        )?[0];

        Ok(Self {
            samples,
            render_pass,
            framebuffer: None,
            seed: Some(TranslucentMsaaSeed {
                set_layout,
                pipeline_layout,
                pipeline,
                pool,
                set,
                sampler,
                copy_image: vk::Image::null(),
                copy_memory: vk::DeviceMemory::null(),
                copy_view: vk::ImageView::null(),
                copy_size: [0, 0],
            }),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn ensure_framebuffer(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        color_view: vk::ImageView,
        depth_view: vk::ImageView,
        smooth: Option<&Smooth>,
        [width, height]: [u32; 2],
    ) -> Result<vk::Framebuffer, RenderError> {
        if let Some(seed) = &mut self.seed {
            if seed.copy_size != [width, height] || seed.copy_image == vk::Image::null() {
                if seed.copy_view != vk::ImageView::null() {
                    device.destroy_image_view(seed.copy_view, None);
                    device.destroy_image(seed.copy_image, None);
                    device.free_memory(seed.copy_memory, None);
                }
                let (img, mem, view) = create_image_and_view(
                    instance,
                    physical_device,
                    device,
                    width,
                    height,
                    1,
                    1,
                    COLOR_FORMAT,
                    vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
                    vk::ImageAspectFlags::COLOR,
                )?;
                seed.copy_image = img;
                seed.copy_memory = mem;
                seed.copy_view = view;
                seed.copy_size = [width, height];
                let img_info = [vk::DescriptorImageInfo::default()
                    .image_view(view)
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
                let samp_info = [vk::DescriptorImageInfo::default().sampler(seed.sampler)];
                let writes = [
                    vk::WriteDescriptorSet::default()
                        .dst_set(seed.set)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&img_info),
                    vk::WriteDescriptorSet::default()
                        .dst_set(seed.set)
                        .dst_binding(1)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(&samp_info),
                ];
                device.update_descriptor_sets(&writes, &[]);
            }
        }
        let (k0, k1, k2) = match smooth {
            Some(s) if self.samples != vk::SampleCountFlags::TYPE_1 => {
                (s.color.2, s.depth.2, color_view)
            }
            _ => (color_view, depth_view, vk::ImageView::null()),
        };
        if let Some((fb, a, b, c)) = self.framebuffer {
            if a == k0 && b == k1 && c == k2 {
                return Ok(fb);
            }
            device.destroy_framebuffer(fb, None);
            self.framebuffer = None;
        }
        let views: Vec<vk::ImageView> = if k2 != vk::ImageView::null() {
            vec![k0, k1, k2]
        } else {
            vec![k0, k1]
        };
        let fb = device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(self.render_pass)
                .attachments(&views)
                .width(width)
                .height(height)
                .layers(1),
            None,
        )?;
        self.framebuffer = Some((fb, k0, k1, k2));
        Ok(fb)
    }

    pub(crate) unsafe fn record_pre_copy(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        color_image: vk::Image,
        [width, height]: [u32; 2],
    ) {
        let Some(seed) = &self.seed else { return };
        if seed.copy_image == vk::Image::null() {
            return;
        }
        let pre = [image_barrier(
            seed.copy_image,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::AccessFlags::SHADER_READ,
            vk::AccessFlags::TRANSFER_WRITE,
            COLOR_RANGE,
        )];
        device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::FRAGMENT_SHADER
                | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &pre,
        );
        let region = vk::ImageCopy {
            src_subresource: vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            src_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
            dst_subresource: vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            dst_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
            extent: vk::Extent3D {
                width,
                height,
                depth: 1,
            },
        };
        device.cmd_copy_image(
            cmd,
            color_image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            seed.copy_image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[region],
        );
        let post = [image_barrier(
            seed.copy_image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::AccessFlags::TRANSFER_WRITE,
            vk::AccessFlags::SHADER_READ,
            COLOR_RANGE,
        )];
        device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &post,
        );
    }

    pub(crate) unsafe fn record_seed_draw(&self, device: &ash::Device, cmd: vk::CommandBuffer) {
        let Some(seed) = &self.seed else { return };
        device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, seed.pipeline);
        device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::GRAPHICS,
            seed.pipeline_layout,
            0,
            &[seed.set],
            &[],
        );
        device.cmd_draw(cmd, 3, 1, 0, 0);
    }

    pub(crate) unsafe fn drop_framebuffer(&mut self, device: &ash::Device) {
        if let Some((fb, _, _, _)) = self.framebuffer.take() {
            device.destroy_framebuffer(fb, None);
        }
        if let Some(seed) = &mut self.seed {
            if seed.copy_view != vk::ImageView::null() {
                device.destroy_image_view(seed.copy_view, None);
                device.destroy_image(seed.copy_image, None);
                device.free_memory(seed.copy_memory, None);
                seed.copy_view = vk::ImageView::null();
                seed.copy_image = vk::Image::null();
                seed.copy_memory = vk::DeviceMemory::null();
                seed.copy_size = [0, 0];
            }
        }
    }

    pub(crate) unsafe fn destroy(&mut self, device: &ash::Device) {
        self.drop_framebuffer(device);
        if let Some(seed) = self.seed.take() {
            device.destroy_descriptor_pool(seed.pool, None);
            device.destroy_sampler(seed.sampler, None);
            device.destroy_pipeline(seed.pipeline, None);
            device.destroy_pipeline_layout(seed.pipeline_layout, None);
            device.destroy_descriptor_set_layout(seed.set_layout, None);
        }
        device.destroy_render_pass(self.render_pass, None);
    }
}
