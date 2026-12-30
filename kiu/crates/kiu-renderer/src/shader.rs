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

/// Which color/G-buffer attachments a fragment shader writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OutputMask {
    /// Only `out_color` (`location = 0`). Used for baseline/MSAA, translucent, and filter/overlay passes.
    ColorOnly,
    /// `out_color` + `out_normal` (`location = 0, 1`). Used when SSAO or shadow maps are active.
    ColorNormal,
    /// `out_color` + `out_normal` + `out_material` (`location = 0, 1, 2`). Used when RT is active.
    ColorNormalMaterial,
}

/// Alpha test / coverage behavior for a fragment shader.
/// Keeping `Opaque` free of `discard` and `gl_SampleMask` enables hardware Early-Z / Hi-Z.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AlphaTestMode {
    /// No alpha test (or always-pass): Early-Z enabled, no `discard`, no `SampleMask`.
    Opaque,
    /// Alpha test via `discard`; no `SampleMask` or alpha derivatives.
    Discard,
    /// MSAA alpha-to-coverage via `BuiltIn::SampleMask` + `dFdx/dFdy` + `discard`.
    AlphaToCoverage,
}

/// Bounded specialization path for scene, filter, and overlay shaders.
/// [`ShaderPath::Full`] preserves the complete generic uber-shader as a correctness fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShaderPath {
    /// Flat 2D quad (FilterImages, Flare, Overlays, Composed text): no skinning, lighting, fog, or normals.
    Flat2D,
    /// Flat 2D quad with Catmull-Rom / outline smoothing for UI art & text.
    Flat2DSmooth,
    /// 3D unlit draw with at most 1 UV-mapped 2D texture: trimmed varyings, no lighting/cube/multi-tex.
    SceneUnlit,
    /// Full generic 3D shader (lighting, normal maps, cube/sphere/projected UVs, 3 textures, fog).
    Full,
    /// Full generic 3D shader with Catmull-Rom / outline smoothing (menu pages).
    FullSmooth,
}

/// Cache key for a compiled specialized fragment shader module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FragVariant {
    pub path: ShaderPath,
    pub alpha: AlphaTestMode,
    pub outputs: OutputMask,
}

/// Cache key for a compiled specialized vertex shader module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VertVariant {
    Flat2D,
    SceneUnlitColorOnly,
    SceneUnlitWithNormal,
    Full,
}

impl FragVariant {
    /// The vertex shader variant whose output interface matches this fragment shader.
    pub fn vertex_variant(self) -> VertVariant {
        match self.path {
            ShaderPath::Flat2D | ShaderPath::Flat2DSmooth => VertVariant::Flat2D,
            ShaderPath::SceneUnlit => match self.outputs {
                OutputMask::ColorOnly => VertVariant::SceneUnlitColorOnly,
                OutputMask::ColorNormal | OutputMask::ColorNormalMaterial => {
                    VertVariant::SceneUnlitWithNormal
                }
            },
            ShaderPath::Full | ShaderPath::FullSmooth => VertVariant::Full,
        }
    }
}

/// Returns the bounded alpha-test shader mode for `mat` under `samples` MSAA.
pub fn alpha_test_mode(mat: Option<&MaterialResource>, samples: u32) -> AlphaTestMode {
    let Some(m) = mat else {
        return AlphaTestMode::Opaque;
    };
    match m.alpha_test {
        None | Some((CompareOp::Always, _)) => AlphaTestMode::Opaque,
        Some((CompareOp::GreaterEqual, cut)) if cut <= 0.0 => AlphaTestMode::Opaque,
        Some(_) if samples > 1 && has_visible_cut(m) => AlphaTestMode::AlphaToCoverage,
        Some(_) => AlphaTestMode::Discard,
    }
}

/// Returns the number of active leading TEV stages (`0..=6`) before all remaining stages
/// become pure `Replace(Previous, op=0, scale=1, to_buffer=false)` no-ops.
pub fn active_tev_stages(m: &MaterialResource) -> u32 {
    let Some(tev) = &m.tev else {
        return 0;
    };
    let mut end = 0u32;
    for (i, st) in tev.stages.iter().enumerate() {
        let noop_c = st.color.operation == Operation::Replace
            && st.color.sources[0] == Source::Previous
            && st.color.operands[0] == 0
            && st.color.scale == 1
            && !st.to_buffer[0];
        let noop_a = st.alpha.operation == Operation::Replace
            && st.alpha.sources[0] == Source::Previous
            && st.alpha.operands[0] == 0
            && st.alpha.scale == 1
            && !st.to_buffer[1];
        if !(noop_c && noop_a) {
            end = (i + 1) as u32;
        }
    }
    end
}

/// Shared TEV / alpha-test / 8-bit truncation helpers used across specialized fragment shaders.
macro_rules! tev_helpers {
    () => {
        r#"
/// Cuts a color down to what 8 bits hold, as the emulator does, where Vulkan would take the nearest.
/// The game's bloom goes through several pictures, and with rounding each would add to it.
vec4 whole_bytes(vec4 color) {
    // a hair more, for bytes that came out just short of themselves
    return floor(clamp(color, vec4(0.0), vec4(1.0)) * 255.0 + vec4(1.0 / 256.0)) / 255.0;
}

vec3 srgb_to_linear_vec3(vec3 c) {
    vec3 x = max(c, vec3(0.0));
    return mix(x / 12.92, pow((x + 0.055) / 1.055, vec3(2.4)), step(vec3(0.04045), x));
}

/// An overlay's color, `scale` times as bright and encoded as before.
vec3 brighter(vec3 color, float scale) {
    vec3 x = srgb_to_linear_vec3(clamp(color, 0.0, 1.0)) * scale;
    return mix(x * 12.92, 1.055 * pow(x, vec3(1.0 / 2.4)) - 0.055, step(vec3(0.0031308), x));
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
    if (op == 0u) return src.rgb;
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
    if (op == 0u) return src.a;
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
"#
    };
}

/// Shared Catmull-Rom and outline-extraction helpers for UI/menu smoothing variants.
macro_rules! smooth_helpers {
    () => {
        r#"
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
"#
    };
}

/// Shared TEV loop body (expects `tev_flags`, `primary`, `light_primary`, `light_secondary`,
/// `t0`, `t1`, `t2`, `result`, `materials.mats[pc.meta.y]` and `keeps_headroom` in scope).
/// The last says whether the last stage may go past 1.0. A draw is told so by its push constants,
/// and a compute filter, which has the picture's height there, by `HDR_F16`.
macro_rules! eval_tev_stages {
    () => {
        r#"
    if ((tev_flags & 3u) != 0u) {
        vec4 prev = primary;
        vec4 buf = vec4(0.0);
        vec4 next_buf = materials.mats[pc.meta.y].buffer_color;
        int stage_count = int((tev_flags >> 8) & 0xFu);
        for (int i = 0; i < stage_count; ++i) {
            uvec4 cfg = materials.mats[pc.meta.y].stages[i].cfg;
            vec4 kcol = materials.mats[pc.meta.y].stages[i].constant_color;
            uint cp = cfg.x;
            uint csb = cfg.y;
            uint ap = cfg.z;
            uint asb = cfg.w;

            uint cop = cp & 0xFu;
            vec3 ca = rgb_operand(
                tev_source((cp >> 4) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, kcol, prev),
                (cp >> 16) & 0xFu
            );
            vec3 cb = vec3(0.0);
            if (cop != 0u) {
                cb = rgb_operand(
                    tev_source((cp >> 8) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, kcol, prev),
                    (cp >> 20) & 0xFu
                );
            }
            vec3 cc = vec3(0.0);
            if (cop == 4u || cop >= 8u) {
                cc = rgb_operand(
                    tev_source((cp >> 12) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, kcol, prev),
                    (cp >> 24) & 0xFu
                );
            }

            float cscale = float(csb & 0xFu);
            float ascale = float(asb & 0xFu);
            vec3 out_rgb;
            float out_a;
            if (cop == 7u) {
                float d = 4.0 * dot(ca - vec3(0.5), cb - vec3(0.5));
                out_rgb = vec3(d);
                out_a = d;
            } else {
                uint aop = ap & 0xFu;
                float aa = alpha_operand(
                    tev_source((ap >> 4) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, kcol, prev),
                    (ap >> 16) & 0xFu
                );
                float ab = 0.0;
                if (aop != 0u) {
                    ab = alpha_operand(
                        tev_source((ap >> 8) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, kcol, prev),
                        (ap >> 20) & 0xFu
                    );
                }
                float ac = 0.0;
                if (aop == 4u || aop >= 8u) {
                    ac = alpha_operand(
                        tev_source((ap >> 12) & 0xFu, primary, light_primary, light_secondary, t0, t1, t2, buf, kcol, prev),
                        (ap >> 24) & 0xFu
                    );
                }
                out_rgb = combine_rgb(cop, ca, cb, cc);
                out_a = combine_alpha(aop, aa, ab, ac);
            }
            bool hdr_unclamp = keeps_headroom && (tev_flags & 0x10000u) != 0u && i + 1 == stage_count;
            vec3 scaled_rgb = out_rgb * cscale;
            prev = vec4(
                hdr_unclamp ? max(scaled_rgb, vec3(0.0)) : clamp(scaled_rgb, 0.0, 1.0),
                clamp(out_a * ascale, 0.0, 1.0)
            );
            buf = next_buf;
            if (i < 4) {
                if ((csb & 0x100u) != 0u) next_buf.rgb = prev.rgb;
                if ((asb & 0x100u) != 0u) next_buf.a = prev.a;
            }
        }
        if ((tev_flags & 1u) != 0u) result.rgb = prev.rgb;
        if ((tev_flags & 2u) != 0u) result.a = prev.a;
    }
"#
    };
}

/// Shared alpha-test / sample-mask tail controlled by `ALPHA_TO_COVERAGE` and `ALPHA_DISCARD`.
/// When neither is defined, emits zero `discard`, zero `out_samples`, and zero derivatives
/// so hardware Early-Z / Hi-Z stays active.
macro_rules! eval_alpha_test {
    () => {
        r#"
#ifdef ALPHA_TO_COVERAGE
    {
        // how fast the alpha changes from this pixel to the next
        float slope = length(vec2(dFdx(result.a), dFdy(result.a)));
        uvec4 fl = materials.mats[pc.meta.y].flags;
        float cut = uintBitsToFloat(fl.z);
        uint samples = fl.y >> 8;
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
        } else if (!alpha_passes(fl.y & 0xFu, result.a, cut)) {
            discard;
        }
    }
#endif
#ifdef ALPHA_DISCARD
    {
        uvec4 fl = materials.mats[pc.meta.y].flags;
        if (!alpha_passes(fl.y & 0xFu, result.a, uintBitsToFloat(fl.z))) {
            discard;
        }
    }
#endif
"#
    };
}

/// Fused in-place compute shader that combines a 1D per-channel color-grading LUT (`pass[0]`)
/// with the final additive bloom/glow composite (`pass[8]`) in a single full-resolution pass
/// over `color_image` (`rgba8` in SDR or `rgba16f` under `#ifdef HDR_F16`, `GENERAL`).
pub const FUSED_BLOOM_COMP_GLSL: &str = concat!(
    "#version 450\n",
    "layout(local_size_x = 8, local_size_y = 8, local_size_z = 1) in;\n",
    gpu_material!(),
    r#"
#ifdef HDR_F16
layout(set = 0, binding = 0, rgba16f) uniform image2D u_picture;
#else
layout(set = 0, binding = 0, rgba8) uniform image2D u_picture;
#endif
layout(set = 0, binding = 1) readonly buffer Materials {
    GpuMaterial mats[];
} materials;
layout(set = 0, binding = 2) uniform texture2D tex0;
layout(set = 0, binding = 3) uniform texture2D tex1;
layout(set = 0, binding = 4) uniform sampler samp0;
layout(set = 0, binding = 5) uniform sampler samp1;
layout(set = 0, binding = 6) readonly buffer Tables {
    vec2 entries[];
} tables;

layout(push_constant) uniform Push {
    uvec4 meta; // x = width, y = material_index (bloom pass), z = height, w = lut_entry_offset | (alpha_blend << 24)
    vec4 u0_orig_dx; // xy = c0, zw = c1 - c0
    vec4 u0_dy_u1_orig; // xy = c2 - c0 (u0), zw = c0 (u1)
    vec4 u1_dx_dy; // xy = c1 - c0 (u1), zw = c2 - c0 (u1)
} pc;
"#,
    tev_helpers!(),
    r#"
float lut_ch(uint lut_base, uint idx, uint ch) {
    if (ch == 0u) return tables.entries[lut_base + idx * 2u].x;
    if (ch == 1u) return tables.entries[lut_base + idx * 2u].y;
    return tables.entries[lut_base + idx * 2u + 1u].x;
}

float lut_eval_hdr(float v, uint lut_base, uint ch) {
    float x = max(v, 0.0);
    if (x <= 1.0) {
        float pos = x * 255.0;
        uint lo = min(uint(floor(pos)), 255u);
        uint hi = min(lo + 1u, 255u);
        float frac = pos - float(lo);
        return mix(lut_ch(lut_base, lo, ch), lut_ch(lut_base, hi, ch), frac);
    }
    float top = lut_ch(lut_base, 255u, ch);
    float tail = lut_ch(lut_base, 240u, ch);
    float slope = max((top - tail) / (15.0 / 255.0), 0.25);
    return top + (x - 1.0) * slope;
}

vec4 lut_grade(vec4 c, uint lut_base) {
#ifdef HDR_F16
    float r = lut_eval_hdr(c.r, lut_base, 0u);
    float g = lut_eval_hdr(c.g, lut_base, 1u);
    float b = lut_eval_hdr(c.b, lut_base, 2u);
    float a = tables.entries[lut_base + 1u].y;
    return vec4(r, g, b, a);
#else
    uvec3 idx = uvec3(clamp(floor(c.rgb * 255.0 + 0.5), 0.0, 255.0));
    float r = tables.entries[lut_base + idx.r * 2u].x;
    float g = tables.entries[lut_base + idx.g * 2u].y;
    float b = tables.entries[lut_base + idx.b * 2u + 1u].x;
    float a = tables.entries[lut_base + 1u].y;
    return vec4(r, g, b, a);
#endif
}

vec2 apply_mat_uv(vec2 uv, vec4 row0, vec4 row1) {
    vec3 uv_h = vec3(uv, 1.0);
    return vec2(dot(row0.xyz, uv_h), dot(row1.xyz, uv_h));
}

float alpha_factor(uint code, float sa, float da) {
    if (code == 0u) return 0.0;
    if (code == 1u) return 1.0;
    if (code == 2u) return sa;
    if (code == 3u) return 1.0 - sa;
    if (code == 4u) return da;
    if (code == 5u) return 1.0 - da;
    return 1.0;
}

void main() {
    uvec2 gid = gl_GlobalInvocationID.xy;
    if (gid.x >= pc.meta.x || gid.y >= pc.meta.z) {
        return;
    }
    ivec2 coord = ivec2(gid);
    vec2 screen_uv = (vec2(gid) + vec2(0.5)) / vec2(float(pc.meta.x), float(pc.meta.z));

    uint lut_base = pc.meta.w & 0x00FFFFFFu;
    uint alpha_blend = pc.meta.w >> 24;
    vec4 graded = lut_grade(imageLoad(u_picture, coord), lut_base);

    vec4 t0 = vec4(1.0);
    vec4 t1 = vec4(1.0);
    vec4 t2 = vec4(1.0);
    vec4 tm0 = materials.mats[pc.meta.y].tex_matrices[0];
    if (tm0.w > 0.5) {
        vec2 uv0 = pc.u0_orig_dx.xy + screen_uv.x * pc.u0_orig_dx.zw + screen_uv.y * pc.u0_dy_u1_orig.xy;
        t0 = textureLod(sampler2D(tex0, samp0), apply_mat_uv(uv0, tm0, materials.mats[pc.meta.y].tex_matrices[1]), 0.0);
    }
    vec4 tm2 = materials.mats[pc.meta.y].tex_matrices[2];
    if (tm2.w > 0.5) {
        vec2 uv1 = pc.u0_dy_u1_orig.zw + screen_uv.x * pc.u1_dx_dy.xy + screen_uv.y * pc.u1_dx_dy.zw;
        t1 = textureLod(sampler2D(tex1, samp1), apply_mat_uv(uv1, tm2, materials.mats[pc.meta.y].tex_matrices[3]), 0.0);
    }

#ifdef HDR_F16
    // The glow, which adds up to no more than white in SDR.
    t0 = clamp(t0, 0.0, 1.0);
    t1 = clamp(t1, 0.0, 1.0);
#endif

    vec4 primary = vec4(1.0);
    vec4 result = primary;
    uint fb = materials.mats[pc.meta.y].flags.w & 0xFu;
    if (fb == 1u) result *= t0;
    else if (fb == 2u) result *= t1;

    uint tev_flags = materials.mats[pc.meta.y].flags.x;
#ifdef HDR_F16
    bool keeps_headroom = true;
#else
    bool keeps_headroom = false;
#endif
    vec4 light_primary = vec4(0.0);
    vec4 light_secondary = vec4(0.0);
"#,
    eval_tev_stages!(),
    r#"
#ifdef HDR_F16
    vec3 out_rgb = max(graded.rgb + max(result.rgb, vec3(0.0)), vec3(0.0));
#else
    result = whole_bytes(result);
    vec3 out_rgb = clamp(graded.rgb + result.rgb, 0.0, 1.0);
#endif
    float sf = alpha_factor((alpha_blend >> 4) & 0xFu, result.a, graded.a);
    float df = alpha_factor(alpha_blend & 0xFu, result.a, graded.a);
    float out_a = clamp(result.a * sf + graded.a * df, 0.0, 1.0);
    imageStore(u_picture, coord, vec4(out_rgb, out_a));
}
"#
);

/// In-place compute shader for 1:1 `Picture -> Picture` [`FilterPass`](kiu_engine::filter::FilterPass)
/// color-grading passes (saturation/contrast). Reads and writes `color_image` (`rgba8` or `rgba16f`,
/// `GENERAL`) directly via `imageLoad`/`imageStore`, avoiding a full-resolution copy image and
/// attachment `LOAD`.
pub const INPLACE_FILTER_COMP_GLSL: &str = concat!(
    "#version 450\n",
    "layout(local_size_x = 8, local_size_y = 8, local_size_z = 1) in;\n",
    gpu_material!(),
    r#"
#ifdef HDR_F16
layout(set = 0, binding = 0, rgba16f) uniform image2D u_picture;
#else
layout(set = 0, binding = 0, rgba8) uniform image2D u_picture;
#endif
layout(set = 0, binding = 1) readonly buffer Materials {
    GpuMaterial mats[];
} materials;

layout(push_constant) uniform Push {
    uvec4 meta; // x = width, y = material_index, z = height, w = 0
} pc;
"#,
    tev_helpers!(),
    r#"
void main() {
    uvec2 gid = gl_GlobalInvocationID.xy;
    if (gid.x >= pc.meta.x || gid.y >= pc.meta.z) {
        return;
    }
    ivec2 coord = ivec2(gid);
    vec4 src_px = imageLoad(u_picture, coord);
#ifdef HDR_F16
    float peak = max(src_px.r, max(src_px.g, src_px.b));
    float hdr_scale = peak > 1.0 ? peak : 1.0;
    vec4 t0 = vec4(src_px.rgb / hdr_scale, src_px.a);
#else
    vec4 t0 = src_px;
#endif
    vec4 t1 = vec4(1.0);
    vec4 t2 = vec4(1.0);
    vec4 primary = vec4(1.0);
    vec4 result = primary;
    uint fb = materials.mats[pc.meta.y].flags.w;
    if (fb == 1u) result *= t0;

    uint tev_flags = materials.mats[pc.meta.y].flags.x;
#ifdef HDR_F16
    bool keeps_headroom = true;
#else
    bool keeps_headroom = false;
#endif
    vec4 light_primary = vec4(0.0);
    vec4 light_secondary = vec4(0.0);
"#,
    eval_tev_stages!(),
    r#"
#ifdef HDR_F16
    result.rgb = max(result.rgb * hdr_scale, vec3(0.0));
#else
    result = whole_bytes(result);
#endif
    imageStore(u_picture, coord, result);
}
"#
);

/// Lightweight vertex shader for 2D flat quads (FilterImages, Flare, Overlays, Composed text).
/// Skips bone skinning, material SSBO reads, tangents, frames, reflections, and projections.
pub const FLAT_VERTEX_GLSL: &str = r#"#version 450
layout(location = 0) in vec3 in_pos;
layout(location = 1) in vec2 in_uv0;
layout(location = 2) in vec2 in_uv1;
layout(location = 3) in vec2 in_uv2;
layout(location = 4) in vec4 in_color;

layout(location = 0) out vec2 v_uv0;
layout(location = 1) out vec2 v_uv1;
layout(location = 2) out vec2 v_uv2;
layout(location = 3) out vec4 v_color;

void main() {
    gl_Position = vec4(in_pos.xy, 0.0, 1.0);
    v_uv0 = in_uv0;
    v_uv1 = in_uv1;
    v_uv2 = in_uv2;
    v_color = in_color;
}
"#;

/// Lightweight fragment shader for 2D flat quads (FilterImages, Flare, Overlays, Composed text).
/// No lighting, no fog, no cube/sphere/projected UV mapping, no normal/material G-buffer writes.
pub const FLAT_FRAGMENT_GLSL: &str = concat!(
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
layout(location = 0) out vec4 out_color;
#ifdef ALPHA_TO_COVERAGE
layout(location = 3) out uint out_samples;
#endif

vec2 pick_uv(uint channel) {
    if (channel == 1u) return v_uv1;
    if (channel == 2u) return v_uv2;
    return v_uv0;
}

vec2 apply_flat_uv(vec4 row0, vec4 row1) {
    vec2 uv = pick_uv(uint(row1.w + 0.5));
    vec3 uv_h = vec3(uv, 1.0);
    return vec2(dot(row0.xyz, uv_h), dot(row1.xyz, uv_h));
}
"#,
    smooth_helpers!(),
    tev_helpers!(),
    r#"
void main() {
    vec4 t0 = vec4(1.0);
    vec4 t1 = vec4(1.0);
    vec4 t2 = vec4(1.0);
    vec4 tm0 = materials.mats[pc.meta.y].tex_matrices[0];
    if (tm0.w > 0.5) {
        vec2 uv = apply_flat_uv(tm0, materials.mats[pc.meta.y].tex_matrices[1]);
        uint way = uint(tm0.w + 0.5);
        if (way == 1u) t0 = texture(sampler2D(tex0, samp0), uv);
#ifdef SMOOTHS
        else if (way == 4u) t0 = outlined_texel(uv);
        else t0 = smooth_texel(uv, way == 3u);
#endif
        uint lut_tag = materials.mats[pc.meta.y].flags.w >> 8;
        if (lut_tag != 0u) {
            uint lut_base = lut_tag - 1u;
            if ((pc.meta.z & 1u) != 0u) {
                vec3 x = max(t0.rgb, vec3(0.0));
                vec3 graded;
                for (int ch = 0; ch < 3; ++ch) {
                    float v = x[ch];
                    if (v <= 1.0) {
                        float pos = v * 255.0;
                        uint lo = min(uint(floor(pos)), 255u);
                        uint hi = min(lo + 1u, 255u);
                        float frac = pos - float(lo);
                        float a0 = ch == 0 ? tables.entries[lut_base + lo * 2u].x : (ch == 1 ? tables.entries[lut_base + lo * 2u].y : tables.entries[lut_base + lo * 2u + 1u].x);
                        float a1 = ch == 0 ? tables.entries[lut_base + hi * 2u].x : (ch == 1 ? tables.entries[lut_base + hi * 2u].y : tables.entries[lut_base + hi * 2u + 1u].x);
                        graded[ch] = mix(a0, a1, frac);
                    } else {
                        float top = ch == 0 ? tables.entries[lut_base + 510u].x : (ch == 1 ? tables.entries[lut_base + 510u].y : tables.entries[lut_base + 511u].x);
                        float tail = ch == 0 ? tables.entries[lut_base + 480u].x : (ch == 1 ? tables.entries[lut_base + 480u].y : tables.entries[lut_base + 481u].x);
                        float slope = max((top - tail) / (15.0 / 255.0), 0.25);
                        graded[ch] = top + (v - 1.0) * slope;
                    }
                }
                t0 = vec4(graded, tables.entries[lut_base + 1u].y);
            } else {
                uvec3 idx = uvec3(clamp(floor(t0.rgb * 255.0 + 0.5), 0.0, 255.0));
                t0 = vec4(
                    tables.entries[lut_base + idx.r * 2u].x,
                    tables.entries[lut_base + idx.g * 2u].y,
                    tables.entries[lut_base + idx.b * 2u + 1u].x,
                    tables.entries[lut_base + 1u].y
                );
            }
        }
    }
    vec4 tm2 = materials.mats[pc.meta.y].tex_matrices[2];
    if (tm2.w > 0.5) {
        t1 = texture(sampler2D(tex1, samp1), apply_flat_uv(tm2, materials.mats[pc.meta.y].tex_matrices[3]));
    }
    vec4 tm4 = materials.mats[pc.meta.y].tex_matrices[4];
    if (tm4.w > 0.5) {
        t2 = texture(sampler2D(tex2, samp2), apply_flat_uv(tm4, materials.mats[pc.meta.y].tex_matrices[5]));
    }

    if ((pc.meta.z & 4u) != 0u) {
        t0 = clamp(t0, 0.0, 1.0);
        t1 = clamp(t1, 0.0, 1.0);
        t2 = clamp(t2, 0.0, 1.0);
    }

    vec4 primary = clamp(v_color, vec4(0.0), vec4(1.0));
    vec4 result = primary;
    uint fb = materials.mats[pc.meta.y].flags.w & 0xFu;
    if (fb == 1u) result *= t0;
    else if (fb == 2u) result *= t1;
    else if (fb == 3u) result *= t2;

    uint tev_flags = materials.mats[pc.meta.y].flags.x;
    bool keeps_headroom = (pc.meta.z & 1u) != 0u;
    vec4 light_primary = vec4(0.0);
    vec4 light_secondary = vec4(0.0);
"#,
    eval_tev_stages!(),
    r#"
    if ((pc.meta.z & 3u) == 0u) {
        result = whole_bytes(result);
    }
"#,
    eval_alpha_test!(),
    r#"
    if ((pc.meta.z & 2u) != 0u) {
        result.rgb = brighter(result.rgb, uintBitsToFloat(pc.meta.w));
    }
    out_color = result;
}
"#
);

/// Trimmed vertex shader for 3D unlit draws with at most one UV-mapped 2D texture.
/// Skips tangent skinning, quaternion frame construction, reflection vectors, and projectors.
pub const SCENE_UNLIT_VERTEX_GLSL: &str = concat!(
    "#version 450\n",
    gpu_material!(),
    r#"
layout(location = 0) in vec3 in_pos;
layout(location = 1) in vec2 in_uv0;
layout(location = 4) in vec4 in_color;
layout(location = 5) in uvec4 in_joints;
layout(location = 6) in vec4 in_weights;
layout(location = 7) in vec3 in_normal;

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
layout(location = 1) out vec4 v_color;
layout(location = 2) out float v_view_z;
#ifdef OUTPUT_NORMAL
layout(location = 3) out vec3 v_normal;
#endif

vec3 unit_or_zero(vec3 v) {
    float size = dot(v, v);
    return size > 0.0 ? v / sqrt(size) : vec3(0.0);
}

void main() {
    uvec4 vflags = materials.mats[pc.meta.y].vertex;
    vec4 local = vec4(in_pos, 1.0);
    vec3 view_pos = vec3(0.0);
    vec3 normal = vec3(0.0);
#ifdef OUTPUT_NORMAL
    bool need_normal = true;
#else
    bool need_normal = (vflags.x != 0u && vflags.z != 0u);
#endif
    for (int i = 0; i < 4; ++i) {
        float w = in_weights[i];
        if (w != 0.0) {
            mat4 bone = bones.mats[pc.meta.x + in_joints[i]];
            view_pos += w * (bone * local).xyz;
            if (need_normal) {
                normal += w * (bone * vec4(in_normal, 0.0)).xyz;
            }
        }
    }
    if (need_normal) {
        normal = unit_or_zero(normal);
    }
    gl_Position = pc.proj * vec4(view_pos, 1.0);
    v_uv0 = in_uv0;
    v_view_z = view_pos.z;
#ifdef OUTPUT_NORMAL
    v_normal = normal;
#endif

    vec4 base_color = materials.mats[pc.meta.y].base_color;
    vec4 color = base_color;
    if (vflags.x == 0u) {
        color *= in_color;
    } else if (vflags.y != 0u || vflags.z != 0u) {
        color.rgb = vec3(0.0);
        if (vflags.y != 0u) {
            color.a *= in_color.a;
            color.rgb = materials.mats[pc.meta.y].ground.w * in_color.rgb;
        }
        if (vflags.z != 0u) {
            vec4 up = materials.mats[pc.meta.y].up;
            vec3 ground_rgb = materials.mats[pc.meta.y].ground.rgb;
            vec3 sky_rgb = materials.mats[pc.meta.y].sky.rgb;
            float share = dot(up.xyz, normal) * up.w + up.w;
            vec3 light = ground_rgb + (sky_rgb - ground_rgb) * share;
            if (vflags.w != 0u) light *= color.a;
            color.rgb += light * base_color.rgb;
        }
        color = max(color, vec4(0.0));
    }
    v_color = color;
}
"#
);

/// Trimmed fragment shader for 3D unlit draws with at most one UV-mapped 2D texture.
/// Skips lighting, normal maps, cube/sphere/projected UVs, tex1/tex2, and unused G-buffer writes.
pub const SCENE_UNLIT_FRAGMENT_GLSL: &str = concat!(
    "#version 450\n",
    gpu_material!(),
    r#"
layout(set = 0, binding = 1) readonly buffer Materials {
    GpuMaterial mats[];
} materials;

layout(set = 0, binding = 2) uniform texture2D tex0;
layout(set = 0, binding = 5) uniform sampler samp0;
layout(set = 0, binding = 9) readonly buffer Tables {
    vec2 entries[];
} tables;

layout(push_constant) uniform Push {
    mat4 proj;
    uvec4 meta;
} pc;

layout(location = 0) in vec2 v_uv0;
layout(location = 1) in vec4 v_color;
layout(location = 2) in float v_view_z;
#ifdef OUTPUT_NORMAL
layout(location = 3) in vec3 v_normal;
#endif
layout(location = 0) out vec4 out_color;
#ifdef OUTPUT_NORMAL
layout(location = 1) out vec4 out_normal;
#endif
#ifdef OUTPUT_MATERIAL
layout(location = 2) out vec2 out_material;
#endif
#ifdef ALPHA_TO_COVERAGE
layout(location = 3) out uint out_samples;
#endif
"#,
    tev_helpers!(),
    r#"
void main() {
    vec4 t0 = vec4(1.0);
    vec4 t1 = vec4(1.0);
    vec4 t2 = vec4(1.0);
    vec4 tm0 = materials.mats[pc.meta.y].tex_matrices[0];
    if (tm0.w > 0.5) {
        vec4 tm1 = materials.mats[pc.meta.y].tex_matrices[1];
        vec3 uv_h = vec3(v_uv0, 1.0);
        vec2 uv = vec2(dot(tm0.xyz, uv_h), dot(tm1.xyz, uv_h));
        t0 = texture(sampler2D(tex0, samp0), uv);
    }

    vec4 primary = clamp(v_color, vec4(0.0), vec4(1.0));
    vec4 result = primary;
    uint fb = materials.mats[pc.meta.y].flags.w;
    if (fb == 1u) result *= t0;

    uint tev_flags = materials.mats[pc.meta.y].flags.x;
    bool keeps_headroom = (pc.meta.z & 1u) != 0u;
    vec4 light_primary = vec4(0.0);
    vec4 light_secondary = vec4(0.0);
"#,
    eval_tev_stages!(),
    r#"
    if ((pc.meta.z & 3u) == 0u) {
        result = whole_bytes(result);
    }
"#,
    eval_alpha_test!(),
    r#"
    uvec4 fog_cfg = materials.mats[pc.meta.y].fog;
    if (fog_cfg.x != 0u) {
        vec4 fog_depth = materials.mats[pc.meta.y].fog_depth;
        vec2 z = vec2(v_view_z, 1.0);
        float depth = clamp(dot(fog_depth.xy, z) / dot(fog_depth.zw, z), 0.0, 1.0);
        float place = (fog_cfg.z != 0u ? 1.0 - depth : depth) * 128.0;
        float entry = min(floor(place), 127.0);
        vec2 found = tables.entries[fog_cfg.y + uint(entry)];
        float share = clamp(found.x + found.y * (place - entry), 0.0, 1.0);
        result.rgb = mix(materials.mats[pc.meta.y].fog_color.rgb, result.rgb, share);
        if ((pc.meta.z & 3u) == 0u) {
            result = whole_bytes(result);
        }
    }
    if ((pc.meta.z & 2u) != 0u) {
        result.rgb = brighter(result.rgb, uintBitsToFloat(pc.meta.w));
    }
    out_color = result;
#ifdef OUTPUT_NORMAL
    out_normal = vec4(0.0);
    if (dot(v_normal, v_normal) > 1e-8) {
        out_normal = vec4(normalize(v_normal) * 0.5 + 0.5, 1.0);
    }
#endif
#ifdef OUTPUT_MATERIAL
    out_material = vec2(0.0);
    if ((fog_cfg.w & 4u) != 0u) {
        float refl = clamp(materials.mats[pc.meta.y].fog_color.w, 0.0, 1.0);
        float skinned = ((fog_cfg.w & 1u) != 0u) ? 1.0 : 0.0;
        out_material = vec2(refl, skinned);
    }
#endif
}
"#
);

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

    vec4 base_color = materials.mats[pc.meta.y].base_color;
    uvec4 vflags = materials.mats[pc.meta.y].vertex;
    vec4 color = base_color;
    if (vflags.x == 0u) {
        color *= in_color;
    } else if (vflags.y != 0u || vflags.z != 0u) {
        color.rgb = vec3(0.0);
        if (vflags.y != 0u) {
            color.a *= in_color.a;
            color.rgb = materials.mats[pc.meta.y].ground.w * in_color.rgb;
        }
        if (vflags.z != 0u) {
            vec4 up = materials.mats[pc.meta.y].up;
            vec3 ground_rgb = materials.mats[pc.meta.y].ground.rgb;
            vec3 sky_rgb = materials.mats[pc.meta.y].sky.rgb;
            float share = dot(up.xyz, normal) * up.w + up.w;
            vec3 light = ground_rgb + (sky_rgb - ground_rgb) * share;
            if (vflags.w != 0u) light *= color.a;
            color.rgb += light * base_color.rgb;
        }
        color = max(color, vec4(0.0));
    }
    v_color = color;

    uvec4 mapping = materials.mats[pc.meta.y].mapping;
    if (mapping.w != 0u || mapping.x == 1u || mapping.y == 1u || mapping.z == 1u) {
        vec3 viewer = unit_or_zero(-view_pos);
        vec3 mirrored = 2.0 * dot(viewer, normal) * normal - viewer;
        v_reflection = vec3(
            dot(materials.mats[pc.meta.y].to_world[0].xyz, mirrored),
            dot(materials.mats[pc.meta.y].to_world[1].xyz, mirrored),
            dot(materials.mats[pc.meta.y].to_world[2].xyz, mirrored)
        );
    } else {
        v_reflection = vec3(0.0);
    }
    if (mapping.x == 3u) {
        vec4 place = vec4(view_pos, 1.0);
        v_projected = vec3(
            dot(materials.mats[pc.meta.y].projector[0], place),
            dot(materials.mats[pc.meta.y].projector[1], place),
            dot(materials.mats[pc.meta.y].projector[2], place)
        );
    } else {
        v_projected = vec3(0.0, 0.0, 1.0);
    }
}
"#
);

/// Full generic fragment shader evaluating PICA200 lighting, fog, and up to six TEV combiner stages.
/// Reads fields directly from `materials.mats[pc.meta.y]` (no 1008-byte local copy) and specializes
/// alpha testing and G-buffer output declarations via preprocessor defines.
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
#ifdef OUTPUT_NORMAL
layout(location = 1) out vec4 out_normal;
#endif
#ifdef OUTPUT_MATERIAL
layout(location = 2) out vec2 out_material;
#endif
#ifdef ALPHA_TO_COVERAGE
layout(location = 3) out uint out_samples; // becomes the sample mask
#endif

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
vec2 second_uv(uint mapping, vec4 row0, vec4 row1) {
    if (mapping != 3u) return apply_uv(mapping, row0, row1);
    vec4 place = vec4(-v_view, 1.0);
    vec2 uv = vec2(
        dot(materials.mats[pc.meta.y].second_projector[0], place),
        dot(materials.mats[pc.meta.y].second_projector[1], place)
    );
    return uv / dot(materials.mats[pc.meta.y].second_projector[2], place);
}
"#,
    smooth_helpers!(),
    r#"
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
vec3 surface_normal(vec4 t0, vec4 t1, vec4 t2) {
    float size = dot(v_frame, v_frame);
    vec4 q = size > 0.0 ? v_frame / sqrt(size) : vec4(0.0, 0.0, 0.0, 1.0);
    vec4 ls1 = materials.mats[pc.meta.y].lookup_scales[1];
    uint unit = uint(ls1.z + 0.5);
    if (unit == 0u) return turned(q, vec3(0.0, 0.0, 1.0));
    vec3 texel = t0.rgb;
    if (unit == 2u) texel = t1.rgb;
    if (unit == 3u) texel = t2.rgb;
    vec3 bump = texel * 2.0 - vec3(1.0);
    if (ls1.w > 0.5) bump.z = sqrt(max(0.0, 1.0 - dot(bump.xy, bump.xy)));
    return turned(q, bump);
}
"#,
    tev_helpers!(),
    r#"
void main() {
    vec4 t0 = vec4(1.0);
    vec4 t1 = vec4(1.0);
    vec4 t2 = vec4(1.0);
    uvec4 mapping = materials.mats[pc.meta.y].mapping;
    vec4 tm0 = materials.mats[pc.meta.y].tex_matrices[0];
    if (tm0.w > 0.5) {
        if (mapping.w != 0u) {
            vec3 toward = v_reflection;
            if (mapping.x == 3u) toward = v_projected;
            if (mapping.x == 0u || mapping.x == 2u) toward = vec3(apply_uv(mapping.x, tm0, materials.mats[pc.meta.y].tex_matrices[1]), 0.0);
            t0 = texture(samplerCube(cube0, samp0), toward);
        } else {
            vec2 uv = apply_uv(mapping.x, tm0, materials.mats[pc.meta.y].tex_matrices[1]);
            uint way = uint(tm0.w + 0.5);
            if (way == 1u) t0 = texture(sampler2D(tex0, samp0), uv);
#ifdef SMOOTHS
            else if (way == 4u) t0 = outlined_texel(uv);
            else t0 = smooth_texel(uv, way == 3u);
#endif
        }
    }
    vec4 tm2 = materials.mats[pc.meta.y].tex_matrices[2];
    if (tm2.w > 0.5) {
        t1 = texture(sampler2D(tex1, samp1), second_uv(mapping.y, tm2, materials.mats[pc.meta.y].tex_matrices[3]));
    }
    vec4 tm4 = materials.mats[pc.meta.y].tex_matrices[4];
    if (tm4.w > 0.5) {
        t2 = texture(sampler2D(tex2, samp2), second_uv(mapping.z, tm4, materials.mats[pc.meta.y].tex_matrices[5]));
    }

    // what the game's vertex shader hands to the combiners
    vec4 primary = clamp(v_color, vec4(0.0), vec4(1.0));
    vec4 result = primary;
    uint fb = materials.mats[pc.meta.y].flags.w;
    if (fb == 1u) result *= t0;
    else if (fb == 2u) result *= t1;
    else if (fb == 3u) result *= t2;

    uint tev_flags = materials.mats[pc.meta.y].flags.x;
    bool keeps_headroom = (pc.meta.z & 1u) != 0u;
    vec4 light_primary = vec4(0.0);
    vec4 light_secondary = vec4(0.0);
    if ((tev_flags & 3u) != 0u && materials.mats[pc.meta.y].lights[0].direction.w > 0.5) {
        vec4 global_amb = materials.mats[pc.meta.y].global_ambient;
        light_primary = vec4(global_amb.rgb, 1.0);
        light_secondary.a = 1.0;
        vec3 normal = surface_normal(t0, t1, t2);
        vec3 viewer = normalize(v_view);
        vec4 ls0 = materials.mats[pc.meta.y].lookup_scales[0];
        vec4 ls1 = materials.mats[pc.meta.y].lookup_scales[1];
        uvec4 lk0 = materials.mats[pc.meta.y].lookups[0];
        uvec4 lk1 = materials.mats[pc.meta.y].lookups[1];
        uvec4 lk2 = materials.mats[pc.meta.y].lookups[2];
        uvec4 lk3 = materials.mats[pc.meta.y].lookups[3];
        uvec4 lk4 = materials.mats[pc.meta.y].lookups[4];
        uvec4 lk5 = materials.mats[pc.meta.y].lookups[5];
        for (int number = 0; number < 2; ++number) {
            vec4 l_dir = materials.mats[pc.meta.y].lights[number].direction;
            if (l_dir.w < 0.5) break;
            vec4 l_diff = materials.mats[pc.meta.y].lights[number].diffuse;
            vec4 l_amb = materials.mats[pc.meta.y].lights[number].ambient;
            vec4 l_place = materials.mats[pc.meta.y].lights[number].place;
            bool two_sided = l_diff.w > 0.5;
            vec3 toward = l_dir.xyz;
            float far = 0.0;
            if (l_place.w > 0.5 || l_amb.w > 0.5) {
                vec3 away = l_place.xyz + v_view;
                far = length(away);
                if (l_place.w > 0.5) toward = far > 0.0 ? away / far : vec3(0.0);
            }
            float strength = 1.0;
            if (l_amb.w > 0.5) {
                vec4 l_atten = materials.mats[pc.meta.y].lights[number].attenuation;
                uvec4 table = uvec4(1u, 0u, 1u, floatBitsToUint(l_atten.z));
                strength = look_up(table, 1.0, min(l_atten.x + l_atten.y * far, 1.0), false);
            }
            vec3 halfway = viewer + toward;
            float half_size = dot(halfway, halfway);
            halfway = half_size > 0.0 ? halfway / sqrt(half_size) : vec3(0.0);
            float facing = dot(toward, normal);
            facing = two_sided ? abs(facing) : max(facing, 0.0);
            light_primary.rgb += (l_diff.rgb * facing + l_amb.rgb) * strength;
            vec3 l_spot = materials.mats[pc.meta.y].lights[number].spot.xyz;
            float f0 = 1.0;
            if (lk0.x != 0u) f0 = look_up(lk0, ls0.x, table_cosine(lk0.y, normal, viewer, toward, halfway, l_spot), two_sided);
            float f1 = 1.0;
            if (lk1.x != 0u) f1 = look_up(lk1, ls0.y, table_cosine(lk1.y, normal, viewer, toward, halfway, l_spot), two_sided);
            float f2 = 1.0;
            if (lk2.x != 0u) f2 = look_up(lk2, ls0.z, table_cosine(lk2.y, normal, viewer, toward, halfway, l_spot), two_sided);
            float f3 = 1.0;
            if (lk3.x != 0u) f3 = look_up(lk3, ls0.w, table_cosine(lk3.y, normal, viewer, toward, halfway, l_spot), two_sided);
            float f4 = f3;
            if (lk4.x != 0u) f4 = look_up(lk4, ls1.x, table_cosine(lk4.y, normal, viewer, toward, halfway, l_spot), two_sided);
            float f5 = f3;
            if (lk5.x != 0u) f5 = look_up(lk5, ls1.y, table_cosine(lk5.y, normal, viewer, toward, halfway, l_spot), two_sided);
            // the last light's stays
            if ((lk2.x & 1u) != 0u) light_primary.a = f2;
            if ((lk2.x & 2u) != 0u) light_secondary.a = f2;
            float geometric = half_size > 0.0 ? min(facing / half_size, 1.0) : 0.0;
            vec4 l_spec0 = materials.mats[pc.meta.y].lights[number].specular[0];
            vec4 l_spec1 = materials.mats[pc.meta.y].lights[number].specular[1];
            vec3 first = f0 * l_spec0.rgb;
            vec3 second = f1 * vec3(f3, f4, f5) * l_spec1.rgb;
            if (l_spec0.w > 0.5) first *= geometric;
            if (l_spec1.w > 0.5) second *= geometric;
            bool reached = global_amb.w < 0.5 || facing != 0.0;
            if (reached) light_secondary.rgb += (first + second) * strength;
        }
        light_primary = clamp(light_primary, vec4(0.0), vec4(1.0));
        if (keeps_headroom && (tev_flags & 0x10000u) != 0u) {
            light_secondary = vec4(max(light_secondary.rgb, vec3(0.0)), clamp(light_secondary.a, 0.0, 1.0));
        } else {
            light_secondary = clamp(light_secondary, vec4(0.0), vec4(1.0));
        }
    }
"#,
    eval_tev_stages!(),
    r#"
    if ((pc.meta.z & 3u) == 0u) {
        result = whole_bytes(result);
    }
"#,
    eval_alpha_test!(),
    r#"
    uvec4 fog_cfg = materials.mats[pc.meta.y].fog;
    if (fog_cfg.x != 0u) {
        vec4 fog_depth = materials.mats[pc.meta.y].fog_depth;
        vec2 z = vec2(-v_view.z, 1.0);
        float depth = clamp(dot(fog_depth.xy, z) / dot(fog_depth.zw, z), 0.0, 1.0);
        float place = (fog_cfg.z != 0u ? 1.0 - depth : depth) * 128.0;
        float entry = min(floor(place), 127.0);
        vec2 found = tables.entries[fog_cfg.y + uint(entry)];
        float share = clamp(found.x + found.y * (place - entry), 0.0, 1.0);
        result.rgb = mix(materials.mats[pc.meta.y].fog_color.rgb, result.rgb, share);
        if ((pc.meta.z & 3u) == 0u) {
            result = whole_bytes(result);
        }
    }
    if ((pc.meta.z & 2u) != 0u) {
        result.rgb = brighter(result.rgb, uintBitsToFloat(pc.meta.w));
    }
    out_color = result;
#ifdef OUTPUT_NORMAL
    // Store the interpolated, skinned view normal. Zero alpha marks missing
    // normals and uncovered samples, without changing the material alpha.
    out_normal = vec4(0.0);
    if (dot(v_normal, v_normal) > 1e-8) {
        out_normal = vec4(normalize(v_normal) * 0.5 + 0.5, 1.0);
    }
#endif
#ifdef OUTPUT_MATERIAL
    // Dedicated compact material G-buffer (R8G8_UNORM): R=reflectivity, G=is_skinned.
    out_material = vec2(0.0);
    if ((fog_cfg.w & 4u) != 0u) {
        float refl = clamp(materials.mats[pc.meta.y].fog_color.w, 0.0, 1.0);
        float skinned = ((fog_cfg.w & 1u) != 0u) ? 1.0 : 0.0;
        out_material = vec2(refl, skinned);
    }
#endif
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

/// Compiles GLSL 450 source with optional `HDR_F16` preprocessor define.
pub fn compile_glsl_hdr_to_spirv(
    source: &str,
    stage: naga::ShaderStage,
    hdr: bool,
) -> Result<Vec<u32>, String> {
    let mut options = glsl::Options::from(stage);
    if hdr {
        options.defines.insert("HDR_F16".into(), "1".into());
    }
    compile_glsl(source, options)
}

/// Compiles [`SCENE_FRAGMENT_GLSL`] with all generic features enabled (normals, material,
/// alpha-to-coverage, and optional smoothing). Preserved for tests and callers expecting the
/// full fallback shader.
pub fn compile_scene_fragment(smooths: bool) -> Result<Vec<u32>, String> {
    compile_fragment_variant(FragVariant {
        path: if smooths {
            ShaderPath::FullSmooth
        } else {
            ShaderPath::Full
        },
        alpha: AlphaTestMode::AlphaToCoverage,
        outputs: OutputMask::ColorNormalMaterial,
    })
}

/// Compiles a specialized vertex shader variant into validated SPIR-V 1.0 words.
pub fn compile_vertex_variant(variant: VertVariant) -> Result<Vec<u32>, String> {
    let mut options = glsl::Options::from(naga::ShaderStage::Vertex);
    let source = match variant {
        VertVariant::Flat2D => FLAT_VERTEX_GLSL,
        VertVariant::SceneUnlitColorOnly => SCENE_UNLIT_VERTEX_GLSL,
        VertVariant::SceneUnlitWithNormal => {
            options.defines.insert("OUTPUT_NORMAL".into(), "1".into());
            SCENE_UNLIT_VERTEX_GLSL
        }
        VertVariant::Full => SCENE_VERTEX_GLSL,
    };
    compile_glsl(source, options)
}

/// Compiles a specialized fragment shader variant into validated SPIR-V 1.0 words.
pub fn compile_fragment_variant(variant: FragVariant) -> Result<Vec<u32>, String> {
    let mut options = glsl::Options::from(naga::ShaderStage::Fragment);
    match variant.alpha {
        AlphaTestMode::Opaque => {}
        AlphaTestMode::Discard => {
            options.defines.insert("ALPHA_DISCARD".into(), "1".into());
        }
        AlphaTestMode::AlphaToCoverage => {
            options
                .defines
                .insert("ALPHA_TO_COVERAGE".into(), "1".into());
        }
    }
    match variant.outputs {
        OutputMask::ColorOnly => {}
        OutputMask::ColorNormal => {
            options.defines.insert("OUTPUT_NORMAL".into(), "1".into());
        }
        OutputMask::ColorNormalMaterial => {
            options.defines.insert("OUTPUT_NORMAL".into(), "1".into());
            options.defines.insert("OUTPUT_MATERIAL".into(), "1".into());
        }
    }
    let source = match variant.path {
        ShaderPath::Flat2D => FLAT_FRAGMENT_GLSL,
        ShaderPath::Flat2DSmooth => {
            options.defines.insert("SMOOTHS".into(), "1".into());
            FLAT_FRAGMENT_GLSL
        }
        ShaderPath::SceneUnlit => SCENE_UNLIT_FRAGMENT_GLSL,
        ShaderPath::Full => SCENE_FRAGMENT_GLSL,
        ShaderPath::FullSmooth => {
            options.defines.insert("SMOOTHS".into(), "1".into());
            SCENE_FRAGMENT_GLSL
        }
    };
    compile_glsl(source, options)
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

/// Packs the 80-byte push-constant block for one draw call (SDR / default flags).
pub fn pack_draw_push_constants_le(
    proj_col_major: &[f32; 16],
    bone_offset: u32,
    material_index: u32,
) -> [u8; 80] {
    pack_draw_push_constants_hdr_le(proj_col_major, bone_offset, material_index, 0, 1.0)
}

/// What `pc.meta.z` says of a draw with HDR. None of them is set without it.
/// The world, which goes past 1.0.
pub const HDR_WORLD: u32 = 1;
/// An overlay, which `pc.meta.w` makes brighter.
pub const HDR_OVERLAY: u32 = 2;
/// Reads pictures as SDR has them, up to 1.0, and is otherwise drawn as without HDR.
pub const HDR_READS_SDR: u32 = 4;

/// Packs the 80-byte push-constant block with HDR mode flags (`pc.meta.z`) and an overlay's brightness (`pc.meta.w`).
pub fn pack_draw_push_constants_hdr_le(
    proj_col_major: &[f32; 16],
    bone_offset: u32,
    material_index: u32,
    hdr_flags: u32,
    ui_scale: f32,
) -> [u8; 80] {
    let mut out = [0u8; 80];
    for (i, &v) in proj_col_major.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out[64..68].copy_from_slice(&bone_offset.to_le_bytes());
    out[68..72].copy_from_slice(&material_index.to_le_bytes());
    out[72..76].copy_from_slice(&hdr_flags.to_le_bytes());
    out[76..80].copy_from_slice(&ui_scale.to_bits().to_le_bytes());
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
    /// optional 1D color-grading LUT entry offset in `tables` (`Some(offset)` applies LUT to `t0` in `FLAT_FRAGMENT_GLSL`)
    pub filter_lut_offset: Option<u32>,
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

    let active_stages = if tev_color || tev_alpha {
        active_tev_stages(m)
    } else {
        0
    };
    // Only what covers the picture may be brighter than white by itself. What is blended is faded by its alpha,
    // and would light all that shows through it. It still goes past white by adding to what is there.
    let hdr_unclamp = !m.blend.enabled && m.tev.as_ref().is_some_and(|tev| {
        if active_stages == 0 || !tev_color {
            return false;
        }
        let last_idx = (active_stages - 1) as usize;
        let last = &tev.stages[last_idx];
        let last_additive = matches!(
            last.color.operation,
            Operation::Add | Operation::MultiplyAdd
        ) && last.color.used().all(|(_, op)| (op & 1) == 0);
        if !last_additive {
            return false;
        }
        tev.stages[..last_idx].iter().all(|st| {
            let reads_spec = st
                .color
                .used()
                .chain(st.alpha.used())
                .any(|(src, _)| src == Source::LightSecondary);
            if !reads_spec {
                return true;
            }
            matches!(
                st.color.operation,
                Operation::Replace | Operation::Modulate | Operation::Add | Operation::MultiplyAdd
            ) && st.color.used().all(|(src, op)| src != Source::LightSecondary || (op & 1) == 0)
        })
    });
    let channels = u32::from(tev_color)
        | (u32::from(tev_alpha) << 1)
        | (active_stages << 8)
        | (u32::from(hdr_unclamp) << 16);
    write_u32(&mut out, 128, channels);
    let smoothed = if has_visible_cut(m) { draw.samples } else { 0 };
    write_u32(&mut out, 132, alpha_op | smoothed << 8);
    write_u32(&mut out, 136, alpha_ref.to_bits());
    let lut_tag = draw.filter_lut_offset.map_or(0, |off| (off + 1) << 8);
    write_u32(&mut out, 140, picture | lut_tag);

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

#[cfg(test)]
mod tests {
    use super::*;
    use kiu_engine::geometry::{AlphaMode, CullMode, MaterialKey, ResourceVersion};
    use kiu_engine::material::{Combine, Stage};

    #[test]
    fn all_specialized_shader_variants_compile_to_valid_spirv() {
        for v in [
            VertVariant::Flat2D,
            VertVariant::SceneUnlitColorOnly,
            VertVariant::SceneUnlitWithNormal,
            VertVariant::Full,
        ] {
            let spv = compile_vertex_variant(v)
                .unwrap_or_else(|e| panic!("vertex variant {v:?} failed: {e}"));
            assert!(!spv.is_empty());
        }
        let paths = [
            ShaderPath::Flat2D,
            ShaderPath::Flat2DSmooth,
            ShaderPath::SceneUnlit,
            ShaderPath::Full,
            ShaderPath::FullSmooth,
        ];
        let alphas = [
            AlphaTestMode::Opaque,
            AlphaTestMode::Discard,
            AlphaTestMode::AlphaToCoverage,
        ];
        let outputs = [
            OutputMask::ColorOnly,
            OutputMask::ColorNormal,
            OutputMask::ColorNormalMaterial,
        ];
        for path in paths {
            for alpha in alphas {
                for out in outputs {
                    if matches!(path, ShaderPath::Flat2D | ShaderPath::Flat2DSmooth)
                        && out != OutputMask::ColorOnly
                    {
                        continue;
                    }
                    let fv = FragVariant {
                        path,
                        alpha,
                        outputs: out,
                    };
                    let spv = compile_fragment_variant(fv)
                        .unwrap_or_else(|e| panic!("fragment variant {fv:?} failed: {e}"));
                    assert!(!spv.is_empty());
                }
            }
        }
    }

    #[test]
    fn alpha_test_mode_enables_early_z_for_opaque_and_always_pass() {
        let mut mat = MaterialResource::new(
            MaterialKey(1),
            ResourceVersion(1),
            [1.0; 4],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        assert_eq!(alpha_test_mode(None, 4), AlphaTestMode::Opaque);
        assert_eq!(alpha_test_mode(Some(&mat), 4), AlphaTestMode::Opaque);

        mat.alpha_test = Some((CompareOp::Always, 0.5));
        assert_eq!(alpha_test_mode(Some(&mat), 4), AlphaTestMode::Opaque);

        mat.alpha_test = Some((CompareOp::GreaterEqual, 0.0));
        assert_eq!(alpha_test_mode(Some(&mat), 4), AlphaTestMode::Opaque);

        mat.alpha_test = Some((CompareOp::GreaterEqual, 0.5));
        assert_eq!(alpha_test_mode(Some(&mat), 1), AlphaTestMode::Discard);
        assert_eq!(alpha_test_mode(Some(&mat), 4), AlphaTestMode::AlphaToCoverage);
    }

    #[test]
    fn active_tev_stages_trims_trailing_noop_stages() {
        let mut mat = MaterialResource::new(
            MaterialKey(2),
            ResourceVersion(1),
            [1.0; 4],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        assert_eq!(active_tev_stages(&mat), 0);

        let noop = Stage {
            color: Combine {
                operation: Operation::Replace,
                sources: [Source::Previous; 3],
                operands: [0; 3],
                scale: 1,
            },
            alpha: Combine {
                operation: Operation::Replace,
                sources: [Source::Previous; 3],
                operands: [0; 3],
                scale: 1,
            },
            constant: [0; 4],
            to_buffer: [false; 2],
        };
        let mut stages = [noop; 6];
        stages[0].color.sources[0] = Source::Texture0;
        mat.tev = Some(kiu_engine::geometry::TevState {
            stages,
            buffer_color: [0; 4],
        });
        assert_eq!(active_tev_stages(&mat), 1);

        stages[2].color.operation = Operation::Modulate;
        mat.tev.as_mut().unwrap().stages = stages;
        assert_eq!(active_tev_stages(&mat), 3);
    }
}
