//! The battle HUD's display toggles: Health, Score, Battery, View and
//! Autosave Display, each a setting of the port's and a generated More
//! Controls Row (`RowSettings`). Credit: Darkshade's KIU v355 handoff
//! (`visibility_options_v264.S`, used with his permission) hides each one
//! at these same places. Each is visual only: nothing here stops the
//! game's updates, its saving or its score, only a draw.
//!
//! - A draw function's entry: hidden, it returns at once, as his gate does.
//!   Health (and, in Together, the local player's name drawn with it),
//!   the score, and the Change View prompt. His gate on `0x009E9B94` for
//!   the score's text is left out: that is the large top-screen message
//!   line, the Upper subtitles' draw, which is never called for the score
//!   in a battle, and gating it hid the subtitles with the score.
//! - The console status pass (0x00724xxx): the battery's draw from
//!   `BATTERY`, its `ldr r0, [r6, #0x378]`, to `BATTERY_END`, which the
//!   `beq` before it takes with no battery; the autosave indicator at
//!   `AUTOSAVE`, a `tst r0, #1` and a `beq AUTOSAVE_SKIPPED` taken with no
//!   save in progress, which hidden is taken anyway. Saving goes on.
//!
//! And three of the port's own, the bottom screen's battle UI, each gated
//! the same way at its draw function's entry. The mirrored layout checks
//! the same settings before replaying those calls:
//! the speakers' portraits (`DRAW_PORTRAITS`, from 0x00A182E0 and the
//! port's top-screen portraits), the Special Attack orb (from 0x00A18430)
//! and the Powers list (from 0x00A17FF4, 0x00A18060 and 0x00A18400).
//! None of the three returns a value its callers read.
//!
//! And the hearts box beside the chapter title (the intensity, the
//! chapter's hearts and the hearts held): the strip's draw (0x00A191DC,
//! from 0x00A181CC) flushes the chapter title first and comes to `HEARTS`
//! after it, then draws only the box up to its epilogue, `HEARTS_END`,
//! where hidden it goes at once. The title stays; the port's top-screen
//! copy replays the same call only while the native Battle HUD is visible.
use super::*;

pub(super) const HEALTH: u32 = 0x009F_438C;
/// Together's health, with the local player's name
pub(super) const TOGETHER_HEALTH: u32 = 0x009F_60F8;
pub(super) const SCORE: u32 = 0x009F_0038;
pub(super) const VIEW_PROMPT: u32 = 0x009F_2328;
pub(super) const BATTERY: u32 = 0x0072_4DD8;
const BATTERY_END: u32 = 0x0072_4E8C;
/// Wi-Fi connection icon in the status pass (0x00724AE0), hidden globally
/// across lobbies, transitions and Together when off (Darkshade v379).
pub(super) const WIFI: u32 = 0x0072_4C80;
const WIFI_END: u32 = 0x0072_4DCC;
pub(super) const AUTOSAVE: u32 = 0x0072_4BE4;
const AUTOSAVE_SKIPPED: u32 = 0x0072_4C5C;
/// the Special Attack orb: r0 the bottom UI, r1 the 2D context
pub(super) const SPECIAL_ORB: u32 = 0x00A1_3304;
/// the Powers list: r0 the bottom UI, r1 the 2D context
pub(super) const POWERS: u32 = 0x00A1_00B0;
/// The chapter title and hearts draw, and the start of the hearts box
/// after the title has already flushed.
const DRAW_CHAPTER_STRIP: u32 = 0x00A1_91DC;
pub(super) const HEARTS: u32 = 0x00A1_92E4;
const HEARTS_END: u32 = 0x00A1_994C;

/// the places, for `PLACES`
pub(super) const PLACES: [u32; 11] = [
    HEALTH, TOGETHER_HEALTH, SCORE, VIEW_PROMPT, BATTERY, WIFI, AUTOSAVE, DRAW_PORTRAITS, SPECIAL_ORB, POWERS, HEARTS,
];

/// intra-function resume targets that hidden elements jump to
pub(super) const TARGETS: [u32; 4] = [BATTERY_END, WIFI_END, AUTOSAVE_SKIPPED, HEARTS_END];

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
        SCORE => (settings.score, Hidden::Return),
        VIEW_PROMPT => (settings.view, Hidden::Return),
        BATTERY => (settings.battery, Hidden::Skip(BATTERY_END)),
        WIFI => (settings.wifi, Hidden::Skip(WIFI_END)),
        AUTOSAVE => (settings.autosave, Hidden::Skip(AUTOSAVE_SKIPPED)),
        DRAW_PORTRAITS => (settings.portraits, Hidden::Return),
        SPECIAL_ORB => (settings.special_orb, Hidden::Return),
        POWERS => (settings.powers, Hidden::Return),
        HEARTS => (settings.hearts, Hidden::Skip(HEARTS_END)),
        _ => return None,
    };
    (!shown).then_some(hidden)
}

/// The native top pass omits the normal HUD for scripted displays and
/// tests the score and health flags before drawing either. Remove Display
/// has its own pause flags, independent of the individual HUD toggles.
fn native_battle_hud_visible(system: &mut System, context: u32) -> bool {
    const DISPLAY_FLAGS: u32 = 0x31B8;
    const HUD_FLAGS: u32 = 0x31BC;
    const HEALTH_OR_SCORE: u32 = 0x3;
    const ACTIVE_DISPLAY: u32 = 0x1;
    const SCRIPTED_DISPLAY: u32 = 0x10100;
    const PAUSE_FLAGS: u32 = 0x243C;
    const PAUSE_OR_HIDDEN: u32 = 0x801;
    const HIDDEN_WHILE_PAUSED: u32 = 0x4000_0000;
    const HIDDEN_IN_PLAY: u32 = 0x800;

    let display = read_word(system, context + DISPLAY_FLAGS);
    let hud = read_word(system, context + HUD_FLAGS);
    let pause = read_word(system, context + PAUSE_FLAGS);
    let hidden = if pause & PAUSE_OR_HIDDEN != 0 { HIDDEN_WHILE_PAUSED } else { HIDDEN_IN_PLAY };
    display & (ACTIVE_DISPLAY | SCRIPTED_DISPLAY) == ACTIVE_DISPLAY
        && hud & HEALTH_OR_SCORE != 0
        && pause & hidden == 0
}

/// The top HUD's corner a mirrored element sits in, whose native element it
/// fades with: the health bar's on the left, the score's on the right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HudCorner {
    Health,
    Score,
}

/// in the 2D context, bit 0 set where Together's HUD is drawn
pub(super) const VERSUS_HUD: u32 = 0x218C;

/// How opaque the game draws the native HUD element of a corner now, 0 to 1,
/// for the mirrored elements beside it.
///
/// The game keeps a region for each (0x00A321A0): while the player or the
/// object they target is behind it on screen, the region's level falls from
/// 1 to 0 in 0.3 seconds, and it rises again as fast. Both draws take
/// 0.2 + 0.8 of the level as their alpha. The health bar's also has its own
/// appearing and disappearing, and it goes as the game pauses, which the
/// score does not (0x009F438C, 0x009F0038, 0x00A018AC).
///
/// In Crisis the bar shatters (0x005DB070) and its alpha stays 0, but the
/// wing beside it is left, and the Powers can still be used: the corner is
/// gone only when the wing is too (0x0058D550).
pub(super) fn native_alpha(system: &mut System, context: u32, corner: HudCorner) -> f32 {
    const HEALTH_FLAGS: u32 = 0x138;
    /// the bar is not drawn at all, as in the Practice Range
    const NO_HEALTH_BAR: u32 = 0x1004;
    /// the wing is in place, with the bar or without it
    const WING: u32 = 0x20000;
    const HEALTH_ALPHA: u32 = 0x150;
    const HEALTH_LEVEL: u32 = 0x8C8;
    const SCORE_LEVEL: u32 = 0x918;

    let level = |system: &mut System, at: u32| {
        let level = f32::from_bits(read_word(system, context + at));
        if level.is_finite() { level.clamp(0.0, 1.0) } else { 1.0 }
    };
    // Together's own HUD has neither region nor this health bar.
    if read_word(system, context + VERSUS_HUD) & 1 != 0 {
        return 1.0;
    }
    if !native_battle_hud_visible(system, context) {
        return 0.0;
    }
    match corner {
        HudCorner::Score => 0.2 + 0.8 * level(system, SCORE_LEVEL),
        HudCorner::Health => {
            let behind = 0.2 + 0.8 * level(system, HEALTH_LEVEL);
            let bar = if read_word(system, context + HEALTH_FLAGS) & (NO_HEALTH_BAR | WING) != 0 { 1.0 } else { level(system, HEALTH_ALPHA) };
            behind * bar * (1.0 - pause_level(system, context))
        }
    }
}

/// How far the game is into its pause, 0 to 1, as 0x00A018AC has it: the
/// health bar is drawn at one less it.
fn pause_level(system: &mut System, context: u32) -> f32 {
    const PAUSE: u32 = 0x243C;
    const OPENING: u32 = 1;
    const CLOSING: u32 = 4;
    const CLOSED: u32 = 8;
    if read_word(system, context + PAUSE) & 5 != 1 {
        return 0.0;
    }
    let state = read_word(system, context + PAUSE + 4);
    let seconds = f32::from_bits(read_word(system, context + PAUSE + 8));
    let level = match state {
        OPENING => seconds * 6.0,
        CLOSING => 1.0 - seconds * 6.0,
        CLOSED => 0.0,
        _ => 1.0,
    };
    if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 }
}

/// Multiplies the alpha of every vertex, the top byte of its colour at +0xC,
/// keeping the element's own.
pub(super) fn fade(quads: &mut [u8], alpha: f32) {
    if alpha >= 1.0 {
        return;
    }
    for vertex in quads.chunks_exact_mut(0x18) {
        vertex[0xF] = (f32::from(vertex[0xF]) * alpha.max(0.0)) as u8;
    }
}

/// The replay redirects the current instruction to the draw's entry, so
/// the next instruction the hook dispatcher sees is already past it.
pub(super) fn replay_visible(system: &mut System, call: Recorded) -> bool {
    let Some(mouse) = system.aim_mouse.as_ref() else { return false };
    if call.target == DRAW_CHAPTER_STRIP {
        return hidden(&mouse.row_settings, HEARTS).is_none()
            && native_battle_hud_visible(system, call.regs[1]);
    }
    hidden(&mouse.row_settings, call.target).is_none()
}

pub(super) fn apply(system: &mut System, pc: u32) {
    let Some(mouse) = system.aim_mouse.as_ref() else { return };
    let mut hidden = hidden(&mouse.row_settings, pc);
    if pc == HEARTS && hidden.is_none() && !native_battle_hud_visible(system, system.cpu.regs[4]) {
        hidden = Some(Hidden::Skip(HEARTS_END));
    }
    let Some(hidden) = hidden else { return };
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
    fn the_mirrored_hud_obeys_its_toggles_and_the_native_hearts_visibility() {
        use crate::memory::{MemoryState, Permission};

        let mut system = System::new(crate::Config::default());
        let context = 0x1400_0000u32;
        system.memory.map(context, 0x2000_0000, 0x4000, Permission::RW, MemoryState::Private);
        system.aim_mouse = Some(AimMouse {
            row_settings: RowSettings { health: false, score: false, special_orb: false, powers: false, ..RowSettings::default() },
            ..AimMouse::default()
        });
        let call = |target| Recorded { target, regs: [0, context, 0, 0], floats: [0; 8], matrices: None };
        let hearts = call(DRAW_CHAPTER_STRIP);
        system.cpu.regs[4] = context;

        for (display, hud, pause, visible) in [
            (1u32, 3u32, 0u32, true),
            (1, 2, 0, true),
            (1, 0, 0, false),
            (0x101, 3, 0, false),
            (0x10001, 3, 0, false),
            (1, 3, 0x800, true),
            (1, 3, 0x4000_0800, false),
            (1, 3, 0x4000_0103, false),
            (1, 3, 0x103, true),
        ] {
            system.memory.write_bytes(context + 0x31B8, &display.to_le_bytes());
            system.memory.write_bytes(context + 0x31BC, &hud.to_le_bytes());
            system.memory.write_bytes(context + 0x243C, &pause.to_le_bytes());
            assert_eq!(replay_visible(&mut system, hearts), visible, "display={display:#x}, hud={hud:#x}, pause={pause:#x}");

            system.cpu.regs[15] = HEARTS;
            apply(&mut system, HEARTS);
            assert_eq!(system.cpu.regs[15], if visible { HEARTS } else { HEARTS_END });
        }

        assert!(!replay_visible(&mut system, call(SPECIAL_ORB)));
        assert!(!replay_visible(&mut system, call(POWERS)));
        system.aim_mouse.as_mut().unwrap().row_settings.hearts = false;
        assert!(!replay_visible(&mut system, hearts));
    }

    #[test]
    fn the_mirrored_hud_fades_as_the_native_element_in_its_corner() {
        use crate::memory::{MemoryState, Permission};
        let mut system = System::new(crate::Config::default());
        let context = 0x1400_0000u32;
        system.memory.map(context, 0x2000_0000, 0x4000, Permission::RW, MemoryState::Private);
        fn put(system: &mut System, at: u32, value: u32) {
            system.memory.write_bytes(0x1400_0000 + at, &value.to_le_bytes());
        }
        let one = 1.0f32.to_bits();
        for (at, value) in [(0x31B8, 1), (0x31BC, 3), (0x138, 0x38000), (0x150, one), (0x8C8, one), (0x918, one)] {
            put(&mut system, at, value);
        }
        let mut check = |changes: &[(u32, u32)], health: f32, score: f32| {
            let was: Vec<u32> = changes.iter().map(|&(at, _)| read_word(&mut system, context + at)).collect();
            for &(at, value) in changes { put(&mut system, at, value); }
            let now = [HudCorner::Health, HudCorner::Score].map(|corner| native_alpha(&mut system, context, corner));
            assert!((now[0] - health).abs() < 0.001 && (now[1] - score).abs() < 0.001, "{changes:x?}: {now:?}");
            for (&(at, _), value) in changes.iter().zip(was) { put(&mut system, at, value); }
        };
        check(&[], 1.0, 1.0);
        // someone behind one corner fades that one alone, to a fifth
        check(&[(0x8C8, 0)], 0.2, 1.0);
        check(&[(0x918, 0)], 1.0, 0.2);
        check(&[(0x8C8, 0.5f32.to_bits())], 0.6, 1.0);
        // pausing takes the health bar's corner, not the score's
        check(&[(0x243C, 1), (0x2440, 1), (0x2444, 0.05f32.to_bits())], 0.7, 1.0);
        check(&[(0x243C, 1), (0x2440, 2), (0x2444, one)], 0.0, 1.0);
        check(&[(0x243C, 1), (0x2440, 4), (0x2444, 0.05f32.to_bits())], 0.3, 1.0);
        check(&[(0x243C, 1), (0x2440, 8)], 1.0, 1.0);
        // the bar's own alpha counts only as the whole corner comes and goes
        check(&[(0x150, 0.5f32.to_bits()), (0x138, 0x8100)], 0.5, 1.0);
        check(&[(0x150, 0), (0x138, 0x8600)], 0.0, 1.0);
        check(&[(0x150, 0), (0x138, 0x1000)], 1.0, 1.0);
        // Crisis: the bar shatters and stays gone, the wing is left
        check(&[(0x150, 0.5f32.to_bits()), (0x138, 0x28240)], 1.0, 1.0);
        check(&[(0x150, 0), (0x138, 0x28040)], 1.0, 1.0);
        check(&[(0x150, 0), (0x138, 0x28040), (0x8C8, 0)], 0.2, 1.0);
        // a cutscene hides both; Together's HUD is another one
        check(&[(0x31BC, 0)], 0.0, 0.0);
        check(&[(0x218C, 1), (0x150, 0), (0x8C8, 0)], 1.0, 1.0);
    }

    #[test]
    fn a_fade_scales_each_vertex_alpha_and_nothing_else() {
        let mut quads: Vec<u8> = (0..0x60).collect();
        for vertex in quads.chunks_exact_mut(0x18) { vertex[0xF] = 200; }
        let was = quads.clone();
        fade(&mut quads, 1.0);
        assert_eq!(quads, was);
        fade(&mut quads, 0.5);
        for (at, (now, was)) in quads.iter().zip(&was).enumerate() {
            assert_eq!(*now, if at % 0x18 == 0xF { 100 } else { *was });
        }
    }

    #[test]
    fn each_toggle_hides_its_own_draws() {
        let shown = RowSettings::default();
        assert!(PLACES.iter().all(|&pc| pc == BATTERY || hidden(&shown, pc).is_none()), "shown as the game draws them");
        assert_eq!(hidden(&shown, BATTERY), Some(Hidden::Skip(BATTERY_END)), "the port has hidden the battery");
        let none = RowSettings { health: false, score: false, battery: false, wifi: false, view: false, autosave: false, ..shown };
        assert_eq!(hidden(&none, HEALTH), Some(Hidden::Return));
        assert_eq!(hidden(&none, TOGETHER_HEALTH), Some(Hidden::Return));
        assert_eq!(hidden(&none, SCORE), Some(Hidden::Return));
        assert_eq!(hidden(&none, VIEW_PROMPT), Some(Hidden::Return));
        assert_eq!(hidden(&none, WIFI), Some(Hidden::Skip(WIFI_END)));
        assert_eq!(hidden(&none, AUTOSAVE), Some(Hidden::Skip(AUTOSAVE_SKIPPED)));
        let health_only = RowSettings { health: false, ..shown };
        assert_eq!(PLACES.iter().filter(|&&pc| hidden(&health_only, pc).is_some()).count(), 3);
        let bottom = RowSettings { portraits: false, special_orb: false, powers: false, ..shown };
        for pc in [DRAW_PORTRAITS, SPECIAL_ORB, POWERS] {
            assert_eq!(hidden(&bottom, pc), Some(Hidden::Return));
            assert_eq!(hidden(&shown, pc), None);
        }
        assert_eq!(hidden(&RowSettings { special_orb: false, ..shown }, POWERS), None);
        assert_eq!(hidden(&shown, HEARTS), None);
        let hearts = RowSettings { hearts: false, ..shown };
        assert_eq!(hidden(&hearts, HEARTS), Some(Hidden::Skip(HEARTS_END)));
        assert_eq!(PLACES.iter().filter(|&&pc| hidden(&hearts, pc).is_some()).count(), 2, "the hearts box and the battery");
    }
}
