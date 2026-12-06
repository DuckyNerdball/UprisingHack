//! The Show FPS label in the game's own title lettering, put together at
//! launch from the player's dump: the port ships none of the game's art.
//!
//! The More Controls label atlas has S, h, o and w (Shot Homing, Guide
//! Arrow) but no capital F or P. Those come from the Together mode titles
//! (Free-For-All, `280.zrc`) and How to Play (`040.zrc`), whose letters are
//! black inside a white outline: their dark insides are taken and scaled
//! to the atlas' capital height. Every source is checked against a hash of
//! the USA English art first, so another language or a Mod's art keeps the
//! plain label.
use zakuro_gpu::texture::{sample_texel, TextureFormat};

/// the label: 19 tiles wide, 4 tall, as `kiu/branding/show-fps.a4`
pub(super) const WIDTH: usize = 152;
pub(super) const HEIGHT: usize = 32;
/// the bottom (exclusive) of the capitals, and their height, in the label
const BASELINE: usize = 29;
const CAPITAL: usize = 24;
/// the More Controls labels start after their icon
const START: usize = 28;

struct Sheet {
    width: usize,
    height: usize,
    /// ink, 0 to 1, row by row from the top
    ink: Vec<f32>,
}

impl Sheet {
    fn at(&self, x: usize, y: usize) -> f32 {
        self.ink[y * self.width + x]
    }

    fn crop(&self, [x0, y0, x1, y1]: [usize; 4]) -> Option<Sheet> {
        if x1 > self.width || y1 > self.height || x0 >= x1 || y0 >= y1 { return None; }
        let ink = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).map(|(x, y)| self.at(x, y)).collect();
        Some(Sheet { width: x1 - x0, height: y1 - y0, ink })
    }

    fn hash(&self) -> u64 {
        self.ink.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &ink| {
            (hash ^ (ink * 255.0).round() as u64).wrapping_mul(0x0100_0000_01b3)
        })
    }

    /// the box around ink above `threshold`
    fn inked(&self, threshold: f32) -> Option<[usize; 4]> {
        let mut found: Option<[usize; 4]> = None;
        for y in 0..self.height {
            for x in 0..self.width {
                if self.at(x, y) > threshold {
                    let [x0, y0, x1, y1] = found.unwrap_or([x, y, x + 1, y + 1]);
                    found = Some([x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1)]);
                }
            }
        }
        found
    }

    /// resampled by area to width × height
    fn resized(&self, width: usize, height: usize) -> Sheet {
        let (sx, sy) = (self.width as f32 / width as f32, self.height as f32 / height as f32);
        let mut ink = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let (left, right) = (x as f32 * sx, (x + 1) as f32 * sx);
                let (top, bottom) = (y as f32 * sy, (y + 1) as f32 * sy);
                let (mut sum, mut area) = (0.0, 0.0);
                for v in top.floor() as usize..(bottom.ceil() as usize).min(self.height) {
                    let h = (bottom.min(v as f32 + 1.0) - top.max(v as f32)).max(0.0);
                    for u in left.floor() as usize..(right.ceil() as usize).min(self.width) {
                        let w = (right.min(u as f32 + 1.0) - left.max(u as f32)).max(0.0);
                        sum += self.at(u, v) * w * h;
                        area += w * h;
                    }
                }
                ink.push(if area > 0.0 { sum / area } else { 0.0 });
            }
        }
        Sheet { width, height, ink }
    }
}

/// a texture of a menu archive as ink: its luminance, or for `inside`
/// how dark it is where it is opaque
fn sheet(zrc: &[u8], texture: &str, inside: bool) -> Option<Sheet> {
    use zakuro_fs::menu::{self, Menu};
    let menu = Menu::read(zrc).ok()?;
    let (_, textures) = menu::textures_read(menu.file("bind", "00.bcres")?).ok()?;
    let texture = textures.into_iter().find(|t| t.name == texture)?;
    let (width, height) = (texture.width(), texture.height());
    let format = TextureFormat::from_raw(texture.format());
    let needed = (width * height * format.bits_per_pixel() / 8) as usize;
    if width == 0 || height == 0 || texture.pixels.len() < needed { return None; }
    let mut ink = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        for x in 0..width {
            let [r, g, b, a] = sample_texel(&texture.pixels, format, width, x, y);
            let light = (r as f32 + g as f32 + b as f32) / 765.0;
            ink.push(if inside { a as f32 / 255.0 * (1.0 - light) } else { light });
        }
    }
    Some(Sheet { width: width as usize, height: height as usize, ink })
}

/// `sheet`'s `area`, if it is the art expected there
fn source(sheet: &Sheet, area: [usize; 4], expected: u64) -> Option<Sheet> {
    let crop = sheet.crop(area)?;
    let hash = crop.hash();
    if hash != expected {
        log::debug!("Show FPS lettering: {area:?} hashes {hash:#018x}, not {expected:#018x}");
        return None;
    }
    Some(crop)
}

/// a capital from a title, at the atlas' capital height and narrowed to
/// its condensed letters, with a crisp inside like theirs
fn capital(letter: Sheet) -> Option<Sheet> {
    let [x0, y0, x1, y1] = letter.inked(0.35)?;
    let letter = letter.crop([x0, y0, x1, y1])?;
    let width = ((letter.width * CAPITAL) as f32 / letter.height as f32 * 0.85).round().max(1.0) as usize;
    let mut letter = letter.resized(width, CAPITAL);
    for ink in &mut letter.ink {
        *ink = if *ink > 0.8 { 1.0 } else if *ink < 0.12 { 0.0 } else { *ink };
    }
    Some(letter)
}

struct Label(Vec<f32>);

impl Label {
    /// draws `letter` with its bottom at `bottom`, from `x`; where it ends
    fn stamp(&mut self, letter: &Sheet, x: usize, bottom: usize) -> usize {
        let top = bottom as isize - letter.height as isize;
        for y in 0..letter.height {
            let row = top + y as isize;
            if !(0..HEIGHT as isize).contains(&row) { continue; }
            for dx in 0..letter.width.min(WIDTH.saturating_sub(x)) {
                let at = row as usize * WIDTH + x + dx;
                self.0[at] = self.0[at].max(letter.at(dx, y));
            }
        }
        x + letter.width
    }

    /// as L4 8×8 tiles, each in Morton order, low nibble first
    fn l4(&self) -> Vec<u8> {
        let mut out = vec![0u8; WIDTH * HEIGHT / 2];
        for tile in 0..(WIDTH / 8) * (HEIGHT / 8) {
            let (tx, ty) = (tile % (WIDTH / 8), tile / (WIDTH / 8));
            for i in 0..64 {
                let x = (0..3).map(|k| ((i >> (2 * k)) & 1) << k).sum::<usize>();
                let y = (0..3).map(|k| ((i >> (2 * k + 1)) & 1) << k).sum::<usize>();
                let value = (self.0[(ty * 8 + y) * WIDTH + tx * 8 + x] * 15.0).round().clamp(0.0, 15.0) as u8;
                out[tile * 32 + i / 2] |= if i & 1 == 1 { value << 4 } else { value };
            }
        }
        out
    }
}

/// The label for `controls`, the More Controls archive at `path`, with
/// `stock` reading the other archives; None where any of the lettering
/// isn't the USA English art.
pub(super) fn show_fps(path: &str, controls: &[u8], stock: &dyn Fn(&str) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let region = path.split('/').next()?;
    if region != "us" && region != "eu" { return None; }
    let atlas = sheet(controls, "MenOptionSousaBt_Lang00000", false)?;
    // Shot Homing's S, h, o and Guide Arrow's w, 28 tall from 2 under the capitals' foot
    let shot = source(&atlas, [28, 195, 64, 223], 0xe769_0709_37c9_48f6)?;
    let arrow = source(&atlas, [124, 131, 135, 159], 0x2b00_f92c_4d97_8eb2)?;
    let modes = sheet(&stock(&format!("{region}/menu/280.zrc"))?, "MenOnlineSelgmUp_Lang0003", true)?;
    let f = capital(source(&modes, [2, 10, 29, 58], 0x399a_dc62_3da5_cdf6)?)?;
    let top = sheet(&stock(&format!("{region}/menu/040.zrc"))?, "MenTopUp_Lang0001", true)?;
    let p = capital(source(&top, [141, 2, 166, 42], 0x8b1d_a517_d211_90c0)?)?;

    let mut label = Label(vec![0.0; WIDTH * HEIGHT]);
    let foot = BASELINE + 2;
    let s = shot.crop([0, 0, 15, 28])?;
    let mut x = START;
    x = label.stamp(&s, x, foot);
    x = label.stamp(&shot.crop([15, 0, 26, 28])?, x, foot);
    x = label.stamp(&shot.crop([26, 0, 36, 28])?, x, foot);
    x = label.stamp(&arrow, x, foot) + 5;
    x = label.stamp(&f, x, BASELINE) + 1;
    x = label.stamp(&p, x, BASELINE) + 1;
    label.stamp(&s, x, foot);
    Some(label.l4())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// KIU_LABEL_SRC: a folder with us_menu_190.zrc, us_menu_040.zrc and
    /// us_menu_280.zrc from a USA dump; KIU_LABEL_REF optionally the label
    /// the same recipe gives from the textures as PNGs.
    #[test]
    #[ignore]
    fn the_lettering_comes_from_a_usa_dump() {
        let Ok(dir) = std::env::var("KIU_LABEL_SRC") else { return };
        let read = |name: &str| std::fs::read(format!("{dir}/{}", name.replace('/', "_"))).ok();
        let controls = read("us/menu/190.zrc").unwrap();
        let atlas = sheet(&controls, "MenOptionSousaBt_Lang00000", false).unwrap();
        let modes = sheet(&read("us/menu/280.zrc").unwrap(), "MenOnlineSelgmUp_Lang0003", true).unwrap();
        let top = sheet(&read("us/menu/040.zrc").unwrap(), "MenTopUp_Lang0001", true).unwrap();
        for (sheet, area) in [(&atlas, [28, 195, 64, 223]), (&atlas, [124, 131, 135, 159]), (&modes, [2, 10, 29, 58]), (&top, [141, 2, 166, 42])] {
            println!("{area:?} {:#018x}", sheet.crop(area).unwrap().hash());
        }
        let label = show_fps("us/menu/190.zrc", &controls, &|path| read(path)).expect("lettering");
        if let Ok(reference) = std::env::var("KIU_LABEL_REF") {
            let reference = std::fs::read(reference).unwrap();
            let differ = label.iter().zip(&reference).flat_map(|(a, b)| [(a & 15).abs_diff(b & 15), (a >> 4).abs_diff(b >> 4)]).filter(|&d| d > 2).count();
            println!("{differ} of {} pixels differ by more than 2", label.len() * 2);
        }
        std::fs::write(format!("{dir}/show-fps.a4"), &label).unwrap();
    }

    #[test]
    fn a_label_encodes_as_the_branding_one_does() {
        let mut label = Label(vec![0.0; WIDTH * HEIGHT]);
        label.0[0] = 1.0;
        label.0[1] = 0.5;
        label.0[WIDTH] = 1.0;
        let l4 = label.l4();
        assert_eq!(l4.len(), include_bytes!("../../../../../kiu/branding/show-fps.a4").len());
        // (0,0) and (1,0) share a byte, (0,1) is Morton index 2
        assert_eq!(l4[0], 0x8F);
        assert_eq!(l4[1], 0x0F);
    }
}
