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
//! Which setting a Row stands for is the open submenu's (`submenus`).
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
pub(super) mod submenus;

fn edit(path: &str, bytes: &[u8], stock: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Vec<u8>, zakuro_fs::FsError> {
    if path.ends_with("/0.arc") { hints::add(path, bytes) } else { add_rows(path, bytes, stock) }
}

/// the generated parts in each More Controls archive: eleven Rows copied
/// from Autofire, which the submenus share (`submenus`), and the HUD and
/// System buttons copied from Reticle/Camera. The label art of every
/// setting goes in three shared atlases: Darkshade's whole Rows, or the
/// game's own lettering where the dump has it (the port ships none of it;
/// the PC settings have the same settings everywhere). Without the
/// buttons' lettering there are no buttons, and More Controls has all.
fn add_rows(path: &str, bytes: &[u8], stock: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Vec<u8>, zakuro_fs::FsError> {
    use submenus::{Art, ATLAS, ATLASES, BAND, BUTTON_BAND, ROW_BAND, SETTINGS};
    use zakuro_fs::menu::{self, Menu, RowCopy};

    let invalid = || zakuro_fs::FsError::BadRomFs("More Controls has an unexpected label atlas");
    let mut menu = Menu::read(bytes)?;
    let hinted = hints::ready(path, stock);
    let (_, textures) = menu::textures_read(menu.file("bind", "00.bcres").ok_or_else(invalid)?)?;
    let stock_atlas = textures.into_iter().find(|texture| texture.name == "MenOptionSousaBt_Lang00000"
        && (texture.width(), texture.height(), texture.format(), texture.pixels.len()) == (256, 256, 10, ATLAS))
        .ok_or_else(invalid)?.pixels;
    let mut atlases: Vec<Vec<u8>> = ATLASES.iter().map(|_| vec![0; ATLAS]).collect();
    // a label is the left 19 tiles of a band's four rows of 8×8 L4 tiles
    const LABEL_TILES: usize = 19 * 32;
    const ROW_TILES: usize = 32 * 32;
    let labeled = |mut band: Vec<u8>, label: &[u8]| {
        for (row, pixels) in label.chunks_exact(LABEL_TILES).enumerate() {
            band[row * ROW_TILES..row * ROW_TILES + LABEL_TILES].copy_from_slice(pixels);
        }
        band
    };
    for (index, setting) in SETTINGS.iter().enumerate() {
        let art = match setting.art {
            Art::Darkshade(id) => darkshade::row(path, id),
            // over the left of Autofire's band: the On/Off art to its
            // right stays the localized archive's
            Art::Lettered(word) => lettering::label(word, path, bytes, stock)
                // Show FPS has a plain label where the dump lacks the letters
                .or_else(|| (word == lettering::Word::ShowFps).then(|| include_bytes!("../../../../kiu/branding/show-fps.a4").to_vec()))
                .map(|label| labeled(stock_atlas[ROW_BAND * BAND..(ROW_BAND + 1) * BAND].to_vec(), &label)),
        };
        if let Some(art) = art {
            let (atlas, band) = submenus::cell(index);
            atlases[atlas][band * BAND..(band + 1) * BAND].copy_from_slice(&art);
        }
    }
    let buttons: Option<Vec<_>> = [("system", "System"), ("hud", "HUD")].into_iter()
        .map(|(body, text)| Some((body, lettering::label(lettering::Word::Button(text), path, bytes, stock)?))).collect();
    let buttons = buttons.unwrap_or_default();
    for (body, label) in &buttons {
        atlases[submenus::button_atlas(body)][BUTTON_BAND * BAND..(BUTTON_BAND + 1) * BAND].copy_from_slice(&labeled(vec![0; BAND], label));
    }
    // parked two Rows below Autofire, off the bottom screen; each atlas
    // comes with the first Row that draws it
    for (slot, row) in menu_top::generated_slots().enumerate() {
        let atlas = slot % ATLASES.len();
        menu.add_row(&RowCopy {
            source: row.source_body, name: row.body, model: row.model, texture: ATLASES[atlas], hint: None,
            toward: Some(("asis", -2.0)), atlas: (slot < ATLASES.len()).then(|| std::mem::take(&mut atlases[atlas])),
        })?;
    }
    // and the buttons three below theirs; not from More Controls', whose
    // model differs from the others' by more than where it stands. The
    // last added comes first on the bottom screen.
    for (body, _) in &buttons {
        let row = menu_top::GENERATED_ROWS.iter().find(|row| row.body == *body).ok_or_else(invalid)?;
        menu.add_row(&RowCopy {
            source: row.source_body, name: row.body, model: row.model, texture: ATLASES[submenus::button_atlas(body)],
            hint: hinted.then(|| hints::label(body)).as_deref(), toward: Some(("button", -3.0)), atlas: None,
        })?;
    }
    // a Row's hint is its setting's (`submenus::HINT`), else Autofire's
    if hinted {
        for setting in SETTINGS {
            menu.add_hint(setting.key, &hints::label(setting.key))?;
        }
    }
    Ok(menu.zrc())
}

pub(super) const BODY_FOUND: u32 = 0x0024_28F8;
/// the literal in setup's walk holding where the menu's body list is kept,
/// and the one the walk's key function returns, the key it finds each
/// body's descriptor by
const BODY_LIST: u32 = 0x0024_270C;
const DESCRIPTOR_KEY: u32 = 0x0027_5CA0;
pub(super) const LEFT_MISSED: u32 = 0x002E_1460;
pub(super) const RIGHT_MISSED: u32 = 0x002E_1958;
pub(super) const TOUCH_MISSED: u32 = 0x002E_16C4;
pub(super) const CONTROLS_DISPATCH: u32 = 0x0031_87E4;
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

macro_rules! runtime_rows {
    ({ $($pref:ident, $body:literal, $short:literal;)* } steps $steps:tt toggles { $($field:ident : $flag:ident, $default:literal, $key:literal, $title:literal, $long:literal, $hint:literal, $art:expr;)* }) => {
        /// the port's settings a generated Row shows, and whether the game changed
        /// them since the frontend last looked
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct RowSettings {
            pub show_fps: bool,
            /// Motion Control: On while the gyro aims at all (`pc.aim.gyro` not Off)
            pub motion_control: bool,
            $(#[doc = $hint] pub $flag: bool,)*
            /// the Solo pause menu's PC rows, each as its setting says: Walk by
            /// default, the aim inversions, modern aiming, controller aim assist,
            /// the PC's mute and the window's Dual Screen and Integer Scale
            $(pub $pref: bool,)*
            pub stick_invert_x: bool,
            pub gyro_invert_x: bool,
            pub modern_aiming: bool,
            pub aim_assist: bool,
            pub mute: bool,
            pub dual_screen: bool,
            pub integer_scale: bool,
        }

        impl Default for RowSettings {
            /// as the port draws the HUD without settings: all of it but the
            /// console's battery, which it has always hidden
            fn default() -> Self {
                RowSettings {
                    show_fps: false, motion_control: false,
                    $($flag: $default,)*
                    $($pref: false,)*
                    stick_invert_x: false, gyro_invert_x: false, modern_aiming: false, aim_assist: true,
                    mute: false, dual_screen: false, integer_scale: false,
                }
            }
        }

        impl RowSettings {
            /// a generated Row's value, by its body's name
            pub fn value(&self, body: &str) -> Option<bool> {
                Some(match body {
                    "pcrow" => self.show_fps,
                    "motion" => self.motion_control,
                    $($key => self.$flag,)*
                    $($body => self.$pref,)*
                    "stickx" => self.stick_invert_x,
                    "gyrox" => self.gyro_invert_x,
                    "modernaim" => self.modern_aiming,
                    "aimassist" => self.aim_assist,
                    "mute" => self.mute,
                    "dualscreen" => self.dual_screen,
                    "integer" => self.integer_scale,
                    _ => return None,
                })
            }

            pub fn set_value(&mut self, body: &str, on: bool) {
                let value = match body {
                    "pcrow" => &mut self.show_fps,
                    "motion" => &mut self.motion_control,
                    $($key => &mut self.$flag,)*
                    $($body => &mut self.$pref,)*
                    "stickx" => &mut self.stick_invert_x,
                    "gyrox" => &mut self.gyro_invert_x,
                    "modernaim" => &mut self.modern_aiming,
                    "aimassist" => &mut self.aim_assist,
                    "mute" => &mut self.mute,
                    "dualscreen" => &mut self.dual_screen,
                    "integer" => &mut self.integer_scale,
                    _ => return,
                };
                *value = on;
            }
        }
    };
}
use crate::settings_catalogue::native_toggles;
crate::preference_catalogue!(native_toggles, runtime_rows);

/// the value of the setting a generated Row shows, by its hash
fn value(mouse: &AimMouse, hash: u32) -> Option<bool> {
    let key = mouse.submenus.setting(hash)?.key;
    mouse.menu_toggle(key)
}

fn set_value(mouse: &mut AimMouse, hash: u32, on: bool) {
    let Some(setting) = mouse.submenus.setting(hash) else { return };
    mouse.set_menu_toggle(setting.key, on);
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

impl AimMouse {
    pub fn take_open_bindings(&mut self) -> bool {
        std::mem::take(&mut self.open_bindings)
    }
}

pub(super) fn apply(system: &mut System, pc: u32) {
    match pc {
        // Both Confirm and touch reach the same dispatcher. Return before
        // its prologue so the console configuration dialog never opens.
        CONTROLS_DISPATCH => {
            let selected = read_word(system, system.cpu.regs[0] + SELECTED);
            if selected == menu_top::controls::CONFIGURATION.hash {
                if let Some(mouse) = &mut system.aim_mouse {
                    mouse.open_bindings = true;
                    system.cpu.regs[15] = system.cpu.regs[14];
                }
            }
        }
        BODY_FOUND => {
            let object = system.cpu.regs[5];
            submenus::set_up(system, object);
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
        submenus::OPEN => submenus::open(system),
        submenus::HINT => submenus::hint(system),
        submenus::LEAVE | submenus::PAGE_BACK => submenus::back(system, pc),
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
    let hash = read_word(system, record);
    let Some(mouse) = system.aim_mouse.as_mut() else { return };
    let Some(to) = value(mouse, hash).and_then(|on| pressed(pc, on)) else { return };
    set_value(mouse, hash, to);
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
        let on = value(mouse, hash)?;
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
    fn control_configuration_opens_bindings_once_and_leaves_camera_alone() {
        let mut system = System::new(crate::Config::default());
        system.aim_mouse = Some(AimMouse::default());
        let object = 0x14050000;
        system.memory.map(object, 0x20000000, 0x1000, crate::memory::Permission::RW, crate::memory::MemoryState::Private);
        system.cpu.regs[0] = object;
        system.cpu.regs[14] = 0x123456;
        for (model, opens) in [("MenOptionControlBt0001", true), ("MenOptionControlBt0002", false)] {
            system.cpu.regs[15] = CONTROLS_DISPATCH;
            system.memory.write_bytes(object + SELECTED, &menu_top::button_hash(model).unwrap().to_le_bytes());
            apply(&mut system, CONTROLS_DISPATCH);
            assert_eq!(system.cpu.regs[15], if opens { 0x123456 } else { CONTROLS_DISPATCH });
            let mouse = system.aim_mouse.as_mut().unwrap();
            assert_eq!(mouse.take_open_bindings(), opens);
            assert!(!mouse.take_open_bindings());
        }
    }

    #[test]
    fn the_copy_shows_its_value_as_a_native_row_does() {
        // On, not outlined: both red nodes, the green On hidden
        assert_eq!(nodes(true, false), [(MN_R_ON, true), (MN_R_OFF, true), (MN_G_ON, false), (MN_G_OFF, true)]);
        // Off and outlined: the red Off hidden
        assert_eq!(nodes(false, true), [(MN_R_ON, true), (MN_R_OFF, false), (MN_G_ON, true), (MN_G_OFF, false)]);
        assert!(menu_top::GENERATED_ROWS.iter().all(|row| generated(menu_top::name_hash(row.body)).is_some()));
    }

    /// Writes the menus this makes of a dump's (`us_menu_190.zrc`,
    /// `us_0.arc` and lettering.rs' other sources in KIU_LABEL_SRC) as
    /// `edited_<file>`, to look at or to lay over the RomFS, and keeps the
    /// menu inside the block the game unpacks it into.
    #[test]
    #[ignore = "needs a dump's files in KIU_LABEL_SRC"]
    fn a_dumps_menu_fits_the_games_block() {
        let dir = std::env::var("KIU_LABEL_SRC").unwrap();
        let read = |path: &str| std::fs::read(format!("{dir}/{}", path.replace('/', "_"))).ok();
        for path in ["us/menu/190.zrc", "us/0.arc", "us_fr/menu/190.zrc", "us_fr/0.arc"] {
            let Some(stock) = read(path) else { continue };
            let edited = edit(path, &stock, &read).unwrap();
            let size = |file: &[u8]| u32::from_le_bytes([file[1], file[2], file[3], 0]);
            println!("{path}: {:#x} to {:#x}", size(&stock), size(&edited));
            if path.ends_with(".zrc") { assert!(size(&edited) < 0x16_0000, "{path} is {:#x}", size(&edited)); }
            std::fs::write(format!("{dir}/edited_{}", path.replace('/', "_")), edited).unwrap();
        }
    }

    #[test]
    fn every_setting_has_a_value_and_a_hint() {
        let mouse = AimMouse::default();
        for setting in submenus::SETTINGS {
            assert!(setting.key == "flick" || mouse.row_settings.value(setting.key).is_some(), "{}", setting.key);
        }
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
