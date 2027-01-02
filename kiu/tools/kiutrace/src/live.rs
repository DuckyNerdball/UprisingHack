//! Draws what kiu-live's probe makes of the running game, without a window.
//! docs/reconstruction/r5-live.md explains it.
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use kiu_engine::identity::Eye;
pub use kiu_live::live::*;
use kiu_live::watch::{self, Part, PARTS};
use kiu_renderer::{
    DurationStats, GpuStatsAccumulator, HdrSettings, GpuSummary, GpuTimings, ProjectionMode,
    RendererCpuTimings, Sampled, UnlitRenderer, Upscaling,
};
use zakuro_core::services::hid::InputState;

use super::owners::Owners;
use super::System;

/// every picture so far had something drawn all over
pub const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Per-frame timing sample collected by `kiutrace live`.
#[derive(Clone, Copy, Default)]
struct FrameSample {
    refresh_index: u32,
    frame_total_ms: f64,
    parts_ms: [f64; PARTS],
    top_drawn: bool,
    bottom_drawn: bool,
    top_cpu: RendererCpuTimings,
    bottom_cpu: RendererCpuTimings,
    top_draw_wall_ms: f64,
    bottom_draw_wall_ms: f64,
    top_gpu: GpuTimings,
    bottom_gpu: GpuTimings,
}

impl FrameSample {
    fn cpu_exec_ms(&self) -> f64 {
        let probe_and_game: f64 = self.parts_ms.iter().sum();
        probe_and_game + self.top_cpu.cpu_exec_ms() + self.bottom_cpu.cpu_exec_ms()
    }

    fn cpu_wait_ms(&self) -> f64 {
        self.top_cpu.cpu_wait_ms() + self.bottom_cpu.cpu_wait_ms()
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn duration_stats_json(s: &DurationStats) -> String {
    format!(
        "{{\"samples\":{},\"zeros\":{},\"mean_ms\":{:.4},\"p50_ms\":{:.4},\"p95_ms\":{:.4},\"p99_ms\":{:.4},\"max_ms\":{:.4}}}",
        s.sample_count, s.zero_count, s.mean_ms, s.p50_ms, s.p95_ms, s.p99_ms, s.max_ms
    )
}

fn gpu_summary_json(summary: &GpuSummary) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"total_frames\":{},\"valid_frames\":{},\"duplicate_frames_skipped\":{},\"overlapping_frames\":{},\"max_overlap_ms\":{:.4},\"total\":{},\"passes\":{{",
        summary.total_frames,
        summary.valid_frames,
        summary.duplicate_frames_skipped,
        summary.overlapping_frames,
        summary.max_overlap_ms,
        duration_stats_json(&summary.total),
    );
    for (i, ps) in summary.passes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{}:{{\"active_frames\":{},\"sample_count\":{},\"zero_count\":{},\"inactive\":{},\"measured_zero\":{},\"mean_ms\":{:.4},\"p50_ms\":{:.4},\"p95_ms\":{:.4},\"p99_ms\":{:.4},\"max_ms\":{:.4}}}",
            json_escape(ps.pass.name()),
            ps.active_frames,
            ps.sample_count,
            ps.zero_count,
            ps.is_inactive(),
            ps.is_measured_zero(),
            ps.mean_ms,
            ps.p50_ms,
            ps.p95_ms,
            ps.p99_ms,
            ps.max_ms,
        );
    }
    out.push_str("}}");
    out
}

fn stddev(samples: &[f64], mean: f64) -> f64 {
    if samples.len() < 2 {
        return 0.0;
    }
    let var = samples.iter().map(|&x| (x - mean).powi(2)).sum::<f64>() / samples.len() as f64;
    var.sqrt()
}

fn print_gpu_summary(label: &str, summary: &GpuSummary, warmup_skipped: usize) {
    if summary.valid_frames == 0 {
        return;
    }
    let t = summary.total;
    println!(
        "  GPU {label} ({} frames, {} warmup skipped, {} dup skipped): mean={:.3} p50={:.3} p95={:.3} p99={:.3} max={:.3} ms{}",
        summary.valid_frames,
        warmup_skipped,
        summary.duplicate_frames_skipped,
        t.mean_ms,
        t.p50_ms,
        t.p95_ms,
        t.p99_ms,
        t.max_ms,
        if summary.overlapping_frames > 0 {
            format!(
                " [overlap: {} frames, max {:.3} ms]",
                summary.overlapping_frames, summary.max_overlap_ms
            )
        } else {
            String::new()
        },
    );
    for ps in &summary.passes {
        if ps.is_inactive() {
            continue;
        }
        if ps.is_measured_zero() {
            println!(
                "    pass {:<12} active={}/{} samples={} [measured 0.000 ms]",
                ps.pass.name(),
                ps.active_frames,
                summary.total_frames,
                ps.sample_count,
            );
        } else {
            println!(
                "    pass {:<12} active={}/{} samples={} mean={:.3} p50={:.3} p95={:.3} p99={:.3} max={:.3} ms",
                ps.pass.name(),
                ps.active_frames,
                summary.total_frames,
                ps.sample_count,
                ps.mean_ms,
                ps.p50_ms,
                ps.p95_ms,
                ps.p99_ms,
                ps.max_ms,
            );
        }
    }
}

/// What the renderer was set to, which is what was asked for as far as the device has it.
pub struct Effects {
    active_af: f32,
    active_lod: f32,
    active_aa: u32,
    active_ao: f32,
    active_rt_shadows: bool,
    active_shadow_res: u32,
    active_rt_refl: f32,
    active_mb: bool,
    active_ca: bool,
    active_grain: bool,
}

/// Sets the renderer to what the `KIU_NATIVE_` variables ask for. Without them it draws as the console does.
pub fn configure(renderer: &mut UnlitRenderer) -> Result<Effects, String> {
    let env_bool = |key: &str| {
        matches!(
            std::env::var(key).ok().as_deref(),
            Some("1" | "true" | "TRUE" | "on" | "ON")
        )
    };
    let active_af = if let Some(af) = std::env::var("KIU_NATIVE_AF")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
    {
        renderer
            .set_max_anisotropy(af)
            .map_err(|error| error.to_string())?
    } else {
        1.0
    };
    let active_lod = if let Some(lod) = std::env::var("KIU_NATIVE_LOD_BIAS")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
    {
        renderer
            .set_mip_lod_bias(lod)
            .map_err(|error| error.to_string())?
    } else {
        0.0
    };
    let active_aa = if let Some(aa) = std::env::var("KIU_NATIVE_AA")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
    {
        renderer
            .set_anti_aliasing(aa)
            .map_err(|error| error.to_string())?
    } else {
        1
    };
    let active_ao = if let Some(ao) = std::env::var("KIU_NATIVE_AO")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
    {
        renderer.set_ambient_occlusion(ao)
    } else {
        0.0
    };
    let (active_rt_shadows, active_shadow_res) =
        match std::env::var("KIU_NATIVE_SHADOWS").ok().as_deref() {
            Some("rt" | "RT") => (
                renderer.set_ray_traced_shadows(true),
                renderer.set_shadow_resolution(0),
            ),
            Some(v) => {
                if let Ok(res) = v.parse::<u32>() {
                    (
                        renderer.set_ray_traced_shadows(false),
                        renderer.set_shadow_resolution(res),
                    )
                } else {
                    (false, 0)
                }
            }
            None => (false, 0),
        };
    let active_rt_refl = if let Some(refl) = std::env::var("KIU_NATIVE_RT_REFL")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
    {
        renderer.set_ray_traced_reflections(refl)
    } else {
        0.0
    };
    let active_mb = if env_bool("KIU_NATIVE_MOTION_BLUR") {
        renderer.set_motion_blur(true)
    } else {
        false
    };
    let active_ca = if env_bool("KIU_NATIVE_CHROMATIC_ABERRATION") {
        renderer.set_chromatic_aberration(true)
    } else {
        false
    };
    let active_grain = if env_bool("KIU_NATIVE_FILM_GRAIN") {
        renderer.set_film_grain(true)
    } else {
        false
    };
    if env_bool("KIU_NATIVE_HDR") {
        let hdr = HdrSettings { enabled: true, ..HdrSettings::default() };
        renderer.set_hdr(hdr).map_err(|error| error.to_string())?;
    }
    if let Ok(name) = std::env::var("KIU_NATIVE_FSR") {
        let mode = Upscaling::named(&name).ok_or(format!("KIU_NATIVE_FSR is not {name}"))?;
        renderer.set_upscaling(mode).map_err(|error| error.to_string())?;
    }
    Ok(Effects { active_af, active_lod, active_aa, active_ao, active_rt_shadows, active_shadow_res, active_rt_refl, active_mb, active_ca, active_grain })
}

/// Writes linear light, 1.0 for paper white, as a Portable Float Map, whose rows go from the bottom up.
fn write_pfm(path: &str, [width, height]: [u32; 2], pixels: &[[f32; 4]]) -> std::io::Result<()> {
    let mut bytes = format!("PF\n{width} {height}\n-1.0\n").into_bytes();
    for row in pixels.chunks_exact(width as usize).rev() {
        bytes.extend(row.iter().flat_map(|pixel| &pixel[..3]).flat_map(|v| v.to_le_bytes()));
    }
    std::fs::write(path, bytes)
}

/// Draws each picture of both screens at the console's size (or `KIU_NATIVE_SCALE`×) without a window, and counts those that could not be made.
pub fn draw(
    system: &mut System,
    probe: &mut Owners,
    input: InputState,
    frames: u32,
    frame: &mut u64,
    name: Option<PathBuf>,
) -> Result<(), String> {
    begin(system, probe)?;
    let scale = std::env::var("KIU_NATIVE_SCALE")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(1)
        .max(1);
    let top_only = std::env::var("KIU_NATIVE_TOP_ONLY").as_deref() == Ok("1");
    let force_readback = std::env::var("KIU_NATIVE_READBACK").as_deref() == Ok("1");
    let skip_emu_top = std::env::var("KIU_PREVIEW_SKIP_EMU_TOP").as_deref() == Ok("1");
    let do_readback = name.is_some() || force_readback;
    let motion = std::env::var("KIU_NATIVE_MOTION").as_deref() == Ok("1");

    let mut renderer =
        UnlitRenderer::new(400 * scale, 240 * scale).map_err(|error| error.to_string())?;
    let Effects { active_af, active_lod, active_aa, active_ao, active_rt_shadows, active_shadow_res, active_rt_refl, active_mb, active_ca, active_grain } = configure(&mut renderer)?;

    let mut total_reclaimed = 0usize;
    if let Some(live) = live(probe) {
        total_reclaimed += live.feed.store.reclaim_completed(live.fence).len();
        live.fence = renderer.last_fence();
        live.feed.follows_motion = renderer.set_motion_vectors(motion) || renderer.upscaling() != Upscaling::Off;
    }
    let (mut drawn, mut below_drawn, mut failures) = (0u32, 0u32, BTreeMap::<String, u32>::new());
    let mut ran = Vec::with_capacity(frames as usize);
    let mut drew = Vec::with_capacity(frames as usize);
    let mut samples = Vec::with_capacity(frames as usize);

    for refresh_index in 0..frames {
        if skip_emu_top && drawn > 0 {
            system
                .gpu
                .set_extra_unseen_target(Some(zakuro_core::aim_mouse::LEFT_EYE));
        }
        let frame_start = Instant::now();
        watch::start();
        let made = refresh(system, probe, input, frame)?;
        let parts = watch::stop();
        let ran_ms = frame_start.elapsed().as_secs_f64() * 1000.0;
        ran.push(ran_ms);

        let mut sample = FrameSample {
            refresh_index,
            parts_ms: parts.map(|d: Duration| d.as_secs_f64() * 1000.0),
            ..FrameSample::default()
        };

        let top_clear = system.aim_mouse.as_ref().map_or(CLEAR, |aim_mouse| aim_mouse.top_clear_colour(system.frames));
        let Some(live) = live(probe) else {
            sample.frame_total_ms = frame_start.elapsed().as_secs_f64() * 1000.0;
            samples.push(sample);
            continue;
        };
        let below = live.take_below();
        for (screen, made) in [("", made), ("bottom_", below)] {
            let is_top = screen.is_empty();
            if !is_top && top_only {
                continue;
            }
            let snapshot = match made {
                Some(Ok(snapshot)) => snapshot,
                Some(Err(error)) => {
                    *failures.entry(format!("{screen}{error}")).or_default() += 1;
                    continue;
                }
                None => continue,
            };
            total_reclaimed += renderer.reclaim_retired(&mut live.feed.store);
            let clear = if is_top { top_clear } else { CLEAR };
            let target_size = [(if is_top { 400 } else { 320 }) * scale, 240 * scale];
            let draw_start = Instant::now();
            if do_readback {
                renderer
                    .resize(target_size[0], target_size[1])
                    .map_err(|error| error.to_string())?;
                let picture = renderer
                    .render_eye_with_mode(
                        &mut live.feed.store,
                        &snapshot,
                        Eye::Left,
                        clear,
                        ProjectionMode::PicaPivoted,
                        None,
                    )
                    .map_err(|error| error.to_string())?;
                if let Some(name) = &name {
                    let is_flat = snapshot
                        .eye_view(Eye::Left)
                        .is_none_or(|view| view.draws.is_empty());
                    let (kind, number) = match (is_top, is_flat) {
                        (true, false) => ("", snapshot.tick),
                        (true, true) => ("flat_", *frame),
                        _ => (screen, *frame),
                    };
                    let file = format!("{}_{kind}{number}.ppm", name.display());
                    picture
                        .write_ppm(file.as_ref())
                        .map_err(|error| error.to_string())?;
                    if let Some(vectors) = renderer.read_motion_vectors().map_err(|error| error.to_string())?.filter(|_| is_top) {
                        let bytes: Vec<u8> = vectors.as_flattened().iter().flat_map(|v| v.to_le_bytes()).collect();
                        std::fs::write(file.replace(".ppm", ".motion"), bytes).map_err(|error| error.to_string())?;
                    }
                    // bytes hold nothing brighter than paper white
                    if renderer.hdr().enabled {
                        let light = renderer
                            .render_eye_hdr_f32(
                                &mut live.feed.store,
                                &snapshot,
                                Eye::Left,
                                clear,
                                ProjectionMode::PicaPivoted,
                                None,
                            )
                            .map_err(|error| error.to_string())?;
                        write_pfm(&file.replace(".ppm", ".pfm"), target_size, &light)
                            .map_err(|error| error.to_string())?;
                    }
                }
            } else if is_top {
                renderer
                    .resize(target_size[0], target_size[1])
                    .map_err(|error| error.to_string())?;
                renderer
                    .render_eye_headless(
                        &mut live.feed.store,
                        &snapshot,
                        Eye::Left,
                        clear,
                        ProjectionMode::PicaPivoted,
                    )
                    .map_err(|error| error.to_string())?;
            } else {
                // Use the renderer's dedicated secondary target (`Sampled::Beside`) so dual-screen
                // runs do not tear down and recreate top-screen render targets every frame.
                renderer
                    .draw_for_shaders(
                        &mut live.feed.store,
                        &snapshot,
                        Eye::Left,
                        clear,
                        ProjectionMode::PicaPivoted,
                        Sampled::Beside,
                        target_size,
                    )
                    .map_err(|error| error.to_string())?;
                renderer.finish().map_err(|error| error.to_string())?;
            }
            let draw_wall_ms = draw_start.elapsed().as_secs_f64() * 1000.0;
            live.fence = renderer.last_fence();
            let cpu = renderer.last_cpu_timings();
            let gpu = if is_top || do_readback {
                renderer.last_gpu_timings()
            } else {
                renderer.last_beside_gpu_timings()
            };
            if is_top {
                drew.push(draw_wall_ms);
                sample.top_drawn = true;
                sample.top_cpu = cpu;
                sample.top_draw_wall_ms = draw_wall_ms;
                sample.top_gpu = gpu;
                drawn += 1;
            } else {
                sample.bottom_drawn = true;
                sample.bottom_cpu = cpu;
                sample.bottom_draw_wall_ms = draw_wall_ms;
                sample.bottom_gpu = gpu;
                below_drawn += 1;
            }
        }
        sample.frame_total_ms = frame_start.elapsed().as_secs_f64() * 1000.0;
        samples.push(sample);
    }

    let (transitions, cuts, pending) = live(probe).map_or((0, 0, 0), |live| {
        total_reclaimed += renderer.reclaim_retired(&mut live.feed.store);
        (
            live.transitions,
            live.cuts,
            live.feed.store.pending_retirement_count(),
        )
    });

    // Separate warmup from steady-state measurements.
    let warmup = std::env::var("KIU_BENCH_WARMUP")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or_else(|| {
            if samples.len() >= 60 {
                (samples.len() / 10).min(30)
            } else if samples.len() > 6 {
                3
            } else {
                0
            }
        })
        .min(samples.len().saturating_sub(1));
    let steady = &samples[warmup..];

    let mut top_gpu_acc = GpuStatsAccumulator::new();
    let mut bottom_gpu_acc = GpuStatsAccumulator::new();
    for s in steady {
        if s.top_drawn {
            top_gpu_acc.push(s.top_gpu);
        }
        if s.bottom_drawn {
            bottom_gpu_acc.push(s.bottom_gpu);
        }
    }
    let top_gpu_summary = top_gpu_acc.summarize();
    let bottom_gpu_summary = bottom_gpu_acc.summarize();

    let frame_totals: Vec<f64> = steady.iter().map(|s| s.frame_total_ms).collect();
    let frame_stats = DurationStats::from_samples(&frame_totals);
    let frame_stddev = stddev(&frame_totals, frame_stats.mean_ms);
    let cpu_exec_vals: Vec<f64> = steady.iter().map(FrameSample::cpu_exec_ms).collect();
    let cpu_wait_vals: Vec<f64> = steady.iter().map(FrameSample::cpu_wait_ms).collect();
    let cpu_exec_stats = DurationStats::from_samples(&cpu_exec_vals);
    let cpu_wait_stats = DurationStats::from_samples(&cpu_wait_vals);

    let top_steady: Vec<&FrameSample> = steady.iter().filter(|s| s.top_drawn).collect();
    let rcpu_stats = |f: fn(&RendererCpuTimings) -> f64| -> DurationStats {
        let vals: Vec<f64> = top_steady.iter().map(|s| f(&s.top_cpu)).collect();
        DurationStats::from_samples(&vals)
    };
    let part_stats = |p: Part| -> DurationStats {
        let vals: Vec<f64> = steady.iter().map(|s| s.parts_ms[p as usize]).collect();
        DurationStats::from_samples(&vals)
    };

    let bound_class = if top_gpu_summary.valid_frames > 0
        && top_gpu_summary.total.p50_ms > cpu_exec_stats.p50_ms * 1.15
    {
        "gpu_bound"
    } else if cpu_exec_stats.p50_ms > top_gpu_summary.total.p50_ms * 1.15 {
        "cpu_bound"
    } else {
        "balanced"
    };

    println!("  {below_drawn} pictures of the bottom screen");
    println!(
        "  {drawn} pictures drawn live in {frames} refreshes, the game took {}, drawing {}",
        spread(&mut ran),
        spread(&mut drew)
    );
    println!(
        "  Frame ({} steady, {} warmup): mean={:.3} p50={:.3} p95={:.3} p99={:.3} max={:.3} stddev={:.3} ms | CPU exec p50={:.3} ms | CPU wait p50={:.3} ms | {}",
        steady.len(),
        warmup,
        frame_stats.mean_ms,
        frame_stats.p50_ms,
        frame_stats.p95_ms,
        frame_stats.p99_ms,
        frame_stats.max_ms,
        frame_stddev,
        cpu_exec_stats.p50_ms,
        cpu_wait_stats.p50_ms,
        bound_class,
    );
    print_gpu_summary("top", &top_gpu_summary, warmup);
    if !top_only {
        print_gpu_summary("bottom", &bottom_gpu_summary, warmup);
    }
    println!(
        "  on the GPU: {} meshes, {} textures, {} descriptors; transitions={transitions}, cuts={cuts}, reclaimed={total_reclaimed}, pending={pending}",
        renderer.uploaded_mesh_count(),
        renderer.uploaded_texture_count(),
        renderer.descriptor_set_count(),
    );
    for (failure, count) in &failures {
        println!("  {count} pictures left out: {failure}");
    }

    // Machine-readable JSON benchmark report if KIU_BENCH_JSON is set.
    if let Ok(json_path) = std::env::var("KIU_BENCH_JSON") {
        if !json_path.is_empty() {
            let workload = std::env::var("KIU_BENCH_WORKLOAD").unwrap_or_else(|_| "unknown".into());
            let stutter_16 = frame_totals.iter().filter(|&&ms| ms > 16.6667).count();
            let stutter_25 = frame_totals.iter().filter(|&&ms| ms > 25.0).count();
            let stutter_33 = frame_totals.iter().filter(|&&ms| ms > 33.3333).count();
            let mean_fps = if frame_stats.mean_ms > 0.0 {
                1000.0 / frame_stats.mean_ms
            } else {
                0.0
            };
            let p50_fps = if frame_stats.p50_ms > 0.0 {
                1000.0 / frame_stats.p50_ms
            } else {
                0.0
            };
            let p95_low_fps = if frame_stats.p95_ms > 0.0 {
                1000.0 / frame_stats.p95_ms
            } else {
                0.0
            };
            let avg_u32 = |f: fn(&RendererCpuTimings) -> u32| -> f64 {
                if top_steady.is_empty() {
                    0.0
                } else {
                    top_steady.iter().map(|s| f64::from(f(&s.top_cpu))).sum::<f64>()
                        / top_steady.len() as f64
                }
            };
            let sum_u32 = |f: fn(&RendererCpuTimings) -> u32| -> u64 {
                top_steady.iter().map(|s| u64::from(f(&s.top_cpu))).sum()
            };
            let max_u32 = |f: fn(&RendererCpuTimings) -> u32| -> u32 {
                top_steady.iter().map(|s| f(&s.top_cpu)).max().unwrap_or(0)
            };

            let mut j = String::with_capacity(4096);
            j.push_str("{\n");
            let _ = writeln!(j, "  \"schema_version\": 1,");
            let _ = writeln!(j, "  \"metadata\": {{");
            let _ = writeln!(j, "    \"workload\": {},", json_escape(&workload));
            let _ = writeln!(j, "    \"device\": {},", json_escape(renderer.device_name()));
            let _ = writeln!(j, "    \"driver\": {},", json_escape(&renderer.driver_info()));
            let _ = writeln!(j, "    \"scale\": {scale},");
            let _ = writeln!(j, "    \"top_resolution\": [{}, {}],", 400 * scale, 240 * scale);
            let _ = writeln!(j, "    \"bottom_resolution\": [{}, {}],", 320 * scale, 240 * scale);
            let _ = writeln!(j, "    \"top_only\": {top_only},");
            let _ = writeln!(j, "    \"headless\": true,");
            let _ = writeln!(j, "    \"readback\": {do_readback},");
            let _ = writeln!(j, "    \"total_refreshes\": {frames},");
            let _ = writeln!(j, "    \"warmup_refreshes\": {warmup},");
            let _ = writeln!(j, "    \"measured_refreshes\": {},", steady.len());
            let _ = writeln!(j, "    \"top_drawn\": {drawn},");
            let _ = writeln!(j, "    \"bottom_drawn\": {below_drawn},");
            let _ = writeln!(j, "    \"settings\": {{");
            let _ = writeln!(j, "      \"af\": {active_af:.1},");
            let _ = writeln!(j, "      \"lod_bias\": {active_lod:.2},");
            let _ = writeln!(j, "      \"aa\": {active_aa},");
            let _ = writeln!(j, "      \"ao\": {active_ao:.2},");
            let _ = writeln!(j, "      \"shadow_resolution\": {active_shadow_res},");
            let _ = writeln!(j, "      \"rt_shadows\": {active_rt_shadows},");
            let _ = writeln!(j, "      \"rt_reflections\": {active_rt_refl:.2},");
            let _ = writeln!(j, "      \"motion_blur\": {active_mb},");
            let _ = writeln!(j, "      \"chromatic_aberration\": {active_ca},");
            let _ = writeln!(j, "      \"film_grain\": {active_grain}");
            let _ = writeln!(j, "    }}");
            let _ = writeln!(j, "  }},");
            let _ = writeln!(j, "  \"frame_pacing\": {{");
            let _ = writeln!(j, "    \"end_to_end\": {},", duration_stats_json(&frame_stats));
            let _ = writeln!(j, "    \"stddev_ms\": {frame_stddev:.4},");
            let _ = writeln!(j, "    \"mean_fps\": {mean_fps:.2},");
            let _ = writeln!(j, "    \"p50_fps\": {p50_fps:.2},");
            let _ = writeln!(j, "    \"p95_low_fps\": {p95_low_fps:.2},");
            let _ = writeln!(j, "    \"over_16_67ms\": {stutter_16},");
            let _ = writeln!(j, "    \"over_25ms\": {stutter_25},");
            let _ = writeln!(j, "    \"over_33_33ms\": {stutter_33},");
            let _ = writeln!(j, "    \"bottleneck\": {}", json_escape(bound_class));
            let _ = writeln!(j, "  }},");
            let _ = writeln!(j, "  \"cpu_execution\": {{");
            let _ = writeln!(j, "    \"total\": {},", duration_stats_json(&cpu_exec_stats));
            let _ = writeln!(j, "    \"game\": {},", duration_stats_json(&part_stats(Part::Game)));
            let _ = writeln!(j, "    \"sites\": {},", duration_stats_json(&part_stats(Part::Sites)));
            let _ = writeln!(j, "    \"models\": {},", duration_stats_json(&part_stats(Part::Models)));
            let _ = writeln!(j, "    \"materials\": {},", duration_stats_json(&part_stats(Part::Materials)));
            let _ = writeln!(j, "    \"lists\": {},", duration_stats_json(&part_stats(Part::Lists)));
            let _ = writeln!(j, "    \"sync\": {},", duration_stats_json(&part_stats(Part::Sync)));
            let _ = writeln!(j, "    \"textures\": {},", duration_stats_json(&part_stats(Part::Textures)));
            let _ = writeln!(j, "    \"adapter\": {},", duration_stats_json(&part_stats(Part::Adapter)));
            let _ = writeln!(j, "    \"renderer_resource_upload\": {},", duration_stats_json(&rcpu_stats(|c| c.resource_upload_ms)));
            let _ = writeln!(j, "    \"renderer_scene_prep\": {},", duration_stats_json(&rcpu_stats(|c| c.scene_prep_ms)));
            let _ = writeln!(j, "    \"renderer_descriptors\": {},", duration_stats_json(&rcpu_stats(|c| c.descriptors_ms)));
            let _ = writeln!(j, "    \"renderer_pipelines\": {},", duration_stats_json(&rcpu_stats(|c| c.pipelines_ms)));
            let _ = writeln!(j, "    \"renderer_rt_prep\": {},", duration_stats_json(&rcpu_stats(|c| c.rt_prep_ms)));
            let _ = writeln!(j, "    \"renderer_cmd_record\": {},", duration_stats_json(&rcpu_stats(|c| c.cmd_record_ms)));
            let _ = writeln!(j, "    \"renderer_submit\": {}", duration_stats_json(&rcpu_stats(|c| c.submit_ms)));
            let _ = writeln!(j, "  }},");
            let _ = writeln!(j, "  \"cpu_waiting\": {{");
            let _ = writeln!(j, "    \"total\": {},", duration_stats_json(&cpu_wait_stats));
            let _ = writeln!(j, "    \"fence_wait\": {},", duration_stats_json(&rcpu_stats(|c| c.fence_wait_ms)));
            let _ = writeln!(j, "    \"acquire_wait\": {},", duration_stats_json(&rcpu_stats(|c| c.acquire_wait_ms)));
            let _ = writeln!(j, "    \"present_wait\": {}", duration_stats_json(&rcpu_stats(|c| c.present_wait_ms)));
            let _ = writeln!(j, "  }},");
            let _ = writeln!(j, "  \"gpu_top\": {},", gpu_summary_json(&top_gpu_summary));
            let _ = writeln!(j, "  \"gpu_bottom\": {},", gpu_summary_json(&bottom_gpu_summary));
            let _ = writeln!(j, "  \"workload_counters\": {{");
            let _ = writeln!(j, "    \"draws_total_mean\": {:.2},", avg_u32(|c| c.draws_total));
            let _ = writeln!(j, "    \"draws_total_max\": {},", max_u32(|c| c.draws_total));
            let _ = writeln!(j, "    \"draws_opaque_mean\": {:.2},", avg_u32(|c| c.draws_opaque));
            let _ = writeln!(j, "    \"draws_translucent_mean\": {:.2},", avg_u32(|c| c.draws_translucent));
            let _ = writeln!(j, "    \"draws_flat_mean\": {:.2},", avg_u32(|c| c.draws_flat));
            let _ = writeln!(j, "    \"draws_filter_mean\": {:.2},", avg_u32(|c| c.draws_filter));
            let _ = writeln!(j, "    \"draws_overlay_mean\": {:.2},", avg_u32(|c| c.draws_overlay));
            let _ = writeln!(j, "    \"rt_instances_mean\": {:.2},", avg_u32(|c| c.rt_instances));
            let _ = writeln!(j, "    \"meshes_uploaded_steady\": {},", sum_u32(|c| c.meshes_uploaded));
            let _ = writeln!(j, "    \"textures_uploaded_steady\": {},", sum_u32(|c| c.textures_uploaded));
            let _ = writeln!(j, "    \"descriptor_hits_steady\": {},", sum_u32(|c| c.descriptor_hits));
            let _ = writeln!(j, "    \"descriptor_misses_steady\": {},", sum_u32(|c| c.descriptor_misses));
            let _ = writeln!(j, "    \"pipeline_hits_steady\": {},", sum_u32(|c| c.pipeline_hits));
            let _ = writeln!(j, "    \"pipeline_misses_steady\": {},", sum_u32(|c| c.pipeline_misses));
            let _ = writeln!(j, "    \"gpu_resident_meshes\": {},", renderer.uploaded_mesh_count());
            let _ = writeln!(j, "    \"gpu_resident_textures\": {},", renderer.uploaded_texture_count());
            let _ = writeln!(j, "    \"gpu_descriptor_sets\": {},", renderer.descriptor_set_count());
            let _ = writeln!(j, "    \"transitions\": {transitions},");
            let _ = writeln!(j, "    \"cuts\": {cuts},");
            let _ = writeln!(j, "    \"reclaimed\": {total_reclaimed},");
            let _ = writeln!(j, "    \"pending_retirements\": {pending}");
            let _ = writeln!(j, "  }}");
            j.push_str("}\n");

            if let Some(parent) = std::path::Path::new(&json_path).parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            std::fs::write(&json_path, j)
                .map_err(|e| format!("writing KIU_BENCH_JSON {json_path}: {e}"))?;
        }
    }

    // Per-frame CSV output if KIU_BENCH_CSV is set.
    if let Ok(csv_path) = std::env::var("KIU_BENCH_CSV") {
        if !csv_path.is_empty() {
            let mut csv = String::with_capacity(samples.len() * 180);
            csv.push_str("refresh,warmup,frame_total_ms,cpu_exec_ms,cpu_wait_ms,game_ms,lists_ms,textures_ms,adapter_ms,rcpu_upload_ms,rcpu_prep_ms,rcpu_desc_ms,rcpu_pipe_ms,rcpu_rt_ms,rcpu_rec_ms,rcpu_sub_ms,fence_wait_ms,top_gpu_ms,top_opaque_ms,top_overlays_ms,bottom_gpu_ms,draws_opaque,draws_trn,draws_flat,draws_hud\n");
            for (idx, s) in samples.iter().enumerate() {
                let is_warmup = u8::from(idx < warmup);
                let _ = writeln!(
                    csv,
                    "{},{},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{},{},{},{}",
                    s.refresh_index,
                    is_warmup,
                    s.frame_total_ms,
                    s.cpu_exec_ms(),
                    s.cpu_wait_ms(),
                    s.parts_ms[Part::Game as usize],
                    s.parts_ms[Part::Lists as usize],
                    s.parts_ms[Part::Textures as usize],
                    s.parts_ms[Part::Adapter as usize],
                    s.top_cpu.resource_upload_ms,
                    s.top_cpu.scene_prep_ms,
                    s.top_cpu.descriptors_ms,
                    s.top_cpu.pipelines_ms,
                    s.top_cpu.rt_prep_ms,
                    s.top_cpu.cmd_record_ms,
                    s.top_cpu.submit_ms,
                    s.top_cpu.fence_wait_ms,
                    if s.top_drawn && s.top_gpu.supported { s.top_gpu.total_ms } else { 0.0 },
                    if s.top_drawn { s.top_gpu.pass_ms(kiu_renderer::GpuPass::Opaque) } else { 0.0 },
                    if s.top_drawn { s.top_gpu.pass_ms(kiu_renderer::GpuPass::Overlays) } else { 0.0 },
                    if s.bottom_drawn && s.bottom_gpu.supported { s.bottom_gpu.total_ms } else { 0.0 },
                    s.top_cpu.draws_opaque,
                    s.top_cpu.draws_translucent,
                    s.top_cpu.draws_flat,
                    s.top_cpu.draws_overlay,
                );
            }
            if let Some(parent) = std::path::Path::new(&csv_path).parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            std::fs::write(&csv_path, csv)
                .map_err(|e| format!("writing KIU_BENCH_CSV {csv_path}: {e}"))?;
        }
    }

    if skip_emu_top {
        system.gpu.set_extra_unseen_target(None);
    }
    // the renderer and what it uploaded go together
    probe.resources = None;
    Ok(())
}

/// Prints what each mesh of the frames is taken for, once for all draws that are the same, with tabs between:
/// `surface`, the place, the screen, the name, the draws, then the properties, each with where it comes from.
pub fn surfaces(
    system: &mut System,
    probe: &mut Owners,
    input: InputState,
    frames: u32,
    frame: &mut u64,
    place: &str,
) -> Result<(), String> {
    begin(system, probe)?;
    let (mut found, mut pictures, mut failures) = (BTreeMap::<String, u32>::new(), 0, 0);
    for _ in 0..frames {
        let made = refresh(system, probe, input, frame)?;
        let Some(live) = live(probe) else { continue };
        for (screen, made) in [("top", made), ("bottom", live.take_below())] {
            let snapshot = match made {
                Some(Ok(snapshot)) => snapshot,
                Some(Err(_)) => {
                    failures += 1;
                    continue;
                }
                None => continue,
            };
            pictures += 1;
            let screen = if snapshot.is_menu {
                format!("{screen} menu")
            } else {
                screen.into()
            };
            let Some(view) = snapshot.eye_view(Eye::Left) else {
                continue;
            };
            for (at, draw) in view.draws.iter().enumerate() {
                let s = view.surface(at);
                let name = s
                    .material
                    .or(s.model)
                    .and_then(|id| live.feed.name(id))
                    .unwrap_or("?");
                let size = draw
                    .world_bounds
                    .map_or(0.0, |bounds| bounds.extents().into_iter().fold(0.0, f32::max));
                let line = format!(
                    "{screen}\t{name}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:.3} {:?}\t{}",
                    s.role.value,
                    s.motion.value,
                    s.layer.value,
                    s.coverage.value,
                    s.substance.value,
                    s.double_sided.value,
                    s.receives_shadow.value,
                    s.casts_shadow.value,
                    s.visible_to_rays.value,
                    s.reflects.value,
                    s.reflectivity.value,
                    s.reflectivity.origin,
                    if size > 2000.0 {
                        "far"
                    } else if size > 300.0 {
                        "large"
                    } else {
                        "small"
                    },
                );
                *found.entry(line).or_default() += 1;
            }
        }
    }
    println!(
        "  {place}: {pictures} pictures, {failures} left out, {} kinds of draws",
        found.len()
    );
    for (line, count) in found {
        println!("surface\t{place}\t{count}\t{line}");
    }
    probe.resources = None;
    Ok(())
}

/// The middle and the 95th percentile.
pub fn spread(times: &mut [f64]) -> String {
    times.sort_by(f64::total_cmp);
    let at = |share: f64| {
        times
            .get(((times.len() as f64 * share).ceil() as usize).max(1) - 1)
            .copied()
            .unwrap_or(f64::NAN)
    };
    format!("{:.2} ms (95th percentile {:.2})", at(0.5), at(0.95))
}
