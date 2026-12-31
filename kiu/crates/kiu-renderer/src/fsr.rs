//! AMD's FSR 3.1.4 upscaler: draws a battle small and makes the full picture out of several of them.
//!
//! Each picture is drawn with the camera moved by a part of a pixel, so that a few of them together have
//! seen more of the scene than one has pixels for. The motion vectors ([`crate::motion`]) say where to look
//! for a place in what was put together before.
//!
//! The shaders in `fsr/` are AMD's, compiled by `kiu/scripts/fsr_shaders.sh`. What runs them is here and
//! does what `ffx_fsr3upscaler.cpp` of the FidelityFX SDK does. Two steps are the port's own:
//!
//! - **What is see-through** has no motion of its own. The mask says where it changed the picture, and
//!   there the new picture counts more.
//! - **The last step** sharpens as AMD's does, and also brings the picture's alpha along, which the game's
//!   glow and HUD read and FSR would lose.
//!
//! All images of its own stay in the general layout, and a barrier for all memory is between two steps.

use ash::vk;

use crate::pass_util::{
    create_clamp_sampler, create_depth_only_view, image_barrier, COLOR_RANGE, DEPTH_STENCIL_RANGE,
};
use crate::{create_host_buffer, create_image_and_view, destroy_scene_image, shader, RenderError, SceneImage};

/// How large a battle is drawn before it is made as large as the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Upscaling {
    #[default]
    Off,
    Quality,
    Balanced,
    Performance,
}

impl Upscaling {
    pub const ALL: [Upscaling; 4] = [Self::Off, Self::Quality, Self::Balanced, Self::Performance];

    /// How many times as wide and high the picture is as what is drawn.
    pub fn ratio(self) -> f32 {
        match self {
            Self::Off => 1.0,
            Self::Quality => 1.5,
            Self::Balanced => 1.7,
            Self::Performance => 2.0,
        }
    }

    /// The name in settings files and variables.
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    pub fn named(name: &str) -> Option<Upscaling> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }

    pub(crate) fn drawn_size(self, [width, height]: [u32; 2]) -> [u32; 2] {
        [width, height].map(|side| ((side as f32 / self.ratio()).round() as u32).max(1))
    }
}

/// How much the last step sharpens, of 1. This gives back the detail of a picture drawn at full size, and no more.
const SHARPNESS: f32 = 0.8;
/// FSR trusts what it put together less for what is nearer than 15 meters. The game's unit is not known; a tenth
/// and a hundredth of a meter look nearly alike.
const METERS_PER_UNIT: f32 = 0.05;
/// A camera that turned more than this from one picture to the next (30 degrees) shows something else.
const LEAST_ALIKE: f32 = 0.866;

/// Where in its pixels a picture is drawn, from the middle, in pixels: FSR's own sequence, which is as long
/// as it takes to see every part of the full picture's pixels eight times.
pub(crate) fn jitter(number: u32, drawn: [u32; 2], shown: [u32; 2]) -> [f32; 2] {
    let halton = |mut index: u32, base: u32| {
        let (mut part, mut sum) = (1.0f32, 0.0f32);
        while index > 0 {
            part /= base as f32;
            sum += part * (index % base) as f32;
            index /= base;
        }
        sum
    };
    let index = number % phases(drawn, shown) + 1;
    [halton(index, 2) - 0.5, halton(index, 3) - 0.5]
}

fn phases(drawn: [u32; 2], shown: [u32; 2]) -> u32 {
    let ratio = shown[0] as f32 / drawn[0] as f32;
    ((8.0 * ratio * ratio) as u32).max(1)
}

/// The projection that draws all of it further right and down by that part of the picture's clip space.
/// Both are in rows.
pub(crate) fn shifted(projection: &[f32; 16], [right, down]: [f32; 2]) -> [f32; 16] {
    let mut moved = *projection;
    for column in 0..4 {
        moved[column] += right * projection[12 + column];
        moved[4 + column] += down * projection[12 + column];
    }
    moved
}

/// The way from this picture's clip space to that of the one before, both columns first, when both are drawn aside by
/// the same. What stands still then has no motion at all.
pub(crate) fn between_shifted(now_to_before: &[f32; 16], [right, down]: [f32; 2]) -> [f32; 16] {
    let mut m = *now_to_before;
    for column in 0..4 {
        m[column * 4] += right * m[column * 4 + 3];
        m[column * 4 + 1] += down * m[column * 4 + 3];
    }
    for row in 0..4 {
        m[12 + row] -= right * m[row] + down * m[4 + row];
    }
    m
}

/// Whether a camera looks elsewhere than the one before, for which there is no picture to go on from.
pub(crate) fn has_jumped(before: &[f32; 12], now: &[f32; 12]) -> bool {
    let ahead = |view: &[f32; 12]| [view[8], view[9], view[10]];
    let (a, b) = (ahead(before), ahead(now));
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    dot(a, b) < LEAST_ALIKE * (dot(a, a) * dot(b, b)).sqrt()
}

/// What the shaders make the distance out of a depth with, for a projection in rows.
fn depth_to_distance(p: &[f32; 16]) -> [f32; 4] {
    let w = if p[14].abs() > 1e-6 { p[14] } else { -1.0 };
    let side = |scale: f32| if scale.abs() > 1e-6 { (w / scale).abs() } else { 1.0 };
    [p[10] / w, -p[11] / w, side(p[0]), side(p[5])]
}

const MASK_COMP_GLSL: &str = r#"#version 450
layout(local_size_x = 8, local_size_y = 8) in;
layout(set = 0, binding = 0) uniform texture2D u_solid;
layout(set = 0, binding = 1) uniform texture2D u_all;
layout(set = 0, binding = 2, r8) uniform writeonly image2D u_mask;
layout(push_constant) uniform Push {
    uvec4 meta; // x, y = size, z = whether anything was drawn over the solid scene
} pc;
void main() {
    ivec2 at = ivec2(gl_GlobalInvocationID.xy);
    if (any(greaterThanEqual(at, ivec2(pc.meta.xy)))) {
        return;
    }
    float mask = 0.0;
    if (pc.meta.z != 0u) {
        vec3 change = abs(texelFetch(u_all, at, 0).rgb - texelFetch(u_solid, at, 0).rgb);
        mask = min(max(change.r, max(change.g, change.b)) * 4.0, 1.0);
        mask = mask < 0.04 ? 0.0 : mask;
    }
    imageStore(u_mask, at, vec4(mask, 0.0, 0.0, 0.0));
}
"#;

/// The formula is that of `FsrRcasF` in AMD's `ffx_fsr1.h`, whose license is `fsr/LICENSE.txt`.
const FINISH_COMP_GLSL: &str = r#"#version 450
layout(local_size_x = 8, local_size_y = 8) in;
layout(set = 0, binding = 0) uniform texture2D u_made;
layout(set = 0, binding = 1) uniform texture2D u_drawn;
#ifdef HDR_F16
layout(set = 0, binding = 2, rgba16f) uniform writeonly image2D u_shown;
#else
layout(set = 0, binding = 2, rgba8) uniform writeonly image2D u_shown;
#endif
layout(set = 0, binding = 14) uniform sampler u_linear;
layout(push_constant) uniform Push {
    uvec4 meta; // x, y = size
    vec4 params; // x, y = the jitter in the picture, z = sharpness
} pc;

vec3 made(ivec2 at) {
    return texelFetch(u_made, clamp(at, ivec2(0), ivec2(pc.meta.xy) - 1), 0).rgb;
}

float luma(vec3 c) {
    return c.b * 0.5 + c.r * 0.5 + c.g;
}

void main() {
    ivec2 at = ivec2(gl_GlobalInvocationID.xy);
    if (any(greaterThanEqual(at, ivec2(pc.meta.xy)))) {
        return;
    }
    vec3 b = made(at + ivec2(0, -1));
    vec3 d = made(at + ivec2(-1, 0));
    vec3 e = made(at);
    vec3 f = made(at + ivec2(1, 0));
    vec3 h = made(at + ivec2(0, 1));
    vec3 most = max(max(b, d), max(f, h));
    vec3 least = min(min(b, d), min(f, h));
    // the limits are for colors up to 1
    float peak = max(1.0, max(max(most.r, e.r), max(max(most.g, e.g), max(most.b, e.b))));
    b /= peak; d /= peak; e /= peak; f /= peak; h /= peak; most /= peak; least /= peak;

    float bl = luma(b); float dl = luma(d); float el = luma(e); float fl = luma(f); float hl = luma(h);
    float range = max(max(max(bl, dl), max(fl, hl)), el) - min(min(min(bl, dl), min(fl, hl)), el);
    float noise = clamp(abs(0.25 * (bl + dl + fl + hl) - el) / max(range, 1e-5), 0.0, 1.0);
    vec3 low = least / max(4.0 * most, vec3(1e-5));
    vec3 high = (vec3(1.0) - most) / min(4.0 * least - 4.0, vec3(-1e-5));
    vec3 lobes = max(-low, high);
    float lobe = clamp(max(lobes.r, max(lobes.g, lobes.b)), -0.1875, 0.0) * pc.params.z * (1.0 - 0.5 * noise);
    vec3 color = (lobe * (b + d + f + h) + e) / (4.0 * lobe + 1.0) * peak;

    vec2 place = (vec2(at) + 0.5) / vec2(pc.meta.xy) + pc.params.xy;
    float alpha = textureLod(sampler2D(u_drawn, u_linear), place, 0.0).a;
    imageStore(u_shown, at, vec4(max(color, vec3(0.0)), alpha));
}
"#;

/// Something a step reads or writes. Those called old and new change places with each picture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum What {
    // what is given
    Drawn,
    Solid,
    Depth,
    Motion,
    Shown,
    // FSR's
    Mask,
    DilatedMotion,
    DilatedDepth,
    DepthBefore,
    /// first how far the farthest is, then how much a place flickers
    Shared,
    Luma,
    LumaBefore,
    Count,
    FrameInfo,
    Levels,
    Level(u32),
    HalfFarthest,
    ShadingChange,
    AgesOld,
    AgesNew,
    Reactive,
    Locks,
    LumasOld,
    LumasNew,
    MadeOld,
    MadeNew,
    Lanczos,
    Nothing,
}

/// The images of its own, in the order of [`own_images`].
const OWN: [What; 23] = [
    What::Mask,
    What::DilatedMotion,
    What::DilatedDepth,
    What::DepthBefore,
    What::Shared,
    What::Luma,
    What::LumaBefore,
    What::Count,
    What::FrameInfo,
    What::Levels,
    What::HalfFarthest,
    What::ShadingChange,
    What::AgesOld,
    What::AgesNew,
    What::Reactive,
    What::Locks,
    What::LumasOld,
    What::LumasNew,
    What::MadeOld,
    What::MadeNew,
    What::Lanczos,
    What::Nothing,
    What::Solid,
];

/// The one that `what` is in a picture with an odd number.
fn other(what: What) -> What {
    match what {
        What::Luma => What::LumaBefore,
        What::LumaBefore => What::Luma,
        What::AgesOld => What::AgesNew,
        What::AgesNew => What::AgesOld,
        What::LumasOld => What::LumasNew,
        What::LumasNew => What::LumasOld,
        What::MadeOld => What::MadeNew,
        What::MadeNew => What::MadeOld,
        same => same,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Constants {
    Frame,
    Levels,
}

struct Step {
    /// AMD's shader without HDR and with it, or the port's own in GLSL
    shader: Shader,
    reads: &'static [(u32, What)],
    writes: &'static [(u32, What)],
    constants: &'static [(u32, Constants)],
    group: Group,
}

#[derive(Clone, Copy)]
enum Shader {
    Amd(&'static [u8], &'static [u8]),
    Own(&'static str),
}

/// What of the picture one work group makes.
#[derive(Clone, Copy)]
enum Group {
    /// 8 x 8 pixels of what is drawn
    Drawn,
    /// the same of a picture half as large
    Half,
    /// 64 x 64
    Tile,
    /// 8 x 8 of what is shown
    Shown,
}

const PUSH_BYTES: u32 = 32;
const POINT_SAMPLER: u32 = 13;
const LINEAR_SAMPLER: u32 = 14;

macro_rules! amd {
    ($plain:literal) => {
        amd!($plain, $plain)
    };
    ($plain:literal, $hdr:literal) => {
        Shader::Amd(include_bytes!(concat!("fsr/", $plain)), include_bytes!(concat!("fsr/", $hdr)))
    };
}

static STEPS: [Step; 9] = [
    Step {
        shader: Shader::Own(MASK_COMP_GLSL),
        reads: &[(0, What::Solid), (1, What::Drawn)],
        writes: &[(2, What::Mask)],
        constants: &[],
        group: Group::Drawn,
    },
    Step {
        shader: amd!("prepare_inputs.spv"),
        reads: &[(0, What::Motion), (1, What::Depth), (2, What::Drawn)],
        writes: &[(3, What::DilatedMotion), (4, What::DilatedDepth), (5, What::DepthBefore), (6, What::Shared), (7, What::Luma)],
        constants: &[(8, Constants::Frame)],
        group: Group::Drawn,
    },
    Step {
        shader: amd!("luma_pyramid.spv"),
        reads: &[(0, What::Luma), (1, What::Shared)],
        writes: &[(2, What::Count), (3, What::FrameInfo), (9, What::Level(5)), (10, What::HalfFarthest)],
        constants: &[(11, Constants::Frame), (12, Constants::Levels)],
        group: Group::Tile,
    },
    Step {
        shader: amd!("shading_change_pyramid.spv"),
        reads: &[(0, What::Luma), (1, What::LumaBefore), (2, What::DilatedMotion), (3, What::Nothing)],
        writes: &[
            (4, What::Count),
            (5, What::Level(0)),
            (6, What::Level(1)),
            (7, What::Level(2)),
            (8, What::Level(3)),
            (9, What::Level(4)),
            (10, What::Level(5)),
        ],
        constants: &[(11, Constants::Frame), (12, Constants::Levels)],
        group: Group::Tile,
    },
    Step {
        shader: amd!("shading_change.spv"),
        reads: &[(0, What::Levels)],
        writes: &[(1, What::ShadingChange)],
        constants: &[(2, Constants::Frame)],
        group: Group::Half,
    },
    Step {
        shader: amd!("prepare_reactivity.spv"),
        reads: &[
            (0, What::DepthBefore),
            (1, What::DilatedMotion),
            (2, What::DilatedDepth),
            (3, What::Mask),
            (4, What::Nothing),
            (5, What::AgesOld),
            (6, What::ShadingChange),
            (7, What::Luma),
            (8, What::Nothing),
        ],
        writes: &[(9, What::Reactive), (10, What::Locks), (11, What::AgesNew)],
        constants: &[(12, Constants::Frame)],
        group: Group::Drawn,
    },
    Step {
        shader: amd!("luma_instability.spv"),
        reads: &[
            (0, What::Nothing),
            (1, What::Reactive),
            (2, What::DilatedMotion),
            (3, What::FrameInfo),
            (4, What::LumasOld),
            (5, What::HalfFarthest),
            (6, What::Luma),
        ],
        writes: &[(7, What::LumasNew), (8, What::Shared)],
        constants: &[(9, Constants::Frame)],
        group: Group::Drawn,
    },
    Step {
        shader: amd!("accumulate.spv", "accumulate_hdr.spv"),
        reads: &[
            (0, What::Nothing),
            (1, What::Reactive),
            (2, What::DilatedMotion),
            (3, What::MadeOld),
            (4, What::Lanczos),
            (5, What::HalfFarthest),
            (6, What::Luma),
            (7, What::Shared),
            (8, What::Drawn),
        ],
        writes: &[(9, What::MadeNew), (11, What::Locks)],
        constants: &[(12, Constants::Frame)],
        group: Group::Shown,
    },
    Step {
        shader: Shader::Own(FINISH_COMP_GLSL),
        reads: &[(0, What::MadeNew), (1, What::Drawn)],
        writes: &[(2, What::Shown)],
        constants: &[],
        group: Group::Shown,
    },
];

struct Pipeline {
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    set: vk::DescriptorSet,
}

struct Own {
    image: SceneImage,
    /// each level by itself, if it has several
    levels: Vec<vk::ImageView>,
}

struct Targets {
    drawn: [u32; 2],
    shown: [u32; 2],
    own: Vec<Own>,
    /// the full picture, and a copy of it for what is drawn over it
    output: SceneImage,
    scratch: SceneImage,
    depth: Option<(vk::Image, vk::ImageView)>,
    /// nothing was put together yet
    is_new: bool,
}

/// What a picture is made of besides the images.
pub(crate) struct Given {
    pub color_image: vk::Image,
    pub depth_image: vk::Image,
    pub depth_is_read_only: bool,
    /// the projection without jitter, in rows
    pub projection: [f32; 16],
    /// in pixels of what is drawn
    pub jitter: [f32; 2],
    /// the picture before is of something else
    pub is_cut: bool,
    /// see-through things were drawn after [`Upscaler::record_keep_solid`]
    pub has_solid: bool,
}

pub(crate) struct Upscaler {
    format: vk::Format,
    pool: vk::DescriptorPool,
    samplers: [vk::Sampler; 2],
    pipelines: Vec<Pipeline>,
    /// what the shaders read of [`Constants`], one after the other
    constants: (vk::Buffer, vk::DeviceMemory),
    lanczos: (vk::Buffer, vk::DeviceMemory),
    targets: Option<Targets>,
    is_odd: bool,
    number: u32,
    /// pictures since the last cut
    since_cut: u32,
    jitter_before: [f32; 2],
}

const FRAME_BYTES: usize = 160;
/// where the second constants are, as far as any device wants them apart
const LEVELS_AT: usize = 256;
const LANCZOS_WIDTH: u32 = 128;

const LUMA_FORMAT: vk::Format = vk::Format::R16_SFLOAT;

/// Format, size and levels of each of [`OWN`].
fn own_images(drawn: [u32; 2], shown: [u32; 2], color: vk::Format) -> [(vk::Format, [u32; 2], u32); OWN.len()] {
    let half = drawn.map(|side| (side / 2).max(1));
    let levels = 32 - half[0].max(half[1]).leading_zeros();
    OWN.map(|what| match what {
        What::Mask | What::AgesOld | What::AgesNew => (vk::Format::R8_UNORM, drawn, 1),
        What::DilatedMotion => (vk::Format::R16G16_SFLOAT, drawn, 1),
        What::DilatedDepth => (vk::Format::R32_SFLOAT, drawn, 1),
        What::DepthBefore => (vk::Format::R32_UINT, drawn, 1),
        What::Shared | What::Luma | What::LumaBefore => (LUMA_FORMAT, drawn, 1),
        What::Count => (vk::Format::R32_UINT, [1, 1], 1),
        What::FrameInfo => (vk::Format::R32G32B32A32_SFLOAT, [1, 1], 1),
        What::Levels => (vk::Format::R16G16_SFLOAT, half, levels),
        What::HalfFarthest => (LUMA_FORMAT, half, 1),
        What::ShadingChange => (vk::Format::R8_UNORM, half, 1),
        What::Reactive => (vk::Format::R8G8B8A8_UNORM, drawn, 1),
        What::Locks => (vk::Format::R8_UNORM, shown, 1),
        What::LumasOld | What::LumasNew => (vk::Format::R16G16B16A16_SFLOAT, drawn, 1),
        What::MadeOld | What::MadeNew => (vk::Format::R16G16B16A16_SFLOAT, shown, 1),
        What::Lanczos => (LUMA_FORMAT, [LANCZOS_WIDTH, 1], 1),
        What::Nothing => (vk::Format::R8G8B8A8_UNORM, [1, 1], 1),
        What::Solid => (color, drawn, 1),
        other => unreachable!("{other:?} is given"),
    })
}

fn place(what: What) -> Option<usize> {
    OWN.iter().position(|&own| own == what)
}

const ALL_LEVELS: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    level_count: vk::REMAINING_MIP_LEVELS,
    ..COLOR_RANGE
};

/// Half floats of the Lanczos kernel from its middle to 2 away.
fn lanczos_bytes() -> Vec<u8> {
    let sinc = |x: f32| if x.abs() < 1e-6 { 1.0 } else { (std::f32::consts::PI * x).sin() / (std::f32::consts::PI * x) };
    (0..LANCZOS_WIDTH)
        .map(|i| 2.0 * i as f32 / (LANCZOS_WIDTH - 1) as f32)
        .flat_map(|x| half_float(sinc(x) * sinc(x * 0.5)).to_le_bytes())
        .collect()
}

/// For numbers between -1 and 1. The smallest become 0.
fn half_float(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = (bits >> 16 & 0x8000) as u16;
    let exponent = (bits >> 23 & 0xFF) as i32 - 112;
    if exponent <= 0 {
        return sign;
    }
    // rounding may carry into the exponent, which is right
    let rounded = ((exponent as u32) << 10 | (bits >> 13 & 0x3FF)) + (bits >> 12 & 1);
    sign | rounded as u16
}

impl Upscaler {
    pub unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        format: vk::Format,
        hdr: bool,
    ) -> Result<Self, RenderError> {
        let count = |of: fn(&Step) -> usize| STEPS.iter().map(of).sum::<usize>() as u32;
        let size = |ty, descriptor_count| vk::DescriptorPoolSize { ty, descriptor_count };
        let sizes = [
            size(vk::DescriptorType::SAMPLED_IMAGE, count(|step| step.reads.len())),
            size(vk::DescriptorType::STORAGE_IMAGE, count(|step| step.writes.len())),
            size(vk::DescriptorType::UNIFORM_BUFFER, count(|step| step.constants.len())),
            size(vk::DescriptorType::SAMPLER, 2 * STEPS.len() as u32),
        ];
        let host = |usage, bytes: &[u8]| create_host_buffer(instance, physical_device, device, usage, bytes);
        let null = (vk::Buffer::null(), vk::DeviceMemory::null());
        // an error leaves what was made to `destroy`
        let mut made = Self {
            format,
            pool: vk::DescriptorPool::null(),
            samplers: [vk::Sampler::null(); 2],
            pipelines: Vec::new(),
            constants: null,
            lanczos: null,
            targets: None,
            is_odd: false,
            number: 0,
            since_cut: 0,
            jitter_before: [0.0; 2],
        };
        let mut make = || -> Result<(), RenderError> {
            made.samplers[0] = create_clamp_sampler(device, vk::Filter::NEAREST)?;
            made.samplers[1] = create_clamp_sampler(device, vk::Filter::LINEAR)?;
            made.constants = host(vk::BufferUsageFlags::UNIFORM_BUFFER, &[0; LEVELS_AT + 32])?;
            made.lanczos = host(vk::BufferUsageFlags::TRANSFER_SRC, &lanczos_bytes())?;
            made.pool = device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default().max_sets(STEPS.len() as u32).pool_sizes(&sizes),
                None,
            )?;
            for step in &STEPS {
                made.pipelines.push(create_pipeline(device, made.pool, step, hdr)?);
            }
            Ok(())
        };
        if let Err(error) = make() {
            made.destroy(device);
            return Err(error);
        }
        Ok(made)
    }

    pub fn fits(&self, drawn: [u32; 2], shown: [u32; 2]) -> bool {
        self.targets.as_ref().is_some_and(|t| t.drawn == drawn && t.shown == shown)
    }

    /// Makes the images for a picture `shown` that is drawn `drawn` large. Nothing may be under way.
    pub unsafe fn ensure_targets(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        drawn: [u32; 2],
        shown: [u32; 2],
    ) -> Result<(), RenderError> {
        if self.fits(drawn, shown) {
            return Ok(());
        }
        self.drop_targets(device);
        let image = |format, [width, height]: [u32; 2], levels, usage| {
            let aspect = vk::ImageAspectFlags::COLOR;
            create_image_and_view(instance, physical_device, device, width, height, 1, levels, format, usage, aspect)
        };
        let written = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_DST;
        let copied = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
        let output = image(
            self.format,
            shown,
            1,
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::TRANSFER_SRC,
        )?;
        let scratch = match image(self.format, shown, 1, copied) {
            Ok(scratch) => scratch,
            Err(error) => {
                destroy_scene_image(device, output);
                return Err(error);
            }
        };
        let mut targets = Targets { drawn, shown, own: Vec::new(), output, scratch, depth: None, is_new: true };
        let mut make = || -> Result<(), RenderError> {
            for (what, (format, size, levels)) in OWN.into_iter().zip(own_images(drawn, shown, self.format)) {
                let usage = if matches!(what, What::Lanczos | What::Solid) { copied } else { written };
                targets.own.push(Own { image: image(format, size, levels, usage)?, levels: Vec::new() });
                if what != What::Levels {
                    continue;
                }
                for level in 0..levels {
                    let range = vk::ImageSubresourceRange { base_mip_level: level, ..COLOR_RANGE };
                    let own = targets.own.last_mut().expect("it was just added");
                    let info = vk::ImageViewCreateInfo::default()
                        .image(own.image.0)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(format)
                        .subresource_range(range);
                    own.levels.push(device.create_image_view(&info, None)?);
                }
            }
            Ok(())
        };
        let done = make();
        self.targets = Some(targets);
        if done.is_err() {
            self.drop_targets(device);
        }
        done
    }

    /// Where in its pixels the next picture is to be drawn.
    pub fn jitter(&self) -> [f32; 2] {
        self.targets.as_ref().map_or([0.0; 2], |targets| jitter(self.number, targets.drawn, targets.shown))
    }

    /// The full picture.
    pub fn output(&self) -> Option<(vk::Image, vk::ImageView)> {
        self.targets.as_ref().map(|targets| (targets.output.0, targets.output.2))
    }

    /// An image like it, to copy it to.
    pub fn scratch(&self) -> Option<(vk::Image, vk::ImageView)> {
        self.targets.as_ref().map(|targets| (targets.scratch.0, targets.scratch.2))
    }

    /// Keeps the scene as it is before see-through things are drawn over it.
    pub unsafe fn record_keep_solid(&self, device: &ash::Device, commands: vk::CommandBuffer, color_image: vk::Image) {
        let Some(targets) = &self.targets else { return };
        let solid = targets.own[place(What::Solid).expect("it is listed")].image.0;
        let to = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
        let write = vk::AccessFlags::TRANSFER_WRITE;
        let before = image_barrier(solid, vk::ImageLayout::UNDEFINED, to, vk::AccessFlags::empty(), write, COLOR_RANGE);
        let color = image_barrier(
            color_image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            vk::AccessFlags::TRANSFER_READ,
            COLOR_RANGE,
        );
        let stages = |from, to, barriers: &[vk::ImageMemoryBarrier<'_>]| {
            device.cmd_pipeline_barrier(commands, from, to, vk::DependencyFlags::empty(), &[], &[], barriers);
        };
        let (transfer, compute) = (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::COMPUTE_SHADER);
        stages(compute | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT, transfer, &[before, color]);
        let layer = vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, layer_count: 1, ..Default::default() };
        let [width, height] = targets.drawn;
        let region = vk::ImageCopy::default()
            .src_subresource(layer)
            .dst_subresource(layer)
            .extent(vk::Extent3D { width, height, depth: 1 });
        device.cmd_copy_image(commands, color_image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, solid, to, &[region]);
        let after = image_barrier(solid, to, vk::ImageLayout::GENERAL, write, vk::AccessFlags::SHADER_READ, COLOR_RANGE);
        // what is drawn next writes the image that was read
        stages(transfer, compute | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT, &[after]);
    }

    /// Makes the full picture, which is ready to be copied after this. What is drawn stays readable by
    /// shaders, and so does its depth.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn record(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        color_view: vk::ImageView,
        motion_view: vk::ImageView,
        depth_format: vk::Format,
        given: &Given,
    ) -> Result<(), RenderError> {
        let Some(mut targets) = self.targets.take() else { return Ok(()) };
        let views = [color_view, motion_view];
        let done = self.record_with(device, commands, &mut targets, views, depth_format, given);
        self.targets = Some(targets);
        done
    }

    unsafe fn record_with(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        targets: &mut Targets,
        [color_view, motion_view]: [vk::ImageView; 2],
        depth_format: vk::Format,
        given: &Given,
    ) -> Result<(), RenderError> {
        let before = self.is_odd;
        let is_new = std::mem::replace(&mut targets.is_new, false);
        let is_first = is_new || given.is_cut;
        self.is_odd = !before;
        self.number = self.number.wrapping_add(1);
        self.since_cut = if is_first { 0 } else { self.since_cut.saturating_add(1) };
        if targets.depth.is_none_or(|(image, _)| image != given.depth_image) {
            if let Some((_, view)) = targets.depth.take() {
                device.destroy_image_view(view, None);
            }
            targets.depth = Some((given.depth_image, create_depth_only_view(device, given.depth_image, depth_format)?));
        }
        let depth_view = targets.depth.map_or(vk::ImageView::null(), |(_, view)| view);
        let targets = &*targets;
        self.write_constants(device, targets, given, is_first)?;
        self.jitter_before = given.jitter;
        self.write_sets(device, targets, [color_view, depth_view, motion_view]);
        let now = |what: What| targets.own[place(if before { other(what) } else { what }).expect("it is listed")].image.0;

        // Everything given is readable, and what is made is written anew.
        let (read, write) = (vk::AccessFlags::SHADER_READ, vk::AccessFlags::SHADER_WRITE);
        let general = vk::ImageLayout::GENERAL;
        let mut barriers = vec![
            image_barrier(
                given.color_image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                read,
                COLOR_RANGE,
            ),
            image_barrier(targets.output.0, vk::ImageLayout::UNDEFINED, general, vk::AccessFlags::empty(), write, COLOR_RANGE),
        ];
        if !given.depth_is_read_only {
            barriers.push(image_barrier(
                given.depth_image,
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
                vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                read,
                DEPTH_STENCIL_RANGE,
            ));
        }
        let clears = vk::AccessFlags::TRANSFER_WRITE;
        let solid = place(What::Solid).expect("it is listed");
        for (at, own) in targets.own.iter().enumerate() {
            if is_new && !(at == solid && given.has_solid) {
                barriers.push(image_barrier(own.image.0, vk::ImageLayout::UNDEFINED, general, vk::AccessFlags::empty(), clears, ALL_LEVELS));
            }
        }
        let earlier = [vk::MemoryBarrier::default().src_access_mask(write | vk::AccessFlags::COLOR_ATTACHMENT_WRITE).dst_access_mask(clears | read | write)];
        let compute = vk::PipelineStageFlags::COMPUTE_SHADER;
        let transfer = vk::PipelineStageFlags::TRANSFER;
        device.cmd_pipeline_barrier(
            commands,
            compute
                | transfer
                | vk::PipelineStageFlags::FRAGMENT_SHADER
                | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            // the effects after this read the depth too
            compute | transfer | vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &earlier,
            &[],
            &barriers,
        );
        let fill = |image, color: vk::ClearColorValue| device.cmd_clear_color_image(commands, image, general, &color, &[ALL_LEVELS]);
        let zero = vk::ClearColorValue { float32: [0.0; 4] };
        if is_new {
            for (at, own) in targets.own.iter().enumerate() {
                if at != solid && OWN[at] != What::Lanczos {
                    fill(own.image.0, zero);
                }
            }
            let layer = vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, layer_count: 1, ..Default::default() };
            let region = vk::BufferImageCopy::default()
                .image_subresource(layer)
                .image_extent(vk::Extent3D { width: LANCZOS_WIDTH, height: 1, depth: 1 });
            device.cmd_copy_buffer_to_image(commands, self.lanczos.0, now(What::Lanczos), general, &[region]);
        }
        if is_first && !is_new {
            fill(now(What::AgesOld), zero);
        }
        if is_first {
            // the exposure before is not known
            device.cmd_pipeline_barrier(
                commands,
                transfer,
                transfer,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default().src_access_mask(clears).dst_access_mask(clears)],
                &[],
                &[],
            );
            fill(now(What::FrameInfo), vk::ClearColorValue { float32: [-1.0, 1.0, 0.0, 0.0] });
        }
        if !is_new {
            fill(now(What::Count), zero);
            fill(now(What::Levels), zero);
            // its bits are a number's, and the nearest is kept
            fill(now(What::DepthBefore), vk::ClearColorValue { uint32: [1.0f32.to_bits(); 4] });
        } else {
            device.cmd_pipeline_barrier(
                commands,
                transfer,
                transfer,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default().src_access_mask(clears).dst_access_mask(clears)],
                &[],
                &[],
            );
            fill(now(What::DepthBefore), vk::ClearColorValue { uint32: [1.0f32.to_bits(); 4] });
        }

        let mut from = (transfer, clears);
        for (step, pipeline) in STEPS.iter().zip(&self.pipelines) {
            let barrier = vk::MemoryBarrier::default().src_access_mask(from.1).dst_access_mask(read | write);
            device.cmd_pipeline_barrier(commands, from.0, compute, vk::DependencyFlags::empty(), &[barrier], &[], &[]);
            from = (compute, write);
            let bind = vk::PipelineBindPoint::COMPUTE;
            device.cmd_bind_pipeline(commands, bind, pipeline.pipeline);
            device.cmd_bind_descriptor_sets(commands, bind, pipeline.layout, 0, &[pipeline.set], &[]);
            let groups = |size: [u32; 2], side| size.map(|length: u32| length.div_ceil(side));
            let [x, y] = match step.group {
                Group::Drawn => groups(targets.drawn, 8),
                Group::Half => groups(targets.drawn.map(|side| side / 2), 8),
                Group::Tile => groups(targets.drawn, 64),
                Group::Shown => groups(targets.shown, 8),
            };
            if matches!(step.shader, Shader::Own(_)) {
                let size = if matches!(step.group, Group::Shown) { targets.shown } else { targets.drawn };
                let shift = [0, 1].map(|axis| given.jitter[axis] / targets.drawn[axis] as f32);
                // AMD's scale is in halvings: 2 at none and 0 at all of it
                let sharpness = (2.0 * SHARPNESS - 2.0).exp2();
                let words = [size[0], size[1], u32::from(given.has_solid), 0]
                    .into_iter()
                    .chain([shift[0], shift[1], sharpness, 0.0].map(f32::to_bits));
                let bytes: Vec<u8> = words.flat_map(u32::to_le_bytes).collect();
                device.cmd_push_constants(commands, pipeline.layout, vk::ShaderStageFlags::COMPUTE, 0, &bytes);
            }
            device.cmd_dispatch(commands, x.max(1), y.max(1), 1);
        }
        let after = image_barrier(
            targets.output.0,
            general,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            write,
            vk::AccessFlags::TRANSFER_READ
                | read
                | vk::AccessFlags::COLOR_ATTACHMENT_READ
                | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            COLOR_RANGE,
        );
        device.cmd_pipeline_barrier(
            commands,
            compute,
            transfer | compute | vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[after],
        );
        Ok(())
    }

    unsafe fn write_constants(&self, device: &ash::Device, targets: &Targets, given: &Given, is_first: bool) -> Result<(), RenderError> {
        let ([width, height], shown) = (targets.drawn, targets.shown);
        let (drawn, float) = (targets.drawn, f32::to_bits);
        let mut words = Vec::with_capacity(FRAME_BYTES / 4);
        // now, before and at most
        words.extend([drawn, drawn, shown, shown, drawn, shown].as_flattened());
        let distance = depth_to_distance(&given.projection);
        words.extend(distance.map(float));
        words.extend(given.jitter.map(float));
        words.extend((if is_first { given.jitter } else { self.jitter_before }).map(float));
        // the vectors are parts of the picture already
        words.extend([1.0, 1.0].map(float));
        words.extend([0, 1].map(|axis| float(drawn[axis] as f32 / shown[axis] as f32)));
        words.extend([0.0, 0.0, distance[2], phases(drawn, shown) as f32].map(float));
        // seconds, how much the exposure changed, meters, pictures since the cut
        let since = if is_first { 0.0 } else { self.since_cut as f32 };
        words.extend([1.0 / 60.0, 1.0, METERS_PER_UNIT, since].map(float));
        // AMD's defaults: speed, reactivity, shading, age each picture adds, age of what comes into view
        words.extend([1.0, 1.0, 1.0, 1.0 / 3.0, -1.0 / 3.0, 0.0, 0.0, 0.0].map(float));
        debug_assert_eq!(words.len() * 4, FRAME_BYTES);
        words.resize(LEVELS_AT / 4, 0);
        let tiles = drawn.map(|side| side.div_ceil(64));
        let levels = 31 - width.max(height).leading_zeros();
        words.extend([levels.min(12), tiles[0] * tiles[1], 0, 0, width, height, 0, 0]);
        let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        let to = device.map_memory(self.constants.1, 0, bytes.len() as u64, vk::MemoryMapFlags::empty())?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to.cast(), bytes.len());
        device.unmap_memory(self.constants.1);
        Ok(())
    }

    unsafe fn write_sets(&self, device: &ash::Device, targets: &Targets, [color, depth, motion]: [vk::ImageView; 3]) {
        // `record` has turned it already
        let is_odd = !self.is_odd;
        let readable = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        let general = vk::ImageLayout::GENERAL;
        let find = |what: What| {
            let (image_view, image_layout) = match if is_odd { other(what) } else { what } {
                What::Drawn => (color, readable),
                What::Depth => (depth, vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL),
                What::Motion => (motion, readable),
                What::Shown => (targets.output.2, general),
                What::Level(level) => {
                    let levels = &targets.own[place(What::Levels).expect("it is listed")].levels;
                    // a small picture has fewer, and the shader writes nothing there
                    (levels[(level as usize).min(levels.len() - 1)], general)
                }
                own => (targets.own[place(own).expect("it is listed")].image.2, general),
            };
            [vk::DescriptorImageInfo { sampler: vk::Sampler::null(), image_view, image_layout }]
        };
        for (step, pipeline) in STEPS.iter().zip(&self.pipelines) {
            let write = |binding, kind| {
                vk::WriteDescriptorSet::default().dst_set(pipeline.set).dst_binding(binding).descriptor_type(kind)
            };
            let images: Vec<_> = (step.reads.iter().map(|&(at, what)| (at, vk::DescriptorType::SAMPLED_IMAGE, find(what))))
                .chain(step.writes.iter().map(|&(at, what)| (at, vk::DescriptorType::STORAGE_IMAGE, find(what))))
                .collect();
            let buffers: Vec<_> = (step.constants.iter())
                .map(|&(at, which)| {
                    let (offset, range) = match which {
                        Constants::Frame => (0, FRAME_BYTES),
                        Constants::Levels => (LEVELS_AT, 32),
                    };
                    (at, [vk::DescriptorBufferInfo { buffer: self.constants.0, offset: offset as u64, range: range as u64 }])
                })
                .collect();
            let samplers = self.samplers.map(|sampler| [vk::DescriptorImageInfo { sampler, ..Default::default() }]);
            let writes: Vec<_> = (images.iter().map(|(at, kind, info)| write(*at, *kind).image_info(info)))
                .chain(buffers.iter().map(|(at, info)| write(*at, vk::DescriptorType::UNIFORM_BUFFER).buffer_info(info)))
                .chain([
                    write(POINT_SAMPLER, vk::DescriptorType::SAMPLER).image_info(&samplers[0]),
                    write(LINEAR_SAMPLER, vk::DescriptorType::SAMPLER).image_info(&samplers[1]),
                ])
                .collect();
            device.update_descriptor_sets(&writes, &[]);
        }
    }

    pub unsafe fn memory_bytes(&self, device: &ash::Device) -> u64 {
        let Some(targets) = &self.targets else { return 0 };
        let images = targets.own.iter().map(|own| own.image.0).chain([targets.output.0, targets.scratch.0]);
        images.map(|image| device.get_image_memory_requirements(image).size).sum()
    }

    pub unsafe fn drop_targets(&mut self, device: &ash::Device) {
        let Some(targets) = self.targets.take() else { return };
        for own in targets.own {
            own.levels.into_iter().for_each(|view| device.destroy_image_view(view, None));
            destroy_scene_image(device, own.image);
        }
        if let Some((_, view)) = targets.depth {
            device.destroy_image_view(view, None);
        }
        destroy_scene_image(device, targets.output);
        destroy_scene_image(device, targets.scratch);
    }

    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        self.drop_targets(device);
        for pipeline in self.pipelines.drain(..) {
            pipeline.destroy(device);
        }
        device.destroy_descriptor_pool(self.pool, None);
        self.samplers.iter().for_each(|&sampler| device.destroy_sampler(sampler, None));
        for (buffer, memory) in [self.constants, self.lanczos] {
            device.destroy_buffer(buffer, None);
            device.free_memory(memory, None);
        }
    }
}

impl Pipeline {
    unsafe fn destroy(self, device: &ash::Device) {
        device.destroy_pipeline(self.pipeline, None);
        device.destroy_pipeline_layout(self.layout, None);
        device.destroy_descriptor_set_layout(self.set_layout, None);
    }
}

unsafe fn create_pipeline(device: &ash::Device, pool: vk::DescriptorPool, step: &Step, hdr: bool) -> Result<Pipeline, RenderError> {
    let words = match step.shader {
        Shader::Amd(plain, with_hdr) => {
            let bytes = if hdr { with_hdr } else { plain };
            bytes.as_chunks::<4>().0.iter().map(|&word| u32::from_le_bytes(word)).collect()
        }
        Shader::Own(source) => shader::compile_glsl_hdr_to_spirv(source, naga::ShaderStage::Compute, hdr).map_err(RenderError::ShaderCompile)?,
    };
    let of = |at: u32, kind| {
        vk::DescriptorSetLayoutBinding::default()
            .binding(at)
            .descriptor_type(kind)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
    };
    let bindings: Vec<_> = (step.reads.iter().map(|&(at, _)| of(at, vk::DescriptorType::SAMPLED_IMAGE)))
        .chain(step.writes.iter().map(|&(at, _)| of(at, vk::DescriptorType::STORAGE_IMAGE)))
        .chain(step.constants.iter().map(|&(at, _)| of(at, vk::DescriptorType::UNIFORM_BUFFER)))
        .chain([POINT_SAMPLER, LINEAR_SAMPLER].map(|at| of(at, vk::DescriptorType::SAMPLER)))
        .collect();
    let mut made = Pipeline {
        set_layout: device.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?,
        layout: vk::PipelineLayout::null(),
        pipeline: vk::Pipeline::null(),
        set: vk::DescriptorSet::null(),
    };
    let mut module = vk::ShaderModule::null();
    let mut make = || -> Result<(), RenderError> {
        let set_layouts = [made.set_layout];
        let push = [vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::COMPUTE, offset: 0, size: PUSH_BYTES }];
        let layout = vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts).push_constant_ranges(&push);
        made.layout = device.create_pipeline_layout(&layout, None)?;
        let set = vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&set_layouts);
        made.set = device.allocate_descriptor_sets(&set)?[0];
        module = device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)?;
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module)
            .name(c"main");
        let info = vk::ComputePipelineCreateInfo::default().stage(stage).layout(made.layout);
        let pipelines = device.create_compute_pipelines(vk::PipelineCache::null(), &[info], None);
        made.pipeline = pipelines.map_err(|(_, error)| RenderError::Vulkan(error))?[0];
        Ok(())
    };
    let done = make();
    device.destroy_shader_module(module, None);
    match done {
        Ok(()) => Ok(made),
        Err(error) => {
            made.destroy(device);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::tests::{Scene, STILL};
    use crate::{HdrSettings, ProjectionMode, Sampled, UnlitRenderer};
    use kiu_engine::identity::Eye;

    const SIDE: u32 = 96;

    fn renderer(mode: Upscaling) -> Option<UnlitRenderer> {
        let mut renderer = UnlitRenderer::new(SIDE, SIDE).ok()?;
        (renderer.set_upscaling(mode).unwrap() == mode).then_some(renderer)
    }

    /// How bright each pixel of the row through the middle is, where the wall is 0 and the square 1.
    fn row(picture: &[u8]) -> Vec<f32> {
        (0..SIDE).map(|x| brightness(picture, x, SIDE / 2)).collect()
    }

    fn column(picture: &[u8]) -> Vec<f32> {
        (0..SIDE).map(|y| brightness(picture, SIDE / 2, y)).collect()
    }

    fn brightness(picture: &[u8], x: u32, y: u32) -> f32 {
        (f32::from(picture[((y * SIDE + x) * 4) as usize]) - 51.0) / 204.0
    }

    /// How far the row is from one with a square between these places, in pixels.
    fn error(row: &[f32], [left, right]: [f32; 2]) -> f32 {
        let covered = |x: f32| (right.min(x + 1.0) - left.max(x)).clamp(0.0, 1.0);
        row.iter().enumerate().map(|(x, got)| (got - covered(x as f32)).abs()).sum()
    }

    /// Where the square of a scene is, whose half is 3 and distance 10.
    fn sides(scene: Scene) -> [f32; 2] {
        [-3.0, 3.0].map(|side| (0.5 + (side + scene.now + scene.view) / 20.0) * SIDE as f32)
    }

    #[test]
    fn a_still_square_gets_the_edges_of_the_full_picture() {
        for (mode, most) in [
            (Upscaling::Quality, 0.25),
            (Upscaling::Balanced, 0.25),
            (Upscaling::Performance, 0.25),
        ] {
            // the edges of one place may fit a wrong jitter by chance
            let (mut first, mut after) = (0.0, 0.0);
            for part in 0..4u16 {
                let Some(mut renderer) = renderer(mode) else { return };
                let still = Scene { now: f32::from(part) * 0.053 + 0.01, ..STILL };
                let off = |picture: &[u8]| {
                    let across = error(&row(picture), sides(still));
                    (across + error(&column(picture), sides(STILL))) / 8.0
                };
                first += off(&still.draw(&mut renderer));
                let mut last = Vec::new();
                for tick in 2..200 {
                    last = Scene { tick, before: Some((tick - 1, still.now)), ..still }.draw(&mut renderer);
                }
                after += off(&last);
                assert!(last.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255), "{mode:?} changed the alpha");
            }
            assert!(after < most && after < first, "{mode:?}: {after} pixels off, {first} at first");
        }
    }

    #[test]
    fn a_moving_square_leaves_nothing_behind() {
        for by_camera in [false, true] {
            let Some(mut renderer) = renderer(Upscaling::Quality) else { return };
            let mut last = (Vec::new(), STILL);
            for tick in 1..40u64 {
                let x = |tick: u64| tick as f32 * 0.17 - 3.4;
                let scene = match by_camera {
                    true => Scene { tick, view: x(tick), before: Some((tick - 1, 0.0)), ..STILL },
                    false => Scene { tick, now: x(tick), before: Some((tick - 1, x(tick - 1))), ..STILL },
                };
                last = (scene.draw(&mut renderer), scene);
            }
            let off = error(&row(&last.0), sides(last.1));
            assert!(off < 1.5, "{off} pixels off, by the camera: {by_camera}");
        }
    }

    #[test]
    fn a_cut_shows_nothing_of_the_picture_before() {
        let Some(mut renderer) = renderer(Upscaling::Quality) else { return };
        let there = Scene { now: -4.0, ..STILL };
        (1..20).for_each(|tick| drop(Scene { tick, before: Some((tick - 1, -4.0)), ..there }.draw(&mut renderer)));
        // a menu between them ends what was put together
        Scene { menu: true, ..STILL }.draw(&mut renderer);
        let now = Scene { tick: 30, now: 4.0, ..STILL };
        let off = error(&row(&now.draw(&mut renderer)), sides(now));
        assert!(off < 2.0, "{off} pixels off");
    }

    #[test]
    fn menus_and_the_bottom_screen_are_not_upscaled() {
        let (Some(mut with), Some(mut without)) = (renderer(Upscaling::Performance), renderer(Upscaling::Off)) else { return };
        // smoothed as set, though what is upscaled is not
        for renderer in [&mut with, &mut without] {
            renderer.set_anti_aliasing(4).unwrap();
        }
        let menu = Scene { menu: true, now: 0.13, ..STILL };
        for scene in [STILL, menu, Scene { tick: 2, ..STILL }, menu] {
            let both = [&mut with, &mut without].map(|renderer| {
                let (mut store, below) = menu.make();
                let mode = ProjectionMode::VulkanStandard;
                renderer.draw_for_shaders(&mut store, &below, Eye::Left, [0.0; 4], mode, Sampled::Beside, [40, 30]).unwrap();
                scene.draw(renderer)
            });
            assert_eq!(both[0] == both[1], scene.menu);
        }
        // and nothing is left of it when it is off again
        with.set_upscaling(Upscaling::Off).unwrap();
        assert!(STILL.draw(&mut with) == STILL.draw(&mut without));
    }

    #[test]
    fn what_is_upscaled_is_not_smoothed_too() {
        let (Some(mut with), Some(mut without)) = (renderer(Upscaling::Quality), renderer(Upscaling::Quality)) else { return };
        let menu = Scene { menu: true, now: 0.13, ..STILL };
        let before = menu.draw(&mut with);
        let samples = with.set_anti_aliasing(4).unwrap();
        assert!(samples == 1 || menu.draw(&mut with) != before, "a menu is not smoothed");
        for tick in 1..5 {
            let scene = Scene { tick, before: Some((tick - 1, 0.0)), ..STILL };
            // it can be set between two battles' pictures as well
            assert_eq!(with.set_anti_aliasing(if tick == 3 { 2 } else { 4 }).unwrap() > 1, samples > 1);
            assert!(scene.draw(&mut with) == scene.draw(&mut without), "picture {tick}");
        }
    }

    #[test]
    fn the_picture_can_change_its_size_and_format() {
        let Some(mut renderer) = renderer(Upscaling::Quality) else { return };
        for (side, hdr, mode, samples) in [
            (96, false, Upscaling::Quality, 2),
            (50, false, Upscaling::Quality, 1),
            (7, false, Upscaling::Performance, 1),
            (1, false, Upscaling::Performance, 1),
            (96, true, Upscaling::Performance, 1),
            (96, true, Upscaling::Quality, 4),
            (96, false, Upscaling::Balanced, 1),
        ] {
            renderer.set_hdr(HdrSettings { enabled: hdr, ..HdrSettings::default() }).unwrap();
            renderer.set_upscaling(mode).unwrap();
            renderer.set_anti_aliasing(samples).unwrap();
            renderer.resize(side, side).unwrap();
            assert_eq!(renderer.dimensions(), (side, side));
            for tick in 1..4 {
                let picture = Scene { tick, ..STILL }.draw(&mut renderer);
                assert_eq!(picture.len(), (side * side * 4) as usize);
                let middle = ((side / 2 * side + side / 2) * 4) as usize;
                // one pixel may be drawn aside of the square
                assert!(side == 1 || picture[middle] > 200, "{side} pixels, HDR {hdr}, {mode:?}: {}", picture[middle]);
            }
        }
    }

    #[test]
    fn what_stands_still_has_no_motion_when_drawn_aside() {
        let identity: [f32; 16] = std::array::from_fn(|i| f32::from(i % 5 == 0));
        assert_eq!(between_shifted(&identity, [0.013, -0.0071]), identity);
    }

    #[test]
    fn a_camera_that_turns_far_at_once_has_jumped() {
        let turned = |degrees: f32| {
            let (sin, cos) = degrees.to_radians().sin_cos();
            [cos, 0.0, -sin, 5.0, 0.0, 1.0, 0.0, 0.0, sin, 0.0, cos, 0.0]
        };
        assert!(!has_jumped(&turned(10.0), &turned(35.0)));
        assert!(has_jumped(&turned(10.0), &turned(45.0)));
        assert!(has_jumped(&turned(0.0), &turned(180.0)));
    }

    #[test]
    fn a_name_is_that_of_its_mode() {
        for mode in Upscaling::ALL {
            assert_eq!(Upscaling::named(mode.name()), Some(mode));
        }
        assert_eq!(Upscaling::named(""), None);
    }
}
