//! Vulkan timestamp-query GPU profiler for measuring individual render passes,
//! acceleration structure builds, resource uploads, and overall GPU frame time.
//!
//! Gracefully disables itself when the physical device or queue family does not
//! support timestamp queries (`timestamp_period <= 0` or `timestamp_valid_bits == 0`).

use ash::vk;

/// Named GPU pipeline stages measured by [`GpuTimer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum GpuPass {
    Upload = 0,
    RtBuild = 1,
    ShadowMap = 2,
    Opaque = 3,
    Surface = 4,
    ShadowApply = 5,
    RtApply = 6,
    Ao = 7,
    Translucent = 8,
    Filters = 9,
    Post = 10,
    Overlays = 11,
    Present = 12,
    Motion = 13,
    Upscale = 14,
}

impl GpuPass {
    pub const COUNT: usize = 15;

    pub const ALL: [GpuPass; Self::COUNT] = [
        Self::Upload,
        Self::RtBuild,
        Self::ShadowMap,
        Self::Opaque,
        Self::Surface,
        Self::ShadowApply,
        Self::RtApply,
        Self::Ao,
        Self::Translucent,
        Self::Filters,
        Self::Post,
        Self::Overlays,
        Self::Present,
        Self::Motion,
        Self::Upscale,
    ];

    /// Canonical snake_case identifier for machine-readable output (JSON/CSV).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Upload => "upload",
            Self::RtBuild => "rt_build",
            Self::ShadowMap => "shadow_map",
            Self::Opaque => "opaque",
            Self::Surface => "surface",
            Self::ShadowApply => "shadow_apply",
            Self::RtApply => "rt_apply",
            Self::Ao => "ao",
            Self::Translucent => "translucent",
            Self::Filters => "filters",
            Self::Post => "post",
            Self::Overlays => "overlays",
            Self::Present => "present",
            Self::Motion => "motion",
            Self::Upscale => "upscale",
        }
    }

    /// Short display label for compact developer-tools readouts.
    pub const fn short_name(self) -> &'static str {
        match self {
            Self::Upload => "up",
            Self::RtBuild => "rt-b",
            Self::ShadowMap => "sh-m",
            Self::Opaque => "opq",
            Self::Surface => "srf",
            Self::ShadowApply => "sh",
            Self::RtApply => "rt",
            Self::Ao => "ao",
            Self::Translucent => "trn",
            Self::Filters => "flt",
            Self::Post => "post",
            Self::Overlays => "hud",
            Self::Present => "prs",
            Self::Motion => "mot",
            Self::Upscale => "ups",
        }
    }
}

/// Per-frame GPU timing measurements in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuTimings {
    /// `true` when the active Vulkan device/queue supports timestamp queries.
    pub supported: bool,
    /// Monotonic sequence number incremented each time a fresh completed frame is collected.
    /// Zero means no completed frame sample has been collected yet.
    pub sample_seq: u64,
    /// Total GPU time from command buffer start (`TOP_OF_PIPE`) to end (`BOTTOM_OF_PIPE`), in ms.
    /// Never computed by summing individual passes.
    pub total_ms: f64,
    /// Individual pass GPU durations indexed by [`GpuPass`], in milliseconds.
    /// Inactive passes hold `0.0`; check [`Self::is_pass_active`] or [`Self::pass_ms_opt`] to
    /// distinguish inactive passes from genuinely measured zero-duration passes.
    pub passes_ms: [f64; GpuPass::COUNT],
    /// Bitmask of passes whose begin/end timestamps were recorded in this frame.
    pub written_mask: u32,
    /// Bitmask of passes that executed AND yielded a valid timestamp pair in this frame.
    pub active_mask: u32,
    /// Sum of active individual pass durations (for overlap diagnostics only, never a total).
    pub pass_sum_ms: f64,
    /// `true` if any two active passes had overlapping GPU timestamp intervals or `pass_sum_ms > total_ms`.
    pub overlap_detected: bool,
}

impl GpuTimings {
    /// Returns `true` if `pass` executed and produced a valid GPU timestamp measurement.
    pub const fn is_pass_active(&self, pass: GpuPass) -> bool {
        (self.active_mask & (1u32 << (pass as u32))) != 0
    }

    /// Returns `true` if `pass` executed in this frame (even if its query result was unavailable).
    pub const fn is_pass_executed(&self, pass: GpuPass) -> bool {
        (self.written_mask & (1u32 << (pass as u32))) != 0
    }

    /// Duration of `pass` in milliseconds, or `None` if the pass was inactive/unmeasured.
    pub fn pass_ms_opt(&self, pass: GpuPass) -> Option<f64> {
        self.is_pass_active(pass)
            .then_some(self.passes_ms[pass as usize])
    }

    /// Duration of `pass` in milliseconds, or `0.0` if inactive.
    pub fn pass_ms(&self, pass: GpuPass) -> f64 {
        if self.is_pass_active(pass) {
            self.passes_ms[pass as usize]
        } else {
            0.0
        }
    }

    /// Excess of summed pass durations over measured total GPU time, if any.
    pub fn overlap_ms(&self) -> f64 {
        (self.pass_sum_ms - self.total_ms).max(0.0)
    }

    /// Formats a compact one-line summary for the Debug window.
    pub fn summary_line(&self) -> Option<String> {
        if !self.supported {
            return None;
        }
        let mut parts = Vec::new();
        for pass in GpuPass::ALL {
            let ms = self.passes_ms[pass as usize];
            if ms >= 0.01 {
                parts.push(format!("{} {:.2}", pass.short_name(), ms));
            }
        }
        if parts.is_empty() {
            Some(format!("GPU {:.2} ms", self.total_ms))
        } else {
            Some(format!("GPU {:.2} ms ({})", self.total_ms, parts.join(", ")))
        }
    }
}

/// Summary statistics for a series of duration samples in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DurationStats {
    pub sample_count: usize,
    pub zero_count: usize,
    pub mean_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
}

impl DurationStats {
    /// Computes summary statistics from a slice of millisecond samples.
    pub fn from_samples(samples: &[f64]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        let sample_count = sorted.len();
        let zero_count = sorted.iter().filter(|&&v| v == 0.0).count();
        let sum: f64 = sorted.iter().sum();
        let mean_ms = sum / sample_count as f64;
        let pct = |share: f64| -> f64 {
            let idx = ((sample_count as f64 * share).ceil() as usize)
                .clamp(1, sample_count)
                - 1;
            sorted[idx]
        };
        Self {
            sample_count,
            zero_count,
            mean_ms,
            p50_ms: pct(0.50),
            p95_ms: pct(0.95),
            p99_ms: pct(0.99),
            max_ms: sorted[sample_count - 1],
        }
    }
}

/// Per-pass GPU statistics across a benchmark window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PassStats {
    pub pass: GpuPass,
    /// Number of measured frames in which this pass executed.
    pub active_frames: usize,
    /// Number of valid GPU timestamp samples collected for this pass.
    pub sample_count: usize,
    /// Number of valid samples that measured exactly 0 ticks (genuinely zero-duration).
    pub zero_count: usize,
    pub mean_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
}

impl PassStats {
    pub const fn is_inactive(&self) -> bool {
        self.active_frames == 0
    }

    pub const fn is_measured_zero(&self) -> bool {
        self.sample_count > 0 && self.zero_count == self.sample_count
    }
}

/// Aggregated GPU profiling report across a sequence of frames.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuSummary {
    /// Total distinct frames pushed (excluding duplicates).
    pub total_frames: usize,
    /// Frames with a valid total GPU timestamp sample.
    pub valid_frames: usize,
    /// Duplicate samples ignored because `sample_seq` did not advance.
    pub duplicate_frames_skipped: usize,
    /// Frames where pass intervals overlapped or `pass_sum_ms > total_ms`.
    pub overlapping_frames: usize,
    /// Worst observed `(pass_sum_ms - total_ms).max(0.0)` across valid frames.
    pub max_overlap_ms: f64,
    /// Total GPU frame duration statistics (from frame start/end timestamps, never pass sums).
    pub total: DurationStats,
    /// Per-pass statistics (computed strictly over active valid samples for each pass).
    pub passes: [PassStats; GpuPass::COUNT],
}

/// Accumulates per-frame [`GpuTimings`] samples with deduplication and per-pass statistics.
#[derive(Clone, Debug, Default)]
pub struct GpuStatsAccumulator {
    last_seq: u64,
    total_frames: usize,
    duplicate_frames_skipped: usize,
    overlapping_frames: usize,
    max_overlap_ms: f64,
    total_samples: Vec<f64>,
    pass_active_frames: [usize; GpuPass::COUNT],
    pass_samples: [Vec<f64>; GpuPass::COUNT],
}

impl GpuStatsAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a [`GpuTimings`] snapshot. Ignores unsupported timers and stale/duplicate samples
    /// whose `sample_seq` has not advanced (when `sample_seq > 0`).
    pub fn push(&mut self, sample: GpuTimings) {
        if !sample.supported || sample.sample_seq == 0 {
            return;
        }
        if sample.sample_seq == self.last_seq {
            self.duplicate_frames_skipped += 1;
            return;
        }
        self.last_seq = sample.sample_seq;
        self.total_frames += 1;
        self.total_samples.push(sample.total_ms);
        if sample.overlap_detected {
            self.overlapping_frames += 1;
            self.max_overlap_ms = self.max_overlap_ms.max(sample.overlap_ms());
        }
        for pass in GpuPass::ALL {
            let idx = pass as usize;
            if sample.is_pass_executed(pass) {
                self.pass_active_frames[idx] += 1;
            }
            if let Some(ms) = sample.pass_ms_opt(pass) {
                self.pass_samples[idx].push(ms);
            }
        }
    }

    pub fn valid_frames(&self) -> usize {
        self.total_samples.len()
    }

    /// Produces a [`GpuSummary`] over all accumulated distinct frames.
    pub fn summarize(&self) -> GpuSummary {
        let total = DurationStats::from_samples(&self.total_samples);
        let passes = std::array::from_fn(|idx| {
            let pass = GpuPass::ALL[idx];
            let stats = DurationStats::from_samples(&self.pass_samples[idx]);
            PassStats {
                pass,
                active_frames: self.pass_active_frames[idx],
                sample_count: stats.sample_count,
                zero_count: stats.zero_count,
                mean_ms: stats.mean_ms,
                p50_ms: stats.p50_ms,
                p95_ms: stats.p95_ms,
                p99_ms: stats.p99_ms,
                max_ms: stats.max_ms,
            }
        });
        GpuSummary {
            total_frames: self.total_frames,
            valid_frames: self.total_samples.len(),
            duplicate_frames_skipped: self.duplicate_frames_skipped,
            overlapping_frames: self.overlapping_frames,
            max_overlap_ms: self.max_overlap_ms,
            total,
            passes,
        }
    }
}

/// Computes elapsed ticks between `start` and `end` under a `valid_mask`-bit unsigned counter.
/// Returns `None` if the counter moved backwards (delta exceeds half the counter range).
pub(crate) fn elapsed_ticks(start: u64, end: u64, valid_mask: u64) -> Option<u64> {
    if valid_mask == 0 {
        return None;
    }
    let delta = end.wrapping_sub(start) & valid_mask;
    // A forward duration cannot exceed half the counter's wrap range; anything larger
    // indicates `end < start` (e.g. out-of-order timestamp latch).
    if delta > (valid_mask >> 1) {
        return None;
    }
    Some(delta)
}

const FRAME_START_QUERY: u32 = (GpuPass::COUNT * 2) as u32;
const FRAME_END_QUERY: u32 = FRAME_START_QUERY + 1;
const QUERY_COUNT: u32 = FRAME_END_QUERY + 1;

pub(crate) struct GpuTimer {
    pool: vk::QueryPool,
    period_ns: f64,
    valid_mask: u64,
    /// Bitmask of passes written in the most recently submitted frame.
    written_mask: u32,
    frame_written: bool,
    sample_seq: u64,
    last: GpuTimings,
    smoothed: GpuTimings,
    has_sample: bool,
}

impl GpuTimer {
    /// Creates a timestamp query pool if supported by `physical_device` and `queue_family`.
    pub(crate) unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        queue_family: u32,
    ) -> Option<Self> {
        let props = instance.get_physical_device_properties(physical_device);
        let period_ns = f64::from(props.limits.timestamp_period);
        if !period_ns.is_finite() || period_ns <= 0.0 {
            return None;
        }
        let queue_props = instance.get_physical_device_queue_family_properties(physical_device);
        let valid_bits = queue_props
            .get(queue_family as usize)
            .map_or(0, |q| q.timestamp_valid_bits);
        if valid_bits == 0 {
            return None;
        }
        let valid_mask = if valid_bits >= 64 {
            u64::MAX
        } else {
            (1u64 << valid_bits) - 1
        };
        Self::with_params(device, period_ns, valid_mask)
    }

    /// Creates a second independent query pool with the same device clock parameters
    /// (for dual-screen `second_work` measurement without cross-contamination).
    pub(crate) unsafe fn clone_pool(&self, device: &ash::Device) -> Option<Self> {
        Self::with_params(device, self.period_ns, self.valid_mask)
    }

    unsafe fn with_params(device: &ash::Device, period_ns: f64, valid_mask: u64) -> Option<Self> {
        let pool = device
            .create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(QUERY_COUNT),
                None,
            )
            .ok()?;
        let empty = GpuTimings {
            supported: true,
            ..GpuTimings::default()
        };
        Some(Self {
            pool,
            period_ns,
            valid_mask,
            written_mask: 0,
            frame_written: false,
            sample_seq: 0,
            last: empty,
            smoothed: empty,
            has_sample: false,
        })
    }

    /// Marks the currently recorded frame as submitted to the GPU queue.
    pub(crate) fn mark_submitted(&mut self) {
        self.frame_written = true;
    }

    /// Reads back timestamps from the previously completed frame (must be called after its fence is signaled).
    ///
    /// Uses `WITH_AVAILABILITY` (without `WAIT`) so sparse frames never stall and unwritten
    /// queries remain cleanly ignored.
    pub(crate) unsafe fn collect(&mut self, device: &ash::Device) {
        if !self.frame_written {
            return;
        }
        let written_mask = self.written_mask;
        self.frame_written = false;
        self.written_mask = 0;

        // Each query writes `[timestamp_u64, availability_u64]` (stride = 16, query_count = QUERY_COUNT).
        let mut raw = [[0u64; 2]; QUERY_COUNT as usize];
        let res = device.get_query_pool_results(
            self.pool,
            0,
            &mut raw,
            vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WITH_AVAILABILITY,
        );
        match res {
            Ok(()) | Err(vk::Result::NOT_READY) => {}
            Err(_) => return,
        }
        let read_pair = |start_q: usize, end_q: usize| -> Option<(u64, u64, f64)> {
            let [start, start_avail] = raw[start_q];
            let [end, end_avail] = raw[end_q];
            if start_avail == 0 || end_avail == 0 {
                return None;
            }
            let start_m = start & self.valid_mask;
            let end_m = end & self.valid_mask;
            let ticks = elapsed_ticks(start_m, end_m, self.valid_mask)?;
            let ms = (ticks as f64) * self.period_ns * 1e-6;
            Some((start_m, end_m, ms))
        };
        let Some((_frame_start, _frame_end, total_ms)) =
            read_pair(FRAME_START_QUERY as usize, FRAME_END_QUERY as usize)
        else {
            return;
        };

        let mut passes_ms = [0.0f64; GpuPass::COUNT];
        let mut active_mask = 0u32;
        let mut pass_sum_ms = 0.0f64;
        let mut overlap_detected = false;
        let mut prev_end: Option<u64> = None;

        for pass in GpuPass::ALL {
            let idx = pass as usize;
            if (written_mask & (1u32 << idx)) != 0 {
                if let Some((start_tick, end_tick, ms)) = read_pair(idx * 2, idx * 2 + 1) {
                    passes_ms[idx] = ms;
                    active_mask |= 1u32 << idx;
                    pass_sum_ms += ms;
                    if let Some(pe) = prev_end {
                        // If this pass started strictly before the previous active pass ended,
                        // their GPU intervals overlapped.
                        if elapsed_ticks(pe, start_tick, self.valid_mask).is_none() {
                            overlap_detected = true;
                        }
                    }
                    prev_end = Some(end_tick);
                }
            }
        }
        if pass_sum_ms > total_ms + 0.001 {
            overlap_detected = true;
        }

        self.sample_seq = self.sample_seq.wrapping_add(1).max(1);
        self.last = GpuTimings {
            supported: true,
            sample_seq: self.sample_seq,
            total_ms,
            passes_ms,
            written_mask,
            active_mask,
            pass_sum_ms,
            overlap_detected,
        };
        if !self.has_sample {
            self.smoothed = self.last;
            self.has_sample = true;
        } else {
            const ALPHA: f64 = 0.15;
            self.smoothed.sample_seq = self.sample_seq;
            self.smoothed.total_ms =
                self.smoothed.total_ms * (1.0 - ALPHA) + self.last.total_ms * ALPHA;
            self.smoothed.written_mask |= written_mask;
            self.smoothed.active_mask |= active_mask;
            self.smoothed.pass_sum_ms =
                self.smoothed.pass_sum_ms * (1.0 - ALPHA) + self.last.pass_sum_ms * ALPHA;
            self.smoothed.overlap_detected = overlap_detected;
            for i in 0..GpuPass::COUNT {
                self.smoothed.passes_ms[i] =
                    self.smoothed.passes_ms[i] * (1.0 - ALPHA) + self.last.passes_ms[i] * ALPHA;
            }
        }
    }

    /// Resets the query pool and records the frame-start timestamp.
    pub(crate) unsafe fn begin_frame(&mut self, device: &ash::Device, cmd: vk::CommandBuffer) {
        self.written_mask = 0;
        self.frame_written = false;
        device.cmd_reset_query_pool(cmd, self.pool, 0, QUERY_COUNT);
        device.cmd_write_timestamp(
            cmd,
            vk::PipelineStageFlags::TOP_OF_PIPE,
            self.pool,
            FRAME_START_QUERY,
        );
    }

    /// Records the pass-start timestamp at `BOTTOM_OF_PIPE` (no execution stall/barrier in Vulkan)
    /// so back-to-back passes do not overlap via early command-processor `TOP_OF_PIPE` latches.
    pub(crate) unsafe fn begin_pass(
        &mut self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        pass: GpuPass,
    ) {
        let idx = pass as u32;
        device.cmd_write_timestamp(
            cmd,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            self.pool,
            idx * 2,
        );
    }

    pub(crate) unsafe fn end_pass(
        &mut self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        pass: GpuPass,
    ) {
        let idx = pass as u32;
        device.cmd_write_timestamp(
            cmd,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            self.pool,
            idx * 2 + 1,
        );
        self.written_mask |= 1u32 << idx;
    }

    pub(crate) unsafe fn end_frame(&mut self, device: &ash::Device, cmd: vk::CommandBuffer) {
        device.cmd_write_timestamp(
            cmd,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            self.pool,
            FRAME_END_QUERY,
        );
    }

    pub(crate) fn last(&self) -> GpuTimings {
        self.last
    }

    pub(crate) fn smoothed(&self) -> GpuTimings {
        self.smoothed
    }

    pub(crate) unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_query_pool(self.pool, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProjectionMode, UnlitRenderer};
    use kiu_engine::geometry::{
        AlphaMode, BlendState, CoordinateSpace, CullMode, MaterialKey, MaterialResource,
        MeshGeometry, MeshGeometryDesc, ResourceVersion, Topology,
    };
    use kiu_engine::identity::{
        AssetKey, Eye, HistoryInvalidation, InstanceId, InstanceMeshKey, MeshKey, MeshPart,
        MotionHistory, SceneGeneration,
    };
    use kiu_engine::scene::{
        GpuFenceToken, RenderPassKind, ResourceStore, SceneInstanceDraw, SceneSnapshotBuilder,
    };
    use kiu_engine::{Battle, CameraSample, Shot};

    #[test]
    fn elapsed_ticks_handles_wraparound_and_rejects_backwards() {
        // 32-bit counter wrapping past 0xFFFF_FFFF.
        let mask32 = (1u64 << 32) - 1;
        assert_eq!(elapsed_ticks(0xFFFF_FF00, 0x0000_0100, mask32), Some(0x200));
        // Zero-duration pass (start == end) is valid and distinct from invalid.
        assert_eq!(elapsed_ticks(12345, 12345, mask32), Some(0));
        // Backwards timestamp (end < start by 5 ticks) must be rejected, not wrap to ~4B ticks.
        assert_eq!(elapsed_ticks(1000, 995, mask32), None);

        // 36-bit counter wraparound.
        let mask36 = (1u64 << 36) - 1;
        assert_eq!(elapsed_ticks(mask36 - 9, 10, mask36), Some(20));
        assert_eq!(elapsed_ticks(50, 49, mask36), None);

        // 64-bit counter wraparound.
        assert_eq!(elapsed_ticks(u64::MAX - 99, 50, u64::MAX), Some(150));
        assert_eq!(elapsed_ticks(100, 99, u64::MAX), None);
    }

    #[test]
    fn accumulator_distinguishes_inactive_zero_duration_duplicates_and_overlap() {
        let mut acc = GpuStatsAccumulator::new();

        // Unsupported sample is ignored.
        acc.push(GpuTimings::default());
        assert_eq!(acc.valid_frames(), 0);

        // Frame 1: Opaque = 1.0 ms, Upload = 0.0 ms (genuinely measured zero), Ao inactive.
        let mut f1 = GpuTimings {
            supported: true,
            sample_seq: 1,
            total_ms: 1.2,
            passes_ms: [0.0; GpuPass::COUNT],
            written_mask: (1 << GpuPass::Opaque as u32) | (1 << GpuPass::Upload as u32),
            active_mask: (1 << GpuPass::Opaque as u32) | (1 << GpuPass::Upload as u32),
            pass_sum_ms: 1.0,
            overlap_detected: false,
        };
        f1.passes_ms[GpuPass::Opaque as usize] = 1.0;
        f1.passes_ms[GpuPass::Upload as usize] = 0.0;
        acc.push(f1);

        // Duplicate of Frame 1 (same sample_seq) must be skipped.
        acc.push(f1);

        // Frame 2: Opaque = 2.0 ms, Ao = 0.8 ms, overlapping (pass_sum = 2.8 > total = 2.4).
        let mut f2 = GpuTimings {
            supported: true,
            sample_seq: 2,
            total_ms: 2.4,
            passes_ms: [0.0; GpuPass::COUNT],
            written_mask: (1 << GpuPass::Opaque as u32) | (1 << GpuPass::Ao as u32),
            active_mask: (1 << GpuPass::Opaque as u32) | (1 << GpuPass::Ao as u32),
            pass_sum_ms: 2.8,
            overlap_detected: true,
        };
        f2.passes_ms[GpuPass::Opaque as usize] = 2.0;
        f2.passes_ms[GpuPass::Ao as usize] = 0.8;
        acc.push(f2);

        let summary = acc.summarize();
        assert_eq!(summary.total_frames, 2);
        assert_eq!(summary.valid_frames, 2);
        assert_eq!(summary.duplicate_frames_skipped, 1);
        assert_eq!(summary.overlapping_frames, 1);
        assert!((summary.max_overlap_ms - 0.4).abs() < 1e-9);
        // Total GPU time comes from frame start/end (1.2, 2.4), NOT pass sums (1.0, 2.8).
        assert!((summary.total.mean_ms - 1.8).abs() < 1e-9);
        assert!((summary.total.max_ms - 2.4).abs() < 1e-9);

        let opq = summary.passes[GpuPass::Opaque as usize];
        assert_eq!(opq.active_frames, 2);
        assert_eq!(opq.sample_count, 2);
        assert_eq!(opq.zero_count, 0);
        assert!((opq.mean_ms - 1.5).abs() < 1e-9);
        assert!((opq.p50_ms - 1.0).abs() < 1e-9);
        assert!((opq.p95_ms - 2.0).abs() < 1e-9);
        assert!((opq.max_ms - 2.0).abs() < 1e-9);

        let upload = summary.passes[GpuPass::Upload as usize];
        assert_eq!(upload.active_frames, 1);
        assert_eq!(upload.sample_count, 1);
        assert!(upload.is_measured_zero());
        assert!(!upload.is_inactive());

        let post = summary.passes[GpuPass::Post as usize];
        assert!(post.is_inactive());
        assert!(!post.is_measured_zero());
        assert_eq!(post.sample_count, 0);
    }

    #[test]
    fn summary_line_omits_unsupported_or_tiny_passes() {
        let unsupported = GpuTimings::default();
        assert_eq!(unsupported.summary_line(), None);

        let mut timings = GpuTimings {
            supported: true,
            sample_seq: 1,
            total_ms: 2.50,
            passes_ms: [0.0; GpuPass::COUNT],
            written_mask: (1 << GpuPass::Opaque as u32)
                | (1 << GpuPass::RtApply as u32)
                | (1 << GpuPass::Upload as u32),
            active_mask: (1 << GpuPass::Opaque as u32)
                | (1 << GpuPass::RtApply as u32)
                | (1 << GpuPass::Upload as u32),
            pass_sum_ms: 2.002,
            overlap_detected: false,
        };
        timings.passes_ms[GpuPass::Opaque as usize] = 1.25;
        timings.passes_ms[GpuPass::RtApply as usize] = 0.75;
        timings.passes_ms[GpuPass::Upload as usize] = 0.002; // below 0.01ms display threshold
        let line = timings.summary_line().expect("supported");
        assert!(line.contains("GPU 2.50 ms"), "got: {line}");
        assert!(line.contains("opq 1.25"), "got: {line}");
        assert!(line.contains("rt 0.75"), "got: {line}");
        assert!(!line.contains("up "), "tiny pass should be omitted: {line}");
    }

    #[test]
    fn sparse_pass_frames_collect_nonzero_gpu_timestamps() {
        let mut renderer = match UnlitRenderer::new(128, 128) {
            Ok(r) => r,
            Err(err) if err.is_device_unavailable() => return,
            Err(err) => panic!("unexpected headless startup failure: {err}"),
        };
        if !renderer.last_gpu_timings().supported {
            return;
        }

        let mut store = ResourceStore::new();
        let generation = SceneGeneration(1);
        let fence = GpuFenceToken(1);
        let mesh_key = MeshKey {
            asset: AssetKey(1),
            part: MeshPart(0),
        };
        let desc = MeshGeometryDesc {
            key: mesh_key,
            version: ResourceVersion(1),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![[-2.0, -2.0, -3.0], [2.0, -2.0, -3.0], [0.0, 2.0, -3.0]],
            normals: Some(vec![[0.0, 0.0, 1.0]; 3]),
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2],
        };
        store.upsert_mesh(generation, MeshGeometry::new(desc).unwrap(), fence);
        let mat_key = MaterialKey(1);
        let mut mat = MaterialResource::new(
            mat_key,
            ResourceVersion(1),
            [0.4, 0.6, 0.8, 1.0],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        mat.blend = BlendState::OPAQUE;
        store.upsert_material(generation, mat, fence);

        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let proj = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, -1.01, -0.2, 0.0, 0.0, -1.0, 0.0,
        ];
        let mut builder = SceneSnapshotBuilder::new(generation, shot, 1);
        builder
            .set_eye_camera(
                Eye::Left,
                CameraSample {
                    shot,
                    tick: 1,
                    view: identity,
                    projection: proj,
                },
            )
            .unwrap();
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
                    transform: identity,
                    motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                    world_bounds: None,
                    skin_palette: None,
                    previous_skin_palette: None,
                    environment: None,
                },
                Some(&store),
            )
            .unwrap();
        let snapshot = builder.build().unwrap();

        // Sparse frame: only Opaque and Present execute; all optional passes are skipped.
        renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                None,
            )
            .expect("sparse baseline render");
        let base = renderer.last_gpu_timings();
        assert!(base.supported);
        assert_eq!(base.sample_seq, 1);
        assert!(
            base.total_ms > 0.0,
            "sparse frame must collect non-zero total GPU time, got {base:?}"
        );
        assert!(base.is_pass_active(GpuPass::Opaque));
        assert!(base.is_pass_active(GpuPass::Present));
        assert!(!base.is_pass_active(GpuPass::Ao));
        assert!(!base.is_pass_active(GpuPass::Post));
        assert!(!base.is_pass_active(GpuPass::ShadowMap));
        assert!(!base.is_pass_active(GpuPass::RtBuild));
        assert!(
            base.pass_ms(GpuPass::Opaque) > 0.0,
            "sparse frame must collect non-zero Opaque pass time, got {base:?}"
        );
        assert_eq!(base.pass_ms_opt(GpuPass::Ao), None);
        assert_eq!(base.pass_ms_opt(GpuPass::Post), None);

        // Enable AO + Film Grain (still sparse: no shadows/RT/filters/overlays).
        renderer.set_ambient_occlusion(1.0);
        renderer.set_film_grain(true);
        renderer
            .render_eye_with_mode(
                &mut store,
                &snapshot,
                Eye::Left,
                [0.0, 0.0, 0.0, 1.0],
                ProjectionMode::VulkanStandard,
                None,
            )
            .expect("sparse AO+Post render");
        let with_fx = renderer.last_gpu_timings();
        assert_eq!(with_fx.sample_seq, 2);
        assert!(with_fx.is_pass_active(GpuPass::Ao));
        assert!(with_fx.is_pass_active(GpuPass::Post));
        assert!(!with_fx.is_pass_active(GpuPass::ShadowMap));
        assert!(!with_fx.is_pass_active(GpuPass::RtBuild));
        assert!(
            with_fx.total_ms > 0.0
                && with_fx.pass_ms(GpuPass::Ao) > 0.0
                && with_fx.pass_ms(GpuPass::Post) > 0.0,
            "sparse AO+Post frame must collect non-zero Ao and Post times, got {with_fx:?}"
        );
    }
}
