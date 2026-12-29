//! What a draw is, for every effect that has to know: one answer, and where it comes from.
//!
//! [`Surface::classify`] is the only place that decides. It takes what the game says of the draw ([`Told`]) and what
//! its mesh, material and light show, and gives each property a value with its [`Origin`]. Effects read the values.
//! They must not look at blending, names or bones to decide for themselves.
//!
//! docs/reconstruction/surfaces.md has the evidence and the heuristics that remain.

use std::collections::HashMap;

use crate::geometry::{
    BlendState, CoordinateSpace, CullMode, MaterialResource, MeshGeometry, TextureKey,
};
use crate::lighting::DrawEnvironment;
use crate::material::Mapping;

/// Where a property comes from, the least certain first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Origin {
    /// Nothing is known of it. The value is the one that changes the picture least.
    Default,
    /// Concluded from other state by a rule of ours, which may be wrong.
    Inferred,
    /// What the game's artists called it. The game's own data, but no code of the game is known to act on it.
    Label,
    /// The game's own data, which its code or the GPU acts on in this way.
    Recovered,
    /// A texture pack or the player's settings say so.
    Override,
}

/// A property's value and where it comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Known<T> {
    pub value: T,
    pub origin: Origin,
}

impl<T> Known<T> {
    pub const fn new(value: T, origin: Origin) -> Known<T> {
        Known { value, origin }
    }

    const fn unknown(value: T) -> Known<T> {
        Known::new(value, Origin::Default)
    }

    const fn inferred(value: T) -> Known<T> {
        Known::new(value, Origin::Inferred)
    }

    const fn recovered(value: T) -> Known<T> {
        Known::new(value, Origin::Recovered)
    }

    pub fn is_known(&self) -> bool {
        self.origin != Origin::Default
    }
}

/// A name's hash, the same in every run and every chapter. Addresses and resource keys are not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StableId(pub u64);

impl StableId {
    fn of(parts: [&str; 2]) -> StableId {
        // each part's end counts, so that no two pairs run together
        let bytes = parts.into_iter().flat_map(|part| part.bytes().chain([0]));
        StableId(bytes.fold(0xCBF2_9CE4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)
        }))
    }

    /// The model of this name. Its copies in a scene share it.
    pub fn model(name: &str) -> StableId {
        StableId::of([name, ""])
    }

    /// A model's material. Materials of many models have the same name, such as `Body`.
    pub fn material(model: &str, name: &str) -> StableId {
        StableId::of([model, name])
    }
}

/// What the game uses a model as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Unknown,
    /// Pit, his allies, bosses and other enemies
    Character,
    Vehicle,
    Weapon,
    Item,
    /// one of the Idols' figures, of anything
    Idol,
    /// the ground, the sky and whatever stands there
    Stage,
    /// an object placed on the stage, such as a gate, a jump pad or a block that breaks (`YAK_`)
    Contraption,
    Effect,
    /// a menu's own models
    Menu,
}

impl Role {
    /// By how the game's files begin their names. Each has an example in the tests.
    pub fn of_model(name: &str) -> Role {
        const PREFIXES: [(&str, Role); 13] = [
            ("stg_", Role::Stage),
            ("YAK_", Role::Contraption),
            ("Chr", Role::Character),
            ("Bos", Role::Character),
            ("Enm", Role::Character),
            ("Vcl", Role::Vehicle),
            ("Wpn", Role::Weapon),
            ("Itm", Role::Item),
            ("Dol", Role::Idol),
            ("Eff", Role::Effect),
            ("eff", Role::Effect),
            ("Men", Role::Menu),
            ("Cmn", Role::Menu),
        ];
        let known = PREFIXES.iter().find(|(prefix, _)| name.starts_with(prefix));
        known.map_or(Role::Unknown, |&(_, role)| role)
    }

    /// A body or something the size of one, not scenery. All of its parts are, also those that do not bend.
    pub fn is_figure(self) -> bool {
        use Role::*;
        matches!(self, Character | Vehicle | Weapon | Item | Idol)
    }
}

/// How a draw's vertices may move. Nothing here says that a thing stands still, only how it could move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Motion {
    Unknown,
    /// as one piece, with its model
    Whole,
    /// as one piece, with a bone of its model
    Jointed,
    /// it bends: its vertices follow several bones
    Skinned,
}

/// How the game's renderer queues a material, its own number for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Layer {
    Opaque,
    Translucent,
    Subtractive,
    Additive,
}

impl Layer {
    pub fn from_number(number: u32) -> Option<Layer> {
        use Layer::*;
        [Opaque, Translucent, Subtractive, Additive].get(number as usize).copied()
    }
}

/// What a draw does to the picture where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Coverage {
    /// hides what is behind it
    Solid,
    /// the same, with holes where its alpha fails the test
    Cutout,
    /// mixes with what is behind it, by its alpha
    SeeThrough,
    /// adds light, takes some away or tints
    Tint,
    /// leaves the picture alone, as a pass for the depth does
    Hidden,
}

/// Whether an effect that reads the depth finds this draw, as shadows and ambient occlusion do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Receiver {
    /// Its color is on the picture but its depth is not, or it is no surface at all.
    None,
    /// The depth has it.
    Solid,
    /// A see-through floor. The depth has what is under it, so it has to be drawn into the effects' copy.
    Floor,
}

/// What the game's own shading reflects. The PICA200 finds it by the normal, and it is often a painted shine or
/// shade: 188 of the 273 character models have a sphere map, cloth and skin too. So it does not make a mirror.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reflects {
    Nothing,
    Sphere,
    Cube,
}

/// What the material's name says it is made of. It is a hint for people and texture packs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Substance {
    Unknown,
    Water,
    Glass,
    Ice,
    Metal,
    Lava,
    Cloud,
    Sky,
    /// a painted shadow, such as those under the characters of cutscenes
    Shadow,
}

impl Substance {
    /// By the last whole word of the name, in English or the artists' Japanese, as in both it is the thing itself:
    /// `funsui_yuka` is a fountain's floor. Short words such as the `m` for a material do not count.
    pub fn of_material(name: &str) -> Substance {
        use Substance::*;
        const WORDS: [(&str, Substance); 24] = [
            ("water", Water),
            ("redwater", Water),
            ("mizu", Water),
            ("suimen", Water),
            ("river", Water),
            ("sea", Water),
            ("funsui", Water),
            ("onsen", Water),
            ("glass", Glass),
            ("window", Glass),
            ("mado", Glass),
            ("mirror", Glass),
            ("koori", Ice),
            ("metal", Metal),
            ("kinzoku", Metal),
            ("gold", Metal),
            ("silver", Metal),
            ("lava", Lava),
            ("yougan", Lava),
            ("cloud", Cloud),
            ("kumo", Cloud),
            ("sky", Sky),
            ("shadow", Shadow),
            ("kage", Shadow),
        ];
        let is_filler = |word: &&str| word.len() < 3 || word.eq_ignore_ascii_case("mat");
        let last = words_back(name).find(|word| !is_filler(word));
        let found = last.and_then(|last| {
            WORDS.iter().find(|(word, _)| last.eq_ignore_ascii_case(word))
        });
        found.map_or(Unknown, |&(_, substance)| substance)
    }
}

/// The words of a name such as `a01m02_mizu00_m` or `BodyMetalMT`, the last first.
fn words_back(name: &str) -> impl Iterator<Item = &str> {
    let runs = name.rsplit(|c: char| !c.is_ascii_alphabetic());
    runs.flat_map(|run| {
        let letters = run.as_bytes();
        // a capital after a small letter, or the last of several, as in `AGold`
        let starts = |i: usize| {
            letters[i].is_ascii_uppercase()
                && (letters[i - 1].is_ascii_lowercase()
                    || letters.get(i + 1).is_some_and(u8::is_ascii_lowercase))
        };
        let mut end = letters.len();
        std::iter::from_fn(move || {
            let start = (1..end).rev().find(|&i| starts(i)).unwrap_or(0);
            let word = &run[start..end];
            end = start;
            (!word.is_empty()).then_some(word)
        })
    })
}

/// Which class of the game a model is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelClass {
    /// without bones
    Plain,
    Skeletal,
}

/// What the game itself says of a draw's model and material. The adapter reads it, and leaves out what it cannot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Told {
    pub model: Option<String>,
    pub material: Option<String>,
    pub class: Option<ModelClass>,
    pub layer: Option<Layer>,
}

/// What a texture pack or a player says of a surface. What is `None` stays as it was.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Override {
    pub reflectivity: Option<f32>,
    pub roughness: Option<f32>,
    pub emissive: Option<f32>,
    pub casts_shadow: Option<bool>,
    pub visible_to_rays: Option<bool>,
}

impl Override {
    /// Numbers within 0 to 1, without those that are none.
    fn sound(self) -> Override {
        let number = |value: Option<f32>| {
            value.filter(|value| value.is_finite()).map(|value| value.clamp(0.0, 1.0))
        };
        Override {
            reflectivity: number(self.reflectivity),
            roughness: number(self.roughness),
            emissive: number(self.emissive),
            ..self
        }
    }

    /// What this says, and what `lower` says of the rest.
    fn over(self, lower: Override) -> Override {
        Override {
            reflectivity: self.reflectivity.or(lower.reflectivity),
            roughness: self.roughness.or(lower.roughness),
            emissive: self.emissive.or(lower.emissive),
            casts_shadow: self.casts_shadow.or(lower.casts_shadow),
            visible_to_rays: self.visible_to_rays.or(lower.visible_to_rays),
        }
    }

    /// Two textures of one material are equals: the shinier and brighter number counts, and a no beats a yes.
    fn beside(self, other: Override) -> Override {
        fn both<T>(a: Option<T>, b: Option<T>, choose: impl Fn(T, T) -> T) -> Option<T> {
            match (a, b) {
                (Some(a), Some(b)) => Some(choose(a, b)),
                (a, b) => a.or(b),
            }
        }
        Override {
            reflectivity: both(self.reflectivity, other.reflectivity, f32::max),
            roughness: both(self.roughness, other.roughness, f32::min),
            emissive: both(self.emissive, other.emissive, f32::max),
            casts_shadow: both(self.casts_shadow, other.casts_shadow, |a, b| a && b),
            visible_to_rays: both(self.visible_to_rays, other.visible_to_rays, |a, b| a && b),
        }
    }
}

/// The only place where a pack or a player changes what a draw is. Each property is decided by itself, by the first
/// of these that says something of it:
///
/// 1. the material's own entry
/// 2. the entries of the textures it reads
/// 3. the game
///
/// Which of several packs an entry is from was decided before, by their order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overrides {
    textures: HashMap<TextureKey, Override>,
    materials: HashMap<StableId, Override>,
}

impl Overrides {
    /// Replaces all that was said of a texture. An empty `own` takes it back.
    pub fn set_texture(&mut self, texture: TextureKey, own: Override) {
        set(&mut self.textures, texture, own);
    }

    /// Replaces all that was said of a material. An empty `own` takes it back.
    pub fn set_material(&mut self, material: StableId, own: Override) {
        set(&mut self.materials, material, own);
    }

    pub fn is_empty(&self) -> bool {
        self.textures.is_empty() && self.materials.is_empty()
    }

    fn of(&self, id: Option<StableId>, material: Option<&MaterialResource>) -> Override {
        if self.is_empty() {
            return Override::default();
        }
        let read = material.into_iter().flat_map(textures);
        let of_textures = read.filter_map(|texture| self.textures.get(&texture).copied());
        let lower = of_textures.reduce(Override::beside).unwrap_or_default();
        let own = id.and_then(|id| self.materials.get(&id).copied());
        own.unwrap_or_default().over(lower)
    }
}

fn set<K: Eq + std::hash::Hash>(entries: &mut HashMap<K, Override>, key: K, own: Override) {
    let own = own.sound();
    if own == Override::default() {
        entries.remove(&key);
    } else {
        entries.insert(key, own);
    }
}

/// The textures that a draw with this material reads.
fn textures(material: &MaterialResource) -> impl Iterator<Item = TextureKey> + '_ {
    let units = material.texture_units.iter().flatten();
    let units = units.filter_map(|unit| unit.texture);
    let picture = material.albedo_texture.filter(|_| material.tev.is_none());
    units.filter(|_| material.tev.is_some()).chain(picture)
}

/// All that is known of a draw's surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    /// the model's name, and the material's in it. Copies of a model share them, see [`crate::identity::InstanceId`].
    pub model: Option<StableId>,
    pub material: Option<StableId>,
    pub role: Known<Role>,
    pub motion: Known<Motion>,
    pub layer: Known<Layer>,
    pub coverage: Known<Coverage>,
    pub substance: Known<Substance>,
    pub double_sided: Known<bool>,
    pub receives_shadow: Known<Receiver>,
    pub ambient_occlusion: Known<Receiver>,
    /// It blocks light. How large a caster an effect can use is the effect's own limit.
    pub casts_shadow: Known<bool>,
    /// Reflections can show it, whether or not it casts a shadow.
    pub visible_to_rays: Known<bool>,
    pub reflects: Known<Reflects>,
    /// 0 for none to 1 for a mirror
    pub reflectivity: Known<f32>,
    /// 0 for polished to 1 for matt
    pub roughness: Known<f32>,
    /// how much light it gives off by itself
    pub emissive: Known<f32>,
}

/// What [`Surface::classify`] goes by. Only the draw's own part of it has to be there.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts<'a> {
    pub told: Option<&'a Told>,
    /// none for particles and other shapes that the game's geometry shaders make
    pub mesh: Option<&'a MeshGeometry>,
    pub material: Option<&'a MaterialResource>,
    pub environment: Option<&'a DrawEnvironment>,
    /// from the mesh to the world, unless it is there already
    pub transform: Option<&'a [f32; 12]>,
    /// the pass draws no color
    pub is_hidden: bool,
    /// the pass blends, which decides for a draw without a material
    pub is_blended: bool,
}

impl Surface {
    /// Nothing is known, so no effect touches it.
    pub const UNKNOWN: Surface = Surface {
        model: None,
        material: None,
        role: Known::unknown(Role::Unknown),
        motion: Known::unknown(Motion::Unknown),
        layer: Known::unknown(Layer::Opaque),
        coverage: Known::unknown(Coverage::Solid),
        substance: Known::unknown(Substance::Unknown),
        double_sided: Known::unknown(false),
        receives_shadow: Known::unknown(Receiver::None),
        ambient_occlusion: Known::unknown(Receiver::None),
        casts_shadow: Known::unknown(false),
        visible_to_rays: Known::unknown(false),
        reflects: Known::unknown(Reflects::Nothing),
        reflectivity: Known::unknown(0.0),
        roughness: Known::unknown(1.0),
        emissive: Known::unknown(0.0),
    };

    pub fn classify(facts: &Facts, overrides: &Overrides) -> Surface {
        let mut surface = Surface::UNKNOWN;
        let Facts { mesh, material, .. } = *facts;
        if let Some(told) = facts.told {
            surface.name(told);
        }
        let is_skinned = mesh.is_some_and(MeshGeometry::is_skinned);
        surface.motion = match (is_skinned, facts.told.and_then(|told| told.class)) {
            (true, _) => Known::recovered(Motion::Skinned),
            (false, Some(ModelClass::Skeletal)) => Known::recovered(Motion::Jointed),
            (false, Some(ModelClass::Plain)) => Known::recovered(Motion::Whole),
            (false, None) => surface.motion,
        };
        // these are what the GPU does with the draw
        let coverage = match material {
            _ if facts.is_hidden => Coverage::Hidden,
            None if facts.is_blended => Coverage::SeeThrough,
            None => Coverage::Solid,
            Some(material) => coverage(material),
        };
        surface.coverage = Known::recovered(coverage);
        surface.double_sided = match material {
            Some(material) => Known::recovered(material.cull_mode == CullMode::None),
            None => surface.double_sided,
        };

        let writes_depth = material.map_or(!facts.is_blended, |material| {
            material.depth_write && !material.blend.enabled
        });
        let receiver = if writes_depth && !facts.is_hidden {
            Receiver::Solid
        } else if mesh.is_some_and(|mesh| !is_skinned && lies_level(mesh, facts.transform))
            && material.is_some_and(is_laid_over)
        {
            Receiver::Floor
        } else {
            Receiver::None
        };
        (surface.receives_shadow, surface.ambient_occlusion) =
            (Known::inferred(receiver), Known::inferred(receiver));
        // the same rule for now, but nothing may take one of them for the other
        let is_solid_mesh = receiver == Receiver::Solid && mesh.is_some();
        surface.casts_shadow = Known::inferred(is_solid_mesh);
        surface.visible_to_rays = Known::inferred(is_solid_mesh);

        surface.reflects = Known::recovered(reflects(material));
        surface.reflectivity = Known::inferred(reflectivity(material, facts.environment));
        surface.apply(overrides.of(surface.material, material));
        surface
    }

    /// The names say what no state does.
    fn name(&mut self, told: &Told) {
        if let Some(model) = &told.model {
            self.model = Some(StableId::model(model));
            let role = Role::of_model(model);
            if role != Role::Unknown {
                self.role = Known::new(role, Origin::Label);
            }
            if let Some(material) = &told.material {
                self.material = Some(StableId::material(model, material));
            }
        }
        let substance = told.material.as_deref().map(Substance::of_material);
        if let Some(substance) = substance.filter(|&substance| substance != Substance::Unknown) {
            self.substance = Known::new(substance, Origin::Label);
        }
        if let Some(layer) = told.layer {
            self.layer = Known::recovered(layer);
        }
    }

    fn apply(&mut self, own: Override) {
        fn put<T>(property: &mut Known<T>, value: Option<T>) {
            if let Some(value) = value {
                *property = Known::new(value, Origin::Override);
            }
        }
        put(&mut self.reflectivity, own.reflectivity);
        put(&mut self.roughness, own.roughness);
        put(&mut self.emissive, own.emissive);
        put(&mut self.casts_shadow, own.casts_shadow);
        put(&mut self.visible_to_rays, own.visible_to_rays);
    }

    pub fn is_skinned(&self) -> bool {
        self.motion.value == Motion::Skinned
    }
}

fn coverage(material: &MaterialResource) -> Coverage {
    let blend = &material.blend;
    if !blend.enabled {
        return match material.alpha_test {
            Some(_) => Coverage::Cutout,
            None => Coverage::Solid,
        };
    }
    match mixes_by_alpha(blend) {
        true => Coverage::SeeThrough,
        false => Coverage::Tint,
    }
}

fn mixes_by_alpha(blend: &BlendState) -> bool {
    const MIX: BlendState = BlendState::ALPHA_BLEND;
    (blend.color_op, blend.src_color, blend.dst_color) == (MIX.color_op, MIX.src_color, MIX.dst_color)
}

/// Whether a material is laid over what is behind it without hiding it from later draws. Light that is
/// added and stains that are multiplied are no surfaces.
fn is_laid_over(material: &MaterialResource) -> bool {
    material.blend.enabled
        && !material.depth_write
        && material.depth_test.is_some()
        && mixes_by_alpha(&material.blend)
}

/// The least share of a mesh's area that lies level for it to be a floor.
const LEAST_LEVEL_SHARE: f32 = 0.9;
/// the cosine of about 18 degrees
const SQUARE: f32 = 0.95;

/// The share of a mesh's area that is square to each of its axes.
pub(crate) fn square_shares(positions: &[[f32; 3]], indices: &[u32]) -> [f32; 3] {
    let (mut shares, mut all) = ([0.0f32; 3], 0.0f32);
    for corners in indices.as_chunks::<3>().0 {
        let [a, b, c] = [0, 1, 2].map(|i| positions[corners[i] as usize]);
        let u: [f32; 3] = std::array::from_fn(|i| b[i] - a[i]);
        let v: [f32; 3] = std::array::from_fn(|i| c[i] - a[i]);
        let normal = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let area = normal.iter().map(|n| n * n).sum::<f32>().sqrt();
        all += area;
        for (share, n) in shares.iter_mut().zip(normal) {
            if n.abs() > SQUARE * area {
                *share += area;
            }
        }
    }
    shares.map(|share| if all > 0.0 { share / all } else { 0.0 })
}

/// Whether nearly all of a mesh lies level in the world.
fn lies_level(mesh: &MeshGeometry, transform: Option<&[f32; 12]>) -> bool {
    // the row that makes the world's height
    let up = match (mesh.coordinate_space(), transform) {
        (CoordinateSpace::Local, Some(transform)) => [4, 5, 6].map(|i| transform[i]),
        _ => [0.0, 1.0, 0.0],
    };
    let length = up.iter().map(|n| n * n).sum::<f32>().sqrt();
    let mut sides = mesh.square_shares().into_iter().zip(up);
    sides.any(|(share, n)| share >= LEAST_LEVEL_SHARE && n.abs() > SQUARE * length)
}

fn reflects(material: Option<&MaterialResource>) -> Reflects {
    let units = || material.into_iter().flat_map(|material| material.texture_units.iter().flatten());
    if units().any(|unit| unit.cube || unit.mapping == Mapping::Cube) {
        Reflects::Cube
    } else if units().any(|unit| unit.mapping == Mapping::Sphere) {
        Reflects::Sphere
    } else {
        Reflects::Nothing
    }
}

/// A guess at how much of a mirror a material is, from its reflection maps and its highlights. It takes painted
/// shines for real ones, see [`Reflects`].
fn reflectivity(material: Option<&MaterialResource>, environment: Option<&DrawEnvironment>) -> f32 {
    let mut most = 0.0f32;
    for unit in material.into_iter().flat_map(|material| material.texture_units.iter().flatten()) {
        most = most.max(match unit.mapping {
            _ if unit.cube => 0.85,
            Mapping::Cube => 0.80,
            Mapping::Sphere => 0.70,
            _ => 0.0,
        });
    }
    let Some(light) = environment.and_then(|environment| environment.light.as_ref()) else {
        return most;
    };
    let is_on = |lookup: usize| light.lookups[lookup].is_some();
    let has_fresnel = is_on(2) && (light.fresnel[0] || light.fresnel[1]);
    let brightness = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let mut highlight = 0.0f32;
    for source in &light.sources {
        if is_on(0) {
            highlight = highlight.max(brightness(source.specular[0]));
        }
        if is_on(1) || is_on(3) {
            highlight = highlight.max(brightness(source.specular[1]));
        }
    }
    if highlight > 0.22 {
        let boost = if has_fresnel || is_on(3) { 1.25 } else { 1.0 };
        most = most.max(((highlight - 0.18) * 0.90 * boost).clamp(0.0, 0.75));
    }
    most
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{
        AlphaMode, CompareOp, MaterialKey, MeshGeometryDesc, ResourceVersion, SkinWeights,
        TextureFilter, TextureUnitBinding, Topology, WrapMode, IDENTITY_TEXTURE_MATRIX,
    };
    use crate::identity::{AssetKey, MeshKey, MeshPart};

    const IDENTITY: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    /// a quarter turn about x, which stands a level mesh up
    const UPRIGHT: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

    fn told(model: &str, material: &str) -> Told {
        Told { model: Some(model.into()), material: Some(material.into()), ..Told::default() }
    }

    /// Two triangles that lie level.
    fn floor(is_skinned: bool) -> MeshGeometry {
        let weights = SkinWeights { joints: [0; 4], weights: [1.0, 0.0, 0.0, 0.0] };
        MeshGeometry::new(MeshGeometryDesc {
            key: MeshKey { asset: AssetKey(1), part: MeshPart(0) },
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::Local,
            topology: Topology::Triangles,
            positions: vec![[0.0; 3], [0.0, 0.0, 9.0], [9.0, 0.0, 0.0], [9.0, 0.0, 9.0]],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: is_skinned.then(|| vec![weights; 4]),
            indices: vec![0, 1, 2, 2, 1, 3],
        })
        .unwrap()
    }

    fn material(mode: AlphaMode) -> MaterialResource {
        let key = MaterialKey(1);
        MaterialResource::new(key, ResourceVersion(0), [1.0; 4], None, mode, CullMode::Back, true).unwrap()
    }

    fn unit(mapping: Mapping, texture: u64) -> Option<TextureUnitBinding> {
        Some(TextureUnitBinding {
            texture: Some(TextureKey(texture)),
            texture_matrix: IDENTITY_TEXTURE_MATRIX,
            wrap: [WrapMode::Repeat; 2],
            filter: TextureFilter::default(),
            uv_channel: 0,
            mapping,
            cube: false,
        })
    }

    fn classify(mesh: &MeshGeometry, material: &MaterialResource, transform: &[f32; 12]) -> Surface {
        let facts = Facts { mesh: Some(mesh), material: Some(material), transform: Some(transform), ..Facts::default() };
        Surface::classify(&facts, &Overrides::default())
    }

    #[test]
    fn a_name_says_what_a_model_is_for() {
        use Role::*;
        // one of each from the game's files
        let names = [
            ("ChrGirl00", Character), ("BosBrain00", Character), ("EnmMneye00", Character), ("VclBeetl00", Vehicle),
            ("WpnBow11", Weapon), ("ItmTreas00", Item), ("DolAmefo00", Idol), ("stg_g18m05_01", Stage),
            ("YAK_G18_DoorBreak_00", Contraption), ("EffCmnBomb", Effect), ("eff_C25_020DeadLight", Effect), ("MenAlterBt0000", Menu),
            ("GenesF00", Unknown), ("InfoTarget0000", Unknown), ("Cellophane1", Unknown), ("", Unknown),
        ];
        for (name, role) in names {
            assert_eq!(Role::of_model(name), role, "{name}");
        }
        assert!(Role::Idol.is_figure() && !Role::Stage.is_figure() && !Role::Unknown.is_figure());
    }

    #[test]
    fn a_material_is_what_its_last_word_says() {
        use Substance::*;
        let names = [
            ("a01m02_mizu00_m", Water), ("g02m01_water01", Water), ("a18m01_water01M", Water), ("AGold", Metal),
            ("BodyMetalMT", Metal), ("a22m01_glass1", Glass), ("NL_NF_sky", Sky), ("g15m02_kooriM", Ice), ("a11m01_shadow01", Shadow),
            // a fountain's floor, a word with a wave in it, and a wall with windows
            ("funsui_yuka", Unknown), ("Dynamic_0", Unknown), ("M_g01m01_window01_wall", Unknown), ("seawall02", Unknown),
            ("Body", Unknown), ("", Unknown), ("00_1", Unknown),
        ];
        for (name, substance) in names {
            assert_eq!(Substance::of_material(name), substance, "{name}");
        }
    }

    #[test]
    fn names_keep_their_identity_and_do_not_run_together() {
        assert_eq!(StableId::material("a", "bc"), StableId::material("a", "bc"));
        assert_ne!(StableId::material("a", "bc"), StableId::material("ab", "c"));
        assert_ne!(StableId::material("a", "Body"), StableId::material("b", "Body"));
        // written down in a pack, it has to mean the same in every version
        assert_eq!(StableId::model("ChrGirl00"), StableId(0x44CE_525D_6161_CB2E));
    }

    #[test]
    fn nothing_known_changes_nothing() {
        let surface = Surface::UNKNOWN;
        assert!(!surface.casts_shadow.value && !surface.double_sided.value && !surface.role.is_known());
        assert_eq!((surface.receives_shadow.value, surface.ambient_occlusion.value), (Receiver::None, Receiver::None));
        assert_eq!((surface.reflectivity.value, surface.roughness.value, surface.emissive.value), (0.0, 1.0, 0.0));
        // a role that no name gives stays unknown, whatever the state
        let made = classify(&floor(false), &material(AlphaMode::Opaque), &IDENTITY);
        assert_eq!((made.role, made.layer, made.substance), (surface.role, surface.layer, surface.substance));
        assert_eq!(made.motion, surface.motion);
    }

    #[test]
    fn only_a_level_see_through_mesh_is_a_floor() {
        let see_through = material(AlphaMode::Blend);
        let receiver = |mesh: &MeshGeometry, material: &MaterialResource, transform: &[f32; 12]| {
            let surface = classify(mesh, material, transform);
            assert_eq!(surface.receives_shadow, surface.ambient_occlusion);
            surface.receives_shadow.value
        };
        assert_eq!(receiver(&floor(false), &see_through, &IDENTITY), Receiver::Floor);
        // seen from below it is one too
        let turned: [f32; 12] = std::array::from_fn(|i| if i / 4 == 1 { -IDENTITY[i] } else { IDENTITY[i] });
        assert_eq!(receiver(&floor(false), &see_through, &turned), Receiver::Floor);
        assert_eq!(receiver(&floor(false), &see_through, &UPRIGHT), Receiver::None);
        assert_eq!(receiver(&floor(true), &see_through, &IDENTITY), Receiver::None);
        let mut glow = see_through.clone();
        glow.blend.dst_color = crate::geometry::BlendFactor::One;
        assert_eq!(receiver(&floor(false), &glow, &IDENTITY), Receiver::None);
        assert_eq!(classify(&floor(false), &glow, &IDENTITY).coverage.value, Coverage::Tint);
        let mut over_all = see_through.clone();
        over_all.depth_test = None;
        assert_eq!(receiver(&floor(false), &over_all, &IDENTITY), Receiver::None);
        assert_eq!(receiver(&floor(false), &material(AlphaMode::Opaque), &UPRIGHT), Receiver::Solid);
    }

    #[test]
    fn what_blocks_light_casts_a_shadow() {
        let casts = |material: &MaterialResource| classify(&floor(false), material, &IDENTITY).casts_shadow;
        let cutout = material(AlphaMode::Mask { cutoff: 0.5 });
        assert!(casts(&material(AlphaMode::Opaque)).value && casts(&cutout).value);
        assert!(!casts(&material(AlphaMode::Blend)).value);
        let mut blended = material(AlphaMode::Blend);
        blended.depth_write = true;
        assert!(!casts(&blended).value);
        let mut behind = material(AlphaMode::Opaque);
        behind.depth_write = false;
        assert!(!casts(&behind).value);
        assert_eq!(casts(&cutout).origin, Origin::Inferred);

        let (mesh, solid) = (floor(false), material(AlphaMode::Opaque));
        let hidden = Facts { mesh: Some(&mesh), material: Some(&solid), is_hidden: true, ..Facts::default() };
        let hidden = Surface::classify(&hidden, &Overrides::default());
        assert_eq!((hidden.coverage.value, hidden.casts_shadow.value), (Coverage::Hidden, false));
        // particles have no mesh to cast one with
        let particles = Facts { material: Some(&solid), ..Facts::default() };
        assert!(!Surface::classify(&particles, &Overrides::default()).casts_shadow.value);
    }

    #[test]
    fn a_bodys_rigid_part_is_still_a_part_of_a_body() {
        let told = Told { class: Some(ModelClass::Skeletal), ..told("ChrDog00", "EyeMat") };
        let (mesh, solid) = (floor(false), material(AlphaMode::Opaque));
        let facts = Facts { told: Some(&told), mesh: Some(&mesh), material: Some(&solid), ..Facts::default() };
        let eye = Surface::classify(&facts, &Overrides::default());
        assert_eq!(eye.motion, Known::new(Motion::Jointed, Origin::Recovered));
        assert_eq!(eye.role, Known::new(Role::Character, Origin::Label));
        assert!(eye.role.value.is_figure() && !eye.is_skinned());
        // the bones decide, not the class
        let skinned = floor(true);
        let body = Surface::classify(&Facts { mesh: Some(&skinned), ..facts }, &Overrides::default());
        assert!(body.is_skinned());
    }

    #[test]
    fn a_shine_is_a_guess_at_a_mirror() {
        let mut shiny = material(AlphaMode::Opaque);
        assert_eq!(classify(&floor(false), &shiny, &IDENTITY).reflectivity.value, 0.0);
        shiny.texture_units[0] = unit(Mapping::Sphere, 5);
        let made = classify(&floor(false), &shiny, &IDENTITY);
        assert_eq!(made.reflects, Known::new(Reflects::Sphere, Origin::Recovered));
        assert_eq!(made.reflectivity, Known::new(0.70, Origin::Inferred));
        shiny.texture_units[1] = unit(Mapping::Cube, 6);
        assert_eq!(classify(&floor(false), &shiny, &IDENTITY).reflectivity.value, 0.80);
    }

    #[test]
    fn a_pack_beats_every_guess_and_a_materials_own_word_beats_its_textures() {
        let mut shiny = material(AlphaMode::Opaque);
        shiny.alpha_test = Some((CompareOp::Greater, 0.5));
        shiny.tev = Some(crate::geometry::TevState { stages: passing(), buffer_color: [0; 4] });
        shiny.texture_units = [unit(Mapping::Sphere, 5), unit(Mapping::Uv, 6), None];
        let (mesh, told) = (floor(false), told("ChrPit00", "Body"));
        let facts = Facts { told: Some(&told), mesh: Some(&mesh), material: Some(&shiny), ..Facts::default() };
        let says = |reflectivity| Override { reflectivity: Some(reflectivity), ..Override::default() };
        let mut overrides = Overrides::default();
        overrides.set_texture(TextureKey(9), says(1.0));
        assert_eq!(Surface::classify(&facts, &overrides).reflectivity.origin, Origin::Inferred);
        overrides.set_texture(TextureKey(5), says(0.0));
        assert_eq!(Surface::classify(&facts, &overrides).reflectivity, Known::new(0.0, Origin::Override));
        overrides.set_texture(TextureKey(6), says(0.25));
        assert_eq!(Surface::classify(&facts, &overrides).reflectivity.value, 0.25);
        let own = Override { reflectivity: Some(7.0), roughness: Some(f32::NAN), casts_shadow: Some(false), ..Override::default() };
        overrides.set_material(StableId::material("ChrPit00", "Body"), own);
        let made = Surface::classify(&facts, &overrides);
        assert_eq!((made.reflectivity.value, made.casts_shadow.value), (1.0, false));
        assert_eq!(made.roughness, Surface::UNKNOWN.roughness);
        assert_eq!(made.emissive.origin, Origin::Default);
    }

    /// combiners that change nothing
    fn passing() -> [crate::material::Stage; 6] {
        use crate::material::{Combine, Operation, Source, Stage};
        let pass = Combine { operation: Operation::Replace, sources: [Source::Previous; 3], operands: [0; 3], scale: 1 };
        [Stage { color: pass, alpha: pass, constant: [0; 4], to_buffer: [false; 2] }; 6]
    }

    #[test]
    fn each_property_is_decided_by_the_first_that_says_something() {
        let (mesh, mut paint) = (floor(false), material(AlphaMode::Opaque));
        paint.tev = Some(crate::geometry::TevState { stages: passing(), buffer_color: [0; 4] });
        paint.texture_units = [unit(Mapping::Sphere, 5), unit(Mapping::Uv, 6), None];
        let told = told("ChrPit00", "Body");
        let facts = Facts { told: Some(&told), mesh: Some(&mesh), material: Some(&paint), ..Facts::default() };
        let body = StableId::material("ChrPit00", "Body");
        let mut overrides = Overrides::default();
        let game = Surface::classify(&facts, &overrides);

        // the shinier of two textures, and a no before a yes, in either order
        let shiny = Override { reflectivity: Some(0.6), roughness: Some(0.2), casts_shadow: Some(true), ..Override::default() };
        let matt = Override { reflectivity: Some(0.1), roughness: Some(0.9), casts_shadow: Some(false), ..Override::default() };
        for [first, second] in [[shiny, matt], [matt, shiny]] {
            overrides.set_texture(TextureKey(5), first);
            overrides.set_texture(TextureKey(6), second);
            let made = Surface::classify(&facts, &overrides);
            assert_eq!((made.reflectivity.value, made.roughness.value, made.casts_shadow.value), (0.6, 0.2, false));
            assert_eq!(made.visible_to_rays, game.visible_to_rays);
        }

        // the material's own entry wins where it says something, and a number that is none says nothing
        let own = Override { reflectivity: Some(f32::NAN), roughness: Some(7.0), ..Override::default() };
        overrides.set_material(body, own);
        let made = Surface::classify(&facts, &overrides);
        assert_eq!((made.reflectivity.value, made.roughness.value, made.casts_shadow.value), (0.6, 1.0, false));

        // what is taken back leaves nothing behind
        overrides.set_material(body, Override::default());
        overrides.set_texture(TextureKey(5), Override::default());
        overrides.set_texture(TextureKey(6), Override::default());
        assert!(overrides.is_empty());
        assert_eq!(Surface::classify(&facts, &overrides), game);
    }

    #[test]
    fn shadows_and_rays_are_told_apart() {
        let (mesh, paint) = (floor(false), material(AlphaMode::Opaque));
        let told = told("stg_a", "Wall");
        let facts = Facts { told: Some(&told), mesh: Some(&mesh), material: Some(&paint), ..Facts::default() };
        for (casts, seen) in [(Some(false), None), (None, Some(false))] {
            let mut overrides = Overrides::default();
            let own = Override { casts_shadow: casts, visible_to_rays: seen, ..Override::default() };
            overrides.set_material(StableId::material("stg_a", "Wall"), own);
            let made = Surface::classify(&facts, &overrides);
            assert_eq!((made.casts_shadow.value, made.visible_to_rays.value), (casts.is_none(), seen.is_none()));
            assert_eq!(made.receives_shadow.value, Receiver::Solid);
        }
    }
}
