//! Options > Controls' submenus: page 1's HUD and System buttons, copied
//! from Reticle/Camera, open the More Controls page on Rows of their own,
//! and More Controls keeps the ones for playing.
//!
//! The bottom screen has room for thirteen more models (`menu::TOP_FILES`),
//! the two buttons among them, so the submenus share eleven Rows
//! (`menu_top::GENERATED_ROWS`): which setting a Row shows depends on the
//! submenu that is open. A Row's art is one 32-tall band of a label atlas,
//! and the `CELLS` of three shared atlases hold every setting's, so a Row
//! takes another setting by the texture address of its material's commands
//! (`dress`). A setting whose art the dump could not give leaves its band
//! empty, and no Row shows it.
//!
//! - The page switch: the Controls A handler opens More Controls where the
//!   selected part's hash, r0, is `opt`'s (0x00318A24, the table in r5 and
//!   the object in r4). At `OPEN` a copied button's is made `opt`'s, and
//!   the submenu goes into the object's byte `SUBMENU`, which the game
//!   leaves alone, so that a saved state has it too.
//! - The hint: 0x002E1B00 looks the selected part's name up in the menu's
//!   `helpMes_`, a copy of the name's hash and string in r7. At `HINT` a
//!   Row's becomes its setting's, by hash alone, the string empty.
use super::super::*;
use super::{darkshade, lettering::Word};

/// what opens the More Controls page
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in super::super) enum Submenu {
    #[default]
    MoreControls,
    Hud,
    System,
}

impl Submenu {
    fn of(byte: u8) -> Submenu {
        match byte {
            1 => Submenu::Hud,
            2 => Submenu::System,
            _ => Submenu::MoreControls,
        }
    }

    /// the button that opens it, for the port's own two
    pub fn button(self) -> Option<&'static str> {
        match self {
            Submenu::MoreControls => None,
            Submenu::Hud => Some("hud"),
            Submenu::System => Some("system"),
        }
    }

    fn opened_by(hash: u32) -> Option<Submenu> {
        [Submenu::Hud, Submenu::System].into_iter().find(|submenu| submenu.button().map(menu_top::name_hash) == Some(hash))
    }
}

/// where a setting's label comes from
#[derive(Clone, Copy)]
pub(super) enum Art {
    /// Darkshade's whole Row, by his stable id
    Darkshade(u8),
    /// the game's own lettering, put together from the dump
    Lettered(Word),
}

pub(in super::super) struct Setting {
    /// its name in `RowSettings`, its hint and the Pause menu's Rows
    pub key: &'static str,
    pub submenu: Submenu,
    pub(super) art: Art,
}

const fn setting(submenu: Submenu, key: &'static str, art: Art) -> Setting {
    Setting { key, submenu, art }
}

/// every setting, in the order its submenu lists it, as Pause's Options
/// group them (`pause_settings::Page`)
pub(in super::super) static SETTINGS: [Setting; 21] = [
    setting(Submenu::MoreControls, "motion", Art::Darkshade(darkshade::MOTION_CONTROL)),
    setting(Submenu::MoreControls, "flick", Art::Lettered(Word::Text("Flick to Dash"))),
    setting(Submenu::MoreControls, "walk", Art::Lettered(Word::Text("Walk by Default"))),
    setting(Submenu::MoreControls, "mousex", Art::Lettered(Word::Text("Invert Mouse X"))),
    setting(Submenu::MoreControls, "mousey", Art::Lettered(Word::Text("Invert Mouse Y"))),
    setting(Submenu::MoreControls, "sticky", Art::Lettered(Word::Text("Invert Stick Y"))),
    setting(Submenu::MoreControls, "gyroy", Art::Lettered(Word::Text("Invert Gyro Y"))),
    setting(Submenu::Hud, "health", Art::Darkshade(darkshade::HEALTH_DISPLAY)),
    setting(Submenu::Hud, "score", Art::Darkshade(darkshade::SCORE_DISPLAY)),
    setting(Submenu::Hud, "battery", Art::Darkshade(darkshade::BATTERY_DISPLAY)),
    setting(Submenu::Hud, "view", Art::Darkshade(darkshade::VIEW_DISPLAY)),
    setting(Submenu::Hud, "portraits", Art::Lettered(Word::Portraits)),
    setting(Submenu::Hud, "specialorb", Art::Lettered(Word::SpecialOrb)),
    setting(Submenu::Hud, "powers", Art::Lettered(Word::Powers)),
    setting(Submenu::Hud, "hearts", Art::Lettered(Word::Hearts)),
    setting(Submenu::Hud, "wifi", Art::Lettered(Word::Text("Wi-Fi Icon"))),
    setting(Submenu::Hud, "autosave", Art::Darkshade(darkshade::AUTOSAVE_DISPLAY)),
    setting(Submenu::Hud, "pcrow", Art::Lettered(Word::ShowFps)),
    setting(Submenu::System, "dualscreen", Art::Lettered(Word::Text("Dual Screen"))),
    setting(Submenu::System, "integer", Art::Lettered(Word::Text("Integer Scale"))),
    setting(Submenu::System, "mute", Art::Lettered(Word::Text("Mute"))),
];

/// the shared label atlases' texture names (26 characters, as the stock's)
pub(super) const ATLASES: [&str; 3] = ["MenOptionKiuSubmenusA00000", "MenOptionKiuSubmenusB00000", "MenOptionKiuSubmenusC00000"];
/// an atlas' bytes, and one band's: 256 by 32 of L4
pub(super) const ATLAS: usize = 32768;
pub(super) const BAND: usize = 4096;
/// the band Reticle/Camera draws, which the HUD and System buttons keep,
/// each in its own atlas, and the one Autofire draws
pub(super) const BUTTON_BAND: usize = 1;
pub(super) const ROW_BAND: usize = 3;

/// the atlas and band holding a setting's art, by its index in `SETTINGS`:
/// the first two atlases without the buttons' band, then the third
pub(super) fn cell(setting: usize) -> (usize, usize) {
    match setting {
        0..14 => (setting / 7, [0, 2, 3, 4, 5, 6, 7][setting % 7]),
        _ => (2, setting - 14),
    }
}

/// the atlas a button draws its band of
pub(super) fn button_atlas(body: &str) -> usize {
    usize::from(body == "system")
}

/// The Controls A handler, where it compares the selected part with More
/// Controls' button.
pub(in super::super) const OPEN: u32 = 0x0031_8A24;
/// Where it compares the selected part, r0, with Back's hash `return`, to
/// leave Controls, and then, r0 read again, with `returnAdd`, to go to the
/// first page. No part has that name: both pages' Back is `return`, which
/// A, unlike B, leaves by from either.
pub(in super::super) const LEAVE: u32 = 0x0031_8830;
pub(in super::super) const PAGE_BACK: u32 = 0x0031_8888;
const RETURN_ADD: u32 = 0x1D0;
/// More Controls' hash in the handler's table (r5)
const OPT: u32 = 0x228;
/// The hint's lookup, where the name it looks up is ready: its copy in r7,
/// the string's copy, still empty, in r1.
pub(in super::super) const HINT: u32 = 0x002E_1BE8;
/// the Controls object's byte that keeps the open submenu: past its flags
/// (+0x118 to +0x11D) and before its next field (+0x120)
const SUBMENU: u32 = 0x11E;

/// what the port keeps of the Controls Screen between hooks
#[derive(Default)]
pub(in super::super) struct Submenus {
    /// the object `available` was read for
    object: u32,
    /// each of `SETTINGS` with art, by bit
    available: u32,
    /// whether the menu has the two buttons
    buttons: bool,
    /// the object and submenu `rows` are for
    shown: Option<(u32, Submenu)>,
    /// the setting each generated Row shows, in order, by index
    rows: Vec<usize>,
    /// the submenu last open, for coming back from Try It!
    last: Submenu,
    /// the On and Off of the Rows are another submenu's still
    stale: bool,
    /// what to light once the game lights its own first part: whether on
    /// the More Controls page, and the part's hash
    lights: Option<(bool, u32)>,
}

/// the settings `submenu` lists, of those `available`: without the two
/// buttons More Controls has them all, as many as there are Rows
fn listed(submenu: Submenu, available: u32, buttons: bool) -> Vec<usize> {
    (0..SETTINGS.len())
        .filter(|&index| available & 1 << index != 0 && (!buttons || SETTINGS[index].submenu == submenu))
        .take(menu_top::generated_slots().count())
        .collect()
}

impl Submenus {
    /// the setting the generated Row of this hash shows
    pub fn setting(&self, hash: u32) -> Option<&'static Setting> {
        let slot = menu_top::generated_slots().position(|row| menu_top::name_hash(row.body) == hash)?;
        self.rows.get(slot).map(|&index| &SETTINGS[index])
    }

    /// the generated Rows' models in use, in order
    pub fn models(&self) -> impl Iterator<Item = &'static str> + '_ {
        menu_top::generated_slots().take(self.rows.len()).map(|row| row.model)
    }

    pub fn submenu(&self) -> Submenu {
        self.shown.map_or(Submenu::MoreControls, |(_, submenu)| submenu)
    }

    #[cfg(test)]
    pub(in super::super) fn show_for_test(&mut self, submenu: Submenu) {
        self.buttons = true;
        self.available = (1 << SETTINGS.len()) - 1;
        self.show(1, submenu);
    }

    fn show(&mut self, object: u32, submenu: Submenu) {
        if self.shown == Some((object, submenu)) { return; }
        self.shown = Some((object, submenu));
        self.rows = listed(submenu, self.available, self.buttons);
        self.last = submenu;
        self.stale = true;
    }
}

fn submenu_of(system: &mut System, object: u32) -> Submenu {
    Submenu::of((read_word(system, object + SUBMENU & !3) >> 16) as u8)
}

fn set_submenu(system: &mut System, object: u32, submenu: Submenu) {
    system.memory.write_bytes(object + SUBMENU, &[submenu as u8]);
}

/// Controls' setup, as it goes over the menu's bodies: page 1, or coming
/// back from Try It! the submenu it was used in.
pub(super) fn set_up(system: &mut System, object: u32) {
    let menus = read_fixed(system, CONTROLS_MEMORY);
    let from_try_it = menus != 0 && read_word(system, menus + CONTROLS_REMEMBERED) == CONTROLS_TRY_IT;
    let submenu = system.aim_mouse.as_ref().filter(|_| from_try_it).map_or(Submenu::MoreControls, |mouse| mouse.submenus.last);
    set_submenu(system, object, submenu);
}

/// A on Back while the More Controls page is open: the first page's, as B
/// goes there, and not out of Controls.
pub(super) fn back(system: &mut System, pc: u32) {
    let (object, pressed, table) = (system.cpu.regs[4], system.cpu.regs[0], system.cpu.regs[5]);
    let more = read_word(system, object + CONTROLS_QUEUED + 4) & 0x100 != 0;
    if !more || pressed != menu_top::name_hash("return") { return; }
    system.cpu.regs[0] = if pc == PAGE_BACK { read_word(system, table + RETURN_ADD) } else { 0 };
}

pub(super) fn open(system: &mut System) {
    let (object, pressed, opt) = (system.cpu.regs[4], system.cpu.regs[0], system.cpu.regs[5] + OPT);
    let opt = read_word(system, opt);
    let Some(submenu) = Submenu::opened_by(pressed).or((pressed == opt).then_some(Submenu::MoreControls)) else { return };
    system.cpu.regs[0] = opt;
    set_submenu(system, object, submenu);
    let Some(mouse) = system.aim_mouse.as_mut() else { return };
    mouse.submenus.last = submenu;
    // the page was drawn before it can be used, so what it has is known
    if mouse.submenus.object == object { mouse.submenus.show(object, submenu); }
}

pub(super) fn hint(system: &mut System) {
    let (name, empty) = (system.cpu.regs[7], system.cpu.regs[1]);
    let hash = read_word(system, name);
    let Some(setting) = system.aim_mouse.as_ref().and_then(|mouse| mouse.submenus.setting(hash)) else { return };
    system.memory.write_bytes(name, &menu_top::name_hash(setting.key).to_le_bytes());
    system.memory.write_bytes(name + 4, &empty.to_le_bytes());
}

/// Before the Controls Screen is drawn, with its generated models
/// (`menu_top::GENERATED_ROWS`' names and where they are): reads once which
/// settings have art, and while the second page is open gives its Rows
/// their settings and art.
pub(in super::super) fn draw(system: &mut System, object: u32, models: &[(String, u32)], more: bool) {
    if system.aim_mouse.as_ref().is_none_or(|mouse| mouse.submenus.object != object) {
        let atlases = atlases(system, models);
        let mut available = 0;
        if let Some(atlases) = atlases {
            for index in 0..SETTINGS.len() {
                let (atlas, band) = cell(index);
                let mut art = [0u8; BAND];
                let at = system.virtual_address(atlases[atlas]) + (band * BAND) as u32;
                if !system.memory.is_readable(at, BAND as u32) { continue; }
                system.memory.read_bytes(at, &mut art);
                if art.iter().any(|&byte| byte != 0) { available |= 1 << index; }
            }
        }
        let buttons = menu_top::GENERATED_ROWS.iter().filter(|row| button(row.body)).all(|row| models.iter().any(|(name, _)| name == row.model));
        log::debug!("Controls {object:#010x}: settings {available:#x}, buttons {buttons}, atlases {atlases:x?}");
        let submenus = &mut system.aim_mouse.as_mut().unwrap().submenus;
        (submenus.object, submenus.available, submenus.buttons) = (object, available, buttons);
        (submenus.shown, submenus.rows) = (None, Vec::new());
    }
    if !more { return; }
    let submenu = submenu_of(system, object);
    system.aim_mouse.as_mut().unwrap().submenus.show(object, submenu);
    dress(system, models);
}

/// whether a generated part is one of page 1's buttons
pub(in super::super) fn button(body: &str) -> bool {
    matches!(body, "hud" | "system")
}

/// each shared atlas' physical address, as the menu's file binds it to the
/// Rows copied with it
fn atlases(system: &mut System, models: &[(String, u32)]) -> Option<[u32; 3]> {
    let mut found = [None; ATLASES.len()];
    for (slot, row) in menu_top::generated_slots().enumerate() {
        let Some(&(_, model)) = models.iter().find(|(name, _)| name == row.model) else { continue };
        let atlas = &mut found[slot % ATLASES.len()];
        if atlas.is_none() { *atlas = menu_top::label_addresses(system, model).first().map(|&(_, file)| file); }
    }
    let [Some(a), Some(b), Some(c)] = found else { return None };
    Some([a, b, c])
}

/// Each Row draws its setting's band: its model samples Autofire's, so the
/// address its material binds moves by the bands between. Only the runtime
/// copy of the material changes; the file's keeps the atlas' own address.
fn dress(system: &mut System, models: &[(String, u32)]) {
    let Some(atlases) = atlases(system, models) else { return };
    let rows = system.aim_mouse.as_ref().unwrap().submenus.rows.clone();
    for (row, index) in menu_top::generated_slots().zip(rows) {
        let Some(&(_, model)) = models.iter().find(|(name, _)| name == row.model) else { continue };
        let (atlas, band) = cell(index);
        let address = atlases[atlas].wrapping_add_signed((band as i32 - ROW_BAND as i32) * BAND as i32) / 8;
        for (command, _) in menu_top::label_addresses(system, model) {
            if read_word(system, command) != address { system.memory.write_bytes(command, &address.to_le_bytes()); }
        }
    }
}

/// In the Controls Screen's update, the calls that redraw the Rows' On and
/// Off for the submenu shown, and those that light what the port's pages
/// start on. As a page finishes sliding in the game queues its first part
/// to outline: Guide Arrow, and More Controls on the way back. A submenu
/// starts on its first Row, and comes back to its own button.
pub(in super::super) fn settle(system: &mut System, object: u32) -> Vec<MenuCall> {
    let (selected, queued) = (read_word(system, object + BUTTONS_OUTLINED), read_word(system, object + QUEUED_PART));
    let waiting = read_word(system, object + CONTROLS_QUEUED) & 0xFF != 0;
    let more = read_word(system, object + CONTROLS_QUEUED + 4) & 0x100 != 0;
    let Some(mouse) = system.aim_mouse.as_mut() else { return Vec::new() };
    let submenus = &mut mouse.submenus;
    let Some((_, submenu)) = submenus.shown.filter(|&(shown, _)| shown == object) else {
        return light(system, object, more, waiting.then_some(queued));
    };
    if !more {
        let opener = mouse.menu_top.controls_page(submenus).opener();
        submenus.shown = None;
        submenus.rows.clear();
        submenus.lights = opener.filter(|_| submenu != Submenu::MoreControls).map(|hash| (false, hash));
        set_submenu(system, object, Submenu::MoreControls);
    } else if std::mem::take(&mut submenus.stale) {
        let hashes: Vec<u32> = submenus.models().filter_map(menu_top::button_hash).collect();
        // else on one of its Rows already, or Try It!: a saved state's, or
        // back from Try It!
        let elsewhere = !hashes.contains(&selected) && selected != menu_top::name_hash("test");
        submenus.lights = mouse.menu_top.controls_page(submenus).first().filter(|_| elsewhere && submenu != Submenu::MoreControls).map(|hash| (true, hash));
        return vec![(CONTROLS_ROWS, [object, object + BUTTONS_OUTLINED, 0])];
    }
    light(system, object, more, waiting.then_some(queued))
}

/// What `settle` lights, in place of the part the game has just queued, or
/// on the way back, where it queues and lights it in one update, just lit.
fn light(system: &mut System, object: u32, more: bool, queued: Option<u32>) -> Vec<MenuCall> {
    let selected = read_word(system, object + BUTTONS_OUTLINED);
    let Some(mouse) = system.aim_mouse.as_mut() else { return Vec::new() };
    let Some((page, hash)) = mouse.submenus.lights else { return Vec::new() };
    let first = menu_top::name_hash(if more { "guide" } else { "opt" });
    let ready = queued == Some(first) || queued.is_none() && selected == first;
    if page == more && queued.is_none() && !ready { return Vec::new(); }
    mouse.submenus.lights = None;
    if page != more || !ready { return Vec::new(); }
    let found = mouse.generated_bodies.iter().find(|&&(known, ..)| known == hash).map(|&(hash, _, name)| Found { hash, name, element: 0, part: 0 });
    found.and_then(|found| outline_controls(system, object, found)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: u32 = (1 << SETTINGS.len()) - 1;

    fn keys(submenu: Submenu, available: u32, buttons: bool) -> Vec<&'static str> {
        listed(submenu, available, buttons).into_iter().map(|index| SETTINGS[index].key).collect()
    }

    #[test]
    fn each_submenu_lists_its_own_settings() {
        assert_eq!(keys(Submenu::MoreControls, ALL, true), ["motion", "flick", "walk", "mousex", "mousey", "sticky", "gyroy"]);
        assert_eq!(keys(Submenu::Hud, ALL, true),
            ["health", "score", "battery", "view", "portraits", "specialorb", "powers", "hearts", "wifi", "autosave", "pcrow"]);
        assert_eq!(keys(Submenu::System, ALL, true), ["dualscreen", "integer", "mute"]);
    }

    #[test]
    fn without_the_buttons_more_controls_has_what_there_is() {
        // a dump without the USA English lettering: Darkshade's and Show FPS
        let available = (0..SETTINGS.len()).filter(|&index| matches!(SETTINGS[index].art, Art::Darkshade(_) | Art::Lettered(Word::ShowFps)))
            .fold(0, |bits, index| bits | 1 << index);
        assert_eq!(keys(Submenu::MoreControls, available, false), ["motion", "health", "score", "battery", "view", "autosave", "pcrow"]);
        assert!(listed(Submenu::MoreControls, ALL, false).len() <= menu_top::generated_slots().count());
    }

    #[test]
    fn every_setting_has_a_cell_of_its_own_clear_of_the_buttons() {
        let cells: Vec<_> = (0..SETTINGS.len()).map(cell).collect();
        for (index, &(atlas, band)) in cells.iter().enumerate() {
            assert!(atlas < ATLASES.len() && band < ATLAS / BAND);
            assert!(atlas == 2 || band != BUTTON_BAND);
            assert!(!cells[..index].contains(&(atlas, band)));
        }
        assert_ne!(button_atlas("hud"), button_atlas("system"));
        assert!(ATLASES.iter().all(|name| name.len() == "MenOptionSousaBt_Lang00000".len()));
    }
}
