//! Follows the images that the game draws itself and reads later, such as the words of its subtitles, counters and
//! results. It puts these together once, at the console's size, from the font's letters. What is known here is how, so
//! that the renderer can do it again at the size of its picture.
//! docs/reconstruction/ui-rendering.md explains it.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use kiu_engine::geometry::TextureKey;
use kiu_engine::overlay::{OverlayBatch, ScreenQuad};
use kiu_engine::ui::{Composition, bounds, contains};

/// Draws of one image that count. The words of a whole menu are about 60.
const MOST_STEPS: usize = 256;
/// Images followed at a time.
const MOST_IMAGES: usize = 16;
/// Refreshes until memory has what was drawn.
const LATE: u64 = 3;

/// The image a draw goes to, as its registers have it, and the part of it the draw can change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub address: u32,
    pub size: [u32; 2],
    /// left, first row, width and rows of the viewport, in pixels
    view: [f32; 4],
    clip: Option<[f32; 4]>,
}

impl Target {
    /// None unless it is an image of 8 bits a channel that a texture unit can read as it is.
    pub fn of(registers: &[u32]) -> Option<Target> {
        let size = [registers[0x11E] & 0x7FF, (registers[0x11E] >> 12 & 0x3FF) + 1];
        let is_texture = size.iter().all(|side| side.is_power_of_two() && (8..=1024).contains(side));
        // the format's number is in the upper half, and a depth test needs more than the image
        if !is_texture || registers[0x117] >> 16 & 7 != 0 || registers[0x107] & 1 != 0 {
            return None;
        }
        let signed = |value: u32| (((value & 0x3FF) << 22) as i32 >> 22) as f32;
        let [rows, width] = super::resources::viewport(registers);
        let clip = (registers[0x065] & 3 == 3).then(|| {
            let [first, last] = [0x066, 0x067].map(|at| [registers[at] & 0x3FF, registers[at] >> 16 & 0x3FF]);
            [first[0] as f32, first[1] as f32, last[0] as f32 + 1.0, last[1] as f32 + 1.0]
        });
        let all = [0.0, 0.0, size[0] as f32, size[1] as f32];
        Some(Target {
            address: registers[0x11D] << 3,
            size,
            view: [signed(registers[0x068]), signed(registers[0x068] >> 16), width, rows],
            clip: clip.filter(|&clip| !contains(clip, all)),
        })
    }

    /// Where the projection's first two rows put a place, in the image's pixels from its first row.
    pub fn place(&self, rows: [[f32; 4]; 2], place: [f32; 4]) -> [f32; 2] {
        let [across, down] = rows.map(|row| row.iter().zip(place).map(|(a, b)| a * b).sum::<f32>());
        let [left, first, width, height] = self.view;
        [left + (across + 1.0) / 2.0 * width, first + (down + 1.0) / 2.0 * height]
    }

    /// The only part a draw can change, if that is not all of the image.
    pub fn clip(&self) -> Option<[f32; 4]> {
        self.clip
    }
}

#[derive(Default)]
struct Followed {
    size: [u32; 2],
    steps: Vec<OverlayBatch>,
    /// when the last one was drawn
    drawn: u64,
    /// what memory had when the image was read last, and whether more was drawn since
    base: Option<TextureKey>,
    is_newer: bool,
    made: Option<Arc<Composition>>,
}

/// The images by their address.
#[derive(Default)]
pub struct Composer {
    images: HashMap<u32, Followed>,
}

impl Composer {
    pub fn has(&self, address: u32) -> bool {
        self.images.contains_key(&address)
    }

    /// Whether any of the images was made from this texture.
    pub fn reads(&self, texture: TextureKey) -> bool {
        let mut steps = self.images.values().flat_map(|image| &image.steps);
        steps.any(|step| step.texture == Some(texture))
    }

    /// Has the draws that read a texture read another in its place, which shows the same.
    pub fn replace(&mut self, old: TextureKey, new: TextureKey) {
        for image in self.images.values_mut() {
            for step in image.steps.iter_mut().filter(|step| step.texture == Some(old)) {
                (step.texture, image.made) = (Some(new), None);
            }
        }
    }

    /// The game draws on an image. What cannot be read leaves nothing of it known.
    pub fn draw(&mut self, target: &Target, frame: u64, step: Option<OverlayBatch>) {
        let Some(step) = step else {
            self.images.remove(&target.address);
            return;
        };
        if !self.images.contains_key(&target.address) && self.images.len() >= MOST_IMAGES {
            let oldest = self.images.iter().min_by_key(|(_, image)| image.drawn).map(|(&at, _)| at);
            oldest.map(|at| self.images.remove(&at));
        }
        let image = self.images.entry(target.address).or_default();
        if image.size != target.size {
            *image = Followed { size: target.size, ..Followed::default() };
        }
        if step.replaces() {
            image.forget_under(&step);
        }
        image.steps.push(step);
        if image.steps.len() > MOST_STEPS {
            image.steps.clear();
        }
        (image.drawn, image.is_newer, image.made) = (frame, true, None);
    }

    /// How the image that these quads read was made, if all they show of it was drawn since it is followed. `base` is
    /// what memory has. `keep` has a texture stay, and says if it is still there.
    pub fn read(
        &mut self,
        address: u32,
        size: [u32; 2],
        frame: u64,
        base: TextureKey,
        quads: &[ScreenQuad],
        mut keep: impl FnMut(TextureKey) -> bool,
    ) -> Option<Arc<Composition>> {
        let image = self.images.get_mut(&address).filter(|image| image.size == size)?;
        if image.base != Some(base) {
            // memory has a draw some time after its commands. Any other change is not the GPU's.
            let is_drawn = image.is_newer || frame <= image.drawn + LATE;
            if image.base.is_some() && !is_drawn {
                self.images.remove(&address);
                return None;
            }
            (image.base, image.made) = (Some(base), None);
        }
        image.is_newer = false;
        let made = image.made.get_or_insert_with(|| {
            static MADE: AtomicU64 = AtomicU64::new(0);
            let id = MADE.fetch_add(1, Ordering::Relaxed);
            Arc::new(Composition { id, size, base, steps: image.steps.clone() })
        });
        if quads.is_empty() || !quads.iter().all(|quad| made.covers(&quad.uvs)) {
            return None;
        }
        let made = made.clone();
        // each is used, so all of them are asked
        let lost = made.textures().filter(|&key| key != base && !keep(key)).count();
        if lost > 0 {
            self.images.remove(&address);
            return None;
        }
        Some(made)
    }
}

impl Followed {
    /// Takes out what this step leaves nothing of.
    fn forget_under(&mut self, step: &OverlayBatch) {
        let over: Vec<_> = step.quads.iter().map(|quad| bounds(quad.corners)).collect();
        for old in &mut self.steps {
            let is_changed = old.writes.iter().zip(step.writes).all(|(&old, new)| new || !old);
            if is_changed {
                old.quads.retain(|quad| !over.iter().any(|&over| contains(over, bounds(quad.corners))));
            }
        }
        self.steps.retain(|old| !old.quads.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiu_engine::material::Material;
    use kiu_engine::ui::Content;

    const AT: u32 = 0x1810_0000;
    const SIZE: [u32; 2] = [512, 128];

    fn target() -> Target {
        let mut registers = vec![0; 0x300];
        (registers[0x11D], registers[0x11E]) = (AT >> 3, 0x0107_F200);
        // half of 512 and of 128, as the GPU's floats of 24 bits
        (registers[0x41], registers[0x43]) = (0x47_0000, 0x45_0000);
        Target::of(&registers).unwrap()
    }

    fn quad([left, top, right, bottom]: [f32; 4]) -> ScreenQuad {
        let corners = [[left, top], [right, top], [left, bottom], [right, bottom]];
        ScreenQuad { corners, uvs: corners.map(|[x, y]| [x / 512.0, y / 128.0]), colors: [[1.0; 4]; 4] }
    }

    /// Clears a box, or puts letters in it.
    fn step(place: [f32; 4], texture: Option<u64>) -> OverlayBatch {
        let blending = if texture.is_some() { 0x7676 << 16 } else { 0x0101 << 16 };
        let material = Material::decode(|register| match register {
            0x080 => texture.is_some().into(),
            0x082 => 256 << 16 | 256,
            0x100 => 0x100,
            0x101 => blending,
            0x107 => 0x100,
            _ => 0,
        });
        OverlayBatch {
            texture: texture.map(TextureKey),
            content: Content::default(),
            material: material.unwrap().filter().unwrap(),
            screen: [512.0, 128.0],
            clip: None,
            writes: [true, false, false, false],
            quads: vec![quad(place)],
            after: None,
        }
    }

    const BOX: [f32; 4] = [0.0, 0.0, 100.0, 20.0];

    fn drawn(composer: &mut Composer, frame: u64, place: [f32; 4]) {
        composer.draw(&target(), frame, Some(step(place, None)));
        composer.draw(&target(), frame, Some(step([place[0] + 1.0, place[1] + 1.0, place[2] - 1.0, place[3] - 1.0], Some(7))));
    }

    fn read(composer: &mut Composer, frame: u64, base: u64, place: [f32; 4]) -> Option<Arc<Composition>> {
        composer.read(AT, SIZE, frame, TextureKey(base), &[quad(place)], |_| true)
    }

    #[test]
    fn a_target_is_an_image_that_can_be_read() {
        let found = target();
        assert_eq!((found.address, found.size, found.clip()), (AT, SIZE, None));
        let rows = [[1.0 / 256.0, 0.0, 0.0, -1.0], [0.0, -1.0 / 64.0, 0.0, 1.0]];
        assert_eq!(found.place(rows, [0.0, 0.0, 0.0, 1.0]), [0.0, 128.0]);
        assert_eq!(found.place(rows, [512.0, 28.0, 0.0, 1.0]), [512.0, 100.0]);
        // a depth test, another format, and the top screen's size
        for (register, value) in [(0x107, 1), (0x117, 2 << 16), (0x11E, 0x001F_F100 & 0x3F_FFFF | 0xF0)] {
            let mut registers = vec![0; 0x300];
            registers[0x11E] = 0x0107_F200;
            registers[register] = value;
            assert_eq!(Target::of(&registers), None);
        }
    }

    #[test]
    fn words_are_known_by_the_draws_since_their_box_was_cleared() {
        let mut composer = Composer::default();
        drawn(&mut composer, 1, BOX);
        let made = read(&mut composer, 1, 50, BOX).unwrap();
        assert_eq!((made.size, made.base, made.steps.len()), (SIZE, TextureKey(50), 2));
        assert_eq!(made.textures().collect::<Vec<_>>(), [TextureKey(50), TextureKey(7)]);
        // the same as long as nothing changes, so it is drawn once
        assert!(Arc::ptr_eq(&made, &read(&mut composer, 2, 50, BOX).unwrap()));
        // other words in the same place take the old ones out
        drawn(&mut composer, 9, BOX);
        let other = read(&mut composer, 9, 50, BOX).unwrap();
        assert_eq!(other.steps.len(), 2);
        assert_ne!(other.id, made.id);
        // words elsewhere leave them
        drawn(&mut composer, 10, [0.0, 40.0, 100.0, 60.0]);
        assert_eq!(read(&mut composer, 10, 50, BOX).unwrap().steps.len(), 4);
    }

    #[test]
    fn what_was_drawn_before_stays_the_games() {
        let mut composer = Composer::default();
        assert_eq!(read(&mut composer, 1, 50, BOX), None);
        drawn(&mut composer, 1, BOX);
        assert_eq!(read(&mut composer, 1, 50, [0.0, 0.0, 101.0, 20.0]), None);
        assert_eq!(composer.read(AT, [256, 256], 1, TextureKey(50), &[quad(BOX)], |_| true), None);
        assert!(read(&mut composer, 1, 50, BOX).is_some());
    }

    #[test]
    fn a_change_that_no_draw_made_ends_it() {
        let mut composer = Composer::default();
        drawn(&mut composer, 1, BOX);
        assert!(read(&mut composer, 1, 50, BOX).is_some());
        // the GPU is done later than its commands are read
        assert_eq!(read(&mut composer, 3, 51, BOX).unwrap().base, TextureKey(51));
        assert_eq!(read(&mut composer, 30, 52, BOX), None);
        assert_eq!(read(&mut composer, 31, 52, BOX), None);
        // long unread, but drawn on since
        drawn(&mut composer, 40, BOX);
        assert!(read(&mut composer, 90, 53, BOX).is_some());
    }

    #[test]
    fn words_get_a_finer_sheet_that_comes_late() {
        let mut composer = Composer::default();
        drawn(&mut composer, 1, BOX);
        let before = read(&mut composer, 1, 50, BOX).unwrap();
        assert!(composer.reads(TextureKey(7)));
        composer.replace(TextureKey(7), TextureKey(8));
        assert!(!composer.reads(TextureKey(7)));
        let after = read(&mut composer, 2, 50, BOX).unwrap();
        assert_eq!(after.textures().collect::<Vec<_>>(), [TextureKey(50), TextureKey(8)]);
        assert_ne!(after.id, before.id);
        // another sheet's leaves it as it is
        composer.replace(TextureKey(7), TextureKey(9));
        assert!(Arc::ptr_eq(&after, &read(&mut composer, 3, 50, BOX).unwrap()));
    }

    #[test]
    fn a_draw_that_cannot_be_read_or_a_lost_sheet_ends_it() {
        let mut composer = Composer::default();
        drawn(&mut composer, 1, BOX);
        composer.draw(&target(), 1, None);
        assert_eq!(read(&mut composer, 1, 50, BOX), None);
        drawn(&mut composer, 2, BOX);
        assert_eq!(composer.read(AT, SIZE, 2, TextureKey(50), &[quad(BOX)], |_| false), None);
        assert_eq!(read(&mut composer, 2, 50, BOX), None);
        // too many draws to be worth it
        for _ in 0..=MOST_STEPS {
            composer.draw(&target(), 3, Some(step([1.0, 1.0, 9.0, 9.0], Some(7))));
        }
        assert_eq!(read(&mut composer, 3, 50, BOX), None);
    }
}
