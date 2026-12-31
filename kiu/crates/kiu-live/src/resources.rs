//! Reads the mesh and material behind each draw the owners probe follows, and
//! holds them against the registers the GPU has when it executes the draw.
//! Layouts are explained in docs/reconstruction/r4-resources.md.
//!
//! Each line is `resource ` and one JSON object. Keys are hashes of content,
//! good across captures. Geometry goes to files beside the log's folder.
//!
//! With a live feed the same things go to it instead, nothing is printed and the draws are not compared.
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use kiu_adapter::environment::{EnvironmentEvent, FogEvent, Hex, LightEvent, Registers};
use kiu_adapter::feed::{Camera, Recovered};
use kiu_engine::geometry::{TextureKey, VertexColor};
use kiu_engine::lighting::{Fog, Light};
use kiu_engine::material::{Coordinates, Mapping, Material, Texture};
use kiu_engine::mesh::{Attribute, Component, Constant, Mesh, Skinning, Submesh, Usage};
use kiu_engine::overlay::{BOTTOM, OverlayBatch, SCREEN, ScreenQuad};
use kiu_engine::surface::{Layer, ModelClass, Told};
use kiu_engine::ui::{Composition, Content};

use super::System;
use super::compose::Target;
use super::kept::{Guest, Kept, Reader, Trail, bytes, is_same};
use super::live::{Live, MeshOwner};
use super::watch::{Part, enter};
use super::{overlay, sprites};

use super::owners::{floats, half_float, physical, relative, text, walk, write_register};

/// which color channels the pass may write, over every material
const COLOR_MASK: u32 = 0x00D4_DC60;
/// the classes of models with meshes, by the vtable in their first word
const SKELETAL_MODEL: u32 = 0x00D1_4AF4;
const PLAIN_MODEL: u32 = 0x00D1_5090;
/// a mesh this large would not fit its 16-bit indices
const MOST_VERTICES: u32 = 0x1_0000;
/// where the geometry shader that lays round shadows on the ground starts
const GROUND_SHADER: u32 = 0x2C;
const GEOMETRY: u32 = sprites::GEOMETRY;
/// where the round shadows' shader has the view, and the last two rows of the projection
const GROUND_MATRICES: ([u32; 3], [u32; 2]) = ([90, 91, 92], [88, 89]);
/// the sizes of the pictures for the two screens, as the GPU has them
const TOP_BUFFER: u32 = 0x1F_F100;
const BOTTOM_BUFFER: u32 = 0x13_F0F0;

/// a register's bits that a material sets
#[derive(Clone, Copy, Default)]
struct Expected {
    value: u32,
    mask: u32,
}

/// what a drawn mesh was made of when its commands were recorded
pub struct Resource {
    shape: u32,
    mesh: RefCell<Result<(u64, Rc<Mesh>), String>>,
    /// the mesh was not known before, see `settle`
    is_new: Cell<bool>,
    index_streams: Vec<u32>,
    material: u64,
    /// for the live feed
    recovered: Result<Rc<Recovered>, String>,
    told: Rc<Told>,
    expected: BTreeMap<usize, Expected>,
    /// expected registers its own commands did not write, an earlier material did
    inherited: Vec<usize>,
    /// its first and second texture are projected from the scene
    projected: [bool; 2],
}

/// a decoded mesh with its key, and all that it was decoded from
struct ReadMesh {
    mesh: (u64, Rc<Mesh>),
    index_streams: Vec<u32>,
    trail: Trail,
}

pub struct Resources {
    folder: PathBuf,
    /// what was described already
    printed: HashSet<u64>,
    /// what the command list set the fixed attributes to, in the shader's 24-bit floats
    fixed: [Option<[f32; 4]>; 16],
    /// what the command list set the vertex shader's numbers to
    uniforms: Box<[Option<[f32; 4]>; 256]>,
    /// where the next of those goes, and the words of it that came
    uniform: [(u32, bool, [u32; 4], usize); 2],
    /// the lighting tables' words by table and entry
    tables: Box<[[u32; 256]; 32]>,
    table_seen: [[u64; 4]; 32],
    // Only complete tables have keys. The table selector is five bits.
    table_keys: [Option<u64>; 32],
    fog_key: Option<u64>,
    entry: u32,
    /// the same for the fog's table
    fog: [u32; 128],
    fog_seen: [u64; 2],
    fog_entry: u32,
    /// where scenes, and what was made of them, are drawn
    pictures: BTreeSet<u32>,
    /// the bottom screen's picture has something, and the current list drew on it
    below: bool,
    draws_below: bool,
    /// where anything was ever drawn in video memory
    drawn: BTreeSet<u32>,
    /// those of `drawn` that nothing of a scene or a screen was last drawn on, such as captions, which memory has
    apart: BTreeSet<u32>,
    /// the live feed's meshes by the address of their shapes
    meshes: Kept<u32, ReadMesh>,
    pub live: Option<Live>,
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            folder: PathBuf::new(),
            printed: HashSet::new(),
            fixed: [None; 16],
            uniforms: Box::new([None; 256]),
            uniform: [(0, false, [0; 4], 0); 2],
            tables: Box::new([[0; 256]; 32]),
            table_seen: [[0; 4]; 32],
            table_keys: [None; 32],
            fog_key: None,
            entry: 0,
            fog: [0; 128],
            fog_seen: [0; 2],
            fog_entry: 0,
            pictures: BTreeSet::new(),
            below: false,
            draws_below: false,
            drawn: BTreeSet::new(),
            apart: BTreeSet::new(),
            meshes: Kept::default(),
            live: None,
        }
    }
}

type Row = [f32; 4];

/// What the scene gives a draw besides its mesh and material. A row that was not seen is missing.
struct Environment {
    view: [Option<Row>; 3],
    hemisphere: Option<[Option<Row>; 3]>,
    projectors: [Option<[Option<Row>; 4]>; 2],
    light: Option<LightEvent>,
    fog: Option<(Registers, Option<Hex>)>,
    depth: [Option<Row>; 2],
}

/// A draw without a mesh that the renderer has a use for.
enum Shape {
    Ground(Result<Vec<GroundPoint>, String>, Environment),
    Effect(Result<sprites::Shapes, String>, Environment),
    Filter { size: [f32; 2], corners: [[[f32; 2]; 3]; 4] },
}

pub struct GroundPoint {
    pub center: [f32; 3],
    pub normal: [f32; 3],
    pub axis: [f32; 3],
    pub size: [f32; 2],
    pub color: [f32; 4],
}

/// A texture's bytes as the game has them, all levels of a face after another.
pub struct Texels {
    pub key: u64,
    pub faces: usize,
    data: Vec<u8>,
}

/// One of a draw's attributes: its input register, number format and count, and where the first vertex has it.
#[derive(Debug)]
struct Stream {
    register: u32,
    kind: u32,
    components: u32,
    start: u32,
    stride: u32,
}

impl Resources {
    pub fn new(folder: PathBuf) -> Resources {
        std::fs::create_dir_all(&folder).expect("create the resource folder");
        Resources { folder, ..Resources::default() }
    }

    /// Gives what it reads to a feed instead of a log.
    pub fn live(live: Live) -> Resources {
        Resources { live: Some(live), ..Resources::default() }
    }

    /// Forgets the game but not the feed, after something ran unobserved or a saved state was loaded.
    pub fn restart(self) -> Resources {
        let live = self.live.map(Live::restart);
        // a log goes on describing only what is new
        let (folder, printed) = if live.is_some() { Default::default() } else { (self.folder, self.printed) };
        Resources { folder, printed, live, ..Resources::default() }
    }

    /// A command list ends. The bottom screen's come last, so the top's picture is finished then, or when one leaves it alone.
    /// One without meshes waits for the end of the frame: a later list may draw a menu over it, as the opening movie's does.
    pub fn list_done(&mut self, targets: &BTreeSet<u32>) {
        let Some(live) = &mut self.live else { return };
        live.list_done();
        let is_last = std::mem::take(&mut self.draws_below);
        if !live.feed.is_menu && live.feed.tick().is_some() && (is_last || !targets.is_empty() && targets.is_disjoint(&self.pictures)) && live.finish() {
            self.pictures.clear();
            self.meshes.picture_done();
        }
        self.drawn.extend(targets.iter().filter(|&target| target >> 24 == 0x18));
    }

    /// The game is done with a frame. A menu's lists may turn from one screen to the other and back until then.
    pub fn frame_done(&mut self) {
        self.finish_bottom();
        if self.live.as_mut().is_some_and(|live| (live.feed.is_menu || live.feed.tick().is_none()) && live.finish()) {
            self.pictures.clear();
            self.meshes.picture_done();
        }
    }

    /// The first frame seen is over, see `Live::first_done`.
    pub fn first_done(&mut self) {
        self.live.iter_mut().for_each(Live::first_done);
    }

    /// The game is done with the bottom screen's picture, if it began one. Menus draw it with several lists.
    pub fn finish_bottom(&mut self) {
        if std::mem::take(&mut self.below) {
            self.live.iter_mut().for_each(|live| live.finish_bottom());
        }
    }

    /// A draw is for this screen. The top's come first in each frame.
    fn on(&mut self, is_bottom: bool) {
        if is_bottom {
            (self.below, self.draws_below) = (true, true);
        } else if !self.draws_below && !self.live.as_ref().is_some_and(|live| live.feed.is_menu) {
            self.finish_bottom();
        }
    }

    /// Read a mesh and its material once their commands are written, which is when the game is done changing them.
    /// `wrote` are the registers those commands set.
    pub fn read(&mut self, system: &System, model: u32, mesh: u32, wrote: &BTreeMap<usize, u32>) -> Resource {
        let _within = enter(Part::Models);
        let word = |address| system.memory.plain_read32(address);
        let asset = word(model + 8).unwrap_or(0);
        let shape = word(mesh + 0x18).map_or(0, |shape| relative(system, relative(system, asset + 0xC8) + shape * 4));
        let (decoded, index_streams, is_new) = self.mesh(system, shape);
        if let Ok((key, mesh)) = &decoded {
            if self.live.is_none() && self.printed.insert(*key) {
                self.describe_mesh(*key, mesh, &text(system, relative(system, asset + 0xC)), shape);
            }
        }

        let _within = enter(Part::Materials);
        let material = word(mesh + 0x1C)
            .and_then(|index| word(word(model + 0x164)? + index * 4))
            .unwrap_or(0);
        let expected = expected(system, material);
        if self.live.is_some() {
            let recovered = recover(system, material, &expected).map(Rc::new);
            return Resource { shape, mesh: RefCell::new(decoded), is_new: Cell::new(is_new), index_streams, material: 0, recovered, told: Rc::new(told(system, model, material)), projected: projected(system, material), expected: BTreeMap::new(), inherited: Vec::new() };
        }
        let inherited = expected
            .iter()
            .filter(|(register, want)| want.mask & !wrote.get(register).copied().unwrap_or(0) != 0)
            .map(|(&register, _)| register)
            .collect();
        let projected = projected(system, material);
        let material = self.describe_material(system, material, &expected);
        Resource { shape, mesh: RefCell::new(decoded), is_new: Cell::new(is_new), index_streams, material, recovered: Err("not live".into()), told: Rc::default(), expected, inherited, projected }
    }

    /// The mesh of a shape, where its indices are, and whether it had to be read.
    fn mesh(&mut self, system: &System, shape: u32) -> (Result<(u64, Rc<Mesh>), String>, Vec<u32>, bool) {
        let (mut wrong, mut is_new) = (String::new(), false);
        let make = || {
            is_new = true;
            ReadMesh::new(system, shape).map_err(|error| wrong = error).ok()
        };
        // a log is only as good as what it reads anew
        let holds = |read: &ReadMesh| self.live.is_some() && read.trail.is_same(system);
        let read = self.meshes.get(&shape, holds, make).map(|read| (read.mesh.clone(), read.index_streams.clone()));
        match read {
            Some((mesh, index_streams)) => (Ok(mesh), index_streams, is_new),
            None => (Err(wrong), Vec::new(), is_new),
        }
    }

    /// Reads a new mesh again when the GPU gets its draws. The game records them while the copies of its buffers to VRAM
    /// still wait for the GPU, which makes them before it draws.
    fn settle(&mut self, system: &System, resource: &Resource) {
        if !resource.is_new.get() {
            return;
        }
        let _within = enter(Part::Models);
        let (mesh, _, _) = self.mesh(system, resource.shape);
        // one that is still wrong may be drawn by a later list too
        resource.is_new.set(mesh.is_err());
        *resource.mesh.borrow_mut() = mesh;
    }

    #[inline]
    fn uniform_at(&self, number: u32) -> Option<[f32; 4]> {
        self.uniforms.get(number as usize).copied().flatten()
    }

    /// Follow what a command list does besides registers the walker keeps.
    #[inline]
    pub fn register(&mut self, registers: &[u32], register: usize) {
        if register == 0x235 {
            let packed = [registers[0x233], registers[0x234], registers[0x235]];
            self.fixed[(registers[0x232] & 15) as usize] = Some(unpack(packed));
            return;
        }
        match register {
            0x2C0 | 0x290 => {
                let geometry = usize::from(register == 0x290);
                let number = registers[register];
                self.uniform[geometry] = (number & 0x7F | (GEOMETRY * geometry as u32), number >> 31 != 0, [0; 4], 0);
            }
            0x2C1..=0x2C8 | 0x291..=0x298 => {
                let (at, wide, words, len) = &mut self.uniform[usize::from(register < 0x2C0)];
                if *len < 4 {
                    words[*len] = registers[register];
                    *len += 1;
                }
                let value = match (*len, *wide) {
                    // the last component comes first
                    (4, true) => [words[3], words[2], words[1], words[0]].map(f32::from_bits),
                    (3, false) => unpack([words[0], words[1], words[2]]),
                    _ => return,
                };
                if let Some(slot) = self.uniforms.get_mut(*at as usize) {
                    *slot = Some(value);
                }
                *at += 1;
                *len = 0;
            }
            0x1C5 => self.entry = registers[0x1C5] & 0x1FFF,
            0x1C8..=0x1CF => {
                let table = (self.entry >> 8) as usize;
                let idx = (self.entry & 0xFF) as usize;
                let word = registers[register];
                let bit = 1u64 << (idx & 63);
                let seen = &mut self.table_seen[table][idx >> 6];
                if (*seen & bit) == 0 || self.tables[table][idx] != word {
                    *seen |= bit;
                    self.tables[table][idx] = word;
                    self.table_keys[table] = None;
                }
                self.entry = self.entry & 0x1F00 | (self.entry + 1) & 0xFF;
            }
            0x0E6 => self.fog_entry = registers[0x0E6] % 128,
            0x0E8..=0x0EF => {
                let idx = self.fog_entry as usize;
                let word = registers[register];
                let bit = 1u64 << (idx & 63);
                let seen = &mut self.fog_seen[idx >> 6];
                if (*seen & bit) == 0 || self.fog[idx] != word {
                    *seen |= bit;
                    self.fog[idx] = word;
                    self.fog_key = None;
                }
                self.fog_entry = (self.fog_entry + 1) % 128;
            }
            _ => {}
        }
    }

    /// Where the textures are that a list reads, but not those that are pictures themselves, and their sizes. For a live
    /// feed those of draws it leaves out are not there either. `owned` says if the draw at an address may be a mesh's.
    pub fn read_by(&self, system: &System, start: u32, size: u32, mut registers: Vec<u32>, owned: impl Fn(u32) -> bool) -> BTreeSet<(u32, u32)> {
        let read = |address| system.memory.plain_read32(address);
        let follow = |address| Some(physical(system, address));
        let mut found = BTreeSet::new();
        let mut drawn = BTreeSet::new();
        let mut tex_dirty = true;
        walk(start, start.saturating_add(size), read, follow, |register, value, mask, at| {
            if matches!(register, 0x80..=0x9F) {
                tex_dirty = true;
            }
            if !write_register(&mut registers, register, value, mask) {
                return;
            }
            let target = registers[0x11D] << 3;
            if self.live.is_some()
                && !owned(at)
                && is_left_out(&registers, |source| self.pictures.contains(&source) || drawn.contains(&source))
            {
                drawn.insert(target);
                return;
            }
            if tex_dirty {
                // The sync scan only needs active texture units.
                let textures = Material::decode_textures(|register| registers[register]);
                for texture in textures.iter().flatten().flatten() {
                    let size = (0..texture.levels()).map(|level| level_bytes(texture, level)).sum();
                    let faces = texture.faces.as_ref().map_or(std::slice::from_ref(&texture.address), |faces| faces.as_slice());
                    found.extend(
                        faces
                            .iter()
                            .copied()
                            .filter(|face| !self.pictures.contains(face) && !drawn.contains(face))
                            .map(|face| (face, size)),
                    );
                }
                tex_dirty = false;
            }
            drawn.insert(target);
        });
        found
    }

    /// Compare a draw about to be executed with the resources behind it.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, system: &System, frame: u64, list: u32, at: u32, resource: &Resource, submesh: i32, palette: &[[f32; 12]], registers: &[u32]) {
        self.pictures.insert(registers[0x11D] << 3);
        let mut wrong = Vec::new();
        for (&register, want) in &resource.expected {
            if registers[register] & want.mask != want.value {
                wrong.push(format!("\"{register:03X}: {:08X} not {:08X} in {:08X}\"", registers[register], want.value, want.mask));
            }
        }
        let mut compared = String::from("null");
        let mesh = match &*resource.mesh.borrow() {
            Ok((key, mesh)) => {
                match self.geometry(system, mesh, resource, submesh, registers) {
                    Ok((indices, vertices, values)) => compared = format!("{{\"indices\":{indices},\"vertices\":{vertices},\"values\":{values}}}"),
                    Err(error) => wrong.push(format!("\"{error}\"")),
                }
                format!("\"{key:016X}\"")
            }
            Err(error) => {
                wrong.push(format!("\"{error}\""));
                "null".into()
            }
        };
        let material = Material::decode(|register| registers[register]);
        if let Err(error) = material {
            wrong.push(format!("\"{error:?}\""));
        }
        let environment = self.environment(registers, resource.projected, [90, 91, 92], [88, 89]).json();
        let inherited: Vec<_> = resource.inherited.iter().map(|register| format!("\"{register:03X}\"")).collect();
        println!(
            "resource {{\"event\":\"draw\",\"frame\":{frame},\"list\":{list},\"at\":\"{at:08X}\",\"mesh\":{mesh},\"material\":\"{:016X}\",\"submesh\":{submesh},\"compared\":{compared},\"registers\":{},\"inherited\":[{}],\"lit\":{},\"environment\":{environment},\"palette\":{palette:?},\"wrong\":[{}]}}",
            resource.material,
            resource.expected.len(),
            inherited.join(","),
            registers[0x08F] & 1 != 0,
            wrong.join(",")
        );
    }

    /// Give the live feed a mesh about to be drawn.
    pub fn feed(&mut self, system: &System, owner: MeshOwner, resource: &Resource, registers: &[u32]) {
        self.settle(system, resource);
        self.on(screen(registers) == BOTTOM);
        if screen(registers) == BOTTOM {
            self.turn();
            self.feed_mesh(system, owner, resource, registers);
            return self.turn();
        }
        self.pictures.insert(registers[0x11D] << 3);
        self.apart.remove(&(registers[0x11D] << 3));
        self.feed_mesh(system, owner, resource, registers);
    }

    /// Has the live feed's scene be the other screen's.
    fn turn(&mut self) {
        self.live.iter_mut().for_each(|live| live.feed.turn());
    }

    fn feed_mesh(&mut self, system: &System, owner: MeshOwner, resource: &Resource, registers: &[u32]) {
        let environment = self.environment(registers, resource.projected, [90, 91, 92], [88, 89]).event();
        let camera = self.camera(registers, 86, 90);
        let Some(live) = &mut self.live else { return };
        let gathered = || Ok::<_, String>((resource.mesh.borrow().clone()?, resource.recovered.clone()?, environment?, camera.ok_or("the camera was not seen")?));
        match gathered() {
            Ok((mesh, recovered, environment, camera)) => {
                for texture in recovered.material.textures.iter().flatten() {
                    live.texture(system, texture);
                }
                live.mesh(owner, mesh, (recovered, resource.told.clone()), environment, camera, registers);
            }
            Err(error) => live.fail(error),
        }
    }

    /// Describe a draw without a mesh, if it has particles, other sprites, trails or round shadows, or changes a finished
    /// picture.
    pub fn unowned(&mut self, system: &System, frame: u64, list: u32, at: u32, registers: &[u32], indexed: bool) {
        self.on(screen(registers) == BOTTOM);
        if screen(registers) != BOTTOM {
            return self.unowned_on(system, frame, list, at, registers, indexed);
        }
        self.turn();
        if registers[0x229] & 3 == 2 {
            self.unowned_on(system, frame, list, at, registers, indexed);
        } else {
            self.bottom(system, frame, registers, indexed);
        }
        self.turn();
    }

    /// The same once the live feed has turned to the draw's screen.
    fn unowned_on(&mut self, system: &System, frame: u64, list: u32, at: u32, registers: &[u32], indexed: bool) {
        let target = registers[0x11D] << 3;
        let shape = if registers[0x229] & 3 == 2 {
            self.apart.remove(&target);
            let entry = registers[0x28A] & 0xFFFF;
            if entry == GROUND_SHADER {
                Shape::Ground(ground(system, registers), self.environment(registers, [false; 2], GROUND_MATRICES.0, GROUND_MATRICES.1))
            } else if let Some((view, depth)) = sprites::matrices(entry) {
                let uniform = |number| self.uniform_at(number);
                let mut shapes = self.inputs(system, registers, indexed);
                if let Ok(points) = &mut shapes {
                    system.gpu.target_markers().apply(registers, points);
                }
                let shapes = shapes.and_then(|inputs| sprites::decode(entry, &inputs, uniform, registers[0x2B0]));
                Shape::Effect(shapes, self.environment(registers, [false; 2], view, depth))
            } else {
                return self.unknown(target, || format!("geometry shader {entry}"));
            }
        } else {
            let source = source(registers);
            let size = screen(registers);
            if !source.is_some_and(|source| self.pictures.contains(&source)) {
                // over a picture, not in the scene and not on the other screen
                let is_flat = registers[0x107] & 1 == 0 && size == SCREEN;
                let reads_scene = source.is_some_and(|source| self.is_of_scene(source));
                // without a scene it may be all there is, as on loading screens
                let is_alone = self.live.as_ref().is_some_and(|live| live.feed.tick().is_none()) && !reads_scene;
                if is_flat && (is_alone || self.pictures.contains(&target)) {
                    self.overlay(system, frame, list, at, registers, indexed);
                } else {
                    self.compose(system, frame, registers, indexed);
                    let (depth, known) = (registers[0x107] & 1 != 0, self.pictures.contains(&target));
                    self.unknown(target, || {
                        let source = source.map_or("nothing".into(), |source| format!("{source:08X}"));
                        format!("a draw at {at:08X} without an owner, on {target:08X} of {size:?}, reads {source}, depth test {depth}, onto a picture {known}")
                    });
                }
                return;
            }
            let size = viewport(registers);
            let Some(corners) = corners(system, registers, size) else {
                return self.unknown(target, || "a pass that is no quad over its picture".into());
            };
            self.pictures.insert(target);
            self.apart.remove(&target);
            Shape::Filter { size, corners }
        };
        // Only menus have several cameras in a picture. In battle some effects, as rails, have their own place in the view.
        let is_menu = self.live.as_ref().is_some_and(|live| live.feed.is_menu);
        let camera = (is_menu && registers[0x229] & 3 == 2).then(|| sprites::matrices(registers[0x28A] & 0xFFFF).unwrap_or(GROUND_MATRICES));
        // the projection's last rows are those of the depth
        let camera = camera.and_then(|(view, depth)| self.camera(registers, depth[0] - 2, view[0]));
        let (material, state) = decode(registers);
        for texture in material.iter().flat_map(|material| &material.textures).flatten() {
            if self.live.is_some() && !self.pictures.contains(&texture.address) {
                self.describe_texture(system, texture);
            }
        }
        if let Some(live) = &mut self.live {
            return match shape {
                Shape::Ground(points, environment) => live.ground(target, points, environment.seen_by(camera), state),
                Shape::Effect(shapes, environment) => live.effect(target, shapes, environment.seen_by(camera), state),
                Shape::Filter { size, corners } => live.filter(frame, target, size, corners, state),
            };
        }
        let shape = match shape {
            Shape::Ground(points, environment) => format!("\"event\":\"ground\",\"points\":{},\"environment\":{}", points.map_or_else(|_| "null".into(), |points| points_json(&points)), environment.json()),
            Shape::Effect(shapes, environment) => {
                let shapes = shapes.map_or_else(|error| format!("\"error\":\"{error}\""), |shapes| sprites::json(&shapes));
                format!("\"event\":\"effect\",{shapes},\"environment\":{}", environment.json())
            }
            Shape::Filter { size, corners } => format!("\"event\":\"filter\",\"size\":{size:?},\"corners\":{corners:?}"),
        };
        println!("resource {{{shape},\"frame\":{frame},\"list\":{list},\"at\":\"{at:08X}\",\"target\":\"{target:08X}\",\"state\":{}}}", state_json(&state));
        for texture in material.iter().flat_map(|material| &material.textures).flatten() {
            if !self.pictures.contains(&texture.address) {
                self.describe_texture(system, texture);
            }
        }
    }

    /// Whether the GPU made an image from a scene or a screen, which memory may not have.
    fn is_of_scene(&self, image: u32) -> bool {
        self.pictures.contains(&image) || self.drawn.contains(&image) && !self.apart.contains(&image)
    }

    /// Notes whether a flat draw leaves its image without anything of a scene.
    fn tell_apart(&mut self, registers: &[u32]) {
        let (size, target) = (screen(registers), registers[0x11D] << 3);
        let is_picture = size == SCREEN || size == BOTTOM || self.pictures.contains(&target);
        if is_picture || source(registers).is_some_and(|source| self.is_of_scene(source)) {
            self.apart.remove(&target);
        } else {
            self.apart.insert(target);
        }
    }

    /// A draw on an image that is no picture. Something may read it later.
    fn compose(&mut self, system: &System, frame: u64, registers: &[u32], indexed: bool) {
        let size = screen(registers);
        self.tell_apart(registers);
        let target = Target::of(registers).filter(|target| !self.pictures.contains(&target.address));
        let Some(target) = target.filter(|_| self.live.is_some() && size != SCREEN && size != BOTTOM) else { return };
        let step = self.step(system, &target, registers, indexed);
        if let Some(live) = &mut self.live {
            live.composer.draw(&target, frame, step);
        }
    }

    fn step(&mut self, system: &System, target: &Target, registers: &[u32], indexed: bool) -> Option<OverlayBatch> {
        let units = registers[0x080] & 7;
        if units > 1 || source(registers).is_some_and(|source| self.drawn.contains(&source)) {
            return None;
        }
        let streams = streams(registers).ok()?;
        let has = |register, kind| streams.iter().any(|stream| (stream.register, stream.kind) == (register, kind));
        let colored = has(1, 1);
        let uvs = if colored { 2 } else { 1 };
        // the shader for letters makes everything from two numbers
        let letters = units == 1 && !has(uvs, 3);
        let inputs = self.inputs(system, registers, indexed).ok()?;
        let uvs = (units == 1).then_some(uvs as usize);
        let quads = overlay::on_image(&inputs, target, |number| self.uniform_at(number), letters, colored, uvs).ok()?;
        let (material, _) = decode(registers);
        let material = material?;
        let texture = match material.textures[0] {
            Some(texture) => Some(TextureKey(self.describe_texture(system, &texture)?)),
            None => None,
        };
        Some(OverlayBatch {
            texture,
            content: if letters { Content::Glyphs } else { Content::Image },
            writes: material.color_write,
            material: material.filter().ok()?,
            screen: target.size.map(|side| side as f32),
            clip: target.clip(),
            quads,
            after: None,
        })
    }

    /// A draw that only the live feed cares to hear of: its picture will lack it.
    fn unknown(&mut self, target: u32, what: impl FnOnce() -> String) {
        if let Some(live) = &mut self.live {
            live.unknown(target, what);
        }
    }

    /// Give the live feed a draw on the bottom screen.
    fn bottom(&mut self, system: &System, frame: u64, registers: &[u32], indexed: bool) {
        if self.live.is_none() {
            return;
        }
        let first = registers[0x085] << 3;
        let wrong = if registers[0x107] & 1 != 0 {
            Some("a depth test")
        } else if registers[0x080] & 1 != 0 && self.pictures.contains(&first) {
            Some("a draw that reads a picture")
        } else {
            None
        };
        let flat = self.flat(system, frame, registers, indexed, BOTTOM);
        let Some(live) = &mut self.live else { return };
        match wrong {
            Some(wrong) => live.fail(wrong),
            None => live.bottom(frame, registers[0x11D] << 3, flat),
        }
    }

    /// Read a flat draw on a screen of this size.
    fn flat(&mut self, system: &System, frame: u64, registers: &[u32], indexed: bool, screen: [f32; 2]) -> Flat {
        let units = registers[0x080] & 7;
        let mut letters = false;
        let mut area = screen;
        let quads = streams(registers).and_then(|streams| {
            let has = |register, kind| streams.iter().any(|stream| (stream.register, stream.kind) == (register, kind));
            let colored = has(1, 1);
            // floats, after the colors if there are any
            let uvs = if colored { 2 } else { 1 };
            let uniform = |number| self.uniform_at(number);
            let row = |number| uniform(number).ok_or(format!("uniform {number} was not seen"));
            if units > 1 {
                return Err(format!("texture units {units:03b}"));
            }
            let (inputs, rows) = (self.inputs(system, registers, indexed)?, [row(0)?, row(1)?]);
            area = overlay::area(rows).unwrap_or(screen);
            if overlay::has_letters(rows, area) {
                letters = true;
                return overlay::letters(&inputs, uniform);
            }
            if units == 1 && !has(uvs, 3) {
                letters = true;
                return overlay::moved_letters(&inputs, area, uniform).map_err(|error| format!("a texture without coordinates, {error}"));
            }
            overlay::decode(&inputs, area, rows, uniform(3), colored, (units == 1).then_some(uvs as usize))
        });
        // which shader it was and what it has say what is missing here
        let quads = quads.map_err(|error| {
            let rows = [0, 1, 2, 3].map(|number| self.uniform_at(number));
            let kinds = streams(registers).map(|streams| streams.iter().map(|stream| (stream.register, stream.kind, stream.components)).collect::<Vec<_>>());
            format!("{error}, by shader {:X} of {} vertices {kinds:?} with {rows:?}", registers[0x2BA] & 0xFFFF, registers[0x228])
        });
        let (material, state) = decode(registers);
        let texture = material.and_then(|material| material.textures[0]);
        let mut quads = quads;
        let mut composed = None;
        let texture = texture.and_then(|texture| {
            if let (Some(live), Ok(batch)) = (&mut self.live, &mut quads) {
                composed = live.composed(system, frame, &texture, batch);
                if let Some(composition) = &composed {
                    return Some(composition.base.0);
                }
                if let Some(key) = live.narration(system, &texture, batch) {
                    return Some(key);
                }
            }
            self.describe_texture(system, &texture)
        });
        let part = overlay::part(registers, screen);
        if let (Ok(quads), true) = (&mut quads, part.is_some() || area != screen) {
            overlay::move_to(quads, part.unwrap_or([0.0, 0.0, screen[0], screen[1]]), area);
        }
        Flat { quads, texture, clip: overlay::limits(registers, screen), letters, composed, state }
    }

    /// Describe a draw over the finished picture. The game changes some of the textures in place, so the event has the image's
    /// key, or null without a texture.
    fn overlay(&mut self, system: &System, frame: u64, list: u32, at: u32, registers: &[u32], indexed: bool) {
        let flat = self.flat(system, frame, registers, indexed, SCREEN);
        if let Some(live) = &mut self.live {
            return live.overlay(frame, registers[0x11D] << 3, flat);
        }
        let Flat { quads: decoded, texture: key, clip, letters, state, .. } = flat;
        let clip = clip.map_or("null".into(), |clip| format!("{clip:?}"));
        let key = key.map_or("null".into(), |key| format!("\"{key:016X}\""));
        let quads = decoded.map_or_else(|error| format!("\"error\":\"{error}\""), |quads| format!("\"quads\":{}", overlay::json(&quads)));
        println!(
            "resource {{\"event\":\"overlay\",{quads},\"texture\":{key},\"clip\":{clip},\"letters\":{letters},\"frame\":{frame},\"list\":{list},\"at\":\"{at:08X}\",\"target\":\"{:08X}\",\"state\":{}}}",
            registers[0x11D] << 3,
            state_json(&state)
        );
    }

    /// What a draw's vertex shader has as its camera, with the projection moved to the part of the screen that the viewport
    /// covers, and the only part of the screen it draws in, in shares of it.
    fn camera(&self, registers: &[u32], projection: u32, view: u32) -> Option<(Camera, Option<[f32; 4]>)> {
        let row = |number| self.uniform_at(number);
        let [a, b, c, d] = [0, 1, 2, 3].map(|i| row(projection + i));
        let [x, y, z] = [0, 1, 2].map(|i| row(view + i));
        let mut camera = Camera { projection: [a?, b?, c?, d?], view: [x?, y?, z?] };
        let screen = screen(registers);
        if let Some(part) = overlay::part(registers, screen) {
            overlay::project_to(&mut camera.projection, part, screen);
        }
        let [width, height] = screen;
        let clip = overlay::limits(registers, screen);
        Some((camera, clip.map(|[left, top, right, bottom]| [left / width, top / height, right / width, bottom / height])))
    }

    /// As the draw's registers and uniforms have it. `view` and `depth` are where the shader has the view, and the last two
    /// rows of the projection.
    fn environment(&mut self, registers: &[u32], projected: [bool; 2], view: [u32; 3], depth: [u32; 2]) -> Environment {
        let state = |numbers: Vec<usize>| Registers(numbers.into_iter().map(|register| (register, registers[register])).collect());
        let mut light = None;
        if registers[0x08F] & 1 != 0 && registers[0x1C6] & 1 == 0 {
            let reads = |number| Light::reads_table(|register| registers[register], number);
            let tables = (0..24).map(|number| if reads(number) { self.describe_table(number as u32).map(Hex) } else { None }).collect();
            light = Some(LightEvent { state: state(Light::registers(|register| registers[register]).into_iter().collect()), tables });
        }
        let mut fog = None;
        if registers[0x0E0] & 7 != 0 {
            fog = Some((state(Fog::REGISTERS.to_vec()), self.describe_fog().map(Hex)));
        }
        let row = |number| self.uniform_at(number);
        Environment {
            view: view.map(row),
            // bool 5 of the vertex shader adds the hemisphere light
            hemisphere: (registers[0x2B0] >> 5 & 1 != 0).then(|| [22, 23, 24].map(row)),
            // the last row is added to the first two, times the third
            projectors: [
                projected[0].then(|| [11, 12, 13, 19].map(row)),
                // the second unit's is in the other half of the same row
                projected[1].then(|| [row(14), row(15), row(16), row(19).map(|[_, _, x, y]| [x, y, 0.0, 0.0])]),
            ],
            light,
            fog,
            depth: depth.map(row),
        }
    }

    /// Its key, unless some of it was sent before the probe looked.
    fn describe_table(&mut self, number: u32) -> Option<u64> {
        let index = number as usize;
        if let Some(key) = self.resident_key(self.table_keys[index]) {
            return Some(key);
        }
        if self.table_seen[index] != [u64::MAX; 4] {
            return None;
        }
        let words = self.tables[index];
        let key = self.describe_words(&words)?;
        self.table_keys[index] = Some(key);
        Some(key)
    }

    fn describe_fog(&mut self) -> Option<u64> {
        if let Some(key) = self.resident_key(self.fog_key) {
            return Some(key);
        }
        if self.fog_seen != [u64::MAX; 2] {
            return None;
        }
        let words = self.fog;
        let key = self.describe_words(&words)?;
        self.fog_key = Some(key);
        Some(key)
    }

    // A stage change can retire the feed's copy without a register write.
    fn resident_key(&self, key: Option<u64>) -> Option<u64> {
        key.filter(|&key| self.live.as_ref().is_none_or(|live| live.feed.has_table(key)))
    }

    fn describe_words(&mut self, words: &[u32]) -> Option<u64> {
        let key = words.iter().fold(0xCBF2_9CE4_8422_2325u64, |acc, word| {
            word.to_le_bytes().into_iter().fold(acc, |h, byte| (h ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3))
        });
        if let Some(live) = &mut self.live {
            live.table(key, words);
        } else if self.printed.insert(key) {
            println!("resource {{\"event\":\"table\",\"key\":\"{key:016X}\",\"words\":{words:?}}}");
        }
        Some(key)
    }

    /// Fetch the draw's vertices as its registers say, sharing nothing with the resource but the memory, and compare
    /// each index and each stored number.
    fn geometry(&self, system: &System, mesh: &Mesh, resource: &Resource, submesh: i32, registers: &[u32]) -> Result<(usize, usize, usize), String> {
        let submesh = usize::try_from(submesh).map_err(|_| "no submesh")?;
        let indices = &mesh.submeshes().get(submesh).ok_or("no such submesh")?.indices;
        let base = (registers[0x200] & 0x0FFF_FFFF) << 3;
        // mode 3 with an index buffer is a list of triangles
        if registers[0x25E] >> 8 & 3 != 3 {
            return Err(format!("primitive {:08X}", registers[0x25E]));
        }
        if registers[0x228] as usize != indices.len() {
            return Err("another index count".into());
        }
        let config = registers[0x227];
        let start = physical(system, base + (config & 0x0FFF_FFFF));
        if start != resource.index_streams[submesh] {
            return Err(format!("indices at {start:08X}"));
        }
        let size = if config >> 31 != 0 { 2 } else { 1 };
        let bytes = bytes(system, start, indices.len() as u32 * size).ok_or("unreadable indices")?;
        let same = if size == 2 {
            bytes.chunks(2).zip(indices).all(|(b, &index)| u16::from_le_bytes([b[0], b[1]]) == index)
        } else {
            bytes.iter().zip(indices).all(|(&b, &index)| u16::from(b) == index)
        };
        if !same {
            return Err("other indices".into());
        }

        let usage = |slot| input_register(registers, slot);
        let slots = (registers[0x2B9] & 15) + 1;
        let found = streams(registers)?;
        if found.len() != mesh.attributes().len() {
            return Err(format!("{} attributes", found.len()));
        }
        let used: std::collections::BTreeSet<_> = indices.iter().copied().collect();
        let mut values = 0;
        for attribute in mesh.attributes() {
            let number = attribute.usage as u32;
            let &Stream { kind, components, start, stride, .. } = found.iter().find(|found| found.register == number).ok_or(format!("no {:?}", attribute.usage))?;
            if (kind, components) != (attribute.component as u32, attribute.count as u32) {
                return Err(format!("{:?} in another format", attribute.usage));
            }
            for &vertex in &used {
                let size = [1, 1, 2, 4][kind as usize];
                let stored = mesh.stored(usize::from(vertex), attribute);
                for (i, stored) in stored.iter().enumerate().take(components as usize) {
                    let at = physical(system, start + u32::from(vertex) * stride + i as u32 * size);
                    let raw = system.memory.plain_read32(at & !3).ok_or("unreadable vertices")? >> ((at & 3) * 8);
                    let value = match kind {
                        0 => f32::from(raw as i8),
                        1 => f32::from(raw as u8),
                        2 => f32::from(raw as i16),
                        _ => f32::from_bits(raw),
                    };
                    if value != *stored {
                        return Err(format!("{:?} of vertex {vertex} is {value} not {stored}", attribute.usage));
                    }
                    values += 1;
                }
            }
        }
        let is_fixed = registers[0x202] >> 16;
        for constant in mesh.constants() {
            let slot = (0..slots).find(|&slot| usage(slot) == constant.usage as u32).ok_or(format!("no {:?}", constant.usage))?;
            let value = self.fixed.get(slot as usize).and_then(|v| v.as_ref()).filter(|_| is_fixed >> slot & 1 != 0).ok_or("a constant that is not fixed")?;
            // the command list has 16 bits of fraction
            if value.iter().zip(constant.value).any(|(a, b)| (a - b).abs() > b.abs() / 32768.0) {
                return Err(format!("{:?} is {value:?} not {:?}", constant.usage, constant.value));
            }
            values += 4;
        }
        Ok((indices.len(), used.len(), values))
    }

    /// The first input registers of the vertex shader for each vertex of the draw, in its order.
    fn inputs(&self, system: &System, registers: &[u32], indexed: bool) -> Result<Vec<sprites::Input>, String> {
        let count = registers[0x228];
        if count > MOST_VERTICES {
            return Err(format!("{count} vertices"));
        }
        let read = |at: u32, size: u32| {
            let word = system.memory.plain_read32(at & !3).ok_or(format!("unreadable {at:08X}"));
            word.map(|word| if size == 4 { word } else { word >> ((at & 3) * 8) & ((1 << (size * 8)) - 1) })
        };
        let streams = streams(registers)?;
        let slots = (registers[0x2B9] & 15) + 1;
        let is_fixed = registers[0x202] >> 16;
        // what no attribute sets does not matter
        let mut start = [[0.0; 4]; 9];
        for slot in (0..slots).filter(|slot| is_fixed >> slot & 1 != 0) {
            if let Some(input) = start.get_mut(input_register(registers, slot) as usize) {
                *input = *self.fixed.get(slot as usize).and_then(|v| v.as_ref()).ok_or("a fixed attribute that was not seen")?;
            }
        }
        let config = registers[0x227];
        let indices = physical(system, ((registers[0x200] & 0x0FFF_FFFF) << 3) + (config & 0x0FFF_FFFF));
        (0..count)
            .map(|i| {
                let vertex = match (indexed, config >> 31) {
                    (false, _) => registers[0x22A] + i,
                    (true, 0) => read(indices + i, 1)?,
                    (true, _) => read(indices + i * 2, 2)?,
                };
                let mut inputs = start;
                for stream in &streams {
                    let Some(input) = inputs.get_mut(stream.register as usize) else { continue };
                    *input = [0.0, 0.0, 0.0, 1.0];
                    let size = [1, 1, 2, 4][stream.kind as usize];
                    for k in 0..stream.components {
                        let raw = read(physical(system, stream.start + vertex * stream.stride + k * size), size)?;
                        input[k as usize] = match stream.kind {
                            0 => f32::from(raw as i8),
                            1 => f32::from(raw as u8),
                            2 => f32::from(raw as i16),
                            _ => f32::from_bits(raw),
                        };
                    }
                }
                Ok(inputs)
            })
            .collect()
    }

    fn describe_mesh(&self, key: u64, mesh: &Mesh, name: &str, shape: u32) {
        let attributes: Vec<_> = mesh
            .attributes()
            .iter()
            .map(|a| format!("{{\"usage\":\"{:?}\",\"component\":\"{:?}\",\"count\":{},\"offset\":{},\"scale\":{}}}", a.usage, a.component, a.count, a.offset, a.scale))
            .collect();
        let constants: Vec<_> = mesh.constants().iter().map(|c| format!("{{\"usage\":\"{:?}\",\"value\":{:?}}}", c.usage, c.value)).collect();
        let mut file = mesh.vertices().to_vec();
        let mut submeshes = Vec::new();
        for submesh in mesh.submeshes() {
            submeshes.push(format!(
                "{{\"skinning\":\"{:?}\",\"bones\":{:?},\"at\":{},\"count\":{}}}",
                submesh.skinning,
                submesh.bones,
                file.len(),
                submesh.indices.len()
            ));
            file.extend(submesh.indices.iter().flat_map(|index| index.to_le_bytes()));
        }
        std::fs::write(self.folder.join(format!("{key:016X}.mesh")), file).expect("write a mesh");
        println!(
            "resource {{\"event\":\"mesh\",\"key\":\"{key:016X}\",\"asset\":\"{name}\",\"shape\":\"{shape:08X}\",\"stride\":{},\"vertices\":{},\"attributes\":[{}],\"constants\":[{}],\"offset\":{:?},\"submeshes\":[{}]}}",
            mesh.stride(),
            mesh.len(),
            attributes.join(","),
            constants.join(","),
            mesh.offset(),
            submeshes.join(",")
        );
    }

    fn describe_material(&mut self, system: &System, material: u32, expected: &BTreeMap<usize, Expected>) -> u64 {
        let word = |address| system.memory.plain_read32(address).unwrap_or(0);
        let file = word(material + 8);
        let name = text(system, relative(system, file + 0xC));
        let colors = colors(system, material);
        let coordinates: Vec<_> = coordinates(system, material)
            .into_iter()
            .map(|(source, mapping, matrix)| format!("{{\"source\":{source},\"mapping\":{mapping},\"matrix\":{matrix:?}}}"))
            .collect();
        let decoded = Material::decode(|register| expected.get(&register).map_or(0, |want| want.value));
        let program = word(word(material + 0x28) + 0x2A4);
        // a file's section and the instance's copy of it are at different places with the same content
        let state: Vec<_> = expected.iter().map(|(register, want)| format!("\"{register:03X}\":[{},{}]", want.value, want.mask)).collect();
        let flags = flags(system, material);
        let body = format!(
            "\"name\":\"{name}\",\"program\":\"{program:08X}\",\"flags\":{flags},\"colors\":{colors:?},\"coordinates\":[{}],\"state\":{{{}}},\"decoded\":\"{}\"",
            coordinates.join(","),
            state.join(","),
            format!("{decoded:?}").replace('"', "'")
        );
        let key = hash(body.as_bytes());
        if self.printed.insert(key) {
            println!("resource {{\"event\":\"material\",\"key\":\"{key:016X}\",{body}}}");
            if let Ok(material) = decoded {
                for texture in material.textures.iter().flatten() {
                    self.describe_texture(system, texture);
                }
            }
        }
        key
    }

    fn describe_texture(&mut self, system: &System, texture: &Texture) -> Option<u64> {
        if let Some(live) = &mut self.live {
            return live.texture(system, texture);
        }
        let Some(texels) = Texels::read(system, texture) else {
            println!("resource {{\"event\":\"texture\",\"address\":\"{:08X}\",\"key\":null}}", texture.address);
            return None;
        };
        let (key, faces) = (texels.key, texels.faces);
        println!(
            "resource {{\"event\":\"texture\",\"address\":\"{:08X}\",\"key\":\"{key:016X}\",\"width\":{},\"height\":{},\"faces\":{faces},\"levels\":{},\"format\":{}}}",
            texture.address, texture.width, texture.height, texture.levels(), texture.format
        );
        if self.printed.insert(key) {
            std::fs::write(self.folder.join(format!("{key:016X}.rgba")), texels.pixels(texture)).expect("write a texture");
        }
        Some(key)
    }
}

/// A flat draw.
pub struct Flat {
    pub quads: Result<Vec<ScreenQuad>, String>,
    pub texture: Option<u64>,
    pub clip: Option<[f32; 4]>,
    /// whether these are the font's letters
    pub letters: bool,
    /// how the game drew the picture it reads
    pub composed: Option<Arc<Composition>>,
    pub state: Registers,
}

impl Texels {
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// Whether memory still has what was read for this texture.
    pub fn is_same(&self, system: &System, texture: &Texture) -> bool {
        let addresses = texture.faces.as_ref().map_or(std::slice::from_ref(&texture.address), |faces| faces.as_slice());
        let size = self.data.len() / self.faces;
        addresses.len() == self.faces && addresses.iter().zip(self.data.chunks(size.max(1))).all(|(&address, face)| is_same(system, physical(system, address), face))
    }

    pub fn read(system: &System, texture: &Texture) -> Option<Texels> {
        let (width, height) = (texture.width, texture.height);
        if width == 0 || height == 0 || width > 1024 || height > 1024 || !width.is_multiple_of(8) || !height.is_multiple_of(8) {
            return None;
        }
        let levels = texture.levels();
        let size = (0..levels).map(|level| level_bytes(texture, level)).sum();
        // a cube's images one after another
        let addresses = texture.faces.map_or(vec![texture.address], |faces| faces.to_vec());
        let mut data = Vec::new();
        for &address in &addresses {
            data.extend(bytes(system, physical(system, address), size)?);
        }
        let key = hash(&data) ^ u64::from(texture.format) ^ u64::from(width) << 16 ^ u64::from(levels) << 32;
        Some(Texels { key, faces: addresses.len(), data })
    }

    /// Rows from the bottom up, as texture coordinates count, and the biggest size first.
    pub fn pixels(&self, texture: &Texture) -> Vec<u8> {
        use zakuro_gpu::texture::{TextureFormat, decode};
        let format = TextureFormat::from_raw(u32::from(texture.format));
        let mut pixels = Vec::new();
        for face in self.data.chunks(self.data.len() / self.faces) {
            let mut at = 0;
            for level in 0..texture.levels() {
                let (width, height) = (texture.width >> level, texture.height >> level);
                for row in decode(&face[at..], format, width, height).chunks(width.max(1) as usize).rev() {
                    pixels.extend_from_slice(row.as_flattened());
                }
                at += level_bytes(texture, level) as usize;
            }
        }
        pixels
    }
}

fn level_bytes(texture: &Texture, level: u32) -> u32 {
    let format = zakuro_gpu::texture::TextureFormat::from_raw(u32::from(texture.format));
    (texture.width >> level) * (texture.height >> level) * format.bits_per_pixel() / 8
}

impl Environment {
    fn json(&self) -> String {
        let row = |row: &Option<Row>| row.map_or("null".into(), |row| format!("{row:?}"));
        let rows = |rows: &[Option<Row>]| format!("[{}]", rows.iter().map(row).collect::<Vec<_>>().join(","));
        let key = |key: &Option<Hex>| key.map_or("null".into(), |key| format!("\"{:016X}\"", key.0));
        let null = || "null".to_string();
        let light = |light: &LightEvent| format!("{{\"state\":{},\"tables\":[{}]}}", state_json(&light.state), light.tables.iter().map(key).collect::<Vec<_>>().join(","));
        let fog = |(state, table): &(Registers, Option<Hex>)| format!("{{\"state\":{},\"table\":{},\"rows\":{}}}", state_json(state), key(table), rows(&self.depth));
        format!(
            "{{\"view\":{},\"hemisphere\":{},\"projector\":{},\"second_projector\":{},\"light\":{},\"fog\":{}}}",
            rows(&self.view),
            self.hemisphere.as_ref().map_or_else(null, |some| rows(some)),
            self.projectors[0].as_ref().map_or_else(null, |some| rows(some)),
            self.projectors[1].as_ref().map_or_else(null, |some| rows(some)),
            self.light.as_ref().map_or_else(null, light),
            self.fog.as_ref().map_or_else(null, fog)
        )
    }

    fn seen_by(self, camera: Option<(Camera, Option<[f32; 4]>)>) -> Result<EnvironmentEvent, String> {
        Ok(EnvironmentEvent { camera, ..self.event()? })
    }

    fn event(self) -> Result<EnvironmentEvent, String> {
        fn seen<const N: usize>(rows: [Option<Row>; N]) -> Result<[Row; N], String> {
            if rows.iter().any(Option::is_none) {
                return Err("a number of the vertex shader's was not seen".into());
            }
            Ok(rows.map(Option::unwrap_or_default))
        }
        let depth = self.depth;
        Ok(EnvironmentEvent {
            view: seen(self.view)?,
            hemisphere: self.hemisphere.map(seen).transpose()?,
            projector: self.projectors[0].map(seen).transpose()?,
            second_projector: self.projectors[1].map(seen).transpose()?,
            light: self.light,
            camera: None,
            fog: self.fog.map(|(state, table)| Ok::<_, String>(FogEvent { state, table, rows: seen(depth)? })).transpose()?,
        })
    }
}

fn state_json(state: &Registers) -> String {
    let state: Vec<_> = state.0.iter().map(|(register, value)| format!("\"{register:03X}\":{value}")).collect();
    format!("{{{}}}", state.join(","))
}

/// The material of a draw without a mesh, and the registers it is made of.
fn decode(registers: &[u32]) -> (Option<Material>, Registers) {
    let read = RefCell::new(BTreeMap::new());
    let material = Material::decode(|register| {
        read.borrow_mut().insert(register, registers[register]);
        registers[register]
    });
    (material.ok(), Registers(read.into_inner()))
}

/// Whether a material's first and second texture are projected from the scene.
fn projected(system: &System, material: u32) -> [bool; 2] {
    let word = |address| system.memory.plain_read32(address);
    let section = word(material + 0x38).unwrap_or(0);
    let count = word(section + 0x168).unwrap_or(0);
    [0, 1].map(|set| set < count && word(section + 0x170 + set * 0x58) == Some(3))
}

/// What a material adds to the registers: its colors, by their places in the file.
fn colors(system: &System, material: u32) -> Vec<[f32; 4]> {
    let at = system.memory.plain_read32(material + 0x30).unwrap_or(0) + 0x24;
    (0..11).map(|i| floats(system, at + i * 16).unwrap_or_default()).collect()
}

/// Source, mapping and matrix of each set of texture coordinates.
fn coordinates(system: &System, material: u32) -> Vec<(u32, u32, [f32; 12])> {
    let word = |address| system.memory.plain_read32(address).unwrap_or(0);
    let section = word(material + 0x38);
    let set = |i| section + 0x16C + i * 0x58;
    (0..word(section + 0x168).min(3)).map(|i| (word(set(i)), word(set(i) + 4), floats(system, set(i) + 0x28).unwrap_or_default())).collect()
}

fn flags(system: &System, material: u32) -> u32 {
    let word = |address| system.memory.plain_read32(address).unwrap_or(0);
    word(word(material + 0x2C) + 0x18)
}

/// What the game itself says of a model and its material, besides how to draw them. The material's kind is a part of the
/// key it is queued by, and chooses the order.
fn told(system: &System, model: u32, material: u32) -> Told {
    let word = |address: u32| system.memory.plain_read32(address);
    let name = |file: Option<u32>| Some(text(system, relative(system, file? + 0xC))).filter(|name| !name.is_empty());
    Told {
        model: name(word(model + 8)),
        material: name(word(material + 8)),
        class: match word(model) {
            Some(SKELETAL_MODEL) => Some(ModelClass::Skeletal),
            Some(PLAIN_MODEL) => Some(ModelClass::Plain),
            _ => None,
        },
        layer: word(material + 0x2C).and_then(|settings| Layer::from_number(word(settings + 0x20)? & 0xFF)),
    }
}

/// The same as a capture's reader makes of a material's event.
fn recover(system: &System, material: u32, expected: &BTreeMap<usize, Expected>) -> Result<Recovered, String> {
    let decoded = Material::decode(|register| expected.get(&register).map_or(0, |want| want.value));
    let colors = colors(system, material);
    let coordinates = coordinates(system, material).into_iter().map(|(source, mapping, matrix)| {
        let source = Usage::from_number(source + Usage::Uv0 as u32).ok_or(format!("texture coordinates {source}"))?;
        Ok::<_, String>(Coordinates { source, mapping: Mapping::from_number(mapping).ok_or(format!("mapping {mapping}"))?, matrix })
    });
    Ok(Recovered {
        material: decoded.map_err(|error| format!("{error:?}"))?,
        diffuse: colors[2],
        vertex_color: VertexColor::new(colors[1], flags(system, material)),
        coordinates: coordinates.collect::<Result<_, _>>()?,
    })
}

/// The first texture a draw reads. It may add one of the game's to that.
fn source(registers: &[u32]) -> Option<u32> {
    let units = [0x085, 0x095, 0x09D].into_iter().enumerate().filter(|(unit, _)| registers[0x080] >> unit & 1 != 0);
    units.map(|(_, register)| registers[register] << 3).next()
}

/// Whether `Resources::unowned` has a live feed do without a draw and reads none of its textures: it is neither sprites,
/// nor flat on a screen, nor a pass over a picture.
fn is_left_out(registers: &[u32], is_picture: impl Fn(u32) -> bool) -> bool {
    let size = screen(registers);
    registers[0x229] & 3 != 2 && size != SCREEN && size != BOTTOM && !source(registers).is_some_and(is_picture)
}

/// The size of the screen a draw is for, or of another picture. The port draws a menu's parts into parts of the screen.
pub fn screen(registers: &[u32]) -> [f32; 2] {
    match registers[0x11E] & 0x003F_F7FF {
        TOP_BUFFER => SCREEN,
        BOTTOM_BUFFER => BOTTOM,
        _ => viewport(registers),
    }
}

/// The size of the part of a picture a draw is for. Both are on their side.
pub fn viewport(registers: &[u32]) -> [f32; 2] {
    [half_float(registers[0x43]), half_float(registers[0x41])]
}

/// Which input register one of the GPU's attributes goes to. For a mesh it is the usage's number.
fn input_register(registers: &[u32], slot: u32) -> u32 {
    nibble(registers, 0x2BB, slot)
}

fn nibble(registers: &[u32], low: usize, slot: u32) -> u32 {
    ((u64::from(registers[low + 1]) << 32 | u64::from(registers[low])) >> (slot * 4) & 15) as u32
}

/// The vertex attributes that a draw's registers have the GPU fetch.
fn streams(registers: &[u32]) -> Result<Vec<Stream>, String> {
    let base = (registers[0x200] & 0x0FFF_FFFF) << 3;
    let mut found = Vec::new();
    for loader in 0..12 {
        let [offset, low, high] = [0, 1, 2].map(|i| registers[0x203 + loader * 3 + i]);
        let (stride, count) = (high >> 16 & 0xFF, high >> 28);
        let mut place = 0;
        for i in 0..count {
            let slot = ((u64::from(high & 0xFFFF) << 32 | u64::from(low)) >> (i * 4) & 15) as u32;
            if slot >= 12 {
                // one to four words that nothing reads
                place = u32::next_multiple_of(place, 4) + (slot - 11) * 4;
                continue;
            }
            let format = nibble(registers, 0x201, slot);
            let (kind, components) = (format & 3, (format >> 2) + 1);
            let size: u32 = [1, 1, 2, 4][kind as usize];
            place = u32::next_multiple_of(place, size);
            found.push(Stream { register: input_register(registers, slot), kind, components, start: base + offset + place, stride });
            place += size * components;
        }
    }
    Ok(found)
}

/// The first numbers of an attribute that has floats, or zeros if the draw does not have it.
fn floats_of<const N: usize>(system: &System, streams: &[Stream], register: u32, vertex: u32) -> Option<[f32; N]> {
    let Some(stream) = streams.iter().find(|stream| stream.register == register) else {
        return Some([0.0; N]);
    };
    if stream.kind != 3 || (stream.components as usize) < N {
        return None;
    }
    floats(system, physical(system, stream.start + vertex * stream.stride))
}

/// The points the round shadows are made of. Their centers are relative to the camera.
fn ground(system: &System, registers: &[u32]) -> Result<Vec<GroundPoint>, String> {
    let streams = streams(registers)?;
    let count = registers[0x228].min(MOST_VERTICES);
    let point = |vertex| {
        let lost = |register| format!("shadow {vertex} of {count} without its numbers {register}: {streams:?}");
        let center = floats_of(system, &streams, 0, vertex).ok_or_else(|| lost(0))?;
        let [x, y, z, size] = floats_of(system, &streams, 1, vertex).ok_or_else(|| lost(1))?;
        let [a, b, c, length] = floats_of(system, &streams, 2, vertex).ok_or_else(|| lost(2))?;
        let color = floats_of(system, &streams, 3, vertex).ok_or_else(|| lost(3))?;
        Ok(GroundPoint { center, normal: [x, y, z], axis: [a, b, c], size: [size, length], color })
    };
    (0..count).map(point).collect()
}

fn points_json(points: &[GroundPoint]) -> String {
    let one = |p: &GroundPoint| format!("{{\"center\":{:?},\"normal\":{:?},\"axis\":{:?},\"size\":{:?},\"length\":{:?},\"color\":{:?}}}", p.center, p.normal, p.axis, p.size[0], p.size[1], p.color);
    format!("[{}]", points.iter().map(one).collect::<Vec<_>>().join(","))
}

/// The three texture coordinates at the upper left, upper right, lower left and lower right, if the draw is a quad over a
/// whole picture of this size.
fn corners(system: &System, registers: &[u32], [width, height]: [f32; 2]) -> Option<[[[f32; 2]; 3]; 4]> {
    if registers[0x228] != 6 {
        return None;
    }
    let streams = streams(registers).ok()?;
    let mut found = [[[0.0; 2]; 3]; 4];
    for (vertex, (found, place)) in found.iter_mut().zip([[0.0, 0.0], [width, 0.0], [0.0, height], [width, height]]).enumerate() {
        let vertex = vertex as u32;
        if floats_of::<2>(system, &streams, 0, vertex)? != place {
            return None;
        }
        for (set, uv) in found.iter_mut().enumerate() {
            *uv = floats_of(system, &streams, set as u32 + 1, vertex)?;
        }
    }
    Some(found)
}

/// A shape: its vertex buffers at +38, its triangles at +2C and what to add to a position at +20.
impl ReadMesh {
    fn new(system: &System, shape: u32) -> Result<ReadMesh, String> {
        let reader = Reader::new(system);
        let mut index_streams = Vec::new();
        let mesh = read_mesh(&reader, shape, &mut index_streams)?;
        Ok(ReadMesh { mesh: (hash_mesh(&mesh), Rc::new(mesh)), index_streams, trail: reader.into_trail() })
    }
}

/// `relative`, for what is kept.
fn pointed(reader: &Reader<impl Guest>, address: u32) -> u32 {
    reader.word(address).filter(|&offset| offset != 0).map_or(0, |offset| address.wrapping_add(offset))
}

fn read_mesh(reader: &Reader<impl Guest>, shape: u32, index_streams: &mut Vec<u32>) -> Result<Mesh, String> {
    let word = |address| reader.word(address).ok_or(format!("unreadable {address:08X}"));
    let relative = |address| pointed(reader, address);
    let item = |list: u32, i: u32| relative(relative(list) + i * 4);
    if word(shape)? != 0x1000_0001 || word(shape + 4)? != u32::from_le_bytes(*b"SOBJ") {
        return Err(format!("no shape at {shape:08X}"));
    }
    let (mut stride, mut attributes, mut constants, mut vertices) = (0, Vec::new(), Vec::new(), None);
    for i in 0..word(shape + 0x38)?.min(16) {
        let buffer = item(shape + 0x3C, i);
        match word(buffer)? {
            0x4000_0002 if vertices.is_none() => {
                stride = word(buffer + 0x24)?;
                for i in 0..word(buffer + 0x28)?.min(12) {
                    let stream = item(buffer + 0x2C, i);
                    attributes.push(Attribute {
                        usage: usage(word(stream + 4)?)?,
                        component: component(word(stream + 0x24)?)?,
                        count: word(stream + 0x28)? as usize,
                        offset: word(stream + 0x30)? as usize,
                        scale: f32::from_bits(word(stream + 0x2C)?),
                    });
                }
                let size = word(buffer + 0x14)?;
                if stride == 0 || size / stride > MOST_VERTICES {
                    return Err(format!("{size} bytes of vertices"));
                }
                vertices = reader.bytes(loaded(reader, buffer + 0x1C, buffer + 0x18), size);
            }
            0x8000_0000 => {
                let mut value = [0.0; 4];
                let values = relative(buffer + 0x1C);
                for (i, value) in value.iter_mut().enumerate().take(word(buffer + 0x18)? as usize) {
                    *value = f32::from_bits(word(values + i as u32 * 4)?);
                }
                constants.push(Constant { usage: usage(word(buffer + 4)?)?, value });
            }
            kind => return Err(format!("vertex buffer {kind:08X}")),
        }
    }
    let mut submeshes = Vec::new();
    for i in 0..word(shape + 0x2C)?.min(64) {
        let set = item(shape + 0x30, i);
        let bones = relative(set + 4);
        let bones = (0..word(set)?.min(64)).map(|i| word(bones + i * 4)).collect::<Result<_, _>>()?;
        let skinning = match word(set + 8)? {
            0 => Skinning::Single,
            1 => Skinning::Rigid,
            2 => Skinning::Smooth,
            mode => return Err(format!("skinning {mode}")),
        };
        let list = item(set + 0x10, 0);
        let stream = item(list + 4, 0);
        // every shape loaded in Chapter 1 has one stream of visible triangles here
        if (word(set + 0xC)?, word(list)?, word(stream + 4)? & 0xFFFF) != (1, 1, 0x100) {
            return Err("more than one index stream".into());
        }
        let (kind, size, at) = (word(stream)?, word(stream + 8)?, loaded(reader, stream + 0x20, stream + 0xC));
        let data = reader.bytes(at, size.min(0x10_0000)).ok_or("unreadable indices")?;
        let indices = match kind {
            0x1401 => data.iter().map(|&index| u16::from(index)).collect(),
            0x1403 => data.as_chunks::<2>().0.iter().map(|&index| u16::from_le_bytes(index)).collect(),
            _ => return Err(format!("index format {kind:X}")),
        };
        index_streams.push(at);
        submeshes.push(Submesh { skinning, bones, indices });
    }
    let offset = [0x20, 0x24, 0x28].map(|at| reader.word(shape + at).map(f32::from_bits).filter(|value| value.is_finite()));
    let [Some(x), Some(y), Some(z)] = offset else { return Err("an offset that is not a number".into()) };
    let vertices = vertices.ok_or("no vertices")?;
    Mesh::new(stride as usize, attributes, constants, [x, y, z], vertices, submeshes).map_err(|error| format!("{error:?}"))
}

/// Where a buffer's bytes are: at its address if the game copied it to VRAM, else still in the file.
fn loaded(reader: &Reader<impl Guest>, address: u32, offset: u32) -> u32 {
    let copied = reader.word(address).unwrap_or(0);
    if copied != 0 { copied } else { pointed(reader, offset) }
}

fn usage(number: u32) -> Result<Usage, String> {
    Usage::from_number(number).ok_or(format!("usage {number}"))
}

/// the numbers OpenGL gives them
fn component(number: u32) -> Result<Component, String> {
    Ok(match number {
        0x1400 => Component::I8,
        0x1401 => Component::U8,
        0x1402 => Component::I16,
        0x1406 => Component::F32,
        _ => return Err(format!("component {number:X}")),
    })
}

/// What the commit at 008E48D0 makes of a material. Each part is behind its own pointer, to the file's record or to
/// the instance's copy.
fn expected(system: &System, material: u32) -> BTreeMap<usize, Expected> {
    let word = |address| system.memory.plain_read32(address).unwrap_or(0);
    let mut expected: BTreeMap<usize, Expected> = BTreeMap::new();
    let mut set = |register: usize, value: u32, bytes: u32| {
        let mask = (0..4).filter(|byte| bytes >> byte & 1 != 0).fold(0, |mask, byte| mask | 0xFF << (byte * 8));
        let slot = expected.entry(register).or_default();
        *slot = Expected { value: slot.value & !mask | value & mask, mask: slot.mask | mask };
    };
    let mut commands = |start: u32, size: u32| {
        walk(start, start.saturating_add(size), |at| system.memory.plain_read32(at), |_| None, |register, value, bytes, _| set(register, value, bytes));
    };
    let [colors, raster, coordinates, textures, light, combiners, alpha, operation] = [0x30, 0x34, 0x38, 0x3C, 0x40, 0x48, 0x4C, 0x50].map(|at| word(material + at));
    let settings = word(word(material + 0x2C) + 0x18);

    commands(raster + 0x110, 8);
    let mut units = 0;
    for unit in 0..3 {
        let mapper = relative(system, textures + 0x274 + unit * 4);
        if mapper != 0 {
            units |= 1 << unit;
            commands(mapper + 0x10, word(mapper + 0x48).min(0x100));
        }
    }
    let stages = relative(system, combiners + 0x288);
    for stage in 0..6 {
        commands(stages + 0x30 + stage * 0x1C, 24);
    }
    commands(stages + 0xDC, 24);
    commands(relative(system, alpha + 0x288) + 0xD4, 8);
    commands(operation + 0x11C, 16);
    commands(operation + 0x140, 24);
    commands(operation + 0x158, 16);

    set(0x080, units | 0x1_0000, 0b0101);
    let uses = [0, 0x2000, 0x2100, 0x2200][word(coordinates + 0x1C) as usize & 3];
    set(0x080, uses | 0x1000, 0b1010);
    // the stages' constants are chosen from the material's colors
    for (stage, register) in [0x0C3, 0x0CB, 0x0D3, 0x0DB, 0x0F3, 0x0FB].into_iter().enumerate() {
        let choice = word(stages + 0x2C + stage as u32 * 0x1C) & 0xFF;
        let at = match choice {
            1..=5 => 0xC4 + choice * 4,
            6..=10 => 0xB0 + (choice - 6) * 4,
            _ => 0xC4,
        };
        set(register, word(colors + 0x24 + at), 0b1111);
    }
    let depth_write = word(operation + 0x118) >> 1 & 1;
    set(0x107, word(COLOR_MASK) << 8 | depth_write << 12, 0b0010);
    if settings & 1 != 0 {
        let light = relative(system, light + 0x288) + 0x10;
        for (register, value, bytes) in lighting([0, 4, 8, 12, 16, 20].map(|at| word(light + at))) {
            set(register, value, bytes);
        }
    }
    expected
}

/// 1C3 and 1C4 as 008E4E08 packs them, from flags, layer, fresnel, bump texture, bump mode and whether bumps are renormalized
fn lighting([flags, layer, fresnel, texture, mode, renormalize]: [u32; 6]) -> [(usize, u32, u32); 2] {
    let (layer, fresnel, texture, mode) = (layer & 0xFF, fresnel & 0xFF, texture & 0xFF, mode & 0xFF);
    let off = |bit: u32| u32::from(flags & bit == 0);
    let plain = u32::from(renormalize & 0xFF != 0 || mode == 0);
    let first = fresnel << 2 | layer << 4 | texture << 22 | (flags & 1) << 27 | mode << 28 | (plain ^ 1) << 30 | 1 << 31 | 1 << 10;
    let tables = if off(32) != 0 { 7 } else { 0 };
    let second = off(2) << 16 | off(4) << 17 | 1 << 18 | u32::from(fresnel == 0) << 19 | tables << 20;
    [(0x1C3, first, 0b1111), (0x1C4, second, 0b0100)]
}

/// Three words hold four 24-bit floats, the last component first.
fn unpack([first, second, third]: [u32; 3]) -> [f32; 4] {
    let float = |value: u32| {
        let value = value & 0xFF_FFFF;
        if value & 0x7F_FFFF == 0 {
            return 0.0;
        }
        f32::from_bits((value >> 23) << 31 | ((value >> 16 & 0x7F) + 64) << 23 | (value & 0xFFFF) << 7)
    };
    [third, second << 8 | third >> 24, first << 16 | second >> 16, first >> 8].map(float)
}

fn hash_mesh(mesh: &Mesh) -> u64 {
    let mut bytes = format!("{:?}{:?}{:?}{}", mesh.attributes(), mesh.constants(), mesh.offset(), mesh.stride()).into_bytes();
    bytes.extend(mesh.vertices());
    for submesh in mesh.submeshes() {
        bytes.extend(format!("{:?}{:?}", submesh.skinning, submesh.bones).bytes());
        bytes.extend(submesh.indices.iter().flat_map(|index| index.to_le_bytes()));
    }
    hash(&bytes)
}

/// FNV-1a, the same in every run
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3))
}

/// The registers a list's own commands write, by the bits they set.
pub fn note(wrote: &mut BTreeMap<usize, u32>, register: usize, bytes: u32) {
    let mut mask = [0u32; 1];
    write_register(&mut mask, 0, u32::MAX, bytes);
    *wrote.entry(register).or_default() |= mask[0];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_of_a_scene_if_anything_on_it_is() {
        let [caption, scene, glow]: [u32; 3] = [0x181A_8000, 0x1808_0000, 0x1820_0000];
        let mut data = Resources::live(Live::new());
        let draw = |data: &mut Resources, target: u32, reads: Option<u32>, dimensions: u32| {
            let mut registers = [0; 0x300];
            (registers[0x11D], registers[0x11E]) = (target >> 3, dimensions);
            (registers[0x080], registers[0x085]) = (reads.map_or(0, |_| 1), reads.unwrap_or(0) >> 3);
            data.tell_apart(&registers);
            data.list_done(&BTreeSet::from([target]));
        };
        let small = 0x01_F080;
        draw(&mut data, caption, Some(0x2780_2100), small);
        draw(&mut data, scene, None, TOP_BUFFER);
        draw(&mut data, glow, Some(scene), small);
        assert_eq!([caption, scene, glow].map(|image| data.is_of_scene(image)), [false, true, true]);
        // the same memory serves for both one after the other
        draw(&mut data, caption, Some(glow), small);
        assert!(data.is_of_scene(caption));
        draw(&mut data, caption, None, small);
        assert!(!data.is_of_scene(caption));
        // what was never drawn is the game's own
        assert!(!data.is_of_scene(0x2780_2100));
    }

    #[test]
    fn table_keys_follow_partial_writes_wrap_and_feed_retirement() {
        let mut data = Resources::live(Live::new());
        let mut registers = [0; 0x300];
        registers[0x1C5] = 0x100;
        data.register(&registers, 0x1C5);
        for word in 0..255 {
            registers[0x1C8] = word;
            data.register(&registers, 0x1C8);
        }
        assert_eq!(data.describe_table(1), None);
        registers[0x1C8] = 255;
        data.register(&registers, 0x1C8);
        let first = data.describe_table(1).unwrap();
        for _ in 0..128 {
            data.register(&registers, 0x0E8);
        }
        let fog = data.describe_fog().unwrap();
        // Both cursors wrapped. Identical writes leave the cached keys intact.
        registers[0x1C8] = 0;
        data.register(&registers, 0x1C8);
        data.register(&registers, 0x0E8);
        assert_eq!(data.table_keys[1], Some(first));
        assert_eq!(data.fog_key, Some(fog));
        registers[0x1C8] = 7;
        data.register(&registers, 0x1C8);
        assert_eq!(data.table_keys[1], None);
        assert_eq!(data.fog_key, Some(fog));
        registers[0x0E8] = 1;
        data.register(&registers, 0x0E8);
        assert_eq!(data.fog_key, None);
        let changed = data.describe_table(1).unwrap();
        let changed_fog = data.describe_fog().unwrap();
        assert_ne!(first, changed);
        assert_ne!(fog, changed_fog);
        data.live.as_mut().unwrap().feed.restart();
        assert_eq!(data.resident_key(Some(changed)), None);
        assert_eq!(data.describe_table(1), Some(changed));
        assert_eq!(data.describe_fog(), Some(changed_fog));
        assert!(data.live.as_ref().unwrap().feed.has_table(changed));
        assert!(data.live.as_ref().unwrap().feed.has_table(changed_fog));
    }

    #[test]
    fn a_picture_without_meshes_waits_for_the_end_of_the_frame() {
        const PICTURE: u32 = 0x1808_0000;
        let quad = kiu_engine::overlay::ScreenQuad {
            corners: [[0.0, 0.0], [400.0, 0.0], [0.0, 240.0], [400.0, 240.0]],
            uvs: [[0.0; 2]; 4],
            colors: [[1.0; 4]; 4],
        };
        // nothing but the color, over what was there
        let state = [(0x100, 0x100), (0x101, 0x0101 << 16), (0x107, 0xF00)];
        let state = Registers(state.into_iter().collect());
        let mut data = Resources::live(Live::new());
        let flat = Flat { quads: Ok(vec![quad]), texture: None, clip: None, letters: false, composed: None, state };
        data.live.as_mut().unwrap().overlay(1, PICTURE, flat);
        // the movie's list draws both Eyes, and the menu over it comes in the next one
        data.list_done(&BTreeSet::from([0x1800_0000, PICTURE]));
        assert!(data.live.as_mut().unwrap().take().is_none());
        data.frame_done();
        assert!(data.live.as_mut().unwrap().take().unwrap().is_ok());
        data.frame_done();
        assert!(data.live.as_mut().unwrap().take().is_none());
    }

    #[test]
    fn four_floats_share_three_words() {
        // 1.0 is 3F0000 and -2.0 is C00000 in 24 bits
        let (one, minus_two) = (0x3F_0000u32, 0xC0_0000u32);
        let packed = [one << 8 | minus_two >> 16, minus_two << 16, one];
        assert_eq!(unpack(packed), [1.0, 0.0, -2.0, 1.0]);
    }

    #[test]
    fn only_a_pass_over_an_unknown_picture_is_left_out() {
        const PICTURE: u32 = 0x1808_0000;
        let half = |value: f32| {
            let bits = (value / 2.0).to_bits();
            ((bits >> 23) - 64) << 16 | (bits & 0x7F_FFFF) >> 7
        };
        let draw = |[width, height]: [f32; 2], texture: u32| {
            let mut registers = vec![0; 0x300];
            (registers[0x043], registers[0x041]) = (half(width), half(height));
            (registers[0x080], registers[0x085]) = (1, texture >> 3);
            registers
        };
        let is_left_out = |registers: &[u32]| super::is_left_out(registers, |source| source == PICTURE);
        let bloom = draw([256.0, 128.0], 0x1800_0000);
        assert_eq!(viewport(&bloom), [256.0, 128.0]);
        assert!(is_left_out(&bloom));
        assert!(!is_left_out(&draw([256.0, 128.0], PICTURE)));
        assert!(!is_left_out(&draw(SCREEN, 0x1800_0000)));
        assert!(!is_left_out(&draw(BOTTOM, 0x1800_0000)));
        let mut sprites = bloom;
        sprites[0x229] = 2;
        assert!(!is_left_out(&sprites));
    }

    #[test]
    fn written_bits_add_up() {
        let mut wrote = BTreeMap::new();
        note(&mut wrote, 0x107, 0b0001);
        note(&mut wrote, 0x107, 0b0010);
        note(&mut wrote, 0x40, 0b1111);
        assert_eq!(wrote, BTreeMap::from([(0x40, u32::MAX), (0x107, 0xFFFF)]));
    }

    #[test]
    fn lighting_without_tables_turns_them_off() {
        let [(_, first, _), (_, second, _)] = lighting([0; 6]);
        assert_eq!(first, 0x8000_0400);
        assert_eq!(second, 0x007F_0000);
        let [(_, first, _), (_, second, _)] = lighting([0x27, 2, 1, 1, 1, 0]);
        assert_eq!(first, 0x8000_0400 | 1 << 2 | 2 << 4 | 1 << 22 | 1 << 27 | 1 << 28 | 1 << 30);
        assert_eq!(second, 0x0004_0000);
    }
}
