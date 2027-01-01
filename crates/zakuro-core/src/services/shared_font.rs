//! a stand-in for the console's shared font. its characters come from a
//! font the host has for Japanese, the alphabets and Japanese a title
//! writes in, or where there is none, printable ASCII from a small bitmap
//! font of our own. the console's button symbols are drawn as the input
//! the player is using shows them, see prompts.

use super::prompts::{self, Prompts};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use zakuro_gpu::{pack::Material, raster::FontSheets, texture::TextureFormat};

/// where the font block a title gets starts, past the status word and the rest of the block header
pub const FONT_OFFSET: u32 = 0x80;

/// section offsets in a BCFNT point at the section's *body* (past its magic and size) and are absolute addrs in the block as mapped
const SECTION_BODY: u32 = 8;

/// every glyph's cell, in both fonts
const CELL_WIDTH: u8 = 24;
const CELL_HEIGHT: u8 = 24;
/// cells sit a pixel apart on the sheet, that's where a font's renderer looks for each glyph
const CELL_STRIDE_X: u16 = CELL_WIDTH as u16 + 1;
const CELL_STRIDE_Y: u16 = CELL_HEIGHT as u16 + 1;
const SHEET_WIDTH: u16 = 256;
const SHEET_HEIGHT: u16 = 256;
const COLUMNS: u16 = SHEET_WIDTH / CELL_STRIDE_X;
const ROWS: u16 = SHEET_HEIGHT / CELL_STRIDE_Y;
const CELLS_PER_SHEET: usize = (COLUMNS * ROWS) as usize;
/// 4 bit alpha, the format a real shared font's sheets use
const SHEET_FORMAT_A4: u16 = 11;
const SHEET_SIZE: u32 = SHEET_WIDTH as u32 * SHEET_HEIGHT as u32 / 2;
/// the GPU takes a texture's addr in 8 byte steps, a console's font aligns its sheets further, to 128 bytes
const SHEET_ALIGN: u32 = 0x80;
const CFNT_SIZE: u32 = 0x14;
const FINF_SIZE: u32 = 0x20;
const TGLP_HEADER_SIZE: u32 = 0x20;
const SHEET_OFFSET: u32 = align_up(FONT_OFFSET + CFNT_SIZE + FINF_SIZE + TGLP_HEADER_SIZE, SHEET_ALIGN);
const OUTLINE_SCALE: u32 = 4;
/// the console's own font block, a title may map no more of it
const BLOCK_LIMIT: u32 = 0x33_2000;
/// chars in a row that get a map of their own instead of going in the list of the rest
const DIRECT_RUN: usize = 16;

/// the bitmap font blows each pixel up this much and moves on less than the cell, its glyphs leave a column or two of their eight blank
const GLYPH_SCALE: u16 = 3;
const CHARACTER_WIDTH: u8 = 21;

/// how a font goes in the cells: at em pixels an em, w/ its baseline on that row of the cell, leaving room below for descenders
#[derive(Clone, Copy)]
struct Fit {
    em: f32,
    baseline: u8,
}

/// small enough that descenders and accented capitals stay in the cell, in the bundled font and the hosts' alike
const FIT: Fit = Fit { em: 20.0, baseline: 19 };

/// one char, its image in its cell and how wide it is
#[derive(Clone)]
struct Glyph {
    code: u16,
    /// the cell's pixels, rows of CELL_WIDTH, each 0 to 15
    alpha: Box<[u8]>,
    /// where the image starts from the pen, how much of it to draw, and
    /// how far the pen moves on
    left: i8,
    width: u8,
    advance: u8,
}

/// a font's glyphs in char order, the row its baseline is on, and how far its widest chars move the pen
struct Face {
    glyphs: Vec<Glyph>,
    baseline: u8,
    advance: u8,
}

/// builds the font block, laid out for being mapped at base, its button
/// symbols as prompts says.
pub fn build(base: u32, prompts: &Prompts) -> Vec<u8> {
    match host_face() {
        Some(face) => write(base, face, &symbols(prompts, host_font())),
        None => write(base, &bitmap_face(), &symbols(prompts, None)),
    }
}

/// draws the stand-in at paddr over again for prompts, in place, so the
/// button symbols a title shows change while it runs, and with the host's
/// font, so one from a save state another computer made gets this one's
/// letters. each char keeps its glyph and the sections their places, as a
/// title keeps pointers into them. a dumped font stays as it is.
pub fn redraw(memory: &mut crate::memory::Memory, paddr: u32, prompts: &Prompts) -> Option<Vec<u8>> {
    let mut head = [0u8; 12];
    if !memory.read_physical(paddr, &mut head) {
        return None;
    }
    let size = get32(&head, 8)?.checked_add(FONT_OFFSET).filter(|size| (SHEET_OFFSET..=2 * BLOCK_LIMIT).contains(size))?;
    let mut data = vec![0; size as usize];
    if !memory.read_physical(paddr, &mut data) {
        return None;
    }
    redraw_block(&mut data, host_face(), &symbols(prompts, host_font()))?;
    memory.write_physical(paddr, &data).then_some(data)
}

/// draws the glyphs of a stand-in's block that face or symbols has, and
/// leaves it the others. none if the block isn't a stand-in's.
fn redraw_block(data: &mut [u8], face: Option<&Face>, symbols: &[Glyph]) -> Option<()> {
    let layout = Layout::of(data)?;
    let of = |glyphs: &[Glyph], code| glyphs.binary_search_by_key(&code, |glyph| glyph.code).ok();
    for (index, &code) in layout.codes.iter().enumerate() {
        let Some(code) = code else { continue };
        let letter = || face.and_then(|face| Some(&face.glyphs[of(&face.glyphs, code)?]));
        let Some(glyph) = of(symbols, code).map(|at| &symbols[at]).or_else(letter) else { continue };
        let sheet = SHEET_OFFSET as usize + index / CELLS_PER_SHEET * SHEET_SIZE as usize;
        let cell = (index % CELLS_PER_SHEET) as u16;
        let sheet = &mut data[sheet..][..SHEET_SIZE as usize];
        clear_cell(sheet, cell);
        draw_glyph(sheet, cell, glyph);
        data[layout.widths + index * 3..][..3].copy_from_slice(&[glyph.left as u8, glyph.width, glyph.advance]);
    }
    if let Some(face) = face {
        data[FINF as usize + 14] = face.advance;
        data[FINF as usize + 30] = face.baseline;
        data[TGLP as usize + 10] = face.baseline;
        let widest = data[layout.widths..][..layout.codes.len() * 3].iter().skip(2).step_by(3).max();
        data[TGLP as usize + 11] = widest.map_or(CELL_WIDTH, |&widest| widest.max(CELL_WIDTH));
    }
    Some(())
}

const FINF: u32 = FONT_OFFSET + CFNT_SIZE;
const TGLP: u32 = FINF + FINF_SIZE;

/// what a stand-in's block holds, whichever computer made it
struct Layout {
    /// the char of each glyph, in the order of their cells
    codes: Vec<Option<u16>>,
    /// where the glyphs' widths start in the block
    widths: usize,
}

impl Layout {
    /// none for a block that write didn't make, such as a console's own
    fn of(data: &[u8]) -> Option<Layout> {
        let magic = |at: u32, magic: &[u8; 4]| data.get(at as usize..at as usize + 4) == Some(magic);
        let is_block = magic(FONT_OFFSET, b"CFNU") && magic(FINF, b"FINF") && magic(TGLP, b"TGLP");
        // the ptrs are absolute, for wherever the block is mapped
        let base = get32(data, FINF + 16)?.checked_sub(TGLP + SECTION_BODY)?;
        let sizes = [SHEET_FORMAT_A4, COLUMNS, ROWS, SHEET_WIDTH, SHEET_HEIGHT];
        let is_written = sizes.iter().enumerate().all(|(n, &size)| get16(data, TGLP + 18 + n as u32 * 2) == Some(size))
            && data.get(TGLP as usize + 8..TGLP as usize + 10) == Some(&[CELL_WIDTH, CELL_HEIGHT])
            && get32(data, TGLP + 12) == Some(SHEET_SIZE)
            && get32(data, TGLP + 28) == Some(base.checked_add(SHEET_OFFSET)?);
        if !is_block || !is_written {
            return None;
        }
        let section = |pointer: u32| pointer.checked_sub(base)?.checked_sub(SECTION_BODY);
        let widths = section(get32(data, FINF + 20)?)?;
        let count = usize::from(get16(data, widths + 10)?) + 1;
        let sheets = count.div_ceil(CELLS_PER_SHEET) as u32;
        let widths = widths as usize + 0x10;
        if !magic(widths as u32 - 0x10, b"CWDH") || data.len() < widths + count * 3 || (widths as u32) < SHEET_OFFSET + sheets * SHEET_SIZE {
            return None;
        }
        let mut codes = vec![None; count];
        let mut put = |glyph: usize, code: u16| {
            if let Some(slot) = codes.get_mut(glyph) {
                *slot = Some(code);
            }
        };
        let mut next = get32(data, FINF + 24)?;
        for _ in 0..0x1000 {
            if next == 0 {
                break;
            }
            let map = section(next)?;
            let [begin, end, method] = [8, 10, 12].map(|field| get16(data, map + field));
            match method? {
                0 => {
                    let first = get16(data, map + 20)?;
                    (begin?..=end?).enumerate().for_each(|(n, code)| put(usize::from(first) + n, code));
                }
                2 => {
                    for n in 0..u32::from(get16(data, map + 20)?) {
                        put(get16(data, map + 24 + n * 4)?.into(), get16(data, map + 22 + n * 4)?);
                    }
                }
                _ => return None,
            }
            next = get32(data, map + 16)?;
        }
        Some(Layout { codes, widths })
    }
}

/// Host copies of the stand-in's sheets use the guest's existing cell grid,
/// so the game keeps its metrics and its pointers when it loads a state.
pub(super) fn outline_sheets(base: u32, native: Vec<u8>, prompts: &Prompts) -> Option<Box<FontSheets>> {
    host_face()?;
    let glyphs: Arc<[_]> = Layout::of(&native)?.codes.into();
    let (native, prompts, fonts) = (Arc::new(native), Arc::new(prompts.clone()), host_fonts());
    let (width, height) = (u32::from(SHEET_WIDTH), u32::from(SHEET_HEIGHT));
    Some(Box::new(move |addr, format, w, h, bytes| {
        if format != TextureFormat::A4 || (w, h) != (width, height) {
            return None;
        }
        let offset = addr.checked_sub(base.checked_add(SHEET_OFFSET)?)?;
        if !offset.is_multiple_of(SHEET_SIZE) {
            return None;
        }
        let sheet = (offset / SHEET_SIZE) as usize;
        let first = sheet * CELLS_PER_SHEET;
        if first >= glyphs.len() {
            return None;
        }
        let start = (SHEET_OFFSET + offset) as usize;
        let range = start..start + SHEET_SIZE as usize;
        if native.get(range.clone())? != bytes {
            return None;
        }
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        ("shared font outlines", sheet, bytes).hash(&mut hash);
        let (glyphs, native, fonts, prompts) = (glyphs.clone(), native.clone(), fonts.clone(), prompts.clone());
        Some(Material::generated(hash.finish(), width * OUTLINE_SCALE, height * OUTLINE_SCALE, move || {
            let glyphs = &glyphs[first..(first + CELLS_PER_SHEET).min(glyphs.len())];
            outline_sheet(&fonts, FIT, glyphs, &native[range.clone()], &prompts)
        }))
    }))
}

/// a sheet OUTLINE_SCALE times as large, for the chars its cells hold.
fn outline_sheet(fonts: &[ab_glyph::FontRef<'_>], fit: Fit, glyphs: &[Option<u16>], native: &[u8], prompts: &Prompts) -> Vec<u8> {
    use ab_glyph::{point, Font, PxScale};
    let scale = OUTLINE_SCALE as usize;
    let width = SHEET_WIDTH as usize * scale;
    let cell_size = CELL_WIDTH as usize * scale;
    let mut rgba = vec![0; width * SHEET_HEIGHT as usize * scale * 4];
    for (cell, &code) in glyphs.iter().enumerate() {
        let origin = cell_origin(cell as u16).map(|side| usize::from(side) * scale);
        let mut put = |x: usize, y: usize, alpha: u8| rgba[((origin[1] + y) * width + origin[0] + x) * 4 + 3] = alpha;
        if let Some(code) = code.filter(|code| prompts::codes().any(|symbol| symbol == *code)) {
            let symbol = prompts::draw_larger(code, prompts, fonts.first(), cell_size);
            symbol.iter().enumerate().for_each(|(at, &alpha)| put(at % cell_size, at / cell_size, alpha));
            continue;
        }
        // the font rasterize took it from, the first that has it
        let character = code.and_then(|code| char::from_u32(code.into()));
        let found = character.and_then(|character| fonts.iter().map(|font| (font, font.glyph_id(character))).find(|(_, id)| id.0 != 0));
        let Some((font, id)) = found else {
            // a char from another computer's font that this one's lacks
            enlarge_cell(native, cell as u16, scale, put);
            continue;
        };
        let Some(per_em) = font.units_per_em() else { continue };
        let em = fit.em * OUTLINE_SCALE as f32 / per_em;
        let size = PxScale::from(font.height_unscaled() * em);
        // where rasterize put it: its image starts at the cell's first column
        let unit = PxScale::from(font.height_unscaled() * fit.em / per_em);
        let baseline = f32::from(fit.baseline);
        let Some(small) = font.outline_glyph(id.with_scale_and_position(unit, point(0.0, baseline))).map(|glyph| glyph.px_bounds()) else { continue };
        let left = small.min.x.clamp(-128.0, 127.0);
        let glyph_width = (small.max.x - small.min.x).clamp(0.0, f32::from(CELL_WIDTH)) as usize * scale;
        let place = point(-left * OUTLINE_SCALE as f32, baseline * OUTLINE_SCALE as f32);
        let Some(outline) = font.outline_glyph(id.with_scale_and_position(size, place)) else { continue };
        let bounds = outline.px_bounds();
        outline.draw(|x, y, coverage| {
            let x = (bounds.min.x as i32 + x as i32) as usize;
            let y = (bounds.min.y as i32 + y as i32) as usize;
            if x < glyph_width && y < cell_size {
                put(x, y, (coverage * 255.0).round() as u8);
            }
        });
    }
    rgba
}

/// a cell scale times as large, between its pixels in a straight line.
fn enlarge_cell(sheet: &[u8], cell: u16, scale: usize, mut put: impl FnMut(usize, usize, u8)) {
    let pixels = cell_alpha(sheet, cell);
    let side = CELL_WIDTH as usize;
    let at = |place: usize| {
        let place = ((place as f32 + 0.5) / scale as f32 - 0.5).clamp(0.0, side as f32 - 1.0);
        (place as usize, (place as usize + 1).min(side - 1), place.fract())
    };
    for y in 0..side * scale {
        for x in 0..side * scale {
            let ((left, right, across), (top, bottom, down)) = (at(x), at(y));
            let row = |y: usize| f32::from(pixels[y * side + left]) * (1.0 - across) + f32::from(pixels[y * side + right]) * across;
            put(x, y, ((row(top) * (1.0 - down) + row(bottom) * down) * 17.0).round() as u8);
        }
    }
}

/// the console's symbols, the way prompts has them, their text in font.
fn symbols(prompts: &Prompts, font: Option<ab_glyph::FontRef>) -> Vec<Glyph> {
    prompts::codes()
        .map(|code| {
            let drawn = prompts::draw(code, prompts, font.as_ref());
            Glyph { code, alpha: drawn.alpha, left: 0, width: drawn.width, advance: prompts::ADVANCE }
        })
        .collect()
}

/// the font block for face and the symbols, laid out for being mapped at
/// base.
fn write(base: u32, face: &Face, symbols: &[Glyph]) -> Vec<u8> {
    let mut glyphs: Vec<&Glyph> = face.glyphs.iter().chain(symbols).collect();
    glyphs.sort_by_key(|glyph| glyph.code);
    let glyphs = &glyphs[..];
    let count = glyphs.len() as u32;
    let per_sheet = CELLS_PER_SHEET as u32;
    let sheets = count.div_ceil(per_sheet).max(1);
    let sheet_size = SHEET_SIZE;
    let maps = maps(glyphs);

    // sizes first, so every section can get the addr of the next
    const CMAP_HEADER_SIZE: u32 = 0x14;
    const CWDH_HEADER_SIZE: u32 = 0x10;

    let finf_at = FONT_OFFSET + CFNT_SIZE;
    let tglp_at = finf_at + FINF_SIZE;
    let sheet_at = SHEET_OFFSET;
    let cwdh_at = sheet_at + sheets * sheet_size;
    let cwdh_size = CWDH_HEADER_SIZE + align_up(count * 3, 4);
    let mut cmap_at = Vec::with_capacity(maps.len());
    let mut end = cwdh_at + cwdh_size;
    for map in &maps {
        cmap_at.push(end);
        end += CMAP_HEADER_SIZE + align_up(map.payload(), 4);
    }
    let total = end;
    if total > BLOCK_LIMIT {
        log::warn!("the shared font's stand-in takes 0x{total:X} bytes, more than a title may map");
    }

    let mut out = vec![0u8; total as usize];

    // the status word a title polls b4 touching anything else, the region's font, the standard one,
    // and how big the font is (some titles read that to tell the font from a resource of their own)
    put32(&mut out, 0x00, 2);
    put32(&mut out, 0x04, 1);
    put32(&mut out, 0x08, total - FONT_OFFSET);

    // the file header, CFNU instead of CFNT like the console keeps the font, its ptrs already absolute
    // the SDK takes it as is instead of turning offsets into ptrs a second time
    write_magic(&mut out, FONT_OFFSET, b"CFNU");
    put16(&mut out, FONT_OFFSET + 4, 0xFEFF); // little endian
    put16(&mut out, FONT_OFFSET + 6, CFNT_SIZE as u16);
    put32(&mut out, FONT_OFFSET + 8, 0x0300_0000); // version
    put32(&mut out, FONT_OFFSET + 12, total - FONT_OFFSET);
    put32(&mut out, FONT_OFFSET + 16, 3 + maps.len() as u32); // FINF, TGLP, CWDH, the CMAPs

    // FINF, the font's metrics and where the other sections are, a char the font lacks shows as its question mark
    let unknown = glyphs.iter().position(|glyph| glyph.code == u16::from(b'?')).unwrap_or(0);
    write_magic(&mut out, finf_at, b"FINF");
    put32(&mut out, finf_at + 4, FINF_SIZE);
    out[finf_at as usize + 8] = 1; // glyph sheet font
    out[finf_at as usize + 9] = CELL_HEIGHT + 1; // line feed
    put16(&mut out, finf_at + 10, unknown as u16);
    out[finf_at as usize + 12] = 0; // default left spacing
    out[finf_at as usize + 13] = CELL_WIDTH; // default glyph width
    out[finf_at as usize + 14] = face.advance; // default character width
    out[finf_at as usize + 15] = 1; // UTF-16
    put32(&mut out, finf_at + 16, base + tglp_at + SECTION_BODY);
    put32(&mut out, finf_at + 20, base + cwdh_at + SECTION_BODY);
    put32(&mut out, finf_at + 24, base + cmap_at[0] + SECTION_BODY);
    out[finf_at as usize + 28] = CELL_HEIGHT;
    out[finf_at as usize + 29] = CELL_WIDTH;
    out[finf_at as usize + 30] = face.baseline; // ascent

    // TGLP, the sheets the glyph images live in
    write_magic(&mut out, tglp_at, b"TGLP");
    put32(&mut out, tglp_at + 4, cwdh_at - tglp_at);
    out[tglp_at as usize + 8] = CELL_WIDTH;
    out[tglp_at as usize + 9] = CELL_HEIGHT;
    out[tglp_at as usize + 10] = face.baseline;
    out[tglp_at as usize + 11] = glyphs.iter().map(|glyph| glyph.advance).max().unwrap_or(CELL_WIDTH).max(CELL_WIDTH);
    put32(&mut out, tglp_at + 12, sheet_size);
    put16(&mut out, tglp_at + 16, sheets as u16);
    put16(&mut out, tglp_at + 18, SHEET_FORMAT_A4);
    put16(&mut out, tglp_at + 20, COLUMNS);
    put16(&mut out, tglp_at + 22, ROWS);
    put16(&mut out, tglp_at + 24, SHEET_WIDTH);
    put16(&mut out, tglp_at + 26, SHEET_HEIGHT);
    put32(&mut out, tglp_at + 28, base + sheet_at);
    for (index, glyph) in glyphs.iter().enumerate() {
        let (sheet, cell) = (index as u32 / per_sheet, index as u32 % per_sheet);
        draw_glyph(&mut out[(sheet_at + sheet * sheet_size) as usize..][..sheet_size as usize], cell as u16, glyph);
    }

    // CWDH, how wide each glyph is
    write_magic(&mut out, cwdh_at, b"CWDH");
    put32(&mut out, cwdh_at + 4, cwdh_size);
    put16(&mut out, cwdh_at + 8, 0);
    put16(&mut out, cwdh_at + 10, count.saturating_sub(1) as u16);
    put32(&mut out, cwdh_at + 12, 0); // no further width sections
    for (index, glyph) in glyphs.iter().enumerate() {
        let at = (cwdh_at + CWDH_HEADER_SIZE) as usize + index * 3;
        out[at] = glyph.left as u8;
        out[at + 1] = glyph.width;
        out[at + 2] = glyph.advance;
    }

    // CMAP, which glyph each char uses, each map pointing on to the next, runs of chars in a row first and the list of the rest last
    for (i, (map, &at)) in maps.iter().zip(&cmap_at).enumerate() {
        let next = cmap_at.get(i + 1).map_or(0, |&next| base + next + SECTION_BODY);
        write_magic(&mut out, at, b"CMAP");
        put32(&mut out, at + 4, CMAP_HEADER_SIZE + align_up(map.payload(), 4));
        put32(&mut out, at + 16, next);
        match map {
            Map::Direct { begin, end, first } => {
                put16(&mut out, at + 8, *begin);
                put16(&mut out, at + 10, *end);
                put16(&mut out, at + 12, 0); // direct
                put16(&mut out, at + 20, *first);
            }
            Map::Scan(pairs) => {
                put16(&mut out, at + 8, pairs.first().map_or(0, |pair| pair.0));
                put16(&mut out, at + 10, pairs.last().map_or(0, |pair| pair.0));
                put16(&mut out, at + 12, 2); // scan
                put16(&mut out, at + 20, pairs.len() as u16);
                for (n, &(code, index)) in pairs.iter().enumerate() {
                    put16(&mut out, at + 22 + n as u32 * 4, code);
                    put16(&mut out, at + 24 + n as u32 * 4, index);
                }
            }
        }
    }

    out
}

/// how a CMAP gives a char's glyph
enum Map {
    /// chars from begin to end, the glyphs from first on in order
    Direct { begin: u16, end: u16, first: u16 },
    /// pairs of a char and its glyph in char order, the SDK searches them
    Scan(Vec<(u16, u16)>),
}

impl Map {
    fn payload(&self) -> u32 {
        match self {
            Map::Direct { .. } => 2,
            Map::Scan(pairs) => 2 + pairs.len() as u32 * 4,
        }
    }
}

/// the maps that give each glyph's character, glyphs in order of their
/// characters: runs of characters in a row each a direct map, the rest in
/// one scanned list after them.
fn maps(glyphs: &[&Glyph]) -> Vec<Map> {
    let mut maps = Vec::new();
    let mut rest = Vec::new();
    let mut start = 0;
    while start < glyphs.len() {
        let mut end = start + 1;
        while end < glyphs.len() && glyphs[end].code == glyphs[end - 1].code + 1 {
            end += 1;
        }
        if end - start >= DIRECT_RUN {
            maps.push(Map::Direct { begin: glyphs[start].code, end: glyphs[end - 1].code, first: start as u16 });
        } else {
            rest.extend((start..end).map(|index| (glyphs[index].code, index as u16)));
        }
        start = end;
    }
    if !rest.is_empty() || maps.is_empty() {
        maps.push(Map::Scan(rest));
    }
    maps
}

/// puts a glyph's image in a cell of a sheet, laid out like the GPU reads a texture
fn draw_glyph(sheet: &mut [u8], cell: u16, glyph: &Glyph) {
    // past the line that starts each cell
    let [cell_x, cell_y] = cell_origin(cell);
    for (row, line) in glyph.alpha.chunks(CELL_WIDTH as usize).enumerate() {
        for (column, &alpha) in line.iter().enumerate().filter(|&(_, &alpha)| alpha != 0) {
            let texel = morton_index((cell_x + column as u16) as u32, (cell_y + row as u16) as u32, SHEET_WIDTH as u32);
            // two 4 bit texels per byte, low nibble first
            sheet[texel as usize / 2] |= (alpha & 0xF) << if texel.is_multiple_of(2) { 0 } else { 4 };
        }
    }
}

/// the texel of each pixel of a cell, its rows from the top
fn cell_texels(cell: u16) -> impl Iterator<Item = usize> {
    let [cell_x, cell_y] = cell_origin(cell).map(u32::from);
    let rows = 0..u32::from(CELL_HEIGHT);
    rows.flat_map(move |y| (0..u32::from(CELL_WIDTH)).map(move |x| morton_index(cell_x + x, cell_y + y, SHEET_WIDTH.into()) as usize))
}

fn cell_alpha(sheet: &[u8], cell: u16) -> Vec<u8> {
    cell_texels(cell).map(|texel| sheet[texel / 2] >> (texel % 2 * 4) & 0xF).collect()
}

fn clear_cell(sheet: &mut [u8], cell: u16) {
    cell_texels(cell).for_each(|texel| sheet[texel / 2] &= if texel % 2 == 0 { 0xF0 } else { 0x0F });
}

fn cell_origin(cell: u16) -> [u16; 2] {
    [(cell % COLUMNS) * CELL_STRIDE_X + 1, (cell / COLUMNS) * CELL_STRIDE_Y + 1]
}

/// printable ASCII from the 8x8 bitmap font, each pixel blown up
fn bitmap_face() -> Face {
    use crate::services::glyphs::GLYPHS;

    let glyphs = GLYPHS
        .iter()
        .enumerate()
        .map(|(index, rows)| {
            let mut alpha = vec![0u8; CELL_WIDTH as usize * CELL_HEIGHT as usize].into_boxed_slice();
            for (row, bits) in rows.iter().enumerate() {
                for column in (0..8).filter(|column| bits >> (7 - column) & 1 != 0) {
                    for dy in 0..GLYPH_SCALE as usize {
                        for dx in 0..GLYPH_SCALE as usize {
                            let (x, y) = (column * GLYPH_SCALE as usize + dx, row * GLYPH_SCALE as usize + dy);
                            alpha[y * CELL_WIDTH as usize + x] = 15;
                        }
                    }
                }
            }
            Glyph { code: 0x20 + index as u16, alpha, left: 0, width: CELL_WIDTH, advance: CHARACTER_WIDTH }
        })
        .collect();
    Face { glyphs, baseline: CELL_HEIGHT - GLYPH_SCALE as u8, advance: CHARACTER_WIDTH }
}

/// the chars the console's font has, near enough
/// JIS X 0208's, w/ the NEC row of circled numbers, the Latin alphabets of European titles, and full and half width forms
fn characters() -> Vec<char> {
    let mut characters: Vec<char> = include_str!("jis0208.txt").chars().filter(|&c| c != '\n').collect();
    let ranges = [
        0x20..=0x7E,
        0xA0..=0x17F,
        0x2010..=0x2027,
        0x2030..=0x203B,
        0x20AC..=0x20AC,
        0x2122..=0x2122,
        0x2190..=0x2199,
        0x2460..=0x2473,
        0x3000..=0x30FF,
        0xFF01..=0xFF9F,
        0xFFE0..=0xFFE6,
    ];
    characters.extend(ranges.into_iter().flatten().filter_map(char::from_u32));
    characters.sort_unstable();
    characters.dedup();
    characters
}

/// the host's Japanese font made into glyphs the first time a title asks for the shared font, none when the host has no such font
fn host_face() -> Option<&'static Face> {
    static FACE: std::sync::OnceLock<Option<Face>> = std::sync::OnceLock::new();
    FACE.get_or_init(|| {
        let face = host_font_files().iter().filter_map(|(path, data)| {
            let face = rasterize(data, FIT)?;
            log::info!("the shared font's stand-in has {} characters in {}", face.glyphs.len(), path.display());
            Some(face)
        }).reduce(fill)?;
        Some(face)
    })
    .as_ref()
}

/// the host's font for Japanese, for the text on button symbols, none
/// where its glyphs are not good enough for the rest of the font either.
pub(crate) fn host_font() -> Option<ab_glyph::FontRef<'static>> {
    host_face()?;
    host_fonts().into_iter().next()
}

/// the fonts the stand-in's glyphs come from, the first with a character draws it.
fn host_fonts() -> Vec<ab_glyph::FontRef<'static>> {
    host_font_files().iter().filter_map(|(_, data)| ab_glyph::FontRef::try_from_slice_and_index(data, 0).ok()).collect()
}

/// face, w/ the characters it lacks from other.
fn fill(mut face: Face, other: Face) -> Face {
    let has: std::collections::HashSet<u16> = face.glyphs.iter().map(|glyph| glyph.code).collect();
    face.glyphs.extend(other.glyphs.into_iter().filter(|glyph| !has.contains(&glyph.code)));
    face.glyphs.sort_unstable_by_key(|glyph| glyph.code);
    face
}

/// glyphs for the characters a font has, sized as fit says.
fn rasterize(data: &[u8], fit: Fit) -> Option<Face> {
    use ab_glyph::{point, Font, FontRef, PxScale};
    use rayon::prelude::*;

    let font = FontRef::try_from_slice_and_index(data, 0).ok()?;
    let per_unit = fit.em / font.units_per_em()?;
    let scale = PxScale::from(font.height_unscaled() * per_unit);
    let (width, height) = (CELL_WIDTH as usize, CELL_HEIGHT as usize);
    let glyphs: Vec<Glyph> = characters()
        .par_iter()
        .filter_map(|&character| {
            let id = font.glyph_id(character);
            // the glyph a font has for what it lacks
            if id.0 == 0 {
                return None;
            }
            let advance = (font.h_advance_unscaled(id) * per_unit).round().clamp(0.0, 255.0) as u8;
            let mut alpha = vec![0u8; width * height].into_boxed_slice();
            let (mut left, mut drawn) = (0, 0);
            if let Some(outline) = font.outline_glyph(id.with_scale_and_position(scale, point(0.0, fit.baseline as f32))) {
                let bounds = outline.px_bounds();
                left = bounds.min.x.clamp(-128.0, 127.0) as i8;
                drawn = (bounds.max.x - bounds.min.x).clamp(0.0, CELL_WIDTH as f32) as u8;
                outline.draw(|x, y, coverage| {
                    let (x, y) = (x as usize, bounds.min.y as i32 + y as i32);
                    if x < width && (0..height as i32).contains(&y) {
                        let pixel = &mut alpha[y as usize * width + x];
                        *pixel = (*pixel).max((coverage * 15.0).round().clamp(0.0, 15.0) as u8);
                    }
                });
            }
            Some(Glyph { code: character as u16, alpha, left, width: drawn, advance })
        })
        .collect();
    // a font w/ no Japanese at all is no better than the bitmap one
    if !glyphs.iter().any(|glyph| glyph.code == 0x3042) {
        return None;
    }
    let advance = (font.h_advance_unscaled(font.glyph_id('\u{3042}')) * per_unit).round().clamp(0.0, 255.0) as u8;
    Some(Face { glyphs, baseline: fit.baseline, advance })
}

/// M PLUS 1p, under the SIL Open Font License (kiu/fonts), closer to the
/// console's font than Android's own, which fills in the kanji it lacks
const BUNDLED: (&str, &[u8]) = ("MPLUS1p-Medium.ttf", include_bytes!("../../../../kiu/fonts/MPLUS1p-Medium.ttf"));

/// the font drawn in place of the console's own, for the host's menus
pub fn bundled() -> &'static [u8] {
    BUNDLED.1
}

type FontFile = (std::path::PathBuf, std::borrow::Cow<'static, [u8]>);

/// on Android the bundled font, then the first font for Japanese the host has, and where they are, read once.
fn host_font_files() -> &'static [FontFile] {
    static FILES: std::sync::LazyLock<Vec<FontFile>> = std::sync::LazyLock::new(|| {
        let mut files: Vec<FontFile> = Vec::new();
        #[cfg(any(target_os = "android", feature = "bundled-font"))]
        files.push((BUNDLED.0.into(), BUNDLED.1.into()));
        files.extend(font_candidates().into_iter().find_map(|path| Some((path.clone(), std::fs::read(&path).ok()?.into()))));
        files
    });
    &FILES
}

/// where Windows keeps its Japanese fonts
#[cfg(windows)]
fn font_candidates() -> Vec<std::path::PathBuf> {
    let folder = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
    ["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"].iter().map(|name| folder.join(name)).collect()
}

/// where macOS keeps its Japanese fonts
#[cfg(target_os = "macos")]
fn font_candidates() -> Vec<std::path::PathBuf> {
    ["/System/Library/Fonts/ヒラギノ角ゴシック W4.ttc", "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc"]
        .iter()
        .map(std::path::PathBuf::from)
        .collect()
}

/// where Android keeps Noto's Japanese fonts, the variable one on newer releases
#[cfg(target_os = "android")]
fn font_candidates() -> Vec<std::path::PathBuf> {
    ["/system/fonts/NotoSansCJK-Regular.ttc", "/system/fonts/NotoSerifCJK-Regular.ttc", "/system/fonts/DroidSansFallbackFull.ttf", "/system/fonts/DroidSansJapanese.ttf"]
        .iter()
        .map(std::path::PathBuf::from)
        .collect()
}

/// where Linux distros put Noto's Japanese fonts, the medium weight closest to the console's, or else whatever fontconfig picks
#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
fn font_candidates() -> Vec<std::path::PathBuf> {
    let folders = ["/usr/share/fonts/noto-cjk", "/usr/share/fonts/opentype/noto", "/usr/share/fonts/google-noto-cjk", "/usr/share/fonts/noto"];
    let mut paths: Vec<std::path::PathBuf> = ["NotoSansCJK-Medium.ttc", "NotoSansCJK-Regular.ttc", "NotoSansCJK-Bold.ttc"]
        .iter()
        .flat_map(|name| folders.iter().map(move |folder| std::path::Path::new(folder).join(name)))
        .collect();
    if !paths.iter().any(|path| path.exists()) {
        let matched = std::process::Command::new("fc-match").args(["--format=%{file}", ":lang=ja"]).output();
        if let Some(output) = matched.ok().filter(|output| output.status.success()) {
            paths.push(String::from_utf8_lossy(&output.stdout).into_owned().into());
        }
    }
    paths
}

/// moves a font block's internal ptrs to the addr the guest just mapped it at,
/// from wherever it was laid out for b4 (a dump's console or an earlier mapping)
pub fn relocate(memory: &mut crate::memory::Memory, block: u32, paddr: u32) {
    use zakuro_cpu::Bus;

    let header = block + FONT_OFFSET;
    let mut magic = [0u8; 4];
    memory.read_bytes(header, &mut magic);
    if &magic != b"CFNU" && &magic != b"CFNT" {
        return;
    }

    let header_size = memory.read16(header + 6) as u32;
    let sections = memory.read32(header + 16);
    let (mut finf, mut tglp) = (None, None);
    let mut at = header + header_size;
    for _ in 0..sections.min(16) {
        let mut magic = [0u8; 4];
        memory.read_bytes(at, &mut magic);
        let size = memory.read32(at + 4);
        match &magic {
            b"FINF" => finf = finf.or(Some(at)),
            b"TGLP" => tglp = tglp.or(Some(at)),
            _ => {}
        }
        if size == 0 || (finf.is_some() && tglp.is_some()) {
            break;
        }
        at += size;
    }
    let (Some(finf), Some(tglp)) = (finf, tglp) else { return };

    // FINF's pointer to TGLP tells where the block was laid out for
    let laid_out = memory.read32(finf + 16).wrapping_sub(tglp - block + SECTION_BODY);
    let delta = block.wrapping_sub(laid_out);
    if delta == 0 {
        return;
    }
    // the block is mapped read only, so the edits go to the physical pages behind it, not thru the guest's view of them
    let moved = |memory: &mut crate::memory::Memory, at: u32| -> u32 {
        let pointer = memory.read32(at);
        let moved = pointer.wrapping_add(delta);
        memory.write_physical(paddr + (at - block), &moved.to_le_bytes());
        moved
    };
    // FINF's three, the sheet's, then the widths and maps chained on, each
    // pointing at the body of the next past its magic and size
    for field in [16, 20, 24] {
        moved(memory, finf + field);
    }
    moved(memory, tglp + 28);
    for (first, link) in [(finf + 20, 4), (finf + 24, 8)] {
        let mut body = memory.read32(first);
        for _ in 0..256 {
            if memory.read32(body + link) == 0 {
                break;
            }
            body = moved(memory, body + link);
        }
    }

    log::debug!("relocated the shared font for its mapping at 0x{block:08X}");
}

/// index of a texel in a PICA tiled image, 8x8 tiles in raster order and a Z order curve inside each tile
fn morton_index(x: u32, y: u32, width: u32) -> u32 {
    let (tile_x, tile_y) = (x / 8, y / 8);
    let (px, py) = (x % 8, y % 8);
    let mut inside = 0;
    for bit in 0..3 {
        inside |= ((px >> bit) & 1) << (2 * bit);
        inside |= ((py >> bit) & 1) << (2 * bit + 1);
    }
    (tile_y * (width / 8) + tile_x) * 64 + inside
}

fn write_magic(out: &mut [u8], at: u32, magic: &[u8; 4]) {
    out[at as usize..at as usize + 4].copy_from_slice(magic);
}

fn put32(out: &mut [u8], at: u32, value: u32) {
    out[at as usize..at as usize + 4].copy_from_slice(&value.to_le_bytes());
}

fn put16(out: &mut [u8], at: u32, value: u16) {
    out[at as usize..at as usize + 2].copy_from_slice(&value.to_le_bytes());
}

fn get32(data: &[u8], at: u32) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at as usize..)?.get(..4)?.try_into().ok()?))
}

fn get16(data: &[u8], at: u32) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at as usize..)?.get(..2)?.try_into().ok()?))
}

const fn align_up(value: u32, align: u32) -> u32 {
    value.div_ceil(align) * align
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read16(data: &[u8], at: u32) -> u16 {
        u16::from_le_bytes(data[at as usize..at as usize + 2].try_into().unwrap())
    }

    fn read32(data: &[u8], at: u32) -> u32 {
        u32::from_le_bytes(data[at as usize..at as usize + 4].try_into().unwrap())
    }

    const BASE: u32 = 0x1800_0000;
    /// the glyph a char has, the way a title's font library finds it
    /// down the maps from FINF's first, a direct one counting from its first glyph, a scanned one searched
    fn glyph_of(font: &[u8], code: u16) -> Option<u16> {
        let mut body = read32(font, FINF + 24);
        while body != 0 {
            let at = body - BASE - SECTION_BODY;
            let (begin, end, method) = (read16(font, at + 8), read16(font, at + 10), read16(font, at + 12));
            if (begin..=end).contains(&code) {
                match method {
                    0 => return Some(read16(font, at + 20) + (code - begin)),
                    2 => {
                        let count = read16(font, at + 20) as u32;
                        let pairs: Vec<(u16, u16)> = (0..count).map(|n| (read16(font, at + 22 + n * 4), read16(font, at + 24 + n * 4))).collect();
                        if let Ok(found) = pairs.binary_search_by_key(&code, |pair| pair.0) {
                            return Some(pairs[found].1);
                        }
                    }
                    _ => panic!("map method {method}"),
                }
            }
            body = read32(font, at + 16);
        }
        None
    }

    /// the 4 bit alpha of a pixel of a glyph's cell
    fn pixel(font: &[u8], glyph: u16, x: u16, y: u16) -> u8 {
        let tglp = read32(font, FINF + 16) - BASE - SECTION_BODY;
        let sheet_size = read32(font, tglp + 12);
        let sheet_at = read32(font, tglp + 28) - BASE;
        let per_sheet = (COLUMNS * ROWS) as u32;
        let (sheet, cell) = (glyph as u32 / per_sheet, glyph % per_sheet as u16);
        let texel = morton_index(((cell % COLUMNS) * CELL_STRIDE_X + 1 + x) as u32, ((cell / COLUMNS) * CELL_STRIDE_Y + 1 + y) as u32, SHEET_WIDTH as u32);
        let byte = font[(sheet_at + sheet * sheet_size + texel / 2) as usize];
        if texel.is_multiple_of(2) { byte & 0xF } else { byte >> 4 }
    }

    /// a face of the given chars, each w/ one pixel lit where its char says, and its code for a width
    fn face_of(codes: &[u16]) -> Face {
        let glyphs = codes
            .iter()
            .map(|&code| {
                let mut alpha = vec![0u8; CELL_WIDTH as usize * CELL_HEIGHT as usize].into_boxed_slice();
                alpha[(code as usize % CELL_HEIGHT as usize) * CELL_WIDTH as usize + code as usize % CELL_WIDTH as usize] = 9;
                Glyph { code, alpha, left: -1, width: 20, advance: (code % 23) as u8 }
            })
            .collect();
        Face { glyphs, baseline: 20, advance: 22 }
    }

    /// walks the block like a title's font loader does, check the status, find the header,
    /// then follow each section offset and confirm it lands on that section's magic
    #[test]
    fn the_block_parses_as_a_font() {
        let font = write(BASE, &bitmap_face(), &[]);

        assert_eq!(read32(&font, 0), 2, "the status word should say loaded");
        assert_eq!(&font[0x80..0x84], b"CFNU");
        assert_eq!(read32(&font, FONT_OFFSET + 16), 4, "four sections");
        assert_eq!(
            read32(&font, FONT_OFFSET + 12) as usize,
            font.len() - FONT_OFFSET as usize,
            "the recorded size should match the block"
        );

        // FINF follows the header and its three offsets are absolute
        assert_eq!(&font[FINF as usize..FINF as usize + 4], b"FINF");
        for (offset_at, magic) in [(16, b"TGLP"), (20, b"CWDH"), (24, b"CMAP")] {
            let pointer = read32(&font, FINF + offset_at);
            // the offset points past the magic and size, so step back
            let at = (pointer - BASE - SECTION_BODY) as usize;
            assert_eq!(
                &font[at..at + 4],
                magic,
                "offset at +{offset_at} should reach {}",
                std::str::from_utf8(magic).unwrap()
            );
        }
        assert_eq!(glyph_of(&font, u16::from(b'A')), Some(0x41 - 0x20));
        assert_eq!(glyph_of(&font, 0x3042), None);
    }

    /// the sheets are where the GPU can be pointed at, an addr it takes in 8 byte steps
    /// one 4 bytes off had it read every glyph shifted
    #[test]
    fn the_glyph_sheets_are_aligned() {
        let font = write(BASE, &face_of(&(0x20..0x400).collect::<Vec<u16>>()), &[]);
        let tglp = read32(&font, FINF + 16) - BASE - SECTION_BODY;
        assert_eq!(read32(&font, tglp + 28) % SHEET_ALIGN, 0);
        assert_eq!(read32(&font, tglp + 12) % SHEET_ALIGN, 0, "and each sheet after the first");
    }

    /// the sheets have to be fully inside the block, or a title reading a glyph walks off the end of the mapping
    #[test]
    fn the_glyph_sheets_are_within_the_block() {
        for face in [bitmap_face(), face_of(&(0x20..0x1000).collect::<Vec<u16>>())] {
            let font = write(BASE, &face, &[]);
            let tglp = read32(&font, FINF + 16) - BASE - SECTION_BODY;
            let sheets = read16(&font, tglp + 16) as u32;
            let end = read32(&font, tglp + 28) - BASE + sheets * read32(&font, tglp + 12);
            assert!(end <= read32(&font, FINF + 20) - BASE - SECTION_BODY, "the sheets run into the widths");
            assert!(sheets as usize * (COLUMNS * ROWS) as usize >= face.glyphs.len());
        }
    }

    /// every char finds its own glyph, in runs of chars in a row and scattered ones alike,
    /// the glyph's pixel and widths where it put them, and a char the font lacks finds none
    #[test]
    fn every_character_finds_its_glyph() {
        let mut codes: Vec<u16> = (0x20..=0x7E).collect();
        codes.extend([0xA9, 0xE9, 0x2026]);
        codes.extend(0x3041..=0x3096);
        codes.extend([0x4E00, 0x4E03, 0x4E07, 0x4E09, 0x4E0A, 0x6F22, 0x9F8D, 0xFF1F]);
        let face = face_of(&codes);
        let font = write(BASE, &face, &[]);
        assert!(read32(&font, FONT_OFFSET + 16) > 4, "runs and a list of the rest");
        let cwdh = read32(&font, FINF + 20) - BASE - SECTION_BODY + 0x10;
        for (index, &code) in codes.iter().enumerate() {
            assert_eq!(glyph_of(&font, code), Some(index as u16), "character {code:04X}");
            let (x, y) = (code % CELL_WIDTH as u16, code % CELL_HEIGHT as u16);
            assert_eq!(pixel(&font, index as u16, x, y), 9, "character {code:04X}'s pixel");
            let widths = &font[(cwdh + index as u32 * 3) as usize..][..3];
            assert_eq!(widths, [0xFF, 20, (code % 23) as u8], "character {code:04X}'s widths");
        }
        for missing in [0x1F, 0x7F, 0x3040, 0x4E01, 0xFFFF] {
            assert_eq!(glyph_of(&font, missing), None, "character {missing:04X}");
        }
    }

    /// the console's button symbols have glyphs among the font's own
    /// characters, a whole cell wide, and the characters around them keep
    /// theirs. without them a prompt's "\u{E000} OK" lost its button.
    #[test]
    fn the_button_symbols_have_glyphs() {
        let font = write(BASE, &bitmap_face(), &symbols(&Prompts::default(), None));
        let cwdh = read32(&font, FINF + 20) - BASE - SECTION_BODY + 0x10;
        for code in [0xE000, 0xE001, 0xE004, 0xE052, 0xE073, 0xE077, 0xE07E] {
            let glyph = glyph_of(&font, code).unwrap_or_else(|| panic!("no glyph for {code:04X}"));
            assert_eq!(font[(cwdh + glyph as u32 * 3 + 2) as usize], prompts::ADVANCE, "{code:04X}'s advance");
            let lit = (0..CELL_HEIGHT as u16).flat_map(|y| (0..CELL_WIDTH as u16).map(move |x| (x, y))).filter(|&(x, y)| pixel(&font, glyph, x, y) != 0).count();
            assert!(lit > 20, "{code:04X} has {lit} pixels drawn");
        }
        assert_eq!(glyph_of(&font, u16::from(b'A')), Some(0x41 - 0x20));
        assert_eq!(glyph_of(&font, 0xE007), None);
    }

    /// with a font for Japanese on the host, kana, kanji and the alphabet
    /// all have glyphs with something drawn, and the block stays as small
    /// as the console's.
    #[test]
    fn the_host_font_draws_japanese() {
        let Some(face) = host_face() else {
            eprintln!("no font for Japanese on this host");
            return;
        };
        let font = write(BASE, face, &symbols(&Prompts::default(), host_font()));
        assert!(font.len() as u32 <= BLOCK_LIMIT, "0x{:X} bytes", font.len());
        for character in ['あ', 'ア', '漢', '字', 'A', 'z', 'é', '！', '・'] {
            let glyph = glyph_of(&font, character as u16).unwrap_or_else(|| panic!("no glyph for {character}"));
            let lit = (0..CELL_HEIGHT as u16).flat_map(|y| (0..CELL_WIDTH as u16).map(move |x| (x, y))).filter(|&(x, y)| pixel(&font, glyph, x, y) != 0).count();
            assert!(lit > 4, "{character} has {lit} pixels drawn");
        }
        assert!(glyph_of(&font, ' ' as u16).is_some());
    }

    /// the bundled font's letters keep their descenders and accents, less a
    /// sliver of a pixel.
    #[test]
    fn the_bundled_font_fits_the_cells() {
        use ab_glyph::Font;
        let font = ab_glyph::FontRef::try_from_slice(BUNDLED.1).expect("the bundled font parses");
        let per_unit = FIT.em / font.units_per_em().unwrap();
        let baseline = f32::from(FIT.baseline);
        for character in ('!'..='~').chain("ÀÁÂÃÄÇÈÉÊËÌÍÎÏÑÒÓÔÕÖÙÚÛÜßàáâãäçèéêëìíîïñòóôõöùúûü¿¡".chars()) {
            let outline = font.outline(font.glyph_id(character)).expect("an outline").bounds;
            let (top, bottom) = (baseline - outline.min.y.max(outline.max.y) * per_unit, baseline - outline.min.y.min(outline.max.y) * per_unit);
            assert!(top > -0.75 && bottom < f32::from(CELL_HEIGHT) + 0.25, "{character}: rows {top} to {bottom}");
        }
    }

    /// the host's font keeps its descenders too, less a sliver of a pixel.
    #[test]
    fn the_host_fonts_descenders_fit_the_cells() {
        use ab_glyph::Font;
        let Some(font) = host_font() else {
            eprintln!("no font for Japanese on this host");
            return;
        };
        let per_unit = FIT.em / font.units_per_em().unwrap();
        for character in "gjpqy".chars() {
            let outline = font.outline(font.glyph_id(character)).expect("an outline").bounds;
            let bottom = f32::from(FIT.baseline) - outline.min.y.min(outline.max.y) * per_unit;
            assert!(bottom < f32::from(CELL_HEIGHT) + 0.5, "{character}: down to row {bottom}");
        }
    }

    /// a state saved when the glyphs were another size gets the same font as
    /// one saved now
    #[test]
    fn a_font_of_another_size_is_redrawn() {
        let Some((_, data)) = host_font_files().first() else {
            eprintln!("no font for Japanese on this host");
            return;
        };
        let symbols = symbols(&Prompts::default(), None);
        let block = |fit| write(BASE, &rasterize(data, fit).expect("the host font has Japanese"), &symbols);
        let (mut old, new) = (block(Fit { em: 22.0, baseline: 20 }), block(FIT));
        assert_ne!(old, new);
        redraw_block(&mut old, rasterize(data, FIT).as_ref(), &symbols).unwrap();
        assert!(old == new);
    }

    /// a state from a computer with another font has other chars in other
    /// cells. each stays where the title finds it, with this one's image, and
    /// one that only the other font has keeps its own
    #[test]
    fn another_computers_font_is_redrawn_in_its_places() {
        let mut theirs = face_of(&[0x20, 0x41, 0x42, 0x3042, 0x4E00, 0x4E03]);
        theirs.glyphs.iter_mut().for_each(|glyph| glyph.alpha.fill(3));
        let mut data = write(BASE, &theirs, &symbols(&Prompts::default(), None));
        let before = data.clone();
        let ours = face_of(&[0x20, 0x41, 0x43, 0x44, 0x3042, 0x4E03]);
        redraw_block(&mut data, Some(&ours), &symbols(&Prompts::default(), None)).unwrap();
        let widths = get32(&data, FINF + 20).unwrap() - BASE - SECTION_BODY + 0x10;
        for code in [0x41, 0x3042, 0x4E03] {
            let glyph = glyph_of(&data, code).unwrap();
            assert_eq!(Some(glyph), glyph_of(&before, code));
            assert_eq!(pixel(&data, glyph, code % 24, code % 24), 9);
            assert_eq!(pixel(&data, glyph, code % 24, (code + 1) % 24), 0, "nothing of the old image");
            assert_eq!(data[(widths + u32::from(glyph) * 3 + 2) as usize], (code % 23) as u8);
        }
        for code in [0x42, 0x4E00] {
            let glyph = glyph_of(&data, code).unwrap();
            assert_eq!((pixel(&data, glyph, 0, 0), pixel(&data, glyph, 23, 23)), (3, 3));
        }
        assert_eq!((glyph_of(&data, 0x43), data.len()), (None, before.len()));
        // without a font here the letters stay theirs
        let mut data = before.clone();
        redraw_block(&mut data, None, &symbols(&Prompts::default(), None)).unwrap();
        assert!(data == before);
    }

    /// a font dumped from a console, or anything else, is left alone
    #[test]
    fn only_a_stand_in_is_redrawn() {
        let block = write(BASE, &face_of(&[0x20, 0x41]), &[]);
        assert!(Layout::of(&block).is_some());
        // the magic, a cell's width, the sheets' format and size, their place, and a map's kind
        let map = get32(&block, FINF + 24).unwrap() - BASE - SECTION_BODY;
        for at in [FONT_OFFSET, TGLP + 8, TGLP + 18, TGLP + 24, TGLP + 28, map + 12] {
            let mut other = block.clone();
            other[at as usize] ^= 1;
            assert!(Layout::of(&other).is_none(), "0x{at:X}");
        }
        for length in [0, 0x90, 0x100, block.len() / 2, block.len() - 4] {
            assert!(Layout::of(&block[..length]).is_none(), "{length} bytes");
        }
    }

    /// a button is drawn at the outlines' own size, with all of it inside
    /// what the title draws of its cell
    #[test]
    fn button_symbols_are_drawn_at_the_size_of_the_outlines() {
        let prompts = Prompts::default();
        for glyph in symbols(&prompts, None) {
            let lit = |x: usize| (0..24).any(|y| glyph.alpha[y * 24 + x] != 0);
            // the bitmap font has no card suits, so there is nothing of those
            let width = (0..24).rfind(|&x| lit(x)).map_or(0, |last| last + 1);
            assert_eq!((glyph.left, usize::from(glyph.width)), (0, width), "{:04X}", glyph.code);
        }
        let native = write(BASE, &face_of(&[0x41]), &symbols(&prompts, None));
        let sheet = &native[SHEET_OFFSET as usize..][..SHEET_SIZE as usize];
        let larger = outline_sheet(&[], FIT, &[Some(0x41), Some(0xE000)], sheet, &prompts);
        let row = |x: usize| larger[((4 + 48) * 1024 + (26 * 4) + x) * 4 + 3];
        // the ring's edge falls between the native cell's pixels: 11 of them from the middle
        assert!((0..96).any(|x| row(x) == 255) && row(0) == 0 && row(3) == 0 && row(4) > 200, "{:?}", (0..12).map(row).collect::<Vec<_>>());
        // the letter no font here has is enlarged
        let letter = (0..96).flat_map(|y| (0..96).map(move |x| (x, y))).map(|(x, y)| larger[((4 + y) * 1024 + 4 + x) * 4 + 3]).max();
        assert!(letter.unwrap() > 100);
    }

    /// Android's stand-in: the bundled font's letters, the host's for the
    /// kanji it lacks, in the native sheets and the outlines alike.
    #[test]
    fn the_host_font_fills_in_what_the_bundled_one_lacks() {
        use ab_glyph::Font;
        let bundled = ab_glyph::FontRef::try_from_slice(BUNDLED.1).expect("the bundled font parses");
        let own = rasterize(BUNDLED.1, FIT).expect("the bundled font has Japanese");
        for glyph in own.glyphs.iter().filter(|glyph| glyph.code < 0x180) {
            let blank = glyph.alpha.iter().all(|&alpha| alpha == 0);
            assert!(!blank || matches!(glyph.code, 0x20 | 0xA0 | 0xAD), "U+{:04X} is blank", glyph.code);
        }
        let Some((_, data)) = host_font_files().first() else {
            eprintln!("no font for Japanese on this host");
            return;
        };
        let host = ab_glyph::FontRef::try_from_slice_and_index(data, 0).expect("the host font parses");
        let count = own.glyphs.len();
        let face = fill(own, rasterize(data, FIT).expect("the host font has Japanese"));
        assert!(face.glyphs.len() > count);
        assert!(face.glyphs.windows(2).all(|pair| pair[0].code < pair[1].code), "sorted, one glyph a character");
        let font = write(BASE, &face, &symbols(&Prompts::default(), Some(bundled.clone())));
        assert!(font.len() as u32 <= BLOCK_LIMIT, "0x{:X} bytes", font.len());

        let kanji = face.glyphs.iter().find(|glyph| (0x4E00..0xA000).contains(&glyph.code)
            && bundled.glyph_id(char::from_u32(glyph.code.into()).unwrap()).0 == 0).expect("a kanji only the host has");
        let mut native = vec![0; SHEET_SIZE as usize];
        draw_glyph(&mut native, 0, kanji);
        let (glyphs, prompts) = ([Some(kanji.code)], Prompts::default());
        let both = outline_sheet(&[bundled, host.clone()], FIT, &glyphs, &native, &prompts);
        assert!(both == outline_sheet(&[host], FIT, &glyphs, &native, &prompts), "the host's outline, not the bundled font's box");
    }

    #[test]
    fn the_outline_sheet_refines_letters_and_symbols() {
        let (Some(face), Some(font)) = (host_face(), host_font()) else { return };
        let letter = face.glyphs.iter().find(|glyph| glyph.code == u16::from(b'A')).expect("A glyph");
        let prompts = Prompts::default();
        let button = &symbols(&prompts, Some(font.clone()))[0];
        let mut native = vec![0; SHEET_SIZE as usize];
        draw_glyph(&mut native, 0, letter);
        draw_glyph(&mut native, 1, button);
        let rgba = outline_sheet(&[font], FIT, &[Some(letter.code), Some(button.code)], &native, &prompts);
        let scale = OUTLINE_SCALE as usize;
        let width = SHEET_WIDTH as usize * scale;
        let alpha = |x: usize, y: usize| rgba[(y * width + x) * 4 + 3];
        let [letter_x, letter_y] = cell_origin(0).map(|at| usize::from(at) * scale);
        assert!((0..CELL_HEIGHT as usize * scale).any(|y|
            (0..usize::from(letter.width) * scale).any(|x| alpha(letter_x + x, letter_y + y) % 17 != 0)),
            "the outline has coverage between native A4 levels");
        let [button_x, button_y] = cell_origin(1).map(|at| usize::from(at) * scale);
        let mut between = 0;
        for y in 0..CELL_HEIGHT as usize {
            for x in 0..CELL_WIDTH as usize {
                let part = |n: usize| f32::from(alpha(button_x + x * scale + n % scale, button_y + y * scale + n / scale));
                let parts = scale * scale;
                let mean = (0..parts).map(part).sum::<f32>() / parts as f32;
                let coarse = f32::from(button.alpha[y * CELL_WIDTH as usize + x]) * 17.0;
                assert!((mean - coarse).abs() < 40.0, "the same picture at {x}, {y}: {mean} for {coarse}");
                between += usize::from((0..parts).any(|n| part(n) != part(0)));
            }
        }
        assert!(between > 40, "edges inside {between} of the coarse pixels");
    }

    #[test]
    fn outline_replacements_require_native_font_bytes_at_the_right_address() {
        let Some(face) = host_face() else { return };
        let native = write(BASE, face, &symbols(&Prompts::default(), host_font()));
        let sheets = outline_sheets(BASE, native.clone(), &Prompts::default()).expect("outline sheets");
        let address = BASE + SHEET_OFFSET;
        let mut bytes = native[SHEET_OFFSET as usize..(SHEET_OFFSET + SHEET_SIZE) as usize].to_vec();
        let lookup = |addr, data: &[u8]| sheets(addr, TextureFormat::A4, SHEET_WIDTH.into(), SHEET_HEIGHT.into(), data);
        assert!(lookup(address, &bytes).is_some());
        assert!(lookup(address + SHEET_SIZE, &bytes).is_none());
        bytes[0] ^= 1;
        assert!(lookup(address, &bytes).is_none());
    }
}
