//! Repeatable timing measurement, refresh-rate pacing math, scripted
//! simulation-time input sequences, and JSON reporting for `kiutrace`.

use std::fmt::Write as _;

use zakuro_core::kernel::thread::CPU_CLOCK_HZ;
use zakuro_core::services::hid::{InputState, PadState};
use zakuro_core::{CYCLES_PER_FRAME, HostTimings};

/// Standard refresh rates compared by the timing baseline harness.
pub const STANDARD_REFRESH_RATES: [f64; 4] = [30.0, 60.0, 120.0, 144.0];

/// Schema version written into every JSON timing report.
pub const TIMING_SCHEMA_VERSION: u32 = 1;

/// Guest CPU cycles per refresh at `target_hz`, matching `System::set_refresh_hz`.
pub fn refresh_cycles(target_hz: f64) -> u64 {
    let hz = if target_hz.is_finite() && target_hz > 0.0 {
        target_hz
    } else {
        zakuro_core::CONSOLE_REFRESH_HZ
    };
    ((CPU_CLOCK_HZ as f64 / hz).round() as u64).max(1)
}

/// Host frame budget in milliseconds for `target_hz`.
pub fn frame_budget_ms(target_hz: f64) -> f64 {
    let hz = if target_hz.is_finite() && target_hz > 0.0 {
        target_hz
    } else {
        zakuro_core::CONSOLE_REFRESH_HZ
    };
    1000.0 / hz
}

/// Number of frames required to cover `duration_secs` of simulation time at `target_hz`.
pub fn frames_for_duration(target_hz: f64, duration_secs: f64) -> u32 {
    if !target_hz.is_finite() || target_hz <= 0.0 || !duration_secs.is_finite() || duration_secs <= 0.0 {
        return 0;
    }
    (duration_secs * target_hz).round().max(1.0) as u32
}

/// Expected variable-step value (in console frames, clamped to `[0.25, 2.0]`)
/// for a steady refresh at `target_hz`, matching `variable_step::frames_between`.
pub fn expected_variable_step(target_hz: f64) -> f32 {
    let cycles = refresh_cycles(target_hz);
    ((cycles as f64 / CYCLES_PER_FRAME as f64) as f32).clamp(0.25, 2.0)
}

/// Estimated display refreshes missed by a frame whose host time was `host_ms`
/// against a refresh budget of `budget_ms`.
pub fn estimated_dropped_refreshes(host_ms: f64, budget_ms: f64) -> u64 {
    if !host_ms.is_finite() || !budget_ms.is_finite() || budget_ms <= 0.0 || host_ms <= budget_ms {
        return 0;
    }
    ((host_ms / budget_ms).ceil() as u64).saturating_sub(1)
}

/// Summary statistics for a series of millisecond durations.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameTimeStats {
    pub count: usize,
    pub min_ms: f64,
    pub avg_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub stddev_ms: f64,
}

impl FrameTimeStats {
    pub fn from_samples(samples: &[f64]) -> Self {
        if samples.is_empty() {
            return Self {
                count: 0,
                min_ms: 0.0,
                avg_ms: 0.0,
                p50_ms: 0.0,
                p95_ms: 0.0,
                p99_ms: 0.0,
                max_ms: 0.0,
                stddev_ms: 0.0,
            };
        }
        let mut sorted: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
        if sorted.is_empty() {
            return Self::from_samples(&[]);
        }
        sorted.sort_by(|a, b| a.total_cmp(b));
        let n = sorted.len();
        let sum: f64 = sorted.iter().sum();
        let avg = sum / n as f64;
        let variance = sorted.iter().map(|v| {
            let d = v - avg;
            d * d
        }).sum::<f64>() / n as f64;
        Self {
            count: n,
            min_ms: sorted[0],
            avg_ms: avg,
            p50_ms: percentile_sorted(&sorted, 50.0),
            p95_ms: percentile_sorted(&sorted, 95.0),
            p99_ms: percentile_sorted(&sorted, 99.0),
            max_ms: sorted[n - 1],
            stddev_ms: variance.sqrt(),
        }
    }
}

/// Linear-interpolated percentile on a non-empty sorted slice (`p` in `0.0..=100.0`).
pub fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let p = p.clamp(0.0, 100.0);
    let rank = (p / 100.0) * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    let frac = rank - lo as f64;
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

/// One action inside a simulation-time input sequence.
#[derive(Debug, Clone, PartialEq)]
pub enum InputAction {
    /// Hold one or more 3DS buttons for `[at_sec, at_sec + duration_sec)`.
    Hold(PadState),
    /// Lean the Circle Pad (`x`, `y` in `-1.0..=1.0`) for `[at_sec, at_sec + duration_sec)`.
    Circle(f32, f32),
    /// Add mouse aim delta at (`dx_per_sec`, `dy_per_sec`) pixels/second during `[at_sec, at_sec + duration_sec)`.
    AimRate(f32, f32),
    /// Hold a bottom-screen touch at `(x, y)` during `[at_sec, at_sec + duration_sec)`.
    Touch(u16, u16),
    /// Tap Dodge once when simulation time crosses `at_sec`.
    Dodge,
    /// Tap Use Power once when simulation time crosses `at_sec`.
    Power,
}

impl InputAction {
    pub fn label(&self) -> &'static str {
        match self {
            InputAction::Hold(_) => "hold",
            InputAction::Circle(_, _) => "circle",
            InputAction::AimRate(_, _) => "aim",
            InputAction::Touch(_, _) => "touch",
            InputAction::Dodge => "dodge",
            InputAction::Power => "power",
        }
    }
}

/// A single timed input event in simulation seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedInput {
    pub at_sec: f64,
    pub duration_sec: f64,
    pub action: InputAction,
}

/// A repeatable sequence of inputs keyed by simulation seconds so the same
/// gameplay timeline runs across 30, 60, 120, and 144 Hz.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputSequence {
    pub events: Vec<TimedInput>,
}

/// Evaluated inputs for a single emulated frame.
#[derive(Debug, Clone, Default)]
pub struct FrameInputEvaluation {
    pub hid: InputState,
    pub aim_delta: Option<(f32, f32)>,
    pub trigger_dodge: bool,
    pub trigger_power: bool,
    /// Events whose `at_sec` first became active on this frame: `(event_index, action_label, sample_delay_ms)`.
    pub triggered_events: Vec<(usize, &'static str, f64)>,
}

impl InputSequence {
    /// Parses a line-based `.seq` text:
    /// `<at_sec> <duration_sec> <hold|circle|aim|touch|dodge|power> [args...]`
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut events = Vec::new();
        for (line_idx, raw) in text.lines().enumerate() {
            let line_no = line_idx + 1;
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let words: Vec<&str> = line.split_whitespace().collect();
            if words.len() < 3 {
                return Err(format!("line {line_no}: expected '<at_sec> <duration_sec> <action> [args...]'"));
            }
            let at_sec: f64 = words[0]
                .parse()
                .map_err(|_| format!("line {line_no}: invalid at_sec {:?}", words[0]))?;
            let duration_sec: f64 = words[1]
                .parse()
                .map_err(|_| format!("line {line_no}: invalid duration_sec {:?}", words[1]))?;
            if !at_sec.is_finite() || at_sec < 0.0 {
                return Err(format!("line {line_no}: at_sec must be finite and >= 0"));
            }
            if !duration_sec.is_finite() || duration_sec < 0.0 {
                return Err(format!("line {line_no}: duration_sec must be finite and >= 0"));
            }
            let action = match words[2].to_ascii_lowercase().as_str() {
                "hold" => {
                    if words.len() < 4 {
                        return Err(format!("line {line_no}: 'hold' requires at least one button name"));
                    }
                    let mut pad = PadState::empty();
                    for name in &words[3..] {
                        let b = parse_button(name)
                            .ok_or_else(|| format!("line {line_no}: unknown button {name:?}"))?;
                        pad |= b;
                    }
                    InputAction::Hold(pad)
                }
                "circle" => {
                    if words.len() < 5 {
                        return Err(format!("line {line_no}: 'circle' requires <x> <y>"));
                    }
                    let x: f32 = words[3]
                        .parse()
                        .map_err(|_| format!("line {line_no}: invalid circle x {:?}", words[3]))?;
                    let y: f32 = words[4]
                        .parse()
                        .map_err(|_| format!("line {line_no}: invalid circle y {:?}", words[4]))?;
                    if !x.is_finite() || !y.is_finite() {
                        return Err(format!("line {line_no}: circle coordinates must be finite"));
                    }
                    InputAction::Circle(x.clamp(-1.0, 1.0), y.clamp(-1.0, 1.0))
                }
                "aim" => {
                    if words.len() < 5 {
                        return Err(format!("line {line_no}: 'aim' requires <dx_per_sec> <dy_per_sec>"));
                    }
                    let dx: f32 = words[3]
                        .parse()
                        .map_err(|_| format!("line {line_no}: invalid aim dx {:?}", words[3]))?;
                    let dy: f32 = words[4]
                        .parse()
                        .map_err(|_| format!("line {line_no}: invalid aim dy {:?}", words[4]))?;
                    if !dx.is_finite() || !dy.is_finite() {
                        return Err(format!("line {line_no}: aim deltas must be finite"));
                    }
                    InputAction::AimRate(dx, dy)
                }
                "touch" => {
                    if words.len() < 5 {
                        return Err(format!("line {line_no}: 'touch' requires <x> <y>"));
                    }
                    let x: u16 = words[3]
                        .parse()
                        .map_err(|_| format!("line {line_no}: invalid touch x {:?}", words[3]))?;
                    let y: u16 = words[4]
                        .parse()
                        .map_err(|_| format!("line {line_no}: invalid touch y {:?}", words[4]))?;
                    InputAction::Touch(x.min(319), y.min(239))
                }
                "dodge" => InputAction::Dodge,
                "power" => InputAction::Power,
                other => return Err(format!("line {line_no}: unknown action {other:?}")),
            };
            events.push(TimedInput {
                at_sec,
                duration_sec,
                action,
            });
        }
        Ok(Self { events })
    }

    /// Evaluates active inputs for the frame starting at `frame_start_sim_s`
    /// covering `frame_dt_s` seconds of simulation time.
    ///
    /// `fired` tracks which events have already had their onset recorded so
    /// one-shot actions (`dodge`, `power`) fire once and input-to-frame latency
    /// is measured once per event onset.
    pub fn evaluate_frame(
        &self,
        base_input: InputState,
        frame_start_sim_s: f64,
        frame_dt_s: f64,
        fired: &mut [bool],
    ) -> FrameInputEvaluation {
        let mut eval = FrameInputEvaluation {
            hid: base_input,
            ..Default::default()
        };
        let frame_end_sim_s = frame_start_sim_s + frame_dt_s;
        let mut aim_dx = 0.0_f32;
        let mut aim_dy = 0.0_f32;
        let mut has_aim = false;

        for (idx, event) in self.events.iter().enumerate() {
            // Event onset occurs on the first frame whose start time is >= at_sec
            // (so an event scheduled at t=0.501s during a frame starting at 0.500s
            // is sampled at the next frame start, e.g., 0.5083s at 120 Hz).
            let newly_triggered = !fired[idx] && frame_start_sim_s >= event.at_sec;
            if newly_triggered {
                fired[idx] = true;
                let sample_delay_ms = (frame_start_sim_s - event.at_sec).max(0.0) * 1000.0;
                eval.triggered_events
                    .push((idx, event.action.label(), sample_delay_ms));
            }

            let event_end = event.at_sec + event.duration_sec;
            let active_span = frame_start_sim_s >= event.at_sec && frame_start_sim_s < event_end;

            match event.action {
                InputAction::Hold(pad) if active_span => {
                    eval.hid.buttons |= pad;
                }
                InputAction::Circle(x, y) if active_span => {
                    eval.hid.circle_x = x;
                    eval.hid.circle_y = y;
                }
                InputAction::Touch(x, y) if active_span => {
                    eval.hid.touch = Some((x, y));
                }
                InputAction::AimRate(dx_per_sec, dy_per_sec) => {
                    // Integrate overlap of [frame_start_sim_s, frame_end_sim_s] with [at_sec, event_end]
                    // so total displacement over the sequence is invariant across 30/60/120/144 Hz.
                    let overlap_start = frame_start_sim_s.max(event.at_sec);
                    let overlap_end = frame_end_sim_s.min(event_end);
                    if overlap_end > overlap_start {
                        let dt = (overlap_end - overlap_start) as f32;
                        aim_dx += dx_per_sec * dt;
                        aim_dy += dy_per_sec * dt;
                        has_aim = true;
                    }
                }
                InputAction::Dodge if newly_triggered => {
                    eval.trigger_dodge = true;
                }
                InputAction::Power if newly_triggered => {
                    eval.trigger_power = true;
                }
                _ => {}
            }
        }

        if has_aim {
            eval.aim_delta = Some((aim_dx, aim_dy));
        }
        eval
    }
}

fn parse_button(name: &str) -> Option<PadState> {
    match name.to_ascii_uppercase().as_str() {
        "A" => Some(PadState::A),
        "B" => Some(PadState::B),
        "X" => Some(PadState::X),
        "Y" => Some(PadState::Y),
        "L" => Some(PadState::L),
        "R" => Some(PadState::R),
        "ZL" => Some(PadState::ZL),
        "ZR" => Some(PadState::ZR),
        "START" => Some(PadState::START),
        "SELECT" => Some(PadState::SELECT),
        "UP" => Some(PadState::UP),
        "DOWN" => Some(PadState::DOWN),
        "LEFT" => Some(PadState::LEFT),
        "RIGHT" => Some(PadState::RIGHT),
        _ => None,
    }
}

/// Input-to-frame latency measurement for a single scripted input onset.
#[derive(Debug, Clone, PartialEq)]
pub struct InputLatencySample {
    pub event_index: usize,
    pub action: String,
    pub frame_index: u32,
    pub sample_delay_ms: f64,
    pub host_frame_ms: f64,
    pub total_ms: f64,
    pub sim_present_ms: f64,
}

/// Aggregated input-to-frame latency statistics across all triggered input events.
#[derive(Debug, Clone, PartialEq)]
pub struct InputLatencyStats {
    pub event_count: usize,
    pub sample_delay_ms: FrameTimeStats,
    pub host_frame_ms: FrameTimeStats,
    pub total_ms: FrameTimeStats,
    pub sim_present_ms: FrameTimeStats,
    pub samples: Vec<InputLatencySample>,
}

impl InputLatencyStats {
    pub fn from_samples(samples: Vec<InputLatencySample>) -> Self {
        let sample_delays: Vec<f64> = samples.iter().map(|s| s.sample_delay_ms).collect();
        let host_frames: Vec<f64> = samples.iter().map(|s| s.host_frame_ms).collect();
        let totals: Vec<f64> = samples.iter().map(|s| s.total_ms).collect();
        let sim_presents: Vec<f64> = samples.iter().map(|s| s.sim_present_ms).collect();
        Self {
            event_count: samples.len(),
            sample_delay_ms: FrameTimeStats::from_samples(&sample_delays),
            host_frame_ms: FrameTimeStats::from_samples(&host_frames),
            total_ms: FrameTimeStats::from_samples(&totals),
            sim_present_ms: FrameTimeStats::from_samples(&sim_presents),
            samples,
        }
    }
}

/// Optional per-path host wall-time breakdown (in ms/frame) from `HostTimings`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostTimingBreakdown {
    pub compiled_ms_per_frame: f64,
    pub interpreted_ms_per_frame: f64,
    pub hooks_ms_per_frame: f64,
    pub audio_ms_per_frame: f64,
    pub frame_boundary_ms_per_frame: f64,
    pub gpu_commands_ms_per_frame: f64,
    pub syscalls_ms_per_frame: f64,
    pub remaining_overhead_ms_per_frame: f64,
}

impl HostTimingBreakdown {
    pub fn from_host_timings(timing: &HostTimings, frames: u32, wall_seconds: f64) -> Self {
        let denom = frames.max(1) as f64;
        let ms = |elapsed: std::time::Duration| elapsed.as_secs_f64() * 1000.0 / denom;
        let compiled = ms(timing.compiled.elapsed);
        let interpreted = ms(timing.interpreted.elapsed);
        let hooks = ms(timing.hooks.elapsed);
        let audio = ms(timing.audio.elapsed);
        let frame_boundary = ms(timing.frame.elapsed);
        let gpu_commands = ms(timing.gpu_commands.elapsed);
        let syscalls: f64 = timing.syscalls.values().map(|s| ms(s.elapsed)).sum();
        let accounted = compiled + interpreted + hooks + audio + frame_boundary + syscalls;
        let remaining = (wall_seconds * 1000.0 / denom - accounted).max(0.0);
        Self {
            compiled_ms_per_frame: compiled,
            interpreted_ms_per_frame: interpreted,
            hooks_ms_per_frame: hooks,
            audio_ms_per_frame: audio,
            frame_boundary_ms_per_frame: frame_boundary,
            gpu_commands_ms_per_frame: gpu_commands,
            syscalls_ms_per_frame: syscalls,
            remaining_overhead_ms_per_frame: remaining,
        }
    }
}

/// Complete machine-readable timing report produced by `kiutrace`'s `timing` command.
#[derive(Debug, Clone, PartialEq)]
pub struct TimingReport {
    pub schema_version: u32,
    pub target_hz: f64,
    pub frame_budget_ms: f64,
    pub cycles_per_frame: u64,
    pub expected_step_frames: f32,
    pub variable_step: bool,
    pub frames_run: u32,
    pub simulation_cycles: u64,
    pub simulation_seconds: f64,
    pub host_wall_seconds: f64,
    pub realtime_ratio: f64,
    pub effective_fps: f64,
    pub over_budget_frames: u32,
    pub over_budget_pct: f64,
    pub estimated_dropped_refreshes: u64,
    pub host_frame_ms: FrameTimeStats,
    pub interpreted_instructions: u64,
    pub recompiled_instructions: u64,
    pub gpu_accelerated: bool,
    pub host_timings: Option<HostTimingBreakdown>,
    pub input_latency: InputLatencyStats,
    pub frame_times_ms: Vec<f64>,
}

impl TimingReport {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        target_hz: f64,
        cycles_per_frame: u64,
        variable_step: bool,
        simulation_cycles: u64,
        host_wall_seconds: f64,
        frame_times_ms: Vec<f64>,
        interpreted_instructions: u64,
        recompiled_instructions: u64,
        gpu_accelerated: bool,
        host_timings: Option<HostTimingBreakdown>,
        input_latency_samples: Vec<InputLatencySample>,
    ) -> Self {
        let frames_run = frame_times_ms.len() as u32;
        let budget_ms = frame_budget_ms(target_hz);
        let simulation_seconds = simulation_cycles as f64 / CPU_CLOCK_HZ as f64;
        let realtime_ratio = if host_wall_seconds > 0.0 {
            simulation_seconds / host_wall_seconds
        } else {
            0.0
        };
        let effective_fps = if host_wall_seconds > 0.0 {
            frames_run as f64 / host_wall_seconds
        } else {
            0.0
        };
        let over_budget_frames = frame_times_ms.iter().filter(|&&ms| ms > budget_ms).count() as u32;
        let over_budget_pct = if frames_run > 0 {
            (over_budget_frames as f64 / frames_run as f64) * 100.0
        } else {
            0.0
        };
        let estimated_dropped_refreshes: u64 = frame_times_ms
            .iter()
            .map(|&ms| estimated_dropped_refreshes(ms, budget_ms))
            .sum();
        let host_frame_ms = FrameTimeStats::from_samples(&frame_times_ms);
        let input_latency = InputLatencyStats::from_samples(input_latency_samples);
        Self {
            schema_version: TIMING_SCHEMA_VERSION,
            target_hz,
            frame_budget_ms: budget_ms,
            cycles_per_frame,
            expected_step_frames: expected_variable_step(target_hz),
            variable_step,
            frames_run,
            simulation_cycles,
            simulation_seconds,
            host_wall_seconds,
            realtime_ratio,
            effective_fps,
            over_budget_frames,
            over_budget_pct,
            estimated_dropped_refreshes,
            host_frame_ms,
            interpreted_instructions,
            recompiled_instructions,
            gpu_accelerated,
            host_timings,
            input_latency,
            frame_times_ms,
        }
    }

    /// Human-readable one-block summary printed by `kiutrace`.
    pub fn format_summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "  timing {:.2} Hz (budget {:.3} ms, {} cycles/frame, variable_step={}): {} frames in {:.3}s wall ({:.3}s sim, {:.2}x realtime, {:.1} eff fps)",
            self.target_hz,
            self.frame_budget_ms,
            self.cycles_per_frame,
            self.variable_step,
            self.frames_run,
            self.host_wall_seconds,
            self.simulation_seconds,
            self.realtime_ratio,
            self.effective_fps,
        );
        let _ = writeln!(
            out,
            "  frame ms: min {:.3} avg {:.3} p50 {:.3} p95 {:.3} p99 {:.3} max {:.3} stddev {:.3} | over-budget {}/{} ({:.1}%), est dropped {}",
            self.host_frame_ms.min_ms,
            self.host_frame_ms.avg_ms,
            self.host_frame_ms.p50_ms,
            self.host_frame_ms.p95_ms,
            self.host_frame_ms.p99_ms,
            self.host_frame_ms.max_ms,
            self.host_frame_ms.stddev_ms,
            self.over_budget_frames,
            self.frames_run,
            self.over_budget_pct,
            self.estimated_dropped_refreshes,
        );
        if self.input_latency.event_count > 0 {
            let _ = writeln!(
                out,
                "  input latency ({} events): sample avg {:.3} ms, host avg {:.3} ms, total avg {:.3} ms (p95 {:.3}, max {:.3}), sim-present avg {:.3} ms",
                self.input_latency.event_count,
                self.input_latency.sample_delay_ms.avg_ms,
                self.input_latency.host_frame_ms.avg_ms,
                self.input_latency.total_ms.avg_ms,
                self.input_latency.total_ms.p95_ms,
                self.input_latency.total_ms.max_ms,
                self.input_latency.sim_present_ms.avg_ms,
            );
        }
        out
    }

    /// Serializes the report as deterministic pretty-printed JSON without external crate dependencies.
    pub fn to_json(&self) -> String {
        let mut s = String::with_capacity(2048);
        let _ = writeln!(s, "{{");
        let _ = writeln!(s, "  \"schema_version\": {},", self.schema_version);
        let _ = writeln!(s, "  \"target_hz\": {},", fmt_f64(self.target_hz));
        let _ = writeln!(s, "  \"frame_budget_ms\": {},", fmt_f64(self.frame_budget_ms));
        let _ = writeln!(s, "  \"cycles_per_frame\": {},", self.cycles_per_frame);
        let _ = writeln!(s, "  \"expected_step_frames\": {},", fmt_f64(f64::from(self.expected_step_frames)));
        let _ = writeln!(s, "  \"variable_step\": {},", self.variable_step);
        let _ = writeln!(s, "  \"frames_run\": {},", self.frames_run);
        let _ = writeln!(s, "  \"simulation_cycles\": {},", self.simulation_cycles);
        let _ = writeln!(s, "  \"simulation_seconds\": {},", fmt_f64(self.simulation_seconds));
        let _ = writeln!(s, "  \"host_wall_seconds\": {},", fmt_f64(self.host_wall_seconds));
        let _ = writeln!(s, "  \"realtime_ratio\": {},", fmt_f64(self.realtime_ratio));
        let _ = writeln!(s, "  \"effective_fps\": {},", fmt_f64(self.effective_fps));
        let _ = writeln!(s, "  \"over_budget_frames\": {},", self.over_budget_frames);
        let _ = writeln!(s, "  \"over_budget_pct\": {},", fmt_f64(self.over_budget_pct));
        let _ = writeln!(s, "  \"estimated_dropped_refreshes\": {},", self.estimated_dropped_refreshes);
        let _ = writeln!(s, "  \"interpreted_instructions\": {},", self.interpreted_instructions);
        let _ = writeln!(s, "  \"recompiled_instructions\": {},", self.recompiled_instructions);
        let _ = writeln!(s, "  \"gpu_accelerated\": {},", self.gpu_accelerated);
        let _ = write!(s, "  \"host_frame_ms\": ");
        write_stats_json(&mut s, &self.host_frame_ms, "  ");
        let _ = writeln!(s, ",");
        match &self.host_timings {
            Some(ht) => {
                let _ = writeln!(s, "  \"host_timings\": {{");
                let _ = writeln!(s, "    \"compiled_ms_per_frame\": {},", fmt_f64(ht.compiled_ms_per_frame));
                let _ = writeln!(s, "    \"interpreted_ms_per_frame\": {},", fmt_f64(ht.interpreted_ms_per_frame));
                let _ = writeln!(s, "    \"hooks_ms_per_frame\": {},", fmt_f64(ht.hooks_ms_per_frame));
                let _ = writeln!(s, "    \"audio_ms_per_frame\": {},", fmt_f64(ht.audio_ms_per_frame));
                let _ = writeln!(s, "    \"frame_boundary_ms_per_frame\": {},", fmt_f64(ht.frame_boundary_ms_per_frame));
                let _ = writeln!(s, "    \"gpu_commands_ms_per_frame\": {},", fmt_f64(ht.gpu_commands_ms_per_frame));
                let _ = writeln!(s, "    \"syscalls_ms_per_frame\": {},", fmt_f64(ht.syscalls_ms_per_frame));
                let _ = writeln!(s, "    \"remaining_overhead_ms_per_frame\": {}", fmt_f64(ht.remaining_overhead_ms_per_frame));
                let _ = writeln!(s, "  }},");
            }
            None => {
                let _ = writeln!(s, "  \"host_timings\": null,");
            }
        }
        let _ = writeln!(s, "  \"input_latency\": {{");
        let _ = writeln!(s, "    \"event_count\": {},", self.input_latency.event_count);
        let _ = write!(s, "    \"sample_delay_ms\": ");
        write_stats_json(&mut s, &self.input_latency.sample_delay_ms, "    ");
        let _ = writeln!(s, ",");
        let _ = write!(s, "    \"host_frame_ms\": ");
        write_stats_json(&mut s, &self.input_latency.host_frame_ms, "    ");
        let _ = writeln!(s, ",");
        let _ = write!(s, "    \"total_ms\": ");
        write_stats_json(&mut s, &self.input_latency.total_ms, "    ");
        let _ = writeln!(s, ",");
        let _ = write!(s, "    \"sim_present_ms\": ");
        write_stats_json(&mut s, &self.input_latency.sim_present_ms, "    ");
        let _ = writeln!(s, ",");
        let _ = write!(s, "    \"samples\": [");
        for (i, sample) in self.input_latency.samples.iter().enumerate() {
            if i == 0 {
                let _ = writeln!(s);
            } else {
                let _ = writeln!(s, ",");
            }
            let _ = write!(
                s,
                "      {{\"event_index\": {}, \"action\": {}, \"frame_index\": {}, \"sample_delay_ms\": {}, \"host_frame_ms\": {}, \"total_ms\": {}, \"sim_present_ms\": {}}}",
                sample.event_index,
                json_string(&sample.action),
                sample.frame_index,
                fmt_f64(sample.sample_delay_ms),
                fmt_f64(sample.host_frame_ms),
                fmt_f64(sample.total_ms),
                fmt_f64(sample.sim_present_ms),
            );
        }
        if !self.input_latency.samples.is_empty() {
            let _ = writeln!(s);
            let _ = writeln!(s, "    ]");
        } else {
            let _ = writeln!(s, "]");
        }
        let _ = writeln!(s, "  }},");
        let _ = write!(s, "  \"frame_times_ms\": [");
        for (i, &ms) in self.frame_times_ms.iter().enumerate() {
            if i > 0 {
                let _ = write!(s, ", ");
            }
            let _ = write!(s, "{}", fmt_f64(ms));
        }
        let _ = writeln!(s, "]");
        let _ = writeln!(s, "}}");
        s
    }
}

fn write_stats_json(out: &mut String, stats: &FrameTimeStats, indent: &str) {
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "{indent}  \"count\": {},", stats.count);
    let _ = writeln!(out, "{indent}  \"min_ms\": {},", fmt_f64(stats.min_ms));
    let _ = writeln!(out, "{indent}  \"avg_ms\": {},", fmt_f64(stats.avg_ms));
    let _ = writeln!(out, "{indent}  \"p50_ms\": {},", fmt_f64(stats.p50_ms));
    let _ = writeln!(out, "{indent}  \"p95_ms\": {},", fmt_f64(stats.p95_ms));
    let _ = writeln!(out, "{indent}  \"p99_ms\": {},", fmt_f64(stats.p99_ms));
    let _ = writeln!(out, "{indent}  \"max_ms\": {},", fmt_f64(stats.max_ms));
    let _ = writeln!(out, "{indent}  \"stddev_ms\": {}", fmt_f64(stats.stddev_ms));
    let _ = write!(out, "{indent}}}");
}

fn fmt_f64(v: f64) -> String {
    if !v.is_finite() {
        return "0.0".to_owned();
    }
    format!("{v:.6}")
}

fn json_string(s: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_pacing_math_matches_standard_rates() {
        for &hz in &STANDARD_REFRESH_RATES {
            let cycles = refresh_cycles(hz);
            let budget = frame_budget_ms(hz);
            let frames = frames_for_duration(hz, 5.0);
            assert_eq!(cycles, (CPU_CLOCK_HZ as f64 / hz).round() as u64);
            assert!((budget - 1000.0 / hz).abs() < 1e-9);
            assert_eq!(frames, (5.0 * hz).round() as u32);
        }
        // Step clamps: 30 Hz -> ~1.994 (console refresh is 59.83 Hz), 60 Hz -> ~0.997,
        // 120 Hz -> ~0.499, 144 Hz -> ~0.415, 480 Hz -> 0.25, 10 Hz -> 2.0
        assert!((expected_variable_step(30.0) - 1.994_374).abs() < 1e-4);
        assert!((expected_variable_step(60.0) - 0.997_187).abs() < 1e-4);
        assert!((expected_variable_step(120.0) - 0.498_594).abs() < 1e-4);
        assert!((expected_variable_step(144.0) - 0.415_495).abs() < 1e-4);
        assert_eq!(expected_variable_step(480.0), 0.25);
        assert_eq!(expected_variable_step(10.0), 2.0);
    }

    #[test]
    fn dropped_refreshes_estimates_over_budget_frames() {
        let budget_144 = frame_budget_ms(144.0); // ~6.944 ms
        assert_eq!(estimated_dropped_refreshes(6.0, budget_144), 0);
        assert_eq!(estimated_dropped_refreshes(budget_144, budget_144), 0);
        assert_eq!(estimated_dropped_refreshes(7.5, budget_144), 1);
        assert_eq!(estimated_dropped_refreshes(14.5, budget_144), 2);
    }

    #[test]
    fn frame_time_stats_computes_percentiles_and_stddev() {
        let empty = FrameTimeStats::from_samples(&[]);
        assert_eq!(empty.count, 0);
        assert_eq!(empty.avg_ms, 0.0);

        let single = FrameTimeStats::from_samples(&[8.25]);
        assert_eq!(single.count, 1);
        assert_eq!(single.min_ms, 8.25);
        assert_eq!(single.p50_ms, 8.25);
        assert_eq!(single.p95_ms, 8.25);
        assert_eq!(single.p99_ms, 8.25);
        assert_eq!(single.max_ms, 8.25);
        assert_eq!(single.stddev_ms, 0.0);

        // 1..=100 ms
        let samples: Vec<f64> = (1..=100).map(|n| n as f64).collect();
        let stats = FrameTimeStats::from_samples(&samples);
        assert_eq!(stats.count, 100);
        assert_eq!(stats.min_ms, 1.0);
        assert_eq!(stats.max_ms, 100.0);
        assert!((stats.avg_ms - 50.5).abs() < 1e-9);
        assert!((stats.p50_ms - 50.5).abs() < 1e-9);
        assert!((stats.p95_ms - 95.05).abs() < 1e-9);
        assert!((stats.p99_ms - 99.01).abs() < 1e-9);
        // Population stddev of 1..=100 is sqrt((100^2 - 1) / 12) = 28.86607...
        assert!((stats.stddev_ms - 28.866_070_047_722_12).abs() < 1e-6);
    }

    #[test]
    fn input_sequence_parses_all_actions_and_rejects_bad_lines() {
        let script = "
            # repeatable Air/Land Battle sequence
            0.25 0.50 hold L A
            0.50 0.25 circle 1.0 -0.5
            1.00 0.50 aim 120.0 -60.0
            1.50 0.20 touch 160 120
            2.00 0.05 dodge
            2.50 0.05 power
        ";
        let seq = InputSequence::parse(script).expect("valid sequence");
        assert_eq!(seq.events.len(), 6);
        assert_eq!(seq.events[0].action, InputAction::Hold(PadState::L | PadState::A));
        assert_eq!(seq.events[1].action, InputAction::Circle(1.0, -0.5));
        assert_eq!(seq.events[2].action, InputAction::AimRate(120.0, -60.0));
        assert_eq!(seq.events[3].action, InputAction::Touch(160, 120));
        assert_eq!(seq.events[4].action, InputAction::Dodge);
        assert_eq!(seq.events[5].action, InputAction::Power);

        assert!(InputSequence::parse("0.5 0.1 unknown").is_err());
        assert!(InputSequence::parse("-1.0 0.1 dodge").is_err());
        assert!(InputSequence::parse("0.5 0.1 hold BOGUS").is_err());
        assert!(InputSequence::parse("0.5 0.1 aim 10.0").is_err());
    }

    #[test]
    fn input_sequence_is_time_invariant_across_refresh_rates() {
        let script = "
            0.50 1.00 aim 120.0 -60.0
            0.75 0.05 dodge
            1.25 0.05 power
        ";
        let seq = InputSequence::parse(script).unwrap();

        for &hz in &STANDARD_REFRESH_RATES {
            let dt = 1.0 / hz;
            let frames = frames_for_duration(hz, 2.0);
            let mut fired = vec![false; seq.events.len()];
            let mut total_dx = 0.0_f64;
            let mut total_dy = 0.0_f64;
            let mut dodges = 0u32;
            let mut powers = 0u32;
            let mut max_delay_ms = 0.0_f64;

            for i in 0..frames {
                let eval = seq.evaluate_frame(InputState::default(), i as f64 * dt, dt, &mut fired);
                if let Some((dx, dy)) = eval.aim_delta {
                    total_dx += f64::from(dx);
                    total_dy += f64::from(dy);
                }
                if eval.trigger_dodge {
                    dodges += 1;
                }
                if eval.trigger_power {
                    powers += 1;
                }
                for &(_, _, delay_ms) in &eval.triggered_events {
                    max_delay_ms = max_delay_ms.max(delay_ms);
                }
            }

            assert!((total_dx - 120.0).abs() < 1e-3, "{hz} Hz dx={total_dx}");
            assert!((total_dy + 60.0).abs() < 1e-3, "{hz} Hz dy={total_dy}");
            assert_eq!(dodges, 1, "{hz} Hz dodge count");
            assert_eq!(powers, 1, "{hz} Hz power count");
            assert!(
                max_delay_ms <= frame_budget_ms(hz) + 1e-6,
                "{hz} Hz sample delay {max_delay_ms} exceeded budget {}",
                frame_budget_ms(hz)
            );
        }
    }

    #[test]
    fn timing_report_json_contains_expected_fields() {
        let report = TimingReport::build(
            144.0,
            refresh_cycles(144.0),
            true,
            refresh_cycles(144.0) * 4,
            0.025,
            vec![5.0, 6.0, 8.0, 6.0],
            100,
            2000,
            true,
            None,
            vec![InputLatencySample {
                event_index: 0,
                action: "dodge".into(),
                frame_index: 2,
                sample_delay_ms: 2.5,
                host_frame_ms: 8.0,
                total_ms: 10.5,
                sim_present_ms: 9.444,
            }],
        );
        assert_eq!(report.over_budget_frames, 1);
        assert_eq!(report.estimated_dropped_refreshes, 1);
        let json = report.to_json();
        for needle in [
            "\"schema_version\": 1",
            "\"target_hz\": 144.000000",
            "\"over_budget_frames\": 1",
            "\"estimated_dropped_refreshes\": 1",
            "\"p95_ms\":",
            "\"stddev_ms\":",
            "\"input_latency\":",
            "\"action\": \"dodge\"",
            "\"frame_times_ms\": [5.000000, 6.000000, 8.000000, 6.000000]",
        ] {
            assert!(json.contains(needle), "missing {needle} in:\n{json}");
        }
    }
}
