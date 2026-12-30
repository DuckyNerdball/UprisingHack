//! Dodge feeds the game's own Land Battle flick result or Air Battle request.
//! See "Dash and Dodge" in kiu/analysis/FINDINGS.md.

use super::{read_word, variable_step, System};
use crate::services::hid::PadState;

pub(super) const LOCAL_PAD: u32 = 0x00A4_1B40;
pub(super) const LAND_FLICK: u32 = 0x0060_FEF0;
pub(super) const AIR_INPUT: u32 = 0x004E_3AE4;
pub(super) const AIR_REQUEST: u32 = 0x004E_36AC;
pub(super) const AIR_RETURN: u32 = 0x004E_375C;

const FLICK: u32 = 0x800;
const DIRECTIONS: u32 = 0x1E;
const WANTED_VELOCITY: u32 = 0x48;
const DODGE_REQUEST: u32 = 0x28;
const DODGE_BLOCK: u32 = 0x80;

#[derive(Default)]
pub(super) struct Dodge {
    queued: Option<u64>,
    active: bool,
    land_pad: Option<u32>,
    air: AirInput,
    air_override: Option<AirOverride>,
}

#[derive(Default)]
struct AirInput {
    controller: u32,
    seen_this_update: bool,
    firing: bool,
    direction: [f32; 2],
    last_direction: Option<[f32; 2]>,
}

struct AirOverride {
    request: u32,
    velocity: Option<(u32, [u8; 12])>,
}

impl Dodge {
    pub(super) fn queue(&mut self, frame: u64) {
        self.queued = Some(frame);
    }
}

pub(super) fn apply(system: &mut System, pc: u32) {
    match pc {
        variable_step::STEP => {
            let dodge = &mut system.aim_mouse.as_mut().unwrap().dodge;
            // A host tap gets one game update, including when the game is
            // running at 30 Hz and the tap falls between its updates.
            dodge.active = dodge.queued.take().is_some_and(|at| system.frames.saturating_sub(at) <= 3);
            dodge.land_pad = None;
            dodge.air.seen_this_update = false;
        }
        LOCAL_PAD => {
            // This call builds the local player's virtual pad. Its r2 is
            // also passed to the input ring and selects the Land Battle format.
            let on_land = system.cpu.regs[2] != 0;
            let mouse = system.aim_mouse.as_mut().unwrap();
            mouse.land_battle = Some(on_land);
            if on_land {
                mouse.dodge.air = AirInput::default();
                mouse.dodge.land_pad = (mouse.dodge.active || !mouse.flick_to_dash).then_some(system.cpu.regs[0]);
            }
        }
        LAND_FLICK => land(system),
        AIR_INPUT => track_air_input(system),
        AIR_REQUEST => air(system),
        AIR_RETURN => restore_air(system),
        _ => {}
    }
}

fn land(system: &mut System) {
    let pad = system.cpu.regs[4];
    let mouse = system.aim_mouse.as_mut().unwrap();
    if mouse.dodge.land_pad != Some(pad) {
        return;
    }
    mouse.dodge.land_pad = None;
    if !mouse.flick_to_dash {
        system.cpu.regs[0] &= !FLICK;
    }
    if !std::mem::take(&mut mouse.dodge.active) {
        return;
    }

    // The instruction here ORs the flick decision's result into r5. The
    // snapshot builder requires a direction bit even though movement itself
    // uses the processed lean. Write after the flick history has been sampled.
    let sampled = [
        f32::from_bits(read_word(system, pad + 0x64)),
        f32::from_bits(read_word(system, pad + 0x68)),
    ];
    let movement = system.services.hid.input;
    let lean = [movement.circle_x, -movement.circle_y];
    let [x, y] = if lean == [0.0, 0.0] { [0.0, 1.0] } else { lean };
    if lean == [0.0, 0.0] || !same_direction(sampled, lean) {
        system.memory.write_bytes(pad + 0x64, &x.to_le_bytes());
        system.memory.write_bytes(pad + 0x68, &y.to_le_bytes());
        system.cpu.regs[5] &= !DIRECTIONS;
    }
    if system.cpu.regs[5] & DIRECTIONS == 0 {
        system.cpu.regs[5] |= if x.abs() >= y.abs() {
            if x < 0.0 { 0x4 } else { 0x2 }
        } else if y < 0.0 {
            0x8
        } else {
            0x10
        };
    }
    system.cpu.regs[0] |= FLICK;
}

// The game samples HID asynchronously. Keep its processed lean when it
// already points the same way, allowing for Circle Pad quantization.
fn same_direction([x, y]: [f32; 2], [u, v]: [f32; 2]) -> bool {
    x * u + y * v > 0.999 * x.hypot(y) * u.hypot(v)
}

fn track_air_input(system: &mut System) {
    let controller = system.cpu.regs[5];
    let record = system.cpu.regs[8];
    let x = f32::from_bits(read_word(system, record + 8));
    let y = -f32::from_bits(read_word(system, record + 0xC));
    let firing = read_word(system, record + 0x10) & 0xFF != 0;
    let mouse = system.aim_mouse.as_mut().unwrap();
    mouse.land_battle = Some(false);
    let air = &mut mouse.dodge.air;
    if air.controller != controller {
        *air = AirInput { controller, ..AirInput::default() };
    }
    air.seen_this_update = true;
    air.firing = firing;
    air.direction = [x, y];
    if air.direction != [0.0, 0.0] {
        air.last_direction = Some(air.direction);
    }
}

fn air(system: &mut System) {
    let controller = system.cpu.regs[4];
    let state = system.cpu.regs[5];
    let request = state + DODGE_REQUEST;
    let mouse = system.aim_mouse.as_mut().unwrap();
    if !mouse.flick_to_dash {
        system.memory.write_bytes(request, &[0]);
    }
    let dodge = &mut mouse.dodge;
    if !dodge.active || !dodge.air.seen_this_update || dodge.air.controller != controller {
        return;
    }
    dodge.active = false;
    let input = &dodge.air;
    // The reversal check uses the controller's +0x80 and the record's fire
    // byte. Also honor a newly held Attack before it reaches the input ring.
    if input.firing || system.services.hid.input.buttons.intersects(PadState::L | PadState::UP) {
        return;
    }
    let sampled = input.direction;
    let last_direction = input.last_direction;
    let movement = system.services.hid.input;
    let lean = [movement.circle_x, movement.circle_y];
    let mut native_request = [0];
    system.memory.read_bytes(request, &mut native_request);
    if native_request[0] != 0 || f32::from_bits(read_word(system, controller + DODGE_BLOCK)) > 0.0 {
        return;
    }

    let neutral = lean == [0.0, 0.0];
    let [x, y] = if neutral { last_direction.unwrap_or([-1.0, 0.0]) } else { lean };
    let velocity = if neutral || !same_direction(sampled, lean) {
        // The flight update normalizes wanted velocity to get the dodge
        // direction. Give it a unit lean if the stick is neutral or the
        // input ring is still reporting a previous direction.
        let at = controller + WANTED_VELOCITY;
        let mut previous = [0; 12];
        system.memory.read_bytes(at, &mut previous);
        let length = x.hypot(y);
        system.memory.write_bytes(at, &(x / length).to_le_bytes());
        system.memory.write_bytes(at + 4, &(y / length).to_le_bytes());
        system.memory.write_bytes(at + 8, &0.0_f32.to_le_bytes());
        Some((at, previous))
    } else {
        None
    };
    // The native reversal uses 2 for positive angles, with straight
    // left represented by -180 degrees.
    let value = if y > 0.0 { 2 } else { 1 };
    system.memory.write_bytes(request, &[value]);
    system.aim_mouse.as_mut().unwrap().dodge.air_override = Some(AirOverride { request, velocity });
}

fn restore_air(system: &mut System) {
    let dodge = &mut system.aim_mouse.as_mut().unwrap().dodge;
    if let Some(AirOverride { request, velocity }) = dodge.air_override.take() {
        system.memory.write_bytes(request, &[0]);
        if let Some((at, previous)) = velocity {
            system.memory.write_bytes(at, &previous);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim_mouse::AimMouse;
    use crate::memory::{MemoryState, Permission};

    #[test]
    fn flick_to_dash_gates_native_gestures_but_keeps_dodge() {
        for enabled in [true, false] {
            let mut system = System::new(crate::Config::default());
            system.memory.map(0x1400_0000, 0x2000_0000, 0x1000, Permission::RW, MemoryState::Private);
            system.aim_mouse = Some(AimMouse { flick_to_dash: enabled, ..AimMouse::default() });

            let pad = 0x1400_0000;
            system.cpu.regs[0] = pad;
            system.cpu.regs[2] = 1;
            apply(&mut system, LOCAL_PAD);
            system.cpu.regs[4] = pad;
            system.cpu.regs[0] = FLICK | 0x40;
            apply(&mut system, LAND_FLICK);
            assert_eq!(system.cpu.regs[0], if enabled { FLICK | 0x40 } else { 0x40 });

            system.aim_mouse.as_mut().unwrap().dodge(0);
            apply(&mut system, variable_step::STEP);
            system.cpu.regs[0] = pad;
            apply(&mut system, LOCAL_PAD);
            system.cpu.regs[0] = 0;
            apply(&mut system, LAND_FLICK);
            assert_eq!(system.cpu.regs[0], FLICK);

            let controller = 0x1400_0200;
            let state = 0x1400_0400;
            system.cpu.regs[4] = controller;
            system.cpu.regs[5] = state;
            system.memory.write_bytes(state + DODGE_REQUEST, &[2]);
            apply(&mut system, AIR_REQUEST);
            assert_eq!(read_word(&mut system, state + DODGE_REQUEST), if enabled { 2 } else { 0 });

            system.aim_mouse.as_mut().unwrap().dodge(0);
            apply(&mut system, variable_step::STEP);
            let record = 0x1400_0800;
            system.cpu.regs[5] = controller;
            system.cpu.regs[8] = record;
            apply(&mut system, AIR_INPUT);
            system.cpu.regs[5] = state;
            system.memory.write_bytes(state + DODGE_REQUEST, &[0]);
            apply(&mut system, AIR_REQUEST);
            assert_eq!(read_word(&mut system, state + DODGE_REQUEST), 1);
            apply(&mut system, AIR_RETURN);
            assert_eq!(read_word(&mut system, state + DODGE_REQUEST), 0);
        }
    }

    #[test]
    fn battle_hooks_report_land_vs_air() {
        let mut system = System::new(crate::Config::default());
        system.memory.map(0x1400_0000, 0x2000_0000, 0x1000, Permission::RW, MemoryState::Private);
        system.aim_mouse = Some(AimMouse::default());
        assert!(system.aim_mouse.as_ref().unwrap().on_land());

        system.cpu.regs[0] = 0x1400_0000;
        system.cpu.regs[2] = 0;
        apply(&mut system, LOCAL_PAD);
        assert!(!system.aim_mouse.as_ref().unwrap().on_land());

        system.cpu.regs[2] = 1;
        apply(&mut system, LOCAL_PAD);
        assert!(system.aim_mouse.as_ref().unwrap().on_land());

        system.cpu.regs[5] = 0x1400_0200;
        system.cpu.regs[8] = 0x1400_0800;
        apply(&mut system, AIR_INPUT);
        assert!(!system.aim_mouse.as_ref().unwrap().on_land());
    }
}
