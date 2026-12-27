//! Host-side presentation routing, dual-screen layout, and recovery harness.
//!
//! Keeps renderer selection observable and testable without Vulkan, while
//! preserving independent bottom-screen presentation and a single `Placement`
//! contract shared by draw and touch hit-testing.

use kiu_engine::identity::{Eye, SceneGeneration};
use kiu_engine::replacement::{Mode, Registry, Route, Support};
use kiu_engine::scene::{GpuFenceToken, MissingResources, ResourceStore, SceneSnapshot};
use kiu_engine::Shot;

use crate::{ProjectionMode, RenderError, RenderedFrame, UnlitRenderer};

/// Subsystem key registered in [`kiu_engine::replacement::Registry`] for the primary (top) screen.
pub const TOP_SCREEN_SUBSYSTEM: &str = "top_screen_present";

/// Subsystem key registered in [`kiu_engine::replacement::Registry`] for the secondary (bottom) screen.
pub const BOTTOM_SCREEN_SUBSYSTEM: &str = "bottom_screen_present";

/// Native 3DS top screen logical dimensions.
pub const TOP_NATIVE_SIZE: (f32, f32) = (400.0, 240.0);

/// Native 3DS bottom screen logical dimensions (4:3).
pub const BOTTOM_NATIVE_SIZE: (f32, f32) = (320.0, 240.0);

/// Which presentation source produced the primary (top-screen) output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveRoute {
    /// Existing presentation path (default on startup and on fallback).
    Existing,
    /// Newly rendered native Vulkan preview output.
    NativePreview,
    /// Last complete native preview output held across a transient error.
    HeldLastNative,
}

/// Policy applied when native preview is enabled but a frame fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FallbackPolicy {
    /// Immediately present the existing primary surface on any preview error.
    #[default]
    PresentExisting,
    /// Hold the last complete native output if one exists at the current target
    /// dimensions; otherwise fall back to the existing primary surface.
    HoldLastComplete,
}

/// Observable reason why the router did not present a fresh native preview frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FallbackReason {
    PreviewDisabled,
    PolicyRoutedToExisting,
    VulkanUnavailable(String),
    MissingResources(MissingResources),
    ResizeFailed(String),
    RenderFailed(String),
    ForcedError(String),
}

/// Logical arrangement of the primary (top) and secondary (bottom) surfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PresentationLayout {
    #[default]
    TopOnly,
    Stacked,
    SideBySide,
    /// Primary fills the window; secondary is placed in the lower-right corner
    /// at one-third window bounds (matching `kiutrace::play::Layout::Corner`).
    Corner,
    /// Primary fills the window; secondary is explicitly hidden and receives no touch
    /// (matching `kiutrace::play::Layout::Hidden`).
    Hidden,
}

/// Role of one screen placement in the host window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceRole {
    Primary,
    Secondary,
}

/// Axis-aligned rectangle in host window pixels from the top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl ViewportRect {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && px >= self.x
            && px < self.x + self.width
            && py >= self.y
            && py < self.y + self.height
    }

    pub fn aspect(&self) -> f32 {
        if self.height <= 0.0 {
            0.0
        } else {
            self.width / self.height
        }
    }
}

/// One placed surface in the host window, shared by draw and hit-test.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenPlacement {
    pub role: SurfaceRole,
    pub rect: ViewportRect,
}

/// Single-screen Screen Transform placement (`from` on 320×240 bottom screen ->
/// `to` on 400×240 top screen), matching `zakuro_core::aim_mouse::Placement`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenTransformPlacement {
    /// `[x, y, width, height]` in 320×240 bottom-screen coordinates.
    pub from: [f32; 4],
    /// `[x, y, width, height]` in 400×240 top-screen coordinates.
    pub to: [f32; 4],
}

impl ScreenTransformPlacement {
    /// Maps a point in 400×240 top-screen coordinates back to 320×240 bottom
    /// touch coordinates when it lands inside `self.to`.
    pub fn hit_test_top(&self, top_x: f32, top_y: f32) -> Option<(u16, u16)> {
        let [tx, ty, tw, th] = self.to;
        if tw <= 0.0 || th <= 0.0 {
            return None;
        }
        if top_x < tx || top_x >= tx + tw || top_y < ty || top_y >= ty + th {
            return None;
        }
        let u = (top_x - tx) / tw;
        let v = (top_y - ty) / th;
        let bx = (self.from[0] + u * self.from[2]).clamp(0.0, BOTTOM_NATIVE_SIZE.0 - 1.0);
        let by = (self.from[1] + v * self.from[3]).clamp(0.0, BOTTOM_NATIVE_SIZE.1 - 1.0);
        Some((bx.floor() as u16, by.floor() as u16))
    }
}

/// Touch hit-test result derived from the active [`ScreenPlacements`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchHit {
    pub surface: SurfaceRole,
    /// Mapped touch coordinates in `[0..320) x [0..240)`.
    pub touch_xy: (u16, u16),
}

/// Single placement list shared by draw and touch hit-testing for one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenPlacements {
    pub window: (u32, u32),
    pub layout: PresentationLayout,
    pub dual_screen_mode: bool,
    pub surfaces: Vec<ScreenPlacement>,
    pub single_screen_transforms: Vec<ScreenTransformPlacement>,
}

impl ScreenPlacements {
    /// Computes aspect-preserving screen placements mirroring `zakuro_gpu::backend::layout`
    /// and `kiutrace::play::Layout` for `TopOnly`, `Stacked`, `SideBySide`, `Corner`, and `Hidden`.
    ///
    /// A zero-sized (minimized) window yields no placed surfaces so hit-testing never
    /// accepts touch while minimized.
    pub fn compute(
        window: (u32, u32),
        layout: PresentationLayout,
        dual_screen_mode: bool,
        single_screen_transforms: &[ScreenTransformPlacement],
    ) -> Self {
        // ADR 0017: Dual Screen Mode turns Screen Transform placements off.
        let active_transforms = if dual_screen_mode {
            Vec::new()
        } else {
            single_screen_transforms.to_vec()
        };

        if window.0 == 0 || window.1 == 0 {
            return Self {
                window,
                layout,
                dual_screen_mode,
                surfaces: Vec::new(),
                single_screen_transforms: active_transforms,
            };
        }

        let (win_w, win_h) = (window.0 as f32, window.1 as f32);
        let (top_w, top_h) = TOP_NATIVE_SIZE;
        let (bot_w, bot_h) = BOTTOM_NATIVE_SIZE;

        let mut surfaces = Vec::with_capacity(2);

        match layout {
            PresentationLayout::TopOnly | PresentationLayout::Hidden => {
                let scale = (win_w / top_w).min(win_h / top_h);
                let ox = (win_w - top_w * scale) * 0.5;
                let oy = (win_h - top_h * scale) * 0.5;
                surfaces.push(ScreenPlacement {
                    role: SurfaceRole::Primary,
                    rect: ViewportRect {
                        x: ox,
                        y: oy,
                        width: top_w * scale,
                        height: top_h * scale,
                    },
                });
            }
            PresentationLayout::Stacked => {
                let total_w = top_w.max(bot_w);
                let total_h = top_h + bot_h;
                let scale = (win_w / total_w).min(win_h / total_h);
                let ox = (win_w - total_w * scale) * 0.5;
                let oy = (win_h - total_h * scale) * 0.5;
                surfaces.push(ScreenPlacement {
                    role: SurfaceRole::Primary,
                    rect: ViewportRect {
                        x: ox,
                        y: oy,
                        width: top_w * scale,
                        height: top_h * scale,
                    },
                });
                surfaces.push(ScreenPlacement {
                    role: SurfaceRole::Secondary,
                    rect: ViewportRect {
                        x: ox + (total_w - bot_w) * 0.5 * scale,
                        y: oy + top_h * scale,
                        width: bot_w * scale,
                        height: bot_h * scale,
                    },
                });
            }
            PresentationLayout::SideBySide => {
                let total_w = top_w + bot_w;
                let total_h = top_h.max(bot_h);
                let scale = (win_w / total_w).min(win_h / total_h);
                let ox = (win_w - total_w * scale) * 0.5;
                let oy = (win_h - total_h * scale) * 0.5;
                surfaces.push(ScreenPlacement {
                    role: SurfaceRole::Primary,
                    rect: ViewportRect {
                        x: ox,
                        y: oy,
                        width: top_w * scale,
                        height: top_h * scale,
                    },
                });
                surfaces.push(ScreenPlacement {
                    role: SurfaceRole::Secondary,
                    rect: ViewportRect {
                        x: ox + top_w * scale,
                        y: oy,
                        width: bot_w * scale,
                        height: bot_h * scale,
                    },
                });
            }
            PresentationLayout::Corner => {
                // Primary fills the window; secondary fits window/3 in the lower-right corner
                // (mirroring `kiutrace::play::Layout::Corner`).
                let pri_scale = (win_w / top_w).min(win_h / top_h);
                let pri_w = top_w * pri_scale;
                let pri_h = top_h * pri_scale;
                surfaces.push(ScreenPlacement {
                    role: SurfaceRole::Primary,
                    rect: ViewportRect {
                        x: (win_w - pri_w) * 0.5,
                        y: (win_h - pri_h) * 0.5,
                        width: pri_w,
                        height: pri_h,
                    },
                });
                let box_w = (window.0 / 3) as f32;
                let box_h = (window.1 / 3) as f32;
                if box_w > 0.0 && box_h > 0.0 {
                    let sec_scale = (box_w / bot_w).min(box_h / bot_h);
                    let sec_w = bot_w * sec_scale;
                    let sec_h = bot_h * sec_scale;
                    if sec_w > 0.0 && sec_h > 0.0 {
                        surfaces.push(ScreenPlacement {
                            role: SurfaceRole::Secondary,
                            rect: ViewportRect {
                                x: win_w - sec_w,
                                y: win_h - sec_h,
                                width: sec_w,
                                height: sec_h,
                            },
                        });
                    }
                }
            }
        }

        Self {
            window,
            layout,
            dual_screen_mode,
            surfaces,
            single_screen_transforms: active_transforms,
        }
    }

    pub fn primary(&self) -> Option<ViewportRect> {
        self.surfaces
            .iter()
            .find(|p| p.role == SurfaceRole::Primary)
            .map(|p| p.rect)
    }

    pub fn secondary(&self) -> Option<ViewportRect> {
        self.surfaces
            .iter()
            .find(|p| p.role == SurfaceRole::Secondary)
            .map(|p| p.rect)
    }

    /// Maps a host window coordinate to a 320×240 bottom-screen touch point
    /// using the exact same placements used for drawing.
    pub fn hit_test_touch(&self, window_x: f32, window_y: f32) -> Option<TouchHit> {
        if let Some(sec) = self.secondary() {
            if sec.contains(window_x, window_y) {
                return Some(TouchHit {
                    surface: SurfaceRole::Secondary,
                    touch_xy: map_rect_to_bottom_clamped(sec, window_x, window_y),
                });
            }
        }

        if !self.dual_screen_mode {
            if let Some(pri) = self.primary() {
                if pri.contains(window_x, window_y) {
                    let top_x = (window_x - pri.x) / pri.width * TOP_NATIVE_SIZE.0;
                    let top_y = (window_y - pri.y) / pri.height * TOP_NATIVE_SIZE.1;
                    for placement in &self.single_screen_transforms {
                        if let Some(touch_xy) = placement.hit_test_top(top_x, top_y) {
                            return Some(TouchHit {
                                surface: SurfaceRole::Primary,
                                touch_xy,
                            });
                        }
                    }
                }
            }
        }

        None
    }

    /// Recomputes a touch point for an in-progress drag on `role`.
    ///
    /// For `SurfaceRole::Secondary`, coordinates outside the rect clamp to the
    /// `[0..319] x [0..239]` edges (matching `kiutrace::play::touched(..., began = true)`),
    /// while a hidden or zero-sized secondary surface returns `None` so touch is released.
    pub fn clamp_drag_touch(
        &self,
        role: SurfaceRole,
        window_x: f32,
        window_y: f32,
    ) -> Option<TouchHit> {
        match role {
            SurfaceRole::Secondary => {
                let sec = self
                    .secondary()
                    .filter(|r| r.width > 0.0 && r.height > 0.0)?;
                Some(TouchHit {
                    surface: SurfaceRole::Secondary,
                    touch_xy: map_rect_to_bottom_clamped(sec, window_x, window_y),
                })
            }
            SurfaceRole::Primary => {
                if self.dual_screen_mode {
                    return None;
                }
                let pri = self
                    .primary()
                    .filter(|r| r.width > 0.0 && r.height > 0.0)?;
                let top_x = (window_x - pri.x) / pri.width * TOP_NATIVE_SIZE.0;
                let top_y = (window_y - pri.y) / pri.height * TOP_NATIVE_SIZE.1;
                for placement in &self.single_screen_transforms {
                    if let Some(touch_xy) = placement.hit_test_top(top_x, top_y) {
                        return Some(TouchHit {
                            surface: SurfaceRole::Primary,
                            touch_xy,
                        });
                    }
                }
                None
            }
        }
    }
}

fn map_rect_to_bottom_clamped(rect: ViewportRect, window_x: f32, window_y: f32) -> (u16, u16) {
    let u = (window_x - rect.x) / rect.width;
    let v = (window_y - rect.y) / rect.height;
    let bx = (u * BOTTOM_NATIVE_SIZE.0).clamp(0.0, BOTTOM_NATIVE_SIZE.0 - 1.0);
    let by = (v * BOTTOM_NATIVE_SIZE.1).clamp(0.0, BOTTOM_NATIVE_SIZE.1 - 1.0);
    (bx.floor() as u16, by.floor() as u16)
}

/// Origin tag carried on each presented [`SurfaceFrame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceOrigin {
    ExistingPrimary,
    ExistingSecondary,
    NativePreview,
    HeldLastNative,
}

/// CPU-owned RGBA8 surface snapshot with a distinct frame marker and checksum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceFrame {
    pub width: u32,
    pub height: u32,
    pub rgba8: Vec<u8>,
    pub origin: SurfaceOrigin,
    /// Distinct frame marker identifying the frame or synthetic source.
    pub marker: u64,
    /// Deterministic FNV-1a 64-bit checksum of `rgba8`.
    pub checksum: u64,
}

impl SurfaceFrame {
    /// Builds a solid-color synthetic surface with a distinct top-left marker pixel.
    pub fn synthetic(
        width: u32,
        height: u32,
        fill: [u8; 4],
        origin: SurfaceOrigin,
        marker: u64,
    ) -> Self {
        let mut rgba8 = fill.repeat((width as usize) * (height as usize));
        if rgba8.len() >= 4 {
            rgba8[0] = (marker & 0xFF) as u8;
            rgba8[1] = ((marker >> 8) & 0xFF) as u8;
            rgba8[2] = ((marker >> 16) & 0xFF) as u8;
            rgba8[3] = 255;
        }
        let checksum = fnv1a_64(&rgba8);
        Self {
            width,
            height,
            rgba8,
            origin,
            marker,
            checksum,
        }
    }

    pub fn from_rendered(frame: RenderedFrame, marker: u64) -> Self {
        let checksum = fnv1a_64(&frame.rgba8);
        Self {
            width: frame.width,
            height: frame.height,
            rgba8: frame.rgba8,
            origin: SurfaceOrigin::NativePreview,
            marker,
            checksum,
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y * self.width + x) * 4) as usize;
        [
            self.rgba8[idx],
            self.rgba8[idx + 1],
            self.rgba8[idx + 2],
            self.rgba8[idx + 3],
        ]
    }
}

/// Live GPU/cache resource counts reported by a [`PreviewRenderer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveResourceCounts {
    pub meshes: usize,
    pub textures: usize,
    pub descriptors: usize,
    pub pipelines: usize,
    pub samplers: usize,
}

/// Observable presentation result for one host frame.
#[derive(Clone, Debug, PartialEq)]
pub struct PresentedOutput {
    pub primary_route: ActiveRoute,
    pub fallback_reason: Option<FallbackReason>,
    pub primary: SurfaceFrame,
    pub secondary_route: Option<ActiveRoute>,
    pub secondary_fallback_reason: Option<FallbackReason>,
    pub secondary: Option<SurfaceFrame>,
    pub placements: ScreenPlacements,
    pub live_resources: LiveResourceCounts,
    pub secondary_live_resources: LiveResourceCounts,
}

/// Optional native scene input for independently rendering the secondary (bottom) surface.
pub struct SecondaryPreviewInput<'a> {
    pub store: &'a mut ResourceStore,
    pub snapshot: &'a SceneSnapshot,
    pub eye: Eye,
    pub clear_color: [f32; 4],
    pub mode: ProjectionMode,
}

/// Minimal renderer boundary so presentation routing can be tested both with
/// real headless Vulkan ([`UnlitRenderer`]) and CPU-only mocks.
pub trait PreviewRenderer {
    fn dimensions(&self) -> (u32, u32);
    fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError>;
    fn render_preview(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        mode: ProjectionMode,
    ) -> Result<RenderedFrame, RenderError>;
    fn reclaim_retired(&mut self, store: &mut ResourceStore) -> usize;
    fn last_fence(&self) -> GpuFenceToken;
    fn live_resource_counts(&self) -> LiveResourceCounts;
}

impl PreviewRenderer for UnlitRenderer {
    fn dimensions(&self) -> (u32, u32) {
        UnlitRenderer::dimensions(self)
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        UnlitRenderer::resize(self, width, height)
    }

    fn render_preview(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        mode: ProjectionMode,
    ) -> Result<RenderedFrame, RenderError> {
        self.render_eye_with_mode(store, snapshot, eye, clear_color, mode, None)
    }

    fn reclaim_retired(&mut self, store: &mut ResourceStore) -> usize {
        UnlitRenderer::reclaim_retired(self, store)
    }

    fn last_fence(&self) -> GpuFenceToken {
        UnlitRenderer::last_fence(self)
    }

    fn live_resource_counts(&self) -> LiveResourceCounts {
        LiveResourceCounts {
            meshes: self.uploaded_mesh_count(),
            textures: self.uploaded_texture_count(),
            descriptors: self.descriptor_set_count(),
            pipelines: self.pipeline_count(),
            samplers: self.sampler_count(),
        }
    }
}

type ViewKey = (SceneGeneration, Shot, Eye, ProjectionMode);

/// Host-side presentation router managing independent primary and secondary route
/// selection, dual-screen layout, touch drag lifecycle, fallback policy, and native
/// preview recovery.
pub struct PresentationRouter<R: PreviewRenderer> {
    registry: Registry,
    support: Support,
    preview_enabled: bool,
    secondary_support: Support,
    secondary_preview_enabled: bool,
    fallback_policy: FallbackPolicy,
    renderer: Option<R>,
    unavailable_reason: Option<String>,
    secondary_renderer: Option<R>,
    secondary_unavailable_reason: Option<String>,
    window_size: (u32, u32),
    primary_render_size: (u32, u32),
    secondary_render_size: (u32, u32),
    layout: PresentationLayout,
    dual_screen_mode: bool,
    single_screen_transforms: Vec<ScreenTransformPlacement>,
    last_complete_native: Option<(ViewKey, SurfaceFrame)>,
    last_complete_secondary: Option<(ViewKey, SurfaceFrame)>,
    forced_error: Option<String>,
    forced_secondary_error: Option<String>,
    native_frame_counter: u64,
    secondary_frame_counter: u64,
    focused: bool,
    pointer: (f32, f32),
    dragging_surface: Option<SurfaceRole>,
    active_touch: Option<TouchHit>,
}

impl<R: PreviewRenderer> PresentationRouter<R> {
    /// Creates a new router starting on the existing presentation path (`Mode::Original`).
    pub fn new(
        renderer: Result<R, RenderError>,
        window_size: (u32, u32),
        primary_render_size: (u32, u32),
    ) -> Self {
        let support = Support {
            isolated: true,
            verified: true,
            session_compatible: true,
        };
        let mut registry = Registry::default();
        registry.register(TOP_SCREEN_SUBSYSTEM, Mode::Original, support);
        registry.register(BOTTOM_SCREEN_SUBSYSTEM, Mode::Original, support);

        let (renderer, unavailable_reason) = match renderer {
            Ok(r) => (Some(r), None),
            Err(err) => (None, Some(err.to_string())),
        };

        Self {
            registry,
            support,
            preview_enabled: false,
            secondary_support: support,
            secondary_preview_enabled: false,
            fallback_policy: FallbackPolicy::PresentExisting,
            renderer,
            unavailable_reason,
            secondary_renderer: None,
            secondary_unavailable_reason: Some("no secondary Vulkan renderer configured".to_owned()),
            window_size,
            primary_render_size,
            secondary_render_size: (BOTTOM_NATIVE_SIZE.0 as u32, BOTTOM_NATIVE_SIZE.1 as u32),
            layout: PresentationLayout::TopOnly,
            dual_screen_mode: false,
            single_screen_transforms: Vec::new(),
            last_complete_native: None,
            last_complete_secondary: None,
            forced_error: None,
            forced_secondary_error: None,
            native_frame_counter: 0,
            secondary_frame_counter: 0,
            focused: true,
            pointer: (0.0, 0.0),
            dragging_surface: None,
            active_touch: None,
        }
    }

    /// Attaches an independent renderer (or unavailability error) for the secondary (bottom) surface.
    pub fn set_secondary_renderer(
        &mut self,
        renderer: Result<R, RenderError>,
        render_size: (u32, u32),
    ) {
        self.last_complete_secondary = None;
        self.secondary_render_size = render_size;
        match renderer {
            Ok(r) => {
                self.secondary_renderer = Some(r);
                self.secondary_unavailable_reason = None;
            }
            Err(err) => {
                self.secondary_renderer = None;
                self.secondary_unavailable_reason = Some(err.to_string());
            }
        }
    }

    pub fn preview_enabled(&self) -> bool {
        self.preview_enabled
    }

    /// Explicit primary preview toggle. Starts off (`Mode::Original`).
    pub fn set_preview_enabled(&mut self, enabled: bool) {
        if !enabled {
            self.last_complete_native = None;
        }
        self.preview_enabled = enabled;
        let mode = if enabled {
            Mode::Native
        } else {
            Mode::Original
        };
        self.registry
            .register(TOP_SCREEN_SUBSYSTEM, mode, self.support);
    }

    pub fn secondary_preview_enabled(&self) -> bool {
        self.secondary_preview_enabled
    }

    /// Explicit secondary preview toggle. Independent from primary; starts off (`Mode::Original`).
    pub fn set_secondary_preview_enabled(&mut self, enabled: bool) {
        if !enabled {
            self.last_complete_secondary = None;
        }
        self.secondary_preview_enabled = enabled;
        let mode = if enabled {
            Mode::Native
        } else {
            Mode::Original
        };
        self.registry
            .register(BOTTOM_SCREEN_SUBSYSTEM, mode, self.secondary_support);
    }

    /// Updates replacement policy support flags for the primary subsystem.
    pub fn set_policy_support(&mut self, support: Support) {
        self.last_complete_native = None;
        self.support = support;
        let mode = if self.preview_enabled {
            Mode::Native
        } else {
            Mode::Original
        };
        self.registry.register(TOP_SCREEN_SUBSYSTEM, mode, support);
    }

    /// Updates replacement policy support flags for the secondary subsystem.
    pub fn set_secondary_policy_support(&mut self, support: Support) {
        self.last_complete_secondary = None;
        self.secondary_support = support;
        let mode = if self.secondary_preview_enabled {
            Mode::Native
        } else {
            Mode::Original
        };
        self.registry
            .register(BOTTOM_SCREEN_SUBSYSTEM, mode, support);
    }

    pub fn set_fallback_policy(&mut self, policy: FallbackPolicy) {
        self.fallback_policy = policy;
    }

    pub fn fallback_policy(&self) -> FallbackPolicy {
        self.fallback_policy
    }

    pub fn layout(&self) -> PresentationLayout {
        self.layout
    }

    pub fn set_layout(&mut self, layout: PresentationLayout) {
        self.layout = layout;
        if matches!(
            layout,
            PresentationLayout::TopOnly | PresentationLayout::Hidden
        ) {
            self.last_complete_secondary = None;
        }
        self.recompute_active_touch();
    }

    pub fn dual_screen_mode(&self) -> bool {
        self.dual_screen_mode
    }

    /// Mirrors ADR 0017: enabling Dual Screen Mode while in `TopOnly` or `Hidden`
    /// switches to `Stacked`; disabling it returns to `TopOnly`.
    pub fn set_dual_screen_mode(&mut self, enabled: bool) {
        if self.dual_screen_mode == enabled {
            return;
        }
        self.dual_screen_mode = enabled;
        self.layout = match (enabled, self.layout) {
            (true, PresentationLayout::TopOnly | PresentationLayout::Hidden) => {
                PresentationLayout::Stacked
            }
            (false, _) => PresentationLayout::TopOnly,
            (true, other) => other,
        };
        if !enabled {
            self.last_complete_secondary = None;
        }
        self.recompute_active_touch();
    }

    pub fn set_window_size(&mut self, width: u32, height: u32) {
        self.window_size = (width, height);
        self.recompute_active_touch();
    }

    pub fn set_primary_render_size(&mut self, width: u32, height: u32) {
        if self.primary_render_size != (width, height) {
            self.last_complete_native = None;
        }
        self.primary_render_size = (width, height);
    }

    pub fn set_secondary_render_size(&mut self, width: u32, height: u32) {
        if self.secondary_render_size != (width, height) {
            self.last_complete_secondary = None;
        }
        self.secondary_render_size = (width, height);
    }

    pub fn set_single_screen_transforms(&mut self, placements: Vec<ScreenTransformPlacement>) {
        self.single_screen_transforms = placements;
        self.recompute_active_touch();
    }

    /// Arms a one-shot forced error on the next primary native preview frame.
    pub fn force_next_error(&mut self, reason: Option<impl Into<String>>) {
        self.forced_error = reason.map(Into::into);
    }

    /// Arms a one-shot forced error on the next secondary native preview frame.
    pub fn force_next_secondary_error(&mut self, reason: Option<impl Into<String>>) {
        self.forced_secondary_error = reason.map(Into::into);
    }

    /// Updates window focus. Losing focus immediately releases any active touch drag.
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        if !focused {
            self.release_touch();
        }
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// Starts a touch press at `(window_x, window_y)` using the active placements.
    /// Returns `None` while unfocused or when no touchable surface lies under the pointer.
    pub fn pointer_down(&mut self, window_x: f32, window_y: f32) -> Option<TouchHit> {
        self.pointer = (window_x, window_y);
        if !self.focused {
            self.release_touch();
            return None;
        }
        let hit = self.placements().hit_test_touch(window_x, window_y);
        self.dragging_surface = hit.map(|h| h.surface);
        self.active_touch = hit;
        hit
    }

    /// Advances an active touch drag to `(window_x, window_y)`.
    /// If the dragged surface is now hidden or zero-sized, touch is released immediately.
    pub fn pointer_move(&mut self, window_x: f32, window_y: f32) -> Option<TouchHit> {
        self.pointer = (window_x, window_y);
        if !self.focused {
            self.release_touch();
            return None;
        }
        self.recompute_active_touch()
    }

    /// Ends any active touch drag.
    pub fn pointer_up(&mut self) {
        self.release_touch();
    }

    pub fn active_touch(&self) -> Option<TouchHit> {
        self.active_touch
    }

    pub fn is_touch_dragging(&self) -> bool {
        self.dragging_surface.is_some()
    }

    fn release_touch(&mut self) {
        self.dragging_surface = None;
        self.active_touch = None;
    }

    fn recompute_active_touch(&mut self) -> Option<TouchHit> {
        if !self.focused {
            self.release_touch();
            return None;
        }
        let role = self.dragging_surface?;
        let placements = self.placements();
        let next = placements.clamp_drag_touch(role, self.pointer.0, self.pointer.1);
        if next.is_none() {
            self.release_touch();
        } else {
            self.active_touch = next;
        }
        next
    }

    pub fn renderer_mut(&mut self) -> Option<&mut R> {
        self.renderer.as_mut()
    }

    pub fn secondary_renderer_mut(&mut self) -> Option<&mut R> {
        self.secondary_renderer.as_mut()
    }

    pub fn live_resource_counts(&self) -> LiveResourceCounts {
        self.renderer.as_ref().map_or_else(
            LiveResourceCounts::default,
            PreviewRenderer::live_resource_counts,
        )
    }

    pub fn secondary_live_resource_counts(&self) -> LiveResourceCounts {
        self.secondary_renderer.as_ref().map_or_else(
            LiveResourceCounts::default,
            PreviewRenderer::live_resource_counts,
        )
    }

    pub fn last_fence(&self) -> GpuFenceToken {
        self.renderer
            .as_ref()
            .map_or(GpuFenceToken(0), PreviewRenderer::last_fence)
    }

    pub fn secondary_last_fence(&self) -> GpuFenceToken {
        self.secondary_renderer
            .as_ref()
            .map_or(GpuFenceToken(0), PreviewRenderer::last_fence)
    }

    pub fn reclaim_retired(&mut self, store: &mut ResourceStore) -> usize {
        self.renderer
            .as_mut()
            .map_or(0, |r| r.reclaim_retired(store))
    }

    pub fn reclaim_secondary_retired(&mut self, store: &mut ResourceStore) -> usize {
        self.secondary_renderer
            .as_mut()
            .map_or(0, |r| r.reclaim_retired(store))
    }

    pub fn placements(&self) -> ScreenPlacements {
        ScreenPlacements::compute(
            self.window_size,
            self.layout,
            self.dual_screen_mode,
            &self.single_screen_transforms,
        )
    }

    /// Evaluates route selection for the primary surface while presenting the
    /// existing secondary surface when the active layout includes it.
    #[allow(clippy::too_many_arguments)]
    pub fn present_frame(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        mode: ProjectionMode,
        existing_primary: &SurfaceFrame,
        existing_secondary: &SurfaceFrame,
    ) -> PresentedOutput {
        self.present_dual_frame(
            store,
            snapshot,
            eye,
            clear_color,
            mode,
            existing_primary,
            None,
            existing_secondary,
        )
    }

    /// Evaluates independent route selection for both primary (top) and secondary
    /// (bottom) surfaces. Either surface may fail and fall back (or hold its last
    /// complete frame within the same scene/view) without disturbing the other.
    #[allow(clippy::too_many_arguments)]
    pub fn present_dual_frame(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        mode: ProjectionMode,
        existing_primary: &SurfaceFrame,
        secondary_input: Option<SecondaryPreviewInput<'_>>,
        existing_secondary: &SurfaceFrame,
    ) -> PresentedOutput {
        let placements = self.placements();

        // 1. Route primary surface independently.
        let primary_view: ViewKey = (snapshot.scene_generation, snapshot.shot, eye, mode);
        if self
            .last_complete_native
            .as_ref()
            .is_some_and(|(old, _)| *old != primary_view)
        {
            self.last_complete_native = None;
        }
        let (primary_route, fallback_reason, primary) = self.route_primary(
            store,
            snapshot,
            eye,
            clear_color,
            mode,
            primary_view,
            existing_primary,
        );

        // 2. Route secondary surface independently when visible in the active layout.
        let (secondary_route, secondary_fallback_reason, secondary) =
            if placements.secondary().is_some() {
                match secondary_input {
                    Some(sec_in) => {
                        let sec_view: ViewKey = (
                            sec_in.snapshot.scene_generation,
                            sec_in.snapshot.shot,
                            sec_in.eye,
                            sec_in.mode,
                        );
                        if self
                            .last_complete_secondary
                            .as_ref()
                            .is_some_and(|(old, _)| *old != sec_view)
                        {
                            self.last_complete_secondary = None;
                        }
                        let (route, reason, frame) =
                            self.route_secondary(sec_in, sec_view, existing_secondary);
                        (Some(route), reason, Some(frame))
                    }
                    None => (
                        Some(ActiveRoute::Existing),
                        Some(FallbackReason::PreviewDisabled),
                        Some(existing_secondary.clone()),
                    ),
                }
            } else {
                self.last_complete_secondary = None;
                (None, None, None)
            };

        PresentedOutput {
            primary_route,
            fallback_reason,
            primary,
            secondary_route,
            secondary_fallback_reason,
            secondary,
            placements,
            live_resources: self.live_resource_counts(),
            secondary_live_resources: self.secondary_live_resource_counts(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn route_primary(
        &mut self,
        store: &mut ResourceStore,
        snapshot: &SceneSnapshot,
        eye: Eye,
        clear_color: [f32; 4],
        mode: ProjectionMode,
        view: ViewKey,
        existing_primary: &SurfaceFrame,
    ) -> (ActiveRoute, Option<FallbackReason>, SurfaceFrame) {
        if self.registry.route(TOP_SCREEN_SUBSYSTEM) != Route::Native {
            let reason = if self.preview_enabled {
                FallbackReason::PolicyRoutedToExisting
            } else {
                FallbackReason::PreviewDisabled
            };
            return (ActiveRoute::Existing, Some(reason), existing_primary.clone());
        }

        if let Some(msg) = self.forced_error.take() {
            return apply_surface_fallback(
                self.fallback_policy,
                &self.last_complete_native,
                self.primary_render_size,
                FallbackReason::ForcedError(msg),
                existing_primary,
            );
        }

        let (target_w, target_h) = self.primary_render_size;
        let render_result = match self.renderer.as_mut() {
            None => {
                let msg = self
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "no Vulkan renderer available".to_owned());
                return apply_surface_fallback(
                    self.fallback_policy,
                    &self.last_complete_native,
                    self.primary_render_size,
                    FallbackReason::VulkanUnavailable(msg),
                    existing_primary,
                );
            }
            Some(renderer) => {
                if renderer.dimensions() != (target_w, target_h) {
                    if let Err(err) = renderer.resize(target_w, target_h) {
                        return apply_surface_fallback(
                            self.fallback_policy,
                            &self.last_complete_native,
                            self.primary_render_size,
                            FallbackReason::ResizeFailed(err.to_string()),
                            existing_primary,
                        );
                    }
                }
                renderer.render_preview(store, snapshot, eye, clear_color, mode)
            }
        };

        match render_result {
            Ok(rendered) => {
                self.native_frame_counter = self.native_frame_counter.saturating_add(1);
                let frame = SurfaceFrame::from_rendered(rendered, self.native_frame_counter);
                self.last_complete_native = Some((view, frame.clone()));
                (ActiveRoute::NativePreview, None, frame)
            }
            Err(RenderError::MissingResources(missing)) => apply_surface_fallback(
                self.fallback_policy,
                &self.last_complete_native,
                self.primary_render_size,
                FallbackReason::MissingResources(missing),
                existing_primary,
            ),
            Err(err) => apply_surface_fallback(
                self.fallback_policy,
                &self.last_complete_native,
                self.primary_render_size,
                FallbackReason::RenderFailed(err.to_string()),
                existing_primary,
            ),
        }
    }

    fn route_secondary(
        &mut self,
        input: SecondaryPreviewInput<'_>,
        view: ViewKey,
        existing_secondary: &SurfaceFrame,
    ) -> (ActiveRoute, Option<FallbackReason>, SurfaceFrame) {
        if self.registry.route(BOTTOM_SCREEN_SUBSYSTEM) != Route::Native {
            let reason = if self.secondary_preview_enabled {
                FallbackReason::PolicyRoutedToExisting
            } else {
                FallbackReason::PreviewDisabled
            };
            return (
                ActiveRoute::Existing,
                Some(reason),
                existing_secondary.clone(),
            );
        }

        if let Some(msg) = self.forced_secondary_error.take() {
            return apply_surface_fallback(
                self.fallback_policy,
                &self.last_complete_secondary,
                self.secondary_render_size,
                FallbackReason::ForcedError(msg),
                existing_secondary,
            );
        }

        let (target_w, target_h) = self.secondary_render_size;
        let render_result = match self.secondary_renderer.as_mut() {
            None => {
                let msg = self
                    .secondary_unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "no secondary Vulkan renderer available".to_owned());
                return apply_surface_fallback(
                    self.fallback_policy,
                    &self.last_complete_secondary,
                    self.secondary_render_size,
                    FallbackReason::VulkanUnavailable(msg),
                    existing_secondary,
                );
            }
            Some(renderer) => {
                if renderer.dimensions() != (target_w, target_h) {
                    if let Err(err) = renderer.resize(target_w, target_h) {
                        return apply_surface_fallback(
                            self.fallback_policy,
                            &self.last_complete_secondary,
                            self.secondary_render_size,
                            FallbackReason::ResizeFailed(err.to_string()),
                            existing_secondary,
                        );
                    }
                }
                renderer.render_preview(
                    input.store,
                    input.snapshot,
                    input.eye,
                    input.clear_color,
                    input.mode,
                )
            }
        };

        match render_result {
            Ok(rendered) => {
                self.secondary_frame_counter = self.secondary_frame_counter.saturating_add(1);
                let frame = SurfaceFrame::from_rendered(rendered, self.secondary_frame_counter);
                self.last_complete_secondary = Some((view, frame.clone()));
                (ActiveRoute::NativePreview, None, frame)
            }
            Err(RenderError::MissingResources(missing)) => apply_surface_fallback(
                self.fallback_policy,
                &self.last_complete_secondary,
                self.secondary_render_size,
                FallbackReason::MissingResources(missing),
                existing_secondary,
            ),
            Err(err) => apply_surface_fallback(
                self.fallback_policy,
                &self.last_complete_secondary,
                self.secondary_render_size,
                FallbackReason::RenderFailed(err.to_string()),
                existing_secondary,
            ),
        }
    }
}

fn apply_surface_fallback(
    policy: FallbackPolicy,
    last_complete: &Option<(ViewKey, SurfaceFrame)>,
    target_size: (u32, u32),
    reason: FallbackReason,
    existing: &SurfaceFrame,
) -> (ActiveRoute, Option<FallbackReason>, SurfaceFrame) {
    if policy == FallbackPolicy::HoldLastComplete {
        if let Some((_, last)) = last_complete {
            if (last.width, last.height) == target_size {
                let mut held = last.clone();
                held.origin = SurfaceOrigin::HeldLastNative;
                return (ActiveRoute::HeldLastNative, Some(reason), held);
            }
        }
    }
    (ActiveRoute::Existing, Some(reason), existing.clone())
}

/// Deterministic FNV-1a 64-bit checksum for frame verification.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use kiu_engine::geometry::{
        AlphaMode, CoordinateSpace, CullMode, MaterialKey, MaterialResource, MeshGeometry,
        MeshGeometryDesc, ResourceVersion, TextureFormat, TextureKey, TextureResource, Topology,
    };
    use kiu_engine::identity::{
        AssetKey, HistoryInvalidation, InstanceId, InstanceMeshKey, MeshKey, MeshPart,
        MotionHistory, SceneGeneration,
    };
    use kiu_engine::scene::{
        InspectionCamera, RenderPassKind, RetiredResource, SceneInstanceDraw, SceneSnapshotBuilder,
    };
    use kiu_engine::{Battle, Shot};

    struct MockPreviewRenderer {
        width: u32,
        height: u32,
        fence: u64,
        meshes: BTreeSet<MeshKey>,
        textures: BTreeSet<TextureKey>,
        descriptors: usize,
        pipelines: usize,
        samplers: usize,
        fail_next_resize: bool,
        fail_next_render: Option<RenderError>,
    }

    impl MockPreviewRenderer {
        fn new(width: u32, height: u32) -> Self {
            Self {
                width,
                height,
                fence: 0,
                meshes: BTreeSet::new(),
                textures: BTreeSet::new(),
                descriptors: 0,
                pipelines: 1,
                samplers: 1,
                fail_next_resize: false,
                fail_next_render: None,
            }
        }
    }

    impl PreviewRenderer for MockPreviewRenderer {
        fn dimensions(&self) -> (u32, u32) {
            (self.width, self.height)
        }

        fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
            if width == 0 || height == 0 {
                return Err(RenderError::InvalidDimensions);
            }
            if self.fail_next_resize {
                self.fail_next_resize = false;
                return Err(RenderError::Vulkan(
                    ash::vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
                ));
            }
            self.width = width;
            self.height = height;
            Ok(())
        }

        fn render_preview(
            &mut self,
            store: &mut ResourceStore,
            snapshot: &SceneSnapshot,
            eye: Eye,
            _clear_color: [f32; 4],
            _mode: ProjectionMode,
        ) -> Result<RenderedFrame, RenderError> {
            if let Some(err) = self.fail_next_render.take() {
                return Err(err);
            }
            let eye_view = snapshot.eye_view(eye).ok_or(RenderError::MissingEye(eye))?;
            let missing = snapshot.missing_resources(store);
            if !missing.meshes.is_empty() {
                return Err(RenderError::MissingResources(missing));
            }
            for &mesh in &snapshot.required_meshes {
                self.meshes.insert(mesh);
            }
            for &mat_key in &snapshot.required_materials {
                if let Some(mat) = store.material(mat_key) {
                    if let Some(tex) = mat.albedo_texture {
                        if store.texture(tex).is_some() {
                            self.textures.insert(tex);
                        }
                    }
                }
            }
            self.descriptors = self.textures.len().max(1);
            self.fence += 1;
            let fill = snapshot
                .required_materials
                .iter()
                .next()
                .and_then(|&k| store.material(k))
                .map(|m| {
                    let tex_px = m
                        .albedo_texture
                        .and_then(|tk| store.texture(tk))
                        .and_then(|t| t.mip_levels().first())
                        .filter(|lvl| lvl.len() >= 4)
                        .map(|lvl| [lvl[0], lvl[1], lvl[2], lvl[3]])
                        .unwrap_or([255, 255, 255, 255]);
                    [
                        ((f32::from(tex_px[0]) / 255.0) * m.base_color[0].clamp(0.0, 1.0) * 255.0)
                            .round() as u8,
                        ((f32::from(tex_px[1]) / 255.0) * m.base_color[1].clamp(0.0, 1.0) * 255.0)
                            .round() as u8,
                        ((f32::from(tex_px[2]) / 255.0) * m.base_color[2].clamp(0.0, 1.0) * 255.0)
                            .round() as u8,
                        255,
                    ]
                })
                .unwrap_or([0x10, 0xC0, 0x60, 0xFF]);
            let mut rgba8 = fill.repeat((self.width as usize) * (self.height as usize));
            if rgba8.len() >= 4 {
                rgba8[0] = (snapshot.tick & 0xFF) as u8;
                rgba8[1] = (snapshot.scene_generation.0 & 0xFF) as u8;
            }
            Ok(RenderedFrame {
                width: self.width,
                height: self.height,
                rgba8,
                draws_submitted: eye_view.draws.len(),
                draws_skipped: 0,
                filter_passes: 0,
                uploaded_meshes: self.meshes.len(),
                uploaded_textures: self.textures.len(),
                fence: GpuFenceToken(self.fence),
            })
        }

        fn reclaim_retired(&mut self, store: &mut ResourceStore) -> usize {
            let reclaimed = store.reclaim_completed(GpuFenceToken(self.fence));
            let mut count = 0;
            for item in reclaimed {
                match item {
                    RetiredResource::Mesh { key, .. } => {
                        if self.meshes.remove(&key) {
                            count += 1;
                        }
                    }
                    RetiredResource::Texture { key, .. } => {
                        if self.textures.remove(&key) {
                            count += 1;
                        }
                    }
                    RetiredResource::Material { .. } => {}
                }
            }
            if self.meshes.is_empty() && self.textures.is_empty() {
                self.descriptors = 0;
            }
            count
        }

        fn last_fence(&self) -> GpuFenceToken {
            GpuFenceToken(self.fence)
        }

        fn live_resource_counts(&self) -> LiveResourceCounts {
            LiveResourceCounts {
                meshes: self.meshes.len(),
                textures: self.textures.len(),
                descriptors: self.descriptors,
                pipelines: self.pipelines,
                samplers: self.samplers,
            }
        }
    }

    fn make_synthetic_scene(
        store: &mut ResourceStore,
        gen: SceneGeneration,
        tick: u64,
        aspect: f32,
        color: [f32; 4],
    ) -> SceneSnapshot {
        let mesh_key = MeshKey {
            asset: AssetKey(500),
            part: MeshPart(0),
        };
        let tex_key = TextureKey(500);
        let mat_key = MaterialKey(500);
        if store.mesh(mesh_key).is_none() {
            let quad = MeshGeometry::new(MeshGeometryDesc {
                key: mesh_key,
                version: ResourceVersion(0),
                coordinate_space: CoordinateSpace::World,
                topology: Topology::Triangles,
                positions: vec![
                    [-8.0, -6.0, -3.0],
                    [8.0, -6.0, -3.0],
                    [8.0, 6.0, -3.0],
                    [-8.0, 6.0, -3.0],
                ],
                normals: None,
                uv0: Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
                colors: None,
                skin_weights: None,
                indices: vec![0, 1, 2, 0, 2, 3],
            })
            .unwrap();
            store.upsert_mesh(gen, quad, GpuFenceToken(0));
        }
        if store.texture(tex_key).is_none() {
            let tex = TextureResource::new(
                tex_key,
                ResourceVersion(0),
                2,
                2,
                TextureFormat::Rgba8Unorm,
                vec![vec![255; 16]],
            )
            .unwrap();
            store.upsert_texture(gen, tex, GpuFenceToken(0));
        }
        let mat = MaterialResource::new(
            mat_key,
            ResourceVersion(0),
            color,
            Some(tex_key),
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        store.upsert_material(gen, mat, GpuFenceToken(0));

        let shot = Shot {
            generation: gen.0,
            battle: Battle::Air,
        };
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
        builder
            .push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(1),
                        mesh: mesh_key,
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
                Some(store),
            )
            .unwrap();
        builder.build().unwrap()
    }

    fn make_missing_mesh_snapshot(gen: SceneGeneration, tick: u64) -> SceneSnapshot {
        let shot = Shot {
            generation: gen.0,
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
        .as_camera_sample(shot, tick);
        let mut builder = SceneSnapshotBuilder::new(gen, shot, tick);
        builder.set_eye_camera(Eye::Left, cam).unwrap();
        builder
            .push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(999),
                        mesh: MeshKey {
                            asset: AssetKey(0xDEAD),
                            part: MeshPart(0),
                        },
                    },
                    material: None,
                    pass_kind: RenderPassKind::Opaque,
                    pass_index: 0,
                    transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                    motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                    world_bounds: None,
                    skin_palette: None,
                    previous_skin_palette: None,
                    environment: None,
                },
                None,
            )
            .unwrap();
        builder.build().unwrap()
    }

    #[test]
    fn route_starts_on_existing_and_switches_to_preview_with_observable_reasons() {
        let mut store = ResourceStore::new();
        let gen = SceneGeneration(1);
        let snap = make_synthetic_scene(&mut store, gen, 0, 400.0 / 240.0, [0.0, 1.0, 0.5, 1.0]);
        let existing_top = SurfaceFrame::synthetic(
            400,
            240,
            [40, 40, 80, 255],
            SurfaceOrigin::ExistingPrimary,
            0xA1,
        );
        let existing_bot = SurfaceFrame::synthetic(
            320,
            240,
            [80, 40, 40, 255],
            SurfaceOrigin::ExistingSecondary,
            0xB1,
        );

        let mut router = PresentationRouter::new(
            Ok(MockPreviewRenderer::new(400, 240)),
            (800, 480),
            (400, 240),
        );
        assert!(!router.preview_enabled());

        // Starts on existing path with explicit PreviewDisabled reason.
        let out0 = router.present_frame(
            &mut store,
            &snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(out0.primary_route, ActiveRoute::Existing);
        assert_eq!(out0.fallback_reason, Some(FallbackReason::PreviewDisabled));
        assert_eq!(out0.primary.marker, 0xA1);
        assert_eq!(out0.primary.checksum, existing_top.checksum);
        assert!(out0.secondary.is_none());

        // Enable preview -> routes to NativePreview.
        router.set_preview_enabled(true);
        let out1 = router.present_frame(
            &mut store,
            &snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(out1.primary_route, ActiveRoute::NativePreview);
        assert_eq!(out1.fallback_reason, None);
        assert_eq!(out1.primary.origin, SurfaceOrigin::NativePreview);
        assert_ne!(out1.primary.checksum, existing_top.checksum);

        // Policy session incompatibility overrides preview switch back to Existing.
        router.set_policy_support(Support {
            isolated: true,
            verified: true,
            session_compatible: false,
        });
        let out2 = router.present_frame(
            &mut store,
            &snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(out2.primary_route, ActiveRoute::Existing);
        assert_eq!(
            out2.fallback_reason,
            Some(FallbackReason::PolicyRoutedToExisting)
        );
    }

    #[test]
    fn fallback_handles_unavailable_vulkan_missing_resources_resize_and_forced_errors() {
        let mut store = ResourceStore::new();
        let gen = SceneGeneration(1);
        let snap0 = make_synthetic_scene(&mut store, gen, 0, 400.0 / 240.0, [0.0, 1.0, 0.5, 1.0]);
        let snap1 = make_synthetic_scene(&mut store, gen, 1, 400.0 / 240.0, [0.0, 1.0, 0.5, 1.0]);
        let missing_snap = make_missing_mesh_snapshot(gen, 2);
        let existing_top = SurfaceFrame::synthetic(
            400,
            240,
            [40, 40, 80, 255],
            SurfaceOrigin::ExistingPrimary,
            0xA2,
        );
        let existing_bot = SurfaceFrame::synthetic(
            320,
            240,
            [80, 40, 40, 255],
            SurfaceOrigin::ExistingSecondary,
            0xB2,
        );

        // 1. Unavailable Vulkan falls back cleanly to Existing with observable reason.
        let unavailable: Result<MockPreviewRenderer, RenderError> =
            Err(RenderError::DeviceUnavailable {
                stage: "vkEnumeratePhysicalDevices",
                code: ash::vk::Result::ERROR_INITIALIZATION_FAILED,
            });
        let mut no_gpu_router = PresentationRouter::new(unavailable, (800, 480), (400, 240));
        no_gpu_router.set_preview_enabled(true);
        let out_no_gpu = no_gpu_router.present_frame(
            &mut store,
            &snap0,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(out_no_gpu.primary_route, ActiveRoute::Existing);
        assert!(matches!(
            out_no_gpu.fallback_reason,
            Some(FallbackReason::VulkanUnavailable(_))
        ));
        assert_eq!(out_no_gpu.primary.checksum, existing_top.checksum);

        // 2. Missing resources, resize failure, forced error (both policies), and recovery.
        let mut router = PresentationRouter::new(
            Ok(MockPreviewRenderer::new(400, 240)),
            (800, 480),
            (400, 240),
        );
        router.set_preview_enabled(true);
        let ok0 = router.present_frame(
            &mut store,
            &snap0,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(ok0.primary_route, ActiveRoute::NativePreview);

        // Missing resources with PresentExisting policy -> Existing.
        let miss = router.present_frame(
            &mut store,
            &missing_snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(miss.primary_route, ActiveRoute::Existing);
        assert!(matches!(
            miss.fallback_reason,
            Some(FallbackReason::MissingResources(ref m)) if !m.meshes.is_empty()
        ));

        // Next valid frame recovers immediately back to NativePreview.
        let rec0 = router.present_frame(
            &mut store,
            &snap1,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(rec0.primary_route, ActiveRoute::NativePreview);
        assert_eq!(rec0.fallback_reason, None);

        // Forced error with HoldLastComplete holds last valid native output.
        router.set_fallback_policy(FallbackPolicy::HoldLastComplete);
        router.force_next_error(Some("injected fault"));
        let held = router.present_frame(
            &mut store,
            &snap1,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(held.primary_route, ActiveRoute::HeldLastNative);
        assert_eq!(held.primary.origin, SurfaceOrigin::HeldLastNative);
        assert_eq!(held.primary.checksum, rec0.primary.checksum);
        assert_eq!(
            held.fallback_reason,
            Some(FallbackReason::ForcedError("injected fault".to_owned()))
        );

        // Resize failure: primary_render_size changed, so HoldLastComplete must NOT
        // present stale dimensions; it falls back to Existing cleanly.
        router.renderer_mut().unwrap().fail_next_resize = true;
        router.set_primary_render_size(800, 480);
        let bad_resize = router.present_frame(
            &mut store,
            &snap1,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(bad_resize.primary_route, ActiveRoute::Existing);
        assert!(matches!(
            bad_resize.fallback_reason,
            Some(FallbackReason::ResizeFailed(_))
        ));

        // Next frame succeeds at resized 800x480.
        let ok_resized = router.present_frame(
            &mut store,
            &snap1,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(ok_resized.primary_route, ActiveRoute::NativePreview);
        assert_eq!(
            (ok_resized.primary.width, ok_resized.primary.height),
            (800, 480)
        );

        let reloaded = make_missing_mesh_snapshot(SceneGeneration(gen.0 + 1), 0);
        router.force_next_error(Some("first frame after reload"));
        let after_reload = router.present_frame(
            &mut store,
            &reloaded,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(after_reload.primary_route, ActiveRoute::Existing);
        assert_eq!(after_reload.primary.checksum, existing_top.checksum);

        // Repeated switches on/off do not accumulate live resources.
        let base_counts = router.live_resource_counts();
        for i in 0..6u64 {
            router.set_preview_enabled(i % 2 == 0);
            let _ = router.present_frame(
                &mut store,
                &snap1,
                Eye::Left,
                [0.0; 4],
                ProjectionMode::VulkanStandard,
                &existing_top,
                &existing_bot,
            );
        }
        assert_eq!(router.live_resource_counts(), base_counts);
    }

    #[test]
    fn bottom_screen_layouts_resize_fallback_and_touch_placement_contract() {
        let mut store = ResourceStore::new();
        let gen = SceneGeneration(1);
        let snap = make_synthetic_scene(&mut store, gen, 0, 400.0 / 240.0, [0.2, 0.8, 0.9, 1.0]);
        let missing = make_missing_mesh_snapshot(gen, 1);

        let existing_top = SurfaceFrame::synthetic(
            400,
            240,
            [30, 50, 90, 255],
            SurfaceOrigin::ExistingPrimary,
            0x112233,
        );
        let existing_bot = SurfaceFrame::synthetic(
            320,
            240,
            [90, 50, 30, 255],
            SurfaceOrigin::ExistingSecondary,
            0x445566,
        );

        let mut router = PresentationRouter::new(
            Ok(MockPreviewRenderer::new(400, 240)),
            (800, 480),
            (400, 240),
        );
        // Single-screen Screen Transform placement: bottom [0..160, 0..120] -> top [200..360, 120..240].
        router.set_single_screen_transforms(vec![ScreenTransformPlacement {
            from: [0.0, 0.0, 160.0, 120.0],
            to: [200.0, 120.0, 160.0, 120.0],
        }]);
        router.set_preview_enabled(true);

        // 1. TopOnly (dual_screen_mode = false): secondary hidden, touch hits via Screen Transform.
        let top_only = router.present_frame(
            &mut store,
            &snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(top_only.placements.layout, PresentationLayout::TopOnly);
        assert!(top_only.secondary.is_none());
        assert!(top_only.placements.secondary().is_none());
        // Center of `to` ([280, 180] in 400x240) at 2x scale in 800x480 window -> (560, 360).
        let hit_top = top_only.placements.hit_test_touch(560.0, 360.0).unwrap();
        assert_eq!(hit_top.surface, SurfaceRole::Primary);
        assert_eq!(hit_top.touch_xy, (80, 60));

        // 2. Enable Dual Screen Mode (ADR 0017): switches TopOnly -> Stacked and turns Screen Transform off.
        router.set_dual_screen_mode(true);
        assert_eq!(router.layout(), PresentationLayout::Stacked);
        router.set_window_size(800, 960);
        let stacked = router.present_frame(
            &mut store,
            &snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(stacked.primary_route, ActiveRoute::NativePreview);
        let sec_frame = stacked
            .secondary
            .as_ref()
            .expect("secondary visible in Stacked");
        assert_eq!(sec_frame.marker, 0x445566);
        assert_eq!(sec_frame.checksum, existing_bot.checksum);
        let sec_rect = stacked.placements.secondary().unwrap();
        assert!((sec_rect.aspect() - (320.0 / 240.0)).abs() < 1e-4);
        assert_eq!(
            (sec_rect.x, sec_rect.y, sec_rect.width, sec_rect.height),
            (80.0, 480.0, 640.0, 480.0)
        );
        // Top-screen transform is OFF in Dual Screen Mode.
        assert!(stacked.placements.hit_test_touch(560.0, 360.0).is_none());
        // Center of secondary rect (80 + 320, 480 + 240) -> (160, 120) on 320x240 bottom screen.
        let hit_bot = stacked.placements.hit_test_touch(400.0, 720.0).unwrap();
        assert_eq!(hit_bot.surface, SurfaceRole::Secondary);
        assert_eq!(hit_bot.touch_xy, (160, 120));

        // 3. Switch to SideBySide + window resize + primary fallback: secondary stays visible & mapped.
        router.set_layout(PresentationLayout::SideBySide);
        router.set_window_size(1440, 480);
        let side_fallback = router.present_frame(
            &mut store,
            &missing,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(side_fallback.primary_route, ActiveRoute::Existing);
        assert_eq!(side_fallback.primary.marker, 0x112233);
        let sec_side = side_fallback
            .secondary
            .as_ref()
            .expect("secondary remains visible during primary fallback");
        assert_eq!(sec_side.marker, 0x445566);
        let side_rect = side_fallback.placements.secondary().unwrap();
        assert!((side_rect.aspect() - (320.0 / 240.0)).abs() < 1e-4);
        assert_eq!(
            (side_rect.x, side_rect.y, side_rect.width, side_rect.height),
            (800.0, 0.0, 640.0, 480.0)
        );
        let hit_side = side_fallback
            .placements
            .hit_test_touch(1120.0, 240.0)
            .unwrap();
        assert_eq!(hit_side.surface, SurfaceRole::Secondary);
        assert_eq!(hit_side.touch_xy, (160, 120));

        // 4. Disable Dual Screen Mode -> returns to TopOnly and restores Screen Transform hit-test.
        router.set_dual_screen_mode(false);
        assert_eq!(router.layout(), PresentationLayout::TopOnly);
        router.set_window_size(800, 480);
        let restored = router.present_frame(
            &mut store,
            &snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert!(restored.secondary.is_none());
        let hit_restored = restored.placements.hit_test_touch(560.0, 360.0).unwrap();
        assert_eq!(hit_restored.surface, SurfaceRole::Primary);
        assert_eq!(hit_restored.touch_xy, (80, 60));
    }

    #[test]
    fn vulkan_presentation_router_end_to_end_switch_resize_fallback_recovery_and_reload() {
        let Some(vk_renderer) = crate::tests::open_test_renderer(64, 64) else {
            return;
        };

        let mut store = ResourceStore::new();
        let gen1 = SceneGeneration(1);
        let snap0 = make_synthetic_scene(&mut store, gen1, 0, 1.0, [0.0, 1.0, 0.25, 1.0]);
        let missing = make_missing_mesh_snapshot(gen1, 1);

        let existing_top = SurfaceFrame::synthetic(
            64,
            64,
            [20, 20, 200, 255],
            SurfaceOrigin::ExistingPrimary,
            0xE1,
        );
        let existing_bot = SurfaceFrame::synthetic(
            320,
            240,
            [200, 80, 20, 255],
            SurfaceOrigin::ExistingSecondary,
            0xE2,
        );

        let mut router = PresentationRouter::new(Ok(vk_renderer), (800, 960), (64, 64));
        router.set_dual_screen_mode(true); // Stacked

        // Starts on Existing.
        let out0 = router.present_frame(
            &mut store,
            &snap0,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(out0.primary_route, ActiveRoute::Existing);
        assert_eq!(out0.secondary.as_ref().unwrap().marker, 0xE2);

        // Switch to NativePreview on real Vulkan.
        router.set_preview_enabled(true);
        let out1 = router.present_frame(
            &mut store,
            &snap0,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(out1.primary_route, ActiveRoute::NativePreview);
        assert_eq!(out1.primary.pixel(32, 32), [0, 255, 64, 255]);
        assert_eq!(
            out1.secondary.as_ref().unwrap().checksum,
            existing_bot.checksum
        );
        let baseline_checksum = out1.primary.checksum;

        // Resize primary target to 96x48 and switch layout to SideBySide.
        router.set_layout(PresentationLayout::SideBySide);
        router.set_window_size(1440, 480);
        router.set_primary_render_size(96, 48);
        let snap_wide =
            make_synthetic_scene(&mut store, gen1, 2, 96.0 / 48.0, [0.0, 1.0, 0.25, 1.0]);
        let out_wide = router.present_frame(
            &mut store,
            &snap_wide,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(out_wide.primary_route, ActiveRoute::NativePreview);
        assert_eq!((out_wide.primary.width, out_wide.primary.height), (96, 48));
        assert_eq!(out_wide.primary.pixel(48, 24), [0, 255, 64, 255]);

        // Missing resource fallback -> Existing, secondary still intact.
        let out_miss = router.present_frame(
            &mut store,
            &missing,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(out_miss.primary_route, ActiveRoute::Existing);
        assert!(matches!(
            out_miss.fallback_reason,
            Some(FallbackReason::MissingResources(_))
        ));
        assert_eq!(out_miss.secondary.as_ref().unwrap().marker, 0xE2);

        // Recovery on next valid frame.
        let out_rec = router.present_frame(
            &mut store,
            &snap_wide,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        assert_eq!(out_rec.primary_route, ActiveRoute::NativePreview);
        assert_eq!(out_rec.primary.checksum, out_wide.primary.checksum);

        // Repeated switches on/off + resize back to 64x64 without accumulating resources.
        router.set_primary_render_size(64, 64);
        let base_counts = router.live_resource_counts();
        for i in 0..6 {
            router.set_preview_enabled(i % 2 == 1);
            let out = router.present_frame(
                &mut store,
                &snap0,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                &existing_top,
                &existing_bot,
            );
            if i % 2 == 1 {
                assert_eq!(out.primary_route, ActiveRoute::NativePreview);
                assert_eq!(out.primary.checksum, baseline_checksum);
            } else {
                assert_eq!(out.primary_route, ActiveRoute::Existing);
            }
        }
        assert_eq!(router.live_resource_counts(), base_counts);

        // Full generation teardown leaves zero live meshes, textures, or descriptor sets.
        store.retire_generation(gen1, router.last_fence());
        let reclaimed = router.reclaim_retired(&mut store);
        assert_eq!(reclaimed, 2);
        let after = router.live_resource_counts();
        assert_eq!(after.meshes, 0);
        assert_eq!(after.textures, 0);
        assert_eq!(after.descriptors, 0);
        assert_eq!(store.pending_retirement_count(), 0);
    }

    fn make_synthetic_scene_with_shot(
        store: &mut ResourceStore,
        gen: SceneGeneration,
        battle: Battle,
        tick: u64,
        aspect: f32,
        color: [f32; 4],
        asset_id: u64,
    ) -> SceneSnapshot {
        let mesh_key = MeshKey {
            asset: AssetKey(asset_id),
            part: MeshPart(0),
        };
        let tex_key = TextureKey(asset_id);
        let mat_key = MaterialKey(asset_id);
        if store.mesh(mesh_key).is_none() {
            let quad = MeshGeometry::new(MeshGeometryDesc {
                key: mesh_key,
                version: ResourceVersion(0),
                coordinate_space: CoordinateSpace::World,
                topology: Topology::Triangles,
                positions: vec![
                    [-8.0, -6.0, -3.0],
                    [8.0, -6.0, -3.0],
                    [8.0, 6.0, -3.0],
                    [-8.0, 6.0, -3.0],
                ],
                normals: None,
                uv0: Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
                colors: None,
                skin_weights: None,
                indices: vec![0, 1, 2, 0, 2, 3],
            })
            .unwrap();
            store.upsert_mesh(gen, quad, GpuFenceToken(0));
        }
        if store.texture(tex_key).is_none() {
            let tex = TextureResource::new(
                tex_key,
                ResourceVersion(0),
                2,
                2,
                TextureFormat::Rgba8Unorm,
                vec![vec![255; 16]],
            )
            .unwrap();
            store.upsert_texture(gen, tex, GpuFenceToken(0));
        }
        let mat = MaterialResource::new(
            mat_key,
            ResourceVersion(0),
            color,
            Some(tex_key),
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        store.upsert_material(gen, mat, GpuFenceToken(0));

        let shot = Shot {
            generation: gen.0,
            battle,
        };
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
        builder
            .push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(1),
                        mesh: mesh_key,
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
                Some(store),
            )
            .unwrap();
        builder.build().unwrap()
    }

    #[test]
    fn independent_surface_failure_and_recovery_without_affecting_other_surface() {
        let mut pri_store = ResourceStore::new();
        let mut sec_store = ResourceStore::new();
        let gen = SceneGeneration(1);
        let pri_snap = make_synthetic_scene_with_shot(
            &mut pri_store,
            gen,
            Battle::Air,
            0,
            400.0 / 240.0,
            [0.0, 1.0, 0.4, 1.0],
            601,
        );
        let sec_snap = make_synthetic_scene_with_shot(
            &mut sec_store,
            gen,
            Battle::Air,
            0,
            320.0 / 240.0,
            [1.0, 0.7, 0.0, 1.0],
            602,
        );
        let pri_missing = make_missing_mesh_snapshot(gen, 1);
        let sec_missing = make_missing_mesh_snapshot(gen, 1);

        let existing_top = SurfaceFrame::synthetic(
            400,
            240,
            [20, 40, 100, 255],
            SurfaceOrigin::ExistingPrimary,
            0xA01,
        );
        let existing_bot = SurfaceFrame::synthetic(
            320,
            240,
            [100, 40, 20, 255],
            SurfaceOrigin::ExistingSecondary,
            0xB02,
        );

        let mut router = PresentationRouter::new(
            Ok(MockPreviewRenderer::new(400, 240)),
            (800, 960),
            (400, 240),
        );
        router.set_secondary_renderer(Ok(MockPreviewRenderer::new(320, 240)), (320, 240));
        router.set_dual_screen_mode(true);
        router.set_preview_enabled(true);
        router.set_secondary_preview_enabled(true);

        // 1. Both surfaces render natively.
        let both_ok = router.present_dual_frame(
            &mut pri_store,
            &pri_snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_snap,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(both_ok.primary_route, ActiveRoute::NativePreview);
        assert_eq!(both_ok.secondary_route, Some(ActiveRoute::NativePreview));
        assert_eq!(both_ok.fallback_reason, None);
        assert_eq!(both_ok.secondary_fallback_reason, None);
        let sec_native_checksum = both_ok.secondary.as_ref().unwrap().checksum;
        let pri_native_checksum = both_ok.primary.checksum;

        // 2. Primary fails (missing resources); secondary stays NativePreview.
        let pri_fails = router.present_dual_frame(
            &mut pri_store,
            &pri_missing,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_snap,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(pri_fails.primary_route, ActiveRoute::Existing);
        assert!(matches!(
            pri_fails.fallback_reason,
            Some(FallbackReason::MissingResources(_))
        ));
        assert_eq!(pri_fails.primary.checksum, existing_top.checksum);
        assert_eq!(pri_fails.secondary_route, Some(ActiveRoute::NativePreview));
        assert_eq!(pri_fails.secondary_fallback_reason, None);
        assert_eq!(
            pri_fails.secondary.as_ref().unwrap().checksum,
            sec_native_checksum
        );

        // 3. Primary recovers while secondary fails (missing resources); primary stays NativePreview.
        let sec_fails = router.present_dual_frame(
            &mut pri_store,
            &pri_snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_missing,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(sec_fails.primary_route, ActiveRoute::NativePreview);
        assert_eq!(sec_fails.fallback_reason, None);
        assert_eq!(sec_fails.primary.checksum, pri_native_checksum);
        assert_eq!(sec_fails.secondary_route, Some(ActiveRoute::Existing));
        assert!(matches!(
            sec_fails.secondary_fallback_reason,
            Some(FallbackReason::MissingResources(_))
        ));
        assert_eq!(
            sec_fails.secondary.as_ref().unwrap().checksum,
            existing_bot.checksum
        );

        // 4. Secondary resize failure falls back secondary only; primary stays NativePreview.
        router.secondary_renderer_mut().unwrap().fail_next_resize = true;
        router.set_secondary_render_size(640, 480);
        let sec_resize_fail = router.present_dual_frame(
            &mut pri_store,
            &pri_snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_snap,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(sec_resize_fail.primary_route, ActiveRoute::NativePreview);
        assert_eq!(sec_resize_fail.secondary_route, Some(ActiveRoute::Existing));
        assert!(matches!(
            sec_resize_fail.secondary_fallback_reason,
            Some(FallbackReason::ResizeFailed(_))
        ));

        // 5. Both fail simultaneously via forced errors, then both recover on the next frame.
        router.force_next_error(Some("top fault"));
        router.force_next_secondary_error(Some("bottom fault"));
        let both_fail = router.present_dual_frame(
            &mut pri_store,
            &pri_snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_snap,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(both_fail.primary_route, ActiveRoute::Existing);
        assert_eq!(both_fail.secondary_route, Some(ActiveRoute::Existing));
        assert_eq!(
            both_fail.fallback_reason,
            Some(FallbackReason::ForcedError("top fault".to_owned()))
        );
        assert_eq!(
            both_fail.secondary_fallback_reason,
            Some(FallbackReason::ForcedError("bottom fault".to_owned()))
        );

        let recovered = router.present_dual_frame(
            &mut pri_store,
            &pri_snap,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_snap,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(recovered.primary_route, ActiveRoute::NativePreview);
        assert_eq!(recovered.secondary_route, Some(ActiveRoute::NativePreview));
        assert_eq!(
            (
                recovered.secondary.as_ref().unwrap().width,
                recovered.secondary.as_ref().unwrap().height
            ),
            (640, 480)
        );
    }

    #[test]
    fn held_image_never_crosses_scene_change_shot_eye_or_reload_on_either_surface() {
        let mut pri_store = ResourceStore::new();
        let mut sec_store = ResourceStore::new();
        let gen1 = SceneGeneration(1);
        let gen2 = SceneGeneration(2);

        let pri_air = make_synthetic_scene_with_shot(
            &mut pri_store,
            gen1,
            Battle::Air,
            0,
            400.0 / 240.0,
            [0.0, 1.0, 0.5, 1.0],
            701,
        );
        let sec_air = make_synthetic_scene_with_shot(
            &mut sec_store,
            gen1,
            Battle::Air,
            0,
            320.0 / 240.0,
            [1.0, 0.5, 0.0, 1.0],
            702,
        );
        let pri_land = make_synthetic_scene_with_shot(
            &mut pri_store,
            gen1,
            Battle::Land,
            1,
            400.0 / 240.0,
            [0.2, 0.6, 1.0, 1.0],
            701,
        );
        let sec_land = make_synthetic_scene_with_shot(
            &mut sec_store,
            gen1,
            Battle::Land,
            1,
            320.0 / 240.0,
            [0.9, 0.2, 0.8, 1.0],
            702,
        );
        let pri_reloaded = make_synthetic_scene_with_shot(
            &mut pri_store,
            gen2,
            Battle::Air,
            0,
            400.0 / 240.0,
            [0.0, 1.0, 0.5, 1.0],
            701,
        );
        let sec_reloaded = make_synthetic_scene_with_shot(
            &mut sec_store,
            gen2,
            Battle::Air,
            0,
            320.0 / 240.0,
            [1.0, 0.5, 0.0, 1.0],
            702,
        );

        let existing_top = SurfaceFrame::synthetic(
            400,
            240,
            [15, 25, 35, 255],
            SurfaceOrigin::ExistingPrimary,
            0xC01,
        );
        let existing_bot = SurfaceFrame::synthetic(
            320,
            240,
            [35, 25, 15, 255],
            SurfaceOrigin::ExistingSecondary,
            0xD02,
        );

        let mut router = PresentationRouter::new(
            Ok(MockPreviewRenderer::new(400, 240)),
            (1200, 720),
            (400, 240),
        );
        router.set_secondary_renderer(Ok(MockPreviewRenderer::new(320, 240)), (320, 240));
        router.set_layout(PresentationLayout::Corner);
        router.set_preview_enabled(true);
        router.set_secondary_preview_enabled(true);
        router.set_fallback_policy(FallbackPolicy::HoldLastComplete);

        // Prime both surfaces in Air gen1.
        let air_ok = router.present_dual_frame(
            &mut pri_store,
            &pri_air,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_air,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(air_ok.primary_route, ActiveRoute::NativePreview);
        assert_eq!(air_ok.secondary_route, Some(ActiveRoute::NativePreview));

        // Same scene/view: forced secondary error holds last secondary frame while primary stays fresh.
        router.force_next_secondary_error(Some("transient bottom fault"));
        let held_sec = router.present_dual_frame(
            &mut pri_store,
            &pri_air,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_air,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(held_sec.primary_route, ActiveRoute::NativePreview);
        assert_eq!(held_sec.secondary_route, Some(ActiveRoute::HeldLastNative));
        assert_eq!(
            held_sec.secondary.as_ref().unwrap().checksum,
            air_ok.secondary.as_ref().unwrap().checksum
        );

        // Battle/Shot change (Air -> Land) with forced errors on both: NEITHER may hold Air.
        router.force_next_error(Some("first land top frame failed"));
        router.force_next_secondary_error(Some("first land bottom frame failed"));
        let land_fail = router.present_dual_frame(
            &mut pri_store,
            &pri_land,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_land,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(land_fail.primary_route, ActiveRoute::Existing);
        assert_eq!(land_fail.primary.checksum, existing_top.checksum);
        assert_eq!(land_fail.secondary_route, Some(ActiveRoute::Existing));
        assert_eq!(
            land_fail.secondary.as_ref().unwrap().checksum,
            existing_bot.checksum
        );

        // Prime Land gen1, then reload to gen2 with forced errors on both: NEITHER may hold gen1.
        let land_ok = router.present_dual_frame(
            &mut pri_store,
            &pri_land,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_land,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(land_ok.primary_route, ActiveRoute::NativePreview);
        assert_eq!(land_ok.secondary_route, Some(ActiveRoute::NativePreview));

        router.force_next_error(Some("reload top failed"));
        router.force_next_secondary_error(Some("reload bottom failed"));
        let reload_fail = router.present_dual_frame(
            &mut pri_store,
            &pri_reloaded,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_reloaded,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(reload_fail.primary_route, ActiveRoute::Existing);
        assert_eq!(reload_fail.secondary_route, Some(ActiveRoute::Existing));

        // Prime gen2, then change Eye or ProjectionMode with forced error: MUST NOT hold old view.
        let gen2_ok = router.present_dual_frame(
            &mut pri_store,
            &pri_reloaded,
            Eye::Left,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_reloaded,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(gen2_ok.primary_route, ActiveRoute::NativePreview);
        assert_eq!(gen2_ok.secondary_route, Some(ActiveRoute::NativePreview));

        router.force_next_error(Some("eye switch failed"));
        router.force_next_secondary_error(Some("projection switch failed"));
        let view_switch = router.present_dual_frame(
            &mut pri_store,
            &pri_reloaded,
            Eye::Right,
            [0.0; 4],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_reloaded,
                eye: Eye::Left,
                clear_color: [0.0; 4],
                mode: ProjectionMode::PicaPivoted,
            }),
            &existing_bot,
        );
        assert_eq!(view_switch.primary_route, ActiveRoute::Existing);
        assert_eq!(view_switch.secondary_route, Some(ActiveRoute::Existing));
    }

    #[test]
    fn corner_hidden_layouts_resize_during_drag_focus_loss_and_hidden_release_touch() {
        let mut router = PresentationRouter::new(
            Ok(MockPreviewRenderer::new(400, 240)),
            (1200, 720),
            (400, 240),
        );
        router.set_dual_screen_mode(true);
        router.set_layout(PresentationLayout::Corner);

        // 1. Corner layout matches `kiutrace::play::Layout::Corner`:
        //    1200x720 -> Primary (0, 0, 1200, 720), Secondary (880, 480, 320, 240).
        let corner = router.placements();
        let pri = corner.primary().unwrap();
        let sec = corner.secondary().unwrap();
        assert_eq!((pri.x, pri.y, pri.width, pri.height), (0.0, 0.0, 1200.0, 720.0));
        assert_eq!((sec.x, sec.y, sec.width, sec.height), (880.0, 480.0, 320.0, 240.0));
        assert!((sec.aspect() - (320.0 / 240.0)).abs() < 1e-4);

        // Click inside the overlapping corner hits Secondary (not Primary).
        let down = router.pointer_down(1040.0, 600.0).unwrap();
        assert_eq!(down.surface, SurfaceRole::Secondary);
        assert_eq!(down.touch_xy, (160, 120));
        assert!(router.is_touch_dragging());

        // Dragging outside the corner rect clamps to [0..319] x [0..239] while held.
        let clamped = router.pointer_move(200.0, 100.0).unwrap();
        assert_eq!(clamped.surface, SurfaceRole::Secondary);
        assert_eq!(clamped.touch_xy, (0, 0));

        // 2. Switching to Hidden mid-drag immediately releases touch.
        router.set_layout(PresentationLayout::Hidden);
        assert!(router.placements().secondary().is_none());
        assert_eq!(router.active_touch(), None);
        assert!(!router.is_touch_dragging());
        assert_eq!(router.pointer_move(1040.0, 600.0), None);
        // Switching back to Corner does not resurrect the released drag.
        router.set_layout(PresentationLayout::Corner);
        assert_eq!(router.active_touch(), None);
        assert!(!router.is_touch_dragging());

        // 3. Resize during a drag immediately recomputes touch against the new rect.
        router.set_layout(PresentationLayout::Stacked);
        router.set_window_size(800, 960);
        let start = router.pointer_down(400.0, 720.0).unwrap();
        assert_eq!(start.touch_xy, (160, 120));

        // Shrink window to 1000x480 mid-drag without moving pointer (still at 400, 720):
        // Secondary rect is now (340, 240, 320, 240), so x=400 -> u=(60/320) -> 60, y=720 clamps to 239.
        router.set_window_size(1000, 480);
        let resized_touch = router.active_touch().expect("touch remains active after non-zero resize");
        assert_eq!(resized_touch.surface, SurfaceRole::Secondary);
        assert_eq!(resized_touch.touch_xy, (60, 239));

        // Minimize window to (0, 0) mid-drag -> releases touch immediately.
        router.set_window_size(0, 0);
        assert!(router.placements().primary().is_none());
        assert!(router.placements().secondary().is_none());
        assert_eq!(router.active_touch(), None);
        assert!(!router.is_touch_dragging());

        // Restoring window size does not resurrect the dropped drag.
        router.set_window_size(800, 960);
        assert_eq!(router.active_touch(), None);

        // 4. Focus loss immediately releases touch and blocks new presses until refocused.
        let down2 = router.pointer_down(400.0, 720.0).unwrap();
        assert_eq!(down2.touch_xy, (160, 120));
        router.set_focused(false);
        assert_eq!(router.active_touch(), None);
        assert!(!router.is_touch_dragging());
        assert_eq!(router.pointer_move(410.0, 720.0), None);
        assert_eq!(router.pointer_down(400.0, 720.0), None);

        // Regaining focus does not resume the old drag; a fresh pointer_down works.
        router.set_focused(true);
        assert_eq!(router.active_touch(), None);
        let down3 = router.pointer_down(400.0, 720.0).unwrap();
        assert_eq!(down3.touch_xy, (160, 120));
        router.pointer_up();
        assert_eq!(router.active_touch(), None);
    }

    #[test]
    fn vulkan_dual_surface_independent_failure_corner_hidden_and_reload() {
        let Some(pri_vk) = crate::tests::open_test_renderer(64, 64) else {
            return;
        };
        let Some(sec_vk) = crate::tests::open_test_renderer(64, 48) else {
            return;
        };

        let mut pri_store = ResourceStore::new();
        let mut sec_store = ResourceStore::new();
        let gen1 = SceneGeneration(1);
        let gen2 = SceneGeneration(2);

        let pri_snap1 = make_synthetic_scene_with_shot(
            &mut pri_store,
            gen1,
            Battle::Air,
            0,
            1.0,
            [0.0, 1.0, 0.25, 1.0],
            801,
        );
        let sec_snap1 = make_synthetic_scene_with_shot(
            &mut sec_store,
            gen1,
            Battle::Air,
            0,
            64.0 / 48.0,
            [1.0, 0.75, 0.0, 1.0],
            802,
        );
        let pri_snap2 = make_synthetic_scene_with_shot(
            &mut pri_store,
            gen2,
            Battle::Land,
            0,
            1.0,
            [0.2, 0.5, 1.0, 1.0],
            803,
        );
        let sec_snap2 = make_synthetic_scene_with_shot(
            &mut sec_store,
            gen2,
            Battle::Land,
            0,
            64.0 / 48.0,
            [0.9, 0.2, 0.5, 1.0],
            804,
        );
        let pri_missing = make_missing_mesh_snapshot(gen1, 1);
        let sec_missing = make_missing_mesh_snapshot(gen1, 1);

        let existing_top = SurfaceFrame::synthetic(
            64,
            64,
            [20, 20, 200, 255],
            SurfaceOrigin::ExistingPrimary,
            0xF01,
        );
        let existing_bot = SurfaceFrame::synthetic(
            64,
            48,
            [200, 40, 20, 255],
            SurfaceOrigin::ExistingSecondary,
            0xF02,
        );

        let mut router = PresentationRouter::new(Ok(pri_vk), (1200, 720), (64, 64));
        router.set_secondary_renderer(Ok(sec_vk), (64, 48));
        router.set_dual_screen_mode(true);
        router.set_layout(PresentationLayout::Corner);
        router.set_preview_enabled(true);
        router.set_secondary_preview_enabled(true);
        router.set_fallback_policy(FallbackPolicy::HoldLastComplete);

        // Both surfaces render natively on real Vulkan in Corner layout.
        let both = router.present_dual_frame(
            &mut pri_store,
            &pri_snap1,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_snap1,
                eye: Eye::Left,
                clear_color: [0.0, 0.0, 0.0, 1.0],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(both.primary_route, ActiveRoute::NativePreview);
        assert_eq!(both.secondary_route, Some(ActiveRoute::NativePreview));
        assert_eq!(both.primary.pixel(32, 32), [0, 255, 64, 255]);
        assert_eq!(
            both.secondary.as_ref().unwrap().pixel(32, 24),
            [255, 191, 0, 255]
        );

        // Primary fails (missing resource) -> holds primary within same scene; secondary stays NativePreview.
        let pri_err = router.present_dual_frame(
            &mut pri_store,
            &pri_missing,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_snap1,
                eye: Eye::Left,
                clear_color: [0.0, 0.0, 0.0, 1.0],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(pri_err.primary_route, ActiveRoute::HeldLastNative);
        assert_eq!(pri_err.secondary_route, Some(ActiveRoute::NativePreview));

        // Secondary fails (missing resource) -> holds secondary within same scene; primary recovers.
        let sec_err = router.present_dual_frame(
            &mut pri_store,
            &pri_snap1,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_missing,
                eye: Eye::Left,
                clear_color: [0.0, 0.0, 0.0, 1.0],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(sec_err.primary_route, ActiveRoute::NativePreview);
        assert_eq!(sec_err.secondary_route, Some(ActiveRoute::HeldLastNative));

        // Scene reload (gen1 -> gen2, Air -> Land) with forced error on both:
        // held images MUST NOT cross the scene change on either surface.
        router.force_next_error(Some("gen2 top fault"));
        router.force_next_secondary_error(Some("gen2 bottom fault"));
        let reload_err = router.present_dual_frame(
            &mut pri_store,
            &pri_snap2,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_snap2,
                eye: Eye::Left,
                clear_color: [0.0, 0.0, 0.0, 1.0],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(reload_err.primary_route, ActiveRoute::Existing);
        assert_eq!(reload_err.secondary_route, Some(ActiveRoute::Existing));

        // Next valid frame renders gen2 natively on both surfaces.
        let gen2_ok = router.present_dual_frame(
            &mut pri_store,
            &pri_snap2,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_snap2,
                eye: Eye::Left,
                clear_color: [0.0, 0.0, 0.0, 1.0],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(gen2_ok.primary_route, ActiveRoute::NativePreview);
        assert_eq!(gen2_ok.secondary_route, Some(ActiveRoute::NativePreview));

        // Touch drag in Corner, then hide bottom screen -> releases touch and drops secondary output.
        assert!(router.pointer_down(1040.0, 600.0).is_some());
        router.set_layout(PresentationLayout::Hidden);
        assert_eq!(router.active_touch(), None);
        let hidden = router.present_dual_frame(
            &mut pri_store,
            &pri_snap2,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            Some(SecondaryPreviewInput {
                store: &mut sec_store,
                snapshot: &sec_snap2,
                eye: Eye::Left,
                clear_color: [0.0, 0.0, 0.0, 1.0],
                mode: ProjectionMode::VulkanStandard,
            }),
            &existing_bot,
        );
        assert_eq!(hidden.primary_route, ActiveRoute::NativePreview);
        assert_eq!(hidden.secondary_route, None);
        assert!(hidden.secondary.is_none());

        // Full teardown of both generations on both Vulkan renderers leaves zero leaked resources.
        pri_store.retire_generation(gen1, router.last_fence());
        pri_store.retire_generation(gen2, router.last_fence());
        sec_store.retire_generation(gen1, router.secondary_last_fence());
        sec_store.retire_generation(gen2, router.secondary_last_fence());
        let pri_reclaimed = router.reclaim_retired(&mut pri_store);
        let sec_reclaimed = router.reclaim_secondary_retired(&mut sec_store);
        assert_eq!(pri_reclaimed, 4);
        assert_eq!(sec_reclaimed, 4);
        let pri_after = router.live_resource_counts();
        let sec_after = router.secondary_live_resource_counts();
        assert_eq!((pri_after.meshes, pri_after.textures, pri_after.descriptors), (0, 0, 0));
        assert_eq!((sec_after.meshes, sec_after.textures, sec_after.descriptors), (0, 0, 0));
        assert_eq!(pri_store.pending_retirement_count(), 0);
        assert_eq!(sec_store.pending_retirement_count(), 0);
    }

    /// Builds a synthetic scene that intentionally reuses the same `AssetKey`, `MeshKey`,
    /// `TextureKey`, `MaterialKey`, and `InstanceId` across generations with distinct
    /// `ResourceVersion`, distinct mesh depth, and distinct texture texels (with neutral
    /// white material tint so any stale GPU texture or descriptor set fails pixel checks).
    #[allow(clippy::too_many_arguments)]
    fn make_reused_id_scene(
        store: &mut ResourceStore,
        gen: SceneGeneration,
        version: ResourceVersion,
        battle: Battle,
        tick: u64,
        aspect: f32,
        color: [f32; 4],
        shared_id: u64,
        fence: GpuFenceToken,
    ) -> SceneSnapshot {
        let mesh_key = MeshKey {
            asset: AssetKey(shared_id),
            part: MeshPart(0),
        };
        let tex_key = TextureKey(shared_id);
        let mat_key = MaterialKey(shared_id);
        let z = -3.0 + (version.0 as f32) * 0.25;

        let quad = MeshGeometry::new(MeshGeometryDesc {
            key: mesh_key,
            version,
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-8.0, -6.0, z],
                [8.0, -6.0, z],
                [8.0, 6.0, z],
                [-8.0, 6.0, z],
            ],
            normals: None,
            uv0: Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .unwrap();
        store.upsert_mesh(gen, quad, fence);

        let texel = [
            (color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            255,
        ];
        let tex = TextureResource::new(
            tex_key,
            version,
            2,
            2,
            TextureFormat::Rgba8Unorm,
            vec![texel.repeat(4)],
        )
        .unwrap();
        store.upsert_texture(gen, tex, fence);

        let mat = MaterialResource::new(
            mat_key,
            version,
            [1.0, 1.0, 1.0, 1.0],
            Some(tex_key),
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        store.upsert_material(gen, mat, fence);

        let shot = Shot {
            generation: gen.0,
            battle,
        };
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
        builder
            .push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(shared_id),
                        mesh: mesh_key,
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
                Some(store),
            )
            .unwrap();
        builder.build().unwrap()
    }

    #[test]
    fn repeated_reload_dual_surface_policy_reused_ids_markers_and_touch_restoration() {
        let mut pri_store = ResourceStore::new();
        let mut sec_store = ResourceStore::new();
        let mut router = PresentationRouter::new(
            Ok(MockPreviewRenderer::new(400, 240)),
            (800, 960),
            (400, 240),
        );
        router.set_secondary_renderer(Ok(MockPreviewRenderer::new(320, 240)), (320, 240));
        router.set_single_screen_transforms(vec![ScreenTransformPlacement {
            from: [0.0, 0.0, 160.0, 120.0],
            to: [200.0, 120.0, 160.0, 120.0],
        }]);
        router.set_dual_screen_mode(true);
        router.set_preview_enabled(true);
        router.set_secondary_preview_enabled(true);

        const SHARED_PRI_ID: u64 = 9001;
        const SHARED_SEC_ID: u64 = 9002;
        let cycles = [
            (
                SceneGeneration(1),
                Battle::Air,
                [0.0, 1.0, 0.25, 1.0],
                [1.0, 0.75, 0.0, 1.0],
                (400u32, 240u32),
                (320u32, 240u32),
                (800u32, 960u32),
                PresentationLayout::Stacked,
                0x1101u64,
                0x2101u64,
            ),
            (
                SceneGeneration(2),
                Battle::Land,
                [0.0, 0.75, 1.0, 1.0],
                [1.0, 0.25, 0.75, 1.0],
                (480u32, 288u32),
                (384u32, 288u32),
                (1200u32, 720u32),
                PresentationLayout::Corner,
                0x1202u64,
                0x2202u64,
            ),
            (
                SceneGeneration(3),
                Battle::Air,
                [1.0, 1.0, 0.0, 1.0],
                [0.25, 0.5, 1.0, 1.0],
                (400u32, 240u32),
                (320u32, 240u32),
                (1440u32, 480u32),
                PresentationLayout::SideBySide,
                0x1303u64,
                0x2303u64,
            ),
        ];

        let mut seen_pri_checksums: BTreeSet<u64> = BTreeSet::new();
        let mut seen_sec_checksums: BTreeSet<u64> = BTreeSet::new();
        let mut base_pri_caches: Option<(usize, usize)> = None;
        let mut base_sec_caches: Option<(usize, usize)> = None;

        for (
            idx,
            &(gen, battle, pri_color, sec_color, pri_sz, sec_sz, win_sz, layout, pri_mk, sec_mk),
        ) in cycles.iter().enumerate()
        {
            let version = ResourceVersion(idx as u64);
            router.set_dual_screen_mode(true);
            router.set_layout(layout);
            router.set_window_size(win_sz.0, win_sz.1);
            router.set_primary_render_size(pri_sz.0, pri_sz.1);
            router.set_secondary_render_size(sec_sz.0, sec_sz.1);
            router.set_preview_enabled(true);
            router.set_secondary_preview_enabled(true);

            let pri_snap = make_reused_id_scene(
                &mut pri_store,
                gen,
                version,
                battle,
                (idx as u64) * 10,
                pri_sz.0 as f32 / pri_sz.1 as f32,
                pri_color,
                SHARED_PRI_ID,
                router.last_fence(),
            );
            let sec_snap = make_reused_id_scene(
                &mut sec_store,
                gen,
                version,
                battle,
                (idx as u64) * 10,
                sec_sz.0 as f32 / sec_sz.1 as f32,
                sec_color,
                SHARED_SEC_ID,
                router.secondary_last_fence(),
            );
            let pri_missing = make_missing_mesh_snapshot(gen, (idx as u64) * 10 + 1);
            let sec_missing = make_missing_mesh_snapshot(gen, (idx as u64) * 10 + 1);

            let existing_top = SurfaceFrame::synthetic(
                pri_sz.0,
                pri_sz.1,
                [20, 30, 60, 255],
                SurfaceOrigin::ExistingPrimary,
                pri_mk,
            );
            let existing_bot = SurfaceFrame::synthetic(
                sec_sz.0,
                sec_sz.1,
                [60, 30, 20, 255],
                SurfaceOrigin::ExistingSecondary,
                sec_mk,
            );

            // On reloads (idx > 0), forced error on frame 0 under HoldLastComplete must NEVER
            // display the previous generation on either surface.
            if idx > 0 {
                router.set_fallback_policy(FallbackPolicy::HoldLastComplete);
                router.force_next_error(Some("reload frame 0 primary fault"));
                router.force_next_secondary_error(Some("reload frame 0 secondary fault"));
                let guard = router.present_dual_frame(
                    &mut pri_store,
                    &pri_snap,
                    Eye::Left,
                    [0.0; 4],
                    ProjectionMode::VulkanStandard,
                    &existing_top,
                    Some(SecondaryPreviewInput {
                        store: &mut sec_store,
                        snapshot: &sec_snap,
                        eye: Eye::Left,
                        clear_color: [0.0; 4],
                        mode: ProjectionMode::VulkanStandard,
                    }),
                    &existing_bot,
                );
                assert_eq!(guard.primary_route, ActiveRoute::Existing);
                assert_eq!(guard.secondary_route, Some(ActiveRoute::Existing));
                assert_eq!(guard.primary.marker, pri_mk);
                assert_eq!(guard.secondary.as_ref().unwrap().marker, sec_mk);
                assert!(!seen_pri_checksums.contains(&guard.primary.checksum));
                assert!(
                    !seen_sec_checksums.contains(&guard.secondary.as_ref().unwrap().checksum)
                );
            }

            // 1. Valid native dual render for this generation; must differ from all prior generations.
            router.set_fallback_policy(FallbackPolicy::PresentExisting);
            let ok = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0; 4],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0; 4],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(ok.primary_route, ActiveRoute::NativePreview);
            assert_eq!(ok.secondary_route, Some(ActiveRoute::NativePreview));
            assert_eq!((ok.primary.width, ok.primary.height), pri_sz);
            let sec_frame = ok.secondary.as_ref().unwrap();
            assert_eq!((sec_frame.width, sec_frame.height), sec_sz);
            assert!(
                seen_pri_checksums.insert(ok.primary.checksum),
                "cycle {idx} primary reused a previous generation checksum"
            );
            assert!(
                seen_sec_checksums.insert(sec_frame.checksum),
                "cycle {idx} secondary reused a previous generation checksum"
            );
            let pri_ok_checksum = ok.primary.checksum;
            let sec_ok_checksum = sec_frame.checksum;

            // 2. Independent primary failure; secondary stays NativePreview.
            let pri_fail = router.present_dual_frame(
                &mut pri_store,
                &pri_missing,
                Eye::Left,
                [0.0; 4],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0; 4],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(pri_fail.primary_route, ActiveRoute::Existing);
            assert_eq!(pri_fail.primary.marker, pri_mk);
            assert_eq!(pri_fail.secondary_route, Some(ActiveRoute::NativePreview));
            assert_eq!(
                pri_fail.secondary.as_ref().unwrap().checksum,
                sec_ok_checksum
            );

            // 3. Independent secondary failure; primary stays NativePreview.
            let sec_fail = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0; 4],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_missing,
                    eye: Eye::Left,
                    clear_color: [0.0; 4],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(sec_fail.primary_route, ActiveRoute::NativePreview);
            assert_eq!(sec_fail.primary.checksum, pri_ok_checksum);
            assert_eq!(sec_fail.secondary_route, Some(ActiveRoute::Existing));
            assert_eq!(sec_fail.secondary.as_ref().unwrap().marker, sec_mk);

            // 4. Simultaneous failure and recovery.
            router.force_next_error(Some("simultaneous top"));
            router.force_next_secondary_error(Some("simultaneous bottom"));
            let both_fail = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0; 4],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0; 4],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(both_fail.primary_route, ActiveRoute::Existing);
            assert_eq!(both_fail.secondary_route, Some(ActiveRoute::Existing));

            let recovered = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0; 4],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0; 4],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(recovered.primary_route, ActiveRoute::NativePreview);
            assert_eq!(recovered.secondary_route, Some(ActiveRoute::NativePreview));
            assert_eq!(recovered.primary.checksum, pri_ok_checksum);
            assert_eq!(
                recovered.secondary.as_ref().unwrap().checksum,
                sec_ok_checksum
            );

            // 5. Switching preview off returns existing outputs and preserves touch mapping
            //    in both Dual Screen Mode and Single-Screen Transform Mode.
            router.set_preview_enabled(false);
            router.set_secondary_preview_enabled(false);
            let off_dual = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0; 4],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0; 4],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(off_dual.primary_route, ActiveRoute::Existing);
            assert_eq!(off_dual.secondary_route, Some(ActiveRoute::Existing));
            assert_eq!(off_dual.primary.marker, pri_mk);
            assert_eq!(off_dual.secondary.as_ref().unwrap().marker, sec_mk);
            let sec_rect = off_dual.placements.secondary().unwrap();
            let sec_center = off_dual
                .placements
                .hit_test_touch(
                    sec_rect.x + sec_rect.width * 0.5,
                    sec_rect.y + sec_rect.height * 0.5,
                )
                .unwrap();
            assert_eq!(sec_center.surface, SurfaceRole::Secondary);
            assert_eq!(sec_center.touch_xy, (160, 120));

            router.set_dual_screen_mode(false);
            router.set_window_size(800, 480);
            let off_single = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0; 4],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0; 4],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(off_single.primary_route, ActiveRoute::Existing);
            assert!(off_single.secondary.is_none());
            let single_hit = off_single.placements.hit_test_touch(560.0, 360.0).unwrap();
            assert_eq!(single_hit.surface, SurfaceRole::Primary);
            assert_eq!(single_hit.touch_xy, (80, 60));

            // 6. Retire generation after fence completion and verify scene resources drop to 0
            //    while persistent pipeline/sampler caches stay bounded.
            pri_store.retire_generation(gen, router.last_fence());
            sec_store.retire_generation(gen, router.secondary_last_fence());
            let pri_reclaimed = router.reclaim_retired(&mut pri_store);
            let sec_reclaimed = router.reclaim_secondary_retired(&mut sec_store);
            assert_eq!(pri_reclaimed, 2);
            assert_eq!(sec_reclaimed, 2);
            let pri_live = router.live_resource_counts();
            let sec_live = router.secondary_live_resource_counts();
            assert_eq!((pri_live.meshes, pri_live.textures, pri_live.descriptors), (0, 0, 0));
            assert_eq!((sec_live.meshes, sec_live.textures, sec_live.descriptors), (0, 0, 0));
            assert_eq!(pri_store.pending_retirement_count(), 0);
            assert_eq!(sec_store.pending_retirement_count(), 0);
            match base_pri_caches {
                None => base_pri_caches = Some((pri_live.pipelines, pri_live.samplers)),
                Some(expected) => assert_eq!((pri_live.pipelines, pri_live.samplers), expected),
            }
            match base_sec_caches {
                None => base_sec_caches = Some((sec_live.pipelines, sec_live.samplers)),
                Some(expected) => assert_eq!((sec_live.pipelines, sec_live.samplers), expected),
            }
        }
    }

    #[test]
    fn vulkan_repeated_reload_dual_surface_reused_ids_and_gpu_cleanup() {
        let Some(pri_vk) = crate::tests::open_test_renderer(64, 64) else {
            return;
        };
        let Some(sec_vk) = crate::tests::open_test_renderer(64, 48) else {
            return;
        };

        let mut pri_store = ResourceStore::new();
        let mut sec_store = ResourceStore::new();
        let mut router = PresentationRouter::new(Ok(pri_vk), (800, 960), (64, 64));
        router.set_secondary_renderer(Ok(sec_vk), (64, 48));
        router.set_single_screen_transforms(vec![ScreenTransformPlacement {
            from: [0.0, 0.0, 160.0, 120.0],
            to: [200.0, 120.0, 160.0, 120.0],
        }]);

        const SHARED_PRI_ID: u64 = 9501;
        const SHARED_SEC_ID: u64 = 9502;
        let cycles = [
            (
                SceneGeneration(1),
                Battle::Air,
                [0.0, 1.0, 0.25, 1.0],
                [0u8, 255, 64, 255],
                [1.0, 0.75, 0.0, 1.0],
                [255u8, 191, 0, 255],
                (64u32, 64u32),
                (64u32, 48u32),
                (800u32, 960u32),
                PresentationLayout::Stacked,
                0x3101u64,
                0x4101u64,
            ),
            (
                SceneGeneration(2),
                Battle::Land,
                [0.0, 0.5, 1.0, 1.0],
                [0u8, 128, 255, 255],
                [1.0, 0.0, 0.5, 1.0],
                [255u8, 0, 128, 255],
                (96u32, 64u32),
                (80u32, 60u32),
                (1200u32, 720u32),
                PresentationLayout::Corner,
                0x3202u64,
                0x4202u64,
            ),
            (
                SceneGeneration(3),
                Battle::Air,
                [1.0, 1.0, 0.0, 1.0],
                [255u8, 255, 0, 255],
                [0.25, 1.0, 1.0, 1.0],
                [64u8, 255, 255, 255],
                (64u32, 64u32),
                (64u32, 48u32),
                (1440u32, 480u32),
                PresentationLayout::SideBySide,
                0x3303u64,
                0x4303u64,
            ),
        ];

        let mut seen_pri_checksums: BTreeSet<u64> = BTreeSet::new();
        let mut seen_sec_checksums: BTreeSet<u64> = BTreeSet::new();
        let mut base_pri_caches: Option<(usize, usize)> = None;
        let mut base_sec_caches: Option<(usize, usize)> = None;

        for (
            idx,
            &(
                gen,
                battle,
                pri_color,
                pri_expected_px,
                sec_color,
                sec_expected_px,
                pri_sz,
                sec_sz,
                win_sz,
                layout,
                pri_mk,
                sec_mk,
            ),
        ) in cycles.iter().enumerate()
        {
            let version = ResourceVersion(idx as u64);
            router.set_dual_screen_mode(true);
            router.set_layout(layout);
            router.set_window_size(win_sz.0, win_sz.1);
            router.set_primary_render_size(pri_sz.0, pri_sz.1);
            router.set_secondary_render_size(sec_sz.0, sec_sz.1);
            router.set_preview_enabled(true);
            router.set_secondary_preview_enabled(true);

            let pri_snap = make_reused_id_scene(
                &mut pri_store,
                gen,
                version,
                battle,
                (idx as u64) * 10,
                pri_sz.0 as f32 / pri_sz.1 as f32,
                pri_color,
                SHARED_PRI_ID,
                router.last_fence(),
            );
            let sec_snap = make_reused_id_scene(
                &mut sec_store,
                gen,
                version,
                battle,
                (idx as u64) * 10,
                sec_sz.0 as f32 / sec_sz.1 as f32,
                sec_color,
                SHARED_SEC_ID,
                router.secondary_last_fence(),
            );
            let pri_missing = make_missing_mesh_snapshot(gen, (idx as u64) * 10 + 1);
            let sec_missing = make_missing_mesh_snapshot(gen, (idx as u64) * 10 + 1);

            let existing_top = SurfaceFrame::synthetic(
                pri_sz.0,
                pri_sz.1,
                [25, 25, 180, 255],
                SurfaceOrigin::ExistingPrimary,
                pri_mk,
            );
            let existing_bot = SurfaceFrame::synthetic(
                sec_sz.0,
                sec_sz.1,
                [180, 25, 25, 255],
                SurfaceOrigin::ExistingSecondary,
                sec_mk,
            );

            // Reload frame 0 with HoldLastComplete + forced fault: neither surface may bleed old gen.
            if idx > 0 {
                router.set_fallback_policy(FallbackPolicy::HoldLastComplete);
                router.force_next_error(Some("vk reload frame 0 primary fault"));
                router.force_next_secondary_error(Some("vk reload frame 0 secondary fault"));
                let guard = router.present_dual_frame(
                    &mut pri_store,
                    &pri_snap,
                    Eye::Left,
                    [0.0, 0.0, 0.0, 1.0],
                    ProjectionMode::VulkanStandard,
                    &existing_top,
                    Some(SecondaryPreviewInput {
                        store: &mut sec_store,
                        snapshot: &sec_snap,
                        eye: Eye::Left,
                        clear_color: [0.0, 0.0, 0.0, 1.0],
                        mode: ProjectionMode::VulkanStandard,
                    }),
                    &existing_bot,
                );
                assert_eq!(guard.primary_route, ActiveRoute::Existing);
                assert_eq!(guard.secondary_route, Some(ActiveRoute::Existing));
                assert_eq!(guard.primary.marker, pri_mk);
                assert_eq!(guard.secondary.as_ref().unwrap().marker, sec_mk);
            }

            // Render both natively on Vulkan and assert exact center pixel color (proves reused IDs uploaded fresh).
            router.set_fallback_policy(FallbackPolicy::PresentExisting);
            let ok = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0, 0.0, 0.0, 1.0],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(ok.primary_route, ActiveRoute::NativePreview);
            assert_eq!(ok.secondary_route, Some(ActiveRoute::NativePreview));
            assert_eq!(ok.primary.pixel(pri_sz.0 / 2, pri_sz.1 / 2), pri_expected_px);
            let sec_frame = ok.secondary.as_ref().unwrap();
            assert_eq!(sec_frame.pixel(sec_sz.0 / 2, sec_sz.1 / 2), sec_expected_px);
            assert!(seen_pri_checksums.insert(ok.primary.checksum));
            assert!(seen_sec_checksums.insert(sec_frame.checksum));
            let pri_ok_checksum = ok.primary.checksum;
            let sec_ok_checksum = sec_frame.checksum;

            // Independent primary failure -> secondary stays native.
            let pri_fail = router.present_dual_frame(
                &mut pri_store,
                &pri_missing,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0, 0.0, 0.0, 1.0],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(pri_fail.primary_route, ActiveRoute::Existing);
            assert_eq!(pri_fail.secondary_route, Some(ActiveRoute::NativePreview));
            assert_eq!(
                pri_fail.secondary.as_ref().unwrap().checksum,
                sec_ok_checksum
            );

            // Independent secondary failure -> primary stays native.
            let sec_fail = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_missing,
                    eye: Eye::Left,
                    clear_color: [0.0, 0.0, 0.0, 1.0],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(sec_fail.primary_route, ActiveRoute::NativePreview);
            assert_eq!(sec_fail.primary.checksum, pri_ok_checksum);
            assert_eq!(sec_fail.secondary_route, Some(ActiveRoute::Existing));

            // Simultaneous failure and recovery.
            router.force_next_error(Some("vk both top"));
            router.force_next_secondary_error(Some("vk both bottom"));
            let both_fail = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0, 0.0, 0.0, 1.0],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(both_fail.primary_route, ActiveRoute::Existing);
            assert_eq!(both_fail.secondary_route, Some(ActiveRoute::Existing));

            let recovered = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0, 0.0, 0.0, 1.0],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(recovered.primary_route, ActiveRoute::NativePreview);
            assert_eq!(recovered.secondary_route, Some(ActiveRoute::NativePreview));
            assert_eq!(recovered.primary.checksum, pri_ok_checksum);
            assert_eq!(
                recovered.secondary.as_ref().unwrap().checksum,
                sec_ok_checksum
            );

            // Switch preview off -> existing outputs & touch mapping intact.
            router.set_preview_enabled(false);
            router.set_secondary_preview_enabled(false);
            let off_dual = router.present_dual_frame(
                &mut pri_store,
                &pri_snap,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                &existing_top,
                Some(SecondaryPreviewInput {
                    store: &mut sec_store,
                    snapshot: &sec_snap,
                    eye: Eye::Left,
                    clear_color: [0.0, 0.0, 0.0, 1.0],
                    mode: ProjectionMode::VulkanStandard,
                }),
                &existing_bot,
            );
            assert_eq!(off_dual.primary_route, ActiveRoute::Existing);
            assert_eq!(off_dual.secondary_route, Some(ActiveRoute::Existing));
            assert_eq!(off_dual.primary.marker, pri_mk);
            assert_eq!(off_dual.secondary.as_ref().unwrap().marker, sec_mk);
            let sec_rect = off_dual.placements.secondary().unwrap();
            assert_eq!(
                off_dual
                    .placements
                    .hit_test_touch(
                        sec_rect.x + sec_rect.width * 0.5,
                        sec_rect.y + sec_rect.height * 0.5,
                    )
                    .map(|h| (h.surface, h.touch_xy)),
                Some((SurfaceRole::Secondary, (160, 120)))
            );

            // Fence-completed retirement & reclamation: scene resources -> 0, persistent caches stable.
            pri_store.retire_generation(gen, router.last_fence());
            sec_store.retire_generation(gen, router.secondary_last_fence());
            assert_eq!(router.reclaim_retired(&mut pri_store), 2);
            assert_eq!(router.reclaim_secondary_retired(&mut sec_store), 2);
            let pri_live = router.live_resource_counts();
            let sec_live = router.secondary_live_resource_counts();
            assert_eq!((pri_live.meshes, pri_live.textures, pri_live.descriptors), (0, 0, 0));
            assert_eq!((sec_live.meshes, sec_live.textures, sec_live.descriptors), (0, 0, 0));
            assert_eq!(pri_store.pending_retirement_count(), 0);
            assert_eq!(sec_store.pending_retirement_count(), 0);
            match base_pri_caches {
                None => base_pri_caches = Some((pri_live.pipelines, pri_live.samplers)),
                Some(expected) => assert_eq!((pri_live.pipelines, pri_live.samplers), expected),
            }
            match base_sec_caches {
                None => base_sec_caches = Some((sec_live.pipelines, sec_live.samplers)),
                Some(expected) => assert_eq!((sec_live.pipelines, sec_live.samplers), expected),
            }
        }
    }
}
