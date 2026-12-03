//! The hooks name the USA cartridge's addresses. Another build's code is laid
//! out apart from it, so every address that crosses between the hooks and the
//! running game goes through here, one way or the other: what the game hands
//! the hooks (the pc, the lr, a vtable read from memory) by `usa`, what the
//! hooks hand the game (a jump, a call, a word read or written at a fixed
//! address) by `game`. Data and bss are where they are in both builds.
//!
//! The European table is generated (`kiu/scripts/region_map.py rust`), each
//! address in it checked in kiu/analysis/eur-hooks.md.

mod eur;

use super::{EUR_PROGRAM_ID, PROGRAM_ID, UNDUB_PROGRAM_ID};
use crate::System;

/// whose code is running, as far as the hooks' addresses go
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Build {
    /// the USA cartridge's code, the addresses the hooks name; the Undub's is the same
    #[default]
    Usa,
    /// the European cartridge's
    Eur,
}

/// a USA code address with no European one: a hook never stops, jumps or calls there
const NOWHERE: u32 = u32::MAX;

/// the game image: text and rodata are laid out apart, data and bss are not; past it the heap and the rest, which no build moves
const IMAGE: std::ops::Range<u32> = 0x0010_0000..0x00F3_6000;

impl Build {
    /// the build of a title the hooks run on, none for one they don't know
    pub fn of(program_id: u64) -> Option<Build> {
        match program_id {
            PROGRAM_ID | UNDUB_PROGRAM_ID => Some(Build::Usa),
            EUR_PROGRAM_ID => Some(Build::Eur),
            _ => None,
        }
    }

    /// the running game's address of the USA address
    pub fn game(self, usa: u32) -> u32 {
        match self {
            Build::Usa => usa,
            Build::Eur => translate(eur::USA_TO_EUR, usa),
        }
    }

    /// the USA address of the running game's address
    pub fn usa(self, game: u32) -> u32 {
        match self {
            Build::Usa => game,
            Build::Eur => translate(eur::EUR_TO_USA, game),
        }
    }
}

/// by the range the address is in; one outside the image stays as it is, one
/// in it but in no range goes nowhere, so it can't pass for another address
fn translate(ranges: &[(u32, u32, i32)], address: u32) -> u32 {
    if !IMAGE.contains(&address) {
        return address;
    }
    let index = ranges.partition_point(|&(start, _, _)| start <= address);
    match index.checked_sub(1).map(|index| ranges[index]) {
        Some((_, end, delta)) if address < end => address.wrapping_add_signed(delta),
        _ => NOWHERE,
    }
}

/// the running game's address of a USA one
pub(crate) fn game(system: &System, usa: u32) -> u32 {
    system.build.game(usa)
}

/// the USA address of one the running game has
pub(crate) fn usa(system: &System, game: u32) -> u32 {
    system.build.usa(game)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usa_code_is_its_own() {
        for address in [0x0010_0000, 0x0060_D66C, 0x00CE_C2B8, 0x00D6_36C4, 0x1400_0000] {
            assert_eq!(Build::Usa.game(address), address);
            assert_eq!(Build::Usa.usa(address), address);
        }
    }

    // rows of kiu/analysis/eur-hooks.md across the image: text in a segment,
    // text in a block the linker moved, a jump table, rodata at both its
    // shifts, data and bss
    #[test]
    fn european_addresses_are_the_mapped_ones_and_go_back() {
        for (usa, eur) in [
            (0x0060_D66C, 0x0060_D7B8),
            (0x0092_F408, 0x0092_F5A0),
            (0x0035_06C4, 0x0035_075C),
            (0x00A0_1FC8, 0x00A0_224C),
            (0x0048_A7E4, 0x0048_A87C),
            (0x00CA_2730, 0x00CA_2730),
            (0x00CE_C2B8, 0x00CE_C358),
            (0x00D2_0080, 0x00D2_0120),
            (0x00D6_36C4, 0x00D6_36C4),
            (0x00E6_F98C, 0x00E6_F98C),
        ] {
            assert_eq!(Build::Eur.game(usa), eur, "{usa:#010x}");
            assert_eq!(Build::Eur.usa(eur), usa, "{eur:#010x}");
        }
        // a return address after a mapped call goes along with it
        assert_eq!(Build::Eur.game(0x00A3_5AF4 + 4), Build::Eur.game(0x00A3_5AF4) + 4);
    }

    #[test]
    fn the_heap_is_left_alone_and_the_unmapped_goes_nowhere() {
        assert_eq!(Build::Eur.usa(0x1400_0000), 0x1400_0000);
        assert_eq!(Build::Eur.game(0x0800_1234), 0x0800_1234);
        assert_eq!(Build::Eur.game(0x0010_0000), NOWHERE);
    }

    #[test]
    fn the_ranges_are_sorted_and_apart() {
        for ranges in [eur::USA_TO_EUR, eur::EUR_TO_USA] {
            for pair in ranges.windows(2) {
                assert!(pair[0].0 < pair[0].1 && pair[0].1 <= pair[1].0, "{:x?}", pair);
            }
        }
    }
}
