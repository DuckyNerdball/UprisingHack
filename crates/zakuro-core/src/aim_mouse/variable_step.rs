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

use std::collections::HashMap;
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
/// SoundManager Doppler factor load (`vldr s6, [pc, #0xC4]`, 0.03125 = 1/32
/// for a 30 Hz step). Scaled by `2.0 / step` so Doppler pitch stays at 30 Hz
/// parity at any refresh rate (Darkshade v348).
pub(crate) const DOPPLER_FACTOR: u32 = 0x008F_FB90;
/// SoundManager listener velocity cap load (`vldr s0, [r3, #0x220]`,
/// 5.666667 in 30 Hz displacement units). Scaled by `step / 2.0` to match
/// the per-update displacement before Doppler normalization (Darkshade v360).
pub(crate) const LISTENER_CAP: u32 = 0x0092_9C34;
/// Item-state timeout step (`vldr s1, [pc, #8]`, hardcoded 1/30 s). Replaced
/// with `step / 60.0` (Darkshade v348).
pub(crate) const ITEM_TIMEOUT: u32 = 0x007C_5E28;
/// Enemy firing-state timer store (`vstr s0, [r4, #0x104]`). Quantizes the
/// randomized interval to its vanilla 30 Hz cadence and carries negative
/// overshoot across shots (Darkshade v355).
pub(crate) const ENEMY_RESET: u32 = 0x0062_0B84;
/// Shared discrete-fire clip reload threshold load (`vldr s0, [r0, #8]`,
/// strict `>`). Quantized to vanilla 30 Hz boundary (Darkshade v360).
pub(crate) const WEAPON_RELOAD: u32 = 0x004D_46B0;
/// Shared discrete-fire shot spacing threshold load (`vldr s0, [r2, #0x1C]`,
/// `>=`). Quantized to vanilla 30 Hz boundary (Darkshade v360).
pub(crate) const WEAPON_SHOT: u32 = 0x004D_4AFC;
/// Passive item / dropped weapon collision integration call (`bl 0x00405B88`)
/// and its return site, plus item destruction (`0x007FF96C`) to drop carry
/// state (Darkshade v313/v385).
pub(crate) const ITEM_PHYSICS: u32 = 0x003E_5F5C;
pub(crate) const ITEM_PHYSICS_RETURN: u32 = 0x003E_5F60;
pub(crate) const ITEM_DESTROY: u32 = 0x007F_F96C;

/// Rodata statics holding the item state IDs checked by `0x0054A3A0`
/// (`MainAirIdle` = 0x42, `MainIdle` = 0x43).
const MAIN_AIR_IDLE: u32 = 0x00C9_B900;
const MAIN_IDLE: u32 = 0x00C9_B914;

/// The 5 executable instruction addresses of the 60 FPS patch (the 6th word,
/// `STEP_FRAMES` at 0x00828E30, is a float literal read by `vldr`). Hooking
/// these lets High Refresh Mode run natively in recompiled code without
/// calling `library.interpret_at(...)`.
pub(crate) const SIXTY_FPS_HOOKS: [u32; 5] = [
    0x0048_A7E4,
    0x0048_A7EC,
    0x0091_041C,
    0x0082_8E8C,
    0x0057_A98C,
];

// Continue sets the suppression flag after the first script dispatch.
// Short steps can split that dispatch across multiple updates.
const CHECKPOINT_SET: u32 = 0x006E_28CC;
const EVENT_FILTER: u32 = 0x0075_6ED8;

/// All hook sites owned by variable_step, for `aim_mouse::PLACES`.
pub(crate) const PLACES: [u32; 14] = [
    CHECKPOINT_SET,
    EVENT_FILTER,
    UPDATES,
    STEP,
    SECONDS,
    DOPPLER_FACTOR,
    LISTENER_CAP,
    ITEM_TIMEOUT,
    ENEMY_RESET,
    WEAPON_RELOAD,
    WEAPON_SHOT,
    ITEM_PHYSICS,
    ITEM_PHYSICS_RETURN,
    ITEM_DESTROY,
];
/// the literal the step is loaded from, 1.0 with the 60 FPS patch.
const STEP_FRAMES: u32 = 0x0082_8E30;
const PATCHED_STEP: f32 = 1.0;
/// the step's bounds in console frames. The frontend runs up to 240 updates a
/// second, a little more on a display that refreshes slightly faster, and
/// each of those keeps its own length. Shorter ones are untested and would
/// run the game fast; past two, under 30 a second, an update
/// covers more than the game ever stepped and it slows down instead, as it
/// would on the console.
const SHORTEST: f32 = 0.24;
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

/// writes the patch's words into the game's own. When the recompiled library
/// natively hooks the 5 code sites (ABI >= 9), no function is forced into the
/// interpreter; older libraries fall back to `library.interpret_at(at)`.
/// true if it wrote them; a game already patched, or not the build they are
/// for, is left as it is.
pub(crate) fn write_sixty_fps(system: &mut System) -> bool {
    if sixty(system) != Sixty::Original {
        return false;
    }
    for &(at, _, patched) in &SIXTY_FPS {
        let game_at = region::game(system, at);
        system.memory.write32_privileged(game_at, patched);
        if at != STEP_FRAMES {
            if let Some(library) = system.recompiled.as_mut() {
                if !library.has_hook(game_at) {
                    library.interpret_at(game_at);
                }
            }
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

/// Accumulated partial 30 Hz step for one idle pickup or dropped weapon.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PassiveItemCarry {
    actor: u32,
    frames: f32,
    elapsed: f32,
}

/// the variable step's state, on the System while it is on.
#[derive(Debug, Default, Clone)]
pub struct VariableStep {
    /// the vblank the last update's step ran up to, the end of the frame it ran in, none until the first
    /// update or after a state loads
    pub(crate) used: Option<u64>,
    /// the step the coming update covers, in console frames
    pub(crate) step: f32,
    /// Portion of the initial checkpoint dispatch still open, measured in 60 Hz frames.
    pub(crate) checkpoint_remaining: f32,
    /// the vblank the seconds after the last present ran up to
    pub(crate) seconds_used: Option<u64>,
    /// whether it wrote the 60 FPS patch's words, to put back when it goes off
    pub(crate) wrote_sixty_fps: bool,
    /// pending 30 Hz collision carries for idle passive items, keyed by locate pointer
    pub(crate) passive_items: HashMap<u32, PassiveItemCarry>,
    /// original `*(frame + 12)` bits to restore when `ITEM_PHYSICS` returns
    pub(crate) item_dt_restore: Option<(u32, u32)>,
    /// Mouth translation inputs while the renderer records one mesh.
    pub(crate) mouth_restore: Option<(u32, [u32; 2])>,
}

impl VariableStep {
    /// clears transient per-session timing state after loading a save state.
    pub(crate) fn reset_for_load(&mut self) {
        self.used = None;
        self.step = 0.0;
        self.checkpoint_remaining = 0.0;
        self.seconds_used = None;
        self.passive_items.clear();
        self.item_dt_restore = None;
        self.mouth_restore = None;
    }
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
    apply_usa(system, region::usa(system, pc));
}

// Already observed by kiu-live's draw ownership probe. The native renderer
// reads the material at ELEMENT_DONE, before the hook restores the animation.
pub(crate) const ELEMENT: u32 = 0x0091_0E3C;
pub(crate) const ELEMENT_DONE: u32 = 0x0091_15D8;

/// Pit's Face material adds three textures. The second is a 2×2 mouth
/// sheet. Between animation keys even the black texels used by the rest
/// of the face slide into skin, flashing white. Snap only the draw.
fn mouth_translation(system: &System, element: u32) -> Option<u32> {
    let read = |base: u32, offset| system.memory.plain_read32(base.checked_add(offset)?);
    if read(element, 4)? & (1 << 21) != 0 { return None; } // callback
    let mesh = read(element, 8)?;
    let model = read(element, 12)?;
    let material = read(read(model, 0x164)?, read(mesh, 0x1C)?.checked_mul(4)?)?;
    let file = read(material, 8)?;
    let name = (file.checked_add(12)?).wrapping_add(read(file, 12)?);
    if !system.memory.plain_page(name)?.starts_with(b"Face\0") { return None; }
    let textures = read(material, 0x3C)?;
    let mapper = textures.checked_add(0x278)?.wrapping_add(read(textures, 0x278)?);
    if read(mapper, 0x20)? != 0x0040_0040 { return None; }
    let coords = read(material, 0x38)?;
    if read(coords, 0x168)? != 3 || read(coords, 0x1C4)? != 1 || read(coords, 0x1C8)? != 0 { return None; }
    // Set 1 starts at +0x1C4. Its translation is the input at +0x1C.
    // The game rebuilds the matrix at +0x28 inside this very draw.
    coords.checked_add(0x1C4 + 0x1C)
}

fn record_mouth(system: &mut System) {
    let Some(at) = mouth_translation(system, system.cpu.regs[1]) else { return };
    let Some(y) = at.checked_add(4) else { return };
    let (Some(u), Some(v)) = (system.memory.plain_read32(at), system.memory.plain_read32(y)) else { return };
    let offsets = [u, v].map(f32::from_bits);
    if !offsets.iter().all(|x| (0.0..=0.5).contains(x)) { return; }
    let snapped = offsets.map(|x| if x >= 0.25 { 0.5 } else { 0.0 });
    if offsets == snapped { return; }
    if let Some(state) = &mut system.variable_step {
        state.mouth_restore = Some((at, [u, v]));
        system.memory.write_bytes(at, &snapped[0].to_le_bytes());
        system.memory.write_bytes(y, &snapped[1].to_le_bytes());
    }
}

/// dispatches a USA hook address for variable_step.
pub(crate) fn apply_usa(system: &mut System, pc: u32) {
    match pc {
        // The first dispatch precedes this store. Keep the rest of its two-frame
        // interval eligible, even if loading and gameplay took different steps.
        // Leave the manager flag intact for other users and later events.
        CHECKPOINT_SET => {
            if let Some(state) = &mut system.variable_step {
                state.checkpoint_remaining = 2.0;
            }
        }
        // cmp r0, #0 after reading the suppression flag at manager + 0xac4.
        EVENT_FILTER => {
            if system.variable_step.as_ref().is_some_and(|s| s.checkpoint_remaining > 0.0) {
                system.cpu.regs[0] = 0;
            }
        }
        ELEMENT if system.variable_step() && system.build == region::Build::Usa => record_mouth(system),
        ELEMENT_DONE => {
            if let Some((at, [u, v])) = system.variable_step.as_mut().and_then(|state| state.mouth_restore.take()) {
                system.memory.write_bytes(at, &u.to_le_bytes());
                system.memory.write_bytes(at + 4, &v.to_le_bytes());
            }
        }
        UPDATES => count_updates(system),
        STEP => set_step(system),
        SECONDS => set_seconds(system),
        super::dodge::LOCAL_PAD => set_pad_time(system),
        DOPPLER_FACTOR => doppler_factor(system),
        LISTENER_CAP => listener_cap(system),
        ITEM_TIMEOUT => item_timeout(system),
        ENEMY_RESET => enemy_reset(system),
        WEAPON_RELOAD => weapon_reload(system),
        WEAPON_SHOT => weapon_shot(system),
        ITEM_PHYSICS => item_physics(system),
        ITEM_PHYSICS_RETURN => item_physics_return(system),
        ITEM_DESTROY => item_destroy(system),
        _ => {}
    }
}

/// the words of the 60 FPS patch in a build's code, where they are, the game's and the patch's
pub(crate) fn sixty_fps_code(build: region::Build) -> impl Iterator<Item = (u32, u32, u32)> {
    SIXTY_FPS.into_iter().filter(|&(at, _, _)| at != STEP_FRAMES).map(move |(at, original, patched)| (build.game(at), original, patched))
}

/// runs the 5 patched instructions of the 60 FPS patch natively inside recompiled code
/// where the game's memory holds them (so those functions stay recompiled, see `Library::check`),
/// whoever wrote them: the variable step, a saved state or the 60 FPS Mod.
pub(crate) fn apply_sixty_fps(system: &mut System, address: u32) {
    let at = region::usa(system, address);
    let Some(&(_, _, patched)) = SIXTY_FPS.iter().find(|&&(site, _, _)| site == at && site != STEP_FRAMES) else { return };
    if read_fixed(system, at) != patched {
        return;
    }
    match at {
        // mov r0, #60
        0x0048_A7E4 => system.cpu.regs[0] = 60,
        // mov r0, #1
        0x0048_A7EC => system.cpu.regs[0] = 1,
        // mov r2, #0
        0x0091_041C => system.cpu.regs[2] = 0,
        // add r6, r1, r0
        0x0082_8E8C => system.cpu.regs[6] = system.cpu.regs[1].wrapping_add(system.cpu.regs[0]),
        // movs r0, r8
        0x0057_A98C => {
            let v = system.cpu.regs[8];
            system.cpu.regs[0] = v;
            system.cpu.cpsr.n = (v >> 31) != 0;
            system.cpu.cpsr.z = v == 0;
        }
        _ => return,
    }
    system.cpu.regs[15] = system.cpu.regs[15].wrapping_add(4);
}

fn active_step(system: &mut System) -> Option<f32> {
    let step = system.variable_step.as_ref()?.step;
    (step > 0.0 && step.is_finite() && patched(system)).then_some(step)
}

/// Reproduces the vanilla 30 Hz strict float countdown (`left -= 1/30` until
/// `left < 0`) so higher refresh rates keep the native quantized attack
/// interval rather than speeding up enemy fire rates.
fn cadence_30hz(interval: f32) -> f32 {
    if !interval.is_finite() || interval <= 0.0 {
        return interval;
    }
    let step = 1.0_f32 / 30.0_f32;
    let mut left = interval;
    let mut ticks = 0u32;
    loop {
        left -= step;
        ticks += 1;
        if left < 0.0 || ticks >= 3600 {
            break;
        }
    }
    if left >= 0.0 {
        interval
    } else {
        ticks as f32 * step
    }
}

/// Reproduces the vanilla 30 Hz comparison boundary for the shared discrete
/// weapon fire (`strict = false`) and clip reload (`strict = true`, 3x speed
/// when `idle`) scheduler, subtracting 1 us so variable-step float sums hit
/// the same native frame instead of spilling into the next one.
fn boundary_30hz(target: f32, strict: bool, idle: bool) -> f32 {
    if !target.is_finite() || target <= 0.0 {
        return target;
    }
    let step = (1.0_f32 / 30.0_f32) * if idle { 3.0_f32 } else { 1.0_f32 };
    let mut elapsed = 0.0_f32;
    let mut ticks = 0u32;
    loop {
        elapsed += step;
        ticks += 1;
        let keep_going = if strict { elapsed <= target } else { elapsed < target };
        if !keep_going || ticks >= 3600 {
            break;
        }
    }
    if ticks >= 3600 {
        target
    } else {
        ticks as f32 * step - 0.000_001_f32
    }
}

/// at DOPPLER_FACTOR: `s6 = 0.0625 / step` (0.03125 at 30 Hz, 0.0625 at 60 Hz,
/// 0.125 at 120 Hz) and skip `vldr s6, [pc, #0xC4]`.
fn doppler_factor(system: &mut System) {
    let Some(step) = active_step(system) else { return };
    system.cpu.vfp.regs[6] = (0.0625_f32 / step).to_bits();
    system.cpu.regs[15] = system.cpu.regs[15].wrapping_add(4);
}

/// at LISTENER_CAP: `s0 = *(r3 + 0x220) * (step * 0.5)` and skip
/// `vldr s0, [r3, #0x220]`.
fn listener_cap(system: &mut System) {
    let Some(step) = active_step(system) else { return };
    let addr = system.cpu.regs[3].wrapping_add(0x220);
    let cap = f32::from_bits(read_word(system, addr));
    system.cpu.vfp.regs[0] = (cap * (step * 0.5_f32)).to_bits();
    system.cpu.regs[15] = system.cpu.regs[15].wrapping_add(4);
}

/// at ITEM_TIMEOUT: `s1 = step / 60.0` (1/30 s at 30 Hz) and skip
/// `vldr s1, [pc, #8]`.
fn item_timeout(system: &mut System) {
    let Some(step) = active_step(system) else { return };
    system.cpu.vfp.regs[1] = (step / 60.0_f32).to_bits();
    system.cpu.regs[15] = system.cpu.regs[15].wrapping_add(4);
}

/// at ENEMY_RESET (`vstr s0, [r4, #0x104]`): quantize the new interval to its
/// 30 Hz cadence and carry finite negative overshoot from `[r4 + 0x104]`.
fn enemy_reset(system: &mut System) {
    if system.variable_step.is_none() || !patched(system) {
        return;
    }
    let interval = f32::from_bits(system.cpu.vfp.regs[0]);
    if !interval.is_finite() || interval <= 0.0 {
        return;
    }
    let mut next = cadence_30hz(interval);
    let addr = system.cpu.regs[4].wrapping_add(0x104);
    let rem = f32::from_bits(read_word(system, addr));
    if rem.is_finite() && rem < 0.0 {
        next = (next + rem).max(0.0_f32);
    }
    system.cpu.vfp.regs[0] = next.to_bits();
}

/// at WEAPON_RELOAD (`vldr s0, [r0, #8]`): adjust clip reload threshold to the
/// vanilla 30 Hz strict `>` boundary and skip the load.
fn weapon_reload(system: &mut System) {
    if system.variable_step.is_none() || !patched(system) {
        return;
    }
    let target = f32::from_bits(read_word(system, system.cpu.regs[0].wrapping_add(8)));
    let owner = read_word(system, system.cpu.regs[4].wrapping_add(0x34));
    let idle = owner != 0 && (read_word(system, owner.wrapping_add(0x94)) & 1) == 0;
    system.cpu.vfp.regs[0] = boundary_30hz(target, true, idle).to_bits();
    system.cpu.regs[15] = system.cpu.regs[15].wrapping_add(4);
}

/// at WEAPON_SHOT (`vldr s0, [r2, #0x1C]`): adjust shot-spacing threshold to
/// the vanilla 30 Hz `>=` boundary and skip the load.
fn weapon_shot(system: &mut System) {
    if system.variable_step.is_none() || !patched(system) {
        return;
    }
    let target = f32::from_bits(read_word(system, system.cpu.regs[2].wrapping_add(0x1C)));
    system.cpu.vfp.regs[0] = boundary_30hz(target, false, false).to_bits();
    system.cpu.regs[15] = system.cpu.regs[15].wrapping_add(4);
}

fn is_passive_item_state(system: &mut System, locate: u32) -> bool {
    let a = read_word(system, locate.wrapping_add(0x30));
    if a == 0 {
        return false;
    }
    let b = read_word(system, a.wrapping_add(0x168));
    if b == 0 {
        return false;
    }
    let id = read_word(system, b.wrapping_add(0x08));
    id == read_fixed(system, MAIN_AIR_IDLE) || id == read_fixed(system, MAIN_IDLE)
}

/// at ITEM_PHYSICS (`bl 0x00405B88`, args r0=locate, r1=frame, r2=actor):
/// accumulate idle passive items' collision steps until 2 console frames
/// (1/30 s of game time) have passed, preserving slowed/accelerated item
/// clocks and matching 30 Hz bounce/gravity trajectories at any refresh rate.
fn item_physics(system: &mut System) {
    let locate = system.cpu.regs[0];
    let frame = system.cpu.regs[1];
    let actor = system.cpu.regs[2];
    let Some(step) = active_step(system) else {
        if let Some(state) = &mut system.variable_step {
            state.passive_items.remove(&locate);
        }
        return;
    };
    let character = read_word(system, actor.wrapping_add(0x1E4));
    if character == 0 {
        return;
    }
    let mut kind = [0u8; 1];
    system.memory.read_bytes(character.wrapping_add(0x2C), &mut kind);
    if kind[0] != 5 {
        return;
    }
    if step >= LONGEST - 1e-5 || !is_passive_item_state(system, locate) {
        if let Some(state) = &mut system.variable_step {
            state.passive_items.remove(&locate);
        }
        return;
    }
    let dt_addr = frame.wrapping_add(12);
    let dt_bits = read_word(system, dt_addr);
    let dt = f32::from_bits(dt_bits);
    if !dt.is_finite() || dt <= 0.0 {
        if let Some(state) = &mut system.variable_step {
            state.passive_items.remove(&locate);
        }
        return;
    }
    let Some(state) = &mut system.variable_step else { return };
    let entry = state.passive_items.entry(locate).or_insert(PassiveItemCarry {
        actor,
        frames: 0.0,
        elapsed: 0.0,
    });
    if entry.actor != actor {
        entry.actor = actor;
        entry.frames = 0.0;
        entry.elapsed = 0.0;
    }
    let frames = entry.frames + step;
    let elapsed = entry.elapsed + dt;
    if frames < LONGEST - 1e-5 {
        entry.frames = frames;
        entry.elapsed = elapsed;
        system.cpu.regs[15] = region::game(system, ITEM_PHYSICS_RETURN);
        return;
    }
    entry.frames = 0.0;
    entry.elapsed = 0.0;
    state.item_dt_restore = Some((dt_addr, dt_bits));
    system.memory.write_bytes(dt_addr, &elapsed.to_le_bytes());
}

/// at ITEM_PHYSICS_RETURN: restore `*(frame + 12)` after the accumulated
/// passive-item collision call returns.
fn item_physics_return(system: &mut System) {
    let Some((addr, orig_bits)) = system.variable_step.as_mut().and_then(|s| s.item_dt_restore.take()) else {
        return;
    };
    system.memory.write_bytes(addr, &orig_bits.to_le_bytes());
}

/// at ITEM_DESTROY (`r0 = proc`, `locate = *(proc + 12)`): drop any carry for
/// the destroyed item.
fn item_destroy(system: &mut System) {
    if system.variable_step.is_none() {
        return;
    }
    let locate = read_word(system, system.cpu.regs[0].wrapping_add(12));
    if let Some(state) = &mut system.variable_step {
        state.passive_items.remove(&locate);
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
    state.checkpoint_remaining = (state.checkpoint_remaining - state.step).max(0.0);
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

/// where the input manager's frame keeps its object at LOCAL_PAD, and where the object counts the pad samples that came
/// since the last update.
const PAD_MANAGER_SLOT: u32 = 0x4C;
const PAD_SAMPLES: u32 = 0x20C;

/// at LOCAL_PAD, for each pad sample: s0 is the time the sample covers, which ages the last ones. A flick dashes when the
/// stick left rest up to a 20th of a second before, and repeated presses are timed the same way. The game has a 60th for
/// each, as the console samples the pad once a vblank. With a vblank a refresh that shrank the 20th to a 48th at 144 Hz.
fn set_pad_time(system: &mut System) {
    let Some(step) = system.variable_step.as_ref().map(|state| state.step).filter(|step| *step > 0.0) else { return };
    if !patched(system) {
        return;
    }
    let slot = system.cpu.regs[13].wrapping_add(PAD_MANAGER_SLOT);
    let manager = read_word(system, slot);
    // the vblanks an update covers have a sample each
    let samples = read_word(system, manager.wrapping_add(PAD_SAMPLES)).clamp(1, 16);
    system.cpu.vfp.regs[0] = (step / samples as f32 / 60.0).to_bits();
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
    fn mouth_uses_whole_tiles_only_while_recording_the_face() {
        let mut system = game(|&(_, original, _)| original);
        let element = 0x0048_A000;
        let mesh = element + 0x40;
        let model = element + 0x100;
        let material = element + 0x300;
        let file = element + 0x400;
        let coords = element + 0x500;
        let at = coords + 0x1E0;
        let original = [0.12324238f32.to_bits(), 0.33098984f32.to_bits()];
        for (address, value) in [
            (element + 8, mesh), (element + 12, model), (model + 0x164, element + 0x20),
            (element + 0x20, material), (material + 8, file), (file + 12, 0x14),
            (material + 0x38, coords), (material + 0x3C, coords), (coords + 0x168, 3),
            (coords + 0x1C4, 1), (coords + 0x278, 0x88), (coords + 0x320, 0x0040_0040),
            (at, original[0]), (at + 4, original[1]),
        ] {
            system.memory.write_bytes(address, &value.to_le_bytes());
        }
        system.memory.write_bytes(file + 0x20, b"Face\0");
        system.cpu.regs[1] = element;
        let offsets = |system: &System| [at, at + 4].map(|a| system.memory.plain_read32(a).unwrap());
        apply_usa(&mut system, ELEMENT);
        assert_eq!(offsets(&system), original);
        system.set_variable_step(true);
        apply_usa(&mut system, ELEMENT);
        assert_eq!(offsets(&system), [0, 0.5f32.to_bits()]);
        apply_usa(&mut system, ELEMENT_DONE);
        assert_eq!(offsets(&system), original);
        // A different sheet and a callback with stale mesh fields are both out of scope.
        for (address, value) in [(coords + 0x320, 0x0080_0080u32), (element + 4, 1 << 21)] {
            let saved = system.memory.plain_read32(address).unwrap();
            system.memory.write_bytes(address, &value.to_le_bytes());
            apply_usa(&mut system, ELEMENT);
            assert_eq!(offsets(&system), original);
            system.memory.write_bytes(address, &saved.to_le_bytes());
        }
        system.memory.write_bytes(file + 0x20, b"Body\0");
        apply_usa(&mut system, ELEMENT);
        assert_eq!(offsets(&system), original);
    }

    #[test]
    fn checkpoint_events_share_the_first_console_update_only() {
        let mut system = game(|&(_, original, _)| original);
        system.set_variable_step(true);
        for hz in [60, 90, 120, 144, 240] {
            let period = CYCLES_PER_FRAME * 60 / hz;
            let state = system.variable_step.as_mut().unwrap();
            state.used = Some(0);
            state.step = frames_between(Some(0), 2 * period);
            apply_usa(&mut system, CHECKPOINT_SET);
            for n in 1..=10 {
                system.next_frame_boundary = period * n;
                count_updates(&mut system);
                system.cpu.regs[0] = 1;
                apply_usa(&mut system, EVENT_FILTER);
                assert_eq!(system.cpu.regs[0], u32::from((n + 1) * period >= 2 * CYCLES_PER_FRAME), "{hz} Hz at {n}");
                assert_eq!(system.variable_step.as_ref().unwrap().step, frames_between(Some(0), period));
            }
        }
        apply_usa(&mut system, CHECKPOINT_SET);
        system.variable_step.as_mut().unwrap().reset_for_load();
        system.cpu.regs[0] = 1;
        apply_usa(&mut system, EVENT_FILTER);
        assert_eq!(system.cpu.regs[0], 1);
    }

    #[test]
    fn interpreted_patch_does_not_skip_the_adjacent_update_hook() {
        let mut system = game(|&(_, original, _)| original);
        system.set_variable_step(true);
        system.cpu.regs[15] = UPDATES - 4;
        apply(&mut system, UPDATES - 4);
        assert_eq!(system.cpu.regs[15], UPDATES - 4);
        apply_sixty_fps(&mut system, UPDATES - 4);
        assert_eq!(system.cpu.regs[15], UPDATES);
    }

    #[test]
    fn hooks_do_what_the_patch_does_only_where_memory_has_it() {
        // not turned on here: a saved state or the 60 FPS Mod brought the words
        let mut system = game(|&(_, _, patched)| patched);
        let mut plain = game(|&(_, original, _)| original);
        for (at, _, _) in sixty_fps_code(region::Build::default()) {
            for (system, moved) in [(&mut system, 4), (&mut plain, 0)] {
                system.cpu.regs[15] = at;
                apply_sixty_fps(system, at);
                assert_eq!(system.cpu.regs[15], at + moved, "0x{at:08X}");
            }
        }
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

    /// a quarter was a little long for a 240th of a second, and the game ran as much fast
    #[test]
    fn a_step_at_240_hz_is_as_long_as_its_refresh() {
        let refresh = crate::kernel::thread::CPU_CLOCK_HZ / 240;
        let step = frames_between(Some(0), refresh);
        assert!((f64::from(step) * CYCLES_PER_FRAME as f64 / refresh as f64 - 1.0).abs() < 1e-5, "{step}");
    }

    /// a flick's 20th of a second is as long at any refresh rate
    #[test]
    fn pad_samples_cover_the_time_between_them() {
        let mut system = game(|&(_, original, _)| original);
        system.set_variable_step(true);
        let (stack, manager) = (0x0810_0000u32, 0x0810_1000u32);
        system.memory.map(stack, 0x2001_0000, 0x2000, Permission::RW, MemoryState::Private);
        system.cpu.regs[13] = stack;
        system.memory.write_bytes(stack + PAD_MANAGER_SLOT, &manager.to_le_bytes());
        for (step, samples, seconds) in [(1.0, 1, 1.0 / 60.0), (0.5, 1, 1.0 / 120.0), (0.25, 1, 1.0 / 240.0), (2.0, 2, 1.0 / 60.0), (2.0, 1, 1.0 / 30.0), (1.0, 0, 1.0 / 60.0)] {
            system.variable_step.as_mut().unwrap().step = step;
            system.memory.write_bytes(manager + PAD_SAMPLES, &u32::to_le_bytes(samples));
            system.cpu.vfp.regs[0] = 0;
            apply_usa(&mut system, crate::aim_mouse::dodge::LOCAL_PAD);
            assert_eq!(f32::from_bits(system.cpu.vfp.regs[0]), seconds, "{samples} in {step} frames");
        }
        // the game's own 60th without the variable step
        system.set_variable_step(false);
        system.cpu.vfp.regs[0] = 7;
        apply_usa(&mut system, crate::aim_mouse::dodge::LOCAL_PAD);
        assert_eq!(system.cpu.vfp.regs[0], 7);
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

    #[test]
    fn doppler_factor_and_listener_cap_preserve_30hz_pitch_at_any_step() {
        let mut system = game(|&(_, _, patched)| patched);
        system.set_variable_step(true);
        let obj = 0x1400_0000u32;
        system.memory.map(obj, 0x2000_6000, 0x1000, Permission::RW, MemoryState::Private);
        let native_cap = 5.666_667_f32;
        system.memory.write_bytes(obj + 0x220, &native_cap.to_le_bytes());

        // Fast camera moving 10.0 units per 30 Hz tick: capped to native_cap at 30 Hz.
        let native_product = native_cap * 0.03125_f32;
        for step in [2.0_f32, 1.0, 0.5, 0.25] {
            system.variable_step.as_mut().unwrap().step = step;
            system.cpu.regs[3] = obj;
            system.cpu.regs[15] = LISTENER_CAP;
            apply(&mut system, LISTENER_CAP);
            assert_eq!(system.cpu.regs[15], LISTENER_CAP + 4);
            let cap = f32::from_bits(system.cpu.vfp.regs[0]);

            system.cpu.regs[15] = DOPPLER_FACTOR;
            apply(&mut system, DOPPLER_FACTOR);
            assert_eq!(system.cpu.regs[15], DOPPLER_FACTOR + 4);
            let factor = f32::from_bits(system.cpu.vfp.regs[6]);

            let disp = (10.0_f32 * (step / 2.0)).min(cap);
            assert!((disp * factor - native_product).abs() < 1e-6, "step={step}: {disp} * {factor}");
        }
    }

    #[test]
    fn item_timeout_scales_with_variable_step() {
        let mut system = game(|&(_, _, patched)| patched);
        system.set_variable_step(true);
        for step in [2.0_f32, 1.0, 0.5, 0.25] {
            system.variable_step.as_mut().unwrap().step = step;
            system.cpu.regs[15] = ITEM_TIMEOUT;
            apply(&mut system, ITEM_TIMEOUT);
            assert_eq!(system.cpu.regs[15], ITEM_TIMEOUT + 4);
            assert!((f32::from_bits(system.cpu.vfp.regs[1]) - step / 60.0).abs() < 1e-7);
        }
    }

    #[test]
    fn enemy_reset_quantizes_to_30hz_and_carries_negative_overshoot() {
        let mut system = game(|&(_, _, patched)| patched);
        system.set_variable_step(true);
        let enemy = 0x1400_0000u32;
        system.memory.map(enemy, 0x2000_6000, 0x1000, Permission::RW, MemoryState::Private);
        system.cpu.regs[4] = enemy;

        // 0.05 s takes 2 ticks at 30 Hz (0.06666667 s). With -0.01 s overshoot, carry gives ~0.05666667 s.
        system.memory.write_bytes(enemy + 0x104, &(-0.01_f32).to_le_bytes());
        system.cpu.vfp.regs[0] = 0.05_f32.to_bits();
        apply(&mut system, ENEMY_RESET);
        let carried = f32::from_bits(system.cpu.vfp.regs[0]);
        assert!((carried - (2.0 / 30.0 - 0.01)).abs() < 1e-6, "{carried}");

        // Huge negative overshoot clamps to 0.0 instead of building an unbounded backlog.
        system.memory.write_bytes(enemy + 0x104, &(-5.0_f32).to_le_bytes());
        system.cpu.vfp.regs[0] = 0.05_f32.to_bits();
        apply(&mut system, ENEMY_RESET);
        assert_eq!(f32::from_bits(system.cpu.vfp.regs[0]), 0.0);
    }

    #[test]
    fn weapon_shot_and_reload_boundaries_match_30hz_cadence() {
        let mut system = game(|&(_, _, patched)| patched);
        system.set_variable_step(true);
        let base = 0x1400_0000u32;
        system.memory.map(base, 0x2000_6000, 0x1000, Permission::RW, MemoryState::Private);
        // Shot spacing 0.05 s -> 2 ticks at 30 Hz (0.06666567 s)
        system.memory.write_bytes(base + 0x1C, &0.05_f32.to_le_bytes());
        system.cpu.regs[2] = base;
        system.cpu.regs[15] = WEAPON_SHOT;
        apply(&mut system, WEAPON_SHOT);
        assert_eq!(system.cpu.regs[15], WEAPON_SHOT + 4);
        assert!((f32::from_bits(system.cpu.vfp.regs[0]) - (2.0 / 30.0 - 1e-6)).abs() < 1e-6);

        // Idle reload (bit 0 of owner+0x94 == 0 -> 3x step = 0.1 s/tick): 0.25 s strict > takes 3 ticks (0.3 s)
        let owner = base + 0x200;
        let r4 = base + 0x100;
        system.memory.write_bytes(r4 + 0x34, &owner.to_le_bytes());
        system.memory.write_bytes(owner + 0x94, &0u32.to_le_bytes());
        system.memory.write_bytes(base + 8, &0.25_f32.to_le_bytes());
        system.cpu.regs[0] = base;
        system.cpu.regs[4] = r4;
        system.cpu.regs[15] = WEAPON_RELOAD;
        apply(&mut system, WEAPON_RELOAD);
        assert_eq!(system.cpu.regs[15], WEAPON_RELOAD + 4);
        assert!((f32::from_bits(system.cpu.vfp.regs[0]) - (0.3 - 1e-6)).abs() < 1e-5);
    }

    #[test]
    fn passive_item_collision_accumulates_to_30hz_at_60_and_120_hz() {
        let mut system = game(|&(_, _, patched)| patched);
        system.set_variable_step(true);
        // Map rodata page for MAIN_AIR_IDLE / MAIN_IDLE state IDs
        system.memory.map(0x00C9_B000, 0x2000_6000, 0x1000, Permission::RW, MemoryState::Private);
        system.memory.write_bytes(MAIN_AIR_IDLE, &0x42u32.to_le_bytes());
        system.memory.write_bytes(MAIN_IDLE, &0x43u32.to_le_bytes());

        let base = 0x1400_0000u32;
        system.memory.map(base, 0x2000_7000, 0x2000, Permission::RW, MemoryState::Private);
        let locate = base;
        let sub_a = base + 0x100;
        let sub_b = base + 0x300;
        let frame = base + 0x500;
        let actor = base + 0x600;
        let character = base + 0x900;
        let proc_obj = base + 0xA00;
        system.memory.write_bytes(locate + 0x30, &sub_a.to_le_bytes());
        system.memory.write_bytes(sub_a + 0x168, &sub_b.to_le_bytes());
        system.memory.write_bytes(sub_b + 0x08, &0x43u32.to_le_bytes()); // MainIdle
        system.memory.write_bytes(actor + 0x1E4, &character.to_le_bytes());
        system.memory.write_bytes(character + 0x2C, &[5u8]); // item kind
        system.memory.write_bytes(proc_obj + 12, &locate.to_le_bytes());

        // At 120 Hz (step = 0.5) with a 0.5x slowed item clock (dt = 1/240 s):
        // 3 skips, then 4th tick runs native solver with accumulated dt = 4/240 = 1/60 s, then restores 1/240 s.
        system.variable_step.as_mut().unwrap().step = 0.5;
        let dt = 1.0_f32 / 240.0;
        let mut ran = Vec::new();
        for _ in 0..8 {
            system.memory.write_bytes(frame + 12, &dt.to_le_bytes());
            system.cpu.regs[0] = locate;
            system.cpu.regs[1] = frame;
            system.cpu.regs[2] = actor;
            system.cpu.regs[15] = ITEM_PHYSICS;
            apply(&mut system, ITEM_PHYSICS);
            if system.cpu.regs[15] == ITEM_PHYSICS {
                ran.push(f32::from_bits(read_word(&mut system, frame + 12)));
            }
            apply(&mut system, ITEM_PHYSICS_RETURN);
            assert_eq!(read_word(&mut system, frame + 12), dt.to_bits());
        }
        assert_eq!(ran.len(), 2);
        assert!((ran[0] - 4.0 * dt).abs() < 1e-6);

        // Destroying the item drops any partial carry.
        system.memory.write_bytes(frame + 12, &dt.to_le_bytes());
        system.cpu.regs[0] = locate;
        system.cpu.regs[1] = frame;
        system.cpu.regs[2] = actor;
        system.cpu.regs[15] = ITEM_PHYSICS;
        apply(&mut system, ITEM_PHYSICS);
        assert_eq!(system.cpu.regs[15], ITEM_PHYSICS_RETURN);
        system.cpu.regs[0] = proc_obj;
        apply(&mut system, ITEM_DESTROY);
        assert!(system.variable_step.as_ref().unwrap().passive_items.is_empty());
    }

    #[test]
    fn reset_for_load_clears_stale_step_before_next_update() {
        let mut system = game(|&(_, _, patched)| patched);
        system.set_variable_step(true);
        system.variable_step.as_mut().unwrap().step = 0.4155;
        system.variable_step.as_mut().unwrap().reset_for_load();
        assert_eq!(system.variable_step.as_ref().unwrap().step, 0.0);
        // Hooks reading active_step before count_updates do not apply the pre-load step.
        assert_eq!(active_step(&mut system), None);
        // set_step leaves the game's 1.0 literal intact until count_updates runs.
        system.cpu.vfp.regs[0] = 1.0_f32.to_bits();
        set_step(&mut system);
        assert_eq!(f32::from_bits(system.cpu.vfp.regs[0]), 1.0);
    }

    #[test]
    fn set_refresh_hz_applies_to_next_frame_boundary() {
        let mut system = game(|&(_, original, _)| original);
        system.set_refresh_hz(120.0);
        let expected = (crate::kernel::thread::CPU_CLOCK_HZ as f64 / 120.0).round() as u64;
        assert_eq!(system.cycles_per_frame(), expected);
        assert_eq!(system.next_frame_boundary, expected);
    }
}
