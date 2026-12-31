//! How the scene lights and fogs one draw. Everything here is in world space, so any
//! camera can use it. The game keeps lights in view space and turns them each frame.
//!
//! [`Light::decode`] knows what the game's materials use: up to two lights, tables for their
//! highlights, reflections, alpha and distance, and normal maps. It refuses anything else instead of guessing.

use std::sync::Arc;

use crate::material::Unknown;

/// Values, each with the step to the next one: 256 for light, [`FOG_ENTRIES`] for fog.
#[derive(Clone, Debug, PartialEq)]
pub struct Table<const N: usize = 256>(pub Box<[[f32; 2]; N]>);

pub const FOG_ENTRIES: usize = 128;
pub type FogTable = Table<FOG_ENTRIES>;

impl FogTable {
    /// From the words the PICA200 is sent: a signed 13-bit step, then an 11-bit value.
    pub fn decode_fog(words: &[u32; FOG_ENTRIES]) -> FogTable {
        Table(Box::new(words.map(|word| {
            let step = (word << 19) as i32 >> 19;
            [(word >> 13 & 0x7FF) as f32 / 2048.0, step as f32 / 2048.0]
        })))
    }
}

impl Table {
    /// From the words the PICA200 is sent: a 12-bit value, then 11 bits and a sign for the step.
    pub fn decode(words: &[u32; 256]) -> Table {
        Table(Box::new(words.map(|word| {
            let step = (word >> 12 & 0x7FF) as f32 / 2047.0;
            let step = if word >> 23 & 1 != 0 { -step } else { step };
            [(word & 0xFFF) as f32 / 4095.0, step]
        })))
    }
}

/// The cosine a table is read by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    NormalHalf,
    ViewHalf,
    NormalView,
    LightNormal,
    /// the light and [`Light::spot`]
    LightSpot,
    /// Always 0. The PICA200 has the tangent's cosine only in a table layout the game does not use.
    Zero,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lookup {
    pub table: Arc<Table>,
    pub input: Input,
    /// The table covers 0 to 1. If not, -1 to 1 with the negative half last.
    pub positive: bool,
    pub scale: f32,
}

/// The texture unit whose color is the surface's normal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NormalMap {
    pub unit: u8,
    /// only x and y are stored
    pub rebuild_z: bool,
}

/// The PICA200's numbers of a light's tables: the two distributions, Fresnel, then the
/// reflections' red, green and blue.
pub const TABLES: [usize; 6] = [0, 1, 3, 6, 5, 4];

/// Makes a light weaker with the distance.
#[derive(Clone, Debug, PartialEq)]
pub struct Attenuation {
    pub table: Arc<Table>,
    /// The table covers 0 to 1, which is this plus the distance times `scale`.
    pub bias: f32,
    pub scale: f32,
}

/// how many lights one draw may have
pub const MOST_SOURCES: usize = 2;

/// One light on one material, whose colors are multiplied in already.
#[derive(Clone, Debug, PartialEq)]
pub struct LightSource {
    /// toward a light without a place
    pub direction: [f32; 3],
    pub place: Option<[f32; 3]>,
    /// what it shines along, reversed
    pub spot: [f32; 3],
    pub attenuation: Option<Attenuation>,
    pub diffuse: [f32; 3],
    /// the light's own
    pub ambient: [f32; 3],
    pub specular: [[f32; 3]; 2],
    /// divides that specular color by the half vector's squared length
    pub geometric: [bool; 2],
    /// lights the back too
    pub two_sided: bool,
}

/// The lights on one material and what they share. Their colors add up.
#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    /// from one to [`MOST_SOURCES`]
    pub sources: Vec<LightSource>,
    /// the scene's, which no distance weakens
    pub global_ambient: [f32; 3],
    /// By [`TABLES`]. The first two scale a specular color each, by 1 without one. The last three
    /// scale the second color's red, green and blue: 1 without red's, and red's without their own.
    pub lookups: [Option<Lookup>; TABLES.len()],
    /// the third table's value for the last light is the alpha of the diffuse color, and of the specular one
    pub fresnel: [bool; 2],
    /// no highlights where the light does not reach
    pub clamp_highlights: bool,
    pub normal_map: Option<NormalMap>,
}

/// Light from the sky and the ground, added to each vertex's color.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hemisphere {
    pub ground: [f32; 3],
    pub sky: [f32; 3],
    /// toward the sky
    pub up: [f32; 3],
    /// The share of sky is this times one plus the normal's cosine with `up`.
    pub bias: f32,
}

/// Fog by the depth the game's own camera would store. Another camera gets the
/// same fog at the same distance.
#[derive(Clone, Debug, PartialEq)]
pub struct Fog {
    pub color: [f32; 3],
    /// how much of the draw's own color is left, from depth 0 to 1
    pub table: Arc<FogTable>,
    /// The table starts at depth 1.
    pub flipped: bool,
    /// The depth is the first row times (view z, 1), divided by the same of the second.
    pub depth: [[f32; 2]; 2],
}

/// What the scene gives a draw besides its mesh and material.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrawEnvironment {
    /// what it is drawn with if not the Eye's own camera, as where menus place their parts apart
    pub camera: Option<DrawCamera>,
    pub light: Option<Light>,
    pub hemisphere: Option<Hemisphere>,
    /// Row-major 3x4 matrix from the world to a projected texture's coordinates, the third dividing the others.
    pub projector: Option<[f32; 12]>,
    /// the same for the second texture unit
    pub second_projector: Option<[f32; 12]>,
    pub fog: Option<Fog>,
}

/// Row-major, as a [`CameraSample`](crate::CameraSample) has them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawCamera {
    pub view: [f32; 12],
    pub projection: [f32; 16],
    /// the left, top, right and bottom of the only part of the picture it shows, as shares of it
    pub clip: Option<[f32; 4]>,
}

impl DrawEnvironment {
    pub fn is_finite(&self) -> bool {
        let ambient = self.light.iter().map(|l| l.global_ambient);
        let sources = self.light.iter().flat_map(|l| &l.sources);
        let light = sources.flat_map(|l| {
            [
                l.direction,
                l.place.unwrap_or_default(),
                l.spot,
                l.attenuation
                    .as_ref()
                    .map_or([0.0; 3], |a| [a.bias, a.scale, 0.0]),
                l.diffuse,
                l.ambient,
                l.specular[0],
                l.specular[1],
            ]
        });
        let hemisphere = self.hemisphere.iter();
        let hemisphere = hemisphere.flat_map(|h| [h.ground, h.sky, h.up, [h.bias; 3]]);
        light
            .chain(ambient)
            .chain(hemisphere)
            .flatten()
            .all(f32::is_finite)
            && [self.projector, self.second_projector]
                .iter()
                .flatten()
                .flatten()
                .all(|v| v.is_finite())
            && (self.camera.iter())
                .flat_map(|camera| {
                    camera
                        .view
                        .iter()
                        .chain(&camera.projection)
                        .chain(camera.clip.iter().flatten())
                })
                .all(|v| v.is_finite())
            && self.fog.iter().all(|fog| {
                let depth = fog.depth.as_flattened();
                fog.color.iter().chain(depth).all(|v| v.is_finite())
            })
    }
}

/// Turns a direction from the view of a row-major 3x4 view matrix to the world.
pub fn to_world(view: &[f32; 12], v: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| view[i] * v[0] + view[4 + i] * v[1] + view[8 + i] * v[2])
}

const LIGHTS: usize = 0x140;
const GLOBAL_AMBIENT: usize = 0x1C0;
const COUNT: usize = 0x1C2;
const CONFIG: usize = 0x1C3;
const DISABLED: usize = 0x1C4;
const ABSOLUTE: usize = 0x1D0;
const INPUT: usize = 0x1D1;
const SCALE: usize = 0x1D2;
const SLOTS: usize = 0x1D9;

/// The PICA200's numbers of the lights that are on.
fn numbers(read: impl Fn(usize) -> u32) -> impl Iterator<Item = usize> {
    let slots = read(SLOTS);
    (0..=read(COUNT) & 7).map(move |slot| (slots >> (slot * 4) & 7) as usize)
}

impl Light {
    /// Whether the light reads a table of [`TABLES`], or the one of its distance, 16 and up.
    /// It has to be on, and in the layout.
    pub fn reads_table(read: impl Fn(usize) -> u32, number: usize) -> bool {
        let (config, disabled) = (read(CONFIG), read(DISABLED));
        let layout = config >> 4 & 15;
        let (off, known) = match number {
            0 => (16, layout != 1),
            1 => (17, !matches!(layout, 0 | 1 | 5)),
            // it also needs an alpha to replace
            3 => (19, !matches!(layout, 0 | 2 | 4) && config >> 2 & 3 != 0),
            6 => (20, layout != 3),
            5 => (21, matches!(layout, 4 | 5 | 8)),
            4 => (22, matches!(layout, 4 | 5 | 8)),
            // each light has its own
            16.. if numbers(&read).any(|light| light == number - 16) => (8 + number, true),
            _ => return false,
        };
        known && disabled >> off & 1 == 0
    }

    /// The registers [`Light::decode`] reads. The lights themselves are in blocks that 1D9 names.
    pub fn registers(read: impl Fn(usize) -> u32) -> Vec<usize> {
        let blocks = numbers(&read).map(|number| LIGHTS + number * 0x10);
        let mut all: Vec<usize> = blocks.flat_map(|block| block..block + 12).collect();
        all.extend([
            GLOBAL_AMBIENT,
            COUNT,
            CONFIG,
            DISABLED,
            ABSOLUTE,
            INPUT,
            SCALE,
            SLOTS,
        ]);
        all
    }

    /// `read` gives a register's value at the draw, `table` the PICA200's table of that number and
    /// `view` is the draw's view matrix.
    pub fn decode(
        read: impl Fn(usize) -> u32,
        table: impl Fn(usize) -> Option<Arc<Table>>,
        view: &[f32; 12],
    ) -> Result<Light, Unknown> {
        let refuse = |register| Unknown {
            register,
            value: read(register),
        };
        let require = |known: bool, register| if known { Ok(()) } else { Err(refuse(register)) };
        let (config, disabled) = (read(CONFIG), read(DISABLED));
        let layer = config >> 4 & 15;
        require((read(COUNT) & 7) < MOST_SOURCES as u32, COUNT)?;
        // no shadows, and only the table layouts the game has
        require(
            config & 1 == 0 && matches!(layer, 0 | 1 | 2 | 3 | 5),
            CONFIG,
        )?;
        let normal_map = match config >> 28 & 3 {
            // a map of tangents changes only what `Input::Zero` would be
            0 | 2 => None,
            1 => Some(NormalMap {
                unit: (config >> 22 & 3) as u8,
                rebuild_z: config >> 30 & 1 == 0,
            }),
            _ => return Err(refuse(CONFIG)),
        };
        require(normal_map.is_none_or(|map| map.unit < 3), CONFIG)?;

        let lookup = |number: usize| -> Result<Option<Lookup>, Unknown> {
            if !Light::reads_table(&read, number) {
                return Ok(None);
            }
            let field = |register| read(register) >> (number * 4) & 7;
            Ok(Some(Lookup {
                table: table(number).ok_or(refuse(DISABLED))?,
                input: match field(INPUT) {
                    0 => Input::NormalHalf,
                    1 => Input::ViewHalf,
                    2 => Input::NormalView,
                    3 => Input::LightNormal,
                    4 => Input::LightSpot,
                    5 => Input::Zero,
                    _ => return Err(refuse(INPUT)),
                },
                positive: field(ABSOLUTE) & 2 == 0,
                scale: match field(SCALE) {
                    0 => 1.0,
                    1 => 2.0,
                    2 => 4.0,
                    3 => 8.0,
                    6 => 0.25,
                    7 => 0.5,
                    _ => return Err(refuse(SCALE)),
                },
            }))
        };
        let color = |register| {
            let value = read(register);
            [20, 10, 0].map(|low| (value >> low & 0x3FF) as f32 / 255.0)
        };
        let source = |number: usize| -> Result<LightSource, Unknown> {
            let block = LIGHTS + number * 0x10;
            // no light that shines in a cone, for which three layouts have a table
            let spotlight = !matches!(layer, 2 | 3) && disabled >> (8 + number) & 1 == 0;
            require(!spotlight, DISABLED)?;
            let flags = read(block + 9);
            let place = [
                half(read(block + 4)),
                half(read(block + 4) >> 16),
                half(read(block + 5)),
            ];
            let length = place.iter().map(|v| v * v).sum::<f32>().sqrt();
            let directional = flags & 1 != 0;
            // the distance to nowhere
            let weakened = Light::reads_table(&read, 16 + number);
            require(!(directional && weakened), DISABLED)?;
            require(length.is_finite(), block + 4)?;
            let spot = [
                fixed(read(block + 6)),
                fixed(read(block + 6) >> 16),
                fixed(read(block + 7)),
            ];
            let attenuation = match weakened {
                true => Some(Attenuation {
                    table: table(16 + number).ok_or(refuse(DISABLED))?,
                    bias: float20(read(block + 10)),
                    scale: float20(read(block + 11)),
                }),
                false => None,
            };
            Ok(LightSource {
                // from nowhere until the game sets it: such a light only gives its ambient
                direction: match directional && length > 0.0 {
                    true => to_world(view, place.map(|v| v / length)),
                    false => [0.0; 3],
                },
                place: (!directional)
                    .then(|| to_world(view, [0, 1, 2].map(|i| place[i] - view[i * 4 + 3]))),
                spot: to_world(view, spot),
                attenuation,
                diffuse: color(block + 2),
                ambient: color(block + 3),
                specular: [color(block), color(block + 1)],
                geometric: [flags & 4 != 0, flags & 8 != 0],
                two_sided: flags & 2 != 0,
            })
        };
        let mut lookups = [const { None }; TABLES.len()];
        for (made, number) in lookups.iter_mut().zip(TABLES) {
            *made = lookup(number)?;
        }
        Ok(Light {
            sources: numbers(&read).map(source).collect::<Result<_, _>>()?,
            global_ambient: color(GLOBAL_AMBIENT),
            lookups,
            fresnel: [config & 4 != 0, config & 8 != 0],
            clamp_highlights: config >> 27 & 1 != 0,
            normal_map,
        })
    }
}

const FOG_MODE: usize = 0x0E0;
const FOG_COLOR: usize = 0x0E1;
const DEPTH_SCALE: usize = 0x04D;
const DEPTH_OFFSET: usize = 0x04E;
const DEPTH_PLAIN: usize = 0x06D;

impl Fog {
    /// The registers [`Fog::decode`] reads.
    pub const REGISTERS: [usize; 5] = [FOG_MODE, FOG_COLOR, DEPTH_SCALE, DEPTH_OFFSET, DEPTH_PLAIN];

    /// `None` if the draw has no fog. `rows` are the last two of the projection, for z and w.
    pub fn decode(
        read: impl Fn(usize) -> u32,
        table: Option<Arc<FogTable>>,
        rows: [[f32; 4]; 2],
    ) -> Result<Option<Fog>, Unknown> {
        let refuse = |register| Unknown {
            register,
            value: read(register),
        };
        let mode = read(FOG_MODE);
        match mode & 7 {
            0 => return Ok(None),
            5 => {}
            // gas
            _ => return Err(refuse(FOG_MODE)),
        }
        let table = table.ok_or(refuse(FOG_MODE))?;
        // the depth may only depend on the distance
        let [z, w] = rows;
        if [z[0], z[1], w[0], w[1]] != [0.0; 4] {
            return Err(refuse(DEPTH_SCALE));
        }
        let (scale, offset) = (float24(read(DEPTH_SCALE)), float24(read(DEPTH_OFFSET)));
        let stored = [2, 3].map(|i| scale * z[i] + offset * w[i]);
        let divided = read(DEPTH_PLAIN) & 1 != 0;
        let [r, g, b, _] = read(FOG_COLOR).to_le_bytes();
        Ok(Some(Fog {
            color: [r, g, b].map(|c| f32::from(c) / 255.0),
            table,
            flipped: mode >> 16 & 1 != 0,
            // else the depth is multiplied by w, which undoes the division
            depth: [stored, if divided { [w[2], w[3]] } else { [0.0, 1.0] }],
        }))
    }
}

/// A float with 16 bits of fraction and 7 of exponent.
fn float24(bits: u32) -> f32 {
    let sign = (bits >> 23 & 1) << 31;
    if bits & 0x7F_FFFF == 0 {
        return f32::from_bits(sign);
    }
    f32::from_bits(sign | ((bits >> 16 & 0x7F) + 64) << 23 | (bits & 0xFFFF) << 7)
}

/// A float with 12 bits of fraction and 7 of exponent.
fn float20(bits: u32) -> f32 {
    float24((bits & 0xF_FFFF) << 4)
}

/// A number with 11 bits of fraction, a whole bit and a sign.
fn fixed(bits: u32) -> f32 {
    ((bits << 19) as i32 >> 19) as f32 / 2047.0
}

/// A float with 10 bits of fraction and 5 of exponent, the least exponent being like any other.
fn half(bits: u32) -> f32 {
    let bits = bits & 0xFFFF;
    let sign = (bits >> 15) << 31;
    if bits & 0x7FFF == 0 {
        return f32::from_bits(sign);
    }
    f32::from_bits(sign | ((bits >> 10 & 31) + 112) << 23 | (bits & 0x3FF) << 13)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Pit's face in the land battle
    fn face() -> HashMap<usize, u32> {
        HashMap::from([
            (0x140, 0x04D1_344D),
            (0x141, 0x0541_1839),
            (0x142, 0x04D1_344D),
            // toward (0, 0.6, 0.8)
            (0x144, 0x38CD_0000),
            (0x145, 0x0000_3A66),
            (0x149, 5),
            (0x1C3, 0x8000_0420),
            (0x1C4, 0xFF7C_FFFF),
            (0x1D1, 0x23),
            (0x1D2, 0x13),
        ])
    }

    fn decode(registers: &HashMap<usize, u32>) -> Result<Light, Unknown> {
        // a view that looks along the world's x axis
        let view = [0., 0., -1., 5., 0., 1., 0., 6., 1., 0., 0., 7.];
        let table = Arc::new(Table::decode(&[0; 256]));
        Light::decode(
            |register| registers.get(&register).copied().unwrap_or(0),
            |_| Some(table.clone()),
            &view,
        )
    }

    #[test]
    fn a_light_decodes_into_the_world() {
        let light = decode(&face()).unwrap();
        let [source] = &light.sources[..] else {
            panic!("other lights");
        };
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
        assert!(
            near(source.direction, [0.8, 0.6, 0.0]),
            "{:?}",
            source.direction
        );
        assert!(near(source.diffuse, [77. / 255.; 3]));
        assert!(source.place.is_none() && source.attenuation.is_none());
        assert_eq!(source.geometric, [true, false]);
        assert!(!source.two_sided && !light.clamp_highlights && light.normal_map.is_none());
        let [Some(first), Some(second), None, None, None, None] = light.lookups else {
            panic!("other tables");
        };
        assert_eq!((first.input, first.scale), (Input::LightNormal, 8.0));
        assert_eq!((second.input, second.scale), (Input::NormalView, 2.0));
        assert!(first.positive && second.positive);
    }

    #[test]
    fn the_first_layout_has_one_table() {
        let mut registers = face();
        registers.insert(0x1C3, 0x9040_0400);
        let light = decode(&registers).unwrap();
        assert!(light.lookups[0].is_some() && light.lookups[1].is_none());
        let map = NormalMap {
            unit: 1,
            rebuild_z: true,
        };
        assert_eq!(light.normal_map, Some(map));
    }

    #[test]
    fn each_layout_has_its_own_tables() {
        // every table on, and both alphas
        for (layout, want) in [
            (0, [true, false, false, true, false, false]),
            (1, [false, false, true, true, false, false]),
            (2, [true, true, false, true, false, false]),
            (3, [true, true, true, false, false, false]),
            (5, [true, false, true, true, true, true]),
        ] {
            let mut registers = face();
            registers.extend([(0x1C3, 0x8000_040C | layout << 4), (0x1C4, 0xFF00_FFFF)]);
            let light = decode(&registers).unwrap();
            assert_eq!(light.lookups.each_ref().map(Option::is_some), want);
            assert_eq!(light.fresnel, [true; 2]);
        }
        // Fresnel without an alpha is not read, and each table has its own settings
        let mut registers = face();
        registers.extend([
            (0x1C3, 0x8000_0450),
            (0x1C4, 0xFF00_FFFF),
            (0x1D1, 0x0123_0000),
        ]);
        let light = decode(&registers).unwrap();
        assert!(light.lookups[2].is_none());
        let inputs = [3, 4, 5].map(|i| light.lookups[i].as_ref().unwrap().input);
        assert_eq!(
            inputs,
            [Input::ViewHalf, Input::NormalView, Input::LightNormal]
        );
    }

    #[test]
    fn a_light_with_a_place_decodes_into_the_world() {
        let mut registers = face();
        registers.extend([
            // at 1, 2 and -4 in the view, shining along its -y
            (0x144, 0x4000_3C00),
            (0x145, 0xC400),
            (0x146, 0x07FF_0000),
            (0x149, 4),
            // weaker from 0.25 on, by 0.5
            (0x14A, 0x3_D000),
            (0x14B, 0x3_E000),
            (0x1C4, 0xFE7C_FFFF),
            (0x1D1, 0x54),
        ]);
        let light = decode(&registers).unwrap();
        // the view turns x, y, z into -z, y, x and then moves by 5, 6, 7
        let source = &light.sources[0];
        assert_eq!(source.place, Some([-11.0, -4.0, 4.0]));
        assert_eq!(source.spot, [0.0, 1.0, 0.0]);
        let weaker = source.attenuation.as_ref().unwrap();
        assert_eq!([weaker.bias, weaker.scale], [0.25, 0.5]);
        let inputs = [0, 1].map(|i| light.lookups[i].as_ref().unwrap().input);
        assert_eq!(inputs, [Input::LightSpot, Input::Zero]);
        // another light's table is not its own
        assert!(!Light::reads_table(
            |register| registers.get(&register).copied().unwrap_or(0),
            17
        ));
    }

    #[test]
    fn two_lights_decode_in_their_order() {
        let mut registers = face();
        // light 3, which is green and shines from behind, then light 0
        registers.extend([
            (0x1C2, 1),
            (0x1D9, 0x03),
            (0x172, 0xFF << 10),
            (0x175, 0xBC00),
            (0x179, 3),
        ]);
        let read = |register: usize| registers.get(&register).copied().unwrap_or(0);
        let light = decode(&registers).unwrap();
        let [first, second] = &light.sources[..] else {
            panic!("other lights");
        };
        assert_eq!(first.diffuse, [0.0, 1.0, 0.0]);
        assert_eq!(first.direction, [-1.0, 0.0, 0.0]);
        assert!(first.two_sided && !second.two_sided);
        assert_eq!(*second, decode(&face()).unwrap().sources[0]);
        let needed = Light::registers(read);
        assert!([0x142, 0x172, 0x179].iter().all(|r| needed.contains(r)));
    }

    #[test]
    fn a_light_that_is_not_set_yet_shines_from_nowhere() {
        // the AR viewer's first pictures of an Idol have it at minus zero
        let mut registers = face();
        registers.extend([(0x144, 0x8000_8000), (0x145, 0)]);
        let (unset, set) = (decode(&registers).unwrap(), decode(&face()).unwrap());
        assert_eq!(unset.sources[0].direction, [0.0; 3]);
        assert_eq!(unset.sources[0].place, None);
        assert_eq!(unset.sources[0].ambient, set.sources[0].ambient);
    }

    #[test]
    fn what_was_never_seen_is_refused() {
        for (register, value) in [
            (0x1C2, 2),           // three lights
            (0x1C3, 0x8000_0421), // shadows
            (0x1C3, 0x8000_0440), // another table layout
            (0x1C3, 0xB000_0420), // another use of bump maps
            (0x1C4, 0xFE7C_FFFF), // a distance without a place
            (0x1D1, 0x26),
            (0x1D2, 0x14),
        ] {
            let mut registers = face();
            registers.insert(register, value);
            assert_eq!(decode(&registers), Err(Unknown { register, value }));
        }
        // Fresnel read by what the PICA200 does not have
        let mut fresnel = face();
        fresnel.extend([(0x1C3, 0x8000_0434), (0x1C4, 0xFF74_FFFF), (0x1D1, 0x6023)]);
        assert!(decode(&fresnel).is_err());
        let mut spotlight = face();
        spotlight.extend([(0x1C3, 0x8000_0400), (0x1C4, 0xFF7E_FEFF)]);
        assert!(decode(&spotlight).is_err());
    }

    #[test]
    fn fog_decodes_into_view_distance() {
        let table = Arc::new(FogTable::decode_fog(&[0; FOG_ENTRIES]));
        let projection = [[0.0, 0.0, 0.25, -10.0], [0.0, 0.0, -1.0, 0.0]];
        // a depth of -1 times z / w, plus 0.5
        let registers = |mode, plain| {
            move |register| match register {
                0x0E0 => mode,
                0x0E1 => 0xFF33_FF00,
                0x04D => 0xBF_0000,
                0x04E => 0x3E_0000,
                0x06D => plain,
                _ => 0,
            }
        };
        let read =
            |mode, plain, rows| Fog::decode(registers(mode, plain), Some(table.clone()), rows);
        let fog = read(0x1_0005, 1, projection).unwrap().unwrap();
        assert_eq!((fog.color, fog.flipped), ([0.0, 1.0, 0.2], true));
        let at = |fog: &Fog, z: f32| {
            let [above, below] = fog.depth.map(|[a, b]| a * z + b);
            above / below
        };
        // z is -20 and w 40
        assert_eq!(at(&fog, -40.0), 1.0);
        let by_w = read(5, 0, projection).unwrap().unwrap();
        assert!(!by_w.flipped);
        assert_eq!(at(&by_w, -40.0), 40.0);

        assert_eq!(read(0x1_0000, 1, projection), Ok(None));
        assert!(read(7, 1, projection).is_err());
        assert!(Fog::decode(registers(5, 1), None, projection).is_err());
        assert!(read(5, 1, [[0.0, 0.1, 0.25, -10.0], projection[1]]).is_err());
    }

    #[test]
    fn fog_words_decode() {
        let mut words = [0; FOG_ENTRIES];
        words[1] = 0x400 << 13 | 0x200;
        words[2] = 0x7FF << 13 | 0x1E00;
        let table = FogTable::decode_fog(&words).0;
        assert_eq!(table[1], [0.5, 0.25]);
        assert_eq!(table[2], [2047.0 / 2048.0, -0.25]);
    }

    #[test]
    fn table_words_decode() {
        let mut words = [0; 256];
        words[1] = 0xFFF | 0x7FF << 12;
        words[2] = 1 << 23 | 0x7FF << 12;
        let table = Table::decode(&words).0;
        assert_eq!(table[..3], [[0.0, 0.0], [1.0, 1.0], [0.0, -1.0]]);
    }
}
