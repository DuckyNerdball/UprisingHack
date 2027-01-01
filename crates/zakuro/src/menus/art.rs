//! The game's own menu art for the Frontend Menu: its frames, vines, icons and lettering, read from the player's
//! dump when the menu opens. UprisingHack ships none of it. A Mod's texture pack that has a picture for one of these
//! textures, such as HD Glyphs, gives a sharper one.
//!
//! Everything is kept as white shapes, tinted as they are drawn. The console's are small, so they are enlarged
//! with their edges kept hard.

mod drawn;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

use egui::{pos2, vec2, Color32, Mesh, Painter, Pos2, Rect, Vec2};
use image::imageops::{resize, FilterType};
use zakuro_fs::{menu, Title};
use zakuro_gpu::{pack::Pack, texture::TextureFormat};

use super::sounds::Sounds;

/// what a part of a texture is taken as
#[derive(Clone, Copy, PartialEq)]
enum Take {
    /// what is white
    White,
    /// what is there, whatever its colour
    Solid,
    /// what is white, with what is not joined to the largest drawing left out
    Alone,
}

/// a part of a texture: its name here, its archive and texture, the texels (left, top, right, bottom), and how tall it
/// is kept, about twice what it is at 720p
struct Part(&'static str, &'static str, &'static str, [u32; 4], Take, u32);

const COMMON: &str = "info/common";
const OPTIONS: &str = "menu/170";
const CONTROLS: &str = "menu/190";
const MAIN: &str = "menu/040";

const PARTS: &[Part] = &[
    // the Options Screen's ground
    Part("vine-long", OPTIONS, "MenOptionCmnUp0005", [0, 0, 63, 256], Take::Alone, 1024),
    Part("vine-curl", OPTIONS, "MenOptionCmnUp0005", [67, 50, 158, 189], Take::Alone, 640),
    Part("ivy", OPTIONS, "MenOptionCmnUp0005", [128, 0, 256, 127], Take::Alone, 640),
    Part("laurel", OPTIONS, "MenOptionCmnUp0005", [193, 129, 256, 256], Take::Alone, 512),
    Part("tree", OPTIONS, "MenOptionCmnUp0005", [69, 118, 184, 256], Take::Alone, 800),
    Part("flourish", MAIN, "MenTopUp0000", [0, 0, 128, 64], Take::White, 192),
    // the ironwork round a row: the lower left corner, and the light round a selected one
    Part("iron-end", CONTROLS, "MenOptionSousaBt0000", [0, 0, 34, 26], Take::White, 128),
    Part("light", CONTROLS, "MenOptionSousaBt0002", [0, 0, 41, 64], Take::White, 192),
    Part("light-edge", CONTROLS, "MenOptionSousaBt0002", [0, 0, 41, 64], Take::Solid, 192),
    // the Pause Screen's black pieces
    Part("bar", COMMON, "gm_01", [238, 0, 253, 30], Take::White, 128),
    Part("bar-edge", COMMON, "gm_01", [238, 0, 253, 30], Take::Solid, 128),
    Part("banner", COMMON, "gm_01", [0, 116, 168, 146], Take::White, 96),
    Part("banner-edge", COMMON, "gm_01", [0, 116, 168, 146], Take::Solid, 96),
    Part("pill-end", COMMON, "gm_01", [243, 174, 254, 192], Take::White, 96),
    // icons
    Part("back", "menu/080", "MenHowto0000", [0, 59, 38, 94], Take::White, 160),
    Part("wrench", COMMON, "gm_01", [190, 133, 213, 154], Take::White, 96),
    Part("buttons", COMMON, "gm_01", [212, 133, 233, 155], Take::White, 96),
    Part("plus", COMMON, "gm_01", [194, 157, 209, 172], Take::White, 96),
    Part("sight", COMMON, "gm_01", [213, 155, 231, 173], Take::White, 96),
    Part("homing", COMMON, "gm_01", [231, 155, 251, 174], Take::White, 96),
    Part("autofire", COMMON, "gm_01", [144, 179, 162, 197], Take::White, 96),
    Part("note", COMMON, "gm_01", [204, 174, 221, 194], Take::White, 96),
    Part("speech", COMMON, "gm_01", [224, 177, 242, 192], Take::White, 96),
    Part("hand", COMMON, "gm_01", [160, 198, 180, 215], Take::White, 96),
    Part("pit", COMMON, "gm_01", [200, 198, 221, 218], Take::White, 96),
    Part("wing", "menu/440", "MenGachapon_Bt0012", [156, 0, 204, 38], Take::Alone, 96),
];

/// a letter of the game's titles: where it is, whether it is black inside a white outline there, and where those
/// texels go in a line whose capitals are 100 tall
struct Letter {
    letter: char,
    from: (&'static str, &'static str),
    dark: bool,
    texels: [u32; 4],
    place: [f32; 4],
    wide: f32,
}

const LETTERS: &[Letter] = &[
    Letter { letter: 'A', from: ("040", "MenTopUp_Lang0001"), dark: true, texels: [22, 47, 47, 81], place: [-4.7, -9.8, 86.6, 105.6], wide: 82.0 },
    Letter { letter: 'B', from: ("040", "MenTopUp_Lang0001"), dark: true, texels: [90, 90, 115, 123], place: [-4.0, -6.2, 81.0, 105.8], wide: 75.0 },
    Letter { letter: 'C', from: ("130", "MenStockroomUp0007"), dark: false, texels: [26, 26, 53, 64], place: [-4.2, -7.1, 74.0, 105.4], wide: 71.0 },
    Letter { letter: 'D', from: ("100", "MenTraining_Lang0000"), dark: true, texels: [93, 85, 112, 111], place: [-10.1, -8.2, 87.0, 104.7], wide: 79.0 },
    Letter { letter: 'E', from: ("130", "MenStockroomUp0007"), dark: false, texels: [139, 34, 163, 64], place: [-5.6, -7.6, 84.0, 107.0], wide: 78.0 },
    Letter { letter: 'F', from: ("220", "MenOptionOthersBt_Lang0001"), dark: false, texels: [119, 17, 133, 35], place: [-8.8, -10.8, 85.8, 112.5], wide: 74.0 },
    Letter { letter: 'G', from: ("110", "MenAlterUp0001"), dark: false, texels: [25, 18, 48, 48], place: [-5.5, -7.3, 86.2, 109.1], wide: 79.0 },
    Letter { letter: 'H', from: ("040", "MenTopUp_Lang0001"), dark: true, texels: [40, 5, 67, 37], place: [-6.3, -5.0, 87.7, 103.6], wide: 82.0 },
    Letter { letter: 'I', from: ("190", "MenOptionSousaBt_Lang00000"), dark: false, texels: [52, 227, 63, 252], place: [-6.4, -6.5, 48.5, 105.2], wide: 40.0 },
    Letter { letter: 'K', from: ("040", "MenTopUp_Lang0001"), dark: true, texels: [146, 97, 167, 123], place: [-7.2, -8.5, 86.7, 107.6], wide: 79.0 },
    Letter { letter: 'L', from: ("130", "MenStockroomUp0007"), dark: false, texels: [118, 34, 141, 64], place: [-6.0, -7.6, 79.9, 107.0], wide: 75.0 },
    Letter { letter: 'M', from: ("130", "MenStockroomUp0007"), dark: false, texels: [75, 34, 98, 64], place: [-3.9, -7.6, 82.0, 107.0], wide: 77.0 },
    Letter { letter: 'N', from: ("040", "MenTopUp_Lang0000"), dark: true, texels: [157, 217, 179, 246], place: [-4.9, -7.0, 82.4, 106.5], wide: 78.0 },
    Letter { letter: 'O', from: ("170", "MenOptionTopBt_Lang00000"), dark: false, texels: [13, 90, 39, 124], place: [-3.5, -7.7, 84.4, 105.7], wide: 78.0 },
    Letter { letter: 'P', from: ("130", "MenStockroomUp0007"), dark: false, texels: [97, 34, 120, 64], place: [-4.8, -7.6, 81.1, 107.0], wide: 74.0 },
    Letter { letter: 'Q', from: ("400", "MenPreHelpBt_Lang0000"), dark: false, texels: [43, 102, 60, 127], place: [-10.8, -9.2, 85.4, 124.2], wide: 78.0 },
    Letter { letter: 'R', from: ("040", "MenTopUp_Lang0001"), dark: true, texels: [45, 48, 71, 81], place: [-5.5, -6.4, 89.4, 105.6], wide: 83.0 },
    Letter { letter: 'S', from: ("040", "MenTopUp_Lang0000"), dark: true, texels: [81, 3, 108, 42], place: [-2.4, -6.5, 74.1, 104.4], wide: 70.0 },
    Letter { letter: 'T', from: ("130", "MenStockroomUp0007"), dark: false, texels: [161, 34, 184, 64], place: [-4.6, -7.6, 81.3, 107.0], wide: 75.0 },
    Letter { letter: 'U', from: ("170", "MenOptionTopBt_Lang00000"), dark: false, texels: [64, 53, 84, 80], place: [-5.5, -7.4, 83.0, 107.5], wide: 75.0 },
    Letter { letter: 'V', from: ("170", "MenOptionTopBt_Lang00000"), dark: false, texels: [9, 47, 33, 80], place: [-5.5, -4.2, 77.8, 105.9], wide: 73.0 },
    Letter { letter: 'W', from: ("040", "MenTopUp_Lang0001"), dark: true, texels: [81, 12, 101, 38], place: [-7.3, -6.7, 82.3, 109.1], wide: 76.0 },
    Letter { letter: 'X', from: ("400", "MenPreHelpBt_Lang0000"), dark: false, texels: [192, 107, 204, 123], place: [-12.5, -8.3, 86.6, 113.8], wide: 76.0 },
    Letter { letter: 'Y', from: ("040", "MenTopUp_Lang0001"), dark: true, texels: [198, 12, 218, 37], place: [-4.4, -6.7, 83.4, 104.7], wide: 78.0 },
    Letter { letter: '/', from: ("190", "MenOptionSousaBt_Lang00000"), dark: false, texels: [125, 36, 142, 63], place: [-5.1, -7.5, 60.7, 107.6], wide: 53.0 },
];

/// the digits beside the battle's score, all in one row, by where each starts, ends, and how wide it is
const DIGITS: [(u32, u32, f32); 10] = [(1, 12, 73.0), (15, 23, 59.0), (28, 37, 71.0), (41, 50, 66.0), (54, 63, 79.0), (67, 76, 69.0), (80, 89, 70.0), (93, 102, 73.0), (106, 115, 68.0), (119, 128, 70.0)];

/// how tall a capital is in the largest sheet of letters, and the room round each
const CAPITAL: f32 = 96.0;
const ROOM: u32 = 16;
const SHEET: u32 = 2048;
/// between two letters, and for a space, in a line whose capitals are 100 tall
const GAP: f32 = 4.0;
const SPACE: f32 = 30.0;
/// small capitals beside full ones
const SMALL: f32 = 0.76;

/// a white shape: how much of each pixel it covers
type Mask = image::ImageBuffer<image::Luma<f32>, Vec<f32>>;

/// a texture as its white and as what is there, and how many pixels a texel is
struct Source {
    white: Mask,
    dark: Mask,
    solid: Mask,
    scale: f32,
}

/// the archives of a dump, each opened once
struct Archives<'a> {
    title: &'a Title,
    region: &'static str,
    pack: Option<Pack>,
    open: HashMap<&'static str, Vec<menu::Texture>>,
}

impl Archives<'_> {
    fn open(title: &Title, pack: Option<Pack>) -> Option<Archives<'_>> {
        let region = ["us", "eu", "jp"].into_iter().find(|region| title.romfs.as_ref().is_some_and(|files| files.lookup(&format!("{region}/{OPTIONS}.zrc")).is_ok()))?;
        Some(Archives { title, region, pack, open: HashMap::new() })
    }

    fn textures(&mut self, archive: &'static str) -> &[menu::Texture] {
        let (title, region) = (self.title, self.region);
        self.open.entry(archive).or_insert_with(|| {
            let read = || {
                let files = title.romfs.as_ref()?;
                let file = files.lookup(&format!("{region}/{archive}.zrc")).ok()?;
                let data = menu::lz11_decompress(title.read_romfs(&file, 0, file.data_size as usize)?).ok()?;
                // the textures are in CGFX files, some inside archives of their own
                let starts = memchr_all(&data, b"CGFX");
                Some(starts.into_iter().filter_map(|at| menu::textures_read(&data[at..]).ok()).flat_map(|(_, textures)| textures).collect())
            };
            read().unwrap_or_default()
        })
    }

    fn source(&mut self, archive: &'static str, name: &str) -> Option<Source> {
        self.textures(archive);
        let texture = self.open[archive].iter().find(|texture| texture.name == name)?;
        let (width, height) = (texture.width(), texture.height());
        let format = TextureFormat::from_raw(texture.format());
        if width == 0 || height == 0 || texture.pixels.len() < (width * height * format.bits_per_pixel() / 8) as usize {
            return None;
        }
        let largest = &texture.pixels[..(width * height * format.bits_per_pixel() / 8) as usize];
        let sharper = self.pack.as_ref().and_then(|pack| {
            let picture = pack.find(largest, format, width, height, &mut Vec::new())?.read_now(2048)?;
            // a picture of another shape isn't laid out as the texture is
            (picture.width * height == picture.height * width && picture.width >= width).then_some(picture)
        });
        Some(match sharper {
            Some(picture) => {
                let level = picture.levels[0];
                let texels = picture.texels[level.offset..].as_chunks::<4>().0;
                Source::new(level.width, level.height, texels, level.width as f32 / width as f32)
            }
            None => Source::new(width, height, &zakuro_gpu::texture::decode(largest, format, width, height), 1.0),
        })
    }
}

fn memchr_all(data: &[u8], word: &[u8; 4]) -> Vec<usize> {
    data.windows(4).enumerate().step_by(4).filter(|(_, four)| four == word).map(|(at, _)| at).collect()
}

impl Source {
    fn new(width: u32, height: u32, texels: &[[u8; 4]], scale: f32) -> Source {
        let of = |ink: fn([f32; 4]) -> f32| {
            Mask::from_fn(width, height, |x, y| image::Luma([ink(texels[(y * width + x) as usize].map(|c| f32::from(c) / 255.0))]))
        };
        Source {
            white: of(|[r, g, b, a]| a * (r + g + b) / 3.0),
            dark: of(|[r, g, b, a]| a * (1.0 - (r + g + b) / 3.0)),
            solid: of(|[.., a]| a),
            scale,
        }
    }

    fn cut(&self, from: &Mask, texels: [u32; 4]) -> Mask {
        let [left, top, right, bottom] = texels.map(|texel| (texel as f32 * self.scale).round() as u32);
        let (left, top) = (left.min(from.width()), top.min(from.height()));
        image::imageops::crop_imm(from, left, top, right.min(from.width()).saturating_sub(left), bottom.min(from.height()).saturating_sub(top)).to_image()
    }
}

/// `mask` at another size. Enlarged, its edges are made as hard as they were between two texels.
fn sized(mask: &Mask, width: u32, height: u32) -> Mask {
    let (width, height) = (width.max(1), height.max(1));
    let larger = height as f32 / mask.height().max(1) as f32;
    if larger <= 1.2 {
        return resize(mask, width, height, FilterType::Lanczos3);
    }
    let mut smooth = resize(mask, width, height, FilterType::CatmullRom);
    // how strong the shape is about here: a faint one stays faint
    let about = Mask::from_fn(mask.width(), mask.height(), |x, y| {
        let near = |at: u32, most: u32| at.saturating_sub(1)..=(at + 1).min(most - 1);
        image::Luma([near(y, mask.height()).flat_map(|v| near(x, mask.width()).map(move |u| (u, v))).map(|(u, v)| mask.get_pixel(u, v).0[0]).fold(0.0, f32::max)])
    });
    let about = resize(&about, width, height, FilterType::Triangle);
    let hard = larger.min(3.5);
    for (pixel, about) in smooth.pixels_mut().zip(about.pixels()) {
        let most = about.0[0];
        pixel.0[0] = if most < 0.02 { 0.0 } else { ((pixel.0[0] / most - 0.48) * hard + 0.5).clamp(0.0, 1.0) * most };
    }
    smooth
}

/// which pixels are joined to each other above `level`, the most of them, without the corners of what is beside it
fn largest(mask: &Mask, level: f32) -> Vec<bool> {
    let (width, height) = (mask.width() as usize, mask.height() as usize);
    let on: Vec<bool> = mask.pixels().map(|pixel| pixel.0[0] > level).collect();
    let mut seen = vec![false; on.len()];
    let mut best: Vec<usize> = Vec::new();
    for start in 0..on.len() {
        if !on[start] || seen[start] {
            continue;
        }
        let found = joined(start, width, height, &mut seen, |at| on[at]);
        if found.len() > best.len() {
            best = found;
        }
    }
    let mut kept = vec![false; on.len()];
    best.into_iter().for_each(|at| kept[at] = true);
    kept
}

/// the pixels reached from `start` over those `on`
fn joined(start: usize, width: usize, height: usize, seen: &mut [bool], on: impl Fn(usize) -> bool) -> Vec<usize> {
    seen[start] = true;
    let mut found = vec![start];
    let mut next = 0;
    while next < found.len() {
        let at = found[next];
        next += 1;
        let (x, y) = (at % width, at / width);
        for to in [(x > 0).then(|| at - 1), (x + 1 < width).then_some(at + 1), (y > 0).then(|| at - width), (y + 1 < height).then_some(at + width)].into_iter().flatten() {
            if !seen[to] && on(to) {
                seen[to] = true;
                found.push(to);
            }
        }
    }
    found
}

/// `kept` and what is up to `by` pixels from it
fn wider(kept: &[bool], width: usize, by: usize) -> Vec<bool> {
    let height = kept.len() / width.max(1);
    let mut across = vec![false; kept.len()];
    let mut out = vec![false; kept.len()];
    for at in (0..kept.len()).filter(|&at| kept[at]) {
        let (x, y) = (at % width, at / width);
        across[y * width + x.saturating_sub(by)..=y * width + (x + by).min(width - 1)].fill(true);
    }
    for at in (0..kept.len()).filter(|&at| across[at]) {
        let (x, y) = (at % width, at / width);
        for v in y.saturating_sub(by)..=(y + by).min(height - 1) {
            out[v * width + x] = true;
        }
    }
    out
}

fn without(mask: &mut Mask, kept: &[bool]) {
    mask.pixels_mut().zip(kept).filter(|(_, kept)| !**kept).for_each(|(pixel, _)| pixel.0[0] = 0.0);
}

fn alone(mut mask: Mask, by: usize) -> Mask {
    let kept = wider(&largest(&mask, 0.35), mask.width() as usize, by);
    without(&mut mask, &kept);
    mask
}

/// what an outline holds: the pixels not reached from outside it
fn inside(outline: &Mask, level: f32) -> Mask {
    let (width, height) = (outline.width() as usize + 2, outline.height() as usize + 2);
    let wall = |at: usize| {
        let (x, y) = (at % width, at / width);
        x > 0 && y > 0 && x + 1 < width && y + 1 < height && outline.get_pixel(x as u32 - 1, y as u32 - 1).0[0] > level
    };
    let mut seen = vec![false; width * height];
    joined(0, width, height, &mut seen, |at| !wall(at));
    Mask::from_fn(outline.width(), outline.height(), |x, y| image::Luma([if seen[(y as usize + 1) * width + x as usize + 1] { 0.0 } else { 1.0 }]))
}

/// an outline drawn at a size, `scale` pixels a unit, from `left`, `top`
fn drawn(path: &str, scale: f32, [left, top]: [f32; 2], width: u32, height: u32) -> Mask {
    const LINES: usize = 4;
    let mut edges: Vec<[Pos2; 2]> = Vec::new();
    let (mut start, mut at) = (Pos2::ZERO, Pos2::ZERO);
    let mut rest = path;
    while let Some(command) = rest.chars().next() {
        rest = &rest[1..];
        let end = rest.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(rest.len());
        let numbers: Vec<f32> = rest[..end].split_whitespace().filter_map(|number| number.parse().ok()).collect();
        rest = &rest[end..];
        let points: Vec<Pos2> = numbers.as_chunks::<2>().0.iter().map(|&[x, y]| pos2((x - left) * scale, (y - top) * scale)).collect();
        match (command, points.as_slice()) {
            ('M', &[to]) => {
                edges.push([at, start]);
                (start, at) = (to, to);
            }
            ('L', &[to]) => {
                edges.push([at, to]);
                at = to;
            }
            ('C', &[a, b, to]) => {
                let from = at;
                for step in 1..=12 {
                    let t = step as f32 / 12.0;
                    let u = 1.0 - t;
                    let on = |p: fn(Pos2) -> f32| u * u * u * p(from) + 3.0 * u * u * t * p(a) + 3.0 * u * t * t * p(b) + t * t * t * p(to);
                    let to = pos2(on(|p| p.x), on(|p| p.y));
                    edges.push([at, to]);
                    at = to;
                }
            }
            _ => {
                edges.push([at, start]);
                at = start;
            }
        }
    }
    edges.push([at, start]);
    let mut mask = Mask::new(width, height);
    let mut crossings = Vec::new();
    for line in 0..height as usize * LINES {
        let y = (line as f32 + 0.5) / LINES as f32;
        crossings.clear();
        crossings.extend(edges.iter().filter(|[a, b]| (a.y <= y) != (b.y <= y)).map(|[a, b]| a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x)));
        crossings.sort_by(f32::total_cmp);
        for &[from, to] in crossings.as_chunks::<2>().0 {
            let (from, to) = (from.clamp(0.0, width as f32), to.clamp(0.0, width as f32));
            for x in from as u32..(to.ceil() as u32).min(width) {
                let covered = (to.min(x as f32 + 1.0) - from.max(x as f32)).max(0.0);
                mask.get_pixel_mut(x, (line / LINES) as u32).0[0] += covered / LINES as f32;
            }
        }
    }
    mask
}

/// a shape at its full size and each half down, so a small one is not drawn from a large picture
struct Shape(Vec<egui::ColorImage>);

impl Shape {
    fn new(mut mask: Mask) -> Shape {
        let mut levels = Vec::new();
        loop {
            let pixels = mask.pixels().map(|pixel| Color32::from_white_alpha((pixel.0[0] * 255.0).round().clamp(0.0, 255.0) as u8)).collect();
            levels.push(egui::ColorImage::new([mask.width() as usize, mask.height() as usize], pixels));
            let (width, height) = (mask.width() / 2, mask.height() / 2);
            if width.min(height) < 12 {
                return Shape(levels);
            }
            mask = resize(&mask, width, height, FilterType::Triangle);
        }
    }

    fn load(self, ctx: &egui::Context, name: &str) -> Piece {
        let size = vec2(self.0[0].size[0] as f32, self.0[0].size[1] as f32);
        Piece { size, levels: self.0.into_iter().map(|image| ctx.load_texture(name, image, egui::TextureOptions::LINEAR)).collect() }
    }
}

/// the art read and made ready, away from the UI
struct Read {
    shapes: Vec<(&'static str, Shape)>,
    letters: Option<(Shape, HashMap<char, Glyph>)>,
    sounds: Option<Sounds>,
}

/// where a letter is in the sheet, where that goes in a line whose capitals are 100 tall, and how wide it is there
#[derive(Clone, Copy)]
struct Glyph {
    sheet: Rect,
    place: Rect,
    wide: f32,
}

fn read(dump: &Path, packs: &[PathBuf]) -> Option<Read> {
    let title = Title::load(dump).map_err(|error| log::warn!("no menu art from the dump, {error}")).ok()?;
    let mut archives = Archives::open(&title, Pack::stack(packs))?;
    let mut shapes = Vec::new();
    for &Part(name, archive, texture, texels, take, tall) in PARTS {
        let Some(source) = archives.source(archive, texture) else {
            log::warn!("the dump has no {texture}, so the menu keeps its plain look");
            return None;
        };
        let cut = source.cut(if take == Take::Solid { &source.solid } else { &source.white }, texels);
        let cut = if take == Take::Alone { alone(cut, (2.0 * source.scale) as usize) } else { cut };
        let wide = cut.width() * tall / cut.height().max(1);
        shapes.push((name, Shape::new(sized(&cut, wide, tall))));
    }
    shapes.extend(tabs(&archives.source(OPTIONS, "MenOptionTopBt0000")?));
    for (name, path) in drawn::ICONS {
        shapes.push((name, Shape::new(drawn(path, 3.0, [0.0, 0.0], 96, 96))));
    }
    // the game's are 33 texels wide, and nothing but circles
    shapes.push(("gear", Shape::new(drawn(&gear(18, 218.0, &[150.0, 125.0, 73.0]), 1.0, [-256.0; 2], 512, 512))));
    shapes.push(("gear-thin", Shape::new(drawn(&gear(11, 214.0, &[173.0]), 1.0, [-256.0; 2], 512, 512))));
    let letters = letters(&mut archives);
    if letters.is_none() {
        log::info!("the dump's titles have other letters, so the menu's are in the plain font");
    }
    let sounds = Sounds::read(&title, archives.region);
    if sounds.is_none() {
        log::warn!("the dump's menu sounds are not where they should be, so the menu has none");
    }
    Some(Read { shapes, letters, sounds })
}

/// the two feathered tabs in the Options Screen's buttons, the selected one and the other, each as its line, the
/// black inside and round that, and what it holds
fn tabs(source: &Source) -> Vec<(&'static str, Shape)> {
    const TALL: u32 = 256;
    let mut shapes = Vec::new();
    for (names, texels, turned) in [(["tab-lit", "tab-lit-edge", "tab-lit-fill"], [0, 0, 163, 95], false), (["tab", "tab-edge", "tab-fill"], [113, 46, 256, 128], true)] {
        let [mut white, mut dark, solid] = [&source.white, &source.dark, &source.solid].map(|from| {
            let cut = source.cut(from, texels);
            let cut = if turned { image::imageops::rotate180(&cut) } else { cut };
            let tall = TALL * cut.height() / (texels[3] - texels[1]) / (source.scale.max(1.0) as u32).max(1);
            sized(&cut, cut.width() * tall / cut.height().max(1), tall)
        });
        // the other tab's corner goes, and the picture ends where this one does
        let mut held = inside(&solid, 0.6);
        let kept = largest(&held, 0.5);
        without(&mut held, &kept);
        let near = wider(&kept, held.width() as usize, 7);
        without(&mut white, &near);
        without(&mut dark, &near);
        // black goes on under the line, so nothing shows between them
        dark.pixels_mut().zip(white.pixels()).filter(|(_, white)| white.0[0] > 0.55).for_each(|(dark, _)| dark.0[0] = 1.0);
        let (width, mut bounds) = (held.width(), [u32::MAX, u32::MAX, 0, 0]);
        for at in (0..kept.len() as u32).filter(|&at| kept[at as usize]) {
            let (x, y) = (at % width, at / width);
            bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x + 1), bounds[3].max(y + 1)];
        }
        let [left, top, right, bottom] = bounds;
        for (name, mask) in names.into_iter().zip([white, dark, held]) {
            let cut = image::imageops::crop_imm(&mask, left.min(right), top.min(bottom), right.saturating_sub(left), bottom.saturating_sub(top)).to_image();
            shapes.push((name, Shape::new(cut)));
        }
    }
    shapes
}

/// a gear 488 wide round 0, 0: its teeth, how far out they stand from, and its rings' edges
fn gear(teeth: u32, root: f32, rings: &[f32]) -> String {
    use std::fmt::Write;
    let mut path = String::new();
    let mut point = |command: char, from: f32, turn: f32| {
        let at = Vec2::angled(turn * std::f32::consts::TAU) * from;
        let _ = write!(path, "{command}{} {}", at.x, at.y);
    };
    for tooth in 0..teeth {
        for (at, from) in [(-0.28, root), (-0.14, 244.0), (0.14, 244.0), (0.28, root)] {
            point(if tooth == 0 && from == root && at < 0.0 { 'M' } else { 'L' }, from, (tooth as f32 + at) / teeth as f32);
        }
    }
    for &ring in rings {
        for step in 0..120 {
            point(if step == 0 { 'M' } else { 'L' }, ring, step as f32 / 120.0);
        }
    }
    path
}

/// every letter in one sheet, or none when the dump's titles aren't in English
fn letters(archives: &mut Archives<'_>) -> Option<(Shape, HashMap<char, Glyph>)> {
    let scale = CAPITAL / 100.0;
    let mut made: Vec<(char, Mask, [f32; 4], f32)> = Vec::new();
    for letter in LETTERS {
        let source = archives.source(archive_named(letter.from.0), letter.from.1)?;
        let cut = source.cut(if letter.dark { &source.dark } else { &source.white }, letter.texels);
        let [left, top, right, bottom] = letter.place;
        let mask = sized(&cut, ((right - left) * scale).round() as u32, ((bottom - top) * scale).round() as u32);
        // a neighbour can touch it
        let mut mask = alone(mask, 2);
        for (x, _, pixel) in mask.enumerate_pixels_mut() {
            if !(-4.0..letter.wide + 4.0).contains(&(x as f32 / scale + left)) {
                pixel.0[0] = 0.0;
            }
        }
        made.push((letter.letter, mask, letter.place, letter.wide));
    }
    let source = archives.source(COMMON, "gm_00")?;
    for (digit, (left, right, wide)) in ('0'..='9').zip(DIGITS) {
        let cut = source.cut(&source.white, [left, 118, right, 132]);
        // the digits are 11 texels tall, from the 120th to the 131st
        let texel = 100.0 / 11.2;
        let place = [(wide - (right - left) as f32 * texel) / 2.0, -1.4 * texel, (wide + (right - left) as f32 * texel) / 2.0, 12.6 * texel];
        let mask = sized(&cut, ((place[2] - place[0]) * scale).round() as u32, ((place[3] - place[1]) * scale).round() as u32);
        made.push((digit, alone(mask, 2), place, wide));
    }
    for &(letter, wide, path) in drawn::LETTERS {
        let place = [-4.0, -8.0, wide + 4.0, 120.0];
        let mask = drawn(path, scale, [place[0], place[1]], ((place[2] - place[0]) * scale).ceil() as u32, ((place[3] - place[1]) * scale).ceil() as u32);
        if letter == ',' {
            let [left, top, right, bottom] = place;
            made.push(('\'', mask.clone(), [left, top - 82.0, right, bottom - 82.0], wide));
        }
        made.push((letter, mask, place, wide));
    }
    if !made.iter().zip(LETTERS).all(|((_, mask, ..), letter)| like(mask, letter)) {
        return None;
    }
    let (mut x, mut y, mut tall) = (ROOM, ROOM, 0);
    let mut spots = Vec::new();
    for (_, mask, ..) in &made {
        if x + mask.width() + ROOM > SHEET {
            (x, y, tall) = (ROOM, y + tall + ROOM, 0);
        }
        spots.push([x, y]);
        x += mask.width() + ROOM;
        tall = tall.max(mask.height());
    }
    let height = (y + tall + ROOM).next_multiple_of(16);
    let mut sheet = Mask::new(SHEET, height);
    let mut glyphs = HashMap::new();
    for ((letter, mask, [left, top, right, bottom], wide), [x, y]) in made.into_iter().zip(spots) {
        image::imageops::replace(&mut sheet, &mask, x.into(), y.into());
        let corner = |x: u32, y: u32| pos2(x as f32 / SHEET as f32, y as f32 / height as f32);
        let sheet = Rect::from_min_max(corner(x, y), corner(x + mask.width(), y + mask.height()));
        glyphs.insert(letter, Glyph { sheet, place: Rect::from_min_max(pos2(left, top), pos2(right, bottom)), wide });
    }
    Some((Shape::new(sheet), glyphs))
}

fn archive_named(number: &str) -> &'static str {
    match number {
        "040" => MAIN,
        "100" => "menu/100",
        "110" => "menu/110",
        "130" => "menu/130",
        "170" => OPTIONS,
        "190" => CONTROLS,
        "220" => "menu/220",
        _ => "menu/400",
    }
}

/// whether a letter was where it was looked for: it stands on the line, as tall as a capital and as wide as it should
/// be. Another language's titles have something else there.
fn like(mask: &Mask, letter: &Letter) -> bool {
    let scale = CAPITAL / 100.0;
    let on = || mask.enumerate_pixels().filter(|(.., pixel)| pixel.0[0] > 0.5);
    let bounds = |of: fn((u32, u32)) -> u32| {
        let all = on().map(|(x, y, _)| of((x, y)));
        all.fold((u32::MAX, 0), |(low, high), at| (low.min(at), high.max(at + 1)))
    };
    let ((left, right), (top, bottom)) = (bounds(|(x, _)| x), bounds(|(_, y)| y));
    if left >= right {
        return false;
    }
    let (top, bottom) = (top as f32 / scale + letter.place[1], bottom as f32 / scale + letter.place[1]);
    let wide = (right - left) as f32 / scale;
    top.abs() < 9.0 && (92.0..124.0).contains(&bottom) && (wide - letter.wide).abs() < 12.0
}

/// a shape on the GPU
pub struct Piece {
    pub size: Vec2,
    levels: Vec<egui::TextureHandle>,
}

impl Piece {
    /// the picture for a piece drawn `tall` points high
    fn level(&self, tall: f32, pixels_per_point: f32) -> egui::TextureId {
        let wanted = tall * pixels_per_point;
        let level = self.levels.iter().rposition(|level| level.size()[1] as f32 >= wanted * 0.9).unwrap_or(0);
        self.levels[level].id()
    }
}

/// the game's menu art, ready to draw
pub struct Art {
    pieces: HashMap<&'static str, Piece>,
    letters: Option<(Piece, HashMap<char, Glyph>)>,
    /// what its buttons sound like
    pub sounds: Option<Sounds>,
}

impl Art {
    fn new(ctx: &egui::Context, read: Read) -> Art {
        Art {
            pieces: read.shapes.into_iter().map(|(name, shape)| (name, shape.load(ctx, name))).collect(),
            letters: read.letters.map(|(sheet, glyphs)| (sheet.load(ctx, "menu letters"), glyphs)),
            sounds: read.sounds,
        }
    }

    pub fn size(&self, name: &str) -> Vec2 {
        self.pieces.get(name).map_or(Vec2::splat(1.0), |piece| piece.size)
    }

    /// a part of a piece, `uv` its left, top, right and bottom from 0 to 1 and turned over when they go back, its
    /// colour by where it is
    pub fn part(&self, painter: &Painter, name: &str, uv: [f32; 4], to: Rect, colour: impl Fn(Pos2) -> Color32) {
        let Some(piece) = self.pieces.get(name) else { return };
        let whole = to.height() / (uv[3] - uv[1]).abs().max(0.01);
        let mut mesh = Mesh::with_texture(piece.level(whole.min(4096.0), painter.pixels_per_point()));
        let plain = colour(to.left_center()) == colour(to.center()) && colour(to.center()) == colour(to.right_center());
        let steps = if plain { 1 } else { ((to.width() / 24.0).ceil() as u32).max(1) };
        for step in 0..=steps {
            let t = step as f32 / steps as f32;
            for (y, v) in [(to.top(), uv[1]), (to.bottom(), uv[3])] {
                let pos = pos2(to.left() + to.width() * t, y);
                mesh.vertices.push(egui::epaint::Vertex { pos, uv: pos2(uv[0] + (uv[2] - uv[0]) * t, v), color: colour(pos) });
            }
            if step > 0 {
                let at = step * 2;
                mesh.indices.extend([at - 2, at - 1, at, at, at - 1, at + 1]);
            }
        }
        painter.add(mesh);
    }

    /// a piece as large as fits a square of `side` round `at`
    pub fn icon(&self, painter: &Painter, name: &str, at: Pos2, side: f32, colour: impl Fn(Pos2) -> Color32) {
        let size = self.size(name);
        self.part(painter, name, [0.0, 0.0, 1.0, 1.0], Rect::from_center_size(at, size * (side / size.max_elem())), colour);
    }

    /// whether all of `text` can be in the game's lettering
    pub fn has_letters(&self, text: &str) -> bool {
        self.letters.as_ref().is_some_and(|(_, glyphs)| text.chars().all(|letter| letter == ' ' || glyphs.contains_key(&letter.to_ascii_uppercase())))
    }

    /// each letter of a line whose capitals are `tall`: where it starts and its size, small letters as small capitals
    fn line<'a>(&'a self, text: &'a str, tall: f32) -> (Vec<(Glyph, f32, f32)>, f32) {
        let Some((_, glyphs)) = &self.letters else { return (Vec::new(), 0.0) };
        let (mut x, mut last) = (0.0, None);
        let mut line = Vec::new();
        for letter in text.chars() {
            let Some(glyph) = glyphs.get(&letter.to_ascii_uppercase()) else {
                (x, last) = (x + SPACE, None);
                continue;
            };
            let size = if letter.is_ascii_lowercase() { SMALL } else { 1.0 };
            if let Some(last) = last {
                x += GAP * (size + last) / 2.0;
            }
            line.push((*glyph, x * tall / 100.0, size * tall / 100.0));
            (x, last) = (x + glyph.wide * size, Some(size));
        }
        (line, x * tall / 100.0)
    }

    pub fn width(&self, text: &str, tall: f32) -> f32 {
        self.line(text, tall).1
    }

    /// `text` in the game's lettering, its capitals `tall` and standing on `foot`
    pub fn letter(&self, painter: &Painter, text: &str, foot: Pos2, tall: f32, colour: Color32) {
        let Some((sheet, _)) = &self.letters else { return };
        // the sheet's capitals are as much smaller than it as its own are
        let mut mesh = Mesh::with_texture(sheet.level(tall * sheet.size.y / CAPITAL, painter.pixels_per_point()));
        for (glyph, x, size) in self.line(text, tall).0 {
            let corner = |at: Pos2| pos2(foot.x + x + at.x * size, foot.y + (at.y - 100.0) * size);
            mesh.add_rect_with_uv(Rect::from_min_max(corner(glyph.place.min), corner(glyph.place.max)), glyph.sheet, colour);
        }
        painter.add(mesh);
    }
}

/// reads the art of the dump chosen, and again when the dump or the Mods over it change
#[derive(Default)]
pub struct Loader {
    /// the Texture packs setting when it was last read
    pub packs_on: bool,
    wanted: Option<(PathBuf, Vec<PathBuf>)>,
    reading: Option<(Receiver<Option<Read>>, std::time::Instant)>,
    art: Option<Arc<Art>>,
}

impl Loader {
    /// the dump to take the art from, and the texture packs over it, the lowest first
    pub fn want(&mut self, dump: Option<PathBuf>, packs: Vec<PathBuf>) {
        let Some(dump) = dump else {
            *self = Loader::default();
            return;
        };
        if self.wanted.as_ref().is_some_and(|wanted| *wanted == (dump.clone(), packs.clone())) {
            return;
        }
        let (send, receive) = channel();
        self.wanted = Some((dump.clone(), packs.clone()));
        self.reading = Some((receive, std::time::Instant::now()));
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let art = read(&dump, &packs);
            log::debug!("the menu art took {:.0} ms", started.elapsed().as_secs_f32() * 1000.0);
            let _ = send.send(art);
        });
    }

    /// reads it again at the next `want`, as the files in a Mod may be others now
    pub fn stale(&mut self) {
        self.wanted = None;
    }

    /// the art once it is there; until then, and for a dump without it, the menu has its plain look
    pub fn get(&mut self, ctx: &egui::Context) -> Option<Arc<Art>> {
        if let Some((receive, _)) = &self.reading {
            match receive.try_recv() {
                Ok(read) => {
                    self.art = read.map(|read| Arc::new(Art::new(ctx, read)));
                    self.reading = None;
                }
                Err(TryRecvError::Empty) => ctx.request_repaint(),
                Err(TryRecvError::Disconnected) => self.reading = None,
            }
        }
        self.art.clone()
    }

    /// the first art is on its way, and was asked for a moment ago: the plain look would only flash by
    pub fn soon(&self) -> bool {
        self.art.is_none() && self.reading.as_ref().is_some_and(|(_, since)| since.elapsed().as_secs_f32() < 1.5)
    }

    #[cfg(test)]
    pub fn read_now(ctx: &egui::Context, dump: &Path, packs: &[PathBuf]) -> Option<Loader> {
        let art = Arc::new(Art::new(ctx, read(dump, packs)?));
        Some(Loader { art: Some(art), ..Loader::default() })
    }
}
