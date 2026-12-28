//! R5 offline multi-tick, multi-phase Vulkan lifecycle, fallback, and reload harness.
//!
//! Usage:
//! - Capture replay: `verify_lifecycle AIR_LOG AIR_DIR LAND_LOG LAND_DIR`
//! - Synthetic dual-surface repeated reload (initial load + 2 reloads) + shared-surface check:
//!   `verify_lifecycle --synthetic` (set `KIU_RENDERER_REQUIRE_GPU=1` to require Vulkan)
//! - Shared-renderer/shared-store single-instance dual-surface sequence only:
//!   `verify_lifecycle --shared-surface`
//! - Shared-store 25-reload retirement pressure test only:
//!   `verify_lifecycle --reload-pressure`
//!
//! Replays either recorded Chapter 1 Air/Land captures or an original synthetic
//! dual-surface scene through `PresentationRouter` and `UnlitRenderer`, validating
//! transition invalidation, reused-identifier isolation, independent and simultaneous
//! failure recovery, preview-off touch restoration, and zero leaked scene resources
//! separate from persistent pipeline/sampler caches.

use kiu_adapter::effects::{Effects, Laying};
use kiu_adapter::environment::{self, EnvironmentEvent, Images, Tables};
use kiu_engine::{
    geometry::{
        AlphaMode, CoordinateSpace, CullMode, MaterialKey, MaterialResource, MeshGeometry,
        MeshGeometryDesc, ResourceVersion, TextureFormat, TextureKey, TextureResource, Topology,
        VertexColor,
    },
    identity::{
        AssetKey, DrawSubmission, Eye, HistoryInvalidation, InstanceId, InstanceMeshKey,
        LifetimeProof, MatchEvidence, MeshKey, MeshPart, MotionHistory, ObjectSlot,
        SceneGeneration, SceneTracker, SubmissionResolution,
    },
    lighting::DrawEnvironment,
    material::{Coordinates, Mapping, Material},
    mesh::{Attribute, Component, Constant, Mesh, Skinning, Submesh, Usage},
    replacement::{Mode, Registry, Route, Support},
    scene::{
        GpuFenceToken, InspectionCamera, RenderPassKind, ResourceStore, SceneInstanceDraw,
        SceneSnapshot, SceneSnapshotBuilder,
    },
    Battle, CameraHistory, CameraSample, Shot,
};
use kiu_renderer::{
    present::{
        ActiveRoute, FallbackPolicy, PresentationLayout, PresentationRouter,
        ScreenTransformPlacement, SecondaryPreviewInput, SurfaceFrame, SurfaceOrigin, SurfaceRole,
    },
    ProjectionMode, RenderError, UnlitRenderer,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
    time::Instant,
};

type Failure = Box<dyn std::error::Error>;

fn one() -> usize {
    1
}

const WIDTH: u32 = 400;
const HEIGHT: u32 = 240;

#[derive(Clone, Deserialize)]
struct MeshDrawEvent {
    recorded: u64,
    eye: String,
    model: String,
    asset: String,
    shape: u32,
    submesh: u32,
    pass: u32,
    generation: u32,
    material: String,
    world: [f32; 12],
    offset: [f32; 3],
    color_write: u32,
    #[serde(default)]
    geometry_shader: bool,
}

#[derive(Clone, Deserialize)]
struct ResourceEvent {
    mesh: String,
    material: String,
    submesh: usize,
    palette: Vec<[f32; 12]>,
    /// older captures have none
    environment: Option<EnvironmentEvent>,
}

#[derive(Deserialize)]
struct AttributeEvent {
    usage: String,
    component: String,
    count: usize,
    offset: usize,
    scale: f32,
}

#[derive(Deserialize)]
struct ConstantEvent {
    usage: String,
    value: [f32; 4],
}

#[derive(Deserialize)]
struct SubmeshEvent {
    skinning: String,
    bones: Vec<u32>,
    at: usize,
    count: usize,
}

#[derive(Deserialize)]
struct MeshEvent {
    stride: usize,
    attributes: Vec<AttributeEvent>,
    constants: Vec<ConstantEvent>,
    offset: [f32; 3],
    submeshes: Vec<SubmeshEvent>,
}

#[derive(Deserialize)]
struct CoordinatesEvent {
    source: u32,
    mapping: u32,
    matrix: [f32; 12],
}

#[derive(Deserialize)]
struct MaterialEvent {
    flags: u32,
    colors: Vec<[f32; 4]>,
    coordinates: Vec<CoordinatesEvent>,
    state: HashMap<String, [u32; 2]>,
}

#[derive(Deserialize)]
struct TextureEvent {
    address: String,
    key: Option<String>,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default = "one")]
    faces: usize,
    #[serde(default = "one")]
    levels: usize,
}

struct RecoveredMaterial {
    material: Material,
    diffuse: [f32; 4],
    vertex_color: VertexColor,
    coordinates: Vec<Coordinates>,
}

struct RawTexture {
    key: TextureKey,
    width: u32,
    height: u32,
    counts: [usize; 2],
    rgba: Vec<u8>,
}

#[derive(Clone)]
struct DrawCamera {
    view_adjusted: [f32; 12],
    projection: [f32; 16],
    offset: [f32; 3],
}

impl DrawCamera {
    fn world_view_3x4(&self) -> [f32; 12] {
        let mut out = self.view_adjusted;
        for row in 0..3 {
            let base = row * 4;
            let t = f64::from(self.view_adjusted[base + 3])
                + f64::from(self.view_adjusted[base]) * f64::from(self.offset[0])
                + f64::from(self.view_adjusted[base + 1]) * f64::from(self.offset[1])
                + f64::from(self.view_adjusted[base + 2]) * f64::from(self.offset[2]);
            out[base + 3] = t as f32;
        }
        out
    }

    fn inspection_camera(
        &self,
        shift_right: f32,
        shift_up: f32,
    ) -> Result<InspectionCamera, Failure> {
        let r = &self.view_adjusted;
        let pos = [
            -self.offset[0] + r[0] * shift_right + r[4] * shift_up,
            -self.offset[1] + r[1] * shift_right + r[5] * shift_up,
            -self.offset[2] + r[2] * shift_right + r[6] * shift_up,
        ];
        let fx = -r[8];
        let fy = -r[9];
        let fz = -r[10];
        let yaw = fx.atan2(-fz);
        let pitch = fy.clamp(-0.99, 0.99).asin();
        let cam = InspectionCamera::new(
            pos,
            yaw,
            pitch,
            2.0 * (1.0 / 2.413_907f32).atan(),
            WIDTH as f32 / HEIGHT as f32,
            10.0,
            120_000.0,
        )
        .map_err(|e| format!("{e:?}"))?;
        Ok(cam)
    }
}

struct CaptureData {
    battle: Battle,
    meshes: HashMap<String, Mesh>,
    materials: HashMap<String, RecoveredMaterial>,
    images: Images,
    textures: BTreeMap<TextureKey, RawTexture>,
    tables: Tables,
    effects: Effects,
    ticks: BTreeMap<u64, Vec<(MeshDrawEvent, ResourceEvent, Option<DrawCamera>)>>,
}

struct TimingStats {
    warmup_frames: usize,
    samples: usize,
    min_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
}

impl TimingStats {
    fn from_samples(warmup_frames: usize, mut ms: Vec<f64>) -> Result<Self, Failure> {
        if ms.is_empty() {
            return Err("no timing samples collected".into());
        }
        ms.sort_by(|a, b| a.total_cmp(b));
        let pct = |p: f64| -> f64 {
            let idx = ((ms.len() - 1) as f64 * p).round() as usize;
            ms[idx.min(ms.len() - 1)]
        };
        Ok(Self {
            warmup_frames,
            samples: ms.len(),
            min_ms: ms[0],
            p50_ms: pct(0.50),
            p95_ms: pct(0.95),
            p99_ms: pct(0.99),
            max_ms: *ms.last().expect("non-empty"),
        })
    }
}

struct BattleSummary {
    ticks: usize,
    draws_left: usize,
    draws_right: usize,
    inspect_checks: usize,
    timings: TimingStats,
    last_snapshot: SceneSnapshot,
    last_left_cam: DrawCamera,
}

fn named<T: Copy + std::fmt::Debug>(all: &[T], name: &str) -> Result<T, Failure> {
    let found = all.iter().find(|item| format!("{item:?}") == name);
    Ok(*found.ok_or(format!("unknown {name}"))?)
}

fn hex_key(text: &str) -> Result<u64, Failure> {
    Ok(u64::from_str_radix(text, 16)?)
}

fn read_mesh(event: MeshEvent, file: &Path) -> Result<Mesh, Failure> {
    let data = std::fs::read(file)?;
    let usage = |name: &str| named(&Usage::ALL, name);
    let components = [Component::I8, Component::U8, Component::I16, Component::F32];
    let mut attributes = Vec::new();
    for a in event.attributes {
        attributes.push(Attribute {
            usage: usage(&a.usage)?,
            component: named(&components, &a.component)?,
            count: a.count,
            offset: a.offset,
            scale: a.scale,
        });
    }
    let mut constants = Vec::new();
    for c in event.constants {
        constants.push(Constant {
            usage: usage(&c.usage)?,
            value: c.value,
        });
    }
    let end = event.submeshes.first().ok_or("no submeshes")?.at;
    let mut submeshes = Vec::new();
    for s in event.submeshes {
        let indices = data.get(s.at..s.at + s.count * 2).ok_or("short mesh")?;
        submeshes.push(Submesh {
            skinning: named(
                &[Skinning::Single, Skinning::Rigid, Skinning::Smooth],
                &s.skinning,
            )?,
            bones: s.bones,
            indices: indices
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect(),
        });
    }
    Ok(Mesh::new(
        event.stride,
        attributes,
        constants,
        event.offset,
        data[..end].to_vec(),
        submeshes,
    )
    .map_err(|e| format!("{}: {e:?}", file.display()))?)
}

fn read_material(event: MaterialEvent) -> Result<RecoveredMaterial, Failure> {
    let mut state = HashMap::new();
    for (register, [value, _]) in &event.state {
        state.insert(usize::from_str_radix(register, 16)?, *value);
    }
    let material = Material::decode(|register| state.get(&register).copied().unwrap_or(0))
        .map_err(|e| format!("{e:?}"))?;
    let mut coordinates = Vec::new();
    for set in event.coordinates {
        coordinates.push(Coordinates {
            source: Usage::from_number(set.source + Usage::Uv0 as u32).ok_or("bad uv source")?,
            mapping: Mapping::from_number(set.mapping).ok_or("bad uv mapping")?,
            matrix: set.matrix,
        });
    }
    Ok(RecoveredMaterial {
        material,
        diffuse: *event.colors.get(2).ok_or("no diffuse color")?,
        vertex_color: VertexColor::new(
            *event.colors.get(1).ok_or("no ambient color")?,
            event.flags,
        ),
        coordinates,
    })
}

fn parse_uniform_camera(line: &str, offset: [f32; 3]) -> Option<DrawCamera> {
    let start = line.find("uniforms=")? + "uniforms=".len();
    let end = line[start..].find(" samples=")? + start;
    let uniforms: Vec<[f32; 4]> = serde_json::from_str(&line[start..end]).ok()?;
    if uniforms.len() < 93 {
        return None;
    }
    let mut projection = [0.0f32; 16];
    for r in 0..4 {
        projection[r * 4..r * 4 + 4].copy_from_slice(&uniforms[86 + r]);
    }
    let mut view_adjusted = [0.0f32; 12];
    for r in 0..3 {
        view_adjusted[r * 4..r * 4 + 4].copy_from_slice(&uniforms[90 + r]);
    }
    Some(DrawCamera {
        view_adjusted,
        projection,
        offset,
    })
}

fn load_capture(battle: Battle, log_path: &Path, folder: &Path) -> Result<CaptureData, Failure> {
    let mut meshes = HashMap::new();
    let mut materials = HashMap::new();
    let mut images = Images::default();
    let mut textures = BTreeMap::new();
    let mut tables = Tables::default();
    let mut effects = Effects::default();
    let mut ticks: BTreeMap<u64, Vec<(MeshDrawEvent, ResourceEvent, Option<DrawCamera>)>> =
        BTreeMap::new();

    let mut list_draws: Vec<(Option<MeshDrawEvent>, Option<ResourceEvent>)> = Vec::new();
    let mut list_samples: Vec<String> = Vec::new();

    for line in BufReader::new(File::open(log_path)?).lines() {
        let line = line?;
        if let Some(json) = line.strip_prefix("resource ") {
            let event: serde_json::Value = serde_json::from_str(json)?;
            let name = event["key"].as_str().unwrap_or_default().to_owned();
            match event["event"].as_str() {
                Some("mesh") => {
                    meshes.insert(
                        name.clone(),
                        read_mesh(
                            serde_json::from_value(event)?,
                            &folder.join(format!("{name}.mesh")),
                        )?,
                    );
                }
                Some("material") => {
                    materials.insert(name, read_material(serde_json::from_value(event)?)?);
                }
                Some("texture") => {
                    let event: TextureEvent = serde_json::from_value(event)?;
                    let Some(tex_name) = event.key else {
                        continue;
                    };
                    let id = TextureKey(hex_key(&tex_name)?);
                    let address = u32::from_str_radix(&event.address, 16)?;
                    images.insert(address, event.levels, id);
                    textures.entry(id).or_insert_with(|| {
                        let rgba = std::fs::read(folder.join(format!("{tex_name}.rgba")))
                            .expect("texture rgba file readable");
                        RawTexture {
                            key: id,
                            width: event.width,
                            height: event.height,
                            counts: [event.faces, event.levels],
                            rgba,
                        }
                    });
                }
                Some("table") => {
                    let words: Vec<u32> = serde_json::from_value(event["words"].clone())?;
                    tables.insert(hex_key(&name)?, &words)?;
                }
                Some("ground") => effects.ground(serde_json::from_value(event)?)?,
                Some("effect") => effects.effect(serde_json::from_value(event)?)?,
                Some("filter") => effects.filter_pass(serde_json::from_value(event)?)?,
                Some("overlay") => effects.overlay(serde_json::from_value(event)?)?,
                Some("draw") => {
                    let resource: ResourceEvent = serde_json::from_value(event)?;
                    if let Some((_, slot)) = list_draws.last_mut() {
                        *slot = Some(resource);
                    }
                }
                _ => {}
            }
        } else if let Some(json) = line.strip_prefix("owner ") {
            let event: serde_json::Value = serde_json::from_str(json)?;
            if event["event"] == "draw" {
                let owner = if event["model"].is_null() || event["kind"] != "mesh" {
                    None
                } else {
                    if event["geometry_shader"] != true {
                        effects.mesh_draw(&serde_json::from_value(event.clone())?);
                    }
                    Some(serde_json::from_value::<MeshDrawEvent>(event)?)
                };
                list_draws.push((owner, None));
            } else if event["event"] == "executed" {
                if !event["expected"].is_null() {
                    let expected = event["expected"].as_u64().unwrap_or(0) as usize;
                    let batch: Vec<_> =
                        list_draws.drain(..expected.min(list_draws.len())).collect();
                    let mut sample_idx = 0usize;
                    for (owner_opt, res_opt) in batch {
                        let sample_line = match owner_opt.as_ref() {
                            Some(o) if !o.geometry_shader => {
                                let s = list_samples.get(sample_idx);
                                sample_idx += 1;
                                s
                            }
                            None => {
                                let s = list_samples.get(sample_idx);
                                sample_idx += 1;
                                s
                            }
                            _ => None,
                        };
                        if let (Some(owner), Some(res)) = (owner_opt, res_opt) {
                            if !owner.geometry_shader {
                                let cam =
                                    sample_line.and_then(|s| parse_uniform_camera(s, owner.offset));
                                ticks
                                    .entry(owner.recorded)
                                    .or_default()
                                    .push((owner, res, cam));
                            }
                        }
                    }
                } else {
                    list_draws.clear();
                }
                list_samples.clear();
            }
        } else if line.contains("vertex_sample") {
            list_samples.push(line);
        }
    }

    if ticks.is_empty() {
        return Err(format!("no recorded ticks found in {}", log_path.display()).into());
    }
    Ok(CaptureData {
        battle,
        meshes,
        materials,
        images,
        textures,
        tables,
        effects,
        ticks,
    })
}

fn battle_clear(battle: Battle) -> [f32; 4] {
    match battle {
        Battle::Air => [0.22, 0.45, 0.78, 1.0],
        Battle::Land => [0.18, 0.25, 0.35, 1.0],
    }
}

fn clear_rgba_u8(clear: [f32; 4]) -> [u8; 4] {
    [
        (clear[0] * 255.0).round() as u8,
        (clear[1] * 255.0).round() as u8,
        (clear[2] * 255.0).round() as u8,
        255,
    ]
}

fn build_tick_snapshot(
    capture: &CaptureData,
    store: &mut ResourceStore,
    tracker: &mut SceneTracker,
    parts: &mut HashMap<(AssetKey, u32, u32, Option<Usage>), MeshPart>,
    tick: u64,
    events: &[(MeshDrawEvent, ResourceEvent, Option<DrawCamera>)],
    require_no_motion: bool,
) -> Result<(SceneSnapshot, DrawCamera, DrawCamera), Failure> {
    let gen = tracker.scene_generation();
    let mut left_cam: Option<DrawCamera> = None;
    let mut right_cam: Option<DrawCamera> = None;
    for (draw, _, cam) in events {
        if let Some(c) = cam {
            match draw.eye.as_str() {
                "left" if left_cam.is_none() => left_cam = Some(c.clone()),
                "right" if right_cam.is_none() => right_cam = Some(c.clone()),
                _ => {}
            }
        }
    }
    let left_cam = left_cam.ok_or(format!("tick {tick}: missing left eye camera sample"))?;
    let right_cam = right_cam.unwrap_or_else(|| left_cam.clone());

    tracker.begin_tick(tick);
    let shot = tracker.shot();
    let mut builder = SceneSnapshotBuilder::new(gen, shot, tick);
    builder
        .set_eye_camera(
            Eye::Left,
            CameraSample {
                shot,
                tick,
                view: left_cam.world_view_3x4(),
                projection: left_cam.projection,
            },
        )
        .map_err(|e| format!("{e:?}"))?;
    builder
        .set_eye_camera(
            Eye::Right,
            CameraSample {
                shot,
                tick,
                view: right_cam.world_view_3x4(),
                projection: right_cam.projection,
            },
        )
        .map_err(|e| format!("{e:?}"))?;

    let effects = Laying {
        camera: Default::default(),
        whole: None,
        effects: &capture.effects,
        tables: &capture.tables,
        images: &capture.images,
        generation: gen,
        tick,
        fence: GpuFenceToken(tick),
        texture: |key| {
            let raw = capture.textures.get(&key)?;
            environment::texture(raw.key, [raw.width, raw.height], raw.counts, &raw.rgba).ok()
        },
        draws: Default::default(),
    };
    for (draw, resource, _) in events {
        let eye = match draw.eye.as_str() {
            "left" => Eye::Left,
            "right" => Eye::Right,
            other => return Err(format!("unknown eye {other}").into()),
        };
        let asset = AssetKey(hex_key(&draw.asset)?);
        let slot = ObjectSlot(
            u64::from(u32::from_str_radix(&draw.model, 16)?) | (u64::from(draw.generation) << 32),
        );
        let mesh = capture.meshes.get(&resource.mesh).ok_or("unknown mesh")?;
        let recovered = capture
            .materials
            .get(&resource.material)
            .ok_or("unknown material")?;
        let mat_key = MaterialKey(hex_key(&draw.material)?);
        let mut material = recovered
            .material
            .resource(mat_key, recovered.diffuse, &recovered.coordinates, |a| {
                capture.images.find(a)
            })
            .map_err(|e| format!("{e:?}"))?;

        material.vertex_color = Some(recovered.vertex_color);

        for unit_tex in material.albedo_texture.into_iter().chain(
            material
                .texture_units
                .iter()
                .flatten()
                .filter_map(|u| u.texture),
        ) {
            if store.texture(unit_tex).is_none() {
                if let Some(raw) = capture.textures.get(&unit_tex) {
                    let tex = environment::texture(
                        raw.key,
                        [raw.width, raw.height],
                        raw.counts,
                        &raw.rgba,
                    )?;
                    store.upsert_texture(gen, tex, GpuFenceToken(tick));
                }
            }
        }
        store.upsert_material(gen, material.clone(), GpuFenceToken(tick));

        let uv = recovered
            .material
            .picture(&recovered.coordinates)
            .map(|(_, s)| s);
        let next_part = MeshPart(parts.len().try_into()?);
        let part = *parts
            .entry((asset, draw.shape, draw.submesh, uv))
            .or_insert(next_part);
        let mesh_key = MeshKey { asset, part };
        if store.mesh(mesh_key).is_none() {
            let made = mesh
                .geometry(mesh_key, resource.submesh, uv)
                .map_err(|e| format!("{e:?}"))?;
            store.upsert_mesh(gen, made, GpuFenceToken(tick));
        }
        let geometry = store.mesh(mesh_key).ok_or("missing mesh")?;
        let skin_palette = if geometry.is_skinned() {
            Some(
                builder
                    .push_bone_palette(&resource.palette)
                    .map_err(|e| format!("{e:?}"))?,
            )
        } else {
            None
        };
        let environment = match &resource.environment {
            Some(environment) => environment.read(&capture.tables, draw.offset)?,
            None => DrawEnvironment::default(),
        };
        let environment = builder
            .push_environment(environment)
            .map_err(|e| format!("{e:?}"))?;
        let res = tracker.submit(DrawSubmission {
            eye,
            asset,
            part,
            transform: draw.world,
            match_evidence: MatchEvidence::Identified {
                slot,
                lifetime: LifetimeProof::Unverified,
            },
        });
        let SubmissionResolution::Resolved { key, motion, .. } = res else {
            return Err(format!("unexpected resolution {res:?}").into());
        };
        if require_no_motion && matches!(motion, MotionHistory::Valid { .. }) {
            return Err(format!(
                "stale cross-battle motion history survived on tick {tick}: {motion:?}"
            )
            .into());
        }
        effects.before_draw(&mut builder, store, eye)?;
        builder
            .push_draw(
                eye,
                SceneInstanceDraw {
                    key,
                    material: Some(mat_key),
                    pass_kind: match material.alpha_mode {
                        _ if draw.color_write == 0 => RenderPassKind::DepthOnly,
                        AlphaMode::Blend => RenderPassKind::Translucent,
                        _ => RenderPassKind::Opaque,
                    },
                    pass_index: draw.pass,
                    transform: draw.world,
                    motion,
                    world_bounds: None,
                    skin_palette,
                    previous_skin_palette: None,
                    environment: Some(environment),
                },
                Some(store),
            )
            .map_err(|e| format!("{e:?}"))?;
    }

    effects.finish(&mut builder, store)?;
    let snapshot = builder.build().map_err(|e| format!("{e:?}"))?;
    Ok((snapshot, left_cam, right_cam))
}

fn assert_fully_reclaimed(
    label: &str,
    renderer: &UnlitRenderer,
    store: &ResourceStore,
) -> Result<(), Failure> {
    if renderer.uploaded_mesh_count() != 0
        || renderer.uploaded_texture_count() != 0
        || renderer.descriptor_set_count() != 0
        || store.pending_retirement_count() != 0
        || store.mesh_count() != 0
        || store.material_count() != 0
        || store.texture_count() != 0
    {
        return Err(format!(
            "{label}: incomplete reclamation (meshes={} textures={} desc={} pending={} \
             store_m={} store_mat={} store_t={})",
            renderer.uploaded_mesh_count(),
            renderer.uploaded_texture_count(),
            renderer.descriptor_set_count(),
            store.pending_retirement_count(),
            store.mesh_count(),
            store.material_count(),
            store.texture_count(),
        )
        .into());
    }
    Ok(())
}

struct LifecycleContext {
    renderer: UnlitRenderer,
    store: ResourceStore,
    tracker: SceneTracker,
    left_cam_history: CameraHistory,
    right_cam_history: CameraHistory,
}

fn run_battle(
    capture: &CaptureData,
    ctx: &mut LifecycleContext,
    inspect_shift: (f32, f32),
    require_no_motion_on_first: bool,
) -> Result<BattleSummary, Failure> {
    let mut parts = HashMap::new();
    let clear = battle_clear(capture.battle);
    let clear_u8 = clear_rgba_u8(clear);
    let tick_count = capture.ticks.len();
    let mut prev_tick: Option<u64> = None;
    let mut draws_left = 0usize;
    let mut draws_right = 0usize;
    let mut inspect_checks = 0usize;
    let mut frame_times_ms = Vec::with_capacity(tick_count.saturating_sub(1) * 2);
    let mut last_snapshot = None;
    let mut last_left_cam = None;

    for (idx, (&tick, events)) in capture.ticks.iter().enumerate() {
        let (snapshot, left_cam, right_cam) = build_tick_snapshot(
            capture,
            &mut ctx.store,
            &mut ctx.tracker,
            &mut parts,
            tick,
            events,
            require_no_motion_on_first && idx == 0,
        )?;
        let shot = ctx.tracker.shot();
        let left_prev = ctx
            .left_cam_history
            .push(CameraSample {
                shot,
                tick,
                view: left_cam.world_view_3x4(),
                projection: left_cam.projection,
            })
            .map_err(|e| format!("{e:?}"))?;
        let right_prev = ctx
            .right_cam_history
            .push(CameraSample {
                shot,
                tick,
                view: right_cam.world_view_3x4(),
                projection: right_cam.projection,
            })
            .map_err(|e| format!("{e:?}"))?;

        if idx == 0 {
            if left_prev.is_some() || right_prev.is_some() {
                return Err(format!("expected empty CameraHistory on tick 0 ({tick})").into());
            }
        } else if prev_tick.and_then(|p| p.checked_add(1)) == Some(tick)
            && (left_prev.is_none() || right_prev.is_none())
        {
            return Err(
                format!("expected continuous CameraHistory on consecutive tick {tick}").into(),
            );
        }
        prev_tick = Some(tick);

        let t0 = Instant::now();
        let left_frame = ctx.renderer.render_eye_with_mode(
            &mut ctx.store,
            &snapshot,
            Eye::Left,
            clear,
            ProjectionMode::PicaPivoted,
            None,
        )?;
        let left_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        let right_frame = ctx.renderer.render_eye_with_mode(
            &mut ctx.store,
            &snapshot,
            Eye::Right,
            clear,
            ProjectionMode::PicaPivoted,
            None,
        )?;
        let right_ms = t1.elapsed().as_secs_f64() * 1000.0;

        draws_left += left_frame.draws_submitted;
        draws_right += right_frame.draws_submitted;
        if idx > 0 {
            frame_times_ms.push(left_ms);
            frame_times_ms.push(right_ms);
        }

        if idx == 0 || idx + 1 == tick_count {
            let inspect_cam = left_cam.inspection_camera(inspect_shift.0, inspect_shift.1)?;
            let inspect_frame = ctx.renderer.render_eye_with_mode(
                &mut ctx.store,
                &snapshot,
                Eye::Left,
                clear,
                ProjectionMode::VulkanStandard,
                Some(&inspect_cam),
            )?;
            let non_clear = inspect_frame
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| **px != clear_u8)
                .count();
            if non_clear == 0 || inspect_frame.rgba8 == left_frame.rgba8 {
                return Err(format!("inspection camera check failed on tick {tick}").into());
            }
            inspect_checks += 1;
        }

        last_snapshot = Some(snapshot);
        last_left_cam = Some(left_cam);
    }

    Ok(BattleSummary {
        ticks: tick_count,
        draws_left,
        draws_right,
        inspect_checks,
        timings: TimingStats::from_samples(2, frame_times_ms)?,
        last_snapshot: last_snapshot.ok_or("no snapshot rendered")?,
        last_left_cam: last_left_cam.ok_or("no camera captured")?,
    })
}

fn check_fallback_and_policy(
    renderer: &mut UnlitRenderer,
    store: &mut ResourceStore,
    tracker: &SceneTracker,
    last_snapshot: &SceneSnapshot,
    last_cam: &DrawCamera,
) -> Result<(), Failure> {
    let mut registry = Registry::default();
    let support = Support {
        isolated: true,
        verified: true,
        session_compatible: true,
    };
    registry.register("renderer", Mode::Disabled, support);
    if registry.route("renderer") != Route::Original {
        return Err("Disabled route did not fall back to Original".into());
    }
    if registry.route("unknown_subsystem") != Route::Original {
        return Err("unknown subsystem route did not fall back to Original".into());
    }

    let gen = tracker.scene_generation();
    let shot = tracker.shot();
    let mut builder = SceneSnapshotBuilder::new(gen, shot, last_snapshot.tick.saturating_add(1));
    builder
        .set_eye_camera(
            Eye::Left,
            CameraSample {
                shot,
                tick: last_snapshot.tick.saturating_add(1),
                view: last_cam.world_view_3x4(),
                projection: last_cam.projection,
            },
        )
        .map_err(|e| format!("{e:?}"))?;
    builder
        .push_draw(
            Eye::Left,
            SceneInstanceDraw {
                key: InstanceMeshKey {
                    instance: InstanceId(999_999),
                    mesh: MeshKey {
                        asset: AssetKey(0xDEAD_BEEF),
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
        .map_err(|e| format!("{e:?}"))?;
    let missing_snap = builder.build().map_err(|e| format!("{e:?}"))?;
    match renderer.render_eye_with_mode(
        store,
        &missing_snap,
        Eye::Left,
        battle_clear(Battle::Land),
        ProjectionMode::PicaPivoted,
        None,
    ) {
        Err(RenderError::MissingResources(_)) => {}
        other => return Err(format!("expected MissingResources error, got {other:?}").into()),
    }

    // Renderer must remain healthy immediately after a fallback error.
    renderer.render_eye_with_mode(
        store,
        last_snapshot,
        Eye::Left,
        battle_clear(Battle::Land),
        ProjectionMode::PicaPivoted,
        None,
    )?;
    Ok(())
}

fn render_first_tick_and_reclaim(
    capture: &CaptureData,
    renderer: &mut UnlitRenderer,
    store: &mut ResourceStore,
    tracker: &mut SceneTracker,
) -> Result<usize, Failure> {
    let (&tick, events) = capture.ticks.iter().next().ok_or("empty capture")?;
    let mut parts = HashMap::new();
    let (snapshot, _, _) =
        build_tick_snapshot(capture, store, tracker, &mut parts, tick, events, true)?;
    let clear = battle_clear(capture.battle);
    renderer.render_eye_with_mode(
        store,
        &snapshot,
        Eye::Left,
        clear,
        ProjectionMode::PicaPivoted,
        None,
    )?;
    renderer.render_eye_with_mode(
        store,
        &snapshot,
        Eye::Right,
        clear,
        ProjectionMode::PicaPivoted,
        None,
    )?;
    let gen = tracker.scene_generation();
    store.retire_generation(gen, renderer.last_fence());
    let reclaimed = renderer.reclaim_retired(store);
    assert_fully_reclaimed("reload cycle", renderer, store)?;
    Ok(reclaimed)
}

#[allow(clippy::too_many_arguments)]
fn build_synthetic_reused_scene(
    store: &mut ResourceStore,
    gen: SceneGeneration,
    version: ResourceVersion,
    battle: Battle,
    tick: u64,
    aspect: f32,
    color: [f32; 4],
    shared_id: u64,
    fence: GpuFenceToken,
) -> Result<SceneSnapshot, Failure> {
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
    .map_err(|e| format!("{e:?}"))?;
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
    .map_err(|e| format!("{e:?}"))?;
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
    .map_err(|e| format!("{e:?}"))?;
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
    .map_err(|e| format!("{e:?}"))?
    .as_camera_sample(shot, tick);
    let mut builder = SceneSnapshotBuilder::new(gen, shot, tick);
    builder
        .set_eye_camera(Eye::Left, cam)
        .map_err(|e| format!("{e:?}"))?;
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
        .map_err(|e| format!("{e:?}"))?;
    Ok(builder.build().map_err(|e| format!("{e:?}"))?)
}

fn build_synthetic_missing_snapshot(
    gen: SceneGeneration,
    battle: Battle,
    tick: u64,
) -> Result<SceneSnapshot, Failure> {
    let shot = Shot {
        generation: gen.0,
        battle,
    };
    let cam = InspectionCamera::new(
        [0.0, 0.0, 5.0],
        0.0,
        0.0,
        std::f32::consts::FRAC_PI_3,
        400.0 / 240.0,
        0.1,
        100.0,
    )
    .map_err(|e| format!("{e:?}"))?
    .as_camera_sample(shot, tick);
    let mut builder = SceneSnapshotBuilder::new(gen, shot, tick);
    builder
        .set_eye_camera(Eye::Left, cam)
        .map_err(|e| format!("{e:?}"))?;
    builder
        .push_draw(
            Eye::Left,
            SceneInstanceDraw {
                key: InstanceMeshKey {
                    instance: InstanceId(0xDEAD),
                    mesh: MeshKey {
                        asset: AssetKey(0xDEAD_BEEF),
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
        .map_err(|e| format!("{e:?}"))?;
    Ok(builder.build().map_err(|e| format!("{e:?}"))?)
}

fn run_synthetic_dual_reload() -> Result<(), Failure> {
    let require_gpu = std::env::var("KIU_RENDERER_REQUIRE_GPU")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "strict"));

    let pri_vk = match UnlitRenderer::new(400, 240) {
        Ok(r) => r,
        Err(err) if require_gpu => return Err(format!("strict GPU mode failed: {err}").into()),
        Err(err) => {
            println!("device: unavailable ({err}) — skipping Vulkan synthetic reload run");
            return Ok(());
        }
    };
    let sec_vk = UnlitRenderer::new(320, 240)?;
    let device_name = pri_vk.device_name().to_owned();

    let mut pri_store = ResourceStore::new();
    let mut sec_store = ResourceStore::new();
    let mut router = PresentationRouter::new(Ok(pri_vk), (800, 960), (400, 240));
    router.set_secondary_renderer(Ok(sec_vk), (320, 240));
    router.set_single_screen_transforms(vec![ScreenTransformPlacement {
        from: [0.0, 0.0, 160.0, 120.0],
        to: [200.0, 120.0, 160.0, 120.0],
    }]);

    const SHARED_PRI_ID: u64 = 9801;
    const SHARED_SEC_ID: u64 = 9802;
    let cycles = [
        (
            "initial",
            SceneGeneration(1),
            Battle::Air,
            [0.0, 1.0, 0.25, 1.0],
            [0u8, 255, 64, 255],
            [1.0, 0.75, 0.0, 1.0],
            [255u8, 191, 0, 255],
            (400u32, 240u32),
            (320u32, 240u32),
            (800u32, 960u32),
            PresentationLayout::Stacked,
            0x5101u64,
            0x6101u64,
        ),
        (
            "reload-1",
            SceneGeneration(2),
            Battle::Land,
            [0.0, 0.5, 1.0, 1.0],
            [0u8, 128, 255, 255],
            [1.0, 0.0, 0.5, 1.0],
            [255u8, 0, 128, 255],
            (480u32, 288u32),
            (384u32, 288u32),
            (1200u32, 720u32),
            PresentationLayout::Corner,
            0x5202u64,
            0x6202u64,
        ),
        (
            "reload-2",
            SceneGeneration(3),
            Battle::Air,
            [1.0, 1.0, 0.0, 1.0],
            [255u8, 255, 0, 255],
            [0.25, 1.0, 1.0, 1.0],
            [64u8, 255, 255, 255],
            (400u32, 240u32),
            (320u32, 240u32),
            (1440u32, 480u32),
            PresentationLayout::SideBySide,
            0x5303u64,
            0x6303u64,
        ),
    ];

    println!("device: {device_name}");
    let mut seen_pri_checksums: BTreeSet<u64> = BTreeSet::new();
    let mut seen_sec_checksums: BTreeSet<u64> = BTreeSet::new();
    let mut base_pri_caches: Option<(usize, usize)> = None;
    let mut base_sec_caches: Option<(usize, usize)> = None;

    for (
        idx,
        &(
            label,
            gen,
            battle,
            pri_color,
            pri_px,
            sec_color,
            sec_px,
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

        let pri_snap = build_synthetic_reused_scene(
            &mut pri_store,
            gen,
            version,
            battle,
            (idx as u64) * 10,
            pri_sz.0 as f32 / pri_sz.1 as f32,
            pri_color,
            SHARED_PRI_ID,
            router.last_fence(),
        )?;
        let sec_snap = build_synthetic_reused_scene(
            &mut sec_store,
            gen,
            version,
            battle,
            (idx as u64) * 10,
            sec_sz.0 as f32 / sec_sz.1 as f32,
            sec_color,
            SHARED_SEC_ID,
            router.secondary_last_fence(),
        )?;
        let pri_missing = build_synthetic_missing_snapshot(gen, battle, (idx as u64) * 10 + 1)?;
        let sec_missing = build_synthetic_missing_snapshot(gen, battle, (idx as u64) * 10 + 1)?;

        let existing_top = SurfaceFrame::synthetic(
            pri_sz.0,
            pri_sz.1,
            [20, 30, 120, 255],
            SurfaceOrigin::ExistingPrimary,
            pri_mk,
        );
        let existing_bot = SurfaceFrame::synthetic(
            sec_sz.0,
            sec_sz.1,
            [120, 30, 20, 255],
            SurfaceOrigin::ExistingSecondary,
            sec_mk,
        );

        // Guard: on reloads, forced fault on frame 0 under HoldLastComplete must not bleed prior gen.
        if idx > 0 {
            router.set_fallback_policy(FallbackPolicy::HoldLastComplete);
            router.force_next_error(Some("reload frame 0 primary fault"));
            router.force_next_secondary_error(Some("reload frame 0 secondary fault"));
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
            if guard.primary_route != ActiveRoute::Existing
                || guard.secondary_route != Some(ActiveRoute::Existing)
                || guard.primary.marker != pri_mk
                || guard.secondary.as_ref().map(|f| f.marker) != Some(sec_mk)
            {
                return Err(format!("{label}: previous generation bled across reload").into());
            }
        }

        // Valid native render of both surfaces with reused IDs.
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
        let sec_frame = ok
            .secondary
            .as_ref()
            .ok_or("missing secondary frame in dual layout")?;
        if ok.primary_route != ActiveRoute::NativePreview
            || ok.secondary_route != Some(ActiveRoute::NativePreview)
            || ok.primary.pixel(pri_sz.0 / 2, pri_sz.1 / 2) != pri_px
            || sec_frame.pixel(sec_sz.0 / 2, sec_sz.1 / 2) != sec_px
            || !seen_pri_checksums.insert(ok.primary.checksum)
            || !seen_sec_checksums.insert(sec_frame.checksum)
        {
            return Err(format!("{label}: fresh generation pixels/checksums mismatch").into());
        }
        let pri_ck = ok.primary.checksum;
        let sec_ck = sec_frame.checksum;

        // Independent primary failure -> secondary remains NativePreview.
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
        if pri_fail.primary_route != ActiveRoute::Existing
            || pri_fail.secondary_route != Some(ActiveRoute::NativePreview)
            || pri_fail.secondary.as_ref().map(|f| f.checksum) != Some(sec_ck)
        {
            return Err(format!("{label}: independent primary failure check failed").into());
        }

        // Independent secondary failure -> primary remains NativePreview.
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
        if sec_fail.primary_route != ActiveRoute::NativePreview
            || sec_fail.primary.checksum != pri_ck
            || sec_fail.secondary_route != Some(ActiveRoute::Existing)
        {
            return Err(format!("{label}: independent secondary failure check failed").into());
        }

        // Simultaneous failure + recovery.
        router.force_next_error(Some("simultaneous top"));
        router.force_next_secondary_error(Some("simultaneous bottom"));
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
        if both_fail.primary_route != ActiveRoute::Existing
            || both_fail.secondary_route != Some(ActiveRoute::Existing)
        {
            return Err(format!("{label}: simultaneous failure check failed").into());
        }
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
        if recovered.primary_route != ActiveRoute::NativePreview
            || recovered.secondary_route != Some(ActiveRoute::NativePreview)
            || recovered.primary.checksum != pri_ck
            || recovered.secondary.as_ref().map(|f| f.checksum) != Some(sec_ck)
        {
            return Err(format!("{label}: recovery after simultaneous failure failed").into());
        }

        // Preview off -> existing outputs + touch mapping (dual + single-screen transform).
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
        let sec_rect = off_dual
            .placements
            .secondary()
            .ok_or("missing secondary rect with preview off")?;
        let dual_hit = off_dual.placements.hit_test_touch(
            sec_rect.x + sec_rect.width * 0.5,
            sec_rect.y + sec_rect.height * 0.5,
        );
        if off_dual.primary_route != ActiveRoute::Existing
            || off_dual.secondary_route != Some(ActiveRoute::Existing)
            || off_dual.primary.marker != pri_mk
            || off_dual.secondary.as_ref().map(|f| f.marker) != Some(sec_mk)
            || dual_hit.map(|h| (h.surface, h.touch_xy)) != Some((SurfaceRole::Secondary, (160, 120)))
        {
            return Err(format!("{label}: preview-off dual touch/output check failed").into());
        }

        router.set_dual_screen_mode(false);
        router.set_window_size(800, 480);
        let off_single = router.present_dual_frame(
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
        let single_hit = off_single.placements.hit_test_touch(560.0, 360.0);
        if off_single.primary_route != ActiveRoute::Existing
            || off_single.secondary.is_some()
            || single_hit.map(|h| (h.surface, h.touch_xy)) != Some((SurfaceRole::Primary, (80, 60)))
        {
            return Err(format!("{label}: preview-off single-screen touch check failed").into());
        }

        // Fence-completed retirement & cleanup.
        pri_store.retire_generation(gen, router.last_fence());
        sec_store.retire_generation(gen, router.secondary_last_fence());
        let pri_reclaimed = router.reclaim_retired(&mut pri_store);
        let sec_reclaimed = router.reclaim_secondary_retired(&mut sec_store);
        let pri_live = router.live_resource_counts();
        let sec_live = router.secondary_live_resource_counts();
        let pri_pending = pri_store.pending_retirement_count();
        let sec_pending = sec_store.pending_retirement_count();

        if (pri_live.meshes, pri_live.textures, pri_live.descriptors) != (0, 0, 0)
            || (sec_live.meshes, sec_live.textures, sec_live.descriptors) != (0, 0, 0)
            || pri_pending != 0
            || sec_pending != 0
        {
            return Err(format!(
                "{label}: leaked scene resources or pending retirements: \
                 pri={pri_live:?} (pending={pri_pending}), sec={sec_live:?} (pending={sec_pending})"
            )
            .into());
        }

        match base_pri_caches {
            None => base_pri_caches = Some((pri_live.pipelines, pri_live.samplers)),
            Some(expected) if (pri_live.pipelines, pri_live.samplers) != expected => {
                return Err(format!(
                    "{label}: primary persistent cache grew {:?} -> {:?}",
                    expected,
                    (pri_live.pipelines, pri_live.samplers)
                )
                .into());
            }
            _ => {}
        }
        match base_sec_caches {
            None => base_sec_caches = Some((sec_live.pipelines, sec_live.samplers)),
            Some(expected) if (sec_live.pipelines, sec_live.samplers) != expected => {
                return Err(format!(
                    "{label}: secondary persistent cache grew {:?} -> {:?}",
                    expected,
                    (sec_live.pipelines, sec_live.samplers)
                )
                .into());
            }
            _ => {}
        }

        println!(
            "[{label}] gen={} battle={battle:?} layout={layout:?} pri={}x{}#{pri_ck:016x} \
             sec={}x{}#{sec_ck:016x} reclaimed={pri_reclaimed}/{sec_reclaimed} \
             scene_live=0/0/0,0/0/0 caches=({},{})/({},{}) pending={pri_pending}/{sec_pending}",
            gen.0,
            pri_sz.0,
            pri_sz.1,
            sec_sz.0,
            sec_sz.1,
            pri_live.pipelines,
            pri_live.samplers,
            sec_live.pipelines,
            sec_live.samplers,
        );
    }

    println!(
        "synthetic dual-surface reload x2: OK (3 generations, reused IDs, 0 leaked scene resources, \
         persistent caches={base_pri_caches:?}/{base_sec_caches:?}, pending=0/0)"
    );
    Ok(())
}

/// Exercises one `UnlitRenderer` and one `ResourceStore` for both primary and secondary
/// surfaces (mirroring the live preview's shared renderer/store), covering:
/// pending secondary draw -> resize -> hide -> CPU image replacement -> failed primary
/// submission -> recovery -> fence-ordered shutdown & reclamation.
fn run_shared_surface_inflight() -> Result<(), Failure> {
    let require_gpu = std::env::var("KIU_RENDERER_REQUIRE_GPU")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "strict"));

    let mut renderer = match UnlitRenderer::new(400, 240) {
        Ok(r) => r,
        Err(err) if require_gpu => return Err(format!("strict GPU mode failed: {err}").into()),
        Err(err) => {
            println!("shared-surface: unavailable ({err}) — skipping Vulkan check");
            return Ok(());
        }
    };
    let mut store = ResourceStore::new();
    let gen = SceneGeneration(1);

    // Distinct keys for primary (9901) and secondary (9902) in the SAME ResourceStore.
    let pri_snap = build_synthetic_reused_scene(
        &mut store,
        gen,
        ResourceVersion(1),
        Battle::Air,
        1,
        400.0 / 240.0,
        [0.0, 1.0, 0.5, 1.0],
        9901,
        renderer.last_fence(),
    )?;
    let sec_snap = build_synthetic_reused_scene(
        &mut store,
        gen,
        ResourceVersion(1),
        Battle::Air,
        2,
        320.0 / 240.0,
        [1.0, 0.5, 0.0, 1.0],
        9902,
        renderer.last_fence(),
    )?;
    let pri_missing = build_synthetic_missing_snapshot(gen, Battle::Air, 3)?;

    // 1. Secondary draw followed by primary draw on the shared renderer.
    renderer.resize(320, 240)?;
    let sec_frame = renderer.render_eye_with_mode(
        &mut store,
        &sec_snap,
        Eye::Left,
        [0.0, 0.0, 0.0, 1.0],
        ProjectionMode::VulkanStandard,
        None,
    )?;
    let f1 = renderer.last_fence();
    if sec_frame.rgba8[((120 * 320 + 160) * 4)..((120 * 320 + 160) * 4 + 4)] != [255, 128, 0, 255]
    {
        return Err("shared-surface: initial secondary center pixel mismatch".into());
    }

    renderer.resize(400, 240)?;
    let pri_frame = renderer.render_eye_with_mode(
        &mut store,
        &pri_snap,
        Eye::Left,
        [0.0, 0.0, 0.0, 1.0],
        ProjectionMode::VulkanStandard,
        None,
    )?;
    let f2 = renderer.last_fence();
    if f2.0 <= f1.0 {
        return Err(format!("shared-surface: fence did not advance ({f1:?} -> {f2:?})").into());
    }
    if pri_frame.rgba8[((120 * 400 + 200) * 4)..((120 * 400 + 200) * 4 + 4)] != [0, 255, 128, 255]
    {
        return Err("shared-surface: initial primary center pixel mismatch".into());
    }
    let pri_marker = SurfaceFrame::from_rendered(pri_frame, 0x7101);
    let sec_marker = SurfaceFrame::from_rendered(sec_frame, 0x7201);
    if pri_marker.checksum == sec_marker.checksum {
        return Err("shared-surface: primary and secondary checksums unexpectedly collided".into());
    }

    // 2. Secondary draw followed by resize to 384x288 / 480x288.
    renderer.resize(384, 288)?;
    let sec_resized = renderer.render_eye_with_mode(
        &mut store,
        &sec_snap,
        Eye::Left,
        [0.0, 0.0, 0.0, 1.0],
        ProjectionMode::VulkanStandard,
        None,
    )?;
    if (sec_resized.width, sec_resized.height) != (384, 288) {
        return Err("shared-surface: resized secondary dimensions mismatch".into());
    }
    renderer.resize(480, 288)?;
    let pri_resized = renderer.render_eye_with_mode(
        &mut store,
        &pri_snap,
        Eye::Left,
        [0.0, 0.0, 0.0, 1.0],
        ProjectionMode::VulkanStandard,
        None,
    )?;
    if (pri_resized.width, pri_resized.height) != (480, 288) {
        return Err("shared-surface: resized primary dimensions mismatch".into());
    }
    let f3 = renderer.last_fence();
    if f3.0 <= f2.0 {
        return Err("shared-surface: fence did not advance across resize".into());
    }

    // 3. Secondary draw -> hide (omit secondary, render primary alone).
    renderer.resize(400, 240)?;
    let pri_hidden = renderer.render_eye_with_mode(
        &mut store,
        &pri_snap,
        Eye::Left,
        [0.0, 0.0, 0.0, 1.0],
        ProjectionMode::VulkanStandard,
        None,
    )?;
    if SurfaceFrame::from_rendered(pri_hidden, 0x7102).checksum != pri_marker.checksum {
        return Err("shared-surface: primary changed after hiding secondary".into());
    }

    // 4. Secondary draw -> replacement by a CPU image (distinct marker) while primary stays native.
    let cpu_secondary = SurfaceFrame::synthetic(
        320,
        240,
        [90, 40, 140, 255],
        SurfaceOrigin::ExistingSecondary,
        0x7C01,
    );
    if cpu_secondary.checksum == sec_marker.checksum {
        return Err("shared-surface: CPU replacement matched native secondary".into());
    }

    // 5. Secondary draw -> failed primary submission (MissingResources) -> immediate recovery.
    renderer.resize(320, 240)?;
    let _sec_before_fail = renderer.render_eye_with_mode(
        &mut store,
        &sec_snap,
        Eye::Left,
        [0.0, 0.0, 0.0, 1.0],
        ProjectionMode::VulkanStandard,
        None,
    )?;
    let f_before_fail = renderer.last_fence();
    renderer.resize(400, 240)?;
    match renderer.render_eye_with_mode(
        &mut store,
        &pri_missing,
        Eye::Left,
        [0.0, 0.0, 0.0, 1.0],
        ProjectionMode::VulkanStandard,
        None,
    ) {
        Err(RenderError::MissingResources(_)) => {}
        other => {
            return Err(format!(
                "shared-surface: expected MissingResources on failed primary, got {other:?}"
            )
            .into())
        }
    }
    if renderer.last_fence() != f_before_fail {
        return Err("shared-surface: failed primary mutated last_fence".into());
    }
    let pri_recovered = renderer.render_eye_with_mode(
        &mut store,
        &pri_snap,
        Eye::Left,
        [0.0, 0.0, 0.0, 1.0],
        ProjectionMode::VulkanStandard,
        None,
    )?;
    if SurfaceFrame::from_rendered(pri_recovered, 0x7103).checksum != pri_marker.checksum {
        return Err("shared-surface: recovered primary checksum mismatch".into());
    }
    let f_end = renderer.last_fence();
    if f_end.0 <= f_before_fail.0 {
        return Err("shared-surface: fence did not advance after recovery".into());
    }

    // 6. Shutdown & retirement on the shared store/renderer: all scene resources reclaimed.
    store.retire_generation(gen, f_end);
    let reclaimed = renderer.reclaim_retired(&mut store);
    assert_fully_reclaimed("shared-surface shutdown", &renderer, &store)?;
    if reclaimed != 4 {
        return Err(format!("shared-surface: expected 4 reclaimed (2m+2t), got {reclaimed}").into());
    }
    println!(
        "shared-surface in-flight sequence: OK (device={}, fences={}->{}, reclaimed={reclaimed}, \
         caches=({},{}), pending=0)",
        renderer.device_name(),
        f1.0,
        f_end.0,
        renderer.pipeline_count(),
        renderer.sampler_count(),
    );
    Ok(())
}

/// Helper that builds a two-quad scene referencing both a shared resource (`shared_id`,
/// behind at z=-4) and a surface-unique resource (`unique_id`, centered in front at z=-2)
/// inside the same `ResourceStore`.
#[allow(clippy::too_many_arguments)]
fn build_shared_and_unique_scene(
    store: &mut ResourceStore,
    gen: SceneGeneration,
    version: ResourceVersion,
    battle: Battle,
    tick: u64,
    aspect: f32,
    shared_id: u64,
    shared_rgba: [u8; 4],
    unique_id: u64,
    unique_rgba: [u8; 4],
    upsert_shared: bool,
    retire_fence: GpuFenceToken,
) -> Result<SceneSnapshot, Failure> {
    let upsert_quad = |store: &mut ResourceStore,
                       id: u64,
                       half_w: f32,
                       half_h: f32,
                       z: f32,
                       rgba: [u8; 4]|
     -> Result<(MeshKey, MaterialKey), Failure> {
        let mesh_key = MeshKey {
            asset: AssetKey(id),
            part: MeshPart(0),
        };
        let tex_key = TextureKey(id);
        let mat_key = MaterialKey(id);
        let quad = MeshGeometry::new(MeshGeometryDesc {
            key: mesh_key,
            version,
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-half_w, -half_h, z],
                [half_w, -half_h, z],
                [half_w, half_h, z],
                [-half_w, half_h, z],
            ],
            normals: None,
            uv0: Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .map_err(|e| format!("{e:?}"))?;
        store.upsert_mesh(gen, quad, retire_fence);
        let tex = TextureResource::new(
            tex_key,
            version,
            2,
            2,
            TextureFormat::Rgba8Unorm,
            vec![rgba.repeat(4)],
        )
        .map_err(|e| format!("{e:?}"))?;
        store.upsert_texture(gen, tex, retire_fence);
        let mat = MaterialResource::new(
            mat_key,
            version,
            [1.0, 1.0, 1.0, 1.0],
            Some(tex_key),
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .map_err(|e| format!("{e:?}"))?;
        store.upsert_material(gen, mat, retire_fence);
        Ok((mesh_key, mat_key))
    };

    let (shared_mesh, shared_mat) = if upsert_shared {
        upsert_quad(store, shared_id, 12.0, 9.0, -4.0, shared_rgba)?
    } else {
        (
            MeshKey {
                asset: AssetKey(shared_id),
                part: MeshPart(0),
            },
            MaterialKey(shared_id),
        )
    };
    let (unique_mesh, unique_mat) = upsert_quad(store, unique_id, 2.0, 1.5, -2.0, unique_rgba)?;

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
    .map_err(|e| format!("{e:?}"))?
    .as_camera_sample(shot, tick);
    let mut builder = SceneSnapshotBuilder::new(gen, shot, tick);
    builder
        .set_eye_camera(Eye::Left, cam)
        .map_err(|e| format!("{e:?}"))?;
    for (idx, (mesh_key, mat_key)) in [(shared_mesh, shared_mat), (unique_mesh, unique_mat)]
        .into_iter()
        .enumerate()
    {
        builder
            .push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(mesh_key.asset.0),
                        mesh: mesh_key,
                    },
                    material: Some(mat_key),
                    pass_kind: RenderPassKind::Opaque,
                    pass_index: idx as u32,
                    transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                    motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                    world_bounds: None,
                    skin_palette: None,
                    previous_skin_palette: None,
                    environment: None,
                },
                Some(store),
            )
            .map_err(|e| format!("{e:?}"))?;
    }
    Ok(builder.build().map_err(|e| format!("{e:?}"))?)
}

/// Runs 25 reloads (26 generations) on a single shared `UnlitRenderer` and `ResourceStore`,
/// alternating target sizes, reusing shared + unique keys with changed contents, deferring
/// retirement until the final consumer finishes, and verifying late retirements never delete
/// the newer version.
fn run_shared_store_reload_pressure() -> Result<(), Failure> {
    let require_gpu = std::env::var("KIU_RENDERER_REQUIRE_GPU")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "strict"));

    let mut renderer = match UnlitRenderer::new(400, 240) {
        Ok(r) => r,
        Err(err) if require_gpu => return Err(format!("strict GPU mode failed: {err}").into()),
        Err(err) => {
            println!("reload-pressure: unavailable ({err}) — skipping Vulkan check");
            return Ok(());
        }
    };
    let mut store = ResourceStore::new();

    const SHARED_ID: u64 = 9950;
    const PRI_UNIQUE_ID: u64 = 9951;
    const SEC_UNIQUE_ID: u64 = 9952;
    const RELOADS: u64 = 25;

    let mut peak_pending = 0usize;
    let mut base_caches: Option<(usize, usize)> = None;
    let mut total_reclaimed = 0usize;

    for cycle in 0..=RELOADS {
        let gen = SceneGeneration(cycle + 1);
        let version = ResourceVersion(cycle + 1);
        let battle = if cycle % 2 == 0 {
            Battle::Air
        } else {
            Battle::Land
        };
        let (pri_sz, sec_sz) = if cycle % 2 == 0 {
            ((400u32, 240u32), (320u32, 240u32))
        } else {
            ((480u32, 288u32), (384u32, 288u32))
        };

        // Distinct per-generation colors for the shared resource and each surface's unique resource.
        let shared_rgba = [
            ((cycle * 9 + 20) % 240) as u8,
            ((cycle * 17 + 40) % 240) as u8,
            ((cycle * 23 + 60) % 240) as u8,
            255,
        ];
        let pri_rgba = [
            ((cycle * 13 + 120) % 250) as u8,
            ((cycle * 7 + 30) % 250) as u8,
            ((cycle * 19 + 150) % 250) as u8,
            255,
        ];
        let sec_rgba = [
            ((cycle * 21 + 50) % 250) as u8,
            ((cycle * 11 + 160) % 250) as u8,
            ((cycle * 5 + 90) % 250) as u8,
            255,
        ];

        // Defer retirement of the overwritten version by +2 fences so it remains pending while
        // the new generation is being uploaded and rendered, then drains strictly after the
        // consumer fence advances (testing both deferred validity and late-retirement safety).
        let deferred_retire_fence = GpuFenceToken(renderer.last_fence().0.saturating_add(2));

        let pri_snap = build_shared_and_unique_scene(
            &mut store,
            gen,
            version,
            battle,
            cycle * 4,
            pri_sz.0 as f32 / pri_sz.1 as f32,
            SHARED_ID,
            shared_rgba,
            PRI_UNIQUE_ID,
            pri_rgba,
            true,
            deferred_retire_fence,
        )?;
        let sec_snap = build_shared_and_unique_scene(
            &mut store,
            gen,
            version,
            battle,
            cycle * 4 + 1,
            sec_sz.0 as f32 / sec_sz.1 as f32,
            SHARED_ID,
            shared_rgba,
            SEC_UNIQUE_ID,
            sec_rgba,
            false,
            deferred_retire_fence,
        )?;

        peak_pending = peak_pending.max(store.pending_retirement_count());

        // Attempting to reclaim before `deferred_retire_fence` must leave the deferred items queued.
        if cycle > 0 {
            let early = renderer.reclaim_retired(&mut store);
            if early != 0 {
                return Err(format!(
                    "cycle {cycle}: reclaimed {early} resources before deferred consumer fence"
                )
                .into());
            }
        }

        // Render primary (fence +1) and secondary (fence +2), verifying both shared (corner)
        // and unique (center) pixels match the current generation.
        renderer.resize(pri_sz.0, pri_sz.1)?;
        let pri_frame = renderer.render_eye_with_mode(
            &mut store,
            &pri_snap,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            None,
        )?;
        let pri_corner_off = ((10 * pri_sz.0 + 10) * 4) as usize;
        let pri_center_off = (((pri_sz.1 / 2) * pri_sz.0 + (pri_sz.0 / 2)) * 4) as usize;
        if pri_frame.rgba8[pri_corner_off..pri_corner_off + 4] != shared_rgba
            || pri_frame.rgba8[pri_center_off..pri_center_off + 4] != pri_rgba
        {
            return Err(format!("cycle {cycle}: primary shared/unique pixel mismatch").into());
        }

        renderer.resize(sec_sz.0, sec_sz.1)?;
        let sec_frame = renderer.render_eye_with_mode(
            &mut store,
            &sec_snap,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            None,
        )?;
        let sec_corner_off = ((10 * sec_sz.0 + 10) * 4) as usize;
        let sec_center_off = (((sec_sz.1 / 2) * sec_sz.0 + (sec_sz.0 / 2)) * 4) as usize;
        if sec_frame.rgba8[sec_corner_off..sec_corner_off + 4] != shared_rgba
            || sec_frame.rgba8[sec_center_off..sec_center_off + 4] != sec_rgba
        {
            return Err(format!("cycle {cycle}: secondary shared/unique pixel mismatch").into());
        }

        // Now `last_fence >= deferred_retire_fence`: draining the late retirement of gen_{cycle-1}
        // must NOT delete gen_cycle's newer versions of the same keys!
        total_reclaimed += renderer.reclaim_retired(&mut store);
        if store.pending_retirement_count() != 0 {
            return Err(format!(
                "cycle {cycle}: pending retirements did not drain ({})",
                store.pending_retirement_count()
            )
            .into());
        }
        if renderer.uploaded_mesh_count() != 3 || renderer.uploaded_texture_count() != 3 {
            return Err(format!(
                "cycle {cycle}: late retirement corrupted live counts (meshes={} textures={})",
                renderer.uploaded_mesh_count(),
                renderer.uploaded_texture_count()
            )
            .into());
        }

        // Re-render primary after draining the late retirement to prove new versions remain valid.
        renderer.resize(pri_sz.0, pri_sz.1)?;
        let post_drain = renderer.render_eye_with_mode(
            &mut store,
            &pri_snap,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            None,
        )?;
        if post_drain.rgba8[pri_corner_off..pri_corner_off + 4] != shared_rgba
            || post_drain.rgba8[pri_center_off..pri_center_off + 4] != pri_rgba
        {
            return Err(format!("cycle {cycle}: post-drain primary pixel mismatch").into());
        }

        match base_caches {
            None => base_caches = Some((renderer.pipeline_count(), renderer.sampler_count())),
            Some(expected) => {
                let now = (renderer.pipeline_count(), renderer.sampler_count());
                if now != expected {
                    return Err(format!(
                        "cycle {cycle}: persistent caches grew {expected:?} -> {now:?}"
                    )
                    .into());
                }
            }
        }
    }

    // Final teardown of the last generation drains every scene resource to zero.
    store.retire_generation(SceneGeneration(RELOADS + 1), renderer.last_fence());
    peak_pending = peak_pending.max(store.pending_retirement_count());
    let final_reclaimed = renderer.reclaim_retired(&mut store);
    total_reclaimed += final_reclaimed;
    assert_fully_reclaimed("reload-pressure final drain", &renderer, &store)?;
    println!(
        "reload-pressure x{RELOADS}: OK (device={}, generations={}, peak_pending={peak_pending}, \
         total_reclaimed={total_reclaimed}, final_scene_live=0/0/0, persistent_caches={base_caches:?}, pending=0)",
        renderer.device_name(),
        RELOADS + 1,
    );
    Ok(())
}

fn main() -> Result<(), Failure> {
    let mut args = std::env::args().skip(1);
    let first = args.next().ok_or("missing AIR_LOG or --synthetic or --shared-surface or --reload-pressure")?;
    if first == "--synthetic" {
        run_synthetic_dual_reload()?;
        run_shared_surface_inflight()?;
        return run_shared_store_reload_pressure();
    }
    if first == "--shared-surface" {
        return run_shared_surface_inflight();
    }
    if first == "--reload-pressure" {
        return run_shared_store_reload_pressure();
    }
    let air_log = first;
    let air_dir = args.next().ok_or("missing AIR_DIR")?;
    let land_log = args.next().ok_or("missing LAND_LOG")?;
    let land_dir = args.next().ok_or("missing LAND_DIR")?;

    let air = load_capture(Battle::Air, Path::new(&air_log), Path::new(&air_dir))?;
    let land = load_capture(Battle::Land, Path::new(&land_log), Path::new(&land_dir))?;

    let mut ctx = LifecycleContext {
        renderer: UnlitRenderer::new(WIDTH, HEIGHT)?,
        store: ResourceStore::new(),
        tracker: SceneTracker::new(Battle::Air),
        left_cam_history: CameraHistory::default(),
        right_cam_history: CameraHistory::default(),
    };

    // Phase 1: Air Battle
    let air_summary = run_battle(&air, &mut ctx, (220.0, 90.0), false)?;

    // Phase 2: Air-to-Land transition
    let air_gen = ctx.tracker.scene_generation();
    ctx.tracker.battle_transition(Battle::Land);
    ctx.left_cam_history.reset();
    ctx.right_cam_history.reset();
    ctx.store
        .retire_generation(air_gen, ctx.renderer.last_fence());
    let air_reclaimed = ctx.renderer.reclaim_retired(&mut ctx.store);
    if air_reclaimed == 0 {
        return Err("expected non-zero GPU resources reclaimed after Air Battle".into());
    }
    assert_fully_reclaimed("air->land transition", &ctx.renderer, &ctx.store)?;

    // Phase 3: Land Battle
    let land_summary = run_battle(&land, &mut ctx, (-40.0, 35.0), true)?;

    // Phase 4: Compatibility fallback & policy gate
    check_fallback_and_policy(
        &mut ctx.renderer,
        &mut ctx.store,
        &ctx.tracker,
        &land_summary.last_snapshot,
        &land_summary.last_left_cam,
    )?;

    // Phase 5: Teardown & two full reload cycles
    let land_gen = ctx.tracker.scene_generation();
    ctx.store
        .retire_generation(land_gen, ctx.renderer.last_fence());
    let land_reclaimed = ctx.renderer.reclaim_retired(&mut ctx.store);
    if land_reclaimed == 0 {
        return Err("expected non-zero GPU resources reclaimed after Land Battle".into());
    }
    assert_fully_reclaimed("land teardown", &ctx.renderer, &ctx.store)?;

    let base_pipelines = ctx.renderer.pipeline_count();
    let base_samplers = ctx.renderer.sampler_count();
    let mut cycle_reclaimed = Vec::new();
    for _cycle in 1..=2 {
        ctx.tracker.battle_transition(Battle::Air);
        let air_r = render_first_tick_and_reclaim(
            &air,
            &mut ctx.renderer,
            &mut ctx.store,
            &mut ctx.tracker,
        )?;
        ctx.tracker.battle_transition(Battle::Land);
        let land_r = render_first_tick_and_reclaim(
            &land,
            &mut ctx.renderer,
            &mut ctx.store,
            &mut ctx.tracker,
        )?;
        cycle_reclaimed.push((air_r, land_r));
        if ctx.renderer.pipeline_count() != base_pipelines
            || ctx.renderer.sampler_count() != base_samplers
        {
            return Err(format!(
                "handle cache grew during reload: pipelines {}->{}, samplers {}->{}",
                base_pipelines,
                ctx.renderer.pipeline_count(),
                base_samplers,
                ctx.renderer.sampler_count()
            )
            .into());
        }
    }

    println!("device: {}", ctx.renderer.device_name());
    println!(
        "air: {} ticks, draws L={} R={}, inspect_checks={}, warmup={}, samples={}, \
         min={:.3}ms p50={:.3}ms p95={:.3}ms p99={:.3}ms max={:.3}ms",
        air_summary.ticks,
        air_summary.draws_left,
        air_summary.draws_right,
        air_summary.inspect_checks,
        air_summary.timings.warmup_frames,
        air_summary.timings.samples,
        air_summary.timings.min_ms,
        air_summary.timings.p50_ms,
        air_summary.timings.p95_ms,
        air_summary.timings.p99_ms,
        air_summary.timings.max_ms,
    );
    println!("air->land transition: OK, reclaimed={air_reclaimed}, live=0");
    println!(
        "land: {} ticks, draws L={} R={}, inspect_checks={}, warmup={}, samples={}, \
         min={:.3}ms p50={:.3}ms p95={:.3}ms p99={:.3}ms max={:.3}ms",
        land_summary.ticks,
        land_summary.draws_left,
        land_summary.draws_right,
        land_summary.inspect_checks,
        land_summary.timings.warmup_frames,
        land_summary.timings.samples,
        land_summary.timings.min_ms,
        land_summary.timings.p50_ms,
        land_summary.timings.p95_ms,
        land_summary.timings.p99_ms,
        land_summary.timings.max_ms,
    );
    println!("fallback & policy: OK (Disabled/unknown->Original, MissingResources recovered)");
    println!(
        "reload x2: OK, land_reclaimed={land_reclaimed}, cycles={cycle_reclaimed:?}, \
         pipelines={base_pipelines}->{}, samplers={base_samplers}->{}, live=0",
        ctx.renderer.pipeline_count(),
        ctx.renderer.sampler_count(),
    );
    Ok(())
}
