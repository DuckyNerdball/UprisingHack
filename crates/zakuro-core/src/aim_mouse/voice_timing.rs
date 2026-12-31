//! When the subtitles change with another cartridge's voices.
//!
//! A stage's script (`stage/json.arc`, `json/02.json`) gives each line two
//! times, `time` for the Japanese voices and `us_time` for the English ones,
//! and the same for `wait` and `auto_end`. All three cartridges have both. The
//! USA game's readers of them take the `us_` one where the script has it and
//! the other where it doesn't, so with Japanese voices they are to look for a
//! name no script has.

use super::region;
use crate::System;

/// where the readers' code keeps the names, and the first word of each:
/// `us_time` of a line and of a pause, `us_wait` of three readers and
/// `us_auto_end`. The code has no others.
const NAMES: [(u32, [u8; 4]); 6] = [
    (0x0081_78F8, *b"us_t"),
    (0x007F_07CC, *b"us_t"),
    (0x0082_8CC4, *b"us_w"),
    (0x0082_B99C, *b"us_w"),
    (0x0082_DC1C, *b"us_w"),
    (0x0082_DAF0, *b"us_a"),
];

/// the word in the game, and the one that leaves the name unknown
fn words((at, name): (u32, [u8; 4])) -> (u32, u32, u32) {
    let [_, rest @ ..] = name;
    let unknown = [b'-', rest[0], rest[1], rest[2]];
    (at, u32::from_le_bytes(name), u32::from_le_bytes(unknown))
}

/// the words by their place in this build, (at, the game's, with Japanese voices)
pub(crate) fn code(build: region::Build) -> impl Iterator<Item = (u32, u32, u32)> {
    NAMES.into_iter().map(words).map(move |(at, own, unknown)| (build.game(at), own, unknown))
}

/// times the subtitles by the Japanese voices, from the start of the game. A
/// save state is left as it is: the game keeps where each of its files is, so
/// one saved with other voices plays on with those, and has their names.
pub(crate) fn follow_japanese(system: &mut System) {
    let words: Vec<_> = code(system.build).collect();
    if words.iter().any(|&(at, own, _)| super::read_word(system, at) != own) {
        log::warn!("the subtitles keep the English voices' times: the game's code isn't the one they're known in");
        return;
    }
    for (at, _, unknown) in words {
        system.memory.write32_privileged(at, unknown);
    }
}

/// whether the game a state has, as `word` reads it, plays with the Japanese voices
pub(crate) fn japanese(system: &System, word: impl Fn(u32) -> Option<u32>) -> bool {
    super::language_folders(system.kernel.program_id).is_some() && code(system.build).all(|(at, _, unknown)| word(at) == Some(unknown))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_letter_of_a_name_changes() {
        for (_, own, unknown) in code(region::Build::Usa) {
            let (own, unknown) = (own.to_le_bytes(), unknown.to_le_bytes());
            assert_eq!((own[0], unknown[0]), (b'u', b'-'));
            assert_eq!(own[1..], unknown[1..]);
        }
    }
}
