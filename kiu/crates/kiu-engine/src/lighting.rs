//! How the scene lights and fogs one draw. Everything here is in world space, so any
//! camera can use it. The game keeps lights in view space and turns them each frame.
//!
//! [`Light::decode`] knows only what Chapter 1's battles use: one directional light, two
//! specular tables and normal maps. It refuses anything else instead of guessing.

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

/// One directional light on one material, whose colors are multiplied in already.
#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    /// toward the light
    pub direction: [f32; 3],
    pub diffuse: [f32; 3],
    pub ambient: [f32; 3],
    pub specular: [[f32; 3]; 2],
    /// scales each specular color, by 1 without one
    pub lookups: [Option<Lookup>; 2],
    /// divides that specular color by the half vector's squared length
    pub geometric: [bool; 2],
    /// lights the back too
    pub two_sided: bool,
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
    pub light: Option<Light>,
    pub hemisphere: Option<Hemisphere>,
    /// Row-major 3x4 matrix from the world to a projected texture's coordinates, the third dividing the others.
    pub projector: Option<[f32; 12]>,
    pub fog: Option<Fog>,
}

impl DrawEnvironment {
    pub fn is_finite(&self) -> bool {
        let light = self.light.iter().flat_map(|l| {
            [
                l.direction,
                l.diffuse,
                l.ambient,
                l.specular[0],
                l.specular[1],
            ]
        });
        let hemisphere = self.hemisphere.iter();
        let hemisphere = hemisphere.flat_map(|h| [h.ground, h.sky, h.up, [h.bias; 3]]);
        light.chain(hemisphere).flatten().all(f32::is_finite)
            && self.projector.iter().flatten().all(|v| v.is_finite())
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

impl Light {
    /// The registers [`Light::decode`] reads. The light itself is in a block that 1D9 names.
    pub fn registers(read: impl Fn(usize) -> u32) -> Vec<usize> {
        let block = LIGHTS + (read(SLOTS) as usize & 7) * 0x10;
        let mut all: Vec<usize> = (block..block + 12).collect();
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
        let number = read(SLOTS) as usize & 7;
        let block = LIGHTS + number * 0x10;
        let layer = config >> 4 & 15;
        require(read(COUNT) & 7 == 0, COUNT)?;
        // no shadows, and no table layout but the first and third
        require(config & 1 == 0 && matches!(layer, 0 | 2), CONFIG)?;
        // no tables for reflected colors or distance. The first layout has one for a spotlight too.
        let spotlight = layer == 0 && disabled >> (8 + number) & 1 == 0;
        require(
            disabled >> 20 & 7 == 7 && disabled >> (24 + number) & 1 != 0 && !spotlight,
            DISABLED,
        )?;
        let flags = read(block + 9);
        require(flags & 1 != 0, block + 9)?;
        let normal_map = match config >> 28 & 3 {
            0 => None,
            1 => Some(NormalMap {
                unit: (config >> 22 & 3) as u8,
                rebuild_z: config >> 30 & 1 == 0,
            }),
            _ => return Err(refuse(CONFIG)),
        };
        require(normal_map.is_none_or(|map| map.unit < 3), CONFIG)?;

        let lookup = |number: usize| -> Result<Option<Lookup>, Unknown> {
            if disabled >> (16 + number) & 1 != 0 || (number == 1 && layer != 2) {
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
        let place = [
            half(read(block + 4)),
            half(read(block + 4) >> 16),
            half(read(block + 5)),
        ];
        let length = place.iter().map(|v| v * v).sum::<f32>().sqrt();
        require(length > 0.0 && length.is_finite(), block + 4)?;
        let (own, global) = (color(block + 3), color(GLOBAL_AMBIENT));
        Ok(Light {
            direction: to_world(view, place.map(|v| v / length)),
            diffuse: color(block + 2),
            ambient: std::array::from_fn(|i| own[i] + global[i]),
            specular: [color(block), color(block + 1)],
            lookups: [lookup(0)?, lookup(1)?],
            geometric: [flags & 4 != 0, flags & 8 != 0],
            two_sided: flags & 2 != 0,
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
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
        assert!(
            near(light.direction, [0.8, 0.6, 0.0]),
            "{:?}",
            light.direction
        );
        assert!(near(light.diffuse, [77. / 255.; 3]));
        assert_eq!(light.geometric, [true, false]);
        assert!(!light.two_sided && !light.clamp_highlights && light.normal_map.is_none());
        let [first, second] = light.lookups.map(Option::unwrap);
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
    fn what_was_never_seen_is_refused() {
        for (register, value) in [
            (0x1C2, 1),           // two lights
            (0x149, 4),           // a light with a place
            (0x1C3, 0x8000_0421), // shadows
            (0x1C3, 0x8000_0410), // another table layout
            (0x1C3, 0xA000_0420), // tangent maps
            (0x1C4, 0xFF6C_FFFF), // a table for reflected red
            (0x1C4, 0xFE7C_FFFF), // attenuation
            (0x1D1, 0x24),        // a spotlight's cosine
            (0x1D2, 0x14),
            (0x144, 0),
        ] {
            let mut registers = face();
            registers.insert(register, value);
            if register == 0x144 {
                registers.insert(0x145, 0);
            }
            assert_eq!(decode(&registers), Err(Unknown { register, value }));
        }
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
