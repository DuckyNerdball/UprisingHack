//! The generated Rows' labels (Show FPS, Portraits, Special Orb, Powers,
//! Hearts)
//! in the game's own lettering, put together at launch from the player's
//! dump: the port ships none of the game's art.
//!
//! The More Controls label atlas has most of the small capitals (Shot
//! Homing, Guide Arrow, Autofire, Reticle / Camera); Options > Other's
//! labels (`220.zrc`, the same face) add b and s, and Profile's capital P
//! scaled down is the small p. The capitals F, P and O come from the
//! Together mode titles (Free-For-All, `280.zrc`), How to Play (`040.zrc`),
//! both black inside a white outline, whose dark insides are taken, and
//! the Options title (`170.zrc`), each scaled to the atlas' capital height.
//! Every source is checked against a hash of the USA English art first, so
//! another language or a Mod's art keeps Show FPS's plain label and leaves
//! the other Rows out.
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

/// a small capital from a capital of the same face (Profile's P), at the
/// atlas' small capital height
fn small_capital(letter: Sheet) -> Option<Sheet> {
    let [x0, y0, x1, y1] = letter.inked(0.35)?;
    let letter = letter.crop([x0, y0, x1, y1])?;
    let width = ((letter.width * SMALL) as f32 / letter.height as f32).round().max(1.0) as usize;
    let mut letter = letter.resized(width, SMALL);
    for ink in &mut letter.ink {
        *ink = if *ink > 0.8 { 1.0 } else if *ink < 0.12 { 0.0 } else { *ink };
    }
    Some(letter)
}

/// the height of the atlas' small capitals, which end at `BASELINE` as
/// its capitals do
const SMALL: usize = 15;

/// the labels `label` puts together
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Word {
    ShowFps,
    Portraits,
    SpecialOrb,
    Powers,
    Hearts,
}

/// the More Controls label atlas
const ATLAS: &str = "MenOptionSousaBt_Lang00000";

/// The label `word` for `controls`, the More Controls archive at `path`,
/// with `stock` reading the other archives; None where any of its
/// lettering isn't the USA English art, or it would not fit.
pub(super) fn label(word: Word, path: &str, controls: &[u8], stock: &dyn Fn(&str) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let region = path.split('/').next()?;
    if region != "us" && region != "eu" { return None; }
    let atlas = sheet(controls, ATLAS, false)?;
    let other = |archive: &str, texture: &str, inside: bool| sheet(&stock(&format!("{region}/menu/{archive}.zrc"))?, texture, inside);
    // the atlas' small capitals, each 28 tall from 2 under the capitals'
    // foot, as the atlas' Rows are: Shot Homing's S, h, o, Guide Arrow's w,
    // Autofire's u, t, o, f, i, r, e, Reticle's c, l and Camera's a
    let shot = || source(&atlas, [28, 195, 64, 223], 0xe769_0709_37c9_48f6);
    let arrow = || source(&atlas, [124, 131, 135, 159], 0x2b00_f92c_4d97_8eb2);
    let autofire = || source(&atlas, [43, 99, 119, 127], AUTOFIRE);
    let reticle = || source(&atlas, [90, 35, 171, 63], RETICLE_CAMERA);
    // and Shot Homing's capital H, without the o's left edge, which its
    // right serifs overhang
    let homing = || {
        let mut h = source(&atlas, [76, 195, 92, 223], HOMING_H)?;
        for y in 10..22 {
            h.ink[y * h.width + 15] = 0.0;
        }
        Some(h)
    };
    // Options > Other's labels (220.zrc), the same face: Subtitles' b and
    // s from the same foot, and Profile's capital P, for a small p
    let others = || other("220", "MenOptionOthersBt_Lang0001", false);
    let subtitles = || source(&others()?, [102, 50, 183, 78], SUBTITLES);
    let small_p = || small_capital(source(&others()?, [74, 0, 94, 32], PROFILE_P)?);
    // the titles' capitals: Free-For-All's F (280.zrc), How to Play's P
    // (040.zrc), black inside a white outline, and Options' O (170.zrc)
    let f = || capital(source(&other("280", "MenOnlineSelgmUp_Lang0003", true)?, [2, 10, 29, 58], 0x399a_dc62_3da5_cdf6)?);
    let p = || capital(source(&other("040", "MenTopUp_Lang0001", true)?, [141, 2, 166, 42], 0x8b1d_a517_d211_90c0)?);
    let o = || capital(source(&other("170", "MenOptionCmn_Lang0000", false)?, [8, 0, 31, 32], OPTIONS_O)?);

    let foot = BASELINE + 2;
    // each a small capital from its source's columns, at the foot
    let small = |label: &mut Label, from: &Sheet, columns: [usize; 2], x: usize| -> Option<usize> {
        Some(label.stamp(&from.crop([columns[0], 0, columns[1], 28])?, x, foot))
    };
    // the label from `start`, and where it ends
    let compose = |start: usize| -> Option<(Label, usize)> {
        let mut label = Label(vec![0.0; WIDTH * HEIGHT]);
        let mut x = start;
        match word {
            Word::ShowFps => {
                let (shot, arrow) = (shot()?, arrow()?);
                x = small(&mut label, &shot, [0, 15], x)?;
                x = small(&mut label, &shot, [15, 26], x)?;
                x = small(&mut label, &shot, [26, 36], x)?;
                x = label.stamp(&arrow, x, foot) + 5;
                x = label.stamp(&f()?, x, BASELINE) + 1;
                x = label.stamp(&p()?, x, BASELINE) + 1;
                x = small(&mut label, &shot, [0, 15], x)?;
            }
            Word::Portraits => {
                let (auto, reticle, subtitles) = (autofire()?, reticle()?, subtitles()?);
                x = label.stamp(&p()?, x, BASELINE) + 1;
                for (from, columns) in [(&auto, A_O), (&auto, A_R), (&auto, A_T), (&auto, A_R), (&reticle, R_A), (&auto, A_I), (&auto, A_T), (&subtitles, S_S)] {
                    x = small(&mut label, from, columns, x)?;
                }
            }
            Word::SpecialOrb => {
                // the longest: each small capital a column into the last's
                // margin, to fit
                let (shot, auto, reticle, subtitles) = (shot()?, autofire()?, reticle()?, subtitles()?);
                x = small(&mut label, &shot, [0, 15], x)?;
                x = label.stamp(&small_p()?, x, BASELINE) + 1;
                for (from, columns) in [(&auto, A_E), (&reticle, R_C), (&auto, A_I), (&reticle, R_A), (&reticle, R_L)] {
                    x = small(&mut label, from, columns, x - 1)?;
                }
                x = label.stamp(&o()?, x + 4, BASELINE) + 1;
                for (from, columns) in [(&auto, A_R), (&subtitles, S_B)] {
                    x = small(&mut label, from, columns, x - 1)?;
                }
            }
            Word::Powers => {
                let (auto, arrow, subtitles) = (autofire()?, arrow()?, subtitles()?);
                x = label.stamp(&p()?, x, BASELINE) + 1;
                x = small(&mut label, &auto, A_O, x)?;
                x = label.stamp(&arrow, x, foot);
                for (from, columns) in [(&auto, A_E), (&auto, A_R), (&subtitles, S_S)] {
                    x = small(&mut label, from, columns, x)?;
                }
            }
            Word::Hearts => {
                let (auto, reticle, subtitles) = (autofire()?, reticle()?, subtitles()?);
                x = label.stamp(&homing()?, x, foot);
                for (from, columns) in [(&auto, A_E), (&reticle, R_A), (&auto, A_R), (&auto, A_T), (&subtitles, S_S)] {
                    x = small(&mut label, from, columns, x)?;
                }
            }
        }
        Some((label, x))
    };
    // Autofire's band, which the other Rows' labels take, shows less of
    // the label than Guide Arrow's: past `ROOM` its On is drawn over it. A
    // longer label starts further left, into the place of the icon those
    // Rows have none of.
    let room = if word == Word::ShowFps { WIDTH } else { ROOM };
    let (mut label, end) = compose(START)?;
    if end > room {
        let Some(start) = START.checked_sub(end - room).filter(|&start| start >= 6) else {
            log::debug!("{word:?} lettering: ends at {end}, past {room}");
            return None;
        };
        (label, _) = compose(start)?;
    }
    Some(label.l4())
}

/// how far Autofire's band shows a label, its On drawn over it from there
const ROOM: usize = 144;

/// the sources' hashes, as `source` checks them, from a USA dump
const AUTOFIRE: u64 = 0x5186_fc7c_7f05_a741;
const RETICLE_CAMERA: u64 = 0xc3e1_fd79_74ba_e022;
const SUBTITLES: u64 = 0x6311_46f3_da5e_38f0;
const PROFILE_P: u64 = 0xdc6a_f4ba_7f4d_c4ec;
const OPTIONS_O: u64 = 0x90b7_8780_5a71_bbb7;
const HOMING_H: u64 = 0xa095_c903_1ae8_d75b;
/// the letters' columns in their sources: Autofire's, Reticle / Camera's
/// and Subtitles'
const A_T: [usize; 2] = [10, 21];
const A_O: [usize; 2] = [21, 33];
const A_I: [usize; 2] = [44, 53];
const A_R: [usize; 2] = [53, 64];
const A_E: [usize; 2] = [64, 76];
const R_C: [usize; 2] = [0, 11];
const R_L: [usize; 2] = [11, 22];
const R_A: [usize; 2] = [70, 81];
const S_B: [usize; 2] = [0, 14];
const S_S: [usize; 2] = [69, 81];

#[cfg(test)]
mod tests {
    use super::*;

    /// KIU_LABEL_SRC: a folder with us_menu_190.zrc, us_menu_040.zrc,
    /// us_menu_170.zrc, us_menu_220.zrc and us_menu_280.zrc from a USA
    /// dump; KIU_LABEL_REF optionally the Show FPS label the same recipe
    /// gives from the textures as PNGs. Writes each label there.
    #[test]
    #[ignore]
    fn the_lettering_comes_from_a_usa_dump() {
        let Ok(dir) = std::env::var("KIU_LABEL_SRC") else { return };
        let read = |name: &str| std::fs::read(format!("{dir}/{}", name.replace('/', "_"))).ok();
        let controls = read("us/menu/190.zrc").unwrap();
        let atlas = sheet(&controls, ATLAS, false).unwrap();
        let modes = sheet(&read("us/menu/280.zrc").unwrap(), "MenOnlineSelgmUp_Lang0003", true).unwrap();
        let top = sheet(&read("us/menu/040.zrc").unwrap(), "MenTopUp_Lang0001", true).unwrap();
        let others = sheet(&read("us/menu/220.zrc").unwrap(), "MenOptionOthersBt_Lang0001", false).unwrap();
        let options = sheet(&read("us/menu/170.zrc").unwrap(), "MenOptionCmn_Lang0000", false).unwrap();
        for (sheet, area) in [
            (&atlas, [28, 195, 64, 223]), (&atlas, [124, 131, 135, 159]), (&modes, [2, 10, 29, 58]), (&top, [141, 2, 166, 42]),
            (&atlas, [43, 99, 119, 127]), (&atlas, [90, 35, 171, 63]), (&others, [102, 50, 183, 78]), (&others, [74, 0, 94, 32]),
            (&options, [8, 0, 31, 32]), (&atlas, [76, 195, 92, 223]),
        ] {
            println!("{area:?} {:#018x}", sheet.crop(area).unwrap().hash());
        }
        for (word, name) in [(Word::Portraits, "portraits"), (Word::SpecialOrb, "special-orb"), (Word::Powers, "powers"), (Word::Hearts, "hearts")] {
            let label = label(word, "us/menu/190.zrc", &controls, &|path| read(path)).expect("lettering");
            std::fs::write(format!("{dir}/{name}.a4"), &label).unwrap();
        }
        let label = label(Word::ShowFps, "us/menu/190.zrc", &controls, &|path| read(path)).expect("lettering");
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
