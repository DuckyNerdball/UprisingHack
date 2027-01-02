//! The images that a [`PictureFilter`](kiu_engine::filter::PictureFilter) draws to and reads.

use ash::vk;
use kiu_engine::filter::{FilterPass, Image};
use kiu_engine::geometry::{BlendFactor, BlendOp, MaterialResource};
use kiu_engine::material::{Mapping, Operation, Source};

use crate::ui::ComposedKey;
use crate::{RenderError, create_image_and_view, shader};

/// An image, and the layout it is in at this point of the commands.
pub(crate) struct Target {
    pub size: [u32; 2],
    pub image: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
    framebuffer: vk::Framebuffer,
    layout: vk::ImageLayout,
}

/// Has a compute filter's set name the picture it changes.
unsafe fn write_picture(device: &ash::Device, set: vk::DescriptorSet, view: vk::ImageView) {
    let image = [vk::DescriptorImageInfo {
        sampler: vk::Sampler::null(),
        image_view: view,
        image_layout: vk::ImageLayout::GENERAL,
    }];
    let write = vk::WriteDescriptorSet::default()
        .dst_set(set)
        .dst_binding(0)
        .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
        .image_info(&image);
    device.update_descriptor_sets(&[write], &[]);
}

/// Without a picture until [`FilterImages::ensure_inplace`] gives it one.
pub(crate) struct InplaceCompute {
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    bound_mat_buffer: vk::Buffer,
    bound_mat_size: usize,
}

impl InplaceCompute {
    pub(crate) unsafe fn new(device: &ash::Device, hdr: bool) -> Result<Self, RenderError> {
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        let set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
            None,
        )?;
        let push = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::COMPUTE,
            offset: 0,
            size: 16,
        }];
        let pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&[set_layout])
                .push_constant_ranges(&push),
            None,
        )?;
        let spv = shader::compile_glsl_hdr_to_spirv(
            shader::INPLACE_FILTER_COMP_GLSL,
            naga::ShaderStage::Compute,
            hdr,
        )
        .map_err(RenderError::ShaderCompile)?;
        let module = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&spv),
            None,
        )?;
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module)
            .name(c"main");
        let pipeline = match device.create_compute_pipelines(
            vk::PipelineCache::null(),
            &[vk::ComputePipelineCreateInfo::default()
                .stage(stage)
                .layout(pipeline_layout)],
            None,
        ) {
            Ok(pipes) => {
                device.destroy_shader_module(module, None);
                pipes[0]
            }
            Err((_, err)) => {
                device.destroy_shader_module(module, None);
                device.destroy_pipeline_layout(pipeline_layout, None);
                device.destroy_descriptor_set_layout(set_layout, None);
                return Err(RenderError::Vulkan(err));
            }
        };
        let pool_sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_IMAGE,
                descriptor_count: 1,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: 1,
            },
        ];
        let pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&pool_sizes),
            None,
        )?;
        let set = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(pool)
                .set_layouts(&[set_layout]),
        )?[0];
        Ok(Self {
            set_layout,
            pipeline_layout,
            pipeline,
            pool,
            set,
            bound_mat_buffer: vk::Buffer::null(),
            bound_mat_size: 0,
        })
    }

    unsafe fn bind_materials(
        &mut self,
        device: &ash::Device,
        material_buffer: vk::Buffer,
        material_size: usize,
    ) {
        if self.bound_mat_buffer == material_buffer && self.bound_mat_size == material_size {
            return;
        }
        let buf_info = [vk::DescriptorBufferInfo {
            buffer: material_buffer,
            offset: 0,
            range: material_size as vk::DeviceSize,
        }];
        device.update_descriptor_sets(
            &[vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&buf_info)],
            &[],
        );
        self.bound_mat_buffer = material_buffer;
        self.bound_mat_size = material_size;
    }

    pub(crate) unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_descriptor_pool(self.pool, None);
        device.destroy_pipeline(self.pipeline, None);
        device.destroy_pipeline_layout(self.pipeline_layout, None);
        device.destroy_descriptor_set_layout(self.set_layout, None);
    }
}

pub(crate) struct FusedBloomCompute {
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    bound_mat_buffer: vk::Buffer,
    bound_mat_size: usize,
    bound_table_buffer: vk::Buffer,
    bound_table_size: usize,
    bound_t0: (vk::ImageView, vk::Sampler),
    bound_t1: (vk::ImageView, vk::Sampler),
}

impl FusedBloomCompute {
    pub(crate) unsafe fn new(device: &ash::Device, hdr: bool) -> Result<Self, RenderError> {
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(2)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(3)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(4)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(5)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(6)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        let set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
            None,
        )?;
        let push = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::COMPUTE,
            offset: 0,
            size: 64,
        }];
        let pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&[set_layout])
                .push_constant_ranges(&push),
            None,
        )?;
        let spv = shader::compile_glsl_hdr_to_spirv(
            shader::FUSED_BLOOM_COMP_GLSL,
            naga::ShaderStage::Compute,
            hdr,
        )
        .map_err(RenderError::ShaderCompile)?;
        let module = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&spv),
            None,
        )?;
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module)
            .name(c"main");
        let pipeline = match device.create_compute_pipelines(
            vk::PipelineCache::null(),
            &[vk::ComputePipelineCreateInfo::default()
                .stage(stage)
                .layout(pipeline_layout)],
            None,
        ) {
            Ok(pipes) => {
                device.destroy_shader_module(module, None);
                pipes[0]
            }
            Err((_, err)) => {
                device.destroy_shader_module(module, None);
                device.destroy_pipeline_layout(pipeline_layout, None);
                device.destroy_descriptor_set_layout(set_layout, None);
                return Err(RenderError::Vulkan(err));
            }
        };
        let pool_sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_IMAGE,
                descriptor_count: 1,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: 2,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 2,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLER,
                descriptor_count: 2,
            },
        ];
        let pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&pool_sizes),
            None,
        )?;
        let set = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(pool)
                .set_layouts(&[set_layout]),
        )?[0];
        Ok(Self {
            set_layout,
            pipeline_layout,
            pipeline,
            pool,
            set,
            bound_mat_buffer: vk::Buffer::null(),
            bound_mat_size: 0,
            bound_table_buffer: vk::Buffer::null(),
            bound_table_size: 0,
            bound_t0: (vk::ImageView::null(), vk::Sampler::null()),
            bound_t1: (vk::ImageView::null(), vk::Sampler::null()),
        })
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn bind(
        &mut self,
        device: &ash::Device,
        mat_buf: vk::Buffer,
        mat_size: usize,
        table_buf: vk::Buffer,
        table_size: usize,
        t0: (vk::ImageView, vk::Sampler),
        t1: (vk::ImageView, vk::Sampler),
    ) {
        if self.bound_mat_buffer == mat_buf
            && self.bound_mat_size == mat_size
            && self.bound_table_buffer == table_buf
            && self.bound_table_size == table_size
            && self.bound_t0 == t0
            && self.bound_t1 == t1
        {
            return;
        }
        let mat_info = [vk::DescriptorBufferInfo {
            buffer: mat_buf,
            offset: 0,
            range: mat_size as vk::DeviceSize,
        }];
        let table_info = [vk::DescriptorBufferInfo {
            buffer: table_buf,
            offset: 0,
            range: table_size as vk::DeviceSize,
        }];
        let img0 = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: t0.0,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }];
        let img1 = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: t1.0,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }];
        let samp0 = [vk::DescriptorImageInfo {
            sampler: t0.1,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        }];
        let samp1 = [vk::DescriptorImageInfo {
            sampler: t1.1,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        }];
        device.update_descriptor_sets(
            &[
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&mat_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(2)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&img0),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(3)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&img1),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(4)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(&samp0),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(5)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(&samp1),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(6)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&table_info),
            ],
            &[],
        );
        self.bound_mat_buffer = mat_buf;
        self.bound_mat_size = mat_size;
        self.bound_table_buffer = table_buf;
        self.bound_table_size = table_size;
        self.bound_t0 = t0;
        self.bound_t1 = t1;
    }

    pub(crate) unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_descriptor_pool(self.pool, None);
        device.destroy_pipeline(self.pipeline, None);
        device.destroy_pipeline_layout(self.pipeline_layout, None);
        device.destroy_descriptor_set_layout(self.set_layout, None);
    }
}

pub(crate) struct FilterImages {
    /// Draws over what an image has (`LOAD`), without a depth buffer.
    pub render_pass: vk::RenderPass,
    /// Render-pass-compatible variant (`DONT_CARE`) for full-target overwrite passes.
    render_pass_overwrite: vk::RenderPass,
    color_format: vk::Format,
    /// The frame's color image, which the renderer owns.
    picture: Target,
    /// Lazily allocated copy of `picture` ONLY when a non-1:1 pass writes `Picture` while reading `Picture`.
    copy: Option<Target>,
    copied: bool,
    /// Lazily created compute pipeline for 1:1 in-place `Picture -> Picture` color-grading passes.
    inplace: Option<InplaceCompute>,
    /// Lazily created compute pipeline fusing 1D color-grading LUT + additive bloom composite.
    fused_bloom: Option<FusedBloomCompute>,
    works: Vec<Target>,
    /// Words that the game put together, again at another size, and how many frames ago each was read last.
    composed: Vec<(ComposedKey, Target, u32)>,
}

/// Frames until an image of words that nothing reads goes.
const IDLE: u32 = 120;

const WHOLE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

/// Plan for fusing a 1D per-channel color-grading `pass[0]` with the final additive bloom
/// composite `pass[n-1]` so `color_image` is read and written only once across all bloom passes.
pub(crate) struct FusedBloomPlan {
    /// 512 `[f32; 2]` entries (`2 * 256`: `[r, g]`, `[b, const_a]`) for `FrameTables`.
    pub lut_entries: Vec<[f32; 2]>,
    /// Index of the final additive bloom composite pass in the filter pass slice.
    pub final_pass_idx: usize,
    /// Packed alpha blend factors `(src_code << 4) | dst_code` for `FUSED_BLOOM_COMP_GLSL`.
    pub alpha_blend: u32,
    /// Affine UV basis for unit 0: `(c0, c1 - c0, c2 - c0)`.
    pub u0_basis: [[f32; 2]; 3],
    /// Affine UV basis for unit 1: `(c0, c1 - c0, c2 - c0)`.
    pub u1_basis: [[f32; 2]; 3],
}

fn whole_byte(v: f32) -> f32 {
    (v.clamp(0.0, 1.0) * 255.0 + (1.0 / 256.0)).floor() / 255.0
}

/// If `m` evaluates a pure per-channel 1D function `f(r, g, b)` on `Texture0` with constant alpha
/// (true for the game's 6-stage saturation/contrast grading pass), precomputes its exact 256-entry
/// 8-bit LUT as 512 `[f32; 2]` table entries (`[r, g]`, `[b, a]`).
pub(crate) fn eval_channel_lut(m: &MaterialResource) -> Option<Vec<[f32; 2]>> {
    let tev = m.tev.as_ref()?;
    let active = shader::active_tev_stages(m) as usize;
    let [tev_c, tev_a] = shader::tev_channels(m, false);
    if !tev_c {
        return None;
    }
    for st in &tev.stages[..active] {
        if matches!(st.color.operation, Operation::Dot3Rgb | Operation::Dot3Rgba) {
            return None;
        }
        for (src, op) in st.color.used() {
            match src {
                Source::Texture0 | Source::Previous | Source::Buffer => {
                    if op > 1 {
                        return None;
                    }
                }
                Source::LightPrimary | Source::LightSecondary => return None,
                _ => {}
            }
        }
        for (src, op) in st.alpha.used() {
            match src {
                Source::Texture0 | Source::LightPrimary | Source::LightSecondary => return None,
                Source::Previous | Source::Buffer if op >= 2 => return None,
                _ => {}
            }
        }
    }

    let eval_rgb_op = |src: [f32; 4], op: u8| -> [f32; 3] {
        match op {
            0 => [src[0], src[1], src[2]],
            1 => [1.0 - src[0], 1.0 - src[1], 1.0 - src[2]],
            2 => [src[3]; 3],
            3 => [1.0 - src[3]; 3],
            4 => [src[0]; 3],
            5 => [1.0 - src[0]; 3],
            8 => [src[1]; 3],
            9 => [1.0 - src[1]; 3],
            12 => [src[2]; 3],
            13 => [1.0 - src[2]; 3],
            _ => [src[0], src[1], src[2]],
        }
    };
    let eval_alpha_op = |src: [f32; 4], op: u8| -> f32 {
        match op {
            0 => src[3],
            1 => 1.0 - src[3],
            2 => src[0],
            3 => 1.0 - src[0],
            4 => src[1],
            5 => 1.0 - src[1],
            6 => src[2],
            7 => 1.0 - src[2],
            _ => src[3],
        }
    };
    let eval_combine = |op: Operation, a: f32, b: f32, c: f32| -> f32 {
        match op {
            Operation::Replace => a,
            Operation::Modulate => a * b,
            Operation::Add => a + b,
            Operation::AddSigned => a + b - 0.5,
            Operation::Interpolate => a * c + b * (1.0 - c),
            Operation::Subtract => a - b,
            Operation::MultiplyAdd => a * b + c,
            Operation::AddMultiply => (a + b).min(1.0) * c,
            Operation::Dot3Rgb | Operation::Dot3Rgba => unreachable!(),
        }
    };

    let mut entries = Vec::with_capacity(512);
    let init_buf = tev.buffer_color.map(|c| f32::from(c) / 255.0);
    for v in 0..256u32 {
        let x = v as f32 / 255.0;
        let t0 = [x, x, x, 1.0];
        let primary = [1.0f32; 4];
        let mut prev = primary;
        let mut buf = [0.0f32; 4];
        let mut next_buf = init_buf;
        for (i, st) in tev.stages[..active].iter().enumerate() {
            let k = st.constant.map(|c| f32::from(c) / 255.0);
            let get = |s: Source| -> [f32; 4] {
                match s {
                    Source::Primary => primary,
                    Source::Texture0 => t0,
                    Source::Texture1 | Source::Texture2 | Source::Texture3 => [1.0; 4],
                    Source::Buffer => buf,
                    Source::Constant => k,
                    Source::Previous => prev,
                    Source::LightPrimary | Source::LightSecondary => [0.0; 4],
                }
            };
            let ca = eval_rgb_op(get(st.color.sources[0]), st.color.operands[0]);
            let cb = eval_rgb_op(get(st.color.sources[1]), st.color.operands[1]);
            let cc = eval_rgb_op(get(st.color.sources[2]), st.color.operands[2]);
            let aa = eval_alpha_op(get(st.alpha.sources[0]), st.alpha.operands[0]);
            let ab = eval_alpha_op(get(st.alpha.sources[1]), st.alpha.operands[1]);
            let ac = eval_alpha_op(get(st.alpha.sources[2]), st.alpha.operands[2]);
            let cscale = f32::from(st.color.scale);
            let ascale = f32::from(st.alpha.scale);
            let out_rgb = [0, 1, 2].map(|ch| {
                (eval_combine(st.color.operation, ca[ch], cb[ch], cc[ch]) * cscale).clamp(0.0, 1.0)
            });
            let out_a = (eval_combine(st.alpha.operation, aa, ab, ac) * ascale).clamp(0.0, 1.0);
            prev = [out_rgb[0], out_rgb[1], out_rgb[2], out_a];
            buf = next_buf;
            if i < 4 {
                if st.to_buffer[0] {
                    next_buf[0] = prev[0];
                    next_buf[1] = prev[1];
                    next_buf[2] = prev[2];
                }
                if st.to_buffer[1] {
                    next_buf[3] = prev[3];
                }
            }
        }
        let r = whole_byte(prev[0]);
        let g = whole_byte(prev[1]);
        let b = whole_byte(prev[2]);
        let a = whole_byte(if tev_a { prev[3] } else { 1.0 });
        entries.push([r, g]);
        entries.push([b, a]);
    }
    Some(entries)
}

fn affine_uv_basis(corners: &[[[f32; 2]; 3]; 4], unit: usize) -> Option<[[f32; 2]; 3]> {
    let c0 = corners[0][unit];
    let c1 = corners[1][unit];
    let c2 = corners[2][unit];
    let c3 = corners[3][unit];
    let dx = [c1[0] - c0[0], c1[1] - c0[1]];
    let dy = [c2[0] - c0[0], c2[1] - c0[1]];
    if (c0[0] + dx[0] + dy[0] - c3[0]).abs() > 1e-4 || (c0[1] + dx[1] + dy[1] - c3[1]).abs() > 1e-4
    {
        return None;
    }
    Some([c0, dx, dy])
}

fn encode_alpha_factor(f: BlendFactor) -> Option<u32> {
    match f {
        BlendFactor::Zero => Some(0),
        BlendFactor::One => Some(1),
        BlendFactor::SrcAlpha => Some(2),
        BlendFactor::OneMinusSrcAlpha => Some(3),
        BlendFactor::DstAlpha => Some(4),
        BlendFactor::OneMinusDstAlpha => Some(5),
        _ => None,
    }
}

/// Detects the game's standard color-grade (`pass[0]`) -> downsample/blur (`passes[1..n-1]`) ->
/// additive bloom composite (`pass[n-1]`) pipeline so `pass[0]` and `pass[n-1]` fuse into one
/// single full-resolution compute pass over `color_image`.
pub(crate) fn detect_fused_bloom(passes: &[&FilterPass]) -> Option<FusedBloomPlan> {
    let n = passes.len();
    if n < 3 {
        return None;
    }
    let first = passes[0];
    if !is_inplace_picture_pass(first) {
        return None;
    }
    let lut_entries = eval_channel_lut(&first.material)?;
    for p in &passes[1..n - 1] {
        if !matches!(p.target, Image::Work(_)) {
            return None;
        }
        let reads_pic = p.sources.iter().flatten().any(|s| *s == Image::Picture);
        if reads_pic && p.sources != [Some(Image::Picture), None, None] {
            return None;
        }
    }
    let last = passes[n - 1];
    if last.target != Image::Picture
        || !matches!(last.sources[0], Some(Image::Work(_)))
        || !matches!(last.sources[1], None | Some(Image::Texture(_)))
        || last.sources[2].is_some()
    {
        return None;
    }
    let m = &last.material;
    if m.alpha_test.is_some()
        || m.base_color != [1.0, 1.0, 1.0, 1.0]
        || m.vertex_color.is_some()
        || !m.blend.enabled
        || m.blend.color_op != BlendOp::Add
        || m.blend.src_color != BlendFactor::One
        || m.blend.dst_color != BlendFactor::One
        || m.blend.alpha_op != BlendOp::Add
    {
        return None;
    }
    if m.texture_units[0].is_some_and(|u| u.cube || u.mapping != Mapping::Uv)
        || m.texture_units[1].is_some_and(|u| u.cube || u.mapping != Mapping::Uv)
    {
        return None;
    }
    let src_a = encode_alpha_factor(m.blend.src_alpha)?;
    let dst_a = encode_alpha_factor(m.blend.dst_alpha)?;
    let alpha_blend = (src_a << 4) | dst_a;
    let u0_basis = affine_uv_basis(&last.corners, 0)?;
    let u1_basis = if last.sources[1].is_some() {
        affine_uv_basis(&last.corners, 1)?
    } else {
        [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]
    };
    Some(FusedBloomPlan {
        lut_entries,
        final_pass_idx: n - 1,
        alpha_blend,
        u0_basis,
        u1_basis,
    })
}

/// Returns `true` if `pass` is a 1:1 full-screen `Picture -> Picture` per-pixel TEV pass
/// (e.g. saturation/contrast grading) that can execute in-place via compute `imageLoad`/`imageStore`
/// with zero full-resolution copy.
pub(crate) fn is_inplace_picture_pass(pass: &FilterPass) -> bool {
    if pass.target != Image::Picture || pass.sources != [Some(Image::Picture), None, None] {
        return false;
    }
    let m = &pass.material;
    if m.blend.enabled
        || m.alpha_test.is_some()
        || m.base_color != [1.0, 1.0, 1.0, 1.0]
        || m.vertex_color.is_some()
    {
        return false;
    }
    let expected_corners = [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
    for (c, exp) in pass.corners.iter().zip(expected_corners) {
        if (c[0][0] - exp[0]).abs() > 1e-5 || (c[0][1] - exp[1]).abs() > 1e-5 {
            return false;
        }
    }
    let Some(unit0) = m.texture_units[0] else {
        return false;
    };
    if unit0.cube || unit0.mapping != Mapping::Uv || unit0.uv_channel != 0 {
        return false;
    }
    let id_tm = [1.0f32, 0.0, 0.0, 0.0, 1.0, 0.0];
    unit0
        .texture_matrix
        .iter()
        .zip(id_tm)
        .all(|(a, b)| (a - b).abs() <= 1e-5)
}

/// Returns `true` when a full-target pass unconditionally overwrites every pixel of its target,
/// so `load_op = DONT_CARE` is safe and prior clear/load traffic can be skipped.
pub(crate) fn pass_overwrites_target(
    pass: &FilterPass,
    clipped: bool,
    writes: [bool; 4],
) -> bool {
    !clipped
        && writes == [true; 4]
        && !pass.material.blend.enabled
        && pass.material.alpha_test.is_none()
}

unsafe fn framebuffer(
    device: &ash::Device,
    render_pass: vk::RenderPass,
    view: vk::ImageView,
    [width, height]: [u32; 2],
) -> Result<vk::Framebuffer, RenderError> {
    let views = [view];
    let info = vk::FramebufferCreateInfo::default()
        .render_pass(render_pass)
        .attachments(&views)
        .width(width)
        .height(height)
        .layers(1);
    Ok(device.create_framebuffer(&info, None)?)
}

fn layout_sync(layout: vk::ImageLayout, is_src: bool) -> (vk::PipelineStageFlags, vk::AccessFlags) {
    match layout {
        vk::ImageLayout::UNDEFINED => {
            if is_src {
                // Execution-only sync against any prior read/write of a reused image.
                (
                    vk::PipelineStageFlags::FRAGMENT_SHADER
                        | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::COMPUTE_SHADER
                        | vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::empty(),
                )
            } else {
                (vk::PipelineStageFlags::TOP_OF_PIPE, vk::AccessFlags::empty())
            }
        }
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => (
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            if is_src {
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE
            } else {
                vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
            },
        ),
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL => (
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            if is_src {
                vk::AccessFlags::empty()
            } else {
                vk::AccessFlags::SHADER_READ
            },
        ),
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL => {
            if is_src {
                // `picture` arrives here straight from the main opaque/effect render pass (or a transfer).
                (
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                )
            } else {
                (
                    vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::TRANSFER_READ,
                )
            }
        }
        vk::ImageLayout::TRANSFER_DST_OPTIMAL => (
            vk::PipelineStageFlags::TRANSFER,
            vk::AccessFlags::TRANSFER_WRITE,
        ),
        vk::ImageLayout::GENERAL => (
            vk::PipelineStageFlags::COMPUTE_SHADER,
            if is_src {
                vk::AccessFlags::SHADER_WRITE
            } else {
                vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE
            },
        ),
        _ => (
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
        ),
    }
}

impl Target {
    unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        render_pass: vk::RenderPass,
        color_format: vk::Format,
        size: [u32; 2],
    ) -> Result<Target, RenderError> {
        let (image, memory, view) = create_image_and_view(
            instance,
            physical_device,
            device,
            size[0],
            size[1],
            1,
            1,
            color_format,
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_DST,
            vk::ImageAspectFlags::COLOR,
        )?;
        Ok(Target {
            size,
            image,
            memory,
            view,
            framebuffer: framebuffer(device, render_pass, view, size)?,
            layout: vk::ImageLayout::UNDEFINED,
        })
    }

    unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_framebuffer(self.framebuffer, None);
        device.destroy_image_view(self.view, None);
        device.destroy_image(self.image, None);
        device.free_memory(self.memory, None);
    }

    /// Waits for what was done with the image, and gets it ready for `layout`.
    unsafe fn change(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        layout: vk::ImageLayout,
    ) {
        // Read-after-read in SHADER_READ_ONLY_OPTIMAL needs no layout transition or barrier.
        if self.layout == layout && layout == vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL {
            return;
        }
        let (src_stage, src_access) = layout_sync(self.layout, true);
        let (dst_stage, dst_access) = layout_sync(layout, false);
        let barrier = vk::ImageMemoryBarrier::default()
            .old_layout(self.layout)
            .new_layout(layout)
            .src_access_mask(src_access)
            .dst_access_mask(dst_access)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(self.image)
            .subresource_range(WHOLE);
        let none = vk::DependencyFlags::empty();
        device.cmd_pipeline_barrier(commands, src_stage, dst_stage, none, &[], &[], &[barrier]);
        self.layout = layout;
    }

    /// Begins a render pass over all of it.
    unsafe fn begin(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        render_pass: vk::RenderPass,
    ) {
        self.change(device, commands, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
        let [width, height] = self.size;
        let area = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: vk::Extent2D { width, height },
        };
        let info = vk::RenderPassBeginInfo::default()
            .render_pass(render_pass)
            .framebuffer(self.framebuffer)
            .render_area(area);
        device.cmd_begin_render_pass(commands, &info, vk::SubpassContents::INLINE);
        let viewport = vk::Viewport {
            x: 0.0,
            y: 0.0,
            width: width as f32,
            height: height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        device.cmd_set_viewport(commands, 0, &[viewport]);
        device.cmd_set_scissor(commands, 0, &[area]);
    }
}

pub(crate) unsafe fn create_filter_render_pass(
    device: &ash::Device,
    color_format: vk::Format,
    load_op: vk::AttachmentLoadOp,
) -> Result<vk::RenderPass, RenderError> {
    let layout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
    let attachments = [vk::AttachmentDescription::default()
        .format(color_format)
        .samples(vk::SampleCountFlags::TYPE_1)
        .load_op(load_op)
        .store_op(vk::AttachmentStoreOp::STORE)
        .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
        .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
        .initial_layout(layout)
        .final_layout(layout)];
    let color = [vk::AttachmentReference {
        attachment: 0,
        layout,
    }];
    let subpasses = [vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(&color)];
    let info = vk::RenderPassCreateInfo::default()
        .attachments(&attachments)
        .subpasses(&subpasses);
    Ok(device.create_render_pass(&info, None)?)
}

impl FilterImages {
    pub unsafe fn new(
        device: &ash::Device,
        color_format: vk::Format,
        picture: vk::Image,
        picture_view: vk::ImageView,
        size: [u32; 2],
    ) -> Result<FilterImages, RenderError> {
        let render_pass =
            create_filter_render_pass(device, color_format, vk::AttachmentLoadOp::LOAD)?;
        let render_pass_overwrite = match create_filter_render_pass(
            device,
            color_format,
            vk::AttachmentLoadOp::DONT_CARE,
        ) {
            Ok(rp) => rp,
            Err(err) => {
                device.destroy_render_pass(render_pass, None);
                return Err(err);
            }
        };
        let fb = match framebuffer(device, render_pass, picture_view, size) {
            Ok(fb) => fb,
            Err(err) => {
                device.destroy_render_pass(render_pass_overwrite, None);
                device.destroy_render_pass(render_pass, None);
                return Err(err);
            }
        };
        Ok(FilterImages {
            render_pass,
            render_pass_overwrite,
            color_format,
            picture: Target {
                size,
                image: picture,
                memory: vk::DeviceMemory::null(),
                view: picture_view,
                framebuffer: fb,
                layout: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            },
            copy: None,
            copied: false,
            inplace: None,
            fused_bloom: None,
            works: Vec::new(),
            composed: Vec::new(),
        })
    }

    /// Lazily allocates the full-resolution picture copy target ONLY when a non-1:1 filter pass
    /// reads `Image::Picture` while writing `Image::Picture`.
    pub unsafe fn ensure_copy(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
    ) -> Result<(), RenderError> {
        if self.copy.is_none() {
            self.copy = Some(Target::new(
                instance,
                physical_device,
                device,
                self.render_pass,
                self.color_format,
                self.picture.size,
            )?);
        }
        Ok(())
    }

    /// Lazily creates the in-place compute pipeline and ensures its `Materials` SSBO binding is current.
    pub unsafe fn ensure_inplace(
        &mut self,
        device: &ash::Device,
        material_buffer: vk::Buffer,
        material_size: usize,
        make: impl FnOnce() -> Result<InplaceCompute, RenderError>,
    ) -> Result<(), RenderError> {
        if self.inplace.is_none() {
            let made = make()?;
            write_picture(device, made.set, self.picture.view);
            self.inplace = Some(made);
        }
        if let Some(ic) = &mut self.inplace {
            ic.bind_materials(device, material_buffer, material_size);
        }
        Ok(())
    }

    /// Lazily creates the fused color-grade + bloom compute pipeline and updates its descriptors.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn ensure_fused_bloom(
        &mut self,
        device: &ash::Device,
        mat_buf: vk::Buffer,
        mat_size: usize,
        table_buf: vk::Buffer,
        table_size: usize,
        t0: (vk::ImageView, vk::Sampler),
        t1: (vk::ImageView, vk::Sampler),
        make: impl FnOnce() -> Result<FusedBloomCompute, RenderError>,
    ) -> Result<(), RenderError> {
        if self.fused_bloom.is_none() {
            let made = make()?;
            write_picture(device, made.set, self.picture.view);
            self.fused_bloom = Some(made);
        }
        if let Some(fb) = &mut self.fused_bloom {
            fb.bind(device, mat_buf, mat_size, table_buf, table_size, t0, t1);
        }
        Ok(())
    }

    /// Dispatches the fused 1D-LUT color-grade + additive bloom composite directly onto `picture`.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn record_fused_bloom(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        work_source: usize,
        material_index: u32,
        lut_offset: u32,
        alpha_blend: u32,
        u0_basis: [[f32; 2]; 3],
        u1_basis: [[f32; 2]; 3],
    ) {
        let Some(fb) = &self.fused_bloom else {
            return;
        };
        if let Some(work) = self.works.get_mut(work_source) {
            work.change(device, commands, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        }
        self.picture
            .change(device, commands, vk::ImageLayout::GENERAL);
        let [w, h] = self.picture.size;
        device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::COMPUTE, fb.pipeline);
        device.cmd_bind_descriptor_sets(
            commands,
            vk::PipelineBindPoint::COMPUTE,
            fb.pipeline_layout,
            0,
            &[fb.set],
            &[],
        );
        #[repr(C)]
        struct FusedPush {
            meta: [u32; 4],
            u0_orig_dx: [f32; 4],
            u0_dy_u1_orig: [f32; 4],
            u1_dx_dy: [f32; 4],
        }
        let push = FusedPush {
            meta: [
                w,
                material_index,
                h,
                (lut_offset & 0x00FF_FFFF) | (alpha_blend << 24),
            ],
            u0_orig_dx: [u0_basis[0][0], u0_basis[0][1], u0_basis[1][0], u0_basis[1][1]],
            u0_dy_u1_orig: [u0_basis[2][0], u0_basis[2][1], u1_basis[0][0], u1_basis[0][1]],
            u1_dx_dy: [u1_basis[1][0], u1_basis[1][1], u1_basis[2][0], u1_basis[2][1]],
        };
        let bytes = std::slice::from_raw_parts(
            (&push as *const FusedPush) as *const u8,
            std::mem::size_of::<FusedPush>(),
        );
        device.cmd_push_constants(
            commands,
            fb.pipeline_layout,
            vk::ShaderStageFlags::COMPUTE,
            0,
            bytes,
        );
        device.cmd_dispatch(commands, w.div_ceil(8), h.div_ceil(8), 1);
        self.copied = false;
    }

    pub unsafe fn memory_bytes(&self, device: &ash::Device) -> u64 {
        let mut total = 0u64;
        if let Some(copy) = &self.copy {
            total += device.get_image_memory_requirements(copy.image).size;
        }
        for work in &self.works {
            total += device.get_image_memory_requirements(work.image).size;
        }
        for (_, comp, _) in &self.composed {
            total += device.get_image_memory_requirements(comp.image).size;
        }
        total
    }

    pub unsafe fn destroy(&self, device: &ash::Device) {
        self.works.iter().for_each(|work| work.destroy(device));
        self.composed
            .iter()
            .for_each(|(_, image, _)| image.destroy(device));
        if let Some(copy) = &self.copy {
            copy.destroy(device);
        }
        if let Some(ic) = &self.inplace {
            ic.destroy(device);
        }
        if let Some(fb) = &self.fused_bloom {
            fb.destroy(device);
        }
        // its image is not this one's
        device.destroy_framebuffer(self.picture.framebuffer, None);
        device.destroy_render_pass(self.render_pass_overwrite, None);
        device.destroy_render_pass(self.render_pass, None);
    }

    /// Makes the work images `sizes` long and wide. Tells whether that replaced any, which
    /// must not be in use.
    pub unsafe fn resize(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        sizes: &[[u32; 2]],
    ) -> Result<bool, RenderError> {
        if self.works.iter().map(|work| &work.size).eq(sizes) {
            return Ok(false);
        }
        for work in self.works.drain(..) {
            work.destroy(device);
        }
        for &size in sizes {
            let made = Target::new(
                instance,
                physical_device,
                device,
                self.render_pass,
                self.color_format,
                size,
            );
            self.works.push(made?);
        }
        Ok(true)
    }

    /// Direct view for reading an image (`Image::Picture` reads `picture` directly without a copy).
    pub fn view(&self, image: Image) -> Option<vk::ImageView> {
        match image {
            Image::Picture => Some(self.picture.view),
            Image::Work(work) => Some(self.works.get(work)?.view),
            Image::Texture(_) => None,
        }
    }

    /// View of the lazily-allocated `picture` copy (used only when a non-1:1 pass writes and reads `Picture`).
    pub fn copy_view(&self) -> Option<vk::ImageView> {
        self.copy.as_ref().map(|c| c.view)
    }

    /// Has an image for each of these, and gives the ones that are not drawn yet and the ones that are gone, which must
    /// not be in use.
    pub unsafe fn compose(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        wanted: &[(ComposedKey, [u32; 2])],
    ) -> Result<[Vec<ComposedKey>; 2], RenderError> {
        let (mut new, mut gone) = (Vec::new(), Vec::new());
        for (key, _, idle) in &mut self.composed {
            let is_wanted = wanted.iter().any(|(wanted, _)| wanted == key);
            *idle = if is_wanted { 0 } else { *idle + 1 };
        }
        for &(key, size) in wanted {
            if self.composed.iter().any(|(known, ..)| *known == key) {
                continue;
            }
            new.push(key);
            // words that change take the place of those before
            let mut idle = self.composed.iter_mut().filter(|(.., idle)| *idle > 0);
            if let Some((old, _, idle)) = idle.find(|(_, image, _)| image.size == size) {
                gone.push(std::mem::replace(old, key));
                *idle = 0;
                continue;
            }
            let made = Target::new(
                instance,
                physical_device,
                device,
                self.render_pass,
                self.color_format,
                size,
            )?;
            self.composed.push((key, made, 0));
        }
        self.composed.retain(|(key, image, idle)| {
            let stays = *idle < IDLE;
            if !stays {
                gone.push(*key);
                image.destroy(device);
            }
            stays
        });
        Ok([new, gone])
    }

    pub fn composed_view(&self, key: ComposedKey) -> Option<vk::ImageView> {
        let mut images = self.composed.iter();
        Some(images.find(|(known, ..)| *known == key)?.1.view)
    }

    /// Begins a render pass over all of an image of words.
    pub unsafe fn begin_composed(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        key: ComposedKey,
    ) {
        if let Some((_, image, _)) = self.composed.iter_mut().find(|(known, ..)| *known == key) {
            image.layout = vk::ImageLayout::UNDEFINED;
            image.begin(device, commands, self.render_pass);
        }
    }

    /// Ends it, with the image ready to be read.
    pub unsafe fn end_composed(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        key: ComposedKey,
    ) {
        device.cmd_end_render_pass(commands);
        if let Some((_, image, _)) = self.composed.iter_mut().find(|(known, ..)| *known == key) {
            image.change(device, commands, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        }
    }

    /// Starts a filter section. Only clears work images whose first pass in `passes` does not
    /// unconditionally overwrite the whole work target.
    pub unsafe fn begin(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        passes: &[&FilterPass],
    ) {
        self.picture.layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        self.copied = false;
        for (idx, work) in self.works.iter_mut().enumerate() {
            work.layout = vk::ImageLayout::UNDEFINED;
            let first = passes.iter().find(|p| p.target == Image::Work(idx));
            let overwritten = first.is_some_and(|p| pass_overwrites_target(p, false, [true; 4]));
            if !overwritten {
                let layout = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
                work.change(device, commands, layout);
                let black = vk::ClearColorValue { float32: [0.0; 4] };
                device.cmd_clear_color_image(commands, work.image, layout, &black, &[WHOLE]);
            }
        }
    }

    /// Starts an overlay-only section without clearing filter work images (overlays only read
    /// textures and draw onto the picture).
    pub unsafe fn begin_overlays(&mut self) {
        self.picture.layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        self.copied = false;
    }

    /// Dispatches a 1:1 in-place compute pass directly on `picture` (`GENERAL` layout),
    /// eliminating any full-resolution copy image and attachment `LOAD`.
    pub unsafe fn record_inplace(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        material_index: u32,
    ) {
        let Some(ic) = &self.inplace else {
            return;
        };
        self.picture
            .change(device, commands, vk::ImageLayout::GENERAL);
        let [w, h] = self.picture.size;
        device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::COMPUTE, ic.pipeline);
        device.cmd_bind_descriptor_sets(
            commands,
            vk::PipelineBindPoint::COMPUTE,
            ic.pipeline_layout,
            0,
            &[ic.set],
            &[],
        );
        let push = [w, material_index, h, 0u32];
        let bytes = std::slice::from_raw_parts(push.as_ptr() as *const u8, 16);
        device.cmd_push_constants(
            commands,
            ic.pipeline_layout,
            vk::ShaderStageFlags::COMPUTE,
            0,
            bytes,
        );
        device.cmd_dispatch(commands, w.div_ceil(8), h.div_ceil(8), 1);
        self.copied = false;
    }

    /// Returns `true` if `pass` can be recorded directly into the currently open render pass
    /// targeting `open_target` without ending the render pass or issuing barriers.
    pub fn can_coalesce(&self, open_target: Image, pass: &FilterPass) -> bool {
        if pass.target != open_target {
            return false;
        }
        for source in pass.sources.iter().flatten() {
            match source {
                Image::Texture(_) => {}
                Image::Picture => {
                    if open_target == Image::Picture {
                        return false;
                    }
                    if self.picture.layout != vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL {
                        return false;
                    }
                }
                &Image::Work(work) => {
                    if open_target == Image::Work(work)
                        || self.works[work].layout != vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Begins a render pass over all of the pass's target, with its sources ready to read.
    /// When `overwrite` is `true`, uses `load_op = DONT_CARE` to avoid loading overwritten pixels.
    pub unsafe fn begin_pass(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        pass: &FilterPass,
        overwrite: bool,
    ) {
        for source in pass.sources.iter().flatten() {
            match source {
                Image::Texture(_) => {}
                Image::Picture if pass.target == Image::Picture => {
                    if !self.copied {
                        self.copy_picture(device, commands);
                        self.copied = true;
                    }
                }
                Image::Picture => {
                    // Direct read of `picture` into a work image — no full-res copy needed.
                    self.picture
                        .change(device, commands, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
                }
                &Image::Work(work) => {
                    let layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
                    self.works[work].change(device, commands, layout);
                }
            }
        }
        let rp = if overwrite {
            self.render_pass_overwrite
        } else {
            self.render_pass
        };
        let target = match pass.target {
            Image::Picture => {
                self.copied = false;
                &mut self.picture
            }
            Image::Work(work) => &mut self.works[work],
            Image::Texture(_) => unreachable!("a filter's targets are checked"),
        };
        target.begin(device, commands, rp);
    }

    unsafe fn copy_picture(&mut self, device: &ash::Device, commands: vk::CommandBuffer) {
        let Some(copy) = &mut self.copy else {
            return;
        };
        let [from, to] = [
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        ];
        self.picture.change(device, commands, from);
        copy.layout = vk::ImageLayout::UNDEFINED;
        copy.change(device, commands, to);
        let layers = vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        };
        let [width, height] = self.picture.size;
        let region = vk::ImageCopy::default()
            .src_subresource(layers)
            .dst_subresource(layers)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            });
        let (picture, copy_img) = (self.picture.image, copy.image);
        device.cmd_copy_image(commands, picture, from, copy_img, to, &[region]);
        let layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        copy.change(device, commands, layout);
    }

    /// Leaves the picture as [`FilterImages::begin`] found it.
    pub unsafe fn end(&mut self, device: &ash::Device, commands: vk::CommandBuffer) {
        let layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        self.picture.change(device, commands, layout);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiu_engine::material::Material;

    #[test]
    fn filter_compute_shaders_compile_to_valid_spirv() {
        let inplace = shader::compile_glsl_to_spirv(
            shader::INPLACE_FILTER_COMP_GLSL,
            naga::ShaderStage::Compute,
        )
        .expect("INPLACE_FILTER_COMP_GLSL should compile");
        assert!(!inplace.is_empty());
        let fused = shader::compile_glsl_to_spirv(
            shader::FUSED_BLOOM_COMP_GLSL,
            naga::ShaderStage::Compute,
        )
        .expect("FUSED_BLOOM_COMP_GLSL should compile");
        assert!(!fused.is_empty());
    }

    fn make_filter_pass(target: Image, sources: [Option<Image>; 3], blend_add: bool) -> FilterPass {
        let units = sources
            .iter()
            .enumerate()
            .fold(0u32, |mask, (i, s)| mask | (u32::from(s.is_some()) << i));
        let material = Material::decode(|reg| match reg {
            0x080 => units,
            0x082 | 0x092 | 0x09A => 64 << 16 | 32,
            0x100 => 0x100,
            0x101 if blend_add => (1 << 16) | (1 << 20) | (0 << 24) | (1 << 28),
            0x101 => (1 << 16) | (0 << 20) | (1 << 24) | (0 << 28),
            // S0: Replace(Texture0), alpha Replace(Constant)
            0x0C0 => 3 | (14 << 16),
            0x0C3 => 0x7F00_0000,
            // S1..S5: passthrough Previous
            0x0C8 | 0x0D0 | 0x0D8 | 0x0F0 | 0x0F8 => 0x000F_000F,
            0x107 => 0xF00,
            _ => 0,
        })
        .unwrap()
        .filter()
        .unwrap();
        FilterPass {
            target,
            sources,
            corners: [
                [[0.0, 0.0]; 3],
                [[1.0, 0.0]; 3],
                [[0.0, 1.0]; 3],
                [[1.0, 1.0]; 3],
            ],
            material,
        }
    }

    #[test]
    fn inplace_and_fused_bloom_detection_accepts_standard_chain_and_rejects_warp() {
        let p0 = make_filter_pass(Image::Picture, [Some(Image::Picture), None, None], false);
        let p1 = make_filter_pass(Image::Work(0), [Some(Image::Picture), None, None], false);
        let p2 = make_filter_pass(Image::Picture, [Some(Image::Work(0)), None, None], true);

        assert!(is_inplace_picture_pass(&p0));
        assert!(eval_channel_lut(&p0.material).is_some());
        let fused = detect_fused_bloom(&[&p0, &p1, &p2]).expect("standard bloom chain fuses");
        assert_eq!(fused.final_pass_idx, 2);
        assert_eq!(fused.lut_entries.len(), 512);
        // Identity Replace(Texture0) maps x -> x for every byte value.
        for i in 0..256usize {
            let expected = i as f32 / 255.0;
            assert!((fused.lut_entries[i * 2][0] - expected).abs() < 1e-5);
        }

        // Shifted UVs (distortion/warp) must fall back to copy_picture and NOT fuse.
        let mut warped = p0.clone();
        warped.corners[0][0] = [0.05, 0.0];
        assert!(!is_inplace_picture_pass(&warped));
        assert!(detect_fused_bloom(&[&warped, &p1, &p2]).is_none());

        // Cross-channel Dot3Rgb must NOT be treated as a 1D per-channel LUT.
        let mut dot3 = p0.clone();
        dot3.material.tev.as_mut().unwrap().stages[0].color.operation = Operation::Dot3Rgb;
        assert!(eval_channel_lut(&dot3.material).is_none());
        assert!(detect_fused_bloom(&[&dot3, &p1, &p2]).is_none());
    }
}
