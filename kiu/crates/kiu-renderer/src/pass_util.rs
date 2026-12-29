//! Shared Vulkan helpers for fullscreen screen-space and post-processing passes:
//! fullscreen triangle vertex shader, clamp-to-edge samplers, depth-only image
//! views, viewport/scissor setup, image memory barriers, and 4x4 matrix math.

use ash::vk;

use crate::RenderError;

/// Fullscreen triangle vertex shader shared by screen-space passes (`ao`, `shadow`, `rt`, `post`).
pub(crate) const FULLSCREEN_VERT_GLSL: &str = r#"#version 450
layout(location = 0) out vec2 v_uv;
void main() {
    vec2 pos = vec2((gl_VertexIndex == 1) ? 3.0 : -1.0, (gl_VertexIndex == 2) ? 3.0 : -1.0);
    v_uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

pub(crate) const DEPTH_AND_STENCIL: vk::ImageAspectFlags = vk::ImageAspectFlags::from_raw(
    vk::ImageAspectFlags::DEPTH.as_raw() | vk::ImageAspectFlags::STENCIL.as_raw(),
);

pub(crate) const COLOR_RANGE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

pub(crate) const DEPTH_STENCIL_RANGE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: DEPTH_AND_STENCIL,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

/// Creates a 2D `CLAMP_TO_EDGE` sampler with `filter` for screen-space passes.
pub(crate) unsafe fn create_clamp_sampler(
    device: &ash::Device,
    filter: vk::Filter,
) -> Result<vk::Sampler, RenderError> {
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
}

/// Creates a depth-aspect-only 2D image view for sampling a depth+stencil buffer in a shader.
pub(crate) unsafe fn create_depth_only_view(
    device: &ash::Device,
    depth_image: vk::Image,
    depth_format: vk::Format,
) -> Result<vk::ImageView, RenderError> {
    Ok(device.create_image_view(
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
    )?)
}

/// Sets a full-target viewport and scissor covering `[0, 0]..[width, height]`.
pub(crate) unsafe fn set_fullscreen_viewport_scissor(
    device: &ash::Device,
    cmd: vk::CommandBuffer,
    [width, height]: [u32; 2],
) {
    device.cmd_set_viewport(
        cmd,
        0,
        &[vk::Viewport {
            x: 0.0,
            y: 0.0,
            width: width as f32,
            height: height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        }],
    );
    device.cmd_set_scissor(
        cmd,
        0,
        &[vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: vk::Extent2D { width, height },
        }],
    );
}

/// Tracks the live Vulkan image layouts of the primary 1x resolved scene buffers
/// across passes within a single frame command buffer, replacing ad-hoc booleans
/// like `depth_already_read_only`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameLayoutState {
    pub color: vk::ImageLayout,
    pub depth: vk::ImageLayout,
    pub normal: vk::ImageLayout,
    pub material: vk::ImageLayout,
}

impl FrameLayoutState {
    /// Layouts immediately after the main opaque scene render pass ends.
    pub(crate) fn after_opaque_pass() -> Self {
        Self {
            color: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            depth: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            normal: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            material: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }
    }

    pub(crate) fn depth_is_read_only(&self) -> bool {
        self.depth == vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL
    }

    pub(crate) fn mark_depth_read_only(&mut self) {
        self.depth = vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL;
    }

    pub(crate) fn mark_depth_attachment(&mut self) {
        self.depth = vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL;
    }
}

/// Builds a single-level 2D `vk::ImageMemoryBarrier` with `QUEUE_FAMILY_IGNORED`.
pub(crate) fn image_barrier(
    image: vk::Image,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
    src_access_mask: vk::AccessFlags,
    dst_access_mask: vk::AccessFlags,
    subresource_range: vk::ImageSubresourceRange,
) -> vk::ImageMemoryBarrier<'static> {
    vk::ImageMemoryBarrier::default()
        .old_layout(old_layout)
        .new_layout(new_layout)
        .src_access_mask(src_access_mask)
        .dst_access_mask(dst_access_mask)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(subresource_range)
}

/// Inverts a column-major 4x4 matrix in `f64` precision (used for `inv_proj` in screen-space passes).
pub(crate) fn invert_mat4(m: &[f32; 16]) -> Option<[f32; 16]> {
    let mut a = [[0.0f64; 8]; 4];
    for c in 0..4 {
        for r in 0..4 {
            a[r][c] = f64::from(m[c * 4 + r]);
        }
    }
    for (r, row) in a.iter_mut().enumerate() {
        row[4 + r] = 1.0;
    }
    for i in 0..4 {
        let mut pivot = i;
        let mut best = a[i][i].abs();
        for (r, row) in a.iter().enumerate().skip(i + 1) {
            let v = row[i].abs();
            if v > best {
                best = v;
                pivot = r;
            }
        }
        if best < 1e-12 {
            return None;
        }
        if pivot != i {
            a.swap(i, pivot);
        }
        let diag = a[i][i];
        for v in &mut a[i] {
            *v /= diag;
        }
        for r in 0..4 {
            if r == i {
                continue;
            }
            let f = a[r][i];
            if f != 0.0 {
                for c in 0..8 {
                    a[r][c] -= f * a[i][c];
                }
            }
        }
    }
    let mut out = [0.0f32; 16];
    for c in 0..4 {
        for r in 0..4 {
            let v = a[r][4 + c];
            if !v.is_finite() {
                return None;
            }
            out[c * 4 + r] = v as f32;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader;

    #[test]
    fn shared_fullscreen_vertex_shader_compiles() {
        shader::compile_glsl_to_spirv(FULLSCREEN_VERT_GLSL, naga::ShaderStage::Vertex)
            .expect("shared fullscreen vertex shader should compile");
    }

    #[test]
    fn invert_mat4_round_trips_perspective() {
        let proj = [
            1.2, 0.0, 0.0, 0.0,
            0.0, -2.0, 0.0, 0.0,
            0.0, 0.0, -1.001, -1.0,
            0.0, 0.0, -0.2, 0.0,
        ];
        let inv = invert_mat4(&proj).expect("invertible perspective");
        for r in 0..4 {
            for c in 0..4 {
                let mut sum = 0.0f32;
                for k in 0..4 {
                    sum += proj[k * 4 + r] * inv[c * 4 + k];
                }
                let expected = if r == c { 1.0 } else { 0.0 };
                assert!(
                    (sum - expected).abs() < 1e-4,
                    "product ({r},{c}) = {sum}, expected {expected}"
                );
            }
        }
    }

    #[test]
    fn invert_mat4_rejects_singular_matrix() {
        assert!(invert_mat4(&[0.0; 16]).is_none());
    }
}
