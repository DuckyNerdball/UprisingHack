//! Makes a scene of each picture the running game draws, one Eye's, as its draws come in.
//!
//! Meshes and textures are known by their content, so those that stay loaded are uploaded once, and what no picture used
//! for a while is retired.

use std::collections::HashMap;
use std::rc::Rc;

use kiu_engine::geometry::{
    AlphaMode, MaterialKey, MaterialResource, TextureKey, TextureResource, VertexColor,
};
use kiu_engine::lighting::DrawCamera;
use serde::Deserialize;
use kiu_engine::identity::{
    AssetKey, DrawSubmission, Eye, LifetimeProof, MatchEvidence, MeshKey, MeshPart, MotionHistory, ObjectSlot,
    SceneGeneration, SceneTracker, SubmissionResolution,
};
use kiu_engine::material::{Coordinates, Material, Stencil, Texture};
use kiu_engine::mesh::{Mesh, Usage};
use kiu_engine::overlay::{OverlayBatch, ScreenQuad, BOTTOM, SCREEN};
use kiu_engine::ui::Content;
use kiu_engine::scene::{
    GpuFenceToken, RenderPassKind, ResourceStore, RetiredResource, SceneInstanceDraw,
    SceneSnapshot, SceneSnapshotBuilder,
};
use kiu_engine::surface::{Overrides, StableId, Told};
use kiu_engine::{Battle, CameraSample};

use crate::effects::{
    EffectEvent, Effects, FilterEvent, GroundEvent, Laying, OverlayEvent, OwnerEvent,
};
use crate::environment::{texture, EnvironmentEvent, Hex, Images, Tables};
use crate::motion::History;
use crate::Failure;

/// how many pictures a resource outlives its last use by
const KEPT_FOR: u64 = 240;
/// the lighting tables to have before those of earlier pictures go
const MOST_TABLES: usize = 1024;

/// A material as the game's file and its instance have it, before it knows its images.
#[derive(Clone, Debug)]
pub struct Recovered {
    pub material: Material,
    pub diffuse: [f32; 4],
    pub vertex_color: VertexColor,
    pub coordinates: Vec<Coordinates>,
}

impl Recovered {
    pub fn resource(
        &self,
        key: MaterialKey,
        find: impl Fn(&Texture) -> Option<TextureKey>,
    ) -> Result<MaterialResource, Failure> {
        let made = self
            .material
            .resource(key, self.diffuse, &self.coordinates, find);
        let mut made = made.map_err(|e| format!("{e:?}"))?;
        made.vertex_color = Some(self.vertex_color);
        Ok(made)
    }
}

/// The rows of the vertex shader's numbers that have the projection and the view. The view expects places relative to the
/// camera.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct Camera {
    pub projection: [[f32; 4]; 4],
    pub view: [[f32; 4]; 3],
}

impl Camera {
    /// `offset` is the camera's place in the world, negated.
    pub fn world_view(&self, offset: [f32; 3]) -> [f32; 12] {
        let mut view = [0.0; 12];
        for (to, row) in view.as_chunks_mut::<4>().0.iter_mut().zip(self.view) {
            let moved = (0..3).map(|k| f64::from(row[k]) * f64::from(offset[k]));
            let along = f64::from(row[3]) + moved.sum::<f64>();
            *to = [row[0], row[1], row[2], along as f32];
        }
        view
    }

    pub fn projection(&self) -> [f32; 16] {
        std::array::from_fn(|i| self.projection[i / 4][i % 4])
    }
}

/// A mesh the game draws. Those it runs through a geometry shader are effects instead.
pub struct MeshDraw {
    /// when the game recorded it
    pub tick: u64,
    pub eye: Eye,
    pub target: u32,
    /// the model's address, and how often one was made there
    pub model: (u32, u32),
    pub asset: u32,
    pub pass: u32,
    /// with a hash of its content
    pub mesh: (u64, Rc<Mesh>),
    pub submesh: usize,
    /// with its address
    pub material: (u32, Rc<Recovered>),
    /// what the game says of its model and material
    pub told: Rc<Told>,
    pub world: [f32; 12],
    /// the camera's place in the world, negated
    pub offset: [f32; 3],
    pub palette: Rc<Vec<[f32; 12]>>,
    pub writes_color: bool,
    /// from the registers at the draw, as the material does not have all of it
    pub stencil: Option<Stencil>,
    pub environment: EnvironmentEvent,
    pub camera: Camera,
    /// The left, top, right and bottom of the only part of the picture it draws in, as shares of it.
    pub clip: Option<[f32; 4]>,
}

/// Between the keys of a material's variants in one picture, past the keys of the effects' own.
const VARIANT: u64 = 1 << 33;

/// Replaces the material only if it changed.
pub fn keep_material(
    store: &mut ResourceStore,
    generation: SceneGeneration,
    mut material: MaterialResource,
    fence: GpuFenceToken,
) {
    if let Some(known) = store.material(material.key) {
        material.version = known.version;
        if *known == material {
            return;
        }
    }
    store.upsert_material(generation, material, fence);
}

/// What is being drawn on a screen.
#[derive(Default)]
struct Drawing {
    effects: Effects,
    draws: Vec<MeshDraw>,
    /// what is flat and came before the first mesh
    under: Vec<OverlayBatch>,
    /// what is wrong with it
    failure: Option<String>,
}

impl Drawing {
    fn new(below: bool) -> Drawing {
        let mut drawing = Drawing::default();
        drawing.effects.below = below;
        drawing
    }
}

/// Flat things drawn on the top screen while no mesh was.
struct Top {
    target: u32,
    /// whether they began with a fill, so that they make a picture by themselves
    whole: bool,
    made: Result<Vec<OverlayBatch>, String>,
}

pub struct Feed {
    eye: Eye,
    pub store: ResourceStore,
    tracker: SceneTracker,
    images: Images,
    tables: Tables,
    parts: HashMap<(u64, usize, Option<Usage>), MeshPart>,
    /// the picture being drawn, on the top screen unless it was turned
    now: Drawing,
    /// the other screen's
    other: Drawing,
    top: Option<Top>,
    /// what the bottom screen has before its first mesh, if it gets any
    bottom: Vec<OverlayBatch>,
    /// the pictures so far, and the one that last used each resource
    count: u64,
    used: HashMap<Used, u64>,
    /// what texture packs say of surfaces
    pub overrides: Overrides,
    /// the names behind the identities of the scene's surfaces, for people
    names: HashMap<StableId, String>,
    /// whether the top screen's picture is a menu's, whose models do not say for which Eye they are
    pub is_menu: bool,
    /// whether the top screen's scenes say where their meshes were in the picture before
    pub follows_motion: bool,
    history: History,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Used {
    Mesh(MeshKey),
    Material(MaterialKey),
    Texture(TextureKey),
}

impl Feed {
    pub fn new(eye: Eye) -> Feed {
        Feed {
            eye,
            store: ResourceStore::new(),
            // nothing here depends on which battle it is
            tracker: SceneTracker::new(Battle::Air),
            images: Images::default(),
            tables: Tables::default(),
            parts: HashMap::new(),
            now: Drawing::new(false),
            other: Drawing::new(true),
            top: None,
            bottom: Vec::new(),
            count: 0,
            used: HashMap::new(),
            overrides: Overrides::default(),
            names: HashMap::new(),
            is_menu: false,
            follows_motion: false,
            history: History::default(),
        }
    }

    /// Forgets what the game was drawing, as after a saved state is loaded, and retires
    /// the previous generation's resources at `fence` so the renderer can reclaim them
    /// explicitly without waiting for the unused-resource timeout.
    pub fn restart_at(&mut self, fence: GpuFenceToken) {
        let old_gen = self.tracker.scene_generation();
        self.tracker.checkpoint_restore(self.tracker.shot().battle);
        self.retire_generation_state(old_gen, fence);
    }

    /// Forgets what the game was drawing, as after a saved state is loaded.
    pub fn restart(&mut self) {
        self.restart_at(GpuFenceToken(0));
    }

    /// Advances the scene generation and battle phase when an Air <-> Land transition
    /// is observed, explicitly retiring the previous generation's resources at `fence`.
    /// Returns `true` if a battle transition occurred.
    pub fn sync_battle(&mut self, battle: Battle, fence: GpuFenceToken) -> bool {
        if self.tracker.shot().battle == battle {
            return false;
        }
        let old_gen = self.tracker.scene_generation();
        self.tracker.battle_transition(battle);
        self.retire_generation_state(old_gen, fence);
        true
    }

    /// Breaks scene and resource lifetime across a loading-screen or area cut within
    /// the same battle phase, explicitly retiring the previous generation at `fence`.
    pub fn scene_cut(&mut self, fence: GpuFenceToken) {
        let old_gen = self.tracker.scene_generation();
        self.tracker.checkpoint_restore(self.tracker.shot().battle);
        self.retire_generation_state(old_gen, fence);
    }

    fn retire_generation_state(&mut self, old_gen: SceneGeneration, fence: GpuFenceToken) {
        self.store.retire_generation(old_gen, fence);
        self.used.clear();
        self.names.clear();
        self.parts.clear();
        self.tables = Tables::default();
        self.images = Images::default();
        self.now = Drawing::new(self.now.effects.below);
        self.other = Drawing::new(self.other.effects.below);
        self.top = None;
        self.bottom.clear();
        self.is_menu = false;
        self.history.forget();
    }

    /// Identity for invalidating both cached views, even before a new frame arrives.
    pub fn view_identity(&self) -> (SceneGeneration, kiu_engine::Shot) {
        (self.tracker.scene_generation(), self.tracker.shot())
    }

    /// Turns to the other screen, until this is called again.
    pub fn turn(&mut self) {
        std::mem::swap(&mut self.now, &mut self.other);
    }

    /// Does something on the bottom screen.
    fn below<T>(&mut self, work: impl FnOnce(&mut Feed) -> T) -> T {
        if self.is_below() {
            return work(self);
        }
        self.turn();
        let made = work(self);
        self.turn();
        made
    }

    pub fn is_below(&self) -> bool {
        self.now.effects.below
    }

    /// Where the picture being drawn is, if it has a mesh.
    pub fn target(&self) -> Option<u32> {
        self.now.draws.first().map(|draw| draw.target)
    }

    /// The model's name, or the model's and the material's, of a surface since the last change of scene.
    pub fn name(&self, id: StableId) -> Option<&str> {
        self.names.get(&id).map(String::as_str)
    }

    fn remember(&mut self, told: &Told) {
        let Some(model) = &told.model else { return };
        self.names
            .entry(StableId::model(model))
            .or_insert_with(|| model.clone());
        if let Some(material) = &told.material {
            self.names
                .entry(StableId::material(model, material))
                .or_insert_with(|| format!("{model}/{material}"));
        }
    }

    /// The tick of the picture being drawn.
    pub fn tick(&self) -> Option<u64> {
        self.now.draws.first().map(|draw| draw.tick)
    }

    pub fn is_picture(&self, target: u32) -> bool {
        self.tick().is_some() && self.now.effects.is_picture(target)
    }

    /// Leaves out the picture being drawn. The first reason is kept.
    pub fn fail(&mut self, reason: impl ToString) {
        self.now.failure.get_or_insert_with(|| reason.to_string());
    }

    fn note(&mut self, result: Result<(), Failure>) {
        if let Err(failure) = result {
            self.fail(failure);
        }
    }

    pub fn has_table(&self, key: u64) -> bool {
        self.tables.contains(key)
    }

    pub fn table(&mut self, key: u64, words: &[u32]) {
        let result = self.tables.insert(key, words);
        self.note(result);
    }

    /// The image a draw reads at this address, made unless the store has it.
    pub fn image(
        &mut self,
        texture: &Texture,
        key: TextureKey,
        make: impl FnOnce() -> Result<TextureResource, Failure>,
    ) {
        self.images
            .insert(texture.address, texture.levels() as usize, key);
        self.used.insert(Used::Texture(key), self.count);
        if self.store.texture(key).is_none() {
            match make() {
                Ok(made) => {
                    let generation = self.tracker.scene_generation();
                    self.store
                        .upsert_texture(generation, made, GpuFenceToken(0));
                }
                Err(failure) => self.fail(failure),
            }
        }
    }

    pub fn mesh(&mut self, draw: MeshDraw) {
        if draw.eye != self.eye {
            return;
        }
        self.now.effects.mesh_draw(&OwnerEvent {
            target: Hex(u64::from(draw.target)),
            recorded: draw.tick,
            eye: draw.eye,
            offset: draw.offset,
        });
        if self.tick().is_some_and(|tick| tick != draw.tick) {
            self.fail("draws of two ticks in one picture");
        }
        if self.now.draws.is_empty() {
            // what came first is under it
            let first = if self.is_below() {
                Ok(std::mem::take(&mut self.bottom))
            } else {
                let top = self.top.take().filter(|top| top.target == draw.target);
                top.map_or(Ok(Vec::new()), |top| top.made)
            };
            match first {
                Ok(batches) => self.now.under = batches,
                Err(reason) => self.fail(reason),
            }
        }
        self.now.draws.push(draw);
    }

    pub fn ground(&mut self, event: GroundEvent) {
        let result = self.now.effects.ground(event);
        self.note(result);
    }

    pub fn effect(&mut self, event: EffectEvent) {
        let result = self.now.effects.effect(event);
        self.note(result);
    }

    pub fn filter_pass(&mut self, event: FilterEvent) {
        let result = self.now.effects.filter_pass(event);
        self.note(result);
    }

    /// A generated overlay is keyed by its content, with no guest texture
    /// address. Keep it alive for exactly as long as other images in the feed.
    pub fn overlay_image(
        &mut self,
        key: TextureKey,
        make: impl FnOnce() -> Option<([u32; 2], Vec<u8>)>,
    ) -> Option<u64> {
        if self.store.texture(key).is_none() {
            let (size, rgba) = make()?;
            let image = texture(key, size, [1, 1], &rgba).ok()?;
            self.store.upsert_texture(self.tracker.scene_generation(), image, GpuFenceToken(0));
        }
        self.used.insert(Used::Texture(key), self.count);
        Some(key.0)
    }

    /// Has a picture with several sizes that stands in for the game's, made unless it is here already. False if it
    /// cannot be made yet.
    pub fn stand_in(&mut self, key: TextureKey, make: impl FnOnce() -> Option<([u32; 2], usize, Vec<u8>)>) -> bool {
        if self.keep(key) {
            return true;
        }
        let made = make().and_then(|(size, levels, rgba)| texture(key, size, [1, levels], &rgba).ok());
        let Some(made) = made else { return false };
        self.store.upsert_texture(self.tracker.scene_generation(), made.standing_in(), GpuFenceToken(0));
        self.keep(key)
    }

    /// Has an image stay for as long as others in the feed. False if it is gone.
    pub fn keep(&mut self, key: TextureKey) -> bool {
        let is_there = self.store.texture(key).is_some();
        if is_there {
            self.used.insert(Used::Texture(key), self.count);
        }
        is_there
    }

    pub fn overlay(&mut self, event: OverlayEvent) {
        let result = self.now.effects.overlay(event);
        self.note(result);
    }

    /// Something flat is drawn on the top screen while no mesh was. That makes a picture if it begins with a fill, as loading
    /// screens do. The game draws the left Eye's first. Anything else may be over a picture that is not known here, unless
    /// a mesh comes later.
    pub fn top(&mut self, event: OverlayEvent) {
        let target = event.target.0 as u32;
        let known = self.top.as_ref();
        if self.tick().is_some() || known.is_some_and(|top| top.whole && top.target != target) {
            return;
        }
        let whole = event.hides_all(SCREEN);
        if whole || known.is_none_or(|top| top.target != target) {
            let made = Ok(Vec::new());
            self.top = Some(Top {
                target,
                whole,
                made,
            });
        }
        let Some(Top { made, .. }) = &mut self.top else {
            return;
        };
        if let Ok(batches) = made {
            match event.batch(SCREEN) {
                Ok(batch) => batches.push(batch),
                Err(failure) => *made = Err(failure.to_string()),
            }
        }
    }

    /// Leaves out the picture without meshes, if this is about its address. The first reason is kept.
    pub fn fail_top(&mut self, target: u32, reason: impl FnOnce() -> String) {
        if self.is_below() {
            return self.fail(reason());
        }
        match &mut self.top {
            Some(top) if top.target == target && top.made.is_ok() => top.made = Err(reason()),
            _ => {}
        }
    }

    /// Something flat is drawn on the bottom screen. In battle nothing else is.
    pub fn bottom(&mut self, event: OverlayEvent) {
        self.below(|feed| {
            if feed.tick().is_some() {
                return feed.overlay(event);
            }
            match event.batch(BOTTOM) {
                Err(failure) => feed.fail(failure),
                Ok(batch) => feed.bottom.push(batch),
            }
        });
    }

    /// Leaves out the bottom screen's picture being drawn. The first reason is kept.
    pub fn fail_bottom(&mut self, reason: impl ToString) {
        self.below(|feed| feed.fail(reason));
    }

    /// The scene of the bottom screen's picture that is now whole, or None if nothing was drawn.
    pub fn finish_bottom(
        &mut self,
        fence: GpuFenceToken,
    ) -> Option<Result<SceneSnapshot, Failure>> {
        self.below(|feed| feed.finish(fence))
    }

    fn finish_flat(
        &mut self,
        batches: Result<Vec<OverlayBatch>, String>,
        fence: GpuFenceToken,
    ) -> Result<SceneSnapshot, Failure> {
        let made = batches.map_err(Failure::from).and_then(|batches| {
            let snapshot = self.flat(batches)?;
            let missing = snapshot.missing_resources(&self.store);
            if !missing.is_empty() {
                return Err(format!("a flat picture needs {missing:?}").into());
            }
            Ok(snapshot)
        });
        self.advance(fence);
        made
    }

    /// A picture is done.
    fn advance(&mut self, fence: GpuFenceToken) {
        self.count += 1;
        if self.count.is_multiple_of(KEPT_FOR / 4) {
            self.retire_unused(fence);
        }
    }

    /// The scene of the picture that is now whole, or None if nothing was drawn. The renderer may still use what this
    /// replaces until `fence`.
    pub fn finish(&mut self, fence: GpuFenceToken) -> Option<Result<SceneSnapshot, Failure>> {
        let failure = self.now.failure.take();
        let draws = std::mem::take(&mut self.now.draws);
        let under = std::mem::take(&mut self.now.under);
        let Some(tick) = draws.first().map(|draw| draw.tick) else {
            let flat = if self.is_below() {
                let batches = std::mem::take(&mut self.bottom);
                match failure {
                    Some(reason) => Some(Err(reason)),
                    None => (!batches.is_empty()).then_some(Ok(batches)),
                }
            } else {
                let top = self.top.take().filter(|top| top.whole);
                top.map(|top| top.made).or(failure.map(Err))
            };
            return flat.map(|batches| self.finish_flat(batches, fence));
        };
        let made = match failure {
            Some(reason) => Err(reason.into()),
            None => self.build(tick, &draws, under, fence),
        };
        for draw in &draws {
            self.remember(&draw.told);
        }
        // it may be drawn over again without new meshes
        self.now.effects.forget_before(tick + 1);
        self.advance(fence);
        Some(made)
    }

    /// A scene of nothing but these.
    fn flat(&mut self, batches: Vec<OverlayBatch>) -> Result<SceneSnapshot, Failure> {
        let shot = self.tracker.shot();
        let generation = self.tracker.scene_generation();
        let mut builder = SceneSnapshotBuilder::new(generation, shot, self.count);
        let identity = std::array::from_fn(|i| f32::from(u8::from(i % 5 == 0)));
        let camera = CameraSample {
            shot,
            tick: self.count,
            view: std::array::from_fn(|i| identity[i]),
            projection: identity,
        };
        builder
            .set_eye_camera(self.eye, camera)
            .map_err(|e| format!("{e:?}"))?;
        for batch in batches {
            builder
                .push_overlay(self.eye, batch)
                .map_err(|e| format!("{e:?}"))?;
        }
        Ok(builder.build().map_err(|e| format!("{e:?}"))?)
    }

    /// A scene of nothing but a finished picture, such as the emulator's, with 4 bytes a pixel and rows from the top.
    pub fn still(
        &mut self,
        size: [u32; 2],
        rgba: &[u8],
        fence: GpuFenceToken,
    ) -> Result<SceneSnapshot, Failure> {
        // no content hashes to it but by a miracle
        let key = TextureKey(u64::MAX);
        let generation = self.tracker.scene_generation();
        let texture = texture(key, size, [1, 1], rgba)?;
        self.store.upsert_texture(generation, texture, fence);
        self.used.insert(Used::Texture(key), self.count);

        // the texture as it is, over everything
        let material = Material::decode(|register| match register {
            0x080 => 1,
            0x082 => size[0] << 16 | size[1],
            // linear, and no wrapping
            0x083 => 6,
            0x0C0 => 0x0003_0003,
            0x0C8 | 0x0D0 | 0x0D8 | 0x0F0 | 0x0F8 => 0x000F_000F,
            0x100 => 0x100,
            0x101 => 0x0101 << 16,
            0x107 => 0xF00,
            _ => 0,
        });
        let material = material.map_err(|e| format!("{e:?}"))?.filter();
        let [width, height] = SCREEN;
        let corners = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
        let batch = OverlayBatch {
            texture: Some(key),
            content: Content::default(),
            material: material.map_err(|e| format!("{e:?}"))?,
            screen: SCREEN,
            clip: None,
            writes: [true; 4],
            quads: vec![ScreenQuad {
                corners: corners.map(|[x, y]| [x * width, y * height]),
                uvs: corners,
                colors: [[1.0; 4]; 4],
            }],
            after: None,
        };
        self.flat(vec![batch])
    }

    fn retire_unused(&mut self, fence: GpuFenceToken) {
        let count = self.count;
        self.used.retain(|_, last| *last + KEPT_FOR >= count);
        let used = &self.used;
        self.store.retire_where(fence, |resource, _| {
            !used.contains_key(&match *resource {
                RetiredResource::Mesh { key, .. } => Used::Mesh(key),
                RetiredResource::Material { key, .. } => Used::Material(key),
                RetiredResource::Texture { key, .. } => Used::Texture(key),
            })
        });
        if self.tables.count() > MOST_TABLES {
            self.tables = Tables::default();
        }
    }

    fn build(
        &mut self,
        tick: u64,
        draws: &[MeshDraw],
        under: Vec<OverlayBatch>,
        fence: GpuFenceToken,
    ) -> Result<SceneSnapshot, Failure> {
        let (eye, generation) = (self.eye, self.tracker.scene_generation());
        self.tracker.begin_tick(tick);
        let shot = self.tracker.shot();
        let mut builder = SceneSnapshotBuilder::new(generation, shot, tick);
        builder.set_menu(self.is_menu || self.now.effects.below);
        let first = draws.first().ok_or("no draws")?;
        let camera = CameraSample {
            shot,
            tick,
            view: first.camera.world_view(first.offset),
            projection: first.camera.projection(),
        };
        builder
            .set_eye_camera(eye, camera)
            .map_err(|e| format!("{e:?}"))?;
        for mut batch in under {
            batch.after = Some(0);
            builder
                .push_overlay(eye, batch)
                .map_err(|e| format!("{e:?}"))?;
        }

        let laying = Laying {
            effects: &self.now.effects,
            tables: &self.tables,
            images: &self.images,
            generation,
            tick,
            fence,
            // the store has them all
            texture: |_| None,
            draws: Default::default(),
            camera: Default::default(),
            whole: Some(DrawCamera {
                view: camera.view,
                projection: camera.projection,
                clip: None,
            }),
        };
        let follows_motion = self.follows_motion && !self.now.effects.below;
        let before = if follows_motion { self.history.before(draws) } else { Vec::new() };
        let store = &mut self.store;
        for (place, draw) in draws.iter().enumerate() {
            let (address, recovered) = &draw.material;
            let lost = recovered.material.textures.iter().flatten();
            if let Some(texture) = lost
                .into_iter()
                .find(|texture| self.images.find(texture).is_none())
            {
                return Err(
                    format!("a mesh reads a lost texture at {:08X}", texture.address).into(),
                );
            }
            let mut paint = MaterialKey(u64::from(*address));
            let mut material = recovered.resource(paint, |texture| self.images.find(texture))?;
            material.stencil = draw.stencil;
            // the picture's draws share what the store has when it is done, and menus change a material between draws
            while self.used.insert(Used::Material(paint), self.count) == Some(self.count) {
                let Some(known) = store.material(paint) else {
                    break;
                };
                (material.key, material.version) = (paint, known.version);
                if *known == material {
                    break;
                }
                paint.0 += VARIANT;
            }
            material.key = paint;
            let alpha_mode = material.alpha_mode;
            keep_material(store, generation, material, fence);

            let asset = AssetKey(u64::from(draw.asset));
            let uv = recovered
                .material
                .picture(&recovered.coordinates)
                .map(|(_, uv)| uv);
            let (hash, mesh) = &draw.mesh;
            let next = MeshPart(self.parts.len().try_into()?);
            let part = *self.parts.entry((*hash, draw.submesh, uv)).or_insert(next);
            let key = MeshKey { asset, part };
            self.used.insert(Used::Mesh(key), self.count);
            if store.mesh(key).is_none() {
                let made = mesh
                    .geometry(key, draw.submesh, uv)
                    .map_err(|e| format!("{e:?}"))?;
                store.upsert_mesh(generation, made, fence);
            }
            let skinned = store.mesh(key).is_some_and(|mesh| mesh.is_skinned());
            let skin_palette = skinned.then(|| builder.push_bone_palette(&draw.palette));
            let skin_palette = skin_palette.transpose().map_err(|e| format!("{e:?}"))?;
            let mut environment = draw.environment.read(&self.tables, draw.offset)?;
            if (draw.camera, draw.offset) != (first.camera, first.offset) || draw.clip.is_some() {
                environment.camera = Some(DrawCamera {
                    view: draw.camera.world_view(draw.offset),
                    projection: draw.camera.projection(),
                    clip: draw.clip,
                });
            }
            let own_camera = environment.camera;
            let environment = builder
                .push_environment(environment)
                .map_err(|e| format!("{e:?}"))?;

            let (model, made) = draw.model;
            let submitted = self.tracker.submit(DrawSubmission {
                eye,
                asset,
                part,
                transform: draw.world,
                match_evidence: MatchEvidence::Identified {
                    slot: ObjectSlot(u64::from(model) | u64::from(made) << 32),
                    lifetime: LifetimeProof::Unverified,
                },
            });
            let SubmissionResolution::Resolved { key, mut motion, .. } = submitted else {
                return Err(format!("unexpected resolution {submitted:?}").into());
            };
            let mut previous_skin_palette = None;
            if let Some(pose) = before.get(place).copied().flatten() {
                motion = MotionHistory::Valid {
                    previous_tick: self.history.tick(),
                    previous_transform: pose.world,
                };
                previous_skin_palette = match skin_palette {
                    // the same bones again are where they were
                    Some(_) if pose.palette != draw.palette => {
                        let palette = builder.push_bone_palette(&pose.palette);
                        Some(palette.map_err(|e| format!("{e:?}"))?)
                    }
                    same => same,
                };
            }
            laying.before_draw(&mut builder, store, eye)?;
            let instance = SceneInstanceDraw {
                key,
                material: Some(paint),
                pass_kind: match alpha_mode {
                    _ if !draw.writes_color => RenderPassKind::DepthOnly,
                    AlphaMode::Blend => RenderPassKind::Translucent,
                    _ => RenderPassKind::Opaque,
                },
                pass_index: draw.pass,
                transform: draw.world,
                motion,
                world_bounds: None,
                skin_palette,
                previous_skin_palette,
                environment: Some(environment),
            };
            builder
                .push_told_draw(eye, instance, Some(store), Some(&draw.told), &self.overrides)
                .map_err(|e| format!("{e:?}"))?;
            laying.camera.set(own_camera);
        }
        laying.finish(&mut builder, store)?;
        builder.classify_effects(store, &self.overrides);
        let snapshot = builder.build().map_err(|e| format!("{e:?}"))?;
        for effect in snapshot
            .eye_view(eye)
            .into_iter()
            .flat_map(|view| &view.effects)
        {
            self.used
                .insert(Used::Material(effect.material), self.count);
        }
        let missing = snapshot.missing_resources(store);
        if !missing.is_empty() {
            return Err(format!("the scene needs {missing:?}").into());
        }
        if follows_motion {
            self.history.keep(tick, draws);
        }
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::Registers;
    use kiu_engine::mesh::{Attribute, Component, Skinning, Submesh};

    const FENCE: GpuFenceToken = GpuFenceToken(7);
    const PICTURE: u32 = 0x1808_0000;

    /// Registers of a plain opaque material, with the first texture unit on if it is `textured`.
    fn plain(textured: bool) -> Registers {
        let registers = [
            (0x080, u32::from(textured)),
            (0x082, 8 << 16 | 8),
            (0x085, 0x0200_0000),
            (0x100, 0x100),
            (0x101, 0x0101 << 16),
            (0x107, 0xF00),
        ];
        Registers(registers.into_iter().collect())
    }

    fn material(textured: bool) -> Rc<Recovered> {
        let state = plain(textured);
        Rc::new(Recovered {
            material: Material::decode(|register| state.get(register)).unwrap(),
            diffuse: [1.0; 4],
            vertex_color: VertexColor::new([1.0; 4], 0),
            coordinates: Vec::new(),
        })
    }

    fn triangle() -> Rc<Mesh> {
        let position = Attribute {
            usage: Usage::Position,
            component: Component::F32,
            count: 3,
            offset: 0,
            scale: 1.0,
        };
        let places = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let bytes = places.iter().flat_map(|v| v.to_le_bytes()).collect();
        let submesh = Submesh {
            skinning: Skinning::Single,
            bones: vec![0],
            indices: vec![0, 1, 2],
        };
        let mesh = Mesh::new(
            12,
            vec![position],
            Vec::new(),
            [0.0; 3],
            bytes,
            vec![submesh],
        );
        Rc::new(mesh.unwrap())
    }

    fn environment() -> EnvironmentEvent {
        EnvironmentEvent {
            view: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            hemisphere: None,
            projector: None,
            second_projector: None,
            camera: None,
            light: None,
            fog: None,
        }
    }

    fn draw(tick: u64, eye: Eye, mesh: u64) -> MeshDraw {
        let identity = std::array::from_fn(|i| f32::from(u8::from(i % 5 == 0)));
        MeshDraw {
            tick,
            eye,
            target: PICTURE,
            model: (0x0800_0000 + mesh as u32, 1),
            asset: 0x0900_0000,
            pass: 1,
            mesh: (mesh, triangle()),
            submesh: 0,
            material: (0x0A00_0000 + mesh as u32, material(false)),
            told: Rc::default(),
            world: identity,
            offset: [0.0; 3],
            palette: Rc::new(vec![identity]),
            writes_color: true,
            stencil: None,
            environment: environment(),
            camera: Camera {
                projection: [[0.0; 4]; 4],
                view: environment().view,
            },
            clip: None,
        }
    }

    fn finish(feed: &mut Feed) -> Result<SceneSnapshot, String> {
        let made = feed.finish(FENCE).expect("a picture");
        made.map_err(|e| e.to_string())
    }

    #[test]
    fn a_draw_has_the_surface_that_the_game_and_a_pack_say() {
        use kiu_engine::surface::{Layer, Known, ModelClass, Motion, Origin, Override, Role, StableId, Surface};
        let told = Told {
            model: Some("ChrGirl00".into()),
            material: Some("Body".into()),
            class: Some(ModelClass::Skeletal),
            layer: Some(Layer::Opaque),
        };
        let mut feed = Feed::new(Eye::Left);
        let own = Override { reflectivity: Some(0.5), ..Override::default() };
        let body = StableId::material("ChrGirl00", "Body");
        feed.overrides.set_material(body, own);
        feed.mesh(draw(4, Eye::Left, 1));
        feed.mesh(MeshDraw { told: Rc::new(told), ..draw(4, Eye::Left, 2) });
        let made = finish(&mut feed).unwrap();
        let view = made.eye_view(Eye::Left).unwrap();
        assert_eq!((view.draws.len(), view.surfaces.len()), (2, 2));

        let nameless = view.surface(0);
        assert_eq!((nameless.model, nameless.role), (None, Surface::UNKNOWN.role));
        // the material here writes no depth, so it blocks nothing
        assert_eq!(nameless.casts_shadow, Known::new(false, Origin::Inferred));
        let girl = view.surface(1);
        assert_eq!(girl.role, Known::new(Role::Character, Origin::Label));
        assert_eq!(girl.layer, Known::new(Layer::Opaque, Origin::Recovered));
        assert_eq!(girl.motion.value, Motion::Jointed);
        assert_eq!(girl.reflectivity, Known::new(0.5, Origin::Override));
        assert_eq!(girl.material, Some(body));
        assert_eq!(feed.name(body), Some("ChrGirl00/Body"));
        assert_eq!(view.surface(2), Surface::UNKNOWN);

        // names go with the scene, the pack stays
        feed.scene_cut(FENCE);
        assert_eq!(feed.name(body), None);
        assert!(!feed.overrides.is_empty());
    }

    #[test]
    fn a_draw_says_where_it_was_in_the_picture_before() {
        let place = |x: f32| [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let at = |tick, x| MeshDraw { world: place(x), pass: tick as u32, ..draw(tick, Eye::Left, 1) };
        let mut feed = Feed::new(Eye::Left);
        let mut before = |feed: &mut Feed, draws: Vec<MeshDraw>| -> Vec<Option<(u64, f32)>> {
            draws.into_iter().for_each(|draw| feed.mesh(draw));
            let made = finish(feed).unwrap();
            let draws = &made.eye_view(Eye::Left).unwrap().draws;
            let known = |draw: &SceneInstanceDraw| match draw.motion {
                MotionHistory::Valid { previous_tick, previous_transform } => Some((previous_tick, previous_transform[3])),
                MotionHistory::Suppressed(_) => None,
            };
            draws.iter().map(known).collect()
        };
        before(&mut feed, vec![at(1, 1.0)]);
        assert_eq!(before(&mut feed, vec![at(2, 2.0)]), [None], "nobody asked");
        feed.follows_motion = true;
        before(&mut feed, vec![at(3, 3.0)]);
        assert_eq!(before(&mut feed, vec![at(5, 4.0)]), [Some((3, 3.0))]);
        // the same parts twice are told apart by their order, if none is missing
        assert_eq!(before(&mut feed, vec![at(6, 5.0), at(6, 6.0)]), [None, None]);
        assert_eq!(before(&mut feed, vec![at(7, 7.0), at(7, 8.0)]), [Some((6, 5.0)), Some((6, 6.0))]);
        assert_eq!(before(&mut feed, vec![at(8, 9.0)]), [None]);
        // another model made at the same address
        let other = MeshDraw { model: (0x0800_0001, 2), ..at(9, 9.0) };
        assert_eq!(before(&mut feed, vec![other]), [None]);
        before(&mut feed, vec![at(10, 1.0)]);
        feed.scene_cut(FENCE);
        assert_eq!(before(&mut feed, vec![at(11, 1.0)]), [None]);
    }

    #[test]
    fn a_picture_has_one_eyes_draws_in_their_order() {
        let mut feed = Feed::new(Eye::Left);
        assert!(feed.finish(FENCE).is_none());
        feed.mesh(draw(4, Eye::Left, 1));
        feed.mesh(draw(4, Eye::Right, 2));
        feed.mesh(draw(4, Eye::Left, 3));
        assert_eq!(
            (feed.tick(), feed.is_picture(PICTURE), feed.is_picture(0)),
            (Some(4), true, false)
        );
        let made = finish(&mut feed).unwrap();
        assert!(made.eye_view(Eye::Right).is_none());
        let keys = made
            .eye_view(Eye::Left)
            .unwrap()
            .draws
            .iter()
            .map(|draw| draw.material);
        let keys: Vec<_> = keys.flatten().map(|key| key.0).collect();
        assert_eq!((made.tick, keys), (4, vec![0x0A00_0001, 0x0A00_0003]));
        assert!(feed.finish(FENCE).is_none());
        assert!(!feed.is_picture(PICTURE), "it is finished");
    }

    #[test]
    fn what_stays_the_same_is_not_uploaded_again() {
        let mut feed = Feed::new(Eye::Left);
        let versions = |feed: &Feed, made: &SceneSnapshot| {
            let key = *made.required_meshes.iter().next().unwrap();
            let material = *made.required_materials.iter().next().unwrap();
            (
                feed.store.mesh(key).unwrap().version(),
                feed.store.material(material).unwrap().version,
            )
        };
        feed.mesh(draw(1, Eye::Left, 1));
        let first = finish(&mut feed).unwrap();
        let had = versions(&feed, &first);
        feed.mesh(draw(2, Eye::Left, 1));
        let second = finish(&mut feed).unwrap();
        assert_eq!(versions(&feed, &second), had);
        assert_eq!(feed.store.pending_retirement_count(), 0);
        // a changed material is another version of the same one
        let mut changed = draw(3, Eye::Left, 1);
        let mut other = (*changed.material.1).clone();
        other.diffuse = [0.5; 4];
        changed.material.1 = Rc::new(other);
        feed.mesh(changed);
        let third = finish(&mut feed).unwrap();
        assert_eq!(versions(&feed, &third).0, had.0);
        assert_ne!(versions(&feed, &third).1, had.1);
        assert!(feed.store.reclaim_completed(GpuFenceToken(6)).is_empty());
        assert_eq!(feed.store.reclaim_completed(FENCE).len(), 1);
    }

    #[test]
    fn other_content_at_an_old_address_is_another_mesh() {
        let mut feed = Feed::new(Eye::Left);
        feed.mesh(draw(1, Eye::Left, 1));
        finish(&mut feed).unwrap();
        let mut reused = draw(2, Eye::Left, 1);
        reused.mesh.0 = 99;
        feed.mesh(reused);
        finish(&mut feed).unwrap();
        assert_eq!(feed.store.mesh_count(), 2);
    }

    #[test]
    fn what_no_picture_uses_goes_after_a_while() {
        let mut feed = Feed::new(Eye::Left);
        feed.mesh(draw(0, Eye::Left, 1));
        finish(&mut feed).unwrap();
        for tick in 1..=KEPT_FOR / 2 {
            feed.mesh(draw(tick, Eye::Left, 2));
            finish(&mut feed).unwrap();
        }
        assert_eq!(
            (feed.store.mesh_count(), feed.store.material_count()),
            (2, 2)
        );
        for tick in KEPT_FOR / 2..KEPT_FOR * 2 {
            feed.mesh(draw(tick, Eye::Left, 2));
            finish(&mut feed).unwrap();
        }
        assert_eq!(
            (feed.store.mesh_count(), feed.store.material_count()),
            (1, 1)
        );
    }

    #[test]
    fn a_picture_that_cannot_be_right_is_left_out() {
        let mut feed = Feed::new(Eye::Left);
        feed.mesh(draw(1, Eye::Left, 1));
        feed.fail("first");
        feed.fail("second");
        assert_eq!(finish(&mut feed).unwrap_err(), "first");
        // the next one is fine
        feed.mesh(draw(2, Eye::Left, 1));
        finish(&mut feed).unwrap();

        feed.mesh(draw(3, Eye::Left, 1));
        feed.mesh(draw(4, Eye::Left, 1));
        assert!(finish(&mut feed).unwrap_err().contains("two ticks"));

        let mut lost = draw(5, Eye::Left, 1);
        lost.material.1 = material(true);
        feed.mesh(lost);
        assert!(finish(&mut feed)
            .unwrap_err()
            .contains("lost texture at 10000000"));
    }

    #[test]
    fn a_texture_is_made_once() {
        let mut feed = Feed::new(Eye::Left);
        let textured = material(true);
        let read = textured.material.textures[0].unwrap();
        for tick in 0..2 {
            let mut made = false;
            feed.image(&read, TextureKey(5), || {
                made = true;
                texture(TextureKey(5), [8, 8], [1, 1], &[0; 256])
            });
            assert_eq!(made, tick == 0);
            let mut draw = draw(tick, Eye::Left, 1);
            draw.material.1 = textured.clone();
            feed.mesh(draw);
            finish(&mut feed).unwrap();
        }
        assert_eq!(feed.store.texture_count(), 1);
    }

    #[test]
    fn generated_overlay_is_cached_only_after_success() {
        let mut feed = Feed::new(Eye::Left);
        let key = TextureKey(72);
        assert_eq!(feed.overlay_image(key, || None), None);
        assert_eq!(feed.store.texture_count(), 0);
        assert_eq!(feed.overlay_image(key, || Some(([2, 2], vec![255; 16]))), Some(72));
        assert_eq!(feed.overlay_image(key, || panic!("duplicate rasterization")), Some(72));
        assert_eq!(feed.store.texture_count(), 1);
    }

    fn flat(screen_part: Option<[f32; 4]>, texture: Option<u64>) -> OverlayEvent {
        OverlayEvent {
            letters: false,
            composed: None,
            frame: 1,
            target: Hex(0x1800_0000),
            quads: Some(Vec::new()),
            error: None,
            texture: texture.map(Hex),
            clip: screen_part,
            state: plain(texture.is_some()),
        }
    }

    #[test]
    fn the_bottom_screen_has_a_picture_of_its_own() {
        let mut feed = Feed::new(Eye::Left);
        assert!(feed.finish_bottom(FENCE).is_none());
        feed.mesh(draw(4, Eye::Left, 1));
        let part = [0.0, 196.0, 320.0, 240.0];
        let mut alpha_only = flat(Some(part), None);
        alpha_only.state.0.insert(0x107, 0x800);
        feed.bottom(flat(None, None));
        feed.bottom(alpha_only);
        let made = feed.finish_bottom(FENCE).unwrap().unwrap();
        let view = made.eye_view(Eye::Left).unwrap();
        assert!(view.draws.is_empty());
        let limits = view.overlays.iter();
        let limits: Vec<_> = limits.map(|b| (b.screen, b.clip, b.writes)).collect();
        let last = [false, false, false, true];
        assert_eq!(
            limits,
            [(BOTTOM, None, [true; 4]), (BOTTOM, Some(part), last)]
        );
        assert!(feed.finish_bottom(FENCE).is_none());
        assert!(finish(&mut feed).is_ok(), "the top one is still there");
    }

    /// The fill that loading screens begin with, or a quad like it.
    fn fill(target: u32, width: f32) -> OverlayEvent {
        let mut event = flat(None, None);
        event.target = Hex(u64::from(target));
        event.quads = Some(vec![crate::effects::ScreenQuadEvent {
            corners: [[0.0, 0.0], [width, 0.0], [0.0, 240.0], [width, 240.0]],
            uvs: [[0.0; 2]; 4],
            colors: [[1.0; 4]; 4],
        }]);
        // the first stage's constant, transparent black, and what was there times its alpha
        for stage in [0x0C8, 0x0D0, 0x0D8, 0x0F0, 0x0F8] {
            event.state.0.insert(stage, 0x000F_000F);
        }
        event.state.0.insert(0x0C0, 0x000E_000E);
        event.state.0.insert(0x101, 0x1061 << 16);
        event
    }

    #[test]
    fn a_picture_without_meshes_begins_with_a_fill() {
        let mut feed = Feed::new(Eye::Left);
        let count = |feed: &mut Feed| {
            let made = feed.finish(FENCE)?.map_err(|e| e.to_string());
            Some(made.map(|made| made.eye_view(Eye::Left).unwrap().overlays.len()))
        };
        // it may be over something, as the HUD is
        feed.top(flat(None, None));
        feed.top(fill(0x1800_0000, 320.0));
        let mut faint = fill(0x1800_0000, 400.0);
        faint.state.0.insert(0x0C3, 0x0100_0000);
        feed.top(faint);
        assert_eq!(count(&mut feed), None);

        feed.top(fill(PICTURE, 400.0));
        feed.top(fill(PICTURE, 400.0));
        // the right Eye's
        feed.top(fill(0x1800_0000, 400.0));
        feed.top(flat(None, None));
        let mut text = flat(None, None);
        text.target = Hex(u64::from(PICTURE));
        feed.top(text);
        assert_eq!(count(&mut feed), Some(Ok(2)));
        assert_eq!(count(&mut feed), None);

        feed.top(fill(PICTURE, 400.0));
        feed.fail_top(0x1800_0000, || "the right one's".into());
        feed.fail_top(PICTURE, || "first".into());
        feed.fail_top(PICTURE, || "second".into());
        assert_eq!(count(&mut feed), Some(Err("first".into())));
        feed.fail_top(PICTURE, || "nothing was drawn".into());
        assert_eq!(count(&mut feed), None);
    }

    #[test]
    fn a_mesh_makes_it_a_scene() {
        let mut feed = Feed::new(Eye::Left);
        feed.top(fill(PICTURE, 400.0));
        feed.mesh(draw(1, Eye::Left, 1));
        feed.top(fill(PICTURE, 400.0));
        let made = finish(&mut feed).unwrap();
        let view = made.eye_view(Eye::Left).unwrap();
        let after: Vec<_> = view.overlays.iter().map(|batch| batch.after).collect();
        assert_eq!((view.draws.len(), after), (1, vec![Some(0)]));
        assert!(feed.finish(FENCE).is_none());
    }

    #[test]
    fn words_stay_between_the_models_they_came_between() {
        let mut feed = Feed::new(Eye::Left);
        feed.mesh(draw(1, Eye::Left, 1));
        feed.overlay(fill(PICTURE, 400.0));
        feed.mesh(draw(1, Eye::Left, 2));
        feed.overlay(fill(PICTURE, 400.0));
        let made = finish(&mut feed).unwrap();
        let view = made.eye_view(Eye::Left).unwrap();
        let after: Vec<_> = view.overlays.iter().map(|batch| batch.after).collect();
        assert_eq!((view.draws.len(), after), (2, vec![Some(1), None]));
    }

    #[test]
    fn each_screen_has_a_scene_of_its_own() {
        let mut feed = Feed::new(Eye::Left);
        feed.mesh(draw(1, Eye::Left, 1));
        feed.turn();
        assert!(feed.is_below());
        feed.mesh(draw(1, Eye::Left, 2));
        feed.mesh(draw(1, Eye::Left, 3));
        feed.turn();
        // a menu may go back to the top
        feed.mesh(draw(1, Eye::Left, 4));
        feed.mesh(draw(1, Eye::Left, 5));
        let count = |made: SceneSnapshot| {
            assert!(made.is_menu);
            made.eye_view(Eye::Left).unwrap().draws.len()
        };
        feed.is_menu = true;
        assert_eq!(count(finish(&mut feed).unwrap()), 3);
        let below = feed.finish_bottom(FENCE).unwrap();
        assert_eq!(below.map(count).map_err(|e| e.to_string()), Ok(2));
        assert!(!feed.is_below());
    }

    #[test]
    fn a_draw_keeps_its_own_camera_and_part_of_the_picture() {
        let mut feed = Feed::new(Eye::Left);
        let part = Some([0.25, 0.5, 0.75, 1.0]);
        let mut moved = draw(1, Eye::Left, 2);
        moved.camera.projection[0][3] = 0.5;
        moved.clip = part;
        feed.mesh(draw(1, Eye::Left, 1));
        feed.mesh(moved);
        let made = finish(&mut feed).unwrap();
        let view = made.eye_view(Eye::Left).unwrap();
        let own = |i: usize| {
            made.environment(view.draws[i].environment).unwrap().camera
        };
        assert_eq!(own(0), None);
        let own = own(1).unwrap();
        assert_eq!((own.projection[3], own.clip), (0.5, part));
    }

    #[test]
    fn a_material_changed_between_draws_is_kept_both_ways() {
        let mut feed = Feed::new(Eye::Left);
        for tick in [1, 2] {
            for (mesh, depth_test) in [(1, 0xF00), (2, 0xF41), (3, 0xF00)] {
                let mut state = plain(false);
                state.0.insert(0x107, depth_test);
                let made = Material::decode(|register| state.get(register)).unwrap();
                let mut next = draw(tick, Eye::Left, mesh);
                let recovered = Recovered {
                    material: made,
                    ..(*material(false)).clone()
                };
                next.material = (0x0A00_0000, Rc::new(recovered));
                feed.mesh(next);
            }
            let made = finish(&mut feed).unwrap();
            let draws = &made.eye_view(Eye::Left).unwrap().draws;
            let keys: Vec<_> = draws.iter().map(|draw| draw.material.unwrap()).collect();
            assert!(keys[0] == keys[2] && keys[0] != keys[1]);
            let tests = [0, 1].map(|i| feed.store.material(keys[i]).unwrap().depth_test);
            assert!(tests[0].is_none() && tests[1].is_some());
        }
    }

    #[test]
    fn what_is_wrong_below_leaves_the_top_alone() {
        let mut feed = Feed::new(Eye::Left);
        feed.mesh(draw(4, Eye::Left, 1));
        let failure = |feed: &mut Feed| {
            let made = feed.finish_bottom(FENCE).unwrap();
            made.unwrap_err().to_string()
        };
        feed.fail_bottom("a model");
        feed.bottom(flat(None, None));
        feed.fail_bottom("something else");
        assert_eq!(failure(&mut feed), "a model");
        // its texture never came
        feed.bottom(flat(None, Some(3)));
        assert!(failure(&mut feed).contains("TextureKey(3)"));
        feed.bottom(flat(None, None));
        assert!(feed.finish_bottom(FENCE).unwrap().is_ok(), "only that one");
        assert!(finish(&mut feed).is_ok());
    }

    #[test]
    fn a_still_picture_covers_the_screen() {
        let mut feed = Feed::new(Eye::Left);
        let made = feed.still([4, 2], &[9; 32], FENCE).unwrap();
        let overlays = &made.eye_view(Eye::Left).unwrap().overlays;
        assert_eq!(
            overlays[0].quads[0].places(SCREEN),
            [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]]
        );
        assert!(made.missing_resources(&feed.store).is_empty());
        // the next replaces it
        feed.still([4, 2], &[8; 32], FENCE).unwrap();
        assert_eq!(
            (
                feed.store.texture_count(),
                feed.store.pending_retirement_count()
            ),
            (1, 1)
        );
        assert!(feed.still([4, 2], &[9; 31], FENCE).is_err());
    }

    #[test]
    fn the_view_starts_from_the_world() {
        let camera = Camera {
            projection: std::array::from_fn(|i| std::array::from_fn(|k| (i * 4 + k) as f32)),
            view: [
                [0.0, 0.0, 1.0, 5.0],
                [0.0, 1.0, 0.0, 6.0],
                [-1.0, 0.0, 0.0, 7.0],
            ],
        };
        let view = camera.world_view([10.0, 20.0, 30.0]);
        assert_eq!((view[3], view[7], view[11]), (35.0, 26.0, -3.0));
        assert_eq!((view[2], view[8]), (1.0, -1.0));
        assert_eq!(camera.projection(), std::array::from_fn(|i| i as f32));
    }
}

#[test]
fn restart_invalidates_cached_views() {
    let mut feed = Feed::new(Eye::Left);
    let before = feed.view_identity();
    feed.restart();
    assert_ne!(before.0, feed.view_identity().0);
    assert_ne!(before.1, feed.view_identity().1);
}

#[test]
fn sync_battle_advances_generation_and_retires_previous_resources() {
    let mut feed = Feed::new(Eye::Left);
    feed.still([4, 2], &[9; 32], GpuFenceToken(1)).unwrap();
    assert_eq!(feed.store.texture_count(), 1);
    let before = feed.view_identity();
    assert_eq!(before.1.battle, Battle::Air);

    // Same battle is a no-op.
    assert!(!feed.sync_battle(Battle::Air, GpuFenceToken(2)));
    assert_eq!(feed.view_identity(), before);

    // Air -> Land advances generation, flips battle, and explicitly retires old resources.
    assert!(feed.sync_battle(Battle::Land, GpuFenceToken(3)));
    let after = feed.view_identity();
    assert_ne!(after.0, before.0);
    assert_eq!(after.1.battle, Battle::Land);
    assert!(feed.store.pending_retirement_count() >= 1);

    let reclaimed = feed.store.reclaim_completed(GpuFenceToken(3));
    assert!(!reclaimed.is_empty());
    assert_eq!(feed.store.texture_count(), 0);
    assert_eq!(feed.store.pending_retirement_count(), 0);
}

#[test]
fn restart_at_explicitly_retires_previous_generation_resources() {
    let mut feed = Feed::new(Eye::Left);
    feed.still([4, 2], &[7; 32], GpuFenceToken(1)).unwrap();
    assert_eq!(feed.store.texture_count(), 1);

    let before = feed.view_identity();
    feed.restart_at(GpuFenceToken(5));
    assert_ne!(feed.view_identity().0, before.0);
    assert_eq!(feed.store.pending_retirement_count(), 1);

    // Fence 4 has not completed retirement yet; fence 5 drains it cleanly.
    assert!(feed.store.reclaim_completed(GpuFenceToken(4)).is_empty());
    assert_eq!(feed.store.reclaim_completed(GpuFenceToken(5)).len(), 1);
    assert_eq!(feed.store.texture_count(), 0);
    assert_eq!(feed.store.pending_retirement_count(), 0);
}
