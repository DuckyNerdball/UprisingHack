//! What a generated Row (`menu_top::GENERATED_ROWS`) does: the game's
//! Controls code knows its four On/Off Rows by inline hashes, so a copied
//! Row toggles and shows a value of the port's instead.
//!
//! - Setup (0x0024235C) walks the menu's bodies, the body's descriptor in
//!   r4 (+0x18 its hash) and the body in `[r9]`, at `BODY_FOUND`: the copy's
//!   body is kept from there, with its name record (descriptor+0x18).
//! - The mouse: the game's hit test knows the bottom screen alone, where a
//!   copy has no place of its own, so a pointer over the copy drawn on top
//!   finds it by `hovered`, without the hit test; the Controls outline then
//!   selects it as keys do, and a click uses it through A.
//! - Left (0x002E1328), Right (0x002E1820), A (0x003186E8) and touch
//!   (0x002E14DC) each compare a Row's hash against the four and return on
//!   any other, at `LEFT_MISSED`, `RIGHT_MISSED`, `A_MISSED` and
//!   `TOUCH_MISSED`: there the copy is set instead, Left On, Right Off, A
//!   and a touch to the other value, and the redraw is called to come back
//!   where the handler goes on after its own. Left, Right and A act on the
//!   selected Row (`object+0x44`), a touch on the touched one (r7), which
//!   the native path hands to the toggle
//!   0x00318C74; that toggle sets a Row by the On or Off button the touch
//!   hit (0x003190A4), and a copy has neither, so the touch flips it.
//! - Redraw (0x00318DD0(object, outlined record)) shows each Row's On/Off
//!   nodes through 0x0030296C(object+0x34, body, node name, shown); at
//!   `REDRAWN`, before it outlines, the copy's four nodes are set the same
//!   way, one call each, coming back to `REDRAWN` between them.
use super::*;

pub(crate) const MORE_CONTROLS_EDIT: zakuro_fs::layered::StockEdit<'static> = zakuro_fs::layered::StockEdit {
    paths: &[
        "us/menu/190.zrc", "us_es/menu/190.zrc", "us_fr/menu/190.zrc",
        "eu/menu/190.zrc", "eu_de/menu/190.zrc", "eu_es/menu/190.zrc", "eu_fr/menu/190.zrc", "eu_it/menu/190.zrc",
        "jp/menu/190.zrc",
        // and each language's messages, for the Rows' hints (`hints`)
        "us/0.arc", "us_es/0.arc", "us_fr/0.arc",
        "eu/0.arc", "eu_de/0.arc", "eu_es/0.arc", "eu_fr/0.arc", "eu_it/0.arc",
        "jp/0.arc",
    ],
    apply: edit,
};

mod darkshade;
mod hints;
mod lettering;

fn edit(path: &str, bytes: &[u8], stock: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Vec<u8>, zakuro_fs::FsError> {
    if path.ends_with("/0.arc") { hints::add(path, bytes) } else { add_rows(path, bytes, stock) }
}

/// the generated Rows in each More Controls archive: Show FPS, then
/// Darkshade's Motion Control and display toggles, then the port's bottom
/// screen toggles, each with its own hint where its language's messages
/// take them (`hints`), else its source Row's
fn add_rows(path: &str, bytes: &[u8], stock: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Vec<u8>, zakuro_fs::FsError> {
    use zakuro_fs::menu::{self, Menu, RowCopy};

    let invalid = || zakuro_fs::FsError::BadRomFs("More Controls has an unexpected label atlas");
    let mut menu = Menu::read(bytes)?;
    let hinted = hints::ready(path, stock);
    let hint = |body: &str| hinted.then(|| hints::label(body));
    let (_, textures) = menu::textures_read(menu.file("bind", "00.bcres").ok_or_else(invalid)?)?;
    let stock_atlas = textures.into_iter().find(|texture| texture.name == "MenOptionSousaBt_Lang00000"
        && (texture.width(), texture.height(), texture.format(), texture.pixels.len()) == (256, 256, 10, 32768))
        .ok_or_else(invalid)?.pixels;
    let mut atlas = stock_atlas.clone();
    // The Guide Arrow label is the left 19 tiles of four rows of 8×8 L4
    // tiles. The On/Off art to its right belongs to the localized archive.
    const LABEL_TILES: usize = 19 * 32;
    const ROW_TILES: usize = 32 * 32;
    // the game's own lettering where the dump has it, else the plain label
    let lettered = lettering::label(lettering::Word::ShowFps, path, bytes, stock);
    let label = lettered.as_deref().unwrap_or(include_bytes!("../../../../kiu/branding/show-fps.a4"));
    for (row, pixels) in label.chunks_exact(LABEL_TILES).enumerate() {
        let start = (16 + row) * ROW_TILES;
        atlas[start..start + LABEL_TILES].copy_from_slice(pixels);
    }
    let generated = &menu_top::GENERATED_ROWS[0];
    menu.add_row(&RowCopy {
        source: "guide", name: generated.body, model: generated.model,
        texture: "MenOptionPcRow000000000000", hint: hint(generated.body).as_deref(), toward: Some(("lead", 5.0)), atlas: Some(atlas),
    })?;
    // Darkshade's Rows: each his whole Row in Autofire's band of its own
    // copy of the atlas (his y 96, the four tile rows from 12), as his
    // importer puts it; copied from Autofire and parked two Rows below it,
    // off the bottom screen
    for (body, id, texture) in DARKSHADE_ROWS {
        let Some(row) = darkshade::row(path, id) else { continue };
        const BAND: usize = 32 * 32;
        let mut atlas = stock_atlas.clone();
        atlas[12 * BAND..12 * BAND + row.len()].copy_from_slice(&row);
        let generated = menu_top::GENERATED_ROWS.iter().find(|generated| generated.body == body).ok_or_else(invalid)?;
        menu.add_row(&RowCopy {
            source: generated.source_body, name: generated.body, model: generated.model,
            texture, hint: hint(generated.body).as_deref(), toward: Some(("asis", -2.0)), atlas: Some(atlas),
        })?;
    }
    // the port's bottom screen toggles, copied as his are: each label in
    // the game's own lettering over the left of Autofire's band (the On/Off
    // art to its right stays the archive's), and only where the dump has
    // the lettering, the port shipping none of it; the PC settings have
    // them everywhere
    for (body, word, texture) in LETTERED_ROWS {
        let Some(label) = lettering::label(word, path, bytes, stock) else { continue };
        let mut atlas = stock_atlas.clone();
        for (row, pixels) in label.chunks_exact(LABEL_TILES).enumerate() {
            let start = (12 + row) * ROW_TILES;
            atlas[start..start + LABEL_TILES].copy_from_slice(pixels);
        }
        let generated = menu_top::GENERATED_ROWS.iter().find(|generated| generated.body == body).ok_or_else(invalid)?;
        menu.add_row(&RowCopy {
            source: generated.source_body, name: generated.body, model: generated.model,
            texture, hint: hint(generated.body).as_deref(), toward: Some(("asis", -2.0)), atlas: Some(atlas),
        })?;
    }
    Ok(menu.zrc())
}

/// the generated Rows labeled by `lettering`: their body, the label and
/// the atlas copy's texture name (26 characters, as the stock's)
const LETTERED_ROWS: [(&str, lettering::Word, &str); 4] = [
    ("portraits", lettering::Word::Portraits, "MenOptionKiuPortraits00000"),
    ("specialorb", lettering::Word::SpecialOrb, "MenOptionKiuSpecialOrb0000"),
    ("powers", lettering::Word::Powers, "MenOptionKiuPowers00000000"),
    ("hearts", lettering::Word::Hearts, "MenOptionKiuHearts00000000"),
];

/// the generated Rows drawn with Darkshade's art: their body, his stable
/// id and the atlas copy's texture name (26 characters, as the stock's)
const DARKSHADE_ROWS: [(&str, u8, &str); 6] = [
    ("motion", darkshade::MOTION_CONTROL, "MenOptionKiuMotion00000000"),
    ("autosave", darkshade::AUTOSAVE_DISPLAY, "MenOptionKiuAutosave000000"),
    ("health", darkshade::HEALTH_DISPLAY, "MenOptionKiuHealth00000000"),
    ("score", darkshade::SCORE_DISPLAY, "MenOptionKiuScore000000000"),
    ("battery", darkshade::BATTERY_DISPLAY, "MenOptionKiuBattery0000000"),
    ("view", darkshade::VIEW_DISPLAY, "MenOptionKiuView0000000000"),
];

pub(super) const BODY_FOUND: u32 = 0x0024_28F8;
/// the literal in setup's walk holding where the menu's body list is kept,
/// and the one the walk's key function returns, the key it finds each
/// body's descriptor by
const BODY_LIST: u32 = 0x0024_270C;
const DESCRIPTOR_KEY: u32 = 0x0027_5CA0;
pub(super) const LEFT_MISSED: u32 = 0x002E_1460;
pub(super) const RIGHT_MISSED: u32 = 0x002E_1958;
pub(super) const TOUCH_MISSED: u32 = 0x002E_16C4;
pub(super) const A_MISSED: u32 = 0x0031_8748;
pub(super) const REDRAWN: u32 = 0x0031_9068;
/// where each handler goes on after its redraw (Left, Right) or toggle (touch)
const LEFT_REDRAWN: u32 = 0x002E_1490;
const RIGHT_REDRAWN: u32 = 0x002E_1984;
const TOUCH_TOGGLED: u32 = 0x002E_16D4;
/// A's, which plays the sound and sets `object+0x108` from the Row's byte
/// in r5 (1 On): 0 if it is On, else 1
const A_REDRAWN: u32 = 0x0031_8774;
const ROWS_DIRECTION: u32 = 0x108;
const REDRAW: u32 = 0x0031_8DD0;
const SHOW_NODE: u32 = 0x0030_296C;
/// the selected Row's name record in the Controls object
const SELECTED: u32 = 0x44;
/// the node names the redraw passes, in the game's code
const MN_G_ON: u32 = 0x0031_907C;
const MN_G_OFF: u32 = 0x0031_9084;
const MN_R_ON: u32 = 0x0031_9090;
const MN_R_OFF: u32 = 0x0031_9098;

/// the port's settings a generated Row shows, and whether the game changed
/// them since the frontend last looked
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowSettings {
    pub show_fps: bool,
    /// Motion Control: On while the gyro aims at all (`pc.aim.gyro` not Off)
    pub motion_control: bool,
    /// the battle HUD's display toggles (`hud_display`), each true while
    /// the element is drawn
    pub health: bool,
    pub score: bool,
    pub battery: bool,
    pub wifi: bool,
    pub view: bool,
    pub autosave: bool,
    /// the bottom screen's battle UI (`hud_display`), each true while drawn:
    /// the speakers' portraits, the Special Attack orb, the Powers list and
    /// the hearts box beside the chapter title
    pub portraits: bool,
    pub special_orb: bool,
    pub powers: bool,
    pub hearts: bool,
    /// the Solo pause menu's PC rows, each as its setting says: Walk by
    /// default, the aim inversions, the PC's mute and the window's
    /// Dual Screen, Integer Scale and High Refresh Mode
    pub walk_by_default: bool,
    pub mouse_invert_x: bool,
    pub mouse_invert_y: bool,
    pub stick_invert_y: bool,
    pub gyro_invert_y: bool,
    pub mute: bool,
    pub dual_screen: bool,
    pub integer_scale: bool,
    pub high_refresh: bool,
}

impl Default for RowSettings {
    /// as the port draws the HUD without settings: all of it but the
    /// console's battery, which it has always hidden
    fn default() -> Self {
        RowSettings {
            show_fps: false, motion_control: false, health: true, score: true, battery: false, wifi: true, view: true, autosave: true,
            portraits: true, special_orb: true, powers: true, hearts: true,
            walk_by_default: false, mouse_invert_x: false, mouse_invert_y: false, stick_invert_y: false, gyro_invert_y: false,
            mute: false, dual_screen: false, integer_scale: false, high_refresh: false,
        }
    }
}

impl RowSettings {
    /// a generated Row's value, by its body's name
    pub fn value(&self, body: &str) -> Option<bool> {
        Some(match body {
            "pcrow" => self.show_fps,
            "motion" => self.motion_control,
            "health" => self.health,
            "score" => self.score,
            "battery" => self.battery,
            "wifi" => self.wifi,
            "view" => self.view,
            "autosave" => self.autosave,
            "portraits" => self.portraits,
            "specialorb" => self.special_orb,
            "powers" => self.powers,
            "hearts" => self.hearts,
            "walk" => self.walk_by_default,
            "mousex" => self.mouse_invert_x,
            "mousey" => self.mouse_invert_y,
            "sticky" => self.stick_invert_y,
            "gyroy" => self.gyro_invert_y,
            "mute" => self.mute,
            "dualscreen" => self.dual_screen,
            "integer" => self.integer_scale,
            "highrefresh" => self.high_refresh,
            _ => return None,
        })
    }

    pub fn set_value(&mut self, body: &str, on: bool) {
        let value = match body {
            "pcrow" => &mut self.show_fps,
            "motion" => &mut self.motion_control,
            "health" => &mut self.health,
            "score" => &mut self.score,
            "battery" => &mut self.battery,
            "wifi" => &mut self.wifi,
            "view" => &mut self.view,
            "autosave" => &mut self.autosave,
            "portraits" => &mut self.portraits,
            "specialorb" => &mut self.special_orb,
            "powers" => &mut self.powers,
            "hearts" => &mut self.hearts,
            "walk" => &mut self.walk_by_default,
            "mousex" => &mut self.mouse_invert_x,
            "mousey" => &mut self.mouse_invert_y,
            "sticky" => &mut self.stick_invert_y,
            "gyroy" => &mut self.gyro_invert_y,
            "mute" => &mut self.mute,
            "dualscreen" => &mut self.dual_screen,
            "integer" => &mut self.integer_scale,
            "highrefresh" => &mut self.high_refresh,
            _ => return,
        };
        *value = on;
    }
}

fn value(settings: &RowSettings, body: &str) -> Option<bool> {
    settings.value(body)
}

fn set_value(settings: &mut RowSettings, body: &str, on: bool) {
    settings.set_value(body, on)
}

/// the four nodes' shown flags, as the redraw sets a native Row's: the
/// green pair shows the value, the red pair the outlined one
fn nodes(on: bool, outlined: bool) -> [(u32, bool); 4] {
    [(MN_R_ON, !(outlined && on)), (MN_R_OFF, !(outlined && !on)), (MN_G_ON, !on), (MN_G_OFF, on)]
}

/// the generated Row the pointer is over on the top screen, as the game's
/// hit test would give it: its hash and name record
pub(super) fn hovered(mouse: &AimMouse) -> Option<Found> {
    let hash = mouse.hovered_generated_row()?;
    let &(_, _, record) = mouse.generated_bodies.iter().find(|&&(known, ..)| known == hash)?;
    Some(Found { hash, name: record, element: 0, part: 0 })
}

/// what the CPU held at `REDRAWN`, and the next node to set
pub(super) struct RowCall {
    regs: [u32; 16],
    cpsr: zakuro_cpu::psr::Psr,
    vfp: [u32; 32],
    step: usize,
}

fn generated(hash: u32) -> Option<&'static menu_top::GeneratedRow> {
    menu_top::GENERATED_ROWS.iter().find(|row| menu_top::name_hash(row.body) == hash)
}

pub(super) fn apply(system: &mut System, pc: u32) {
    match pc {
        BODY_FOUND => {
            let hash = read_word(system, system.cpu.regs[4] + 0x18);
            if generated(hash).is_none() { return; }
            let body = read_word(system, system.cpu.regs[9]);
            let record = system.cpu.regs[4] + DESCRIPTOR_NAME;
            let Some(mouse) = system.aim_mouse.as_mut() else { return };
            mouse.generated_bodies.retain(|&(known, ..)| known != hash);
            mouse.generated_bodies.push((hash, body, record));
        }
        LEFT_MISSED | RIGHT_MISSED | A_MISSED | TOUCH_MISSED => press(system, pc),
        REDRAWN => redrawn(system),
        _ => {}
    }
}

/// After a saved state loads, the copies' bodies are found again as setup
/// found them: a state is the console's memory alone, so what BODY_FOUND
/// kept belongs to the session before it. The walk is setup's own, which
/// leads to `BODY_FOUND`: the list's first entry at
/// `list+4`, each entry's body at `+0`, the next at `+4`, until an entry's
/// word equals the list's own; each body's descriptor is the one its map
/// (header `body+0x1A8`, root `+0x1AC`; a node's left `+8`, right `+0xC`,
/// flag `+0x10`, 0 on nil, key `+0x14`) holds under the key, at `[[node]+0x1C]`.
pub(crate) fn find_after_load(system: &mut System) {
    if system.aim_mouse.is_none() { return; }
    let mut found: Vec<(u32, u32, u32)> = Vec::new();
    let list = read_fixed(system, BODY_LIST);
    let list = if list == 0 { 0 } else { read_word(system, list) };
    if list != 0 {
        let key = read_fixed(system, DESCRIPTOR_KEY);
        let end = read_word(system, list);
        let mut entry = read_word(system, list + 4);
        // a list torn mid-write ends the walk instead of looping on
        for _ in 0..4096 {
            if entry == 0 { break; }
            let body = read_word(system, entry);
            if body == end { break; }
            if let Some(descriptor) = descriptor(system, body, key) {
                let hash = read_word(system, descriptor + DESCRIPTOR_NAME);
                if generated(hash).is_some() && !found.iter().any(|&(known, ..)| known == hash) {
                    found.push((hash, body, descriptor + DESCRIPTOR_NAME));
                }
            }
            entry = read_word(system, entry + 4);
        }
    }
    system.aim_mouse.as_mut().unwrap().generated_bodies = found;
}

/// a body's descriptor under `key`, as setup's lower bound finds it
fn descriptor(system: &mut System, body: u32, key: u32) -> Option<u32> {
    if body == 0 { return None; }
    let header = body + 0x1A8;
    let mut node = read_word(system, body + 0x1AC);
    let mut bound = header;
    for _ in 0..64 {
        // the flag is 0 on the nil node that ends a branch
        if node == 0 || read_word(system, node + 0x10) & 0xFF == 0 { break; }
        if read_word(system, node + 0x14) < key {
            node = read_word(system, node + 0xC);
        } else {
            bound = node;
            node = read_word(system, node + 8);
        }
    }
    if bound == header || read_word(system, bound + 0x14) > key { return None; }
    let value = read_word(system, bound);
    if value == 0 { return None; }
    Some(read_word(system, value + 0x1C)).filter(|&descriptor| descriptor != 0)
}

/// what a press at `pc` sets a generated Row showing `on` to: Left On,
/// Right Off, A and a touch the other value; None when it stays as it is
fn pressed(pc: u32, on: bool) -> Option<bool> {
    let to = match pc {
        LEFT_MISSED => true,
        RIGHT_MISSED => false,
        A_MISSED | TOUCH_MISSED => !on,
        _ => return None,
    };
    (to != on).then_some(to)
}

/// at a handler's fall-through: a generated Row takes the press and the
/// redraw runs, returning where the handler goes on after its own; any
/// other Row, or one the press leaves as it is, falls through as before
fn press(system: &mut System, pc: u32) {
    let object = system.cpu.regs[4];
    let (record, back) = match pc {
        LEFT_MISSED => (object + SELECTED, LEFT_REDRAWN),
        RIGHT_MISSED => (object + SELECTED, RIGHT_REDRAWN),
        A_MISSED => (object + SELECTED, A_REDRAWN),
        _ => (system.cpu.regs[7], TOUCH_TOGGLED),
    };
    let Some(row) = generated(read_word(system, record)) else { return };
    let Some(mouse) = system.aim_mouse.as_mut() else { return };
    let Some(to) = value(&mouse.row_settings, row.body).and_then(|on| pressed(pc, on)) else { return };
    set_value(&mut mouse.row_settings, row.body, to);
    mouse.row_settings_changed = true;
    if pc == A_MISSED {
        // A goes on reading the Row's byte through r5, which the copy has
        // none of: `object+0x108` holds the value until A overwrites it
        system.memory.write_bytes(object + ROWS_DIRECTION, &u32::from(to).to_le_bytes());
        system.cpu.regs[5] = object + ROWS_DIRECTION;
    }
    let back = region::game(system, back);
    let function = region::game(system, REDRAW);
    let cpu = &mut system.cpu;
    cpu.regs[0] = object;
    cpu.regs[1] = record;
    cpu.regs[14] = back;
    cpu.regs[15] = function;
    cpu.cpsr.thumb = false;
}

fn redrawn(system: &mut System) {
    let Some(mouse) = system.aim_mouse.as_mut() else { return };
    let step = match mouse.row_call.take() {
        Some(back) => {
            system.cpu.regs = back.regs;
            system.cpu.cpsr = back.cpsr;
            system.cpu.vfp.regs = back.vfp;
            back.step
        }
        None => 0,
    };
    // r4 the object, r10 the outlined record
    let (object, record) = (system.cpu.regs[4], system.cpu.regs[10]);
    let outlined = read_word(system, record);
    let mouse = system.aim_mouse.as_ref().unwrap();
    let calls: Vec<(u32, u32, bool)> = mouse.generated_bodies.iter().filter_map(|&(hash, body, _)| {
        let on = value(&mouse.row_settings, generated(hash)?.body)?;
        Some(nodes(on, outlined == hash).map(|(name, shown)| (body, name, shown)))
    }).flatten().collect();
    let Some(&(body, name, shown)) = calls.get(step) else { return };
    let back = region::game(system, REDRAWN);
    let call = RowCall { regs: system.cpu.regs, cpsr: system.cpu.cpsr, vfp: system.cpu.vfp.regs, step: step + 1 };
    let name = region::game(system, name);
    let function = region::game(system, SHOW_NODE);
    let cpu = &mut system.cpu;
    cpu.regs[0] = object + 0x34;
    cpu.regs[1] = body;
    cpu.regs[2] = name;
    cpu.regs[3] = u32::from(shown);
    cpu.regs[14] = back;
    cpu.regs[15] = function;
    cpu.cpsr.thumb = false;
    system.aim_mouse.as_mut().unwrap().row_call = Some(call);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_copy_shows_its_value_as_a_native_row_does() {
        // On, not outlined: both red nodes, the green On hidden
        assert_eq!(nodes(true, false), [(MN_R_ON, true), (MN_R_OFF, true), (MN_G_ON, false), (MN_G_OFF, true)]);
        // Off and outlined: the red Off hidden
        assert_eq!(nodes(false, true), [(MN_R_ON, true), (MN_R_OFF, false), (MN_G_ON, true), (MN_G_OFF, false)]);
        assert!(generated(menu_top::name_hash("pcrow")).is_some());
        let mut settings = RowSettings::default();
        set_value(&mut settings, "pcrow", true);
        assert_eq!(value(&settings, "pcrow"), Some(true));
    }

    #[test]
    fn left_sets_on_right_off_and_a_or_a_touch_flips() {
        assert_eq!(pressed(LEFT_MISSED, false), Some(true));
        assert_eq!(pressed(LEFT_MISSED, true), None);
        assert_eq!(pressed(RIGHT_MISSED, true), Some(false));
        assert_eq!(pressed(RIGHT_MISSED, false), None);
        assert_eq!(pressed(TOUCH_MISSED, true), Some(false));
        assert_eq!(pressed(TOUCH_MISSED, false), Some(true));
        assert_eq!(pressed(A_MISSED, true), Some(false));
        assert_eq!(pressed(A_MISSED, false), Some(true));
        assert_eq!(pressed(REDRAWN, false), None);
    }
}
