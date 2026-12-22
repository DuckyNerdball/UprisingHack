# Timing Baseline & Pacing Verification

Internal methodology, tooling, metrics schema, and audit findings for comparing Kid Icarus: Uprising across **30, 60, 120, and 144 Hz** under High Refresh Mode ([ADR 0016](adr/0016-high-refresh-mode-by-a-variable-step-on-by-default.md)).

This document provides the shared timing baseline and verification checklist for downstream workstreams (`06`, `07`, `10`, and `11`).

## Methodology

To compare different refresh rates fairly without frame-number drift:

1. **Equal simulation time**: Each run executes the same guest simulation duration (default `5.0 s`) from the same saved state. At `target_hz`, `kiutrace` sets `cycles_per_frame = round(CPU_CLOCK_HZ / target_hz)` and runs `round(duration_seconds * target_hz)` frames (150 frames at 30 Hz, 300 at 60 Hz, 600 at 120 Hz, 720 at 144 Hz).
2. **Time-indexed input sequences**: Scripted inputs are authored in **guest simulation seconds** (`.seq` files), not frame numbers. Continuous `aim` inputs are specified in pixels/second and integrated across each frame's simulation `dt`, so total reticle/camera displacement is invariant across 30, 60, 120, and 144 Hz. One-shot Tap Actions (`dodge`, `power`) fire once when simulation time crosses their `at_sec`.
3. **Warmup before measurement**: Each refresh-rate pass loads a clean copy of the saved state, enables hooks and `variable 1`, verifies recompiled code (`checkcode`), runs warmup frames (default `90`), and then measures the timed window.
4. **Low-overhead default**: Per-instruction `HostTimings` instrumentation is off by default so host frame times reflect real execution cost; pass `-HostProfile` (or `host` in `kiutrace`) only when breaking down CPU/GPU/syscall paths.

## Tooling & Command Usage

### `kiutrace` `timing` Command

```text
timing <hz> <seconds> <out_json> [seq=<file>] [host]
```

- `<hz>`: Target refresh rate in Hz (`30`, `60`, `120`, `144`, or `59.83` for console refresh). Calls `System::set_refresh_hz(hz)`.
- `<seconds>`: Simulation duration in seconds.
- `<out_json>`: Output JSON filename (written inside `kiutrace`'s output directory, or directly if absolute).
- `seq=<file>`: Optional simulation-time input sequence file.
- `host`: Optional flag enabling `zakuro_core::HostTimings` per-path wall-time breakdown.

### Input Sequence Format (`.seq`)

One event per line (`#` comments and blank lines ignored):

```text
# <at_sec> <duration_sec> <action> [args...]
0.50 0.40 hold L
0.50 0.60 aim 90.0 -30.0
1.20 0.60 circle 1.0 0.0
1.45 0.05 dodge
3.35 0.05 power
4.00 0.20 touch 160 120
```

Supported actions:
- `hold <buttons...>`: Hold one or more 3DS buttons (`A B X Y L R ZL ZR START SELECT UP DOWN LEFT RIGHT`).
- `circle <x> <y>`: Circle Pad lean (`-1.0..=1.0`).
- `aim <dx_per_sec> <dy_per_sec>`: Mouse aim rate in pixels/second, integrated over each frame's simulation `dt`.
- `touch <x> <y>`: Bottom-screen touch coordinates (`0..=319`, `0..=239`).
- `dodge`: One-shot `Dodge` Tap Action.
- `power`: One-shot `Use Power` Tap Action.

A default Air/Land Battle sequence ships at `kiu/scripts/timing_sequence_default.seq`.

### Multi-Rate Baseline Runner (`kiu/scripts/timing_baseline.ps1`)

Runs the same saved state and `.seq` input sequence across 30, 60, 120, and 144 Hz, captures host hardware/OS/GPU/git metadata, and writes both `baseline_report.json` and `baseline_report.md`:

```powershell
# Run from the repository root (PowerShell):
.\kiu\scripts\timing_baseline.ps1 -Rom .\kiu\dumps\kiu.3ds -State .\kiu\user\slot1.state

# With host CPU/GPU timing breakdown and custom output directory:
.\kiu\scripts\timing_baseline.ps1 `
    -Rom .\kiu\dumps\kiu.3ds `
    -State .\kiu\user\slot1.state `
    -Scale 3 `
    -DurationSeconds 5.0 `
    -HostProfile `
    -GpuProfile `
    -OutDir .\kiu\trace\baseline-run
```

`kiu/scripts/benchmark.ps1` remains unchanged for quick single-rate throughput checks.

## Metrics Schema (`schema_version = 1`)

Each `timing_<hz>hz.json` report contains:

| Field | Meaning |
| --- | --- |
| `target_hz`, `frame_budget_ms`, `cycles_per_frame` | Requested refresh rate, `1000 / target_hz`, and guest CPU cycles per vblank. |
| `expected_step_frames`, `variable_step` | Clamped `[0.25, 2.0]` console-frame step at `target_hz` and whether `variable_step` was active. |
| `frames_run`, `simulation_cycles`, `simulation_seconds` | Emulated frames and total guest CPU time elapsed (`simulation_cycles / CPU_CLOCK_HZ`). |
| `host_wall_seconds`, `realtime_ratio`, `effective_fps` | Host wall time, `simulation_seconds / host_wall_seconds`, and `frames_run / host_wall_seconds`. |
| `over_budget_frames`, `over_budget_pct`, `estimated_dropped_refreshes` | Count/percentage of frames exceeding `frame_budget_ms` and estimated missed display refreshes `sum(max(0, ceil(host_ms / budget_ms) - 1))`. |
| `host_frame_ms` | `{ count, min_ms, avg_ms, p50_ms, p95_ms, p99_ms, max_ms, stddev_ms }` across all frames. |
| `interpreted_instructions`, `recompiled_instructions`, `gpu_accelerated` | CPU execution mix and whether the Vulkan hardware renderer drew the scene. |
| `host_timings` | Optional per-path `ms/frame` breakdown (`compiled`, `interpreted`, `hooks`, `audio`, `frame_boundary`, `gpu_commands`, `syscalls`, `remaining_overhead`). |
| `input_latency` | Aggregated `sample_delay_ms` (quantization from `at_sec` to frame start), `host_frame_ms`, `total_ms` (`sample_delay_ms + host_frame_ms`), `sim_present_ms` (`sample_delay_ms + frame_budget_ms`), plus per-event `samples`. |
| `frame_times_ms` | Raw per-frame host wall time array in milliseconds for distribution/histogram analysis. |

## Timing & Pacing Code Audit

### 1. Proven & Fixed in `zakuro-core` (Unit-Tested)

1. **`System::set_refresh_hz` delayed by one frame** (`crates/zakuro-core/src/lib.rs`):
   - *Cause*: `set_refresh_hz` updated `cycles_per_frame` and `refresh_cycles` but left `next_frame_boundary` at the previous rate, so the next `run_frame()` ran for the old refresh length before switching on the following frame.
   - *Fix*: Update `self.next_frame_boundary = (self.vblank_cycle + self.cycles_per_frame).max(self.cpu.cycles + 1);` immediately, matching `set_next_frame_cycles`.
   - *Test*: `variable_step::tests::set_refresh_hz_applies_to_next_frame_boundary`.

2. **Save-state load overrode custom refresh boundary on the first frame** (`crates/zakuro-core/src/state/mod.rs`):
   - *Cause*: `load_state` preserved `self.cycles_per_frame` (as documented), but unconditionally restored `self.next_frame_boundary = console.next_frame_boundary` (saved at 60 Hz), causing the first frame after loading a state at 30/120/144 Hz to run for 1/60 s.
   - *Fix*: Preserve `console.next_frame_boundary` when `self.cycles_per_frame == CYCLES_PER_FRAME`, and recompute `self.cpu.cycles + self.cycles_per_frame` when a non-default refresh rate is active.
   - *Test*: `state::tests::load_state_keeps_configured_refresh_boundary`.

3. **`VariableStep::reset_for_load` left stale `step` across save-state loads** (`crates/zakuro-core/src/aim_mouse/variable_step.rs`):
   - *Cause*: `reset_for_load()` cleared `used`, `seconds_used`, `checkpoint_remaining`, and `passive_items`, but left `self.step` holding the pre-load session's step (e.g., `0.4155` from 144 Hz). Any hook reading `active_step` before the loaded state's first `count_updates` would apply the stale step.
   - *Fix*: Reset `self.step = 0.0` in `reset_for_load()`.
   - *Test*: `variable_step::tests::reset_for_load_clears_stale_step_before_next_update`.

### 2. Proven in Frontend (Tracked for Integration Lead)

4. **Frontend save/load state leaves variable-step pacing clocks stale** (`crates/zakuro/src/lib.rs`, `App::save_state` & `App::load_state`):
   - *Observation*: Both methods reset only `self.next_frame = Instant::now()`, leaving `self.last_vblank`, `self.variable_carry`, `self.repeats_left`, and `self.next_host` untouched.
   - *Impact*: When saving or loading takes >1 refresh under High Refresh Mode, the first `step_at_variable_rate()` frame after the disk I/O sees `real = now - last_vblank` (clamped up to `CATCH_UP_LIMIT`), advancing the game by a large catch-up step; under a refresh lock (`repeats_left > 0`), `load_state` can also present a stale pre-load frame before emulating the loaded state.
   - *Recommended fix*: Reset `self.last_vblank = Instant::now(); self.variable_carry = 0.0; self.repeats_left = 0; self.next_host = self.next_frame;` in both `save_state()` and `load_state()`.

### 3. Already Mitigated in `zakuro-core` (Verified in Code)

- **Variable-step core & combat cadence** (`crates/zakuro-core/src/aim_mouse/variable_step.rs`):
  - `UPDATES`/`STEP` clamp step to `[0.25, 2.0]` console frames (30–240 Hz).
  - `SECONDS` (`0x0082905C`) passes elapsed guest time for battle subtitles/narration.
  - `CHECKPOINT_SET`/`EVENT_FILTER` preserves the 2.0-frame checkpoint suppression window across all refresh rates.
  - `DOPPLER_FACTOR` (`0x008FFB90`) & `LISTENER_CAP` (`0x00929C34`) preserve 30 Hz SoundManager Doppler pitch.
  - `ITEM_TIMEOUT` (`0x007C5E28`), `ENEMY_RESET` (`0x00620B84`), `WEAPON_RELOAD` (`0x004D46B0`), `WEAPON_SHOT` (`0x004D4AFC`), and `ITEM_PHYSICS` (`0x003E5F5C`) preserve 30 Hz cadence and passive-item collision trajectories.
- **Scripted fades** (`crates/zakuro-core/src/aim_mouse/script_fades.rs`):
  - `finish_fade` applies a torn-down `WaitFrame -> FadeIn` whenever `left <= 4.0` frames (`2.0 * NATIVE_STEP`), covering 60 Hz, 120 Hz, 144 Hz, and 240 Hz.
- **Dodge Tap Action** (`crates/zakuro-core/src/aim_mouse/dodge.rs`):
  - Queued `Dodge` expires after 3 frames (`system.frames.saturating_sub(at) <= 3`) and is consumed on the next `STEP` update (1 refresh under High Refresh Mode).

## Hardware & Manual Verification Checklist

The following items depend on game assets, recompiled native code, or physical display hardware and must be verified on target machines (desktop + laptop) by downstream tracks (`06`, `07`, `10`, `11`):

| Area | Check | Target Rates | Pass Criteria |
| --- | --- | --- | --- |
| **Platform edges / lip clamp** | Walk/run/dash across Chapter 8 Seafloor Palace ledges, stairs, and narrow Land Battle platforms. | 30, 60, 120, 144 Hz | No snagging on step-up seams, no premature falling off ledges, no clipping through floor edges. |
| **Scripted fades** | Seafloor Palace elevator, chapter intro/outro fades, boss intro transitions, and Retreat Dialog transitions. | 60, 120, 144 Hz | Screen never remains stuck black or white; fade duration matches 60 Hz wall time. |
| **Projectile audio & DSP sync** | Capture `kiutrace` WAVs at equal simulation time (`5.0 s`) during heavy rapid-fire + movement in Air Battle and Land Battle. | 30, 60, 120, 144 Hz | Audio envelopes align with 0 ms cumulative drift; no Doppler pitch shift or crackling when `realtime_ratio >= 1.0`. |
| **Movies / FMVs** | Play chapter intro/cutscene movies under High Refresh Mode (FIFO lock + VRR/Mailbox). | 60, 120, 144 Hz | Video frame cadence stays in sync with audio track; no 2× playback speed or frame stutter. |
| **Save-state transitions** | Save & load states mid-Air Battle, mid-Land Battle, and in Scripted Menus under FIFO refresh locks (Every 1st/2nd refresh) and Uncapped. | 60, 120, 144 Hz | Immediate resume at configured rate, no catch-up lunge, no stale frame repeat, no stuck audio. |
| **Air Battle & Land Battle pacing** | Run `timing_baseline.ps1` on representative Air Battle and Land Battle save states; inspect `baseline_report.md`. | 30, 60, 120, 144 Hz | `simulation_seconds` matches across all rates; `over_budget_pct` and `p95_ms` documented per hardware tier; input-to-frame latency decreases monotonically with refresh rate. |
| **Edge-triggered HID taps** | Test 1-frame button taps in battles and Scripted Menus at 120/144 Hz. | 60, 120, 144 Hz | No dropped button presses or double-triggered UI navigation on high-refresh displays. |
