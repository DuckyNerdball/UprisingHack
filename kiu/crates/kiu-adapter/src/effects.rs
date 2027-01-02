//! Shadows, sprites, strips, flares, the HUD and the passes over the finished picture.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;

use kiu_engine::effect::Effect;
use kiu_engine::filter::{upright, FilterPass, Image, PictureFilter};
use kiu_engine::flare::{FlareSprite, LensFlare};
use kiu_engine::geometry::{MaterialKey, TextureKey, TextureResource};
use kiu_engine::ground::GroundQuad;
use kiu_engine::identity::{Eye, SceneGeneration};
use kiu_engine::lighting::DrawCamera;
use kiu_engine::material::{Material, Texture};
use kiu_engine::overlay::{OverlayBatch, ScreenQuad, BOTTOM, SCREEN};
use kiu_engine::scene::{GpuFenceToken, ResourceStore, SceneSnapshotBuilder};
use kiu_engine::sprite::{Facing, Sprite, Strip, StripPoint};
use kiu_engine::ui::{Composition, Content};
use serde::Deserialize;

use crate::environment::{EnvironmentEvent, Hex, Images, Registers, Tables};
use crate::feed::keep_material;
use crate::Failure;

/// A recorded tick and an Eye.
type View = (u64, Eye);

/// A mesh's draw, as far as what lies between the meshes needs it.
#[derive(Deserialize)]
pub struct OwnerEvent {
    pub target: Hex,
    pub recorded: u64,
    #[serde(deserialize_with = "eye")]
    pub eye: Eye,
    pub offset: [f32; 3],
}

#[derive(Deserialize)]
pub struct PointEvent {
    pub center: [f32; 3],
    pub normal: [f32; 3],
    pub axis: [f32; 3],
    pub size: f32,
    /// The size along the axis. Older captures lack it, when both were the same.
    #[serde(default)]
    pub length: Option<f32>,
    pub color: [f32; 4],
}

#[derive(Deserialize)]
pub struct GroundEvent {
    pub target: Hex,
    pub points: Option<Vec<PointEvent>>,
    pub environment: EnvironmentEvent,
    pub state: Registers,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FacingEvent {
    Camera,
    Axis {
        axis: [f32; 3],
        space: [[f32; 3]; 3],
    },
    Plane([[f32; 3]; 2]),
}

#[derive(Deserialize)]
pub struct SpriteEvent {
    pub center: [f32; 3],
    pub facing: FacingEvent,
    pub turn: f32,
    pub corners: [[f32; 2]; 2],
    pub uvs: [[f32; 2]; 4],
    pub color: [f32; 4],
}

#[derive(Deserialize)]
pub struct StripPointEvent {
    pub sides: [[f32; 3]; 2],
    pub uvs: [[f32; 2]; 2],
    pub color: [f32; 4],
}

#[derive(Deserialize)]
pub struct StripEvent {
    pub fade: [f32; 2],
    pub points: Vec<StripPointEvent>,
}

#[derive(Deserialize)]
pub struct FlareSpriteEvent {
    pub along: f32,
    pub size: f32,
    pub uvs: [[f32; 2]; 4],
}

#[derive(Deserialize)]
pub struct FlareEvent {
    pub toward: [f32; 3],
    pub sprites: Vec<FlareSpriteEvent>,
}

/// One of the first three or why there is none.
#[derive(Deserialize)]
pub struct EffectEvent {
    pub target: Hex,
    pub sprites: Option<Vec<SpriteEvent>>,
    pub strips: Option<Vec<StripEvent>>,
    pub flare: Option<FlareEvent>,
    pub error: Option<String>,
    pub environment: EnvironmentEvent,
    pub state: Registers,
}

#[derive(Deserialize)]
pub struct FilterEvent {
    pub frame: u64,
    pub target: Hex,
    pub size: [f32; 2],
    pub corners: [[[f32; 2]; 3]; 4],
    pub state: Registers,
}

#[derive(Deserialize)]
pub struct ScreenQuadEvent {
    pub corners: [[f32; 2]; 4],
    pub uvs: [[f32; 2]; 4],
    pub colors: [[f32; 4]; 4],
}

#[derive(Deserialize)]
pub struct OverlayEvent {
    pub frame: u64,
    pub target: Hex,
    pub quads: Option<Vec<ScreenQuadEvent>>,
    pub error: Option<String>,
    pub texture: Option<Hex>,
    /// The left, top, right and bottom of the only part it draws in. Older captures lack it.
    #[serde(default)]
    pub clip: Option<[f32; 4]>,
    /// Whether these are the font's letters.
    #[serde(default)]
    pub letters: bool,
    /// How the game drew the picture it reads. Captures lack it.
    #[serde(skip)]
    pub composed: Option<Arc<Composition>>,
    pub state: Registers,
}

impl OverlayEvent {
    /// Whether nothing drawn on the screen before can be seen after it.
    pub(crate) fn hides_all(&self, screen: [f32; 2]) -> bool {
        let Ok(material) = decode(&self.state) else {
            return false;
        };
        let hides = |quad: &ScreenQuadEvent| {
            let quad = ScreenQuad {
                corners: quad.corners,
                uvs: quad.uvs,
                colors: quad.colors,
            };
            let alpha = quad.colors[0][3];
            quad.covers(screen)
                && quad.colors.iter().all(|color| color[3] == alpha)
                && material.hides(alpha)
        };
        self.clip.is_none() && self.quads.iter().flatten().any(hides)
    }

    pub fn batch(self, screen: [f32; 2]) -> Result<OverlayBatch, Failure> {
        let missing = || self.error.unwrap_or("an empty overlay".into());
        let quads = self.quads.ok_or_else(missing)?;
        let quads = quads.into_iter().map(|quad| ScreenQuad {
            corners: quad.corners,
            uvs: quad.uvs,
            colors: quad.colors,
        });
        let material = decode(&self.state)?;
        if let (None, Some(texture)) = (self.texture, &material.textures[0]) {
            return Err(format!("an overlay reads a lost texture at {:08X}", texture.address).into());
        }
        let made = material.filter().map_err(|e| format!("{e:?}"))?;
        let content = match self.composed {
            Some(composition) => Content::Composed(composition),
            None if self.letters => Content::Glyphs,
            None if material.textures[0].as_ref().is_some_and(is_drawn) => Content::Drawn,
            None => Content::Image,
        };
        Ok(OverlayBatch {
            texture: self.texture.map(|key| TextureKey(key.0)),
            content,
            writes: material.color_write,
            material: made,
            screen,
            clip: self.clip,
            quads: quads.collect(),
            after: None,
        })
    }
}

/// Whether the GPU made the image rather than the game's files. Those it draws are RGBA8 in its own memory, where the
/// game keeps no other flat picture of that format.
fn is_drawn(texture: &Texture) -> bool {
    const VRAM: std::ops::Range<u32> = 0x1800_0000..0x1860_0000;
    texture.format == 0 && texture.levels() == 1 && VRAM.contains(&texture.address)
}

fn eye<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Eye, D::Error> {
    match String::deserialize(from)?.as_str() {
        "left" => Ok(Eye::Left),
        "right" => Ok(Eye::Right),
        other => Err(serde::de::Error::custom(format!("unknown eye {other}"))),
    }
}

struct Laid {
    after: usize,
    effect: Effect,
    offset: [f32; 3],
    material: Material,
    environment: EnvironmentEvent,
}

#[derive(Default)]
struct Passes {
    frame: u64,
    sizes: Vec<[u32; 2]>,
    /// the work image last drawn at each address
    works: HashMap<u32, usize>,
    passes: Vec<FilterPass>,
    /// the game's textures by pass and unit
    textures: Vec<(usize, usize, Texture)>,
}

#[derive(Default)]
pub struct Effects {
    /// whether the pictures are the bottom screen's
    pub below: bool,
    /// where each Eye's picture is, with the camera's place negated
    pictures: HashMap<u32, (View, [f32; 3])>,
    /// whose work images are where
    works: HashMap<u32, (View, u32)>,
    mesh_draws: HashMap<View, usize>,
    laid: HashMap<View, Vec<Laid>>,
    filters: HashMap<View, Passes>,
    flares: HashMap<View, (FlareEvent, Material)>,
    /// with the frame they were drawn in
    overlays: HashMap<View, (u64, Vec<OverlayBatch>)>,
}

fn decode(state: &Registers) -> Result<Material, Failure> {
    Ok(Material::decode(|register| state.get(register)).map_err(|e| format!("{e:X?}"))?)
}

/// From a place relative to the camera to one in the world.
fn placed(place: [f32; 3], offset: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| (f64::from(place[i]) - f64::from(offset[i])) as f32)
}

impl Effects {
    /// Drops what earlier ticks had. Where the pictures are stays known.
    pub fn forget_before(&mut self, tick: u64) {
        self.mesh_draws.retain(|&(of, _), _| of >= tick);
        self.laid.retain(|&(of, _), _| of >= tick);
        self.filters.retain(|&(of, _), _| of >= tick);
        self.flares.retain(|&(of, _), _| of >= tick);
        self.overlays.retain(|&(of, _), _| of >= tick);
    }

    /// Whether an Eye's picture was drawn at this address.
    pub fn is_picture(&self, target: u32) -> bool {
        self.pictures.contains_key(&target)
    }

    /// Counts a mesh's draw. Whoever builds the scene makes one from it too.
    pub fn mesh_draw(&mut self, event: &OwnerEvent) {
        let view = (event.recorded, event.eye);
        *self.mesh_draws.entry(view).or_default() += 1;
        self.pictures
            .insert(event.target.0 as u32, (view, event.offset));
    }

    pub fn ground(&mut self, event: GroundEvent) -> Result<(), Failure> {
        let target = event.target.0 as u32;
        // a capture may begin in the middle of a frame
        let Some((view, offset)) = self.pictures.get(&target) else {
            return Ok(());
        };
        let quads = event.points.ok_or("unreadable shadows")?;
        let quads = quads.into_iter().map(|point| GroundQuad {
            center: placed(point.center, *offset),
            normal: point.normal,
            axis: point.axis,
            size: [point.size, point.length.unwrap_or(point.size)],
            color: point.color,
        });
        let effect = Effect::Ground(quads.collect());
        let (view, offset) = (*view, *offset);
        self.lay(view, offset, effect, &event.state, event.environment)
    }

    /// Particles, target markers, trails and lens flares.
    pub fn effect(&mut self, event: EffectEvent) -> Result<(), Failure> {
        let target = event.target.0 as u32;
        let Some((view, offset)) = self.pictures.get(&target) else {
            return Ok(());
        };
        if let Some(flare) = event.flare {
            let made = (flare, decode(&event.state)?);
            self.flares.insert(*view, made);
            return Ok(());
        }
        let effect = match (event.sprites, event.strips) {
            (Some(sprites), _) => {
                let sprites = sprites.into_iter().map(|sprite| Sprite {
                    center: placed(sprite.center, *offset),
                    facing: match sprite.facing {
                        FacingEvent::Camera => Facing::Camera,
                        FacingEvent::Axis { axis, space } => Facing::Axis { axis, space },
                        FacingEvent::Plane(sides) => Facing::Plane(sides),
                    },
                    turn: sprite.turn,
                    corners: sprite.corners,
                    uvs: sprite.uvs,
                    color: sprite.color,
                });
                Effect::Sprites(sprites.collect())
            }
            (_, Some(strips)) => {
                let strips = strips.into_iter().map(|strip| Strip {
                    fade: strip.fade,
                    points: strip
                        .points
                        .into_iter()
                        .map(|point| StripPoint {
                            sides: point.sides.map(|place| placed(place, *offset)),
                            uvs: point.uvs,
                            color: point.color,
                        })
                        .collect(),
                });
                Effect::Strips(strips.collect())
            }
            _ => return Err(event.error.unwrap_or("an empty effect".into()).into()),
        };
        let (view, offset) = (*view, *offset);
        self.lay(view, offset, effect, &event.state, event.environment)
    }

    fn lay(
        &mut self,
        view: View,
        offset: [f32; 3],
        effect: Effect,
        state: &Registers,
        environment: EnvironmentEvent,
    ) -> Result<(), Failure> {
        let laid = Laid {
            after: self.mesh_draws.get(&view).copied().unwrap_or(0),
            effect,
            offset,
            material: decode(state)?,
            environment,
        };
        self.laid.entry(view).or_default().push(laid);
        Ok(())
    }

    /// The HUD, its text and fades.
    pub fn overlay(&mut self, event: OverlayEvent) -> Result<(), Failure> {
        let target = event.target.0 as u32;
        let Some((view, _)) = self.pictures.get(&target) else {
            return Ok(());
        };
        let drawn = event.frame;
        let mut batch = event.batch(if self.below { BOTTOM } else { SCREEN })?;
        batch.after = self.mesh_draws.get(view).copied();
        let (frame, batches) = self.overlays.entry(*view).or_default();
        if *frame != drawn {
            batches.clear();
            *frame = drawn;
        }
        batches.push(batch);
        Ok(())
    }

    pub fn filter_pass(&mut self, event: FilterEvent) -> Result<(), Failure> {
        let target = event.target.0 as u32;
        let material = decode(&event.state)?;
        let first = material.textures.iter().flatten().next();
        let first = first.ok_or("a pass that reads nothing")?.address;
        let known = |at| self.pictures.get(&at).map(|(view, _)| (*view, at));
        let whose = known(target).or_else(|| known(first));
        let Some((view, picture)) = whose.or_else(|| self.works.get(&first).cloned()) else {
            return Ok(());
        };

        if (self.overlays.get(&view)).is_some_and(|(frame, _)| *frame == event.frame) {
            return Err("a filter after an overlay".into());
        }
        let size = event.size.map(|side| side as u32);
        let filter = self.filters.entry(view).or_default();
        if filter.frame != event.frame {
            *filter = Passes {
                frame: event.frame,
                ..Passes::default()
            };
        }
        let mut later = Vec::new();
        let mut sources = [None; 3];
        let mut corners = event.corners;
        for (unit, texture) in material.textures.iter().enumerate() {
            let Some(texture) = texture else { continue };
            let set = if unit == 2 && material.unit2_uses_uv1 {
                1
            } else {
                unit
            };
            let work = filter.works.get(&texture.address);
            let (source, [width, height]) = match work {
                _ if texture.address == picture => (Image::Picture, [400, 240]),
                Some(&work) => (Image::Work(work), filter.sizes[work]),
                None => {
                    // its images come after this event
                    later.push((filter.passes.len(), unit, *texture));
                    for (corner, read) in corners.iter_mut().zip(&event.corners) {
                        corner[unit] = read[set];
                    }
                    sources[unit] = Some(Image::Texture(TextureKey(0)));
                    continue;
                }
            };
            sources[unit] = Some(source);
            for (corner, read) in corners.iter_mut().zip(&event.corners) {
                let whole = [texture.width, texture.height];
                corner[unit] = upright(read[set], whole, [height, width]);
            }
        }
        let target = if target == picture {
            Image::Picture
        } else {
            self.works.insert(target, (view, picture));
            let known = filter.works.get(&target).copied();
            let work = known.filter(|&work| filter.sizes[work] == size);
            Image::Work(work.unwrap_or_else(|| {
                filter.sizes.push(size);
                filter.works.insert(target, filter.sizes.len() - 1);
                filter.sizes.len() - 1
            }))
        };
        filter.passes.push(FilterPass {
            target,
            sources,
            corners,
            material: material.filter().map_err(|e| format!("{e:?}"))?,
        });
        filter.textures.extend(later);
        Ok(())
    }

    fn filter(
        &self,
        images: &Images,
        tick: u64,
        eye: Eye,
    ) -> Result<Option<PictureFilter>, Failure> {
        let Some(found) = self.filters.get(&(tick, eye)) else {
            return Ok(None);
        };
        let mut passes = found.passes.clone();
        for (pass, unit, texture) in &found.textures {
            let key = images.find(texture).ok_or("a pass reads a lost texture")?;
            passes[*pass].sources[*unit] = Some(Image::Texture(key));
        }
        let made = PictureFilter::new(found.sizes.clone(), passes);
        Ok(Some(made.map_err(|e| format!("{e:?}"))?))
    }

    fn flare(&self, images: &Images, tick: u64, eye: Eye) -> Result<Option<LensFlare>, Failure> {
        let Some((flare, material)) = self.flares.get(&(tick, eye)) else {
            return Ok(None);
        };
        let texture = material.textures[0].as_ref();
        let texture = texture.and_then(|texture| images.find(texture));
        let sprites = flare.sprites.iter().map(|sprite| FlareSprite {
            along: sprite.along,
            size: sprite.size,
            uvs: sprite.uvs,
        });
        Ok(Some(LensFlare {
            toward: flare.toward,
            sprites: sprites.collect(),
            texture: texture.ok_or("a flare reads a lost texture")?,
            material: material.filter().map_err(|e| format!("{e:?}"))?,
        }))
    }
}

/// Puts the effects of one tick in a snapshot. `texture` gives those the store has not.
pub struct Laying<'a, T: Fn(TextureKey) -> Option<TextureResource>> {
    pub effects: &'a Effects,
    pub tables: &'a Tables,
    pub images: &'a Images,
    pub generation: SceneGeneration,
    pub tick: u64,
    pub fence: GpuFenceToken,
    pub texture: T,
    /// how many mesh draws the left and right Eye have so far
    pub draws: [Cell<usize>; 2],
    /// what the last of them was drawn with if not the Eye's own camera, for the effects after it that do not tell
    pub camera: Cell<Option<DrawCamera>>,
    /// the Eye's own camera, if known
    pub whole: Option<DrawCamera>,
}

impl<T: Fn(TextureKey) -> Option<TextureResource>> Laying<'_, T> {
    fn load(&self, store: &mut ResourceStore, key: TextureKey) {
        if store.texture(key).is_none() {
            if let Some(texture) = (self.texture)(key) {
                store.upsert_texture(self.generation, texture, self.fence);
            }
        }
    }

    /// The effects that come before the Eye's next mesh draw, which this counts.
    pub fn before_draw(
        &self,
        builder: &mut SceneSnapshotBuilder,
        store: &mut ResourceStore,
        eye: Eye,
    ) -> Result<(), Failure> {
        let count = &self.draws[eye as usize];
        let laid = self.effects.laid.get(&(self.tick, eye));
        for (number, laid) in laid.into_iter().flatten().enumerate() {
            if laid.after != count.get() {
                continue;
            }
            // the others' keys are addresses
            let screen = u64::from(self.effects.below);
            let key = MaterialKey(1 << 32 | screen << 17 | (eye as u64) << 16 | number as u64);
            let find = |texture: &_| self.images.find(texture);
            let made = laid.material.resource(key, [1.0; 4], &[], find);
            let made = made.map_err(|e| format!("{e:?}"))?;
            for unit in made.texture_units.iter().flatten() {
                unit.texture
                    .into_iter()
                    .for_each(|key| self.load(store, key));
            }
            keep_material(store, self.generation, made, self.fence);
            let mut environment = laid.environment.read(self.tables, laid.offset)?;
            environment.camera = match environment.camera {
                None => self.camera.get(),
                own => own.filter(|_| own != self.whole),
            };
            let environment = builder.push_environment(environment);
            let environment = environment.map_err(|e| format!("{e:?}"))?;
            builder
                .push_effect(eye, key, Some(environment), laid.effect.clone())
                .map_err(|e| format!("{e:?}"))?;
        }
        count.set(count.get() + 1);
        Ok(())
    }

    /// The effects after the last draw, and the filters.
    pub fn finish(
        &self,
        builder: &mut SceneSnapshotBuilder,
        store: &mut ResourceStore,
    ) -> Result<(), Failure> {
        for eye in [Eye::Left, Eye::Right] {
            let counted = self.effects.mesh_draws.get(&(self.tick, eye));
            let made = self.draws[eye as usize].get();
            if made != 0 && counted != Some(&made) {
                return Err(format!("{made} draws, not {counted:?}: effects are misplaced").into());
            }
            self.before_draw(builder, store, eye)?;
            let filter = self.effects.filter(self.images, self.tick, eye)?;
            let filtered = filter.is_some();
            if let Some(filter) = filter {
                filter.textures().for_each(|key| self.load(store, key));
                builder
                    .set_filter(eye, filter)
                    .map_err(|e| format!("{e:?}"))?;
            }
            let overlays = self.effects.overlays.get(&(self.tick, eye));
            for batch in overlays.into_iter().flat_map(|(_, batches)| batches) {
                batch
                    .texture
                    .into_iter()
                    .for_each(|key| self.load(store, key));
                let mut batch = batch.clone();
                // menus draw their words between the models
                batch.after = batch.after.filter(|&after| !filtered && after < made);
                builder
                    .push_overlay(eye, batch)
                    .map_err(|e| format!("{e:?}"))?;
            }
            if let Some(flare) = self.effects.flare(self.images, self.tick, eye)? {
                self.load(store, flare.texture);
                builder
                    .set_flare(eye, flare)
                    .map_err(|e| format!("{e:?}"))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_batch_shows_follows_how_the_game_drew_it() {
        let composition = Arc::new(Composition { id: 1, size: [512, 128], base: TextureKey(9), steps: Vec::new() });
        let event = |letters, composed: Option<&Arc<Composition>>| OverlayEvent {
            target: Hex(0x1800_0000),
            frame: 1,
            texture: Some(Hex(9)),
            clip: None,
            letters,
            composed: composed.cloned(),
            quads: Some(Vec::new()),
            error: None,
            state: Registers([(0x080, 1), (0x082, 512 << 16 | 128), (0x083, 6), (0x08E, 0)].into()),
        };
        let content = |event: OverlayEvent| event.batch(SCREEN).unwrap().content;
        assert_eq!(content(event(false, None)), Content::Image);
        assert_eq!(content(event(true, None)), Content::Glyphs);
        assert_eq!(content(event(false, Some(&composition))), Content::Composed(composition.clone()));
        // an image of 8 bits a channel in the GPU's memory is one that the game drew
        let at = |address: u32, format| {
            let mut event = event(false, None);
            event.state.0.insert(0x085, address >> 3);
            event.state.0.insert(0x08E, format);
            content(event)
        };
        assert_eq!(at(0x181A_8000, 0), Content::Drawn);
        assert_eq!(at(0x181A_8000, 0xC), Content::Image);
        assert_eq!(at(0x2273_A880, 0), Content::Image);
    }
}
