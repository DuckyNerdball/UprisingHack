//! Replay one Chapter 1 owners trace into `kiu_engine`'s geometry, resource
//! store, and per-tick `SceneSnapshot` structures.
//!
//! Takes a log of kiutrace's `resources` probe and the folder it wrote.
//! Meshes are keyed by `(asset, shape, submesh, texture coordinates)` and
//! materials by guest address, so an animated material is replaced in place.
//! With a fourth argument, writes where each draw's first vertices end up,
//! for `check_draw_resources.py --scene`.
use kiu_engine::{
    geometry::{
        transform_uv, AlphaMode, MaterialKey, MaterialResource, ResourceVersion, TextureFormat,
        TextureKey, TextureResource,
    },
    identity::{
        AssetKey, DrawSubmission, Eye, LifetimeProof, MatchEvidence, MeshKey, MeshPart,
        MotionHistory, ObjectSlot, SceneTracker, SubmissionResolution,
    },
    material::{Coordinates, Mapping, Material, Texture},
    mesh::{Attribute, Component, Constant, Mesh, Skinning, Submesh, Usage},
    scene::{
        GpuFenceToken, RenderPassKind, ResourceStore, SceneInstanceDraw, SceneSnapshotBuilder,
    },
    Battle, CameraSample,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
    path::Path,
};

fn one() -> usize {
    1
}

type Failure = Box<dyn std::error::Error>;

#[derive(Deserialize)]
struct MeshDrawEvent {
    recorded: u64,
    eye: String,
    model: String,
    asset: String,
    #[serde(default)]
    name: String,
    shape: u32,
    submesh: u32,
    pass: u32,
    generation: u32,
    material: String,
    #[serde(default)]
    material_name: String,
    world: [f32; 12],
    at: String,
    color_write: u32,
}

/// The probe's line after a draw.
#[derive(Deserialize)]
struct ResourceEvent {
    frame: u64,
    list: u32,
    at: String,
    mesh: String,
    material: String,
    submesh: usize,
    palette: Vec<[f32; 12]>,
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
    colors: Vec<[f32; 4]>,
    coordinates: Vec<CoordinatesEvent>,
    /// each register's value and the bits of it the material sets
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
    /// 6 for a cube, whose images are one after another
    #[serde(default = "one")]
    faces: usize,
    #[serde(default = "one")]
    levels: usize,
}

/// a material as recovered, before it becomes a resource
struct Recovered {
    material: Material,
    diffuse: [f32; 4],
    coordinates: Vec<Coordinates>,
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
        let indices = data.get(s.at..s.at + s.count * 2).ok_or("a short file")?;
        submeshes.push(Submesh {
            skinning: named(
                &[Skinning::Single, Skinning::Rigid, Skinning::Smooth],
                &s.skinning,
            )?,
            bones: s.bones,
            indices: indices
                .chunks(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect(),
        });
    }
    let vertices = data[..end].to_vec();
    let mesh = Mesh::new(
        event.stride,
        attributes,
        constants,
        event.offset,
        vertices,
        submeshes,
    );
    Ok(mesh.map_err(|e| format!("{}: {e:?}", file.display()))?)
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
            source: Usage::from_number(set.source + Usage::Uv0 as u32).ok_or("a source")?,
            mapping: Mapping::from_number(set.mapping).ok_or("a mapping")?,
            matrix: set.matrix,
        });
    }
    Ok(Recovered {
        material,
        diffuse: *event.colors.get(2).ok_or("no diffuse color")?,
        coordinates,
    })
}

fn move_point(m: &[f32; 12], [x, y, z]: [f32; 3]) -> [f32; 3] {
    [0, 4, 8].map(|i| m[i] * x + m[i + 1] * y + m[i + 2] * z + m[i + 3])
}

fn synthetic_camera(shot: kiu_engine::Shot, tick: u64) -> CameraSample {
    CameraSample {
        shot,
        tick,
        view: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        projection: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
    }
}

fn main() -> Result<(), Failure> {
    let mut args = std::env::args().skip(1);
    let battle = match args.next().as_deref() {
        Some("air") => Battle::Air,
        Some("land") => Battle::Land,
        _ => return Err("usage: replay_scene air|land LOG FOLDER [OUT]".into()),
    };
    let log_path = args.next().ok_or("missing log path")?;
    let folder = args.next().ok_or("missing resource folder")?;
    let folder = Path::new(&folder);
    let mut out = match args.next() {
        Some(path) => Some(BufWriter::new(File::create(path)?)),
        None => None,
    };

    let mut tracker = SceneTracker::new(battle);
    let mut store = ResourceStore::new();
    let gen = tracker.scene_generation();
    let mut parts: HashMap<(AssetKey, u32, u32, Option<Usage>), MeshPart> = HashMap::new();
    let mut draws_by_tick: BTreeMap<u64, Vec<(MeshDrawEvent, ResourceEvent)>> = BTreeMap::new();
    let mut meshes: HashMap<String, Mesh> = HashMap::new();
    let mut materials: HashMap<String, Recovered> = HashMap::new();
    // which texture is at an address, and who is there while a material is read
    let mut textures: HashMap<(u32, usize), TextureKey> = HashMap::new();
    let mut waiting: Option<MeshDrawEvent> = None;

    for line in BufReader::new(File::open(log_path)?).lines() {
        let line = line?;
        if let Some(json) = line.strip_prefix("resource ") {
            let event: serde_json::Value = serde_json::from_str(json)?;
            let name = event["key"].as_str().unwrap_or_default().to_owned();
            match event["event"].as_str() {
                Some("mesh") => {
                    let file = folder.join(format!("{name}.mesh"));
                    meshes.insert(name, read_mesh(serde_json::from_value(event)?, &file)?);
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
                    let place = (address, event.levels);
                    if textures.insert(place, id).is_some_and(|old| old != id) {
                        return Err(format!("texture {address:08X} changed").into());
                    }
                    if store.texture(id).is_none() {
                        let pixels = std::fs::read(folder.join(format!("{name}.rgba")))?;
                        let (version, format) = (ResourceVersion(0), TextureFormat::Rgba8Unorm);
                        let (size, counts) =
                            ([event.width, event.height], [event.faces, event.levels]);
                        let texture =
                            TextureResource::from_bytes(id, version, size, format, counts, &pixels);
                        let texture = texture.map_err(|e| format!("{name}: {e:?}"))?;
                        store.upsert_texture(gen, texture, GpuFenceToken(0));
                    }
                }
                Some("draw") => {
                    let resource: ResourceEvent = serde_json::from_value(event)?;
                    let draw = waiting.take().ok_or("a resource without its draw")?;
                    if draw.at != resource.at {
                        return Err("a resource beside another draw".into());
                    }
                    let tick = draws_by_tick.entry(draw.recorded).or_default();
                    tick.push((draw, resource));
                }
                _ => {}
            }
            continue;
        }
        let Some(json) = line.strip_prefix("owner ") else {
            continue;
        };
        let event: serde_json::Value = serde_json::from_str(json)?;
        if event["event"] != "draw" || event["kind"] != "mesh" || event["geometry_shader"] != false
        {
            continue;
        }
        if waiting.replace(serde_json::from_value(event)?).is_some() {
            return Err("a draw without its resource".into());
        }
    }

    if draws_by_tick.len() < 2 {
        return Err("expected at least two recorded ticks".into());
    }

    let mut total_draws = 0usize;
    let mut ticks_checked = 0usize;
    let mut prev_tick: Option<u64> = None;
    let mut resident: HashMap<MaterialKey, MaterialResource> = HashMap::new();
    let (mut skinned, mut textured, mut replaced, mut most_pending) = (0, 0, 0, 0);

    for (tick, events) in draws_by_tick {
        if prev_tick.is_some_and(|t| t.checked_add(1) != Some(tick)) {
            return Err(format!("nonconsecutive recorded tick {tick}").into());
        }
        prev_tick = Some(tick);
        tracker.begin_tick(tick);
        let shot = tracker.shot();
        let cam = synthetic_camera(shot, tick);

        let mut builder = SceneSnapshotBuilder::new(gen, shot, tick);
        builder
            .set_eye_camera(Eye::Left, cam)
            .map_err(|e| format!("{e:?}"))?;
        builder
            .set_eye_camera(Eye::Right, cam)
            .map_err(|e| format!("{e:?}"))?;
        let mut current: HashMap<MaterialKey, MaterialResource> = HashMap::new();

        for (draw, resource) in events {
            let eye = match draw.eye.as_str() {
                "left" => Eye::Left,
                "right" => Eye::Right,
                other => return Err(format!("unknown eye {other}").into()),
            };
            let asset = AssetKey(u64::from_str_radix(&draw.asset, 16)?);
            let slot = ObjectSlot(
                u64::from(u32::from_str_radix(&draw.model, 16)?)
                    | (u64::from(draw.generation) << 32),
            );
            let mesh = meshes.get(&resource.mesh).ok_or("an unknown mesh")?;
            let recovered = materials
                .get(&resource.material)
                .ok_or("an unknown material")?;
            let failed = |e: &dyn std::fmt::Debug| format!("{}: {e:?}", draw.name);

            let mat_key = MaterialKey(key(&draw.material)?);
            // one address may be used with several counts of levels, and older captures have one
            let find = |texture: &Texture| {
                let at = |levels| textures.get(&(texture.address, levels));
                at(texture.levels() as usize).or_else(|| at(1)).copied()
            };
            let material = recovered
                .material
                .resource(mat_key, recovered.diffuse, &recovered.coordinates, find)
                .map_err(|e| failed(&e))?
                .with_debug_name(&draw.material_name);
            // passes may turn off color writes, which is the draw's business and not here
            if let Some(other) = current.insert(mat_key, material.clone()) {
                if other != material {
                    return Err(format!("{} changed within a tick", draw.material_name).into());
                }
            }
            if resident.get(&mat_key) != Some(&material) {
                store.upsert_material(gen, material.clone(), GpuFenceToken(tick));
                let old = resident.insert(mat_key, material.clone());
                replaced += usize::from(old.is_some());
            }

            let picture = recovered.material.picture(&recovered.coordinates);
            if picture.is_some() != material.albedo_texture.is_some() {
                return Err(failed(&"no image for its texture").into());
            }
            let uv = picture.map(|(_, set)| set);
            let next_part = MeshPart(parts.len().try_into()?);
            let part = *parts
                .entry((asset, draw.shape, draw.submesh, uv))
                .or_insert(next_part);
            let mesh_key = MeshKey { asset, part };
            if store.mesh(mesh_key).is_none() {
                let made = mesh
                    .geometry(mesh_key, resource.submesh, uv)
                    .map_err(|e| failed(&e))?
                    .with_debug_name(format!("{}#s{}_m{}", draw.name, draw.shape, draw.submesh));
                store.upsert_mesh(gen, made, GpuFenceToken(tick));
            }
            let geometry = store.mesh(mesh_key).ok_or("no mesh")?;
            if resource.palette.first() != Some(&draw.world) {
                return Err(failed(&"the first bone is not the draw's matrix").into());
            }
            let skin_palette = if geometry.is_skinned() {
                let range = builder.push_bone_palette(&resource.palette);
                Some(range.map_err(|e| failed(&e))?)
            } else {
                None
            };
            skinned += usize::from(skin_palette.is_some());
            textured += usize::from(picture.is_some());

            if let Some(out) = &mut out {
                // the order in which the GPU first meets them
                let mut order: Vec<u32> = Vec::new();
                for &index in geometry.indices() {
                    if order.len() == 32 {
                        break;
                    }
                    if !order.contains(&index) {
                        order.push(index);
                    }
                }
                let (mut points, mut uvs) = (Vec::new(), Vec::new());
                for index in order {
                    let index = index as usize;
                    let point = geometry.positions()[index];
                    points.push(match geometry.skin_weights() {
                        None => move_point(&draw.world, point),
                        Some(skin) => {
                            let mut sum = [0.0; 3];
                            for (&joint, &weight) in
                                skin[index].joints.iter().zip(&skin[index].weights)
                            {
                                if weight != 0.0 {
                                    let moved =
                                        move_point(&resource.palette[usize::from(joint)], point);
                                    sum = std::array::from_fn(|i| sum[i] + weight * moved[i]);
                                }
                            }
                            sum
                        }
                    });
                    if let Some(uv) = geometry.uv0() {
                        uvs.push(transform_uv(&material.texture_matrix, uv[index]));
                    }
                }
                let line = serde_json::json!({
                    "frame": resource.frame, "list": resource.list, "at": resource.at,
                    "count": geometry.indices().len(), "points": points,
                    "unit": picture.map(|(unit, _)| unit), "uvs": uvs,
                });
                writeln!(out, "{line}")?;
            }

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
            let SubmissionResolution::Resolved {
                key,
                ephemeral: true,
                motion: MotionHistory::Suppressed(_),
                ..
            } = res
            else {
                return Err(format!("unexpected identity resolution {res:?}").into());
            };
            let motion = match res {
                SubmissionResolution::Resolved { motion, .. } => motion,
                _ => unreachable!(),
            };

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
                        environment: None,
                    },
                    Some(&store),
                )
                .map_err(|e| format!("{e:?}"))?;
            total_draws += 1;
        }

        let snapshot = builder.build().map_err(|e| format!("{e:?}"))?;
        let missing = snapshot.missing_resources(&store);
        if !missing.is_empty() {
            return Err(format!("missing resources at tick {tick}: {missing:?}").into());
        }
        let left_count = snapshot.eye_view(Eye::Left).map_or(0, |v| v.draws.len());
        let right_count = snapshot.eye_view(Eye::Right).map_or(0, |v| v.draws.len());
        if left_count != right_count || left_count == 0 {
            return Err(format!(
                "eye draw mismatch at tick {tick}: left={left_count} right={right_count}"
            )
            .into());
        }
        let versions = store.snapshot_versions(&snapshot);
        if versions.meshes.len() != snapshot.required_meshes.len()
            || versions.materials.len() != snapshot.required_materials.len()
        {
            return Err(format!("version map mismatch at tick {tick}").into());
        }
        most_pending = most_pending.max(store.pending_retirement_count());
        store.reclaim_completed(GpuFenceToken(tick));
        ticks_checked += 1;
    }

    if let Some(out) = &mut out {
        out.flush()?;
    }

    let meshes = store.mesh_count();
    let materials = store.material_count();
    let textures = store.texture_count();
    let end = prev_tick.unwrap_or(0) + 100;
    let retired = store.retire_generation(gen, GpuFenceToken(end));
    let still_pending = store.reclaim_completed(GpuFenceToken(end - 1));
    if !still_pending.is_empty() {
        return Err("resources reclaimed before fence completed".into());
    }
    let reclaimed = store.reclaim_completed(GpuFenceToken(end));
    if reclaimed.len() != retired
        || store.mesh_count() != 0
        || store.material_count() != 0
        || store.texture_count() != 0
        || store.pending_retirement_count() != 0
    {
        return Err("incomplete generation reclamation".into());
    }

    println!(
        "{ticks_checked} ticks, {total_draws} mesh draws ({skinned} skinned, {textured} textured), \
         {meshes} meshes, {materials} materials, {textures} textures"
    );
    println!(
        "{replaced} materials replaced as they animated, at most {most_pending} waiting, \
         {} retired resources reclaimed",
        reclaimed.len()
    );
    Ok(())
}
