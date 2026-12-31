//! Measures where a live refresh's time goes and whether it keeps the console's pace.
//! docs/reconstruction/r5-pacing.md has the results and explains the parts.
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kiu_engine::identity::Eye;
use kiu_engine::scene::GpuFenceToken;
pub use kiu_live::watch::{PARTS, start, stop};
use kiu_renderer::present::fnv1a_64;
use kiu_renderer::{ProjectionMode, Sampled, UnlitRenderer, Waits};
use zakuro_common::slow_frames;
use zakuro_core::kernel::thread::CPU_CLOCK_HZ;
use zakuro_core::services::hid::InputState;

use super::System;
use super::live::{self, CLEAR};
use super::owners::{self, Owners};
use super::timing::{FrameInputEvaluation, InputSequence};

/// further behind than this, the game slows down instead of catching up
const MOST_BEHIND: Duration = Duration::from_millis(100);
/// what the window of `play` opens with, and so what its two screens are drawn at
const TOP: [u32; 2] = [800, 480];
const BOTTOM: [u32; 2] = [640, 480];
/// the stages of drawing are printed when it takes longer
const SLOW_DRAWING: Duration = Duration::from_millis(20);

/// When the game's refreshes are due. The game's clock sets the pace, not the display's.
pub struct Clock {
    pub due: Instant,
    period: Duration,
    /// refreshes that were done after the next one was due
    pub late: u32,
    /// how long the game was held back in all, for being too far behind to catch up
    pub slipped: Duration,
}

impl Clock {
    pub fn new(now: Instant) -> Clock {
        Clock { due: now, period: Duration::from_secs_f64(1.0 / zakuro_core::CONSOLE_REFRESH_HZ), late: 0, slipped: Duration::ZERO }
    }

    /// The refresh that was due is done. Gives how far behind the next one is.
    pub fn done(&mut self, now: Instant) -> Duration {
        self.due += self.period;
        let behind = now.saturating_duration_since(self.due);
        self.late += u32::from(!behind.is_zero());
        if behind > MOST_BEHIND {
            self.slipped += behind;
            self.due = now;
        }
        behind
    }
}

/// What was measured of each refresh, as lines of a table.
pub struct Table {
    path: PathBuf,
    text: String,
    rows: u32,
}

/// One refresh.
#[derive(Default)]
pub struct Row {
    pub parts: [Duration; PARTS],
    pub behind: Duration,
    /// instructions the interpreter ran
    pub interpreted: u64,
    /// pictures of the two screens that were made, and that could not be
    pub made: u32,
    pub refused: u32,
    /// from the first draw call to the last one's return, none if nothing was drawn
    pub draw: Option<Duration>,
    pub waits: Waits,
    /// a battle was being played, not a menu, loading or a movie
    pub battle: bool,
    /// of the parts and the draw, waiting for the emulator's GPU work; none unless slow frames are kept
    pub gpu_wait: Duration,
}

impl Table {
    pub fn new(path: PathBuf) -> Table {
        let text = "refresh,game,sites,models,materials,lists,sync,textures,adapter,behind,interpreted,made,refused,draw,fence,upload,acquire,present,battle,gpu_wait\n".into();
        Table { path, text, rows: 0 }
    }

    pub fn push(&mut self, row: Row) {
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        let _ = write!(self.text, "{}", self.rows);
        for time in row.parts.into_iter().chain([row.behind]) {
            let _ = write!(self.text, ",{:.4}", ms(time));
        }
        let _ = write!(self.text, ",{},{},{},", row.interpreted, row.made, row.refused);
        if let Some(draw) = row.draw {
            let _ = write!(self.text, "{:.4}", ms(draw));
        }
        let Waits { fence, upload, acquire, present } = row.waits;
        for time in [fence, upload, acquire, present] {
            let _ = write!(self.text, ",{:.4}", ms(time));
        }
        let _ = writeln!(self.text, ",{},{:.4}", u8::from(row.battle), ms(row.gpu_wait));
        self.rows += 1;
    }

    pub fn save(self) -> Result<(), String> {
        std::fs::write(&self.path, self.text).map_err(|error| format!("{}: {error}", self.path.display()))
    }
}

/// How much of the probe runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Probing {
    /// none, and all of the game that can be runs recompiled
    Off,
    /// none, but the functions it stops in are interpreted
    Sites,
    /// all, and scenes are made but not drawn
    Probe,
    /// both screens are drawn too
    Draw,
    /// they are drawn as the game's window has them drawn, with the effects `KIU_NATIVE_` variables ask for
    Native,
}

impl Probing {
    pub fn named(name: &str) -> Option<Probing> {
        Some(match name {
            "off" => Probing::Off,
            "sites" => Probing::Sites,
            "probe" => Probing::Probe,
            "draw" => Probing::Draw,
            "native" => Probing::Native,
            _ => return None,
        })
    }
}

/// Has the mouse do what a scripted input asks for.
pub fn steer(system: &mut System, input: &FrameInputEvaluation) {
    let frames = system.frames;
    if let Some((x, y)) = input.aim_delta {
        let mouse = system.aim_mouse.get_or_insert_with(Default::default);
        mouse.captured = true;
        mouse.add(x, y);
    }
    if input.trigger_dodge {
        system.aim_mouse.get_or_insert_with(Default::default).dodge(frames);
    }
    if input.trigger_power {
        system.aim_mouse.get_or_insert_with(Default::default).use_power(frames);
    }
}

/// A reason without the addresses and counts in it, which differ each time.
fn without_numbers(reason: &str) -> String {
    let word = |word: &str| if word.contains(|c: char| c.is_ascii_digit()) { "#".to_owned() } else { word.to_owned() };
    reason.split(' ').map(word).collect::<Vec<_>>().join(" ")
}

/// Writes the state after a refused picture, and what the emulator shows, beside the table.
fn keep_refused(system: &mut System, table: &Path, refresh: u32, reason: &str) -> Result<(), String> {
    let name = format!("{}-refused-{refresh}", table.file_stem().unwrap_or_default().to_string_lossy());
    println!("  {name}: {reason}");
    for (screen, suffix) in [(zakuro_common::Screen::Top, "top"), (zakuro_common::Screen::Bottom, "bottom")] {
        // the ones that stay on the GPU too
        let (image, width, height) = system.read_screen_scaled(screen);
        super::write_ppm(&table.with_file_name(format!("{name}_{suffix}.ppm")), width, height, &image);
    }
    std::fs::write(table.with_file_name(format!("{name}.state")), system.save_state()?).map_err(|error| error.to_string())
}

/// Runs refreshes at the console's pace without a window, and writes what each took to `path`.
/// `sequence` starts over whenever it ends. `checks` doesn't keep the pace, and prints a digest of each picture that
/// [`Probing::Draw`] draws. `kept` has the renderer of [`Probing::Native`], which goes on from one run to the next.
#[allow(clippy::too_many_arguments)]
pub fn measure(system: &mut System, probe: &mut Owners, input: InputState, frame: &mut u64, refreshes: u32, probing: Probing, path: &Path, sequence: &InputSequence, checks: bool, kept: &mut Option<UnlitRenderer>) -> Result<(), String> {
    let has_probe = matches!(probing, Probing::Probe | Probing::Draw | Probing::Native);
    match probing {
        Probing::Off => {}
        Probing::Sites => owners::check(system)?,
        Probing::Probe | Probing::Draw | Probing::Native => live::begin(system, probe)?,
    }
    // as the port does with Native only
    let is_undrawn = has_probe && std::env::var("KIU_NATIVE_ONLY").as_deref() == Ok("1");
    system.gpu.set_undrawn(is_undrawn.then_some([zakuro_core::aim_mouse::LEFT_EYE, zakuro_core::aim_mouse::BOTTOM]));
    let mut renderer = match probing {
        Probing::Draw => Some(UnlitRenderer::new(TOP[0], TOP[1]).map_err(|error| error.to_string())?),
        Probing::Native if kept.is_none() => {
            let mut made = UnlitRenderer::new(400, 240).map_err(|error| error.to_string())?;
            live::configure(&mut made)?;
            // as the window has it by the time a battle starts, or without, as a picture that finds none made
            if std::env::var("KIU_NATIVE_AHEAD").as_deref() != Ok("0") {
                let began = Instant::now();
                made.make_pipelines_ahead();
                let count = made.pipelines_left();
                while made.pipelines_left() > 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
                println!("  {count} pipelines and passes made ahead in {:.2}s", began.elapsed().as_secs_f64());
            }
            Some(made)
        }
        Probing::Native => kept.take(),
        _ => None,
    };
    let scale = if matches!(probing, Probing::Native) { std::env::var("KIU_NATIVE_SCALE").ok().and_then(|scale| scale.parse::<u32>().ok()).unwrap_or(1).max(1) } else { 1 };
    let mut table = Table::new(path.to_path_buf());
    let tick = system.cycles_per_frame() as f64 / CPU_CLOCK_HZ as f64;
    // a second of rest after the last input
    let length = sequence.events.iter().map(|event| event.at_sec + event.duration_sec).fold(0.0, f64::max) + 1.0;
    let mut fired = vec![false; sequence.events.len()];
    let mut second = 0.0;
    let before = (system.cpu.cycles, system.gpu.command_lists, system.gpu.draw_calls, system.interpreted_instructions, system.recompiled_instructions);
    let callbacks = |s: &System| s.recompiled.as_ref().map_or(0, |library| library.fallbacks());
    let before_callbacks = callbacks(system);
    let mut refusals = std::collections::BTreeMap::<(&str, String), (u32, String)>::new();
    // KIUTRACE_KEEP_REFUSED=1 has the state and the emulator's screens of each new reason
    let keeps_refused = std::env::var("KIUTRACE_KEEP_REFUSED").as_deref() == Ok("1");
    let mut kept_reasons = std::collections::BTreeSet::new();
    let mut refused_now = Vec::new();
    let started = Instant::now();
    let mut clock = Clock::new(started);
    for _ in 0..refreshes {
        let input = sequence.evaluate_frame(input, second, tick, &mut fired);
        steer(system, &input);
        second += tick;
        if second >= length {
            second = 0.0;
            fired.fill(false);
        }
        if !checks {
            std::thread::sleep(clock.due.saturating_duration_since(Instant::now()));
        }

        let mut row = Row { interpreted: system.interpreted_instructions, ..Row::default() };
        slow_frames::begin_frame();
        start();
        let made = if has_probe {
            live::refresh(system, probe, input.hid, frame)?
        } else {
            if !super::run_frame(system, input.hid, frame) {
                return Err("the game stopped".into());
            }
            None
        };
        row.parts = stop();
        row.interpreted = system.interpreted_instructions - row.interpreted;
        row.behind = clock.done(Instant::now());
        // as the window does, so that it does not pile up
        system.take_audio();

        if let Some(live) = live::live(probe).filter(|_| has_probe) {
            let _span = slow_frames::span(slow_frames::Kind::Render, 0, 0);
            let pictures = [(live.take_below(), BOTTOM), (made, TOP)];
            let drawing = Instant::now();
            for (picture, size) in pictures {
                let snapshot = match picture {
                    Some(Ok(snapshot)) => snapshot,
                    Some(Err(reason)) => {
                        row.refused += 1;
                        let screen = if size == TOP { "top" } else { "bottom" };
                        if keeps_refused && kept_reasons.insert((screen, without_numbers(&reason))) {
                            refused_now.push(format!("{screen}: {reason}"));
                        }
                        let same = refusals.entry((screen, without_numbers(&reason))).or_insert((0, reason));
                        same.0 += 1;
                        continue;
                    }
                    None => continue,
                };
                row.made += 1;
                let Some(renderer) = &mut renderer else {
                    // nothing holds on to what the scenes had
                    live.fence = GpuFenceToken(live.fence.0 + 1);
                    continue;
                };
                let digest = if matches!(probing, Probing::Native) {
                    let (sampled, width) = if size == TOP { (Sampled::Own, 400) } else { (Sampled::Beside, 320) };
                    let drawn = renderer.draw_for_shaders(&mut live.feed.store, &snapshot, Eye::Left, CLEAR, ProjectionMode::PicaPivoted, sampled, [width * scale, 240 * scale]);
                    drawn.map_err(|error| error.to_string())?;
                    None
                } else {
                    renderer.resize(size[0], size[1]).map_err(|error| error.to_string())?;
                    let drawn = renderer.render_eye_with_mode(&mut live.feed.store, &snapshot, Eye::Left, CLEAR, ProjectionMode::PicaPivoted, None);
                    let drawn = std::hint::black_box(drawn.map_err(|error| error.to_string())?);
                    checks.then(|| fnv1a_64(&drawn.rgba8))
                };
                let cpu = renderer.last_cpu_timings();
                let time = |ms: f64| Duration::from_secs_f64(ms.max(0.0) / 1000.0);
                slow_frames::credit(slow_frames::Kind::GpuWait, 3, 0, time(cpu.fence_wait_ms));
                slow_frames::credit(slow_frames::Kind::Render, slow_frames::UPLOAD, cpu.meshes_uploaded + cpu.textures_uploaded, time(cpu.resource_upload_ms));
                slow_frames::credit(slow_frames::Kind::Render, slow_frames::PIPELINES, cpu.pipeline_misses, time(cpu.pipelines_ms));
                if let Some(digest) = digest {
                    println!("  picture {}x{} of refresh {}: {digest:016X}", size[0], size[1], table.rows);
                }
                if drawing.elapsed() > SLOW_DRAWING {
                    println!("  slow drawing at refresh {}, {:.1} ms so far: {cpu:?}", table.rows, drawing.elapsed().as_secs_f64() * 1000.0);
                }
                live.fence = renderer.last_fence();
                row.draw = Some(drawing.elapsed());
            }
            row.waits = renderer.as_mut().map(UnlitRenderer::take_waits).unwrap_or_default();
        }
        for reason in refused_now.drain(..) {
            keep_refused(system, path, table.rows, &reason)?;
        }
        row.battle = system.aim_mouse.as_ref().is_some_and(|mouse| mouse.in_battle(system.frames));
        let slow = slow_frames::end_frame(*frame, || system.slow_frame_context());
        super::sampling::frame_done(slow);
        row.gpu_wait = slow_frames::last(slow_frames::Kind::GpuWait);
        table.push(row);
    }
    if matches!(probing, Probing::Native) {
        *kept = renderer;
    }
    let seconds = started.elapsed().as_secs_f64();
    for ((screen, _), (count, reason)) in refusals {
        println!("  refused {count} pictures of the {screen} screen: {reason}");
    }
    println!("  {refreshes} refreshes in {seconds:.2}s, {} late, held back {:.0} ms", clock.late, clock.slipped.as_secs_f64() * 1000.0);
    // runs that did the same work agree in these
    println!(
        "  the game did {} cycles, {} command lists and {} draws; {} instructions interpreted, {} recompiled",
        system.cpu.cycles - before.0,
        system.gpu.command_lists - before.1,
        system.gpu.draw_calls - before.2,
        system.interpreted_instructions - before.3,
        system.recompiled_instructions - before.4,
    );
    // The recompiler's budget includes the instructions it delegated to the CPU.
    let delegated = callbacks(system).saturating_sub(before_callbacks);
    let native = (system.recompiled_instructions - before.4).saturating_sub(delegated);
    let total = native + delegated + (system.interpreted_instructions - before.3);
    if total > 0 {
        println!("  {delegated} single-instruction fallbacks inside recompiled code, {:.4}% of executed instructions native",
            100.0 * native as f64 / total as f64);
    }
    if has_probe {
        probe.resources = None;
    }
    table.save()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_refresh_is_caught_up_with_unless_it_is_too_late() {
        let start = Instant::now();
        let mut clock = Clock::new(start);
        let period = clock.period;
        assert_eq!(clock.done(start + period / 2), Duration::ZERO);
        assert_eq!(clock.done(start + period * 2 + Duration::from_millis(5)), Duration::from_millis(5));
        // the one after was quick enough to be on time again
        assert_eq!(clock.done(start + period * 2 + Duration::from_millis(9)), Duration::ZERO);
        assert_eq!((clock.late, clock.slipped, clock.due), (1, Duration::ZERO, start + period * 3));
        let late = start + Duration::from_secs(1);
        let behind = clock.done(late);
        assert_eq!((clock.late, clock.slipped, clock.due), (2, behind, late));
    }

    #[test]
    fn a_row_has_a_value_for_each_column() {
        let mut table = Table::new(PathBuf::new());
        table.push(Row { draw: Some(Duration::from_millis(2)), ..Row::default() });
        table.push(Row::default());
        let columns: Vec<usize> = table.text.lines().map(|line| line.split(',').count()).collect();
        assert_eq!(columns, [20; 3]);
    }
}
