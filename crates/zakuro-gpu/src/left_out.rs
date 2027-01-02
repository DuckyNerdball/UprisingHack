//! Which of the title's pictures are old because draws into their target were dropped.

use crate::UnseenTarget;

/// swaps after the last dropped draw until the shown buffer counts as the title's own again,
/// in case it fills its buffers in a way that isn't followed here, like a film
const MOST_SWAPS: u32 = 4;

/// Follows one target from the draws into it to the buffers it is copied to for the display.
#[derive(Debug)]
pub(crate) struct LeftOut {
    target: UnseenTarget,
    /// draws into the target since it was last copied, dropped and not
    dropped: bool,
    drawn: bool,
    /// the target misses what was dropped, until a picture is drawn into it whole
    is_behind: bool,
    /// the display buffers that were filled from it meanwhile
    old: Vec<u32>,
    swaps: u32,
}

impl LeftOut {
    pub fn new(target: UnseenTarget) -> LeftOut {
        LeftOut { target, dropped: false, drawn: false, is_behind: false, old: Vec::new(), swaps: 0 }
    }

    pub fn target(&self) -> UnseenTarget {
        self.target
    }

    /// takes these display buffers for old, and the target, after memory came from elsewhere
    pub fn distrust(&mut self, buffers: [u32; 2]) {
        (self.dropped, self.drawn, self.is_behind, self.swaps) = (false, false, true, 0);
        self.old = buffers.to_vec();
    }

    /// a draw into the target
    pub fn draw(&mut self, is_dropped: bool) {
        if is_dropped {
            (self.dropped, self.swaps) = (true, 0);
        } else {
            self.drawn = true;
        }
    }

    /// a copy to a display buffer, from the target or from elsewhere
    pub fn copied(&mut self, input: u32, output: u32) {
        let (width, height) = (self.target.dimensions & 0x7FF, (self.target.dimensions >> 12 & 0x3FF) + 1);
        self.old.retain(|&buffer| buffer != output);
        if !(self.target.address..self.target.address + width * height * 4).contains(&input) {
            return;
        }
        // with nothing drawn at all it still holds what it held
        self.is_behind = self.dropped || (self.is_behind && !self.drawn);
        (self.dropped, self.drawn) = (false, false);
        if self.is_behind {
            self.old.push(output);
        }
    }

    pub fn swapped(&mut self) {
        self.swaps = self.swaps.saturating_add(1);
    }

    pub fn is_old(&self, shown: u32) -> bool {
        self.swaps <= MOST_SWAPS && self.old.contains(&shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: UnseenTarget = UnseenTarget { address: 0x1808_0000, dimensions: 0x011F_F100 };
    /// where the picture starts in the target, as Kid Icarus copies it
    const PICTURE: u32 = 0x1809_C000;
    const RIGHT_EYE: u32 = 0x1801_C000;
    const BUFFERS: [u32; 2] = [0x217B_2B50, 0x217F_9070];

    /// one frame of the title, into the buffer that isn't shown, and then shown
    fn frame(left_out: &mut LeftOut, buffer: usize, draws: &[bool]) -> bool {
        draws.iter().for_each(|&is_dropped| left_out.draw(is_dropped));
        left_out.copied(PICTURE, BUFFERS[buffer]);
        left_out.copied(RIGHT_EYE, 0x218A_FEE0);
        left_out.swapped();
        left_out.is_old(BUFFERS[buffer])
    }

    #[test]
    fn a_picture_is_old_from_its_first_dropped_draw_to_the_next_whole_one() {
        let mut left_out = LeftOut::new(TARGET);
        assert!(!frame(&mut left_out, 0, &[false, false]));
        assert!(frame(&mut left_out, 1, &[true, true]));
        assert!(!left_out.is_old(BUFFERS[0]), "the other buffer was filled before");
        // part of a picture is not one
        assert!(frame(&mut left_out, 0, &[true, false]));
        assert!(!frame(&mut left_out, 1, &[false, false]));
        assert!(left_out.is_old(BUFFERS[0]), "until that one is filled again too");
        assert!(!frame(&mut left_out, 0, &[false]));
    }

    #[test]
    fn a_copy_with_nothing_drawn_shows_what_the_target_held() {
        let mut left_out = LeftOut::new(TARGET);
        assert!(!frame(&mut left_out, 0, &[]));
        assert!(frame(&mut left_out, 1, &[true]));
        assert!(frame(&mut left_out, 0, &[]));
        assert!(!frame(&mut left_out, 1, &[false]));
        assert!(!frame(&mut left_out, 0, &[]));
    }

    #[test]
    fn buffers_filled_from_elsewhere_are_the_titles_own() {
        let mut left_out = LeftOut::new(TARGET);
        assert!(frame(&mut left_out, 0, &[true]));
        left_out.copied(0x1830_0000, BUFFERS[0]);
        assert!(!left_out.is_old(BUFFERS[0]));

        // and so are those the title keeps showing without a copy or a draw
        assert!(frame(&mut left_out, 0, &[true]));
        (1..MOST_SWAPS).for_each(|_| left_out.swapped());
        assert!(left_out.is_old(BUFFERS[0]));
        left_out.swapped();
        assert!(!left_out.is_old(BUFFERS[0]));
    }

    #[test]
    fn what_a_state_brought_is_old_until_a_whole_picture_is_drawn() {
        let mut left_out = LeftOut::new(TARGET);
        left_out.distrust(BUFFERS);
        assert!(BUFFERS.into_iter().all(|buffer| left_out.is_old(buffer)));
        assert!(!frame(&mut left_out, 0, &[false]));
    }
}
