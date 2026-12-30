//! Dims what the port adds to the top screen in a battle while the player,
//! or the second object the game tests, is behind it, as the game dims its
//! health bar and score: the speakers' portraits, the illustration,
//! the pickup's box and the narration's line.
//!
//! The game's own test (0x00A321A0) works out each object's box on screen
//! and moves the level of every region a box overlaps. `BOXES` is where it
//! has the boxes and is about to go through the regions, so these are
//! tested there against the same boxes, by the same time step, and whatever
//! keeps the game from testing keeps them from it too. The levels are the
//! port's: nothing is added to the game's list of regions, which a saved
//! state would keep.
//!
//! The boxes are the player's and the reticle's, whose own is over twice as
//! wide as its ring, and the game's regions stay as big as the console's HUD
//! where the port draws it smaller. So the reticle's box is cut to its ring
//! and the health bar's and score's regions are tested here, as drawn, along
//! with what is mirrored beside each: the game is then left boxes that are
//! in just the regions found to have something behind them.
use super::*;

/// in 0x00A321A0, `ldr r6, [r4, #0x138]` before the loop over the regions:
/// r5 the boxes, up to two, each four floats (left, top, right, bottom) from
/// sp + 0x18, and s16 the game time step.
pub(super) const BOXES: u32 = 0x00A3_250C;

/// what the game's own regions fall and rise by in a second (their +0x20)
const SPEED: f32 = 1.0 / 0.3;

/// how much of a portrait's 256-pixel tile, from its top, is empty above the
/// speaker
const EMPTY_TOP: f32 = 64.0 / 256.0;

/// how much of the tile, from the side toward the middle of the screen, is
/// empty beside the speaker
const EMPTY_SIDE: f32 = 0.3;

/// the reticle's ring against the box the game gives it, the HUD (and the
/// reticle) at full size: about 23 pixels in 57
const RETICLE: f32 = 0.4;

/// left, top, right and bottom, in the top screen's 400x240
type Edges = [f32; 4];

/// What dims, each by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Element {
    /// the portraits in the bottom left and bottom right corners
    LeftPortrait,
    RightPortrait,
    Illustration,
    /// "You got treasure!", not the item held, which goes with the health bar
    Pickup,
    Narration,
}

const ELEMENTS: usize = Element::Narration as usize + 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TopDim {
    /// 1 with nobody behind, 0 fully dimmed
    levels: [f32; ELEMENTS],
    /// where the last top pass drew them, None for one it did not
    drawn: [Option<Edges>; ELEMENTS],
    /// the same for what is mirrored beside the health bar and the score,
    /// which has the game's level of its corner
    beside: [Option<Edges>; 2],
}

impl Default for TopDim {
    fn default() -> Self {
        TopDim { levels: [1.0; ELEMENTS], drawn: [None; ELEMENTS], beside: [None; 2] }
    }
}

impl TopDim {
    /// a top pass starts: what it draws is noted again, and what the last
    /// one did not draw starts whole
    pub(super) fn start_pass(&mut self) {
        self.beside = [None; 2];
        for (level, drawn) in self.levels.iter_mut().zip(&mut self.drawn) {
            if drawn.take().is_none() {
                *level = 1.0;
            }
        }
    }

    /// a sprite of the element was placed: its box grows by what of it is
    /// on the screen
    pub(super) fn placed(&mut self, element: Element, quad: &[u8]) {
        if quad.chunks_exact(0x18).all(|vertex| vertex[0xF] == 0) {
            return;
        }
        self.covers(element, quad);
    }

    fn covers(&mut self, element: Element, quad: &[u8]) {
        let [mut left, mut top, mut right, bottom] = quad_bounds(quad);
        if matches!(element, Element::LeftPortrait | Element::RightPortrait) {
            top += (bottom - top) * EMPTY_TOP;
            let side = (right - left) * EMPTY_SIDE;
            if element == Element::LeftPortrait { right -= side } else { left += side }
        }
        grow(&mut self.drawn[element as usize], [left, top, right, bottom]);
    }

    /// the alpha of an element, over its own
    pub(super) fn alpha(&self, element: Element) -> f32 {
        0.2 + 0.8 * self.levels[element as usize]
    }

    /// one update of the game, `seconds` long
    fn advance(&mut self, boxes: &[Edges], seconds: f32) {
        let step = if seconds.is_finite() { seconds.max(0.0) * SPEED } else { 0.0 };
        for (level, drawn) in self.levels.iter_mut().zip(self.drawn) {
            *level = match drawn {
                None => 1.0,
                Some(element) if boxes.iter().any(|object| overlap(element, *object)) => (*level - step).max(0.0),
                Some(_) => (*level + step).min(1.0),
            };
        }
    }
}

/// grows a box by what of another is on the screen
fn grow(drawn: &mut Option<Edges>, [left, top, right, bottom]: Edges) {
    let [left, top, right, bottom] = [left.max(0.0), top.max(0.0), right.min(400.0), bottom.min(240.0)];
    if !(left < right && top < bottom) {
        return;
    }
    *drawn = Some(match *drawn {
        Some(was) => [was[0].min(left), was[1].min(top), was[2].max(right), was[3].max(bottom)],
        None => [left, top, right, bottom],
    });
}

/// notes where a flush mirrored beside the health bar or the score is about
/// to draw, for the corner to fade with something behind it.
pub(super) fn note_beside(system: &mut System, corner: hud_display::HudCorner) {
    let Some((_, quads)) = flushed_quads(system) else { return };
    let batch = system.cpu.regs[0];
    // see fade_flush for where the alpha comes from
    let constant_only = read_word(system, batch + ALPHA_SELECTOR) & 0x3F == 3;
    if constant_only && read_word(system, batch + CONSTANT_COLOUR) >> 24 == 0 {
        return;
    }
    let Some(aim_mouse) = &mut system.aim_mouse else { return };
    for quad in quads.chunks_exact(0x60) {
        if constant_only || quad.chunks_exact(0x18).any(|vertex| vertex[0xF] != 0) {
            grow(&mut aim_mouse.top_dim.beside[corner as usize], quad_bounds(quad));
        }
    }
}

/// notes where the sprites a flush is about to draw were placed and dims
/// them, every flush of an element alike. Not in Together, whose HUD the
/// game does not dim.
pub(super) fn dim_flush(system: &mut System, element: Element) {
    let versus = context(system).is_some_and(|context| read_word(system, context + hud_display::VERSUS_HUD) & 1 != 0);
    let Some(mut dim) = system.aim_mouse.as_ref().filter(|_| !versus).map(|aim_mouse| aim_mouse.top_dim) else { return };
    let batch = system.cpu.regs[0];
    // see fade_flush for where the alpha comes from
    let constant_only = read_word(system, batch + ALPHA_SELECTOR) & 0x3F == 3;
    let hidden = constant_only && read_word(system, batch + CONSTANT_COLOUR) >> 24 == 0;
    if let Some((_, quads)) = flushed_quads(system).filter(|_| !hidden) {
        for quad in quads.chunks_exact(0x60) {
            if constant_only { dim.covers(element, quad); } else { dim.placed(element, quad); }
        }
    }
    if let Some(aim_mouse) = &mut system.aim_mouse {
        aim_mouse.top_dim = dim;
    }
    fade_flush(system, dim.alpha(element));
}

/// the same for the narration's line, once `shrink_hud` has placed it. Dual
/// Screen Mode's copy of it is left as it is.
pub(super) fn dim_narration(system: &mut System) {
    let one_screen = system.aim_mouse.as_ref().is_some_and(|aim_mouse| aim_mouse.narration_on_top);
    if one_screen && drawing(system) == Some(Drawing::Narration) {
        dim_flush(system, Element::Narration);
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

/// A box about its own middle, so much smaller.
fn cut([left, top, right, bottom]: Edges, scale: f32) -> Edges {
    let (x, y) = ((left + right) * 0.5, (top + bottom) * 0.5);
    let (width, height) = ((right - left) * 0.5 * scale, (bottom - top) * 0.5 * scale);
    [x - width, y - height, x + width, y + height]
}

/// the health bar's and the score's regions, by `HudCorner`: x, y, width
/// and height at +0xC of each
const REGIONS: [u32; 2] = [0x8AC + 0xC, 0x8FC + 0xC];

/// One of the game's regions, and the same where `shrink_hud` draws what is
/// in it: toward the corner of the screen it sits in, `scales` across and
/// down.
fn region_shown(system: &mut System, context: u32, corner: hud_display::HudCorner, scales: [f32; 2]) -> [Edges; 2] {
    let at = context + REGIONS[corner as usize];
    let [x, y, width, height] = [0, 4, 8, 12].map(|field| f32::from_bits(read_word(system, at + field)));
    let anchor = if corner == hud_display::HudCorner::Score { 400.0 } else { 0.0 };
    let across = |x: f32| anchor + (x - anchor) * scales[0];
    [[x, y, x + width, y + height], [across(x), y * scales[1], across(x + width), (y + height) * scales[1]]]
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
    let context = context(system);
    let Some(aim_mouse) = &mut system.aim_mouse else { return };
    // as widen_view has the lens
    let (widen, stretch, hud) = (aim_mouse.widen, aim_mouse.top_size().stretch(), aim_mouse.hud_scale);
    let mut boxes = boxes.map(|edges| fit_width(edges, widen / stretch));
    let on_land = aim_mouse.land_battle.unwrap_or(false);
    let reticle_scale = aim_mouse.modern_aim.reticle_scale(on_land);
    let count = if count == 2 && reticle_scale == 0.0 { 1 } else { count };
    // the player's comes first, and is there whenever they are in view
    if count == 2 {
        boxes[1] = cut(boxes[1], RETICLE * hud * reticle_scale);
    }
    let boxes = &boxes[..count];
    aim_mouse.top_dim.advance(boxes, seconds);
    let dim = aim_mouse.top_dim;
    log::trace!("top dim {:?} drawn {:?} beside {:?} behind {boxes:?}", dim.levels, dim.drawn, dim.beside);

    // the game's own two: it is left a box in each that has something behind
    // what is drawn there, and none for the others
    let Some(context) = context else { return };
    let mut behind = 0;
    for corner in [hud_display::HudCorner::Health, hud_display::HudCorner::Score] {
        let [region, shown] = region_shown(system, context, corner, [hud / widen, hud / stretch]);
        let beside = dim.beside[corner as usize];
        if boxes.iter().any(|&object| overlap(shown, object) || beside.is_some_and(|beside| overlap(beside, object))) {
            for (edge, value) in cut(region, 0.5).into_iter().enumerate() {
                system.memory.write_bytes(at + behind * 0x10 + edge as u32 * 4, &value.to_bits().to_le_bytes());
            }
            behind += 1;
        }
    }
    system.cpu.regs[5] = behind;
}

#[cfg(test)]
mod tests {
    use super::*;
    use Element::*;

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

    fn both(widen: f32) -> TopDim {
        let mut dim = TopDim::default();
        dim.placed(LeftPortrait, &tile(0, widen, 255));
        dim.placed(RightPortrait, &tile(1, widen, 255));
        dim
    }

    #[test]
    fn a_portrait_dims_to_a_fifth_in_three_tenths_and_back_by_itself() {
        let mut dim = both(1.0);
        for _ in 0..9 { dim.advance(&[LEFT], DT); }
        assert!((dim.alpha(LeftPortrait) - 0.6).abs() < 0.001, "{dim:?}");
        for _ in 0..10 { dim.advance(&[LEFT], DT); }
        assert!((dim.alpha(LeftPortrait) - 0.2).abs() < 0.001, "{dim:?}");
        assert_eq!(dim.alpha(RightPortrait), 1.0, "the other side stays");
        for _ in 0..9 { dim.advance(&[MIDDLE, RIGHT], DT); }
        assert!((dim.alpha(LeftPortrait) - 0.6).abs() < 0.001 && (dim.alpha(RightPortrait) - 0.6).abs() < 0.001, "either object counts: {dim:?}");
        let held = dim;
        dim.advance(&[RIGHT], 0.0);
        assert_eq!(dim, held, "time stopped");
        dim.advance(&[RIGHT], f32::NAN);
        assert_eq!(dim, held);
        for _ in 0..20 { dim.advance(&[], DT); }
        assert_eq!([dim.alpha(LeftPortrait), dim.alpha(RightPortrait)], [1.0; 2], "the game tests nobody in a cutscene");
    }

    #[test]
    fn only_the_visible_part_of_a_portrait_drawn_counts() {
        // above the speaker's head, in the tile's empty top
        let above = [40.0, 100.0, 80.0, 143.0];
        let head = [40.0, 100.0, 80.0, 145.0];
        let mut dim = both(1.0);
        dim.advance(&[above], DT);
        assert_eq!(dim.alpha(LeftPortrait), 1.0);
        dim.advance(&[head], DT);
        assert!(dim.alpha(LeftPortrait) < 1.0);
        // no portrait there any more, or one faded out: the next starts whole
        dim.start_pass();
        dim.placed(LeftPortrait, &tile(0, 1.0, 0));
        dim.advance(&[LEFT], DT);
        assert_eq!(dim.alpha(LeftPortrait), 1.0);
    }

    #[test]
    fn a_wider_screen_tests_the_narrower_portrait_and_object() {
        // 5:3, 16:9 and 21:9: the object's box is as many screen pixels
        // across as it is high, and dims where it meets the portrait
        for aspect in [5.0f32 / 3.0, 16.0 / 9.0, 21.0 / 9.0] {
            let widen = aspect * 0.6;
            let edge = 128.0 * (1.0 - EMPTY_SIDE) / widen;
            let half = 20.0 / widen;
            for (middle, dims) in [(edge + half - 1.0, true), (edge + half + 1.0, false)] {
                let object = fit_width([middle - 20.0, 200.0, middle + 20.0, 240.0], widen);
                assert!((object[2] - object[0] - half * 2.0).abs() < 0.001);
                let mut dim = both(widen);
                dim.advance(&[object], DT);
                assert_eq!(dim.alpha(LeftPortrait) < 1.0, dims, "aspect {aspect}, middle {middle}");
                let mirrored = [400.0 - object[2], object[1], 400.0 - object[0], object[3]];
                let mut dim = both(widen);
                dim.advance(&[mirrored], DT);
                assert_eq!(dim.alpha(RightPortrait) < 1.0, dims, "aspect {aspect}, right");
            }
        }
    }

    /// the hook at 5:3, the game's regions as its constructor has them: the
    /// boxes it is left, by count, and whether each region still has one
    fn regions(hud_scale: f32, widen: f32, beside: [Option<Edges>; 2], boxes: &[Edges]) -> (u32, [bool; 2]) {
        let mut system = battle();
        let aim_mouse = system.aim_mouse.as_mut().unwrap();
        (aim_mouse.hud_scale, aim_mouse.widen, aim_mouse.top_dim.beside) = (hud_scale, widen, beside);
        aim_mouse.set_top_size((400.0 * widen).into());
        let native = [[10.0f32, 6.0, 123.0, 24.0], [332.0, 0.0, 68.0, 40.0]];
        for (at, region) in REGIONS.into_iter().zip(native) {
            for (field, value) in region.into_iter().enumerate() { put(&mut system, CONTEXT + at + field as u32 * 4, value.to_bits()); }
        }
        let stack = CONTEXT + 0x2000;
        for (index, edge) in boxes.iter().flatten().enumerate() { put(&mut system, stack + 0x18 + index as u32 * 4, edge.to_bits()); }
        system.cpu.regs[13] = stack;
        system.cpu.regs[5] = boxes.len() as u32;
        system.cpu.vfp.regs[16] = DT.to_bits();
        apply(&mut system, BOXES);
        let count = system.cpu.regs[5];
        let left: Vec<Edges> = (0..count).map(|index| [0, 4, 8, 12].map(|edge| f32::from_bits(read_word(&mut system, stack + 0x18 + index * 0x10 + edge)))).collect();
        (count, native.map(|[x, y, width, height]| left.iter().any(|&object| overlap([x, y, x + width, y + height], object))))
    }

    /// the reticle's box as the game has it, 57 pixels, about a point
    fn reticle(x: f32, y: f32) -> Edges {
        [x - 28.5, y - 28.5, x + 28.5, y + 28.5]
    }

    #[test]
    fn the_health_bar_and_score_fade_only_by_what_is_behind_them_as_drawn() {
        const NONE: [Option<Edges>; 2] = [None; 2];
        let at = |hud, widen, x, y| regions(hud, widen, NONE, &[MIDDLE, reticle(x, y)]).1;
        assert_eq!(regions(0.7, 1.0, NONE, &[MIDDLE]), (0, [false; 2]));
        assert_eq!(at(0.7, 1.0, 50.0, 15.0), [true, false]);
        assert_eq!(at(0.7, 1.0, 380.0, 15.0), [false, true]);
        // the ring clear of the bar, below and right of it, though the
        // game's box of it is over the region
        assert_eq!(at(0.7, 1.0, 50.0, 35.0), [false; 2]);
        assert_eq!(at(0.7, 1.0, 110.0, 15.0), [false; 2]);
        assert_eq!(at(1.0, 1.0, 110.0, 15.0), [true, false], "the bar at full size is there");
        assert_eq!(at(1.0, 1.4, 110.0, 15.0), [false; 2], "and on a 21:9 screen is not");
        assert_eq!(at(1.0, 1.4, 320.0, 15.0), [false; 2]);
        // the player's own box counts as the game has it
        assert_eq!(regions(0.7, 1.0, NONE, &[[60.0, 10.0, 100.0, 50.0]]).1, [true, false]);
        // both at once, each by another
        assert_eq!(regions(0.7, 1.0, NONE, &[[20.0, 0.0, 60.0, 40.0], reticle(380.0, 10.0)]), (2, [true; 2]));
    }

    #[test]
    fn what_is_mirrored_in_a_corner_fades_it_too() {
        let hearts = [None, Some([330.0, 28.0, 400.0, 62.0])];
        assert_eq!(regions(0.7, 1.0, hearts, &[MIDDLE, reticle(360.0, 50.0)]).1, [false, true]);
        assert_eq!(regions(0.7, 1.0, hearts, &[MIDDLE, reticle(360.0, 80.0)]).1, [false; 2]);
        assert_eq!(regions(0.7, 1.0, [None; 2], &[MIDDLE, reticle(360.0, 50.0)]).1, [false; 2]);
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
            system.aim_mouse.as_mut().unwrap().top_dim.start_pass();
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
        system.aim_mouse.as_mut().unwrap().reset_top_dim_after_load();
        assert_eq!(draw(&mut system), 0x80FF_FFFF);
    }

    const CONTEXT: u32 = 0x1400_0000;
    const QUAD: u32 = CONTEXT + 0x3400;
    /// a flush in the middle of a call, not its last
    const WITHIN: u32 = 0x009E_A550;

    fn put(system: &mut System, at: u32, value: u32) {
        system.memory.write_bytes(at, &value.to_le_bytes());
    }

    /// a battle on one screen at 5:3, the HUD at full size
    fn battle() -> System {
        use crate::memory::{MemoryState, Permission};
        let mut system = System::new(crate::Config::default());
        system.memory.map(CONTEXT, 0x2000_0000, 0x4000, Permission::RW, MemoryState::Private);
        let mut aim_mouse = AimMouse { context: Some(CONTEXT), narration_on_top: true, hud_scale: 1.0, portrait_scale: 0.5, ..AimMouse::default() };
        aim_mouse.recorded[ILLUSTRATION] = Some(MirroredCall {
            call: Recorded { target: 0, regs: [0; 4], floats: [0; 8], matrices: None },
            pass: 0, bounds: Some(UiBox { min: [112.0, 60.0], max: [208.0, 184.0] }), material: [0; 4],
        });
        system.aim_mouse = Some(aim_mouse);
        system
    }

    /// the game flushes one sprite, half faded in, for what is being drawn:
    /// where it goes and its alpha
    fn flush(system: &mut System, drawing: Option<Drawing>, caller: u32, [left, top, right, bottom]: Edges) -> (Edges, u8) {
        for (vertex, (x, y)) in [(left, top), (right, top), (left, bottom), (right, bottom)].into_iter().enumerate() {
            let at = QUAD + vertex as u32 * 0x18;
            put(system, at, x.to_bits());
            put(system, at + 4, y.to_bits());
            put(system, at + 0xC, 0x80FF_FFFF);
        }
        put(system, CONTEXT + 0x38, QUAD + 0x60);
        put(system, CONTEXT + 0x3C, 1);
        put(system, CONTEXT + 0x40, 0);
        system.cpu.regs[0] = CONTEXT;
        system.cpu.regs[14] = caller;
        let saved = drawing.map(|drawing| Saved { regs: system.cpu.regs, cpsr: system.cpu.cpsr, vfp: system.cpu.vfp.regs, drawing, moved: Vec::new() });
        system.aim_mouse.as_mut().unwrap().saved = saved;
        super::super::apply(system, SPRITE_FLUSH);
        let mut quad = [0u8; 0x60];
        system.memory.read_bytes(QUAD, &mut quad);
        (quad_bounds(&quad), quad[0xF])
    }

    /// each pop-up: what draws it, a flush of it, a sprite and where it goes
    const POPUPS: [(Element, Drawing, u32, Edges, Edges); 3] = [
        (Illustration, Drawing::Mirrored(ILLUSTRATION), 0x00A0_F9E8, [112.0, 60.0, 208.0, 184.0], [362.58, 98.0, 392.0, 136.0]),
        (Pickup, Drawing::Mirrored(PICKUP), WITHIN, [23.0, 118.0, 301.0, 191.0], [95.75, 8.0, 304.25, 62.75]),
        (Narration, Drawing::Narration, TOP_UI_AFTER_HUD, [63.0, 207.0, 337.0, 233.0], [63.0, 207.0, 337.0, 233.0]),
    ];

    #[test]
    fn each_popup_dims_by_itself_over_its_own_fade() {
        for (element, drawing, caller, sprite, expected) in POPUPS {
            let mut system = battle();
            let (placed, alpha) = flush(&mut system, Some(drawing), caller, sprite);
            assert!(placed.iter().zip(expected).all(|(edge, expected)| (edge - expected).abs() < 0.01), "{element:?} at {placed:?}");
            assert_eq!(alpha, 0x80, "{element:?} starts whole");
            let dim = &mut system.aim_mouse.as_mut().unwrap().top_dim;
            let [left, top, right, bottom] = dim.drawn[element as usize].expect("its box is noted");
            assert!([left, top, right, bottom].iter().zip(placed).all(|(edge, placed)| (edge - placed).abs() < 0.01));
            // just beside the box, then just in it
            dim.advance(&[[left - 40.0, top, left - 0.5, bottom]], 1.0);
            assert_eq!(dim.levels, [1.0; ELEMENTS], "{element:?}");
            dim.advance(&[[left - 40.0, top, left + 0.5, bottom]], 1.0);
            let mut only = [1.0; ELEMENTS];
            only[element as usize] = 0.0;
            assert_eq!(dim.levels, only, "{element:?} alone");
            for _ in 0..2 {
                assert_eq!(flush(&mut system, Some(drawing), caller, sprite).1, 0x19, "every flush of {element:?}, a fifth of its own alpha");
            }
            // Together's HUD is not dimmed
            put(&mut system, CONTEXT + hud_display::VERSUS_HUD, 1);
            assert_eq!(flush(&mut system, Some(drawing), caller, sprite).1, 0x80, "{element:?}");
            put(&mut system, CONTEXT + hud_display::VERSUS_HUD, 0);
            // gone for a pass, the next starts whole
            let dim = &mut system.aim_mouse.as_mut().unwrap().top_dim;
            dim.start_pass();
            assert_eq!(dim.alpha(element), 0.2, "it was there the last pass");
            dim.start_pass();
            assert_eq!(dim.alpha(element), 1.0);
        }
    }

    #[test]
    fn quit_bosses_native_draws_and_dual_screen_subtitles_do_not_dim() {
        let mut system = battle();
        let shown = |system: &mut System, drawing, caller| {
            system.aim_mouse.as_mut().unwrap().top_dim.levels = [0.0; ELEMENTS];
            let alpha = flush(system, drawing, caller, [96.0, 201.0, 224.0, 240.0]).1;
            assert_eq!(system.aim_mouse.as_ref().unwrap().top_dim.drawn, [None; ELEMENTS]);
            alpha
        };
        assert_eq!(shown(&mut system, Some(Drawing::Mirrored(QUIT)), TOP_UI_AFTER_HUD), 0x80);
        assert_eq!(shown(&mut system, Some(Drawing::Mirrored(BOSS_EFFECT)), 0x00A1_4568), 0x80);
        assert_eq!(shown(&mut system, Some(Drawing::Mirrored(BOSS_STATUS)), TOP_UI_AFTER_HUD), 0x80);
        assert_eq!(shown(&mut system, None, WITHIN), 0x80);
        assert_eq!(shown(&mut system, None, 0x0060_DB98), 0x80);
        system.aim_mouse.as_mut().unwrap().narration_on_top = false;
        assert_eq!(shown(&mut system, Some(Drawing::Narration), TOP_UI_AFTER_HUD), 0x80);
    }

    #[test]
    fn only_what_shows_of_a_popup_counts() {
        let mut dim = TopDim::default();
        // sliding in from the left, hidden, and past the edge
        dim.placed(Pickup, &panel([-60.0, 8.0, 90.0, 60.0], 255));
        dim.placed(Pickup, &panel([100.0, 8.0, 300.0, 200.0], 0));
        dim.placed(Pickup, &panel([-10000.0; 4], 255));
        assert_eq!(dim.drawn[Pickup as usize], Some([0.0, 8.0, 90.0, 60.0]));
        dim.placed(Pickup, &panel([80.0, 20.0, 120.0, 70.0], 1));
        assert_eq!(dim.drawn[Pickup as usize], Some([0.0, 8.0, 120.0, 70.0]), "all its flushes together");
    }

    fn panel([left, top, right, bottom]: Edges, alpha: u8) -> Vec<u8> {
        let mut quad = vec![0u8; 0x60];
        for (vertex, (x, y)) in [(left, top), (right, top), (left, bottom), (right, bottom)].into_iter().enumerate() {
            set(&mut quad, vertex * 0x18, x);
            set(&mut quad, vertex * 0x18 + 4, y);
            quad[vertex * 0x18 + 0xF] = alpha;
        }
        quad
    }

    #[test]
    fn a_dimmed_constant_is_put_right_for_the_item_held() {
        let mut system = battle();
        // the health bar's corner whole, the pickup's box dimmed
        for (at, value) in [(0x31B8, 1), (0x31BC, 3), (0x138, 0x38000), (0x150, 1.0f32.to_bits()), (0x8C8, 1.0f32.to_bits())] {
            put(&mut system, CONTEXT + at, value);
        }
        put(&mut system, CONTEXT + ALPHA_SELECTOR, 3);
        put(&mut system, CONTEXT + CONSTANT_COLOUR, 0xC812_3456);
        system.aim_mouse.as_mut().unwrap().top_dim.levels[Pickup as usize] = 0.0;
        let pickup = Some(Drawing::Mirrored(PICKUP));
        for _ in 0..2 {
            assert_eq!(flush(&mut system, pickup, WITHIN, [23.0, 118.0, 301.0, 191.0]).1, 0x80, "its alpha is the constant's");
            assert_eq!(read_word(&mut system, CONTEXT + CONSTANT_COLOUR), 0x2812_3456);
        }
        flush(&mut system, pickup, TOP_UI_AFTER_HUD, [289.0, 209.0, 321.0, 241.0]);
        assert_eq!(read_word(&mut system, CONTEXT + CONSTANT_COLOUR), 0xC812_3456);
    }
}
