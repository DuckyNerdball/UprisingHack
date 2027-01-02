//! The native renderer's pictures of a battle in place of the emulator's, a
//! developer preview that is off by default (ADR 0023).
//!
//! The emulator draws all the same. Each screen shows its picture whenever
//! there is no native one, and layouts, menus and touch stay the presenter's.
//!
//! But it leaves out the top screen's 3D while that has a native picture. When
//! one can't be drawn, its last is old, and the last native one stays up until
//! it has drawn the next.
//!
//! With native only, it draws nothing once both screens have a native picture.
//! A screen whose next one can't be drawn keeps the one it has, for half a
//! second at most, and the log says why.

use std::sync::Arc;
use std::time::Duration;
use kiu_live::watch::{self, Part};

use kiu_engine::identity::Eye;
use kiu_engine::scene::SceneSnapshot;
use kiu_live::live::{self, Live};
use kiu_live::owners::{self, Owners};
use kiu_renderer::{HdrSettings, HostDevice, ProjectionMode, RenderError, RendererCpuTimings, Sampled, UnlitRenderer, Upscaling, Waits};
use zakuro_common::slow_frames;
use zakuro_core::kernel::thread::CPU_CLOCK_HZ;
use zakuro_core::{FrameOutcome, System};
use zakuro_gpu::{GpuScreen, ScreenTransfer, SharedDevice};

/// how long a native picture stays up without a new one, in the game's time.
/// the game draws one every other refresh of a 3DS, so a tenth of a second
/// is three that did not come.
const PATIENCE: u64 = CPU_CLOCK_HZ / 10;

/// most pictures have something drawn all over, the Cauldron's has not
const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// what the game draws its top and bottom screen into
const SCREENS: [zakuro_gpu::UnseenTarget; 2] = [zakuro_core::aim_mouse::LEFT_EYE, zakuro_core::aim_mouse::BOTTOM];

const NOTHING_YET: &str = "no native picture yet";
const PREPARING: &str = "preparing shaders";

/// how long native only keeps a picture up without a new one, in the game's
/// time, until the emulator draws again
const MOST_KEPT: u64 = CPU_CLOCK_HZ / 2;

/// what one screen shows
struct Shown {
    picture: Option<SceneSnapshot>,
    /// that picture as it was drawn, and its size
    drawn: Option<(GpuScreen, [u32; 2])>,
    /// the colour behind it, where nothing is drawn
    clear: [f32; 4],
    /// the last one that was drawn, which the renderer keeps until it draws
    /// another or at another size
    last: Option<(GpuScreen, [u32; 2])>,
    /// the cycle of the last one
    since: u64,
    /// why there is none, or why it is kept
    reason: String,
    /// frames that the picture was kept for since another should have come
    kept: u32,
    /// how many times one was
    times_kept: u32,
}

impl Shown {
    fn new() -> Shown {
        Shown { picture: None, drawn: None, clear: CLEAR, last: None, since: 0, reason: NOTHING_YET.into(), kept: 0, times_kept: 0 }
    }

    fn drop_picture(&mut self, reason: impl Into<String>) {
        (self.picture, self.drawn, self.kept) = (None, None, 0);
        self.reason = reason.into();
    }

    /// takes what a refresh that ended at cycle `now` made of the screen. `keeps`
    /// says that the picture stays when it should go, as nothing else is drawn,
    /// and `is_cut` that its scene is over.
    fn take(&mut self, made: Option<Result<SceneSnapshot, String>>, now: u64, is_cut: bool, keeps: bool) {
        let refused = match made {
            Some(Ok(picture)) => {
                (self.picture, self.drawn, self.since, self.kept) = (Some(picture), None, now, 0);
                return;
            }
            Some(Err(reason)) => reason,
            None if is_cut => "the scene changed".into(),
            None if self.picture.is_some() && now.saturating_sub(self.since) > PATIENCE => "no new native picture".into(),
            // still the same gap
            None if self.kept > 0 => std::mem::take(&mut self.reason),
            None => return,
        };
        if keeps && self.picture.is_some() && now.saturating_sub(self.since) <= MOST_KEPT {
            self.times_kept += u32::from(self.kept == 0);
            (self.reason, self.kept) = (refused, self.kept.saturating_add(1));
        } else {
            self.drop_picture(refused);
        }
    }

    /// what the Debug window says of the screen.
    fn route(&self, name: &str) -> String {
        let mut line = match self.picture {
            Some(_) if self.kept > 0 => format!("{name} screen: native, kept, {}", self.reason),
            Some(_) => format!("{name} screen: native"),
            None => format!("{name} screen: emulator, {}", self.reason),
        };
        if self.times_kept > 0 {
            line += &format!(" (kept {}×)", self.times_kept);
        }
        line
    }

    /// what shows without a native picture: the last one while the emulator's is
    /// older still, or none for the emulator's
    fn fallback(&self, is_emulator_old: bool, size: [u32; 2]) -> Option<GpuScreen> {
        self.last.filter(|&(_, drawn)| is_emulator_old && drawn == size).map(|(drawn, _)| drawn)
    }
}

/// tells the slow frame recorder what the picture just drawn waited for and made
fn credit_stages(cpu: &RendererCpuTimings, fence: Duration) {
    let time = |ms: f64| Duration::from_secs_f64(ms.max(0.0) / 1000.0);
    slow_frames::credit(slow_frames::Kind::GpuWait, 3, 0, fence);
    slow_frames::credit(slow_frames::Kind::Render, slow_frames::UPLOAD, cpu.meshes_uploaded + cpu.textures_uploaded, time(cpu.resource_upload_ms));
    slow_frames::credit(slow_frames::Kind::Render, slow_frames::PIPELINES, cpu.pipeline_misses, time(cpu.pipelines_ms));
}

/// Totals for the same interval as the frontend FPS log.
#[derive(Default)]
struct Timing {
    frames: u64,
    parts: [Duration; watch::PARTS],
    // Fresh, reused and fallback requests, separately for top and bottom.
    routes: [[u64; 3]; 2],
}

pub struct NativePreview {
    timing: Option<Timing>,
    /// what drawing waited for since the last report
    waits: Waits,
    skip_emu_top: bool,
    /// the emulator draws nothing while both screens have a native picture
    is_only: bool,
    probe: Owners,
    renderer: UnlitRenderer,
    /// its threads make the pipelines for these settings, and the emulator's pictures show meanwhile
    is_preparing: bool,
    top: Shown,
    bottom: Shown,
}

impl NativePreview {
    /// has the probe follow the game from its next frame on. An error leaves
    /// the game as it was.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        system: &mut System,
        device: Arc<SharedDevice>,
        anisotropy: u8,
        lod_bias: f32,
        antialiasing: u32,
        ao: f32,
        shadows: u32,
        rt_reflections: f32,
        motion_blur: bool,
        upscaling: Upscaling,
        chromatic_aberration: bool,
        film_grain: bool,
        hdr: HdrSettings,
        is_only: bool,
    ) -> Result<NativePreview, String> {
        let raw = device.raw();
        let host = HostDevice {
            entry: raw.entry,
            instance: raw.instance,
            physical_device: raw.physical,
            device: raw.device,
            queue: raw.queue,
            queue_family: raw.family,
            ray_tracing: raw.ray_tracing,
            independent_blend: raw.independent_blend,
            storage_formats: raw.storage_formats,
        };
        // SAFETY: the handles are the shared device's, which the renderer keeps, and everything that submits to its queue
        // runs on the window's thread
        let mut renderer = unsafe { UnlitRenderer::on_device(host, device, 400, 240) }.map_err(|error| error.to_string())?;
        let requested_af = std::env::var("KIU_NATIVE_AF").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(f32::from(anisotropy));
        let active_af = renderer.set_max_anisotropy(requested_af).map_err(|error| error.to_string())?;
        let requested_lod = std::env::var("KIU_NATIVE_LOD_BIAS").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(lod_bias);
        let active_lod = renderer.set_mip_lod_bias(requested_lod).map_err(|error| error.to_string())?;
        let requested_aa = std::env::var("KIU_NATIVE_AA").ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(antialiasing);
        let active_aa = renderer.set_anti_aliasing(requested_aa).map_err(|error| error.to_string())?;
        let requested_ao = std::env::var("KIU_NATIVE_AO").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(ao);
        let active_ao = renderer.set_ambient_occlusion(requested_ao);
        let requested_shadows = match std::env::var("KIU_NATIVE_SHADOWS").ok().as_deref() {
            Some("rt" | "RT") => 1,
            Some(v) => v.parse::<u32>().unwrap_or(shadows),
            None => shadows,
        };
        let (active_rt, active_shadows) = if requested_shadows == 1 && renderer.supports_ray_tracing() {
            (renderer.set_ray_traced_shadows(true), renderer.set_shadow_resolution(0))
        } else {
            (renderer.set_ray_traced_shadows(false), renderer.set_shadow_resolution(if requested_shadows == 1 { 0 } else { requested_shadows }))
        };
        let requested_rt_refl = std::env::var("KIU_NATIVE_RT_REFL").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(rt_reflections);
        let active_rt_refl = renderer.set_ray_traced_reflections(requested_rt_refl);
        let env_bool = |name: &str, fallback: bool| match std::env::var(name).ok().as_deref() {
            Some("1" | "true" | "TRUE" | "on" | "ON") => true,
            Some("0" | "false" | "FALSE" | "off" | "OFF") => false,
            _ => fallback,
        };
        let active_mb = renderer.set_motion_blur(env_bool("KIU_NATIVE_MOTION_BLUR", motion_blur));
        let requested_upscaling = std::env::var("KIU_NATIVE_FSR").ok().and_then(|name| Upscaling::named(&name)).unwrap_or(upscaling);
        let active_upscaling = renderer.set_upscaling(requested_upscaling).map_err(|error| error.to_string())?;
        let active_ca = renderer.set_chromatic_aberration(env_bool("KIU_NATIVE_CHROMATIC_ABERRATION", chromatic_aberration));
        let active_grain = renderer.set_film_grain(env_bool("KIU_NATIVE_FILM_GRAIN", film_grain));
        let requested_hdr = HdrSettings {
            enabled: env_bool("KIU_NATIVE_HDR", hdr.enabled),
            ..hdr
        };
        let active_hdr = renderer.set_hdr(requested_hdr).map_err(|error| error.to_string())?;
        log::info!(
            "native preview: {active_af:.0}x AF, LOD={active_lod:+.2}, {active_aa}x AA, SSAO={active_ao:.2}, shadows={}, RT refl={active_rt_refl:.2} (RT supported={}), motion_blur={active_mb}, FSR={}, chromatic_aberration={active_ca}, film_grain={active_grain}, hdr={} (peak={:.0}, paper={:.0}, ui={:.0}, boost={:.2})",
            if active_rt { "ray-traced".to_owned() } else { active_shadows.to_string() },
            renderer.supports_ray_tracing(),
            active_upscaling.name(),
            active_hdr.enabled,
            active_hdr.peak_nits,
            active_hdr.paper_white_nits,
            active_hdr.ui_nits,
            active_hdr.highlight_boost,
        );
        renderer.make_pipelines_ahead();
        let mut probe = Owners::default();
        live::begin(system, &mut probe)?;
        if let Some(library) = &system.recompiled {
            let native = owners::hook_addresses().filter(|&at| library.has_hook(at)).count();
            log::info!("preview hooks: {native} in-place, {} via interpreter fallback", owners::hook_addresses().count() - native);
        }
        let timing = (std::env::var("KIU_PREVIEW_TIMING").as_deref() == Ok("1")).then(Timing::default);
        let skip_emu_top = std::env::var("KIU_PREVIEW_SKIP_EMU_TOP").as_deref() != Ok("0");
        Ok(NativePreview { timing, waits: Waits::default(), skip_emu_top, is_only: env_bool("KIU_NATIVE_ONLY", is_only), probe, renderer, is_preparing: true, top: Shown::new(), bottom: Shown::new() })
    }

    /// lets the game go on without the probe, as fast as before it.
    pub fn stop(self, system: &mut System) {
        system.gpu.set_extra_unseen_target(None);
        system.gpu.set_undrawn(None);
        owners::release(system);
    }

    /// has the pipelines made that new settings need
    fn prepare(&mut self) {
        self.renderer.make_pipelines_ahead();
        self.is_preparing = true;
    }

    /// has the emulator draw nothing where the native renderer can, or as before
    pub fn set_only(&mut self, is_only: bool) {
        self.is_only = is_only;
    }

    fn is_undrawn(&self) -> bool {
        self.is_only && !self.is_preparing && self.top.picture.is_some() && self.bottom.picture.is_some()
    }

    pub fn set_anisotropy(&mut self, af: u8) {
        if let Err(error) = self.renderer.set_max_anisotropy(f32::from(af)) {
            log::warn!("could not update native preview anisotropy: {error}");
        }
        self.top.drawn = None;
        self.bottom.drawn = None;
    }

    pub fn set_lod_bias(&mut self, bias: f32) {
        if let Err(error) = self.renderer.set_mip_lod_bias(bias) {
            log::warn!("could not update native preview LOD bias: {error}");
        }
        self.top.drawn = None;
        self.bottom.drawn = None;
    }

    pub fn set_antialiasing(&mut self, samples: u32) {
        if let Err(error) = self.renderer.set_anti_aliasing(samples) {
            log::warn!("could not update native preview antialiasing: {error}");
        }
        self.prepare();
        self.top.drawn = None;
        self.bottom.drawn = None;
    }

    pub fn set_ao(&mut self, ao: f32) {
        self.renderer.set_ambient_occlusion(ao);
        self.prepare();
        self.top.drawn = None;
        self.bottom.drawn = None;
    }

    pub fn supports_ray_tracing(&self) -> bool {
        self.renderer.supports_ray_tracing()
    }

    pub fn set_shadows(&mut self, resolution: u32) {
        if resolution == 1 && self.renderer.supports_ray_tracing() {
            self.renderer.set_ray_traced_shadows(true);
            self.renderer.set_shadow_resolution(0);
        } else {
            self.renderer.set_ray_traced_shadows(false);
            self.renderer.set_shadow_resolution(if resolution == 1 { 0 } else { resolution });
        }
        self.prepare();
        self.top.drawn = None;
        self.bottom.drawn = None;
    }

    pub fn set_rt_reflections(&mut self, strength: f32) {
        self.renderer.set_ray_traced_reflections(strength);
        self.prepare();
        self.top.drawn = None;
        self.bottom.drawn = None;
    }

    pub fn set_motion_blur(&mut self, enabled: bool) {
        self.renderer.set_motion_blur(enabled);
        self.prepare();
        self.top.drawn = None;
        self.bottom.drawn = None;
    }

    pub fn supports_upscaling(&self) -> bool {
        self.renderer.supports_upscaling()
    }

    pub fn set_upscaling(&mut self, mode: Upscaling) {
        if let Err(error) = self.renderer.set_upscaling(mode) {
            log::warn!("could not update native preview upscaling: {error}");
        }
        self.prepare();
        // the last picture's image may be gone
        self.top.last = None;
        self.top.drawn = None;
        self.bottom.drawn = None;
    }

    pub fn set_chromatic_aberration(&mut self, enabled: bool) {
        self.renderer.set_chromatic_aberration(enabled);
        self.prepare();
        self.top.drawn = None;
        self.bottom.drawn = None;
    }

    pub fn set_film_grain(&mut self, enabled: bool) {
        self.renderer.set_film_grain(enabled);
        self.prepare();
        self.top.drawn = None;
        self.bottom.drawn = None;
    }

    pub fn hdr_enabled(&self) -> bool {
        self.renderer.hdr().enabled
    }

    pub fn set_hdr(&mut self, hdr: HdrSettings) {
        let format_changed = hdr.enabled != self.renderer.hdr().enabled;
        if let Err(error) = self.renderer.set_hdr(hdr) {
            log::warn!("could not update native preview HDR: {error}");
            return;
        }
        if format_changed {
            self.prepare();
            self.top.last = None;
        }
        self.top.drawn = None;
    }

    /// forgets the pictures, after the game's memory was replaced.
    pub fn restart(&mut self, system: &mut System) {
        self.top = Shown { last: self.top.last, ..Shown::new() };
        self.bottom = Shown { last: self.bottom.last, ..Shown::new() };
        // the state may be from when the emulator left them out
        system.gpu.distrust(SCREENS);
        self.probe.interrupted();
    }

    /// runs the game's next frame and takes the pictures it finished.
    pub fn run_frame(&mut self, system: &mut System, frame: u64) -> FrameOutcome {
        if self.timing.is_some() {
            watch::start();
        }
        let outcome = self.observe_frame(system, frame);
        if let Some(timing) = &mut self.timing {
            timing.frames += 1;
            for (total, elapsed) in timing.parts.iter_mut().zip(watch::stop()) {
                *total += elapsed;
            }
        }
        outcome
    }

    pub fn report_timing(&mut self) {
        let Some(timing) = &mut self.timing else { return };
        let waits = std::mem::take(&mut self.waits);
        let Timing { parts, frames, routes } = std::mem::take(timing);
        if frames == 0 { return; }
        let ms = |duration: Duration| duration.as_secs_f64() * 1000.0 / frames as f64;
        let part = |p: Part| ms(parts[p as usize]);
        let gpu = self.renderer.gpu_timings();
        let gpu_beside = self.renderer.beside_gpu_timings();
        let rcpu = self.renderer.smoothed_cpu_timings();
        let gpu_note = gpu.summary_line().unwrap_or_else(|| "GPU timing unavailable".to_owned());
        log::info!(
            target: "zakuro::preview",
            "frames={frames} ms/frame game={:.3} sites={:.3} models={:.3} materials={:.3} lists={:.3} sync={:.3} textures={:.3} adapter={:.3} rcpu_exec={:.3} (up={:.3} prep={:.3} desc={:.3} pipe={:.3} rt={:.3} rec={:.3} sub={:.3}) fence={:.3} upload={:.3} {gpu_note} fresh/reused/fallback top={:?} bottom={:?}",
            part(Part::Game), part(Part::Sites), part(Part::Models), part(Part::Materials),
            part(Part::Lists), part(Part::Sync), part(Part::Textures), part(Part::Adapter),
            rcpu.cpu_exec_ms(), rcpu.resource_upload_ms, rcpu.scene_prep_ms, rcpu.descriptors_ms,
            rcpu.pipelines_ms, rcpu.rt_prep_ms, rcpu.cmd_record_ms, rcpu.submit_ms,
            ms(waits.fence), ms(waits.upload), routes[0], routes[1]
        );
        if let Ok(path) = std::env::var("KIU_PREVIEW_BENCH_JSON") {
            if !path.is_empty() {
                use std::io::Write as _;
                let line = format!(
                    "{{\"frames\":{},\"game_ms\":{:.4},\"sites_ms\":{:.4},\"models_ms\":{:.4},\"materials_ms\":{:.4},\"lists_ms\":{:.4},\"sync_ms\":{:.4},\"textures_ms\":{:.4},\"adapter_ms\":{:.4},\"rcpu_exec_ms\":{:.4},\"rcpu_wait_ms\":{:.4},\"fence_ms\":{:.4},\"upload_ms\":{:.4},\"gpu_top_ms\":{:.4},\"gpu_bottom_ms\":{:.4},\"top_routes\":{:?},\"bottom_routes\":{:?},\"draws_opaque\":{},\"draws_translucent\":{},\"draws_flat\":{},\"draws_overlay\":{}}}\n",
                    frames,
                    part(Part::Game), part(Part::Sites), part(Part::Models), part(Part::Materials),
                    part(Part::Lists), part(Part::Sync), part(Part::Textures), part(Part::Adapter),
                    rcpu.cpu_exec_ms(), rcpu.cpu_wait_ms(), ms(waits.fence), ms(waits.upload),
                    if gpu.supported { gpu.total_ms } else { 0.0 },
                    if gpu_beside.supported { gpu_beside.total_ms } else { 0.0 },
                    routes[0], routes[1],
                    rcpu.draws_opaque, rcpu.draws_translucent, rcpu.draws_flat, rcpu.draws_overlay,
                );
                if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                    let _ = file.write_all(line.as_bytes());
                }
            }
        }
    }

    fn observe_frame(&mut self, system: &mut System, frame: u64) -> FrameOutcome {
        // Only skip emulator top-screen 3D draws while a valid native top picture
        // is already live; restore immediately on scene cuts, reloads, or fallback.
        let skip = self.skip_emu_top && self.top.picture.is_some();
        system.gpu.set_extra_unseen_target(skip.then_some(zakuro_core::aim_mouse::LEFT_EYE));
        // while shaders are made and until both screens have one, the emulator's pictures show
        let is_undrawn = self.is_undrawn();
        if is_undrawn != system.gpu.is_undrawn() {
            log::info!("native only: the emulator {}", if is_undrawn { "draws nothing now" } else { "draws again" });
        }
        system.gpu.set_undrawn(is_undrawn.then_some(SCREENS));
        // starts afresh by itself when a frame ran without it
        self.probe.begin(system);
        let outcome = system.run_frame_with_hooks(|system| self.probe.observe(system, frame));
        if outcome != FrameOutcome::Completed {
            return outcome;
        }
        self.probe.end(system);
        let now = system.cpu.cycles;
        let Some(live) = live::live(&mut self.probe) else { return outcome };
        // a transition from Air to Land and a loading screen end what was known of the scene
        live.observe_stage(system);
        live.feed.follows_motion = self.renderer.upscaling() != Upscaling::Off;
        let identity = live.feed.view_identity();
        let (top, bottom) = (Live::take(live), Live::take_below(live));
        if matches!(top, Some(Ok(_))) {
            self.top.clear = system.aim_mouse.as_ref().map_or(CLEAR, |aim_mouse| aim_mouse.top_clear_colour(system.frames));
        }
        for (name, shown, made) in [("top", &mut self.top, top), ("bottom", &mut self.bottom, bottom)] {
            // a picture never outlives its scene
            let is_cut = shown.picture.as_ref().is_some_and(|picture| (picture.scene_generation, picture.shot) != identity);
            let (kept, reason) = (shown.kept, if shown.kept > 0 { shown.reason.clone() } else { String::new() });
            shown.take(made, now, is_cut, is_undrawn);
            if shown.kept == 0 && kept > 0 {
                let after = if shown.picture.is_some() { "" } else { ", and the emulator draws again" };
                log::info!("native only: the {name} screen kept its picture for {kept} frames, {reason}{after}");
            }
        }
        // a picture that needs what isn't made yet would stop the game until it is
        self.is_preparing = self.is_preparing && self.renderer.pipelines_left() > 0;
        if self.is_preparing {
            self.top.drop_picture(PREPARING);
            self.bottom.drop_picture(PREPARING);
        }
        if self.top.picture.is_none() {
            system.gpu.set_extra_unseen_target(None);
        }
        outcome
    }

    /// the native picture a screen shows, drawn at `size`, or none when the
    /// emulator's shows. `is_emulator_old` says that the emulator's is from
    /// before it left the screen out. An error is the device's, and ends the preview.
    pub fn picture(&mut self, screen: zakuro_common::Screen, size: [u32; 2], is_emulator_old: bool) -> Result<Option<GpuScreen>, String> {
        let _span = slow_frames::span(slow_frames::Kind::Render, screen as u32, 0);
        let drawn = self.count_picture(screen, size)?;
        let shown = match screen {
            zakuro_common::Screen::Top => &self.top,
            zakuro_common::Screen::Bottom => &self.bottom,
        };
        Ok(drawn.or_else(|| shown.fallback(is_emulator_old, size)))
    }

    fn count_picture(&mut self, screen: zakuro_common::Screen, size: [u32; 2]) -> Result<Option<GpuScreen>, String> {
        let Some(_) = self.timing else { return self.draw_picture(screen, size) };
        let (index, shown) = match screen {
            zakuro_common::Screen::Top => (0, &self.top),
            zakuro_common::Screen::Bottom => (1, &self.bottom),
        };
        let reused = shown.drawn.is_some_and(|(_, extent)| extent == size);
        let result = self.draw_picture(screen, size)?;
        if let Some(timing) = &mut self.timing {
            let route = if result.is_none() { 2 } else { usize::from(reused) };
            timing.routes[index][route] += 1;
        }
        Ok(result)
    }

    fn draw_picture(&mut self, screen: zakuro_common::Screen, size: [u32; 2]) -> Result<Option<GpuScreen>, String> {
        let (shown, sampled) = match screen {
            zakuro_common::Screen::Top => (&mut self.top, Sampled::Own),
            zakuro_common::Screen::Bottom => (&mut self.bottom, Sampled::Beside),
        };
        let Some(picture) = &shown.picture else { return Ok(None) };
        if let Some((drawn, _)) = shown.drawn.filter(|&(_, drawn)| drawn == size) {
            return Ok(Some(drawn));
        }
        let Some(live) = live::live(&mut self.probe) else { return Ok(None) };
        // another size takes the last one's place, drawn or not
        shown.last = shown.last.filter(|&(_, last)| last == size);
        let drawn = self.renderer.draw_for_shaders(&mut live.feed.store, picture, Eye::Left, shown.clear, ProjectionMode::PicaPivoted, sampled, size);
        live.fence = self.renderer.last_fence();
        let waited = self.renderer.take_waits();
        self.waits.fence += waited.fence;
        self.waits.upload += waited.upload;
        credit_stages(&self.renderer.last_cpu_timings(), waited.fence);
        match drawn {
            Ok(view) => {
                let transfer = if screen == zakuro_common::Screen::Top && self.renderer.hdr().enabled {
                    ScreenTransfer::ExtendedSrgb
                } else {
                    ScreenTransfer::SdrSrgb
                };
                let drawn = GpuScreen::whole(view, size).with_transfer(transfer);
                shown.drawn = Some((drawn, size));
                shown.last = shown.drawn;
                Ok(Some(drawn))
            }
            Err(error @ (RenderError::MissingResources(_) | RenderError::MissingEye(_) | RenderError::InvalidBonePaletteRange)) => {
                let reason = error.to_string();
                if self.is_only && shown.reason != reason {
                    log::warn!("native only: the {screen:?} screen's picture could not be drawn, {reason}");
                }
                shown.drop_picture(reason);
                Ok(None)
            }
            Err(error) => Err(error.to_string()),
        }
    }

    /// which renderer each screen shows, why not the native one, and live GPU
    /// pass timings (when supported) for the Debug window.
    pub fn routes(&self) -> Vec<String> {
        let mut lines: Vec<String> = [("Top", &self.top), ("Bottom", &self.bottom)]
            .into_iter()
            .map(|(name, shown)| shown.route(name))
            .collect();
        if self.is_only {
            lines.push(if self.is_undrawn() { "Emulator: draws nothing" } else { "Emulator: draws until both screens are native" }.into());
        }
        if self.top.picture.is_some() {
            if let Some(gpu_line) = self.renderer.gpu_timings().summary_line() {
                lines.push(gpu_line);
            }
            lines.push(self.renderer.smoothed_cpu_timings().summary_line());
            let beside_gpu = self.renderer.beside_gpu_timings();
            if self.bottom.picture.is_some() && beside_gpu.supported && beside_gpu.sample_seq > 0 {
                if let Some(bline) = beside_gpu.summary_line() {
                    lines.push(format!("Bottom {bline}"));
                }
            }
        }
        lines
    }
}

/// what the preview needs to know to be allowed
pub struct Situation {
    pub shares_device: bool,
    pub multiplayer: bool,
    pub stereo: bool,
    pub in_between: bool,
    pub program_id: Option<u64>,
}

/// why the preview can't run now, if it can't.
pub fn refused(situation: &Situation) -> Option<&'static str> {
    if situation.program_id != Some(0x0004_0000_0003_0100) {
        Some("only the USA version")
    } else if situation.multiplayer {
        Some("not in multiplayer")
    } else if !situation.shares_device {
        Some("needs Vulkan for the window and the 3D")
    } else if situation.stereo {
        Some("not with Stereo 3D")
    } else if situation.in_between {
        Some("not with pictures drawn in between")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiu_engine::identity::SceneGeneration;
    use kiu_engine::CameraSample;
    use kiu_engine::scene::SceneSnapshotBuilder;

    fn picture() -> SceneSnapshot {
        let shot = kiu_engine::Shot { generation: 1, battle: kiu_engine::Battle::Land };
        let (mut view, mut projection) = ([0.0; 12], [0.0; 16]);
        for at in [0, 5, 10] {
            (view[at], projection[at]) = (1.0, 1.0);
        }
        projection[15] = 1.0;
        let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
        builder.set_eye_camera(Eye::Left, CameraSample { shot, tick: 0, view, projection }).unwrap();
        builder.build().unwrap()
    }

    #[test]
    fn a_picture_stays_until_it_is_refused_or_none_follows() {
        let mut shown = Shown::new();
        assert!(shown.picture.is_none());
        shown.take(Some(Ok(picture())), 100, false, false);
        shown.take(None, 100 + PATIENCE, false, false);
        assert!(shown.picture.is_some());
        shown.take(None, 101 + PATIENCE, false, false);
        assert!(shown.picture.is_none());
        shown.take(Some(Ok(picture())), 200 + PATIENCE, false, false);
        shown.take(Some(Err("unknown effect".into())), 201 + PATIENCE, false, false);
        assert!(shown.picture.is_none());
        assert_eq!(shown.reason, "unknown effect");
        // and the next good one brings it back at once
        shown.take(Some(Ok(picture())), 202 + PATIENCE, false, false);
        assert!(shown.picture.is_some());
    }

    #[test]
    fn with_native_only_a_picture_is_kept_until_the_next_one() {
        let mut shown = Shown::new();
        // there is none to keep yet
        shown.take(Some(Err("unknown effect".into())), 100, false, true);
        assert_eq!((shown.picture.is_some(), shown.kept), (false, 0));
        shown.take(Some(Ok(picture())), 101, false, true);
        assert_eq!(shown.route("Top"), "Top screen: native");
        shown.take(Some(Err("unknown effect".into())), 102, false, true);
        // and through the refreshes in which the game makes none
        shown.take(None, 103, false, true);
        assert!(shown.picture.is_some());
        assert_eq!((shown.kept, shown.times_kept, shown.reason.as_str()), (2, 1, "unknown effect"));
        shown.take(None, 104, true, true);
        assert_eq!(shown.reason, "the scene changed");
        assert_eq!(shown.route("Top"), "Top screen: native, kept, the scene changed (kept 1×)");
        shown.take(Some(Ok(picture())), 105, false, true);
        assert_eq!((shown.kept, shown.times_kept), (0, 1));
        // but not for good
        shown.take(Some(Err("unknown effect".into())), 105 + MOST_KEPT, false, true);
        assert!(shown.picture.is_some());
        shown.take(Some(Err("unknown effect".into())), 106 + MOST_KEPT, false, true);
        assert!(shown.picture.is_none());
        // without native only its scene's end ends it
        shown.take(Some(Ok(picture())), 107, false, true);
        shown.take(None, 108, true, false);
        assert!(shown.picture.is_none());
    }

    #[test]
    fn the_last_picture_stays_up_only_while_the_emulators_is_older() {
        let size = [400, 240];
        let mut shown = Shown::new();
        assert!(shown.fallback(true, size).is_none());
        shown.take(Some(Ok(picture())), 100, false, false);
        shown.last = Some((GpuScreen::whole(Default::default(), size), size));
        shown.take(Some(Err("a mesh was still loading".into())), 101, false, false);
        assert!(shown.fallback(true, size).is_some());
        assert!(shown.fallback(false, size).is_none());
        // the renderer has none at another size
        assert!(shown.fallback(true, [800, 480]).is_none());
    }

    #[test]
    fn the_preview_runs_only_where_it_is_known_to_work() {
        let fine = || Situation { shares_device: true, multiplayer: false, stereo: false, in_between: false, program_id: Some(0x0004_0000_0003_0100) };
        assert_eq!(refused(&fine()), None);
        assert!(refused(&Situation { shares_device: false, ..fine() }).is_some());
        assert!(refused(&Situation { multiplayer: true, ..fine() }).is_some());
        assert!(refused(&Situation { stereo: true, ..fine() }).is_some());
        assert!(refused(&Situation { in_between: true, ..fine() }).is_some());
        assert!(refused(&Situation { program_id: Some(0x0004_0000_0003_0200), ..fine() }).is_some());
        assert!(refused(&Situation { program_id: None, ..fine() }).is_some());
    }
}
