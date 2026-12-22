//! Dims the speakers' portraits on the top screen while the player, or the
//! second object the game tests, is behind them, as the game dims its health
//! bar and score.
//!
//! The game's own test (0x00A321A0) works out each object's box on screen
//! and moves the level of every region a box overlaps. `BOXES` is where it
//! has the boxes and is about to go through the regions, so the portraits
//! are tested there against the same boxes, by the same time step, and
//! whatever keeps the game from testing keeps them from it too. The levels
//! are the port's: nothing is added to the game's list of regions, which a
//! saved state would keep.
use super::*;

/// in 0x00A321A0, `ldr r6, [r4, #0x138]` before the loop over the regions:
/// r5 the boxes, up to two, each four floats (left, top, right, bottom) from
/// sp + 0x18, and s16 the game time step.
pub(super) const BOXES: u32 = 0x00A3_250C;

/// what the game's own regions fall and rise by in a second (their +0x20)
const SPEED: f32 = 1.0 / 0.3;

/// how much of the 256-pixel tile, from its top, is empty above a speaker
const EMPTY_TOP: f32 = 64.0 / 256.0;

/// left, top, right and bottom, in the top screen's 400x240
type Edges = [f32; 4];

/// The portraits in the bottom left and bottom right corners, each side by
/// itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PortraitDim {
    /// 1 with nobody behind, 0 fully dimmed
    levels: [f32; 2],
    /// where the last top pass drew them, None for a side with none
    drawn: [Option<Edges>; 2],
}

impl Default for PortraitDim {
    fn default() -> Self {
        PortraitDim { levels: [1.0; 2], drawn: [None; 2] }
    }
}

impl PortraitDim {
    /// a top pass starts: what it draws is noted again
    pub(super) fn start_pass(&mut self) {
        self.drawn = [None; 2];
    }

    /// a speaker's sprite was placed, on the side given
    pub(super) fn placed(&mut self, side: usize, quad: &[u8]) {
        if quad.chunks_exact(0x18).all(|vertex| vertex[0xF] == 0) {
            return;
        }
        let [left, top, right, bottom] = quad_bounds(quad);
        let top = top + (bottom - top) * EMPTY_TOP;
        self.drawn[side] = Some(match self.drawn[side] {
            Some(was) => [was[0].min(left), was[1].min(top), was[2].max(right), was[3].max(bottom)],
            None => [left, top, right, bottom],
        });
    }

    /// the alpha of a side's portrait, over its own
    pub(super) fn alpha(&self, side: usize) -> f32 {
        0.2 + 0.8 * self.levels[side]
    }

    /// one update of the game, `seconds` long
    fn advance(&mut self, boxes: &[Edges], seconds: f32) {
        let step = if seconds.is_finite() { seconds.max(0.0) * SPEED } else { 0.0 };
        for (level, drawn) in self.levels.iter_mut().zip(self.drawn) {
            *level = match drawn {
                None => 1.0,
                Some(portrait) if boxes.iter().any(|object| overlap(portrait, *object)) => (*level - step).max(0.0),
                Some(_) => (*level + step).min(1.0),
            };
        }
    }
}

fn overlap(a: Edges, b: Edges) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// An object's box, as wide as the object on a top screen `narrower` times
/// narrower across than the console's. The game takes its half height for
/// its half width too, which is right only at the console's shape.
fn fit_width([left, top, right, bottom]: Edges, narrower: f32) -> Edges {
    let (middle, half) = ((left + right) * 0.5, (right - left) * 0.5 / narrower);
    [middle - half, top, middle + half, bottom]
}

pub(super) fn apply(system: &mut System, pc: u32) {
    if pc != BOXES || system.aim_mouse.is_none() {
        return;
    }
    let count = (system.cpu.regs[5] as usize).min(2);
    let at = system.cpu.regs[13] + 0x18;
    let seconds = f32::from_bits(system.cpu.vfp.regs[16]);
    let mut boxes = [[0.0; 4]; 2];
    for (index, edge) in boxes[..count].iter_mut().flatten().enumerate() {
        *edge = f32::from_bits(read_word(system, at + index as u32 * 4));
    }
    let Some(aim_mouse) = &mut system.aim_mouse else { return };
    // as widen_view has the lens
    let narrower = aim_mouse.widen / aim_mouse.top_size().stretch();
    let boxes = boxes.map(|edges| fit_width(edges, narrower));
    aim_mouse.portrait_dim.advance(&boxes[..count], seconds);
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;
    /// the player's box flying in the middle, the bottom left and the bottom
    /// right corner, as the game has them at 5:3 (Chapter 1's air battle)
    const MIDDLE: Edges = [180.5, 102.5, 219.5, 141.5];
    const LEFT: Edges = [-10.3, 209.0, 31.1, 250.3];
    const RIGHT: Edges = [369.0, 209.0, 410.4, 250.3];

    /// a 256-pixel tile placed at half size, as place_portraits does
    fn tile(side: usize, widen: f32, alpha: u8) -> Vec<u8> {
        let (x, width) = ([0.0, 400.0 - 128.0 / widen][side], 128.0 / widen);
        let mut quad = vec![0u8; 0x60];
        for (vertex, (x, y)) in [(x, 112.0), (x + width, 112.0), (x, 240.0), (x + width, 240.0)].into_iter().enumerate() {
            set(&mut quad, vertex * 0x18, x);
            set(&mut quad, vertex * 0x18 + 4, y);
            quad[vertex * 0x18 + 0xF] = alpha;
        }
        quad
    }

    fn both(widen: f32) -> PortraitDim {
        let mut dim = PortraitDim::default();
        dim.placed(0, &tile(0, widen, 255));
        dim.placed(1, &tile(1, widen, 255));
        dim
    }

    #[test]
    fn a_portrait_dims_to_a_fifth_in_three_tenths_and_back_by_itself() {
        let mut dim = both(1.0);
        for _ in 0..9 { dim.advance(&[LEFT], DT); }
        assert!((dim.alpha(0) - 0.6).abs() < 0.001, "{dim:?}");
        for _ in 0..10 { dim.advance(&[LEFT], DT); }
        assert!((dim.alpha(0) - 0.2).abs() < 0.001, "{dim:?}");
        assert_eq!(dim.alpha(1), 1.0, "the other side stays");
        for _ in 0..9 { dim.advance(&[MIDDLE, RIGHT], DT); }
        assert!((dim.alpha(0) - 0.6).abs() < 0.001 && (dim.alpha(1) - 0.6).abs() < 0.001, "either object counts: {dim:?}");
        let held = dim;
        dim.advance(&[RIGHT], 0.0);
        assert_eq!(dim, held, "time stopped");
        dim.advance(&[RIGHT], f32::NAN);
        assert_eq!(dim, held);
        for _ in 0..20 { dim.advance(&[], DT); }
        assert_eq!([dim.alpha(0), dim.alpha(1)], [1.0; 2], "the game tests nobody in a cutscene");
    }

    #[test]
    fn only_the_visible_part_of_a_portrait_drawn_counts() {
        // above the speaker's head, in the tile's empty top
        let above = [40.0, 100.0, 80.0, 143.0];
        let head = [40.0, 100.0, 80.0, 145.0];
        let mut dim = both(1.0);
        dim.advance(&[above], DT);
        assert_eq!(dim.alpha(0), 1.0);
        dim.advance(&[head], DT);
        assert!(dim.alpha(0) < 1.0);
        // no portrait there any more, or one faded out: the next starts whole
        dim.start_pass();
        dim.placed(0, &tile(0, 1.0, 0));
        dim.advance(&[LEFT], DT);
        assert_eq!(dim.alpha(0), 1.0);
    }

    #[test]
    fn a_wider_screen_tests_the_narrower_portrait_and_object() {
        // 5:3, 16:9 and 21:9: the object's box is as many screen pixels
        // across as it is high, and dims where it meets the portrait
        for aspect in [5.0f32 / 3.0, 16.0 / 9.0, 21.0 / 9.0] {
            let widen = aspect * 0.6;
            let edge = 128.0 / widen;
            let half = 20.0 / widen;
            for (middle, dims) in [(edge + half - 1.0, true), (edge + half + 1.0, false)] {
                let object = fit_width([middle - 20.0, 200.0, middle + 20.0, 240.0], widen);
                assert!((object[2] - object[0] - half * 2.0).abs() < 0.001);
                let mut dim = both(widen);
                dim.advance(&[object], DT);
                assert_eq!(dim.alpha(0) < 1.0, dims, "aspect {aspect}, middle {middle}");
                let mirrored = [400.0 - object[2], object[1], 400.0 - object[0], object[3]];
                let mut dim = both(widen);
                dim.advance(&[mirrored], DT);
                assert_eq!(dim.alpha(1) < 1.0, dims, "aspect {aspect}, right");
            }
        }
    }

    /// The hook's registers and stack, and a portrait's own fade.
    #[test]
    fn the_games_boxes_dim_the_portrait_over_its_own_fade() {
        use crate::memory::{MemoryState, Permission};
        let mut system = System::new(crate::Config::default());
        let context = 0x1400_0000u32;
        let quad = context + 0x3400;
        system.memory.map(context, 0x2000_0000, 0x4000, Permission::RW, MemoryState::Private);
        let put = |system: &mut System, at: u32, value: u32| system.memory.write_bytes(at, &value.to_le_bytes());
        system.aim_mouse = Some(AimMouse { context: Some(context), portrait_scale: 0.5, ..AimMouse::default() });
        put(&mut system, context + 0x38, quad + 0x60);
        put(&mut system, context + 0x3C, 1);
        let draw = |system: &mut System| {
            system.cpu.regs[0] = context;
            // the tile by the bottom screen's left edge, half faded in
            for (vertex, (x, y)) in [(0.0f32, -16.0f32), (256.0, -16.0), (0.0, 240.0), (256.0, 240.0)].into_iter().enumerate() {
                let at = quad + vertex as u32 * 0x18;
                put(system, at, x.to_bits());
                put(system, at + 4, y.to_bits());
                put(system, at + 0xC, 0x80FF_FFFF);
            }
            system.aim_mouse.as_mut().unwrap().portrait_dim.start_pass();
            place_portraits(system, 1.0);
            read_word(system, quad + 0xC)
        };
        assert_eq!(draw(&mut system), 0x80FF_FFFF);
        let stack = context + 0x2000;
        for (index, edge) in LEFT.into_iter().enumerate() {
            put(&mut system, stack + 0x18 + index as u32 * 4, edge.to_bits());
        }
        system.cpu.regs[13] = stack;
        system.cpu.regs[5] = 1;
        system.cpu.vfp.regs[16] = 0.5f32.to_bits();
        apply(&mut system, BOXES);
        assert_eq!(draw(&mut system), 0x19FF_FFFF, "a fifth of its own alpha");
        // Together's HUD is not dimmed
        put(&mut system, context + hud_display::VERSUS_HUD, 1);
        assert_eq!(draw(&mut system), 0x80FF_FFFF);
        put(&mut system, context + hud_display::VERSUS_HUD, 0);
        // a loaded state starts whole
        system.aim_mouse.as_mut().unwrap().reset_portraits_after_load();
        assert_eq!(draw(&mut system), 0x80FF_FFFF);
    }
}
