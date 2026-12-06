//! The battle HUD's display toggles: Health, Score, Battery, View and
//! Autosave Display, each a setting of the port's and a generated More
//! Controls Row (`RowSettings`). Credit: Darkshade's KIU v355 handoff
//! (`visibility_options_v264.S`, used with his permission) hides each one
//! at these same places. Each is visual only: nothing here stops the
//! game's updates, its saving or its score, only a draw.
//!
//! - A draw function's entry: hidden, it returns at once, as his gate does.
//!   Health (and, in Together, the local player's name drawn with it),
//!   the score's digits and its label, and the Change View prompt.
//! - The console status pass (0x00724xxx): the battery's draw from
//!   `BATTERY`, its `ldr r0, [r6, #0x378]`, to `BATTERY_END`, which the
//!   `beq` before it takes with no battery; the autosave indicator at
//!   `AUTOSAVE`, a `tst r0, #1` and a `beq AUTOSAVE_SKIPPED` taken with no
//!   save in progress, which hidden is taken anyway. Saving goes on.
use super::*;

pub(super) const HEALTH: u32 = 0x009F_438C;
/// Together's health, with the local player's name
pub(super) const TOGETHER_HEALTH: u32 = 0x009F_60F8;
pub(super) const SCORE: u32 = 0x009F_0038;
pub(super) const SCORE_TEXT: u32 = 0x009E_9B94;
pub(super) const VIEW_PROMPT: u32 = 0x009F_2328;
pub(super) const BATTERY: u32 = 0x0072_4DD8;
const BATTERY_END: u32 = 0x0072_4E8C;
pub(super) const AUTOSAVE: u32 = 0x0072_4BE4;
const AUTOSAVE_SKIPPED: u32 = 0x0072_4C5C;

/// the places, for `PLACES`
pub(super) const PLACES: [u32; 7] = [HEALTH, TOGETHER_HEALTH, SCORE, SCORE_TEXT, VIEW_PROMPT, BATTERY, AUTOSAVE];

/// what a hidden element's place does instead: return from the draw, or
/// go on at the address given
#[derive(Debug, PartialEq, Eq)]
enum Hidden {
    Return,
    Skip(u32),
}

/// the element drawn at `pc`, if it is hidden in `settings`, and how
fn hidden(settings: &RowSettings, pc: u32) -> Option<Hidden> {
    let (shown, hidden) = match pc {
        HEALTH | TOGETHER_HEALTH => (settings.health, Hidden::Return),
        SCORE | SCORE_TEXT => (settings.score, Hidden::Return),
        VIEW_PROMPT => (settings.view, Hidden::Return),
        BATTERY => (settings.battery, Hidden::Skip(BATTERY_END)),
        AUTOSAVE => (settings.autosave, Hidden::Skip(AUTOSAVE_SKIPPED)),
        _ => return None,
    };
    (!shown).then_some(hidden)
}

pub(super) fn apply(system: &mut System, pc: u32) {
    let Some(mouse) = system.aim_mouse.as_ref() else { return };
    let Some(hidden) = hidden(&mouse.row_settings, pc) else { return };
    match hidden {
        Hidden::Return => {
            let cpu = &mut system.cpu;
            let back = cpu.regs[14];
            cpu.cpsr.thumb = back & 1 != 0;
            cpu.regs[15] = back & !1;
        }
        Hidden::Skip(to) => system.cpu.regs[15] = region::game(system, to),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_toggle_hides_its_own_draws() {
        let shown = RowSettings::default();
        assert!(PLACES.iter().all(|&pc| pc == BATTERY || hidden(&shown, pc).is_none()), "shown as the game draws them");
        assert_eq!(hidden(&shown, BATTERY), Some(Hidden::Skip(BATTERY_END)), "the port has hidden the battery");
        let none = RowSettings { health: false, score: false, battery: false, view: false, autosave: false, ..shown };
        assert_eq!(hidden(&none, HEALTH), Some(Hidden::Return));
        assert_eq!(hidden(&none, TOGETHER_HEALTH), Some(Hidden::Return));
        assert_eq!(hidden(&none, SCORE_TEXT), Some(Hidden::Return));
        assert_eq!(hidden(&none, VIEW_PROMPT), Some(Hidden::Return));
        assert_eq!(hidden(&none, AUTOSAVE), Some(Hidden::Skip(AUTOSAVE_SKIPPED)));
        let health_only = RowSettings { health: false, ..shown };
        assert_eq!(PLACES.iter().filter(|&&pc| hidden(&health_only, pc).is_some()).count(), 3);
    }
}
