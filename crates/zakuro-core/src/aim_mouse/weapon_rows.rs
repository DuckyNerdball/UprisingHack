//! An eighth Row for the Armory's weapon list, while the menus are on the
//! top screen.
//!
//! The list's view keeps eight Rows of art and words (`mov r1, #8` at
//! 0x0017B254) and shows seven of them: the bottom screen has the page bar
//! where the eighth would be, and the game leaves it as the spare one a
//! drag scrolls in. The port's Board has room for it, so the view's setup
//! counts it as a Row, and so does each place the Weapons Screen compares
//! its weapons with seven or turns a page by them. The model has no ninth.
//!
//! The setup alone looks at where the menus are. The rest goes by the list
//! it made, so the two never disagree where the menus move while it is
//! open. Convert to Hearts shares the view and keeps its seven.
use super::*;

/// the Weapons Screen, where its view of the list is in it, and where the
/// view keeps the list
const WEAPONS: u32 = 0x00CE_E1E8;
const VIEW: u32 = 0x5C;
const VIEW_LIST: u32 = 0x24;
/// the Rows the view keeps, all of them shown
const ROWS: u32 = 8;
/// in the list: the Rows it keeps, and the last of them it shows
const KEPT: u32 = 0xC0;
const LAST_SHOWN: u32 = 0xC8;

/// the view's setup, with the view in r4: `sub r3, r3, #2`, the last Row
/// shown from the Rows kept; `sub r3, r2, #1`, the Rows its scroll bar goes
/// by; and `cmp r0, #7`, whether it needs one
const SETUP: u32 = 0x0023_EEF4;
const SETUP_BAR: u32 = 0x0023_EF7C;
const SETUP_FILLS: u32 = 0x0023_EF9C;
/// `cmp r2, #7` and `sub r3, r3, #7`, the Screen in r0: whether the arrows
/// have a page to go to
const ARROWS_FILL: u32 = 0x001F_BAC8;
const ARROWS_END: u32 = 0x001F_BAEC;
/// `cmp r0, #7`, the Screen in r4: whether a page turns
const PAGES_FILL: [u32; 3] = [0x001F_BCAC, 0x001F_BCC4, 0x001F_BD20];
/// `cmp r1, #7`, the Screen in r4: whether a touch on the list drags it
const DRAG_FILLS: u32 = 0x001C_7634;
/// the page bar's numbers, the Screen in r4: `add r3, r3, #6` on the first
/// Row shown, then the same on the weapons in r2, each to be divided by
/// seven
const PAGE_NUMBERS: u32 = 0x001C_6868;

/// the list class, the list in r4. A page turned, back and on: `sub r0, r0,
/// #1` and `sub r1, r0, #1`, the Rows it turns by from the Rows kept, and
/// `subge r0, r0, #2`, the last Row shown for a cursor past the end
const TURN_BACK: u32 = 0x0029_C6B0;
const TURN_ON: u32 = 0x0029_C6D0;
const TURN_END: u32 = 0x0029_C708;
/// `sub r1, r1, #1`, the Rows a press or a hold can be on from the Rows kept
const PRESSED: u32 = 0x0029_BDEC;
const HELD: u32 = 0x0029_C144;

/// the places, for `PLACES`
pub(super) const PLACES: [u32; 15] = [
    SETUP, SETUP_BAR, SETUP_FILLS, ARROWS_FILL, ARROWS_END, PAGES_FILL[0], PAGES_FILL[1], PAGES_FILL[2],
    DRAG_FILLS, PAGE_NUMBERS, TURN_BACK, TURN_ON, TURN_END, PRESSED, HELD,
];

/// Each place reads its number from a register the game loads again before
/// it needs it, so one more or less there is one Row more.
pub(super) fn apply(system: &mut System, pc: u32) {
    let regs = system.cpu.regs;
    let view = regs[4].wrapping_sub(VIEW);
    let (screen, register, change) = match pc {
        SETUP => {
            let on_top = system.aim_mouse.as_ref().is_some_and(|mouse| mouse.menus_on_top);
            if on_top && weapons(system, view) {
                system.cpu.regs[3] = regs[3].wrapping_add(1);
            }
            return;
        }
        PAGE_NUMBERS => {
            if shows_eight(system, regs[4]) {
                // what the game's (n + 6) / 7 takes to the pages of eight
                for register in [2, 3] {
                    system.cpu.regs[register] = regs[register].div_ceil(ROWS) * 7;
                }
            }
            return;
        }
        SETUP_BAR => (view, 2, 1),
        SETUP_FILLS => (view, 0, -1),
        ARROWS_FILL => (regs[0], 2, -1),
        ARROWS_END => (regs[0], 3, -1),
        DRAG_FILLS => (regs[4], 1, -1),
        TURN_BACK | TURN_ON | TURN_END => (shown(system, regs[4]), 0, 1),
        PRESSED | HELD => (shown(system, regs[4]), 1, 1),
        _ if PAGES_FILL.contains(&pc) => (regs[4], 0, -1),
        _ => return,
    };
    if shows_eight(system, screen) {
        system.cpu.regs[register] = regs[register].wrapping_add_signed(change);
    }
}

/// the Weapons Screen shown now, if the list is its own: the list class is
/// other Screens' too
fn shown(system: &mut System, list: u32) -> u32 {
    let screen = system.aim_mouse.as_ref().and_then(|mouse| mouse.menu_screen).map_or(0, |(_, screen, _)| screen);
    if weapons(system, screen) && read_word(system, screen + VIEW + VIEW_LIST) == list { screen } else { 0 }
}

fn weapons(system: &mut System, screen: u32) -> bool {
    system.memory.is_readable(screen, 4) && read_code(system, screen) == WEAPONS
}

/// whether it is the Weapons Screen, and `SETUP` gave its list the eighth
/// Row. With fewer weapons the list shows no more than there are.
fn shows_eight(system: &mut System, screen: u32) -> bool {
    if !weapons(system, screen) { return false; }
    let list = read_word(system, screen + VIEW + VIEW_LIST);
    system.memory.is_readable(list + KEPT, 12)
        && read_word(system, list + KEPT) == ROWS && read_word(system, list + LAST_SHOWN) == ROWS - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: u32 = 0x1400_0000;
    const LIST: u32 = 0x1400_1000;

    /// the Weapons Screen (or another with the same view) with its list
    /// set up for `weapons`, and the menus on top or not
    fn listed(vtable: u32, weapons: u32, on_top: bool) -> System {
        let mut system = System::new(crate::Config::default());
        system.memory.map(SCREEN, 0x2000_0000, 0x4000, crate::memory::Permission::RW, crate::memory::MemoryState::Private);
        system.memory.write_bytes(SCREEN, &vtable.to_le_bytes());
        system.memory.write_bytes(SCREEN + VIEW + VIEW_LIST, &LIST.to_le_bytes());
        system.aim_mouse = Some(AimMouse { menus_on_top: on_top, menu_screen: Some((19, SCREEN, 1)), ..AimMouse::default() });
        // `sub r3, r3, #2`, then the list's setup takes the least of that
        // and the last weapon
        system.cpu.regs[4] = SCREEN + VIEW;
        system.cpu.regs[3] = ROWS;
        apply(&mut system, SETUP);
        let last = (system.cpu.regs[3] - 2).min(weapons - 1);
        system.memory.write_bytes(LIST + KEPT, &ROWS.to_le_bytes());
        system.memory.write_bytes(LIST + LAST_SHOWN, &last.to_le_bytes());
        system
    }

    fn after(system: &mut System, pc: u32, owner: (usize, u32), register: usize, value: u32) -> u32 {
        system.cpu.regs[owner.0] = owner.1;
        system.cpu.regs[register] = value;
        apply(system, pc);
        system.cpu.regs[register]
    }

    #[test]
    fn eight_weapons_fill_a_page_on_the_top_screen() {
        let mut system = listed(WEAPONS, 60, true);
        assert_eq!(read_word(&mut system, LIST + LAST_SHOWN), 7);
        // what is compared with seven tells eight from nine
        for (pc, owner, register) in [
            (SETUP_FILLS, (4, SCREEN + VIEW), 0), (ARROWS_FILL, (0, SCREEN), 2), (DRAG_FILLS, (4, SCREEN), 1),
            (PAGES_FILL[0], (4, SCREEN), 0), (PAGES_FILL[1], (4, SCREEN), 0), (PAGES_FILL[2], (4, SCREEN), 0),
        ] {
            assert_eq!([8, 9].map(|weapons| after(&mut system, pc, owner, register, weapons) > 7), [false, true], "{pc:08X}");
        }
        assert_eq!(after(&mut system, ARROWS_END, (0, SCREEN), 3, 60) - 7, 52, "the last page's first Row");
        assert_eq!(after(&mut system, TURN_BACK, (4, LIST), 0, 8) - 1, 8);
        assert_eq!(after(&mut system, TURN_ON, (4, LIST), 0, 8) - 1, 8);
        assert_eq!(after(&mut system, TURN_END, (4, LIST), 0, 8) - 2, 7);
    }

    #[test]
    fn the_page_numbers_count_pages_of_eight() {
        let mut system = listed(WEAPONS, 60, true);
        for (first, weapons, page, pages) in [(0, 60, 1, 8), (8, 60, 2, 8), (52, 60, 8, 8), (0, 8, 1, 1), (1, 9, 2, 2)] {
            system.cpu.regs[4] = SCREEN;
            system.cpu.regs[3] = first;
            system.cpu.regs[2] = weapons;
            apply(&mut system, PAGE_NUMBERS);
            let [first, weapons] = [3, 2].map(|register| (system.cpu.regs[register] + 6) / 7);
            assert_eq!((first + 1, weapons), (page, pages));
        }
    }

    #[test]
    fn other_lists_keep_the_games_rows() {
        // the bottom screen, Convert to Hearts, and fewer weapons than fill it
        for (vtable, weapons, on_top) in [(WEAPONS, 60, false), (0x00CE_EBFC, 60, true), (WEAPONS, 7, true)] {
            let mut system = listed(vtable, weapons, on_top);
            assert_eq!(read_word(&mut system, LIST + LAST_SHOWN), 6);
            assert_eq!(after(&mut system, ARROWS_FILL, (0, SCREEN), 2, 8), 8);
            assert_eq!(after(&mut system, TURN_ON, (4, LIST), 0, 8), 8);
            assert_eq!(after(&mut system, PAGE_NUMBERS, (4, SCREEN), 2, 60), 60);
        }
        // another Screen's list of the same class
        let mut system = listed(WEAPONS, 60, true);
        assert_eq!(after(&mut system, TURN_ON, (4, LIST + 0x1000), 0, 8), 8);
    }
}
