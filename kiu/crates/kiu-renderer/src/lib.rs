//! Standalone Vulkan (`ash`) renderer for R4 prototyping, which reads its pictures back or
//! shows them in a window.
//!
//! Consumes immutable [`kiu_engine::scene::SceneSnapshot`] values and a
//! [`kiu_engine::scene::ResourceStore`] without depending on Zakuro, guest
//! memory. Supports skeletal bone palettes, 3 texture
//! units with per-axis wrap samplers, cached blend/depth/cull pipelines,
//! PICA200 6-stage TEV combiners, alpha testing, `f64` view-model math, and
//! PICA-pivoted or standard Vulkan projections.

mod ahead;
mod ao;
mod compiled;
mod filter;
mod fsr;
pub mod gpu_timer;
pub mod listed;
pub mod material_surface;
mod mips;
mod motion;
mod pass_util;
mod post;
pub mod present;
mod rt;
pub mod shader;
mod shadow;
mod surface;
mod translucent;
mod ui;
mod window;

use ahead::{Ahead, Attachments, Made, Need};
use translucent::TranslucentPass;
use ui::ComposedKey;

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use ash::vk;
use kiu_engine::effect::EffectBatch;
use kiu_engine::filter::{FilterPass, Image};
use kiu_engine::geometry::{
    BlendFactor, BlendOp, BlendState, BorderColor, CompareOp, CoordinateSpace, CullMode,
    MaterialResource, ResourceVersion, TextureFilter, TextureKey, WrapMode,
};
use kiu_engine::identity::{Eye, MeshKey, MotionHistory, SceneGeneration};
use kiu_engine::lighting::{MOST_SOURCES, TABLES};
use kiu_engine::material::{Mapping, Stencil, StencilOperation};
use kiu_engine::overlay::{share_in, OverlayBatch};
use kiu_engine::scene::{
    GpuFenceToken, InspectionCamera, MissingResources, RenderPassKind, ResourceStore,
    RetiredResource, SceneInstanceDraw, SceneSnapshot,
};
use kiu_engine::surface::{Receiver, Role, StableId, Surface};
use kiu_engine::ui::Composition;
use thiserror::Error;

pub use fsr::Upscaling;
pub use gpu_timer::{
    DurationStats, GpuPass, GpuStatsAccumulator, GpuSummary, GpuTimings, PassStats,
};
pub use material_surface::SurfaceClassification;
pub use window::{Place, PresentedFrame, WindowOptions, WindowPicture, WindowTarget};

const COLOR_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;
const HDR_COLOR_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
const NORMAL_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;
/// with a stencil, best first. Vulkan promises one of them.
const DEPTH_FORMATS: [vk::Format; 2] = [
    vk::Format::D32_SFLOAT_S8_UINT,
    vk::Format::D24_UNORM_S8_UINT,
];
const MAX_DESCRIPTOR_SETS: u32 = 1024;

/// HDR rendering configuration for [`UnlitRenderer`].
///
/// When `enabled` is `true`, the top-screen world pipeline renders into `R16G16B16A16_SFLOAT`
/// without 8-bit truncation, preserves additive/bloom/flare/specular headroom above `1.0`,
/// and rolls the 3D world off to the display's peak. The picture stays sRGB-encoded, where `1.0` is
/// `paper_white_nits` and more is brighter, so that 2D HUD overlays blend over it as they do in SDR.
/// Menus never go past paper white.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HdrSettings {
    pub enabled: bool,
    /// Target peak luminance in nits for the HDR shoulder roll-off.
    pub peak_nits: f32,
    /// Reference SDR white level in nits (`1.0` in the picture).
    pub paper_white_nits: f32,
    /// Post-world 2D HUD overlay brightness in nits.
    pub ui_nits: f32,
    /// Gentle hue-preserving highlight boost (`0.0..=1.0`) for bright 3D world pixels.
    pub highlight_boost: f32,
}

impl Default for HdrSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            peak_nits: 1000.0,
            paper_white_nits: 203.0,
            ui_nits: 203.0,
            highlight_boost: 0.35,
        }
    }
}

impl HdrSettings {
    pub fn sanitized(self) -> Self {
        let clamp_f = |v: f32, lo: f32, hi: f32, def: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { def }
        };
        let def = Self::default();
        Self {
            enabled: self.enabled,
            peak_nits: clamp_f(self.peak_nits, 250.0, 4000.0, def.peak_nits),
            paper_white_nits: clamp_f(self.paper_white_nits, 80.0, 600.0, def.paper_white_nits),
            ui_nits: clamp_f(self.ui_nits, 80.0, 600.0, def.ui_nits),
            highlight_boost: clamp_f(self.highlight_boost, 0.0, 1.0, def.highlight_boost),
        }
    }
}

/// Projection convention carried by a [`SceneSnapshot`]'s camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionMode {
    /// Standard Vulkan projection (as produced by [`InspectionCamera`]).
    VulkanStandard,
    /// Raw PICA200 pivoted LCD projection (`z/w in [-1, 0]`, rotated 90°).
    PicaPivoted,
}

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("render target dimensions must be non-zero")]
    InvalidDimensions,
    #[error("failed to load Vulkan loader: {0}")]
    VulkanLoad(String),
    #[error("Vulkan device unavailable during {stage}: {code}")]
    DeviceUnavailable {
        stage: &'static str,
        code: vk::Result,
    },
    #[error("Vulkan error: {0}")]
    Vulkan(#[from] vk::Result),
    #[error("shader compilation failed: {0}")]
    ShaderCompile(String),
    #[error("no suitable Vulkan graphics device found")]
    NoSuitableDevice,
    #[error("no suitable Vulkan memory type found")]
    UnsupportedMemoryType,
    #[error("snapshot references non-resident resources: {0:?}")]
    MissingResources(MissingResources),
    #[error("snapshot does not contain eye {0:?}")]
    MissingEye(Eye),
    #[error("the window cannot be drawn to: {0}")]
    Window(String),
    #[error("the renderer was made without a window")]
    NoWindow,
    #[error("draw references invalid bone palette range")]
    InvalidBonePaletteRange,
}

impl RenderError {
    /// Returns `true` when initialization failed because no usable Vulkan
    /// loader, driver, or graphics device is exposed in this environment.
    ///
    /// Returns `false` for shader compilation errors, invalid arguments,
    /// missing scene resources, and Vulkan errors raised after a graphics
    /// device has been discovered.
    pub fn is_device_unavailable(&self) -> bool {
        matches!(
            self,
            Self::VulkanLoad(_) | Self::NoSuitableDevice | Self::DeviceUnavailable { .. }
        )
    }
}

fn is_unavailable_vk_result(code: vk::Result) -> bool {
    matches!(
        code,
        vk::Result::ERROR_INCOMPATIBLE_DRIVER | vk::Result::ERROR_INITIALIZATION_FAILED
    )
}

/// How long the CPU was held up by Vulkan. See [`UnlitRenderer::take_waits`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Waits {
    /// for submitted frames to be done
    pub fence: std::time::Duration,
    /// uploading new meshes and textures, which waits for each texture
    pub upload: std::time::Duration,
    /// for an image of the window
    pub acquire: std::time::Duration,
    /// submitting a frame for the window and handing it over
    pub present: std::time::Duration,
}

/// Per-frame CPU stage breakdown and cache/draw counters for one [`UnlitRenderer`] draw call.
/// Clearly separates CPU execution from CPU waits.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RendererCpuTimings {
    // --- CPU execution stages (ms) ---
    /// Mesh & texture lookup, mip generation, staging buffer packing, and descriptor invalidation.
    pub resource_upload_ms: f64,
    /// Scene traversal, bone/skinning composition, material/table/quad packing & SSBO uploads.
    pub scene_prep_ms: f64,
    /// Descriptor set lookup, allocation, and updates.
    pub descriptors_ms: f64,
    /// Graphics pipeline cache lookup and creation.
    pub pipelines_ms: f64,
    /// RT acceleration structure instance gathering and target preparation.
    pub rt_prep_ms: f64,
    /// Vulkan command buffer recording (all passes).
    pub cmd_record_ms: f64,
    /// `vkQueueSubmit` call overhead (non-windowed submit).
    pub submit_ms: f64,

    // --- CPU waiting stages (ms) ---
    /// `vkWaitForFences` waiting for prior frame completion.
    pub fence_wait_ms: f64,
    /// `vkAcquireNextImageKHR` waiting for a swapchain image.
    pub acquire_wait_ms: f64,
    /// `vkQueueSubmit` + `vkQueuePresentKHR` waiting on swapchain presentation.
    pub present_wait_ms: f64,

    // --- Per-frame draw, upload, and cache counters ---
    pub draws_total: u32,
    pub draws_opaque: u32,
    pub draws_translucent: u32,
    pub draws_flat: u32,
    pub draws_filter: u32,
    pub draws_overlay: u32,
    pub meshes_uploaded: u32,
    pub textures_uploaded: u32,
    pub descriptor_hits: u32,
    pub descriptor_misses: u32,
    pub pipeline_hits: u32,
    pub pipeline_misses: u32,
    pub rt_instances: u32,
}

impl RendererCpuTimings {
    /// Total renderer CPU execution time (excluding waits), in milliseconds.
    pub fn cpu_exec_ms(&self) -> f64 {
        self.resource_upload_ms
            + self.scene_prep_ms
            + self.descriptors_ms
            + self.pipelines_ms
            + self.rt_prep_ms
            + self.cmd_record_ms
            + self.submit_ms
    }

    /// Total renderer CPU waiting time (fence + acquire + present), in milliseconds.
    pub fn cpu_wait_ms(&self) -> f64 {
        self.fence_wait_ms + self.acquire_wait_ms + self.present_wait_ms
    }

    /// Compact one-line summary for the F7 Debug window.
    pub fn summary_line(&self) -> String {
        let mut line = format!(
            "R-CPU {:.2} ms (prep {:.2}, rec {:.2}, up {:.2}) | wait {:.2} ms | draws {} opq/{} trn/{} flat/{} hud",
            self.cpu_exec_ms(),
            self.scene_prep_ms,
            self.cmd_record_ms,
            self.resource_upload_ms,
            self.cpu_wait_ms(),
            self.draws_opaque,
            self.draws_translucent,
            self.draws_flat,
            self.draws_overlay,
        );
        if self.pipeline_misses > 0 || self.descriptor_misses > 0 {
            line.push_str(&format!(
                " | miss p:{} d:{}",
                self.pipeline_misses, self.descriptor_misses
            ));
        }
        line
    }
}

/// CPU readback of one rendered offscreen frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba8: Vec<u8>,
    pub draws_submitted: usize,
    /// draws left out for want of a texture that cannot be sampled yet
    pub draws_skipped: usize,
    pub filter_passes: usize,
    pub uploaded_meshes: usize,
    pub uploaded_textures: usize,
    pub fence: GpuFenceToken,
}

impl RenderedFrame {
    /// Returns the `[R, G, B, A]` byte value at `(x, y)`.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y * self.width + x) * 4) as usize;
        [
            self.rgba8[idx],
            self.rgba8[idx + 1],
            self.rgba8[idx + 2],
            self.rgba8[idx + 3],
        ]
    }

    /// Writes the rendered frame as an RGB binary PPM (`P6`) image.
    pub fn write_ppm(&self, path: &Path) -> std::io::Result<()> {
        let mut file = std::fs::File::create(path)?;
        write!(file, "P6\n{} {}\n255\n", self.width, self.height)?;
        let mut rgb = Vec::with_capacity((self.width * self.height * 3) as usize);
        for px in self.rgba8.as_chunks::<4>().0 {
            rgb.extend_from_slice(&px[..3]);
        }
        file.write_all(&rgb)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum TargetPass {
    /// Main scene render pass (clears color + depth, may be MSAA).
    Scene,
    /// Secondary (bottom) screen render pass (always 1x, color+depth only).
    Beside,
    /// Post-opaque translucent pass (1x, loads resolved color + depth after AO/shadows).
    Translucent,
    /// See-through floors into the resolved depth and normals, before AO/shadows (1x).
    Surface,
    /// Post-scene filter or overlay pass (1x, no depth buffer).
    Filter,
}

/// Exact Vulkan device-memory footprint of the renderer, broken down by category.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuMemoryStats {
    /// Top-screen 1x color target.
    pub color_bytes: u64,
    /// Top-screen 1x depth/stencil target.
    pub depth_bytes: u64,
    /// Top-screen 1x smooth-normal and material G-buffers.
    pub gbuffer_bytes: u64,
    /// Top-screen MSAA attachments (color, depth, normal, material).
    pub msaa_bytes: u64,
    /// Shared full-resolution scratch color copy (reused across RT reflections, MSAA translucent seed, and post-processing).
    pub scratch_bytes: u64,
    /// Screen-space effects & filter targets (FilterImages, shadow map, AO, RT half-res shadow, SurfacePass kept depth).
    pub effects_bytes: u64,
    /// Hardware ray-tracing acceleration structures and build buffers.
    pub rt_accel_bytes: u64,
    /// Secondary (bottom) screen targets, filter images, and per-frame buffers.
    pub beside_bytes: u64,
    /// Uploaded meshes, textures, and fallback textures.
    pub assets_bytes: u64,
    /// Host-visible per-frame uniform/vertex/staging/readback buffers.
    pub frame_buffers_bytes: u64,
    /// Sum of all categories above.
    pub total_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct PipelineKey {
    cull: CullMode,
    depth_test: Option<CompareOp>,
    depth_write: bool,
    stencil: Option<Stencil>,
    /// red, green, blue and alpha
    color_write: [bool; 4],
    blend: BlendState,
    pass: TargetPass,
    /// bounded shader specialization path (falls back to `ShaderPath::Full`)
    path: shader::ShaderPath,
    /// alpha-test / Early-Z mode (`Opaque` omits `discard` and `SampleMask`)
    alpha: shader::AlphaTestMode,
}

fn can_use_flat2d(mat: &MaterialResource) -> bool {
    mat.base_color == [1.0, 1.0, 1.0, 1.0]
        && mat.vertex_color.is_none()
        && !mat.texture_units[0].is_some_and(|u| u.cube)
        && mat
            .texture_units
            .iter()
            .flatten()
            .all(|u| u.mapping == Mapping::Uv)
}

fn can_use_scene_unlit(
    mat: Option<&MaterialResource>,
    has_tex: [bool; 3],
    has_light: bool,
    smooths: bool,
) -> bool {
    if has_light || smooths || has_tex[1] || has_tex[2] {
        return false;
    }
    let Some(m) = mat else {
        return true;
    };
    m.texture_units[0]
        .is_none_or(|u| !u.cube && u.mapping == Mapping::Uv && u.uv_channel == 0)
}

/// The lighting and fog tables that a frame's draws read, one after another.
#[derive(Default)]
struct FrameTables<'a> {
    tables: Vec<(u32, &'a [[f32; 2]])>,
    entries: u32,
}

impl<'a> FrameTables<'a> {
    /// Where a table starts, in entries. They are few, and equal ones are mostly the same one.
    fn place(&mut self, table: &'a [[f32; 2]]) -> u32 {
        let known = self
            .tables
            .iter()
            .find(|(_, t)| std::ptr::eq(*t, table) || *t == table);
        if let Some((at, _)) = known {
            return *at;
        }
        let at = self.entries;
        self.tables.push((at, table));
        self.entries += table.len() as u32;
        at
    }

    fn bytes(&self) -> Vec<u8> {
        let values = self.tables.iter().flat_map(|(_, t)| t.as_flattened());
        values.flat_map(|v| v.to_le_bytes()).collect()
    }
}

type SamplerKey = ([WrapMode; 2], TextureFilter, bool);
type DescriptorKey = [(Option<Reads>, SamplerKey); 3];

/// Insets axis-aligned 2D overlay quad UVs when rendered above native resolution so bilinear
/// magnification never samples past the quad's UV rectangle into neighboring atlas texels.
/// Returns `quad.uvs` unchanged at 1x native resolution, for repeating quads (`span > 1`),
/// or for non-axis-aligned UVs.
fn inset_overlay_uvs(
    quad: &kiu_engine::overlay::ScreenQuad,
    screen: [f32; 2],
    target: [u32; 2],
    tex_size: [u32; 2],
) -> [[f32; 2]; 4] {
    let mut uvs = quad.uvs;
    if target[0] as f32 <= screen[0] && target[1] as f32 <= screen[1] {
        return uvs;
    }
    if tex_size[0] == 0 || tex_size[1] == 0 || screen[0] <= 0.0 || screen[1] <= 0.0 {
        return uvs;
    }
    let sx = target[0] as f32 / screen[0];
    let sy = target[1] as f32 / screen[1];
    let c = quad.corners;
    let len_01 = ((c[1][0] - c[0][0]) * sx).hypot((c[1][1] - c[0][1]) * sy);
    let len_02 = ((c[2][0] - c[0][0]) * sx).hypot((c[2][1] - c[0][1]) * sy);

    let upright = uvs[0][0] == uvs[2][0]
        && uvs[1][0] == uvs[3][0]
        && uvs[0][1] == uvs[1][1]
        && uvs[2][1] == uvs[3][1];
    let rotated = !upright
        && uvs[0][0] == uvs[1][0]
        && uvs[2][0] == uvs[3][0]
        && uvs[0][1] == uvs[2][1]
        && uvs[1][1] == uvs[3][1];
    if !upright && !rotated {
        return uvs;
    }
    let (px_u, px_v) = if upright {
        (len_01, len_02)
    } else {
        (len_02, len_01)
    };
    let adjust = |axis: usize, px: f32, tex_dim: f32, uvs: &mut [[f32; 2]; 4]| {
        if px <= 1.0 {
            return;
        }
        let lo = uvs.iter().map(|p| p[axis]).fold(f32::INFINITY, f32::min);
        let hi = uvs.iter().map(|p| p[axis]).fold(f32::NEG_INFINITY, f32::max);
        let span = hi - lo;
        if span <= 0.0 || span > 1.0 {
            return;
        }
        let raw = (0.5 / tex_dim - (0.5 / px) * span) / (1.0 - 1.0 / px);
        let inset = raw.clamp(0.0, 0.5 * span);
        if inset <= 0.0 {
            return;
        }
        for p in uvs.iter_mut() {
            if p[axis] == lo {
                p[axis] = lo + inset;
            } else if p[axis] == hi {
                p[axis] = hi - inset;
            }
        }
    };
    adjust(0, px_u, tex_size[0] as f32, &mut uvs);
    adjust(1, px_v, tex_size[1] as f32, &mut uvs);
    uvs
}

/// A flat quad's corners, as [`QUAD`] numbers them, in a picture of `target`'s size.
fn flat_corners(
    quad: &kiu_engine::overlay::ScreenQuad,
    batch: &OverlayBatch,
    reading: &ui::Reading,
    target: [u32; 2],
) -> [ScreenCorner; 4] {
    let places = quad.places(batch.screen);
    let uvs = reading.uvs(quad, batch.screen, target);
    std::array::from_fn(|i| (places[i], [uvs[i]; 3], quad.colors[i]))
}

/// Adds a batch's corners to the frame's own vertices.
fn pack_flat(
    bytes: &mut Vec<u8>,
    batch: &OverlayBatch,
    reading: &ui::Reading,
    target: [u32; 2],
) -> Shape {
    let first = bytes.len() as u32 / shader::SKINNED_VERTEX_STRIDE;
    for quad in &batch.quads {
        let corners = flat_corners(quad, batch, reading, target);
        for ([x, y], uvs, color) in QUAD.map(|i| corners[i]) {
            shader::pack_vertex_le(bytes, [x, y, 0.0], uvs, color);
        }
    }
    Shape::Vertices {
        first,
        count: (batch.quads.len() * QUAD.len()) as u32,
    }
}

/// How a texture that an alpha test cuts is read with several samples a pixel. Leaves have texels that
/// do not blend, which are blocks with nothing between to smooth, so theirs do. Only scenery has smaller
/// sizes. What is made of blocks on purpose, as the shields of Chapter 14, has none and keeps them.
fn filter_for_cut(mut filter: TextureFilter) -> TextureFilter {
    if filter.levels[1] > filter.levels[0] {
        (filter.linear_magnify, filter.linear_minify) = (true, true);
    }
    filter
}

/// The Chapter 2 tapestry uses the red channel of a second texture for opacity.
/// Its coarser mip levels make the cloth opaque. Keep the console pixel footprint
/// for this mask even when the color texture uses sharper filtering.
fn opacity_mask(alpha: &kiu_engine::material::Combine, filter: TextureFilter) -> bool {
    use kiu_engine::material::{Operation, Source};
    alpha.operation == Operation::Replace
        && alpha.sources[0] == Source::Texture1
        && alpha.operands[0] == 2
        && filter.bias > 0
        && filter.levels[1] > filter.levels[0]
}

fn mask_filter(mut filter: TextureFilter, height: u32) -> TextureFilter {
    let correction = (256.0 * (height as f32 / 240.0).log2()).round() as i16;
    filter.bias = filter.bias.saturating_add(correction);
    filter
}

/// How many draws come up to and with the last solid one, after which the effects run.
fn last_surface(scene: &[Planned]) -> usize {
    let is_solid = |plan: &Planned| {
        !plan.pipeline.blend.enabled
            && plan.pipeline.depth_write
            && plan.pipeline.color_write == [true; 4]
    };
    scene.iter().rposition(is_solid).map_or(0, |last| last + 1)
}

/// The sun of a scene, in the world. The game draws only what is in view, so a sun chosen anew for
/// each picture would turn with the camera.
#[derive(Default)]
struct SceneSun {
    chosen: Option<ChosenSun>,
}

#[derive(Clone, Copy)]
struct ChosenSun {
    scene: SceneGeneration,
    direction: [f32; 3],
    lights_stage: bool,
}

impl SceneSun {
    /// The first sun that lights the stage stays until the scene changes. Until there is one, the
    /// first that lights anything does.
    fn of(&mut self, scene: SceneGeneration, lights: &[(Role, [f32; 3], f32)]) -> [f32; 3] {
        let kept = self.chosen.filter(|chosen| chosen.scene == scene);
        if let Some(kept) = kept.filter(|kept| kept.lights_stage) {
            return kept.direction;
        }
        let stage = lights.iter().filter(|(role, ..)| *role == Role::Stage);
        let of_stage = select_world_sun(stage.map(|&(_, direction, lum)| (direction, lum)));
        let chosen = |direction, lights_stage| ChosenSun {
            scene,
            direction,
            lights_stage,
        };
        self.chosen = of_stage
            .map(|direction| chosen(direction, true))
            .or(kept)
            .or_else(|| {
                let all = lights.iter().map(|&(_, direction, lum)| (direction, lum));
                select_world_sun(all).map(|direction| chosen(direction, false))
            });
        self.chosen.map_or(FALLBACK_SUN, |chosen| chosen.direction)
    }
}

const FALLBACK_SUN: [f32; 3] = [0.36, 0.78, 0.51];

/// The sun by whatever is lit in this picture.
fn sun_of_all(lights: &[(Role, [f32; 3], f32)]) -> [f32; 3] {
    let all = lights.iter().map(|&(_, direction, lum)| (direction, lum));
    select_world_sun(all).unwrap_or(FALLBACK_SUN)
}

/// Picks the dominant world-space sun direction from opaque draws' directional lights.
/// Clusters nearby directions (`dot > 0.90`) and takes the one with the most brightness in all, so
/// neither a handful of bright rim lights nor many dim ones can hijack the stage sun. Ignores
/// near-horizontal lights (`y <= 0.25`) and zero-diffuse lights, and clamps elevation to
/// `0.35..=0.85` while preserving horizontal azimuth.
fn select_world_sun(lights: impl IntoIterator<Item = ([f32; 3], f32)>) -> Option<[f32; 3]> {
    struct Cluster {
        sum: [f32; 3],
        rep: [f32; 3],
        lum: f32,
    }
    let mut clusters: Vec<Cluster> = Vec::new();
    for (d, lum) in lights {
        if lum <= 0.01 {
            continue;
        }
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if len < 1e-4 {
            continue;
        }
        let dir = [d[0] / len, d[1] / len, d[2] / len];
        if dir[1] <= 0.25 {
            continue;
        }
        if let Some(c) = clusters
            .iter_mut()
            .find(|c| c.rep[0] * dir[0] + c.rep[1] * dir[1] + c.rep[2] * dir[2] > 0.90)
        {
            c.sum[0] += dir[0];
            c.sum[1] += dir[1];
            c.sum[2] += dir[2];
            c.lum += lum;
        } else {
            clusters.push(Cluster {
                sum: dir,
                rep: dir,
                lum,
            });
        }
    }
    let best = clusters
        .into_iter()
        .max_by(|a, b| a.lum.total_cmp(&b.lum))?;
    let len = (best.sum[0] * best.sum[0] + best.sum[1] * best.sum[1] + best.sum[2] * best.sum[2])
        .sqrt();
    if len < 1e-4 {
        return None;
    }
    let dir = [best.sum[0] / len, best.sum[1] / len, best.sum[2] / len];
    let y = dir[1].clamp(0.35, 0.85);
    let horiz = (dir[0] * dir[0] + dir[2] * dir[2]).sqrt();
    let target_horiz = (1.0 - y * y).sqrt();
    if horiz > 1e-4 {
        let s = target_horiz / horiz;
        Some([dir[0] * s, y, dir[2] * s])
    } else {
        None
    }
}

/// What a texture unit reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Reads {
    Texture(TextureKey),
    Image(Image),
    /// Lazily allocated copy of `Image::Picture` (fallback for non-1:1 `Picture -> Picture` passes).
    PictureCopy,
    Composed(ComposedKey),
}

/// One of an Eye's draws, in the game's order.
#[derive(Clone, Copy)]
enum Drawn<'a> {
    Mesh(&'a SceneInstanceDraw, Surface),
    Effect(&'a EffectBatch),
    Flat(&'a OverlayBatch),
}

/// What is known about a draw before its commands are recorded.
struct Planned {
    pipeline: PipelineKey,
    descriptors: DescriptorKey,
    blend_constant: [f32; 4],
    bone_offset: u32,
    /// column-major
    projection: [f32; 16],
    /// left, top, width and height of the only part it draws in
    clip: Option<[u32; 4]>,
    shape: Shape,
    casts_shadow: bool,
    visible_to_rays: bool,
    /// Flat menu page mesh or inline menu overlay drawn after 3D models.
    is_menu_ui: bool,
}

enum Shape {
    Mesh(MeshKey),
    /// this frame's own vertices
    Vertices {
        first: u32,
        count: u32,
    },
}

/// The pipeline and descriptors that the commands use at this point.
#[derive(Default)]
struct Bound {
    pipeline: vk::Pipeline,
    set: vk::DescriptorSet,
}

const IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// Two triangles from corners in the order upper left, upper right, lower left, lower right.
const QUAD: [usize; 6] = [0, 1, 2, 1, 3, 2];
/// A place on the screen, where each texture unit reads there, and the color.
type ScreenCorner = ([f32; 2], [[f32; 2]; 3], [f32; 4]);
/// A pass, its quads, and the batch that limits it, if one does.
type ScreenPass<'a> = (
    &'a FilterPass,
    Vec<[ScreenCorner; 4]>,
    Option<(&'a OverlayBatch, ui::Reading)>,
);

struct GpuMesh {
    version: ResourceVersion,
    vertex_buffer: vk::Buffer,
    vertex_memory: vk::DeviceMemory,
    vertex_count: u32,
    index_buffer: vk::Buffer,
    index_memory: vk::DeviceMemory,
    index_count: u32,
}

impl GpuMesh {
    fn destroy(&self, device: &ash::Device) {
        unsafe {
            device.destroy_buffer(self.vertex_buffer, None);
            device.free_memory(self.vertex_memory, None);
            device.destroy_buffer(self.index_buffer, None);
            device.free_memory(self.index_memory, None);
        }
    }
}

struct GpuTexture {
    version: ResourceVersion,
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    cube: bool,
}

impl GpuTexture {
    fn destroy(&self, device: &ash::Device) {
        unsafe {
            device.destroy_image_view(self.view, None);
            device.destroy_image(self.image, None);
            device.free_memory(self.memory, None);
        }
    }
}

struct DrawnFrame {
    /// `false` if there was no window to draw for
    shown: bool,
    draws_submitted: usize,
    draws_skipped: usize,
    filter_passes: usize,
}

impl DrawnFrame {
    const NOT_SHOWN: DrawnFrame = DrawnFrame {
        shown: false,
        draws_submitted: 0,
        draws_skipped: 0,
        filter_passes: 0,
    };
}

/// Where a drawn picture goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Goes {
    ToCpu,
    ToWindow(Place),
    /// It stays in the image it was drawn to, ready to be copied.
    Nowhere,
    /// The same, ready for shaders to read in the general layout.
    ToShaders,
}

/// A Vulkan device that is open already, with a queue of its.
pub struct HostDevice {
    pub entry: ash::Entry,
    pub instance: ash::Instance,
    pub physical_device: vk::PhysicalDevice,
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub queue_family: u32,
    pub ray_tracing: bool,
    /// Whether the logical device enabled independentBlend.
    pub independent_blend: bool,
    /// Whether the logical device enabled shaderStorageImageExtendedFormats, which upscaling needs.
    pub storage_formats: bool,
}

/// Which of its two pictures the renderer draws.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sampled {
    Own,
    Beside,
}

/// Images to draw another picture to than the renderer's own.
struct Second {
    targets: RenderTargets,
    filter_images: Option<filter::FilterImages>,
    size: [u32; 2],
}

fn reads_image(key: &DescriptorKey) -> bool {
    key.iter().any(|(reads, _)| {
        matches!(
            reads,
            Some(Reads::Image(_) | Reads::PictureCopy | Reads::Composed(_))
        )
    })
}

/// What the GPU reads and signals while it draws a picture. The one beside has its own, so that it
/// can still be under way when the next is prepared.
struct Work {
    command_buffer: vk::CommandBuffer,
    fence: vk::Fence,
    under_way: bool,
    bone_buffer: vk::Buffer,
    bone_memory: vk::DeviceMemory,
    bone_capacity_bytes: usize,
    material_buffer: vk::Buffer,
    material_memory: vk::DeviceMemory,
    material_capacity_bytes: usize,
    table_buffer: vk::Buffer,
    table_memory: vk::DeviceMemory,
    table_capacity_bytes: usize,
    quad_buffer: vk::Buffer,
    quad_memory: vk::DeviceMemory,
    quad_capacity_bytes: usize,
    staging_buffer: vk::Buffer,
    staging_memory: vk::DeviceMemory,
    staging_capacity_bytes: usize,
    /// they name the buffers above and the images drawn to
    descriptor_cache: BTreeMap<DescriptorKey, vk::DescriptorSet>,
    /// Independent timestamp query pool for the secondary (bottom) screen.
    gpu_timer: Option<gpu_timer::GpuTimer>,
}

impl Work {
    /// Nothing may be under way. The command buffer and the sets go with their pools.
    unsafe fn destroy(&self, device: &ash::Device) {
        if let Some(timer) = &self.gpu_timer {
            timer.destroy(device);
        }
        for (buffer, memory) in [
            (self.bone_buffer, self.bone_memory),
            (self.material_buffer, self.material_memory),
            (self.table_buffer, self.table_memory),
            (self.quad_buffer, self.quad_memory),
            (self.staging_buffer, self.staging_memory),
        ] {
            device.destroy_buffer(buffer, None);
            device.free_memory(memory, None);
        }
        device.destroy_fence(self.fence, None);
    }
}

/// Vulkan renderer for R4/R6 geometry, skinning, material, and camera comparisons. It draws to
/// an image of its own, and then reads that back or shows it in a window.
///
/// At most one frame is under way, and the picture beside it. They still are when
/// [`Self::present_eye`] returns, and everything that would disturb them waits for them first.
/// The camera of the last picture drawn, for motion blur and motion vectors.
#[derive(Clone, Copy)]
struct PrevCamera {
    generation: kiu_engine::identity::SceneGeneration,
    shot: kiu_engine::Shot,
    eye: Eye,
    tick: u64,
    vp_row_major: [f64; 16],
    view: [f32; 12],
    projection_row_major: [f32; 16],
}

pub struct UnlitRenderer {
    _entry: ash::Entry,
    /// what keeps the device alive if it is somebody else's, who then destroys it
    host: Option<Arc<dyn Any>>,
    independent_blend: bool,
    instance: ash::Instance,
    physical_device: vk::PhysicalDevice,
    device_name: String,
    device: ash::Device,
    queue: vk::Queue,
    command_pool: vk::CommandPool,
    command_buffer: vk::CommandBuffer,
    fence: vk::Fence,
    render_pass: vk::RenderPass,
    /// Lightweight 1x ColorOnly render pass for the secondary (bottom) screen.
    beside_render_pass: Option<vk::RenderPass>,
    color_image: vk::Image,
    color_memory: vk::DeviceMemory,
    color_view: vk::ImageView,
    /// Lazily allocated smooth-normal G-buffer (`R8G8B8A8_UNORM`); `None` when no effect reads it.
    normal: Option<SceneImage>,
    with_normal: bool,
    /// Lazily allocated compact material G-buffer (`R8G8_UNORM`); `None` when no effect reads it.
    material_target: Option<SceneImage>,
    with_material: bool,
    /// Whether any post-opaque pass reads the 1x resolved depth buffer (enables depth store / MSAA depth resolve).
    with_depth_store: bool,
    /// Shared full-resolution scratch copy of `color_image`, reused sequentially across RT reflections,
    /// MSAA translucent seeding, and post-processing (`None` when none of those passes are active).
    scratch_color: Option<SceneImage>,
    in_beside: bool,
    depth_image: vk::Image,
    depth_memory: vk::DeviceMemory,
    depth_view: vk::ImageView,
    framebuffer: vk::Framebuffer,
    smooth: Option<Smooth>,
    readback_buffer: vk::Buffer,
    readback_memory: vk::DeviceMemory,
    descriptor_set_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    pipeline_layout: vk::PipelineLayout,
    ahead: Ahead,
    /// those used with the attachments there are now (keyed by `(hdr, key)` so top HDR and bottom SDR never collide). They are `ahead`'s.
    pipelines: BTreeMap<(bool, PipelineKey), vk::Pipeline>,
    samplers: BTreeMap<SamplerKey, vk::Sampler>,
    /// max anisotropic filtering level (1.0 = off, up to 16.0 when supported)
    max_anisotropy: f32,
    /// extra mipmap LOD bias for 3D textures (negative = sharper distant textures, 0.0 = native)
    mip_lod_bias: f32,
    /// samples of each pixel the scene is drawn with, which smooth the outlines of models (1 = off, as on the 3DS)
    samples: vk::SampleCountFlags,
    /// what [`Self::samples`] is when the scene is not upscaled
    wanted_samples: vk::SampleCountFlags,
    /// screen-space ambient occlusion strength (0.0 = off, default for 3DS parity)
    ao_strength: f32,
    ao_pass: Option<ao::AoPass>,
    /// directional shadow map resolution (0 = off, 1024, 2048, 4096, or 8192; default 0 for 3DS parity)
    shadow_resolution: u32,
    shadow_pass: Option<shadow::ShadowPass>,
    ray_tracing: bool,
    rt_shadows: bool,
    /// When `true`, forces full-resolution RT sun shadow tracing (reference quality comparison path).
    rt_shadows_full_res: bool,
    rt_reflections: f32,
    rt_pass: Option<rt::RtPass>,
    /// optional post-processing toggles (all default false for 3DS parity)
    motion_blur: bool,
    motion_vectors: bool,
    storage_formats: bool,
    upscaling: Upscaling,
    upscaler: Option<fsr::Upscaler>,
    /// The scene is drawn to the renderer's own images, `width` and `height` large, and the picture is the upscaler's.
    is_upscaled: bool,
    /// what [`Self::mip_lod_bias`] gets more, as fewer pixels are drawn
    upscaled_bias: f32,
    /// how large the picture is, which is more than what is drawn when it is upscaled
    shown: [u32; 2],
    motion_pass: Option<motion::MotionPass>,
    chromatic_aberration: bool,
    film_grain: bool,
    /// optional FP16 HDR rendering settings (default off for 3DS parity)
    hdr: HdrSettings,
    post_pass: Option<post::PostPass>,
    post_frame_counter: u32,
    prev_camera: Option<PrevCamera>,
    sun: SceneSun,
    gpu_timer: Option<gpu_timer::GpuTimer>,
    translucent_pass: Option<TranslucentPass>,
    surface_pass: Option<surface::SurfacePass>,
    bone_buffer: vk::Buffer,
    bone_memory: vk::DeviceMemory,
    bone_capacity_bytes: usize,
    material_buffer: vk::Buffer,
    material_memory: vk::DeviceMemory,
    material_capacity_bytes: usize,
    table_buffer: vk::Buffer,
    table_memory: vk::DeviceMemory,
    table_capacity_bytes: usize,
    /// vertices of quads that are only there for one frame
    quad_buffer: vk::Buffer,
    quad_memory: vk::DeviceMemory,
    quad_capacity_bytes: usize,
    /// reusable host-visible transfer buffer for batched texture uploads
    staging_buffer: vk::Buffer,
    staging_memory: vk::DeviceMemory,
    staging_capacity_bytes: usize,
    filter_images: Option<filter::FilterImages>,
    second: Option<Second>,
    /// what that one is drawn with, whatever its size
    second_work: Option<Work>,
    /// what the last picture replaced, which sets of the other may still name
    replaced_textures: BTreeSet<TextureKey>,
    fallback_texture: GpuTexture,
    fallback_cube: GpuTexture,
    width: u32,
    height: u32,
    /// The last frame that is known to be done.
    last_fence: GpuFenceToken,
    /// A frame was submitted and not waited for.
    under_way: bool,
    window: Option<window::Window>,
    uploaded_meshes: BTreeMap<MeshKey, GpuMesh>,
    uploaded_textures: BTreeMap<TextureKey, GpuTexture>,
    descriptor_cache: BTreeMap<DescriptorKey, vk::DescriptorSet>,
    waits: Waits,
    /// Per-frame CPU stage timings and counters (active during `draw_eye`).
    frame_cpu: RendererCpuTimings,
    last_cpu_timings: RendererCpuTimings,
    smoothed_cpu_timings: RendererCpuTimings,
    has_cpu_sample: bool,
}

impl UnlitRenderer {
    /// Initializes a headless Vulkan instance, device, offscreen color+depth target,
    /// descriptors, and shader modules for `width x height`.
    pub fn new(width: u32, height: u32) -> Result<Self, RenderError> {
        Self::open(width, height, None)
    }

    /// A renderer that can also show its pictures, which are `width x height`, in a window. It
    /// keeps the window until it is dropped.
    pub fn for_window(
        target: Arc<dyn WindowTarget>,
        width: u32,
        height: u32,
        options: WindowOptions,
    ) -> Result<Self, RenderError> {
        let source = window::Source::Window(target);
        Self::open(width, height, Some((source, options)))
    }

    fn open(
        width: u32,
        height: u32,
        shown: Option<(window::Source, WindowOptions)>,
    ) -> Result<Self, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidDimensions);
        }

        let entry =
            unsafe { ash::Entry::load() }.map_err(|e| RenderError::VulkanLoad(e.to_string()))?;
        let app_info = vk::ApplicationInfo::default()
            .application_name(c"kiu-renderer")
            .engine_name(c"kiu-engine")
            .api_version(vk::API_VERSION_1_2);
        let extensions = match &shown {
            Some((source, _)) => source.extensions()?,
            None => Vec::new(),
        };
        let instance_info = vk::InstanceCreateInfo::default()
            .application_info(&app_info)
            .enabled_extension_names(&extensions);
        let instance = unsafe { entry.create_instance(&instance_info, None) }.map_err(|code| {
            if is_unavailable_vk_result(code) {
                RenderError::DeviceUnavailable {
                    stage: "vkCreateInstance",
                    code,
                }
            } else {
                RenderError::Vulkan(code)
            }
        })?;

        let surface = shown.map(|(source, options)| {
            let made = unsafe { window::Surface::new(&entry, &instance, source) };
            made.map(|surface| (surface, options))
        });
        let surface = match surface.transpose() {
            Ok(surface) => surface,
            Err(err) => {
                unsafe { instance.destroy_instance(None) };
                return Err(err);
            }
        };
        let close = |surface: Option<(window::Surface, WindowOptions)>| unsafe {
            if let Some((surface, _)) = surface {
                surface.destroy();
            }
            instance.destroy_instance(None);
        };

        let target = surface.as_ref().map(|(surface, _)| surface);
        let (physical_device, queue_family, device_name) = match pick_device(&instance, target) {
            Ok(dev) => dev,
            Err(err) => {
                close(surface);
                return Err(err);
            }
        };

        let priorities = [1.0f32];
        let queue_infos = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family)
            .queue_priorities(&priorities)];
        let available = unsafe { instance.enumerate_device_extension_properties(physical_device) }
            .unwrap_or_default();
        let has_ext = |name: &std::ffi::CStr| {
            available
                .iter()
                .any(|e| e.extension_name_as_c_str() == Ok(name))
        };
        let mut rt_v12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut rt_as = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default();
        let mut rt_rq = vk::PhysicalDeviceRayQueryFeaturesKHR::default();
        let rt_exts = has_ext(ash::khr::deferred_host_operations::NAME)
            && has_ext(ash::khr::acceleration_structure::NAME)
            && has_ext(ash::khr::ray_query::NAME);
        if rt_exts {
            let mut queried = vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut rt_v12)
                .push_next(&mut rt_as)
                .push_next(&mut rt_rq);
            unsafe { instance.get_physical_device_features2(physical_device, &mut queried) };
        }
        let ray_tracing = rt_exts
            && rt_v12.buffer_device_address == vk::TRUE
            && rt_as.acceleration_structure == vk::TRUE
            && rt_rq.ray_query == vk::TRUE;
        let mut extensions = Vec::new();
        if surface.is_some() {
            extensions.push(ash::khr::swapchain::NAME.as_ptr());
        }
        if ray_tracing {
            extensions.push(ash::khr::deferred_host_operations::NAME.as_ptr());
            extensions.push(ash::khr::acceleration_structure::NAME.as_ptr());
            extensions.push(ash::khr::ray_query::NAME.as_ptr());
        }
        let supported = unsafe { instance.get_physical_device_features(physical_device) };
        let features = vk::PhysicalDeviceFeatures::default()
            .independent_blend(supported.independent_blend == vk::TRUE)
            .shader_storage_image_extended_formats(supported.shader_storage_image_extended_formats == vk::TRUE)
            .sampler_anisotropy(supported.sampler_anisotropy == vk::TRUE);
        let mut features12 =
            vk::PhysicalDeviceVulkan12Features::default().buffer_device_address(true);
        let mut accel_features =
            vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default()
                .acceleration_structure(true);
        let mut ray_query_features =
            vk::PhysicalDeviceRayQueryFeaturesKHR::default().ray_query(true);
        let mut device_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_infos)
            .enabled_extension_names(&extensions)
            .enabled_features(&features);
        if ray_tracing {
            device_info = device_info
                .push_next(&mut features12)
                .push_next(&mut accel_features)
                .push_next(&mut ray_query_features);
        }
        let device = match unsafe { instance.create_device(physical_device, &device_info, None) } {
            Ok(dev) => dev,
            Err(err) => {
                close(surface);
                return Err(RenderError::Vulkan(err));
            }
        };
        let queue = unsafe { device.get_device_queue(queue_family, 0) };

        let opened = HostDevice {
            entry,
            instance: instance.clone(),
            physical_device,
            device: device.clone(),
            queue,
            queue_family,
            ray_tracing,
            independent_blend: features.independent_blend == vk::TRUE,
            storage_formats: features.shader_storage_image_extended_formats == vk::TRUE,
        };
        let mut made = match Self::with_device(opened, device_name, None, width, height) {
            Ok(made) => made,
            Err(err) => {
                unsafe { device.destroy_device(None) };
                close(surface);
                return Err(err);
            }
        };
        if let Some((surface, options)) = surface {
            let window = window::Window::new(&made.instance, &made.device, surface, options);
            made.window = Some(window);
        }
        Ok(made)
    }

    /// A renderer on a device of somebody else's, for pictures that are shown with the same
    /// device. `keep` keeps that alive. Vulkan 1.1 and a queue for graphics are enough.
    ///
    /// # Safety
    ///
    /// The handles must belong together and stay valid as long as `keep` does. The queue must
    /// not be used by two threads at once, and the renderer uses it when it draws and is dropped.
    pub unsafe fn on_device(
        host: HostDevice,
        keep: Arc<dyn Any>,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidDimensions);
        }
        let properties = host
            .instance
            .get_physical_device_properties(host.physical_device);
        let name = properties.device_name_as_c_str();
        let name = name.map_or_else(|_| "unknown".into(), |name| name.to_string_lossy().into());
        Self::with_device(host, name, Some(keep), width, height)
    }

    fn with_device(
        opened: HostDevice,
        device_name: String,
        host: Option<Arc<dyn Any>>,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        let HostDevice {
            entry,
            instance,
            physical_device,
            device,
            queue,
            queue_family,
            ray_tracing,
            independent_blend,
            storage_formats,
        } = opened;
        let res = unsafe {
            Self::create_resources(
                &instance,
                physical_device,
                &device,
                queue,
                queue_family,
                width,
                height,
            )?
        };
        let ahead = Ahead::new(ahead::Context {
            instance: instance.clone(),
            physical_device,
            device: device.clone(),
            queue_family,
            layout: res.pipeline_layout,
            depth_format: depth_format(&instance, physical_device),
            independent_blend,
        });
        let gpu_timer =
            unsafe { gpu_timer::GpuTimer::new(&instance, physical_device, &device, queue_family) };
        let rt_shadows_full_res = std::env::var("KIU_NATIVE_RT_SHADOW_FULL_RES")
            .ok()
            .is_some_and(|v| {
                let t = v.trim();
                !t.is_empty()
                    && !t.eq_ignore_ascii_case("0")
                    && !t.eq_ignore_ascii_case("false")
                    && !t.eq_ignore_ascii_case("no")
            });
        Ok(Self {
            _entry: entry,
            independent_blend,
            storage_formats,
            upscaling: Upscaling::Off,
            upscaler: None,
            is_upscaled: false,
            upscaled_bias: 0.0,
            shown: [width, height],
            host,
            instance,
            physical_device,
            device_name,
            device,
            queue,
            command_pool: res.command_pool,
            command_buffer: res.command_buffer,
            fence: res.fence,
            render_pass: res.render_pass,
            beside_render_pass: None,
            color_image: res.color_image,
            color_memory: res.color_memory,
            color_view: res.color_view,
            normal: None,
            with_normal: false,
            material_target: None,
            with_material: false,
            with_depth_store: false,
            scratch_color: None,
            in_beside: false,
            depth_image: res.depth_image,
            depth_memory: res.depth_memory,
            depth_view: res.depth_view,
            framebuffer: res.framebuffer,
            smooth: res.smooth,
            readback_buffer: res.readback_buffer,
            readback_memory: res.readback_memory,
            descriptor_set_layout: res.descriptor_set_layout,
            descriptor_pool: res.descriptor_pool,
            pipeline_layout: res.pipeline_layout,
            ahead,
            pipelines: BTreeMap::new(),
            samplers: BTreeMap::new(),
            max_anisotropy: 1.0,
            mip_lod_bias: 0.0,
            samples: vk::SampleCountFlags::TYPE_1,
            wanted_samples: vk::SampleCountFlags::TYPE_1,
            ao_strength: 0.0,
            ao_pass: None,
            shadow_resolution: 0,
            shadow_pass: None,
            ray_tracing,
            rt_shadows: false,
            rt_shadows_full_res,
            rt_reflections: 0.0,
            rt_pass: None,
            motion_blur: false,
            motion_vectors: false,
            motion_pass: None,
            chromatic_aberration: false,
            film_grain: false,
            hdr: HdrSettings::default(),
            post_pass: None,
            post_frame_counter: 0,
            prev_camera: None,
            sun: SceneSun::default(),
            gpu_timer,
            translucent_pass: None,
            surface_pass: None,
            bone_buffer: res.bone_buffer,
            bone_memory: res.bone_memory,
            bone_capacity_bytes: res.bone_capacity_bytes,
            material_buffer: res.material_buffer,
            material_memory: res.material_memory,
            material_capacity_bytes: res.material_capacity_bytes,
            table_buffer: res.table_buffer,
            table_memory: res.table_memory,
            table_capacity_bytes: res.table_capacity_bytes,
            quad_buffer: vk::Buffer::null(),
            quad_memory: vk::DeviceMemory::null(),
            quad_capacity_bytes: 0,
            staging_buffer: vk::Buffer::null(),
            staging_memory: vk::DeviceMemory::null(),
            staging_capacity_bytes: 0,
            filter_images: None,
            second: None,
            second_work: None,
            replaced_textures: BTreeSet::new(),
            fallback_texture: res.fallback_texture,
            fallback_cube: res.fallback_cube,
            width,
            height,
            last_fence: GpuFenceToken(0),
            under_way: false,
            window: None,
            uploaded_meshes: BTreeMap::new(),
            uploaded_textures: BTreeMap::new(),
            descriptor_cache: BTreeMap::new(),
            waits: Waits::default(),
            frame_cpu: RendererCpuTimings::default(),
            last_cpu_timings: RendererCpuTimings::default(),
            smoothed_cpu_timings: RendererCpuTimings::default(),
            has_cpu_sample: false,
        })
    }

    /// Waits for what is under way, if anything is.
    pub fn finish(&mut self) -> Result<(), RenderError> {
        self.finish_beside()?;
        self.finish_own()
    }

    /// Waits for the last picture that was drawn with what the renderer draws with now.
    fn finish_own(&mut self) -> Result<(), RenderError> {
        let was_under_way = self.under_way;
        self.wait_for(self.fence, was_under_way)?;
        self.under_way = false;
        if was_under_way {
            if let Some(timer) = &mut self.gpu_timer {
                unsafe { timer.collect(&self.device) };
            }
        }
        Ok(())
    }

    /// Waits for the picture beside, if it is under way.
    fn finish_beside(&mut self) -> Result<(), RenderError> {
        let was_under_way = self.second_work.as_ref().is_some_and(|w| w.under_way);
        if let Some(fence) = self.second_work.as_ref().map(|w| w.fence) {
            self.wait_for(fence, was_under_way)?;
        }
        if let Some(work) = &mut self.second_work {
            work.under_way = false;
            if was_under_way {
                if let Some(timer) = &mut work.gpu_timer {
                    unsafe { timer.collect(&self.device) };
                }
            }
        }
        Ok(())
    }

    fn wait_for(&mut self, fence: vk::Fence, under_way: bool) -> Result<(), RenderError> {
        if under_way {
            let started = std::time::Instant::now();
            unsafe {
                self.device.wait_for_fences(&[fence], true, u64::MAX)?;
                self.device.reset_fences(&[fence])?;
            }
            self.waits.fence += started.elapsed();
            self.last_fence = GpuFenceToken(self.last_fence.0.saturating_add(1));
        }
        Ok(())
    }

    /// What the CPU waited for since the last call. The times do not overlap.
    pub fn take_waits(&mut self) -> Waits {
        std::mem::take(&mut self.waits)
    }

    /// Unsmoothed renderer CPU stage timings and cache counters from the last primary draw.
    pub fn last_cpu_timings(&self) -> RendererCpuTimings {
        self.last_cpu_timings
    }

    /// Smoothed renderer CPU stage timings from primary draws.
    pub fn smoothed_cpu_timings(&self) -> RendererCpuTimings {
        self.smoothed_cpu_timings
    }

    /// Human-readable Vulkan API and driver version string for benchmark metadata.
    pub fn driver_info(&self) -> String {
        let props = unsafe {
            self.instance
                .get_physical_device_properties(self.physical_device)
        };
        let api_major = vk::api_version_major(props.api_version);
        let api_minor = vk::api_version_minor(props.api_version);
        let api_patch = vk::api_version_patch(props.api_version);
        let drv_major = vk::api_version_major(props.driver_version);
        let drv_minor = vk::api_version_minor(props.driver_version);
        let drv_patch = vk::api_version_patch(props.driver_version);
        format!(
            "Vulkan {api_major}.{api_minor}.{api_patch} (driver {drv_major}.{drv_minor}.{drv_patch}, vendor 0x{:04x}, device 0x{:04x})",
            props.vendor_id, props.device_id
        )
    }

    /// Exact Vulkan device-memory footprint of currently allocated renderer resources.
    pub fn gpu_memory_stats(&self) -> GpuMemoryStats {
        unsafe {
            let img_bytes = |img: vk::Image| -> u64 {
                if img == vk::Image::null() {
                    0
                } else {
                    self.device.get_image_memory_requirements(img).size
                }
            };
            let buf_bytes = |buf: vk::Buffer| -> u64 {
                if buf == vk::Buffer::null() {
                    0
                } else {
                    self.device.get_buffer_memory_requirements(buf).size
                }
            };

            let color_bytes = img_bytes(self.color_image);
            let depth_bytes = img_bytes(self.depth_image);
            let gbuffer_bytes = self.normal.map_or(0, |n| img_bytes(n.0))
                + self.material_target.map_or(0, |m| img_bytes(m.0));
            let msaa_bytes = self.smooth.as_ref().map_or(0, |s| {
                img_bytes(s.color.0)
                    + img_bytes(s.depth.0)
                    + s.normal.map_or(0, |n| img_bytes(n.0))
                    + s.material.map_or(0, |m| img_bytes(m.0))
            });
            let scratch_bytes = self.scratch_color.map_or(0, |s| img_bytes(s.0));
            let effects_bytes = self
                .filter_images
                .as_ref()
                .map_or(0, |f| f.memory_bytes(&self.device))
                + self
                    .ao_pass
                    .as_ref()
                    .map_or(0, |a| a.memory_bytes(&self.device))
                + self
                    .shadow_pass
                    .as_ref()
                    .map_or(0, |s| s.memory_bytes(&self.device))
                + self
                    .rt_pass
                    .as_ref()
                    .map_or(0, |r| r.apply_memory_bytes(&self.device))
                + self
                    .surface_pass
                    .as_ref()
                    .map_or(0, |s| s.memory_bytes(&self.device))
                + self
                    .motion_pass
                    .as_ref()
                    .map_or(0, |m| m.memory_bytes(&self.device))
                + self
                    .upscaler
                    .as_ref()
                    .map_or(0, |u| u.memory_bytes(&self.device));
            let rt_accel_bytes = self
                .rt_pass
                .as_ref()
                .map_or(0, |r| r.accel_memory_bytes(&self.device));
            let beside_bytes = self.second.as_ref().map_or(0, |sec| {
                let t = &sec.targets;
                img_bytes(t.color_image)
                    + img_bytes(t.depth_image)
                    + t.normal.map_or(0, |n| img_bytes(n.0))
                    + t.material.map_or(0, |m| img_bytes(m.0))
                    + t.smooth.as_ref().map_or(0, |s| {
                        img_bytes(s.color.0)
                            + img_bytes(s.depth.0)
                            + s.normal.map_or(0, |n| img_bytes(n.0))
                            + s.material.map_or(0, |m| img_bytes(m.0))
                    })
                    + buf_bytes(t.readback_buffer)
                    + sec
                        .filter_images
                        .as_ref()
                        .map_or(0, |f| f.memory_bytes(&self.device))
            }) + self.second_work.as_ref().map_or(0, |w| {
                buf_bytes(w.bone_buffer)
                    + buf_bytes(w.material_buffer)
                    + buf_bytes(w.table_buffer)
                    + buf_bytes(w.quad_buffer)
                    + buf_bytes(w.staging_buffer)
            });
            let assets_bytes = self
                .uploaded_meshes
                .values()
                .map(|m| buf_bytes(m.vertex_buffer) + buf_bytes(m.index_buffer))
                .sum::<u64>()
                + self
                    .uploaded_textures
                    .values()
                    .map(|t| img_bytes(t.image))
                    .sum::<u64>()
                + img_bytes(self.fallback_texture.image)
                + img_bytes(self.fallback_cube.image);
            let frame_buffers_bytes = buf_bytes(self.bone_buffer)
                + buf_bytes(self.material_buffer)
                + buf_bytes(self.table_buffer)
                + buf_bytes(self.quad_buffer)
                + buf_bytes(self.staging_buffer)
                + buf_bytes(self.readback_buffer);
            let total_bytes = color_bytes
                + depth_bytes
                + gbuffer_bytes
                + msaa_bytes
                + scratch_bytes
                + effects_bytes
                + rt_accel_bytes
                + beside_bytes
                + assets_bytes
                + frame_buffers_bytes;
            GpuMemoryStats {
                color_bytes,
                depth_bytes,
                gbuffer_bytes,
                msaa_bytes,
                scratch_bytes,
                effects_bytes,
                rt_accel_bytes,
                beside_bytes,
                assets_bytes,
                frame_buffers_bytes,
                total_bytes,
            }
        }
    }

    /// Smoothed per-pass GPU timings from Vulkan timestamp queries (empty with `supported = false` if unsupported).
    pub fn gpu_timings(&self) -> GpuTimings {
        self.gpu_timer
            .as_ref()
            .map_or_else(GpuTimings::default, gpu_timer::GpuTimer::smoothed)
    }

    /// Unsmoothed per-pass GPU timings from the most recently completed frame.
    pub fn last_gpu_timings(&self) -> GpuTimings {
        self.gpu_timer
            .as_ref()
            .map_or_else(GpuTimings::default, gpu_timer::GpuTimer::last)
    }

    /// Smoothed per-pass GPU timings for the secondary (bottom) screen, if active.
    pub fn beside_gpu_timings(&self) -> GpuTimings {
        self.second_work
            .as_ref()
            .and_then(|w| w.gpu_timer.as_ref())
            .map_or_else(GpuTimings::default, gpu_timer::GpuTimer::smoothed)
    }

    /// Unsmoothed per-pass GPU timings for the most recently completed secondary (bottom) screen frame.
    pub fn last_beside_gpu_timings(&self) -> GpuTimings {
        self.second_work
            .as_ref()
            .and_then(|w| w.gpu_timer.as_ref())
            .map_or_else(GpuTimings::default, gpu_timer::GpuTimer::last)
    }

    /// The size of the window's pictures. It is 0 before the first, and while the window has
    /// no room.
    pub fn window_size(&self) -> Option<[u32; 2]> {
        self.window.as_ref().map(|window| window.size())
    }

    /// Tells the renderer about the window's new size, in pixels. The size of what is drawn
    /// stays, and [`Self::resize`] changes that.
    pub fn resize_window(&mut self, width: u32, height: u32) {
        if let Some(window) = &mut self.window {
            window.resize([width, height]);
        }
    }

    /// Shows a finished picture in the window too, such as another screen's, from the next
    /// [`Self::present_eye`] on. It has 4 bytes a pixel and rows from the top, and lies over what
    /// is drawn. `None` takes it away.
    pub fn show_beside(
        &mut self,
        picture: Option<(&[u8], [u32; 2], Place)>,
    ) -> Result<(), RenderError> {
        self.finish()?;
        let window = self.window.as_mut().ok_or(RenderError::NoWindow)?;
        let (instance, physical) = (&self.instance, self.physical_device);
        unsafe { window.set_beside(instance, physical, &self.device, picture) }
    }

    /// Draws a snapshot and shows it in the window too, as [`Self::show_beside`] does with a
    /// finished picture. It is drawn as large as its place. Waits for the frame before, and not
    /// for this picture: the GPU draws it before the one that [`Self::present_eye`] puts it on.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_beside(
        &mut self,
        store: &ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        projection_mode: ProjectionMode,
        place: Place,
    ) -> Result<(), RenderError> {
        self.show_beside(None)?;
        let size = [place.width, place.height];
        if size.contains(&0) {
            return Ok(());
        }
        let goes = Goes::Nowhere;
        let made = self.draw_second(
            store,
            snapshot,
            eye,
            clear_color,
            projection_mode,
            size,
            goes,
        );
        let image = made?;
        if let Some(window) = &mut self.window {
            window.set_drawn(image, size, place);
        }
        Ok(())
    }

    /// Draws one of two pictures on a device that shows them itself, which it can as soon as this
    /// returns: the view is in the general layout for shaders of commands that are submitted
    /// later to the same queue. It is valid until the same picture is drawn with another size.
    /// Waits for the picture before of the same kind, and not for this one.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_for_shaders(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        projection_mode: ProjectionMode,
        picture: Sampled,
        [width, height]: [u32; 2],
    ) -> Result<vk::ImageView, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidDimensions);
        }
        self.reclaim_retired(store);
        let goes = Goes::ToShaders;
        match picture {
            Sampled::Own => {
                self.resize(width, height)?;
                let mode = projection_mode;
                self.draw_eye(store, snapshot, eye, clear_color, mode, None, goes)?;
                Ok(self.picture().1)
            }
            Sampled::Beside => {
                let (size, mode) = ([width, height], projection_mode);
                self.draw_second(store, snapshot, eye, clear_color, mode, size, goes)?;
                let second = self.second.as_ref();
                second
                    .map(|second| second.targets.color_view)
                    .ok_or(RenderError::InvalidDimensions)
            }
        }
    }

    /// Draws to the second images, and gives the one with the picture.
    #[allow(clippy::too_many_arguments)]
    fn draw_second(
        &mut self,
        store: &ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        projection_mode: ProjectionMode,
        size: [u32; 2],
        goes: Goes,
    ) -> Result<vk::Image, RenderError> {
        self.finish()?;
        let beside_rp = match self.beside_render_pass {
            Some(rp) => rp,
            None => {
                let format = depth_format(&self.instance, self.physical_device);
                let rp = unsafe {
                    create_scene_pass(
                        &self.device,
                        COLOR_FORMAT,
                        format,
                        vk::SampleCountFlags::TYPE_1,
                        false,
                        false,
                        false,
                    )?
                };
                self.beside_render_pass = Some(rp);
                rp
            }
        };
        let mut second = match self.second.take_if(|second| second.size == size) {
            Some(second) => second,
            None => {
                let targets = unsafe {
                    create_render_targets(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        beside_rp,
                        COLOR_FORMAT,
                        vk::SampleCountFlags::TYPE_1,
                        false,
                        false,
                        false,
                        size[0],
                        size[1],
                    )?
                };
                Second {
                    targets,
                    filter_images: None,
                    size,
                }
            }
        };
        // one of another size is not needed any more, and nothing is under way
        if let Some(old) = self.second.take() {
            if goes == Goes::ToShaders {
                // but whoever shows it may still read it
                unsafe { self.device.device_wait_idle()? };
            }
            if let Some(mut work) = self.second_work.take() {
                self.free_sets_of(&mut work.descriptor_cache, reads_image);
                self.second_work = Some(work);
            }
            if let Some(surface) = &mut self.surface_pass {
                unsafe { surface.drop_targets(&self.device) };
            }
            unsafe { old.destroy(&self.device) };
        }
        let mut work = match self.second_work.take() {
            Some(work) => work,
            None => match unsafe { self.create_work() } {
                Ok(work) => work,
                Err(error) => {
                    unsafe { second.destroy(&self.device) };
                    return Err(error);
                }
            },
        };
        self.swap_targets(&mut second, &mut work);
        self.replaced_textures.clear();
        // Bottom screen is 2D HUD/menus; skip 3D screen-space AO, shadows, and post-processing there.
        let saved_ao = std::mem::replace(&mut self.ao_strength, 0.0);
        let saved_shadows = std::mem::replace(&mut self.shadow_resolution, 0);
        let saved_rt = std::mem::replace(&mut self.rt_shadows, false);
        let saved_rt_refl = std::mem::replace(&mut self.rt_reflections, 0.0);
        let saved_mb = std::mem::replace(&mut self.motion_blur, false);
        let saved_vectors = std::mem::replace(&mut self.motion_vectors, false);
        let saved_ca = std::mem::replace(&mut self.chromatic_aberration, false);
        let saved_grain = std::mem::replace(&mut self.film_grain, false);
        let saved_hdr = std::mem::replace(&mut self.hdr.enabled, false);
        self.in_beside = true;
        let drawn = self.draw_eye(
            store,
            snapshot,
            eye,
            clear_color,
            projection_mode,
            None,
            goes,
        );
        self.in_beside = false;
        self.ao_strength = saved_ao;
        self.shadow_resolution = saved_shadows;
        self.rt_shadows = saved_rt;
        self.rt_reflections = saved_rt_refl;
        self.motion_blur = saved_mb;
        self.motion_vectors = saved_vectors;
        self.chromatic_aberration = saved_ca;
        self.film_grain = saved_grain;
        self.hdr.enabled = saved_hdr;
        self.swap_targets(&mut second, &mut work);
        let image = second.targets.color_image;
        self.second = Some(second);
        self.second_work = Some(work);
        // the sets of the renderer's own picture were not there to be looked at
        let replaced = std::mem::take(&mut self.replaced_textures);
        if !replaced.is_empty() {
            self.finish_beside()?;
            self.invalidate_descriptor_sets_for(&replaced);
        }
        drawn?;
        Ok(image)
    }

    unsafe fn create_work(&self) -> Result<Work, RenderError> {
        let buffer = |size: usize| {
            create_host_buffer(
                &self.instance,
                self.physical_device,
                &self.device,
                vk::BufferUsageFlags::STORAGE_BUFFER,
                &vec![0u8; size],
            )
        };
        let mut work = Work {
            command_buffer: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
            under_way: false,
            bone_buffer: vk::Buffer::null(),
            bone_memory: vk::DeviceMemory::null(),
            // made when they are needed, before any set names them
            bone_capacity_bytes: 0,
            material_buffer: vk::Buffer::null(),
            material_memory: vk::DeviceMemory::null(),
            material_capacity_bytes: 0,
            table_buffer: vk::Buffer::null(),
            table_memory: vk::DeviceMemory::null(),
            table_capacity_bytes: shader::GPU_TABLE_BYTES * 16,
            quad_buffer: vk::Buffer::null(),
            quad_memory: vk::DeviceMemory::null(),
            quad_capacity_bytes: 0,
            staging_buffer: vk::Buffer::null(),
            staging_memory: vk::DeviceMemory::null(),
            staging_capacity_bytes: 0,
            descriptor_cache: BTreeMap::new(),
            gpu_timer: self
                .gpu_timer
                .as_ref()
                .and_then(|t| t.clone_pool(&self.device)),
        };
        let mut make = || -> Result<(), RenderError> {
            // not every picture has tables, and the sets name them always
            (work.table_buffer, work.table_memory) = buffer(work.table_capacity_bytes)?;
            work.fence = self
                .device
                .create_fence(&vk::FenceCreateInfo::default(), None)?;
            work.command_buffer = self.device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(self.command_pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )?[0];
            Ok(())
        };
        if let Err(error) = make() {
            work.destroy(&self.device);
            return Err(error);
        }
        Ok(work)
    }

    /// Has the renderer draw to the other images, with what belongs to them.
    fn swap_targets(&mut self, second: &mut Second, work: &mut Work) {
        use std::mem::swap;
        let Second {
            targets,
            filter_images,
            size: [width, height],
        } = second;
        swap(&mut self.color_image, &mut targets.color_image);
        swap(&mut self.color_memory, &mut targets.color_memory);
        swap(&mut self.color_view, &mut targets.color_view);
        swap(&mut self.normal, &mut targets.normal);
        swap(&mut self.material_target, &mut targets.material);
        swap(&mut self.depth_image, &mut targets.depth_image);
        swap(&mut self.depth_memory, &mut targets.depth_memory);
        swap(&mut self.depth_view, &mut targets.depth_view);
        swap(&mut self.framebuffer, &mut targets.framebuffer);
        swap(&mut self.smooth, &mut targets.smooth);
        swap(&mut self.readback_buffer, &mut targets.readback_buffer);
        swap(&mut self.readback_memory, &mut targets.readback_memory);
        swap(&mut self.filter_images, filter_images);
        swap(&mut self.width, width);
        swap(&mut self.height, height);
        swap(&mut self.command_buffer, &mut work.command_buffer);
        swap(&mut self.fence, &mut work.fence);
        swap(&mut self.under_way, &mut work.under_way);
        swap(&mut self.bone_buffer, &mut work.bone_buffer);
        swap(&mut self.bone_memory, &mut work.bone_memory);
        swap(&mut self.bone_capacity_bytes, &mut work.bone_capacity_bytes);
        swap(&mut self.material_buffer, &mut work.material_buffer);
        swap(&mut self.material_memory, &mut work.material_memory);
        swap(
            &mut self.material_capacity_bytes,
            &mut work.material_capacity_bytes,
        );
        swap(&mut self.table_buffer, &mut work.table_buffer);
        swap(&mut self.table_memory, &mut work.table_memory);
        swap(
            &mut self.table_capacity_bytes,
            &mut work.table_capacity_bytes,
        );
        swap(&mut self.quad_buffer, &mut work.quad_buffer);
        swap(&mut self.quad_memory, &mut work.quad_memory);
        swap(&mut self.quad_capacity_bytes, &mut work.quad_capacity_bytes);
        swap(&mut self.staging_buffer, &mut work.staging_buffer);
        swap(&mut self.staging_memory, &mut work.staging_memory);
        swap(
            &mut self.staging_capacity_bytes,
            &mut work.staging_capacity_bytes,
        );
        swap(&mut self.descriptor_cache, &mut work.descriptor_cache);
        swap(&mut self.gpu_timer, &mut work.gpu_timer);
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Enables anisotropic filtering up to `requested` (clamped to `1.0..=min(16.0, device_limit)`).
    /// Returns the effective max anisotropy level. Defaults to `1.0` (disabled) so differential
    /// parity tests match the 3DS PICA's isotropic mip selection.
    pub fn set_max_anisotropy(&mut self, requested: f32) -> Result<f32, RenderError> {
        let supported = unsafe {
            self.instance
                .get_physical_device_features(self.physical_device)
                .sampler_anisotropy
                == vk::TRUE
        };
        let effective = if supported && requested > 1.0 {
            let limit = unsafe {
                self.instance
                    .get_physical_device_properties(self.physical_device)
                    .limits
                    .max_sampler_anisotropy
            };
            requested.min(limit).min(16.0).max(1.0)
        } else {
            1.0
        };
        if (effective - self.max_anisotropy).abs() < f32::EPSILON {
            return Ok(self.max_anisotropy);
        }
        self.free_samplers()?;
        self.max_anisotropy = effective;
        Ok(self.max_anisotropy)
    }

    /// Sets an extra mipmap LOD bias for 3D scene textures (negative values select sharper
    /// higher-resolution mip levels at a distance; `0.0` matches native 3DS mip selection).
    pub fn set_mip_lod_bias(&mut self, requested: f32) -> Result<f32, RenderError> {
        let limit = unsafe {
            self.instance
                .get_physical_device_properties(self.physical_device)
                .limits
                .max_sampler_lod_bias
        };
        let effective = if requested.is_finite() {
            requested.clamp(-3.0, 2.0).clamp(-limit, limit)
        } else {
            0.0
        };
        if (effective - self.mip_lod_bias).abs() < 1e-4 {
            return Ok(self.mip_lod_bias);
        }
        self.free_samplers()?;
        self.mip_lod_bias = effective;
        Ok(self.mip_lod_bias)
    }

    fn free_samplers(&mut self) -> Result<(), RenderError> {
        self.finish()?;
        self.free_sets(|_| true);
        for sampler in std::mem::take(&mut self.samplers).into_values() {
            unsafe { self.device.destroy_sampler(sampler, None) };
        }
        Ok(())
    }

    /// Draws the scene with up to `requested` samples of each pixel (1, 2, 4 or 8), and gives how many it
    /// became. What is flat, as the HUD, is drawn after the scene and stays as it is, and so does what is
    /// upscaled, which gains nothing from it. Off by default, so headless comparisons match the 3DS.
    pub fn set_anti_aliasing(&mut self, requested: u32) -> Result<u32, RenderError> {
        let samples = unsafe { self.most_samples(requested) };
        if !self.is_upscaled {
            self.fit_samples(samples)?;
        }
        self.wanted_samples = samples;
        Ok(samples.as_raw())
    }

    fn fit_samples(&mut self, samples: vk::SampleCountFlags) -> Result<(), RenderError> {
        if samples == self.samples {
            return Ok(());
        }
        self.rebuild_scene_pass(samples, self.with_normal, self.with_material, self.with_depth_store)
    }

    /// Lazily allocates or frees the smooth-normal and material G-buffers and rebuilds the scene
    /// render pass + framebuffers when attachment or depth-store requirements change. Zero G-buffer
    /// memory is allocated while no screen-space effect reads them.
    fn ensure_scene_attachments(
        &mut self,
        with_normal: bool,
        with_material: bool,
        with_depth_store: bool,
    ) -> Result<(), RenderError> {
        let with_normal = with_normal || with_material;
        let with_depth_store = with_depth_store || with_normal;
        if with_normal == self.with_normal
            && with_material == self.with_material
            && with_depth_store == self.with_depth_store
        {
            return Ok(());
        }
        self.rebuild_scene_pass(self.samples, with_normal, with_material, with_depth_store)
    }

    fn rebuild_scene_pass(
        &mut self,
        samples: vk::SampleCountFlags,
        with_normal: bool,
        with_material: bool,
        with_depth_store: bool,
    ) -> Result<(), RenderError> {
        let with_normal = with_normal || with_material;
        let with_depth_store = with_depth_store || with_normal;
        self.finish()?;
        unsafe {
            self.device.device_wait_idle()?;
            // all of the new is made before any of the old goes, so an error leaves the renderer as it was
            let color_format = self.active_color_format();
            let format = depth_format(&self.instance, self.physical_device);
            let render_pass = create_scene_pass(
                &self.device,
                color_format,
                format,
                samples,
                with_normal,
                with_material,
                with_depth_store,
            )?;
            let make_aux = |need: bool, fmt: vk::Format, w: u32, h: u32| -> Result<Option<SceneImage>, RenderError> {
                if !need {
                    return Ok(None);
                }
                Ok(Some(create_image_and_view(
                    &self.instance,
                    self.physical_device,
                    &self.device,
                    w,
                    h,
                    1,
                    1,
                    fmt,
                    vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
                    vk::ImageAspectFlags::COLOR,
                )?))
            };
            let new_own_norm = if with_normal && self.normal.is_none() {
                match make_aux(true, NORMAL_FORMAT, self.width, self.height) {
                    Ok(n) => n,
                    Err(error) => {
                        self.device.destroy_render_pass(render_pass, None);
                        return Err(error);
                    }
                }
            } else {
                None
            };
            let new_own_mat = if with_material && self.material_target.is_none() {
                match make_aux(true, material_surface::MATERIAL_FORMAT, self.width, self.height) {
                    Ok(m) => m,
                    Err(error) => {
                        if let Some(n) = new_own_norm {
                            destroy_scene_image(&self.device, n);
                        }
                        self.device.destroy_render_pass(render_pass, None);
                        return Err(error);
                    }
                }
            } else {
                None
            };
            let own_norm_view = if with_normal {
                new_own_norm.or(self.normal).map(|n| n.2)
            } else {
                None
            };
            let own_mat_view = if with_material {
                new_own_mat.or(self.material_target).map(|m| m.2)
            } else {
                None
            };
            let own = match create_scene_framebuffer(
                &self.instance,
                self.physical_device,
                &self.device,
                render_pass,
                color_format,
                samples,
                [self.color_view, self.depth_view],
                own_norm_view,
                own_mat_view,
                with_depth_store,
                [self.width, self.height],
            ) {
                Ok(made) => made,
                Err(error) => {
                    if let Some(m) = new_own_mat {
                        destroy_scene_image(&self.device, m);
                    }
                    if let Some(n) = new_own_norm {
                        destroy_scene_image(&self.device, n);
                    }
                    self.device.destroy_render_pass(render_pass, None);
                    return Err(error);
                }
            };
            let old_fb = std::mem::replace(&mut self.framebuffer, own.0);
            let old_smooth = std::mem::replace(&mut self.smooth, own.1);
            if !with_normal {
                if let Some(n) = self.normal.take() {
                    destroy_scene_image(&self.device, n);
                }
            } else if let Some(n) = new_own_norm {
                self.normal = Some(n);
            }
            if !with_material {
                if let Some(m) = self.material_target.take() {
                    destroy_scene_image(&self.device, m);
                }
            } else if let Some(m) = new_own_mat {
                self.material_target = Some(m);
            }
            self.device.destroy_framebuffer(old_fb, None);
            if let Some(smooth) = old_smooth {
                smooth.destroy(&self.device);
            }
            self.pipelines.clear();
            if let Some(mut tp) = self.translucent_pass.take() {
                tp.destroy(&self.device);
            }
            if let Some(mut sp) = self.surface_pass.take() {
                sp.destroy(&self.device);
            }
            if let Some(rt) = &mut self.rt_pass {
                rt.drop_apply_targets(&self.device);
            }
            if let Some(ao) = &mut self.ao_pass {
                ao.drop_targets(&self.device);
            }
            if let Some(sh) = &mut self.shadow_pass {
                sh.drop_apply_targets(&self.device);
            }
            self.device.destroy_render_pass(self.render_pass, None);
            self.render_pass = render_pass;
        }
        self.samples = samples;
        self.with_normal = with_normal;
        self.with_material = with_material;
        self.with_depth_store = with_depth_store;
        Ok(())
    }

    /// The most samples that are not more than asked for and that the device can draw and merge.
    unsafe fn most_samples(&self, requested: u32) -> vk::SampleCountFlags {
        let properties = self
            .instance
            .get_physical_device_properties(self.physical_device);
        // merging the depth is Vulkan 1.2's
        if properties.api_version < vk::API_VERSION_1_2 {
            return vk::SampleCountFlags::TYPE_1;
        }
        let limits = properties.limits;
        let can = limits.framebuffer_color_sample_counts
            & limits.framebuffer_depth_sample_counts
            & limits.framebuffer_stencil_sample_counts;
        [
            vk::SampleCountFlags::TYPE_8,
            vk::SampleCountFlags::TYPE_4,
            vk::SampleCountFlags::TYPE_2,
        ]
        .into_iter()
        .find(|&samples| samples.as_raw() <= requested && can.contains(samples))
        .unwrap_or(vk::SampleCountFlags::TYPE_1)
    }

    /// Sets screen-space ambient occlusion strength (`0.0` = off, clamped to `0.0..=2.0`).
    /// Defaults to `0.0` so headless differential tests match 3DS PICA output.
    pub fn set_ambient_occlusion(&mut self, strength: f32) -> f32 {
        self.ao_strength = if strength.is_finite() {
            strength.clamp(0.0, 2.0)
        } else {
            0.0
        };
        self.ao_strength
    }

    /// Sets directional shadow map resolution (`0` = off, `1024`, `2048`, `4096`, or `8192`).
    /// Clamped to the device's maximum 2D image dimension.
    /// Defaults to `0` so headless differential tests match 3DS PICA output.
    pub fn set_shadow_resolution(&mut self, resolution: u32) -> u32 {
        let max_dim = unsafe {
            self.instance
                .get_physical_device_properties(self.physical_device)
                .limits
                .max_image_dimension2_d
        };
        let requested = match resolution {
            0 => 0,
            1..=1024 => 1024,
            1025..=2048 => 2048,
            2049..=4096 => 4096,
            _ => 8192,
        };
        self.shadow_resolution = if requested == 0 {
            0
        } else {
            requested.min(max_dim)
        };
        self.shadow_resolution
    }

    pub fn supports_ray_tracing(&self) -> bool {
        self.ray_tracing
    }

    pub fn set_ray_traced_shadows(&mut self, enabled: bool) -> bool {
        self.rt_shadows = enabled && self.ray_tracing;
        self.rt_shadows
    }

    /// Forces full-resolution RT shadow tracing instead of half-resolution + bilateral upsampling.
    /// Defaults to `false` (or `true` when `KIU_NATIVE_RT_SHADOW_FULL_RES=1` is set in the environment).
    pub fn set_rt_shadows_full_res(&mut self, full_res: bool) -> bool {
        self.rt_shadows_full_res = full_res;
        self.rt_shadows_full_res
    }

    /// Returns whether full-resolution RT shadow tracing is currently forced.
    pub fn rt_shadows_full_res(&self) -> bool {
        self.rt_shadows_full_res
    }

    pub fn set_ray_traced_reflections(&mut self, strength: f32) -> f32 {
        self.rt_reflections = if self.ray_tracing && strength.is_finite() {
            strength.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.rt_reflections
    }

    pub fn set_motion_blur(&mut self, enabled: bool) -> bool {
        self.motion_blur = enabled;
        if !self.follows_camera() {
            self.prev_camera = None;
        }
        self.motion_blur
    }

    /// Has battle pictures come with motion vectors, for what puts several pictures together. The scenes must
    /// say where their meshes were, or those that move have the motion of what stands still.
    pub fn set_motion_vectors(&mut self, enabled: bool) -> bool {
        self.motion_vectors = enabled;
        if !self.follows_camera() {
            self.prev_camera = None;
        }
        self.motion_vectors
    }

    /// Draws battles smaller and has FSR make them as large as the picture, and gives what it became: it stays off
    /// where the device can't do it. Menus and the bottom screen are drawn as they are. The scenes must say where
    /// their meshes were, as for [`Self::set_motion_vectors`].
    pub fn set_upscaling(&mut self, requested: Upscaling) -> Result<Upscaling, RenderError> {
        let mode = if self.storage_formats { requested } else { Upscaling::Off };
        if mode != self.upscaling {
            self.upscaling = mode;
            if !self.follows_camera() {
                self.prev_camera = None;
            }
            if mode == Upscaling::Off {
                self.fit_targets(false)?;
            }
        }
        Ok(mode)
    }

    pub fn supports_upscaling(&self) -> bool {
        self.storage_formats
    }

    pub fn upscaling(&self) -> Upscaling {
        self.upscaling
    }

    fn follows_camera(&self) -> bool {
        self.motion_blur || self.motion_vectors || self.upscaling != Upscaling::Off
    }

    /// The motion vectors of the last picture, in rows from the top: what to add to a place in the picture, from 0 to
    /// 1 across it, to get to where that was in the picture before. `None` if it has none. For tests and tools, as
    /// it waits for the GPU twice.
    pub fn read_motion_vectors(&mut self) -> Result<Option<Vec<[f32; 2]>>, RenderError> {
        self.finish()?;
        let Some((image, [width, height])) = self.motion_pass.as_ref().and_then(|pass| pass.image()) else {
            return Ok(None);
        };
        let pixels = width as usize * height as usize;
        let mut raw = vec![0u8; pixels * 4];
        let (buffer, memory) = create_host_buffer(
            &self.instance,
            self.physical_device,
            &self.device,
            vk::BufferUsageFlags::TRANSFER_DST,
            &raw,
        )?;
        let copied = unsafe { self.copy_motion_vectors(image, [width, height], buffer, memory, &mut raw) };
        unsafe {
            self.device.destroy_buffer(buffer, None);
            self.device.free_memory(memory, None);
        }
        copied?;
        let half = |low, high| f16_to_f32(u16::from_le_bytes([low, high]));
        let vectors = raw.as_chunks::<4>().0.iter();
        Ok(Some(vectors.map(|&[x0, x1, y0, y1]| [half(x0, x1), half(y0, y1)]).collect()))
    }

    unsafe fn copy_motion_vectors(
        &mut self,
        image: vk::Image,
        [width, height]: [u32; 2],
        buffer: vk::Buffer,
        memory: vk::DeviceMemory,
        out: &mut [u8],
    ) -> Result<(), RenderError> {
        let commands = self.command_buffer;
        self.device.reset_command_buffer(commands, vk::CommandBufferResetFlags::empty())?;
        let once = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        self.device.begin_command_buffer(commands, &once)?;
        let (shown, copied) = (vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
        let read = vk::AccessFlags::TRANSFER_READ;
        let range = pass_util::COLOR_RANGE;
        let to = pass_util::image_barrier(image, shown, copied, vk::AccessFlags::empty(), read, range);
        let back = pass_util::image_barrier(image, copied, shown, read, vk::AccessFlags::empty(), range);
        let all = vk::PipelineStageFlags::ALL_COMMANDS;
        let none = vk::DependencyFlags::empty();
        self.device.cmd_pipeline_barrier(commands, all, all, none, &[], &[], &[to]);
        let region = vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            })
            .image_extent(vk::Extent3D { width, height, depth: 1 });
        self.device.cmd_copy_image_to_buffer(commands, image, copied, buffer, &[region]);
        self.device.cmd_pipeline_barrier(commands, all, all, none, &[], &[], &[back]);
        let_the_cpu_read(&self.device, commands);
        self.device.end_command_buffer(commands)?;
        let buffers = [commands];
        let submit = vk::SubmitInfo::default().command_buffers(&buffers);
        self.device.queue_submit(self.queue, &[submit], vk::Fence::null())?;
        self.device.queue_wait_idle(self.queue)?;
        let size = out.len() as vk::DeviceSize;
        let mapped = self.device.map_memory(memory, 0, size, vk::MemoryMapFlags::empty())?;
        std::ptr::copy_nonoverlapping(mapped.cast::<u8>(), out.as_mut_ptr(), out.len());
        self.device.unmap_memory(memory);
        Ok(())
    }

    pub fn set_chromatic_aberration(&mut self, enabled: bool) -> bool {
        self.chromatic_aberration = enabled;
        self.chromatic_aberration
    }

    pub fn set_film_grain(&mut self, enabled: bool) -> bool {
        self.film_grain = enabled;
        self.film_grain
    }

    pub fn hdr(&self) -> HdrSettings {
        self.hdr
    }

    fn active_hdr(&self) -> bool {
        self.hdr.enabled && !self.in_beside
    }

    fn active_color_format(&self) -> vk::Format {
        if self.active_hdr() {
            HDR_COLOR_FORMAT
        } else {
            COLOR_FORMAT
        }
    }

    /// Enables or updates FP16 HDR rendering on the top screen.
    /// Changing `enabled` recreates the offscreen color targets and format-dependent effect passes live;
    /// luminance/boost adjustments take effect on the next frame with zero rebuilds.
    pub fn set_hdr(&mut self, settings: HdrSettings) -> Result<HdrSettings, RenderError> {
        let sanitized = settings.sanitized();
        if sanitized.enabled == self.hdr.enabled {
            self.hdr = sanitized;
            return Ok(self.hdr);
        }
        let new_format = if sanitized.enabled {
            HDR_COLOR_FORMAT
        } else {
            COLOR_FORMAT
        };
        self.finish()?;
        unsafe {
            self.device.device_wait_idle()?;
            let d_fmt = depth_format(&self.instance, self.physical_device);
            let new_rp = create_scene_pass(
                &self.device,
                new_format,
                d_fmt,
                self.samples,
                self.with_normal,
                self.with_material,
                self.with_depth_store,
            )?;
            let targets = match create_render_targets(
                &self.instance,
                self.physical_device,
                &self.device,
                new_rp,
                new_format,
                self.samples,
                self.with_normal,
                self.with_material,
                self.with_depth_store,
                self.width,
                self.height,
            ) {
                Ok(t) => t,
                Err(err) => {
                    self.device.destroy_render_pass(new_rp, None);
                    return Err(err);
                }
            };
            self.invalidate_image_sets();
            if let Some(mut ao) = self.ao_pass.take() {
                ao.destroy(&self.device);
            }
            if let Some(mut shadow) = self.shadow_pass.take() {
                shadow.destroy(&self.device);
            }
            if let Some(mut rt) = self.rt_pass.take() {
                rt.destroy(&self.device);
            }
            if let Some(mut post) = self.post_pass.take() {
                post.destroy(&self.device);
            }
            if let Some(mut upscaler) = self.upscaler.take() {
                upscaler.destroy(&self.device);
            }
            if let Some(mut tp) = self.translucent_pass.take() {
                tp.destroy(&self.device);
            }
            if let Some(mut sp) = self.surface_pass.take() {
                sp.destroy(&self.device);
            }
            if let Some(scratch) = self.scratch_color.take() {
                destroy_scene_image(&self.device, scratch);
            }
            if let Some(images) = self.filter_images.take() {
                images.destroy(&self.device);
            }
            if self.readback_buffer != vk::Buffer::null() {
                self.device.destroy_buffer(self.readback_buffer, None);
                self.device.free_memory(self.readback_memory, None);
                self.readback_buffer = vk::Buffer::null();
                self.readback_memory = vk::DeviceMemory::null();
            }
            self.device.destroy_framebuffer(self.framebuffer, None);
            if let Some(smooth) = self.smooth.take() {
                smooth.destroy(&self.device);
            }
            if let Some(mat) = self.material_target.take() {
                destroy_scene_image(&self.device, mat);
            }
            if let Some(norm) = self.normal.take() {
                destroy_scene_image(&self.device, norm);
            }
            destroy_scene_image(&self.device, (self.depth_image, self.depth_memory, self.depth_view));
            destroy_scene_image(&self.device, (self.color_image, self.color_memory, self.color_view));
            self.device.destroy_render_pass(self.render_pass, None);

            self.render_pass = new_rp;
            self.color_image = targets.color_image;
            self.color_memory = targets.color_memory;
            self.color_view = targets.color_view;
            self.normal = targets.normal;
            self.material_target = targets.material;
            self.depth_image = targets.depth_image;
            self.depth_memory = targets.depth_memory;
            self.depth_view = targets.depth_view;
            self.framebuffer = targets.framebuffer;
            self.smooth = targets.smooth;
            self.pipelines.clear();
        }
        self.hdr = sanitized;
        Ok(self.hdr)
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.shown[0], self.shown[1])
    }

    /// Resizes the offscreen color/depth attachments, framebuffer, and readback
    /// buffer while preserving pipelines, samplers, descriptors, and resident
    /// meshes/textures.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidDimensions);
        }
        if [width, height] != self.shown {
            self.finish()?;
            self.shown = [width, height];
            if self.readback_buffer != vk::Buffer::null() {
                unsafe {
                    self.device.destroy_buffer(self.readback_buffer, None);
                    self.device.free_memory(self.readback_memory, None);
                }
                self.readback_buffer = vk::Buffer::null();
                self.readback_memory = vk::DeviceMemory::null();
            }
        }
        if self.upscaling != Upscaling::Off {
            // the next scene says how large it is drawn
            return Ok(());
        }
        self.fit_targets(false)
    }

    /// The picture, its view and how large it is: what the scene is drawn to, or what was made of that.
    fn picture(&self) -> (vk::Image, vk::ImageView, [u32; 2]) {
        let upscaled = self.upscaler.as_ref().filter(|_| self.is_upscaled && !self.in_beside);
        match upscaled.and_then(|upscaler| upscaler.output()) {
            Some((image, view)) => (image, view, self.shown),
            None => (self.color_image, self.color_view, [self.width, self.height]),
        }
    }

    /// Makes what a scene is drawn to, for it to be upscaled or not. That changes between a battle and a menu.
    fn fit_targets(&mut self, upscales: bool) -> Result<(), RenderError> {
        let ratio = self.upscaling.ratio();
        let drawn = if upscales { self.upscaling.drawn_size(self.shown) } else { self.shown };
        if upscales != self.is_upscaled {
            self.drop_picture()?;
            if let Some(upscaler) = &mut self.upscaler {
                unsafe { upscaler.drop_targets(&self.device) };
            }
            self.is_upscaled = upscales;
        }
        // never both large and smoothed when the picture is upscaled
        if upscales {
            self.fit_samples(vk::SampleCountFlags::TYPE_1)?;
        }
        self.resize_scene(drawn)?;
        if !upscales {
            self.fit_samples(self.wanted_samples)?;
        }
        // textures as sharp as in a picture drawn at full size
        let bias = if upscales { -ratio.log2() } else { 0.0 };
        if bias != self.upscaled_bias {
            self.free_samplers()?;
            self.upscaled_bias = bias;
        }
        if !upscales {
            return Ok(());
        }
        if self.upscaler.is_none() {
            let hdr = self.active_hdr();
            if let Made::Upscaler(made) = self.ahead.take(Need::Upscaler(hdr), false, &mut self.frame_cpu)? {
                self.upscaler = Some(*made);
            }
        }
        if self.upscaler.as_ref().is_some_and(|upscaler| !upscaler.fits(drawn, self.shown)) {
            self.drop_picture()?;
            if let Some(upscaler) = &mut self.upscaler {
                let (instance, physical_device) = (&self.instance, self.physical_device);
                unsafe { upscaler.ensure_targets(instance, physical_device, &self.device, drawn, self.shown)? };
            }
        }
        Ok(())
    }

    /// Lets go of all that names the picture, which is to be another image.
    fn drop_picture(&mut self) -> Result<(), RenderError> {
        self.finish()?;
        // whoever shows it may still read it
        unsafe { self.device.device_wait_idle()? };
        self.invalidate_image_sets();
        if let Some(images) = self.filter_images.take() {
            unsafe { images.destroy(&self.device) };
        }
        if let Some(post) = &mut self.post_pass {
            unsafe { post.drop_targets(&self.device) };
        }
        Ok(())
    }

    fn resize_scene(&mut self, [width, height]: [u32; 2]) -> Result<(), RenderError> {
        if width == self.width && height == self.height {
            return Ok(());
        }
        self.finish()?;
        if let Some(ao) = &mut self.ao_pass {
            unsafe { ao.drop_targets(&self.device) };
        }
        if let Some(shadow) = &mut self.shadow_pass {
            unsafe { shadow.drop_apply_targets(&self.device) };
        }
        if let Some(rt) = &mut self.rt_pass {
            unsafe { rt.drop_apply_targets(&self.device) };
        }
        if let Some(post) = &mut self.post_pass {
            unsafe { post.drop_targets(&self.device) };
        }
        if let Some(motion) = &mut self.motion_pass {
            unsafe { motion.drop_targets(&self.device) };
        }
        if let Some(tp) = &mut self.translucent_pass {
            unsafe { tp.drop_framebuffer(&self.device) };
        }
        if let Some(surface) = &mut self.surface_pass {
            unsafe { surface.drop_targets(&self.device) };
        }
        let color_format = self.active_color_format();
        let targets = unsafe {
            create_render_targets(
                &self.instance,
                self.physical_device,
                &self.device,
                self.render_pass,
                color_format,
                self.samples,
                self.with_normal,
                self.with_material,
                self.with_depth_store,
                width,
                height,
            )?
        };
        unsafe {
            if let Err(err) = self.device.device_wait_idle() {
                targets.destroy(&self.device);
                return Err(RenderError::Vulkan(err));
            }
        }
        // Picture filters borrow the old color view through framebuffers and descriptors.
        self.invalidate_image_sets();
        unsafe {
            if let Some(scratch) = self.scratch_color.take() {
                destroy_scene_image(&self.device, scratch);
            }
            if let Some(images) = self.filter_images.take() {
                images.destroy(&self.device);
            }
            self.device.destroy_framebuffer(self.framebuffer, None);
            if let Some(smooth) = self.smooth.take() {
                smooth.destroy(&self.device);
            }
            if let Some(mat) = self.material_target.take() {
                destroy_scene_image(&self.device, mat);
            }
            if let Some(norm) = self.normal.take() {
                destroy_scene_image(&self.device, norm);
            }
            self.device.destroy_image_view(self.depth_view, None);
            self.device.destroy_image(self.depth_image, None);
            self.device.free_memory(self.depth_memory, None);
            self.device.destroy_image_view(self.color_view, None);
            self.device.destroy_image(self.color_image, None);
            self.device.free_memory(self.color_memory, None);
        }
        self.color_image = targets.color_image;
        self.color_memory = targets.color_memory;
        self.color_view = targets.color_view;
        self.normal = targets.normal;
        self.material_target = targets.material;
        self.depth_image = targets.depth_image;
        self.depth_memory = targets.depth_memory;
        self.depth_view = targets.depth_view;
        self.framebuffer = targets.framebuffer;
        self.smooth = targets.smooth;
        self.width = width;
        self.height = height;
        Ok(())
    }

    /// The last frame that is done. One under way for a window is the next.
    pub fn last_fence(&self) -> GpuFenceToken {
        self.last_fence
    }

    pub fn uploaded_mesh_count(&self) -> usize {
        self.uploaded_meshes.len()
    }

    pub fn uploaded_texture_count(&self) -> usize {
        self.uploaded_textures.len()
    }

    pub fn descriptor_set_count(&self) -> usize {
        let beside = self.second_work.as_ref();
        self.descriptor_cache.len() + beside.map_or(0, |work| work.descriptor_cache.len())
    }

    pub fn pipeline_count(&self) -> usize {
        self.pipelines.len()
    }

    pub fn sampler_count(&self) -> usize {
        self.samplers.len()
    }

    /// Reclaims all retired resources whose fence token has completed,
    /// destroying matching uploaded GPU meshes, textures, and stale descriptor sets.
    /// Waits for a frame under way, which may use them.
    pub fn reclaim_retired(&mut self, store: &mut ResourceStore) -> usize {
        if self.finish_own().is_err() {
            return 0;
        }
        let reclaimed = store.reclaim_completed(self.last_fence);
        // The picture beside may use what is destroyed here. That is rare, so it is only waited
        // for then.
        let is_uploaded =
            |item: &RetiredResource| !matches!(item, RetiredResource::Material { .. });
        if reclaimed.iter().any(is_uploaded) && self.finish_beside().is_err() {
            return 0;
        }
        let mut destroyed = 0;
        let mut removed_textures = BTreeSet::new();
        for item in reclaimed {
            match item {
                RetiredResource::Mesh { key, version } => {
                    let matches = self
                        .uploaded_meshes
                        .get(&key)
                        .is_some_and(|gpu| gpu.version == version);
                    if matches {
                        if let Some(rt) = &mut self.rt_pass {
                            unsafe { rt.evict_mesh(&self.device, key) };
                        }
                        if let Some(gpu) = self.uploaded_meshes.remove(&key) {
                            gpu.destroy(&self.device);
                            destroyed += 1;
                        }
                    }
                }
                RetiredResource::Texture { key, version } => {
                    let matches = self
                        .uploaded_textures
                        .get(&key)
                        .is_some_and(|gpu| gpu.version == version);
                    if matches {
                        removed_textures.insert(key);
                        if let Some(gpu) = self.uploaded_textures.remove(&key) {
                            gpu.destroy(&self.device);
                            destroyed += 1;
                        }
                    }
                }
                RetiredResource::Material { .. } => {}
            }
        }
        if !removed_textures.is_empty() {
            self.invalidate_descriptor_sets_for(&removed_textures);
        }
        if self.uploaded_meshes.is_empty()
            && self.uploaded_textures.is_empty()
            && self.descriptor_set_count() > 0
            && self.finish_beside().is_ok()
        {
            self.free_sets(|_| true);
        }
        destroyed
    }

    /// Forgets the sets of both pictures that name these textures. Neither may be under way.
    fn invalidate_descriptor_sets_for(&mut self, keys: &BTreeSet<TextureKey>) {
        self.free_sets(|key| {
            key.iter()
                .any(|(reads, _)| matches!(reads, Some(Reads::Texture(key)) if keys.contains(key)))
        });
    }

    /// Forgets the sets that name images of the renderer's own. Those of the picture beside name
    /// other images.
    fn invalidate_image_sets(&mut self) {
        let mut sets = std::mem::take(&mut self.descriptor_cache);
        self.free_sets_of(&mut sets, reads_image);
        self.descriptor_cache = sets;
    }

    fn free_sets(&mut self, is_gone: impl Fn(&DescriptorKey) -> bool) {
        let mut sets = std::mem::take(&mut self.descriptor_cache);
        self.free_sets_of(&mut sets, &is_gone);
        self.descriptor_cache = sets;
        if let Some(mut work) = self.second_work.take() {
            self.free_sets_of(&mut work.descriptor_cache, &is_gone);
            self.second_work = Some(work);
        }
    }

    fn free_sets_of(
        &self,
        sets: &mut BTreeMap<DescriptorKey, vk::DescriptorSet>,
        is_gone: impl Fn(&DescriptorKey) -> bool,
    ) {
        let mut stale = Vec::new();
        sets.retain(|key, set| {
            let goes = is_gone(key);
            if goes {
                stale.push(*set);
            }
            !goes
        });
        if !stale.is_empty() {
            unsafe {
                let _ = self
                    .device
                    .free_descriptor_sets(self.descriptor_pool, &stale);
            }
        }
    }

    /// Renders `eye` of `snapshot` using [`ProjectionMode::VulkanStandard`].
    pub fn render_eye(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        inspection_camera: Option<&InspectionCamera>,
    ) -> Result<RenderedFrame, RenderError> {
        self.render_eye_with_mode(
            store,
            snapshot,
            eye,
            clear_color,
            ProjectionMode::VulkanStandard,
            inspection_camera,
        )
    }

    /// Renders `eye` of `snapshot` offscreen without PCIe/CPU readback, waits for GPU completion
    /// so timestamp queries are immediately available, and returns draw counts.
    pub fn render_eye_headless(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        projection_mode: ProjectionMode,
    ) -> Result<(usize, usize, usize), RenderError> {
        let drawn = self.draw_eye(
            store,
            snapshot,
            eye,
            clear_color,
            projection_mode,
            None,
            Goes::Nowhere,
        )?;
        let fence_before = self.waits.fence;
        self.finish()?;
        let wait_ms = (self.waits.fence - fence_before).as_secs_f64() * 1000.0;
        self.last_cpu_timings.fence_wait_ms += wait_ms;
        self.reclaim_retired(store);
        Ok((drawn.draws_submitted, drawn.draws_skipped, drawn.filter_passes))
    }

    /// Lazily allocates the host-visible readback buffer only when CPU readback is actually requested.
    fn ensure_readback_buffer(&mut self) -> Result<(), RenderError> {
        if self.readback_buffer != vk::Buffer::null() {
            return Ok(());
        }
        let bpp = if self.active_hdr() { 8 } else { 4 };
        let readback_len = (self.shown[0] as usize)
            .checked_mul(self.shown[1] as usize)
            .and_then(|pixels| pixels.checked_mul(bpp))
            .ok_or(RenderError::InvalidDimensions)?;
        let (buf, mem) = create_host_buffer(
            &self.instance,
            self.physical_device,
            &self.device,
            vk::BufferUsageFlags::TRANSFER_DST,
            &vec![0u8; readback_len],
        )?;
        self.readback_buffer = buf;
        self.readback_memory = mem;
        Ok(())
    }

    /// Renders `eye` of `snapshot` into the offscreen target and reads back RGBA8 pixels.
    pub fn render_eye_with_mode(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        projection_mode: ProjectionMode,
        inspection_camera: Option<&InspectionCamera>,
    ) -> Result<RenderedFrame, RenderError> {
        self.ensure_readback_buffer()?;
        let drawn = self.draw_eye(
            store,
            snapshot,
            eye,
            clear_color,
            projection_mode,
            inspection_camera,
            Goes::ToCpu,
        )?;
        let fence_before = self.waits.fence;
        self.finish()?;
        let wait_ms = (self.waits.fence - fence_before).as_secs_f64() * 1000.0;
        self.last_cpu_timings.fence_wait_ms += wait_ms;
        self.reclaim_retired(store);

        let raw = self.read_picture()?;
        let rgba8 = if self.active_hdr() {
            let bytes = |pixel: [f32; 4]| pixel.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
            half_pixels(&raw).flat_map(bytes).collect()
        } else {
            raw
        };

        Ok(RenderedFrame {
            width: self.shown[0],
            height: self.shown[1],
            rgba8,
            draws_submitted: drawn.draws_submitted,
            draws_skipped: drawn.draws_skipped,
            filter_passes: drawn.filter_passes,
            uploaded_meshes: self.uploaded_meshes.len(),
            uploaded_textures: self.uploaded_textures.len(),
            fence: self.last_fence,
        })
    }

    /// Renders `eye` of `snapshot` and reads it back as linear light, where 1.0 is paper white and
    /// more than that is there only with HDR.
    pub fn render_eye_hdr_f32(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        projection_mode: ProjectionMode,
        inspection_camera: Option<&InspectionCamera>,
    ) -> Result<Vec<[f32; 4]>, RenderError> {
        self.ensure_readback_buffer()?;
        let _drawn = self.draw_eye(
            store,
            snapshot,
            eye,
            clear_color,
            projection_mode,
            inspection_camera,
            Goes::ToCpu,
        )?;
        self.finish()?;
        self.reclaim_retired(store);

        let raw = self.read_picture()?;
        let linear = |[r, g, b, a]: [f32; 4]| [srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b), a];
        if self.active_hdr() {
            return Ok(half_pixels(&raw).map(linear).collect());
        }
        let bytes = raw.as_chunks::<4>().0.iter();
        Ok(bytes.map(|pixel| linear(pixel.map(|v| f32::from(v) / 255.0))).collect())
    }

    /// The bytes of the picture that was copied for the CPU, 4 a pixel, or 8 with HDR.
    fn read_picture(&self) -> Result<Vec<u8>, RenderError> {
        let bpp = if self.active_hdr() { 8 } else { 4 };
        let byte_len = (self.shown[0] as usize) * (self.shown[1] as usize) * bpp;
        let mut raw = vec![0u8; byte_len];
        unsafe {
            let ptr = self.device.map_memory(
                self.readback_memory,
                0,
                byte_len as vk::DeviceSize,
                vk::MemoryMapFlags::empty(),
            )? as *const u8;
            std::ptr::copy_nonoverlapping(ptr, raw.as_mut_ptr(), byte_len);
            self.device.unmap_memory(self.readback_memory);
        }
        Ok(raw)
    }

    /// Draws `eye` of `snapshot` and shows it at `place` in the window, stretched to it. The
    /// rest of the window is black. Waits for the frame before, and not for this one.
    #[allow(clippy::too_many_arguments)]
    pub fn present_eye(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        projection_mode: ProjectionMode,
        inspection_camera: Option<&InspectionCamera>,
        place: Place,
    ) -> Result<PresentedFrame, RenderError> {
        let Some(is_checked) = self.window.as_ref().map(|window| window.is_checked()) else {
            return Err(RenderError::NoWindow);
        };
        self.reclaim_retired(store);
        let drawn = self.draw_eye(
            store,
            snapshot,
            eye,
            clear_color,
            projection_mode,
            inspection_camera,
            Goes::ToWindow(place),
        )?;
        let mut picture = None;
        if is_checked && drawn.shown {
            self.finish()?;
            if let Some(window) = &self.window {
                picture = Some(unsafe { window.picture(&self.device)? });
            }
        }
        Ok(PresentedFrame {
            shown: drawn.shown,
            draws_submitted: drawn.draws_submitted,
            draws_skipped: drawn.draws_skipped,
            filter_passes: drawn.filter_passes,
            picture,
        })
    }

    /// Draws `eye` and submits it.
    #[allow(clippy::too_many_arguments)]
    fn draw_eye(
        &mut self,
        store: &ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        projection_mode: ProjectionMode,
        inspection_camera: Option<&InspectionCamera>,
        goes: Goes,
    ) -> Result<DrawnFrame, RenderError> {
        let eye_view = snapshot.eye_view(eye).ok_or(RenderError::MissingEye(eye))?;
        let missing = snapshot.missing_resources(store);
        if !missing.meshes.is_empty() {
            return Err(RenderError::MissingResources(missing));
        }
        for draw in &eye_view.draws {
            if let Some(range) = draw.skin_palette {
                if snapshot.bone_palette(range).is_none() {
                    return Err(RenderError::InvalidBonePaletteRange);
                }
            }
        }
        self.frame_cpu = RendererCpuTimings::default();
        let fence_before = self.waits.fence;
        self.finish_own()?;
        self.frame_cpu.fence_wait_ms += (self.waits.fence - fence_before).as_secs_f64() * 1000.0;
        // Menus are read, and lay their words out for the pixels there are.
        let upscales = self.upscaling != Upscaling::Off
            && !self.in_beside
            && !snapshot.is_menu
            && eye_view.overlays.iter().all(|batch| batch.after.is_none());
        if !self.in_beside {
            self.fit_targets(upscales)?;
        }
        let (picture_image, picture_view, picture_size) = self.picture();

        // Upload missing or bumped-version meshes.
        let uploading = std::time::Instant::now();
        let mut meshes_uploaded = 0u32;
        for &mesh_key in &snapshot.required_meshes {
            let mesh = store
                .mesh(mesh_key)
                .expect("checked missing.meshes is empty");
            let needs_upload = self
                .uploaded_meshes
                .get(&mesh_key)
                .is_none_or(|gpu| gpu.version != mesh.version());
            if needs_upload {
                meshes_uploaded += 1;
                let vb_bytes = shader::pack_skinned_vertices_le(mesh);
                let ib_bytes = mesh.pack_triangle_indices_le();
                let vertex_count = mesh.positions().len() as u32;
                let index_count = (ib_bytes.len() / 4) as u32;
                let mut vb_usage = vk::BufferUsageFlags::VERTEX_BUFFER;
                let mut ib_usage = vk::BufferUsageFlags::INDEX_BUFFER;
                if self.ray_tracing {
                    let rt_flags = vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                        | vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR;
                    vb_usage |= rt_flags | vk::BufferUsageFlags::STORAGE_BUFFER;
                    ib_usage |= rt_flags;
                }
                let (vertex_buffer, vertex_memory) = create_host_buffer(
                    &self.instance,
                    self.physical_device,
                    &self.device,
                    vb_usage,
                    &vb_bytes,
                )?;
                let (index_buffer, index_memory) = match create_host_buffer(
                    &self.instance,
                    self.physical_device,
                    &self.device,
                    ib_usage,
                    &ib_bytes,
                ) {
                    Ok(pair) => pair,
                    Err(err) => {
                        unsafe {
                            self.device.destroy_buffer(vertex_buffer, None);
                            self.device.free_memory(vertex_memory, None);
                        }
                        return Err(err);
                    }
                };
                if let Some(old) = self.uploaded_meshes.insert(
                    mesh_key,
                    GpuMesh {
                        version: mesh.version(),
                        vertex_buffer,
                        vertex_memory,
                        vertex_count,
                        index_buffer,
                        index_memory,
                        index_count,
                    },
                ) {
                    self.finish_beside()?;
                    if let Some(rt) = &mut self.rt_pass {
                        unsafe { rt.evict_mesh(&self.device, mesh_key) };
                    }
                    old.destroy(&self.device);
                }
            }
        }

        // Upload missing or bumped-version textures across all texture units.
        let mut needed_textures = BTreeSet::new();
        for &mat_key in &snapshot.required_materials {
            if let Some(mat) = store.material(mat_key) {
                if let Some(tex_key) = mat.albedo_texture {
                    if store.texture(tex_key).is_some() {
                        needed_textures.insert(tex_key);
                    }
                }
                for unit in mat.texture_units.iter().flatten() {
                    if let Some(tex_key) = unit.texture {
                        if store.texture(tex_key).is_some() {
                            needed_textures.insert(tex_key);
                        }
                    }
                }
            }
        }
        let resident = |key: &TextureKey| store.texture(*key).is_some();
        needed_textures.extend(snapshot.picture_textures().filter(resident));
        let mut replaced_textures = BTreeSet::new();
        let mut to_upload = Vec::new();
        let mut staging_bytes = 0usize;
        for tex_key in needed_textures {
            let tex = store.texture(tex_key).expect("checked texture is resident");
            let needs_upload = self
                .uploaded_textures
                .get(&tex_key)
                .is_none_or(|gpu| gpu.version != tex.version());
            if needs_upload {
                let smaller = match tex.mip_levels() {
                    [image] if tex.cube_faces().is_empty() && tex.format().bytes_per_pixel() == 4 => {
                        mips::smaller(tex.width(), tex.height(), image)
                    }
                    _ => Vec::new(),
                };
                let bytes: usize = [tex.mip_levels(), &smaller]
                    .into_iter()
                    .chain(tex.cube_faces().iter().map(Vec::as_slice))
                    .flat_map(|levels| levels.iter())
                    .map(Vec::len)
                    .sum();
                staging_bytes = staging_bytes.next_multiple_of(4) + bytes;
                to_upload.push((tex_key, tex, smaller));
            }
        }
        struct PendingTextureUpload {
            key: TextureKey,
            image: vk::Image,
            levels: u32,
            count: u32,
            regions: Vec<vk::BufferImageCopy>,
        }
        let mut pending_uploads = Vec::with_capacity(to_upload.len());
        if !to_upload.is_empty() {
            self.ensure_staging_buffer(staging_bytes)?;
            let mapped = unsafe {
                self.device.map_memory(
                    self.staging_memory,
                    0,
                    staging_bytes as vk::DeviceSize,
                    vk::MemoryMapFlags::empty(),
                )? as *mut u8
            };
            let mut offset = 0usize;
            let mut stage_err = None;
            for (tex_key, tex, smaller) in to_upload {
                offset = offset.next_multiple_of(4);
                let faces = tex.cube_faces().iter().map(|face| face.iter().collect());
                let first = tex.mip_levels().iter().chain(&smaller).collect();
                let layers: Vec<Vec<&Vec<u8>>> = [first].into_iter().chain(faces).collect();
                let count = layers.len() as u32;
                let levels = layers[0].len() as u32;
                let mut regions = Vec::with_capacity((count * levels) as usize);
                for (layer, images) in layers.iter().enumerate() {
                    for (level, image_bytes) in images.iter().enumerate() {
                        regions.push(
                            vk::BufferImageCopy::default()
                                .buffer_offset(offset as vk::DeviceSize)
                                .image_subresource(vk::ImageSubresourceLayers {
                                    aspect_mask: vk::ImageAspectFlags::COLOR,
                                    mip_level: level as u32,
                                    base_array_layer: layer as u32,
                                    layer_count: 1,
                                })
                                .image_extent(vk::Extent3D {
                                    width: (tex.width() >> level).max(1),
                                    height: (tex.height() >> level).max(1),
                                    depth: 1,
                                }),
                        );
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                image_bytes.as_ptr(),
                                mapped.add(offset),
                                image_bytes.len(),
                            );
                        }
                        offset += image_bytes.len();
                    }
                }
                let created = unsafe {
                    create_image_and_view(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        tex.width(),
                        tex.height(),
                        count,
                        levels,
                        COLOR_FORMAT,
                        vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
                        vk::ImageAspectFlags::COLOR,
                    )
                };
                match created {
                    Ok((image, memory, view)) => {
                        let gpu_tex = GpuTexture {
                            version: tex.version(),
                            image,
                            memory,
                            view,
                            cube: count == 6,
                        };
                        pending_uploads.push(PendingTextureUpload {
                            key: tex_key,
                            image,
                            levels,
                            count,
                            regions,
                        });
                        if let Some(old) = self.uploaded_textures.insert(tex_key, gpu_tex) {
                            if let Err(err) = self.finish_beside() {
                                old.destroy(&self.device);
                                replaced_textures.insert(tex_key);
                                stage_err = Some(err);
                                break;
                            }
                            old.destroy(&self.device);
                            replaced_textures.insert(tex_key);
                        }
                    }
                    Err(err) => {
                        stage_err = Some(err);
                        break;
                    }
                }
            }
            unsafe {
                self.device.unmap_memory(self.staging_memory);
            }
            if let Some(err) = stage_err {
                for upload in pending_uploads {
                    if let Some(gpu) = self.uploaded_textures.remove(&upload.key) {
                        gpu.destroy(&self.device);
                    }
                }
                if !replaced_textures.is_empty() {
                    self.invalidate_descriptor_sets_for(&replaced_textures);
                    self.replaced_textures.append(&mut replaced_textures);
                }
                return Err(err);
            }
        }
        if !replaced_textures.is_empty() {
            self.invalidate_descriptor_sets_for(&replaced_textures);
            self.replaced_textures.append(&mut replaced_textures);
        }
        let textures_uploaded = pending_uploads.len() as u32;
        let upload_elapsed = uploading.elapsed();
        self.waits.upload += upload_elapsed;
        self.frame_cpu.resource_upload_ms = upload_elapsed.as_secs_f64() * 1000.0;
        self.frame_cpu.meshes_uploaded = meshes_uploaded;
        self.frame_cpu.textures_uploaded = textures_uploaded;
        let scene_prep_start = std::time::Instant::now();

        let (active_camera, active_mode) = match inspection_camera {
            Some(cam) => (
                cam.as_camera_sample(snapshot.shot, snapshot.tick),
                ProjectionMode::VulkanStandard,
            ),
            None => (eye_view.camera, projection_mode),
        };
        let to_vulkan = |projection: &[f32; 16]| match active_mode {
            ProjectionMode::VulkanStandard => *projection,
            ProjectionMode::PicaPivoted => shader::pica_projection_to_vulkan_upright(projection),
        };
        let mut proj_row_major = to_vulkan(&active_camera.projection);
        if inspection_camera.is_some() {
            // InspectionCamera uses +Y up; Vulkan NDC uses +Y down. Flipping row 1
            // makes the output both upright and front-face winding consistent.
            for v in &mut proj_row_major[4..8] {
                *v = -*v;
            }
        }
        // An upscaled scene is drawn a part of a pixel aside, another one each time.
        let jitter = self.upscaler.as_ref().filter(|_| upscales).map(|upscaler| upscaler.jitter());
        let aside = jitter.map_or([0.0; 2], |[x, y]| [2.0 * x / self.width as f32, 2.0 * y / self.height as f32]);
        let to_drawn = |projection: &[f32; 16]| match jitter {
            Some(_) => fsr::shifted(projection, aside),
            None => *projection,
        };
        let proj_col_major = shader::transpose_4x4(&to_drawn(&proj_row_major));
        // The Idols menu renders a real 3D perspective figure (`Role::Idol`, plus one
        // `Wpn*` idol in `us/doll/124.zrc` paired with the `MenColViewerUp0000` backdrop)
        // behind flat menu UI panels, often in a separate layer viewport from the first
        // draw in the snapshot. Enable world effects on the Idol using its own camera.
        let idol_camera = (snapshot.is_menu && !self.in_beside)
            .then(|| {
                let is_idols_viewer = (0..eye_view.draws.len()).any(|place| {
                    eye_view.surface(place).model == Some(StableId::model("MenColViewerUp0000"))
                });
                eye_view.draws.iter().enumerate().find_map(|(place, draw)| {
                    let role = eye_view.surface(place).role.value;
                    let is_idol = role == Role::Idol || (is_idols_viewer && role.is_figure());
                    if !is_idol {
                        return None;
                    }
                    let own = snapshot
                        .environment(draw.environment)
                        .and_then(|e| e.camera.as_ref())
                        .filter(|_| inspection_camera.is_none());
                    let projection = own.map_or(active_camera.projection, |c| c.projection);
                    if kiu_engine::ui::is_flat(&projection) {
                        return None;
                    }
                    let view = own.map_or(active_camera.view, |c| c.view);
                    Some((view, projection))
                })
            })
            .flatten();
        let idol_menu = idol_camera.is_some();
        let world_effects = !snapshot.is_menu || idol_menu;
        let (effects_view, effects_proj_row_major, effects_proj_col_major) = match idol_camera {
            Some((view, projection)) => {
                let mut row = to_vulkan(&projection);
                if inspection_camera.is_some() {
                    for v in &mut row[4..8] {
                        *v = -*v;
                    }
                }
                (view, row, shader::transpose_4x4(&to_drawn(&row)))
            }
            None => (active_camera.view, proj_row_major, proj_col_major),
        };

        let camera_before = self.prev_camera.filter(|before| {
            before.generation == snapshot.scene_generation && before.shot == snapshot.shot && before.eye == eye
        });
        let wants_motion = (self.motion_vectors || upscales) && !self.in_beside && !snapshot.is_menu;
        // the draws that are not where they were, with the place of their bones then
        let mut moved = Vec::<(usize, u32)>::new();

        // Assemble per-frame bone SSBO (f64 view*model) and material SSBO.
        let mut frame_bones: Vec<[f32; 16]> = Vec::new();
        let mut material_bytes =
            Vec::with_capacity(eye_view.draws.len().max(1) * shader::GPU_MATERIAL_BYTES);
        let mut planned: Vec<Planned> = Vec::with_capacity(eye_view.draws.len());
        let mut quad_bytes = Vec::new();
        let mut items = Vec::with_capacity(eye_view.draws.len() + eye_view.effects.len());
        let suppress_ground_shadows =
            (self.shadow_resolution > 0 || (self.rt_shadows && self.ray_tracing))
                && !snapshot.is_menu;
        let encode_rt_meta = (self.rt_shadows || self.rt_reflections > 0.0)
            && self.ray_tracing
            && world_effects;
        let active_samples = if self.in_beside {
            vk::SampleCountFlags::TYPE_1
        } else {
            self.samples
        };
        let scene_pass = if self.in_beside {
            TargetPass::Beside
        } else {
            TargetPass::Scene
        };
        if !self.in_beside {
            let [need_normal, need_material, need_depth_store] = self.wanted_attachments();
            self.ensure_scene_attachments(need_normal, need_material, need_depth_store)?;
        }
        // Without blending of its own, the normals' attachment cannot be written alone.
        let effects_read_depth = (encode_rt_meta
            || self.shadow_resolution > 0
            || self.ao_strength > 0.0)
            && !snapshot.is_menu
            && self.independent_blend;
        // each see-through floor's draw and its material for the surface pass
        let mut floors: Vec<(usize, [u8; shader::GPU_MATERIAL_BYTES])> = Vec::new();
        for place in 0..=eye_view.draws.len() {
            let effects = eye_view.effects.iter();
            items.extend(
                effects
                    .filter(|effect| effect.after == place)
                    .filter(|effect| {
                        !(suppress_ground_shadows
                            && matches!(effect.effect, kiu_engine::effect::Effect::Ground(_)))
                    })
                    .map(Drawn::Effect),
            );
            // the words of a menu's layer come after its models
            let flat = eye_view.overlays.iter();
            items.extend(
                flat.filter(|batch| batch.after == Some(place))
                    .map(Drawn::Flat),
            );
            let draw = eye_view.draws.get(place);
            items.extend(draw.map(|draw| Drawn::Mesh(draw, eye_view.surface(place))));
        }

        // The words on screen are put together again for the size of this picture.
        let is_uploaded = |key| self.uploaded_textures.get(&key).is_some_and(|t| !t.cube);
        let words = ui::Wanted::of(
            eye_view.overlays.iter(),
            picture_size,
            is_uploaded,
        );

        // A blended draw that would add a texture it cannot sample is left out. An opaque one stays
        // and hides what is behind it.
        let mut frame_tables = FrameTables::default();
        let mut draws_flat = 0u32;
        for item in &items {
            let (material, environment, pass_kind) = match item {
                Drawn::Mesh(draw, _) => (draw.material, draw.environment, draw.pass_kind),
                Drawn::Effect(batch) => (
                    Some(batch.material),
                    batch.environment,
                    RenderPassKind::Translucent,
                ),
                Drawn::Flat(batch) => {
                    draws_flat += 1;
                    let texture = batch.texture;
                    let there = |key| self.uploaded_textures.get(&key).is_some_and(|t| !t.cube);
                    if !texture.is_none_or(there) {
                        continue;
                    }
                    let target = [self.width, self.height];
                    let reading = ui::Reading::of(batch, target, &words, store);
                    let shape = pack_flat(&mut quad_bytes, batch, &reading, target);
                    let context = shader::DrawContext {
                        has_tex: [texture.is_some(), false, false],
                        smoothing: reading.smoothing,
                        ..shader::DrawContext::default()
                    };
                    let material = &batch.material;
                    let packed = shader::pack_gpu_material_le(Some(material), &context);
                    material_bytes.extend_from_slice(&packed);
                    let smooths = reading.smoothing != ui::Smoothing::Sampler;
                    let flat_ok = (self.in_beside || (!self.with_normal && !self.with_material))
                        && can_use_flat2d(material);
                    let path = match (flat_ok, smooths) {
                        (true, false) => shader::ShaderPath::Flat2D,
                        (true, true) => shader::ShaderPath::Flat2DSmooth,
                        (false, false) => shader::ShaderPath::Full,
                        (false, true) => shader::ShaderPath::FullSmooth,
                    };
                    planned.push(Planned {
                        pipeline: PipelineKey {
                            cull: CullMode::None,
                            depth_test: None,
                            depth_write: false,
                            stencil: None,
                            color_write: batch.writes,
                            blend: material.blend,
                            pass: scene_pass,
                            path,
                            alpha: shader::alpha_test_mode(Some(material), 1),
                        },
                        descriptors: [(reading.reads, reading.sampler), ui::UNUSED, ui::UNUSED],
                        blend_constant: material.blend_constant,
                        bone_offset: frame_bones.len() as u32,
                        projection: IDENTITY,
                        clip: batch.clip_in([self.width, self.height]),
                        shape,
                        casts_shadow: false,
                        visible_to_rays: false,
                        is_menu_ui: true,
                    });
                    frame_bones.push(IDENTITY);
                    continue;
                }
            };
            let mat = material.and_then(|k| store.material(k));
            if mat.is_none() && matches!(item, Drawn::Effect(_)) {
                continue;
            }
            let environment = snapshot.environment(environment);
            // an inspection camera looks at all of it
            let own = environment.and_then(|e| e.camera.as_ref());
            let own = own.filter(|_| inspection_camera.is_none());
            let view = own.map_or(active_camera.view, |camera| camera.view);
            // Scripted menus lay their pages out from meshes seen without perspective. Models have some.
            let camera = own.map_or(&active_camera.projection, |camera| &camera.projection);
            let is_page = snapshot.is_menu && kiu_engine::ui::is_flat(camera);
            let projection = own.map_or(proj_col_major, |camera| {
                shader::transpose_4x4(&to_drawn(&to_vulkan(&camera.projection)))
            });
            let has_unit = |m: &MaterialResource| {
                std::array::from_fn(|number| {
                    m.texture_units[number].is_some_and(|unit| {
                        let texture = unit
                            .texture
                            .and_then(|key| self.uploaded_textures.get(&key));
                        let projected = environment.is_some_and(|e| {
                            [e.projector, e.second_projector][number.min(1)].is_some()
                        });
                        texture.is_some_and(|t| t.cube == unit.cube)
                            && (unit.mapping != Mapping::Projected || projected)
                    })
                })
            };
            if mat.is_some_and(|m| {
                m.blend.enabled && shader::lacks_texture(m, has_unit(m), environment.is_some())
            }) {
                continue;
            }
            let bone_offset = frame_bones.len() as u32;
            let shape = match item {
                Drawn::Flat(_) => continue,
                Drawn::Mesh(draw, _) => Shape::Mesh(draw.key.mesh),
                Drawn::Effect(batch) => {
                    let first = quad_bytes.len() as u32 / shader::SKINNED_VERTEX_STRIDE;
                    for quad in batch.effect.quads(&view) {
                        for corner in QUAD.map(|i| quad[i]) {
                            let uvs = [corner.uv; 3];
                            let (place, color) = (corner.position, corner.color);
                            shader::pack_vertex_le(&mut quad_bytes, place, uvs, color);
                        }
                    }
                    let end = quad_bytes.len() as u32 / shader::SKINNED_VERTEX_STRIDE;
                    Shape::Vertices {
                        first,
                        count: end - first,
                    }
                }
            };
            let skin_palette = match item {
                Drawn::Mesh(draw, _) => draw.skin_palette,
                _ => None,
            };
            if let Some(range) = skin_palette {
                let palette = snapshot
                    .bone_palette(range)
                    .ok_or(RenderError::InvalidBonePaletteRange)?;
                for bone in palette {
                    frame_bones.push(shader::compose_view_model_f64_col_major(
                        &view,
                        Some(bone),
                    ));
                }
            } else {
                let model = match item {
                    Drawn::Mesh(draw, _) => {
                        let mesh_cpu = store
                            .mesh(draw.key.mesh)
                            .expect("checked missing.meshes is empty");
                        match mesh_cpu.coordinate_space() {
                            CoordinateSpace::Local => Some(&draw.transform),
                            CoordinateSpace::World => None,
                        }
                    }
                    _ => None,
                };
                frame_bones.push(shader::compose_view_model_f64_col_major(&view, model));
            }
            let before_offset = match (item, camera_before.filter(|_| wants_motion)) {
                (Drawn::Mesh(draw, _), Some(camera)) => {
                    // no draw with a camera of its own is known in battle; this takes it to stand still
                    let (view, projection) = own.map_or((camera.view, camera.projection_row_major), |own| {
                        (own.view, to_vulkan(&own.projection))
                    });
                    let in_world = store
                        .mesh(draw.key.mesh)
                        .is_some_and(|mesh| mesh.coordinate_space() == CoordinateSpace::World);
                    before_bones(snapshot, draw, camera.tick, in_world, own.is_some()).map(|bones| {
                        let offset = frame_bones.len() as u32;
                        // aside as the scene is, so that what stands still has not moved
                        let projection = to_drawn(&projection);
                        frame_bones.extend(
                            bones.iter().map(|bone| shader::compose_mvp_col_major(&projection, &view, Some(bone))),
                        );
                        offset
                    })
                }
                _ => None,
            };

            let unused = (None, ([WrapMode::Repeat; 2], TextureFilter::default(), false));
            let mut desc_key: DescriptorKey = match mat {
                Some(m) if m.tev.is_some() => std::array::from_fn(|u| match m.texture_units[u] {
                    Some(b) => {
                        let key = b.texture.filter(|k| self.uploaded_textures.contains_key(k));
                        let mask = !is_page
                            && u == 1
                            && m.blend.enabled
                            && m.blend.src_color == BlendFactor::SrcAlpha
                            && m.tev.as_ref().is_some_and(|tev| opacity_mask(&tev.stages[0].alpha, b.filter));
                        let sampler = if mask {
                            (b.wrap, mask_filter(b.filter, self.height), false)
                        } else {
                            (b.wrap, b.filter, !is_page)
                        };
                        (key.map(Reads::Texture), sampler)
                    }
                    None => unused,
                }),
                Some(m) => {
                    let key = m
                        .albedo_texture
                        .filter(|k| self.uploaded_textures.contains_key(k));
                    let key = key.map(Reads::Texture);
                    [
                        (key, (m.wrap, TextureFilter::default(), !is_page)),
                        unused,
                        unused,
                    ]
                }
                None => [unused; 3],
            };
            if active_samples != vk::SampleCountFlags::TYPE_1
                && !is_page
                && mat.is_some_and(shader::has_visible_cut)
            {
                let filter = &mut desc_key[0].1 .1;
                *filter = filter_for_cut(*filter);
            }
            for (reads, (_, filter, _)) in &mut desc_key {
                if let Some(Reads::Texture(key)) = reads {
                    let levels = store
                        .texture(*key)
                        .map_or(0, |texture| texture.finer_levels());
                    *filter = ui::with_finer(*filter, levels);
                }
            }
            let has_tex = match mat {
                Some(m) if m.tev.is_some() => has_unit(m),
                _ => desc_key.map(|(t, _)| t.is_some()),
            };
            let mut places = [0; TABLES.len()];
            for (place, lookup) in places.iter_mut().zip(
                environment
                    .iter()
                    .filter_map(|e| e.light.as_ref())
                    .flat_map(|l| &l.lookups),
            ) {
                let Some(lookup) = lookup else { continue };
                *place = frame_tables.place(lookup.table.0.as_slice());
            }
            let mut distance_tables = [0; MOST_SOURCES];
            let light = environment.and_then(|e| e.light.as_ref());
            let sources = light.iter().flat_map(|l| &l.sources);
            for (place, source) in distance_tables.iter_mut().zip(sources) {
                let Some(a) = &source.attenuation else {
                    continue;
                };
                *place = frame_tables.place(a.table.0.as_slice());
            }
            let mesh_has_colors = match item {
                Drawn::Mesh(draw, _) => store
                    .mesh(draw.key.mesh)
                    .is_some_and(|mesh| mesh.colors().is_some()),
                _ => true,
            };
            let is_depth_only = pass_kind == RenderPassKind::DepthOnly;
            let surface = match item {
                Drawn::Mesh(_, surface) => *surface,
                Drawn::Effect(batch) => batch.surface,
                Drawn::Flat(_) => Surface::UNKNOWN,
            };
            let is_idol_draw = matches!(
                item,
                Drawn::Mesh(_, s) if s.role.value.is_figure() || s.role.value == Role::Effect
            ) && !is_page;
            let is_effects_subject = !idol_menu || is_idol_draw;
            let is_opaque_surface =
                surface.receives_shadow.value == Receiver::Solid && is_effects_subject;
            let is_floor = effects_read_depth && surface.receives_shadow.value == Receiver::Floor;
            let surface_data = (encode_rt_meta && (is_opaque_surface || is_floor)).then(|| {
                let is_wanted = self.rt_reflections > 0.0;
                SurfaceClassification {
                    reflectivity: if is_wanted { surface.reflectivity.value } else { 0.0 },
                    is_skinned: surface.is_skinned(),
                    is_transparent_floor: is_floor,
                }
            });
            let smoothing = match mat.filter(|_| is_page) {
                Some(mat) => ui::page_smoothing(mat, [self.width, self.height], store),
                None => Default::default(),
            };
            let context = shader::DrawContext {
                samples: active_samples.as_raw(),
                has_tex,
                smoothing,
                environment,
                view,
                mesh_has_colors,
                tables: places,
                distance_tables,
                fog_table: environment
                    .and_then(|e| e.fog.as_ref())
                    .map_or(0, |fog| frame_tables.place(fog.table.0.as_slice())),
                filter_lut_offset: None,
                surface: surface_data.filter(|_| is_opaque_surface),
            };
            material_bytes.extend_from_slice(&shader::pack_gpu_material_le(mat, &context));
            if let Some(mat) = mat.filter(|_| is_floor) {
                let least = match mat.alpha_test {
                    Some((CompareOp::Greater | CompareOp::GreaterEqual, cut)) => {
                        cut.max(surface::LEAST_ALPHA)
                    }
                    _ => surface::LEAST_ALPHA,
                };
                let mut solid = mat.clone();
                solid.alpha_test = Some((CompareOp::GreaterEqual, least));
                let context = shader::DrawContext {
                    samples: 1,
                    surface: surface_data,
                    ..context
                };
                floors.push((planned.len(), shader::pack_gpu_material_le(Some(&solid), &context)));
            }

            let smooths = smoothing != ui::Smoothing::Sampler;
            let has_light = light.is_some_and(|l| !l.sources.is_empty());
            // Keep the Idols studio backdrop (`Role::Menu`, unlit) from populating depth so
            // screen-space RT shadows, shadow maps, and AO only shade the 3D Idol itself.
            let suppress_backdrop_depth = idol_menu
                && !is_idol_draw
                && !has_light
                && matches!(item, Drawn::Mesh(_, s) if s.role.value == Role::Menu);
            let path = if smooths {
                shader::ShaderPath::FullSmooth
            } else if can_use_scene_unlit(mat, has_tex, has_light, smooths) {
                shader::ShaderPath::SceneUnlit
            } else {
                shader::ShaderPath::Full
            };
            let alpha = shader::alpha_test_mode(mat, active_samples.as_raw());
            let (pipe_key, blend_const) = match mat {
                Some(m) => {
                    let blend = if is_depth_only {
                        BlendState::OPAQUE
                    } else {
                        m.blend
                    };
                    (
                        PipelineKey {
                            cull: m.cull_mode,
                            depth_test: m.depth_test,
                            depth_write: m.depth_write && !suppress_backdrop_depth,
                            stencil: m.stencil,
                            color_write: [!is_depth_only; 4],
                            blend,
                            pass: scene_pass,
                            path,
                            alpha,
                        },
                        m.blend_constant,
                    )
                }
                None => {
                    let is_trans = pass_kind == RenderPassKind::Translucent;
                    (
                        PipelineKey {
                            cull: CullMode::None,
                            depth_test: Some(CompareOp::LessEqual),
                            depth_write: !is_trans && !suppress_backdrop_depth,
                            stencil: None,
                            color_write: [!is_depth_only; 4],
                            blend: if is_trans {
                                BlendState::ALPHA_BLEND
                            } else {
                                BlendState::OPAQUE
                            },
                            pass: scene_pass,
                            path,
                            alpha: shader::AlphaTestMode::Opaque,
                        },
                        [0.0; 4],
                    )
                }
            };
            if let Some(offset) = before_offset.filter(|_| pipe_key.depth_write) {
                moved.push((planned.len(), offset));
            }
            planned.push(Planned {
                pipeline: pipe_key,
                descriptors: desc_key,
                blend_constant: blend_const,
                bone_offset,
                projection,
                clip: own
                    .and_then(|camera| camera.clip)
                    .map(|part| share_in(part, [self.width, self.height])),
                shape,
                casts_shadow: surface.casts_shadow.value && is_effects_subject,
                visible_to_rays: surface.visible_to_rays.value && is_effects_subject,
                is_menu_ui: is_page
                    || (idol_menu
                        && matches!(item, Drawn::Mesh(_, s) if s.role.value == Role::Menu)),
            });
        }
        let scene_draws = planned.len();

        // The filter's passes are quads over all of their target, whose bone does nothing.
        // One that reads a texture there is not is left out.
        let passes = eye_view.filter.iter().flat_map(|filter| filter.passes());
        let passes: Vec<_> = passes
            .filter(|pass| {
                pass.sources.iter().flatten().all(|source| match source {
                    Image::Texture(key) => self.uploaded_textures.get(key).is_some_and(|t| !t.cube),
                    _ => true,
                })
            })
            .collect();
        // The flare is one more pass, whose quads are only where its sprites are.
        // So is each overlay. One whose texture is not there is left out too.
        let is_there = |key| self.uploaded_textures.get(&key).is_some_and(|t| !t.cube);
        let over = |texture: Option<TextureKey>, material: &MaterialResource| FilterPass {
            target: Image::Picture,
            sources: [texture.map(Image::Texture), None, None],
            corners: [[[0.0; 2]; 3]; 4],
            material: material.clone(),
        };
        let flare = eye_view.flare.as_ref();
        let flare = flare.filter(|flare| is_there(flare.texture));
        let flare_pass = flare.map(|flare| over(Some(flare.texture), &flare.material));
        let overlays = eye_view.overlays.iter();
        let overlays: Vec<_> = overlays
            .filter(|batch| batch.after.is_none())
            .filter(|batch| batch.texture.is_none_or(is_there))
            .map(|batch| (batch, over(batch.texture, &batch.material)))
            .collect();
        let filter_passes = passes.len();
        let whole = |pass: &FilterPass| {
            let places = [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]];
            vec![std::array::from_fn(|i| {
                (places[i], pass.corners[i], [1.0; 4])
            })]
        };
        let mut passes: Vec<ScreenPass> = passes
            .into_iter()
            .map(|pass| (pass, whole(pass), None))
            .collect();
        if let Some((flare, pass)) = flare.zip(flare_pass.as_ref()) {
            let aspect = picture_size[0] as f32 / picture_size[1] as f32;
            let quads = flare.quads(&active_camera.view, &proj_row_major, aspect);
            let quads = quads
                .into_iter()
                .map(|quad| quad.map(|(place, uv)| (place, [uv; 3], [1.0; 4])));
            passes.push((pass, quads.collect(), None));
        }
        let scene_filter_end = passes.len();
        let target = picture_size;
        for (batch, pass) in &overlays {
            let reading = ui::Reading::of(batch, target, &words, store);
            let quads = batch
                .quads
                .iter()
                .map(|quad| flat_corners(quad, batch, &reading, target));
            passes.push((pass, quads.collect(), Some((*batch, reading))));
        }
        let filter_bone = frame_bones.len() as u32;
        if !passes.is_empty() || !words.images.is_empty() {
            frame_bones.push(IDENTITY);
        }
        let pure_filter_refs: Vec<&FilterPass> =
            passes[..filter_passes].iter().map(|(p, ..)| *p).collect();
        let fused_bloom = filter::detect_fused_bloom(&pure_filter_refs);
        let fused_lut_entries = fused_bloom.as_ref().map(|fb| fb.lut_entries.clone());
        let fused_lut_offset = fused_lut_entries
            .as_deref()
            .map(|entries| frame_tables.place(entries));
        let mut filter_inplace = Vec::with_capacity(passes.len());
        let mut filter_overwrite = Vec::with_capacity(passes.len());
        for (pass_idx, (pass, quads, limits)) in passes.iter().enumerate() {
            let is_fused_skip = fused_bloom.is_some() && pass_idx == 0;
            let is_fused_final = fused_bloom
                .as_ref()
                .is_some_and(|fb| pass_idx == fb.final_pass_idx);
            let is_inplace = !is_fused_skip
                && !is_fused_final
                && pass_idx < filter_passes
                && limits.is_none()
                && quads.len() == 1
                && filter::is_inplace_picture_pass(pass);
            let skip_quad_draw = is_fused_skip || is_fused_final || is_inplace;
            let writes = limits.as_ref().map_or([true; 4], |(batch, _)| batch.writes);
            let clipped = limits.as_ref().is_some_and(|(batch, _)| batch.clip.is_some());
            let is_overwrite = pass_idx < filter_passes
                && quads.len() == 1
                && filter::pass_overwrites_target(pass, clipped, writes);
            filter_inplace.push(is_inplace);
            filter_overwrite.push(is_overwrite);

            let first = quad_bytes.len() as u32 / shader::SKINNED_VERTEX_STRIDE;
            if !skip_quad_draw {
                for quad in quads {
                    for ([x, y], uvs, color) in QUAD.map(|i| quad[i]) {
                        shader::pack_vertex_le(&mut quad_bytes, [x, y, 0.0], uvs, color);
                    }
                }
            }
            let apply_lut_to_t0 = fused_lut_offset.filter(|_| {
                pass_idx > 0
                    && pass_idx < filter_passes
                    && pass.sources == [Some(Image::Picture), None, None]
            });
            let context = shader::DrawContext {
                has_tex: pass.sources.map(|source| source.is_some()),
                smoothing: limits
                    .as_ref()
                    .map_or(Default::default(), |(_, reading)| reading.smoothing),
                filter_lut_offset: apply_lut_to_t0,
                ..shader::DrawContext::default()
            };
            let material = &pass.material;
            material_bytes
                .extend_from_slice(&shader::pack_gpu_material_le(Some(material), &context));
            let smooths = context.smoothing != ui::Smoothing::Sampler;
            let flat_ok = can_use_flat2d(material);
            let path = match (flat_ok, smooths) {
                (true, false) => shader::ShaderPath::Flat2D,
                (true, true) => shader::ShaderPath::Flat2DSmooth,
                (false, false) => shader::ShaderPath::Full,
                (false, true) => shader::ShaderPath::FullSmooth,
            };
            planned.push(Planned {
                pipeline: PipelineKey {
                    cull: CullMode::None,
                    depth_test: None,
                    depth_write: false,
                    stencil: None,
                    color_write: writes,
                    blend: material.blend,
                    pass: TargetPass::Filter,
                    path,
                    alpha: shader::alpha_test_mode(Some(material), 1),
                },
                descriptors: std::array::from_fn(|unit| {
                    let sampler = material.texture_units[unit]
                        .map_or(([WrapMode::Repeat; 2], TextureFilter::default(), false), |b| {
                            (b.wrap, b.filter, false)
                        });
                    let reads = pass.sources[unit].map(|source| match source {
                        Image::Texture(key) => Reads::Texture(key),
                        Image::Picture if pass.target == Image::Picture && !skip_quad_draw => {
                            Reads::PictureCopy
                        }
                        image => Reads::Image(image),
                    });
                    match limits {
                        Some((_, reading)) if unit == 0 => (reading.reads, reading.sampler),
                        _ => (reads, sampler),
                    }
                }),
                blend_constant: material.blend_constant,
                bone_offset: filter_bone,
                projection: IDENTITY,
                clip: (limits.as_ref())
                    .and_then(|(batch, _)| batch.clip_in(picture_size)),
                shape: Shape::Vertices {
                    first,
                    count: if skip_quad_draw {
                        0
                    } else {
                        (quads.len() * QUAD.len()) as u32
                    },
                },
                casts_shadow: false,
                visible_to_rays: false,
                is_menu_ui: false,
            });
        }

        // Only what is drawn before the effects can be shaded by them.
        let effects_from = last_surface(&planned[..scene_draws]);
        floors.retain(|&(draw, _)| draw < effects_from);
        let first_floor = planned.len();
        for (draw, material) in &floors {
            let floor = &planned[*draw];
            let floor = Planned {
                pipeline: PipelineKey {
                    depth_write: true,
                    stencil: None,
                    color_write: [false, false, false, false],
                    blend: BlendState::OPAQUE,
                    pass: TargetPass::Surface,
                    alpha: shader::AlphaTestMode::Discard,
                    ..floor.pipeline
                },
                descriptors: floor.descriptors,
                blend_constant: floor.blend_constant,
                bone_offset: floor.bone_offset,
                projection: floor.projection,
                clip: floor.clip,
                casts_shadow: false,
                visible_to_rays: false,
                is_menu_ui: false,
                shape: match floor.shape {
                    Shape::Mesh(key) => Shape::Mesh(key),
                    Shape::Vertices { first, count } => Shape::Vertices { first, count },
                },
            };
            material_bytes.extend_from_slice(material);
            planned.push(floor);
        }
        if !floors.is_empty()
            && self
                .surface_pass
                .as_ref()
                .is_none_or(|sp| sp.with_material != self.with_material)
        {
            if let Some(mut old) = self.surface_pass.take() {
                unsafe { old.destroy(&self.device) };
            }
            let format = depth_format(&self.instance, self.physical_device);
            let color_format = self.active_color_format();
            self.surface_pass = Some(unsafe {
                surface::SurfacePass::new(&self.device, color_format, format, self.with_material)?
            });
        }

        // Drawn only if the images do not have them yet, which is known later.
        let first_word = planned.len();
        let mut word_steps = Vec::new();
        for (key, composition) in &words.images {
            let size = composition.size.map(|side| side * key.times);
            let from = planned.len();
            for step in std::iter::once(&composition.base_step()).chain(&composition.steps) {
                let reading = ui::Reading::of(step, size, &ui::Wanted::default(), store);
                let shape = pack_flat(&mut quad_bytes, step, &reading, size);
                let context = shader::DrawContext {
                    has_tex: [step.texture.is_some(), false, false],
                    smoothing: reading.smoothing,
                    ..shader::DrawContext::default()
                };
                let packed = shader::pack_gpu_material_le(Some(&step.material), &context);
                material_bytes.extend_from_slice(&packed);
                let smooths = context.smoothing != ui::Smoothing::Sampler;
                let flat_ok = can_use_flat2d(&step.material);
                let path = match (flat_ok, smooths) {
                    (true, false) => shader::ShaderPath::Flat2D,
                    (true, true) => shader::ShaderPath::Flat2DSmooth,
                    (false, false) => shader::ShaderPath::Full,
                    (false, true) => shader::ShaderPath::FullSmooth,
                };
                planned.push(Planned {
                    pipeline: PipelineKey {
                        cull: CullMode::None,
                        depth_test: None,
                        depth_write: false,
                        stencil: None,
                        color_write: step.writes,
                        blend: step.material.blend,
                        pass: TargetPass::Filter,
                        path,
                        alpha: shader::alpha_test_mode(Some(&step.material), 1),
                    },
                    descriptors: [(reading.reads, reading.sampler), ui::UNUSED, ui::UNUSED],
                    blend_constant: step.material.blend_constant,
                    bone_offset: filter_bone,
                    projection: IDENTITY,
                    clip: step.clip_in(size),
                    shape,
                    casts_shadow: false,
                    visible_to_rays: false,
                    is_menu_ui: false,
                });
            }
            word_steps.push((*key, size, from..planned.len()));
        }

        if frame_bones.is_empty() {
            frame_bones.push(IDENTITY);
        }
        if material_bytes.is_empty() {
            material_bytes.extend_from_slice(&shader::pack_gpu_material_le(
                None,
                &shader::DrawContext::default(),
            ));
        }

        let bone_bytes_needed = frame_bones.len() * 64;
        self.ensure_bone_buffer(bone_bytes_needed)?;
        #[cfg(target_endian = "little")]
        {
            let bone_slice = unsafe {
                std::slice::from_raw_parts(frame_bones.as_ptr() as *const u8, bone_bytes_needed)
            };
            self.upload_to_host_memory(self.bone_memory, bone_slice)?;
        }
        #[cfg(not(target_endian = "little"))]
        {
            let mut bone_bytes = Vec::with_capacity(bone_bytes_needed);
            for mat in &frame_bones {
                for &val in mat {
                    bone_bytes.extend_from_slice(&val.to_le_bytes());
                }
            }
            self.upload_to_host_memory(self.bone_memory, &bone_bytes)?;
        }

        self.ensure_material_buffer(material_bytes.len())?;
        self.upload_to_host_memory(self.material_memory, &material_bytes)?;

        let table_bytes = frame_tables.bytes();
        if !table_bytes.is_empty() {
            self.ensure_table_buffer(table_bytes.len())?;
            self.upload_to_host_memory(self.table_memory, &table_bytes)?;
        }

        if !quad_bytes.is_empty() {
            self.ensure_quad_buffer(quad_bytes.len())?;
            self.upload_to_host_memory(self.quad_memory, &quad_bytes)?;
        }
        if !passes.is_empty() || !words.images.is_empty() {
            let sizes = eye_view.filter.as_ref().map_or(&[][..], |f| f.sizes());
            let needs_copy = passes
                .iter()
                .zip(&filter_inplace)
                .enumerate()
                .any(|(pi, ((pass, ..), &inplace))| {
                    let fused_skip = fused_bloom.is_some() && pi == 0;
                    !inplace
                        && !fused_skip
                        && pass.target == Image::Picture
                        && pass.sources.iter().flatten().any(|s| *s == Image::Picture)
                });
            let needs_inplace = filter_inplace.iter().any(|&v| v);
            self.ensure_filter_images(sizes, needs_copy, needs_inplace)?;
            if let Some(fb) = &fused_bloom {
                let final_plan = &planned[scene_draws + fb.final_pass_idx];
                let final_pass = passes[fb.final_pass_idx].0;
                let s0 = self.get_or_create_sampler(final_plan.descriptors[0].1)?;
                let s1 = self.get_or_create_sampler(final_plan.descriptors[1].1)?;
                let t1_view = match final_pass.sources[1] {
                    Some(Image::Texture(key)) => self
                        .uploaded_textures
                        .get(&key)
                        .filter(|g| !g.cube)
                        .map_or(self.fallback_texture.view, |g| g.view),
                    _ => self.fallback_texture.view,
                };
                let active_hdr = self.active_hdr();
                if let Some(images) = &mut self.filter_images {
                    let t0_view = final_pass.sources[0]
                        .and_then(|img| images.view(img))
                        .unwrap_or(self.fallback_texture.view);
                    unsafe {
                        images.ensure_fused_bloom(
                            &self.device,
                            self.material_buffer,
                            self.material_capacity_bytes,
                            self.table_buffer,
                            self.table_capacity_bytes,
                            (t0_view, s0),
                            (t1_view, s1),
                            || match self.ahead.take(Need::FusedBloom(active_hdr), true, &mut self.frame_cpu)? {
                                Made::FusedBloom(made) => Ok(*made),
                                _ => Err(RenderError::Vulkan(vk::Result::ERROR_UNKNOWN)),
                            },
                        )?;
                    }
                }
            }
        }
        let new_words = self.ensure_composed(&words)?;

        self.frame_cpu.scene_prep_ms = scene_prep_start.elapsed().as_secs_f64() * 1000.0;
        self.frame_cpu.draws_flat = draws_flat;

        // Pre-create all needed pipelines and descriptor sets before recording.
        let mut drawn_with = Vec::with_capacity(planned.len());
        for (idx, plan) in planned.iter().enumerate() {
            if idx >= scene_draws && idx < scene_draws + passes.len() {
                let fi = idx - scene_draws;
                let is_fused = fused_bloom
                    .as_ref()
                    .is_some_and(|fb| fi == 0 || fi == fb.final_pass_idx);
                if filter_inplace[fi] || is_fused {
                    continue;
                }
            }
            drawn_with.push(plan.pipeline);
            let t1 = std::time::Instant::now();
            self.get_or_create_descriptor_set(plan.descriptors)?;
            self.frame_cpu.descriptors_ms += t1.elapsed().as_secs_f64() * 1000.0;
        }
        self.ensure_pipelines(drawn_with.into_iter())?;

        // The last thing that may find nothing to do, so that no image is taken in vain.
        let image = match (goes, &mut self.window) {
            (Goes::ToWindow(_), Some(window)) => {
                let (instance, physical) = (&self.instance, self.physical_device);
                let started = std::time::Instant::now();
                let image = unsafe { window.acquire(instance, physical, &self.device)? };
                let acq_elapsed = started.elapsed();
                self.waits.acquire += acq_elapsed;
                self.frame_cpu.acquire_wait_ms += acq_elapsed.as_secs_f64() * 1000.0;
                match image {
                    Some(image) => Some(image),
                    None => return Ok(DrawnFrame::NOT_SHOWN),
                }
            }
            _ => None,
        };
        let mut shown = false;

        let clear_values = [
            vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: clear_color,
                },
            },
            vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 1.0,
                    stencil: 0,
                },
            },
            // Normals at attachment 2 (1x) or 4 (MSAA); material at 3 (1x) or 6 (MSAA).
            vk::ClearValue::default(),
            vk::ClearValue::default(),
            vk::ClearValue::default(),
            vk::ClearValue::default(),
            vk::ClearValue::default(),
            vk::ClearValue::default(),
        ];

        // The sun is the game's own light on the stage, with its elevation kept down to 0.35, so
        // that dynamic shadows match the stage's baked ones.
        let world_sun = if world_effects {
            let mut lights = Vec::new();
            for (at, draw) in eye_view.draws.iter().enumerate() {
                if draw.pass_kind != RenderPassKind::Opaque {
                    continue;
                }
                let environment = snapshot.environment(draw.environment);
                let Some(light) = environment.and_then(|environment| environment.light.as_ref())
                else {
                    continue;
                };
                let role = eye_view.surface(at).role.value;
                for source in light.sources.iter().filter(|source| source.place.is_none()) {
                    let lum = source.diffuse[0] * 0.299
                        + source.diffuse[1] * 0.587
                        + source.diffuse[2] * 0.114;
                    lights.push((role, source.direction, lum));
                }
            }
            // An Idol has its own light, and the next one is shown in the same scene.
            if idol_menu {
                sun_of_all(&lights)
            } else {
                self.sun.of(snapshot.scene_generation, &lights)
            }
        } else {
            sun_of_all(&[])
        };
        let rotate_world_to_view = |w: [f32; 3]| -> [f32; 3] {
            let v = &effects_view;
            let vx = v[0] * w[0] + v[1] * w[1] + v[2] * w[2];
            let vy = v[4] * w[0] + v[5] * w[1] + v[6] * w[2];
            let vz = v[8] * w[0] + v[9] * w[1] + v[10] * w[2];
            let len = (vx * vx + vy * vy + vz * vz).sqrt().max(1e-6);
            [vx / len, vy / len, vz / len]
        };
        let world_up_view = rotate_world_to_view([0.0, 1.0, 0.0]);
        let world_north_view = rotate_world_to_view([0.0, 0.0, -1.0]);
        let sun_dir_view = rotate_world_to_view(world_sun);
        let want_rt_shadows =
            self.rt_shadows && self.ray_tracing && scene_draws > 0 && world_effects;
        let want_rt_refl = self.rt_reflections > 0.0
            && self.ray_tracing
            && scene_draws > 0
            && world_effects;
        let want_rt = want_rt_shadows || want_rt_refl;
        let shadow_vp = if !want_rt_shadows
            && self.shadow_resolution > 0
            && scene_draws > 0
            && world_effects
        {
            let (center, half_extent, depth_half) = if idol_menu {
                ([effects_view[3], effects_view[7], effects_view[11]], 60.0, 180.0)
            } else {
                ([0.0, 0.0, -140.0], 180.0, 450.0)
            };
            shadow::build_light_vp(
                sun_dir_view,
                world_up_view,
                world_north_view,
                center,
                half_extent,
                depth_half,
                self.shadow_resolution,
            )
        } else {
            None
        };
        let rt_prep_start = std::time::Instant::now();
        let rt_specs: Vec<(MeshKey, bool, u32, [f32; 16], u8)> = if want_rt {
            planned[..scene_draws]
                .iter()
                .filter_map(|plan| {
                    let shadow = want_rt_shadows && plan.casts_shadow;
                    let reflection = want_rt_refl && plan.visible_to_rays;
                    let rays = rt::rays(shadow, reflection);
                    if rays == 0 {
                        return None;
                    }
                    let Shape::Mesh(mesh_key) = plan.shape else {
                        return None;
                    };
                    if !self.uploaded_meshes.contains_key(&mesh_key) {
                        return None;
                    }
                    let cpu_mesh = store.mesh(mesh_key)?;
                    let bounds = cpu_mesh.bounds();
                    let max_dim = (bounds.max[0] - bounds.min[0])
                        .max(bounds.max[1] - bounds.min[1])
                        .max(bounds.max[2] - bounds.min[2]);
                    if max_dim > 2000.0 {
                        return None;
                    }
                    let vm = frame_bones
                        .get(plan.bone_offset as usize)
                        .copied()
                        .unwrap_or(IDENTITY);
                    Some((mesh_key, cpu_mesh.is_skinned(), plan.bone_offset, vm, rays))
                })
                .collect()
        } else {
            Vec::new()
        };
        let run_rt = want_rt && !rt_specs.is_empty();
        if want_rt {
            self.frame_cpu.rt_prep_ms += rt_prep_start.elapsed().as_secs_f64() * 1000.0;
            self.frame_cpu.rt_instances = rt_specs.len() as u32;
        }
        let shadow_caster_specs: Vec<(MeshKey, u32)> = if let Some(light_vp) = &shadow_vp {
            planned[..scene_draws]
                .iter()
                .filter_map(|plan| {
                    if !plan.casts_shadow {
                        return None;
                    }
                    let Shape::Mesh(mesh_key) = plan.shape else {
                        return None;
                    };
                    if !self.uploaded_meshes.contains_key(&mesh_key) {
                        return None;
                    }
                    let cpu_mesh = store.mesh(mesh_key)?;
                    let bounds = cpu_mesh.bounds();
                    // Skip giant sky domes / enclosing backdrop meshes that would shadow the whole arena.
                    let max_dim = (bounds.max[0] - bounds.min[0])
                        .max(bounds.max[1] - bounds.min[1])
                        .max(bounds.max[2] - bounds.min[2]);
                    if max_dim > 300.0 {
                        return None;
                    }
                    // Rigid meshes are frustum-culled on CPU against the shadow ortho box.
                    if !cpu_mesh.is_skinned() {
                        if let Some(bone) = frame_bones.get(plan.bone_offset as usize) {
                            if !shadow::in_shadow_frustum(light_vp, bone, bounds) {
                                return None;
                            }
                        }
                    }
                    Some((mesh_key, plan.bone_offset))
                })
                .collect()
        } else {
            Vec::new()
        };
        let active_hdr = self.active_hdr();
        let run_shadows = shadow_vp.is_some() && !shadow_caster_specs.is_empty();
        let run_ao = self.ao_strength > 0.0 && scene_draws > 0 && world_effects;
        let run_post = ((self.motion_blur || self.chromatic_aberration || self.film_grain)
            && scene_draws > 0
            && world_effects)
            || active_hdr;
        let any_post_rt = run_shadows || run_rt;
        let any_scene_fx = any_post_rt || run_ao;
        // On the Idols menu, split trailing 2D menu panels and text after post-processing so
        // motion blur, chromatic aberration, film grain, and HDR world grading stay on the 3D Idol and backdrop.
        let ui_start = if idol_menu && run_post {
            planned[..scene_draws]
                .iter()
                .rposition(|p| !p.is_menu_ui)
                .map_or(0, |last| last + 1)
        } else {
            scene_draws
        };
        let opaque_end = if any_scene_fx || upscales {
            effects_from.min(ui_start)
        } else {
            ui_start
        };
        let split_translucent = (any_scene_fx || upscales) && opaque_end < ui_start;
        let split_ui = ui_start < scene_draws;
        let need_translucent = split_translucent || split_ui;

        // Share a single full-resolution scratch copy of `color_image` sequentially across
        // RT reflections, MSAA translucent seeding, and post-processing.
        if !self.in_beside {
            let need_scratch_now = (run_rt && want_rt_refl)
                || (run_post && !upscales)
                || (need_translucent && self.samples != vk::SampleCountFlags::TYPE_1);
            let need_scratch_config = (self.rt_reflections > 0.0 && self.ray_tracing)
                || self.motion_blur
                || self.chromatic_aberration
                || self.film_grain
                || self.hdr.enabled
                || ((((self.rt_shadows || self.rt_reflections > 0.0) && self.ray_tracing)
                    || self.shadow_resolution > 0
                    || self.ao_strength > 0.0
                    || self.upscaling != Upscaling::Off)
                    && self.samples != vk::SampleCountFlags::TYPE_1);
            if need_scratch_now && self.scratch_color.is_none() {
                let scratch_fmt = self.active_color_format();
                self.scratch_color = Some(unsafe {
                    create_image_and_view(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        self.width,
                        self.height,
                        1,
                        1,
                        scratch_fmt,
                        vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
                        vk::ImageAspectFlags::COLOR,
                    )?
                });
            } else if !need_scratch_config && self.scratch_color.is_some() {
                unsafe {
                    if let Some(rt) = &mut self.rt_pass {
                        rt.drop_apply_targets(&self.device);
                    }
                    if let Some(tp) = &mut self.translucent_pass {
                        tp.drop_framebuffer(&self.device);
                    }
                    if let Some(post_pass) = &mut self.post_pass {
                        post_pass.drop_targets(&self.device);
                    }
                    if let Some(scratch) = self.scratch_color.take() {
                        destroy_scene_image(&self.device, scratch);
                    }
                }
            }
        }
        let shared_scratch = self.scratch_color.map(|(img, _, view)| (img, view));

        if run_rt {
            if self.rt_pass.is_none() {
                if let Made::RayTracing(made) = self.ahead.take(Need::RayTracing(active_hdr), false, &mut self.frame_cpu)? {
                    self.rt_pass = Some(*made);
                }
            }
            if let Some(rt) = &mut self.rt_pass {
                let d_fmt = depth_format(&self.instance, self.physical_device);
                let norm_view = self.normal.expect("normal target active for RT").2;
                let mat_view = self.material_target.map_or(norm_view, |m| m.2);
                unsafe {
                    rt.ensure_apply_targets(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        self.color_view,
                        self.depth_image,
                        norm_view,
                        mat_view,
                        shared_scratch,
                        d_fmt,
                        [self.width, self.height],
                        want_rt_shadows,
                        self.rt_shadows_full_res,
                        want_rt_refl,
                    )?;
                }
            }
        }
        if run_shadows {
            if self.shadow_pass.is_none() {
                if let Made::ShadowMap(made) = self.ahead.take(Need::ShadowMap(active_hdr), false, &mut self.frame_cpu)? {
                    self.shadow_pass = Some(*made);
                }
            }
            if let Some(shadow) = &mut self.shadow_pass {
                let d_fmt = depth_format(&self.instance, self.physical_device);
                let norm_view = self.normal.expect("normal target active for shadows").2;
                unsafe {
                    shadow.ensure_resources(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        self.shadow_resolution,
                        self.bone_buffer,
                        self.bone_capacity_bytes,
                        self.color_view,
                        self.depth_image,
                        norm_view,
                        d_fmt,
                        [self.width, self.height],
                    )?;
                }
            }
        }

        if run_ao {
            if self.ao_pass.is_none() {
                if let Made::Occlusion(made) = self.ahead.take(Need::Occlusion(active_hdr), false, &mut self.frame_cpu)? {
                    self.ao_pass = Some(*made);
                }
            }
            if let Some(ao) = &mut self.ao_pass {
                let d_fmt = depth_format(&self.instance, self.physical_device);
                let norm_view = self.normal.expect("normal target active for AO").2;
                unsafe {
                    ao.ensure_targets(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        self.color_view,
                        self.depth_image,
                        norm_view,
                        d_fmt,
                        [self.width, self.height],
                    )?;
                }
            }
        }

        // From here to the picture before, for all that stands still. The bottom screen has no part in it.
        let mut now_to_before = None;
        if self.follows_camera() && world_effects && scene_draws > 0 && !self.in_beside {
            let now = post::mul_proj_view_f64(&effects_proj_row_major, &effects_view);
            now_to_before = camera_before
                .and_then(|before| post::curr_to_prev_clip_col_major(&now, &before.vp_row_major));
            if camera_before.is_none_or(|before| before.tick != snapshot.tick) {
                self.prev_camera = Some(PrevCamera {
                    generation: snapshot.scene_generation,
                    shot: snapshot.shot,
                    eye,
                    tick: snapshot.tick,
                    vp_row_major: now,
                    view: effects_view,
                    projection_row_major: effects_proj_row_major,
                });
            }
        }
        let mut post_curr_to_prev = IDENTITY;
        let mut post_mb_strength = 0.0f32;
        if run_post {
            if self.post_pass.is_none() {
                if let Made::Post(made) = self.ahead.take(Need::Post(active_hdr), false, &mut self.frame_cpu)? {
                    self.post_pass = Some(*made);
                }
            }
            if let Some(post_pass) = &mut self.post_pass {
                let upscaled = self.upscaler.as_ref().filter(|_| upscales).and_then(|upscaler| upscaler.scratch());
                let (scratch_img, scratch_view) =
                    upscaled.or(shared_scratch).expect("shared scratch active for post");
                let d_fmt = depth_format(&self.instance, self.physical_device);
                unsafe {
                    post_pass.ensure_targets(
                        &self.device,
                        picture_view,
                        scratch_img,
                        scratch_view,
                        self.depth_image,
                        d_fmt,
                        picture_size,
                    )?;
                }
            }
            if let Some(matrix) = now_to_before.filter(|_| self.motion_blur) {
                post_curr_to_prev = matrix;
                post_mb_strength = post::MOTION_BLUR_STRENGTH;
            }
            self.post_frame_counter = self.post_frame_counter.wrapping_add(1) & 0x3FF;
        }
        let run_motion = wants_motion && (scene_draws > 0 || upscales);
        if run_motion {
            if self.motion_pass.is_none() {
                if let Made::Motion(made) = self.ahead.take(Need::Motion, false, &mut self.frame_cpu)? {
                    self.motion_pass = Some(*made);
                }
            }
            if let Some(motion) = &mut self.motion_pass {
                let format = depth_format(&self.instance, self.physical_device);
                unsafe {
                    motion.ensure_targets(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        self.depth_image,
                        format,
                        self.bone_buffer,
                        [self.width, self.height],
                    )?;
                }
            }
        } else if let Some(motion) = self.motion_pass.as_mut().filter(|_| !self.in_beside) {
            unsafe { motion.drop_targets(&self.device) };
        }

        // Split opaque/depth-writing geometry from trailing translucent/depth-only draws when
        // screen-space shadows or AO are active so solid floors and characters drawn after
        // distant blended sky/cloud layers (as in the Boss Arena) still receive shadows and AO,
        // while trailing flames, particles, and faded depth-only silhouettes draw afterwards.
        let translucent_fb = if need_translucent {
            if self
                .translucent_pass
                .as_ref()
                .is_none_or(|tp| tp.samples != self.samples)
            {
                if let Some(mut old) = self.translucent_pass.take() {
                    unsafe { old.destroy(&self.device) };
                }
                if let Made::Translucent(made) = self.ahead.take(Need::Translucent(self.samples, active_hdr), true, &mut self.frame_cpu)? {
                    self.translucent_pass = Some(*made);
                }
            }
            let fb = if let Some(tp) = &mut self.translucent_pass {
                unsafe {
                    tp.ensure_framebuffer(
                        &self.device,
                        self.color_view,
                        self.depth_view,
                        self.smooth.as_ref(),
                        shared_scratch,
                        [self.width, self.height],
                    )?
                }
            } else {
                vk::Framebuffer::null()
            };
            for plan in &mut planned[opaque_end..scene_draws] {
                plan.pipeline.pass = TargetPass::Translucent;
            }
            self.ensure_pipelines(planned[opaque_end..scene_draws].iter().map(|plan| plan.pipeline))?;
            Some(fb)
        } else {
            None
        };

        // With one sample, what is drawn after the effects is tested against the same depth.
        let run_floors = !floors.is_empty() && any_scene_fx;
        let keep_depth = need_translucent && self.samples == vk::SampleCountFlags::TYPE_1;
        if let Some(surface) = self.surface_pass.as_mut().filter(|_| run_floors) {
            let format = depth_format(&self.instance, self.physical_device);
            let norm_view = self.normal.expect("normal target active for surface pass").2;
            unsafe {
                surface.ensure_targets(
                    &self.instance,
                    self.physical_device,
                    &self.device,
                    [self.color_view, self.depth_view, norm_view],
                    self.material_target.map(|m| m.2),
                    format,
                    [self.width, self.height],
                    keep_depth,
                )?;
            }
        }

        let mut draws_submitted = 0usize;
        let cmd_record_start = std::time::Instant::now();
        unsafe {
            self.device
                .reset_command_buffer(self.command_buffer, vk::CommandBufferResetFlags::empty())?;
            self.device.begin_command_buffer(
                self.command_buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            if let Some(timer) = &mut self.gpu_timer {
                timer.begin_frame(&self.device, self.command_buffer);
            }
            if !pending_uploads.is_empty() {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::Upload);
                }
                let pre_barriers: Vec<_> = pending_uploads
                    .iter()
                    .map(|upload| {
                        vk::ImageMemoryBarrier::default()
                            .old_layout(vk::ImageLayout::UNDEFINED)
                            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                            .image(upload.image)
                            .subresource_range(vk::ImageSubresourceRange {
                                aspect_mask: vk::ImageAspectFlags::COLOR,
                                base_mip_level: 0,
                                level_count: upload.levels,
                                base_array_layer: 0,
                                layer_count: upload.count,
                            })
                    })
                    .collect();
                self.device.cmd_pipeline_barrier(
                    self.command_buffer,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &pre_barriers,
                );
                for upload in &pending_uploads {
                    self.device.cmd_copy_buffer_to_image(
                        self.command_buffer,
                        self.staging_buffer,
                        upload.image,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        &upload.regions,
                    );
                }
                let post_barriers: Vec<_> = pending_uploads
                    .iter()
                    .map(|upload| {
                        vk::ImageMemoryBarrier::default()
                            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                            .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                            .dst_access_mask(vk::AccessFlags::SHADER_READ)
                            .image(upload.image)
                            .subresource_range(vk::ImageSubresourceRange {
                                aspect_mask: vk::ImageAspectFlags::COLOR,
                                base_mip_level: 0,
                                level_count: upload.levels,
                                base_array_layer: 0,
                                layer_count: upload.count,
                            })
                    })
                    .collect();
                self.device.cmd_pipeline_barrier(
                    self.command_buffer,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &post_barriers,
                );
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::Upload);
                }
            }
            let mut rt_built = false;
            if let Some(mut images) = self.filter_images.take_if(|_| !new_words.is_empty()) {
                for (key, size, steps) in word_steps {
                    if !new_words.contains(&key) {
                        continue;
                    }
                    images.begin_composed(&self.device, self.command_buffer, key);
                    let mut bound = Bound::default();
                    for number in steps {
                        // Only the overlay that shows these words makes them brighter.
                        self.record(&planned[number], number, &mut bound, 0, 1.0);
                        if planned[number].clip.is_some() {
                            self.limit(0, 0, size[0], size[1]);
                        }
                    }
                    images.end_composed(&self.device, self.command_buffer, key);
                }
                self.filter_images = Some(images);
            }
            if run_rt {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::RtBuild);
                }
                if let Some(rt) = &mut self.rt_pass {
                    let instances: Vec<rt::RtInstance<'_>> = rt_specs
                        .iter()
                        .filter_map(|&(mesh_key, skinned, bone_offset, view_model, rays)| {
                            Some(rt::RtInstance {
                                mesh_key,
                                mesh: self.uploaded_meshes.get(&mesh_key)?,
                                skinned,
                                bone_offset,
                                view_model,
                                rays,
                            })
                        })
                        .collect();
                    rt_built = rt.record_build(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        self.command_buffer,
                        self.bone_buffer,
                        self.bone_capacity_bytes,
                        &instances,
                    )?;
                }
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::RtBuild);
                }
            }
            if run_shadows {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::ShadowMap);
                }
                if let (Some(shadow), Some(light_vp)) = (&self.shadow_pass, &shadow_vp) {
                    let shadow_casters: Vec<shadow::ShadowCaster<'_>> = shadow_caster_specs
                        .iter()
                        .filter_map(|&(mesh_key, bone_offset)| {
                            Some(shadow::ShadowCaster {
                                mesh: self.uploaded_meshes.get(&mesh_key)?,
                                bone_offset,
                            })
                        })
                        .collect();
                    shadow.record_depth_pass(
                        &self.device,
                        self.command_buffer,
                        light_vp,
                        &shadow_casters,
                    );
                }
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::ShadowMap);
                }
            }
            if let Some(timer) = &mut self.gpu_timer {
                timer.begin_pass(&self.device, self.command_buffer, GpuPass::Opaque);
            }
            let active_render_pass = if self.in_beside {
                self.beside_render_pass.expect("beside render pass")
            } else {
                self.render_pass
            };
            let clear_count = if self.in_beside {
                2
            } else if self.smooth.is_some() {
                3 + usize::from(self.with_depth_store)
                    + 2 * usize::from(self.with_normal)
                    + 2 * usize::from(self.with_material)
            } else {
                2 + usize::from(self.with_normal) + usize::from(self.with_material)
            };
            let rp_begin = vk::RenderPassBeginInfo::default()
                .render_pass(active_render_pass)
                .framebuffer(self.framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D { x: 0, y: 0 },
                    extent: vk::Extent2D {
                        width: self.width,
                        height: self.height,
                    },
                })
                .clear_values(&clear_values[..clear_count]);
            self.device.cmd_begin_render_pass(
                self.command_buffer,
                &rp_begin,
                vk::SubpassContents::INLINE,
            );
            self.device.cmd_set_viewport(
                self.command_buffer,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: self.width as f32,
                    height: self.height as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            self.device.cmd_set_scissor(
                self.command_buffer,
                0,
                &[vk::Rect2D {
                    offset: vk::Offset2D { x: 0, y: 0 },
                    extent: vk::Extent2D {
                        width: self.width,
                        height: self.height,
                    },
                }],
            );

            let (scene, filter) = planned.split_at(scene_draws);
            let (filter, floors) = filter.split_at(first_floor - scene_draws);
            let floors = &floors[..first_word - first_floor];
            let world_hdr_flags = if active_hdr { shader::HDR_WORLD } else { 0 };
            let overlay_hdr_flags = if active_hdr { shader::HDR_OVERLAY } else { 0 };
            // The glow is made in small pictures. What is brighter than white must not make more of it than
            // the game does, or it lies over all that is dark.
            let work_hdr_flags = if active_hdr { shader::HDR_READS_SDR } else { 0 };
            // a menu is all at paper white, as the bottom screen is
            let overlay_ui_scale = if active_hdr && !snapshot.is_menu {
                (self.hdr.ui_nits / self.hdr.paper_white_nits.max(80.0)).clamp(0.2, 4.0)
            } else {
                1.0
            };
            let mut bound = Bound::default();
            for (number, plan) in scene[..opaque_end].iter().enumerate() {
                self.record(plan, number, &mut bound, world_hdr_flags, 1.0);
                draws_submitted += 1;
            }
            self.device.cmd_end_render_pass(self.command_buffer);
            let mut layouts = pass_util::FrameLayoutState::after_opaque_pass();
            if let Some(timer) = &mut self.gpu_timer {
                timer.end_pass(&self.device, self.command_buffer, GpuPass::Opaque);
            }
            if let Some(surface) = self.surface_pass.as_ref().filter(|_| run_floors) {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::Surface);
                }
                if keep_depth {
                    surface.record_keep(&self.device, self.command_buffer, self.depth_image);
                }
                surface.begin(&self.device, self.command_buffer, [self.width, self.height]);
                bound = Bound::default();
                for (i, plan) in floors.iter().enumerate() {
                    self.record(plan, first_floor + i, &mut bound, world_hdr_flags, 1.0);
                }
                self.device.cmd_end_render_pass(self.command_buffer);
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::Surface);
                }
            }
            if run_shadows {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::ShadowApply);
                }
                if let (Some(shadow), Some(light_vp)) = (&self.shadow_pass, &shadow_vp) {
                    shadow.record_apply_pass(
                        &self.device,
                        self.command_buffer,
                        self.color_image,
                        self.depth_image,
                        &effects_proj_col_major,
                        light_vp,
                        sun_dir_view,
                    );
                    layouts.mark_depth_read_only();
                }
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::ShadowApply);
                }
            }
            if rt_built {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::RtApply);
                }
                if let Some(rt) = &self.rt_pass {
                    rt.record_apply(
                        &self.device,
                        self.command_buffer,
                        self.color_image,
                        self.depth_image,
                        &effects_proj_col_major,
                        sun_dir_view,
                        want_rt_shadows,
                        if want_rt_refl { self.rt_reflections } else { 0.0 },
                        layouts.depth_is_read_only(),
                    );
                    layouts.mark_depth_read_only();
                }
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::RtApply);
                }
            }
            if run_ao {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::Ao);
                }
                if let Some(ao) = &self.ao_pass {
                    ao.record(
                        &self.device,
                        self.command_buffer,
                        self.color_image,
                        self.depth_image,
                        &effects_proj_col_major,
                        self.ao_strength,
                        layouts.depth_is_read_only(),
                    );
                    layouts.mark_depth_read_only();
                }
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::Ao);
                }
            }
            if let Some(surface) = self.surface_pass.as_ref().filter(|_| run_floors && keep_depth) {
                surface.record_put_back(
                    &self.device,
                    self.command_buffer,
                    self.depth_image,
                    layouts.depth,
                );
                layouts.mark_depth_read_only();
            }
            if let Some(motion) = self.motion_pass.as_ref().filter(|_| run_motion) {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::Motion);
                }
                let moved: Vec<_> = moved
                    .iter()
                    .filter(|&&(place, _)| place < opaque_end)
                    .filter_map(|&(place, before_offset)| {
                        let plan = &planned[place];
                        let Shape::Mesh(key) = plan.shape else { return None };
                        Some(motion::Moved {
                            mesh: self.uploaded_meshes.get(&key)?,
                            projection: plan.projection,
                            bone_offset: plan.bone_offset,
                            before_offset,
                        })
                    })
                    .collect();
                let now_to_before = now_to_before.unwrap_or(IDENTITY);
                motion.record(
                    &self.device,
                    self.command_buffer,
                    &jitter.map_or(now_to_before, |_| fsr::between_shifted(&now_to_before, aside)),
                    &moved,
                    layouts.depth_is_read_only(),
                );
                layouts.mark_depth_read_only();
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::Motion);
                }
            }
            if let Some(upscaler) = self.upscaler.as_ref().filter(|_| upscales && split_translucent) {
                upscaler.record_keep_solid(&self.device, self.command_buffer, self.color_image);
            }
            if split_translucent {
                if let (Some(tp), Some(fb)) = (&self.translucent_pass, translucent_fb) {
                    if let Some(timer) = &mut self.gpu_timer {
                        timer.begin_pass(&self.device, self.command_buffer, GpuPass::Translucent);
                    }
                    if self.samples == vk::SampleCountFlags::TYPE_1 && !layouts.depth_is_read_only() {
                        let barrier = pass_util::image_barrier(
                            self.depth_image,
                            vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                            vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
                            vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                            vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ,
                            pass_util::DEPTH_STENCIL_RANGE,
                        );
                        self.device.cmd_pipeline_barrier(
                            self.command_buffer,
                            vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
                            vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
                            vk::DependencyFlags::empty(),
                            &[],
                            &[],
                            &[barrier],
                        );
                        layouts.mark_depth_read_only();
                    }
                    tp.record_pre_copy(
                        &self.device,
                        self.command_buffer,
                        self.color_image,
                        [self.width, self.height],
                    );
                    let tp_begin = vk::RenderPassBeginInfo::default()
                        .render_pass(tp.render_pass)
                        .framebuffer(fb)
                        .render_area(vk::Rect2D {
                            offset: vk::Offset2D { x: 0, y: 0 },
                            extent: vk::Extent2D {
                                width: self.width,
                                height: self.height,
                            },
                        });
                    self.device.cmd_begin_render_pass(
                        self.command_buffer,
                        &tp_begin,
                        vk::SubpassContents::INLINE,
                    );
                    pass_util::set_fullscreen_viewport_scissor(
                        &self.device,
                        self.command_buffer,
                        [self.width, self.height],
                    );
                    tp.record_seed_draw(&self.device, self.command_buffer);
                    bound = Bound::default();
                    for (i, plan) in scene[opaque_end..ui_start].iter().enumerate() {
                        self.record(plan, opaque_end + i, &mut bound, world_hdr_flags, 1.0);
                        draws_submitted += 1;
                    }
                    self.device.cmd_end_render_pass(self.command_buffer);
                    if self.samples == vk::SampleCountFlags::TYPE_1 {
                        layouts.mark_depth_attachment();
                    }
                    if let Some(timer) = &mut self.gpu_timer {
                        timer.end_pass(&self.device, self.command_buffer, GpuPass::Translucent);
                    }
                }
            }
            if let (true, Some(upscaler), Some(motion_view)) =
                (upscales, &mut self.upscaler, self.motion_pass.as_ref().and_then(|motion| motion.view()))
            {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::Upscale);
                }
                let given = fsr::Given {
                    color_image: self.color_image,
                    depth_image: self.depth_image,
                    depth_is_read_only: layouts.depth_is_read_only(),
                    projection: proj_row_major,
                    jitter: jitter.unwrap_or_default(),
                    is_cut: camera_before.is_none_or(|before| fsr::has_jumped(&before.view, &effects_view)),
                    has_solid: split_translucent,
                };
                let format = depth_format(&self.instance, self.physical_device);
                upscaler.record(&self.device, self.command_buffer, self.color_view, motion_view, format, &given)?;
                layouts.mark_depth_read_only();
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::Upscale);
                }
            }
            if let Some(mut images) = self.filter_images.take_if(|_| scene_filter_end > 0) {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::Filters);
                }
                let filter_refs: Vec<&FilterPass> =
                    passes[..scene_filter_end].iter().map(|(p, ..)| *p).collect();
                images.begin(&self.device, self.command_buffer, &filter_refs);
                let mut open_target: Option<kiu_engine::filter::Image> = None;
                for (i, ((pass, ..), plan)) in passes[..scene_filter_end]
                    .iter()
                    .zip(&filter[..scene_filter_end])
                    .enumerate()
                {
                    if fused_bloom.is_some() && i == 0 {
                        continue;
                    }
                    if let Some((fb, lut_off)) = fused_bloom.as_ref().zip(fused_lut_offset) {
                        if i == fb.final_pass_idx {
                            if open_target.is_some() {
                                self.device.cmd_end_render_pass(self.command_buffer);
                                open_target = None;
                            }
                            if let Some(Image::Work(work_src)) = pass.sources[0] {
                                images.record_fused_bloom(
                                    &self.device,
                                    self.command_buffer,
                                    work_src,
                                    (scene_draws + i) as u32,
                                    lut_off,
                                    fb.alpha_blend,
                                    fb.u0_basis,
                                    fb.u1_basis,
                                );
                            }
                            continue;
                        }
                    }
                    if filter_inplace[i] {
                        if open_target.is_some() {
                            self.device.cmd_end_render_pass(self.command_buffer);
                            open_target = None;
                        }
                        images.record_inplace(
                            &self.device,
                            self.command_buffer,
                            (scene_draws + i) as u32,
                        );
                        continue;
                    }
                    if !open_target.is_some_and(|t| images.can_coalesce(t, pass)) {
                        if open_target.is_some() {
                            self.device.cmd_end_render_pass(self.command_buffer);
                        }
                        images.begin_pass(
                            &self.device,
                            self.command_buffer,
                            pass,
                            filter_overwrite[i],
                        );
                        bound = Bound::default();
                        open_target = Some(pass.target);
                    }
                    let is_work = matches!(pass.target, kiu_engine::filter::Image::Work(_));
                    let hdr_flags = if is_work { work_hdr_flags } else { world_hdr_flags };
                    self.record(plan, scene_draws + i, &mut bound, hdr_flags, 1.0);
                }
                if open_target.is_some() {
                    self.device.cmd_end_render_pass(self.command_buffer);
                }
                images.end(&self.device, self.command_buffer);
                self.filter_images = Some(images);
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::Filters);
                }
            }
            if run_post {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::Post);
                }
                if let Some(post_pass) = &self.post_pass {
                    let hdr_params = if active_hdr {
                        let max_ratio = if world_effects {
                            (self.hdr.peak_nits / self.hdr.paper_white_nits.max(80.0)).max(1.0)
                        } else {
                            1.0
                        };
                        let boost = if world_effects { self.hdr.highlight_boost } else { 0.0 };
                        [1.0, max_ratio, boost, 0.0]
                    } else {
                        [0.0; 4]
                    };
                    if post_pass.record(
                        &self.device,
                        self.command_buffer,
                        picture_image,
                        self.depth_image,
                        &post_curr_to_prev,
                        if world_effects { post_mb_strength } else { 0.0 },
                        if self.chromatic_aberration && world_effects {
                            post::CHROMATIC_ABERRATION_STRENGTH
                        } else {
                            0.0
                        },
                        if self.film_grain && world_effects {
                            post::FILM_GRAIN_STRENGTH
                        } else {
                            0.0
                        },
                        self.post_frame_counter as f32,
                        hdr_params,
                        layouts.depth_is_read_only(),
                    ) {
                        layouts.mark_depth_read_only();
                    }
                }
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::Post);
                }
            }
            if split_ui {
                if let (Some(tp), Some(fb)) = (&self.translucent_pass, translucent_fb) {
                    let time_as_overlays = scene_filter_end == passes.len();
                    if time_as_overlays {
                        if let Some(timer) = &mut self.gpu_timer {
                            timer.begin_pass(&self.device, self.command_buffer, GpuPass::Overlays);
                        }
                    }
                    if self.samples == vk::SampleCountFlags::TYPE_1 && !layouts.depth_is_read_only() {
                        let barrier = pass_util::image_barrier(
                            self.depth_image,
                            vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                            vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
                            vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                            vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ,
                            pass_util::DEPTH_STENCIL_RANGE,
                        );
                        self.device.cmd_pipeline_barrier(
                            self.command_buffer,
                            vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
                            vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
                            vk::DependencyFlags::empty(),
                            &[],
                            &[],
                            &[barrier],
                        );
                        layouts.mark_depth_read_only();
                    }
                    tp.record_pre_copy(
                        &self.device,
                        self.command_buffer,
                        self.color_image,
                        [self.width, self.height],
                    );
                    let tp_begin = vk::RenderPassBeginInfo::default()
                        .render_pass(tp.render_pass)
                        .framebuffer(fb)
                        .render_area(vk::Rect2D {
                            offset: vk::Offset2D { x: 0, y: 0 },
                            extent: vk::Extent2D {
                                width: self.width,
                                height: self.height,
                            },
                        });
                    self.device.cmd_begin_render_pass(
                        self.command_buffer,
                        &tp_begin,
                        vk::SubpassContents::INLINE,
                    );
                    pass_util::set_fullscreen_viewport_scissor(
                        &self.device,
                        self.command_buffer,
                        [self.width, self.height],
                    );
                    tp.record_seed_draw(&self.device, self.command_buffer);
                    bound = Bound::default();
                    for (i, plan) in scene[ui_start..].iter().enumerate() {
                        self.record(plan, ui_start + i, &mut bound, overlay_hdr_flags, overlay_ui_scale);
                        draws_submitted += 1;
                    }
                    self.device.cmd_end_render_pass(self.command_buffer);
                    if self.samples == vk::SampleCountFlags::TYPE_1 {
                        layouts.mark_depth_attachment();
                    }
                    if time_as_overlays {
                        if let Some(timer) = &mut self.gpu_timer {
                            timer.end_pass(&self.device, self.command_buffer, GpuPass::Overlays);
                        }
                    }
                }
            }
            if let Some(mut images) =
                self.filter_images.take_if(|_| scene_filter_end < passes.len())
            {
                if let Some(timer) = &mut self.gpu_timer {
                    timer.begin_pass(&self.device, self.command_buffer, GpuPass::Overlays);
                }
                images.begin_overlays();
                let mut open_target: Option<kiu_engine::filter::Image> = None;
                for (i, ((pass, ..), plan)) in passes[scene_filter_end..]
                    .iter()
                    .zip(&filter[scene_filter_end..])
                    .enumerate()
                {
                    if !open_target.is_some_and(|t| images.can_coalesce(t, pass)) {
                        if open_target.is_some() {
                            self.device.cmd_end_render_pass(self.command_buffer);
                        }
                        images.begin_pass(&self.device, self.command_buffer, pass, false);
                        bound = Bound::default();
                        open_target = Some(pass.target);
                    }
                    self.record(plan, scene_draws + scene_filter_end + i, &mut bound, overlay_hdr_flags, overlay_ui_scale);
                }
                if open_target.is_some() {
                    self.device.cmd_end_render_pass(self.command_buffer);
                }
                images.end(&self.device, self.command_buffer);
                self.filter_images = Some(images);
                if let Some(timer) = &mut self.gpu_timer {
                    timer.end_pass(&self.device, self.command_buffer, GpuPass::Overlays);
                }
            }
            if let Some(timer) = &mut self.gpu_timer {
                timer.begin_pass(&self.device, self.command_buffer, GpuPass::Present);
            }
            match (goes, &self.window, image) {
                (Goes::ToWindow(place), Some(window), Some(image)) => window.record(
                    &self.device,
                    self.command_buffer,
                    image,
                    picture_image,
                    picture_size,
                    place,
                ),
                (Goes::Nowhere, ..) => {}
                (Goes::ToShaders, ..) => self.record_for_shaders(),
                _ => self.record_readback(),
            }
            if let Some(timer) = &mut self.gpu_timer {
                timer.end_pass(&self.device, self.command_buffer, GpuPass::Present);
                timer.end_frame(&self.device, self.command_buffer);
            }
            self.device.end_command_buffer(self.command_buffer)?;
            self.frame_cpu.cmd_record_ms = cmd_record_start.elapsed().as_secs_f64() * 1000.0;
            match (&mut self.window, image) {
                (Some(window), Some(image)) => {
                    let started = std::time::Instant::now();
                    shown = window.present(
                        &self.device,
                        self.queue,
                        self.command_buffer,
                        self.fence,
                        image,
                        &mut self.under_way,
                    )?;
                    if self.under_way {
                        if let Some(timer) = &mut self.gpu_timer {
                            timer.mark_submitted();
                        }
                    }
                    let pres_elapsed = started.elapsed();
                    self.waits.present += pres_elapsed;
                    self.frame_cpu.present_wait_ms += pres_elapsed.as_secs_f64() * 1000.0;
                }
                _ => {
                    let sub_start = std::time::Instant::now();
                    let cmd_bufs = [self.command_buffer];
                    self.device.queue_submit(
                        self.queue,
                        &[vk::SubmitInfo::default().command_buffers(&cmd_bufs)],
                        self.fence,
                    )?;
                    self.frame_cpu.submit_ms = sub_start.elapsed().as_secs_f64() * 1000.0;
                    self.under_way = true;
                    if let Some(timer) = &mut self.gpu_timer {
                        timer.mark_submitted();
                    }
                }
            }
        }

        self.frame_cpu.draws_total = draws_submitted as u32;
        self.frame_cpu.draws_opaque = opaque_end as u32;
        self.frame_cpu.draws_translucent = scene_draws.saturating_sub(opaque_end) as u32;
        self.frame_cpu.draws_filter = scene_filter_end as u32;
        self.frame_cpu.draws_overlay = passes.len().saturating_sub(scene_filter_end) as u32;
        if !self.in_beside {
            self.last_cpu_timings = self.frame_cpu;
            if !self.has_cpu_sample {
                self.smoothed_cpu_timings = self.frame_cpu;
                self.has_cpu_sample = true;
            } else {
                const ALPHA: f64 = 0.15;
                let s = &mut self.smoothed_cpu_timings;
                let c = &self.frame_cpu;
                s.resource_upload_ms = s.resource_upload_ms * (1.0 - ALPHA) + c.resource_upload_ms * ALPHA;
                s.scene_prep_ms = s.scene_prep_ms * (1.0 - ALPHA) + c.scene_prep_ms * ALPHA;
                s.descriptors_ms = s.descriptors_ms * (1.0 - ALPHA) + c.descriptors_ms * ALPHA;
                s.pipelines_ms = s.pipelines_ms * (1.0 - ALPHA) + c.pipelines_ms * ALPHA;
                s.rt_prep_ms = s.rt_prep_ms * (1.0 - ALPHA) + c.rt_prep_ms * ALPHA;
                s.cmd_record_ms = s.cmd_record_ms * (1.0 - ALPHA) + c.cmd_record_ms * ALPHA;
                s.submit_ms = s.submit_ms * (1.0 - ALPHA) + c.submit_ms * ALPHA;
                s.fence_wait_ms = s.fence_wait_ms * (1.0 - ALPHA) + c.fence_wait_ms * ALPHA;
                s.acquire_wait_ms = s.acquire_wait_ms * (1.0 - ALPHA) + c.acquire_wait_ms * ALPHA;
                s.present_wait_ms = s.present_wait_ms * (1.0 - ALPHA) + c.present_wait_ms * ALPHA;
                s.draws_total = c.draws_total;
                s.draws_opaque = c.draws_opaque;
                s.draws_translucent = c.draws_translucent;
                s.draws_flat = c.draws_flat;
                s.draws_filter = c.draws_filter;
                s.draws_overlay = c.draws_overlay;
                s.meshes_uploaded = c.meshes_uploaded;
                s.textures_uploaded = c.textures_uploaded;
                s.descriptor_hits = c.descriptor_hits;
                s.descriptor_misses = c.descriptor_misses;
                s.pipeline_hits = c.pipeline_hits;
                s.pipeline_misses = c.pipeline_misses;
                s.rt_instances = c.rt_instances;
            }
        }

        Ok(DrawnFrame {
            shown,
            draws_submitted,
            draws_skipped: items.len() - scene_draws,
            filter_passes,
        })
    }

    /// Records the change of the finished picture for shaders to read it.
    unsafe fn record_for_shaders(&self) {
        let barrier = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
            .dst_access_mask(vk::AccessFlags::SHADER_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(self.picture().0)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            });
        self.device.cmd_pipeline_barrier(
            self.command_buffer,
            // the scene's pass and the last filter's end there
            vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[barrier],
        );
    }

    /// Records the copy of the finished picture to the readback buffer.
    unsafe fn record_readback(&self) {
        let (image, _, [width, height]) = self.picture();
        self.device.cmd_copy_image_to_buffer(
            self.command_buffer,
            image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            self.readback_buffer,
            &[vk::BufferImageCopy::default()
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })],
        );
        let_the_cpu_read(&self.device, self.command_buffer);
    }

    /// Records a draw whose material is at `number` in the frame's.
    unsafe fn record(
        &self,
        plan: &Planned,
        number: usize,
        bound: &mut Bound,
        hdr_flags: u32,
        ui_scale: f32,
    ) {
        let commands = self.command_buffer;
        if let Some([x, y, width, height]) = plan.clip {
            self.limit(x, y, width, height);
        }
        let pipeline = self.pipelines[&(self.active_hdr(), plan.pipeline)];
        if pipeline != bound.pipeline {
            self.device
                .cmd_bind_pipeline(commands, vk::PipelineBindPoint::GRAPHICS, pipeline);
            bound.pipeline = pipeline;
        }
        self.device
            .cmd_set_blend_constants(commands, &plan.blend_constant);
        let set = self.descriptor_cache[&plan.descriptors];
        if set != bound.set {
            self.device.cmd_bind_descriptor_sets(
                commands,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipeline_layout,
                0,
                &[set],
                &[],
            );
            bound.set = set;
        }
        self.device.cmd_push_constants(
            commands,
            self.pipeline_layout,
            vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
            0,
            &shader::pack_draw_push_constants_hdr_le(
                &plan.projection,
                plan.bone_offset,
                number as u32,
                hdr_flags,
                ui_scale,
            ),
        );
        match &plan.shape {
            Shape::Mesh(key) => {
                let gpu = &self.uploaded_meshes[key];
                self.device
                    .cmd_bind_vertex_buffers(commands, 0, &[gpu.vertex_buffer], &[0]);
                self.device.cmd_bind_index_buffer(
                    commands,
                    gpu.index_buffer,
                    0,
                    vk::IndexType::UINT32,
                );
                self.device
                    .cmd_draw_indexed(commands, gpu.index_count, 1, 0, 0, 0);
            }
            &Shape::Vertices { count: 0, .. } => {}
            &Shape::Vertices { first, count } => {
                self.device
                    .cmd_bind_vertex_buffers(commands, 0, &[self.quad_buffer], &[0]);
                self.device.cmd_draw(commands, count, 1, first, 0);
            }
        }
        if plan.clip.is_some() {
            let is_over = plan.pipeline.pass == TargetPass::Filter;
            let [width, height] = if is_over { self.picture().2 } else { [self.width, self.height] };
            self.limit(0, 0, width, height);
        }
    }

    /// Records that only this part is drawn in from here on.
    unsafe fn limit(&self, x: u32, y: u32, width: u32, height: u32) {
        let area = vk::Rect2D {
            offset: vk::Offset2D {
                x: x as i32,
                y: y as i32,
            },
            extent: vk::Extent2D { width, height },
        };
        self.device.cmd_set_scissor(self.command_buffer, 0, &[area]);
    }

    fn ensure_quad_buffer(&mut self, required_bytes: usize) -> Result<(), RenderError> {
        if required_bytes <= self.quad_capacity_bytes {
            return Ok(());
        }
        let new_cap = required_bytes.max(self.quad_capacity_bytes * 2).max(4096);
        let (buf, mem) = create_host_buffer(
            &self.instance,
            self.physical_device,
            &self.device,
            vk::BufferUsageFlags::VERTEX_BUFFER,
            &vec![0u8; new_cap],
        )?;
        unsafe {
            self.device.destroy_buffer(self.quad_buffer, None);
            self.device.free_memory(self.quad_memory, None);
        }
        self.quad_buffer = buf;
        self.quad_memory = mem;
        self.quad_capacity_bytes = new_cap;
        Ok(())
    }

    fn ensure_staging_buffer(&mut self, required_bytes: usize) -> Result<(), RenderError> {
        if required_bytes <= self.staging_capacity_bytes {
            return Ok(());
        }
        let new_cap = required_bytes
            .max(self.staging_capacity_bytes * 2)
            .max(65_536);
        let (buf, mem) = create_host_buffer(
            &self.instance,
            self.physical_device,
            &self.device,
            vk::BufferUsageFlags::TRANSFER_SRC,
            &vec![0u8; new_cap],
        )?;
        unsafe {
            self.device.destroy_buffer(self.staging_buffer, None);
            self.device.free_memory(self.staging_memory, None);
        }
        self.staging_buffer = buf;
        self.staging_memory = mem;
        self.staging_capacity_bytes = new_cap;
        Ok(())
    }

    fn ensure_filter_images(
        &mut self,
        sizes: &[[u32; 2]],
        needs_picture_copy: bool,
        needs_inplace: bool,
    ) -> Result<(), RenderError> {
        let (instance, physical_device) = (&self.instance, self.physical_device);
        let active_hdr = self.active_hdr();
        let color_format = self.active_color_format();
        let (image, view, size) = self.picture();
        if self.filter_images.is_none() {
            self.filter_images = Some(unsafe {
                filter::FilterImages::new(
                    &self.device,
                    color_format,
                    image,
                    view,
                    size,
                )?
            });
        }
        let Some(images) = &mut self.filter_images else {
            return Ok(());
        };
        if needs_picture_copy {
            unsafe { images.ensure_copy(instance, physical_device, &self.device)? };
        }
        if needs_inplace {
            unsafe {
                images.ensure_inplace(
                    &self.device,
                    self.material_buffer,
                    self.material_capacity_bytes,
                    || match self.ahead.take(Need::Inplace(active_hdr), true, &mut self.frame_cpu)? {
                        Made::Inplace(made) => Ok(*made),
                        _ => Err(RenderError::Vulkan(vk::Result::ERROR_UNKNOWN)),
                    },
                )?;
            }
        }
        // every frame is waited for, so none still uses the old ones
        if unsafe { images.resize(instance, physical_device, &self.device, sizes)? } {
            self.invalidate_image_sets();
        }
        Ok(())
    }

    /// Has an image for each of the frame's words, and gives those that are still to be drawn.
    fn ensure_composed(&mut self, words: &ui::Wanted) -> Result<Vec<ComposedKey>, RenderError> {
        let Some(images) = &mut self.filter_images else {
            return Ok(Vec::new());
        };
        let of = |(key, made): &(ComposedKey, Arc<Composition>)| {
            (*key, made.size.map(|side| side * key.times))
        };
        let wanted: Vec<_> = words.images.iter().map(of).collect();
        let (instance, physical_device) = (&self.instance, self.physical_device);
        // every frame is waited for, so none still uses the old ones
        let [new, gone] =
            unsafe { images.compose(instance, physical_device, &self.device, &wanted)? };
        if !gone.is_empty() {
            let mut sets = std::mem::take(&mut self.descriptor_cache);
            self.free_sets_of(&mut sets, |key| {
                key.iter().any(
                    |(reads, _)| matches!(reads, Some(Reads::Composed(key)) if gone.contains(key)),
                )
            });
            self.descriptor_cache = sets;
        }
        Ok(new)
    }

    fn upload_to_host_memory(
        &self,
        memory: vk::DeviceMemory,
        bytes: &[u8],
    ) -> Result<(), RenderError> {
        unsafe {
            let ptr = self.device.map_memory(
                memory,
                0,
                bytes.len() as vk::DeviceSize,
                vk::MemoryMapFlags::empty(),
            )? as *mut u8;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            self.device.unmap_memory(memory);
        }
        Ok(())
    }

    fn ensure_bone_buffer(&mut self, required_bytes: usize) -> Result<(), RenderError> {
        if required_bytes <= self.bone_capacity_bytes {
            return Ok(());
        }
        let new_cap = required_bytes.max(self.bone_capacity_bytes * 2).max(4096);
        let (buf, mem) = create_host_buffer(
            &self.instance,
            self.physical_device,
            &self.device,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            &vec![0u8; new_cap],
        )?;
        unsafe {
            self.device.destroy_buffer(self.bone_buffer, None);
            self.device.free_memory(self.bone_memory, None);
        }
        self.bone_buffer = buf;
        self.bone_memory = mem;
        self.bone_capacity_bytes = new_cap;
        self.rebind_storage_buffer(0, self.bone_buffer, self.bone_capacity_bytes);
        Ok(())
    }

    fn ensure_material_buffer(&mut self, required_bytes: usize) -> Result<(), RenderError> {
        if required_bytes <= self.material_capacity_bytes {
            return Ok(());
        }
        let new_cap = required_bytes
            .max(self.material_capacity_bytes * 2)
            .max(shader::GPU_MATERIAL_BYTES * 64);
        let (buf, mem) = create_host_buffer(
            &self.instance,
            self.physical_device,
            &self.device,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            &vec![0u8; new_cap],
        )?;
        unsafe {
            self.device.destroy_buffer(self.material_buffer, None);
            self.device.free_memory(self.material_memory, None);
        }
        self.material_buffer = buf;
        self.material_memory = mem;
        self.material_capacity_bytes = new_cap;
        self.rebind_storage_buffer(1, self.material_buffer, self.material_capacity_bytes);
        Ok(())
    }

    fn ensure_table_buffer(&mut self, required_bytes: usize) -> Result<(), RenderError> {
        if required_bytes <= self.table_capacity_bytes {
            return Ok(());
        }
        let new_cap = required_bytes.max(self.table_capacity_bytes * 2);
        let (buf, mem) = create_host_buffer(
            &self.instance,
            self.physical_device,
            &self.device,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            &vec![0u8; new_cap],
        )?;
        unsafe {
            self.device.destroy_buffer(self.table_buffer, None);
            self.device.free_memory(self.table_memory, None);
        }
        self.table_buffer = buf;
        self.table_memory = mem;
        self.table_capacity_bytes = new_cap;
        self.rebind_storage_buffer(9, self.table_buffer, self.table_capacity_bytes);
        Ok(())
    }

    fn rebind_storage_buffer(&self, binding: u32, buffer: vk::Buffer, range: usize) {
        if self.descriptor_cache.is_empty() {
            return;
        }
        let info = [vk::DescriptorBufferInfo {
            buffer,
            offset: 0,
            range: range as vk::DeviceSize,
        }];
        let writes: Vec<_> = self
            .descriptor_cache
            .values()
            .map(|&dst_set| {
                vk::WriteDescriptorSet::default()
                    .dst_set(dst_set)
                    .dst_binding(binding)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&info)
            })
            .collect();
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }
    }

    fn get_or_create_sampler(&mut self, key: SamplerKey) -> Result<vk::Sampler, RenderError> {
        let (wrap, filter, allow_aniso) = key;
        if let Some(&s) = self.samplers.get(&key) {
            return Ok(s);
        }
        let mode = |w: WrapMode| match w {
            WrapMode::Clamp => vk::SamplerAddressMode::CLAMP_TO_EDGE,
            WrapMode::Border => vk::SamplerAddressMode::CLAMP_TO_BORDER,
            WrapMode::Repeat => vk::SamplerAddressMode::REPEAT,
            WrapMode::Mirror => vk::SamplerAddressMode::MIRRORED_REPEAT,
        };
        let texels = |linear| match linear {
            true => vk::Filter::LINEAR,
            false => vk::Filter::NEAREST,
        };
        let most_bias = unsafe {
            let of = self
                .instance
                .get_physical_device_properties(self.physical_device);
            of.limits.max_sampler_lod_bias
        };
        let anisotropy = allow_aniso && filter.linear_minify && self.max_anisotropy > 1.0;
        let sampler = unsafe {
            self.device.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(texels(filter.linear_magnify))
                    .min_filter(texels(filter.linear_minify))
                    .mipmap_mode(if filter.linear_mipmaps {
                        vk::SamplerMipmapMode::LINEAR
                    } else {
                        vk::SamplerMipmapMode::NEAREST
                    })
                    .mip_lod_bias(
                        (f32::from(filter.bias) / 256.0
                            + if allow_aniso { self.mip_lod_bias + self.upscaled_bias } else { 0.0 })
                        .clamp(-most_bias, most_bias),
                    )
                    .min_lod(f32::from(filter.levels[0]))
                    .max_lod(f32::from(filter.levels[1]))
                    .border_color(match filter.border {
                        BorderColor::Transparent => vk::BorderColor::FLOAT_TRANSPARENT_BLACK,
                        BorderColor::Black => vk::BorderColor::FLOAT_OPAQUE_BLACK,
                        BorderColor::White => vk::BorderColor::FLOAT_OPAQUE_WHITE,
                    })
                    .address_mode_u(mode(wrap[0]))
                    .address_mode_v(mode(wrap[1]))
                    .address_mode_w(vk::SamplerAddressMode::REPEAT)
                    .anisotropy_enable(anisotropy)
                    .max_anisotropy(if anisotropy { self.max_anisotropy } else { 1.0 }),
                None,
            )?
        };
        self.samplers.insert(key, sampler);
        Ok(sampler)
    }

    fn get_or_create_descriptor_set(
        &mut self,
        key: DescriptorKey,
    ) -> Result<vk::DescriptorSet, RenderError> {
        if let Some(&set) = self.descriptor_cache.get(&key) {
            self.frame_cpu.descriptor_hits += 1;
            return Ok(set);
        }
        self.frame_cpu.descriptor_misses += 1;
        let s0 = self.get_or_create_sampler(key[0].1)?;
        let s1 = self.get_or_create_sampler(key[1].1)?;
        let s2 = self.get_or_create_sampler(key[2].1)?;
        // a unit's texture is bound as what it is, and white as what it is not
        let view_as = |reads: Option<Reads>, cube: bool| -> vk::ImageView {
            let fallback = if cube {
                &self.fallback_cube
            } else {
                &self.fallback_texture
            };
            let t = match (reads, &self.filter_images) {
                (Some(Reads::Image(image)), Some(images)) if !cube => {
                    return images.view(image).unwrap_or(fallback.view)
                }
                (Some(Reads::PictureCopy), Some(images)) if !cube => {
                    return images.copy_view().unwrap_or(fallback.view)
                }
                (Some(Reads::Composed(key)), Some(images)) if !cube => {
                    return images.composed_view(key).unwrap_or(fallback.view)
                }
                (Some(Reads::Texture(key)), _) => Some(key),
                _ => None,
            };
            t.and_then(|k| self.uploaded_textures.get(&k))
                .filter(|g| g.cube == cube)
                .map_or(fallback.view, |g| g.view)
        };
        let view_for = |t| view_as(t, false);
        let layouts = [self.descriptor_set_layout];
        let set = unsafe {
            self.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.descriptor_pool)
                    .set_layouts(&layouts),
            )?[0]
        };
        let bone_info = [vk::DescriptorBufferInfo {
            buffer: self.bone_buffer,
            offset: 0,
            range: self.bone_capacity_bytes as vk::DeviceSize,
        }];
        let mat_info = [vk::DescriptorBufferInfo {
            buffer: self.material_buffer,
            offset: 0,
            range: self.material_capacity_bytes as vk::DeviceSize,
        }];
        let img0 = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: view_for(key[0].0),
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }];
        let img1 = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: view_for(key[1].0),
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }];
        let img2 = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: view_for(key[2].0),
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }];
        let cube0 = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: view_as(key[0].0, true),
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }];
        let table_info = [vk::DescriptorBufferInfo {
            buffer: self.table_buffer,
            offset: 0,
            range: self.table_capacity_bytes as vk::DeviceSize,
        }];
        let samp0 = [vk::DescriptorImageInfo {
            sampler: s0,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        }];
        let samp1 = [vk::DescriptorImageInfo {
            sampler: s1,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        }];
        let samp2 = [vk::DescriptorImageInfo {
            sampler: s2,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::UNDEFINED,
        }];
        unsafe {
            self.device.update_descriptor_sets(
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
                        .buffer_info(&mat_info),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(2)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&img0),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(3)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&img1),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(4)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&img2),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(8)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&cube0),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(9)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(&table_info),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(5)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(&samp0),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(6)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(&samp1),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(7)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(&samp2),
                ],
                &[],
            );
        }
        self.descriptor_cache.insert(key, set);
        Ok(set)
    }

    /// What the scene is drawn to now.
    fn attachments(&self) -> Attachments {
        Attachments {
            samples: self.samples,
            normal: self.with_normal,
            material: self.with_material,
            depth_store: self.with_depth_store,
            hdr: self.active_hdr(),
        }
    }

    /// The normals, materials and kept depth that the effects need.
    fn wanted_attachments(&self) -> [bool; 3] {
        let material = (self.rt_shadows || self.rt_reflections > 0.0) && self.ray_tracing;
        let normal = material || self.ao_strength > 0.0 || self.shadow_resolution > 0;
        let has_post = self.motion_blur || self.chromatic_aberration || self.film_grain;
        [normal, material, normal || has_post || self.motion_vectors || self.upscaling != Upscaling::Off]
    }

    /// Has threads make every pipeline that the game can need with the settings as they are. Call it again when
    /// they change. Without it each is made for the first picture that needs it, which waits for it.
    pub fn make_pipelines_ahead(&mut self) {
        let [normal, material, depth_store] = self.wanted_attachments();
        let hdr = self.hdr.enabled;
        let upscales = self.upscaling != Upscaling::Off;
        // menus are drawn as without upscaling
        let samples = if upscales { vk::SampleCountFlags::TYPE_1 } else { self.wanted_samples };
        let scene = Attachments { samples, normal, material, depth_store, hdr };
        let menu = Some(Attachments { samples: self.wanted_samples, ..scene }).filter(|menu| menu.samples != samples);
        let has_post = self.motion_blur || self.chromatic_aberration || self.film_grain || hdr;
        let effects = [
            (material && self.rt_pass.is_none(), Need::RayTracing(hdr)),
            (self.ao_strength > 0.0 && self.ao_pass.is_none(), Need::Occlusion(hdr)),
            (self.shadow_resolution > 0 && self.shadow_pass.is_none(), Need::ShadowMap(hdr)),
            (has_post && self.post_pass.is_none(), Need::Post(hdr)),
            ((self.motion_vectors || upscales) && self.motion_pass.is_none(), Need::Motion),
            (upscales && self.upscaler.is_none(), Need::Upscaler(hdr)),
            (normal || has_post || upscales, Need::Translucent(samples, hdr)),
            (menu.is_some() && (normal || has_post), Need::Translucent(self.wanted_samples, hdr)),
            (true, Need::FusedBloom(hdr)),
            (true, Need::Inplace(hdr)),
        ];
        let effects = effects.into_iter().filter(|&(is_wanted, _)| is_wanted).map(|(_, need)| need);
        let pipelines = |scene, splits| listed::for_scene(scene, splits).into_iter().map(move |key| Need::pipeline(scene, key));
        let menus = menu.into_iter().flat_map(|menu| pipelines(menu, false));
        self.ahead.start(effects.chain(pipelines(scene, upscales)).chain(menus));
    }

    /// How many of those are not made yet.
    pub fn pipelines_left(&self) -> usize {
        self.ahead.left()
    }

    /// Has the pipelines made that are not there yet, all at once.
    fn ensure_pipelines(&mut self, keys: impl Iterator<Item = PipelineKey>) -> Result<(), RenderError> {
        let active_hdr = self.active_hdr();
        let mut new = BTreeSet::new();
        for key in keys {
            if self.pipelines.contains_key(&(active_hdr, key)) {
                self.frame_cpu.pipeline_hits += 1;
            } else {
                new.insert(key);
            }
        }
        if new.is_empty() {
            return Ok(());
        }
        let scene = self.attachments();
        let needs: Vec<Need> = new.iter().map(|&key| Need::pipeline(scene, key)).collect();
        self.ahead.get(&needs, &mut self.frame_cpu)?;
        for (key, need) in new.into_iter().zip(needs) {
            if let Some(pipeline) = self.ahead.pipeline(need) {
                listed::record(key);
                self.pipelines.insert((active_hdr, key), pipeline);
            }
        }
        Ok(())
    }

    unsafe fn create_resources(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        queue: vk::Queue,
        queue_family: u32,
        width: u32,
        height: u32,
    ) -> Result<RendererResources, RenderError> {
        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(queue_family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let command_pool = device.create_command_pool(&pool_info, None)?;
        let command_buffer = device.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(command_pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1),
        )?[0];
        let fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;

        let samples = vk::SampleCountFlags::TYPE_1;
        let depth = depth_format(instance, physical_device);
        let render_pass =
            create_scene_pass(device, COLOR_FORMAT, depth, samples, false, false, false)?;

        let targets = create_render_targets(
            instance,
            physical_device,
            device,
            render_pass,
            COLOR_FORMAT,
            vk::SampleCountFlags::TYPE_1,
            false,
            false,
            false,
            width,
            height,
        )?;
        let color_image = targets.color_image;
        let color_memory = targets.color_memory;
        let color_view = targets.color_view;
        let depth_image = targets.depth_image;
        let depth_memory = targets.depth_memory;
        let depth_view = targets.depth_view;
        let framebuffer = targets.framebuffer;
        let smooth = targets.smooth;
        let readback_buffer = targets.readback_buffer;
        let readback_memory = targets.readback_memory;

        let dsl_bindings = [
            vk::DescriptorSetLayoutBinding {
                binding: 0,
                descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::VERTEX,
                ..Default::default()
            },
            vk::DescriptorSetLayoutBinding {
                binding: 1,
                descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                ..Default::default()
            },
            vk::DescriptorSetLayoutBinding {
                binding: 2,
                descriptor_type: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::FRAGMENT,
                ..Default::default()
            },
            vk::DescriptorSetLayoutBinding {
                binding: 3,
                descriptor_type: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::FRAGMENT,
                ..Default::default()
            },
            vk::DescriptorSetLayoutBinding {
                binding: 4,
                descriptor_type: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::FRAGMENT,
                ..Default::default()
            },
            vk::DescriptorSetLayoutBinding {
                binding: 5,
                descriptor_type: vk::DescriptorType::SAMPLER,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::FRAGMENT,
                ..Default::default()
            },
            vk::DescriptorSetLayoutBinding {
                binding: 6,
                descriptor_type: vk::DescriptorType::SAMPLER,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::FRAGMENT,
                ..Default::default()
            },
            vk::DescriptorSetLayoutBinding {
                binding: 7,
                descriptor_type: vk::DescriptorType::SAMPLER,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::FRAGMENT,
                ..Default::default()
            },
            vk::DescriptorSetLayoutBinding {
                binding: 8,
                descriptor_type: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::FRAGMENT,
                ..Default::default()
            },
            vk::DescriptorSetLayoutBinding {
                binding: 9,
                descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::FRAGMENT,
                ..Default::default()
            },
        ];
        let descriptor_set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&dsl_bindings),
            None,
        )?;
        let pool_sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: MAX_DESCRIPTOR_SETS * 3,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: MAX_DESCRIPTOR_SETS * 4,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLER,
                descriptor_count: MAX_DESCRIPTOR_SETS * 3,
            },
        ];
        let descriptor_pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .flags(vk::DescriptorPoolCreateFlags::FREE_DESCRIPTOR_SET)
                .max_sets(MAX_DESCRIPTOR_SETS)
                .pool_sizes(&pool_sizes),
            None,
        )?;

        let bone_capacity_bytes = 4096;
        let (bone_buffer, bone_memory) = create_host_buffer(
            instance,
            physical_device,
            device,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            &vec![0u8; bone_capacity_bytes],
        )?;
        let material_capacity_bytes = shader::GPU_MATERIAL_BYTES * 64;
        let (material_buffer, material_memory) = create_host_buffer(
            instance,
            physical_device,
            device,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            &vec![0u8; material_capacity_bytes],
        )?;

        let table_capacity_bytes = shader::GPU_TABLE_BYTES * 16;
        let (table_buffer, table_memory) = create_host_buffer(
            instance,
            physical_device,
            device,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            &vec![0u8; table_capacity_bytes],
        )?;

        let white: &[Vec<u8>] = &[vec![255; 4]];
        let fallback_cube = upload_gpu_texture(
            instance,
            physical_device,
            device,
            queue,
            command_buffer,
            fence,
            ResourceVersion(0),
            1,
            1,
            &[white; 6],
        )?;
        let fallback_texture = upload_gpu_texture(
            instance,
            physical_device,
            device,
            queue,
            command_buffer,
            fence,
            ResourceVersion(0),
            1,
            1,
            &[white],
        )?;

        compiled::start();

        let set_layouts = [descriptor_set_layout];
        let push_ranges = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
            offset: 0,
            size: shader::DRAW_PUSH_CONSTANT_BYTES,
        }];
        let pipeline_layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&set_layouts)
                .push_constant_ranges(&push_ranges),
            None,
        )?;

        Ok(RendererResources {
            command_pool,
            command_buffer,
            fence,
            render_pass,
            color_image,
            color_memory,
            color_view,
            depth_image,
            depth_memory,
            depth_view,
            framebuffer,
            smooth,
            readback_buffer,
            readback_memory,
            descriptor_set_layout,
            descriptor_pool,
            pipeline_layout,
            bone_buffer,
            bone_memory,
            bone_capacity_bytes,
            material_buffer,
            material_memory,
            material_capacity_bytes,
            table_buffer,
            table_memory,
            table_capacity_bytes,
            fallback_texture,
            fallback_cube,
        })
    }
}

impl Drop for UnlitRenderer {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            if let Some(window) = &mut self.window {
                window.destroy(&self.device);
            }
            for gpu in self.uploaded_meshes.values() {
                gpu.destroy(&self.device);
            }
            for tex in self.uploaded_textures.values() {
                tex.destroy(&self.device);
            }
            self.fallback_texture.destroy(&self.device);
            self.fallback_cube.destroy(&self.device);
            if let Some(images) = &self.filter_images {
                images.destroy(&self.device);
            }
            if let Some(mut ao) = self.ao_pass.take() {
                ao.destroy(&self.device);
            }
            if let Some(mut shadow) = self.shadow_pass.take() {
                shadow.destroy(&self.device);
            }
            if let Some(mut rt) = self.rt_pass.take() {
                rt.destroy(&self.device);
            }
            if let Some(mut post) = self.post_pass.take() {
                post.destroy(&self.device);
            }
            if let Some(mut motion) = self.motion_pass.take() {
                motion.destroy(&self.device);
            }
            if let Some(mut upscaler) = self.upscaler.take() {
                upscaler.destroy(&self.device);
            }
            if let Some(timer) = self.gpu_timer.take() {
                timer.destroy(&self.device);
            }
            if let Some(mut tp) = self.translucent_pass.take() {
                tp.destroy(&self.device);
            }
            if let Some(mut surface) = self.surface_pass.take() {
                surface.destroy(&self.device);
            }
            self.device.destroy_buffer(self.quad_buffer, None);
            self.device.free_memory(self.quad_memory, None);
            self.device.destroy_buffer(self.staging_buffer, None);
            self.device.free_memory(self.staging_memory, None);
            self.device.destroy_buffer(self.table_buffer, None);
            self.device.free_memory(self.table_memory, None);
            for &sampler in self.samplers.values() {
                self.device.destroy_sampler(sampler, None);
            }
            self.ahead.destroy();
            if let Some(second) = self.second.take() {
                second.destroy(&self.device);
            }
            if let Some(work) = self.second_work.take() {
                work.destroy(&self.device);
            }
            self.device.destroy_buffer(self.material_buffer, None);
            self.device.free_memory(self.material_memory, None);
            self.device.destroy_buffer(self.bone_buffer, None);
            self.device.free_memory(self.bone_memory, None);
            self.device
                .destroy_pipeline_layout(self.pipeline_layout, None);
            self.device
                .destroy_descriptor_pool(self.descriptor_pool, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptor_set_layout, None);
            if self.readback_buffer != vk::Buffer::null() {
                self.device.destroy_buffer(self.readback_buffer, None);
                self.device.free_memory(self.readback_memory, None);
            }
            self.device.destroy_framebuffer(self.framebuffer, None);
            if let Some(smooth) = self.smooth.take() {
                smooth.destroy(&self.device);
            }
            if let Some(scratch) = self.scratch_color.take() {
                destroy_scene_image(&self.device, scratch);
            }
            if let Some(mat) = self.material_target.take() {
                destroy_scene_image(&self.device, mat);
            }
            if let Some(norm) = self.normal.take() {
                destroy_scene_image(&self.device, norm);
            }
            self.device.destroy_image_view(self.depth_view, None);
            self.device.destroy_image(self.depth_image, None);
            self.device.free_memory(self.depth_memory, None);
            self.device.destroy_image_view(self.color_view, None);
            self.device.destroy_image(self.color_image, None);
            self.device.free_memory(self.color_memory, None);
            if let Some(beside_rp) = self.beside_render_pass.take() {
                self.device.destroy_render_pass(beside_rp, None);
            }
            self.device.destroy_render_pass(self.render_pass, None);
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.command_pool, None);
            if self.host.is_none() {
                self.device.destroy_device(None);
                self.instance.destroy_instance(None);
            }
        }
    }
}

struct RendererResources {
    command_pool: vk::CommandPool,
    command_buffer: vk::CommandBuffer,
    fence: vk::Fence,
    render_pass: vk::RenderPass,
    color_image: vk::Image,
    color_memory: vk::DeviceMemory,
    color_view: vk::ImageView,
    depth_image: vk::Image,
    depth_memory: vk::DeviceMemory,
    depth_view: vk::ImageView,
    framebuffer: vk::Framebuffer,
    smooth: Option<Smooth>,
    readback_buffer: vk::Buffer,
    readback_memory: vk::DeviceMemory,
    descriptor_set_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    pipeline_layout: vk::PipelineLayout,
    bone_buffer: vk::Buffer,
    bone_memory: vk::DeviceMemory,
    bone_capacity_bytes: usize,
    material_buffer: vk::Buffer,
    material_memory: vk::DeviceMemory,
    material_capacity_bytes: usize,
    table_buffer: vk::Buffer,
    table_memory: vk::DeviceMemory,
    table_capacity_bytes: usize,
    fallback_texture: GpuTexture,
    fallback_cube: GpuTexture,
}

fn map_compare(op: CompareOp) -> vk::CompareOp {
    match op {
        CompareOp::Never => vk::CompareOp::NEVER,
        CompareOp::Always => vk::CompareOp::ALWAYS,
        CompareOp::Equal => vk::CompareOp::EQUAL,
        CompareOp::NotEqual => vk::CompareOp::NOT_EQUAL,
        CompareOp::Less => vk::CompareOp::LESS,
        CompareOp::LessEqual => vk::CompareOp::LESS_OR_EQUAL,
        CompareOp::Greater => vk::CompareOp::GREATER,
        CompareOp::GreaterEqual => vk::CompareOp::GREATER_OR_EQUAL,
    }
}

fn map_blend_op(op: BlendOp) -> vk::BlendOp {
    match op {
        BlendOp::Add => vk::BlendOp::ADD,
        BlendOp::Subtract => vk::BlendOp::SUBTRACT,
        BlendOp::ReverseSubtract => vk::BlendOp::REVERSE_SUBTRACT,
        BlendOp::Min => vk::BlendOp::MIN,
        BlendOp::Max => vk::BlendOp::MAX,
    }
}

fn map_blend_factor(f: BlendFactor) -> vk::BlendFactor {
    match f {
        BlendFactor::Zero => vk::BlendFactor::ZERO,
        BlendFactor::One => vk::BlendFactor::ONE,
        BlendFactor::SrcColor => vk::BlendFactor::SRC_COLOR,
        BlendFactor::OneMinusSrcColor => vk::BlendFactor::ONE_MINUS_SRC_COLOR,
        BlendFactor::DstColor => vk::BlendFactor::DST_COLOR,
        BlendFactor::OneMinusDstColor => vk::BlendFactor::ONE_MINUS_DST_COLOR,
        BlendFactor::SrcAlpha => vk::BlendFactor::SRC_ALPHA,
        BlendFactor::OneMinusSrcAlpha => vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
        BlendFactor::DstAlpha => vk::BlendFactor::DST_ALPHA,
        BlendFactor::OneMinusDstAlpha => vk::BlendFactor::ONE_MINUS_DST_ALPHA,
        BlendFactor::ConstantColor => vk::BlendFactor::CONSTANT_COLOR,
        BlendFactor::OneMinusConstantColor => vk::BlendFactor::ONE_MINUS_CONSTANT_COLOR,
        BlendFactor::ConstantAlpha => vk::BlendFactor::CONSTANT_ALPHA,
        BlendFactor::OneMinusConstantAlpha => vk::BlendFactor::ONE_MINUS_CONSTANT_ALPHA,
        BlendFactor::SrcAlphaSaturate => vk::BlendFactor::SRC_ALPHA_SATURATE,
    }
}

#[allow(clippy::too_many_arguments)]
/// `layers` has one image, or the six of a cube. Each has the same number of levels.
unsafe fn upload_gpu_texture(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: &ash::Device,
    queue: vk::Queue,
    command_buffer: vk::CommandBuffer,
    fence: vk::Fence,
    version: ResourceVersion,
    width: u32,
    height: u32,
    layers: &[&[Vec<u8>]],
) -> Result<GpuTexture, RenderError> {
    let count = layers.len() as u32;
    let levels = layers[0].len() as u32;
    let mut regions = Vec::new();
    let mut at = 0;
    for (layer, images) in layers.iter().enumerate() {
        for (level, image) in images.iter().enumerate() {
            regions.push(
                vk::BufferImageCopy::default()
                    .buffer_offset(at)
                    .image_subresource(vk::ImageSubresourceLayers {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        mip_level: level as u32,
                        base_array_layer: layer as u32,
                        layer_count: 1,
                    })
                    .image_extent(vk::Extent3D {
                        width: (width >> level).max(1),
                        height: (height >> level).max(1),
                        depth: 1,
                    }),
            );
            at += image.len() as vk::DeviceSize;
        }
    }
    let (staging_buf, staging_mem) = create_host_buffer(
        instance,
        physical_device,
        device,
        vk::BufferUsageFlags::TRANSFER_SRC,
        &layers.concat().concat(),
    )?;
    let (image, memory, view) = match create_image_and_view(
        instance,
        physical_device,
        device,
        width,
        height,
        count,
        levels,
        COLOR_FORMAT,
        vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
        vk::ImageAspectFlags::COLOR,
    ) {
        Ok(triple) => triple,
        Err(err) => {
            device.destroy_buffer(staging_buf, None);
            device.free_memory(staging_mem, None);
            return Err(err);
        }
    };

    device.reset_command_buffer(command_buffer, vk::CommandBufferResetFlags::empty())?;
    device.begin_command_buffer(
        command_buffer,
        &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
    )?;
    device.cmd_pipeline_barrier(
        command_buffer,
        vk::PipelineStageFlags::TOP_OF_PIPE,
        vk::PipelineStageFlags::TRANSFER,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .image(image)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: levels,
                base_array_layer: 0,
                layer_count: count,
            })],
    );
    device.cmd_copy_buffer_to_image(
        command_buffer,
        staging_buf,
        image,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        &regions,
    );
    device.cmd_pipeline_barrier(
        command_buffer,
        vk::PipelineStageFlags::TRANSFER,
        vk::PipelineStageFlags::FRAGMENT_SHADER,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::SHADER_READ)
            .image(image)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: levels,
                base_array_layer: 0,
                layer_count: count,
            })],
    );
    device.end_command_buffer(command_buffer)?;
    let cmd_bufs = [command_buffer];
    device.queue_submit(
        queue,
        &[vk::SubmitInfo::default().command_buffers(&cmd_bufs)],
        fence,
    )?;
    device.wait_for_fences(&[fence], true, u64::MAX)?;
    device.reset_fences(&[fence])?;
    device.destroy_buffer(staging_buf, None);
    device.free_memory(staging_mem, None);

    Ok(GpuTexture {
        version,
        image,
        memory,
        view,
        cube: count == 6,
    })
}

type SceneImage = (vk::Image, vk::DeviceMemory, vk::ImageView);

unsafe fn destroy_scene_image(device: &ash::Device, (image, memory, view): SceneImage) {
    device.destroy_image_view(view, None);
    device.destroy_image(image, None);
    device.free_memory(memory, None);
}

/// Multisampled attachments before the scene resolve.
pub(crate) struct Smooth {
    pub(crate) color: SceneImage,
    pub(crate) depth: SceneImage,
    pub(crate) normal: Option<SceneImage>,
    pub(crate) material: Option<SceneImage>,
}

impl Smooth {
    unsafe fn destroy(&self, device: &ash::Device) {
        for image in [self.color, self.depth] {
            destroy_scene_image(device, image);
        }
        if let Some(normal) = self.normal {
            destroy_scene_image(device, normal);
        }
        if let Some(material) = self.material {
            destroy_scene_image(device, material);
        }
    }
}

/// What a scene is drawn to, for a pass of as many samples.
#[allow(clippy::too_many_arguments)]
unsafe fn create_scene_framebuffer(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: &ash::Device,
    render_pass: vk::RenderPass,
    color_format: vk::Format,
    samples: vk::SampleCountFlags,
    [color_view, depth_view]: [vk::ImageView; 2],
    normal_view: Option<vk::ImageView>,
    material_view: Option<vk::ImageView>,
    with_depth_store: bool,
    [width, height]: [u32; 2],
) -> Result<(vk::Framebuffer, Option<Smooth>), RenderError> {
    let with_depth_store = with_depth_store || normal_view.is_some();
    let image = |format, usage, aspect| {
        create_sampled_image(
            instance,
            physical_device,
            device,
            samples,
            width,
            height,
            1,
            1,
            format,
            usage,
            aspect,
        )
    };
    let smooth = if samples == vk::SampleCountFlags::TYPE_1 {
        None
    } else {
        let color = image(
            color_format,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSIENT_ATTACHMENT,
            vk::ImageAspectFlags::COLOR,
        )?;
        // MSAA depth only needs to survive past the scene pass when post-opaque effects split
        // translucent draws (i.e., when normals are active). Otherwise mark it transient.
        let depth_usage = if normal_view.is_some() {
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
        } else {
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
                | vk::ImageUsageFlags::TRANSIENT_ATTACHMENT
        };
        let depth = match image(
            depth_format(instance, physical_device),
            depth_usage,
            vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL,
        ) {
            Ok(depth) => depth,
            Err(error) => {
                destroy_scene_image(device, color);
                return Err(error);
            }
        };
        let normal = if normal_view.is_some() {
            match image(
                NORMAL_FORMAT,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSIENT_ATTACHMENT,
                vk::ImageAspectFlags::COLOR,
            ) {
                Ok(normal) => Some(normal),
                Err(error) => {
                    destroy_scene_image(device, color);
                    destroy_scene_image(device, depth);
                    return Err(error);
                }
            }
        } else {
            None
        };
        let material = if material_view.is_some() {
            match image(
                material_surface::MATERIAL_FORMAT,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSIENT_ATTACHMENT,
                vk::ImageAspectFlags::COLOR,
            ) {
                Ok(m) => Some(m),
                Err(error) => {
                    destroy_scene_image(device, color);
                    destroy_scene_image(device, depth);
                    if let Some(n) = normal {
                        destroy_scene_image(device, n);
                    }
                    return Err(error);
                }
            }
        } else {
            None
        };
        Some(Smooth {
            color,
            depth,
            normal,
            material,
        })
    };
    let mut views = match &smooth {
        Some(smooth) if with_depth_store => vec![smooth.color.2, smooth.depth.2, color_view, depth_view],
        Some(smooth) => vec![smooth.color.2, smooth.depth.2, color_view],
        None => vec![color_view, depth_view],
    };
    if let Some(norm_view) = normal_view {
        if let Some(smooth) = &smooth {
            views.push(smooth.normal.expect("smooth normal").2);
        }
        views.push(norm_view);
    }
    if let Some(mat_view) = material_view {
        if let Some(smooth) = &smooth {
            views.push(smooth.material.expect("smooth material").2);
        }
        views.push(mat_view);
    }
    let info = vk::FramebufferCreateInfo::default()
        .render_pass(render_pass)
        .attachments(&views)
        .width(width)
        .height(height)
        .layers(1);
    match device.create_framebuffer(&info, None) {
        Ok(framebuffer) => Ok((framebuffer, smooth)),
        Err(error) => {
            if let Some(smooth) = smooth {
                smooth.destroy(device);
            }
            Err(RenderError::Vulkan(error))
        }
    }
}

/// The pass a scene is drawn in. With several samples it ends by merging them into the picture
/// (and depth when a downstream effect reads it).
unsafe fn create_scene_pass(
    device: &ash::Device,
    color_format: vk::Format,
    depth_format: vk::Format,
    samples: vk::SampleCountFlags,
    with_normal: bool,
    with_material: bool,
    with_depth_store: bool,
) -> Result<vk::RenderPass, RenderError> {
    let with_normal = with_normal || with_material;
    let with_depth_store = with_depth_store || with_normal;
    if samples != vk::SampleCountFlags::TYPE_1 {
        return create_smooth_pass(
            device,
            color_format,
            depth_format,
            samples,
            with_normal,
            with_material,
            with_depth_store,
        );
    }
    let depth_store_op = if with_depth_store {
        vk::AttachmentStoreOp::STORE
    } else {
        vk::AttachmentStoreOp::DONT_CARE
    };
    let mut attachments = vec![
        vk::AttachmentDescription::default()
            .format(color_format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
        vk::AttachmentDescription::default()
            .format(depth_format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(depth_store_op)
            .stencil_load_op(vk::AttachmentLoadOp::CLEAR)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL),
    ];
    let mut color_ref = vec![vk::AttachmentReference {
        attachment: 0,
        layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    }];
    if with_normal {
        let idx = attachments.len() as u32;
        attachments.push(
            vk::AttachmentDescription::default()
                .format(NORMAL_FORMAT)
                .samples(samples)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .final_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
        );
        color_ref.push(vk::AttachmentReference {
            attachment: idx,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        });
    }
    if with_material {
        let idx = attachments.len() as u32;
        attachments.push(
            vk::AttachmentDescription::default()
                .format(material_surface::MATERIAL_FORMAT)
                .samples(samples)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .final_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
        );
        color_ref.push(vk::AttachmentReference {
            attachment: idx,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        });
    }
    let depth_ref = vk::AttachmentReference {
        attachment: 1,
        layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
    };
    let subpasses = [vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(&color_ref)
        .depth_stencil_attachment(&depth_ref)];
    let deps = [
        // whoever still reads the last picture is done before this one is drawn over it
        vk::SubpassDependency::default()
            .src_subpass(vk::SUBPASS_EXTERNAL)
            .dst_subpass(0)
            .src_stage_mask(
                vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::TRANSFER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                    | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            )
            .dst_stage_mask(
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                    | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
            )
            .src_access_mask(
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                    | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
            )
            .dst_access_mask(
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                    | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                    | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
            ),
        vk::SubpassDependency::default()
            .src_subpass(0)
            .dst_subpass(vk::SUBPASS_EXTERNAL)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_stage_mask(vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::FRAGMENT_SHADER)
            .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::SHADER_READ),
    ];
    let made = device.create_render_pass(
        &vk::RenderPassCreateInfo::default()
            .attachments(&attachments)
            .subpasses(&subpasses)
            .dependencies(&deps),
        None,
    )?;
    Ok(made)
}

unsafe fn create_smooth_pass(
    device: &ash::Device,
    color_format: vk::Format,
    depth_format: vk::Format,
    samples: vk::SampleCountFlags,
    with_normal: bool,
    with_material: bool,
    with_depth_store: bool,
) -> Result<vk::RenderPass, RenderError> {
    let with_normal = with_normal || with_material;
    let with_depth_store = with_depth_store || with_normal;
    use vk::{AccessFlags as Access, PipelineStageFlags as Stage};
    const COLOR: vk::ImageLayout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
    const DEPTH: vk::ImageLayout = vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL;
    let drawn = |format, layout| {
        vk::AttachmentDescription2::default()
            .format(format)
            .samples(samples)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::DONT_CARE)
            .stencil_load_op(vk::AttachmentLoadOp::CLEAR)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(layout)
    };
    let merged = |format, layout| {
        vk::AttachmentDescription2::default()
            .format(format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(layout)
    };
    // MSAA depth only needs to be stored when the MSAA translucent pass will reload it (when
    // screen-space effects split translucent draws, i.e., `with_normal`).
    let msaa_depth_store = if with_normal {
        vk::AttachmentStoreOp::STORE
    } else {
        vk::AttachmentStoreOp::DONT_CARE
    };
    let drawn_depth = vk::AttachmentDescription2::default()
        .format(depth_format)
        .samples(samples)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(msaa_depth_store)
        .stencil_load_op(vk::AttachmentLoadOp::CLEAR)
        .stencil_store_op(msaa_depth_store)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .final_layout(DEPTH);
    let mut attachments = vec![
        drawn(color_format, COLOR),
        drawn_depth,
        merged(color_format, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
    ];
    if with_depth_store {
        attachments.push(merged(depth_format, DEPTH));
    }
    let reference = |attachment, layout, aspect| {
        vk::AttachmentReference2::default()
            .attachment(attachment)
            .layout(layout)
            .aspect_mask(aspect)
    };
    let both = vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL;
    let mut color = vec![reference(0, COLOR, vk::ImageAspectFlags::COLOR)];
    let mut color_merged = vec![reference(2, COLOR, vk::ImageAspectFlags::COLOR)];
    if with_normal {
        let drawn_idx = attachments.len() as u32;
        attachments.push(drawn(NORMAL_FORMAT, COLOR));
        let merged_idx = attachments.len() as u32;
        attachments.push(merged(NORMAL_FORMAT, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL));
        color.push(reference(drawn_idx, COLOR, vk::ImageAspectFlags::COLOR));
        color_merged.push(reference(merged_idx, COLOR, vk::ImageAspectFlags::COLOR));
    }
    if with_material {
        let drawn_idx = attachments.len() as u32;
        attachments.push(drawn(material_surface::MATERIAL_FORMAT, COLOR));
        let merged_idx = attachments.len() as u32;
        attachments.push(merged(
            material_surface::MATERIAL_FORMAT,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        ));
        color.push(reference(drawn_idx, COLOR, vk::ImageAspectFlags::COLOR));
        color_merged.push(reference(merged_idx, COLOR, vk::ImageAspectFlags::COLOR));
    }
    let depth = reference(1, DEPTH, both);
    let depth_merged = reference(3, DEPTH, vk::ImageAspectFlags::DEPTH);
    // depths between two models would be of neither, so one sample's is taken. Stencil is never
    // read from the resolved 1x depth image, so omit stencil resolve.
    let mut merge = vk::SubpassDescriptionDepthStencilResolve::default()
        .depth_resolve_mode(vk::ResolveModeFlags::SAMPLE_ZERO)
        .stencil_resolve_mode(vk::ResolveModeFlags::NONE)
        .depth_stencil_resolve_attachment(&depth_merged);
    let mut subpass = vk::SubpassDescription2::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(&color)
        .resolve_attachments(&color_merged)
        .depth_stencil_attachment(&depth);
    if with_depth_store {
        subpass = subpass.push_next(&mut merge);
    }
    let subpasses = [subpass];
    let dependencies = [
        // whoever still reads the last picture is done before this one is drawn over it
        vk::SubpassDependency2::default()
            .src_subpass(vk::SUBPASS_EXTERNAL)
            .dst_subpass(0)
            .src_stage_mask(
                Stage::FRAGMENT_SHADER
                    | Stage::TRANSFER
                    | Stage::COLOR_ATTACHMENT_OUTPUT
                    | Stage::LATE_FRAGMENT_TESTS,
            )
            .dst_stage_mask(
                Stage::COLOR_ATTACHMENT_OUTPUT
                    | Stage::EARLY_FRAGMENT_TESTS
                    | Stage::LATE_FRAGMENT_TESTS,
            )
            .src_access_mask(
                Access::COLOR_ATTACHMENT_WRITE | Access::DEPTH_STENCIL_ATTACHMENT_WRITE,
            )
            .dst_access_mask(
                Access::COLOR_ATTACHMENT_READ
                    | Access::COLOR_ATTACHMENT_WRITE
                    | Access::DEPTH_STENCIL_ATTACHMENT_READ
                    | Access::DEPTH_STENCIL_ATTACHMENT_WRITE,
            ),
        // the depth is merged where colors are written, and what reads it next waits for the depth tests
        vk::SubpassDependency2::default()
            .src_subpass(0)
            .dst_subpass(vk::SUBPASS_EXTERNAL)
            .src_stage_mask(Stage::COLOR_ATTACHMENT_OUTPUT | Stage::LATE_FRAGMENT_TESTS)
            .dst_stage_mask(
                Stage::TRANSFER | Stage::FRAGMENT_SHADER
                    | Stage::COLOR_ATTACHMENT_OUTPUT
                    | Stage::EARLY_FRAGMENT_TESTS
                    | Stage::LATE_FRAGMENT_TESTS,
            )
            .src_access_mask(
                Access::COLOR_ATTACHMENT_WRITE | Access::DEPTH_STENCIL_ATTACHMENT_WRITE,
            )
            .dst_access_mask(
                Access::TRANSFER_READ | Access::SHADER_READ
                    | Access::COLOR_ATTACHMENT_READ
                    | Access::COLOR_ATTACHMENT_WRITE
                    | Access::DEPTH_STENCIL_ATTACHMENT_READ
                    | Access::DEPTH_STENCIL_ATTACHMENT_WRITE,
            ),
    ];
    let info = vk::RenderPassCreateInfo2::default()
        .attachments(&attachments)
        .subpasses(&subpasses)
        .dependencies(&dependencies);
    Ok(device.create_render_pass2(&info, None)?)
}

struct RenderTargets {
    color_image: vk::Image,
    color_memory: vk::DeviceMemory,
    color_view: vk::ImageView,
    normal: Option<SceneImage>,
    material: Option<SceneImage>,
    depth_image: vk::Image,
    depth_memory: vk::DeviceMemory,
    depth_view: vk::ImageView,
    framebuffer: vk::Framebuffer,
    smooth: Option<Smooth>,
    readback_buffer: vk::Buffer,
    readback_memory: vk::DeviceMemory,
}

impl Second {
    unsafe fn destroy(self, device: &ash::Device) {
        if let Some(images) = &self.filter_images {
            images.destroy(device);
        }
        self.targets.destroy(device);
    }
}

impl RenderTargets {
    unsafe fn destroy(&self, device: &ash::Device) {
        if self.readback_buffer != vk::Buffer::null() {
            device.destroy_buffer(self.readback_buffer, None);
            device.free_memory(self.readback_memory, None);
        }
        device.destroy_framebuffer(self.framebuffer, None);
        if let Some(smooth) = &self.smooth {
            smooth.destroy(device);
        }
        if let Some(material) = self.material {
            destroy_scene_image(device, material);
        }
        if let Some(norm) = self.normal {
            destroy_scene_image(device, norm);
        }
        device.destroy_image_view(self.depth_view, None);
        device.destroy_image(self.depth_image, None);
        device.free_memory(self.depth_memory, None);
        device.destroy_image_view(self.color_view, None);
        device.destroy_image(self.color_image, None);
        device.free_memory(self.color_memory, None);
    }
}

fn depth_format(instance: &ash::Instance, device: vk::PhysicalDevice) -> vk::Format {
    let can = |&format: &vk::Format| {
        let found = unsafe { instance.get_physical_device_format_properties(device, format) };
        let needed = vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT;
        found.optimal_tiling_features.contains(needed)
    };
    DEPTH_FORMATS
        .into_iter()
        .find(can)
        .unwrap_or(DEPTH_FORMATS[1])
}

fn map_stencil(stencil: Stencil) -> vk::StencilOpState {
    let [fail, depth_fail, pass] = stencil.operations.map(|operation| match operation {
        StencilOperation::Keep => vk::StencilOp::KEEP,
        StencilOperation::Zero => vk::StencilOp::ZERO,
        StencilOperation::Replace => vk::StencilOp::REPLACE,
        StencilOperation::Increment => vk::StencilOp::INCREMENT_AND_CLAMP,
        StencilOperation::Decrement => vk::StencilOp::DECREMENT_AND_CLAMP,
        StencilOperation::Invert => vk::StencilOp::INVERT,
        StencilOperation::IncrementWrap => vk::StencilOp::INCREMENT_AND_WRAP,
        StencilOperation::DecrementWrap => vk::StencilOp::DECREMENT_AND_WRAP,
    });
    vk::StencilOpState {
        fail_op: fail,
        pass_op: pass,
        depth_fail_op: depth_fail,
        compare_op: map_compare(stencil.test),
        compare_mask: stencil.compares.into(),
        write_mask: stencil.writes.into(),
        reference: stencil.reference.into(),
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_render_targets(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: &ash::Device,
    render_pass: vk::RenderPass,
    color_format: vk::Format,
    samples: vk::SampleCountFlags,
    with_normal: bool,
    with_material: bool,
    with_depth_store: bool,
    width: u32,
    height: u32,
) -> Result<RenderTargets, RenderError> {
    let with_normal = with_normal || with_material;
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(8))
        .ok_or(RenderError::InvalidDimensions)?;
    let (color_image, color_memory, color_view) = create_image_and_view(
        instance,
        physical_device,
        device,
        width,
        height,
        1,
        1,
        color_format,
        vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::STORAGE
            | vk::ImageUsageFlags::TRANSFER_SRC,
        vk::ImageAspectFlags::COLOR,
    )?;
    let (depth_image, depth_memory, depth_view) = match create_image_and_view(
        instance,
        physical_device,
        device,
        width,
        height,
        1,
        1,
        depth_format(instance, physical_device),
        // the copies are for a surface pass with one sample
        vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
            | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST,
        vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL,
    ) {
        Ok(triple) => triple,
        Err(err) => {
            device.destroy_image_view(color_view, None);
            device.destroy_image(color_image, None);
            device.free_memory(color_memory, None);
            return Err(err);
        }
    };
    let normal = if with_normal {
        match create_image_and_view(
            instance,
            physical_device,
            device,
            width,
            height,
            1,
            1,
            NORMAL_FORMAT,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            vk::ImageAspectFlags::COLOR,
        ) {
            Ok(image) => Some(image),
            Err(err) => {
                destroy_scene_image(device, (depth_image, depth_memory, depth_view));
                destroy_scene_image(device, (color_image, color_memory, color_view));
                return Err(err);
            }
        }
    } else {
        None
    };
    let material = if with_material {
        match create_image_and_view(
            instance,
            physical_device,
            device,
            width,
            height,
            1,
            1,
            material_surface::MATERIAL_FORMAT,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            vk::ImageAspectFlags::COLOR,
        ) {
            Ok(image) => Some(image),
            Err(err) => {
                if let Some(norm) = normal {
                    destroy_scene_image(device, norm);
                }
                destroy_scene_image(device, (depth_image, depth_memory, depth_view));
                destroy_scene_image(device, (color_image, color_memory, color_view));
                return Err(err);
            }
        }
    } else {
        None
    };
    let (framebuffer, smooth) = match create_scene_framebuffer(
        instance,
        physical_device,
        device,
        render_pass,
        color_format,
        samples,
        [color_view, depth_view],
        normal.map(|n| n.2),
        material.map(|m| m.2),
        with_depth_store,
        [width, height],
    ) {
        Ok(made) => made,
        Err(err) => {
            if let Some(mat) = material {
                destroy_scene_image(device, mat);
            }
            if let Some(norm) = normal {
                destroy_scene_image(device, norm);
            }
            device.destroy_image_view(depth_view, None);
            device.destroy_image(depth_image, None);
            device.free_memory(depth_memory, None);
            device.destroy_image_view(color_view, None);
            device.destroy_image(color_image, None);
            device.free_memory(color_memory, None);
            return Err(err);
        }
    };
    // Readback buffer is allocated lazily in `ensure_readback_buffer` only when `Goes::ToCpu` runs.
    Ok(RenderTargets {
        color_image,
        color_memory,
        color_view,
        normal,
        material,
        depth_image,
        depth_memory,
        depth_view,
        framebuffer,
        smooth,
        readback_buffer: vk::Buffer::null(),
        readback_memory: vk::DeviceMemory::null(),
    })
}

/// The pixels of a picture in `HDR_COLOR_FORMAT`.
fn half_pixels(raw: &[u8]) -> impl Iterator<Item = [f32; 4]> + '_ {
    let half = |low, high| f16_to_f32(u16::from_le_bytes([low, high]));
    raw.as_chunks::<8>().0.iter().map(move |&[r0, r1, g0, g1, b0, b1, a0, a1]| [half(r0, r1), half(g0, g1), half(b0, b1), half(a0, a1)])
}

fn srgb_to_linear(v: f32) -> f32 {
    let v = v.max(0.0);
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

#[cfg(test)]
fn linear_to_srgb(v: f32) -> f32 {
    let v = v.max(0.0);
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// Converts an IEEE 754 binary16 (half-float) bit pattern to `f32`.
fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = u32::from((bits >> 10) & 0x1F);
    let frac = u32::from(bits & 0x3FF);
    if exp == 0 {
        if frac == 0 {
            return f32::from_bits(sign);
        }
        let mut e = 127 - 14;
        let mut m = frac;
        while (m & 0x400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x3FF;
        return f32::from_bits(sign | (e << 23) | (m << 13));
    }
    if exp == 31 {
        return f32::from_bits(sign | (0xFF << 23) | (frac << 13));
    }
    f32::from_bits(sign | ((exp + 127 - 15) << 23) | (frac << 13))
}

/// Makes what was copied to a buffer ready for the CPU, once the commands are done.
unsafe fn let_the_cpu_read(device: &ash::Device, commands: vk::CommandBuffer) {
    let barrier = vk::MemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
        .dst_access_mask(vk::AccessFlags::HOST_READ);
    device.cmd_pipeline_barrier(
        commands,
        vk::PipelineStageFlags::TRANSFER,
        vk::PipelineStageFlags::HOST,
        vk::DependencyFlags::empty(),
        &[barrier],
        &[],
        &[],
    );
}

/// The bones that a mesh had in the picture of `tick`, if they are known and it is not where it was. One that has a
/// camera of its own is given even if it is, as the picture's camera says nothing of it.
fn before_bones<'a>(
    snapshot: &'a SceneSnapshot,
    draw: &'a SceneInstanceDraw,
    tick: u64,
    in_world: bool,
    has_camera: bool,
) -> Option<&'a [[f32; 12]]> {
    let MotionHistory::Valid { previous_tick, previous_transform } = &draw.motion else {
        return None;
    };
    if *previous_tick != tick {
        return None;
    }
    match (draw.skin_palette, draw.previous_skin_palette) {
        (Some(now), Some(before)) => (has_camera || now != before).then(|| snapshot.bone_palette(before)).flatten(),
        (Some(_), None) => None,
        _ if in_world => None,
        _ => (has_camera || *previous_transform != draw.transform).then(|| std::slice::from_ref(previous_transform)),
    }
}

/// The best device, and its queues that draw. With a surface, they must also be able to show it.
fn pick_device(
    instance: &ash::Instance,
    surface: Option<&window::Surface>,
) -> Result<(vk::PhysicalDevice, u32, String), RenderError> {
    let devices = unsafe { instance.enumerate_physical_devices() }.map_err(|code| {
        if is_unavailable_vk_result(code) {
            RenderError::DeviceUnavailable {
                stage: "vkEnumeratePhysicalDevices",
                code,
            }
        } else {
            RenderError::Vulkan(code)
        }
    })?;
    let mut best: Option<(u8, vk::PhysicalDevice, u32, String)> = None;
    for dev in devices {
        let props = unsafe { instance.get_physical_device_properties(dev) };
        let families = unsafe { instance.get_physical_device_queue_family_properties(dev) };
        let can_show = |family: usize| {
            surface.is_none_or(|s| unsafe { s.is_shown_by(instance, dev, family as u32) })
        };
        let mut numbered = families.iter().enumerate();
        let found = numbered
            .find(|(i, f)| f.queue_flags.contains(vk::QueueFlags::GRAPHICS) && can_show(*i));
        let Some((q_idx, _)) = found else {
            continue;
        };
        let rank = match props.device_type {
            vk::PhysicalDeviceType::DISCRETE_GPU => 3,
            vk::PhysicalDeviceType::INTEGRATED_GPU => 2,
            vk::PhysicalDeviceType::VIRTUAL_GPU => 1,
            _ => 0,
        };
        let name = props
            .device_name_as_c_str()
            .map(|c| c.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "unknown".to_owned());
        if best.as_ref().is_none_or(|(r, _, _, _)| rank > *r) {
            best = Some((rank, dev, q_idx as u32, name));
        }
    }
    best.map(|(_, dev, q, name)| (dev, q, name))
        .ok_or(RenderError::NoSuitableDevice)
}

fn find_memory_type(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    type_bits: u32,
    required: vk::MemoryPropertyFlags,
) -> Result<u32, RenderError> {
    let mem = unsafe { instance.get_physical_device_memory_properties(physical_device) };
    for i in 0..mem.memory_type_count {
        let supported = (type_bits & (1 << i)) != 0;
        let has_flags = mem.memory_types[i as usize]
            .property_flags
            .contains(required);
        if supported && has_flags {
            return Ok(i);
        }
    }
    Err(RenderError::UnsupportedMemoryType)
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_image_and_view(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: &ash::Device,
    width: u32,
    height: u32,
    layers: u32,
    levels: u32,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
    aspect: vk::ImageAspectFlags,
) -> Result<(vk::Image, vk::DeviceMemory, vk::ImageView), RenderError> {
    let samples = vk::SampleCountFlags::TYPE_1;
    create_sampled_image(
        instance,
        physical_device,
        device,
        samples,
        width,
        height,
        layers,
        levels,
        format,
        usage,
        aspect,
    )
}

/// The same with several samples of each pixel.
#[allow(clippy::too_many_arguments)]
unsafe fn create_sampled_image(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: &ash::Device,
    samples: vk::SampleCountFlags,
    width: u32,
    height: u32,
    layers: u32,
    levels: u32,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
    aspect: vk::ImageAspectFlags,
) -> Result<(vk::Image, vk::DeviceMemory, vk::ImageView), RenderError> {
    let info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })
        .mip_levels(levels)
        .array_layers(layers)
        .flags(if layers == 6 {
            vk::ImageCreateFlags::CUBE_COMPATIBLE
        } else {
            vk::ImageCreateFlags::empty()
        })
        .samples(samples)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(usage)
        .initial_layout(vk::ImageLayout::UNDEFINED);
    let image = device.create_image(&info, None)?;
    let req = device.get_image_memory_requirements(image);
    let mem_type = find_memory_type(
        instance,
        physical_device,
        req.memory_type_bits,
        vk::MemoryPropertyFlags::DEVICE_LOCAL,
    )?;
    let memory = device.allocate_memory(
        &vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(mem_type),
        None,
    )?;
    device.bind_image_memory(image, memory, 0)?;
    let view = device.create_image_view(
        &vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(if layers == 6 {
                vk::ImageViewType::CUBE
            } else {
                vk::ImageViewType::TYPE_2D
            })
            .format(format)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: aspect,
                base_mip_level: 0,
                level_count: levels,
                base_array_layer: 0,
                layer_count: layers,
            }),
        None,
    )?;
    Ok((image, memory, view))
}

fn create_host_buffer(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: &ash::Device,
    usage: vk::BufferUsageFlags,
    data: &[u8],
) -> Result<(vk::Buffer, vk::DeviceMemory), RenderError> {
    let size = data.len().max(4) as vk::DeviceSize;
    unsafe {
        let buffer = device.create_buffer(
            &vk::BufferCreateInfo::default()
                .size(size)
                .usage(usage)
                .sharing_mode(vk::SharingMode::EXCLUSIVE),
            None,
        )?;
        let req = device.get_buffer_memory_requirements(buffer);
        let find = |flags| find_memory_type(instance, physical_device, req.memory_type_bits, flags);
        let coherent =
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        // the CPU reads what is copied here, which is slow without its cache
        let mem_type = if usage == vk::BufferUsageFlags::TRANSFER_DST {
            find(coherent | vk::MemoryPropertyFlags::HOST_CACHED).or_else(|_| find(coherent))?
        } else {
            find(coherent)?
        };
        let mut alloc_flags = vk::MemoryAllocateFlagsInfo::default()
            .flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(mem_type);
        if usage.contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS) {
            alloc_info = alloc_info.push_next(&mut alloc_flags);
        }
        let memory = device.allocate_memory(&alloc_info, None)?;
        device.bind_buffer_memory(buffer, memory, 0)?;
        let ptr = device.map_memory(memory, 0, size, vk::MemoryMapFlags::empty())? as *mut u8;
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        device.unmap_memory(memory);
        Ok((buffer, memory))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiu_engine::effect::Effect;
    use kiu_engine::filter::PictureFilter;
    use kiu_engine::flare::{FlareSprite, LensFlare};
    use kiu_engine::geometry::VertexColor;
    use kiu_engine::geometry::{
        AlphaMode, MaterialKey, MaterialResource, MeshGeometry, MeshGeometryDesc, SkinWeights,
        TevState, TextureFormat, TextureResource, TextureUnitBinding, Topology,
        IDENTITY_TEXTURE_MATRIX,
    };
    use kiu_engine::ground::GroundQuad;
    use kiu_engine::identity::{
        AssetKey, DrawSubmission, HistoryInvalidation, InstanceId, InstanceMeshKey, LifetimeProof,
        MatchEvidence, MeshPart, MotionHistory, ObjectSlot, SceneGeneration, SceneTracker,
        SubmissionResolution,
    };
    use kiu_engine::lighting::{
        DrawEnvironment, Fog, Hemisphere, Input, Light, LightSource, Lookup, NormalMap, Table,
    };
    use kiu_engine::material::{Combine, Mapping, Operation, Source, Stage};
    use kiu_engine::overlay::{ScreenQuad, BOTTOM, SCREEN};
    use kiu_engine::scene::{project_world_to_clip, SceneSnapshotBuilder};
    use kiu_engine::sprite::{Facing, Sprite, Strip, StripPoint};
    use kiu_engine::{Battle, CameraSample, Shot};
    use std::sync::Arc;

    #[test]
    fn opacity_mask_keeps_the_console_footprint() {
        let mut alpha = Combine {
            operation: Operation::Replace,
            sources: [Source::Texture1, Source::Texture0, Source::Constant],
            operands: [2, 0, 0],
            scale: 1,
        };
        let filter = TextureFilter { bias: 793, levels: [0, 2], ..Default::default() };
        assert!(opacity_mask(&alpha, filter));
        assert_eq!(mask_filter(filter, 240), filter);
        assert_eq!(mask_filter(filter, 720).bias, 793 + 406);
        assert_eq!(mask_filter(filter, 960).bias, 793 + 512);
        assert!(!opacity_mask(&alpha, TextureFilter { bias: 0, ..filter }));
        assert!(!opacity_mask(&alpha, TextureFilter { levels: [0, 0], ..filter }));
        alpha.operands[0] = 0;
        assert!(!opacity_mask(&alpha, filter));
    }

    const REQUIRE_GPU_ENV: &str = "KIU_RENDERER_REQUIRE_GPU";

    #[derive(Debug, PartialEq, Eq)]
    enum TestInitOutcome {
        SkipUnavailable(String),
        Fail(String),
    }

    fn env_flag_enabled(value: Option<&str>) -> bool {
        value.is_some_and(|raw| {
            let trimmed = raw.trim();
            !trimmed.is_empty()
                && !trimmed.eq_ignore_ascii_case("0")
                && !trimmed.eq_ignore_ascii_case("false")
                && !trimmed.eq_ignore_ascii_case("no")
        })
    }

    fn classify_test_init(err: &RenderError, require_gpu: bool) -> TestInitOutcome {
        if err.is_device_unavailable() {
            if require_gpu {
                TestInitOutcome::Fail(format!(
                    "Vulkan GPU required ({REQUIRE_GPU_ENV}), but initialization failed: {err}"
                ))
            } else {
                TestInitOutcome::SkipUnavailable(err.to_string())
            }
        } else {
            TestInitOutcome::Fail(format!("Vulkan renderer failure: {err}"))
        }
    }

    /// Opens a headless Vulkan renderer for tests.
    ///
    /// Distinguishes an unavailable Vulkan loader/driver/device from a renderer
    /// failure. Set `KIU_RENDERER_REQUIRE_GPU=1` for strict GPU runs that must
    /// fail when Vulkan is unavailable.
    pub(crate) fn open_test_renderer(width: u32, height: u32) -> Option<UnlitRenderer> {
        let require_gpu = env_flag_enabled(std::env::var(REQUIRE_GPU_ENV).ok().as_deref());
        match UnlitRenderer::new(width, height) {
            Ok(renderer) => Some(renderer),
            Err(err) => match classify_test_init(&err, require_gpu) {
                TestInitOutcome::SkipUnavailable(reason) => {
                    eprintln!("skipping Vulkan GPU test (device unavailable): {reason}");
                    None
                }
                TestInitOutcome::Fail(message) => panic!("{message}"),
            },
        }
    }

    fn fnv1a_64(bytes: &[u8]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    #[test]
    fn vulkan_test_startup_distinguishes_unavailable_device_from_renderer_failure() {
        assert!(!env_flag_enabled(None));
        assert!(!env_flag_enabled(Some("")));
        assert!(!env_flag_enabled(Some("0")));
        assert!(!env_flag_enabled(Some("false")));
        assert!(!env_flag_enabled(Some("NO")));
        assert!(env_flag_enabled(Some("1")));
        assert!(env_flag_enabled(Some("true")));
        assert!(env_flag_enabled(Some("strict")));

        let unavailable_cases = [
            RenderError::VulkanLoad("libvulkan.so.1 missing".into()),
            RenderError::NoSuitableDevice,
            RenderError::DeviceUnavailable {
                stage: "vkCreateInstance",
                code: vk::Result::ERROR_INCOMPATIBLE_DRIVER,
            },
            RenderError::DeviceUnavailable {
                stage: "vkEnumeratePhysicalDevices",
                code: vk::Result::ERROR_INITIALIZATION_FAILED,
            },
        ];
        for err in &unavailable_cases {
            assert!(err.is_device_unavailable(), "expected unavailable: {err}");
            assert!(matches!(
                classify_test_init(err, false),
                TestInitOutcome::SkipUnavailable(_)
            ));
            assert!(matches!(
                classify_test_init(err, true),
                TestInitOutcome::Fail(_)
            ));
        }

        let failure_cases = [
            RenderError::InvalidDimensions,
            RenderError::ShaderCompile("syntax error".into()),
            RenderError::UnsupportedMemoryType,
            RenderError::MissingEye(Eye::Left),
            RenderError::InvalidBonePaletteRange,
            RenderError::Vulkan(vk::Result::ERROR_DEVICE_LOST),
            RenderError::Vulkan(vk::Result::ERROR_INITIALIZATION_FAILED),
            RenderError::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY),
        ];
        for err in &failure_cases {
            assert!(!err.is_device_unavailable(), "expected hard failure: {err}");
            assert!(matches!(
                classify_test_init(err, false),
                TestInitOutcome::Fail(_)
            ));
            assert!(matches!(
                classify_test_init(err, true),
                TestInitOutcome::Fail(_)
            ));
        }
    }

    fn identity_3x4(tx: f32, ty: f32, tz: f32) -> [f32; 12] {
        [1.0, 0.0, 0.0, tx, 0.0, 1.0, 0.0, ty, 0.0, 0.0, 1.0, tz]
    }

    fn make_triangle(
        asset: u64,
        part: u32,
        space: CoordinateSpace,
        verts: [[f32; 3]; 3],
    ) -> MeshGeometry {
        MeshGeometry::new(MeshGeometryDesc {
            key: MeshKey {
                asset: AssetKey(asset),
                part: MeshPart(part),
            },
            version: ResourceVersion(0),
            coordinate_space: space,
            topology: Topology::Triangles,
            positions: verts.to_vec(),
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2],
        })
        .unwrap()
    }

    #[test]
    fn shader_compiles_to_valid_spirv() {
        let vert =
            shader::compile_glsl_to_spirv(shader::SCENE_VERTEX_GLSL, naga::ShaderStage::Vertex)
                .unwrap();
        let [frag, smoothing] =
            [false, true].map(|smooths| shader::compile_scene_fragment(smooths).unwrap());
        // the world has none of what only flat pictures need
        assert!(frag.len() < smoothing.len());
        assert_eq!(vert[0], 0x0723_0203);
        assert_eq!(frag[0], 0x0723_0203);
    }

    #[test]
    fn compose_mvp_matches_engine_projection() {
        let cam = InspectionCamera::new(
            [1.0, 2.0, 10.0],
            0.25,
            -0.1,
            std::f32::consts::FRAC_PI_3,
            400.0 / 240.0,
            0.1,
            100.0,
        )
        .unwrap();
        let view = cam.view_matrix_3x4();
        let proj = cam.projection_matrix_4x4();
        let model = identity_3x4(3.0, -1.0, -4.0);
        let local = [0.5f32, 1.5, -2.0];
        let world = [local[0] + 3.0, local[1] - 1.0, local[2] - 4.0];

        let expected = project_world_to_clip(&view, &proj, world);
        let mvp = shader::compose_mvp_col_major(&proj, &view, Some(&model));
        let mut actual = [0.0f32; 4];
        for r in 0..4 {
            actual[r] =
                mvp[r] * local[0] + mvp[4 + r] * local[1] + mvp[8 + r] * local[2] + mvp[12 + r];
        }
        for i in 0..4 {
            assert!(
                (actual[i] - expected[i]).abs() < 1e-5,
                "component {i}: actual={} expected={}",
                actual[i],
                expected[i]
            );
        }
    }

    #[test]
    fn headless_vulkan_renders_depth_ordered_triangles_inspection_camera_and_reclaims_reloads() {
        let Some(mut renderer) = open_test_renderer(64, 64) else {
            return;
        };
        eprintln!("running headless Vulkan test on {}", renderer.device_name());

        let mut store = ResourceStore::new();
        let gen1 = SceneGeneration(1);
        let shot = Shot {
            generation: 1,
            battle: Battle::Air,
        };
        let cam = InspectionCamera::new(
            [0.0, 0.0, 5.0],
            0.0,
            0.0,
            std::f32::consts::FRAC_PI_3,
            1.0,
            0.1,
            100.0,
        )
        .unwrap()
        .as_camera_sample(shot, 0);

        let near_key = MeshKey {
            asset: AssetKey(1),
            part: MeshPart(0),
        };
        let far_key = MeshKey {
            asset: AssetKey(2),
            part: MeshPart(0),
        };
        store.upsert_mesh(
            gen1,
            make_triangle(
                1,
                0,
                CoordinateSpace::Local,
                [[-0.8, -0.8, 0.0], [0.8, -0.8, 0.0], [0.0, 0.8, 0.0]],
            ),
            GpuFenceToken(0),
        );
        store.upsert_mesh(
            gen1,
            make_triangle(
                2,
                0,
                CoordinateSpace::World,
                [[-5.0, -5.0, -5.0], [5.0, -5.0, -5.0], [0.0, 5.0, -5.0]],
            ),
            GpuFenceToken(0),
        );
        store.upsert_material(
            gen1,
            MaterialResource::new(
                MaterialKey(1),
                ResourceVersion(0),
                [1.0, 0.0, 0.0, 1.0],
                None,
                AlphaMode::Opaque,
                CullMode::None,
                true,
            )
            .unwrap(),
            GpuFenceToken(0),
        );
        store.upsert_material(
            gen1,
            MaterialResource::new(
                MaterialKey(2),
                ResourceVersion(0),
                [0.0, 1.0, 0.0, 1.0],
                None,
                AlphaMode::Opaque,
                CullMode::None,
                true,
            )
            .unwrap(),
            GpuFenceToken(0),
        );

        let mut builder = SceneSnapshotBuilder::new(gen1, shot, 0);
        builder.set_eye_camera(Eye::Left, cam).unwrap();
        builder.set_eye_camera(Eye::Right, cam).unwrap();
        for eye in [Eye::Left, Eye::Right] {
            builder
                .push_draw(
                    eye,
                    SceneInstanceDraw {
                        key: InstanceMeshKey {
                            instance: InstanceId(1),
                            mesh: near_key,
                        },
                        material: Some(MaterialKey(1)),
                        pass_kind: RenderPassKind::Opaque,
                        pass_index: 0,
                        transform: identity_3x4(0.0, 0.0, -2.0),
                        motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                        world_bounds: None,
                        skin_palette: None,
                        previous_skin_palette: None,
                        environment: None,
                    },
                    Some(&store),
                )
                .unwrap();
            builder
                .push_draw(
                    eye,
                    SceneInstanceDraw {
                        key: InstanceMeshKey {
                            instance: InstanceId(2),
                            mesh: far_key,
                        },
                        material: Some(MaterialKey(2)),
                        pass_kind: RenderPassKind::Opaque,
                        pass_index: 0,
                        transform: identity_3x4(0.0, 0.0, 0.0),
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
        let clear_blue = [0.0, 0.0, 1.0, 1.0];

        let left = renderer
            .render_eye(&mut store, &snapshot, Eye::Left, clear_blue, None)
            .unwrap();
        let right = renderer
            .render_eye(&mut store, &snapshot, Eye::Right, clear_blue, None)
            .unwrap();
        assert_eq!(left.draws_submitted, 2);
        assert_eq!(left.rgba8, right.rgba8);
        assert_eq!(left.pixel(0, 0), [0, 0, 255, 255]);
        assert_eq!(left.pixel(32, 32), [255, 0, 0, 255]);
        assert_eq!(left.pixel(40, 32), [0, 255, 0, 255]);

        let panned = InspectionCamera::new(
            [4.0, 0.0, 5.0],
            0.0,
            0.0,
            std::f32::consts::FRAC_PI_3,
            1.0,
            0.1,
            100.0,
        )
        .unwrap();
        let inspected = renderer
            .render_eye(&mut store, &snapshot, Eye::Left, clear_blue, Some(&panned))
            .unwrap();
        assert_eq!(inspected.pixel(32, 32), [0, 0, 255, 255]);

        let gen2 = SceneGeneration(2);
        let shot2 = Shot {
            generation: 2,
            battle: Battle::Land,
        };
        let retire_fence = renderer.last_fence();
        store.retire_generation(gen1, retire_fence);
        let gen2_key = MeshKey {
            asset: AssetKey(3),
            part: MeshPart(0),
        };
        store.upsert_mesh(
            gen2,
            make_triangle(
                3,
                0,
                CoordinateSpace::World,
                [[-1.0, -1.0, -2.0], [1.0, -1.0, -2.0], [0.0, 1.0, -2.0]],
            ),
            GpuFenceToken(0),
        );
        let mut b2 = SceneSnapshotBuilder::new(gen2, shot2, 0);
        b2.set_eye_camera(
            Eye::Left,
            InspectionCamera::new(
                [0.0, 0.0, 5.0],
                0.0,
                0.0,
                std::f32::consts::FRAC_PI_3,
                1.0,
                0.1,
                100.0,
            )
            .unwrap()
            .as_camera_sample(shot2, 0),
        )
        .unwrap();
        b2.push_draw(
            Eye::Left,
            SceneInstanceDraw {
                key: InstanceMeshKey {
                    instance: InstanceId(3),
                    mesh: gen2_key,
                },
                material: None,
                pass_kind: RenderPassKind::Opaque,
                pass_index: 0,
                transform: identity_3x4(0.0, 0.0, 0.0),
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                world_bounds: None,
                skin_palette: None,
                previous_skin_palette: None,
                environment: None,
            },
            Some(&store),
        )
        .unwrap();
        let snap2 = b2.build().unwrap();
        let frame2 = renderer
            .render_eye(&mut store, &snap2, Eye::Left, clear_blue, None)
            .unwrap();
        assert_eq!(frame2.uploaded_meshes, 1);

        let f2 = renderer.last_fence();
        store.retire_generation(gen2, f2);
        let destroyed = renderer.reclaim_retired(&mut store);
        assert_eq!(destroyed, 1);
        assert_eq!(renderer.uploaded_mesh_count(), 0);
        assert_eq!(store.pending_retirement_count(), 0);
    }

    #[test]
    fn headless_vulkan_renders_smooth_skinning_textures_and_depth_only_pass() {
        let Some(mut renderer) = open_test_renderer(64, 64) else {
            return;
        };

        let mut store = ResourceStore::new();
        let gen = SceneGeneration(1);
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let cam = InspectionCamera::new(
            [0.0, 0.0, 5.0],
            0.0,
            0.0,
            std::f32::consts::FRAC_PI_3,
            1.0,
            0.1,
            100.0,
        )
        .unwrap()
        .as_camera_sample(shot, 0);

        let skin_key = MeshKey {
            asset: AssetKey(10),
            part: MeshPart(0),
        };
        let skin_mesh = MeshGeometry::new(MeshGeometryDesc {
            key: skin_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::Local,
            topology: Topology::Triangles,
            positions: vec![[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]],
            normals: None,
            uv0: Some(vec![[0.5, 0.5], [0.5, 0.5], [0.5, 0.5]]),
            colors: None,
            skin_weights: Some(vec![
                SkinWeights {
                    joints: [0, 1, 0, 0],
                    weights: [0.5, 0.5, 0.0, 0.0],
                };
                3
            ]),
            indices: vec![0, 1, 2],
        })
        .unwrap();
        store.upsert_mesh(gen, skin_mesh, GpuFenceToken(0));

        let tex_key = TextureKey(55);
        store.upsert_texture(
            gen,
            TextureResource::new(
                tex_key,
                ResourceVersion(0),
                2,
                2,
                TextureFormat::Rgba8Unorm,
                vec![vec![
                    255, 0, 255, 255, 255, 0, 255, 255, 255, 0, 255, 255, 255, 0, 255, 255,
                ]],
            )
            .unwrap(),
            GpuFenceToken(0),
        );
        let tex_mat = MaterialKey(10);
        store.upsert_material(
            gen,
            MaterialResource::new(
                tex_mat,
                ResourceVersion(0),
                [1.0, 1.0, 1.0, 1.0],
                Some(tex_key),
                AlphaMode::Mask { cutoff: 0.5 },
                CullMode::None,
                true,
            )
            .unwrap(),
            GpuFenceToken(0),
        );

        let mut b = SceneSnapshotBuilder::new(gen, shot, 0);
        b.set_eye_camera(Eye::Left, cam).unwrap();
        let range = b
            .push_bone_palette(&[identity_3x4(-2.0, 0.0, 0.0), identity_3x4(2.0, 0.0, 0.0)])
            .unwrap();
        b.push_draw(
            Eye::Left,
            SceneInstanceDraw {
                key: InstanceMeshKey {
                    instance: InstanceId(1),
                    mesh: skin_key,
                },
                material: Some(tex_mat),
                pass_kind: RenderPassKind::Opaque,
                pass_index: 0,
                transform: identity_3x4(999.0, 0.0, 0.0),
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                world_bounds: None,
                skin_palette: Some(range),
                previous_skin_palette: None,
                environment: None,
            },
            Some(&store),
        )
        .unwrap();
        let snap = b.build().unwrap();
        let frame = renderer
            .render_eye(&mut store, &snap, Eye::Left, [0.0, 0.0, 0.0, 1.0], None)
            .unwrap();
        assert_eq!(frame.pixel(32, 32), [255, 0, 255, 255]);
        assert_eq!(frame.uploaded_textures, 1);

        let near_key = MeshKey {
            asset: AssetKey(11),
            part: MeshPart(0),
        };
        let far_key = MeshKey {
            asset: AssetKey(12),
            part: MeshPart(0),
        };
        store.upsert_mesh(
            gen,
            make_triangle(
                11,
                0,
                CoordinateSpace::World,
                [[-1.0, -1.0, -1.0], [1.0, -1.0, -1.0], [0.0, 1.0, -1.0]],
            ),
            GpuFenceToken(0),
        );
        store.upsert_mesh(
            gen,
            make_triangle(
                12,
                0,
                CoordinateSpace::World,
                [[-4.0, -4.0, -4.0], [4.0, -4.0, -4.0], [0.0, 4.0, -4.0]],
            ),
            GpuFenceToken(0),
        );
        let mut b2 = SceneSnapshotBuilder::new(gen, shot, 1);
        let mut cam1 = cam;
        cam1.tick = 1;
        b2.set_eye_camera(Eye::Left, cam1).unwrap();
        b2.push_draw(
            Eye::Left,
            SceneInstanceDraw {
                key: InstanceMeshKey {
                    instance: InstanceId(2),
                    mesh: near_key,
                },
                material: None,
                pass_kind: RenderPassKind::DepthOnly,
                pass_index: 0,
                transform: identity_3x4(0.0, 0.0, 0.0),
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                world_bounds: None,
                skin_palette: None,
                previous_skin_palette: None,
                environment: None,
            },
            Some(&store),
        )
        .unwrap();
        b2.push_draw(
            Eye::Left,
            SceneInstanceDraw {
                key: InstanceMeshKey {
                    instance: InstanceId(3),
                    mesh: far_key,
                },
                material: None,
                pass_kind: RenderPassKind::Opaque,
                pass_index: 1,
                transform: identity_3x4(0.0, 0.0, 0.0),
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                world_bounds: None,
                skin_palette: None,
                previous_skin_palette: None,
                environment: None,
            },
            Some(&store),
        )
        .unwrap();
        let snap2 = b2.build().unwrap();
        let frame2 = renderer
            .render_eye(&mut store, &snap2, Eye::Left, [0.0, 0.0, 1.0, 1.0], None)
            .unwrap();
        assert_eq!(frame2.pixel(32, 32), [0, 0, 255, 255]);
        assert_eq!(frame2.pixel(40, 32), [255, 255, 255, 255]);

        // The game draws characters depth-only, then again in color at the same depth.
        let mut b3 = SceneSnapshotBuilder::new(gen, shot, 2);
        let mut cam2 = cam;
        cam2.tick = 2;
        b3.set_eye_camera(Eye::Left, cam2).unwrap();
        for pass_kind in [RenderPassKind::DepthOnly, RenderPassKind::Opaque] {
            let mut draw = snap2.eye_view(Eye::Left).unwrap().draws[0];
            draw.pass_kind = pass_kind;
            b3.push_draw(Eye::Left, draw, Some(&store)).unwrap();
        }
        let snap3 = b3.build().unwrap();
        let frame3 = renderer
            .render_eye(&mut store, &snap3, Eye::Left, [0.0, 0.0, 1.0, 1.0], None)
            .unwrap();
        assert_eq!(frame3.pixel(32, 32), [255, 255, 255, 255]);

        let fence = renderer.last_fence();
        store.retire_generation(gen, fence);
        let destroyed = renderer.reclaim_retired(&mut store);
        assert_eq!(destroyed, 4);
        assert_eq!(renderer.uploaded_mesh_count(), 0);
        assert_eq!(renderer.uploaded_texture_count(), 0);
        assert_eq!(store.pending_retirement_count(), 0);
    }

    #[test]
    fn headless_vulkan_supports_additive_blend_less_equal_depth_and_tev_combiners() {
        let Some(mut renderer) = open_test_renderer(64, 64) else {
            return;
        };

        let mut store = ResourceStore::new();
        let gen = SceneGeneration(1);
        let shot = Shot {
            generation: 1,
            battle: Battle::Air,
        };
        let cam = InspectionCamera::new(
            [0.0, 0.0, 5.0],
            0.0,
            0.0,
            std::f32::consts::FRAC_PI_3,
            1.0,
            0.1,
            100.0,
        )
        .unwrap()
        .as_camera_sample(shot, 0);

        let quad_key = MeshKey {
            asset: AssetKey(20),
            part: MeshPart(0),
        };
        store.upsert_mesh(
            gen,
            make_triangle(
                20,
                0,
                CoordinateSpace::World,
                [[-3.0, -3.0, -2.0], [3.0, -3.0, -2.0], [0.0, 3.0, -2.0]],
            ),
            GpuFenceToken(0),
        );

        let red = MaterialKey(20);
        store.upsert_material(
            gen,
            MaterialResource::new(
                red,
                ResourceVersion(0),
                [1.0, 0.0, 0.0, 1.0],
                None,
                AlphaMode::Opaque,
                CullMode::None,
                true,
            )
            .unwrap(),
            GpuFenceToken(0),
        );

        // Second draw is coplanar (uses LessEqual), additive, and uses TEV Constant green.
        let green_tev = MaterialKey(21);
        let mut mat = MaterialResource::new(
            green_tev,
            ResourceVersion(0),
            [0.0, 0.0, 0.0, 1.0],
            None,
            AlphaMode::Blend,
            CullMode::None,
            true,
        )
        .unwrap();
        mat.blend = BlendState::ADDITIVE;
        mat.depth_test = Some(CompareOp::LessEqual);
        mat.depth_write = false;
        let pass_prev = Stage {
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
            constant: [0, 0, 0, 255],
            to_buffer: [false, false],
        };
        let mut stages = [pass_prev; 6];
        stages[0] = Stage {
            color: Combine {
                operation: Operation::Replace,
                sources: [Source::Constant; 3],
                operands: [0; 3],
                scale: 1,
            },
            alpha: Combine {
                operation: Operation::Replace,
                sources: [Source::Constant; 3],
                operands: [0; 3],
                scale: 1,
            },
            constant: [0, 255, 0, 255],
            to_buffer: [false, false],
        };
        mat.tev = Some(TevState {
            stages,
            buffer_color: [0, 0, 0, 255],
        });
        store.upsert_material(gen, mat, GpuFenceToken(0));

        let mut b = SceneSnapshotBuilder::new(gen, shot, 0);
        b.set_eye_camera(Eye::Left, cam).unwrap();
        for (inst, mat_key, pass_kind) in [
            (1, red, RenderPassKind::Opaque),
            (2, green_tev, RenderPassKind::Translucent),
        ] {
            b.push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(inst),
                        mesh: quad_key,
                    },
                    material: Some(mat_key),
                    pass_kind,
                    pass_index: 0,
                    transform: identity_3x4(0.0, 0.0, 0.0),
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
        let snap = b.build().unwrap();
        let frame = renderer
            .render_eye(&mut store, &snap, Eye::Left, [0.0, 0.0, 0.0, 1.0], None)
            .unwrap();
        // Red (opaque) + Green (TEV constant + LessEqual + additive) = Yellow!
        assert_eq!(frame.pixel(32, 32), [255, 255, 0, 255]);
    }

    #[test]
    fn material_uses_tev_ignores_unused_operation_slots() {
        let pass_with_unused_light = Stage {
            color: Combine {
                operation: Operation::Replace,
                sources: [Source::Previous, Source::LightPrimary, Source::Constant],
                operands: [0; 3],
                scale: 1,
            },
            alpha: Combine {
                operation: Operation::Replace,
                sources: [Source::Previous, Source::LightSecondary, Source::Constant],
                operands: [0; 3],
                scale: 1,
            },
            constant: [0, 0, 0, 255],
            to_buffer: [false, false],
        };
        let mut stages = [pass_with_unused_light; 6];
        stages[0] = Stage {
            color: Combine {
                operation: Operation::Interpolate,
                sources: [Source::Constant, Source::Primary, Source::Texture0],
                operands: [0; 3],
                scale: 1,
            },
            alpha: Combine {
                operation: Operation::Modulate,
                sources: [Source::Constant, Source::Texture0, Source::Constant],
                operands: [0; 3],
                scale: 1,
            },
            constant: [8, 172, 3, 255],
            to_buffer: [false, false],
        };
        let mut mat = MaterialResource::new(
            MaterialKey(30),
            ResourceVersion(0),
            [1.0; 4],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        mat.tev = Some(TevState {
            stages,
            buffer_color: [0, 0, 0, 255],
        });
        assert!(shader::material_uses_tev(&mat));

        // Active LightPrimary in color slot 1 disables TEV fallback.
        let mut lit_primary = mat.clone();
        lit_primary.tev.as_mut().unwrap().stages[1].color = Combine {
            operation: Operation::Modulate,
            sources: [Source::Previous, Source::LightPrimary, Source::Constant],
            operands: [0; 3],
            scale: 1,
        };
        assert!(!shader::material_uses_tev(&lit_primary));

        // Active LightSecondary in color slot 1 disables TEV fallback.
        let mut lit_secondary = mat.clone();
        lit_secondary.tev.as_mut().unwrap().stages[1].color = Combine {
            operation: Operation::Modulate,
            sources: [Source::Previous, Source::LightSecondary, Source::Constant],
            operands: [0; 3],
            scale: 1,
        };
        assert!(!shader::material_uses_tev(&lit_secondary));

        // Dot3Rgba ignores the alpha combiner, so LightPrimary in alpha.sources[0] is unread.
        let mut dot3_rgba = mat;
        dot3_rgba.tev.as_mut().unwrap().stages[1] = Stage {
            color: Combine {
                operation: Operation::Dot3Rgba,
                sources: [Source::Previous, Source::Texture0, Source::Constant],
                operands: [0; 3],
                scale: 1,
            },
            alpha: Combine {
                operation: Operation::Replace,
                sources: [Source::LightPrimary, Source::Constant, Source::Constant],
                operands: [0; 3],
                scale: 1,
            },
            constant: [0, 0, 0, 255],
            to_buffer: [false, false],
        };
        assert!(shader::material_uses_tev(&dot3_rgba));
    }

    #[test]
    fn tev_active_unlit_renders_constant_tint() {
        let Some(mut renderer) = open_test_renderer(64, 64) else {
            return;
        };

        let mut store = ResourceStore::new();
        let gen = SceneGeneration(1);
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let cam = InspectionCamera::new(
            [0.0, 0.0, 5.0],
            0.0,
            0.0,
            std::f32::consts::FRAC_PI_3,
            1.0,
            0.1,
            100.0,
        )
        .unwrap()
        .as_camera_sample(shot, 0);

        let quad_key = MeshKey {
            asset: AssetKey(31),
            part: MeshPart(0),
        };
        let quad = MeshGeometry::new(MeshGeometryDesc {
            key: quad_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-3.0, -3.0, -2.0],
                [3.0, -3.0, -2.0],
                [3.0, 3.0, -2.0],
                [-3.0, 3.0, -2.0],
            ],
            normals: None,
            uv0: Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .unwrap();
        store.upsert_mesh(gen, quad, GpuFenceToken(0));

        let tex_key = TextureKey(31);
        store.upsert_texture(
            gen,
            TextureResource::new(
                tex_key,
                ResourceVersion(0),
                1,
                1,
                TextureFormat::Rgba8Unorm,
                vec![vec![255, 255, 255, 255]],
            )
            .unwrap(),
            GpuFenceToken(0),
        );

        let pass_with_unused_light = Stage {
            color: Combine {
                operation: Operation::Replace,
                sources: [Source::Previous, Source::LightPrimary, Source::Constant],
                operands: [0; 3],
                scale: 1,
            },
            alpha: Combine {
                operation: Operation::Replace,
                sources: [Source::Previous, Source::LightPrimary, Source::Constant],
                operands: [0; 3],
                scale: 1,
            },
            constant: [0, 0, 0, 255],
            to_buffer: [false, false],
        };
        let mut stages = [pass_with_unused_light; 6];
        stages[0] = Stage {
            color: Combine {
                operation: Operation::Interpolate,
                sources: [Source::Constant, Source::Primary, Source::Texture0],
                operands: [0; 3],
                scale: 1,
            },
            alpha: Combine {
                operation: Operation::Modulate,
                sources: [Source::Constant, Source::Texture0, Source::Constant],
                operands: [0; 3],
                scale: 1,
            },
            constant: [8, 172, 3, 255],
            to_buffer: [false, false],
        };

        let mat_key = MaterialKey(31);
        let mut mat = MaterialResource::new(
            mat_key,
            ResourceVersion(0),
            [1.0, 1.0, 1.0, 1.0],
            Some(tex_key),
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        mat.texture_units[0] = Some(TextureUnitBinding {
            texture: Some(tex_key),
            texture_matrix: IDENTITY_TEXTURE_MATRIX,
            wrap: [WrapMode::Clamp; 2],
            uv_channel: 0,
            mapping: Mapping::Uv,
            cube: false,
            filter: TextureFilter::default(),
        });
        mat.tev = Some(TevState {
            stages,
            buffer_color: [0, 0, 0, 255],
        });
        assert!(shader::material_uses_tev(&mat));
        store.upsert_material(gen, mat, GpuFenceToken(0));

        let mut b = SceneSnapshotBuilder::new(gen, shot, 0);
        b.set_eye_camera(Eye::Left, cam).unwrap();
        b.push_draw(
            Eye::Left,
            SceneInstanceDraw {
                key: InstanceMeshKey {
                    instance: InstanceId(1),
                    mesh: quad_key,
                },
                material: Some(mat_key),
                pass_kind: RenderPassKind::Opaque,
                pass_index: 0,
                transform: identity_3x4(0.0, 0.0, 0.0),
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                world_bounds: None,
                skin_palette: None,
                previous_skin_palette: None,
                environment: None,
            },
            Some(&store),
        )
        .unwrap();
        let snap = b.build().unwrap();
        let frame = renderer
            .render_eye(&mut store, &snap, Eye::Left, [0.0, 0.0, 0.0, 1.0], None)
            .unwrap();
        let px = frame.pixel(32, 32);
        let expected = [8u8, 172, 3, 255];
        for c in 0..4 {
            assert!(
                px[c].abs_diff(expected[c]) <= 2,
                "channel {c}: got {px:?}, expected {expected:?}"
            );
        }
        assert!(renderer.descriptor_set_count() > 0);

        let fence = renderer.last_fence();
        store.retire_generation(gen, fence);
        let destroyed = renderer.reclaim_retired(&mut store);
        assert_eq!(destroyed, 2);
        assert_eq!(renderer.uploaded_mesh_count(), 0);
        assert_eq!(renderer.uploaded_texture_count(), 0);
        assert_eq!(renderer.descriptor_set_count(), 0);
        assert_eq!(store.pending_retirement_count(), 0);
    }

    /// Draws one triangle over red with `edit` applied to an additive material, and gives the
    /// middle pixel and how many draws were left out. Its texture is green on the left half and
    /// blue on the right, read at `u`.
    fn over_red(u: f32, edit: impl FnOnce(&mut MaterialResource)) -> Option<([u8; 4], usize)> {
        let scene = Lit {
            u,
            ..Lit::default()
        };
        scene.draw(edit)
    }

    /// What is around the material of [`Lit::draw`]'s triangle, which the camera at z 5 looks at
    /// along -z.
    struct Lit {
        u: f32,
        /// how far u reaches to each side of that at the triangle's corners
        spread: f32,
        normal: Option<[f32; 3]>,
        /// the first corner's, if it is another
        first_normal: Option<[f32; 3]>,
        tangent: Option<[f32; 3]>,
        color: Option<[f32; 4]>,
        environment: DrawEnvironment,
        texture: TextureResource,
    }

    impl Default for Lit {
        fn default() -> Lit {
            Lit {
                u: 0.25,
                spread: 0.0,
                normal: None,
                first_normal: None,
                tangent: None,
                color: None,
                environment: DrawEnvironment::default(),
                texture: picture(2, 1, vec![0, 255, 0, 255, 0, 0, 255, 255]),
            }
        }
    }

    fn picture(width: u32, height: u32, pixels: Vec<u8>) -> TextureResource {
        let (key, version) = (TextureKey(1), ResourceVersion(0));
        let format = TextureFormat::Rgba8Unorm;
        TextureResource::new(key, version, width, height, format, vec![pixels]).unwrap()
    }

    impl Lit {
        fn draw(self, edit: impl FnOnce(&mut MaterialResource)) -> Option<([u8; 4], usize)> {
            let mut renderer = open_test_renderer(64, 64)?;
            let mut store = ResourceStore::new();
            let gen = SceneGeneration(1);
            let shot = Shot {
                generation: 1,
                battle: Battle::Air,
            };
            let points = [[-3.0, -3.0, -2.0], [3.0, -3.0, -2.0], [0.0, 3.0, -2.0]];
            let key = MeshKey {
                asset: AssetKey(20),
                part: MeshPart(0),
            };
            let version = ResourceVersion(0);
            let mesh = MeshGeometry::new(MeshGeometryDesc {
                key,
                version,
                coordinate_space: CoordinateSpace::World,
                topology: Topology::Triangles,
                positions: points.to_vec(),
                normals: self
                    .normal
                    .map(|normal| vec![self.first_normal.unwrap_or(normal), normal, normal]),
                uv0: None,
                colors: self.color.map(|color| vec![color; 3]),
                skin_weights: None,
                indices: vec![0, 1, 2],
            });
            let mesh = mesh.unwrap().with_uv_sets([
                Some(
                    [-1.0, 1.0, 0.0]
                        .map(|side| [self.u + side * self.spread, 0.5])
                        .to_vec(),
                ),
                None,
                None,
            ]);
            let mesh = mesh
                .unwrap()
                .with_tangents(self.tangent.map(|tangent| vec![tangent; 3]));
            store.upsert_mesh(gen, mesh.unwrap(), GpuFenceToken(0));
            store.upsert_texture(gen, self.texture, GpuFenceToken(0));
            let mut material = MaterialResource::new(
                MaterialKey(1),
                version,
                [1.0; 4],
                Some(TextureKey(1)),
                AlphaMode::Blend,
                CullMode::None,
                true,
            )
            .unwrap();
            material.blend = BlendState::ADDITIVE;
            material.texture_units[0] = Some(TextureUnitBinding {
                texture: Some(TextureKey(1)),
                texture_matrix: IDENTITY_TEXTURE_MATRIX,
                wrap: [WrapMode::Repeat; 2],
                uv_channel: 0,
                mapping: Mapping::Uv,
                cube: false,
                filter: TextureFilter::default(),
            });
            // the first stage takes the texture, the others pass it on
            let take = |source| Combine {
                operation: Operation::Replace,
                sources: [source, Source::Constant, Source::Constant],
                operands: [0; 3],
                scale: 1,
            };
            let stage = |source| Stage {
                color: take(source),
                alpha: take(source),
                constant: [0; 4],
                to_buffer: [false; 2],
            };
            let mut stages = [stage(Source::Previous); 6];
            stages[0] = stage(Source::Texture0);
            material.tev = Some(TevState {
                stages,
                buffer_color: [0; 4],
            });
            edit(&mut material);
            store.upsert_material(gen, material, GpuFenceToken(0));

            let camera = InspectionCamera::new([0.0, 0.0, 5.0], 0.0, 0.0, 1.0, 1.0, 0.1, 100.0);
            let camera = camera.unwrap().as_camera_sample(shot, 0);
            let mut builder = SceneSnapshotBuilder::new(gen, shot, 0);
            builder.set_eye_camera(Eye::Left, camera).unwrap();
            let environment = builder.push_environment(self.environment).unwrap();
            let draw = SceneInstanceDraw {
                key: InstanceMeshKey {
                    instance: InstanceId(1),
                    mesh: key,
                },
                material: Some(MaterialKey(1)),
                pass_kind: RenderPassKind::Translucent,
                pass_index: 0,
                transform: identity_3x4(0.0, 0.0, 0.0),
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                world_bounds: None,
                skin_palette: None,
                previous_skin_palette: None,
                environment: Some(environment),
            };
            builder.push_draw(Eye::Left, draw, Some(&store)).unwrap();
            let snapshot = builder.build().unwrap();
            let red = [1.0, 0.0, 0.0, 1.0];
            let frame = renderer.render_eye(&mut store, &snapshot, Eye::Left, red, None);
            let frame = frame.unwrap();
            Some((frame.pixel(32, 32), frame.draws_skipped))
        }
    }

    /// Draws on an 8 by 8 picture whose upper left corner is at (-1, -1).
    struct Canvas {
        renderer: UnlitRenderer,
        store: ResourceStore,
        paint: MaterialKey,
    }

    /// A square straight in front of the camera.
    fn square(center: [f32; 2], size: f32, color: [f32; 3]) -> GroundQuad {
        GroundQuad {
            center: [center[0], center[1], 0.5],
            normal: [0.0, 0.0, 1.0],
            axis: [0.0, 1.0, 0.0],
            size: [size; 2],
            color: [color[0], color[1], color[2], 1.0],
        }
    }

    const RED: [f32; 3] = [1.0, 0.0, 0.0];
    const UPRIGHT: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];

    impl Canvas {
        fn new() -> Option<Canvas> {
            let renderer = open_test_renderer(8, 8)?;
            let paint = MaterialKey(9);
            let mut paint_material = MaterialResource::new(
                paint,
                ResourceVersion(0),
                [1.0; 4],
                None,
                AlphaMode::Opaque,
                CullMode::None,
                true,
            )
            .unwrap();
            paint_material.depth_test = None;
            let mut store = ResourceStore::new();
            store.upsert_material(SceneGeneration(1), paint_material, GpuFenceToken(0));
            Some(Canvas {
                renderer,
                store,
                paint,
            })
        }

        /// A black picture with what `fill` puts in it.
        fn draw(
            &mut self,
            fill: impl FnOnce(&mut SceneSnapshotBuilder, &ResourceStore),
        ) -> RenderedFrame {
            self.draw_from(None, fill)
        }

        fn draw_from(
            &mut self,
            inspection: Option<InspectionCamera>,
            fill: impl FnOnce(&mut SceneSnapshotBuilder, &ResourceStore),
        ) -> RenderedFrame {
            let shot = Shot {
                generation: 1,
                battle: Battle::Land,
            };
            let camera = CameraSample {
                shot,
                tick: 0,
                view: identity_3x4(0.0, 0.0, 0.0),
                projection: IDENTITY,
            };
            let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
            builder.set_eye_camera(Eye::Left, camera).unwrap();
            fill(&mut builder, &self.store);
            let snapshot = builder.build().unwrap();
            let black = [0.0, 0.0, 0.0, 1.0];
            let store = &mut self.store;
            let frame =
                self.renderer
                    .render_eye(store, &snapshot, Eye::Left, black, inspection.as_ref());
            frame.unwrap()
        }

        /// The picture with a red upper left quarter, after the passes.
        fn filter(&mut self, sizes: &[[u32; 2]], passes: Vec<FilterPass>) -> RenderedFrame {
            let paint = self.paint;
            let filter = PictureFilter::new(sizes.to_vec(), passes).unwrap();
            self.draw(|builder, _| {
                let quarter = square([-0.5, -0.5], 0.5, RED);
                let eye = Eye::Left;
                builder
                    .push_effect(eye, paint, None, Effect::Ground(vec![quarter]))
                    .unwrap();
                builder.set_filter(eye, filter).unwrap();
            })
        }
    }

    /// Replaces the target's color with what the first unit reads, changed by `edit`.
    fn pass(target: Image, source: Image, edit: impl Fn(&mut MaterialResource)) -> FilterPass {
        let material = kiu_engine::material::Material::decode(|register| match register {
            0x080 => 1,
            0x082 => 8 << 16 | 8,
            0x0C0 => 0x0003_0003,
            0x0C8 | 0x0D0 | 0x0D8 | 0x0F0 | 0x0F8 => 0x000F_000F,
            0x100 => 0x100,
            0x101 => 0x0101 << 16,
            0x107 => 0xF00,
            _ => 0,
        });
        let mut material = material.unwrap().filter().unwrap();
        edit(&mut material);
        FilterPass {
            target,
            sources: [Some(source), None, None],
            corners: UPRIGHT.map(|corner| [corner, [0.0; 2], [0.0; 2]]),
            material,
        }
    }

    /// The colors in the middle of the quarters: upper left, upper right, lower left, lower right.
    fn quarters(frame: &RenderedFrame) -> [[u8; 3]; 4] {
        [[1, 1], [6, 1], [1, 6], [6, 6]].map(|[x, y]| {
            let [r, g, b, _] = frame.pixel(x, y);
            [r, g, b]
        })
    }

    const BLACK_PIXEL: [u8; 3] = [0, 0, 0];
    const RED_PIXEL: [u8; 3] = [255, 0, 0];
    const BLUE_PIXEL: [u8; 3] = [0, 0, 255];

    #[test]
    fn a_shadow_is_drawn_at_its_place_among_the_draws() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let paint = canvas.paint;
        let key = MeshKey {
            asset: AssetKey(30),
            part: MeshPart(0),
        };
        let corners = [[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
        let mesh = make_triangle(30, 0, CoordinateSpace::World, corners);
        let generation = SceneGeneration(1);
        let mut blue = canvas.store.material(paint).unwrap().clone();
        blue.key = MaterialKey(8);
        blue.base_color = [0.0, 0.0, 1.0, 1.0];
        canvas
            .store
            .upsert_material(generation, blue, GpuFenceToken(0));
        canvas.store.upsert_mesh(generation, mesh, GpuFenceToken(0));
        let cover = SceneInstanceDraw {
            key: InstanceMeshKey {
                instance: InstanceId(1),
                mesh: key,
            },
            material: Some(MaterialKey(8)),
            pass_kind: RenderPassKind::Opaque,
            pass_index: 0,
            transform: identity_3x4(0.0, 0.0, 0.0),
            motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
            world_bounds: None,
            skin_palette: None,
            previous_skin_palette: None,
            environment: None,
        };
        let frame = canvas.draw(|builder, store| {
            let eye = Eye::Left;
            let left = Effect::Ground(vec![square([-0.5, -0.5], 0.5, RED)]);
            builder.push_effect(eye, paint, None, left).unwrap();
            builder.push_draw(eye, cover, Some(store)).unwrap();
            // two in one batch
            let both = vec![
                square([0.5, -0.5], 0.5, RED),
                square([-0.5, 0.5], 0.5, [0.0, 1.0, 0.0]),
            ];
            builder
                .push_effect(eye, paint, None, Effect::Ground(both))
                .unwrap();
            // without a material there is nothing to draw it with
            let lost = vec![square([0.0, 0.0], 1.0, [1.0; 3])];
            builder
                .push_effect(eye, MaterialKey(77), None, Effect::Ground(lost))
                .unwrap();
        });
        let want = [BLUE_PIXEL, RED_PIXEL, [0, 255, 0], BLUE_PIXEL];
        assert_eq!(quarters(&frame), want);
        assert_eq!((frame.draws_submitted, frame.draws_skipped), (3, 1));
    }

    #[test]
    fn sprites_face_the_camera_they_are_drawn_with() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let paint = canvas.paint;
        let sprite = |facing| Sprite {
            center: [0.0; 3],
            facing,
            turn: 0.0,
            corners: [[-1.0, -1.0], [1.0, 1.0]],
            uvs: UPRIGHT,
            color: [1.0, 0.0, 0.0, 1.0],
        };
        let flat = Facing::Plane([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        for (facing, seen) in [(Facing::Camera, true), (flat, false)] {
            let effect = Effect::Sprites(vec![sprite(facing)]);
            canvas.draw(|builder, _| {
                builder
                    .push_effect(Eye::Left, paint, None, effect.clone())
                    .unwrap();
            });
            // from the side
            let quarter = -std::f32::consts::FRAC_PI_2;
            let side = InspectionCamera::new([5.0, 0.0, 0.0], quarter, 0.0, 0.5, 1.0, 0.1, 100.0);
            let frame = canvas.draw_from(Some(side.unwrap()), |builder, _| {
                builder.push_effect(Eye::Left, paint, None, effect).unwrap();
            });
            let want = if seen { RED_PIXEL } else { BLACK_PIXEL };
            assert_eq!(quarters(&frame)[0], want, "{facing:?}");
        }
    }

    #[test]
    fn a_strips_corners_have_their_own_colors() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let paint = canvas.paint;
        let point = |y: f32, color: [f32; 3]| StripPoint {
            sides: [[-1.0, y, 0.5], [1.0, y, 0.5]],
            uvs: [[0.0; 2]; 2],
            color: [color[0], color[1], color[2], 1.0],
        };
        let strip = Strip {
            points: vec![
                point(-1.0, RED),
                point(0.0, RED),
                point(1.0, [0.0, 0.0, 1.0]),
            ],
            fade: [-3.0, -2.0],
        };
        let frame = canvas.draw(|builder, _| {
            let effect = Effect::Strips(vec![strip]);
            builder.push_effect(Eye::Left, paint, None, effect).unwrap();
        });
        assert_eq!(frame.pixel(1, 1), [255, 0, 0, 255]);
        assert_eq!(frame.pixel(6, 3), [255, 0, 0, 255]);
        let [red, _, blue, _] = frame.pixel(3, 7);
        assert!(red < 60 && blue > 195, "{red} {blue}");
    }

    #[test]
    fn a_flare_is_added_after_the_filter() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        // left half red, right half blue
        let texture = picture(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255]);
        let (generation, fence) = (SceneGeneration(1), GpuFenceToken(0));
        canvas.store.upsert_texture(generation, texture, fence);
        // left and right change places, but not the flare's
        let mut turn = pass(Image::Picture, Image::Picture, |_| {});
        for corner in &mut turn.corners {
            corner[0][0] = 1.0 - corner[0][0];
        }
        let added = pass(Image::Picture, Image::Picture, |m| {
            m.blend = BlendState::ADDITIVE;
            m.texture_units[0].as_mut().unwrap().filter.linear_magnify = false;
        });
        let sprite = |along, u: f32| FlareSprite {
            along,
            size: 0.5,
            uvs: [[u, 0.0], [u, 0.0], [u, 1.0], [u, 1.0]],
        };
        let flare = LensFlare {
            toward: [0.5, 0.5, -1.0],
            sprites: vec![sprite(1.0, 0.25), sprite(-1.0, 0.75)],
            texture: TextureKey(1),
            material: added.material,
        };
        let front = InspectionCamera::new(
            [0.0; 3],
            0.0,
            0.0,
            std::f32::consts::FRAC_PI_2,
            1.0,
            0.1,
            9.0,
        );
        let front = front.unwrap();
        let behind = InspectionCamera {
            yaw: std::f32::consts::PI,
            ..front
        };
        for (camera, want) in [
            // the sun is up and to the right
            (front, [BLACK_PIXEL, RED_PIXEL, BLUE_PIXEL, BLACK_PIXEL]),
            (behind, [BLACK_PIXEL; 4]),
        ] {
            let filter = PictureFilter::new(vec![], vec![turn.clone()]).unwrap();
            let frame = canvas.draw_from(Some(camera), |builder, _| {
                builder.set_filter(Eye::Left, filter).unwrap();
                builder.set_flare(Eye::Left, flare.clone()).unwrap();
            });
            assert_eq!((quarters(&frame), frame.filter_passes), (want, 1));
        }
        // without a filter, and without its texture
        let alone = canvas.draw_from(Some(front), |builder, _| {
            builder.set_flare(Eye::Left, flare.clone()).unwrap();
        });
        assert_eq!(quarters(&alone)[1], RED_PIXEL);
        let lost = LensFlare {
            texture: TextureKey(99),
            ..flare
        };
        let frame = canvas.draw_from(Some(front), |builder, _| {
            builder.set_flare(Eye::Left, lost).unwrap();
        });
        assert_eq!(quarters(&frame), [BLACK_PIXEL; 4]);
    }

    impl Canvas {
        /// One that shows its pictures in a window that nobody sees.
        fn in_window(options: WindowOptions) -> Option<Canvas> {
            let mut canvas = Canvas::new()?;
            let opened = UnlitRenderer::open(8, 8, Some((window::Source::Headless, options)));
            canvas.renderer = match opened {
                Ok(renderer) => renderer,
                // not every driver has such windows
                Err(err) if !env_flag_enabled(std::env::var(REQUIRE_GPU_ENV).ok().as_deref()) => {
                    eprintln!("skipping a test with a window: {err}");
                    return None;
                }
                Err(err) => panic!("no window for a test: {err}"),
            };
            Some(canvas)
        }

        /// Shows a picture with one colored square on black.
        fn show(&mut self, color: [f32; 3], place: Place) -> PresentedFrame {
            let shot = Shot {
                generation: 1,
                battle: Battle::Land,
            };
            let camera = CameraSample {
                shot,
                tick: 0,
                view: identity_3x4(0.0, 0.0, 0.0),
                projection: IDENTITY,
            };
            let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
            builder.set_eye_camera(Eye::Left, camera).unwrap();
            // the upper left quarter
            let effect = Effect::Ground(vec![square([-0.5, -0.5], 0.5, color)]);
            builder
                .push_effect(Eye::Left, self.paint, None, effect)
                .unwrap();
            let snapshot = builder.build().unwrap();
            let (store, black) = (&mut self.store, [0.0, 0.0, 0.0, 1.0]);
            let mode = ProjectionMode::VulkanStandard;
            self.renderer
                .present_eye(store, &snapshot, Eye::Left, black, mode, None, place)
                .unwrap()
        }
    }

    const CHECKED: WindowOptions = WindowOptions {
        size: [20, 12],
        vsync: false,
        check: true,
    };

    fn at(left: i32, top: i32, width: u32, height: u32) -> Place {
        Place {
            left,
            top,
            width,
            height,
        }
    }

    /// Checks that a window is black but for a rectangle, from its upper left to its end.
    fn has_rectangle(frame: &PresentedFrame, size: [u32; 2], area: [[u32; 2]; 2], color: [u8; 3]) {
        let picture = frame.picture.as_ref().unwrap();
        assert_eq!([picture.width, picture.height], size);
        let [[left, top], [right, bottom]] = area;
        for (i, pixel) in picture.rgba8.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i as u32 % size[0], i as u32 / size[0]);
            let inside = (left..right).contains(&x) && (top..bottom).contains(&y);
            let want = if inside { color } else { BLACK_PIXEL };
            assert_eq!(pixel[..3], want, "at {x} {y}");
        }
    }

    #[test]
    fn a_window_shows_the_picture_at_its_place() {
        let Some(mut canvas) = Canvas::in_window(CHECKED) else {
            return;
        };
        let red = [255, 0, 0];
        let frame = canvas.show(RED, at(5, 2, 8, 8));
        assert_eq!((frame.shown, frame.draws_submitted), (true, 1));
        has_rectangle(&frame, [20, 12], [[5, 2], [9, 6]], red);
        // partly outside
        let frame = canvas.show(RED, at(-2, 10, 8, 8));
        has_rectangle(&frame, [20, 12], [[0, 10], [2, 12]], red);
        // and what was there is gone, in whichever image is next
        for _ in 0..8 {
            canvas.show(RED, at(0, 0, 80, 80));
        }
        let frame = canvas.show(RED, at(30, 0, 8, 8));
        has_rectangle(&frame, [20, 12], [[0, 0], [0, 0]], red);
    }

    #[test]
    fn a_window_shows_a_finished_picture_too() {
        let Some(mut canvas) = Canvas::in_window(CHECKED) else {
            return;
        };
        let [one, two] = [[10, 20, 30, 0], [200, 100, 50, 255]];
        let renderer = &mut canvas.renderer;
        let short = renderer.show_beside(Some((&one, [2, 1], at(0, 0, 2, 1))));
        assert!(matches!(short, Err(RenderError::InvalidDimensions)));

        // it lies over the renderer's picture, which has red at 0 0 to 4 4
        let picture = [one, two].concat();
        let place = at(3, 3, 2, 1);
        (renderer.show_beside(Some((&picture, [2, 1], place)))).unwrap();
        for _ in 0..5 {
            let frame = canvas.show(RED, at(0, 0, 8, 8));
            let shown = frame.picture.unwrap();
            let pixel = |x: usize, y: usize| &shown.rgba8[(y * 20 + x) * 4..][..3];
            assert_eq!([pixel(3, 3), pixel(4, 3)], [&one[..3], &two[..3]]);
            assert_eq!([pixel(3, 2), pixel(2, 3)], [[255, 0, 0]; 2]);
            assert_eq!([pixel(5, 3), pixel(4, 4)], [BLACK_PIXEL; 2]);
        }

        // the same size with other pixels elsewhere, then another size, then none
        let turned = [two, one].concat();
        let renderer = &mut canvas.renderer;
        (renderer.show_beside(Some((&turned, [2, 1], at(10, 10, 2, 1))))).unwrap();
        let shown = canvas.show(RED, at(30, 0, 8, 8)).picture.unwrap();
        let first = (10 * 20 + 10) * 4;
        assert_eq!(shown.rgba8[first..first + 3], two[..3]);
        assert_eq!(shown.rgba8[first + 4..first + 7], one[..3]);
        let renderer = &mut canvas.renderer;
        (renderer.show_beside(Some((&two, [1, 1], at(8, 8, 4, 2))))).unwrap();
        let frame = canvas.show(RED, at(30, 0, 8, 8));
        has_rectangle(&frame, [20, 12], [[8, 8], [12, 10]], [200, 100, 50]);
        canvas.renderer.show_beside(None).unwrap();
        let frame = canvas.show(RED, at(30, 0, 8, 8));
        has_rectangle(&frame, [20, 12], [[0, 0], [0, 0]], BLACK_PIXEL);
    }

    /// The pixels of an image that was left for shaders, which it stays.
    fn read_for_shaders(renderer: &UnlitRenderer, image: vk::Image, buffer: vk::Buffer) {
        let range = vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        };
        let layers = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        let (device, pool) = (&renderer.device, renderer.command_pool);
        let allocate = vk::CommandBufferAllocateInfo::default()
            .command_pool(pool)
            .command_buffer_count(1);
        let begin = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        let barrier = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::GENERAL)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image)
            .subresource_range(range);
        let copy = vk::BufferImageCopy::default()
            .image_subresource(layers)
            .image_extent(vk::Extent3D {
                width: 8,
                height: 8,
                depth: 1,
            });
        unsafe {
            let commands = device.allocate_command_buffers(&allocate).unwrap();
            device.begin_command_buffer(commands[0], &begin).unwrap();
            device.cmd_pipeline_barrier(
                commands[0],
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier],
            );
            let layout = vk::ImageLayout::GENERAL;
            device.cmd_copy_image_to_buffer(commands[0], image, layout, buffer, &[copy]);
            device.end_command_buffer(commands[0]).unwrap();
            let submit = vk::SubmitInfo::default().command_buffers(&commands);
            (device.queue_submit(renderer.queue, &[submit], vk::Fence::null())).unwrap();
            device.queue_wait_idle(renderer.queue).unwrap();
            device.free_command_buffers(pool, &commands);
        }
    }

    #[test]
    fn a_borrowed_device_shows_both_pictures_and_outlives_the_renderer() {
        let Some(owner) = open_test_renderer(8, 8) else {
            return;
        };
        let family = unsafe {
            let families = owner
                .instance
                .get_physical_device_queue_family_properties(owner.physical_device);
            let graphics = |family: &vk::QueueFamilyProperties| {
                family.queue_flags.contains(vk::QueueFlags::GRAPHICS)
            };
            families.iter().position(graphics).unwrap() as u32
        };
        let keep: Arc<dyn Any> = Arc::new(());
        let borrow = || {
            let host = HostDevice {
                entry: owner._entry.clone(),
                instance: owner.instance.clone(),
                physical_device: owner.physical_device,
                device: owner.device.clone(),
                queue: owner.queue,
                queue_family: family,
                ray_tracing: owner.ray_tracing,
                independent_blend: owner.independent_blend,
                storage_formats: owner.storage_formats,
            };
            unsafe { UnlitRenderer::on_device(host, keep.clone(), 8, 8) }.unwrap()
        };
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let camera = CameraSample {
            shot,
            tick: 0,
            view: identity_3x4(0.0, 0.0, 0.0),
            projection: IDENTITY,
        };
        let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        let empty = builder.build().unwrap();
        let mut store = ResourceStore::default();
        // a second one works as well once the first has gone
        for _ in 0..2 {
            let mut renderer = borrow();
            assert_eq!(Arc::strong_count(&keep), 2);
            let mut views = BTreeSet::new();
            // drawn again, and at another size and back
            for size in [[8, 8], [8, 8], [16, 12], [8, 8]] {
                for (picture, color) in [
                    (Sampled::Beside, [0.0, 0.0, 1.0, 1.0]),
                    (Sampled::Own, [1.0, 0.0, 0.0, 1.0]),
                ] {
                    let mode = ProjectionMode::VulkanStandard;
                    let view = renderer
                        .draw_for_shaders(&mut store, &empty, Eye::Left, color, mode, picture, size)
                        .unwrap();
                    views.insert(view);
                    if size != [8, 8] {
                        continue;
                    }
                    let image = match picture {
                        Sampled::Own => renderer.color_image,
                        Sampled::Beside => renderer.second.as_ref().unwrap().targets.color_image,
                    };
                    renderer.ensure_readback_buffer().unwrap();
                    read_for_shaders(&renderer, image, renderer.readback_buffer);
                    let pixels = unsafe {
                        let (memory, flags) =
                            (renderer.readback_memory, vk::MemoryMapFlags::empty());
                        let at = renderer.device.map_memory(memory, 0, 256, flags).unwrap();
                        let pixels = std::slice::from_raw_parts(at.cast::<u8>(), 256).to_vec();
                        renderer.device.unmap_memory(memory);
                        pixels
                    };
                    let expected = color.map(|part| (part * 255.0) as u8);
                    assert!(pixels.chunks_exact(4).all(|pixel| pixel == expected));
                }
            }
            assert!(views.len() >= 2);
            let none = renderer.draw_for_shaders(
                &mut store,
                &empty,
                Eye::Left,
                [0.0; 4],
                ProjectionMode::VulkanStandard,
                Sampled::Own,
                [0, 8],
            );
            assert!(matches!(none, Err(RenderError::InvalidDimensions)));
            drop(renderer);
            assert_eq!(Arc::strong_count(&keep), 1);
            // and the device still works
            unsafe { owner.device.queue_wait_idle(owner.queue) }.unwrap();
        }
    }

    #[test]
    fn a_window_shows_a_second_drawn_picture() {
        let Some(mut canvas) = Canvas::in_window(CHECKED) else {
            return;
        };
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let camera = CameraSample {
            shot,
            tick: 0,
            view: identity_3x4(0.0, 0.0, 0.0),
            projection: IDENTITY,
        };
        let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        // blue in the left half of the bottom screen, mirrored by a filter
        let mirror = pass(Image::Picture, Image::Picture, |_| {});
        let filter = PictureFilter::new(vec![], vec![mirror]).unwrap();
        builder.set_filter(Eye::Left, filter).unwrap();
        let made = pass(Image::Picture, Image::Picture, |m| {
            let stage = &mut m.tev.as_mut().unwrap().stages[0];
            for part in [&mut stage.color.sources, &mut stage.alpha.sources] {
                part[0] = Source::Primary;
            }
            m.texture_units[0] = None;
        });
        let batch = OverlayBatch {
            content: Default::default(),
            after: None,
            texture: None,
            material: made.material,
            screen: BOTTOM,
            clip: None,
            writes: [true; 4],
            quads: vec![ScreenQuad {
                corners: [[0.0, 0.0], [160.0, 0.0], [0.0, 240.0], [160.0, 240.0]],
                uvs: [[0.0; 2]; 4],
                colors: [[0.0, 0.0, 1.0, 1.0]; 4],
            }],
        };
        builder.push_overlay(Eye::Left, batch).unwrap();
        let below = builder.build().unwrap();
        let draw = |canvas: &mut Canvas, place| {
            let (store, mode) = (&canvas.store, ProjectionMode::VulkanStandard);
            let clear = [0.0, 1.0, 0.0, 1.0];
            let renderer = &mut canvas.renderer;
            (renderer.draw_beside(store, &below, Eye::Left, clear, mode, place)).unwrap();
        };
        // it has its own size, and the renderer's picture stays what it was
        for place in [at(10, 2, 4, 6), at(10, 2, 4, 6), at(8, 6, 8, 4)] {
            draw(&mut canvas, place);
            assert_eq!(canvas.renderer.dimensions(), (8, 8));
            for _ in 0..3 {
                let shown = canvas.show(RED, at(0, 0, 8, 8)).picture.unwrap();
                let pixel = |x: u32, y: u32| {
                    let at = (y * 20 + x) as usize * 4;
                    <[u8; 3]>::try_from(&shown.rgba8[at..at + 3]).unwrap()
                };
                assert_eq!([pixel(0, 0), pixel(3, 3)], [RED_PIXEL; 2]);
                let (left, top) = (place.left as u32, place.top as u32);
                let (right, last) = (left + place.width - 1, top + place.height - 1);
                assert_eq!([pixel(left, top), pixel(left, last)], [BLUE_PIXEL; 2]);
                assert_eq!([pixel(right, top), pixel(right, last)], [[0, 255, 0]; 2]);
                assert_eq!(pixel(right + 1, last), BLACK_PIXEL);
            }
        }
        // Reject the top before acquisition while a new secondary submission is
        // outstanding. A retry must still composite the same secondary image.
        draw(&mut canvas, at(8, 2, 8, 4));
        let renderer = &mut canvas.renderer;
        assert!(renderer.second_work.as_ref().unwrap().under_way);
        let fence = renderer.last_fence();
        let rejected = renderer.present_eye(
            &mut canvas.store,
            &below,
            Eye::Right,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            None,
            at(0, 0, 8, 8),
        );
        assert!(matches!(rejected, Err(RenderError::MissingEye(Eye::Right))));
        assert!(!renderer.under_way);
        // Reclamation may finish the secondary submission before validation.
        let completed = u64::from(!renderer.second_work.as_ref().unwrap().under_way);
        assert_eq!(renderer.last_fence().0, fence.0 + completed);
        let retry = canvas.show(RED, at(0, 0, 8, 8)).picture.unwrap();
        for (x, y, expected) in [(1, 1, RED_PIXEL), (9, 3, BLUE_PIXEL), (14, 3, [0, 255, 0])] {
            let offset = (y * 20 + x) * 4;
            assert_eq!(&retry.rgba8[offset..offset + 3], &expected);
        }

        // Replace a pending draw directly, without presenting the top first.
        draw(&mut canvas, at(8, 2, 8, 4));
        let renderer = &mut canvas.renderer;
        (renderer.show_beside(Some((&[200, 100, 50, 255], [1, 1], at(8, 8, 4, 2))))).unwrap();
        assert!(!renderer.second_work.as_ref().unwrap().under_way);
        let frame = canvas.show(RED, at(30, 0, 8, 8));
        has_rectangle(&frame, [20, 12], [[8, 8], [12, 10]], [200, 100, 50]);
        draw(&mut canvas, at(8, 2, 8, 4));
        canvas.renderer.resize_window(24, 14);
        canvas.renderer.resize(10, 10).unwrap();
        draw(&mut canvas, at(0, 0, 0, 5));
        let frame = canvas.show(RED, at(30, 0, 8, 8));
        has_rectangle(&frame, [24, 14], [[0, 0], [0, 0]], BLACK_PIXEL);

        // Exercise teardown without an intervening present or explicit finish.
        draw(&mut canvas, at(10, 2, 4, 6));
        assert!(canvas.renderer.second_work.as_ref().unwrap().under_way);
        drop(canvas);
    }

    /// The picture beside is still under way when the renderer's own replaces what both read.
    #[test]
    fn a_window_keeps_two_pictures_apart_that_share_a_texture() {
        let Some(mut canvas) = Canvas::in_window(CHECKED) else {
            return;
        };
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let camera = CameraSample {
            shot,
            tick: 0,
            view: identity_3x4(0.0, 0.0, 0.0),
            projection: IDENTITY,
        };
        let generation = SceneGeneration(1);
        // the texture, all over the screen
        let snapshot_of = |screen, [width, height]: [f32; 2]| {
            let mut builder = SceneSnapshotBuilder::new(generation, shot, 0);
            builder.set_eye_camera(Eye::Left, camera).unwrap();
            let batch = OverlayBatch {
                content: Default::default(),
                after: None,
                texture: Some(TextureKey(1)),
                material: pass(Image::Picture, Image::Picture, |_| {}).material,
                screen,
                clip: None,
                writes: [true; 4],
                quads: vec![ScreenQuad {
                    corners: [[0.0, 0.0], [width, 0.0], [0.0, height], [width, height]],
                    uvs: [[0.5; 2]; 4],
                    colors: [[1.0; 4]; 4],
                }],
            };
            builder.push_overlay(Eye::Left, batch).unwrap();
            builder.build().unwrap()
        };
        let above = snapshot_of(SCREEN, [400.0, 240.0]);
        let below = snapshot_of(BOTTOM, [320.0, 240.0]);
        let mode = ProjectionMode::VulkanStandard;
        let mut sets = Vec::new();
        for round in 0..40u8 {
            // in every other round, the second finds what the first has uploaded
            let is_replaced = round % 2 == 0;
            let first = [round, 200, 0];
            let colors = [first, if is_replaced { [0, round, 200] } else { first }];
            for (screen, color) in colors.into_iter().enumerate() {
                let [r, g, b] = color;
                let fence = canvas.renderer.last_fence();
                if screen == 0 || is_replaced {
                    let texture = picture(1, 1, vec![r, g, b, 255]);
                    canvas.store.upsert_texture(generation, texture, fence);
                }
                let (renderer, store) = (&mut canvas.renderer, &mut canvas.store);
                if screen == 0 {
                    let place = at(10, 2, 4, 6);
                    (renderer.draw_beside(store, &below, Eye::Left, [0.0; 4], mode, place))
                        .unwrap();
                    continue;
                }
                let place = at(0, 0, 8, 8);
                let shown = renderer
                    .present_eye(store, &above, Eye::Left, [0.0; 4], mode, None, place)
                    .unwrap();
                let shown = shown.picture.unwrap();
                let pixel = |x: usize, y: usize| &shown.rgba8[(y * 20 + x) * 4..][..3];
                assert_eq!([pixel(0, 0), pixel(7, 7)], [&colors[1][..]; 2], "{round}");
                assert_eq!([pixel(10, 2), pixel(13, 7)], [&colors[0][..]; 2], "{round}");
                assert_eq!(pixel(14, 7), BLACK_PIXEL);
            }
            sets.push(canvas.renderer.descriptor_set_count());
        }
        // sets of replaced textures do not pile up
        assert!(sets.iter().all(|&count| count == sets[0]), "{sets:?}");

        // The picture beside is not waited for, unless what it reads is to go. A picture this small
        // is done at once, so only the renderer can tell.
        let place = at(10, 2, 4, 6);
        let is_under_way = |renderer: &UnlitRenderer| {
            let work = renderer.second_work.as_ref();
            work.is_some_and(|work| work.under_way)
        };
        let (renderer, store) = (&mut canvas.renderer, &mut canvas.store);
        for is_replaced in [false, true] {
            (renderer.draw_beside(store, &below, Eye::Left, [0.0; 4], mode, place)).unwrap();
            assert!(is_under_way(renderer));
            if is_replaced {
                let texture = picture(1, 1, vec![9, 9, 9, 255]);
                // not retired yet, so that drawing replaces it
                store.upsert_texture(generation, texture, GpuFenceToken(u64::MAX));
            }
            let goes = Goes::Nowhere;
            (renderer.draw_eye(store, &above, Eye::Left, [0.0; 4], mode, None, goes)).unwrap();
            assert_eq!(is_under_way(renderer), !is_replaced);
        }
        (renderer.draw_beside(store, &below, Eye::Left, [0.0; 4], mode, place)).unwrap();
        store.retire_generation(generation, renderer.last_fence());
        assert!(renderer.reclaim_retired(store) > 0);
        assert!(!is_under_way(renderer));
        assert_eq!(renderer.uploaded_texture_count(), 0);
        assert_eq!(renderer.descriptor_set_count(), 0);
    }

    #[test]
    fn a_window_keeps_the_order_of_the_colors() {
        let Some(mut canvas) = Canvas::in_window(CHECKED) else {
            return;
        };
        let frame = canvas.show([1.0, 0.6, 0.2], at(0, 0, 8, 8));
        has_rectangle(&frame, [20, 12], [[0, 0], [4, 4]], [255, 153, 51]);
    }

    #[test]
    fn a_window_can_change_its_size_and_have_none() {
        let Some(mut canvas) = Canvas::in_window(CHECKED) else {
            return;
        };
        assert_eq!(canvas.renderer.window_size(), Some([0, 0]));
        for round in 0..3 {
            canvas.renderer.resize_window(20, 12);
            let blue = canvas.show([0.0, 0.0, 1.0], at(0, 0, 8, 8));
            has_rectangle(&blue, [20, 12], [[0, 0], [4, 4]], BLUE_PIXEL);
            canvas.renderer.resize_window(0, 0);
            let hidden = canvas.show(RED, at(0, 0, 8, 8));
            assert_eq!((hidden.shown, hidden.draws_submitted), (false, 0));
            assert_eq!(hidden.picture, None);
            assert_eq!(canvas.renderer.window_size(), Some([0, 0]));
            canvas.renderer.resize_window(33, 9);
            // the picture has another size too
            let width = 16 + 2 * round;
            canvas.renderer.resize(width, 16).unwrap();
            let frame = canvas.show(RED, at(1, 1, width, 16));
            has_rectangle(&frame, [33, 9], [[1, 1], [1 + width / 2, 9]], RED_PIXEL);
            canvas.renderer.resize(8, 8).unwrap();
        }
    }

    #[test]
    fn what_a_shown_frame_uses_is_kept_until_it_is_done() {
        let options = WindowOptions {
            check: false,
            ..CHECKED
        };
        let Some(mut canvas) = Canvas::in_window(options) else {
            return;
        };
        let place = at(0, 0, 8, 8);
        let frame = canvas.show(RED, place);
        assert_eq!((frame.shown, frame.picture), (true, None));
        // not waited for
        assert_eq!(canvas.renderer.last_fence(), GpuFenceToken(0));
        let last = canvas.renderer.last_fence();
        canvas.store.retire_generation(SceneGeneration(1), last);
        canvas.renderer.reclaim_retired(&mut canvas.store);
        assert_eq!(canvas.renderer.last_fence(), GpuFenceToken(1));
        canvas.renderer.finish().unwrap();
        assert_eq!(canvas.renderer.last_fence(), GpuFenceToken(1));
        assert_eq!(canvas.store.material_count(), 0);
    }

    #[test]
    fn a_picture_can_be_read_back_between_shown_ones() {
        let options = WindowOptions {
            check: false,
            ..CHECKED
        };
        let Some(mut canvas) = Canvas::in_window(options) else {
            return;
        };
        for _ in 0..3 {
            canvas.show(RED, at(0, 0, 8, 8));
            let frame = canvas.filter(&[], vec![pass(Image::Picture, Image::Picture, |_| {})]);
            let want = [RED_PIXEL, BLACK_PIXEL, BLACK_PIXEL, BLACK_PIXEL];
            assert_eq!(quarters(&frame), want);
        }
        assert_eq!(canvas.renderer.last_fence(), GpuFenceToken(6));
    }

    #[test]
    fn a_renderer_without_a_window_shows_nothing() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        assert_eq!(canvas.renderer.window_size(), None);
        canvas.renderer.resize_window(5, 5);
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let camera = CameraSample {
            shot,
            tick: 0,
            view: identity_3x4(0.0, 0.0, 0.0),
            projection: IDENTITY,
        };
        let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        let snapshot = builder.build().unwrap();
        let mode = ProjectionMode::VulkanStandard;
        let (store, place) = (&mut canvas.store, at(0, 0, 8, 8));
        let shown =
            canvas
                .renderer
                .present_eye(store, &snapshot, Eye::Left, [0.0; 4], mode, None, place);
        assert!(matches!(shown, Err(RenderError::NoWindow)));
    }

    #[test]
    fn overlays_are_drawn_last_in_the_games_pixels() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let white = picture(1, 1, vec![255; 4]);
        let (generation, fence) = (SceneGeneration(1), GpuFenceToken(0));
        canvas.store.upsert_texture(generation, white, fence);
        let batch = |texture: Option<u64>, corners, color: [f32; 4]| {
            // the texture, or white, times the corners' color
            let made = pass(Image::Picture, Image::Picture, |m| {
                m.blend = BlendState::ALPHA_BLEND;
                let stage = &mut m.tev.as_mut().unwrap().stages[0];
                for part in [&mut stage.color.sources, &mut stage.alpha.sources] {
                    part[0] = Source::Primary;
                }
                if texture.is_none() {
                    m.texture_units[0] = None;
                }
            });
            OverlayBatch {
                content: Default::default(),
                after: None,
                texture: texture.map(TextureKey),
                material: made.material,
                screen: SCREEN,
                clip: None,
                writes: [true; 4],
                quads: vec![ScreenQuad {
                    corners,
                    uvs: [[0.5; 2]; 4],
                    colors: [color; 4],
                }],
            }
        };
        let whole = [[0.0, 0.0], [400.0, 0.0], [0.0, 240.0], [400.0, 240.0]];
        let right = [[200.0, 0.0], [400.0, 0.0], [200.0, 120.0], [400.0, 120.0]];
        let mirror = pass(Image::Picture, Image::Picture, |_| {});
        let filter = PictureFilter::new(vec![], vec![mirror]).unwrap();
        let frame = canvas.draw(|builder, _| {
            builder.set_filter(Eye::Left, filter).unwrap();
            for batch in [
                batch(None, whole, [0.0, 0.0, 1.0, 1.0]),
                batch(Some(1), right, [1.0, 0.0, 0.0, 1.0]),
                // see-through
                batch(Some(1), whole, [0.0, 1.0, 0.0, 0.0]),
                // its texture is lost
                batch(Some(99), whole, [0.0, 1.0, 0.0, 1.0]),
            ] {
                builder.push_overlay(Eye::Left, batch).unwrap();
            }
        });
        let want = [BLUE_PIXEL, RED_PIXEL, BLUE_PIXEL, BLUE_PIXEL];
        assert_eq!((quarters(&frame), frame.filter_passes), (want, 1));
        // and without anything else
        let frame = canvas.draw(|builder, _| {
            let red = batch(None, right, [1.0, 0.0, 0.0, 1.0]);
            builder.push_overlay(Eye::Left, red).unwrap();
        });
        assert_eq!(quarters(&frame)[..2], [BLACK_PIXEL, RED_PIXEL]);

        // on the bottom screen, whose right half begins at 160
        let red = [1.0, 0.0, 0.0, 1.0];
        let half = [[160.0, 0.0], [320.0, 0.0], [160.0, 240.0], [320.0, 240.0]];
        let below = OverlayBatch {
            screen: BOTTOM,
            ..batch(None, half, red)
        };
        // clipped to its lower part, and without red
        let frame = canvas.draw(|builder, _| {
            let clipped = OverlayBatch {
                clip: Some([0.0, 120.0, 320.0, 240.0]),
                ..below.clone()
            };
            builder.push_overlay(Eye::Left, clipped).unwrap();
        });
        let want = [BLACK_PIXEL, BLACK_PIXEL, BLACK_PIXEL, RED_PIXEL];
        assert_eq!(quarters(&frame), want);
        let frame = canvas.draw(|builder, _| {
            let white = OverlayBatch {
                writes: [false, true, true, true],
                ..batch(None, whole, [1.0; 4])
            };
            builder.push_overlay(Eye::Left, white).unwrap();
            // the one after a clipped one is whole again
            let none = OverlayBatch {
                clip: Some([0.0; 4]),
                ..below.clone()
            };
            builder.push_overlay(Eye::Left, none).unwrap();
            builder.push_overlay(Eye::Left, below).unwrap();
        });
        let cyan = [0, 255, 255];
        assert_eq!(quarters(&frame), [cyan, RED_PIXEL, cyan, RED_PIXEL]);
    }

    #[test]
    fn a_depth_only_pass_writes_depth_if_its_material_does() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let generation = SceneGeneration(1);
        let mesh = |asset, z| {
            let corners = [[-1.0, -1.0, z], [3.0, -1.0, z], [-1.0, 3.0, z]];
            make_triangle(asset, 0, CoordinateSpace::World, corners)
        };
        let fence = GpuFenceToken(0);
        canvas.store.upsert_mesh(generation, mesh(30, 0.25), fence);
        canvas.store.upsert_mesh(generation, mesh(31, 0.5), fence);
        let mut red = canvas.store.material(canvas.paint).unwrap().clone();
        red.key = MaterialKey(8);
        red.base_color = [1.0, 0.0, 0.0, 1.0];
        red.depth_test = Some(CompareOp::LessEqual);
        canvas.store.upsert_material(generation, red.clone(), fence);
        for writes in [true, false] {
            let veil = MaterialResource {
                key: MaterialKey(7),
                depth_write: writes,
                ..red.clone()
            };
            canvas.store.upsert_material(generation, veil, fence);
            let frame = canvas.draw(|builder, store| {
                let passes = [
                    (30, 7, RenderPassKind::DepthOnly),
                    (31, 8, RenderPassKind::Opaque),
                ];
                for (asset, material, pass_kind) in passes {
                    let mesh = MeshKey {
                        asset: AssetKey(asset),
                        part: MeshPart(0),
                    };
                    let draw = SceneInstanceDraw {
                        key: InstanceMeshKey {
                            instance: InstanceId(1),
                            mesh,
                        },
                        material: Some(MaterialKey(material)),
                        pass_kind,
                        pass_index: 0,
                        transform: identity_3x4(0.0, 0.0, 0.0),
                        motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                        world_bounds: None,
                        skin_palette: None,
                        previous_skin_palette: None,
                        environment: None,
                    };
                    builder.push_draw(Eye::Left, draw, Some(store)).unwrap();
                }
            });
            // the near one hides the far one only if it wrote its depth
            let want = if writes { BLACK_PIXEL } else { RED_PIXEL };
            assert_eq!(quarters(&frame), [want; 4]);
        }
    }

    #[test]
    fn a_stencil_shows_a_draw_only_where_another_marked_it() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let generation = SceneGeneration(1);
        let fence = GpuFenceToken(0);
        // the left half, then everything
        let left = [[-9.0, 0.0, 0.25], [0.0, -9.0, 0.25], [0.0, 9.0, 0.25]];
        let all = [[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
        for (asset, corners) in [(30, left), (31, all)] {
            let mesh = make_triangle(asset, 0, CoordinateSpace::World, corners);
            canvas.store.upsert_mesh(generation, mesh, fence);
        }
        let paint = canvas.store.material(canvas.paint).unwrap().clone();
        let mut paint = |key, color, test, reference, pass, writes| {
            let material = MaterialResource {
                key: MaterialKey(key),
                base_color: color,
                depth_test: None,
                depth_write: false,
                stencil: Some(Stencil {
                    test,
                    reference,
                    compares: 0xFF,
                    writes,
                    operations: [StencilOperation::Keep, StencilOperation::Keep, pass],
                }),
                ..paint.clone()
            };
            canvas.store.upsert_material(generation, material, fence);
        };
        let (keep, replace) = (StencilOperation::Keep, StencilOperation::Replace);
        paint(7, [1.0; 4], CompareOp::Always, 1, replace, 0xFF);
        paint(8, [1.0, 0.0, 0.0, 1.0], CompareOp::Equal, 1, keep, 0xFF);
        paint(9, [0.0, 0.0, 1.0, 1.0], CompareOp::Equal, 0, keep, 0xFF);
        // marks nothing, as no bit may change
        paint(10, [1.0; 4], CompareOp::Always, 1, replace, 0);
        for (marks, want) in [
            (7, [RED_PIXEL, BLUE_PIXEL, RED_PIXEL, BLUE_PIXEL]),
            (10, [BLUE_PIXEL; 4]),
        ] {
            let frame = canvas.draw(|builder, store| {
                let passes = [
                    (30, marks, RenderPassKind::DepthOnly),
                    (31, 8, RenderPassKind::Opaque),
                    (31, 9, RenderPassKind::Opaque),
                ];
                for (asset, material, pass_kind) in passes {
                    let mesh = MeshKey {
                        asset: AssetKey(asset),
                        part: MeshPart(0),
                    };
                    let draw = SceneInstanceDraw {
                        key: InstanceMeshKey {
                            instance: InstanceId(1),
                            mesh,
                        },
                        material: Some(MaterialKey(material)),
                        pass_kind,
                        pass_index: 0,
                        transform: identity_3x4(0.0, 0.0, 0.0),
                        motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                        world_bounds: None,
                        skin_palette: None,
                        previous_skin_palette: None,
                        environment: None,
                    };
                    builder.push_draw(Eye::Left, draw, Some(store)).unwrap();
                }
            });
            assert_eq!(quarters(&frame), want);
        }
    }

    #[test]
    fn a_shadows_texture_is_mirrored_from_its_middle() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let generation = SceneGeneration(1);
        let texture = picture(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255]);
        canvas
            .store
            .upsert_texture(generation, texture, GpuFenceToken(0));
        let material = pass(Image::Picture, Image::Picture, |m| {
            m.key = MaterialKey(10);
            let unit = m.texture_units[0].as_mut().unwrap();
            unit.texture = Some(TextureKey(1));
            unit.wrap = [WrapMode::Mirror; 2];
        });
        canvas
            .store
            .upsert_material(generation, material.material, GpuFenceToken(0));
        let frame = canvas.draw(|builder, _| {
            let whole = vec![square([0.0, 0.0], 1.0, [1.0; 3])];
            let key = MaterialKey(10);
            builder
                .push_effect(Eye::Left, key, None, Effect::Ground(whole))
                .unwrap();
        });
        let row = [0, 3, 4, 7].map(|x| frame.pixel(x, 4));
        assert_eq!(row[0], [255, 0, 0, 255]);
        assert_eq!(row[1], [0, 0, 255, 255]);
        assert_eq!((row[2], row[3]), (row[1], row[0]));
    }

    #[test]
    fn a_filter_goes_through_small_pictures() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        // descriptors are kept while there is a texture, so one is read that adds nothing
        let texture = picture(1, 1, vec![0; 4]);
        let fence = GpuFenceToken(0);
        canvas
            .store
            .upsert_texture(SceneGeneration(1), texture, fence);
        let nothing = pass(Image::Picture, Image::Texture(TextureKey(1)), |m| {
            m.blend = BlendState::ADDITIVE;
        });
        let small = pass(Image::Work(0), Image::Picture, |_| {});
        let mut back = pass(Image::Picture, Image::Work(0), |_| {});
        // left and right change places
        for corner in &mut back.corners {
            corner[0][0] = 1.0 - corner[0][0];
        }
        let passes = vec![small, back.clone(), nothing.clone()];
        let turned = [BLACK_PIXEL, RED_PIXEL, BLACK_PIXEL, BLACK_PIXEL];
        let frame = canvas.filter(&[[4, 2]], passes.clone());
        assert_eq!(quarters(&frame), turned);
        assert_eq!(frame.filter_passes, 3);
        let sets = canvas.renderer.descriptor_set_count();
        // with work images of another size, and more of them
        let small = pass(Image::Work(1), Image::Picture, |_| {});
        let half = pass(Image::Work(0), Image::Work(1), |_| {});
        let frame = canvas.filter(&[[2, 4], [8, 4]], vec![small, half, back, nothing]);
        assert_eq!(quarters(&frame), turned);
        let frame = canvas.filter(&[[4, 2]], passes);
        assert_eq!(quarters(&frame), turned);
        // none is left for images that are gone
        assert_ne!(sets, 0);
        assert_eq!(canvas.renderer.descriptor_set_count(), sets);
    }

    #[test]
    fn a_pass_reads_the_picture_as_it_was() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        // one minus the color
        let invert = || {
            pass(Image::Picture, Image::Picture, |m| {
                m.tev.as_mut().unwrap().stages[0].color.operands[0] = 1;
            })
        };
        let frame = canvas.filter(&[], vec![invert()]);
        let white = [255; 3];
        assert_eq!(quarters(&frame), [[0, 255, 255], white, white, white]);
        let frame = canvas.filter(&[], vec![invert(), invert()]);
        let first = [RED_PIXEL, BLACK_PIXEL, BLACK_PIXEL, BLACK_PIXEL];
        assert_eq!(quarters(&frame), first);
        // and without a filter it is left alone
        let frame = canvas.filter(&[], vec![]);
        assert_eq!((quarters(&frame), frame.filter_passes), (first, 0));
    }

    #[test]
    fn a_small_picture_begins_black() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let add = |m: &mut MaterialResource| m.blend = BlendState::ADDITIVE;
        let passes = vec![
            pass(Image::Work(0), Image::Picture, |m| {
                add(m);
                // half the color
                let stage = &mut m.tev.as_mut().unwrap().stages[0];
                stage.color.operation = Operation::Modulate;
                stage.color.sources[1] = Source::Constant;
                stage.constant = [128; 4];
            }),
            pass(Image::Picture, Image::Work(0), |_| {}),
        ];
        for _ in 0..3 {
            let frame = canvas.filter(&[[8, 8]], passes.clone());
            assert_eq!(quarters(&frame)[0], [128, 0, 0]);
        }
    }

    #[test]
    fn a_filter_uses_the_new_render_target_after_resize() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let passes = || vec![pass(Image::Picture, Image::Picture, |_| {})];
        let initial = canvas.filter(&[], passes());
        assert_eq!(initial.filter_passes, 1);
        canvas.renderer.resize(16, 12).unwrap();
        let resized = canvas.filter(&[], passes());
        assert_eq!(
            (resized.width, resized.height, resized.filter_passes),
            (16, 12, 1)
        );
        canvas.renderer.resize(8, 8).unwrap();
        assert_eq!(canvas.filter(&[], passes()).rgba8, initial.rgba8);
    }

    /// A renderer with all effects, and a picture that uses them.
    fn with_effects(ahead: bool) -> Option<(Canvas, impl Fn(&mut Canvas) -> RenderedFrame)> {
        let mut canvas = Canvas::new()?;
        canvas.renderer.set_anti_aliasing(4).unwrap();
        canvas.renderer.set_ambient_occlusion(1.0);
        canvas.renderer.set_shadow_resolution(1024);
        canvas.renderer.set_ray_traced_reflections(0.5);
        canvas.renderer.set_film_grain(true);
        if ahead {
            canvas.renderer.make_pipelines_ahead();
        }
        let draw = |canvas: &mut Canvas| canvas.filter(&[], vec![pass(Image::Picture, Image::Picture, |_| {})]);
        Some((canvas, draw))
    }

    fn wait_for_pipelines(renderer: &UnlitRenderer) {
        let began = std::time::Instant::now();
        while renderer.pipelines_left() > 0 {
            assert!(began.elapsed().as_secs() < 120, "{} pipelines are left", renderer.pipelines_left());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_picture_waits_only_for_pipelines_that_are_not_listed() {
        let Some((mut canvas, draw)) = with_effects(true) else {
            return;
        };
        wait_for_pipelines(&canvas.renderer);
        let picture = draw(&mut canvas);
        let listed = listed::for_scene(canvas.renderer.attachments(), false);
        let unlisted = canvas.renderer.pipelines.keys().filter(|&&(_, key)| !listed.contains(&key)).count();
        assert_eq!(canvas.renderer.last_cpu_timings().pipeline_misses as usize, unlisted);
        // another size makes the compute filters anew, which the threads had ready
        wait_for_pipelines(&canvas.renderer);
        canvas.renderer.resize(16, 16).unwrap();
        draw(&mut canvas);
        assert_eq!(canvas.renderer.last_cpu_timings().pipeline_misses, 0);

        // and they are the pipelines it would have made itself
        let Some((mut alone, draw)) = with_effects(false) else {
            return;
        };
        assert_eq!(draw(&mut alone).rgba8, picture.rgba8);
        assert!(alone.renderer.last_cpu_timings().pipeline_misses > 0);
        assert_eq!(alone.renderer.pipelines_left(), 0);
    }

    #[test]
    fn a_picture_need_not_wait_for_all_and_the_settings_may_change_meanwhile() {
        let Some((mut canvas, draw)) = with_effects(true) else {
            return;
        };
        let first = draw(&mut canvas);
        for samples in [2, 0, 4] {
            canvas.renderer.set_anti_aliasing(samples).unwrap();
            canvas.renderer.make_pipelines_ahead();
            draw(&mut canvas);
        }
        canvas.renderer.set_ambient_occlusion(0.0);
        canvas.renderer.make_pipelines_ahead();
        draw(&mut canvas);
        canvas.renderer.set_ambient_occlusion(1.0);
        canvas.renderer.make_pipelines_ahead();
        // the grain moves from picture to picture
        canvas.renderer.post_frame_counter = 0;
        assert_eq!(draw(&mut canvas).rgba8, first.rgba8);
        // dropped with most of them still to be made
        assert!(canvas.renderer.pipelines_left() > 0);
    }

    #[test]
    fn anti_aliasing_blends_only_the_edges_and_can_be_turned_off() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let paint = canvas.paint;
        // its right and lower edges go through the middle of pixels
        let draw = |canvas: &mut Canvas| {
            canvas.draw(|builder, _| {
                let quad = vec![square([-0.4, -0.4], 0.52, RED)];
                let effect = Effect::Ground(quad);
                builder
                    .push_effect(Eye::Left, paint, None, effect)
                    .unwrap();
            })
        };
        let blended = |frame: &RenderedFrame| {
            let pixels = frame.rgba8.chunks_exact(4);
            pixels.filter(|p| !matches!(p[0], 0 | 255)).count()
        };
        let plain = draw(&mut canvas);
        assert_eq!(blended(&plain), 0);

        let samples = canvas.renderer.set_anti_aliasing(4).unwrap();
        if samples == 1 {
            return;
        }
        let smooth = draw(&mut canvas);
        assert!(blended(&smooth) > 0);
        assert_eq!(smooth.pixel(2, 2), plain.pixel(2, 2));
        assert_eq!(smooth.pixel(7, 7), plain.pixel(7, 7));

        // the passes after the scene, which read the merged picture and its depth
        canvas.renderer.set_ambient_occlusion(1.0);
        canvas.renderer.set_shadow_resolution(1024);
        let passes = vec![pass(Image::Picture, Image::Picture, |_| {})];
        assert_eq!(canvas.filter(&[], passes).filter_passes, 1);
        canvas.renderer.set_ambient_occlusion(0.0);
        canvas.renderer.set_shadow_resolution(0);

        canvas.renderer.resize(16, 16).unwrap();
        assert!(blended(&draw(&mut canvas)) > 0);
        canvas.renderer.resize(8, 8).unwrap();
        assert_eq!(draw(&mut canvas).rgba8, smooth.rgba8);
        assert_eq!(canvas.renderer.set_anti_aliasing(0).unwrap(), 1);
        assert_eq!(draw(&mut canvas).rgba8, plain.rgba8);

        // the other screen's picture keeps its image as the samples change under it
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let camera = CameraSample {
            shot,
            tick: 0,
            view: identity_3x4(0.0, 0.0, 0.0),
            projection: IDENTITY,
        };
        let mut empty = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
        empty.set_eye_camera(Eye::Left, camera).unwrap();
        let empty = empty.build().unwrap();
        let mut beside = |renderer: &mut UnlitRenderer| {
            let (mode, black) = (ProjectionMode::VulkanStandard, [0.0; 4]);
            let (store, eye) = (&mut canvas.store, Eye::Left);
            let picture = Sampled::Beside;
            renderer
                .draw_for_shaders(store, &empty, eye, black, mode, picture, [8, 6])
                .unwrap()
        };
        let before = beside(&mut canvas.renderer);
        for wanted in [4, 2, 1] {
            canvas.renderer.set_anti_aliasing(wanted).unwrap();
            assert_eq!(beside(&mut canvas.renderer), before);
        }
    }

    #[test]
    fn anti_aliasing_smooths_what_an_alpha_test_cuts() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let generation = SceneGeneration(1);
        let free = GpuFenceToken(0);
        // white leaves in the left half of a texture that is clear on the right
        let row = [[255; 4], [255; 4], [255, 255, 255, 0], [255, 255, 255, 0]].concat();
        let leaves = picture(4, 1, row);
        let texture = leaves.key();
        canvas.store.upsert_texture(generation, leaves, free);
        let key = MeshKey {
            asset: AssetKey(30),
            part: MeshPart(0),
        };
        let mesh = MeshGeometry::new(MeshGeometryDesc {
            key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]],
            normals: None,
            // the middle goes askew through the picture
            uv0: Some(vec![[0.3, 0.5], [1.3, 0.5], [0.7, 0.5]]),
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2],
        });
        canvas.store.upsert_mesh(generation, mesh.unwrap(), free);
        let mut material = MaterialResource::new(
            MaterialKey(8),
            ResourceVersion(0),
            [1.0; 4],
            Some(texture),
            AlphaMode::Mask { cutoff: 0.5 },
            CullMode::None,
            true,
        )
        .unwrap();
        material.wrap = [WrapMode::Clamp; 2];
        canvas.store.upsert_material(generation, material, free);
        let mut draw = |canvas: &mut Canvas| {
            canvas.draw(|builder, store| {
                let draw = SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(1),
                        mesh: key,
                    },
                    material: Some(MaterialKey(8)),
                    pass_kind: RenderPassKind::Opaque,
                    pass_index: 0,
                    transform: identity_3x4(0.0, 0.0, 0.0),
                    motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                    world_bounds: None,
                    skin_palette: None,
                    previous_skin_palette: None,
                    environment: None,
                };
                builder.push_draw(Eye::Left, draw, Some(store)).unwrap();
            })
        };
        let greens = |frame: &RenderedFrame| -> Vec<u8> {
            frame.rgba8.chunks_exact(4).map(|p| p[1]).collect()
        };
        let plain = greens(&draw(&mut canvas));
        let whole = |green: &u8| matches!(green, 0 | 255);
        assert!(plain.iter().all(whole));
        assert!(plain.contains(&0) && plain.contains(&255));
        if canvas.renderer.set_anti_aliasing(4).unwrap() == 1 {
            return;
        }
        let smooth = greens(&draw(&mut canvas));
        assert!(!smooth.iter().all(whole));
        // only at the cut, and what is well inside or outside stays
        let changed = plain.iter().zip(&smooth).filter(|(a, b)| a != b).count();
        assert!(changed < plain.len() / 3, "{changed} pixels changed");
        assert!(smooth.contains(&0) && smooth.contains(&255));
        canvas.renderer.set_anti_aliasing(1).unwrap();
        assert_eq!(greens(&draw(&mut canvas)), plain);

        let blocks = TextureFilter {
            linear_magnify: false,
            linear_minify: false,
            ..TextureFilter::default()
        };
        assert_eq!(filter_for_cut(blocks), blocks);
        let leaves = filter_for_cut(TextureFilter {
            levels: [0, 4],
            ..blocks
        });
        assert!(leaves.linear_magnify && leaves.linear_minify);
    }

    #[test]
    fn a_filter_adds_a_texture() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let glow = || {
            let mut glow = pass(Image::Picture, Image::Picture, |m| {
                m.blend = BlendState::ADDITIVE;
                m.texture_units[1] = m.texture_units[0].map(|unit| TextureUnitBinding {
                    uv_channel: 1,
                    ..unit
                });
                m.tev.as_mut().unwrap().stages[0].color.sources[0] = Source::Texture1;
            });
            glow.sources[1] = Some(Image::Texture(TextureKey(1)));
            // the right half of the texture, which is blue
            glow.corners = UPRIGHT.map(|corner| [corner, [0.75, 0.5], [0.0; 2]]);
            glow
        };
        // left out while the texture is not there
        let frame = canvas.filter(&[], vec![glow()]);
        assert_eq!(quarters(&frame)[0], RED_PIXEL);
        assert_eq!(frame.filter_passes, 0);
        let texture = picture(2, 1, vec![0, 255, 0, 255, 0, 0, 255, 255]);
        let generation = SceneGeneration(1);
        canvas
            .store
            .upsert_texture(generation, texture, GpuFenceToken(0));
        let frame = canvas.filter(&[], vec![glow()]);
        assert_eq!(quarters(&frame)[..2], [[255, 0, 255], BLUE_PIXEL]);
        assert_eq!(frame.filter_passes, 1);
    }

    /// Opaque, and shows `source` as it is.
    fn shows(m: &mut MaterialResource, source: Source) {
        m.blend = BlendState::OPAQUE;
        m.tev.as_mut().unwrap().stages[0].color.sources[0] = source;
    }

    /// `want` within a step, or two below as colors are cut down, unless there is no Vulkan here.
    fn check(what: &str, got: Option<([u8; 4], usize)>, want: [u8; 3]) {
        let Some((pixel, _)) = got else { return };
        let near = pixel
            .iter()
            .zip(want)
            .all(|(&a, b)| a <= b.saturating_add(1) && b <= a.saturating_add(2));
        assert!(near, "{what}: {pixel:?}, not {want:?}");
    }

    const OUT: [f32; 3] = [0.0, 0.0, 1.0];
    const AWAY: [f32; 3] = [0.0, 0.0, -1.0];

    /// 0.8 of it falls on what faces the camera
    fn source() -> LightSource {
        LightSource {
            direction: [0.0, 0.6, 0.8],
            place: None,
            spot: [0.0; 3],
            attenuation: None,
            diffuse: [1.0, 0.5, 0.0],
            ambient: [0.1; 3],
            specular: [[0.0; 3]; 2],
            geometric: [false; 2],
            two_sided: false,
        }
    }

    fn light() -> Light {
        shone([source()])
    }

    fn shone<const N: usize>(sources: [LightSource; N]) -> Light {
        Light {
            sources: sources.into(),
            global_ambient: [0.0; 3],
            lookups: Default::default(),
            fresnel: [false; 2],
            clamp_highlights: false,
            normal_map: None,
        }
    }

    fn lit(normal: [f32; 3], light: Light) -> Lit {
        Lit {
            normal: Some(normal),
            environment: DrawEnvironment {
                light: Some(light),
                ..DrawEnvironment::default()
            },
            ..Lit::default()
        }
    }

    #[test]
    fn light_depends_on_the_angle() {
        let show = |normal, light| lit(normal, light).draw(|m| shows(m, Source::LightPrimary));
        check("lit", show(OUT, light()), [230, 128, 26]);
        check("behind", show(AWAY, light()), [26, 26, 26]);
        let two_sided = shone([LightSource {
            two_sided: true,
            ..source()
        }]);
        check("both sides", show(AWAY, two_sided), [230, 128, 26]);
    }

    #[test]
    fn a_light_stays_in_the_world_as_the_camera_turns() {
        let environment = lit(OUT, light()).environment;
        // looks along the world's x axis
        let context = shader::DrawContext {
            environment: Some(&environment),
            view: [0., 0., -1., 5., 0., 1., 0., 6., 1., 0., 0., 7.],
            ..shader::DrawContext::default()
        };
        let material = MaterialResource::new(
            MaterialKey(1),
            ResourceVersion(0),
            [1.0; 4],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        );
        let packed = shader::pack_gpu_material_le(Some(&material.unwrap()), &context);
        let at = |i: usize| f32::from_le_bytes(packed[i..i + 4].try_into().unwrap());
        assert_eq!([at(512), at(516), at(520), at(524)], [-0.8, 0.6, 0.0, 1.0]);
    }

    #[test]
    fn highlights_come_from_tables() {
        // each entry is its own place, from 0 to 1
        let ramp = std::array::from_fn(|i| [i as f32 / 256.0, 1.0 / 256.0]);
        let ramp = Arc::new(Table(Box::new(ramp)));
        let shine = |input, positive, scale| Light {
            lookups: [
                Some(Lookup {
                    table: ramp.clone(),
                    input,
                    positive,
                    scale,
                }),
                None,
                None,
                None,
                None,
                None,
            ],
            ..shone([LightSource {
                specular: [[1.0, 0.5, 0.0], [0.0; 3]],
                ..source()
            }])
        };
        let show = |normal, light| lit(normal, light).draw(|m| shows(m, Source::LightSecondary));
        let by_light = |positive| shine(Input::LightNormal, positive, 1.0);
        check("light and normal", show(OUT, by_light(true)), [204, 102, 0]);
        check("nothing behind", show(AWAY, by_light(true)), [0, 0, 0]);
        check("signed", show(OUT, by_light(false)), [102, 51, 0]);
        check("signed, behind", show(AWAY, by_light(false)), [153, 76, 0]);
        let scaled = shine(Input::LightNormal, true, 0.25);
        check("scaled", show(OUT, scaled), [51, 26, 0]);
        // half way between the light and the camera, 0.9487 of both
        let half = |input| shine(input, true, 1.0);
        check("half", show(OUT, half(Input::NormalHalf)), [242, 121, 0]);
        check(
            "view",
            show([0.6, 0.0, 0.8], half(Input::ViewHalf)),
            [242, 121, 0],
        );
        let tilted = show([0.6, 0.0, 0.8], half(Input::NormalView));
        check("normal and view", tilted, [204, 102, 0]);

        // without a table all of the color is added
        let plain_source = LightSource {
            specular: [[0.0, 0.0, 0.5], [0.0, 0.5, 0.0]],
            ..source()
        };
        let plain = shone([plain_source.clone()]);
        check("plain", show(OUT, plain.clone()), [0, 128, 128]);
        check("plain, behind", show(AWAY, plain.clone()), [0, 128, 128]);
        let clamped = Light {
            clamp_highlights: true,
            ..plain
        };
        check("clamped", show(OUT, clamped.clone()), [0, 128, 128]);
        check("clamped, behind", show(AWAY, clamped), [0, 0, 0]);
        // 0.8 / |(0, 0.6, 1.8)|^2
        let geometric = shone([LightSource {
            geometric: [true, false],
            ..plain_source
        }]);
        check("geometric", show(OUT, geometric), [0, 128, 28]);
    }

    #[test]
    fn a_draw_reads_its_own_second_table() {
        let flat = |value| Arc::new(Table(Box::new([[value, 0.0]; 256])));
        let lookup = |table| {
            Some(Lookup {
                table,
                input: Input::NormalView,
                positive: true,
                scale: 1.0,
            })
        };
        let two = Light {
            lookups: [lookup(flat(0.2)), lookup(flat(0.6)), None, None, None, None],
            ..shone([LightSource {
                specular: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                ..source()
            }])
        };
        let made = lit(OUT, two).draw(|m| shows(m, Source::LightSecondary));
        check("two tables", made, [51, 153, 0]);
    }

    #[test]
    fn reflections_and_fresnel_have_tables() {
        let flat = |value, scale| {
            Some(Lookup {
                table: Arc::new(Table(Box::new([[value, 0.0]; 256]))),
                input: Input::NormalView,
                positive: true,
                scale,
            })
        };
        let shine = |tables, fresnel| Light {
            lookups: tables,
            fresnel,
            ..shone([LightSource {
                specular: [[0.0; 3], [1.0; 3]],
                ..source()
            }])
        };
        let show = |light, source| lit(OUT, light).draw(|m| shows(m, source));
        let colors = [
            None,
            flat(0.5, 1.0),
            None,
            flat(0.2, 1.0),
            flat(0.2, 2.0),
            flat(0.2, 4.0),
        ];
        let made = show(shine(colors, [false; 2]), Source::LightSecondary);
        check("each color", made, [26, 51, 102]);
        let red = [None, None, None, flat(0.4, 1.0), None, None];
        let made = show(shine(red, [false; 2]), Source::LightSecondary);
        check("red for all", made, [102; 3]);

        // the alpha as a color
        let alpha = |fresnel, source| {
            let tables = [None, None, flat(0.3, 1.0), None, None, None];
            lit(OUT, shine(tables, fresnel)).draw(|m| {
                shows(m, source);
                m.tev.as_mut().unwrap().stages[0].color.operands[0] = 2;
            })
        };
        let (primary, secondary) = (Source::LightPrimary, Source::LightSecondary);
        check("diffuse", alpha([true, false], primary), [77; 3]);
        check("not specular", alpha([true, false], secondary), [255; 3]);
        check("specular", alpha([false, true], secondary), [77; 3]);
        check("not diffuse", alpha([false, true], primary), [255; 3]);
    }

    /// Every table layout of the game's materials, with random colors, tables, directions and settings.
    #[test]
    fn lights_are_shaded_as_the_emulator_does() {
        use zakuro_gpu::lighting::{Lighting, Tables, REG_ENABLE, REG_TABLE_INDEX};
        // xorshift, so that each run has the same numbers
        let mut seed = 0x2545_F491u32;
        let mut random = move |below: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) % below
        };
        for case in 0..100 {
            let layout = [0, 1, 2, 3, 5][case % 5];
            let mut registers = vec![0; 0x300];
            registers[REG_ENABLE] = 1;
            // half of them have two lights
            let lights = 1 + case / 5 % 2;
            registers[0x1C2] = lights as u32 - 1;
            registers[0x1D9] = 0x10;
            let share = 1.0 / lights as f32;
            for color in (0..lights)
                .flat_map(|light| (0x140..0x144).map(move |color| color + light * 0x10))
                .chain([0x1C0])
            {
                let limit = if matches!(color & 15, 3 | 0) && color > 0x142 && color != 0x150 {
                    60
                } else {
                    (256.0 * share) as u32
                };
                registers[color] = random(limit) << 20 | random(limit) << 10 | random(limit);
            }
            for block in (0..lights).map(|light| 0x140 + light * 0x10) {
                // halves between -1 and 1 for x and y, and 0.5 to 1 for z
                let mut side = || random(0x3C00) | random(2) << 15;
                registers[block + 4] = side() | side() << 16;
                registers[block + 5] = 0x3800 | random(0x400);
                // directional, then two sided and both geometric factors
                registers[block + 9] = random(2) | random(8) << 1;
                // what it shines along, and the distance times 0.06 to 0.25 on 0.25 to 0.5
                registers[block + 6] = random(0x1000) | random(0x1000) << 16;
                registers[block + 7] = random(0x1000);
                registers[block + 10] = 0x3_D000 | random(0x1000);
                registers[block + 11] = 0x3_B000 | random(0x2000);
            }
            registers[0x1C3] =
                0x8000_0400 | random(2) << 29 | layout << 4 | random(4) << 2 | random(2) << 27;
            registers[0x1C4] = 0xFF00_FFFF | random(128) << 16;
            for light in 0..lights {
                if registers[0x149 + light * 0x10] & 1 == 0 {
                    registers[0x1C4] ^= random(2) << (24 + light);
                }
            }
            registers[0x1D0] = random(1 << 28) & 0x222_2222;
            for table in [0, 1, 3, 4, 5, 6] {
                registers[0x1D1] |= random(6) << (table * 4);
                registers[0x1D2] |= [0, 1, 6, 7][random(4) as usize] << (table * 4);
            }
            let mut tables = Tables::default();
            let mut sent = Vec::new();
            for number in 0..18 {
                // a line that goes on through zero, whose negative half comes last
                let (at_zero, slope) = (random(2000) + 1000, random(1000));
                let signed = number < 7 && registers[0x1D0] >> (number * 4 + 1) & 1 != 0;
                let words: [u32; 256] = std::array::from_fn(|i| {
                    let i = if signed && i > 127 {
                        i as i32 - 256
                    } else {
                        i as i32
                    };
                    let value = at_zero as i32 + slope as i32 * i / 256;
                    value as u32 | (slope * 2047 / 4095 / 256) << 12
                });
                registers[REG_TABLE_INDEX] = number << 8;
                tables.write_all(&mut registers, [&words, &[]]);
                sent.push(Arc::new(Table::decode(&words)));
            }
            let normal = [random(200), random(200)].map(|v| v as f32 / 200.0 - 0.5);
            let length = (normal[0] * normal[0] + normal[1] * normal[1] + 0.49).sqrt();
            let normal = [normal[0] / length, normal[1] / length, 0.7 / length];

            // from the pixel to the camera, which is half a pixel off the middle
            let beside = 7.0 * 0.5f32.tan() / 64.0;
            let seen = [-beside, beside, 7.0];
            // turns z to the normal
            let turn = [-normal[1], normal[0], 0.0, 1.0 + normal[2]];
            let shaded = Lighting::read(&registers).unwrap();
            let wanted = shaded.shade(&tables, turn, seen, &[[0.0; 4]; 4]);
            let view = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., -5.];
            let light = Light::decode(|r| registers[r], |t| Some(sent[t].clone()), &view).unwrap();
            for (source, wanted) in [
                (Source::LightPrimary, wanted.0),
                (Source::LightSecondary, wanted.1),
            ] {
                for (operand, wanted) in
                    [(0, [wanted[0], wanted[1], wanted[2]]), (2, [wanted[3]; 3])]
                {
                    let got = lit(normal, light.clone()).draw(|m| {
                        shows(m, source);
                        m.tev.as_mut().unwrap().stages[0].color.operands[0] = operand;
                    });
                    let Some((pixel, _)) = got else { return };
                    // the emulator rounds down, and this to the nearest
                    let near = pixel
                        .iter()
                        .zip(wanted)
                        .all(|(&a, b)| (f32::from(a) - b * 255.0).abs() <= 2.0);
                    assert!(
                        near,
                        "case {case}, layout {layout}, {source:?} {operand}: {pixel:?}, not {:?}",
                        wanted.map(|v| v * 255.0)
                    );
                }
            }
        }
    }

    #[test]
    fn a_normal_map_turns_the_normal() {
        // 0.6 along the texture's x
        let show = |blue, rebuild_z, tangent, direction| {
            let light = Light {
                normal_map: Some(NormalMap { unit: 0, rebuild_z }),
                ..shone([LightSource {
                    direction,
                    diffuse: [1.0; 3],
                    ambient: [0.0; 3],
                    ..source()
                }])
            };
            let scene = Lit {
                tangent,
                texture: picture(1, 1, vec![204, 128, blue, 255]),
                ..lit(OUT, light)
            };
            scene.draw(|m| shows(m, Source::LightPrimary))
        };
        let (x, y) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        check("along x", show(230, false, Some(x), x), [153; 3]);
        check("along y", show(230, false, Some(y), y), [153; 3]);
        check("out", show(230, false, Some(x), OUT), [205; 3]);
        check("rebuilt", show(0, true, Some(x), OUT), [204; 3]);
        check("not rebuilt", show(0, false, Some(x), OUT), [0; 3]);
        // the game's frame without tangents is half a turn around
        check(
            "no tangents",
            show(230, false, None, [-1.0, 0.0, 0.0]),
            [153; 3],
        );
    }

    #[test]
    fn corners_blend_their_turns_and_not_their_normals() {
        let light = shone([LightSource {
            direction: [0.0, 0.0, -1.0],
            diffuse: [1.0; 3],
            ambient: [0.0; 3],
            ..source()
        }]);
        let scene = Lit {
            first_normal: Some(OUT),
            ..lit([0.0, 0.8, -0.6], light)
        };
        let Some(([shade, ..], _)) = scene.draw(|m| shows(m, Source::LightPrimary)) else {
            return;
        };
        // a quarter of the first corner's turn gives 0.135, a quarter of its normal 0.316
        assert!((30..45).contains(&shade), "{shade}");
    }

    #[test]
    fn a_mesh_without_normals_still_has_a_normal_map() {
        let show = |direction| {
            let light = Light {
                normal_map: Some(NormalMap {
                    unit: 0,
                    rebuild_z: false,
                }),
                ..shone([LightSource {
                    direction,
                    diffuse: [1.0; 3],
                    ambient: [0.0; 3],
                    ..source()
                }])
            };
            let scene = Lit {
                texture: picture(1, 1, vec![204, 128, 230, 255]),
                ..lit([0.0; 3], light)
            };
            scene.draw(|m| shows(m, Source::LightPrimary))
        };
        // half a turn around the view's axis
        check("along x", show([1.0, 0.0, 0.0]), [0; 3]);
        check("against x", show([-1.0, 0.0, 0.0]), [153; 3]);
        check("out", show(OUT), [205; 3]);
    }

    #[test]
    fn vertex_color_follows_the_games_shader() {
        let hemisphere = Hemisphere {
            ground: [0.2, 0.0, 0.0],
            sky: [0.0, 0.8, 0.0],
            up: OUT,
            bias: 0.5,
        };
        let show = |normal, color, rule: VertexColor| {
            let scene = Lit {
                normal: Some(normal),
                color,
                environment: DrawEnvironment {
                    hemisphere: Some(hemisphere),
                    ..DrawEnvironment::default()
                },
                ..Lit::default()
            };
            scene.draw(|m| {
                shows(m, Source::Primary);
                m.base_color = [0.5, 0.5, 0.5, 0.5];
                m.vertex_color = Some(rule);
            })
        };
        let rule = VertexColor {
            mesh_share: 0.5,
            hemisphere: false,
            shaded: false,
        };
        let sky = VertexColor {
            hemisphere: true,
            ..rule
        };
        let mesh = Some([0.0, 0.0, 1.0, 0.5]);
        check("only the material", show(OUT, None, rule), [128; 3]);
        check("only the mesh", show(OUT, mesh, rule), [0, 0, 128]);
        check("sky", show(OUT, None, sky), [0, 102, 0]);
        check("ground", show(AWAY, None, sky), [26, 0, 0]);
        check("between", show([1.0, 0.0, 0.0], None, sky), [13, 51, 0]);
        check("both", show(OUT, mesh, sky), [0, 102, 128]);
        let shaded = VertexColor {
            shaded: true,
            ..sky
        };
        // the alphas, 0.5 and 0.5, darken the sky
        check("shaded", show(OUT, mesh, shaded), [0, 26, 128]);
    }

    #[test]
    fn reflections_come_from_a_cube() {
        let faces = [
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [255, 255, 0],
            [0, 255, 255],
            [255, 0, 255],
        ];
        let show = |normal, faces: [Vec<Vec<u8>>; 6]| {
            let (key, version) = (TextureKey(1), ResourceVersion(0));
            let cube = TextureResource::cube(key, version, 2, TextureFormat::Rgba8Unorm, faces);
            let scene = Lit {
                normal: Some(normal),
                texture: cube.unwrap(),
                ..Lit::default()
            };
            scene.draw(|m| {
                shows(m, Source::Texture0);
                let unit = m.texture_units[0].as_mut().unwrap();
                (unit.mapping, unit.cube) = (Mapping::Cube, true);
            })
        };
        // the camera is toward +z, so these mirror it to each side
        for (normal, face) in [
            ([1.0, 0.0, 1.0], 0),
            ([-1.0, 0.0, 1.0], 1),
            ([0.0, 1.0, 1.0], 2),
            ([0.0, -1.0, 1.0], 3),
            (OUT, 4),
            ([1.0, 0.0, 0.0], 5),
        ] {
            let plain = faces.map(|[r, g, b]| vec![[r, g, b, 255].repeat(4)]);
            check("a face", show(normal, plain), faces[face]);
        }
        // the first row is up, and these mirror to the middle of a row
        let split = [[255, 0, 0, 255].repeat(2), [0, 0, 255, 255].repeat(2)].concat();
        let split = || std::array::from_fn(|_| vec![split.clone()]);
        let reads = |normal| show(normal, split()).map(|([r, _, b, _], _)| (r > 200, b > 200));
        let (up, down) = (reads([0.0, 0.236, 1.0]), reads([0.0, -0.236, 1.0]));
        assert!(up.is_none_or(|up| up == (true, false)));
        assert!(down.is_none_or(|down| down == (false, true)));
    }

    #[test]
    fn a_unit_gets_no_texture_of_another_kind() {
        // a cube for a flat unit and a flat one for a cube leave added draws out
        for mapping in [Mapping::Uv, Mapping::Cube] {
            let texture = match mapping {
                Mapping::Cube => picture(1, 1, vec![255; 4]),
                _ => {
                    let faces = std::array::from_fn(|_| vec![vec![255; 4]]);
                    let (key, version) = (TextureKey(1), ResourceVersion(0));
                    let format = TextureFormat::Rgba8Unorm;
                    TextureResource::cube(key, version, 1, format, faces).unwrap()
                }
            };
            let scene = Lit {
                normal: Some(OUT),
                texture,
                ..Lit::default()
            };
            let made = scene.draw(|m| {
                let unit = m.texture_units[0].as_mut().unwrap();
                (unit.mapping, unit.cube) = (mapping, mapping == Mapping::Cube);
            });
            assert!(made.is_none_or(|made| made == ([255, 0, 0, 255], 1)));
        }
    }

    #[test]
    fn a_sphere_map_is_read_by_the_normal() {
        for (normal, want) in [
            ([0.5, 0.0, 0.866_025_4], [0, 0, 255]),
            ([-0.5, 0.0, 0.866_025_4], [0, 255, 0]),
        ] {
            let scene = Lit {
                normal: Some(normal),
                ..Lit::default()
            };
            let made = scene.draw(|m| {
                shows(m, Source::Texture0);
                m.texture_units[0].as_mut().unwrap().mapping = Mapping::Sphere;
            });
            check("sphere", made, want);
        }
    }

    #[test]
    fn a_projected_texture_is_read_by_the_place_in_the_world() {
        // 0.3 z + 1.35 is 0.75 at the triangle, over 3
        let projector = [0., 0., 0.3, 1.35, 0., 0., 0., 1.5, 0., 0., 0., 3.];
        let show = |projector| {
            let scene = Lit {
                environment: DrawEnvironment {
                    projector,
                    ..DrawEnvironment::default()
                },
                ..Lit::default()
            };
            scene.draw(|m| m.texture_units[0].as_mut().unwrap().mapping = Mapping::Projected)
        };
        check("projected", show(Some(projector)), [255, 255, 0]);
        // nothing says where from
        let made = show(None);
        assert!(made.is_none_or(|made| made == ([255, 0, 0, 255], 1)));
    }

    #[test]
    fn the_second_unit_has_its_own_projection() {
        let projector = [0., 0., 0.3, 1.35, 0., 0., 0., 1.5, 0., 0., 0., 3.];
        let show = |second_projector| {
            let scene = Lit {
                environment: DrawEnvironment {
                    second_projector,
                    ..DrawEnvironment::default()
                },
                ..Lit::default()
            };
            scene.draw(|m| {
                shows(m, Source::Texture1);
                m.texture_units[1] = m.texture_units[0].take();
                m.texture_units[1].as_mut().unwrap().mapping = Mapping::Projected;
            })
        };
        check("the green half", show(Some(projector)), [0, 255, 0]);
        let right = projector.map(|v| if v == 1.35 { 2.85 } else { v });
        check("the blue half", show(Some(right)), [0, 0, 255]);
    }

    #[test]
    fn any_coordinates_read_any_texture() {
        let faces = [
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [255, 255, 0],
            [0, 255, 255],
            [255, 0, 255],
        ];
        let show = |normal, mapping, projector| {
            let (key, version) = (TextureKey(1), ResourceVersion(0));
            let plain = faces.map(|[r, g, b]| vec![[r, g, b, 255].repeat(4)]);
            let cube = TextureResource::cube(key, version, 2, TextureFormat::Rgba8Unorm, plain);
            let scene = Lit {
                normal: Some(normal),
                texture: cube.unwrap(),
                environment: DrawEnvironment {
                    projector,
                    ..DrawEnvironment::default()
                },
                ..Lit::default()
            };
            scene.draw(|m| {
                shows(m, Source::Texture0);
                let unit = m.texture_units[0].as_mut().unwrap();
                (unit.mapping, unit.cube) = (mapping, true);
            })
        };
        // the place itself is the direction: -y, and then -z
        let down = [0., 0., 0., 0.1, 0., 0., 0., -1., 0., 0., 0.1, 0.];
        check(
            "a projection's cube",
            show(OUT, Mapping::Projected, Some(down)),
            faces[3],
        );
        let away = [0., 0., 0., 0.1, 0., 0., 0., 0.2, 0., 0., 1., 0.];
        check(
            "behind",
            show(OUT, Mapping::Projected, Some(away)),
            faces[5],
        );
        // 1 to the right and 0.5 up
        let made = show([1.0, 0.0, 0.0], Mapping::Sphere, None);
        check("a sphere map's cube", made, faces[0]);

        // mirrored to about 0.75 on the right, in the blue half, or on the left, in the green one
        for (side, channel) in [(0.4114, 2), (-0.4114, 1)] {
            let scene = Lit {
                normal: Some([side, 0.0, 0.9114]),
                ..Lit::default()
            };
            let made = scene.draw(|m| {
                shows(m, Source::Texture0);
                m.texture_units[0].as_mut().unwrap().mapping = Mapping::Cube;
            });
            assert!(
                made.is_none_or(|(pixel, _)| pixel[channel] > 200),
                "{side}: {made:?}"
            );
        }
    }

    /// red, green, blue and white from 8 texels to 1
    fn levels() -> Vec<Vec<u8>> {
        [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255; 4],
        ]
        .iter()
        .zip([64, 16, 4, 1])
        .map(|(color, texels)| color.repeat(texels))
        .collect()
    }

    #[test]
    fn far_textures_use_smaller_levels() {
        let show = |spread, filter: TextureFilter| {
            let (key, version) = (TextureKey(1), ResourceVersion(0));
            let format = TextureFormat::Rgba8Unorm;
            let texture = TextureResource::new(key, version, 8, 8, format, levels());
            let scene = Lit {
                spread,
                texture: texture.unwrap(),
                ..Lit::default()
            };
            scene.draw(|m| {
                shows(m, Source::Texture0);
                m.texture_units[0].as_mut().unwrap().filter = filter;
            })
        };
        let all = TextureFilter {
            levels: [0, 3],
            ..TextureFilter::default()
        };
        let (red, green, blue) = ([255, 0, 0], [0, 255, 0], [0, 0, 255]);
        check("near", show(0.0, all), red);
        // 2.3 texels to a pixel, which is level 1.2
        let far = 7.2;
        check("far", show(far, all), green);
        check("off", show(far, TextureFilter::default()), red);
        let biased = |bias| TextureFilter { bias, ..all };
        check("biased", show(far, biased(256)), blue);
        check("biased nearer", show(far, biased(-256)), red);
        let up_to = |levels, bias| TextureFilter {
            levels,
            bias,
            ..all
        };
        check("last level", show(far, up_to([0, 1], 512)), green);
        check("first level", show(0.0, up_to([2, 3], 0)), blue);
        let blended = TextureFilter {
            linear_mipmaps: true,
            ..all
        };
        if let Some(([r, g, b, _], _)) = show(far, blended) {
            assert!(r == 0 && g > 180 && (20..75).contains(&b), "{r} {g} {b}");
        }
    }

    #[test]
    fn texels_blend_only_when_asked() {
        // a little past the middle of the first of two texels
        let show = |linear_magnify| {
            let scene = Lit {
                u: 0.4,
                ..Lit::default()
            };
            scene.draw(|m| {
                shows(m, Source::Texture0);
                m.texture_units[0].as_mut().unwrap().filter.linear_magnify = linear_magnify;
            })
        };
        check("nearest", show(false), [0, 255, 0]);
        check("linear", show(true), [0, 179, 76]);
        // the same for a level that is smaller than the screen's
        let (key, version) = (TextureKey(1), ResourceVersion(0));
        let stripes = |texels: usize| {
            [[0, 255, 0, 255], [0, 0, 255, 255]]
                .concat()
                .repeat(texels / 2)
        };
        let far = |linear_minify| {
            let format = TextureFormat::Rgba8Unorm;
            let images = vec![stripes(64), stripes(16), stripes(4), vec![0; 4]];
            let texture = TextureResource::new(key, version, 8, 8, format, images);
            let scene = Lit {
                spread: 7.2,
                texture: texture.unwrap(),
                ..Lit::default()
            };
            scene.draw(|m| {
                shows(m, Source::Texture0);
                m.texture_units[0].as_mut().unwrap().filter = TextureFilter {
                    linear_minify,
                    levels: [0, 3],
                    ..TextureFilter::default()
                };
            })
        };
        if let (Some((sharp, _)), Some((soft, _))) = (far(false), far(true)) {
            assert!(sharp[1] == 0 || sharp[1] == 255, "{sharp:?}");
            assert!(soft[1] > 0 && soft[1] < 255, "{soft:?}");
        }
    }

    #[test]
    fn a_cube_has_levels_too() {
        let (key, version) = (TextureKey(1), ResourceVersion(0));
        let format = TextureFormat::Rgba8Unorm;
        let mut faces: [Vec<Vec<u8>>; 6] = std::array::from_fn(|_| levels());
        // only this face's third level
        faces[4][2] = [9, 99, 199, 255].repeat(4);
        let cube = TextureResource::cube(key, version, 8, format, faces);
        let scene = Lit {
            normal: Some(OUT),
            texture: cube.unwrap(),
            ..Lit::default()
        };
        let made = scene.draw(|m| {
            shows(m, Source::Texture0);
            let unit = m.texture_units[0].as_mut().unwrap();
            (unit.mapping, unit.cube) = (Mapping::Cube, true);
            unit.filter.levels = [2, 2];
        });
        check("cube level", made, [9, 99, 199]);
    }

    #[test]
    fn fog_covers_by_distance() {
        // a share of the entry's place, which the steps continue
        let ramp = std::array::from_fn(|i| [i as f32 / 128.0, 1.0 / 128.0]);
        let ramp = Arc::new(Table(Box::new(ramp)));
        // The triangle is 7 away. This makes that (35 - 7 * 4) / 28 = 0.25.
        let fog = Fog {
            color: [0.0, 0.0, 1.0],
            table: ramp,
            flipped: false,
            depth: [[4.0, 35.0], [0.0, 28.0]],
        };
        let show = |fog: Fog, light| {
            let scene = Lit {
                normal: Some(OUT),
                environment: DrawEnvironment {
                    fog: Some(fog),
                    light,
                    ..DrawEnvironment::default()
                },
                ..Lit::default()
            };
            // green
            scene.draw(|m| shows(m, Source::Texture0))
        };
        check("a quarter left", show(fog.clone(), None), [0, 64, 191]);
        let flipped = Fog {
            flipped: true,
            ..fog.clone()
        };
        check("from the far end", show(flipped, None), [0, 191, 64]);
        let place = |above| Fog {
            depth: [[0.0, above], [-1.0, 0.0]],
            ..fog.clone()
        };
        check(
            "divided by the distance",
            show(place(3.5), None),
            [0, 128, 128],
        );
        // 0.2 * 128 is 25.6, between two entries
        let flat = std::array::from_fn(|i| if i == 25 { [0.5, 0.5] } else { [0.0; 2] });
        let step = Fog {
            table: Arc::new(Table(Box::new(flat))),
            ..place(1.4)
        };
        check("between entries", show(step, None), [0, 204, 51]);
        check("nearer than all", show(place(-1.0), None), [0, 0, 255]);
        check("farther than all", show(place(9.0), None), [0, 255, 0]);
        // the light's table is first in the buffer
        let lookup = Lookup {
            table: Arc::new(Table(Box::new([[0.0; 2]; 256]))),
            input: Input::NormalView,
            positive: true,
            scale: 1.0,
        };
        let light = Light {
            lookups: [Some(lookup), None, None, None, None, None],
            ..light()
        };
        check("with a light", show(fog, Some(light)), [0, 64, 191]);
    }

    #[test]
    fn a_sum_is_clamped_before_it_is_multiplied() {
        let made = over_red(0.25, |m| {
            m.blend = BlendState::OPAQUE;
            m.base_color = [0.5, 0.5, 0.5, 1.0];
            m.tev.as_mut().unwrap().stages[0].color = Combine {
                operation: Operation::AddMultiply,
                sources: [Source::Texture0, Source::Texture0, Source::Primary],
                operands: [0; 3],
                scale: 1,
            };
        });
        check("(1 + 1) / 2", made, [0, 128, 0]);
    }

    #[test]
    fn a_texture_wraps_as_its_material_says() {
        let (yellow, magenta) = ([255, 255, 0, 255], [255, 0, 255, 255]);
        for (u, wrap, want) in [
            (1.25, WrapMode::Repeat, yellow),
            (1.25, WrapMode::Mirror, magenta),
            (1.25, WrapMode::Clamp, magenta),
            (2.25, WrapMode::Repeat, yellow),
            (2.25, WrapMode::Mirror, yellow),
            (2.25, WrapMode::Clamp, magenta),
            // the default border is transparent black
            (1.25, WrapMode::Border, [255, 0, 0, 255]),
        ] {
            let Some(got) = over_red(u, |m| {
                m.texture_units[0].as_mut().unwrap().wrap = [wrap, WrapMode::Repeat];
            }) else {
                return;
            };
            assert_eq!(got, (want, 0), "{wrap:?} at {u}");
        }
        let white = over_red(1.25, |m| {
            let unit = m.texture_units[0].as_mut().unwrap();
            unit.wrap = [WrapMode::Border, WrapMode::Repeat];
            unit.filter.border = BorderColor::nearest([255; 4]);
        });
        check("a white border", white, [255; 3]);
    }

    #[test]
    fn combiners_start_from_vertex_color_times_diffuse() {
        let made = over_red(0.25, |m| {
            m.base_color = [0.0, 0.0, 1.0, 1.0];
            let first = &mut m.tev.as_mut().unwrap().stages[0];
            first.color.sources[0] = Source::Primary;
            first.alpha.sources[0] = Source::Primary;
        });
        assert!(made.is_none_or(|made| made == ([255, 0, 255, 255], 0)));
    }

    #[test]
    fn an_added_texture_that_cannot_be_sampled_adds_nothing() {
        let unread = |m: &mut MaterialResource| m.texture_units[0].as_mut().unwrap().texture = None;
        let made = over_red(0.25, unread);
        assert!(made.is_none_or(|made| made == ([255, 0, 0, 255], 1)));
        // an opaque one still covers what is behind it
        let made = over_red(0.25, |m| {
            unread(m);
            m.blend = BlendState::OPAQUE;
        });
        assert!(made.is_none_or(|made| made == ([255; 4], 0)));
        // nor does it matter to a stage that only names it
        let made = over_red(0.25, |m| {
            unread(m);
            for stage in &mut m.tev.as_mut().unwrap().stages {
                stage.color.sources = [Source::Constant, Source::Texture0, Source::Texture0];
                stage.alpha.sources = [Source::Constant, Source::Texture0, Source::Texture0];
                stage.constant = [0, 255, 0, 255];
            }
        });
        assert!(made.is_none_or(|made| made == ([255, 255, 0, 255], 0)));
    }

    #[test]
    fn a_light_that_is_off_is_black_without_alpha() {
        for source in [Source::LightPrimary, Source::LightSecondary] {
            let show = |operand| {
                Lit::default().draw(|m| {
                    shows(m, source);
                    m.tev.as_mut().unwrap().stages[0].color.operands[0] = operand;
                })
            };
            check("color", show(0), [0; 3]);
            check("alpha", show(2), [0; 3]);
        }
    }

    #[test]
    fn a_lit_material_keeps_its_own_alpha() {
        let clear = |m: &mut MaterialResource, source| {
            let last = &mut m.tev.as_mut().unwrap().stages[5];
            last.color.sources[0] = source;
            last.alpha.sources[0] = Source::Constant;
        };
        // its color does not matter, as its alpha is 0
        let made = over_red(0.25, |m| clear(m, Source::LightPrimary));
        assert!(made.is_none_or(|made| made == ([255, 0, 0, 255], 0)));
        // lighting in an argument that the operation does not read is not lighting
        let mut channels = [false; 2];
        let ran = over_red(0.25, |m| {
            m.tev.as_mut().unwrap().stages[5].color.sources[1] = Source::LightPrimary;
            channels = shader::tev_channels(m, false);
        });
        assert!(ran.is_none() || channels == [true; 2]);
    }
    #[test]
    fn synthetic_scene_lifecycle_render_resize_replace_fallback_and_reload() {
        let Some(mut renderer) = open_test_renderer(64, 64) else {
            return;
        };

        let bg_key = MeshKey {
            asset: AssetKey(100),
            part: MeshPart(0),
        };
        let fg_key = MeshKey {
            asset: AssetKey(101),
            part: MeshPart(0),
        };
        let accent_key = MeshKey {
            asset: AssetKey(102),
            part: MeshPart(0),
        };
        let tex_key = TextureKey(100);
        let bg_mat_key = MaterialKey(100);
        let fg_mat_key = MaterialKey(101);
        let accent_mat_key = MaterialKey(102);

        let make_quad = |key: MeshKey, x0: f32, x1: f32, y0: f32, y1: f32, z: f32| {
            MeshGeometry::new(MeshGeometryDesc {
                key,
                version: ResourceVersion(0),
                coordinate_space: CoordinateSpace::World,
                topology: Topology::Triangles,
                positions: vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]],
                normals: None,
                uv0: Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
                colors: None,
                skin_weights: None,
                indices: vec![0, 1, 2, 0, 2, 3],
            })
            .unwrap()
        };

        let populate_baseline =
            |store: &mut ResourceStore, gen: SceneGeneration, fence: GpuFenceToken| {
                store.upsert_mesh(gen, make_quad(bg_key, -14.0, 14.0, -8.0, 8.0, -4.0), fence);
                store.upsert_mesh(
                    gen,
                    make_triangle(
                        101,
                        0,
                        CoordinateSpace::Local,
                        [[-1.2, -1.2, 0.0], [1.2, -1.2, 0.0], [0.0, 1.2, 0.0]],
                    ),
                    fence,
                );
                store.upsert_mesh(
                    gen,
                    make_quad(accent_key, 0.2, 14.0, -8.0, 8.0, -3.0),
                    fence,
                );
                // 2x2 synthetic texture: blue/orange rows.
                let tex = TextureResource::new(
                    tex_key,
                    ResourceVersion(0),
                    2,
                    2,
                    TextureFormat::Rgba8Unorm,
                    vec![vec![
                        0, 64, 255, 255, 0, 64, 255, 255, 0, 64, 255, 255, 0, 64, 255, 255,
                    ]],
                )
                .unwrap();
                store.upsert_texture(gen, tex, fence);

                let mut bg_mat = MaterialResource::new(
                    bg_mat_key,
                    ResourceVersion(0),
                    [1.0, 1.0, 1.0, 1.0],
                    Some(tex_key),
                    AlphaMode::Opaque,
                    CullMode::None,
                    true,
                )
                .unwrap();
                bg_mat.wrap = [WrapMode::Clamp; 2];
                store.upsert_material(gen, bg_mat, fence);

                let fg_mat = MaterialResource::new(
                    fg_mat_key,
                    ResourceVersion(0),
                    [0.0, 1.0, 1.0, 1.0],
                    None,
                    AlphaMode::Opaque,
                    CullMode::None,
                    true,
                )
                .unwrap();
                store.upsert_material(gen, fg_mat, fence);

                let accent_mat = MaterialResource::new(
                    accent_mat_key,
                    ResourceVersion(0),
                    [1.0, 0.0, 1.0, 0.5],
                    None,
                    AlphaMode::Blend,
                    CullMode::None,
                    true,
                )
                .unwrap();
                store.upsert_material(gen, accent_mat, fence);
            };

        let build_snapshot = |tracker: &mut SceneTracker,
                              store: &ResourceStore,
                              tick: u64,
                              aspect: f32|
         -> SceneSnapshot {
            tracker.begin_tick(tick);
            let gen = tracker.scene_generation();
            let shot = tracker.shot();
            let cam = InspectionCamera::new(
                [0.0, 0.0, 5.0],
                0.0,
                0.0,
                std::f32::consts::FRAC_PI_3,
                aspect,
                0.1,
                100.0,
            )
            .unwrap()
            .as_camera_sample(shot, tick);
            let mut builder = SceneSnapshotBuilder::new(gen, shot, tick);
            builder.set_eye_camera(Eye::Left, cam).unwrap();

            for (slot_id, mesh_key, mat_key, pass_kind, transform) in [
                (
                    1u64,
                    bg_key,
                    bg_mat_key,
                    RenderPassKind::Opaque,
                    identity_3x4(0.0, 0.0, 0.0),
                ),
                (
                    2u64,
                    fg_key,
                    fg_mat_key,
                    RenderPassKind::Opaque,
                    identity_3x4(0.0, 0.0, -2.0),
                ),
                (
                    3u64,
                    accent_key,
                    accent_mat_key,
                    RenderPassKind::Translucent,
                    identity_3x4(0.0, 0.0, 0.0),
                ),
            ] {
                let SubmissionResolution::Resolved { key, motion, .. } =
                    tracker.submit(DrawSubmission {
                        eye: Eye::Left,
                        asset: mesh_key.asset,
                        part: mesh_key.part,
                        transform,
                        match_evidence: MatchEvidence::Identified {
                            slot: ObjectSlot(slot_id),
                            lifetime: LifetimeProof::Unverified,
                        },
                    })
                else {
                    panic!("expected resolved synthetic draw");
                };
                builder
                    .push_draw(
                        Eye::Left,
                        SceneInstanceDraw {
                            key,
                            material: Some(mat_key),
                            pass_kind,
                            pass_index: 0,
                            transform,
                            motion,
                            world_bounds: None,
                            skin_palette: None,
                            previous_skin_palette: None,
                            environment: None,
                        },
                        Some(store),
                    )
                    .unwrap();
            }
            builder.build().unwrap()
        };

        let mut store = ResourceStore::new();
        let mut tracker = SceneTracker::new(Battle::Air);
        let gen1 = tracker.scene_generation();
        populate_baseline(&mut store, gen1, GpuFenceToken(0));

        // 1. Initial render at 64x64 with pixel and checksum verification.
        let snap0 = build_snapshot(&mut tracker, &store, 0, 1.0);
        let clear = [0.0, 0.0, 0.0, 1.0];
        let frame0 = renderer
            .render_eye(&mut store, &snap0, Eye::Left, clear, None)
            .unwrap();
        assert_eq!((frame0.width, frame0.height), (64, 64));
        assert_eq!(frame0.draws_submitted, 3);
        assert_eq!(frame0.pixel(8, 32), [0, 64, 255, 255]); // textured background
        assert_eq!(frame0.pixel(32, 32), [0, 255, 255, 255]); // near cyan triangle
        let blended = frame0.pixel(56, 32); // 50% magenta over [0, 64, 255]
        assert!(
            blended[0].abs_diff(128) <= 2
                && blended[1].abs_diff(32) <= 2
                && blended[2].abs_diff(255) <= 2,
            "unexpected blended pixel: {blended:?}"
        );
        assert_eq!(renderer.uploaded_mesh_count(), 3);
        assert_eq!(renderer.uploaded_texture_count(), 1);
        let baseline_checksum = fnv1a_64(&frame0.rgba8);

        // 2. Resize validation (invalid dimensions rejected, valid resize renders and restores).
        assert!(matches!(
            renderer.resize(0, 48),
            Err(RenderError::InvalidDimensions)
        ));
        assert_eq!(renderer.dimensions(), (64, 64));
        renderer.resize(96, 48).unwrap();
        assert_eq!(renderer.dimensions(), (96, 48));

        let snap1 = build_snapshot(&mut tracker, &store, 1, 96.0 / 48.0);
        let resized = renderer
            .render_eye(&mut store, &snap1, Eye::Left, clear, None)
            .unwrap();
        assert_eq!((resized.width, resized.height), (96, 48));
        assert_eq!(resized.rgba8.len(), 96 * 48 * 4);
        assert_eq!(resized.pixel(48, 24), [0, 255, 255, 255]);
        assert_eq!(resized.pixel(12, 24), [0, 64, 255, 255]);
        assert_eq!(renderer.uploaded_mesh_count(), 3);
        assert_eq!(renderer.uploaded_texture_count(), 1);

        renderer.resize(64, 64).unwrap();
        let restored = renderer
            .render_eye(&mut store, &snap0, Eye::Left, clear, None)
            .unwrap();
        assert_eq!(fnv1a_64(&restored.rgba8), baseline_checksum);

        // 3. In-place resource replacement (mesh, texture, and material version bumps).
        let replace_fence = renderer.last_fence();
        store.upsert_mesh(
            gen1,
            make_triangle(
                101,
                0,
                CoordinateSpace::Local,
                [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]],
            ),
            replace_fence,
        );
        store.upsert_texture(
            gen1,
            TextureResource::new(
                tex_key,
                ResourceVersion(0),
                2,
                2,
                TextureFormat::Rgba8Unorm,
                vec![vec![
                    255, 255, 0, 255, 255, 255, 0, 255, 255, 255, 0, 255, 255, 255, 0, 255,
                ]],
            )
            .unwrap(),
            replace_fence,
        );
        store.upsert_material(
            gen1,
            MaterialResource::new(
                fg_mat_key,
                ResourceVersion(0),
                [0.0, 1.0, 0.0, 1.0],
                None,
                AlphaMode::Opaque,
                CullMode::None,
                true,
            )
            .unwrap(),
            replace_fence,
        );

        let snap2 = build_snapshot(&mut tracker, &store, 2, 1.0);
        let replaced = renderer
            .render_eye(&mut store, &snap2, Eye::Left, clear, None)
            .unwrap();
        assert_eq!(replaced.pixel(8, 32), [255, 255, 0, 255]);
        assert_eq!(replaced.pixel(32, 32), [0, 255, 0, 255]);
        let replaced_checksum = fnv1a_64(&replaced.rgba8);
        assert_ne!(replaced_checksum, baseline_checksum);
        assert_eq!(renderer.uploaded_mesh_count(), 3);
        assert_eq!(renderer.uploaded_texture_count(), 1);
        assert_eq!(store.pending_retirement_count(), 0);

        // 4. Missing-resource fallback and clean recovery on the next valid frame.
        let missing_mesh = MeshKey {
            asset: AssetKey(999),
            part: MeshPart(0),
        };
        let mut missing_builder = SceneSnapshotBuilder::new(gen1, tracker.shot(), 3);
        let mut missing_cam = snap2.eye_view(Eye::Left).unwrap().camera;
        missing_cam.tick = 3;
        missing_builder
            .set_eye_camera(Eye::Left, missing_cam)
            .unwrap();
        missing_builder
            .push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(999),
                        mesh: missing_mesh,
                    },
                    material: None,
                    pass_kind: RenderPassKind::Opaque,
                    pass_index: 0,
                    transform: identity_3x4(0.0, 0.0, 0.0),
                    motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                    world_bounds: None,
                    skin_palette: None,
                    previous_skin_palette: None,
                    environment: None,
                },
                None,
            )
            .unwrap();
        let missing_snap = missing_builder.build().unwrap();
        match renderer.render_eye(&mut store, &missing_snap, Eye::Left, clear, None) {
            Err(RenderError::MissingResources(missing)) => {
                assert_eq!(missing.meshes, vec![missing_mesh]);
            }
            other => panic!("expected MissingResources error, got {other:?}"),
        }

        let recovered = renderer
            .render_eye(&mut store, &snap2, Eye::Left, clear, None)
            .unwrap();
        assert_eq!(fnv1a_64(&recovered.rgba8), replaced_checksum);
        assert_eq!(recovered.rgba8, replaced.rgba8);

        // 5. Teardown followed by two full reloads verifying zero handle growth.
        store.retire_generation(gen1, renderer.last_fence());
        let reclaimed = renderer.reclaim_retired(&mut store);
        assert_eq!(reclaimed, 4); // 3 meshes + 1 texture
        assert_eq!(renderer.uploaded_mesh_count(), 0);
        assert_eq!(renderer.uploaded_texture_count(), 0);
        assert_eq!(renderer.descriptor_set_count(), 0);
        assert_eq!(store.pending_retirement_count(), 0);
        assert_eq!(store.mesh_count(), 0);
        assert_eq!(store.material_count(), 0);
        assert_eq!(store.texture_count(), 0);

        let base_pipelines = renderer.pipeline_count();
        let base_samplers = renderer.sampler_count();
        for cycle in 1..=2u64 {
            let next_battle = if cycle % 2 == 1 {
                Battle::Land
            } else {
                Battle::Air
            };
            tracker.battle_transition(next_battle);
            let reload_gen = tracker.scene_generation();
            populate_baseline(&mut store, reload_gen, renderer.last_fence());
            let reload_snap = build_snapshot(&mut tracker, &store, cycle * 10, 1.0);
            let reloaded = renderer
                .render_eye(&mut store, &reload_snap, Eye::Left, clear, None)
                .unwrap();
            assert_eq!(fnv1a_64(&reloaded.rgba8), baseline_checksum);
            assert_eq!(renderer.uploaded_mesh_count(), 3);
            assert_eq!(renderer.uploaded_texture_count(), 1);

            store.retire_generation(reload_gen, renderer.last_fence());
            let cycle_reclaimed = renderer.reclaim_retired(&mut store);
            assert_eq!(cycle_reclaimed, 4);
            assert_eq!(renderer.uploaded_mesh_count(), 0);
            assert_eq!(renderer.uploaded_texture_count(), 0);
            assert_eq!(renderer.descriptor_set_count(), 0);
            assert_eq!(store.pending_retirement_count(), 0);
            assert_eq!(renderer.pipeline_count(), base_pipelines);
            assert_eq!(renderer.sampler_count(), base_samplers);
        }
    }

    #[test]
    fn overlay_uv_inset_prevents_atlas_bleed_at_high_res() {
        let quad = ScreenQuad {
            corners: [[0.0, 0.0], [16.0, 0.0], [0.0, 16.0], [16.0, 16.0]],
            uvs: [[0.25, 0.25], [0.50, 0.25], [0.25, 0.50], [0.50, 0.50]],
            colors: [[1.0; 4]; 4],
        };
        // At 1x native resolution, UVs stay untouched for exact 3DS parity.
        assert_eq!(inset_overlay_uvs(&quad, SCREEN, [400, 240], [64, 64]), quad.uvs);

        // At 4x resolution (64 host px wide for a 16-texel sub-rect), the outermost pixel center
        // (t = 0.5 / 64) lands on the exact center of the first texel (16.5 / 64).
        let hi = inset_overlay_uvs(&quad, SCREEN, [1600, 960], [64, 64]);
        let u_first_px = hi[0][0] + (0.5 / 64.0) * (hi[1][0] - hi[0][0]);
        assert!((u_first_px - 16.5 / 64.0).abs() < 1e-6);

        // A 1-texel-wide 9-slice bar stretched horizontally clamps to the exact texel center.
        let slice = ScreenQuad {
            corners: [[0.0, 0.0], [100.0, 0.0], [0.0, 16.0], [100.0, 16.0]],
            uvs: [
                [16.0 / 64.0, 0.25],
                [17.0 / 64.0, 0.25],
                [16.0 / 64.0, 0.50],
                [17.0 / 64.0, 0.50],
            ],
            colors: [[1.0; 4]; 4],
        };
        let slice_hi = inset_overlay_uvs(&slice, SCREEN, [1600, 960], [64, 64]);
        assert!((slice_hi[0][0] - 16.5 / 64.0).abs() < 1e-6);
        assert!((slice_hi[1][0] - 16.5 / 64.0).abs() < 1e-6);

        // Flipped quads preserve orientation while insetting both edges inward.
        let flipped = ScreenQuad {
            uvs: [[0.50, 0.25], [0.25, 0.25], [0.50, 0.50], [0.25, 0.50]],
            ..quad
        };
        let flipped_hi = inset_overlay_uvs(&flipped, SCREEN, [1600, 960], [64, 64]);
        assert!(flipped_hi[0][0] < 0.50 && flipped_hi[1][0] > 0.25);

        // Repeating quads (span > 1.0) are not inset.
        let tiled = ScreenQuad {
            uvs: [[0.0, 0.0], [2.0, 0.0], [0.0, 2.0], [2.0, 2.0]],
            ..quad
        };
        assert_eq!(inset_overlay_uvs(&tiled, SCREEN, [1600, 960], [64, 64]), tiled.uvs);
    }

    #[test]
    fn select_world_sun_picks_dominant_stage_sun_over_bright_rim_outliers() {
        // Mirrors Chapter 1 Land Battle: 44 stage sun draws (~(-0.74, 0.40, -0.54), warm diffuse)
        // vs 24 character draws and 12 bright-white near-horizontal outlier draws.
        let mut lights = Vec::new();
        for _ in 0..24 {
            lights.push(([-0.71, 0.46, -0.53], 0.30));
        }
        for _ in 0..20 {
            lights.push(([-0.77, 0.32, -0.55], 0.38));
        }
        for _ in 0..24 {
            lights.push(([-0.71, 0.71, 0.0], 0.35));
        }
        for _ in 0..12 {
            lights.push(([0.12, 0.11, -0.99], 1.0));
        }
        let sun = select_world_sun(lights).expect("a sun");
        assert!(sun[0] < -0.65, "expected sun X near -0.74, got {sun:?}");
        assert!(sun[1] > 0.35 && sun[1] < 0.45, "expected sun Y near 0.40, got {sun:?}");
        assert!(sun[2] < -0.45, "expected sun Z near -0.54, got {sun:?}");
    }

    #[test]
    fn the_sun_stays_when_the_camera_turns_and_other_draws_come_into_view() {
        // The throne room of a saved battle: two draws of the room and four of Pit's bow, then one
        // more of the room with the bow's light.
        let (room, bow) = ([-0.81, 0.56, -0.18], [0.19, 0.42, -0.89]);
        let mut view = vec![(Role::Stage, room, 1.0); 2];
        view.extend([(Role::Weapon, bow, 0.3); 4]);
        let mut sun = SceneSun::default();
        let first = sun.of(SceneGeneration(1), &view);
        assert!(first[0] < -0.7, "expected the room's light, got {first:?}");

        view.push((Role::Stage, bow, 0.3));
        assert_eq!(SceneSun::default().of(SceneGeneration(1), &view), first);
        // even where only the other light is in view, or nothing lit
        assert_eq!(sun.of(SceneGeneration(1), &view[2..]), first);
        assert_eq!(sun.of(SceneGeneration(1), &[]), first);

        let next = sun.of(SceneGeneration(2), &view[2..]);
        assert!(next[2] < -0.8, "expected the next scene's light, got {next:?}");
    }

    #[test]
    fn a_sun_that_does_not_light_the_stage_gives_way_to_one_that_does() {
        let (figure, room) = ([0.19, 0.42, -0.89], [-0.81, 0.56, -0.18]);
        let mut sun = SceneSun::default();
        assert_eq!(sun.of(SceneGeneration(1), &[]), FALLBACK_SUN);
        let before = sun.of(SceneGeneration(1), &[(Role::Character, figure, 0.3)]);
        assert!(before[2] < -0.8, "expected the figure's light, got {before:?}");
        assert_eq!(sun.of(SceneGeneration(1), &[]), before, "the figure is out of view");
        let lit = sun.of(SceneGeneration(1), &[(Role::Stage, room, 1.0)]);
        assert!(lit[0] < -0.7, "expected the room's light, got {lit:?}");
    }

    #[test]
    fn hdr_compute_shaders_compile_and_f16_decodes() {
        shader::compile_glsl_hdr_to_spirv(
            shader::FUSED_BLOOM_COMP_GLSL,
            naga::ShaderStage::Compute,
            true,
        )
        .expect("HDR fused bloom compute shader should compile");
        shader::compile_glsl_hdr_to_spirv(
            shader::INPLACE_FILTER_COMP_GLSL,
            naga::ShaderStage::Compute,
            true,
        )
        .expect("HDR inplace filter compute shader should compile");

        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert!((f16_to_f32(0x3C00) - 1.0).abs() < 1e-6);
        assert!((f16_to_f32(0x4100) - 2.5).abs() < 1e-6);
        assert!((f16_to_f32(0x4500) - 5.0).abs() < 1e-6);
    }

    #[test]
    fn hdr_preserves_additive_headroom_and_isolates_hud_paper_white() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let generation = SceneGeneration(1);
        let fence = canvas.renderer.last_fence();
        let all = [[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
        let mesh = make_triangle(40, 0, CoordinateSpace::World, all);
        canvas.store.upsert_mesh(generation, mesh, fence);

        let base_mat = canvas.store.material(canvas.paint).unwrap().clone();
        let opaque = MaterialResource {
            key: MaterialKey(140),
            base_color: [0.9, 0.9, 0.9, 1.0],
            depth_test: None,
            depth_write: false,
            ..base_mat.clone()
        };
        let additive = MaterialResource {
            key: MaterialKey(141),
            base_color: [0.9, 0.9, 0.9, 1.0],
            depth_test: None,
            depth_write: false,
            blend: BlendState::ADDITIVE,
            ..base_mat
        };
        canvas.store.upsert_material(generation, opaque, fence);
        canvas.store.upsert_material(generation, additive, fence);

        let hud_mat = pass(Image::Picture, Image::Picture, |m| {
            let stage = &mut m.tev.as_mut().unwrap().stages[0];
            for part in [&mut stage.color.sources, &mut stage.alpha.sources] {
                part[0] = Source::Primary;
            }
            m.texture_units[0] = None;
        })
        .material;

        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let mut builder = SceneSnapshotBuilder::new(generation, shot, 1);
        builder
            .set_eye_camera(
                Eye::Left,
                CameraSample {
                    shot,
                    tick: 1,
                    view: identity_3x4(0.0, 0.0, 0.0),
                    projection: IDENTITY,
                },
            )
            .unwrap();
        let mesh_key = MeshKey {
            asset: AssetKey(40),
            part: MeshPart(0),
        };
        for (idx, (mat, kind)) in [
            (MaterialKey(140), RenderPassKind::Opaque),
            (MaterialKey(141), RenderPassKind::Translucent),
        ]
        .into_iter()
        .enumerate()
        {
            builder
                .push_draw(
                    Eye::Left,
                    SceneInstanceDraw {
                        key: InstanceMeshKey {
                            instance: InstanceId(idx as u64 + 1),
                            mesh: mesh_key,
                        },
                        material: Some(mat),
                        pass_kind: kind,
                        pass_index: idx as u32,
                        transform: identity_3x4(0.0, 0.0, 0.0),
                        motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                        world_bounds: None,
                        skin_palette: None,
                        previous_skin_palette: None,
                        environment: None,
                    },
                    Some(&canvas.store),
                )
                .unwrap();
        }
        builder
            .push_overlay(
                Eye::Left,
                OverlayBatch {
                    content: Default::default(),
                    after: None,
                    texture: None,
                    material: hud_mat,
                    screen: SCREEN,
                    clip: None,
                    writes: [true; 4],
                    quads: vec![ScreenQuad {
                        corners: [[0.0, 0.0], [200.0, 0.0], [0.0, 240.0], [200.0, 240.0]],
                        uvs: [[0.0; 2]; 4],
                        colors: [[1.0; 4]; 4],
                    }],
                },
            )
            .unwrap();
        let snapshot = builder.build().unwrap();

        let sdr_before = canvas
            .renderer
            .render_eye_with_mode(
                &mut canvas.store,
                &snapshot,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();

        canvas
            .renderer
            .set_hdr(HdrSettings {
                enabled: true,
                peak_nits: 1000.0,
                paper_white_nits: 200.0,
                ui_nits: 150.0,
                highlight_boost: 0.0,
            })
            .unwrap();
        let hdr_pixels = canvas
            .renderer
            .render_eye_hdr_f32(
                &mut canvas.store,
                &snapshot,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();
        let (w, h) = canvas.renderer.dimensions();
        let world_px = hdr_pixels[(h as usize / 2) * w as usize + (w as usize * 3 / 4)];
        assert!(
            world_px[0] > 2.0 && world_px[0] < 5.0,
            "expected additive world HDR linear pixel in (2.0, 5.0), got {world_px:?}"
        );
        let hud_px = hdr_pixels[(h as usize / 2) * w as usize + (w as usize / 4)];
        assert!(
            (hud_px[0] - 0.75).abs() < 0.03,
            "expected HUD overlay at 0.75 linear paper white, got {hud_px:?}"
        );

        canvas.renderer.set_hdr(HdrSettings::default()).unwrap();
        let sdr_after = canvas
            .renderer
            .render_eye_with_mode(
                &mut canvas.store,
                &snapshot,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                None,
            )
            .unwrap();
        assert_eq!(sdr_before.rgba8, sdr_after.rgba8);
    }

    /// What `HdrSettings` gives when nothing is brighter than paper white, with the HUD as bright as that.
    const PLAIN_HDR: HdrSettings = HdrSettings {
        enabled: true,
        peak_nits: 1000.0,
        paper_white_nits: 200.0,
        ui_nits: 200.0,
        highlight_boost: 0.0,
    };

    /// `times` squares over all of the picture in `color`, blended by `blend`, and then an overlay.
    fn squares_and_overlay(
        canvas: &mut Canvas,
        (color, blend, times): ([f32; 4], BlendState, usize),
        overlay: Option<([f32; 4], BlendState)>,
        is_menu: bool,
    ) -> SceneSnapshot {
        let mut paint = canvas.store.material(canvas.paint).unwrap().clone();
        paint.key = MaterialKey(150);
        paint.depth_write = false;
        paint.blend = blend;
        canvas.store.upsert_material(SceneGeneration(1), paint, GpuFenceToken(0));
        let shot = Shot { generation: 1, battle: Battle::Land };
        let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
        let camera = CameraSample { shot, tick: 0, view: identity_3x4(0.0, 0.0, 0.0), projection: IDENTITY };
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        builder.set_menu(is_menu);
        for _ in 0..times {
            let all = GroundQuad { color, ..square([0.0, 0.0], 2.0, RED) };
            builder.push_effect(Eye::Left, MaterialKey(150), None, Effect::Ground(vec![all])).unwrap();
        }
        if let Some((color, blend)) = overlay {
            let mut material = pass(Image::Picture, Image::Picture, |m| {
                let stage = &mut m.tev.as_mut().unwrap().stages[0];
                for part in [&mut stage.color.sources, &mut stage.alpha.sources] {
                    part[0] = Source::Primary;
                }
                m.texture_units[0] = None;
            })
            .material;
            material.blend = blend;
            let batch = OverlayBatch {
                content: Default::default(),
                after: None,
                texture: None,
                material,
                screen: SCREEN,
                clip: None,
                writes: [true; 4],
                quads: vec![ScreenQuad {
                    corners: [[0.0, 0.0], [400.0, 0.0], [0.0, 240.0], [400.0, 240.0]],
                    uvs: [[0.0; 2]; 4],
                    colors: [color; 4],
                }],
            };
            builder.push_overlay(Eye::Left, batch).unwrap();
        }
        builder.build().unwrap()
    }

    fn middle(canvas: &mut Canvas, snapshot: &SceneSnapshot, hdr: HdrSettings) -> [f32; 4] {
        canvas.renderer.set_hdr(hdr).unwrap();
        let mode = ProjectionMode::VulkanStandard;
        let black = [0.0, 0.0, 0.0, 1.0];
        let pixels = canvas.renderer.render_eye_hdr_f32(&mut canvas.store, snapshot, Eye::Left, black, mode, None);
        pixels.unwrap()[4 * 8 + 4]
    }

    #[track_caller]
    fn assert_near(found: [f32; 4], expected: [f32; 4]) {
        let is_near = (0..3).all(|i| (linear_to_srgb(found[i]) - linear_to_srgb(expected[i])).abs() < 2.0 / 255.0);
        assert!(is_near, "expected {expected:?}, got {found:?}");
    }

    const REPLACE: BlendState = BlendState::OPAQUE;

    fn blend(color: [BlendFactor; 2], alpha: [BlendFactor; 2]) -> BlendState {
        BlendState {
            enabled: true,
            color_op: BlendOp::Add,
            src_color: color[0],
            dst_color: color[1],
            alpha_op: BlendOp::Add,
            src_alpha: alpha[0],
            dst_alpha: alpha[1],
        }
    }

    #[test]
    fn a_see_through_overlay_covers_as_much_with_hdr() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let over = blend([BlendFactor::SrcAlpha, BlendFactor::OneMinusSrcAlpha], [BlendFactor::Zero, BlendFactor::One]);
        let snapshot = squares_and_overlay(&mut canvas, ([0.9, 0.6, 0.3, 1.0], REPLACE, 1), Some(([0.0, 0.0, 0.2, 0.5], over)), false);
        let expected = middle(&mut canvas, &snapshot, HdrSettings::default());
        let found = middle(&mut canvas, &snapshot, PLAIN_HDR);
        assert_near(found, expected);
    }

    #[test]
    fn an_overlay_masked_by_the_pictures_alpha_never_sees_more_than_all_of_it() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let glow = blend([BlendFactor::SrcAlpha, BlendFactor::One], [BlendFactor::SrcAlpha, BlendFactor::One]);
        let masked = blend([BlendFactor::DstAlpha, BlendFactor::OneMinusDstAlpha], [BlendFactor::Zero, BlendFactor::One]);
        let snapshot = squares_and_overlay(&mut canvas, ([0.2, 0.2, 0.2, 1.0], glow, 2), Some(([0.5, 0.1, 0.1, 1.0], masked)), false);
        let expected = middle(&mut canvas, &snapshot, HdrSettings::default());
        let found = middle(&mut canvas, &snapshot, PLAIN_HDR);
        assert_near(found, expected);
    }

    #[test]
    fn draws_that_multiply_the_picture_by_itself_stay_in_the_displays_range() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let squared = blend([BlendFactor::One, BlendFactor::DstColor], [BlendFactor::One, BlendFactor::Zero]);
        let snapshot = squares_and_overlay(&mut canvas, ([1.0, 0.8, 0.0, 1.0], squared, 12), None, false);
        let found = middle(&mut canvas, &snapshot, PLAIN_HDR);
        assert!(found.iter().all(|v| v.is_finite() && (0.0..=5.0).contains(v)), "{found:?}");
        assert!(found[0] > 1.0 && found[2] < 0.01, "{found:?}");
    }

    #[test]
    fn a_menu_is_no_brighter_than_paper_white() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let glow = blend([BlendFactor::One, BlendFactor::One], [BlendFactor::One, BlendFactor::Zero]);
        let snapshot = squares_and_overlay(&mut canvas, ([0.8, 0.4, 0.1, 1.0], glow, 2), None, true);
        let expected = middle(&mut canvas, &snapshot, HdrSettings::default());
        let found = middle(&mut canvas, &snapshot, HdrSettings { highlight_boost: 1.0, ..PLAIN_HDR });
        assert_near(found, expected);
    }

    #[test]
    fn a_picture_read_as_bytes_looks_the_same_with_hdr() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let snapshot = squares_and_overlay(&mut canvas, ([0.8, 0.4, 0.1, 1.0], REPLACE, 1), None, false);
        let mut pixels = [HdrSettings::default(), PLAIN_HDR].map(|hdr| {
            canvas.renderer.set_hdr(hdr).unwrap();
            let black = [0.0, 0.0, 0.0, 1.0];
            let mode = ProjectionMode::VulkanStandard;
            let frame = canvas.renderer.render_eye_with_mode(&mut canvas.store, &snapshot, Eye::Left, black, mode, None).unwrap();
            assert_eq!(frame.rgba8.len(), 8 * 8 * 4);
            frame.pixel(4, 4)
        });
        for value in pixels.as_flattened_mut() {
            *value &= !1; // one off is as near as rounding gets
        }
        assert_eq!(pixels[0], pixels[1]);
    }

    /// A square whose combiners make its color far more than white, blended by `blend`.
    fn too_bright(canvas: &mut Canvas, alpha: f32, blend: BlendState) -> SceneSnapshot {
        let mut paint = pass(Image::Picture, Image::Picture, |m| {
            let stage = &mut m.tev.as_mut().unwrap().stages[0];
            stage.color.sources = [Source::Primary; 3];
            stage.color.operation = kiu_engine::material::Operation::Add;
            stage.color.scale = 2;
            stage.alpha.sources[0] = Source::Primary;
            m.texture_units[0] = None;
        })
        .material;
        paint.key = MaterialKey(151);
        paint.blend = blend;
        canvas.store.upsert_material(SceneGeneration(1), paint, GpuFenceToken(0));
        let shot = Shot { generation: 1, battle: Battle::Land };
        let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
        let camera = CameraSample { shot, tick: 0, view: identity_3x4(0.0, 0.0, 0.0), projection: IDENTITY };
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        let all = GroundQuad { color: [0.5, 0.5, 0.5, alpha], ..square([0.0, 0.0], 2.0, RED) };
        builder.push_effect(Eye::Left, MaterialKey(151), None, Effect::Ground(vec![all])).unwrap();
        builder.build().unwrap()
    }

    #[test]
    fn only_what_covers_the_picture_is_brighter_than_white_by_itself() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let solid = too_bright(&mut canvas, 1.0, REPLACE);
        let found = middle(&mut canvas, &solid, PLAIN_HDR);
        assert!(found[0] > 1.5, "{found:?}");
        let glow = blend([BlendFactor::SrcAlpha, BlendFactor::One], [BlendFactor::Zero, BlendFactor::One]);
        let faded = too_bright(&mut canvas, 0.2, glow);
        let expected = middle(&mut canvas, &faded, HdrSettings::default());
        let found = middle(&mut canvas, &faded, PLAIN_HDR);
        assert_near(found, expected);
    }

    #[test]
    fn what_is_brighter_than_white_makes_no_more_glow_than_white() {
        let Some(mut canvas) = Canvas::new() else {
            return;
        };
        let mut glow = canvas.store.material(canvas.paint).unwrap().clone();
        glow.key = MaterialKey(152);
        glow.blend = BlendState::ADDITIVE;
        canvas.store.upsert_material(SceneGeneration(1), glow, GpuFenceToken(0));
        let shot = Shot { generation: 1, battle: Battle::Land };
        let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
        let camera = CameraSample { shot, tick: 0, view: identity_3x4(0.0, 0.0, 0.0), projection: IDENTITY };
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        // the left half is far past white, and its mirror image lies over the black right one
        for _ in 0..3 {
            let half = square([-1.0, 0.0], 1.0, [0.9; 3]);
            builder.push_effect(Eye::Left, MaterialKey(152), None, Effect::Ground(vec![half])).unwrap();
        }
        let small = pass(Image::Work(0), Image::Picture, |_| {});
        let mut mirrored = pass(Image::Picture, Image::Work(0), |m| m.blend = BlendState::ADDITIVE);
        for [[x, _], ..] in &mut mirrored.corners {
            *x = 1.0 - *x;
        }
        builder.set_filter(Eye::Left, PictureFilter::new(vec![[8, 8]], vec![small, mirrored]).unwrap()).unwrap();
        let snapshot = builder.build().unwrap();
        canvas.renderer.set_hdr(PLAIN_HDR).unwrap();
        let mode = ProjectionMode::VulkanStandard;
        let pixels = canvas.renderer.render_eye_hdr_f32(&mut canvas.store, &snapshot, Eye::Left, [0.0, 0.0, 0.0, 1.0], mode, None).unwrap();
        let [bright, dark] = [1, 6].map(|x| pixels[4 * 8 + x][0]);
        assert!(bright > 2.0, "{bright}");
        assert!((dark - 1.0).abs() < 0.02, "{dark}");
    }
}
