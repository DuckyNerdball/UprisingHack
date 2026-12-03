//! High Refresh Mode by a variable step (research prototype).
//!
//! The game moves each update by a constant: the update pacing (`0x00828E34`)
//! counts the vblanks since the last present and runs that many updates
//! over two (one each, under the 60 FPS patch), and each update loads the
//! frames it covers from the literal at `0x00828E30` (2.0, or 1.0 patched)
//! into the frame-count singleton's base, `[8]` at +0x20 (`0x00828E14`).
//! Its four time channels and actors' `dt = frames / 60` follow from that
//! (docs/research/uncapped-frame-rate.md).
//!
//! With the frontend's vblanks coming once a host refresh, of whatever
//! length, this runs one update a present and gives it the guest time since
//! the last vblank an update was given, in console frames, so the game moves
//! by the time that really passed. It needs the 60 FPS patch, which
//! presents on every vblank: turning the variable step on writes the
//! patch's words itself, so the 60 FPS Mod isn't needed. A build of the
//! game they don't match is left alone, and the variable step stays off so
//! the game keeps the console's timing (docs/adr/0016).

use super::{read_fixed, read_word, region, System};
use crate::CYCLES_PER_FRAME;

/// in the update pacing, `cmp r6,#1` right after it worked out the updates
/// to run, `r6 = leftover + vblanks` under the 60 FPS patch.
pub(crate) const UPDATES: u32 = 0x0082_8E90;
/// in an update, `vstr s0,[r0,#0x20]`: the frames it covers into the
/// frame-count singleton's base.
pub(crate) const STEP: u32 = 0x0082_8E14;
/// after the updates, `bl 0x00A31530` with s0 the seconds since the last
/// present: the vblanks it covered (the vsync manager's +0xB0, plus any
/// carried) times 1/60. The battle's subtitles (the narration line's timer,
/// `0x007472BC`, at its +0x34) and whatever else that call runs go by it,
/// so with a vblank a host refresh they ran at the host's rate.
pub(crate) const SECONDS: u32 = 0x0082_905C;
/// the literal the step is loaded from, 1.0 with the 60 FPS patch.
const STEP_FRAMES: u32 = 0x0082_8E30;
const PATCHED_STEP: f32 = 1.0;
/// the step's bounds in console frames. Under a quarter, at past 240 a
/// second, the game is untested; past two, under 30 a second, an update
/// covers more than the game ever stepped and it slows down instead, as it
/// would on the console.
const SHORTEST: f32 = 0.25;
const LONGEST: f32 = 2.0;

/// the 60 FPS patch, `kiu/scripts/make_60fps_ips.py`'s words (see it for
/// what each does): address, the game's word, the patch's.
const SIXTY_FPS: [(u32, u32, u32); 6] = [
    (0x0048_A7E4, 0xE3A0_001E, 0xE3A0_003C),
    (0x0048_A7EC, 0xE3A0_0002, 0xE3A0_0001),
    (0x0091_041C, 0xE202_2001, 0xE3A0_2000),
    (0x0082_8E8C, 0xE081_60A0, 0xE081_6000),
    (STEP_FRAMES, 0x4000_0000, 0x3F80_0000),
    (0x0057_A98C, 0xE1D8_0FA0, 0xE1B0_0008),
];

/// what the game's code holds of the 60 FPS patch
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sixty {
    /// all the game's own words
    Original,
    /// all the patch's, from the 60 FPS Mod or written here
    Patched,
    /// anything else: another build, or another mod's code
    Other,
}

fn sixty(system: &mut System) -> Sixty {
    let words: Vec<u32> = SIXTY_FPS.iter().map(|&(at, _, _)| read_fixed(system, at)).collect();
    if SIXTY_FPS.iter().zip(&words).all(|(&(_, original, _), &word)| word == original) {
        Sixty::Original
    } else if SIXTY_FPS.iter().zip(&words).all(|(&(_, _, patched), &word)| word == patched) {
        Sixty::Patched
    } else {
        Sixty::Other
    }
}

/// the vsync manager, where it is kept, and its frame rate and swap
/// interval, which 0x0048A794 sets once at boot from the patch's first two
/// words: a state saved at 30 FPS keeps the game's 30 and 2.
const VSYNC_MANAGER: u32 = 0x00D6_3824;
const RATE: u32 = 0x50;
const INTERVAL: u32 = 0x54;
const GAME_PACING: (u32, u32) = (30, 2);
const PATCH_PACING: (u32, u32) = (60, 1);

/// sets the vsync manager's frame rate and swap interval from one pacing to
/// the other, where it is made and holds `from`; anything else stays.
fn set_pacing(system: &mut System, from: (u32, u32), to: (u32, u32)) -> bool {
    let manager = read_fixed(system, VSYNC_MANAGER);
    if manager == 0 || (read_word(system, manager + RATE), read_word(system, manager + INTERVAL)) != from {
        return false;
    }
    system.memory.write_bytes(manager + RATE, &to.0.to_le_bytes());
    system.memory.write_bytes(manager + INTERVAL, &to.1.to_le_bytes());
    true
}

/// readies the game for the variable step: the 60 FPS patch's words, written
/// where the game holds its own, and the vsync manager at 60 FPS, for a game
/// already running or a state saved at 30 FPS. Some(whether it wrote the
/// words) when the game holds the patch now; None for a build they don't
/// match, which is left as it is.
pub(crate) fn engage(system: &mut System) -> Option<bool> {
    let wrote = match sixty(system) {
        Sixty::Original => write_sixty_fps(system),
        Sixty::Patched => false,
        Sixty::Other => return None,
    };
    if set_pacing(system, GAME_PACING, PATCH_PACING) {
        log::info!("the vsync manager was at 30 FPS, set it to the 60 FPS patch's");
    }
    Some(wrote)
}

/// writes the patch's words into the game's own and has the interpreter run
/// the functions they are in, whose recompiled code is the game's. true if
/// it wrote them; a game already patched, or not the build they are for, is
/// left as it is.
pub(crate) fn write_sixty_fps(system: &mut System) -> bool {
    if sixty(system) != Sixty::Original {
        return false;
    }
    for &(at, _, patched) in &SIXTY_FPS {
        let at = region::game(system, at);
        system.memory.write32_privileged(at, patched);
        if let Some(library) = system.recompiled.as_mut() {
            library.interpret_at(at);
        }
    }
    true
}

/// puts back the game's words where they are still the patch's, and the
/// vsync manager's 30 FPS
pub(crate) fn unwrite_sixty_fps(system: &mut System) {
    if sixty(system) == Sixty::Patched {
        for &(at, original, _) in &SIXTY_FPS {
            let at = region::game(system, at);
            system.memory.write32_privileged(at, original);
        }
        set_pacing(system, PATCH_PACING, GAME_PACING);
    }
}

/// the variable step's state, on the System while it is on.
#[derive(Debug, Default, Clone)]
pub struct VariableStep {
    /// the vblank the last update's step ran up to, the end of the frame it ran in, none until the first
    /// update or after a state loads
    pub(crate) used: Option<u64>,
    /// the step the coming update covers, in console frames
    pub(crate) step: f32,
    /// the vblank the seconds after the last present ran up to
    pub(crate) seconds_used: Option<u64>,
    /// whether it wrote the 60 FPS patch's words, to put back when it goes off
    pub(crate) wrote_sixty_fps: bool,
}

fn patched(system: &mut System) -> bool {
    f32::from_bits(read_fixed(system, STEP_FRAMES)) == PATCHED_STEP
}

/// the console frames the guest time from `used` to `vblank` covers,
/// bounded.
pub(crate) fn frames_between(used: Option<u64>, vblank: u64) -> f32 {
    match used {
        Some(used) if vblank > used => ((vblank - used) as f64 / CYCLES_PER_FRAME as f64) as f32,
        _ => 1.0,
    }
    .clamp(SHORTEST, LONGEST)
}

/// the console frames from `used` to `vblank` the seconds after a present
/// cover: the time itself, short or long, as the game's own vblank count
/// would have it, up to a few frames after a pause.
pub(crate) fn frames_since(used: Option<u64>, vblank: u64) -> f32 {
    match used {
        Some(used) if vblank >= used => (((vblank - used) as f64 / CYCLES_PER_FRAME as f64) as f32).min(8.0),
        _ => 1.0,
    }
}

/// the vblank the frame running now ends at, which shows what it draws
fn shown_at(system: &System) -> u64 {
    system.next_frame_boundary.max(system.vblank_cycle)
}

/// the hooks on their own, for a System without the mouse's
pub(crate) fn apply(system: &mut System, pc: u32) {
    match region::usa(system, pc) {
        UPDATES => count_updates(system),
        STEP => set_step(system),
        SECONDS => set_seconds(system),
        _ => {}
    }
}

/// at UPDATES: one update a present, covering the time since the last.
pub(super) fn count_updates(system: &mut System) {
    if system.variable_step.is_none() || !patched(system) {
        return;
    }
    // up to the vblank that ends this frame, the one the picture the update draws is shown at: up to the one that
    // began it, the step was a refresh late, and motion juddered whenever refreshes changed length
    let vblank = shown_at(system);
    let Some(state) = &mut system.variable_step else { return };
    state.step = frames_between(state.used, vblank);
    state.used = Some(vblank);
    system.cpu.regs[6] = 1;
}

/// at STEP: the update's frames are the measured step.
pub(super) fn set_step(system: &mut System) {
    let Some(step) = system.variable_step.as_ref().map(|state| state.step) else { return };
    if step > 0.0 && patched(system) {
        system.cpu.vfp.regs[0] = step.to_bits();
    }
}

/// at SECONDS: the seconds since the last present are the guest time
/// between them, not a sixtieth for each host refresh.
pub(super) fn set_seconds(system: &mut System) {
    if system.variable_step.is_none() || !patched(system) {
        return;
    }
    let vblank = shown_at(system);
    let Some(state) = &mut system.variable_step else { return };
    let frames = frames_since(state.seconds_used, vblank);
    state.seconds_used = Some(vblank);
    system.cpu.vfp.regs[0] = (frames / 60.0).to_bits();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{MemoryState, Permission};

    /// a System with the game's words where the patch goes, as read-only code
    fn game(words: impl Fn(&(u32, u32, u32)) -> u32) -> System {
        let mut system = System::new(crate::Config::default());
        for (index, page) in [0x0048_A000, 0x0057_A000, 0x0082_8000, 0x0091_0000].into_iter().enumerate() {
            system.memory.map(page, 0x2000_0000 + index as u32 * 0x1000, 0x1000, Permission::RW, MemoryState::Private);
        }
        for word in &SIXTY_FPS {
            system.memory.write_bytes(word.0, &words(word).to_le_bytes());
        }
        system
    }

    #[test]
    fn turning_it_on_writes_the_60_fps_patch_and_off_puts_the_game_back() {
        let mut system = game(|&(_, original, _)| original);
        system.set_variable_step(true);
        assert_eq!(sixty(&mut system), Sixty::Patched);
        assert!(patched(&mut system));
        system.set_variable_step(false);
        assert_eq!(sixty(&mut system), Sixty::Original);
    }

    #[test]
    fn the_60_fps_mod_stays_when_it_goes_off() {
        let mut system = game(|&(_, _, patched)| patched);
        system.set_variable_step(true);
        system.set_variable_step(false);
        assert_eq!(sixty(&mut system), Sixty::Patched);
    }

    #[test]
    fn another_build_is_left_alone_at_the_consoles_pace() {
        let mut system = game(|&(at, original, _)| if at == STEP_FRAMES { 0 } else { original });
        system.set_next_frame_cycles(CYCLES_PER_FRAME / 2);
        system.set_variable_step(true);
        assert_eq!(sixty(&mut system), Sixty::Other);
        assert!(!patched(&mut system));
        assert!(!system.variable_step(), "the game's own timing stays");
        assert_eq!(system.cycles_per_frame(), CYCLES_PER_FRAME);
    }

    /// the vsync manager at 0x00F2E918, as boot or a saved state left it
    fn with_manager(system: &mut System, pacing: (u32, u32)) -> u32 {
        let manager: u32 = 0x00F2_E918;
        system.memory.map(0x00D6_3000, 0x2000_4000, 0x1000, Permission::RW, MemoryState::Private);
        system.memory.map(0x00F2_E000, 0x2000_5000, 0x1000, Permission::RW, MemoryState::Private);
        system.memory.write_bytes(VSYNC_MANAGER, &manager.to_le_bytes());
        system.memory.write_bytes(manager + RATE, &pacing.0.to_le_bytes());
        system.memory.write_bytes(manager + INTERVAL, &pacing.1.to_le_bytes());
        manager
    }

    fn pacing(system: &mut System, manager: u32) -> (u32, u32) {
        (read_word(system, manager + RATE), read_word(system, manager + INTERVAL))
    }

    #[test]
    fn a_game_running_at_30_fps_presents_every_vblank_once_on() {
        let mut system = game(|&(_, original, _)| original);
        let manager = with_manager(&mut system, GAME_PACING);
        system.set_variable_step(true);
        assert_eq!(pacing(&mut system, manager), PATCH_PACING);
        system.set_variable_step(false);
        assert_eq!(pacing(&mut system, manager), GAME_PACING);
    }

    #[test]
    fn a_state_saved_at_30_fps_gets_the_patch_and_its_pacing() {
        // the 60 FPS Mod's words in code, but a manager from a boot without it
        let mut system = game(|&(_, _, patched)| patched);
        let manager = with_manager(&mut system, GAME_PACING);
        assert_eq!(engage(&mut system), Some(false));
        assert_eq!(pacing(&mut system, manager), PATCH_PACING);
    }

    #[test]
    fn a_manager_holding_something_else_is_left_alone() {
        let mut system = game(|&(_, original, _)| original);
        let manager = with_manager(&mut system, (50, 1));
        system.set_variable_step(true);
        assert_eq!(pacing(&mut system, manager), (50, 1));
    }

    #[test]
    fn going_off_puts_back_the_fixed_frame() {
        let mut system = game(|&(_, original, _)| original);
        system.set_variable_step(true);
        system.set_next_frame_cycles(CYCLES_PER_FRAME / 3);
        system.set_variable_step(false);
        assert_eq!(system.cycles_per_frame(), CYCLES_PER_FRAME);
        system.set_refresh_hz(120.0);
        system.set_next_frame_cycles(7);
        system.restore_frame_cycles();
        assert_eq!(system.cycles_per_frame(), (crate::kernel::thread::CPU_CLOCK_HZ as f64 / 120.0).round() as u64);
    }

    #[test]
    fn a_console_frame_is_one_step() {
        assert_eq!(frames_between(Some(0), CYCLES_PER_FRAME), 1.0);
    }

    #[test]
    fn a_120_hz_refresh_is_half_a_step() {
        let step = frames_between(Some(0), CYCLES_PER_FRAME / 2);
        assert!((step - 0.5).abs() < 1e-6, "{step}");
    }

    #[test]
    fn the_step_stays_in_the_games_range() {
        assert_eq!(frames_between(Some(0), CYCLES_PER_FRAME * 5), LONGEST);
        assert_eq!(frames_between(Some(0), CYCLES_PER_FRAME / 10), SHORTEST);
    }

    #[test]
    fn the_seconds_after_a_present_are_the_time_between() {
        let frames = frames_since(Some(0), CYCLES_PER_FRAME * 10 / 24);
        assert!((frames - 10.0 / 24.0).abs() < 1e-6, "{frames}");
        assert_eq!(frames_since(Some(0), CYCLES_PER_FRAME * 100), 8.0);
        assert_eq!(frames_since(None, 5), 1.0);
    }

    #[test]
    fn the_first_update_and_one_after_a_load_step_a_frame() {
        assert_eq!(frames_between(None, 123), 1.0);
        assert_eq!(frames_between(Some(500), 100), 1.0);
    }
}
