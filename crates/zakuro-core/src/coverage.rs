//! counts what a title w/ a recompiled lib still runs in the interpreter, and why
//! off unless a tool asks, see System::coverage

use std::collections::HashMap;

/// a stretch of interpreted instrs, by where it starts
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Start {
    /// odd for Thumb
    pub at: u32,
    /// the lib has code here but not the budget for its next block
    pub declined: bool,
}

/// how often a stretch ran and the instrs it took
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Count {
    pub times: u64,
    pub instructions: u64,
}

#[derive(Default)]
pub struct Coverage {
    pub stretches: HashMap<Start, Count>,
    /// single instrs the code handed over, by addr
    pub handed: HashMap<u32, u64>,
    current: Option<Start>,
}

/// why the lib has no code to run at an addr
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Gap {
    /// no func it knows takes the addr in
    Unknown,
    /// in a func it has, but nothing starts there
    Inside,
    /// in a func the host stops in, or whose code changed
    Stopped,
}

impl Coverage {
    /// the lib ran some code, whatever's interpreted next is a new stretch
    pub fn library_ran(&mut self) {
        self.current = None;
    }

    pub fn interpreted(&mut self, at: u32, declined: bool) {
        // declining again w/o having run anything is still the same stretch
        let start = *self.current.get_or_insert(Start { at, declined });
        let count = self.stretches.entry(start).or_default();
        if start.at == at {
            count.times += 1;
        }
        count.instructions += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stretch_lasts_until_the_library_runs() {
        let mut coverage = Coverage::default();
        for at in [0x100, 0x104, 0x108] {
            coverage.interpreted(at, at == 0x100);
        }
        coverage.library_ran();
        coverage.interpreted(0x200, false);
        assert_eq!(coverage.stretches[&Start { at: 0x100, declined: true }], Count { times: 1, instructions: 3 });
        assert_eq!(coverage.stretches[&Start { at: 0x200, declined: false }], Count { times: 1, instructions: 1 });
    }
}
