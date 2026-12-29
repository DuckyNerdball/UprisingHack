//! Where a refresh with the probe spends its time. It stands still until something starts it.
//! docs/reconstruction/r5-pacing.md has the results and explains the parts.
use std::cell::Cell;
use std::time::{Duration, Instant};

use zakuro_common::slow_frames;

/// What a refresh spends its time on. Each has only its own time, without what it calls of another.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    /// the game, the emulator, and the probe's look at each step
    Game,
    /// the probe at one of its sites
    Sites,
    /// reading a recorded mesh, or seeing that it is the same
    Models,
    /// reading its material
    Materials,
    /// following a command list to its draws
    Lists,
    /// having the emulator's GPU write back what a list reads
    Sync,
    /// reading and hashing a texture, or seeing that it is the same
    Textures,
    /// kiu-adapter making scenes
    Adapter,
}

pub const PARTS: usize = Part::Adapter as usize + 1;

/// A stopwatch that runs for one part at a time.
struct Watch {
    part: Cell<Part>,
    since: Cell<Option<Instant>>,
    spent: Cell<[Duration; PARTS]>,
}

thread_local! {
    static WATCH: Watch = const { Watch { part: Cell::new(Part::Game), since: Cell::new(None), spent: Cell::new([Duration::ZERO; PARTS]) } };
}

impl Watch {
    fn switch(&self, part: Part) -> Part {
        let before = self.part.replace(part);
        // it stands still unless something measures
        if let Some(since) = self.since.get() {
            let now = Instant::now();
            let mut spent = self.spent.get();
            spent[before as usize] += now - since;
            self.spent.set(spent);
            self.since.set(Some(now));
        }
        before
    }
}

/// Counts time for `part` until what it gives is dropped.
#[must_use]
pub fn enter(part: Part) -> Within {
    Within(WATCH.with(|watch| watch.switch(part)), slow_frames::span(slow_frames::Kind::Probe, part as u32, 0))
}

pub struct Within(Part, #[allow(dead_code, reason = "ends when dropped")] slow_frames::Span);

impl Drop for Within {
    fn drop(&mut self) {
        WATCH.with(|watch| watch.switch(self.0));
    }
}

/// Starts the watch.
pub fn start() {
    WATCH.with(|watch| {
        watch.spent.set([Duration::ZERO; PARTS]);
        watch.since.set(Some(Instant::now()));
    });
}

/// Stops it, and gives each part's time.
pub fn stop() -> [Duration; PARTS] {
    WATCH.with(|watch| {
        watch.switch(watch.part.get());
        watch.since.set(None);
        watch.spent.get()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_does_not_count_what_it_calls() {
        let nap = Duration::from_millis(5);
        start();
        std::thread::sleep(nap);
        {
            let _lists = enter(Part::Lists);
            std::thread::sleep(nap);
            {
                let _adapter = enter(Part::Adapter);
                std::thread::sleep(nap * 4);
            }
            std::thread::sleep(nap);
        }
        let spent = stop();
        let [game, lists, adapter] = [Part::Game, Part::Lists, Part::Adapter].map(|part| spent[part as usize]);
        assert!(game >= nap && lists >= nap * 2 && adapter >= nap * 4, "{spent:?}");
        assert!(lists < adapter && game < adapter, "{spent:?}");
        // and it stands still again
        drop(enter(Part::Sync));
        assert_eq!(WATCH.with(|watch| watch.spent.get()), spent);
    }
}
