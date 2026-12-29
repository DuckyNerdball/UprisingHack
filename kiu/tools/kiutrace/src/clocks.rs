//! Finds what the game's memory counts at a steady pace, to compare between refresh rates: what times by the clock
//! advances as fast at any rate, and what counts updates or vblanks doesn't. `scripts/rate_check.py` compares them.
use std::fmt::Write as _;

use zakuro_common::VAddr;
use zakuro_core::{System, memory::Permission};

/// How many times memory is looked at, evenly spaced. A value must advance the same in each interval.
pub const LOOKS: usize = 5;

/// A value that advances steadily.
#[derive(Debug, PartialEq)]
pub struct Clock {
    pub address: VAddr,
    pub float: bool,
    pub first: f64,
    /// over all the looks together
    pub advance: f64,
}

/// The game's writable memory, one piece after another, with the address of each.
pub fn look(system: &mut System) -> Vec<(VAddr, Vec<u8>)> {
    let ranges: Vec<(VAddr, u32)> = system.memory.mappings().filter(|mapping| mapping.permission.contains(Permission::WRITE)).map(|mapping| (mapping.base, mapping.size)).collect();
    ranges
        .into_iter()
        .map(|(address, size)| {
            let mut bytes = vec![0; size as usize];
            system.memory.read_bytes(address, &mut bytes);
            (address, bytes)
        })
        .collect()
}

/// What advanced as much from each look to the next, within a twentieth. A step of the game may fall on either side of
/// a look, so what counts them can be one off.
pub fn steady(looks: &[Vec<(VAddr, Vec<u8>)>; LOOKS]) -> Vec<Clock> {
    let mut found = Vec::new();
    for (piece, (address, first)) in looks[0].iter().enumerate() {
        let others: Vec<&[u8]> = looks[1..].iter().filter_map(|look| look.get(piece).filter(|other| other.0 == *address && other.1.len() == first.len()).map(|other| &other.1[..])).collect();
        if others.len() != LOOKS - 1 {
            continue;
        }
        for (index, word) in first.as_chunks::<4>().0.iter().enumerate() {
            let words: [[u8; 4]; LOOKS] = std::array::from_fn(|look| if look == 0 { *word } else { others[look - 1].as_chunks().0[index] });
            if words.windows(2).any(|pair| pair[0] == pair[1]) {
                continue;
            }
            let floats = words.map(|word| f64::from(f32::from_le_bytes(word)));
            let whole = words.map(|word| f64::from(i32::from_le_bytes(word)));
            // small whole numbers read as floats next to nothing, and most floats as huge whole numbers
            let float = floats.iter().all(|value| value.is_finite() && (*value == 0.0 || (1e-6..1e9).contains(&value.abs())));
            let values = if float { floats } else { whole };
            let steps: Vec<f64> = values.windows(2).map(|pair| pair[1] - pair[0]).collect();
            let mean = steps.iter().sum::<f64>() / steps.len() as f64;
            let slack = if float { mean.abs() / 20.0 } else { (mean.abs() / 20.0).max(1.0) };
            if (float || mean.abs() >= 8.0) && steps.iter().all(|step| (step - mean).abs() <= slack) {
                found.push(Clock { address: address + index as u32 * 4, float, first: values[0], advance: mean * steps.len() as f64 });
            }
        }
    }
    found
}

pub fn table(clocks: &[Clock]) -> String {
    let mut text = String::from("address,kind,first,advance\n");
    for clock in clocks {
        let _ = writeln!(text, "{:08X},{},{},{}", clock.address, if clock.float { "float" } else { "whole" }, clock.first, clock.advance);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_advances_steadily_is_a_clock() {
        let looks = std::array::from_fn(|look| {
            let t = look as f32;
            let words = [
                (1.5 + 15.0 * t).to_le_bytes(),          // a timer in seconds or frames
                (100 - 30 * look as i32).to_le_bytes(),  // counts down
                (t * t).to_le_bytes(),                   // speeds up
                7u32.to_le_bytes(),                      // stands still
                (2 * look as i32).to_le_bytes(),         // too few to tell
            ];
            vec![(0x0800_0000, words.concat())]
        });
        let found = steady(&looks);
        assert_eq!(
            found,
            [
                Clock { address: 0x0800_0000, float: true, first: 1.5, advance: 60.0 },
                Clock { address: 0x0800_0004, float: false, first: 100.0, advance: -120.0 },
            ]
        );
        assert_eq!(table(&found), "address,kind,first,advance\n08000000,float,1.5,60\n08000004,whole,100,-120\n");
    }
}
