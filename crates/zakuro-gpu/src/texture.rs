//! PICA200 texture decoding

use crate::format::morton_offset;

/// a PICA texture format, straight from GPUREG_TEXUNIT0_TYPE and the matching registers for units 1/2, the hardware fixes the numbering
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureFormat {
    Rgba8,
    Rgb8,
    Rgba5551,
    Rgb565,
    Rgba4,
    /// luminance alpha, 8 bits each
    La8,
    /// two component 8 bit, used for normal maps, decoded as (0, g, r, 1)
    Hilo8,
    /// luminance only, 8 bit
    L8,
    /// alpha only, 8 bit
    A8,
    /// luminance alpha, 4 bits each
    La4,
    /// luminance only, 4 bit
    L4,
    /// alpha only, 4 bit
    A4,
    Etc1,
    Etc1A4,
    Unknown(u32),
}

impl TextureFormat {
    pub fn from_raw(value: u32) -> TextureFormat {
        match value {
            0 => TextureFormat::Rgba8,
            1 => TextureFormat::Rgb8,
            2 => TextureFormat::Rgba5551,
            3 => TextureFormat::Rgb565,
            4 => TextureFormat::Rgba4,
            5 => TextureFormat::La8,
            6 => TextureFormat::Hilo8,
            7 => TextureFormat::L8,
            8 => TextureFormat::A8,
            9 => TextureFormat::La4,
            10 => TextureFormat::L4,
            11 => TextureFormat::A4,
            12 => TextureFormat::Etc1,
            13 => TextureFormat::Etc1A4,
            other => TextureFormat::Unknown(other),
        }
    }

    /// bits per pixel
    pub fn bits_per_pixel(self) -> u32 {
        match self {
            TextureFormat::Rgba8 => 32,
            TextureFormat::Rgb8 => 24,
            TextureFormat::Rgba5551
            | TextureFormat::Rgb565
            | TextureFormat::Rgba4
            | TextureFormat::La8
            | TextureFormat::Hilo8 => 16,
            TextureFormat::L8 | TextureFormat::A8 | TextureFormat::La4 => 8,
            TextureFormat::L4 | TextureFormat::A4 => 4,
            // ETC1 packs a 4x4 block (16 pixels) into 8 bytes = 4 bits per pixel,
            // ETC1A4 adds a 4 bit alpha per pixel on top, for 8 bits per pixel
            TextureFormat::Etc1 => 4,
            TextureFormat::Etc1A4 => 8,
            TextureFormat::Unknown(_) => 32,
        }
    }
}

/// reads one texel as straight RGBA8
pub fn sample_texel(data: &[u8], format: TextureFormat, width: u32, x: u32, y: u32) -> [u8; 4] {
    match format {
        TextureFormat::Etc1 | TextureFormat::Etc1A4 => sample_etc1(data, format, width, x, y),
        _ => sample_uncompressed(data, format, width, x, y),
    }
}

/// decodes a whole image, rows from the top, into the same texels sample_texel gives one by one
/// it goes thru the 8x8 tiles in the order they're stored, so what a tile or an ETC1 block shares is worked out once,
/// a scene's textures come all at once w/ its first draws, and one texel at a time they held that frame up for tens of ms
pub fn decode(data: &[u8], format: TextureFormat, width: u32, height: u32) -> Vec<[u8; 4]> {
    let mut texels = vec![[0; 4]; width as usize * height as usize];
    let size = texels.len() * format.bits_per_pixel() as usize / 8;
    let whole = width.is_multiple_of(8) && height.is_multiple_of(8) && !matches!(format, TextureFormat::Unknown(_));
    // parts of tiles, and what runs out of data, are left to sample_texel's rules
    let Some(data) = data.get(..size).filter(|_| whole) else {
        for (index, texel) in texels.iter_mut().enumerate() {
            *texel = sample_texel(data, format, width, index as u32 % width, index as u32 / width);
        }
        return texels;
    };
    match format {
        TextureFormat::Etc1 => blocks::<8>(data, width, &mut texels, |block| etc1_block(*block, 0)),
        TextureFormat::Etc1A4 => blocks::<16>(data, width, &mut texels, |block| {
            let [alpha, color] = [&block[..8], &block[8..]].map(|half| half.try_into().unwrap());
            etc1_block(color, !u64::from_le_bytes(alpha))
        }),
        TextureFormat::Rgba8 => tiles::<4>(data, width, &mut texels, |b| decode_bytes(TextureFormat::Rgba8, b)),
        TextureFormat::Rgb8 => tiles::<3>(data, width, &mut texels, |b| decode_bytes(TextureFormat::Rgb8, b)),
        TextureFormat::Rgba5551 => tiles::<2>(data, width, &mut texels, |b| decode_bytes(TextureFormat::Rgba5551, b)),
        TextureFormat::Rgb565 => tiles::<2>(data, width, &mut texels, |b| decode_bytes(TextureFormat::Rgb565, b)),
        TextureFormat::Rgba4 => tiles::<2>(data, width, &mut texels, |b| decode_bytes(TextureFormat::Rgba4, b)),
        TextureFormat::La8 => tiles::<2>(data, width, &mut texels, |b| decode_bytes(TextureFormat::La8, b)),
        TextureFormat::Hilo8 => tiles::<2>(data, width, &mut texels, |b| decode_bytes(TextureFormat::Hilo8, b)),
        TextureFormat::L8 => tiles::<1>(data, width, &mut texels, |b| decode_bytes(TextureFormat::L8, b)),
        TextureFormat::A8 => tiles::<1>(data, width, &mut texels, |b| decode_bytes(TextureFormat::A8, b)),
        TextureFormat::La4 => tiles::<1>(data, width, &mut texels, |b| decode_bytes(TextureFormat::La4, b)),
        TextureFormat::L4 | TextureFormat::A4 => {
            for (index, tile) in data.as_chunks::<32>().0.iter().enumerate() {
                let corner = tile_corner(index, width);
                for (at, &byte) in tile.iter().enumerate() {
                    texels[corner + within_tile(2 * at, width)] = decode_nibble(format, byte & 0xF);
                    texels[corner + within_tile(2 * at + 1, width)] = decode_nibble(format, byte >> 4);
                }
            }
        }
        TextureFormat::Unknown(_) => unreachable!("left to sample_texel"),
    }
    texels
}

/// where a tile's first texel goes in an image of this width
#[inline]
fn tile_corner(index: usize, width: u32) -> usize {
    let columns = width as usize / 8;
    index / columns * 8 * width as usize + index % columns * 8
}

/// where a tile's texel goes from there, given which it's stored as, x and y take turns in the number's bits
#[inline]
fn within_tile(stored: usize, width: u32) -> usize {
    let x = stored & 1 | stored >> 1 & 2 | stored >> 2 & 4;
    let y = stored >> 1 & 1 | stored >> 2 & 2 | stored >> 3 & 4;
    y * width as usize + x
}

/// decodes tiles of texels that take N bytes each
#[inline(always)]
fn tiles<const N: usize>(data: &[u8], width: u32, texels: &mut [[u8; 4]], decode: impl Fn(&[u8]) -> [u8; 4]) {
    let places: [usize; 64] = std::array::from_fn(|stored| within_tile(stored, width));
    for (index, tile) in data.chunks_exact(64 * N).enumerate() {
        let corner = tile_corner(index, width);
        for (texel, place) in tile.as_chunks::<N>().0.iter().zip(places) {
            texels[corner + place] = decode(texel);
        }
    }
}

/// decodes 4x4 blocks of N bytes, four to a tile
#[inline(always)]
fn blocks<const N: usize>(data: &[u8], width: u32, texels: &mut [[u8; 4]], decode: impl Fn(&[u8; N]) -> [[u8; 4]; 16]) {
    let row = width as usize;
    for (index, block) in data.as_chunks::<N>().0.iter().enumerate() {
        let corner = tile_corner(index / 4, width) + (index & 1) * 4 + (index >> 1 & 1) * 4 * row;
        for (y, line) in decode(block).as_chunks::<4>().0.iter().enumerate() {
            texels[corner + y * row..][..4].copy_from_slice(line);
        }
    }
}

/// decodes an ETC1 block, rows from the top, w/ the alpha of clear's nibbles turned around (0 is opaque)
fn etc1_block(block: [u8; 8], clear: u64) -> [[u8; 4]; 16] {
    let word = u64::from_le_bytes(block);
    let (low, high) = (word as u32, (word >> 32) as u32);
    let (flip, bases, tables) = etc1_header(high);
    // each half has its four colors
    let colors = [0, 1].map(|half| {
        ETC1_MODIFIERS[tables[half]].map(|delta| bases[half].map(|channel| (i32::from(channel) + delta).clamp(0, 255) as u8))
    });
    std::array::from_fn(|index| {
        let (x, y) = (index as u32 % 4, index as u32 / 4);
        let second = if flip { y >= 2 } else { x >= 2 };
        let pixel = x * 4 + y;
        let modifier = (low >> (pixel + 16) & 1) << 1 | low >> pixel & 1;
        let [r, g, b] = colors[usize::from(second)][modifier as usize];
        [r, g, b, expand4(!(clear >> (pixel * 4)) as u8 & 0xF)]
    })
}

fn sample_uncompressed(
    data: &[u8],
    format: TextureFormat,
    width: u32,
    x: u32,
    y: u32,
) -> [u8; 4] {
    let bits = format.bits_per_pixel();
    if bits >= 8 {
        let bytes = (bits / 8) as usize;
        let offset = morton_offset(x, y, width, bytes as u32) as usize;
        let Some(bytes_slice) = data.get(offset..offset + bytes) else {
            return [0, 0, 0, 0];
        };
        decode_bytes(format, bytes_slice)
    } else {
        // sub byte formats (L4, A4), the Morton tile index addresses a nibble, two texels per byte, low nibble first
        let bit_offset = morton_offset(x, y, width, bits) ;
        let byte_index = (bit_offset / 8) as usize;
        let Some(&byte) = data.get(byte_index) else {
            return [0, 0, 0, 0];
        };
        let nibble = if bit_offset.is_multiple_of(8) {
            byte & 0xF
        } else {
            byte >> 4
        };
        decode_nibble(format, nibble)
    }
}

fn decode_bytes(format: TextureFormat, b: &[u8]) -> [u8; 4] {
    match format {
        // textures store components in the same reversed byte order the framebuffer formats do
        TextureFormat::Rgba8 => [b[3], b[2], b[1], b[0]],
        TextureFormat::Rgb8 => [b[2], b[1], b[0], 0xFF],
        TextureFormat::Rgba5551 => {
            let v = u16::from_le_bytes([b[0], b[1]]);
            [
                expand5(((v >> 11) & 0x1F) as u8),
                expand5(((v >> 6) & 0x1F) as u8),
                expand5(((v >> 1) & 0x1F) as u8),
                if v & 1 != 0 { 0xFF } else { 0 },
            ]
        }
        TextureFormat::Rgb565 => {
            let v = u16::from_le_bytes([b[0], b[1]]);
            [
                expand5(((v >> 11) & 0x1F) as u8),
                expand6(((v >> 5) & 0x3F) as u8),
                expand5((v & 0x1F) as u8),
                0xFF,
            ]
        }
        TextureFormat::Rgba4 => {
            let v = u16::from_le_bytes([b[0], b[1]]);
            [
                expand4(((v >> 12) & 0xF) as u8),
                expand4(((v >> 8) & 0xF) as u8),
                expand4(((v >> 4) & 0xF) as u8),
                expand4((v & 0xF) as u8),
            ]
        }
        TextureFormat::La8 => [b[1], b[1], b[1], b[0]],
        TextureFormat::Hilo8 => [0, b[1], b[0], 0xFF],
        TextureFormat::L8 => [b[0], b[0], b[0], 0xFF],
        TextureFormat::A8 => [0, 0, 0, b[0]],
        TextureFormat::La4 => {
            let l = expand4(b[0] >> 4);
            let a = expand4(b[0] & 0xF);
            [l, l, l, a]
        }
        _ => [0, 0, 0, 0],
    }
}

fn decode_nibble(format: TextureFormat, nibble: u8) -> [u8; 4] {
    match format {
        TextureFormat::L4 => {
            let l = expand4(nibble);
            [l, l, l, 0xFF]
        }
        // alpha alone reads w/ black color, like in OpenGL ES
        TextureFormat::A4 => [0, 0, 0, expand4(nibble)],
        _ => [0, 0, 0, 0],
    }
}

// ETC1 / ETC1A4

/// the four per table delta values for each of ETC1's 8 modifier tables
const ETC1_MODIFIERS: [[i32; 4]; 8] = [
    [2, 8, -2, -8],
    [5, 17, -5, -17],
    [9, 29, -9, -29],
    [13, 42, -13, -42],
    [18, 60, -18, -60],
    [24, 80, -24, -80],
    [33, 106, -33, -106],
    [47, 183, -47, -183],
];

fn sample_etc1(data: &[u8], format: TextureFormat, width: u32, x: u32, y: u32) -> [u8; 4] {
    // like every other format the texture is split into 8x8 tiles stored row by row
    let block_size = if format == TextureFormat::Etc1A4 { 16 } else { 8 };
    let tile = (y / 8) * (width / 8).max(1) + x / 8;
    let sub_block = (x % 8) / 4 + 2 * ((y % 8) / 4);
    let block_offset = ((tile * 4 + sub_block) * block_size) as usize;
    let local_x = x % 4;
    let local_y = y % 4;

    let Some(block) = data.get(block_offset..block_offset + block_size as usize) else {
        return [0, 0, 0, 0];
    };

    let (alpha_bits, color_block) = if format == TextureFormat::Etc1A4 {
        (&block[0..8], &block[8..16])
    } else {
        (&[][..], &block[0..8])
    };

    let rgb = decode_etc1_block(color_block, local_x, local_y);
    let alpha = if alpha_bits.is_empty() {
        0xFF
    } else {
        decode_etc1a4_alpha(alpha_bits, local_x, local_y)
    };
    [rgb[0], rgb[1], rgb[2], alpha]
}

/// what an ETC1 block's upper half says: whether its halves are top and bottom, their base colors and their tables
fn etc1_header(high: u32) -> (bool, [[u8; 3]; 2], [usize; 2]) {
    let flip = high & 1 != 0;
    let diff = high & 2 != 0;

    let bases = if diff {
        let r0 = ((high >> 27) & 0x1F) as i32;
        let g0 = ((high >> 19) & 0x1F) as i32;
        let b0 = ((high >> 11) & 0x1F) as i32;
        let dr = sign_extend_3((high >> 24) & 0x7);
        let dg = sign_extend_3((high >> 16) & 0x7);
        let db = sign_extend_3((high >> 8) & 0x7);
        [
            [expand5((r0) as u8), expand5((g0) as u8), expand5((b0) as u8)],
            [
                expand5((r0 + dr).clamp(0, 31) as u8),
                expand5((g0 + dg).clamp(0, 31) as u8),
                expand5((b0 + db).clamp(0, 31) as u8),
            ],
        ]
    } else {
        [
            [
                expand4(((high >> 28) & 0xF) as u8),
                expand4(((high >> 20) & 0xF) as u8),
                expand4(((high >> 12) & 0xF) as u8),
            ],
            [
                expand4(((high >> 24) & 0xF) as u8),
                expand4(((high >> 16) & 0xF) as u8),
                expand4(((high >> 8) & 0xF) as u8),
            ],
        ]
    };

    let table0 = ((high >> 5) & 0x7) as usize;
    let table1 = ((high >> 2) & 0x7) as usize;
    (flip, bases, [table0, table1])
}

/// decodes one pixel of a plain 8 byte ETC1 block
fn decode_etc1_block(block: &[u8], x: u32, y: u32) -> [u8; 3] {
    // little endian, bc why the hell would it match the spec
    let word = u64::from_le_bytes(block.try_into().unwrap());
    let low = (word & 0xFFFF_FFFF) as u32;
    let high = (word >> 32) as u32;

    let (flip, [base0, base1], [table0, table1]) = etc1_header(high);

    // which sub block this pixel belongs to depends on the flip bit,
    // an unflipped block splits into left/right halves, a flipped one into top/bottom
    let first_half = if flip { y < 2 } else { x < 2 };
    let (base, table) = if first_half {
        (base0, table0)
    } else {
        (base1, table1)
    };

    // the two 16 bit pixel index planes are stored transposed (column major) relative to (x, y)
    let pixel_index = x * 4 + y;
    let msb = (low >> (pixel_index + 16)) & 1;
    let lsb = (low >> pixel_index) & 1;
    // the table's four entries already alternate sign (like [2, 8, -2, -8]), so the (msb,
    // lsb) pair picking one of them via modifier_index already encodes the sign,
    // nothing else needs to branch on msb
    let modifier_index = ((msb << 1) | lsb) as usize;
    let delta = ETC1_MODIFIERS[table][modifier_index];

    [
        (base[0] as i32 + delta).clamp(0, 255) as u8,
        (base[1] as i32 + delta).clamp(0, 255) as u8,
        (base[2] as i32 + delta).clamp(0, 255) as u8,
    ]
}

/// decodes one pixel's alpha from ETC1A4's 8 byte, 4 bit per texel alpha plane
fn decode_etc1a4_alpha(block: &[u8], x: u32, y: u32) -> u8 {
    let word = u64::from_le_bytes(block.try_into().unwrap());
    let pixel_index = x * 4 + y;
    let nibble = ((word >> (pixel_index * 4)) & 0xF) as u8;
    expand4(nibble)
}

#[inline]
fn sign_extend_3(value: u32) -> i32 {
    let value = value as i32;
    if value & 0x4 != 0 {
        value - 8
    } else {
        value
    }
}

#[inline]
const fn expand4(v: u8) -> u8 {
    (v << 4) | v
}

#[inline]
const fn expand5(v: u8) -> u8 {
    (v << 3) | (v >> 2)
}

#[inline]
const fn expand6(v: u8) -> u8 {
    (v << 2) | (v >> 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// every format, for sizes with whole tiles, with parts of tiles and with too little data
    #[test]
    fn a_whole_image_decodes_as_its_texels_do() {
        let mut state = 0x1234_5678u32;
        let data: Vec<u8> = (0..64 * 64 * 4)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect();
        for raw in 0..15 {
            let format = TextureFormat::from_raw(raw);
            for (width, height, bytes) in [(8, 8, data.len()), (64, 32, data.len()), (16, 64, data.len()), (32, 32, 100), (12, 20, data.len()), (4, 4, data.len()), (64, 64, 0)] {
                let data = &data[..bytes];
                let one_by_one: Vec<[u8; 4]> = (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| sample_texel(data, format, width, x, y)).collect();
                assert!(decode(data, format, width, height) == one_by_one, "{format:?} {width}x{height} of {bytes} bytes");
            }
        }
    }

    #[test]
    fn rgba8_round_trips() {
        // ABGR in memory (reversed), so bytes [A,B,G,R] decode to [R,G,B,A]
        let bytes = [0x11u8, 0x22, 0x33, 0x44];
        let decoded = decode_bytes(TextureFormat::Rgba8, &bytes);
        assert_eq!(decoded, [0x44, 0x33, 0x22, 0x11]);
    }

    /// alpha alone comes with black color, luminance alone with full alpha
    #[test]
    fn a4_and_l4_expand_to_full_range() {
        assert_eq!(decode_nibble(TextureFormat::A4, 0xF), [0, 0, 0, 0xFF]);
        assert_eq!(decode_nibble(TextureFormat::A4, 0x0), [0, 0, 0, 0x00]);
        assert_eq!(decode_nibble(TextureFormat::L4, 0xF), [0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(decode_bytes(TextureFormat::A8, &[0x80]), [0, 0, 0, 0x80]);
    }

    /// builds a diff mode (diff=1) ETC1 block from named fields, using the exact same bit positions [decode_etc1_block] reads
    #[allow(clippy::too_many_arguments)]
    fn build_diff_block(
        r0: u8,
        g0: u8,
        b0: u8,
        dr: i8,
        dg: i8,
        db: i8,
        table0: u8,
        table1: u8,
        flip: bool,
        pixel_bits: u32,
    ) -> [u8; 8] {
        let three = |d: i8| (d as i32 & 0x7) as u32;
        let high = ((r0 as u32 & 0x1F) << 27)
            | (three(dr) << 24)
            | ((g0 as u32 & 0x1F) << 19)
            | (three(dg) << 16)
            | ((b0 as u32 & 0x1F) << 11)
            | (three(db) << 8)
            | ((table0 as u32 & 0x7) << 5)
            | ((table1 as u32 & 0x7) << 2)
            | (1 << 1) // diff
            | (flip as u32);
        let mut block = [0u8; 8];
        // little endian 64 bit word, the index planes in the low half, the colors and flags in the high half
        block[0..4].copy_from_slice(&pixel_bits.to_le_bytes());
        block[4..8].copy_from_slice(&high.to_le_bytes());
        block
    }

    /// a solid color block (zero deltas, every pixel picking the same modifier) must decode to one uniform color
    /// across all 16 texels, the standard "does the bit unpacking hang together" smoke test
    #[test]
    fn etc1_flat_block_is_uniform() {
        // all pixel index bits zero picks modifier 0 for every texel in both sub blocks, so a flat base color stays flat
        let block = build_diff_block(16, 16, 16, 0, 0, 0, 0, 0, false, 0);

        let mut colors = std::collections::HashSet::new();
        for y in 0..4 {
            for x in 0..4 {
                colors.insert(decode_etc1_block(&block, x, y));
            }
        }
        assert_eq!(colors.len(), 1, "a flat block must decode to one color");
    }

    /// an unflipped block's two sub blocks are its left and right halves (x<2 vs x>=2), each w/ its own base color
    /// so making the two base colors different must give different left/right averages while every row stays
    /// consistent between x=0/x=1 and x=2/x=3
    #[test]
    fn etc1_unflipped_splits_left_and_right() {
        // a non zero delta makes sub block 1's base color (base0 + delta) different from sub block 0's,
        // that's what should actually make the two halves differ
        let block = build_diff_block(4, 4, 4, 3, 3, 3, 0, 0, false, 0);
        let left = decode_etc1_block(&block, 0, 0);
        let right = decode_etc1_block(&block, 3, 0);
        assert_ne!(left, right, "differing base colors must differ left vs right");
        assert_eq!(decode_etc1_block(&block, 0, 0), decode_etc1_block(&block, 1, 0));
        assert_eq!(decode_etc1_block(&block, 2, 0), decode_etc1_block(&block, 3, 0));
    }

    /// a flipped block's sub blocks are its top and bottom halves instead
    #[test]
    fn etc1_flipped_splits_top_and_bottom() {
        let block = build_diff_block(4, 4, 4, 3, 3, 3, 0, 0, true, 0);
        let top = decode_etc1_block(&block, 0, 0);
        let bottom = decode_etc1_block(&block, 0, 3);
        assert_ne!(top, bottom, "differing base colors must differ top vs bottom");
        assert_eq!(decode_etc1_block(&block, 0, 0), decode_etc1_block(&block, 0, 1));
        assert_eq!(decode_etc1_block(&block, 0, 2), decode_etc1_block(&block, 0, 3));
    }

    /// blocks sit in 8x8 tiles stored row by row, four blocks per tile in Z order, not a Morton curve over the blocks themselves
    #[test]
    fn etc1_blocks_are_laid_out_in_row_major_tiles() {
        let width = 32;
        let height = 8;
        // one flat block per 4x4 region, each a different gray
        let mut data = vec![0u8; (width * height / 2) as usize];
        for block in 0..(data.len() / 8) {
            let gray = (block as u8) * 2;
            let raw = build_diff_block(gray, gray, gray, 0, 0, 0, 0, 0, false, 0);
            data[block * 8..block * 8 + 8].copy_from_slice(&raw);
        }
        let gray_at = |x: u32, y: u32| sample_etc1(&data, TextureFormat::Etc1, width, x, y)[0];
        let block_gray = |n: usize| sample_etc1(&data[n * 8..], TextureFormat::Etc1, 8, 0, 0)[0];
        // tile 1 (pixels 8..16 across) holds blocks 4 to 7
        assert_eq!(gray_at(8, 0), block_gray(4));
        assert_eq!(gray_at(12, 0), block_gray(5));
        assert_eq!(gray_at(8, 4), block_gray(6));
        assert_eq!(gray_at(12, 4), block_gray(7));
    }
}
