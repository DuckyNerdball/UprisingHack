//! GLSL 450 shaders compiled to SPIR-V via `naga` with skeletal skinning,
//! 3 texture units, PICA200 6-stage TEV combiners, alpha testing, and `f64`
//! view-model composition.

use kiu_engine::geometry::{CompareOp, MaterialResource, MeshGeometry};
use kiu_engine::lighting::{DrawEnvironment, Input, MOST_SOURCES, TABLES};
use kiu_engine::material::{Operation, Source};
use naga::back::spv;
use naga::front::{glsl, wgsl};
use naga::valid::{Capabilities, ValidationFlags, Validator};

use crate::ui::Smoothing;

/// Interleaved byte stride of [`pack_skinned_vertices_le`].
///
/// Layout per vertex (little-endian):
/// - `offset 0`:  `location 0` position `vec3<f32>` (12 bytes)
/// - `offset 12`: `location 1` uv0 `vec2<f32>` (8 bytes)
/// - `offset 20`: `location 2` uv1 `vec2<f32>` (8 bytes)
/// - `offset 28`: `location 3` uv2 `vec2<f32>` (8 bytes)
/// - `offset 36`: `location 4` color `vec4<f32>` (16 bytes)
/// - `offset 52`: `location 5` joints `uvec4<u32>` (16 bytes)
/// - `offset 68`: `location 6` weights `vec4<f32>` (16 bytes)
/// - `offset 84`: `location 7` normal `vec3<f32>` (12 bytes)
/// - `offset 96`: `location 8` tangent `vec3<f32>` (12 bytes)
pub const SKINNED_VERTEX_STRIDE: u32 = 108;

/// Push-constant payload size in bytes (`mat4 proj` + `uvec4 meta`).
pub const DRAW_PUSH_CONSTANT_BYTES: u32 = 80;

/// Packed std430 size of one `GpuMaterial` entry (`63 * 16 = 1008` bytes).
pub const GPU_MATERIAL_BYTES: usize = 1008;

/// Bytes of one lighting table in `set 0, binding 9`. Fog's have half as many.
pub const GPU_TABLE_BYTES: usize = 256 * 8;

/// The record both shaders read for each draw.
macro_rules! gpu_material {
    () => {
        r#"
struct TevStage {
    vec4 constant_color;
    uvec4 cfg; // x=color_packed, y=color_scale_buf, z=alpha_packed, w=alpha_scale_buf
};

struct GpuLight {
    vec4 direction; // toward it in view space, w=1 if it is there
    vec4 diffuse; // w=two sided
    vec4 ambient; // w=1 if the distance weakens the light
    vec4 specular[2]; // w=geometric factor
    vec4 place; // in view space, w=1 if it has one
    vec4 spot; // in view space
    vec4 attenuation; // x=bias, y=scale, z=first table entry's bits
};

struct GpuMaterial {
    vec4 base_color;
    vec4 buffer_color;
    vec4 tex_matrices[6];
    uvec4 flags; // x=use_tev (1=color, 2=alpha), y=alpha_op(0..7,8=off) and samples to smooth its cut with << 8, z=alpha_ref_bits, w=fallback picture unit + 1
    TevStage stages[6];
    uvec4 vertex; // x=game's vertex color, y=mesh has colors, z=hemisphere light, w=times the vertex alpha
    vec4 ground; // w=share of the mesh's color
    vec4 sky;
    vec4 up; // in view space, w=bias
    vec4 to_world[3]; // rows from view space
    vec4 projector[3]; // rows from view space
    uvec4 mapping; // per unit 0=uv, 1=reflection, 2=sphere, 3=projected, w=unit 0 has a cube
    GpuLight lights[2]; // the second only after a first
    // Two distributions, Fresnel, then the reflection's red, green and blue.
    // x=on (Fresnel: 1=diffuse alpha, 2=specular alpha), y=input, z=positive, w=first table entry
    uvec4 lookups[6];
    vec4 lookup_scales[2]; // six, then normal map unit + 1 and rebuild its z
    uvec4 fog; // x=on, y=first table entry, z=table starts at depth 1
    vec4 fog_color;
    vec4 fog_depth; // xy and zw times (view z, 1), divided
    vec4 global_ambient; // w=no highlights where a light does not reach
    vec4 second_projector[3]; // the second unit's, rows from view space
};
"#
    };
}

/// Skinned vertex shader reading per-draw bone matrices from `set 0, binding 0`.
/// It makes the color and reflection coordinates as the game's own vertex shader does.
pub const SCENE_VERTEX_GLSL: &str = concat!(
    "#version 450\n",
    gpu_material!(),
    r#"
layout(location = 0) in vec3 in_pos;
layout(location = 1) in vec2 in_uv0;
layout(location = 2) in vec2 in_uv1;
layout(location = 3) in vec2 in_uv2;
layout(location = 4) in vec4 in_color;
layout(location = 5) in uvec4 in_joints;
layout(location = 6) in vec4 in_weights;
layout(location = 7) in vec3 in_normal;
layout(location = 8) in vec3 in_tangent;

layout(set = 0, binding = 0) readonly buffer Bones {
    mat4 mats[];
} bones;

layout(set = 0, binding = 1) readonly buffer Materials {
    GpuMaterial mats[];
} materials;

layout(push_constant) uniform Push {
    mat4 proj;
    uvec4 meta; // x = bone_offset, y = material_index
} pc;

layout(location = 0) out vec2 v_uv0;
layout(location = 1) out vec2 v_uv1;
layout(location = 2) out vec2 v_uv2;
layout(location = 3) out vec4 v_color;
layout(location = 4) out vec3 v_normal;
layout(location = 5) out vec4 v_frame;
layout(location = 6) out vec3 v_view;
layout(location = 7) out vec3 v_reflection;
layout(location = 8) out vec3 v_projected;

vec3 unit_or_zero(vec3 v) {
    float size = dot(v, v);
    return size > 0.0 ? v / sqrt(size) : vec3(0.0);
}

/// The turn from the view's axes to the surface's, as the game's shader has it. The console blends
/// these between the corners and not the normals, which differs much where a surface faces away.
vec4 surface_frame(vec3 normal, vec3 tangent) {
    vec3 b = unit_or_zero(cross(normal, tangent));
    if (dot(b, b) < 1e-12) {
        // Without tangents, half a turn around the middle of the view's axis and the normal.
        // Some meshes have normals of zero, which makes it the axis itself.
        float s = sqrt(max(0.5 + 0.5 * normal.z, 0.0));
        return s > 0.0 ? vec4(0.5 * normal.xy / s, s, 0.0) : vec4(1.0, 0.0, 0.0, 0.0);
    }
    vec3 t = cross(b, normal);
    vec4 turn;
    if (1.0 + t.x + b.y + normal.z > 1.0 / 256.0) {
        turn = vec4(b.z - normal.y, normal.x - t.z, t.y - b.x, 1.0 + t.x + b.y + normal.z);
    } else if (t.x > b.y && t.x > normal.z) {
        turn = vec4(1.0 + t.x - b.y - normal.z, t.y + b.x, t.z + normal.x, b.z - normal.y);
    } else if (b.y > normal.z) {
        turn = vec4(t.y + b.x, 1.0 - t.x + b.y - normal.z, b.z + normal.y, normal.x - t.z);
    } else {
        turn = vec4(t.z + normal.x, b.z + normal.y, 1.0 - t.x - b.y + normal.z, t.y - b.x);
    }
    return normalize(turn);
}

void main() {
    GpuMaterial m = materials.mats[pc.meta.y];
    vec4 local = vec4(in_pos, 1.0);
    vec3 view_pos = vec3(0.0);
    vec3 normal = vec3(0.0);
    vec3 tangent = vec3(0.0);
    for (int i = 0; i < 4; ++i) {
        float w = in_weights[i];
        if (w != 0.0) {
            mat4 bone = bones.mats[pc.meta.x + in_joints[i]];
            view_pos += w * (bone * local).xyz;
            normal += w * (bone * vec4(in_normal, 0.0)).xyz;
            tangent += w * (bone * vec4(in_tangent, 0.0)).xyz;
        }
    }
    normal = unit_or_zero(normal);
    tangent = unit_or_zero(tangent);
    gl_Position = pc.proj * vec4(view_pos, 1.0);
    v_uv0 = in_uv0;
    v_uv1 = in_uv1;
    v_uv2 = in_uv2;
    v_normal = normal;
    v_frame = surface_frame(normal, tangent);
    v_view = -view_pos;

    vec4 color = m.base_color;
    if (m.vertex.x == 0u) {
        color *= in_color;
    } else if (m.vertex.y != 0u || m.vertex.z != 0u) {
        color.rgb = vec3(0.0);
        if (m.vertex.y != 0u) {
            color.a *= in_color.a;
            color.rgb = m.ground.w * in_color.rgb;
        }
        if (m.vertex.z != 0u) {
            float share = dot(m.up.xyz, normal) * m.up.w + m.up.w;
            vec3 light = m.ground.rgb + (m.sky.rgb - m.ground.rgb) * share;
            if (m.vertex.w != 0u) light *= color.a;
            color.rgb += light * m.base_color.rgb;
        }
        color = max(color, vec4(0.0));
    }
    v_color = color;

    vec3 viewer = unit_or_zero(-view_pos);
    vec3 mirrored = 2.0 * dot(viewer, normal) * normal - viewer;
    v_reflection = vec3(dot(m.to_world[0].xyz, mirrored), dot(m.to_world[1].xyz, mirrored), dot(m.to_world[2].xyz, mirrored));
    vec4 place = vec4(view_pos, 1.0);
    v_projected = vec3(dot(m.projector[0], place), dot(m.projector[1], place), dot(m.projector[2], place));
}
"#
);

/// Fragment shader evaluating the PICA200's lighting and six combiner stages, or simple unlit albedo.
pub const SCENE_FRAGMENT_GLSL: &str = concat!(
    "#version 450\n",
    gpu_material!(),
    r#"
layout(set = 0, binding = 1) readonly buffer Materials {
    GpuMaterial mats[];
} materials;

layout(set = 0, binding = 2) uniform texture2D tex0;
layout(set = 0, binding = 3) uniform texture2D tex1;
layout(set = 0, binding = 4) uniform texture2D tex2;
layout(set = 0, binding = 5) uniform sampler samp0;
layout(set = 0, binding = 6) uniform sampler samp1;
layout(set = 0, binding = 7) uniform sampler samp2;
layout(set = 0, binding = 8) uniform textureCube cube0;
layout(set = 0, binding = 9) readonly buffer Tables {
    vec2 entries[];
} tables;

layout(push_constant) uniform Push {
    mat4 proj;
    uvec4 meta;
} pc;

layout(location = 0) in vec2 v_uv0;
layout(location = 1) in vec2 v_uv1;
layout(location = 2) in vec2 v_uv2;
layout(location = 3) in vec4 v_color;
layout(location = 4) in vec3 v_normal;
layout(location = 5) in vec4 v_frame;
layout(location = 6) in vec3 v_view;
layout(location = 7) in vec3 v_reflection;
layout(location = 8) in vec3 v_projected;
layout(location = 0) out vec4 out_color;
layout(location = 1) out vec4 out_normal;
layout(location = 2) out vec4 out_material;
layout(location = 3) out uint out_samples; // becomes the sample mask

vec2 pick_uv(uint channel) {
    if (channel == 1u) return v_uv1;
    if (channel == 2u) return v_uv2;
    return v_uv0;
}

vec2 apply_uv(uint mapping, vec4 row0, vec4 row1) {
    if (mapping == 1u) return v_reflection.xy;
    if (mapping == 3u) return v_projected.xy / v_projected.z;
    vec2 uv = pick_uv(uint(row1.w + 0.5));
    if (mapping == 2u) uv = v_normal.xy * 0.5 + vec2(0.5);
    vec3 uv_h = vec3(uv, 1.0);
    return vec2(dot(row0.xyz, uv_h), dot(row1.xyz, uv_h));
}

/// The second unit's coordinates, which the third may share.
vec2 second_uv(GpuMaterial m, uint mapping, vec4 row0, vec4 row1) {
    if (mapping != 3u) return apply_uv(mapping, row0, row1);
    vec4 place = vec4(-v_view, 1.0);
    vec2 uv = vec2(dot(m.second_projector[0], place), dot(m.second_projector[1], place));
    return uv / dot(m.second_projector[2], place);
}

#ifdef SMOOTHS
/// How much each of four texels in a row counts, `f` of the way from the second to the third.
vec4 shares(float f) {
    return vec4(
        f * (-0.5 + f * (1.0 - 0.5 * f)),
        1.0 + f * f * (-2.5 + 1.5 * f),
        f * (0.5 + f * (2.0 - 1.5 * f)),
        f * f * (-0.5 + 0.5 * f)
    );
}

/// The first texture by a Catmull-Rom curve, which never leaves the range of the four nearest texels, so that it
/// neither rings nor shows more of what is beside a picture on its sheet than a line would. If alpha is `covered`,
/// a clear texel's color counts for nothing.
vec4 smooth_texel(vec2 uv, bool covered) {
    vec2 size = vec2(textureSize(sampler2D(tex0, samp0), 0));
    vec2 texels = fwidth(uv) * size;
    if (max(texels.x, texels.y) >= 1.0) return texture(sampler2D(tex0, samp0), uv);
    vec2 at = uv * size - 0.5;
    vec2 first = floor(at);
    vec4 across = shares(at.x - first.x);
    vec4 down = shares(at.y - first.y);
    vec4 sum = vec4(0.0);
    vec4 least = vec4(1.0);
    vec4 most = vec4(0.0);
    for (int y = 0; y < 4; ++y) {
        for (int x = 0; x < 4; ++x) {
            vec4 texel = textureLod(sampler2D(tex0, samp0), (first + vec2(x, y) - 0.5) / size, 0.0);
            if (covered) texel.rgb *= texel.a;
            sum += across[x] * down[y] * texel;
            if ((x == 1 || x == 2) && (y == 1 || y == 2)) {
                least = min(least, texel);
                most = max(most, texel);
            }
        }
    }
    sum = clamp(sum, least, most);
    if (covered && sum.a > 0.0) sum.rgb = min(sum.rgb / sum.a, vec3(1.0));
    return sum;
}

/// How fast those shares change.
vec4 share_slopes(float f) {
    return vec4(
        -0.5 + f * (2.0 - 1.5 * f),
        f * (-5.0 + 4.5 * f),
        0.5 + f * (4.0 - 4.5 * f),
        f * (-1.0 + 1.5 * f)
    );
}

/// The first texture, whose channels each say how much of a texel letters cover. A letter's outline is where the curve
/// through that is halfway between the least and the most nearby, so that a thin stroke which covers no texel whole
/// has one too. A pixel has as much of the letter as the outline leaves of it, whatever the size.
vec4 outlined_texel(vec2 uv) {
    vec2 size = vec2(textureSize(sampler2D(tex0, samp0), 0));
    vec2 right = dFdx(uv) * size;
    vec2 below = dFdy(uv) * size;
    vec2 texels = abs(right) + abs(below);
    if (max(texels.x, texels.y) >= 1.0) return texture(sampler2D(tex0, samp0), uv);
    vec2 at = uv * size - 0.5;
    vec2 first = floor(at);
    vec2 past = at - first;
    vec4 across = shares(past.x);
    vec4 down = shares(past.y);
    vec4 across_slopes = share_slopes(past.x);
    vec4 down_slopes = share_slopes(past.y);
    vec4 sum = vec4(0.0);
    vec4 slope_x = vec4(0.0);
    vec4 slope_y = vec4(0.0);
    // of the 3 by 3 around each of the four nearest
    vec4 low[4] = vec4[4](vec4(1.0), vec4(1.0), vec4(1.0), vec4(1.0));
    vec4 high[4] = vec4[4](vec4(0.0), vec4(0.0), vec4(0.0), vec4(0.0));
    for (int y = 0; y < 4; ++y) {
        for (int x = 0; x < 4; ++x) {
            vec4 texel = textureLod(sampler2D(tex0, samp0), (first + vec2(x, y) - 0.5) / size, 0.0);
            sum += across[x] * down[y] * texel;
            slope_x += across_slopes[x] * down[y] * texel;
            slope_y += across[x] * down_slopes[y] * texel;
            if (x < 3 && y < 3) { low[0] = min(low[0], texel); high[0] = max(high[0], texel); }
            if (x > 0 && y < 3) { low[1] = min(low[1], texel); high[1] = max(high[1], texel); }
            if (x < 3 && y > 0) { low[2] = min(low[2], texel); high[2] = max(high[2], texel); }
            if (x > 0 && y > 0) { low[3] = min(low[3], texel); high[3] = max(high[3], texel); }
        }
    }
    vec4 least = mix(mix(low[0], low[1], past.x), mix(low[2], low[3], past.x), past.y);
    vec4 most = mix(mix(high[0], high[1], past.x), mix(high[2], high[3], past.x), past.y);
    // how much changes over a pixel of the picture
    vec4 over_x = slope_x * right.x + slope_y * right.y;
    vec4 over_y = slope_x * below.x + slope_y * below.y;
    vec4 change = max(sqrt(over_x * over_x + over_y * over_y), vec4(1e-5));
    vec4 inside = clamp(0.5 + (sum - 0.5 * (least + most)) / change, 0.0, 1.0);
    // where all is about as much covered there is no outline
    vec4 is_edge = smoothstep(0.05, 0.2, most - least);
    return mix(clamp(sum, least, most), mix(least, most, inside), is_edge);
}
#endif

float look_up(uvec4 lookup, float scale, float cosine, bool two_sided) {
    float place;
    float entry;
    uint at;
    if (lookup.z != 0u) {
        place = (two_sided ? abs(cosine) : max(cosine, 0.0)) * 256.0;
        entry = clamp(floor(place), 0.0, 255.0);
        at = uint(entry);
    } else {
        place = cosine * 128.0;
        entry = clamp(floor(place), -128.0, 127.0);
        // the negative half comes last
        at = uint(entry < 0.0 ? entry + 256.0 : entry);
    }
    vec2 found = tables.entries[lookup.w + at];
    return scale * (found.x + found.y * (place - entry));
}

float table_cosine(uint which, vec3 normal, vec3 viewer, vec3 toward, vec3 halfway, vec3 spot) {
    if (which == 0u) return dot(normal, halfway);
    if (which == 1u) return dot(viewer, halfway);
    if (which == 2u) return dot(normal, viewer);
    if (which == 3u) return dot(toward, normal);
    if (which == 4u) return dot(toward, spot);
    return 0.0;
}

vec3 turned(vec4 q, vec3 v) {
    return v + 2.0 * cross(q.xyz, cross(q.xyz, v) + q.w * v);
}

/// The surface's normal, turned by the normal map if there is one.
vec3 surface_normal(GpuMaterial m, vec4 t0, vec4 t1, vec4 t2) {
    float size = dot(v_frame, v_frame);
    vec4 q = size > 0.0 ? v_frame / sqrt(size) : vec4(0.0, 0.0, 0.0, 1.0);
    uint unit = uint(m.lookup_scales[1].z + 0.5);
    if (unit == 0u) return turned(q, vec3(0.0, 0.0, 1.0));
    vec3 texel = t0.rgb;
    if (unit == 2u) texel = t1.rgb;
    if (unit == 3u) texel = t2.rgb;
    vec3 bump = texel * 2.0 - vec3(1.0);
    if (m.lookup_scales[1].w > 0.5) bump.z = sqrt(max(0.0, 1.0 - dot(bump.xy, bump.xy)));
    return turned(q, bump);
}

/// Cuts a color down to what 8 bits hold, as the emulator does, where Vulkan would take the nearest.
/// The game's bloom goes through several pictures, and with rounding each would add to it.
vec4 whole_bytes(vec4 color) {
    // a hair more, for bytes that came out just short of themselves
    return floor(clamp(color, vec4(0.0), vec4(1.0)) * 255.0 + vec4(1.0 / 256.0)) / 255.0;
}

vec4 tev_source(
    uint code,
    vec4 primary,
    vec4 light_primary,
    vec4 light_secondary,
    vec4 t0,
    vec4 t1,
    vec4 t2,
    vec4 buf,
    vec4 constant,
    vec4 prev
) {
    if (code == 0u) return primary;
    if (code == 1u) return light_primary;
    if (code == 2u) return light_secondary;
    if (code == 3u) return t0;
    if (code == 4u) return t1;
    if (code == 5u) return t2;
    if (code == 6u) return vec4(1.0);
    if (code == 7u) return buf;
    if (code == 8u) return constant;
    return prev;
}

vec3 rgb_operand(vec4 src, uint op) {
    if (op == 1u) return vec3(1.0) - src.rgb;
    if (op == 2u) return vec3(src.a);
    if (op == 3u) return vec3(1.0 - src.a);
    if (op == 4u) return vec3(src.r);
    if (op == 5u) return vec3(1.0 - src.r);
    if (op == 8u) return vec3(src.g);
    if (op == 9u) return vec3(1.0 - src.g);
    if (op == 12u) return vec3(src.b);
    if (op == 13u) return vec3(1.0 - src.b);
    return src.rgb;
}

float alpha_operand(vec4 src, uint op) {
    if (op == 1u) return 1.0 - src.a;
    if (op == 2u) return src.r;
    if (op == 3u) return 1.0 - src.r;
    if (op == 4u) return src.g;
    if (op == 5u) return 1.0 - src.g;
    if (op == 6u) return src.b;
    if (op == 7u) return 1.0 - src.b;
    return src.a;
}

vec3 combine_rgb(uint op, vec3 a, vec3 b, vec3 c) {
    if (op == 0u) return a;
    if (op == 1u) return a * b;
    if (op == 2u) return a + b;
    if (op == 3u) return a + b - vec3(0.5);
    if (op == 4u) return a * c + b * (vec3(1.0) - c);
    if (op == 5u) return a - b;
    if (op == 6u) return vec3(4.0 * dot(a - vec3(0.5), b - vec3(0.5)));
    if (op == 8u) return a * b + c;
    // the sum is clamped before it is multiplied
    if (op == 9u) return min(a + b, vec3(1.0)) * c;
    return a;
}

float combine_alpha(uint op, float a, float b, float c) {
    if (op == 0u) return a;
    if (op == 1u) return a * b;
    if (op == 2u) return a + b;
    if (op == 3u) return a + b - 0.5;
    if (op == 4u) return a * c + b * (1.0 - c);
    if (op == 5u) return a - b;
    if (op == 8u) return a * b + c;
    if (op == 9u) return min(a + b, 1.0) * c;
    return a;
}

bool alpha_passes(uint op, float a, float ref_val) {
    if (op == 0u) return false;
    if (op == 1u || op >= 8u) return true;
    if (op == 2u) return abs(a - ref_val) < (0.5 / 255.0);
    if (op == 3u) return abs(a - ref_val) >= (0.5 / 255.0);
    if (op == 4u) return a < ref_val;
    if (op == 5u) return a <= ref_val;
    if (op == 6u) return a > ref_val;
    return a >= ref_val;
}

void main() {
    GpuMaterial m = materials.mats[pc.meta.y];
    vec4 t0 = vec4(1.0);
    vec4 t1 = vec4(1.0);
    vec4 t2 = vec4(1.0);
    if (m.tex_matrices[0].w > 0.5) {
        if (m.mapping.w != 0u) {
            vec3 toward = v_reflection;
            if (m.mapping.x == 3u) toward = v_projected;
            if (m.mapping.x == 0u || m.mapping.x == 2u) toward = vec3(apply_uv(m.mapping.x, m.tex_matrices[0], m.tex_matrices[1]), 0.0);
            t0 = texture(samplerCube(cube0, samp0), toward);
        } else {
            vec2 uv = apply_uv(m.mapping.x, m.tex_matrices[0], m.tex_matrices[1]);
            uint way = uint(m.tex_matrices[0].w + 0.5);
            if (way == 1u) t0 = texture(sampler2D(tex0, samp0), uv);
#ifdef SMOOTHS
            else if (way == 4u) t0 = outlined_texel(uv);
            else t0 = smooth_texel(uv, way == 3u);
#endif
        }
    }
    if (m.tex_matrices[2].w > 0.5) {
        t1 = texture(sampler2D(tex1, samp1), second_uv(m, m.mapping.y, m.tex_matrices[2], m.tex_matrices[3]));
    }
    if (m.tex_matrices[4].w > 0.5) {
        t2 = texture(sampler2D(tex2, samp2), second_uv(m, m.mapping.z, m.tex_matrices[4], m.tex_matrices[5]));
    }

    // what the game's vertex shader hands to the combiners
    vec4 primary = clamp(v_color, vec4(0.0), vec4(1.0));
    vec4 result = primary;
    if (m.flags.w == 1u) result *= t0;
    if (m.flags.w == 2u) result *= t1;
    if (m.flags.w == 3u) result *= t2;
    if (m.flags.x != 0u) {
        // nothing at all with the lights off, not even alpha
        vec4 light_primary = vec4(0.0);
        vec4 light_secondary = vec4(0.0);
        if (m.lights[0].direction.w > 0.5) {
            light_primary = vec4(m.global_ambient.rgb, 1.0);
            light_secondary.a = 1.0;
            vec3 normal = surface_normal(m, t0, t1, t2);
            vec3 viewer = normalize(v_view);
            for (int number = 0; number < 2; ++number) {
                // from the buffer: choosing from the copy in m makes a frame more than half again as slow
                GpuLight light = materials.mats[pc.meta.y].lights[number];
                if (light.direction.w < 0.5) break;
                bool two_sided = light.diffuse.w > 0.5;
                vec3 toward = light.direction.xyz;
                vec3 away = light.place.xyz + v_view;
                float far = length(away);
                if (light.place.w > 0.5) toward = far > 0.0 ? away / far : vec3(0.0);
                float strength = 1.0;
                if (light.ambient.w > 0.5) {
                    uvec4 table = uvec4(1u, 0u, 1u, floatBitsToUint(light.attenuation.z));
                    strength = look_up(table, 1.0, min(light.attenuation.x + light.attenuation.y * far, 1.0), false);
                }
                vec3 halfway = viewer + toward;
                float half_size = dot(halfway, halfway);
                halfway = half_size > 0.0 ? halfway / sqrt(half_size) : vec3(0.0);
                float facing = dot(toward, normal);
                facing = two_sided ? abs(facing) : max(facing, 0.0);
                light_primary.rgb += (light.diffuse.rgb * facing + light.ambient.rgb) * strength;
                float found[6];
                for (int i = 0; i < 6; ++i) {
                    // green and blue take red's without their own
                    found[i] = i > 3 ? found[3] : 1.0;
                    if (m.lookups[i].x != 0u) {
                        float cosine = table_cosine(m.lookups[i].y, normal, viewer, toward, halfway, light.spot.xyz);
                        found[i] = look_up(m.lookups[i], m.lookup_scales[i / 4][i % 4], cosine, two_sided);
                    }
                }
                // the last light's stays
                if ((m.lookups[2].x & 1u) != 0u) light_primary.a = found[2];
                if ((m.lookups[2].x & 2u) != 0u) light_secondary.a = found[2];
                float geometric = half_size > 0.0 ? min(facing / half_size, 1.0) : 0.0;
                vec3 first = found[0] * light.specular[0].rgb;
                vec3 second = found[1] * vec3(found[3], found[4], found[5]) * light.specular[1].rgb;
                if (light.specular[0].w > 0.5) first *= geometric;
                if (light.specular[1].w > 0.5) second *= geometric;
                bool reached = m.global_ambient.w < 0.5 || facing != 0.0;
                if (reached) light_secondary.rgb += (first + second) * strength;
            }
            light_primary = clamp(light_primary, vec4(0.0), vec4(1.0));
            light_secondary = clamp(light_secondary, vec4(0.0), vec4(1.0));
        }
        vec4 prev = primary;
        vec4 buf = vec4(0.0);
        vec4 next_buf = m.buffer_color;

        for (int i = 0; i < 6; ++i) {
            TevStage st = m.stages[i];
            uint cp = st.cfg.x;
            uint csb = st.cfg.y;
            uint ap = st.cfg.z;
            uint asb = st.cfg.w;

            uint cop = cp & 0xFu;
            vec3 ca = rgb_operand(tev_source((cp >> 4) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, st.constant_color, prev), (cp >> 16) & 0xFu);
            vec3 cb = rgb_operand(tev_source((cp >> 8) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, st.constant_color, prev), (cp >> 20) & 0xFu);
            vec3 cc = rgb_operand(tev_source((cp >> 12) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, st.constant_color, prev), (cp >> 24) & 0xFu);

            uint aop = ap & 0xFu;
            float aa = alpha_operand(tev_source((ap >> 4) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, st.constant_color, prev), (ap >> 16) & 0xFu);
            float ab = alpha_operand(tev_source((ap >> 8) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, st.constant_color, prev), (ap >> 20) & 0xFu);
            float ac = alpha_operand(tev_source((ap >> 12) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, st.constant_color, prev), (ap >> 24) & 0xFu);

            float cscale = float(csb & 0xFu);
            float ascale = float(asb & 0xFu);
            vec3 out_rgb;
            float out_a;
            if (cop == 7u) {
                float d = 4.0 * dot(ca - vec3(0.5), cb - vec3(0.5));
                out_rgb = vec3(d);
                out_a = d;
            } else {
                out_rgb = combine_rgb(cop, ca, cb, cc);
                out_a = combine_alpha(aop, aa, ab, ac);
            }
            prev = vec4(clamp(out_rgb * cscale, 0.0, 1.0), clamp(out_a * ascale, 0.0, 1.0));
            buf = next_buf;
            if (i < 4) {
                if ((csb & 0x100u) != 0u) next_buf.rgb = prev.rgb;
                if ((asb & 0x100u) != 0u) next_buf.a = prev.a;
            }
        }
        if ((m.flags.x & 1u) != 0u) result.rgb = prev.rgb;
        if ((m.flags.x & 2u) != 0u) result.a = prev.a;
    }

    result = whole_bytes(result);
    // how fast the alpha changes from this pixel to the next
    float slope = length(vec2(dFdx(result.a), dFdy(result.a)));
    float cut = uintBitsToFloat(m.flags.z);
    uint samples = m.flags.y >> 8;
    out_samples = 0xFFFFFFFFu;
    if (samples > 1u && slope > 0.0) {
        // The cut goes through the pixel, and the share inside of it is drawn. Next to alphas of
        // 0 and 1 it moves, so that they stay all out and all in.
        slope = min(slope, 1.0);
        float place = clamp(cut, 0.5 * slope, 1.0 - 0.5 * slope);
        float inside = clamp((result.a - place) / slope + 0.5, 0.0, 1.0);
        uint covered = uint(floor(inside * float(samples) + 0.5));
        if (covered == 0u) {
            discard;
        }
        out_samples = (1u << covered) - 1u;
    } else if (!alpha_passes(m.flags.y & 0xFu, result.a, cut)) {
        discard;
    }
    if (m.fog.x != 0u) {
        vec2 z = vec2(-v_view.z, 1.0);
        float depth = clamp(dot(m.fog_depth.xy, z) / dot(m.fog_depth.zw, z), 0.0, 1.0);
        float place = (m.fog.z != 0u ? 1.0 - depth : depth) * 128.0;
        float entry = min(floor(place), 127.0);
        vec2 found = tables.entries[m.fog.y + uint(entry)];
        float share = clamp(found.x + found.y * (place - entry), 0.0, 1.0);
        result.rgb = mix(m.fog_color.rgb, result.rgb, share);
        result = whole_bytes(result);
    }
    out_color = result;
    // Store the interpolated, skinned view normal. Zero alpha marks missing
    // normals and uncovered samples, without changing the material alpha.
    out_normal = vec4(0.0);
    if (dot(v_normal, v_normal) > 1e-8) {
        out_normal = vec4(normalize(v_normal) * 0.5 + 0.5, 1.0);
    }
    // Dedicated material G-buffer (discarded automatically when the render pass
    // has only 2 color attachments): R=reflectivity, G=is_skinned, B=kind, A=valid.
    out_material = vec4(0.0);
    if ((m.fog.w & 4u) != 0u) {
        float refl = clamp(m.fog_color.w, 0.0, 1.0);
        float skinned = ((m.fog.w & 1u) != 0u) ? 1.0 : 0.0;
        float floor_kind = ((m.fog.w & 2u) != 0u) ? 0.5 : 0.0;
        out_material = vec4(refl, skinned, floor_kind, 1.0);
    }
}
"#
);

/// Makes the output `out_samples` the sample mask, which the parser has no name for.
fn bind_sample_mask(module: &mut naga::Module) {
    let mut found = None;
    for (handle, ty) in module.types.iter() {
        let naga::TypeInner::Struct { members, .. } = &ty.inner else {
            continue;
        };
        let named = |member: &naga::StructMember| {
            member.binding.is_some() && member.name.as_deref() == Some("out_samples")
        };
        if let Some(at) = members.iter().position(named) {
            found = Some((handle, ty.clone(), at));
        }
    }
    if let Some((handle, mut ty, at)) = found {
        if let naga::TypeInner::Struct { members, .. } = &mut ty.inner {
            members[at].binding = Some(naga::Binding::BuiltIn(naga::BuiltIn::SampleMask));
        }
        module.types.replace(handle, ty);
    }
}

/// Whether the edge that a material's alpha test cuts is one to see. A blended draw that only leaves
/// out what is nearly clear has none.
pub fn has_visible_cut(material: &MaterialResource) -> bool {
    match material.alpha_test {
        // these let everything or nothing pass
        Some((CompareOp::GreaterEqual, cut)) if cut <= 0.0 => false,
        Some((CompareOp::Greater, cut)) if cut >= 1.0 => false,
        Some((CompareOp::Greater | CompareOp::GreaterEqual, cut)) => {
            !material.blend.enabled || cut > 0.1
        }
        Some((CompareOp::NotEqual, cut)) => !material.blend.enabled && cut == 0.0,
        _ => false,
    }
}

/// Compiles GLSL 450 source for `stage` into validated SPIR-V 1.0 words.
pub fn compile_glsl_to_spirv(source: &str, stage: naga::ShaderStage) -> Result<Vec<u32>, String> {
    compile_glsl(source, glsl::Options::from(stage))
}

/// Compiles [`SCENE_FRAGMENT_GLSL`]. Only the one that `smooths` can read the first texture in any [`Smoothing`]. The
/// registers which that takes cost every pixel of a shader that has it, so the world does without.
pub fn compile_scene_fragment(smooths: bool) -> Result<Vec<u32>, String> {
    let mut options = glsl::Options::from(naga::ShaderStage::Fragment);
    if smooths {
        options.defines.insert("SMOOTHS".into(), "1".into());
    }
    compile_glsl(SCENE_FRAGMENT_GLSL, options)
}

fn compile_glsl(source: &str, options: glsl::Options) -> Result<Vec<u32>, String> {
    let stage = options.stage;
    let run = || -> Result<Vec<u32>, String> {
        let mut module = glsl::Frontend::default()
            .parse(&options, source)
            .map_err(|errors| errors.emit_to_string_with_path(source, "unlit shader"))?;
        bind_sample_mask(&mut module);
        let info = Validator::new(ValidationFlags::all(), Capabilities::IMMEDIATES)
            .validate(&module)
            .map_err(|error| error.emit_to_string_with_path(source, "unlit shader"))?;
        let options = spv::Options {
            lang_version: (1, 0),
            flags: spv::WriterFlags::empty(),
            force_loop_bounding: false,
            ..spv::Options::default()
        };
        let pipeline = spv::PipelineOptions {
            shader_stage: stage,
            entry_point: "main".into(),
        };
        spv::write_vec(&module, &info, &options, Some(&pipeline)).map_err(|error| error.to_string())
    };
    std::panic::catch_unwind(run).unwrap_or_else(|_| Err("naga panicked".to_owned()))
}

/// Compiles WGSL source using `VK_KHR_ray_query` into validated SPIR-V 1.4 words.
pub fn compile_wgsl_ray_query_to_spirv(
    source: &str,
    stage: naga::ShaderStage,
    entry_point: &str,
) -> Result<Vec<u32>, String> {
    let entry_point = entry_point.to_owned();
    let run = move || -> Result<Vec<u32>, String> {
        let mut opts = wgsl::Options::new();
        opts.capabilities = Capabilities::RAY_QUERY | Capabilities::IMMEDIATES;
        let module = wgsl::Frontend::new_with_options(opts)
            .parse(source)
            .map_err(|error| error.emit_to_string_with_path(source, "rt shader"))?;
        let info = Validator::new(
            ValidationFlags::all(),
            Capabilities::RAY_QUERY | Capabilities::IMMEDIATES,
        )
        .validate(&module)
        .map_err(|error| error.emit_to_string_with_path(source, "rt shader"))?;
        let options = spv::Options {
            lang_version: (1, 4),
            flags: spv::WriterFlags::empty(),
            force_loop_bounding: false,
            ..spv::Options::default()
        };
        let pipeline = spv::PipelineOptions {
            shader_stage: stage,
            entry_point,
        };
        spv::write_vec(&module, &info, &options, Some(&pipeline)).map_err(|error| error.to_string())
    };
    std::panic::catch_unwind(run).unwrap_or_else(|_| Err("naga panicked".to_owned()))
}

fn expand_3x4_f64(m: &[f32; 12]) -> [f64; 16] {
    [
        f64::from(m[0]),
        f64::from(m[1]),
        f64::from(m[2]),
        f64::from(m[3]),
        f64::from(m[4]),
        f64::from(m[5]),
        f64::from(m[6]),
        f64::from(m[7]),
        f64::from(m[8]),
        f64::from(m[9]),
        f64::from(m[10]),
        f64::from(m[11]),
        0.0,
        0.0,
        0.0,
        1.0,
    ]
}

fn mul_row_major_4x4_f64(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
    let mut out = [0.0f64; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[r * 4 + c] = a[r * 4] * b[c]
                + a[r * 4 + 1] * b[4 + c]
                + a[r * 4 + 2] * b[8 + c]
                + a[r * 4 + 3] * b[12 + c];
        }
    }
    out
}

/// Transposes a 4x4 matrix between row-major and column-major layout.
pub fn transpose_4x4(m: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[c * 4 + r] = m[r * 4 + c];
        }
    }
    out
}

/// Composes `view * model` (or `view` when `model` is `None`) in `f64` to
/// cancel large world coordinates before narrowing to `f32`, then transposes
/// to column-major order for GLSL `mat4`.
pub fn compose_view_model_f64_col_major(view: &[f32; 12], model: Option<&[f32; 12]>) -> [f32; 16] {
    let v = expand_3x4_f64(view);
    let vm = match model {
        Some(m) => mul_row_major_4x4_f64(&v, &expand_3x4_f64(m)),
        None => v,
    };
    let mut out = [0.0f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[c * 4 + r] = vm[r * 4 + c] as f32;
        }
    }
    out
}

/// Converts a row-major PICA200 pivoted LCD projection (`z/w in [-1, 0]`, rotated 90°)
/// into a row-major upright Vulkan projection (`x/w, y/w in [-1, 1]`, `z/w in [0, 1]`).
pub fn pica_projection_to_vulkan_upright(proj: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for c in 0..4 {
        out[c] = -proj[4 + c];
        out[4 + c] = -proj[c];
        out[8 + c] = -proj[8 + c];
        out[12 + c] = proj[12 + c];
    }
    out
}

/// Composes `projection * view * model` (or `projection * view` when `model` is `None`)
/// in `f64`, then transposes into column-major order for GLSL `mat4`.
pub fn compose_mvp_col_major(
    projection: &[f32; 16],
    view: &[f32; 12],
    model: Option<&[f32; 12]>,
) -> [f32; 16] {
    let p: [f64; 16] = std::array::from_fn(|i| f64::from(projection[i]));
    let v = expand_3x4_f64(view);
    let pv = mul_row_major_4x4_f64(&p, &v);
    let pvm = match model {
        Some(m) => mul_row_major_4x4_f64(&pv, &expand_3x4_f64(m)),
        None => pv,
    };
    let mut out = [0.0f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[c * 4 + r] = pvm[r * 4 + c] as f32;
        }
    }
    out
}

/// Packs one vertex as [`pack_skinned_vertices_le`] does, without a normal, on bone 0.
pub fn pack_vertex_le(out: &mut Vec<u8>, position: [f32; 3], uvs: [[f32; 2]; 3], color: [f32; 4]) {
    let start = out.len();
    let numbers = position.iter().chain(uvs.as_flattened()).chain(&color);
    out.extend(numbers.flat_map(|v| v.to_le_bytes()));
    out.extend([0; 16]);
    out.extend(1.0f32.to_le_bytes());
    out.resize(start + SKINNED_VERTEX_STRIDE as usize, 0);
}

/// Packs a [`MeshGeometry`] into little-endian bytes matching [`SKINNED_VERTEX_STRIDE`].
pub fn pack_skinned_vertices_le(mesh: &MeshGeometry) -> Vec<u8> {
    let count = mesh.positions().len();
    let mut out = Vec::with_capacity(count * SKINNED_VERTEX_STRIDE as usize);
    let positions = mesh.positions();
    let uv0 = mesh.uv_set(0);
    let uv1 = mesh.uv_set(1).or(uv0);
    let uv2 = mesh.uv_set(2).or(uv0);
    let colors = mesh.colors();
    let skins = mesh.skin_weights();
    for i in 0..count {
        for &v in &positions[i] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for uvs in [uv0, uv1, uv2] {
            let uv = uvs.map_or([0.0, 0.0], |u| u[i]);
            for v in uv {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        let color = colors.map_or([1.0, 1.0, 1.0, 1.0], |c| c[i]);
        for v in color {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let (joints, weights) = skins.map_or(([0u16; 4], [1.0f32, 0.0, 0.0, 0.0]), |s| {
            (s[i].joints, s[i].weights)
        });
        for j in joints {
            out.extend_from_slice(&u32::from(j).to_le_bytes());
        }
        for w in weights {
            out.extend_from_slice(&w.to_le_bytes());
        }
        for direction in [mesh.normals(), mesh.tangents()] {
            for v in direction.map_or([0.0; 3], |all| all[i]) {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    out
}

/// Packs the 80-byte push-constant block for one draw call.
pub fn pack_draw_push_constants_le(
    proj_col_major: &[f32; 16],
    bone_offset: u32,
    material_index: u32,
) -> [u8; 80] {
    let mut out = [0u8; 80];
    for (i, &v) in proj_col_major.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out[64..68].copy_from_slice(&bone_offset.to_le_bytes());
    out[68..72].copy_from_slice(&material_index.to_le_bytes());
    out
}

fn encode_source(s: Source) -> u32 {
    match s {
        Source::Primary => 0,
        Source::LightPrimary => 1,
        Source::LightSecondary => 2,
        Source::Texture0 => 3,
        Source::Texture1 => 4,
        Source::Texture2 => 5,
        Source::Texture3 => 6,
        Source::Buffer => 7,
        Source::Constant => 8,
        Source::Previous => 9,
    }
}

fn encode_operation(op: Operation) -> u32 {
    match op {
        Operation::Replace => 0,
        Operation::Modulate => 1,
        Operation::Add => 2,
        Operation::AddSigned => 3,
        Operation::Interpolate => 4,
        Operation::Subtract => 5,
        Operation::Dot3Rgb => 6,
        Operation::Dot3Rgba => 7,
        Operation::MultiplyAdd => 8,
        Operation::AddMultiply => 9,
    }
}

fn encode_compare(cmp: Option<CompareOp>) -> u32 {
    match cmp {
        Some(CompareOp::Never) => 0,
        Some(CompareOp::Always) => 1,
        Some(CompareOp::Equal) => 2,
        Some(CompareOp::NotEqual) => 3,
        Some(CompareOp::Less) => 4,
        Some(CompareOp::LessEqual) => 5,
        Some(CompareOp::Greater) => 6,
        Some(CompareOp::GreaterEqual) => 7,
        None => 8,
    }
}

/// Which of a material's color and alpha its combiners can make. Without
/// an environment nothing says what light there is for those that read it.
pub fn tev_channels(m: &MaterialResource, known: bool) -> [bool; 2] {
    let Some(tev) = &m.tev else {
        return [false; 2];
    };
    if known {
        return [true; 2];
    }
    let light = |s| matches!(s, Source::LightPrimary | Source::LightSecondary);
    let earlier = |s| matches!(s, Source::Previous | Source::Buffer);
    let alpha = tev.stages.iter().all(|stage| {
        // an operand past the second takes a color, which an earlier stage may have lit
        let mut used = stage.alpha.used();
        used.all(|(s, operand)| !light(s) && !(earlier(s) && operand >= 2))
            && stage.color.operation != Operation::Dot3Rgba
    });
    let mut stages = tev.stages.iter();
    let unlit = stages.all(|s| {
        // this one makes the alpha too
        let alpha = s
            .alpha
            .used()
            .filter(|_| s.color.operation != Operation::Dot3Rgba);
        !s.color.used().chain(alpha).any(|(s, _)| light(s))
    });
    [unlit, unlit || alpha]
}

/// Returns `true` when `m`'s combiners read no light, so they work on a draw without an environment.
pub fn material_uses_tev(m: &MaterialResource) -> bool {
    tev_channels(m, false)[0]
}

/// Whether the combiners' color needs a texture that is on but cannot be sampled.
/// One that only their alpha needs counts as opaque.
pub fn lacks_texture(m: &MaterialResource, has_tex: [bool; 3], known: bool) -> bool {
    let (Some(tev), [true, _]) = (&m.tev, tev_channels(m, known)) else {
        return false;
    };
    let mut used = tev.stages.iter().flat_map(|stage| stage.color.used());
    used.any(|(source, _)| match source {
        Source::Texture0 => m.texture_units[0].is_some() && !has_tex[0],
        Source::Texture1 => m.texture_units[1].is_some() && !has_tex[1],
        Source::Texture2 => m.texture_units[2].is_some() && !has_tex[2],
        _ => false,
    })
}

/// What a draw's record needs besides its material.
#[derive(Clone, Copy, Default)]
pub struct DrawContext<'a> {
    /// samples of each pixel, which smooth what an alpha test cuts if there are several
    pub samples: u32,
    /// which units have a texture on the GPU
    pub has_tex: [bool; 3],
    /// how the first of them is read
    pub smoothing: Smoothing,
    pub environment: Option<&'a DrawEnvironment>,
    /// row-major, from the world
    pub view: [f32; 12],
    pub mesh_has_colors: bool,
    /// where each of the light's tables starts among the frame's entries
    pub tables: [u32; TABLES.len()],
    /// the same for each source's distance
    pub distance_tables: [u32; MOST_SOURCES],
    /// the same for the fog's
    pub fog_table: u32,
    /// per-draw surface classification written to the dedicated material G-buffer
    pub surface: Option<crate::material_surface::SurfaceClassification>,
}

/// The matrix that undoes a view, which only turns and moves.
fn inverse_view_f64(view: &[f32; 12]) -> [f64; 16] {
    let v = view.map(f64::from);
    let mut out = [0.0; 16];
    for r in 0..3 {
        for c in 0..3 {
            out[r * 4 + c] = v[c * 4 + r];
        }
        out[r * 4 + 3] = -(0..3).map(|k| v[k * 4 + r] * v[k * 4 + 3]).sum::<f64>();
    }
    out[15] = 1.0;
    out
}

/// Packs one [`MaterialResource`] into the std430 `GpuMaterial` SSBO record of [`GPU_MATERIAL_BYTES`].
pub fn pack_gpu_material_le(
    mat: Option<&MaterialResource>,
    draw: &DrawContext,
) -> [u8; GPU_MATERIAL_BYTES] {
    let has_tex = draw.has_tex;
    let first_unit = match draw.smoothing {
        _ if !has_tex[0] => 0.0,
        Smoothing::Sampler => 1.0,
        Smoothing::Curve => 2.0,
        Smoothing::CurveOfCovered => 3.0,
        Smoothing::Outline => 4.0,
    };
    let environment = draw.environment;
    let light = environment.and_then(|e| e.light.as_ref());
    let mut out = [0u8; GPU_MATERIAL_BYTES];
    let write_f32 = |buf: &mut [u8], off: usize, v: f32| {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    };
    let write_u32 = |buf: &mut [u8], off: usize, v: u32| {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    };

    let Some(m) = mat else {
        for i in 0..4 {
            write_f32(&mut out, i * 4, 1.0);
        }
        if let Some(surface) = draw.surface {
            write_u32(&mut out, 908, surface.pack_flags());
            write_f32(&mut out, 924, surface.clamped_reflectivity());
        }
        write_u32(&mut out, 132, 8); // alpha_test disabled
        return out;
    };

    for (i, &c) in m.base_color.iter().enumerate() {
        write_f32(&mut out, i * 4, c);
    }

    let (alpha_op, alpha_ref) = match m.alpha_test {
        Some((op, r)) => (encode_compare(Some(op)), r),
        None => (8, 0.0),
    };
    let [tev_color, tev_alpha] = tev_channels(m, environment.is_some());
    let mut picture = u32::from(has_tex[0]);

    if m.tev.is_some() {
        // the picture an unlit draw falls back to is the first that can be sampled
        let first = has_tex.iter().position(|&has| has);
        picture = first.map_or(0, |unit| unit as u32 + 1);
        for unit in 0..3 {
            let base = 32 + unit * 32;
            match m.texture_units[unit] {
                Some(b) => {
                    let tm = b.texture_matrix;
                    write_f32(&mut out, base, tm[0]);
                    write_f32(&mut out, base + 4, tm[1]);
                    write_f32(&mut out, base + 8, tm[2]);
                    let has = if has_tex[unit] { 1.0 } else { 0.0 };
                    write_f32(
                        &mut out,
                        base + 12,
                        if unit == 0 { first_unit } else { has },
                    );
                    write_f32(&mut out, base + 16, tm[3]);
                    write_f32(&mut out, base + 20, tm[4]);
                    write_f32(&mut out, base + 24, tm[5]);
                    write_f32(&mut out, base + 28, f32::from(b.uv_channel));
                }
                None => {
                    write_f32(&mut out, base, 1.0);
                    write_f32(&mut out, base + 20, 1.0);
                }
            }
        }
    } else {
        let tm = m.texture_matrix;
        write_f32(&mut out, 32, tm[0]);
        write_f32(&mut out, 36, tm[1]);
        write_f32(&mut out, 40, tm[2]);
        write_f32(&mut out, 44, first_unit);
        write_f32(&mut out, 48, tm[3]);
        write_f32(&mut out, 52, tm[4]);
        write_f32(&mut out, 56, tm[5]);
        write_f32(&mut out, 60, 0.0);
        // Ensure units 1/2 stay valid identity disabled matrices.
        for unit in 1..3 {
            let base = 32 + unit * 32;
            write_f32(&mut out, base, 1.0);
            write_f32(&mut out, base + 20, 1.0);
        }
    }

    let channels = u32::from(tev_color) | u32::from(tev_alpha) << 1;
    write_u32(&mut out, 128, channels);
    let smoothed = if has_visible_cut(m) { draw.samples } else { 0 };
    write_u32(&mut out, 132, alpha_op | smoothed << 8);
    write_u32(&mut out, 136, alpha_ref.to_bits());
    write_u32(&mut out, 140, picture);

    if let Some(tev) = m.tev {
        for (i, &c) in tev.buffer_color.iter().enumerate() {
            write_f32(&mut out, 16 + i * 4, f32::from(c) / 255.0);
        }
        for (idx, st) in tev.stages.iter().enumerate() {
            let base = 144 + idx * 32;
            for (i, &c) in st.constant.iter().enumerate() {
                write_f32(&mut out, base + i * 4, f32::from(c) / 255.0);
            }
            let color_packed = encode_operation(st.color.operation)
                | (encode_source(st.color.sources[0]) << 4)
                | (encode_source(st.color.sources[1]) << 8)
                | (encode_source(st.color.sources[2]) << 12)
                | (u32::from(st.color.operands[0]) << 16)
                | (u32::from(st.color.operands[1]) << 20)
                | (u32::from(st.color.operands[2]) << 24);
            let color_scale_buf = u32::from(st.color.scale) | (u32::from(st.to_buffer[0]) << 8);
            let alpha_packed = encode_operation(st.alpha.operation)
                | (encode_source(st.alpha.sources[0]) << 4)
                | (encode_source(st.alpha.sources[1]) << 8)
                | (encode_source(st.alpha.sources[2]) << 12)
                | (u32::from(st.alpha.operands[0]) << 16)
                | (u32::from(st.alpha.operands[1]) << 20)
                | (u32::from(st.alpha.operands[2]) << 24);
            let alpha_scale_buf = u32::from(st.alpha.scale) | (u32::from(st.to_buffer[1]) << 8);
            write_u32(&mut out, base + 16, color_packed);
            write_u32(&mut out, base + 20, color_scale_buf);
            write_u32(&mut out, base + 24, alpha_packed);
            write_u32(&mut out, base + 28, alpha_scale_buf);
        }
    }

    let mut row = |at: usize, xyz: [f32; 3], w: f32| {
        for (i, v) in xyz.into_iter().chain([w]).enumerate() {
            write_f32(&mut out, at + i * 4, v);
        }
    };
    let v = &draw.view;
    let to_view = |d: [f32; 3]| [0, 4, 8].map(|r| v[r] * d[0] + v[r + 1] * d[1] + v[r + 2] * d[2]);
    let flag = |on: bool| f32::from(u8::from(on));
    if let Some(h) = environment.and_then(|e| e.hemisphere) {
        row(368, h.sky, 0.0);
        row(384, to_view(h.up), h.bias);
        row(352, h.ground, 0.0);
    }
    for i in 0..3 {
        row(400 + i * 16, [v[i], v[4 + i], v[8 + i]], 0.0);
    }
    let projectors = environment.map_or([None; 2], |e| [e.projector, e.second_projector]);
    for (projector, at) in projectors.into_iter().zip([448, 960]) {
        let Some(projector) = projector else { continue };
        let from_view = mul_row_major_4x4_f64(&expand_3x4_f64(&projector), &inverse_view_f64(v));
        for i in 0..3 {
            let [x, y, z, w] = [0, 1, 2, 3].map(|c| from_view[i * 4 + c] as f32);
            row(at + i * 16, [x, y, z], w);
        }
    }
    if let Some(light) = light {
        for (number, source) in light.sources.iter().take(MOST_SOURCES).enumerate() {
            let at = 512 + number * 128;
            let attenuation = source.attenuation.as_ref();
            row(at, to_view(source.direction), 1.0);
            row(at + 16, source.diffuse, flag(source.two_sided));
            row(at + 32, source.ambient, flag(attenuation.is_some()));
            for i in 0..2 {
                row(
                    at + 48 + i * 16,
                    source.specular[i],
                    flag(source.geometric[i]),
                );
            }
            if let Some(p) = source.place {
                let turned = to_view(p);
                row(at + 80, [0, 1, 2].map(|i| turned[i] + v[i * 4 + 3]), 1.0);
            }
            row(at + 96, to_view(source.spot), 0.0);
            if let Some(a) = attenuation {
                let table = f32::from_bits(draw.distance_tables[number]);
                row(at + 112, [a.bias, a.scale, table], 0.0);
            }
        }
        row(944, light.global_ambient, flag(light.clamp_highlights));
        let scales = light
            .lookups
            .each_ref()
            .map(|l| l.as_ref().map_or(1.0, |l| l.scale));
        let map = light.normal_map;
        let unit = map.map_or(0.0, |map| f32::from(map.unit) + 1.0);
        row(864, [scales[0], scales[1], scales[2]], scales[3]);
        row(
            880,
            [scales[4], scales[5], unit],
            flag(map.is_some_and(|map| map.rebuild_z)),
        );
        for (i, lookup) in light.lookups.iter().enumerate() {
            let Some(lookup) = lookup else { continue };
            let input = match lookup.input {
                Input::NormalHalf => 0,
                Input::ViewHalf => 1,
                Input::NormalView => 2,
                Input::LightNormal => 3,
                Input::LightSpot => 4,
                Input::Zero => 5,
            };
            let on = match i {
                2 => u32::from(light.fresnel[0]) | u32::from(light.fresnel[1]) << 1,
                _ => 1,
            };
            let words = [on, input, u32::from(lookup.positive), draw.tables[i]];
            for (k, word) in words.into_iter().enumerate() {
                write_u32(&mut out, 768 + i * 16 + k * 4, word);
            }
        }
    }
    if let Some(fog) = environment.and_then(|e| e.fog.as_ref()) {
        for (k, word) in [1, draw.fog_table, u32::from(fog.flipped)]
            .into_iter()
            .enumerate()
        {
            write_u32(&mut out, 896 + k * 4, word);
        }
        for (k, v) in fog.color.into_iter().enumerate() {
            write_f32(&mut out, 912 + k * 4, v);
        }
        for (k, v) in fog.depth.as_flattened().iter().enumerate() {
            write_f32(&mut out, 928 + k * 4, *v);
        }
    }
    if let Some(color) = m.vertex_color {
        let hemisphere = color.hemisphere && environment.is_some_and(|e| e.hemisphere.is_some());
        let words = [true, draw.mesh_has_colors, hemisphere, color.shaded];
        for (k, on) in words.into_iter().enumerate() {
            write_u32(&mut out, 336 + k * 4, u32::from(on));
        }
        write_f32(&mut out, 364, color.mesh_share);
    }
    for (unit, binding) in m.texture_units.iter().enumerate() {
        let mapping = binding.map_or(0, |binding| binding.mapping as u32);
        write_u32(&mut out, 496 + unit * 4, mapping);
    }
    let cube = m.texture_units[0].is_some_and(|binding| binding.cube);
    write_u32(&mut out, 508, u32::from(cube));
    if let Some(surface) = draw.surface {
        write_u32(&mut out, 908, surface.pack_flags());
        write_f32(&mut out, 924, surface.clamped_reflectivity());
    }

    out
}
