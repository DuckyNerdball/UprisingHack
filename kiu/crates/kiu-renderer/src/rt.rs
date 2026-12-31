//! Hardware ray-traced sun shadows via `VK_KHR_acceleration_structure` + `VK_KHR_ray_query`.
//!
//! Rigid opaque meshes build a static BLAS once (cached by `MeshKey`). Skinned opaque meshes
//! (Pit, enemies, bosses) are skinned into view space by a lightweight compute shader and build
//! fast per-frame BLASes. A single per-frame TLAS is traced from a fullscreen fragment pass
//! over the scene depth buffer, eliminating shadow-map resolution limits, frustum borders,
//! and peter-panning.

pub(crate) mod rehearse;

use std::collections::HashMap;

use ash::vk;
use kiu_engine::identity::MeshKey;

use crate::pass_util::{create_clamp_sampler, invert_mat4, FULLSCREEN_VERT_GLSL};
use crate::{create_image_and_view, find_memory_type, shader, GpuMesh, RenderError};

/// Skins interleaved 108-byte vertices (`SKINNED_VERTEX_STRIDE`) into contiguous `vec3`
/// view-space positions for dynamic BLAS builds.
const SKIN_COMP_GLSL: &str = r#"#version 450
layout(local_size_x = 64, local_size_y = 1, local_size_z = 1) in;

layout(set = 0, binding = 0) readonly buffer Bones {
    mat4 mats[];
} bones;

layout(set = 0, binding = 1) readonly buffer SrcVerts {
    uint words[];
} src_verts;

layout(set = 0, binding = 2) buffer DstPos {
    float coords[];
} dst_pos;

layout(push_constant) uniform SkinPush {
    uint bone_offset;
    uint vertex_count;
    uint dst_vertex_offset;
    uint _pad;
} pc;

void main() {
    uint idx = gl_GlobalInvocationID.x;
    if (idx >= pc.vertex_count) {
        return;
    }
    // 108 bytes = 27 uint32 words per vertex:
    //   words[0..2]   = pos (vec3)
    //   words[13..16] = joints (uvec4)
    //   words[17..20] = weights (vec4)
    uint base = idx * 27u;
    vec4 local = vec4(
        uintBitsToFloat(src_verts.words[base + 0u]),
        uintBitsToFloat(src_verts.words[base + 1u]),
        uintBitsToFloat(src_verts.words[base + 2u]),
        1.0
    );
    uvec4 joints = uvec4(
        src_verts.words[base + 13u],
        src_verts.words[base + 14u],
        src_verts.words[base + 15u],
        src_verts.words[base + 16u]
    );
    vec4 weights = vec4(
        uintBitsToFloat(src_verts.words[base + 17u]),
        uintBitsToFloat(src_verts.words[base + 18u]),
        uintBitsToFloat(src_verts.words[base + 19u]),
        uintBitsToFloat(src_verts.words[base + 20u])
    );
    vec3 view_pos = vec3(0.0);
    for (int i = 0; i < 4; ++i) {
        float w = weights[i];
        if (w != 0.0) {
            mat4 bone = bones.mats[pc.bone_offset + joints[i]];
            view_pos += w * (bone * local).xyz;
        }
    }
    uint out_base = (pc.dst_vertex_offset + idx) * 3u;
    dst_pos.coords[out_base + 0u] = view_pos.x;
    dst_pos.coords[out_base + 1u] = view_pos.y;
    dst_pos.coords[out_base + 2u] = view_pos.z;
}
"#;

const RT_SHADOW_HEAD_WGSL: &str = r#"
enable wgpu_ray_query;

struct RtShadowPush {
    inv_proj: mat4x4<f32>,
    light_dir: vec4<f32>, // xyz = unit dir toward sun in view space, w = darkness
    params: vec4<f32>,    // x = sun_disk_radius, y = normal_bias, z = max_dist, w = unused
}

var<immediate> pc: RtShadowPush;

@group(0) @binding(0) var u_depth: texture_2d<f32>;
@group(0) @binding(1) var u_nearest: sampler;
@group(0) @binding(2) var u_tlas: acceleration_structure;
@group(0) @binding(4) var u_normal: texture_2d<f32>;
@group(0) @binding(3) var u_material: texture_2d<f32>;

fn view_pos(uv: vec2<f32>, d: f32) -> vec3<f32> {
    let clip = vec4<f32>(uv * 2.0 - vec2<f32>(1.0, 1.0), d, 1.0);
    let v = pc.inv_proj * clip;
    let sign_w = select(1.0, -1.0, v.w < 0.0);
    return (v.xyz / max(abs(v.w), 1e-6)) * sign_w;
}

fn view_z_only(uv: vec2<f32>, d: f32) -> f32 {
    let cx = uv.x * 2.0 - 1.0;
    let cy = uv.y * 2.0 - 1.0;
    let z = pc.inv_proj[0].z * cx + pc.inv_proj[1].z * cy + pc.inv_proj[2].z * d + pc.inv_proj[3].z;
    let w = pc.inv_proj[0].w * cx + pc.inv_proj[1].w * cy + pc.inv_proj[2].w * d + pc.inv_proj[3].w;
    let sign_w = select(1.0, -1.0, w < 0.0);
    return (z / max(abs(w), 1e-6)) * sign_w;
}

fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

"#;

const RT_SHADOW_SURFACE_WGSL: &str = r#"
fn shadow(v_uv: vec2<f32>, at: vec2<f32>) -> f32 {
    let center_d = textureSampleLevel(u_depth, u_nearest, v_uv, 0.0).r;
    if (center_d >= 0.9999 || center_d <= 0.0001) {
        return 1.0;
    }

    let dims = vec2<f32>(textureDimensions(u_depth, 0));
    let inv_size = vec2<f32>(1.0, 1.0) / dims;

    let p = view_pos(v_uv, center_d);
    let uvL = v_uv - vec2<f32>(inv_size.x, 0.0);
    let uvR = v_uv + vec2<f32>(inv_size.x, 0.0);
    let uvU = v_uv - vec2<f32>(0.0, inv_size.y);
    let uvD = v_uv + vec2<f32>(0.0, inv_size.y);
    let dL = textureSampleLevel(u_depth, u_nearest, uvL, 0.0).r;
    let dR = textureSampleLevel(u_depth, u_nearest, uvR, 0.0).r;
    let dU = textureSampleLevel(u_depth, u_nearest, uvU, 0.0).r;
    let dD = textureSampleLevel(u_depth, u_nearest, uvD, 0.0).r;

    let encoded = textureSampleLevel(u_normal, u_nearest, v_uv, 0.0);
    let smooth_n = encoded.xyz * 2.0 - vec3<f32>(1.0);
    let valid_normal = encoded.a > 0.99 && dot(smooth_n, smooth_n) > 0.5;
    var n: vec3<f32>;
    var zL: f32;
    var zR: f32;
    var zU: f32;
    var zD: f32;
    if (valid_normal) {
        n = smooth_n;
        zL = view_z_only(uvL, dL);
        zR = view_z_only(uvR, dR);
        zU = view_z_only(uvU, dU);
        zD = view_z_only(uvD, dD);
    } else {
        let pL = view_pos(uvL, dL);
        let pR = view_pos(uvR, dR);
        let pU = view_pos(uvU, dU);
        let pD = view_pos(uvD, dD);
        zL = pL.z;
        zR = pR.z;
        zU = pU.z;
        zD = pD.z;
        let dx = select(p - pL, pR - p, abs(zR - p.z) < abs(p.z - zL));
        let dy = select(p - pU, pD - p, abs(zD - p.z) < abs(p.z - zU));
        n = cross(dx, dy);
    }
    let n_len = length(n);
    if (n_len > 1e-6) {
        n = n / n_len;
        if (dot(n, -p) < 0.0) {
            n = -n;
        }
    } else {
        n = vec3<f32>(0.0, 0.0, 1.0);
    }

    let mat = textureSampleLevel(u_material, u_nearest, v_uv, 0.0);
    let is_skinned = mat.g >= 0.5;
    let sun = normalize(pc.light_dir.xyz);
    let ndotl = dot(n, sun);
    // Avoid a hard terminator on characters, especially with depth fallback.
    let fade = select(smoothstep(0.02, 0.15, ndotl), 1.0, is_skinned);
    if (fade <= 0.001) {
        return 1.0;
    }

    // Soften shadow darkening on hard 1-pixel silhouette depth jumps so 1x SAMPLE_ZERO
    // depth never carves a jagged dark halo onto an MSAA-resolved silhouette edge.
    let view_z = max(abs(p.z), 0.1);
    let edge_jump = max(
        max(abs(zR - p.z), abs(zL - p.z)),
        max(abs(zD - p.z), abs(zU - p.z)),
    ) / view_z;
    let edge_fade = 1.0 - smoothstep(0.08, 0.25, edge_jump) * 0.65;

    // Tangent frame around sun direction for soft sun-disk jitter.
    let up_hint = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(sun.y) > 0.9);
    let t = normalize(cross(up_hint, sun));
    let b = cross(sun, t);

    let slope = 1.0 - clamp(ndotl, 0.0, 1.0);
    let bias = max(pc.params.y, view_z * 0.0025) * (1.0 + 2.0 * slope);
    // Start beyond local folds, then ease in nearby character shadows in
    // view-space units. The same mesh can contain hair, face and clothes.
    let skin_near = 1.35;
    let t_min = select(max(0.08, view_z * 0.003), skin_near, is_skinned);
    let skin_offset = select(0.0, pc.params.y, valid_normal);
    let origin = p + n * select(bias, skin_offset, is_skinned);
    let max_dist = pc.params.z;

    // A wider, fixed disk on moving characters avoids crawling pixel noise.
    // On skinned meshes, trace 4 evenly spaced primary rays first and only trace the
    // 4 interleaved refinement rays on penumbra/contact boundaries (where primary rays
    // disagree or hit close-contact folds), halving rays in uniform interiors with zero
    // loss of edge smoothness.
    let disk_r = select(pc.params.x, 0.08, is_skinned);
    let ray_flags = 1u; // opaque, closest hit
    var rq: ray_query;
    var occluded = 0.0;

"#;

/// One of the rays of [`RT_SHADOW_ALL_RAYS_WGSL`], another for each pixel of a small block.
const RT_SHADOW_ONE_RAY_WGSL: &str = r#"
    let cell = vec2<u32>(at);
    let count = select(4u, 8u, is_skinned);
    let s = select((cell.x & 1u) + 2u * (cell.y & 1u), (cell.x & 3u) + 4u * (cell.y & 1u), is_skinned);
    let turn = select(ign(at), 0.0, is_skinned);
    let angle = (turn + f32(s) / f32(count)) * 6.2831853;
    let rad = disk_r * sqrt((f32(s) + 0.5) / f32(count));
    let dir = normalize(sun + (t * cos(angle) + b * sin(angle)) * rad);
    rayQueryInitialize(&rq, u_tlas, RayDesc(ray_flags, 0x01u, t_min, max_dist, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    if (hit.kind != 0u) {
        let dist_fade = 1.0 - smoothstep(20.0, max_dist, hit.t);
        let skin_hit = is_skinned && hit.instance_custom_data == 1u;
        occluded = dist_fade * select(1.0, 0.75 * smoothstep(skin_near, 5.0, hit.t), skin_hit);
    }
"#;

const RT_SHADOW_ALL_RAYS_WGSL: &str = r#"
    if (is_skinned) {
        var occ_sum = 0.0;
        var hits = 0u;
        for (var k = 0u; k < 4u; k = k + 1u) {
            let s = k * 2u;
            let angle = (f32(s) * 0.125) * 6.2831853;
            let rad = disk_r * sqrt((f32(s) + 0.5) * 0.125);
            let dir = normalize(sun + (t * cos(angle) + b * sin(angle)) * rad);
            rayQueryInitialize(&rq, u_tlas, RayDesc(ray_flags, 0x01u, t_min, max_dist, origin, dir));
            rayQueryProceed(&rq);
            let hit = rayQueryGetCommittedIntersection(&rq);
            if (hit.kind != 0u) {
                hits = hits + 1u;
                let dist_fade = 1.0 - smoothstep(20.0, max_dist, hit.t);
                let skin_hit = hit.instance_custom_data == 1u;
                let contact = select(1.0, 0.75 * smoothstep(skin_near, 5.0, hit.t), skin_hit);
                occ_sum = occ_sum + dist_fade * contact;
            }
        }
        if (hits == 0u) {
            occluded = 0.0;
        } else if (hits == 4u && occ_sum >= 3.96) {
            occluded = occ_sum * 0.25;
        } else {
            for (var k = 0u; k < 4u; k = k + 1u) {
                let s = k * 2u + 1u;
                let angle = (f32(s) * 0.125) * 6.2831853;
                let rad = disk_r * sqrt((f32(s) + 0.5) * 0.125);
                let dir = normalize(sun + (t * cos(angle) + b * sin(angle)) * rad);
                rayQueryInitialize(&rq, u_tlas, RayDesc(ray_flags, 0x01u, t_min, max_dist, origin, dir));
                rayQueryProceed(&rq);
                let hit = rayQueryGetCommittedIntersection(&rq);
                if (hit.kind != 0u) {
                    let dist_fade = 1.0 - smoothstep(20.0, max_dist, hit.t);
                    let skin_hit = hit.instance_custom_data == 1u;
                    let contact = select(1.0, 0.75 * smoothstep(skin_near, 5.0, hit.t), skin_hit);
                    occ_sum = occ_sum + dist_fade * contact;
                }
            }
            occluded = occ_sum * 0.125;
        }
    } else {
        let noise = ign(at);
        for (var s = 0u; s < 4u; s = s + 1u) {
            let angle = (noise + f32(s) * 0.25) * 6.2831853;
            let rad = disk_r * sqrt((f32(s) + 0.5) * 0.25);
            let dir = normalize(sun + (t * cos(angle) + b * sin(angle)) * rad);
            rayQueryInitialize(&rq, u_tlas, RayDesc(ray_flags, 0x01u, t_min, max_dist, origin, dir));
            rayQueryProceed(&rq);
            let hit = rayQueryGetCommittedIntersection(&rq);
            if (hit.kind != 0u) {
                let dist_fade = 1.0 - smoothstep(20.0, max_dist, hit.t);
                occluded = occluded + 0.25 * dist_fade;
            }
        }
    }

"#;

const RT_SHADOW_END_WGSL: &str = r#"
    let lit = 1.0 - occluded * pc.light_dir.w * fade * edge_fade;
    return lit;
}
"#;

/// The shadows at the picture's own size.
const RT_SHADOW_FULL_MAIN_WGSL: &str = r#"
@fragment
fn main(@location(0) v_uv: vec2<f32>, @builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let lit = shadow(v_uv, at.xy);
    return vec4<f32>(lit, lit, lit, 1.0);
}
"#;

/// At half its size: the middle of the first of the two depth pixels each pixel covers. A pixel's own
/// middle is on a border of the depth's pixels, where rounding picks one or the other from row to row
/// and column to column, and a neighbor one pixel away can read the same as the middle, which flattens
/// the normal and leaves lines across the shadows. All the passes work out `v_uv` alike, so that they
/// read the same one.
const RT_SHADOW_HALF_WGSL: &str = r#"
fn half_uv(at: vec2<f32>) -> vec2<f32> {
    let dims = vec2<f32>(textureDimensions(u_depth, 0));
    return (floor(at) * 2.0 + vec2<f32>(0.5)) / dims;
}
"#;

const RT_SHADOW_ONE_MAIN_WGSL: &str = r#"
@fragment
fn main(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let lit = shadow(half_uv(at.xy), at.xy);
    return vec4<f32>(lit, lit, lit, 1.0);
}
"#;

const RT_SHADOW_LIST_WGSL: &str = r#"
struct Unsettled {
    groups: ACCESS_COUNT,
    one_y: u32,
    one_z: u32,
    count: ACCESS_COUNT,
    cells: array<u32>,
}
@group(0) @binding(6) var u_whole: texture_storage_2d<r32float, write>;
@group(0) @binding(7) var<storage, ACCESS> unsettled: Unsettled;
"#;

/// Takes the shadow from the one ray of every pixel around where they agree, and lists the others.
///
/// The rays of neighbors go to different places of the sun's disk, so those of a soft edge do not agree.
const RT_SHADOW_SETTLE_WGSL: &str = r#"
@group(0) @binding(5) var u_first: texture_2d<f32>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(u_first, 0);
    if (any(id.xy >= size)) {
        return;
    }
    let cell = vec2<i32>(id.xy);
    let last = vec2<i32>(size) - vec2<i32>(1);
    var least = 1.0;
    var most = 0.0;
    var sum = 0.0;
    for (var y = -2; y <= 2; y = y + 1) {
        for (var x = -2; x <= 2; x = x + 1) {
            let near = textureLoad(u_first, clamp(cell + vec2<i32>(x, y), vec2<i32>(0), last), 0).r;
            least = min(least, near);
            most = max(most, near);
            sum = sum + near;
        }
    }
    if (most - least <= 0.012) {
        textureStore(u_whole, cell, vec4<f32>(sum / 25.0));
        return;
    }
    let place = atomicAdd(&unsettled.count, 1u);
    unsettled.cells[place] = id.x | (id.y << 16u);
    if (place % 64u == 0u) {
        atomicAdd(&unsettled.groups, 1u);
    }
}
"#;

/// Every ray for the listed pixels. The graphics card works on 64 at a time and waits for the slowest,
/// so a few among others would take as long as if all needed them.
const RT_SHADOW_REST_MAIN_WGSL: &str = r#"
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= unsettled.count) {
        return;
    }
    let packed = unsettled.cells[id.x];
    let cell = vec2<u32>(packed & 0xffffu, packed >> 16u);
    let at = vec2<f32>(cell) + vec2<f32>(0.5);
    textureStore(u_whole, vec2<i32>(cell), vec4<f32>(shadow(half_uv(at), at)));
}
"#;

/// Before the pixels in the list: how many groups of 64 there are, 1, 1, and how many pixels.
const SHADOW_LIST_HEAD: [u32; 4] = [0, 1, 1, 0];

/// The passes of the sun's shadows.
#[derive(Clone, Copy)]
enum ShadowShader {
    /// Every ray, at the picture's size.
    Full,
    /// One ray for each pixel at half the size.
    One,
    /// Settles the pixels whose neighbors agree with them.
    Settle,
    /// Every ray for the rest.
    Rest,
}

impl ShadowShader {
    fn source(self) -> String {
        let list = |access, count| RT_SHADOW_LIST_WGSL.replace("ACCESS_COUNT", count).replace("ACCESS", access);
        let (head, surface, end) = (RT_SHADOW_HEAD_WGSL, RT_SHADOW_SURFACE_WGSL, RT_SHADOW_END_WGSL);
        match self {
            Self::Full => [head, surface, RT_SHADOW_ALL_RAYS_WGSL, end, RT_SHADOW_FULL_MAIN_WGSL].concat(),
            Self::One => [head, surface, RT_SHADOW_ONE_RAY_WGSL, end, RT_SHADOW_HALF_WGSL, RT_SHADOW_ONE_MAIN_WGSL].concat(),
            Self::Settle => [&list("read_write", "atomic<u32>"), RT_SHADOW_SETTLE_WGSL].concat(),
            Self::Rest => [head, surface, RT_SHADOW_ALL_RAYS_WGSL, end, RT_SHADOW_HALF_WGSL, &list("read", "u32"), RT_SHADOW_REST_MAIN_WGSL].concat(),
        }
    }

    fn stage(self) -> naga::ShaderStage {
        match self {
            Self::Full | Self::One => naga::ShaderStage::Fragment,
            Self::Settle | Self::Rest => naga::ShaderStage::Compute,
        }
    }

    unsafe fn module(self, device: &ash::Device) -> Result<vk::ShaderModule, RenderError> {
        let words = shader::compile_wgsl_ray_query_to_spirv(&self.source(), self.stage(), "main")
            .map_err(RenderError::ShaderCompile)?;
        Ok(device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)?)
    }
}

/// Full-resolution edge-aware bilateral upsample & multiplicative composite for half-res RT shadows.
/// Uses depth, smooth normals, and skinned/rigid surface boundaries so silhouettes stay razor-sharp.
const RT_SHADOW_COMPOSITE_FRAG_GLSL: &str = r#"#version 450
layout(set = 0, binding = 0) uniform texture2D u_shadow;
layout(set = 0, binding = 1) uniform texture2D u_depth;
layout(set = 0, binding = 2) uniform texture2D u_normal;
layout(set = 0, binding = 3) uniform texture2D u_material;
layout(set = 0, binding = 4) uniform sampler u_nearest;

layout(push_constant) uniform RtCompositePush {
    mat4 inv_proj;
    vec4 params; // xy = 1 / half_size, zw = half_size
} pc;

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 out_color;

float view_z_only(vec2 uv, float d) {
    vec2 c = uv * 2.0 - 1.0;
    float z = pc.inv_proj[0].z * c.x + pc.inv_proj[1].z * c.y + pc.inv_proj[2].z * d + pc.inv_proj[3].z;
    float w = pc.inv_proj[0].w * c.x + pc.inv_proj[1].w * c.y + pc.inv_proj[2].w * d + pc.inv_proj[3].w;
    return (z / max(abs(w), 1e-6)) * (w < 0.0 ? -1.0 : 1.0);
}

void main() {
    float center_d = texture(sampler2D(u_depth, u_nearest), v_uv).r;
    if (center_d >= 0.9999 || center_d <= 0.0001) {
        out_color = vec4(1.0);
        return;
    }

    float center_z = abs(view_z_only(v_uv, center_d));
    vec4 center_enc = texture(sampler2D(u_normal, u_nearest), v_uv);
    vec3 center_n = center_enc.xyz * 2.0 - 1.0;
    bool center_n_ok = center_enc.a > 0.99 && dot(center_n, center_n) > 0.5;
    if (center_n_ok) {
        center_n = normalize(center_n);
    }
    vec4 center_mat = texture(sampler2D(u_material, u_nearest), v_uv);
    bool center_skinned = center_mat.g >= 0.5;

    vec2 half_coord = v_uv * pc.params.zw;
    vec2 base_cell = floor(half_coord);
    float z_sigma = max(0.18, center_z * 0.035);

    float sum = 0.0;
    float wsum = 0.0;
    float best_val = 1.0;
    float best_w = -1.0;

    // 3x3 bilateral kernel aligned to exact half-res texel centers so depth/normal/material
    // keys match the exact full-res texels traced by the half-res shadow shader.
    for (int oy = -1; oy <= 1; ++oy) {
        for (int ox = -1; ox <= 1; ++ox) {
            vec2 cell = clamp(base_cell + vec2(float(ox), float(oy)), vec2(0.0), pc.params.zw - vec2(1.0));
            vec2 tap_center = cell + vec2(0.5);
            // the depth pixel the half-size pass traced from (`half_uv`), not a border between two
            vec2 tap_uv = (cell * 2.0 + vec2(0.5)) / vec2(textureSize(sampler2D(u_depth, u_nearest), 0));

            float s_val = texture(sampler2D(u_shadow, u_nearest), tap_uv).r;
            float tap_d = texture(sampler2D(u_depth, u_nearest), tap_uv).r;
            if (tap_d >= 0.9999 || tap_d <= 0.0001) {
                continue;
            }
            float tap_z = abs(view_z_only(tap_uv, tap_d));
            float z_diff = abs(tap_z - center_z);
            float wz = exp(-z_diff / z_sigma);

            float wn = 1.0;
            if (center_n_ok) {
                vec4 tap_enc = texture(sampler2D(u_normal, u_nearest), tap_uv);
                vec3 tap_n = tap_enc.xyz * 2.0 - 1.0;
                if (tap_enc.a > 0.99 && dot(tap_n, tap_n) > 0.5) {
                    wn = pow(max(dot(center_n, normalize(tap_n)), 0.0), 4.0);
                }
            }

            vec4 tap_mat = texture(sampler2D(u_material, u_nearest), tap_uv);
            bool tap_skinned = tap_mat.g >= 0.5;
            float ws_kind = (tap_skinned == center_skinned) ? 1.0 : 0.05;

            vec2 dpos = tap_center - half_coord;
            float wsp = exp(-0.5 * dot(dpos, dpos) / 0.9);
            float w = wsp * wz * wn * ws_kind;

            if (w > best_w) {
                best_w = w;
                best_val = s_val;
            }
            sum += s_val * w;
            wsum += w;
        }
    }

    float lit = (wsum > 1e-4) ? (sum / wsum) : best_val;
    out_color = vec4(lit, lit, lit, 1.0);
}
"#;

/// Hardware ray-traced reflections: traces a true 3D reflection ray against TLAS,
/// reprojects on-screen hits into the rendered scene color buffer, and falls back to
/// sky/sun specular for misses or off-screen hits.
const RT_REFL_FRAG_WGSL: &str = r#"
enable wgpu_ray_query;

struct RtReflPush {
    inv_proj: mat4x4<f32>,
    proj: mat4x4<f32>,
    light_dir: vec4<f32>, // xyz = unit sun dir in view space, w = strength (0..1)
    params: vec4<f32>,    // x = normal_bias (0.08), y = max_dist (350.0), z = unused, w = unused
}

var<immediate> pc: RtReflPush;

@group(0) @binding(0) var u_depth: texture_2d<f32>;
@group(0) @binding(1) var u_nearest: sampler;
@group(0) @binding(2) var u_tlas: acceleration_structure;
@group(0) @binding(5) var u_normal: texture_2d<f32>;
@group(0) @binding(6) var u_material: texture_2d<f32>;
@group(0) @binding(3) var u_scene: texture_2d<f32>;
@group(0) @binding(4) var u_linear: sampler;

fn view_pos(uv: vec2<f32>, d: f32) -> vec3<f32> {
    let clip = vec4<f32>(uv * 2.0 - vec2<f32>(1.0, 1.0), d, 1.0);
    let v = pc.inv_proj * clip;
    let sign_w = select(1.0, -1.0, v.w < 0.0);
    return (v.xyz / max(abs(v.w), 1e-6)) * sign_w;
}

@fragment
fn main(@location(0) v_uv: vec2<f32>) -> @location(0) vec4<f32> {
    let center_d = textureSample(u_depth, u_nearest, v_uv).r;
    if (center_d >= 0.9999 || center_d <= 0.0001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let mat = textureSample(u_material, u_nearest, v_uv);
    let surf_refl = mat.r;
    if (surf_refl <= 0.004) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let p = view_pos(v_uv, center_d);
    let view_z = max(abs(p.z), 0.1);
    let dist_fade = smoothstep(320.0, 100.0, view_z);
    if (dist_fade <= 0.001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let encoded = textureSample(u_normal, u_nearest, v_uv);
    let smooth_n = encoded.xyz * 2.0 - vec3<f32>(1.0);
    let valid_normal = encoded.a > 0.99 && dot(smooth_n, smooth_n) > 0.5;
    var n: vec3<f32>;
    if (valid_normal) {
        n = smooth_n;
    } else {
        let dims = vec2<f32>(textureDimensions(u_depth, 0));
        let inv_size = vec2<f32>(1.0, 1.0) / dims;
        let dL = textureSample(u_depth, u_nearest, v_uv - vec2<f32>(inv_size.x, 0.0)).r;
        let dR = textureSample(u_depth, u_nearest, v_uv + vec2<f32>(inv_size.x, 0.0)).r;
        let dU = textureSample(u_depth, u_nearest, v_uv - vec2<f32>(0.0, inv_size.y)).r;
        let dD = textureSample(u_depth, u_nearest, v_uv + vec2<f32>(0.0, inv_size.y)).r;
        let pL = view_pos(v_uv - vec2<f32>(inv_size.x, 0.0), dL);
        let pR = view_pos(v_uv + vec2<f32>(inv_size.x, 0.0), dR);
        let pU = view_pos(v_uv - vec2<f32>(0.0, inv_size.y), dU);
        let pD = view_pos(v_uv + vec2<f32>(0.0, inv_size.y), dD);
        let dx = select(p - pL, pR - p, abs(pR.z - p.z) < abs(p.z - pL.z));
        let dy = select(p - pU, pD - p, abs(pD.z - p.z) < abs(p.z - pU.z));
        n = cross(dx, dy);
    }
    let n_len = length(n);
    if (n_len < 1e-6) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    n = n / n_len;
    if (dot(n, -p) < 0.0) {
        n = -n;
    }

    let view_dir = normalize(p);
    let ndotv = clamp(dot(n, -view_dir), 0.0, 1.0);
    let fresnel = 0.06 + 0.94 * pow(1.0 - ndotv, 4.0);
    let refl_dir = normalize(reflect(view_dir, n));
    let origin = p + n * pc.params.x;
    let max_dist = pc.params.y;

    var rq: ray_query;
    rayQueryInitialize(&rq, u_tlas, RayDesc(1u, 0x02u, 0.08, max_dist, origin, refl_dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);

    let sun = normalize(pc.light_dir.xyz);
    var refl_color = vec3<f32>(0.0, 0.0, 0.0);
    var confidence = 0.0;

    if (hit.kind != 0u) {
        let hit_p = origin + refl_dir * hit.t;
        let clip = pc.proj * vec4<f32>(hit_p, 1.0);
        if (clip.w > 1e-4) {
            let ndc = clip.xyz / clip.w;
            let hit_uv = ndc.xy * 0.5 + vec2<f32>(0.5, 0.5);
            if (hit_uv.x > 0.0 && hit_uv.x < 1.0 && hit_uv.y > 0.0 && hit_uv.y < 1.0 && ndc.z > 0.0 && ndc.z < 1.0) {
                let sample_d = textureSample(u_depth, u_nearest, hit_uv).r;
                let sample_p = view_pos(hit_uv, sample_d);
                let z_err = abs(sample_p.z - hit_p.z);
                if (z_err < max(6.0, abs(hit_p.z) * 0.12)) {
                    let edge = min(hit_uv, vec2<f32>(1.0, 1.0) - hit_uv);
                    let edge_fade = smoothstep(0.0, 0.06, min(edge.x, edge.y));
                    let dist_atten = 1.0 - smoothstep(max_dist * 0.4, max_dist, hit.t);
                    refl_color = textureSample(u_scene, u_linear, hit_uv).rgb;
                    confidence = edge_fade * dist_atten;
                }
            }
        }
    } else {
        // Unoccluded ray hit sky: add subtle sun specular glint.
        let sun_spec = pow(max(dot(refl_dir, sun), 0.0), 48.0);
        if (sun_spec > 0.01) {
            refl_color = vec3<f32>(1.0, 0.96, 0.88) * sun_spec;
            confidence = 0.45 * sun_spec;
        }
    }

    let alpha = clamp(fresnel * pc.light_dir.w * surf_refl * dist_fade * confidence, 0.0, 0.78);
    return vec4<f32>(refl_color, alpha);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct SkinPush {
    bone_offset: u32,
    vertex_count: u32,
    dst_vertex_offset: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RtShadowPush {
    inv_proj: [f32; 16],
    light_dir: [f32; 4],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RtCompositePush {
    inv_proj: [f32; 16],
    params: [f32; 4],
}

/// Above this width (e.g. 2x/4x/8x), RT sun shadows trace at half resolution
/// and upsample via an edge-aware bilateral pass. At 1x and in small unit tests (`<= 640`),
/// shadows trace at full resolution directly.
const HALF_RES_SHADOW_MIN_WIDTH: u32 = 640;
const FIRST_SHADOW_FORMAT: vk::Format = vk::Format::R8_UNORM;
/// Every device can store to it from a shader, unlike to `R8_UNORM`.
const HALF_SHADOW_FORMAT: vk::Format = vk::Format::R32_SFLOAT;

#[repr(C)]
#[derive(Clone, Copy)]
struct RtReflPush {
    inv_proj: [f32; 16],
    proj: [f32; 16],
    light_dir: [f32; 4],
    params: [f32; 4],
}

/// Instances that shadow rays hit, as the shadow shader's `RayDesc` has it.
const SHADOW_RAYS: u8 = 0x01;
/// Instances that reflection rays hit, as the reflection shader's `RayDesc` has it.
const REFLECTION_RAYS: u8 = 0x02;

/// The mask of an instance for these rays, 0 if it needs no place in the TLAS.
pub(crate) fn rays(shadow: bool, reflection: bool) -> u8 {
    u8::from(shadow) * SHADOW_RAYS | u8::from(reflection) * REFLECTION_RAYS
}

/// One opaque mesh instance to include in the per-frame TLAS.
pub(crate) struct RtInstance<'a> {
    pub mesh_key: MeshKey,
    pub mesh: &'a GpuMesh,
    pub skinned: bool,
    pub bone_offset: u32,
    /// Column-major 4x4 view-model matrix for rigid meshes (unused for skinned meshes).
    pub view_model: [f32; 16],
    /// which rays hit it, see [`rays`]
    pub rays: u8,
}

struct DeviceBuf {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    size: u64,
    address: u64,
}

impl DeviceBuf {
    unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        size: u64,
        usage: vk::BufferUsageFlags,
        memory_props: vk::MemoryPropertyFlags,
    ) -> Result<Self, RenderError> {
        let alloc_size = size.max(64);
        let buffer = device.create_buffer(
            &vk::BufferCreateInfo::default()
                .size(alloc_size)
                .usage(usage | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS)
                .sharing_mode(vk::SharingMode::EXCLUSIVE),
            None,
        )?;
        let req = device.get_buffer_memory_requirements(buffer);
        let mem_type = find_memory_type(instance, physical_device, req.memory_type_bits, memory_props)?;
        let mut flags_info =
            vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(mem_type)
            .push_next(&mut flags_info);
        let memory = match device.allocate_memory(&alloc_info, None) {
            Ok(mem) => mem,
            Err(err) => {
                device.destroy_buffer(buffer, None);
                return Err(RenderError::Vulkan(err));
            }
        };
        if let Err(err) = device.bind_buffer_memory(buffer, memory, 0) {
            device.free_memory(memory, None);
            device.destroy_buffer(buffer, None);
            return Err(RenderError::Vulkan(err));
        }
        let address =
            device.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(buffer));
        Ok(Self {
            buffer,
            memory,
            size: alloc_size,
            address,
        })
    }

    unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_buffer(self.buffer, None);
        device.free_memory(self.memory, None);
    }
}

struct Blas {
    handle: vk::AccelerationStructureKHR,
    buf: DeviceBuf,
    address: u64,
}

impl Blas {
    unsafe fn destroy(
        &self,
        as_loader: &ash::khr::acceleration_structure::Device,
        device: &ash::Device,
    ) {
        as_loader.destroy_acceleration_structure(self.handle, None);
        self.buf.destroy(device);
    }
}

/// The shadows at half the picture's size.
struct HalfShadowTarget {
    size: [u32; 2],
    /// one ray for each pixel
    first_image: vk::Image,
    first_memory: vk::DeviceMemory,
    first_view: vk::ImageView,
    framebuffer: vk::Framebuffer,
    /// the shadows, which the composite reads
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    /// [`SHADOW_LIST_HEAD`] and the pixels that get every ray
    list: DeviceBuf,
}

impl HalfShadowTarget {
    unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        render_pass: vk::RenderPass,
        size: [u32; 2],
    ) -> Result<Self, RenderError> {
        let [width, height] = size;
        let picture = |format, usage| {
            create_image_and_view(
                instance,
                physical_device,
                device,
                width,
                height,
                1,
                1,
                format,
                usage | vk::ImageUsageFlags::SAMPLED,
                vk::ImageAspectFlags::COLOR,
            )
        };
        let (first_image, first_memory, first_view) =
            picture(FIRST_SHADOW_FORMAT, vk::ImageUsageFlags::COLOR_ATTACHMENT)?;
        let mut made = Self {
            size,
            first_image,
            first_memory,
            first_view,
            framebuffer: vk::Framebuffer::null(),
            image: vk::Image::null(),
            memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
            list: DeviceBuf { buffer: vk::Buffer::null(), memory: vk::DeviceMemory::null(), size: 0, address: 0 },
        };
        // destroying what is still null does nothing
        let mut finish = || -> Result<(), RenderError> {
            let attachments = [first_view];
            made.framebuffer = device.create_framebuffer(
                &vk::FramebufferCreateInfo::default()
                    .render_pass(render_pass)
                    .attachments(&attachments)
                    .width(width)
                    .height(height)
                    .layers(1),
                None,
            )?;
            (made.image, made.memory, made.view) = picture(HALF_SHADOW_FORMAT, vk::ImageUsageFlags::STORAGE)?;
            made.list = DeviceBuf::new(
                instance,
                physical_device,
                device,
                std::mem::size_of_val(&SHADOW_LIST_HEAD) as u64 + u64::from(width) * u64::from(height) * 4,
                vk::BufferUsageFlags::STORAGE_BUFFER
                    | vk::BufferUsageFlags::INDIRECT_BUFFER
                    | vk::BufferUsageFlags::TRANSFER_DST,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            )?;
            Ok(())
        };
        if let Err(err) = finish() {
            made.destroy(device);
            return Err(err);
        }
        Ok(made)
    }

    unsafe fn memory_bytes(&self, device: &ash::Device) -> u64 {
        [self.first_image, self.image].iter().map(|image| device.get_image_memory_requirements(*image).size).sum::<u64>()
            + device.get_buffer_memory_requirements(self.list.buffer).size
    }

    unsafe fn destroy(&self, device: &ash::Device) {
        self.list.destroy(device);
        device.destroy_image_view(self.view, None);
        device.destroy_image(self.image, None);
        device.free_memory(self.memory, None);
        device.destroy_framebuffer(self.framebuffer, None);
        device.destroy_image_view(self.first_view, None);
        device.destroy_image(self.first_image, None);
        device.free_memory(self.first_memory, None);
    }
}

struct ReflTargets {
    /// Non-owning handle to the renderer's shared scratch color image.
    scene_copy_image: vk::Image,
    refl_framebuffer: vk::Framebuffer,
}

impl ReflTargets {
    unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_framebuffer(self.refl_framebuffer, None);
    }
}

struct ApplyTargets {
    size: [u32; 2],
    depth_only_view: vk::ImageView,
    color_framebuffer: vk::Framebuffer,
    shadow_half: Option<HalfShadowTarget>,
    refl: Option<ReflTargets>,
}

impl ApplyTargets {
    #[allow(clippy::too_many_arguments)]
    unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        apply_render_pass: vk::RenderPass,
        half_shadow_render_pass: vk::RenderPass,
        refl_render_pass: vk::RenderPass,
        color_view: vk::ImageView,
        depth_image: vk::Image,
        depth_format: vk::Format,
        size: [u32; 2],
        need_shadows: bool,
        full_res_shadows: bool,
        scene_copy: Option<(vk::Image, vk::ImageView)>,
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
        let color_framebuffer = device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(apply_render_pass)
                .attachments(&attachments)
                .width(size[0])
                .height(size[1])
                .layers(1),
            None,
        )?;
        let shadow_half =
            if need_shadows && !full_res_shadows && size[0] > HALF_RES_SHADOW_MIN_WIDTH {
            let half = size.map(|side| side.div_ceil(2).max(1));
            match HalfShadowTarget::new(instance, physical_device, device, half_shadow_render_pass, half) {
                Ok(target) => Some(target),
                Err(err) => {
                    device.destroy_framebuffer(color_framebuffer, None);
                    device.destroy_image_view(depth_only_view, None);
                    return Err(err);
                }
            }
        } else {
            None
        };
        let refl = if let Some((scene_copy_image, _)) = scene_copy {
            let refl_framebuffer = match device.create_framebuffer(
                &vk::FramebufferCreateInfo::default()
                    .render_pass(refl_render_pass)
                    .attachments(&attachments)
                    .width(size[0])
                    .height(size[1])
                    .layers(1),
                None,
            ) {
                Ok(fb) => fb,
                Err(err) => {
                    if let Some(sh) = shadow_half {
                        sh.destroy(device);
                    }
                    device.destroy_framebuffer(color_framebuffer, None);
                    device.destroy_image_view(depth_only_view, None);
                    return Err(RenderError::Vulkan(err));
                }
            };
            Some(ReflTargets {
                scene_copy_image,
                refl_framebuffer,
            })
        } else {
            None
        };
        Ok(Self {
            size,
            depth_only_view,
            color_framebuffer,
            shadow_half,
            refl,
        })
    }

    unsafe fn destroy(&self, device: &ash::Device) {
        if let Some(refl) = &self.refl {
            refl.destroy(device);
        }
        if let Some(sh) = &self.shadow_half {
            sh.destroy(device);
        }
        device.destroy_framebuffer(self.color_framebuffer, None);
        device.destroy_image_view(self.depth_only_view, None);
    }
}

pub(crate) struct RtPass {
    as_loader: ash::khr::acceleration_structure::Device,
    scratch_align: u64,

    // Compute skinning pipeline (for dynamic skinned BLASes)
    skin_set_layout: vk::DescriptorSetLayout,
    skin_pipeline_layout: vk::PipelineLayout,
    skin_pipeline: vk::Pipeline,
    skin_pool: vk::DescriptorPool,
    skin_sets: Vec<vk::DescriptorSet>,
    skinned_vb: Option<DeviceBuf>,

    // Fullscreen RT shadow apply pass (direct at <= 640px, or bilateral composite at > 640px)
    apply_render_pass: vk::RenderPass,
    apply_set_layout: vk::DescriptorSetLayout,
    apply_pipeline_layout: vk::PipelineLayout,
    apply_pipeline: vk::Pipeline,
    half_shadow_render_pass: vk::RenderPass,
    /// one ray for each pixel
    half_shadow_pipeline: vk::Pipeline,
    /// then those that settles, and the rest
    settle_pipeline: vk::Pipeline,
    rest_pipeline: vk::Pipeline,
    shadow_compute_layout: vk::PipelineLayout,
    composite_set_layout: vk::DescriptorSetLayout,
    composite_pipeline_layout: vk::PipelineLayout,
    composite_pipeline: vk::Pipeline,
    apply_pool: vk::DescriptorPool,
    apply_set: vk::DescriptorSet,
    composite_set: vk::DescriptorSet,

    // Full-res RT reflections (alpha-blended onto color_image)
    refl_render_pass: vk::RenderPass,
    refl_set_layout: vk::DescriptorSetLayout,
    refl_pipeline_layout: vk::PipelineLayout,
    refl_pipeline: vk::Pipeline,
    refl_set: vk::DescriptorSet,

    nearest_sampler: vk::Sampler,
    linear_sampler: vk::Sampler,

    // Acceleration structures & scratch
    static_blases: HashMap<MeshKey, Blas>,
    frame_blases: Vec<Blas>,
    tlas: Option<Blas>,
    instance_buf: Option<DeviceBuf>,
    scratch_buf: Option<DeviceBuf>,

    apply: Option<ApplyTargets>,
    bound_color: vk::ImageView,
    bound_depth: vk::Image,
    bound_normal: vk::ImageView,
    bound_material: vk::ImageView,
    bound_scene_copy: vk::ImageView,
    bound_need_shadows: bool,
    bound_full_res_shadows: bool,
    bound_need_refl: bool,
}

impl RtPass {
    pub unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        color_format: vk::Format,
    ) -> Result<Self, RenderError> {
        let as_loader = ash::khr::acceleration_structure::Device::new(instance, device);
        let mut as_props = vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
        let mut props2 = vk::PhysicalDeviceProperties2::default().push_next(&mut as_props);
        instance.get_physical_device_properties2(physical_device, &mut props2);
        let scratch_align =
            u64::from(as_props.min_acceleration_structure_scratch_offset_alignment).max(256);

        let nearest_sampler = create_clamp_sampler(device, vk::Filter::NEAREST)?;
        let linear_sampler = create_clamp_sampler(device, vk::Filter::LINEAR)?;

        // Compute skinning pipeline
        let skin_bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(2)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        let skin_set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&skin_bindings),
            None,
        )?;
        let skin_pc = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::COMPUTE,
            offset: 0,
            size: std::mem::size_of::<SkinPush>() as u32,
        }];
        let skin_pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&[skin_set_layout])
                .push_constant_ranges(&skin_pc),
            None,
        )?;
        let skin_words = shader::compile_glsl_to_spirv(SKIN_COMP_GLSL, naga::ShaderStage::Compute)
            .map_err(RenderError::ShaderCompile)?;
        let skin_module = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&skin_words),
            None,
        )?;
        let entry = c"main";
        let skin_stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(skin_module)
            .name(entry);
        let skin_pipeline = match device.create_compute_pipelines(
            vk::PipelineCache::null(),
            &[vk::ComputePipelineCreateInfo::default()
                .stage(skin_stage)
                .layout(skin_pipeline_layout)],
            None,
        ) {
            Ok(pipes) => {
                device.destroy_shader_module(skin_module, None);
                pipes[0]
            }
            Err((_, err)) => {
                device.destroy_shader_module(skin_module, None);
                return Err(RenderError::Vulkan(err));
            }
        };
        const MAX_SKIN_SETS: u32 = 128;
        let skin_pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(MAX_SKIN_SETS)
                .pool_sizes(&[vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::STORAGE_BUFFER,
                    descriptor_count: MAX_SKIN_SETS * 3,
                }]),
            None,
        )?;
        let layouts = vec![skin_set_layout; MAX_SKIN_SETS as usize];
        let skin_sets = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(skin_pool)
                .set_layouts(&layouts),
        )?;

        // Fullscreen RT shadow apply pass (multiplicative blend onto color_image)
        let apply_attachment = [vk::AttachmentDescription::default()
            .format(color_format)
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
        let apply_dep = [vk::SubpassDependency::default()
            .src_subpass(vk::SUBPASS_EXTERNAL)
            .dst_subpass(0)
            .src_stage_mask(
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                    | vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
            )
            .dst_stage_mask(
                vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            )
            .src_access_mask(
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                    | vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR,
            )
            .dst_access_mask(
                vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR
                    | vk::AccessFlags::COLOR_ATTACHMENT_READ
                    | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            )];
        let apply_render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&apply_attachment)
                .subpasses(&apply_subpass)
                .dependencies(&apply_dep),
            None,
        )?;

        // the last three are written only for shadows at half the size, whose passes alone use them
        let apply_bindings = [
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::DescriptorType::SAMPLER,
            vk::DescriptorType::ACCELERATION_STRUCTURE_KHR,
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::DescriptorType::STORAGE_IMAGE,
            vk::DescriptorType::STORAGE_BUFFER,
        ];
        let apply_bindings: Vec<_> = (0..)
            .zip(apply_bindings)
            .map(|(binding, kind)| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(binding)
                    .descriptor_type(kind)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT | vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        let apply_set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&apply_bindings),
            None,
        )?;
        let apply_pc = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::FRAGMENT,
            offset: 0,
            size: std::mem::size_of::<RtShadowPush>() as u32,
        }];
        let apply_pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&[apply_set_layout])
                .push_constant_ranges(&apply_pc),
            None,
        )?;

        let vert_words =
            shader::compile_glsl_to_spirv(FULLSCREEN_VERT_GLSL, naga::ShaderStage::Vertex)
                .map_err(RenderError::ShaderCompile)?;
        let vert_module = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&vert_words),
            None,
        )?;
        let mut shadow_modules = Vec::with_capacity(4);
        for shader in [ShadowShader::Full, ShadowShader::One, ShadowShader::Settle, ShadowShader::Rest] {
            match shader.module(device) {
                Ok(module) => shadow_modules.push(module),
                Err(err) => {
                    for module in shadow_modules {
                        device.destroy_shader_module(module, None);
                    }
                    device.destroy_shader_module(vert_module, None);
                    return Err(err);
                }
            }
        }

        let [stages, half_stages] = [0, 1].map(|which| {
            [
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(vert_module)
                    .name(entry),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(shadow_modules[which])
                    .name(entry),
            ]
        });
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
        let multisampling = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(false)
            .depth_write_enable(false);
        let blend_att = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::DST_COLOR)
            .dst_color_blend_factor(vk::BlendFactor::ZERO)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ZERO)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(
                vk::ColorComponentFlags::R
                    | vk::ColorComponentFlags::G
                    | vk::ColorComponentFlags::B,
            )];
        let color_blending =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_att);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_state =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);

        // Half-res RT shadow pass (R8_UNORM, no blend, final layout SHADER_READ_ONLY_OPTIMAL)
        let half_attachment = [vk::AttachmentDescription::default()
            .format(FIRST_SHADOW_FORMAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let half_subpass = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&apply_color_ref)];
        let half_deps = [
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                .src_stage_mask(vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR)
                .dst_stage_mask(vk::PipelineStageFlags::FRAGMENT_SHADER)
                .src_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR)
                .dst_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .dst_stage_mask(vk::PipelineStageFlags::FRAGMENT_SHADER)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ),
        ];
        let half_shadow_render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&half_attachment)
                .subpasses(&half_subpass)
                .dependencies(&half_deps),
            None,
        )?;
        let half_blend_att = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(false)
            .color_write_mask(vk::ColorComponentFlags::R)];
        let half_blending =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&half_blend_att);

        let drawn = match device.create_graphics_pipelines(
            vk::PipelineCache::null(),
            &[
                vk::GraphicsPipelineCreateInfo::default()
                    .stages(&stages)
                    .vertex_input_state(&vertex_input)
                    .input_assembly_state(&input_assembly)
                    .viewport_state(&viewport_state)
                    .rasterization_state(&rasterizer)
                    .multisample_state(&multisampling)
                    .depth_stencil_state(&depth_stencil)
                    .color_blend_state(&color_blending)
                    .dynamic_state(&dynamic_state)
                    .layout(apply_pipeline_layout)
                    .render_pass(apply_render_pass)
                    .subpass(0),
                vk::GraphicsPipelineCreateInfo::default()
                    .stages(&half_stages)
                    .vertex_input_state(&vertex_input)
                    .input_assembly_state(&input_assembly)
                    .viewport_state(&viewport_state)
                    .rasterization_state(&rasterizer)
                    .multisample_state(&multisampling)
                    .depth_stencil_state(&depth_stencil)
                    .color_blend_state(&half_blending)
                    .dynamic_state(&dynamic_state)
                    .layout(apply_pipeline_layout)
                    .render_pass(half_shadow_render_pass)
                    .subpass(0),
            ],
            None,
        ) {
            Ok(pipes) => Ok((pipes[0], pipes[1])),
            Err((_, err)) => Err(err),
        };
        let compute_pc = [apply_pc[0].stage_flags(vk::ShaderStageFlags::COMPUTE)];
        let shadow_compute_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&[apply_set_layout])
                .push_constant_ranges(&compute_pc),
            None,
        )?;
        let computed = [2, 3].map(|which| {
            vk::ComputePipelineCreateInfo::default()
                .stage(
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::COMPUTE)
                        .module(shadow_modules[which])
                        .name(entry),
                )
                .layout(shadow_compute_layout)
        });
        let computed = device.create_compute_pipelines(vk::PipelineCache::null(), &computed, None);
        for module in shadow_modules {
            device.destroy_shader_module(module, None);
        }
        let ((apply_pipeline, half_shadow_pipeline), (settle_pipeline, rest_pipeline)) =
            match (drawn, computed) {
                (Ok(drawn), Ok(pipes)) => (drawn, (pipes[0], pipes[1])),
                (Err(err), _) | (_, Err((_, err))) => {
                    device.destroy_shader_module(vert_module, None);
                    return Err(RenderError::Vulkan(err));
                }
            };

        // Full-res bilateral composite pass for half-res RT shadows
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
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(3)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(4)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let composite_set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&composite_bindings),
            None,
        )?;
        let composite_pc = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::FRAGMENT,
            offset: 0,
            size: std::mem::size_of::<RtCompositePush>() as u32,
        }];
        let composite_pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&[composite_set_layout])
                .push_constant_ranges(&composite_pc),
            None,
        )?;
        let comp_words = shader::compile_glsl_to_spirv(
            RT_SHADOW_COMPOSITE_FRAG_GLSL,
            naga::ShaderStage::Fragment,
        )
        .map_err(RenderError::ShaderCompile)?;
        let comp_mod = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&comp_words),
            None,
        )?;
        let comp_stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert_module)
                .name(entry),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(comp_mod)
                .name(entry),
        ];
        let composite_pipeline = match device.create_graphics_pipelines(
            vk::PipelineCache::null(),
            &[vk::GraphicsPipelineCreateInfo::default()
                .stages(&comp_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterizer)
                .multisample_state(&multisampling)
                .depth_stencil_state(&depth_stencil)
                .color_blend_state(&color_blending)
                .dynamic_state(&dynamic_state)
                .layout(composite_pipeline_layout)
                .render_pass(apply_render_pass)
                .subpass(0)],
            None,
        ) {
            Ok(pipes) => {
                device.destroy_shader_module(comp_mod, None);
                pipes[0]
            }
            Err((_, err)) => {
                device.destroy_shader_module(comp_mod, None);
                device.destroy_shader_module(vert_module, None);
                return Err(RenderError::Vulkan(err));
            }
        };

        // Full-res RT reflections render pass & pipeline (alpha blend onto color_image)
        let refl_render_pass = device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&apply_attachment)
                .subpasses(&apply_subpass)
                .dependencies(&apply_dep),
            None,
        )?;
        let refl_bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(5)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(6)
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
            vk::DescriptorSetLayoutBinding::default()
                .binding(2)
                .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(3)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(4)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let refl_set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&refl_bindings),
            None,
        )?;
        let refl_pc = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::FRAGMENT,
            offset: 0,
            size: std::mem::size_of::<RtReflPush>() as u32,
        }];
        let refl_pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&[refl_set_layout])
                .push_constant_ranges(&refl_pc),
            None,
        )?;
        let refl_words = shader::compile_wgsl_ray_query_to_spirv(
            RT_REFL_FRAG_WGSL,
            naga::ShaderStage::Fragment,
            "main",
        )
        .map_err(RenderError::ShaderCompile)?;
        let refl_mod = device.create_shader_module(
            &vk::ShaderModuleCreateInfo::default().code(&refl_words),
            None,
        )?;
        let refl_stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert_module)
                .name(entry),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(refl_mod)
                .name(entry),
        ];
        let refl_blend_att = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ZERO)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(
                vk::ColorComponentFlags::R
                    | vk::ColorComponentFlags::G
                    | vk::ColorComponentFlags::B,
            )];
        let refl_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&refl_blend_att);
        let refl_pipeline = device
            .create_graphics_pipelines(
                vk::PipelineCache::null(),
                &[vk::GraphicsPipelineCreateInfo::default()
                    .stages(&refl_stages)
                    .vertex_input_state(&vertex_input)
                    .input_assembly_state(&input_assembly)
                    .viewport_state(&viewport_state)
                    .rasterization_state(&rasterizer)
                    .multisample_state(&multisampling)
                    .depth_stencil_state(&depth_stencil)
                    .color_blend_state(&refl_blend)
                    .dynamic_state(&dynamic_state)
                    .layout(refl_pipeline_layout)
                    .render_pass(refl_render_pass)
                    .subpass(0)],
                None,
            )
            .map_err(|(_, e)| RenderError::Vulkan(e))?[0];
        device.destroy_shader_module(refl_mod, None);
        device.destroy_shader_module(vert_module, None);

        let apply_pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(3)
                .pool_sizes(&[
                    vk::DescriptorPoolSize {
                        ty: vk::DescriptorType::SAMPLED_IMAGE,
                        descriptor_count: 12,
                    },
                    vk::DescriptorPoolSize {
                        ty: vk::DescriptorType::SAMPLER,
                        descriptor_count: 4,
                    },
                    vk::DescriptorPoolSize {
                        ty: vk::DescriptorType::ACCELERATION_STRUCTURE_KHR,
                        descriptor_count: 2,
                    },
                    vk::DescriptorPoolSize {
                        ty: vk::DescriptorType::STORAGE_IMAGE,
                        descriptor_count: 1,
                    },
                    vk::DescriptorPoolSize {
                        ty: vk::DescriptorType::STORAGE_BUFFER,
                        descriptor_count: 1,
                    },
                ]),
            None,
        )?;
        let sets = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(apply_pool)
                .set_layouts(&[apply_set_layout, refl_set_layout, composite_set_layout]),
        )?;
        let (apply_set, refl_set, composite_set) = (sets[0], sets[1], sets[2]);

        Ok(Self {
            as_loader,
            scratch_align,
            skin_set_layout,
            skin_pipeline_layout,
            skin_pipeline,
            skin_pool,
            skin_sets,
            skinned_vb: None,
            apply_render_pass,
            apply_set_layout,
            apply_pipeline_layout,
            apply_pipeline,
            half_shadow_render_pass,
            half_shadow_pipeline,
            settle_pipeline,
            rest_pipeline,
            shadow_compute_layout,
            composite_set_layout,
            composite_pipeline_layout,
            composite_pipeline,
            apply_pool,
            apply_set,
            composite_set,
            refl_render_pass,
            refl_set_layout,
            refl_pipeline_layout,
            refl_pipeline,
            refl_set,
            nearest_sampler,
            linear_sampler,
            static_blases: HashMap::new(),
            frame_blases: Vec::new(),
            tlas: None,
            instance_buf: None,
            scratch_buf: None,
            apply: None,
            bound_color: vk::ImageView::null(),
            bound_depth: vk::Image::null(),
            bound_normal: vk::ImageView::null(),
            bound_material: vk::ImageView::null(),
            bound_scene_copy: vk::ImageView::null(),
            bound_need_shadows: false,
            bound_full_res_shadows: false,
            bound_need_refl: false,
        })
    }

    pub unsafe fn apply_memory_bytes(&self, device: &ash::Device) -> u64 {
        self.apply
            .as_ref()
            .and_then(|a| a.shadow_half.as_ref())
            .map_or(0, |sh| sh.memory_bytes(device))
    }

    pub unsafe fn accel_memory_bytes(&self, device: &ash::Device) -> u64 {
        let mut total = 0u64;
        for blas in self.static_blases.values() {
            total += device.get_buffer_memory_requirements(blas.buf.buffer).size;
        }
        for blas in &self.frame_blases {
            total += device.get_buffer_memory_requirements(blas.buf.buffer).size;
        }
        if let Some(tlas) = &self.tlas {
            total += device.get_buffer_memory_requirements(tlas.buf.buffer).size;
        }
        for buf in [&self.skinned_vb, &self.instance_buf, &self.scratch_buf]
            .into_iter()
            .flatten()
        {
            total += device.get_buffer_memory_requirements(buf.buffer).size;
        }
        total
    }

    pub unsafe fn evict_mesh(&mut self, device: &ash::Device, key: MeshKey) {
        if let Some(blas) = self.static_blases.remove(&key) {
            blas.destroy(&self.as_loader, device);
        }
    }

    pub unsafe fn drop_apply_targets(&mut self, device: &ash::Device) {
        if let Some(apply) = self.apply.take() {
            apply.destroy(device);
        }
        self.bound_color = vk::ImageView::null();
        self.bound_depth = vk::Image::null();
        self.bound_normal = vk::ImageView::null();
        self.bound_material = vk::ImageView::null();
        self.bound_scene_copy = vk::ImageView::null();
        self.bound_need_shadows = false;
        self.bound_full_res_shadows = false;
        self.bound_need_refl = false;
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn ensure_apply_targets(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        color_view: vk::ImageView,
        depth_image: vk::Image,
        normal_view: vk::ImageView,
        material_view: vk::ImageView,
        scene_copy: Option<(vk::Image, vk::ImageView)>,
        depth_format: vk::Format,
        size: [u32; 2],
        need_shadows: bool,
        full_res_shadows: bool,
        need_refl: bool,
    ) -> Result<(), RenderError> {
        let scene_copy_view = scene_copy.map_or(vk::ImageView::null(), |(_, v)| v);
        let effective_copy = if need_refl { scene_copy } else { None };
        let needs = self.apply.as_ref().is_none_or(|t| t.size != size)
            || self.bound_color != color_view
            || self.bound_depth != depth_image
            || self.bound_normal != normal_view
            || self.bound_material != material_view
            || self.bound_scene_copy != scene_copy_view
            || self.bound_need_shadows != need_shadows
            || self.bound_full_res_shadows != full_res_shadows
            || self.bound_need_refl != need_refl;
        if !needs {
            return Ok(());
        }
        self.drop_apply_targets(device);
        let targets = ApplyTargets::new(
            instance,
            physical_device,
            device,
            self.apply_render_pass,
            self.half_shadow_render_pass,
            self.refl_render_pass,
            color_view,
            depth_image,
            depth_format,
            size,
            need_shadows,
            full_res_shadows,
            effective_copy,
        )?;
        let depth_info = [vk::DescriptorImageInfo::default()
            .image_view(targets.depth_only_view)
            .image_layout(vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL)];
        let nearest_info = [vk::DescriptorImageInfo::default().sampler(self.nearest_sampler)];
        let linear_info = [vk::DescriptorImageInfo::default().sampler(self.linear_sampler)];
        let normal_info = [vk::DescriptorImageInfo::default()
            .image_view(normal_view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let material_info = [vk::DescriptorImageInfo::default()
            .image_view(material_view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let mut writes = vec![
            vk::WriteDescriptorSet::default()
                .dst_set(self.apply_set)
                .dst_binding(4)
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
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&nearest_info),
            vk::WriteDescriptorSet::default()
                .dst_set(self.apply_set)
                .dst_binding(3)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&material_info),
        ];
        let shadow_first_info;
        let shadow_whole_info;
        let shadow_list_info;
        let shadow_half_info;
        if let Some(sh) = &targets.shadow_half {
            shadow_half_info = [vk::DescriptorImageInfo::default()
                .image_view(sh.view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            shadow_first_info = [vk::DescriptorImageInfo::default()
                .image_view(sh.first_view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            shadow_whole_info = [vk::DescriptorImageInfo::default()
                .image_view(sh.view)
                .image_layout(vk::ImageLayout::GENERAL)];
            shadow_list_info =
                [vk::DescriptorBufferInfo::default().buffer(sh.list.buffer).range(vk::WHOLE_SIZE)];
            writes.extend([
                vk::WriteDescriptorSet::default()
                    .dst_set(self.apply_set)
                    .dst_binding(6)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .image_info(&shadow_whole_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.apply_set)
                    .dst_binding(7)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&shadow_list_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.apply_set)
                    .dst_binding(5)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&shadow_first_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.composite_set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&shadow_half_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.composite_set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&depth_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.composite_set)
                    .dst_binding(2)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&normal_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.composite_set)
                    .dst_binding(3)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&material_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.composite_set)
                    .dst_binding(4)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(&nearest_info),
            ]);
        }
        let scene_info;
        if let Some((_, copy_view)) = effective_copy {
            scene_info = [vk::DescriptorImageInfo::default()
                .image_view(copy_view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            writes.extend([
                vk::WriteDescriptorSet::default()
                    .dst_set(self.refl_set)
                    .dst_binding(5)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&normal_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.refl_set)
                    .dst_binding(6)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&material_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.refl_set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&depth_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.refl_set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(&nearest_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.refl_set)
                    .dst_binding(3)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&scene_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.refl_set)
                    .dst_binding(4)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(&linear_info),
            ]);
        }
        device.update_descriptor_sets(&writes, &[]);
        self.apply = Some(targets);
        self.bound_color = color_view;
        self.bound_depth = depth_image;
        self.bound_normal = normal_view;
        self.bound_material = material_view;
        self.bound_scene_copy = scene_copy_view;
        self.bound_need_shadows = need_shadows;
        self.bound_full_res_shadows = full_res_shadows;
        self.bound_need_refl = need_refl;
        Ok(())
    }

    /// Records compute skinning, BLAS/TLAS builds (for new rigid meshes and all skinned meshes),
    /// and updates the TLAS descriptor. Must be called outside a render pass before `record_apply`.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn record_build(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        bone_buffer: vk::Buffer,
        bone_capacity_bytes: usize,
        casters: &[RtInstance<'_>],
    ) -> Result<bool, RenderError> {
        // Previous frame's fence already completed before recording; reclaim per-frame ASes.
        for blas in self.frame_blases.drain(..) {
            blas.destroy(&self.as_loader, device);
        }
        if let Some(tlas) = self.tlas.take() {
            tlas.destroy(&self.as_loader, device);
        }
        if casters.is_empty() {
            return Ok(false);
        }

        // 1. Compute-skin all skinned casters into a contiguous device-local vec3 vertex buffer.
        let mut total_skinned_verts = 0u32;
        let mut skinned_dispatches: Vec<(usize, u32, u32)> = Vec::new();
        for (i, c) in casters.iter().enumerate() {
            if c.skinned && c.mesh.vertex_count > 0 && c.mesh.index_count >= 3 {
                if skinned_dispatches.len() < self.skin_sets.len() {
                    skinned_dispatches.push((i, total_skinned_verts, c.mesh.vertex_count));
                    total_skinned_verts = total_skinned_verts.saturating_add(c.mesh.vertex_count);
                }
            }
        }
        if total_skinned_verts > 0 {
            let needed_bytes = u64::from(total_skinned_verts) * 12;
            if self.skinned_vb.as_ref().is_none_or(|b| b.size < needed_bytes) {
                if let Some(old) = self.skinned_vb.take() {
                    old.destroy(device);
                }
                self.skinned_vb = Some(DeviceBuf::new(
                    instance,
                    physical_device,
                    device,
                    needed_bytes.next_power_of_two().max(65536),
                    vk::BufferUsageFlags::STORAGE_BUFFER
                        | vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR,
                    vk::MemoryPropertyFlags::DEVICE_LOCAL,
                )?);
            }
            let skinned_vb = self.skinned_vb.as_ref().unwrap();
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.skin_pipeline);
            for (slot, &(caster_idx, dst_off, vcount)) in skinned_dispatches.iter().enumerate() {
                let c = &casters[caster_idx];
                let set = self.skin_sets[slot];
                let bone_info = [vk::DescriptorBufferInfo {
                    buffer: bone_buffer,
                    offset: 0,
                    range: bone_capacity_bytes as u64,
                }];
                let src_info = [vk::DescriptorBufferInfo {
                    buffer: c.mesh.vertex_buffer,
                    offset: 0,
                    range: vk::WHOLE_SIZE,
                }];
                let dst_info = [vk::DescriptorBufferInfo {
                    buffer: skinned_vb.buffer,
                    offset: 0,
                    range: vk::WHOLE_SIZE,
                }];
                device.update_descriptor_sets(
                    &[
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(0)
                            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                            .buffer_info(&bone_info),
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(1)
                            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                            .buffer_info(&src_info),
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(2)
                            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                            .buffer_info(&dst_info),
                    ],
                    &[],
                );
                device.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::COMPUTE,
                    self.skin_pipeline_layout,
                    0,
                    &[set],
                    &[],
                );
                let push = SkinPush {
                    bone_offset: c.bone_offset,
                    vertex_count: vcount,
                    dst_vertex_offset: dst_off,
                    _pad: 0,
                };
                let bytes = std::slice::from_raw_parts(
                    (&push as *const SkinPush) as *const u8,
                    std::mem::size_of::<SkinPush>(),
                );
                device.cmd_push_constants(
                    cmd,
                    self.skin_pipeline_layout,
                    vk::ShaderStageFlags::COMPUTE,
                    0,
                    bytes,
                );
                device.cmd_dispatch(cmd, vcount.div_ceil(64), 1, 1);
            }
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR);
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );
        }

        // 2. Plan all BLAS builds needed this frame (new rigid meshes + all skinned casters)
        //    so we can size one scratch buffer to fit them all sequentially.
        struct PendingBlas {
            geom: vk::AccelerationStructureGeometryKHR<'static>,
            prim_count: u32,
            flags: vk::BuildAccelerationStructureFlagsKHR,
            handle: vk::AccelerationStructureKHR,
            scratch_offset: u64,
        }
        let mut pending: Vec<PendingBlas> = Vec::new();
        let mut scratch_cursor = 0u64;
        let align_up = |v: u64, a: u64| (v + a - 1) & !(a - 1);

        // Build missing static rigid BLASes.
        for c in casters {
            if c.skinned || c.mesh.vertex_count == 0 || c.mesh.index_count < 3 {
                continue;
            }
            if self.static_blases.contains_key(&c.mesh_key) {
                continue;
            }
            let vb_addr = device.get_buffer_device_address(
                &vk::BufferDeviceAddressInfo::default().buffer(c.mesh.vertex_buffer),
            );
            let ib_addr = device.get_buffer_device_address(
                &vk::BufferDeviceAddressInfo::default().buffer(c.mesh.index_buffer),
            );
            let prim_count = c.mesh.index_count / 3;
            let geom = vk::AccelerationStructureGeometryKHR::default()
                .geometry_type(vk::GeometryTypeKHR::TRIANGLES)
                .flags(vk::GeometryFlagsKHR::OPAQUE)
                .geometry(vk::AccelerationStructureGeometryDataKHR {
                    triangles: vk::AccelerationStructureGeometryTrianglesDataKHR::default()
                        .vertex_format(vk::Format::R32G32B32_SFLOAT)
                        .vertex_data(vk::DeviceOrHostAddressConstKHR {
                            device_address: vb_addr,
                        })
                        .vertex_stride(u64::from(shader::SKINNED_VERTEX_STRIDE))
                        .max_vertex(c.mesh.vertex_count - 1)
                        .index_type(vk::IndexType::UINT32)
                        .index_data(vk::DeviceOrHostAddressConstKHR {
                            device_address: ib_addr,
                        }),
                });
            let flags = vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE;
            let geoms = [geom];
            let build_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
                .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
                .flags(flags)
                .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
                .geometries(&geoms);
            let mut sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
            self.as_loader.get_acceleration_structure_build_sizes(
                vk::AccelerationStructureBuildTypeKHR::DEVICE,
                &build_info,
                &[prim_count],
                &mut sizes,
            );
            let buf = DeviceBuf::new(
                instance,
                physical_device,
                device,
                sizes.acceleration_structure_size,
                vk::BufferUsageFlags::ACCELERATION_STRUCTURE_STORAGE_KHR,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            )?;
            let handle = self.as_loader.create_acceleration_structure(
                &vk::AccelerationStructureCreateInfoKHR::default()
                    .buffer(buf.buffer)
                    .size(sizes.acceleration_structure_size)
                    .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL),
                None,
            )?;
            let address = self.as_loader.get_acceleration_structure_device_address(
                &vk::AccelerationStructureDeviceAddressInfoKHR::default()
                    .acceleration_structure(handle),
            );
            self.static_blases.insert(
                c.mesh_key,
                Blas {
                    handle,
                    buf,
                    address,
                },
            );
            let scratch_offset = align_up(scratch_cursor, self.scratch_align);
            scratch_cursor = scratch_offset + sizes.build_scratch_size;
            pending.push(PendingBlas {
                geom,
                prim_count,
                flags,
                handle,
                scratch_offset,
            });
        }

        // Build per-frame skinned BLASes.
        let mut skinned_addrs: Vec<(usize, u64)> = Vec::with_capacity(skinned_dispatches.len());
        if let Some(skinned_vb) = &self.skinned_vb {
            for &(caster_idx, dst_off, vcount) in &skinned_dispatches {
                let c = &casters[caster_idx];
                let vb_addr = skinned_vb.address + u64::from(dst_off) * 12;
                let ib_addr = device.get_buffer_device_address(
                    &vk::BufferDeviceAddressInfo::default().buffer(c.mesh.index_buffer),
                );
                let prim_count = c.mesh.index_count / 3;
                let geom = vk::AccelerationStructureGeometryKHR::default()
                    .geometry_type(vk::GeometryTypeKHR::TRIANGLES)
                    .flags(vk::GeometryFlagsKHR::OPAQUE)
                    .geometry(vk::AccelerationStructureGeometryDataKHR {
                        triangles: vk::AccelerationStructureGeometryTrianglesDataKHR::default()
                            .vertex_format(vk::Format::R32G32B32_SFLOAT)
                            .vertex_data(vk::DeviceOrHostAddressConstKHR {
                                device_address: vb_addr,
                            })
                            .vertex_stride(12)
                            .max_vertex(vcount - 1)
                            .index_type(vk::IndexType::UINT32)
                            .index_data(vk::DeviceOrHostAddressConstKHR {
                                device_address: ib_addr,
                            }),
                    });
                let flags = vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_BUILD;
                let geoms = [geom];
                let build_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
                    .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
                    .flags(flags)
                    .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
                    .geometries(&geoms);
                let mut sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
                self.as_loader.get_acceleration_structure_build_sizes(
                    vk::AccelerationStructureBuildTypeKHR::DEVICE,
                    &build_info,
                    &[prim_count],
                    &mut sizes,
                );
                let buf = DeviceBuf::new(
                    instance,
                    physical_device,
                    device,
                    sizes.acceleration_structure_size,
                    vk::BufferUsageFlags::ACCELERATION_STRUCTURE_STORAGE_KHR,
                    vk::MemoryPropertyFlags::DEVICE_LOCAL,
                )?;
                let handle = self.as_loader.create_acceleration_structure(
                    &vk::AccelerationStructureCreateInfoKHR::default()
                        .buffer(buf.buffer)
                        .size(sizes.acceleration_structure_size)
                        .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL),
                    None,
                )?;
                let address = self.as_loader.get_acceleration_structure_device_address(
                    &vk::AccelerationStructureDeviceAddressInfoKHR::default()
                        .acceleration_structure(handle),
                );
                self.frame_blases.push(Blas {
                    handle,
                    buf,
                    address,
                });
                skinned_addrs.push((caster_idx, address));
                let scratch_offset = align_up(scratch_cursor, self.scratch_align);
                scratch_cursor = scratch_offset + sizes.build_scratch_size;
                pending.push(PendingBlas {
                    geom,
                    prim_count,
                    flags,
                    handle,
                    scratch_offset,
                });
            }
        }

        // 3. Build instance list for TLAS.
        let mut instances: Vec<vk::AccelerationStructureInstanceKHR> =
            Vec::with_capacity(casters.len());
        let identity = vk::TransformMatrixKHR {
            matrix: [
                1.0, 0.0, 0.0, 0.0, //
                0.0, 1.0, 0.0, 0.0, //
                0.0, 0.0, 1.0, 0.0,
            ],
        };
        for c in casters {
            if c.skinned {
                continue;
            }
            let Some(blas) = self.static_blases.get(&c.mesh_key) else {
                continue;
            };
            let m = &c.view_model;
            // Column-major 4x4 -> row-major 3x4
            let transform = vk::TransformMatrixKHR {
                matrix: [
                    m[0], m[4], m[8], m[12], //
                    m[1], m[5], m[9], m[13], //
                    m[2], m[6], m[10], m[14],
                ],
            };
            instances.push(vk::AccelerationStructureInstanceKHR {
                transform,
                instance_custom_index_and_mask: vk::Packed24_8::new(0, c.rays),
                instance_shader_binding_table_record_offset_and_flags: vk::Packed24_8::new(
                    0,
                    vk::GeometryInstanceFlagsKHR::TRIANGLE_FACING_CULL_DISABLE.as_raw() as u8,
                ),
                acceleration_structure_reference: vk::AccelerationStructureReferenceKHR {
                    device_handle: blas.address,
                },
            });
        }
        for &(caster, addr) in &skinned_addrs {
            instances.push(vk::AccelerationStructureInstanceKHR {
                transform: identity,
                // The shadow shader uses custom data 1 for skinned casters.
                instance_custom_index_and_mask: vk::Packed24_8::new(1, casters[caster].rays),
                instance_shader_binding_table_record_offset_and_flags: vk::Packed24_8::new(
                    0,
                    vk::GeometryInstanceFlagsKHR::TRIANGLE_FACING_CULL_DISABLE.as_raw() as u8,
                ),
                acceleration_structure_reference: vk::AccelerationStructureReferenceKHR {
                    device_handle: addr,
                },
            });
        }
        if instances.is_empty() {
            return Ok(false);
        }

        let inst_bytes = (instances.len() * std::mem::size_of::<vk::AccelerationStructureInstanceKHR>())
            as u64;
        if self.instance_buf.as_ref().is_none_or(|b| b.size < inst_bytes) {
            if let Some(old) = self.instance_buf.take() {
                old.destroy(device);
            }
            self.instance_buf = Some(DeviceBuf::new(
                instance,
                physical_device,
                device,
                inst_bytes.next_power_of_two().max(4096),
                vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?);
        }
        let inst_buf = self.instance_buf.as_ref().unwrap();
        let mapped = device.map_memory(inst_buf.memory, 0, inst_bytes, vk::MemoryMapFlags::empty())?;
        std::ptr::copy_nonoverlapping(
            instances.as_ptr() as *const u8,
            mapped as *mut u8,
            inst_bytes as usize,
        );
        device.unmap_memory(inst_buf.memory);

        let tlas_geom = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::INSTANCES)
            .flags(vk::GeometryFlagsKHR::OPAQUE)
            .geometry(vk::AccelerationStructureGeometryDataKHR {
                instances: vk::AccelerationStructureGeometryInstancesDataKHR::default()
                    .array_of_pointers(false)
                    .data(vk::DeviceOrHostAddressConstKHR {
                        device_address: inst_buf.address,
                    }),
            });
        let tlas_geoms = [tlas_geom];
        let tlas_flags = vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE;
        let tlas_query = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(vk::AccelerationStructureTypeKHR::TOP_LEVEL)
            .flags(tlas_flags)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
            .geometries(&tlas_geoms);
        let mut tlas_sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
        self.as_loader.get_acceleration_structure_build_sizes(
            vk::AccelerationStructureBuildTypeKHR::DEVICE,
            &tlas_query,
            &[instances.len() as u32],
            &mut tlas_sizes,
        );

        // Scratch buffer must hold either all BLAS builds (parallel) or the TLAS build (after barrier).
        let total_scratch = scratch_cursor.max(tlas_sizes.build_scratch_size).max(4096);
        if self.scratch_buf.as_ref().is_none_or(|b| b.size < total_scratch) {
            if let Some(old) = self.scratch_buf.take() {
                old.destroy(device);
            }
            self.scratch_buf = Some(DeviceBuf::new(
                instance,
                physical_device,
                device,
                total_scratch.next_power_of_two(),
                vk::BufferUsageFlags::STORAGE_BUFFER,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            )?);
        }
        let scratch_addr = self.scratch_buf.as_ref().unwrap().address;

        // Record BLAS builds.
        if !pending.is_empty() {
            for p in &pending {
                let geoms = [p.geom];
                let info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
                    .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
                    .flags(p.flags)
                    .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
                    .dst_acceleration_structure(p.handle)
                    .geometries(&geoms)
                    .scratch_data(vk::DeviceOrHostAddressKHR {
                        device_address: scratch_addr + p.scratch_offset,
                    });
                let range = vk::AccelerationStructureBuildRangeInfoKHR {
                    primitive_count: p.prim_count,
                    primitive_offset: 0,
                    first_vertex: 0,
                    transform_offset: 0,
                };
                self.as_loader
                    .cmd_build_acceleration_structures(cmd, &[info], &[&[range]]);
            }
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR)
                .dst_access_mask(
                    vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR
                        | vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR,
                );
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );
        }

        // Create and build TLAS.
        let tlas_buf = DeviceBuf::new(
            instance,
            physical_device,
            device,
            tlas_sizes.acceleration_structure_size,
            vk::BufferUsageFlags::ACCELERATION_STRUCTURE_STORAGE_KHR,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )?;
        let tlas_handle = self.as_loader.create_acceleration_structure(
            &vk::AccelerationStructureCreateInfoKHR::default()
                .buffer(tlas_buf.buffer)
                .size(tlas_sizes.acceleration_structure_size)
                .ty(vk::AccelerationStructureTypeKHR::TOP_LEVEL),
            None,
        )?;
        let tlas_addr = self.as_loader.get_acceleration_structure_device_address(
            &vk::AccelerationStructureDeviceAddressInfoKHR::default()
                .acceleration_structure(tlas_handle),
        );
        let tlas_build = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(vk::AccelerationStructureTypeKHR::TOP_LEVEL)
            .flags(tlas_flags)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
            .dst_acceleration_structure(tlas_handle)
            .geometries(&tlas_geoms)
            .scratch_data(vk::DeviceOrHostAddressKHR {
                device_address: scratch_addr,
            });
        let tlas_range = vk::AccelerationStructureBuildRangeInfoKHR {
            primitive_count: instances.len() as u32,
            primitive_offset: 0,
            first_vertex: 0,
            transform_offset: 0,
        };
        self.as_loader
            .cmd_build_acceleration_structures(cmd, &[tlas_build], &[&[tlas_range]]);
        self.tlas = Some(Blas {
            handle: tlas_handle,
            buf: tlas_buf,
            address: tlas_addr,
        });

        let handles = [tlas_handle];
        let mut as_write_a = vk::WriteDescriptorSetAccelerationStructureKHR::default()
            .acceleration_structures(&handles);
        let mut as_write_r = vk::WriteDescriptorSetAccelerationStructureKHR::default()
            .acceleration_structures(&handles);
        let write_a = vk::WriteDescriptorSet::default()
            .dst_set(self.apply_set)
            .dst_binding(2)
            .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
            .descriptor_count(1)
            .push_next(&mut as_write_a);
        let write_r = vk::WriteDescriptorSet::default()
            .dst_set(self.refl_set)
            .dst_binding(2)
            .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
            .descriptor_count(1)
            .push_next(&mut as_write_r);
        device.update_descriptor_sets(&[write_a, write_r], &[]);
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn record_apply(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        color_image: vk::Image,
        depth_image: vk::Image,
        proj_col_major: &[f32; 16],
        light_dir_view: [f32; 3],
        do_shadows: bool,
        refl_strength: f32,
        depth_already_read_only: bool,
    ) {
        let Some(apply) = &self.apply else { return };
        let Some(inv_proj) = invert_mat4(proj_col_major) else {
            return;
        };
        let [fw, fh] = apply.size;
        let full_vp = [vk::Viewport {
            x: 0.0,
            y: 0.0,
            width: fw as f32,
            height: fh as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        }];
        let full_sc = [vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: vk::Extent2D {
                width: fw,
                height: fh,
            },
        }];

        // Transition depth to read-only (if not already) + AS build visibility.
        let as_barrier = vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR)
            .dst_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR);
        if depth_already_read_only {
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[as_barrier],
                &[],
                &[],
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
                    | vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[as_barrier],
                &[],
                &[depth_barrier],
            );
        }

        let transition_color_to_attachment = |cmd: vk::CommandBuffer| {
            let color_barrier = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE | vk::AccessFlags::TRANSFER_READ)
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
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[color_barrier],
            );
        };

        let copy_color_to_scene = |cmd: vk::CommandBuffer, scene_copy_image: vk::Image| {
            let copy_pre = [vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .src_access_mask(vk::AccessFlags::SHADER_READ)
                .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .image(scene_copy_image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                })];
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &copy_pre,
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
                    width: fw,
                    height: fh,
                    depth: 1,
                },
            };
            device.cmd_copy_image(
                cmd,
                color_image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                scene_copy_image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
            let copy_post = [vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ)
                .image(scene_copy_image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                })];
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &copy_post,
            );
        };

        // 1. Hardware RT Sun Shadows (no scene copy needed; half-res + bilateral above 640px)
        if do_shadows {
            let push = RtShadowPush {
                inv_proj,
                light_dir: [light_dir_view[0], light_dir_view[1], light_dir_view[2], 0.50],
                params: [0.022, 0.06, 130.0, 0.0],
            };
            let bytes = std::slice::from_raw_parts(
                (&push as *const RtShadowPush) as *const u8,
                std::mem::size_of::<RtShadowPush>(),
            );
            if let Some(sh) = &apply.shadow_half {
                let [hw, hh] = sh.size;
                let half_vp = [vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: hw as f32,
                    height: hh as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }];
                let half_sc = [vk::Rect2D {
                    offset: vk::Offset2D { x: 0, y: 0 },
                    extent: vk::Extent2D {
                        width: hw,
                        height: hh,
                    },
                }];
                device.cmd_begin_render_pass(
                    cmd,
                    &vk::RenderPassBeginInfo::default()
                        .render_pass(self.half_shadow_render_pass)
                        .framebuffer(sh.framebuffer)
                        .render_area(half_sc[0]),
                    vk::SubpassContents::INLINE,
                );
                device.cmd_set_viewport(cmd, 0, &half_vp);
                device.cmd_set_scissor(cmd, 0, &half_sc);
                device.cmd_bind_pipeline(
                    cmd,
                    vk::PipelineBindPoint::GRAPHICS,
                    self.half_shadow_pipeline,
                );
                device.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::GRAPHICS,
                    self.apply_pipeline_layout,
                    0,
                    &[self.apply_set],
                    &[],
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
                self.record_rest_of_shadows(device, cmd, sh, bytes);

                // Full-res edge-aware bilateral upsample + multiplicative composite onto color_image.
                transition_color_to_attachment(cmd);
                device.cmd_begin_render_pass(
                    cmd,
                    &vk::RenderPassBeginInfo::default()
                        .render_pass(self.apply_render_pass)
                        .framebuffer(apply.color_framebuffer)
                        .render_area(full_sc[0]),
                    vk::SubpassContents::INLINE,
                );
                device.cmd_set_viewport(cmd, 0, &full_vp);
                device.cmd_set_scissor(cmd, 0, &full_sc);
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
                let cpush = RtCompositePush {
                    inv_proj,
                    params: [1.0 / hw as f32, 1.0 / hh as f32, hw as f32, hh as f32],
                };
                let cbytes = std::slice::from_raw_parts(
                    (&cpush as *const RtCompositePush) as *const u8,
                    std::mem::size_of::<RtCompositePush>(),
                );
                device.cmd_push_constants(
                    cmd,
                    self.composite_pipeline_layout,
                    vk::ShaderStageFlags::FRAGMENT,
                    0,
                    cbytes,
                );
                device.cmd_draw(cmd, 3, 1, 0, 0);
                device.cmd_end_render_pass(cmd);
            } else {
                transition_color_to_attachment(cmd);
                device.cmd_begin_render_pass(
                    cmd,
                    &vk::RenderPassBeginInfo::default()
                        .render_pass(self.apply_render_pass)
                        .framebuffer(apply.color_framebuffer)
                        .render_area(full_sc[0]),
                    vk::SubpassContents::INLINE,
                );
                device.cmd_set_viewport(cmd, 0, &full_vp);
                device.cmd_set_scissor(cmd, 0, &full_sc);
                device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.apply_pipeline);
                device.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::GRAPHICS,
                    self.apply_pipeline_layout,
                    0,
                    &[self.apply_set],
                    &[],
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
        }

        // 2. Hardware Ray-Traced Reflections (copy lit/shadowed scene, trace reflections, blend)
        if refl_strength > 0.0 {
            if let Some(refl) = &apply.refl {
                copy_color_to_scene(cmd, refl.scene_copy_image);
                transition_color_to_attachment(cmd);
                device.cmd_begin_render_pass(
                    cmd,
                    &vk::RenderPassBeginInfo::default()
                        .render_pass(self.refl_render_pass)
                        .framebuffer(refl.refl_framebuffer)
                        .render_area(full_sc[0]),
                    vk::SubpassContents::INLINE,
                );
                device.cmd_set_viewport(cmd, 0, &full_vp);
                device.cmd_set_scissor(cmd, 0, &full_sc);
                device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.refl_pipeline);
                device.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::GRAPHICS,
                    self.refl_pipeline_layout,
                    0,
                    &[self.refl_set],
                    &[],
                );
                let rpush = RtReflPush {
                    inv_proj,
                    proj: *proj_col_major,
                    light_dir: [
                        light_dir_view[0],
                        light_dir_view[1],
                        light_dir_view[2],
                        refl_strength.clamp(0.0, 1.0),
                    ],
                    params: [0.08, 350.0, 0.0, 0.0],
                };
                let rbytes = std::slice::from_raw_parts(
                    (&rpush as *const RtReflPush) as *const u8,
                    std::mem::size_of::<RtReflPush>(),
                );
                device.cmd_push_constants(
                    cmd,
                    self.refl_pipeline_layout,
                    vk::ShaderStageFlags::FRAGMENT,
                    0,
                    rbytes,
                );
                device.cmd_draw(cmd, 3, 1, 0, 0);
                device.cmd_end_render_pass(cmd);
            }
        }
    }

    /// Settles the shadow of the pixels whose one ray agrees with those around it, then gives the others every ray.
    unsafe fn record_rest_of_shadows(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        sh: &HalfShadowTarget,
        push: &[u8],
    ) {
        let whole = |from, to| {
            vk::ImageMemoryBarrier::default()
                .old_layout(from)
                .new_layout(to)
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE)
                .image(sh.image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                })
        };
        let head = std::slice::from_raw_parts(
            SHADOW_LIST_HEAD.as_ptr().cast::<u8>(),
            std::mem::size_of_val(&SHADOW_LIST_HEAD),
        );
        device.cmd_update_buffer(cmd, sh.list.buffer, 0, head);
        // the scene's pictures and the first rays were drawn, for a fragment shader to read
        let drawn = vk::MemoryBarrier::default()
            .src_access_mask(
                vk::AccessFlags::TRANSFER_WRITE
                    | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                    | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE
                    | vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR,
            )
            .dst_access_mask(
                vk::AccessFlags::SHADER_READ
                    | vk::AccessFlags::SHADER_WRITE
                    | vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR,
            );
        device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TRANSFER
                | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS
                | vk::PipelineStageFlags::FRAGMENT_SHADER
                | vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
            vk::PipelineStageFlags::COMPUTE_SHADER,
            vk::DependencyFlags::empty(),
            &[drawn],
            &[],
            &[whole(vk::ImageLayout::UNDEFINED, vk::ImageLayout::GENERAL)],
        );
        device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::COMPUTE,
            self.shadow_compute_layout,
            0,
            &[self.apply_set],
            &[],
        );
        device.cmd_push_constants(cmd, self.shadow_compute_layout, vk::ShaderStageFlags::COMPUTE, 0, push);
        device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.settle_pipeline);
        device.cmd_dispatch(cmd, sh.size[0].div_ceil(8), sh.size[1].div_ceil(8), 1);
        let listed = vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::SHADER_WRITE)
            .dst_access_mask(
                vk::AccessFlags::SHADER_READ
                    | vk::AccessFlags::SHADER_WRITE
                    | vk::AccessFlags::INDIRECT_COMMAND_READ,
            );
        device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::COMPUTE_SHADER,
            vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::DRAW_INDIRECT,
            vk::DependencyFlags::empty(),
            &[listed],
            &[],
            &[],
        );
        device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.rest_pipeline);
        device.cmd_dispatch_indirect(cmd, sh.list.buffer, 0);
        device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::COMPUTE_SHADER,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[whole(vk::ImageLayout::GENERAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)],
        );
    }

    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        self.drop_apply_targets(device);
        for (_, blas) in self.static_blases.drain() {
            blas.destroy(&self.as_loader, device);
        }
        for blas in self.frame_blases.drain(..) {
            blas.destroy(&self.as_loader, device);
        }
        if let Some(tlas) = self.tlas.take() {
            tlas.destroy(&self.as_loader, device);
        }
        if let Some(b) = self.instance_buf.take() {
            b.destroy(device);
        }
        if let Some(b) = self.scratch_buf.take() {
            b.destroy(device);
        }
        if let Some(b) = self.skinned_vb.take() {
            b.destroy(device);
        }
        device.destroy_descriptor_pool(self.apply_pool, None);
        device.destroy_pipeline(self.refl_pipeline, None);
        device.destroy_pipeline_layout(self.refl_pipeline_layout, None);
        device.destroy_descriptor_set_layout(self.refl_set_layout, None);
        device.destroy_render_pass(self.refl_render_pass, None);
        device.destroy_pipeline(self.composite_pipeline, None);
        device.destroy_pipeline_layout(self.composite_pipeline_layout, None);
        device.destroy_descriptor_set_layout(self.composite_set_layout, None);
        device.destroy_pipeline(self.rest_pipeline, None);
        device.destroy_pipeline(self.settle_pipeline, None);
        device.destroy_pipeline_layout(self.shadow_compute_layout, None);
        device.destroy_pipeline(self.half_shadow_pipeline, None);
        device.destroy_render_pass(self.half_shadow_render_pass, None);
        device.destroy_pipeline(self.apply_pipeline, None);
        device.destroy_pipeline_layout(self.apply_pipeline_layout, None);
        device.destroy_descriptor_set_layout(self.apply_set_layout, None);
        device.destroy_render_pass(self.apply_render_pass, None);
        device.destroy_descriptor_pool(self.skin_pool, None);
        device.destroy_pipeline(self.skin_pipeline, None);
        device.destroy_pipeline_layout(self.skin_pipeline_layout, None);
        device.destroy_descriptor_set_layout(self.skin_set_layout, None);
        device.destroy_sampler(self.linear_sampler, None);
        device.destroy_sampler(self.nearest_sampler, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProjectionMode, UnlitRenderer};
    use kiu_engine::surface::{Override, Overrides, StableId, Told};
    use kiu_engine::geometry::{
        AlphaMode, BlendState, CoordinateSpace, CullMode, MaterialKey, MaterialResource,
        MeshGeometry, MeshGeometryDesc, ResourceVersion, Topology,
    };
    use kiu_engine::identity::{
        AssetKey, Eye, HistoryInvalidation, InstanceId, InstanceMeshKey, MeshPart, MotionHistory,
        SceneGeneration,
    };
    use kiu_engine::scene::{
        GpuFenceToken, RenderPassKind, ResourceStore, SceneInstanceDraw, SceneSnapshotBuilder,
    };
    use kiu_engine::{Battle, CameraSample, Shot};

    #[test]
    fn rt_shaders_compile_to_spirv() {
        let skin = shader::compile_glsl_to_spirv(SKIN_COMP_GLSL, naga::ShaderStage::Compute)
            .expect("skin compute shader compiles");
        assert!(!skin.is_empty());
        for part in [ShadowShader::Full, ShadowShader::One, ShadowShader::Settle, ShadowShader::Rest] {
            let shadow = shader::compile_wgsl_ray_query_to_spirv(&part.source(), part.stage(), "main")
                .expect("rt shadow shader compiles");
            assert!(!shadow.is_empty());
        }
        let refl = shader::compile_wgsl_ray_query_to_spirv(
            RT_REFL_FRAG_WGSL,
            naga::ShaderStage::Fragment,
            "main",
        )
        .expect("rt reflections ray_query fragment shader compiles");
        assert!(!refl.is_empty());
    }

    #[test]
    fn rt_shadow_darkens_occluded_floor_and_leaves_lit_floor_bright() {
        check_shadow(false, Override::default(), true);
    }

    #[test]
    fn a_shadow_goes_by_what_casts_and_not_by_what_reflections_show() {
        for skinned in [false, true] {
            let unseen = Override { visible_to_rays: Some(false), ..Override::default() };
            check_shadow(skinned, unseen, true);
            let casts_none = Override { casts_shadow: Some(false), ..Override::default() };
            check_shadow(skinned, casts_none, false);
        }
    }

    #[test]
    fn skinned_blocker_shadows_skinned_receiver() {
        check_shadow(true, Override::default(), true);
    }

    /// The overrides for a material that is called `name`, and what the game would say of it.
    fn only(name: &str, own: Override) -> (Told, Overrides) {
        let told = Told { model: Some(name.into()), material: Some(name.into()), ..Told::default() };
        let mut overrides = Overrides::default();
        overrides.set_material(StableId::material(name, name), own);
        (told, overrides)
    }

    /// Whether the blocker, with this said of it, shades the floor below. Reflections are on
    /// as well, so that both kinds of rays go through the same scene.
    fn check_shadow(skinned: bool, of_blocker: Override, is_shaded: bool) {
        let Ok(mut renderer) = UnlitRenderer::new(64, 64) else {
            return;
        };
        if !renderer.supports_ray_tracing() {
            return;
        }
        let mut store = ResourceStore::new();
        let generation = SceneGeneration(1);
        let fence = GpuFenceToken(0);

        let skin = skinned.then(|| vec![
            kiu_engine::geometry::SkinWeights {
                joints: [0; 4],
                weights: [1.0, 0.0, 0.0, 0.0],
            }; 4
        ]);
        let floor_key = MeshKey {
            asset: AssetKey(10),
            part: MeshPart(0),
        };
        let floor = MeshGeometry::new(MeshGeometryDesc {
            key: floor_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-60.0, -10.0, -10.0],
                [60.0, -10.0, -10.0],
                [60.0, -10.0, -120.0],
                [-60.0, -10.0, -120.0],
            ],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: skin.clone(),
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .unwrap();
        store.upsert_mesh(generation, floor, fence);

        // Floating blocker above the center of the floor, directly in the fallback sun path
        // (fallback sun = [0.36, 0.78, 0.51]).
        let blocker_key = MeshKey {
            asset: AssetKey(11),
            part: MeshPart(0),
        };
        let blocker = MeshGeometry::new(MeshGeometryDesc {
            key: blocker_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-4.0, 6.0, -34.0],
                [16.0, 6.0, -34.0],
                [16.0, 6.0, -54.0],
                [-4.0, 6.0, -54.0],
            ],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: skin,
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .unwrap();
        store.upsert_mesh(generation, blocker, fence);

        let mut mat = MaterialResource::new(
            MaterialKey(10),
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
                1.0, 0.0, 0.0, 0.0, //
                0.0, 0.94, 0.34, -12.0, //
                0.0, -0.34, 0.94, 0.0,
            ],
            projection: [
                1.2, 0.0, 0.0, 0.0, //
                0.0, 1.2, 0.0, 0.0, //
                0.0, 0.0, -1.01, -2.0, //
                0.0, 0.0, -1.0, 0.0,
            ],
        };
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        let palette = skinned.then(|| {
            builder.push_bone_palette(&[[
                1.0, 0.0, 0.0, 0.0,
                0.0, 1.0, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0,
            ]]).unwrap()
        });
        let (told, overrides) = only("blocker", of_blocker);
        for (inst, key) in [(1, floor_key), (2, blocker_key)] {
            builder
                .push_told_draw(
                    Eye::Left,
                    SceneInstanceDraw {
                        key: InstanceMeshKey {
                            instance: InstanceId(inst),
                            mesh: key,
                        },
                        material: Some(MaterialKey(10)),
                        pass_kind: RenderPassKind::Opaque,
                        pass_index: 0,
                        transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                        motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                        world_bounds: None,
                        skin_palette: palette,
                        previous_skin_palette: None,
                        environment: None,
                    },
                    Some(&store),
                    (key == blocker_key).then_some(&told),
                    &overrides,
                )
                .unwrap();
        }
        let snapshot = builder.build().unwrap();
        let sky = [0.2, 0.4, 0.8, 1.0];

        renderer.set_ray_traced_shadows(false);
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

        assert!(renderer.set_ray_traced_shadows(true));
        renderer.set_ray_traced_reflections(1.0);
        let with_rt = renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                sky,
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();

        // At least some floor pixels must be darkened by the RT shadow, and lit pixels stay bright.
        let mut darkened = 0usize;
        let mut unchanged_white = 0usize;
        for y in 0..64 {
            for x in 0..64 {
                let a = without.pixel(x, y);
                let b = with_rt.pixel(x, y);
                if a[0] > 240 && b[0] < 200 {
                    darkened += 1;
                } else if a[0] > 240 && b[0] > 240 {
                    unchanged_white += 1;
                }
            }
        }
        if !is_shaded {
            assert_eq!(darkened, 0, "a blocker that casts nothing shades the floor");
            return;
        }
        assert!(
            darkened > 10 && unchanged_white > 10,
            "expected RT shadow to darken floor under blocker (darkened={darkened}, lit={unchanged_white})"
        );
    }

    #[test]
    fn rt_reflections_reflect_colored_wall_onto_floor() {
        let Ok(mut renderer) = UnlitRenderer::new(64, 64) else {
            return;
        };
        if !renderer.supports_ray_tracing() {
            return;
        }
        let mut store = ResourceStore::new();
        let generation = SceneGeneration(1);
        let fence = GpuFenceToken(0);

        let floor_key = MeshKey {
            asset: AssetKey(30),
            part: MeshPart(0),
        };
        let floor = MeshGeometry::new(MeshGeometryDesc {
            key: floor_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-40.0, -6.0, -5.0],
                [40.0, -6.0, -5.0],
                [40.0, -6.0, -60.0],
                [-40.0, -6.0, -60.0],
            ],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .unwrap();
        store.upsert_mesh(generation, floor, fence);

        let wall_key = MeshKey {
            asset: AssetKey(31),
            part: MeshPart(0),
        };
        let wall = MeshGeometry::new(MeshGeometryDesc {
            key: wall_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-40.0, -6.0, -35.0],
                [40.0, -6.0, -35.0],
                [40.0, 20.0, -35.0],
                [-40.0, 20.0, -35.0],
            ],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .unwrap();
        store.upsert_mesh(generation, wall, fence);

        let mut dark_floor = MaterialResource::new(
            MaterialKey(30),
            ResourceVersion(0),
            [0.05, 0.05, 0.1, 1.0],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        dark_floor.blend = BlendState::OPAQUE;
        store.upsert_material(generation, dark_floor, fence);

        let mut red_wall = MaterialResource::new(
            MaterialKey(31),
            ResourceVersion(0),
            [1.0, 0.05, 0.05, 1.0],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        red_wall.blend = BlendState::OPAQUE;
        store.upsert_material(generation, red_wall, fence);

        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        // what each draw is gets decided here, from the materials of the moment
        let scene = |store: &ResourceStore, of_wall: Override| {
            let (told, overrides) = only("wall", of_wall);
            let mut builder = SceneSnapshotBuilder::new(generation, shot, 1);
            let camera = CameraSample {
                shot,
                tick: 1,
                view: [
                    1.0, 0.0, 0.0, 0.0, //
                    0.0, 0.98, 0.20, -2.0, //
                    0.0, -0.20, 0.98, 0.0,
                ],
                projection: [
                    1.2, 0.0, 0.0, 0.0, //
                    0.0, 1.2, 0.0, 0.0, //
                    0.0, 0.0, -1.01, -2.0, //
                    0.0, 0.0, -1.0, 0.0,
                ],
            };
            builder.set_eye_camera(Eye::Left, camera).unwrap();
            for (inst, key, mat) in [
                (1, floor_key, MaterialKey(30)),
                (2, wall_key, MaterialKey(31)),
            ] {
                builder
                    .push_told_draw(
                        Eye::Left,
                        SceneInstanceDraw {
                            key: InstanceMeshKey {
                                instance: InstanceId(inst),
                                mesh: key,
                            },
                            material: Some(mat),
                            pass_kind: RenderPassKind::Opaque,
                            pass_index: 0,
                            transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                            motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                            world_bounds: None,
                            skin_palette: None,
                            previous_skin_palette: None,
                            environment: None,
                        },
                        Some(store),
                        (key == wall_key).then_some(&told),
                        &overrides,
                    )
                    .unwrap();
            }
            builder.build().unwrap()
        };
        let snapshot = scene(&store, Override::default());
        let sky = [0.1, 0.1, 0.2, 1.0];

        renderer.set_ray_traced_reflections(0.0);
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

        // Matte material (no envmap, no specular) stays unreflective even with RT reflections on.
        assert!(renderer.set_ray_traced_reflections(1.0) > 0.99);
        let matte = renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                sky,
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();
        for y in 0..64 {
            for x in 0..64 {
                assert_eq!(
                    without.pixel(x, y)[..3],
                    matte.pixel(x, y)[..3],
                    "expected matte floor without envmap/specular to stay unreflective"
                );
            }
        }

        // Now mark the floor material with a PICA200 reflection mapping (envmap) -> auto-detected as reflective!
        let mut shiny_floor = MaterialResource::new(
            MaterialKey(30),
            ResourceVersion(1),
            [0.05, 0.05, 0.1, 1.0],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        shiny_floor.blend = BlendState::OPAQUE;
        shiny_floor.texture_units[1] = Some(kiu_engine::geometry::TextureUnitBinding {
            texture: None,
            mapping: kiu_engine::material::Mapping::Sphere,
            texture_matrix: kiu_engine::geometry::IDENTITY_TEXTURE_MATRIX,
            wrap: [kiu_engine::geometry::WrapMode::Repeat; 2],
            filter: kiu_engine::geometry::TextureFilter::default(),
            uv_channel: 0,
            cube: false,
        });
        store.upsert_material(generation, shiny_floor, fence);
        // The wall shows whether or not it casts a shadow, and not when rays cannot see it. Shadows
        // are on as well, so that both kinds of rays go through the same scene.
        for with_shadows in [false, true] {
            renderer.set_ray_traced_shadows(with_shadows);
            for (casts_shadow, visible_to_rays) in [(None, None), (Some(false), None), (None, Some(false))] {
                let own = Override { casts_shadow, visible_to_rays, ..Override::default() };
                let snapshot = scene(&store, own);
                let with_refl = renderer
                    .render_eye_with_mode(
                        &mut store,
                        &snapshot,
                        Eye::Left,
                        sky,
                        ProjectionMode::VulkanStandard,
                        None,
                    )
                    .unwrap();
                let mut reflected_red = 0usize;
                for y in 0..64 {
                    for x in 0..64 {
                        let a = without.pixel(x, y);
                        let b = with_refl.pixel(x, y);
                        // Dark floor pixels should pick up red reflection from the red wall.
                        if a[0] < 30 && a[2] < 40 && b[0] > a[0] + 25 && b[0] > b[2] + 10 {
                            reflected_red += 1;
                        }
                    }
                }
                let is_there = if visible_to_rays.is_none() { reflected_red > 20 } else { reflected_red == 0 };
                assert!(is_there, "{own:?} with shadows {with_shadows}: {reflected_red} red pixels");
            }
        }
    }

    #[test]
    fn translucent_pass_preserves_msaa_with_rt_shadows() {
        let Ok(mut renderer) = UnlitRenderer::new(64, 64) else {
            return;
        };
        if !renderer.supports_ray_tracing() {
            return;
        }
        let samples = renderer.set_anti_aliasing(4).unwrap();
        if samples < 2 {
            return;
        }
        assert!(renderer.set_ray_traced_shadows(true));

        let mut store = ResourceStore::new();
        let generation = SceneGeneration(1);
        let fence = GpuFenceToken(0);

        let bg_key = MeshKey {
            asset: AssetKey(40),
            part: MeshPart(0),
        };
        let bg = MeshGeometry::new(MeshGeometryDesc {
            key: bg_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-50.0, -50.0, -40.0],
                [50.0, -50.0, -40.0],
                [50.0, 50.0, -40.0],
                [-50.0, 50.0, -40.0],
            ],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .unwrap();
        store.upsert_mesh(generation, bg, fence);

        // Diagonal translucent triangle in front of the dark background.
        let tri_key = MeshKey {
            asset: AssetKey(41),
            part: MeshPart(0),
        };
        let tri = MeshGeometry::new(MeshGeometryDesc {
            key: tri_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![[-12.0, -14.0, -20.0], [15.0, -6.0, -20.0], [-4.0, 16.0, -20.0]],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2],
        })
        .unwrap();
        store.upsert_mesh(generation, tri, fence);

        let mut dark_bg = MaterialResource::new(
            MaterialKey(40),
            ResourceVersion(0),
            [0.0, 0.0, 0.0, 1.0],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        dark_bg.blend = BlendState::OPAQUE;
        store.upsert_material(generation, dark_bg, fence);

        let bright_translucent = MaterialResource::new(
            MaterialKey(41),
            ResourceVersion(0),
            [1.0, 1.0, 1.0, 1.0],
            None,
            AlphaMode::Blend,
            CullMode::None,
            false,
        )
        .unwrap();
        store.upsert_material(generation, bright_translucent, fence);

        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let mut builder = SceneSnapshotBuilder::new(generation, shot, 1);
        let camera = CameraSample {
            shot,
            tick: 1,
            view: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            projection: [
                1.2, 0.0, 0.0, 0.0, //
                0.0, 1.2, 0.0, 0.0, //
                0.0, 0.0, -1.01, -2.0, //
                0.0, 0.0, -1.0, 0.0,
            ],
        };
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        for (inst, key, mat, pass_kind) in [
            (1, bg_key, MaterialKey(40), RenderPassKind::Opaque),
            (2, tri_key, MaterialKey(41), RenderPassKind::Translucent),
        ] {
            builder
                .push_draw(
                    Eye::Left,
                    SceneInstanceDraw {
                        key: InstanceMeshKey {
                            instance: InstanceId(inst),
                            mesh: key,
                        },
                        material: Some(mat),
                        pass_kind,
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
        }
        let snapshot = builder.build().unwrap();
        let frame = renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();

        // MSAA on TranslucentPass must produce anti-aliased gray edge pixels (between 10 and 245).
        let mut edge_pixels = 0usize;
        for y in 0..64 {
            for x in 0..64 {
                let r = frame.pixel(x, y)[0];
                if r > 10 && r < 245 {
                    edge_pixels += 1;
                }
            }
        }
        assert!(
            edge_pixels >= 10,
            "expected MSAA translucent pass to anti-alias diagonal edges (edge_pixels={edge_pixels})"
        );
    }

    #[test]
    fn half_res_rt_shadow_darkens_occluded_floor_without_allocating_refl_copy() {
        let comp = shader::compile_glsl_to_spirv(
            RT_SHADOW_COMPOSITE_FRAG_GLSL,
            naga::ShaderStage::Fragment,
        )
        .expect("RT shadow bilateral composite shader compiles");
        assert!(!comp.is_empty());

        let mut renderer = match UnlitRenderer::new(800, 480) {
            Ok(r) => r,
            Err(err) if err.is_device_unavailable() => return,
            Err(err) => panic!("unexpected headless startup failure: {err}"),
        };
        if !renderer.supports_ray_tracing() {
            return;
        }
        renderer.set_ray_traced_shadows(true);
        renderer.set_ray_traced_reflections(0.0);

        let mut store = ResourceStore::new();
        let generation = SceneGeneration(1);
        let fence = GpuFenceToken(1);

        let floor_key = MeshKey {
            asset: AssetKey(50),
            part: MeshPart(0),
        };
        let floor = MeshGeometry::new(MeshGeometryDesc {
            key: floor_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-40.0, -5.0, -5.0],
                [40.0, -5.0, -5.0],
                [40.0, -5.0, -80.0],
                [-40.0, -5.0, -80.0],
            ],
            normals: Some(vec![[0.0, 1.0, 0.0]; 4]),
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .unwrap();
        store.upsert_mesh(generation, floor, fence);

        let blocker_key = MeshKey {
            asset: AssetKey(51),
            part: MeshPart(0),
        };
        let blocker = MeshGeometry::new(MeshGeometryDesc {
            key: blocker_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-4.0, 6.0, -18.0],
                [4.0, 6.0, -18.0],
                [4.0, 6.0, -34.0],
                [-4.0, 6.0, -34.0],
            ],
            normals: Some(vec![[0.0, 1.0, 0.0]; 4]),
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .unwrap();
        store.upsert_mesh(generation, blocker, fence);

        let mat_key = MaterialKey(50);
        let mut mat = MaterialResource::new(
            mat_key,
            ResourceVersion(0),
            [0.9, 0.9, 0.9, 1.0],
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
                1.0, 0.0, 0.0, 0.0, //
                0.0, 0.92, -0.39, -2.0, //
                0.0, 0.39, 0.92, 0.0,
            ],
            projection: [
                1.2, 0.0, 0.0, 0.0, //
                0.0, 1.6, 0.0, 0.0, //
                0.0, 0.0, -1.01, -1.0, //
                0.0, 0.0, -1.0, 0.0,
            ],
        };
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        for (inst, key) in [(1, floor_key), (2, blocker_key)] {
            builder
                .push_draw(
                    Eye::Left,
                    SceneInstanceDraw {
                        key: InstanceMeshKey {
                            instance: InstanceId(inst),
                            mesh: key,
                        },
                        material: Some(mat_key),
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
        }
        let snapshot = builder.build().unwrap();
        let frame = renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();

        let apply = renderer
            .rt_pass
            .as_ref()
            .and_then(|rt| rt.apply.as_ref())
            .expect("apply targets created");
        assert!(
            apply.shadow_half.is_some(),
            "expected half-res RT shadow buffer at 800x480"
        );
        assert!(
            apply.refl.is_none(),
            "scene_copy must not be allocated when RT reflections are disabled"
        );

        let mut dark = 0usize;
        let mut bright = 0usize;
        for y in 260..420 {
            for x in 100..700 {
                let r = frame.pixel(x, y)[0];
                if r > 40 && r < 170 {
                    dark += 1;
                } else if r >= 200 {
                    bright += 1;
                }
            }
        }
        assert!(
            dark >= 200 && bright >= 1000,
            "expected shadowed and lit floor regions at 800x480 (dark={dark}, bright={bright})"
        );

        // Full-resolution reference toggle disables the half-res target and matches the bilateral upsample closely.
        assert!(renderer.set_rt_shadows_full_res(true));
        let full_frame = renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();
        let full_apply = renderer
            .rt_pass
            .as_ref()
            .and_then(|rt| rt.apply.as_ref())
            .expect("full-res apply targets created");
        assert!(
            full_apply.shadow_half.is_none(),
            "full-res reference mode must trace directly without half-res buffer"
        );
        let mut diff_sum = 0u64;
        let mut count = 0u64;
        for y in 0..480 {
            for x in 0..800 {
                let a = i32::from(frame.pixel(x, y)[0]);
                let b = i32::from(full_frame.pixel(x, y)[0]);
                diff_sum += (a - b).unsigned_abs() as u64;
                count += 1;
            }
        }
        let mean_diff = diff_sum as f64 / count as f64;
        assert!(
            mean_diff < 2.0,
            "half-res bilateral RT shadows diverged from full-res reference: mean_diff={mean_diff:.3}"
        );
    }
}
