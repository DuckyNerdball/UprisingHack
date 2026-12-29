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
}

impl GpuPass {
    pub const COUNT: usize = 13;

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
    ];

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
        }
    }
}

/// Per-frame GPU timing measurements in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuTimings {
    /// `true` when the active Vulkan device/queue supports timestamp queries.
    pub supported: bool,
    /// Total GPU time from command buffer start to end, in milliseconds.
    pub total_ms: f64,
    /// Individual pass GPU durations indexed by [`GpuPass`], in milliseconds.
    pub passes_ms: [f64; GpuPass::COUNT],
}

impl GpuTimings {
    pub fn pass_ms(&self, pass: GpuPass) -> f64 {
        self.passes_ms[pass as usize]
    }

    /// Formats a compact one-line summary for the Debug window.
    pub fn summary_line(&self) -> Option<String> {
        if !self.supported {
            return None;
        }
        let mut parts = Vec::new();
        for pass in GpuPass::ALL {
            let ms = self.pass_ms(pass);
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
            total_ms: 0.0,
            passes_ms: [0.0; GpuPass::COUNT],
        };
        Some(Self {
            pool,
            period_ns,
            valid_mask,
            written_mask: 0,
            frame_written: false,
            last: empty,
            smoothed: empty,
            has_sample: false,
        })
    }

    /// Reads back timestamps from the previously completed frame (must be called after its fence is signaled).
    ///
    /// Uses `WITH_AVAILABILITY` so sparse frames (where only a subset of passes executed and
    /// unwritten queries remain `NOT_READY`) still collect every written pass timestamp and total
    /// frame time cleanly without stalling.
    pub(crate) unsafe fn collect(&mut self, device: &ash::Device) {
        if !self.frame_written {
            return;
        }
        self.frame_written = false;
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
        let read_pair = |start_q: usize, end_q: usize| -> Option<f64> {
            let [start, start_avail] = raw[start_q];
            let [end, end_avail] = raw[end_q];
            if start_avail == 0 || end_avail == 0 {
                return None;
            }
            let ticks = end.wrapping_sub(start) & self.valid_mask;
            Some((ticks as f64) * self.period_ns * 1e-6)
        };
        let Some(total_ms) = read_pair(FRAME_START_QUERY as usize, FRAME_END_QUERY as usize) else {
            return;
        };
        let mut passes_ms = [0.0f64; GpuPass::COUNT];
        for pass in GpuPass::ALL {
            let idx = pass as usize;
            if (self.written_mask & (1u32 << idx)) != 0 {
                if let Some(ms) = read_pair(idx * 2, idx * 2 + 1) {
                    passes_ms[idx] = ms;
                }
            }
        }
        self.last = GpuTimings {
            supported: true,
            total_ms,
            passes_ms,
        };
        if !self.has_sample {
            self.smoothed = self.last;
            self.has_sample = true;
        } else {
            const ALPHA: f64 = 0.15;
            self.smoothed.total_ms =
                self.smoothed.total_ms * (1.0 - ALPHA) + self.last.total_ms * ALPHA;
            for i in 0..GpuPass::COUNT {
                self.smoothed.passes_ms[i] =
                    self.smoothed.passes_ms[i] * (1.0 - ALPHA) + self.last.passes_ms[i] * ALPHA;
            }
        }
    }

    /// Resets the query pool and records the frame-start timestamp.
    pub(crate) unsafe fn begin_frame(&mut self, device: &ash::Device, cmd: vk::CommandBuffer) {
        self.written_mask = 0;
        self.frame_written = true;
        device.cmd_reset_query_pool(cmd, self.pool, 0, QUERY_COUNT);
        device.cmd_write_timestamp(
            cmd,
            vk::PipelineStageFlags::TOP_OF_PIPE,
            self.pool,
            FRAME_START_QUERY,
        );
    }

    pub(crate) unsafe fn begin_pass(
        &mut self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        pass: GpuPass,
    ) {
        let idx = pass as u32;
        device.cmd_write_timestamp(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, self.pool, idx * 2);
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
    fn summary_line_omits_unsupported_or_tiny_passes() {
        let unsupported = GpuTimings::default();
        assert_eq!(unsupported.summary_line(), None);

        let mut timings = GpuTimings {
            supported: true,
            total_ms: 2.50,
            passes_ms: [0.0; GpuPass::COUNT],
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
            positions: vec![
                [-2.0, -2.0, -3.0],
                [2.0, -2.0, -3.0],
                [0.0, 2.0, -3.0],
            ],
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
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, -1.01, -0.2,
            0.0, 0.0, -1.0, 0.0,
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
        assert!(
            base.total_ms > 0.0,
            "sparse frame must collect non-zero total GPU time, got {base:?}"
        );
        assert!(
            base.pass_ms(GpuPass::Opaque) > 0.0,
            "sparse frame must collect non-zero Opaque pass time, got {base:?}"
        );
        assert_eq!(base.pass_ms(GpuPass::Ao), 0.0);
        assert_eq!(base.pass_ms(GpuPass::Post), 0.0);
        assert_eq!(base.pass_ms(GpuPass::ShadowMap), 0.0);
        assert_eq!(base.pass_ms(GpuPass::RtBuild), 0.0);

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
        assert!(
            with_fx.total_ms > 0.0 && with_fx.pass_ms(GpuPass::Ao) > 0.0 && with_fx.pass_ms(GpuPass::Post) > 0.0,
            "sparse AO+Post frame must collect non-zero Ao and Post times, got {with_fx:?}"
        );
        assert_eq!(with_fx.pass_ms(GpuPass::ShadowMap), 0.0);
        assert_eq!(with_fx.pass_ms(GpuPass::RtBuild), 0.0);
    }
}
