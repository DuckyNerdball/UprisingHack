//! What a generated Row (`menu_top::GENERATED_ROWS`) does: the game's
//! Controls code knows its four On/Off Rows by inline hashes, so a copied
//! Row toggles and shows a value of the port's instead.
//!
//! - Setup (0x0024235C) walks the menu's bodies, the body's descriptor in
//!   r4 (+0x18 its hash) and the body in `[r9]`, at `BODY_FOUND`: the copy's
//!   body is kept from there.
//! - Toggle (`TOGGLE`, 0x00318C74(object, name record)) sets a Row by
//!   `object+0x108`: 0 On, 1 Off, else unchanged. For the copy it sets the
//!   port's value and goes on to the redraw.
//! - Redraw (0x00318DD0(object, outlined record)) shows each Row's On/Off
//!   nodes through 0x0030296C(object+0x34, body, node name, shown); at
//!   `REDRAWN`, before it outlines, the copy's four nodes are set the same
//!   way, one call each, coming back to `REDRAWN` between them.
use super::*;

pub(super) const BODY_FOUND: u32 = 0x0024_28F8;
pub(super) const TOGGLE: u32 = 0x0031_8C74;
pub(super) const REDRAWN: u32 = 0x0031_9068;
const REDRAW: u32 = 0x0031_8DD0;
const SHOW_NODE: u32 = 0x0030_296C;
const ROWS_DIRECTION: u32 = 0x108;
/// the node names the redraw passes, in the game's code
const MN_G_ON: u32 = 0x0031_907C;
const MN_G_OFF: u32 = 0x0031_9084;
const MN_R_ON: u32 = 0x0031_9090;
const MN_R_OFF: u32 = 0x0031_9098;

/// the port's settings a generated Row shows, and whether the game changed
/// them since the frontend last looked
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowSettings {
    pub show_fps: bool,
}

/// a generated Row's value in the port's settings, by its body's name
fn value(settings: &RowSettings, body: &str) -> Option<bool> {
    match body {
        "pcrow" => Some(settings.show_fps),
        _ => None,
    }
}

fn set_value(settings: &mut RowSettings, body: &str, on: bool) {
    if body == "pcrow" { settings.show_fps = on; }
}

/// the four nodes' shown flags, as the redraw sets a native Row's: the
/// green pair shows the value, the red pair the outlined one
fn nodes(on: bool, outlined: bool) -> [(u32, bool); 4] {
    [(MN_R_ON, !(outlined && on)), (MN_R_OFF, !(outlined && !on)), (MN_G_ON, !on), (MN_G_OFF, on)]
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
            let Some(mouse) = system.aim_mouse.as_mut() else { return };
            mouse.generated_bodies.retain(|&(known, _)| known != hash);
            mouse.generated_bodies.push((hash, body));
        }
        TOGGLE => {
            let (object, record) = (system.cpu.regs[0], system.cpu.regs[1]);
            let Some(row) = generated(read_word(system, record)) else { return };
            let on = match read_word(system, object + ROWS_DIRECTION) { 0 => true, 1 => false, _ => return redraw(system) };
            let Some(mouse) = system.aim_mouse.as_mut() else { return };
            if value(&mouse.row_settings, row.body) != Some(on) {
                set_value(&mut mouse.row_settings, row.body, on);
                mouse.row_settings_changed = true;
            }
            redraw(system);
        }
        REDRAWN => redrawn(system),
        _ => {}
    }
}

/// goes on to the redraw, which returns where the toggle would have
fn redraw(system: &mut System) {
    system.cpu.regs[15] = region::game(system, REDRAW);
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
    let calls: Vec<(u32, u32, bool)> = mouse.generated_bodies.iter().filter_map(|&(hash, body)| {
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
}
