//! Hands what the probe reads to kiu-adapter's feed, which makes a scene of each picture the running game draws.
//! docs/reconstruction/r5-live.md explains it.
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use kiu_adapter::effects::{EffectEvent, FacingEvent, FilterEvent, FlareEvent, FlareSpriteEvent, GroundEvent, OverlayEvent, PointEvent, ScreenQuadEvent, SpriteEvent, StripEvent, StripPointEvent};
use kiu_adapter::environment::{self, EnvironmentEvent, Hex, Registers};
use kiu_adapter::feed::{Camera, Feed, MeshDraw, Recovered};
use kiu_engine::geometry::TextureKey;
use kiu_engine::identity::Eye;
use kiu_engine::material::{Stencil, Texture};
use kiu_engine::mesh::Mesh;
use kiu_engine::overlay::{BOTTOM, SCREEN, ScreenQuad};
use kiu_engine::scene::{GpuFenceToken, SceneSnapshot};
use kiu_engine::sprite::Facing;
use kiu_engine::surface::{Override, Told};
use kiu_engine::ui::Composition;
use kiu_engine::Battle;
use zakuro_core::FrameOutcome;
use zakuro_core::aim_mouse::debug_tool::{self, Stage};
use zakuro_core::services::hid::InputState;
use zakuro_gpu::pack::Material;

use super::System;
use super::compose::Composer;
use super::kept::Kept;
use super::owners::{self, Owners};
use super::watch::{Part, enter};
use super::resources::{Flat, GroundPoint, Resources, Texels, screen};
use super::sprites::Shapes;

/// What the owners probe knows of a mesh's draw.
pub struct MeshOwner {
    pub recorded: u64,
    pub eye: &'static str,
    pub submesh: i32,
    pub model: (u32, u32),
    pub asset: u32,
    pub pass: u32,
    pub material: u32,
    pub world: Option<[f32; 12]>,
    pub offset: Option<[f32; 3]>,
    pub palette: Rc<Vec<[f32; 12]>>,
}

/// Which texture a register set names. Its bytes may be other ones in each list.
type Named = (u32, u32, u32, u32, u8);

/// Observes read-only game stage & health state to detect Air <-> Land transitions
/// and loading-screen boundaries without guessing from elapsed frame counts.
#[derive(Default, Debug, Clone, Copy)]
struct StageObserver {
    stage: Option<Stage>,
    in_battle: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageChange {
    None,
    BattleTransition(Battle),
    SceneCut,
}

impl StageObserver {
    fn battle_of(stage: Stage) -> Battle {
        if stage.part == 0 {
            Battle::Air
        } else {
            Battle::Land
        }
    }

    fn update(&mut self, stage: Option<Stage>, in_battle: bool) -> StageChange {
        let prev_stage = self.stage;
        let prev_in_battle = self.in_battle;
        self.stage = stage;
        self.in_battle = Some(in_battle);

        let (Some(prev), Some(curr)) = (prev_stage, stage) else {
            if let Some(curr) = stage {
                return StageChange::BattleTransition(Self::battle_of(curr));
            }
            return StageChange::None;
        };

        let prev_battle = Self::battle_of(prev);
        let curr_battle = Self::battle_of(curr);
        if curr_battle != prev_battle || curr.chapter != prev.chapter {
            return StageChange::BattleTransition(curr_battle);
        }

        // Entering a loading screen (health disappears) or landing in a new area/sub-area
        // after a loading screen breaks scene/camera history cleanly.
        let entered_loading = prev_in_battle == Some(true) && !in_battle;
        let exited_loading = prev_in_battle == Some(false) && in_battle;
        let area_changed = curr.area != prev.area || curr.sub != prev.sub;
        if entered_loading || (exited_loading && area_changed) {
            return StageChange::SceneCut;
        }
        StageChange::None
    }
}

/// the image of a texture unit that is on without one. No content hashes to it but by a miracle.
const NOTHING: TextureKey = TextureKey(u64::MAX - 1);

/// The longest side of a picture that replaces a texture.
const LARGEST: u32 = 4096;
/// Textures whose replacements are known at a time.
const MOST_STAND_INS: usize = 4096;

/// What the player's packs have for a texture. Asking them costs a hash of all its bytes.
struct StandIn {
    picture: Option<Arc<Material>>,
    reflectivity: Option<f32>,
}

impl StandIn {
    fn find(system: &System, texture: &Texture, texels: &Texels) -> StandIn {
        let format = zakuro_gpu::texture::TextureFormat::from_raw(u32::from(texture.format));
        let (width, height, bytes) = (texture.width, texture.height, texels.bytes());
        let address = gpu_linear_address(system.kernel.linear_base, texture.address);
        // the game's own smaller sizes would not go with a picture's
        let is_plain = texels.faces == 1 && texture.levels() == 1;
        StandIn {
            picture: is_plain.then(|| system.gpu.replacement(address, format, width, height, bytes)).flatten(),
            reflectivity: (texels.faces == 1).then(|| system.gpu.pack_reflectivity(format, width, height, bytes)).flatten(),
        }
    }
}

/// Has the feed keep a material's picture in place of the texture of this key and size, and gives the picture's key.
/// None while it is still being read from a file.
fn stand_in(feed: &mut Feed, native: TextureKey, material: &Arc<Material>, size: [u32; 2]) -> Option<TextureKey> {
    let key = TextureKey(native.0 ^ material.hash());
    let make = || {
        let picture = material.picture(LARGEST)?;
        material.release();
        let times = (picture.width / size[0]).min(picture.height / size[1]);
        let levels = (times.max(1).ilog2() as usize + 1).min(picture.levels.len());
        Some(([picture.width, picture.height], levels, flip_picture_levels(&picture, levels)))
    };
    feed.stand_in(key, make).then_some(key)
}

pub struct Live {
    pub feed: Feed,
    /// what the renderer drew last, set before the game runs on
    pub fence: GpuFenceToken,
    done: Option<Result<SceneSnapshot, String>>,
    /// the bottom screen's
    done_below: Option<Result<SceneSnapshot, String>>,
    /// The first frame's lists were recorded before anything was observed, so
    /// nobody knows the models in them. Its pictures may be missing then.
    is_first: bool,
    /// the textures the current list read already
    seen: HashMap<Named, Option<u64>>,
    /// their bytes, to know them again in later lists
    texels: Kept<Named, Texels>,
    /// what replaces textures by what they are and have, as long as this number of the emulator's is the same
    stand_ins: (u64, HashMap<(Named, u64), StandIn>),
    /// what stands in for a texture by its key, with its size, while that is still being read from a file
    late: HashMap<TextureKey, (Arc<Material>, [u32; 2])>,
    /// the images that the game draws itself
    pub composer: Composer,
    stage: StageObserver,
    /// observed Air <-> Land transitions and loading-screen cuts
    pub transitions: u32,
    pub cuts: u32,
}

/// A finished picture or why there is none, or neither if that is the first frame's.
fn known<E: ToString>(made: Result<SceneSnapshot, E>, is_first: bool) -> Option<Result<SceneSnapshot, String>> {
    match made {
        Err(_) if is_first => None,
        made => Some(made.map_err(|error| error.to_string())),
    }
}

impl Default for Live {
    fn default() -> Live {
        Live::new()
    }
}

impl Live {
    pub fn new() -> Live {
        Live {
            feed: Feed::new(Eye::Left),
            fence: GpuFenceToken(0),
            done: None,
            done_below: None,
            is_first: true,
            seen: HashMap::new(),
            texels: Kept::default(),
            stand_ins: Default::default(),
            late: HashMap::new(),
            composer: Composer::default(),
            stage: StageObserver::default(),
            transitions: 0,
            cuts: 0,
        }
    }

    pub fn restart(mut self) -> Live {
        // Retire the previous generation explicitly at the last completed/in-flight fence
        // so the renderer reclaims old GPU meshes, textures, and descriptors immediately.
        self.feed.restart_at(self.fence);
        self.feed.overrides = Default::default();
        Live {
            done: None,
            done_below: None,
            is_first: true,
            seen: HashMap::new(),
            texels: Kept::default(),
            composer: Composer::default(),
            stage: StageObserver::default(),
            ..self
        }
    }

    /// Reads the game's stage and player-health presence (read-only) to detect
    /// Air <-> Land transitions and loading-screen boundaries automatically.
    pub fn observe_stage(&mut self, system: &mut System) {
        let info = debug_tool::live(system);
        let retire_fence = GpuFenceToken(self.fence.0.saturating_add(1));
        match self.stage.update(info.stage, info.health.is_some()) {
            StageChange::None => {}
            StageChange::BattleTransition(battle) => {
                if self.feed.sync_battle(battle, retire_fence) {
                    self.transitions += 1;
                    self.done = None;
                    self.done_below = None;
                    self.texels = Kept::default();
                    self.composer = Composer::default();
                    self.seen.clear();
                }
            }
            StageChange::SceneCut => {
                self.feed.scene_cut(retire_fence);
                self.cuts += 1;
                self.composer = Composer::default();
                self.done = None;
                self.done_below = None;
                self.texels = Kept::default();
                self.seen.clear();
            }
        }
    }

    /// The newest picture that was finished since the last call.
    pub fn take(&mut self) -> Option<Result<SceneSnapshot, String>> {
        self.done.take()
    }

    pub fn finish(&mut self) -> bool {
        let _within = enter(Part::Adapter);
        if self.feed.is_below() {
            return self.finish_below();
        }
        let made = self.feed.finish(self.fence);
        self.feed.is_menu = false;
        let finished = made.is_some();
        if let Some(made) = made {
            self.done = known(made, self.is_first);
            self.texels.picture_done();
        }
        finished
    }

    /// The same for the bottom screen.
    pub fn take_below(&mut self) -> Option<Result<SceneSnapshot, String>> {
        self.done_below.take()
    }

    pub fn finish_bottom(&mut self) {
        let _within = enter(Part::Adapter);
        self.feed.turn();
        self.finish_below();
        self.feed.turn();
    }

    fn finish_below(&mut self) -> bool {
        let made = self.feed.finish(self.fence);
        let finished = made.is_some();
        if let Some(made) = made {
            self.done_below = known(made, self.is_first);
        }
        finished
    }

    /// The frames from here on were recorded under observation.
    pub fn first_done(&mut self) {
        self.is_first = false;
    }

    pub fn list_done(&mut self) {
        self.seen.clear();
    }

    pub fn fail(&mut self, reason: impl ToString) {
        self.feed.fail(reason);
    }

    /// A draw nothing here can make sense of. Only the picture shown counts.
    pub fn unknown(&mut self, target: u32, what: impl FnOnce() -> String) {
        if self.feed.is_picture(target) {
            self.feed.fail(what());
        } else {
            self.feed.fail_top(target, what);
        }
    }

    pub fn table(&mut self, key: u64, words: &[u32]) {
        let _within = enter(Part::Adapter);
        if !self.feed.has_table(key) {
            self.feed.table(key, words);
        }
    }

    /// How the game drew the image that these quads read, if that is known.
    pub fn composed(&mut self, system: &System, frame: u64, texture: &Texture, quads: &[ScreenQuad]) -> Option<Arc<Composition>> {
        if !self.composer.has(texture.address) || texture.format != 0 || texture.levels() != 1 {
            return None;
        }
        let base = TextureKey(self.texture(system, texture)?);
        let Live { composer, feed, late, .. } = self;
        late.retain(|&native, (material, size)| {
            if !composer.reads(native) {
                return true;
            }
            let picture = stand_in(feed, native, material, *size);
            picture.inspect(|&picture| composer.replace(native, picture)).is_none()
        });
        composer.read(texture.address, [texture.width, texture.height], frame, base, quads, |key| feed.keep(key))
    }

    /// Only the paired foreground and shadow reading the active narration
    /// rectangle switch to the outline image. Other atlas users stay intact.
    pub fn narration(&mut self, system: &System, texture: &Texture, batch: &mut [ScreenQuad]) -> Option<u64> {
        if (texture.width, texture.height, texture.format) != (512, 128, 0) {
            return None;
        }
        let [shadow, face] = batch else { return None };
        if shadow.uvs != face.uvs {
            return None;
        }
        let line = narration(system, face.uvs)?;
        let key = self.feed.overlay_image(TextureKey(line.key()), || line.picture())?;
        for quad in batch {
            quad.uvs = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
        }
        Some(key)
    }

    pub fn texture(&mut self, system: &System, texture: &Texture) -> Option<u64> {
        let named = (texture.address, texture.width, texture.height, texture.levels(), texture.format);
        if let Some(&key) = self.seen.get(&named) {
            return key;
        }
        if texture.width == 0 || texture.height == 0 {
            // the unit is on without a texture, which the emulator takes for a transparent one
            self.seen.insert(named, Some(NOTHING.0));
            self.feed.image(texture, NOTHING, || environment::texture(NOTHING, [1, 1], [1, 1], &[0; 4]));
            return Some(NOTHING.0);
        }
        let within = enter(Part::Textures);
        let texels = self.texels.get(&named, |texels| texels.is_same(system, texture), || Texels::read(system, texture));
        drop(within);
        let Some(texels) = texels else {
            self.seen.insert(named, None);
            return None;
        };
        if self.stand_ins.0 != system.gpu.replacements() || self.stand_ins.1.len() > MOST_STAND_INS {
            self.stand_ins = (system.gpu.replacements(), HashMap::new());
            self.late.clear();
        }
        let found = self.stand_ins.1.entry((named, texels.key)).or_insert_with(|| StandIn::find(system, texture, texels));
        // one that is still being read from a file comes in a later list
        let native = TextureKey(texels.key);
        let size = [texture.width, texture.height];
        let picture = found.picture.as_ref().and_then(|material| {
            let picture = stand_in(&mut self.feed, native, material, size);
            match picture {
                None => self.late.insert(native, (material.clone(), size)),
                Some(_) => self.late.remove(&native),
            };
            picture
        });
        let key = picture.unwrap_or(native);
        if texels.faces == 1 {
            // none takes back what a pack said that is off by now
            let reflectivity = found.reflectivity;
            self.feed.overrides.set_texture(key, Override { reflectivity, ..Override::default() });
        }
        self.seen.insert(named, Some(key.0));
        let _within = enter(Part::Adapter);
        self.feed.image(texture, key, || {
            let counts = [texels.faces, texture.levels() as usize];
            environment::texture(key, [texture.width, texture.height], counts, &texels.pixels(texture))
        });
        Some(key.0)
    }

    pub fn mesh(&mut self, owner: MeshOwner, mesh: (u64, Rc<Mesh>), (recovered, told): (Rc<Recovered>, Rc<Told>), environment: EnvironmentEvent, (camera, clip): (Camera, Option<[f32; 4]>), registers: &[u32]) {
        let target = registers[0x11D] << 3;
        let eye = match owner.eye {
            "left" => Eye::Left,
            "right" => return,
            // menus do not say which. They draw the left Eye's first, and the bottom screen has only one.
            _ if ![SCREEN, BOTTOM].contains(&screen(registers)) => return self.fail("a mesh on neither screen"),
            _ if self.feed.target().is_some_and(|known| known != target) => return,
            _ => Eye::Left,
        };
        if registers[0x229] & 3 == 2 {
            return self.unknown(target, || "a mesh with a geometry shader".into());
        }
        // the end of the last picture was not seen
        let known = self.feed.tick().filter(|_| self.feed.is_menu);
        if known.is_none() && self.feed.tick().is_some_and(|tick| tick != owner.recorded) {
            self.finish();
        }
        if !self.feed.is_below() && self.feed.tick().is_none() {
            self.feed.is_menu = owner.eye.is_empty();
        }
        let (Some(world), Some(offset), Ok(submesh)) = (owner.world, owner.offset, usize::try_from(owner.submesh)) else {
            return self.fail("a mesh without its place");
        };
        let _within = enter(Part::Adapter);
        self.feed.mesh(MeshDraw {
            // a menu may draw what it recorded before
            tick: known.unwrap_or(owner.recorded),
            eye,
            target,
            model: owner.model,
            asset: owner.asset,
            pass: owner.pass,
            mesh,
            submesh,
            material: (owner.material, recovered),
            told,
            world,
            offset,
            palette: owner.palette,
            writes_color: registers[0x107] >> 8 & 0xF != 0,
            stencil: Stencil::decode(|register| registers[register]),
            environment,
            camera,
            clip,
        });
    }

    pub fn ground(&mut self, target: u32, points: Result<Vec<GroundPoint>, String>, environment: Result<EnvironmentEvent, String>, state: Registers) {
        if !self.feed.is_picture(target) {
            return self.feed.fail_top(target, || "shadows without a scene".into());
        }
        let environment = match environment {
            Ok(environment) => environment,
            Err(error) => return self.fail(error),
        };
        let _within = enter(Part::Adapter);
        let point = |p: GroundPoint| PointEvent { center: p.center, normal: p.normal, axis: p.axis, size: p.size[0], length: Some(p.size[1]), color: p.color };
        let points = match points {
            Ok(points) => Some(points.into_iter().map(point).collect()),
            Err(error) => return self.fail(error),
        };
        self.feed.ground(GroundEvent { target: hex(target), points, environment, state });
    }

    pub fn effect(&mut self, target: u32, shapes: Result<Shapes, String>, environment: Result<EnvironmentEvent, String>, state: Registers) {
        if !self.feed.is_picture(target) {
            return self.feed.fail_top(target, || "an effect without a scene".into());
        }
        let environment = match environment {
            Ok(environment) => environment,
            Err(error) => return self.fail(error),
        };
        let _within = enter(Part::Adapter);
        let mut event = EffectEvent { target: hex(target), sprites: None, strips: None, flare: None, error: None, environment, state };
        match shapes {
            Ok(Shapes::Sprites(sprites)) => {
                let sprite = |s: kiu_engine::sprite::Sprite| SpriteEvent {
                    center: s.center,
                    facing: match s.facing {
                        Facing::Camera => FacingEvent::Camera,
                        Facing::Axis { axis, space } => FacingEvent::Axis { axis, space },
                        Facing::Plane(sides) => FacingEvent::Plane(sides),
                    },
                    turn: s.turn,
                    corners: s.corners,
                    uvs: s.uvs,
                    color: s.color,
                };
                event.sprites = Some(sprites.into_iter().map(sprite).collect());
            }
            Ok(Shapes::Strips(strips)) => {
                let point = |p: kiu_engine::sprite::StripPoint| StripPointEvent { sides: p.sides, uvs: p.uvs, color: p.color };
                event.strips = Some(strips.into_iter().map(|s| StripEvent { fade: s.fade, points: s.points.into_iter().map(point).collect() }).collect());
            }
            Ok(Shapes::Flare(toward, sprites)) => {
                let sprites = sprites.iter().map(|s| FlareSpriteEvent { along: s.along, size: s.size, uvs: s.uvs }).collect();
                event.flare = Some(FlareEvent { toward, sprites });
            }
            Err(error) => event.error = Some(error),
        }
        self.feed.effect(event);
    }

    pub fn filter(&mut self, frame: u64, target: u32, size: [f32; 2], corners: [[[f32; 2]; 3]; 4], state: Registers) {
        let _within = enter(Part::Adapter);
        self.feed.filter_pass(FilterEvent { frame, target: hex(target), size, corners, state });
    }

    pub fn overlay(&mut self, frame: u64, target: u32, flat: Flat) {
        let _within = enter(Part::Adapter);
        let event = overlay_event(frame, target, flat);
        if self.feed.is_picture(target) {
            self.feed.overlay(event);
        } else {
            self.feed.top(event);
        }
    }

    pub fn bottom(&mut self, frame: u64, target: u32, flat: Flat) {
        let _within = enter(Part::Adapter);
        self.feed.bottom(overlay_event(frame, target, flat));
    }
}

/// Only replace a complete active message. A stale context, another area of
/// the same atlas or a control sequence must keep the game's own pixels.
fn narration(system: &System, uv: [[f32; 2]; 4]) -> Option<zakuro_core::aim_mouse::Narration> {
    let at = zakuro_core::aim_mouse::narration_message(system)?;
    let head = super::kept::bytes(system, at, 0x34)?;
    let word = |i| u32::from_le_bytes(head[i..i + 4].try_into().unwrap());
    let value = |i| f32::from_bits(word(i));
    let (ptr, count) = (word(4), word(8));
    if head[0] == 0 || ptr == 0 || !(1..=256).contains(&count) {
        return None;
    }
    let (left, top, right, bottom) = (value(0x24), value(0x28), value(0x2c), value(0x30));
    if uv != [[left, top], [right, top], [left, bottom], [right, bottom]] {
        return None;
    }
    let (width, height) = (value(0x1c), value(0x20));
    // The atlas dimensions are fixed, but the VRAM address can change.
    if ((right - left) * 512.0 - width).abs() > 0.01 || ((top - bottom) * 128.0 - height).abs() > 0.01 {
        return None;
    }
    let data = super::kept::bytes(system, ptr, count * 2)?;
    zakuro_core::aim_mouse::Narration::decode(&data, width, height)
}

fn overlay_event(frame: u64, target: u32, Flat { quads, texture, clip, letters, composed, state }: Flat) -> OverlayEvent {
    let quad = |q: ScreenQuad| ScreenQuadEvent { corners: q.corners, uvs: q.uvs, colors: q.colors };
    let (quads, error) = match quads {
        Ok(quads) => (Some(quads.into_iter().map(quad).collect()), None),
        Err(error) => (None, Some(error)),
    };
    OverlayEvent { frame, target: hex(target), quads, error, texture: texture.map(Hex), clip, letters, composed, state }
}

/// Has the probe feed a live scene, if it does not yet.
pub fn begin(system: &mut System, probe: &mut Owners) -> Result<(), String> {
    if !probe.resources.as_ref().is_some_and(|resources| resources.live.is_some()) {
        owners::check(system)?;
        *probe = Owners::default();
        probe.resources = Some(Resources::live(Live::new()));
    }
    probe.begin(system);
    Ok(())
}

/// Runs the game for a refresh of its screens and gives the picture it finished, if any.
pub fn refresh(system: &mut System, probe: &mut Owners, input: InputState, frame: &mut u64) -> Result<Option<Result<SceneSnapshot, String>>, String> {
    system.set_input(input);
    let outcome = system.run_frame_with_hooks(|system| probe.observe(system, *frame));
    *frame += 1;
    if outcome != FrameOutcome::Completed {
        return Err(format!("the game stopped: {outcome:?}"));
    }
    probe.end(system);
    if let Some(live) = live(probe) {
        live.observe_stage(system);
        return Ok(live.take());
    }
    Ok(None)
}

pub fn live(probe: &mut Owners) -> Option<&mut Live> {
    probe.resources.as_mut()?.live.as_mut()
}

fn hex(value: u32) -> Hex {
    Hex(u64::from(value))
}

/// Translates a PICA200 physical texture address to the guest linear/VRAM address
/// expected by `zakuro_gpu::TextureCache` and `shared_font::outline_sheets`.
fn gpu_linear_address(linear_base: u32, paddr: u32) -> u32 {
    const FCRAM_PADDR: u32 = 0x2000_0000;
    const VRAM_PADDR: u32 = 0x1800_0000;
    const VRAM_VADDR: u32 = 0x1F00_0000;
    const VRAM_SIZE: u32 = 0x0060_0000;
    if paddr >= FCRAM_PADDR {
        linear_base.wrapping_add(paddr - FCRAM_PADDR)
    } else if (VRAM_PADDR..VRAM_PADDR + VRAM_SIZE).contains(&paddr) {
        VRAM_VADDR + (paddr - VRAM_PADDR)
    } else {
        paddr
    }
}

/// Converts the first `levels` of a top-down `zakuro_gpu::pack::Picture` into
/// bottom-up RGBA8 bytes, matching `Texels::pixels`.
fn flip_picture_levels(picture: &zakuro_gpu::pack::Picture, levels: usize) -> Vec<u8> {
    let total: usize = picture.levels[..levels]
        .iter()
        .map(|level| level.width as usize * level.height as usize * 4)
        .sum();
    let mut out = Vec::with_capacity(total);
    for level in &picture.levels[..levels] {
        let row_bytes = level.width as usize * 4;
        let bytes = row_bytes * level.height as usize;
        let slice = &picture.texels[level.offset..level.offset + bytes];
        for row in slice.chunks_exact(row_bytes).rev() {
            out.extend_from_slice(row);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_linear_address_matches_fcram_and_vram_mappings() {
        assert_eq!(gpu_linear_address(0x1400_0000, 0x2123_4000), 0x1523_4000);
        assert_eq!(gpu_linear_address(0x3000_0000, 0x2123_4000), 0x3123_4000);
        assert_eq!(gpu_linear_address(0x1400_0000, 0x1800_2000), 0x1F00_2000);
    }

    #[test]
    fn flip_picture_levels_reverses_rows_per_level() {
        // 4x2 top-down image: top row is [1,2,3,4], bottom row is [5,6,7,8]
        let top_down = vec![
            1, 0, 0, 255, 2, 0, 0, 255, 3, 0, 0, 255, 4, 0, 0, 255,
            5, 0, 0, 255, 6, 0, 0, 255, 7, 0, 0, 255, 8, 0, 0, 255,
        ];
        let material = zakuro_gpu::pack::Material::generated(1, 4, 2, move || top_down.clone());
        let picture = material.picture(4096).expect("generated picture");
        assert_eq!(picture.levels.len(), 3);
        let flipped = flip_picture_levels(&picture, 2);
        // Level 0 (4x2): bottom row first, then top row
        assert_eq!(&flipped[0..16], &[5, 0, 0, 255, 6, 0, 0, 255, 7, 0, 0, 255, 8, 0, 0, 255]);
        assert_eq!(&flipped[16..32], &[1, 0, 0, 255, 2, 0, 0, 255, 3, 0, 0, 255, 4, 0, 0, 255]);
        // Level 1 (2x1): single row of 2 pixels = 8 bytes
        assert_eq!(flipped.len(), 32 + 8);
    }

    #[test]
    fn stage_observer_detects_loading_cut_and_air_to_land_transition() {
        let mut obs = StageObserver::default();
        let air = Stage { chapter: 0, part: 0, area: 0, sub: 0 };
        let land = Stage { chapter: 0, part: 1, area: 0, sub: 0 };

        // First observation syncs to Air.
        assert_eq!(obs.update(Some(air), true), StageChange::BattleTransition(Battle::Air));
        // Steady-state Air frames produce no spurious transitions or cuts.
        assert_eq!(obs.update(Some(air), true), StageChange::None);
        assert_eq!(obs.update(Some(air), true), StageChange::None);
        // Entering the black loading screen (health disappears) triggers a scene cut.
        assert_eq!(obs.update(Some(air), false), StageChange::SceneCut);
        assert_eq!(obs.update(Some(air), false), StageChange::None);
        // Stage flips to Land -> automatic Air-to-Land battle transition.
        assert_eq!(obs.update(Some(land), true), StageChange::BattleTransition(Battle::Land));
        assert_eq!(obs.update(Some(land), true), StageChange::None);
    }

    #[test]
    fn only_the_first_frame_may_lack_a_picture_unsaid() {
        let unknown = || Err::<SceneSnapshot, _>("a draw without an owner");
        assert!(known(unknown(), true).is_none());
        assert_eq!(known(unknown(), false).unwrap().unwrap_err(), "a draw without an owner");

        let mut live = Live::new();
        live.first_done();
        assert!(!live.is_first && live.restart().is_first, "a loaded state starts over");
    }

    #[test]
    fn live_restart_explicitly_retires_previous_generation() {
        let mut live = Live::new();
        live.fence = GpuFenceToken(12);
        live.feed.still([4, 2], &[5; 32], GpuFenceToken(1)).unwrap();
        assert_eq!(live.feed.store.texture_count(), 1);

        let before = live.feed.view_identity();
        let mut restarted = live.restart();
        assert_ne!(restarted.feed.view_identity().0, before.0);
        assert_eq!(restarted.feed.store.pending_retirement_count(), 1);
        assert_eq!(restarted.feed.store.reclaim_completed(GpuFenceToken(12)).len(), 1);
        assert_eq!(restarted.feed.store.texture_count(), 0);
        assert_eq!(restarted.feed.store.pending_retirement_count(), 0);
    }
}
