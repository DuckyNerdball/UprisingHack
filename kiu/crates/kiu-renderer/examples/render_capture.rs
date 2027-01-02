//! Render one real Chapter 1 tick from a `resources` capture on headless Vulkan.
//!
//! Usage: `render_capture air|land LOG FOLDER OUT_PREFIX [TICK]`
//! Writes `<OUT_PREFIX>_left.{png,ppm}`, `<OUT_PREFIX>_right.{png,ppm}`, and
//! `<OUT_PREFIX>_inspect.{png,ppm}` (an off-axis inspection camera on the same
//! frozen snapshot). Keep all outputs in ignored local capture directories.
use kiu_adapter::effects::{Effects, Laying};
use kiu_adapter::environment::{self, EnvironmentEvent, Images, Tables};
use kiu_engine::{
    geometry::{AlphaMode, MaterialKey, TextureKey, VertexColor},
    identity::{
        AssetKey, DrawSubmission, Eye, LifetimeProof, MatchEvidence, MeshKey, MeshPart, ObjectSlot,
        SceneTracker, SubmissionResolution,
    },
    lighting::DrawEnvironment,
    material::{Coordinates, Mapping, Material},
    mesh::{Attribute, Component, Constant, Mesh, Skinning, Submesh, Usage},
    scene::{
        GpuFenceToken, InspectionCamera, RenderPassKind, ResourceStore, SceneInstanceDraw,
        SceneSnapshotBuilder,
    },
    Battle, CameraSample,
};
use kiu_renderer::{ProjectionMode, RenderedFrame, UnlitRenderer};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::{BufRead, BufReader, BufWriter},
    path::Path,
};

type Failure = Box<dyn std::error::Error>;

fn one() -> usize {
    1
}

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

struct Recovered {
    material: Material,
    diffuse: [f32; 4],
    vertex_color: VertexColor,
    coordinates: Vec<Coordinates>,
}

#[derive(Clone)]
struct DrawCamera {
    /// Adjusted view `[R, t_adj]` from uniforms 90..93 (expects `world + offset`).
    view_adjusted: [f32; 12],
    /// Raw PICA projection from uniforms 86..90.
    projection: [f32; 16],
    /// Camera world position negated (`-C`) from `owner.offset`.
    offset: [f32; 3],
}

impl DrawCamera {
    /// Reconstructs the full world-space 3x4 view `[R, t_adj + R * offset]` in `f64`.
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

    /// Builds an off-axis upright `InspectionCamera` shifted right and slightly up
    /// from the captured camera, looking along the same scene direction.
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
        // Forward vector in world space is -row_2 of view matrix.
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
            400.0 / 240.0,
            10.0,
            120_000.0,
        )
        .map_err(|e| format!("{e:?}"))?;
        Ok(cam)
    }
}

fn named<T: Copy + std::fmt::Debug>(all: &[T], name: &str) -> Result<T, Failure> {
    let found = all.iter().find(|item| format!("{item:?}") == name);
    Ok(*found.ok_or(format!("unknown {name}"))?)
}

fn key(text: &str) -> Result<u64, Failure> {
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
    let vertices = data[..end].to_vec();
    Ok(Mesh::new(
        event.stride,
        attributes,
        constants,
        event.offset,
        vertices,
        submeshes,
    )
    .map_err(|e| format!("{}: {e:?}", file.display()))?)
}

fn read_material(event: MaterialEvent) -> Result<Recovered, Failure> {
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
    Ok(Recovered {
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

fn write_png(frame: &RenderedFrame, path: &Path) -> Result<(), Failure> {
    let file = File::create(path)?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&frame.rgba8)?;
    Ok(())
}

fn main() -> Result<(), Failure> {
    let mut args = std::env::args().skip(1);
    let battle = match args.next().as_deref() {
        Some("air") => Battle::Air,
        Some("land") => Battle::Land,
        _ => return Err("usage: render_capture air|land LOG FOLDER OUT_PREFIX [TICK]".into()),
    };
    let log_path = args.next().ok_or("missing log path")?;
    let folder = Path::new(&args.next().ok_or("missing resource folder")?).to_path_buf();
    let out_prefix = args.next().ok_or("missing out prefix")?;
    let wanted_tick: Option<u64> = args.next().map(|s| s.parse()).transpose()?;

    let mut store = ResourceStore::new();
    let mut tracker = SceneTracker::new(battle);
    let gen = tracker.scene_generation();
    let mut meshes: HashMap<String, Mesh> = HashMap::new();
    let mut materials: HashMap<String, Recovered> = HashMap::new();
    let mut images = Images::default();
    let mut tables = Tables::default();
    let mut effects = Effects::default();
    let mut parts: HashMap<(AssetKey, u32, u32, Option<Usage>), MeshPart> = HashMap::new();

    // Pair executed GPU lists with `vertex_sample` lines, exactly like check_draw_resources.py.
    let mut list_draws: Vec<(Option<MeshDrawEvent>, Option<ResourceEvent>)> = Vec::new();
    let mut list_samples: Vec<String> = Vec::new();
    let mut draws_by_tick: BTreeMap<u64, Vec<(MeshDrawEvent, ResourceEvent, Option<DrawCamera>)>> =
        BTreeMap::new();

    for line in BufReader::new(File::open(&log_path)?).lines() {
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
                    let Some(name) = event.key else {
                        continue;
                    };
                    let id = TextureKey(key(&name)?);
                    let address = u32::from_str_radix(&event.address, 16)?;
                    images.insert(address, event.levels, id);
                    if store.texture(id).is_none() {
                        let pixels = std::fs::read(folder.join(format!("{name}.rgba")))?;
                        let tex = environment::texture(
                            id,
                            [event.width, event.height],
                            [event.faces, event.levels],
                            &pixels,
                        )
                        .map_err(|e| format!("{name}: {e}"))?;
                        store.upsert_texture(gen, tex, GpuFenceToken(0));
                    }
                }
                Some("table") => {
                    let words: Vec<u32> = serde_json::from_value(event["words"].clone())?;
                    tables.insert(key(&name)?, &words)?;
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
                                draws_by_tick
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

    let (&tick, events) = match wanted_tick {
        Some(t) => draws_by_tick
            .get_key_value(&t)
            .ok_or("requested tick not found")?,
        None => draws_by_tick
            .iter()
            .next()
            .ok_or("no recorded ticks found")?,
    };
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
    let left_cam = left_cam.ok_or("no left eye camera sample found for tick")?;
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
        effects: &effects,
        tables: &tables,
        images: &images,
        generation: gen,
        tick,
        fence: GpuFenceToken(0),
        // the store has them all
        texture: |_| None,
        draws: Default::default(),
    };
    for (draw, resource, _) in events {
        let eye = match draw.eye.as_str() {
            "left" => Eye::Left,
            "right" => Eye::Right,
            other => return Err(format!("unknown eye {other}").into()),
        };
        let asset = AssetKey(u64::from_str_radix(&draw.asset, 16)?);
        let slot = ObjectSlot(
            u64::from(u32::from_str_radix(&draw.model, 16)?) | (u64::from(draw.generation) << 32),
        );
        let mesh = meshes.get(&resource.mesh).ok_or("unknown mesh")?;
        let recovered = materials
            .get(&resource.material)
            .ok_or("unknown material")?;
        let mat_key = MaterialKey(key(&draw.material)?);
        let mut material = recovered
            .material
            .resource(mat_key, recovered.diffuse, &recovered.coordinates, |a| {
                images.find(a)
            })
            .map_err(|e| format!("{e:?}"))?;
        material.vertex_color = Some(recovered.vertex_color);
        // nothing is on the GPU yet, so what this replaces has no fence to wait for
        store.upsert_material(gen, material.clone(), GpuFenceToken(0));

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
            store.upsert_mesh(gen, made, GpuFenceToken(0));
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
            Some(environment) => environment.read(&tables, draw.offset)?,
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
        effects.before_draw(&mut builder, &mut store, eye)?;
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
                Some(&store),
            )
            .map_err(|e| format!("{e:?}"))?;
    }

    effects.finish(&mut builder, &mut store)?;
    let snapshot = builder.build().map_err(|e| format!("{e:?}"))?;
    let mut renderer = UnlitRenderer::new(400, 240)?;
    let clear = match battle {
        Battle::Air => [0.22, 0.45, 0.78, 1.0],
        Battle::Land => [0.18, 0.25, 0.35, 1.0],
    };

    let left_frame = renderer.render_eye_with_mode(
        &mut store,
        &snapshot,
        Eye::Left,
        clear,
        ProjectionMode::PicaPivoted,
        None,
    )?;
    let right_frame = renderer.render_eye_with_mode(
        &mut store,
        &snapshot,
        Eye::Right,
        clear,
        ProjectionMode::PicaPivoted,
        None,
    )?;

    // Shift inspection camera slightly off-axis into open space, keeping Y upright in Vulkan.
    let (shift_r, shift_u) = match battle {
        Battle::Air => (220.0, 90.0),
        Battle::Land => (-40.0, 35.0),
    };
    let inspect_cam = left_cam.inspection_camera(shift_r, shift_u)?;
    // UnlitRenderer flips row 1 for InspectionCamera so output is natively upright.
    let inspect_upright = renderer.render_eye_with_mode(
        &mut store,
        &snapshot,
        Eye::Left,
        clear,
        ProjectionMode::VulkanStandard,
        Some(&inspect_cam),
    )?;

    let left_png = format!("{out_prefix}_left.png");
    let right_png = format!("{out_prefix}_right.png");
    let inspect_png = format!("{out_prefix}_inspect.png");
    write_png(&left_frame, Path::new(&left_png))?;
    write_png(&right_frame, Path::new(&right_png))?;
    write_png(&inspect_upright, Path::new(&inspect_png))?;
    left_frame.write_ppm(Path::new(&format!("{out_prefix}_left.ppm")))?;
    right_frame.write_ppm(Path::new(&format!("{out_prefix}_right.ppm")))?;
    inspect_upright.write_ppm(Path::new(&format!("{out_prefix}_inspect.ppm")))?;

    let clear_u8 = [
        (clear[0] * 255.0).round() as u8,
        (clear[1] * 255.0).round() as u8,
        (clear[2] * 255.0).round() as u8,
        255,
    ];
    let non_clear = left_frame
        .rgba8
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| **px != clear_u8)
        .count();
    let diffs = left_frame
        .rgba8
        .iter()
        .zip(&inspect_upright.rgba8)
        .filter(|(a, b)| a != b)
        .count();

    let fence = renderer.last_fence();
    store.retire_generation(gen, fence);
    let destroyed = renderer.reclaim_retired(&mut store);
    if renderer.uploaded_mesh_count() != 0
        || renderer.uploaded_texture_count() != 0
        || store.pending_retirement_count() != 0
    {
        return Err("incomplete GPU reclamation after render_capture".into());
    }

    println!(
        "{} tick {tick} on {}: {} draws, {} left out, {} non-clear px ({:.1}%), inspect diff {} bytes, \
         {} GPU resources reclaimed",
        match battle {
            Battle::Air => "air",
            Battle::Land => "land",
        },
        renderer.device_name(),
        left_frame.draws_submitted,
        left_frame.draws_skipped,
        non_clear,
        100.0 * non_clear as f64 / (400.0 * 240.0),
        diffs,
        destroyed
    );
    Ok(())
}
