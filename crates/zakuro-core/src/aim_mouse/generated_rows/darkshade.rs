//! Darkshade's More Controls art, from his KIU v355 PC-recomp handoff
//! (`assets/menu-art/<Language>/More Controls - EDIT.png`), used with his
//! permission on the condition that it is never modified: the sheets in
//! `kiu/assets/darkshade/more-controls/` are his files byte for byte
//! (their sha256 are in that folder's README and checked below).
//!
//! Each sheet is 256 wide, one 32-tall Row a line in his main order
//! (`ROWS`), each line his whole Row: icon, title and the On/Off buttons,
//! white with the art in its alpha. The game's label atlas is L4, so a
//! line goes in as his own importer puts it (`import_artwork_v306.a4`,
//! `(alpha + 8) // 17`); the files themselves are never written.
//!
//! This module is the only place that reads them, so where they come from
//! can change without touching the Rows.

/// his sheets' lines, by his stable setting ids (`reference/settings.json`
/// `main_order`)
const ROWS: [u8; 22] = [0, 18, 19, 7, 15, 14, 16, 1, 2, 3, 4, 5, 6, 31, 8, 29, 30, 17, 9, 10, 11, 12];
/// his stable ids for the Rows the port has: Motion Control, then the
/// battle HUD's display toggles
pub(super) const MOTION_CONTROL: u8 = 4;
pub(super) const HEALTH_DISPLAY: u8 = 9;
pub(super) const SCORE_DISPLAY: u8 = 10;
pub(super) const BATTERY_DISPLAY: u8 = 11;
pub(super) const VIEW_DISPLAY: u8 = 12;
pub(super) const AUTOSAVE_DISPLAY: u8 = 17;

const WIDTH: usize = 256;
const LINE: usize = 32;

const ENGLISH: &[u8] = include_bytes!("../../../../../kiu/assets/darkshade/more-controls/English.png");
const FRENCH: &[u8] = include_bytes!("../../../../../kiu/assets/darkshade/more-controls/French.png");
const GERMAN: &[u8] = include_bytes!("../../../../../kiu/assets/darkshade/more-controls/German.png");
const ITALIAN: &[u8] = include_bytes!("../../../../../kiu/assets/darkshade/more-controls/Italian.png");
const JAPANESE: &[u8] = include_bytes!("../../../../../kiu/assets/darkshade/more-controls/Japanese.png");
const SPANISH: &[u8] = include_bytes!("../../../../../kiu/assets/darkshade/more-controls/Spanish.png");

/// his sheet for a More Controls archive's locale (`us/menu/190.zrc`):
/// USA and EUR English share one, as in his package
fn sheet(path: &str) -> Option<&'static [u8]> {
    Some(match path.split('/').next()? {
        "us" | "eu" => ENGLISH,
        "us_fr" | "eu_fr" => FRENCH,
        "eu_de" => GERMAN,
        "eu_it" => ITALIAN,
        "jp" => JAPANESE,
        "us_es" | "eu_es" => SPANISH,
        _ => return None,
    })
}

/// a sheet's pixels as RGBA, if it is the 256 by 22 lines his are
fn decode(png_bytes: &[u8]) -> Option<Vec<u8>> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png_bytes)).read_info().ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    if (info.color_type, info.bit_depth) != (png::ColorType::Rgba, png::BitDepth::Eight)
        || (info.width as usize, info.height as usize) != (WIDTH, LINE * ROWS.len()) {
        return None;
    }
    pixels.truncate(info.buffer_size());
    Some(pixels)
}

/// his Row for setting `id` in the locale of `path`, as the label atlas
/// holds a 32-tall band: L4 8×8 tiles left to right, top to bottom, each
/// in Morton order, low nibble first
pub(super) fn row(path: &str, id: u8) -> Option<Vec<u8>> {
    let line = ROWS.iter().position(|&row| row == id)?;
    let pixels = decode(sheet(path)?)?;
    let alpha = |x: usize, y: usize| pixels[((line * LINE + y) * WIDTH + x) * 4 + 3];
    Some(l4(alpha))
}

fn l4(alpha: impl Fn(usize, usize) -> u8) -> Vec<u8> {
    let mut out = vec![0u8; WIDTH * LINE / 2];
    for tile in 0..(WIDTH / 8) * (LINE / 8) {
        let (tx, ty) = (tile % (WIDTH / 8), tile / (WIDTH / 8));
        for i in 0..64 {
            let x = (0..3).map(|k| ((i >> (2 * k)) & 1) << k).sum::<usize>();
            let y = (0..3).map(|k| ((i >> (2 * k + 1)) & 1) << k).sum::<usize>();
            let value = ((alpha(tx * 8 + x, ty * 8 + y) as u16 + 8) / 17) as u8;
            out[tile * 32 + i / 2] |= if i & 1 == 1 { value << 4 } else { value };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// his files as he shipped them (kiu/assets/darkshade/README.md)
    #[test]
    fn the_sheets_are_his_unmodified() {
        use sha2::Digest;
        for (sheet, sha256) in [
            (ENGLISH, "4e24650b6d065ef56ff0758ec96bba9b265eb0ed0d418327ccdf83bf8cc0e928"),
            (FRENCH, "c6cef549285a2fb45d3448d69977559ceffc6ed9e85360ad9ae60733d627f9d0"),
            (GERMAN, "fbdcd9cc5a4de373919a225aaeb366e0c4708aee316ab85ceb4d5cd84d3ae867"),
            (ITALIAN, "ddf149680be9b195256959c3504c21591aadcd3cb49433072347872e0f7250f2"),
            (JAPANESE, "0225a0e2700b25e9e237872ece0604c0ec65d379ad95636128b67a5d8d31d2d1"),
            (SPANISH, "546273810ac7c04630158361ca8cfff1ffbc9725eb0cb67f28374df4b2ab30cc"),
        ] {
            let hash: String = sha2::Sha256::digest(sheet).iter().map(|byte| format!("{byte:02x}")).collect();
            assert_eq!(hash, sha256);
        }
    }

    #[test]
    fn every_locale_has_his_rows() {
        for path in ["us", "us_es", "us_fr", "eu", "eu_de", "eu_es", "eu_fr", "eu_it", "jp"] {
            for id in [MOTION_CONTROL, HEALTH_DISPLAY, SCORE_DISPLAY, BATTERY_DISPLAY, VIEW_DISPLAY, AUTOSAVE_DISPLAY] {
                let row = row(&format!("{path}/menu/190.zrc"), id).expect(path);
                assert_eq!(row.len(), 4096);
                // the title and both buttons are inked
                assert!(row.iter().filter(|&&byte| byte != 0).count() > 500, "{path} {id}");
            }
        }
        assert!(row("xx/menu/190.zrc", MOTION_CONTROL).is_none());
    }

    #[test]
    fn a_line_encodes_as_his_importer_does() {
        // (0,0) full, (1,0) half, (0,1) Morton index 2
        let row = l4(|x, y| match (x, y) { (0, 0) | (0, 1) => 255, (1, 0) => 128, _ => 0 });
        assert_eq!(row[0], 0x8F);
        assert_eq!(row[1], 0x0F);
    }
}
