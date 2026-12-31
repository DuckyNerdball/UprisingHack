//! An original scene, made here from numbers, and what its pictures must show.

use kiu_engine::effect::Effect;
use kiu_engine::filter::{FilterPass, Image, PictureFilter};
use kiu_engine::geometry::{
    AlphaMode, CoordinateSpace, CullMode, MaterialKey, MaterialResource, MeshGeometry,
    MeshGeometryDesc, ResourceVersion, TextureFormat, TextureKey, TextureResource, Topology,
};
use kiu_engine::ground::GroundQuad;
use kiu_engine::identity::{
    AssetKey, Eye, HistoryInvalidation, InstanceId, InstanceMeshKey, MeshKey, MeshPart,
    MotionHistory, SceneGeneration,
};
use kiu_engine::overlay::{OverlayBatch, SCREEN, ScreenQuad};
use kiu_engine::scene::{
    GpuFenceToken, InspectionCamera, RenderPassKind, ResourceStore, SceneInstanceDraw,
    SceneSnapshot, SceneSnapshotBuilder, SnapshotError,
};
use kiu_engine::{Battle, Shot};
use kiu_renderer::{RenderError, RenderedFrame, UnlitRenderer};

pub type Failure = Box<dyn std::error::Error>;

/// Each has everything the ones before it have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Empty,
    Geometry,
    Transparent,
    Postprocess,
    Overlay,
}

pub const STAGES: [Stage; 5] = [
    Stage::Empty,
    Stage::Geometry,
    Stage::Transparent,
    Stage::Postprocess,
    Stage::Overlay,
];

pub const SKY: [f32; 4] = [0.2, 0.4, 0.6, 1.0];
const HAZE: [f32; 4] = [1.0, 0.4, 0.0, 0.5];
const STAMP: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const SECOND_STAMP: [f32; 4] = [1.0, 0.0, 1.0, 1.0];

const SPHERES: usize = 40;
const GLASS: usize = 3;
const OVERLAYS: usize = 7;
const PASSES: usize = 4;
const GENERATION: SceneGeneration = SceneGeneration(1);
const SHOT: Shot = Shot {
    generation: 1,
    battle: Battle::Land,
};

const GROUND_MESH: u64 = 100;
const HAZE_PAINT: MaterialKey = MaterialKey(50);
const GLASS_PAINT: MaterialKey = MaterialKey(51);

fn mesh(id: u64, positions: Vec<[f32; 3]>, uvs: Vec<[f32; 2]>, indices: Vec<u32>) -> MeshGeometry {
    let desc = MeshGeometryDesc {
        key: mesh_key(id),
        version: ResourceVersion(0),
        coordinate_space: CoordinateSpace::Local,
        topology: Topology::Triangles,
        colors: Some(vec![[1.0; 4]; positions.len()]),
        positions,
        normals: None,
        uv0: Some(uvs),
        skin_weights: None,
        indices,
    };
    MeshGeometry::new(desc).expect("a valid mesh")
}

fn mesh_key(id: u64) -> MeshKey {
    MeshKey {
        asset: AssetKey(id),
        part: MeshPart(0),
    }
}

/// `place` puts a point of the grid, from 0 to 1 both ways, in the mesh.
fn grid(id: u64, [columns, rows]: [u32; 2], place: impl Fn(f32, f32) -> [f32; 3]) -> MeshGeometry {
    let (mut positions, mut uvs, mut indices) = (vec![], vec![], vec![]);
    for y in 0..=rows {
        for x in 0..=columns {
            let (u, v) = (x as f32 / columns as f32, y as f32 / rows as f32);
            positions.push(place(u, v));
            uvs.push([u * 4.0, v * 4.0]);
            if x < columns && y < rows {
                let a = y * (columns + 1) + x;
                let below = a + columns + 1;
                indices.extend([a, below, a + 1, a + 1, below, below + 1]);
            }
        }
    }
    mesh(id, positions, uvs, indices)
}

fn texture(key: u64, side: u32, texel: impl Fn(u32, u32) -> [u8; 4]) -> TextureResource {
    let places = (0..side).flat_map(|y| (0..side).map(move |x| (x, y)));
    let pixels = places.flat_map(|(x, y)| texel(x, y)).collect();
    let format = TextureFormat::Rgba8Unorm;
    let (key, version) = (TextureKey(key), ResourceVersion(0));
    TextureResource::new(key, version, side, side, format, vec![pixels]).expect("a valid texture")
}

fn paint(
    key: MaterialKey,
    color: [f32; 4],
    texture: Option<u64>,
    alpha: AlphaMode,
) -> MaterialResource {
    let (version, cull) = (ResourceVersion(0), CullMode::None);
    let texture = texture.map(TextureKey);
    MaterialResource::new(key, version, color, texture, alpha, cull, true).expect("a valid color")
}

pub fn store() -> ResourceStore {
    let mut store = ResourceStore::new();
    let now = GpuFenceToken(0);
    store.upsert_mesh(
        GENERATION,
        grid(GROUND_MESH, [32, 32], |u, v| {
            [u * 60.0 - 30.0, 0.0, v * 60.0 - 50.0]
        }),
        now,
    );
    for id in 0..4 {
        let bumps = id as f32 * 2.0;
        let ball = grid(id, [32, 16], |u, v| {
            let (around, down) = (u * std::f32::consts::TAU, v * std::f32::consts::PI);
            let size = 1.0 + 0.1 * (around * bumps).sin() * down.sin();
            [
                size * around.cos() * down.sin(),
                size * down.cos(),
                size * around.sin() * down.sin(),
            ]
        });
        store.upsert_mesh(GENERATION, ball, now);
    }
    for key in 0..8 {
        let checks = move |x: u32, y: u32| {
            let on = (x / 8 + y / 8).is_multiple_of(2);
            let [r, g, b] = [key * 30, 200 - key * 20, 90 + key * 15].map(|v| v as u8);
            if on {
                [r, g, b, 255]
            } else {
                [255 - r, x as u8, y as u8, 255]
            }
        };
        store.upsert_texture(GENERATION, texture(key, 128, checks), now);
        let made = paint(MaterialKey(key), [1.0; 4], Some(key), AlphaMode::Opaque);
        store.upsert_material(GENERATION, made, now);
    }
    // something like letters
    let letters = |x: u32, y: u32| {
        let on = (x * 7 + y * 13) % 11 < 4;
        [255, 255, 255, if on { 255 } else { 40 }]
    };
    store.upsert_texture(GENERATION, texture(20, 256, letters), now);
    let haze = paint(HAZE_PAINT, [1.0; 4], None, AlphaMode::Blend);
    store.upsert_material(GENERATION, haze, now);
    let glass = paint(GLASS_PAINT, [0.3, 0.5, 1.0, 0.4], Some(3), AlphaMode::Blend);
    store.upsert_material(GENERATION, glass, now);
    store
}

/// The first combiner stage uses `sources` (texture 3, vertex color 0, constant 14), times
/// each other if `multiply`.
fn screen_material(
    sources: u32,
    multiply: bool,
    constant: u32,
    blend: u32,
    textured: bool,
) -> MaterialResource {
    let material = kiu_engine::material::Material::decode(|register| match register {
        0x080 => u32::from(textured),
        0x082 => 256 << 16 | 256,
        // linear
        0x083 => 6,
        0x0C0 => sources << 16 | sources,
        0x0C2 => u32::from(multiply) * 0x0001_0001,
        0x0C3 => constant,
        0x0C8 | 0x0D0 | 0x0D8 | 0x0F0 | 0x0F8 => 0x000F_000F,
        0x100 => 0x100,
        0x101 => blend << 16,
        0x107 => 0xF00,
        _ => 0,
    });
    let material = material.expect("known registers").filter();
    material.expect("a screen material")
}

const REPLACE: u32 = 0x0101;
const ADD: u32 = 0x1111;
const ALPHA: u32 = 0x0176;

/// Dims the picture, blurs it in two small images, and adds that to it.
fn postprocess() -> PictureFilter {
    let whole = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
    let pass = |target, source, constant, blend| FilterPass {
        target,
        sources: [Some(source), None, None],
        corners: whole.map(|corner| [corner, [0.0; 2], [0.0; 2]]),
        material: screen_material(0xE3, true, constant, blend, true),
    };
    let passes = vec![
        pass(Image::Picture, Image::Picture, 0xFFC0_C0C0, REPLACE),
        pass(Image::Work(0), Image::Picture, 0xFFFF_FFFF, REPLACE),
        pass(Image::Work(1), Image::Work(0), 0xFFFF_FFFF, REPLACE),
        pass(Image::Picture, Image::Work(1), 0xFF40_4040, ADD),
    ];
    PictureFilter::new(vec![[200, 120], [100, 60]], passes).expect("a valid filter")
}

fn rectangle([left, top]: [f32; 2], [width, height]: [f32; 2], color: [f32; 4]) -> ScreenQuad {
    let (right, bottom) = (left + width, top + height);
    ScreenQuad {
        corners: [[left, top], [right, top], [left, bottom], [right, bottom]],
        uvs: [[0.0, 0.0], [0.25, 0.0], [0.0, 0.25], [0.25, 0.25]],
        colors: [color; 4],
    }
}

fn flat(quads: Vec<ScreenQuad>) -> OverlayBatch {
    OverlayBatch {
        after: None,
        texture: None,
        content: Default::default(),
        material: screen_material(0x0, false, 0, ALPHA, false),
        screen: SCREEN,
        clip: None,
        writes: [true; 4],
        quads,
    }
}

fn lettered(quads: Vec<ScreenQuad>) -> OverlayBatch {
    OverlayBatch {
        after: None,
        texture: Some(TextureKey(20)),
        content: kiu_engine::ui::Content::Glyphs,
        material: screen_material(0x30, true, 0, ALPHA, true),
        screen: SCREEN,
        clip: None,
        writes: [true; 4],
        quads,
    }
}

fn overlays() -> Vec<OverlayBatch> {
    let mut batches: Vec<_> = (0..OVERLAYS - 1)
        .map(|row| {
            let y = row as f32 * 12.0 + 150.0;
            let letter = |column| rectangle([40.0 + column as f32 * 9.0, y], [8.0, 10.0], [1.0; 4]);
            lettered((0..12).map(letter).collect())
        })
        .collect();
    batches.push(flat(vec![rectangle([8.0, 8.0], [80.0, 12.0], STAMP)]));
    batches
}

pub fn camera(width: u32, height: u32) -> InspectionCamera {
    let aspect = width as f32 / height as f32;
    InspectionCamera::new([0.0, 4.0, 14.0], 0.0, -0.1, 0.9, aspect, 0.1, 200.0)
        .expect("a valid camera")
}

fn draw(instance: u64, mesh: u64, material: MaterialKey, place: [f32; 3]) -> SceneInstanceDraw {
    let [x, y, z] = place;
    let is_glass = material == GLASS_PAINT;
    SceneInstanceDraw {
        key: InstanceMeshKey {
            instance: InstanceId(instance),
            mesh: mesh_key(mesh),
        },
        material: Some(material),
        pass_kind: if is_glass {
            RenderPassKind::Translucent
        } else {
            RenderPassKind::Opaque
        },
        pass_index: 0,
        transform: [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, y, 0.0, 0.0, 1.0, z],
        motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
        world_bounds: None,
        skin_palette: None,
        previous_skin_palette: None,
        environment: None,
    }
}

/// Where the haze is alone in front of the sky.
const HAZE_PLACE: [f32; 3] = [0.0, 9.0, 0.0];

pub fn snapshot(
    store: &ResourceStore,
    stage: Stage,
    size: [u32; 2],
) -> Result<SceneSnapshot, SnapshotError> {
    let mut builder = SceneSnapshotBuilder::new(GENERATION, SHOT, 0);
    let eye = Eye::Left;
    let camera = camera(size[0], size[1]).as_camera_sample(SHOT, 0);
    builder.set_eye_camera(eye, camera)?;
    if stage >= Stage::Geometry {
        let ground = draw(0, GROUND_MESH, MaterialKey(0), [0.0; 3]);
        builder.push_draw(eye, ground, Some(store))?;
        for i in 0..SPHERES as u64 {
            let place = [(i % 8) as f32 * 3.0 - 10.5, 1.0, 2.0 - (i / 8) as f32 * 4.0];
            let ball = draw(i + 1, i % 4, MaterialKey(i % 8), place);
            builder.push_draw(eye, ball, Some(store))?;
        }
    }
    if stage >= Stage::Transparent {
        for i in 0..GLASS as u64 {
            let place = [i as f32 * 4.0 - 4.0, 2.0, 5.0 + i as f32];
            let ball = draw(100 + i, 0, GLASS_PAINT, place);
            builder.push_draw(eye, ball, Some(store))?;
        }
        let sheet = GroundQuad {
            center: HAZE_PLACE,
            normal: [0.0, 0.0, 1.0],
            axis: [0.0, 1.0, 0.0],
            size: [1.5; 2],
            color: HAZE,
        };
        builder.push_effect(eye, HAZE_PAINT, None, Effect::Ground(vec![sheet]))?;
    }
    if stage >= Stage::Postprocess {
        builder.set_filter(eye, postprocess())?;
    }
    if stage >= Stage::Overlay {
        for batch in overlays() {
            builder.push_overlay(eye, batch)?;
        }
    }
    builder.build()
}

/// A flat second screen, like a map with buttons.
pub fn second_snapshot() -> Result<SceneSnapshot, SnapshotError> {
    let mut builder = SceneSnapshotBuilder::new(GENERATION, SHOT, 0);
    let eye = Eye::Left;
    builder.set_eye_camera(eye, camera(320, 240).as_camera_sample(SHOT, 0))?;
    builder.push_overlay(
        eye,
        lettered(vec![rectangle([0.0; 2], SCREEN, [0.5, 0.7, 0.9, 1.0])]),
    )?;
    let button = |i: usize| {
        let place = [(i % 6) as f32 * 64.0 + 12.0, (i / 6) as f32 * 40.0 + 60.0];
        rectangle(place, [50.0, 30.0], [0.9, 0.8, 0.3, 1.0])
    };
    for row in 0..4 {
        let buttons = (row * 6..row * 6 + 6).map(button).collect();
        builder.push_overlay(eye, lettered(buttons))?;
    }
    builder.push_overlay(
        eye,
        flat(vec![rectangle([8.0, 8.0], [80.0, 12.0], SECOND_STAMP)]),
    )?;
    builder.build()
}

pub fn render(
    renderer: &mut UnlitRenderer,
    store: &mut ResourceStore,
    snapshot: &SceneSnapshot,
) -> Result<RenderedFrame, RenderError> {
    let (width, height) = renderer.dimensions();
    let camera = camera(width, height);
    renderer.render_eye(store, snapshot, Eye::Left, SKY, Some(&camera))
}

/// A hash of the size and every pixel. It is much like FNV-1a, with eight bytes at a time.
pub fn checksum(frame: &RenderedFrame) -> u64 {
    let step = |hash: u64, word: u64| {
        (hash ^ word)
            .wrapping_mul(0x0000_0100_0000_01B3)
            .rotate_left(23)
    };
    let start = step(
        0xCBF2_9CE4_8422_2325,
        u64::from(frame.width) << 32 | u64::from(frame.height),
    );
    let (words, _) = frame.rgba8.as_chunks::<8>();
    // the pixels are 4 bytes, so an odd count leaves one
    let rest = &frame.rgba8[words.len() * 8..];
    let hash = words
        .iter()
        .fold(start, |hash, word| step(hash, u64::from_le_bytes(*word)));
    rest.iter()
        .fold(hash, |hash, &byte| step(hash, byte.into()))
}

fn bytes(color: [f32; 4]) -> [u8; 3] {
    [color[0], color[1], color[2]].map(|v| (v * 255.0).round() as u8)
}

fn is_near(frame: &RenderedFrame, [x, y]: [u32; 2], want: [u8; 3]) -> bool {
    let pixel = frame.pixel(x, y);
    (0..3).all(|i| pixel[i].abs_diff(want[i]) <= 1)
}

/// The middle of the rectangle that is stamped over everything else.
fn stamp_place(frame: &RenderedFrame) -> [u32; 2] {
    let share = |at: f32, of: f32, side: u32| (at / of * side as f32) as u32;
    [
        share(48.0, SCREEN[0], frame.width),
        share(14.0, SCREEN[1], frame.height),
    ]
}

/// Checks that a stage's picture has its work in it. `before` is the stage before it.
pub fn check(
    stage: Stage,
    frame: &RenderedFrame,
    before: Option<&RenderedFrame>,
) -> Result<(), String> {
    let count = |from: Stage, count: usize| if stage >= from { count } else { 0 };
    let draws = count(Stage::Geometry, SPHERES + 1) + count(Stage::Transparent, GLASS + 1);
    let passes = count(Stage::Postprocess, PASSES);
    if (
        frame.draws_submitted,
        frame.draws_skipped,
        frame.filter_passes,
    ) != (draws, 0, passes)
    {
        return Err(format!(
            "{stage:?}: {} draws, {} left out and {} passes, not {draws}, 0 and {passes}",
            frame.draws_submitted, frame.draws_skipped, frame.filter_passes
        ));
    }
    let pixels = (frame.width * frame.height) as usize;
    let changed = before.map(|before| {
        let pairs = before.rgba8.chunks(4).zip(frame.rgba8.chunks(4));
        pairs.filter(|(a, b)| a != b).count() as f32 / pixels as f32
    });
    let least = match stage {
        Stage::Empty => 0.0,
        Stage::Geometry => 0.4,
        Stage::Transparent => 0.01,
        Stage::Postprocess => 0.9,
        Stage::Overlay => 0.02,
    };
    if changed.is_some_and(|changed| changed < least) {
        return Err(format!(
            "{stage:?}: only {changed:?} of the picture changed"
        ));
    }
    let haze = std::array::from_fn(|i| SKY[i] * (1.0 - HAZE[3]) + HAZE[i] * HAZE[3]);
    let (place, want) = match stage {
        Stage::Empty | Stage::Geometry => (haze_place(frame), Some(bytes(SKY))),
        Stage::Transparent => (haze_place(frame), Some(bytes(haze))),
        Stage::Postprocess => (haze_place(frame), None),
        Stage::Overlay => (stamp_place(frame), Some(bytes(STAMP))),
    };
    match want {
        Some(want) if !is_near(frame, place, want) => Err(format!(
            "{stage:?}: {:?} at {place:?}, not {want:?}",
            frame.pixel(place[0], place[1])
        )),
        _ => Ok(()),
    }
}

fn haze_place(frame: &RenderedFrame) -> [u32; 2] {
    let camera = camera(frame.width, frame.height).as_camera_sample(SHOT, 0);
    let [x, y, z] = HAZE_PLACE;
    let seen = kiu_engine::scene::transform_point_3x4(&camera.view, [x, y, z]);
    let p = &camera.projection;
    let away = -seen[2];
    let (right, up) = (p[0] * seen[0] / away, p[5] * seen[1] / away);
    [
        ((right * 0.5 + 0.5) * frame.width as f32) as u32,
        ((0.5 - up * 0.5) * frame.height as f32) as u32,
    ]
}

pub fn check_second(frame: &RenderedFrame) -> Result<(), String> {
    let place = stamp_place(frame);
    if is_near(frame, place, bytes(SECOND_STAMP)) {
        Ok(())
    } else {
        Err(format!(
            "the second surface has {:?}",
            frame.pixel(place[0], place[1])
        ))
    }
}
