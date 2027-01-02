//! The game's 2D sprite batch, and what keeps it within its bounds.
//!
//! A frame's sprites go into one half of a buffer that holds 400 in a battle.
//! The game never checks that: more go on into the other half, or into the
//! index table behind both. Every sprite is drawn with that table, and it is
//! written once, so all 2D stays broken from then on.

use super::{System, flushed_quads, get, read_word};

const SPRITE: u32 = 0x60;
/// where the halves are from the buffer's start, and the index table
const FIRST_HALF: u32 = 0x20;
const INDEX_TABLE: u32 = 0x28;
const CAPACITY: u32 = 0x18;
/// the address of the first half
const VERTICES: u32 = 0x2C;
/// where the next sprite goes, how many there are, and how many are flushed
const END: u32 = 0x38;
const COUNT: u32 = 0x3C;
const FLUSHED: u32 = 0x40;
/// a sprite's six indices
const CORNERS: [u32; 6] = [0, 1, 2, 1, 3, 2];

/// The most sprites a frame can have.
pub(super) fn capacity(system: &mut System, batch: u32) -> u32 {
    read_word(system, batch + CAPACITY)
}

fn set_pending(system: &mut System, batch: u32, end: u32, count: u32) {
    system.memory.write_bytes(batch + END, &end.to_le_bytes());
    system.memory.write_bytes(batch + COUNT, &count.to_le_bytes());
}

/// Leaves out what is about to be flushed if it doesn't fit, and mends the
/// index table if it was written over, now or before a state was saved.
pub(super) fn guard(system: &mut System) {
    let batch = system.cpu.regs[0];
    let capacity = capacity(system, batch);
    let (count, flushed) = (read_word(system, batch + COUNT), read_word(system, batch + FLUSHED));
    let is_over = count > capacity && count > flushed && capacity > 0;
    if is_over {
        let end = read_word(system, batch + END);
        set_pending(system, batch, end.wrapping_sub((count - flushed) * SPRITE), flushed);
    }
    if is_over || flushed == 0 {
        mend(system, batch, capacity);
    }
}

fn mend(system: &mut System, batch: u32, capacity: u32) {
    let table = read_word(system, batch + VERTICES)
        .wrapping_sub(read_word(system, batch + FIRST_HALF))
        .wrapping_add(read_word(system, batch + INDEX_TABLE));
    let index = |i: u32| ((i / 6 * 4 + CORNERS[i as usize % 6]) as u16).to_le_bytes();
    let first: Vec<u8> = (0..6).flat_map(index).collect();
    let mut now = [0; 12];
    system.memory.read_bytes(table, &mut now);
    // what runs over starts with the first one
    if now[..] == first[..] || !(1..=1024).contains(&capacity) || !system.memory.is_writable(table, capacity * 12) {
        return;
    }
    let whole: Vec<u8> = (0..capacity * 6).flat_map(index).collect();
    system.memory.write_bytes(table, &whole);
    log::warn!("the sprites ran over their index table at {table:08X}, it is written again");
}

/// Takes the sprites that are placed off the screen out of what is about to
/// be flushed, and gives their number. A flush of none draws nothing and
/// leaves its state to the next.
pub(super) fn drop_hidden(system: &mut System) -> u32 {
    let batch = system.cpu.regs[0];
    let Some((at, quads)) = flushed_quads(system) else { return 0 };
    let is_hidden = |quad: &[u8]| (0..SPRITE as usize).step_by(0x18).all(|corner| get(quad, corner) < -5000.0 && get(quad, corner + 4) < -5000.0);
    let kept: Vec<u8> = quads.chunks_exact(SPRITE as usize).filter(|quad| !is_hidden(quad)).flatten().copied().collect();
    let dropped = (quads.len() - kept.len()) as u32 / SPRITE;
    if dropped > 0 {
        let count = read_word(system, batch + COUNT);
        system.memory.write_bytes(at, &kept);
        set_pending(system, batch, at + kept.len() as u32, count - dropped);
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;

    const BATCH: u32 = 0x1400_0000;
    const BUFFER: u32 = BATCH + 0x100;
    const HALF: u32 = 4 * SPRITE;
    const TABLE: u32 = BUFFER + 2 * HALF;

    /// a batch of four sprites a half, `count` of them made and `flushed` drawn
    fn batch(count: u32, flushed: u32) -> System {
        let mut system = System::new(crate::Config::default());
        system.memory.map(BATCH, 0x2000_0000, 0x1000, crate::memory::Permission::RW, crate::memory::MemoryState::Private);
        system.cpu.regs[0] = BATCH;
        let words = [(CAPACITY, 4), (FIRST_HALF, 0), (INDEX_TABLE, 2 * HALF), (VERTICES, BUFFER), (END, BUFFER + count * SPRITE), (COUNT, count), (FLUSHED, flushed)];
        for (field, value) in words {
            system.memory.write_bytes(BATCH + field, &u32::to_le_bytes(value));
        }
        system
    }

    fn table(system: &mut System) -> Vec<u16> {
        let mut bytes = [0; 48];
        system.memory.read_bytes(TABLE, &mut bytes);
        bytes.chunks_exact(2).map(|index| u16::from_le_bytes([index[0], index[1]])).collect()
    }

    #[test]
    fn a_batch_that_runs_over_is_cut_and_its_table_written_again() {
        let mut system = batch(6, 3);
        guard(&mut system);
        assert_eq!((read_word(&mut system, BATCH + COUNT), read_word(&mut system, BATCH + END)), (3, BUFFER + 3 * SPRITE));
        assert_eq!(table(&mut system), [0, 1, 2, 1, 3, 2, 4, 5, 6, 5, 7, 6, 8, 9, 10, 9, 11, 10, 12, 13, 14, 13, 15, 14]);

        let mut full = batch(4, 3);
        guard(&mut full);
        assert_eq!(read_word(&mut full, BATCH + COUNT), 4, "a full one is fine");
    }

    #[test]
    fn hidden_sprites_make_room() {
        let mut system = batch(3, 0);
        for (sprite, x) in [10.0f32, -10000.0, 30.0].into_iter().enumerate() {
            for corner in 0..4 {
                let at = BUFFER + sprite as u32 * SPRITE + corner * 0x18;
                system.memory.write_bytes(at, &x.to_le_bytes());
                system.memory.write_bytes(at + 4, &x.to_le_bytes());
            }
        }
        assert_eq!(drop_hidden(&mut system), 1);
        assert_eq!((read_word(&mut system, BATCH + COUNT), read_word(&mut system, BATCH + END)), (2, BUFFER + 2 * SPRITE));
        assert_eq!(f32::from_bits(read_word(&mut system, BUFFER + SPRITE)), 30.0);
        assert_eq!(drop_hidden(&mut system), 0);
    }
}
