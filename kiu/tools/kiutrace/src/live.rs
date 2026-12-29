//! Draws what kiu-live's probe makes of the running game, without a window.
//! docs/reconstruction/r5-live.md explains it.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use kiu_engine::identity::Eye;
pub use kiu_live::live::*;
use kiu_renderer::{GpuStatsAccumulator, GpuTimings, ProjectionMode, UnlitRenderer};
use zakuro_core::services::hid::InputState;

use super::System;
use super::owners::Owners;

/// every picture so far had something drawn all over
pub const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Draws each picture of both screens at the console's size (or `KIU_NATIVE_SCALE`×) without a window, and counts those that could not be made.
pub fn draw(system: &mut System, probe: &mut Owners, input: InputState, frames: u32, frame: &mut u64, name: Option<PathBuf>) -> Result<(), String> {
    begin(system, probe)?;
    let scale = std::env::var("KIU_NATIVE_SCALE").ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(1).max(1);
    let top_only = std::env::var("KIU_NATIVE_TOP_ONLY").as_deref() == Ok("1");
    let mut renderer = UnlitRenderer::new(400 * scale, 240 * scale).map_err(|error| error.to_string())?;
    let env_bool = |key: &str| matches!(std::env::var(key).ok().as_deref(), Some("1" | "true" | "TRUE" | "on" | "ON"));
    if let Some(af) = std::env::var("KIU_NATIVE_AF").ok().and_then(|v| v.parse::<f32>().ok()) {
        renderer.set_max_anisotropy(af).map_err(|error| error.to_string())?;
    }
    if let Some(bias) = std::env::var("KIU_NATIVE_LOD_BIAS").ok().and_then(|v| v.parse::<f32>().ok()) {
        renderer.set_mip_lod_bias(bias).map_err(|error| error.to_string())?;
    }
    if let Some(aa) = std::env::var("KIU_NATIVE_AA").ok().and_then(|v| v.parse::<u32>().ok()) {
        renderer.set_anti_aliasing(aa).map_err(|error| error.to_string())?;
    }
    if let Some(ao) = std::env::var("KIU_NATIVE_AO").ok().and_then(|v| v.parse::<f32>().ok()) {
        renderer.set_ambient_occlusion(ao);
    }
    match std::env::var("KIU_NATIVE_SHADOWS").ok().as_deref() {
        Some("rt" | "RT") => {
            renderer.set_ray_traced_shadows(true);
            renderer.set_shadow_resolution(0);
        }
        Some(v) => {
            if let Ok(res) = v.parse::<u32>() {
                renderer.set_ray_traced_shadows(false);
                renderer.set_shadow_resolution(res);
            }
        }
        None => {}
    }
    if let Some(refl) = std::env::var("KIU_NATIVE_RT_REFL").ok().and_then(|v| v.parse::<f32>().ok()) {
        renderer.set_ray_traced_reflections(refl);
    }
    if env_bool("KIU_NATIVE_MOTION_BLUR") {
        renderer.set_motion_blur(true);
    }
    if env_bool("KIU_NATIVE_CHROMATIC_ABERRATION") {
        renderer.set_chromatic_aberration(true);
    }
    if env_bool("KIU_NATIVE_FILM_GRAIN") {
        renderer.set_film_grain(true);
    }
    let mut total_reclaimed = 0usize;
    if let Some(live) = live(probe) {
        // Any prior headless renderer was dropped before this command, so drain its retirements
        // and sync fence tracking to the new renderer.
        total_reclaimed += live.feed.store.reclaim_completed(live.fence).len();
        live.fence = renderer.last_fence();
    }
    let (mut drawn, mut below_drawn, mut failures) = (0, 0, BTreeMap::<String, u32>::new());
    let (mut ran, mut drew, mut gpu_samples) = (Vec::new(), Vec::new(), Vec::<GpuTimings>::new());
    for _ in 0..frames {
        let started = Instant::now();
        let made = refresh(system, probe, input, frame)?;
        ran.push(started.elapsed().as_secs_f64() * 1000.0);
        let Some(live) = live(probe) else { continue };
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
            renderer.resize((if is_top { 400 } else { 320 }) * scale, 240 * scale).map_err(|error| error.to_string())?;
            let started = Instant::now();
            let picture = renderer
                .render_eye_with_mode(&mut live.feed.store, &snapshot, Eye::Left, CLEAR, ProjectionMode::PicaPivoted, None)
                .map_err(|error| error.to_string())?;
            live.fence = renderer.last_fence();
            if is_top {
                drew.push(started.elapsed().as_secs_f64() * 1000.0);
                let gpu = renderer.last_gpu_timings();
                if gpu.supported {
                    gpu_samples.push(gpu);
                }
                drawn += 1;
            } else {
                below_drawn += 1;
            }
            if let Some(name) = &name {
                // the refresh that ended with it
                let is_flat = snapshot.eye_view(Eye::Left).is_none_or(|view| view.draws.is_empty());
                let (kind, number) = match (is_top, is_flat) {
                    (true, false) => ("", snapshot.tick),
                    (true, true) => ("flat_", *frame),
                    _ => (screen, *frame),
                };
                let file = format!("{}_{kind}{number}.ppm", name.display());
                picture.write_ppm(file.as_ref()).map_err(|error| error.to_string())?;
            }
        }
    }
    let (transitions, cuts, pending) = live(probe).map_or((0, 0, 0), |live| {
        total_reclaimed += renderer.reclaim_retired(&mut live.feed.store);
        (live.transitions, live.cuts, live.feed.store.pending_retirement_count())
    });
    println!("  {below_drawn} pictures of the bottom screen");
    println!("  {drawn} pictures drawn live in {frames} refreshes, the game took {}, drawing {}", spread(&mut ran), spread(&mut drew));
    if !gpu_samples.is_empty() {
        let skip = if gpu_samples.len() > 6 { 3 } else { 0 };
        let mut acc = GpuStatsAccumulator::new();
        for &sample in &gpu_samples[skip..] {
            acc.push(sample);
        }
        let summary = acc.summarize();
        if summary.valid_frames > 0 {
            let t = summary.total;
            println!(
                "  GPU total ({} frames, {} warmup skipped, {} dup skipped): mean={:.3} p50={:.3} p95={:.3} p99={:.3} max={:.3} ms{}",
                summary.valid_frames,
                skip,
                summary.duplicate_frames_skipped,
                t.mean_ms,
                t.p50_ms,
                t.p95_ms,
                t.p99_ms,
                t.max_ms,
                if summary.overlapping_frames > 0 {
                    format!(" [overlap: {} frames, max {:.3} ms]", summary.overlapping_frames, summary.max_overlap_ms)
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
    }
    println!(
        "  on the GPU: {} meshes, {} textures, {} descriptors; transitions={transitions}, cuts={cuts}, reclaimed={total_reclaimed}, pending={pending}",
        renderer.uploaded_mesh_count(),
        renderer.uploaded_texture_count(),
        renderer.descriptor_set_count(),
    );
    for (failure, count) in failures {
        println!("  {count} pictures left out: {failure}");
    }
    // the renderer and what it uploaded go together
    probe.resources = None;
    Ok(())
}

/// Prints what each mesh of the frames is taken for, once for all draws that are the same, with tabs between:
/// `surface`, the place, the screen, the name, the draws, then the properties, each with where it comes from.
pub fn surfaces(system: &mut System, probe: &mut Owners, input: InputState, frames: u32, frame: &mut u64, place: &str) -> Result<(), String> {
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
            let screen = if snapshot.is_menu { format!("{screen} menu") } else { screen.into() };
            let Some(view) = snapshot.eye_view(Eye::Left) else { continue };
            for (at, draw) in view.draws.iter().enumerate() {
                let s = view.surface(at);
                let name = s.material.or(s.model).and_then(|id| live.feed.name(id)).unwrap_or("?");
                let size = draw.world_bounds.map_or(0.0, |bounds| bounds.extents().into_iter().fold(0.0, f32::max));
                let line = format!(
                    "{screen}\t{name}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{:.3} {:?}\t{}",
                    s.role.value, s.motion.value, s.layer.value, s.coverage.value, s.substance.value, s.double_sided.value,
                    s.receives_shadow.value, s.casts_shadow.value, s.visible_to_rays.value, s.reflects.value, s.reflectivity.value, s.reflectivity.origin,
                    if size > 2000.0 { "far" } else if size > 300.0 { "large" } else { "small" },
                );
                *found.entry(line).or_default() += 1;
            }
        }
    }
    println!("  {place}: {pictures} pictures, {failures} left out, {} kinds of draws", found.len());
    for (line, count) in found {
        println!("surface\t{place}\t{count}\t{line}");
    }
    probe.resources = None;
    Ok(())
}

/// Prints what each flat draw of the frames reads and how, once for all that are the same, with tabs between:
/// `overlay`, the place, the draws, the screen, the picture and its sizes, the texels for each of the console's pixels,
/// the filter, the blending, the quads and where they are.
pub fn overlays(system: &mut System, probe: &mut Owners, input: InputState, frames: u32, frame: &mut u64, place: &str) -> Result<(), String> {
    begin(system, probe)?;
    let mut found = BTreeMap::<String, u32>::new();
    for _ in 0..frames {
        let made = refresh(system, probe, input, frame)?;
        let Some(live) = live(probe) else { continue };
        for (screen, made) in [("top", made), ("bottom", live.take_below())] {
            let Some(Ok(snapshot)) = made else { continue };
            let Some(view) = snapshot.eye_view(Eye::Left) else { continue };
            for batch in &view.overlays {
                let texture = batch.texture.and_then(|key| live.feed.store.texture(key));
                let size = texture.map_or([0; 2], |t| [t.width(), t.height()]);
                let unit = batch.material.texture_units[0];
                let filter = unit.map_or("-".into(), |u| format!("{}/{} mips={} {:?} bias={} {:?}", if u.filter.linear_magnify { "linear" } else { "nearest" }, if u.filter.linear_minify { "linear" } else { "nearest" }, u.filter.linear_mipmaps, u.filter.levels, u.filter.bias, u.wrap));
                let quad = &batch.quads[0];
                let across = |points: &[[f32; 2]; 4], to: usize, by: [f32; 2]| ((points[to][0] - points[0][0]) * by[0]).hypot((points[to][1] - points[0][1]) * by[1]);
                let ratio = [1, 2].map(|to| across(&quad.uvs, to, size.map(|v| v as f32)) / across(&quad.corners, to, [1.0; 2]));
                let line = format!(
                    "{screen}\t{:?}\t{:016X} {}x{} levels={}\t{:.2}x{:.2}\t{filter}\t{:?}\tquads={} at {:.2?} uv {:.4?} color {:.2?}",
                    0, batch.texture.map_or(0, |key| key.0), size[0], size[1], texture.map_or(0, |t| t.mip_levels().len()),
                    ratio[0], ratio[1], batch.material.blend, batch.quads.len(), [quad.corners[0], quad.corners[3]], [quad.uvs[0], quad.uvs[3]], quad.colors[0],
                );
                *found.entry(line).or_default() += 1;
            }
        }
    }
    for (line, count) in found {
        println!("overlay\t{place}\t{count}\t{line}");
    }
    probe.resources = None;
    Ok(())
}

/// The middle and the 95th percentile.
pub fn spread(times: &mut [f64]) -> String {
    times.sort_by(f64::total_cmp);
    let at = |share: f64| times.get(((times.len() as f64 * share).ceil() as usize).max(1) - 1).copied().unwrap_or(f64::NAN);
    format!("{:.2} ms (95th percentile {:.2})", at(0.5), at(0.95))
}
