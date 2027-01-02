//! Keeps what was made of guest memory for as long as that memory stays the same.
//!
//! Nothing here guesses: what was read is held against memory each time, which is much cheaper than hashing and
//! decoding it again.
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;

use super::System;

/// pictures after which something unused is let go, as kiu-adapter does with what it has
const PATIENCE: u64 = 240;

/// Guest memory that can be read without a trace.
pub trait Guest {
    /// The bytes from an address to the end of its page, or to where memory cannot be read.
    fn rest(&self, address: u32) -> Option<&[u8]>;
    fn word(&self, address: u32) -> Option<u32>;
}

impl Guest for System {
    fn rest(&self, address: u32) -> Option<&[u8]> {
        self.memory.plain_page(address)
    }

    fn word(&self, address: u32) -> Option<u32> {
        self.memory.plain_read32(address)
    }
}

pub fn bytes(guest: &impl Guest, start: u32, size: u32) -> Option<Vec<u8>> {
    start.checked_add(size)?;
    let size = size as usize;
    #[cfg(test)]
    tests::count(size);
    let mut bytes = Vec::with_capacity(size);
    while bytes.len() < size {
        let rest = guest.rest(start + bytes.len() as u32)?;
        bytes.extend_from_slice(&rest[..rest.len().min(size - bytes.len())]);
    }
    Some(bytes)
}

/// Whether memory still has these bytes.
pub fn is_same(guest: &impl Guest, start: u32, bytes: &[u8]) -> bool {
    let mut at = 0;
    while at < bytes.len() {
        let Some(rest) = guest.rest(start.wrapping_add(at as u32)) else { return false };
        let size = rest.len().min(bytes.len() - at);
        #[cfg(test)]
        tests::count(size);
        if rest[..size] != bytes[at..at + size] {
            return false;
        }
        at += size;
    }
    true
}

/// All that something was made of, in the order it was read. If memory still gives the same to each read, making it again
/// would read the same and give the same.
#[derive(Default)]
pub struct Trail {
    words: Vec<(u32, Option<u32>)>,
    blocks: Vec<(u32, Vec<u8>)>,
}

impl Trail {
    pub fn is_same(&self, guest: &impl Guest) -> bool {
        self.words.iter().all(|&(address, word)| guest.word(address) == word) && self.blocks.iter().all(|(address, bytes)| is_same(guest, *address, bytes))
    }
}

/// Reads memory and writes down what it gave.
pub struct Reader<'a, G> {
    guest: &'a G,
    trail: RefCell<Trail>,
}

impl<'a, G: Guest> Reader<'a, G> {
    pub fn new(guest: &'a G) -> Reader<'a, G> {
        Reader { guest, trail: RefCell::default() }
    }

    pub fn word(&self, address: u32) -> Option<u32> {
        let word = self.guest.word(address);
        self.trail.borrow_mut().words.push((address, word));
        word
    }

    /// Nothing is kept of what cannot be read, so what is made without it must not be either.
    pub fn bytes(&self, start: u32, size: u32) -> Option<Vec<u8>> {
        let bytes = bytes(self.guest, start, size)?;
        self.trail.borrow_mut().blocks.push((start, bytes.clone()));
        Some(bytes)
    }

    pub fn into_trail(self) -> Trail {
        self.trail.into_inner()
    }
}

/// What was made, by where it came from.
pub struct Kept<K, V> {
    made: HashMap<K, (V, u64)>,
    pictures: u64,
}

impl<K, V> Default for Kept<K, V> {
    fn default() -> Kept<K, V> {
        Kept { made: HashMap::new(), pictures: 0 }
    }
}

impl<K: Hash + Eq + Clone, V> Kept<K, V> {
    /// What was made for `key`, if it still `holds`, and else what `make` gives now.
    pub fn get(&mut self, key: &K, holds: impl FnOnce(&V) -> bool, make: impl FnOnce() -> Option<V>) -> Option<&V> {
        let is_good = self.made.get(key).is_some_and(|(made, _)| holds(made));
        if !is_good {
            // what does not hold must not stay
            self.made.remove(key);
            self.made.insert(key.clone(), (make()?, 0));
        }
        let (made, used) = self.made.get_mut(key)?;
        *used = self.pictures;
        Some(made)
    }

    /// A picture is done.
    pub fn picture_done(&mut self) {
        self.pictures += 1;
        let pictures = self.pictures;
        self.made.retain(|_, (_, used)| *used + PATIENCE >= pictures);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        /// bytes read from guest memory, to copy or to compare them
        static READ: Cell<usize> = const { Cell::new(0) };
    }

    pub fn count(bytes: usize) {
        READ.set(READ.get() + bytes);
    }

    /// The probe's own, FNV-1a.
    fn hash(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xCBF2_9CE4_8422_2325, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3))
    }

    /// pages of 16 bytes from address 0, and none after them
    struct Pages(Vec<u8>);

    /// the same with the console's pages
    struct Large(Vec<u8>);

    impl Guest for Large {
        fn rest(&self, address: u32) -> Option<&[u8]> {
            let address = address as usize;
            self.0.get(address..(address / 0x1000 + 1) * 0x1000)
        }

        fn word(&self, address: u32) -> Option<u32> {
            Some(u32::from_le_bytes(self.rest(address)?.get(..4)?.try_into().ok()?))
        }
    }

    impl Guest for Pages {
        fn rest(&self, address: u32) -> Option<&[u8]> {
            let address = address as usize;
            self.0.get(address..(address / 16 + 1) * 16)
        }

        fn word(&self, address: u32) -> Option<u32> {
            Some(u32::from_le_bytes(self.rest(address)?.get(..4)?.try_into().ok()?))
        }
    }

    fn pages() -> Pages {
        Pages((0..64).collect())
    }

    #[test]
    fn bytes_go_over_pages_and_stop_where_memory_does() {
        let memory = pages();
        assert_eq!(bytes(&memory, 13, 30), Some((13..43).collect()));
        assert_eq!(bytes(&memory, 48, 16), Some((48..64).collect()));
        assert_eq!(bytes(&memory, 48, 17), None);
        assert_eq!(bytes(&memory, 100, 0), Some(vec![]));
        assert_eq!(bytes(&memory, u32::MAX, 2), None);
    }

    #[test]
    fn one_other_byte_is_noticed_wherever_it_is() {
        let mut memory = pages();
        let kept = bytes(&memory, 13, 30).unwrap();
        for at in 0..64 {
            memory.0[at] ^= 0x80;
            assert_eq!(is_same(&memory, 13, &kept), !(13..43).contains(&at), "{at}");
            memory.0[at] ^= 0x80;
        }
        memory.0.truncate(32);
        assert!(!is_same(&memory, 13, &kept));
    }

    #[test]
    fn a_trail_ends_with_any_change_to_what_was_read() {
        let mut memory = pages();
        let reader = Reader::new(&memory);
        // it leads to the block, and a word is not there
        assert_eq!(reader.word(4), Some(0x0706_0504));
        assert_eq!(reader.word(64), None);
        assert!(reader.bytes(20, 20).is_some());
        let trail = reader.into_trail();
        assert!(trail.is_same(&memory));
        for at in 0..64 {
            memory.0[at] ^= 1;
            assert_eq!(trail.is_same(&memory), !((4..8).contains(&at) || (20..40).contains(&at)), "{at}");
            memory.0[at] ^= 1;
        }
        memory.0.extend([0; 16]);
        assert!(!trail.is_same(&memory), "what was not there is now");
    }

    /// What a benchmark reads.
    #[derive(Clone, Copy, PartialEq)]
    enum Shape {
        /// bytes that are hashed as they are
        Texture,
        /// a header that points to its bytes, as a mesh does to its vertices. It takes the first 16 bytes
        Mesh,
    }

    /// a mesh's header: how many bytes it has, and how far after the header they are
    fn read_mesh(reader: &Reader<impl Guest>, at: u32) -> Option<u64> {
        let (size, offset) = (reader.word(at)?, reader.word(at + 4)?);
        reader.bytes(at + offset, size).map(|bytes| hash(&bytes) ^ u64::from(size))
    }

    #[derive(Default)]
    struct Caches {
        textures: Kept<u32, (Vec<u8>, u64)>,
        meshes: Kept<u32, (Trail, u64)>,
        /// a strategy that must fail: what was at an address once is there for ever
        places: HashMap<u32, u64>,
    }

    fn key(memory: &Large, shape: Shape, at: u32, size: u32) -> u64 {
        match shape {
            Shape::Texture => hash(&bytes(memory, at, size).unwrap()),
            Shape::Mesh => read_mesh(&Reader::new(memory), at).unwrap(),
        }
    }

    fn kept_key(memory: &Large, caches: &mut Caches, shape: Shape, at: u32, size: u32) -> u64 {
        match shape {
            Shape::Texture => {
                let read = || bytes(memory, at, size).map(|bytes| (hash(&bytes), bytes)).map(|(key, bytes)| (bytes, key));
                caches.textures.get(&at, |(bytes, _)| is_same(memory, at, bytes), read).unwrap().1
            }
            Shape::Mesh => {
                let read = || {
                    let reader = Reader::new(memory);
                    let key = read_mesh(&reader, at)?;
                    Some((reader.into_trail(), key))
                };
                caches.meshes.get(&at, |(trail, _)| trail.is_same(memory), read).unwrap().1
            }
        }
    }

    const TOTAL: u32 = 0x20_0000;
    const HEADER: u32 = 16;

    fn fill(shape: Shape, size: u32, seed: u32) -> Vec<u8> {
        let mut bytes: Vec<u8> = (0..TOTAL).map(|i| (i.wrapping_add(seed).wrapping_mul(0x9E37_79B1) >> 24) as u8).collect();
        if shape == Shape::Mesh {
            for mesh in bytes.chunks_mut(size as usize) {
                mesh[..4].copy_from_slice(&(size / 2).to_le_bytes());
                mesh[4..8].copy_from_slice(&HEADER.to_le_bytes());
            }
        }
        bytes
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Case {
        Unchanged,
        AllChanged,
        FewChanged,
        PointersMoved,
        ReloadedSame,
        ReloadedOther,
    }

    impl Case {
        fn name(self) -> &'static str {
            match self {
                Case::Unchanged => "unchanged",
                Case::AllChanged => "a byte of each changed",
                Case::FewChanged => "a byte of one in 32 changed",
                Case::PointersMoved => "only the pointers changed",
                Case::ReloadedSame => "reloaded with the same",
                Case::ReloadedOther => "reloaded with others, and back",
            }
        }

        /// What happens before a round.
        fn apply(self, memory: &mut Large, shape: Shape, size: u32, round: u32) {
            let first = if shape == Shape::Mesh { HEADER } else { 0 };
            let used = if shape == Shape::Mesh { size / 2 } else { size };
            let byte = first + (round * 7919) % used;
            match self {
                Case::Unchanged => {}
                Case::AllChanged => (byte..TOTAL).step_by(size as usize).for_each(|at| memory.0[at as usize] ^= 1),
                Case::FewChanged => (byte..TOTAL).step_by(size as usize * 32).for_each(|at| memory.0[at as usize] ^= 1),
                Case::PointersMoved => (4..TOTAL).step_by(size as usize).for_each(|at| memory.0[at as usize] ^= 4),
                // it is other memory of the computer too
                Case::ReloadedSame => memory.0 = memory.0.clone(),
                Case::ReloadedOther => memory.0 = fill(shape, size, round % 2),
            }
        }
    }

    /// The time and the bytes of both strategies in each round, and how many keys by address alone were wrong.
    struct Measured {
        always: Vec<f64>,
        kept: Vec<f64>,
        read: [usize; 2],
        stale: usize,
    }

    /// Panics if a kept key is not what reading everything gives.
    fn compare(shape: Shape, case: Case, size: u32, rounds: u32) -> Measured {
        let mut memory = Large(fill(shape, size, 0));
        let mut caches = Caches::default();
        let places = || (0..TOTAL).step_by(size as usize);
        for at in places() {
            let key = kept_key(&memory, &mut caches, shape, at, size);
            caches.places.insert(at, key);
        }
        let time = |what: &mut dyn FnMut() -> Vec<u64>| {
            READ.set(0);
            let started = std::time::Instant::now();
            let keys = std::hint::black_box(what());
            (keys, started.elapsed().as_secs_f64() * 1000.0, READ.get())
        };
        let mut measured = Measured { always: Vec::new(), kept: Vec::new(), read: [0; 2], stale: 0 };
        for round in 1..=rounds {
            case.apply(&mut memory, shape, size, round);
            // each goes first as often, since the first one brings memory into the processor's cache
            let mut always = None;
            if round % 2 == 0 {
                always = Some(time(&mut || places().map(|at| key(&memory, shape, at, size)).collect()));
            }
            let kept = time(&mut || places().map(|at| kept_key(&memory, &mut caches, shape, at, size)).collect());
            let always = always.unwrap_or_else(|| time(&mut || places().map(|at| key(&memory, shape, at, size)).collect()));
            assert_eq!(kept.0, always.0, "stale: {} {size} in round {round}", case.name());
            measured.stale += places().zip(&always.0).filter(|(at, key)| caches.places[at] != **key).count();
            measured.always.push(always.1);
            measured.kept.push(kept.1);
            measured.read = [measured.read[0] + always.2, measured.read[1] + kept.2];
        }
        measured
    }

    fn cases(shape: Shape) -> Vec<Case> {
        let all = [Case::Unchanged, Case::AllChanged, Case::FewChanged, Case::PointersMoved, Case::ReloadedSame, Case::ReloadedOther];
        all.into_iter().filter(|&case| shape == Shape::Mesh || case != Case::PointersMoved).collect()
    }

    #[test]
    fn kept_keys_are_never_stale_and_those_by_address_are() {
        for shape in [Shape::Texture, Shape::Mesh] {
            for case in cases(shape) {
                let stale = compare(shape, case, 0x1_0000, 4).stale;
                assert_eq!(stale == 0, matches!(case, Case::Unchanged | Case::ReloadedSame), "{case:?}");
            }
        }
    }

    /// `cargo test --release -p kiutrace reuse_costs -- --ignored --nocapture`
    #[test]
    #[ignore = "a benchmark"]
    fn reuse_costs() {
        const ROUNDS: u32 = 100;
        let spread = |times: &mut Vec<f64>| {
            times.sort_by(f64::total_cmp);
            let at = |share: usize| times[(times.len() * share).div_ceil(100) - 1];
            format!("{:.2} / {:.2}", at(50), at(95))
        };
        println!("{ROUNDS} rounds each, p50 / p95 in ms, KiB read in a round, wrong keys in all rounds");
        println!("| Resources | Case | Always | Kept | Always, KiB | Kept, KiB | Kept, stale | By address, stale |");
        println!("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |");
        for (shape, name) in [(Shape::Texture, "textures"), (Shape::Mesh, "meshes")] {
            for size in [0x1000, 0x1_0000, 0x8_0000u32] {
                for case in cases(shape) {
                    let Measured { mut always, mut kept, read, stale } = compare(shape, case, size, ROUNDS);
                    let [one, other] = read.map(|bytes| (bytes / ROUNDS as usize) >> 10);
                    let count = TOTAL / size;
                    println!("| {count} {name} in {} KiB | {} | {} | {} | {one} | {other} | 0 | {stale} of {} |", size >> 10, case.name(), spread(&mut always), spread(&mut kept), count * ROUNDS);
                }
            }
        }
    }

    #[test]
    fn things_are_made_once_until_they_change_or_go_unused() {
        let mut kept = Kept::default();
        assert_eq!(kept.get(&1, |_| panic!("nothing to hold"), || Some(10)), Some(&10));
        assert_eq!(kept.get(&1, |_| true, || panic!("it holds")), Some(&10));
        assert_eq!(kept.get(&1, |_| false, || Some(11)), Some(&11));
        // one that cannot be made any more is gone
        assert_eq!(kept.get(&1, |_| false, || None), None);
        assert_eq!(kept.get(&1, |_| panic!("nothing to hold"), || Some(12)), Some(&12));
        for _ in 0..PATIENCE {
            kept.picture_done();
        }
        assert_eq!(kept.made.len(), 1);
        kept.picture_done();
        assert!(kept.made.is_empty());
    }
}
