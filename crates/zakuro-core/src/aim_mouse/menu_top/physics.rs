use super::*;

// Collision solving uses a shared, unscaled canvas. Each rendered button's
// translation is expressed in that canvas; the common artwork scale cancels.
pub(super) struct PhysicsCall {
    return_pc: u32,
    bodies: Vec<(u32, [f32; 2])>,
    bounds: Vec<(u32, Vec<u8>)>,
}

pub(super) fn collision_delta(system: &mut System, body: u32) -> Option<([f32; 2], f32)> {
    if body == 0 || !system.memory.is_readable(body, 0xdc) { return None; }
    let part = read_word(system, body + 0x50);
    let name_at = read_word(system, part + 0x24);
    let name = c_string(system, name_at);
    let place = system.aim_mouse.as_ref()?.menu_top.parts.iter()
        .find(|part| !part.top && part.model == Some(name.as_str()))?.place;
    let scale = place.to[2] / place.from[2];
    Some(([(place.to[0] - place.from[0] * scale) / (10.0 * scale),
        -(place.to[1] - place.from[1] * scale) / (10.0 * scale)], scale))
}

pub(super) fn shift_collision_body(system: &mut System, body: u32, delta: [f32; 2]) {
    let shift = |system: &mut System, at: u32| {
        for axis in 0..2 {
            let at = at + axis as u32 * 4;
            let value = f32::from_bits(read_word(system, at)) + delta[axis];
            system.memory.write_bytes(at, &value.to_le_bytes());
        }
    };
    shift(system, body + 0x68);
    shift(system, body + 0x74);
    let mut vertex = read_word(system, body + 0x58);
    for _ in 0..128 {
        if vertex == 0 || !system.memory.is_readable(vertex, 0x4c) { break; }
        shift(system, vertex + 0x1c);
        shift(system, vertex + 0x28);
        vertex = read_word(system, vertex + 0x48);
    }
    let mut auxiliary = read_word(system, body + 0x4c);
    for _ in 0..128 {
        if auxiliary == 0 || !system.memory.is_readable(auxiliary, 0x4c) { break; }
        shift(system, auxiliary + 0x28);
        auxiliary = read_word(system, auxiliary + 0x48);
    }
    let mut joint = read_word(system, body + 0x64);
    for _ in 0..128 {
        if joint == 0 || !system.memory.is_readable(joint, 0x70) { break; }
        shift(system, joint + 0x58);
        joint = read_word(system, joint + 0x6c);
    }
}

pub(crate) fn physics(system: &mut System, pc: u32) {
    // Native-to-interpreter calls consume the entry instruction. Stop
    // after the register push, where all arguments are still unchanged.
    let follow_drag = pc == 0x0025EF84;
    let return_pc = match pc { 0x002A3374 | 0x002A3470 | 0x002A34C8 => pc + 4, _ => region::usa(system, system.cpu.regs[14]) };
    let pc = match pc {
        0x0025EF84 => 0x00A38510,
        0x00A390F0 => 0x00A390EC, 0x00A3872C => 0x00A38728,
        0x00A38514 => 0x00A38510, 0x002A3374 | 0x002A3470 => 0x002F0770,
        0x002A34C8 => 0x002F0DEC,
        0x00A390EC | 0x00A38728 | 0x00A38510 | 0x002F0770 | 0x002F0DEC => return,
        _ => pc,
    };
    if matches!(pc, 0x00A390EC | 0x00A38728 | 0x00A38510) {
        log::debug!("drag hook {pc:08X}, screen {:?}", system.aim_mouse.as_ref().and_then(|mouse| mouse.menu_screen));
        let Some(mouse) = system.aim_mouse.as_ref().filter(|mouse| mouse.menus_on_top
            && mouse.menu_screen.is_some() && !mouse.menu_top.parts.is_empty()) else { return; };
        let host = if mouse.menu_top.grab.is_some() {
            if pc == 0x00A390EC || pc == 0x00A38728 {
                mouse.menu_press.as_ref().map(|press| press.pointer).or(mouse.pointer)
            } else { mouse.pointer }
        } else { None };
        if follow_drag && (host.is_none() || !mouse.menu_button_down) { return; }
        let (input, at) = (system.cpu.regs[0], system.cpu.regs[1]);
        let point = host.unwrap_or_else(|| (f32::from_bits(read_word(system, at)), f32::from_bits(read_word(system, at + 4))));
        if pc == 0x00A390EC {
            system.memory.write_bytes(at, &point.0.to_le_bytes());
            system.memory.write_bytes(at + 4, &point.1.to_le_bytes());
            return;
        }
        let body = read_word(system, input + 0x5fc);
        let joint = read_word(system, input + 0x600);
        if body == 0 || joint == 0 { return; }
        if collision_delta(system, body).is_none() { return; }
        let target = [(point.0 - 160.0) * 0.1, (120.0 - point.1) * 0.1];
        log::debug!("drag target {point:?} => {target:?}, body {body:08X}");
        let previous = system.aim_mouse.as_ref().unwrap().menu_top.drag_target;
        if pc == 0x00A38510 {
            if let Some((_, previous)) = previous.filter(|(old_joint, _)| *old_joint == joint) {
                for axis in 0..2 {
                    system.memory.write_bytes(body + 0x98 + axis as u32 * 4, &(previous[axis] - target[axis]).to_le_bytes());
                }
            }
        }
        system.aim_mouse.as_mut().unwrap().menu_top.drag_target = Some((joint, target));
        for axis in 0..2 {
            if pc == 0x00A38728 {
                let offset = target[axis] - f32::from_bits(read_word(system, body + 0x74 + axis as u32 * 4));
                system.memory.write_bytes(joint + 0xc + axis as u32 * 4, &offset.to_le_bytes());
            }
            for field in [0x5d8, 0x620, 0x62c] {
                system.memory.write_bytes(input + field + axis as u32 * 4, &target[axis].to_le_bytes());
            }
        }
        return;
    }
    if let Some(call) = system.aim_mouse.as_mut().and_then(|mouse|
        mouse.menu_top.physics.take_if(|call| call.return_pc == pc)) {
        for (body, delta) in call.bodies { shift_collision_body(system, body, [-delta[0], -delta[1]]); }
        put_back(system, &call.bounds);
        return;
    }
    if !matches!(pc, 0x002F0770 | 0x002F0DEC) { return; }
    let Some(mouse) = system.aim_mouse.as_ref().filter(|mouse| mouse.menus_on_top
        && mouse.menu_top.physics.is_none() && mouse.menu_screen.is_some()) else { return };
    let width = 400.0 * mouse.widen;
    let first = system.cpu.regs[1];
    let Some((delta, scale)) = collision_delta(system, first) else { return };
    let mut call = PhysicsCall { return_pc, bodies: vec![(first, delta)], bounds: Vec::new() };
    if pc == 0x002F0770 {
        let second = system.cpu.regs[2];
        let Some((delta, other_scale)) = collision_delta(system, second) else { return };
        if (scale - other_scale).abs() > 0.0001 { return; }
        call.bodies.push((second, delta));
    } else {
        let world = system.cpu.regs[0];
        let count = read_word(system, world + 4);
        if count > 32 { return; }
        for edge in 0..count {
            for offset in [0x3c, 0x48] {
                let at = world + edge * 0x24 + offset;
                let x = f32::from_bits(read_word(system, at));
                let y = f32::from_bits(read_word(system, at + 4));
                let values = [(x + 16.0) * width / (320.0 * scale) - 16.0,
                    y / scale + 12.0 - 12.0 / scale];
                let bytes: Vec<u8> = values.into_iter().flat_map(f32::to_le_bytes).collect();
                change(system, &mut call.bounds, at, &bytes);
            }
        }
    }
    for &(body, delta) in &call.bodies { shift_collision_body(system, body, delta); }
    system.aim_mouse.as_mut().unwrap().menu_top.physics = Some(call);
}

#[cfg(test)]
mod collision_tests {
    use super::*;

    #[test]
    fn explicit_navigation_uses_native_names_and_restores_defaults() {
        let mut system = System::new(crate::Config::default());
        system.memory.map(0x14000000, 0x20000000, 0x1000, crate::memory::Permission::RW, crate::memory::MemoryState::Private);
        let mut mouse = AimMouse { menus_on_top: true, menu_screen: Some((2, 1, 0)), ..AimMouse::default() };
        mouse.menu_top.parts = layout(2, 400.0).1;
        mouse.set_editor_navigation_link(7, NavigationDirection::Right, Some(2));
        system.aim_mouse = Some(mouse);
        for (node, next, hash) in [(0x14000100_u32, 0x14000300_u32, 0x2E49363F_u32),
            (0x14000300, 0x14000100, 0xE250C577)] {
            system.memory.write_bytes(node + 4, &next.to_le_bytes());
            system.memory.write_bytes(node + 0xc, &hash.to_le_bytes());
        }
        system.cpu.regs[0] = 0x14000100;
        system.cpu.regs[1] = 5;
        navigate(&mut system, 0x003506C4);
        assert_eq!((system.cpu.regs[0], system.cpu.regs[1]), (0x14000300, 9));
        system.aim_mouse.as_mut().unwrap().set_editor_navigation_link(7, NavigationDirection::Right, Some(7));
        system.cpu.regs[0] = 0x14000100;
        system.cpu.regs[1] = 5;
        navigate(&mut system, 0x003506C4);
        assert_eq!((system.cpu.regs[0], system.cpu.regs[1]), (0x14000100, 9));
        let mouse = system.aim_mouse.as_mut().unwrap();
        mouse.set_editor_navigation_link(7, NavigationDirection::Right, None);
        system.cpu.regs[0] = 0x14000100;
        system.cpu.regs[1] = 5;
        navigate(&mut system, 0x003506C4);
        assert_eq!((system.cpu.regs[0], system.cpu.regs[1]), (0x14000100, 5));
    }

    #[test]
    fn category_links_keep_back_return_and_locked_tiles() {
        let mut system = System::new(crate::Config::default());
        system.memory.map(0x14000000, 0x20000000, 0x1000, crate::memory::Permission::RW, crate::memory::MemoryState::Private);
        let object = 0x14000100;
        let mut mouse = AimMouse { menus_on_top: true, menu_screen: Some((20, object, 0)), ..AimMouse::default() };
        mouse.menu_top.parts = layout(20, 400.0).1;
        mouse.set_editor_navigation_link(CATEGORY_BACK, NavigationDirection::Up, Some(0));
        mouse.set_editor_navigation_link(0, NavigationDirection::Right, Some(1));
        mouse.set_editor_navigation_link(0, NavigationDirection::Down, Some(0));
        system.aim_mouse = Some(mouse);
        let step = |system: &mut System, from: u32, table: u32| {
            system.memory.write_bytes(object + CATEGORY, &from.to_le_bytes());
            system.cpu.regs[4] = u32::MAX;
            system.cpu.regs[5] = object;
            system.cpu.regs[6] = 0;
            system.cpu.regs[7] = table;
            system.cpu.regs[15] = CATEGORY_STEP;
            navigate(system, CATEGORY_STEP);
            (system.cpu.regs[4], system.cpu.regs[15])
        };
        // Back returns to its saved tile natively, so the link replaces that tile.
        assert_eq!(step(&mut system, CATEGORY_BACK as u32, 0x00CA2730), (0, CATEGORY_TAKE));
        assert_eq!(read_word(&mut system, object + CATEGORY_BEFORE), 0);
        // A tile the save has no weapons for stays unreachable.
        assert_eq!(step(&mut system, 0, 0x00CA2AA0), (u32::MAX, CATEGORY_STEP));
        assert_eq!(step(&mut system, 0, 0x00CA2E10), (u32::MAX, CATEGORY_NONE));
        assert_eq!(step(&mut system, 0, 0x00CA3180), (u32::MAX, CATEGORY_STEP));
    }

    #[test]
    fn main_board_collision_and_drag_follow_edited_placements() {
        let mut system = System::new(crate::Config::default());
        system.memory.map(0x14000000, 0x20000000, 0x10000, crate::memory::Permission::RW, crate::memory::MemoryState::Private);
        let mut mouse = AimMouse { menus_on_top: true, menu_screen: Some((2, 1, 0)), ..AimMouse::default() };
        mouse.menu_top.parts = layout(2, 400.0).1;
        let index = mouse.menu_top.parts.iter().position(|part| part.model == Some("MenTopBt0001")).unwrap();
        let mut place = mouse.menu_top.parts[index].place;
        place.to[0] += 100.0;
        mouse.set_editor_layer(index, place.to);
        system.aim_mouse = Some(mouse);
        let (body, part, name_at, joint, input, point) = (0x14000100, 0x14001000, 0x14002000, 0x14003000, 0x14004000, 0x14005000);
        system.memory.write_bytes(body + 0x50, &u32::to_le_bytes(part));
        system.memory.write_bytes(part + 0x24, &u32::to_le_bytes(name_at));
        system.memory.write_bytes(name_at, b"MenTopBt0001\0");
        system.memory.write_bytes(body + 0x74, &2.0_f32.to_le_bytes());
        system.cpu.regs[1] = body;
        system.cpu.regs[2] = body;
        system.cpu.regs[14] = 0x002A34CC;
        physics(&mut system, 0x002A34C8);
        let delta = (place.to[0] - place.from[0] * place.to[2] / place.from[2]) / (10.0 * place.to[2] / place.from[2]);
        assert!((f32::from_bits(read_word(&mut system, body + 0x74)) - 2.0 - delta).abs() < 0.001,
            "collision must use the edited Main Menu placement");
        physics(&mut system, 0x002A34CC);
        system.memory.write_bytes(input + 0x5fc, &u32::to_le_bytes(body));
        system.memory.write_bytes(input + 0x600, &u32::to_le_bytes(joint));
        system.memory.write_bytes(point, &681.0_f32.to_le_bytes());
        system.memory.write_bytes(point + 4, &122.0_f32.to_le_bytes());
        system.cpu.regs[0] = input;
        system.cpu.regs[1] = point;
        physics(&mut system, 0x00A3872C);
        assert!((f32::from_bits(read_word(&mut system, input + 0x5d8)) - 52.1).abs() < 0.001,
            "Main Menu drags must extend beyond the native bottom screen");
    }
    #[test]
    fn collision_space_matches_artwork_and_preserves_solver_motion() {
        let mut system = System::new(crate::Config::default());
        system.memory.map(0x14000000, 0x20000000, 0x10000, crate::memory::Permission::RW, crate::memory::MemoryState::Private);
        system.aim_mouse = Some(AimMouse { menus_on_top: true, menu_screen: Some((12, 1, 0)), ..AimMouse::default() });
        system.aim_mouse.as_mut().unwrap().menu_top.parts = layout(12, 400.0).1;
        for (body, part, name_at, name) in [(0x14000100, 0x14001000, 0x14002000, "MenSgHomeBt0001"), (0x14000300, 0x14001200, 0x14002200, "MenSgHomeBt0003")] {
            system.memory.write_bytes(body + 0x50, &u32::to_le_bytes(part));
            system.memory.write_bytes(part + 0x24, &u32::to_le_bytes(name_at));
            system.memory.write_bytes(name_at, name.as_bytes());
            system.memory.write_bytes(body + 0x74, &2.0_f32.to_le_bytes());
        }
        system.memory.write_bytes(0x14000164, &0x14003000_u32.to_le_bytes());
        system.memory.write_bytes(0x14003058, &2.0_f32.to_le_bytes());
        system.cpu.regs[1] = 0x14000100;
        system.cpu.regs[2] = 0x14000300;
        system.cpu.regs[14] = 0x002A3378;
        physics(&mut system, 0x002A3374);
        for body in [0x14000100, 0x14000300] {
            let (delta, _) = collision_delta(&mut system, body).unwrap();
            assert!((f32::from_bits(read_word(&mut system, body + 0x74)) - 2.0 - delta[0]).abs() < 0.0001);
        }
        let moved = f32::from_bits(read_word(&mut system, 0x14000174)) + 3.0;
        system.memory.write_bytes(0x14000174, &moved.to_le_bytes());
        physics(&mut system, 0x002A3378);
        assert!((f32::from_bits(read_word(&mut system, 0x14000174)) - 5.0).abs() < 0.0001);
        assert!((f32::from_bits(read_word(&mut system, 0x14000374)) - 2.0).abs() < 0.0001);
        assert!(system.aim_mouse.as_ref().unwrap().menu_top.physics.is_none());
        assert!((f32::from_bits(read_word(&mut system, 0x14003058)) - 2.0).abs() < 0.0001,
            "drag/spring anchors must return to native space too");
        let input = 0x14004000;
        system.memory.write_bytes(input + 0x5fc, &0x14000100_u32.to_le_bytes());
        system.memory.write_bytes(input + 0x600, &0x14003000_u32.to_le_bytes());
        system.memory.write_bytes(0x14005000, &681.0_f32.to_le_bytes());
        system.memory.write_bytes(0x14005004, &122.0_f32.to_le_bytes());
        system.cpu.regs[0] = input;
        system.cpu.regs[1] = 0x14005000;
        physics(&mut system, 0x00A3872C);
        assert!((f32::from_bits(read_word(&mut system, input + 0x5d8)) - 52.1).abs() < 0.0001,
            "a long PC drag must reach beyond the original 320-pixel screen");
        assert!((f32::from_bits(read_word(&mut system, input + 0x5dc)) + 0.2).abs() < 0.0001);
        system.memory.write_bytes(0x14005000, &(-120.0_f32).to_le_bytes());
        physics(&mut system, 0x00A38514);
        assert!((f32::from_bits(read_word(&mut system, input + 0x5d8)) + 28.0).abs() < 0.0001,
            "the drag target must also support the expanded canvas to the left");
        let mouse = system.aim_mouse.as_mut().unwrap();
        mouse.menu_top.grab = Some(0);
        mouse.menu_button_down = true;
        mouse.pointer = Some((900.0, 80.0));
        system.memory.write_bytes(0x14005000, &319.0_f32.to_le_bytes());
        physics(&mut system, 0x0025EF84);
        assert!((f32::from_bits(read_word(&mut system, input + 0x5d8)) - 74.0).abs() < 0.0001,
            "held drags must keep updating when the physical touch has reached its edge");
    }
}
