//! What a material asks of the GPU, decoded from the PICA200 register values
//! it sets. Lights, fog and the camera belong to the scene and are not here.

use crate::geometry::CompareOp;
use crate::mesh::Usage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compare {
    Never,
    Always,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cull {
    None,
    Front,
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendEquation {
    Add,
    Subtract,
    ReverseSubtract,
    Min,
    Max,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Factor {
    Zero,
    One,
    SourceColor,
    OneMinusSourceColor,
    TargetColor,
    OneMinusTargetColor,
    SourceAlpha,
    OneMinusSourceAlpha,
    TargetAlpha,
    OneMinusTargetAlpha,
    ConstantColor,
    OneMinusConstantColor,
    ConstantAlpha,
    OneMinusConstantAlpha,
    SourceAlphaSaturate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlendPart {
    pub equation: BlendEquation,
    pub source: Factor,
    pub target: Factor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Blend {
        color: BlendPart,
        alpha: BlendPart,
        constant: [u8; 4],
    },
    /// the PICA200's logic operation, 0 to 15
    Logic(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrap {
    Clamp,
    Border,
    Repeat,
    Mirror,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Texture {
    /// the PICA200's address, a key for the adapter to replace with an image
    pub address: u32,
    pub width: u32,
    pub height: u32,
    /// the PICA200's texture format, 0 to 13
    pub format: u8,
    /// levels past the first, as many as the unit may use
    pub mipmaps: u8,
    /// the level the unit starts from
    pub first_level: u8,
    pub wrap: [Wrap; 2],
    pub linear_magnify: bool,
    pub linear_minify: bool,
    pub linear_mipmaps: bool,
    pub bias: f32,
    pub border: [u8; 4],
    /// 0 for a plain picture, the others are cube, shadow and projected ones
    pub kind: u8,
    /// A cube's images, the first being `address`: +X, -X, +Y, -Y, +Z and -Z.
    pub faces: Option<[u32; 6]>,
}

impl Texture {
    /// How many sizes it has in memory, one after another. Each is half the last, and
    /// none is under 8 texels, the size of a tile.
    pub fn levels(&self) -> u32 {
        let halvings = (self.width | self.height).trailing_zeros();
        1 + u32::from(self.mipmaps).min(halvings.saturating_sub(3))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Primary,
    LightPrimary,
    LightSecondary,
    Texture0,
    Texture1,
    Texture2,
    Texture3,
    Buffer,
    Constant,
    Previous,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Replace,
    Modulate,
    Add,
    AddSigned,
    Interpolate,
    Subtract,
    Dot3Rgb,
    Dot3Rgba,
    MultiplyAdd,
    AddMultiply,
}

impl Operation {
    /// how many of a stage's sources it reads
    pub fn sources(self) -> usize {
        use Operation::*;
        match self {
            Replace => 1,
            Modulate | Add | AddSigned | Subtract | Dot3Rgb | Dot3Rgba => 2,
            Interpolate | MultiplyAdd | AddMultiply => 3,
        }
    }
}

/// How a stage makes its color or its alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Combine {
    pub operation: Operation,
    pub sources: [Source; 3],
    /// which channels of each source, as the PICA200 numbers them
    pub operands: [u8; 3],
    /// the result is multiplied by 1, 2 or 4
    pub scale: u8,
}

impl Combine {
    /// The sources the operation reads, with their operands. The rest may name anything.
    pub fn used(&self) -> impl Iterator<Item = (Source, u8)> + '_ {
        let used = self.sources.iter().zip(&self.operands);
        used.take(self.operation.sources()).map(|(&s, &o)| (s, o))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stage {
    pub color: Combine,
    pub alpha: Combine,
    pub constant: [u8; 4],
    /// the buffer takes this stage's color and alpha for the stages after the next
    pub to_buffer: [bool; 2],
}

/// Where a texture unit's coordinates come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mapping {
    /// the mesh's own
    Uv,
    Cube,
    /// made from the normal, for reflections
    Sphere,
    Projected,
}

impl Mapping {
    pub fn from_number(number: u32) -> Option<Mapping> {
        use Mapping::*;
        [Uv, Cube, Sphere, Projected].get(number as usize).copied()
    }
}

/// One texture unit's coordinates. The game changes the matrix to scroll a texture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coordinates {
    /// the mesh's set, [`Usage::Uv0`] to [`Usage::Uv2`]
    pub source: Usage,
    pub mapping: Mapping,
    /// three rows of four, multiplied by (u, v, 0, 1)
    pub matrix: [f32; 12],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StencilOperation {
    Keep,
    Zero,
    Replace,
    /// up to 255
    Increment,
    /// down to 0
    Decrement,
    Invert,
    IncrementWrap,
    DecrementWrap,
}

/// Compares and changes the number that each pixel has besides its depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Stencil {
    /// with `reference` on the left
    pub test: CompareOp,
    pub reference: u8,
    /// the bits that are compared
    pub compares: u8,
    /// the bits that may change
    pub writes: u8,
    /// if the test fails, if only the depth's does, and if both pass
    pub operations: [StencilOperation; 3],
}

impl Stencil {
    /// The game's materials do not set which bits may change, so `read` has to give the registers at the draw.
    pub fn decode(read: impl Fn(usize) -> u32) -> Option<Stencil> {
        let (test, operations) = (read(STENCIL_TEST), read(STENCIL_OPERATION));
        let [flags, writes, reference, compares] = test.to_le_bytes();
        let on = flags & 1 != 0;
        // a test that is off passes everywhere, but the operations still work
        if !on && (writes == 0 || operations & 0x777 == 0) {
            return None;
        }
        Some(Stencil {
            test: match on {
                true => compare(u32::from(flags) >> 4 & 7).into(),
                false => CompareOp::Always,
            },
            reference,
            compares,
            writes,
            operations: [0, 4, 8].map(|low| {
                [
                    StencilOperation::Keep,
                    StencilOperation::Zero,
                    StencilOperation::Replace,
                    StencilOperation::Increment,
                    StencilOperation::Decrement,
                    StencilOperation::Invert,
                    StencilOperation::IncrementWrap,
                    StencilOperation::DecrementWrap,
                ][operations as usize >> low & 7]
            }),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub cull: Cull,
    /// None draws whatever the depth is
    pub depth_test: Option<Compare>,
    pub depth_write: bool,
    pub color_write: [bool; 4],
    pub alpha_test: Option<(Compare, u8)>,
    pub output: Output,
    /// None when it neither tests nor changes anything
    pub stencil: Option<Stencil>,
    pub textures: [Option<Texture>; 3],
    /// which texture coordinates units 2 and 3 use, from 0x80
    pub unit2_uses_uv1: bool,
    pub stages: [Stage; 6],
    pub buffer: [u8; 4],
}

/// A register held a value the PICA200 gives no meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unknown {
    pub register: usize,
    pub value: u32,
}

const CULLING: usize = 0x040;
const TEXTURE_UNITS: usize = 0x080;
/// border color, then size, sampler, detail and address, and the format elsewhere
const UNITS: [(usize, usize); 3] = [(0x081, 0x08E), (0x091, 0x096), (0x099, 0x09E)];
const STAGES: [usize; 6] = [0x0C0, 0x0C8, 0x0D0, 0x0D8, 0x0F0, 0x0F8];
const STAGE_BUFFER: usize = 0x0E0;
const BUFFER_COLOR: usize = 0x0FD;
const COLOR_OPERATION: usize = 0x100;
const BLENDING: usize = 0x101;
const LOGIC: usize = 0x102;
const BLEND_COLOR: usize = 0x103;
const ALPHA_TEST: usize = 0x104;
const STENCIL_TEST: usize = 0x105;
const STENCIL_OPERATION: usize = 0x106;
const DEPTH_COLOR: usize = 0x107;

impl Material {
    /// Decodes only the active texture units, skipping TEV, blending, depth, and stencil state.
    pub fn decode_textures(read: impl Fn(usize) -> u32) -> Result<[Option<Texture>; 3], Unknown> {
        let units = read(TEXTURE_UNITS);
        let mut textures = [None; 3];
        for (unit, texture) in textures.iter_mut().enumerate() {
            if units >> unit & 1 != 0 {
                *texture = Some(texture_unit(unit, &read)?);
            }
        }
        Ok(textures)
    }

    /// `read` gives a register's value as it is when the mesh is drawn.
    pub fn decode(read: impl Fn(usize) -> u32) -> Result<Material, Unknown> {
        let bits =
            |register: usize, low: u32, count: u32| read(register) >> low & ((1 << count) - 1);
        let units = read(TEXTURE_UNITS);
        let textures = Self::decode_textures(&read)?;
        let mut stages = Vec::with_capacity(6);
        for (number, &at) in STAGES.iter().enumerate() {
            // the last two stages have nothing after the next to give a buffer to
            let to_buffer =
                [8, 12].map(|bit| number < 4 && bits(STAGE_BUFFER, bit + number as u32, 1) != 0);
            stages.push(Stage {
                color: combine(at, 0, &read)?,
                alpha: combine(at, 16, &read)?,
                constant: read(at + 3).to_le_bytes(),
                to_buffer,
            });
        }
        let output = if bits(COLOR_OPERATION, 8, 1) != 0 {
            let part = |equation, source| {
                Ok(BlendPart {
                    equation: blend_equation(read(BLENDING), equation)?,
                    source: factor(read(BLENDING), source)?,
                    target: factor(read(BLENDING), source + 4)?,
                })
            };
            Output::Blend {
                color: part(0, 16)?,
                alpha: part(8, 24)?,
                constant: read(BLEND_COLOR).to_le_bytes(),
            }
        } else {
            Output::Logic(bits(LOGIC, 0, 4) as u8)
        };
        let on = |register| read(register) & 1 != 0;
        Ok(Material {
            cull: match bits(CULLING, 0, 2) {
                0 => Cull::None,
                1 => Cull::Front,
                2 => Cull::Back,
                value => {
                    return Err(Unknown {
                        register: CULLING,
                        value,
                    });
                }
            },
            depth_test: on(DEPTH_COLOR).then(|| compare(bits(DEPTH_COLOR, 4, 3))),
            depth_write: bits(DEPTH_COLOR, 12, 1) != 0,
            color_write: [8, 9, 10, 11].map(|bit| bits(DEPTH_COLOR, bit, 1) != 0),
            alpha_test: on(ALPHA_TEST).then(|| {
                (
                    compare(bits(ALPHA_TEST, 4, 3)),
                    bits(ALPHA_TEST, 8, 8) as u8,
                )
            }),
            output,
            stencil: Stencil::decode(&read),
            textures,
            unit2_uses_uv1: units >> 13 & 1 != 0,
            stages: stages
                .try_into()
                .unwrap_or_else(|_| unreachable!("six stages")),
            buffer: read(BUFFER_COLOR).to_le_bytes(),
        })
    }

    /// Whether nothing of what was there shines through, where the vertices have this alpha.
    /// If that cannot be told, it is `false`.
    pub fn hides(&self, vertex_alpha: f32) -> bool {
        let Output::Blend { color, .. } = self.output else {
            return false;
        };
        let changes_all = self.color_write[..3] == [true; 3]
            && self.depth_test.is_none()
            && self.alpha_test.is_none()
            && self.stencil.is_none();
        if !changes_all || color.equation != BlendEquation::Add {
            return false;
        }
        // only the simple ways to make an alpha
        let mut alpha = None;
        for stage in &self.stages {
            let Combine {
                operation: Operation::Replace,
                sources: [source, ..],
                operands: [0, ..],
                scale: 1,
            } = stage.alpha
            else {
                alpha = None;
                continue;
            };
            alpha = match source {
                Source::Previous => alpha,
                Source::Primary => Some(vertex_alpha),
                Source::Constant => Some(f32::from(stage.constant[3]) / 255.0),
                _ => None,
            };
        }
        match color.target {
            Factor::Zero => true,
            Factor::SourceAlpha => alpha == Some(0.0),
            Factor::OneMinusSourceAlpha => alpha == Some(1.0),
            _ => false,
        }
    }
}

fn compare(value: u32) -> Compare {
    [
        Compare::Never,
        Compare::Always,
        Compare::Equal,
        Compare::NotEqual,
        Compare::Less,
        Compare::LessEqual,
        Compare::Greater,
        Compare::GreaterEqual,
    ][value as usize & 7]
}

fn pick<T: Copy>(table: &[T], register: usize, value: u32) -> Result<T, Unknown> {
    let found = table.get(value as usize).copied();
    found.ok_or(Unknown { register, value })
}

fn blend_equation(value: u32, low: u32) -> Result<BlendEquation, Unknown> {
    use BlendEquation::*;
    let table = [Add, Subtract, ReverseSubtract, Min, Max];
    pick(&table, BLENDING, value >> low & 7)
}

fn factor(value: u32, low: u32) -> Result<Factor, Unknown> {
    use Factor::*;
    let table = [
        Zero,
        One,
        SourceColor,
        OneMinusSourceColor,
        TargetColor,
        OneMinusTargetColor,
        SourceAlpha,
        OneMinusSourceAlpha,
        TargetAlpha,
        OneMinusTargetAlpha,
        ConstantColor,
        OneMinusConstantColor,
        ConstantAlpha,
        OneMinusConstantAlpha,
        SourceAlphaSaturate,
    ];
    pick(&table, BLENDING, value >> low & 15)
}

fn texture_unit(unit: usize, read: &impl Fn(usize) -> u32) -> Result<Texture, Unknown> {
    let (at, format) = UNITS[unit];
    let (size, sampler, detail) = (read(at + 1), read(at + 2), read(at + 3));
    let wrap = |low: u32| {
        use Wrap::*;
        pick(&[Clamp, Border, Repeat, Mirror], at + 2, sampler >> low & 7)
    };
    let format = pick(
        &core::array::from_fn::<u8, 14, _>(|i| i as u8),
        format,
        read(format) & 15,
    )?;
    // only the first unit has other kinds
    let kind = if unit == 0 {
        (sampler >> 28 & 7) as u8
    } else {
        0
    };
    let first = read(at + 4) & 0x0FFF_FFFF;
    // the other faces have the low 22 bits and share the rest
    let face = |i| match i {
        0 => first << 3,
        _ => (first & 0x0FC0_0000 | read(at + 4 + i) & 0x003F_FFFF) << 3,
    };
    Ok(Texture {
        address: first << 3,
        width: size >> 16 & 0x7FF,
        height: size & 0x7FF,
        format,
        mipmaps: (detail >> 16 & 15) as u8,
        first_level: (detail >> 24 & 15) as u8,
        wrap: [wrap(12)?, wrap(8)?],
        linear_magnify: sampler >> 1 & 1 != 0,
        linear_minify: sampler >> 2 & 1 != 0,
        linear_mipmaps: sampler >> 24 & 1 != 0,
        // 13 bits with a sign, 8 of them a fraction
        bias: ((detail << 19) as i32 >> 19) as f32 / 256.0,
        border: read(at).to_le_bytes(),
        kind,
        faces: (kind == 1).then(|| core::array::from_fn(face)),
    })
}

/// A stage's color settings are in the low halves of its registers, its alpha's in the high ones.
fn combine(at: usize, half: u32, read: &impl Fn(usize) -> u32) -> Result<Combine, Unknown> {
    use Operation::*;
    let field = |register: usize, low: u32, count: u32| read(register) >> low & ((1 << count) - 1);
    let mut sources = [Source::Primary; 3];
    for (i, source) in sources.iter_mut().enumerate() {
        let value = field(at, half + i as u32 * 4, 4);
        *source = match value {
            0 => Source::Primary,
            1 => Source::LightPrimary,
            2 => Source::LightSecondary,
            3 => Source::Texture0,
            4 => Source::Texture1,
            5 => Source::Texture2,
            6 => Source::Texture3,
            13 => Source::Buffer,
            14 => Source::Constant,
            15 => Source::Previous,
            _ => {
                return Err(Unknown {
                    register: at,
                    value,
                });
            }
        };
    }
    let operand = |i: u32| {
        // alpha's operands take three bits, not four, and start at bit 12
        let (low, count) = if half == 0 {
            (i * 4, 4)
        } else {
            (12 + i * 4, 3)
        };
        field(at + 1, low, count) as u8
    };
    let table = [
        Replace,
        Modulate,
        Add,
        AddSigned,
        Interpolate,
        Subtract,
        Dot3Rgb,
        Dot3Rgba,
        MultiplyAdd,
        AddMultiply,
    ];
    let scale = field(at + 4, half, 2);
    Ok(Combine {
        operation: pick(&table, at + 2, field(at + 2, half, 4))?,
        sources,
        operands: [operand(0), operand(1), operand(2)],
        scale: pick(&[1, 2, 4], at + 4, scale)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// values from no particular game, each field different from its neighbors
    fn registers(changes: &[(usize, u32)]) -> impl Fn(usize) -> u32 {
        let mut registers = vec![0; 0x200];
        for (register, value) in [
            (0x040, 2),
            (0x080, 0x0001_2001),
            (0x081, 0x4433_2211),
            (0x082, 0x0100_0080),
            (0x083, 0x0100_2104),
            (0x084, 0x0004_1F00),
            (0x085, 0x0309_4320),
            (0x08E, 12),
            (0x0C0, 0x0E30_0E31),
            (0x0C1, 0x0012_0432),
            (0x0C2, 0x0001_0008),
            (0x0C3, 0x0403_0201),
            (0x0C4, 0x0001_0002),
            (0x0E0, 0x0000_2100),
            (0x100, 0x00E4_0100),
            (0x101, 0x0176_0200),
            (0x103, 0xFF00_0000),
            (0x104, 0x0000_8061),
            (0x107, 0x0000_1F41),
        ]
        .iter()
        .chain(changes)
        {
            registers[*register] = *value;
        }
        move |register| registers[register]
    }

    #[test]
    fn a_fill_hides_what_was_there() {
        // six stages that pass on what came before, and all colors written
        let plain = [0x0C0, 0x0C8, 0x0D0, 0x0D8, 0x0F0, 0x0F8].map(|at| (at, 0x000F_000F));
        let plain = [
            &plain[..],
            &[
                (0x0C1, 0),
                (0x0C2, 0),
                (0x0C4, 0),
                (0x104, 0),
                (0x107, 0xF00),
            ],
        ]
        .concat();
        let hides = |changes: &[(usize, u32)], alpha| {
            let registers = registers(&[&plain, changes].concat());
            Material::decode(registers).unwrap().hides(alpha)
        };
        // the usual blending, with the vertices' alpha
        let faded = [(0x0C0, 0), (0x101, 0x0176 << 16)];
        assert!(hides(&faded, 1.0) && !hides(&faded, 0.9));
        let also = |change| [&faded[..], &[change]].concat();
        assert!(!hides(&also((0x107, 0xE00)), 1.0), "red stays");
        assert!(!hides(&also((0x104, 0x0061)), 1.0), "some may be left out");
        assert!(!hides(&also((0x101, 0x0176_0002)), 1.0), "it subtracts");
        assert!(!hides(&also((0x0C2, 1 << 16)), 1.0), "it multiplies");
        assert!(!hides(&also((0x100, 0)), 1.0), "no blending is known here");
        // what was there times the constant's alpha
        let fill = |alpha: u32| {
            [
                (0x0C0, 0x000E_000E),
                (0x0C3, alpha << 24),
                (0x101, 0x1061 << 16),
            ]
        };
        assert!(hides(&fill(0), 1.0) && !hides(&fill(1), 1.0));
        assert!(hides(&also((0x101, 0x0101 << 16)), 0.5), "it adds nothing");
    }

    #[test]
    fn fields_come_from_their_bits() {
        let material = Material::decode(registers(&[])).unwrap();
        assert_eq!(material.cull, Cull::Back);
        assert_eq!(material.depth_test, Some(Compare::Less));
        assert!(material.depth_write);
        assert_eq!(material.color_write, [true; 4]);
        assert_eq!(material.alpha_test, Some((Compare::Greater, 0x80)));
        assert_eq!(material.stencil, None);
        assert!(material.unit2_uses_uv1);
        let Output::Blend {
            color,
            alpha,
            constant,
        } = material.output
        else {
            panic!("blending is on");
        };
        assert_eq!(
            (color.source, color.target),
            (Factor::SourceAlpha, Factor::OneMinusSourceAlpha)
        );
        assert_eq!(
            (alpha.equation, alpha.source, alpha.target),
            (BlendEquation::ReverseSubtract, Factor::One, Factor::Zero)
        );
        assert_eq!(constant, [0, 0, 0, 255]);

        let texture = material.textures[0].unwrap();
        assert_eq!((texture.width, texture.height), (256, 128));
        assert_eq!(texture.address, 0x184A_1900);
        assert_eq!(
            (texture.format, texture.mipmaps, texture.bias),
            (12, 4, -1.0)
        );
        assert_eq!(texture.wrap, [Wrap::Repeat, Wrap::Border]);
        assert!(!texture.linear_magnify && texture.linear_minify && texture.linear_mipmaps);
        assert_eq!(material.textures[1], None);

        let stage = material.stages[0];
        assert_eq!(stage.color.operation, Operation::MultiplyAdd);
        assert_eq!(
            stage.color.sources,
            [Source::LightPrimary, Source::Texture0, Source::Constant]
        );
        assert_eq!((stage.color.operands, stage.color.scale), ([2, 3, 4], 4));
        assert_eq!(stage.alpha.operation, Operation::Modulate);
        assert_eq!(
            stage.alpha.sources,
            [Source::Primary, Source::Texture0, Source::Constant]
        );
        assert_eq!((stage.alpha.operands, stage.alpha.scale), ([0, 2, 1], 2));
        assert_eq!(stage.constant, [1, 2, 3, 4]);
        assert_eq!(
            material.stages.map(|s| s.to_buffer)[..3],
            [[true, false], [false, true], [false, false]]
        );
    }

    #[test]
    fn levels_stop_at_a_tile() {
        let sized = |width: u32, height: u32, detail| {
            let changes = [(0x082, width << 16 | height), (0x084, detail)];
            Material::decode(registers(&changes)).unwrap().textures[0].unwrap()
        };
        assert_eq!(sized(256, 128, 0x0204_0000).levels(), 5);
        assert_eq!(sized(256, 128, 0x0204_0000).first_level, 2);
        assert_eq!(sized(256, 32, 0x0004_0000).levels(), 3);
        assert_eq!(sized(8, 8, 0x000F_0000).levels(), 1);
        assert_eq!(sized(256, 128, 0).levels(), 1);
    }

    #[test]
    fn a_cube_has_six_images() {
        let cube = [
            (0x083, 0x1100_2104),
            (0x086, 0xFFC0_0001),
            (0x087, 2),
            (0x088, 3),
            (0x089, 4),
            (0x08A, 5),
        ];
        let texture = Material::decode(registers(&cube)).unwrap().textures[0].unwrap();
        // the others lie where the first one's upper bits say
        let near = |i: u32| 0x1800_0000 + i * 8;
        let want = [0x184A_1900, near(1), near(2), near(3), near(4), near(5)];
        assert_eq!((texture.kind, texture.faces), (1, Some(want)));
        let plain = Material::decode(registers(&[])).unwrap().textures[0].unwrap();
        assert_eq!(plain.faces, None);
    }

    #[test]
    fn what_is_off_is_none() {
        let read = registers(&[
            (0x080, 0),
            (0x100, 0),
            (0x102, 3),
            (0x104, 0x61 - 1),
            (0x107, 0x40),
        ]);
        let material = Material::decode(read).unwrap();
        assert_eq!(material.textures, [None; 3]);
        assert_eq!(material.output, Output::Logic(3));
        assert_eq!((material.alpha_test, material.depth_test), (None, None));
        assert!(!material.depth_write && material.color_write == [false; 4]);
    }

    #[test]
    fn a_value_without_meaning_is_refused() {
        for (register, value) in [
            (0x040, 3),
            (0x0C0, 7),
            (0x0C2, 10),
            (0x0C4, 3),
            (0x101, 0xF << 16),
            (0x083, 5 << 8),
        ] {
            let error = Material::decode(registers(&[(register, value)])).unwrap_err();
            assert_eq!(error.register, register);
        }
    }

    #[test]
    fn a_stencil_decodes() {
        let decode = |test, operations| {
            Stencil::decode(|register| match register {
                0x105 => test,
                0x106 => operations,
                _ => 0,
            })
        };
        let marks = Stencil {
            test: CompareOp::Always,
            reference: 1,
            compares: 0xFF,
            writes: 0x0F,
            operations: [
                StencilOperation::Keep,
                StencilOperation::Invert,
                StencilOperation::Replace,
            ],
        };
        assert_eq!(decode(0xFF01_0F11, 0x250), Some(marks));
        // off, but it still marks
        assert_eq!(decode(0xFF01_0F20, 0x250), Some(marks));
        assert_eq!(decode(0xFF01_0F20, 0), None);
        assert_eq!(decode(0xFF01_0020, 0x250), None);
        assert_eq!(decode(0xFF01_0021, 0).unwrap().test, CompareOp::Equal);
    }
}
