//! Menu definitions and list geometry shared by native Screen adapters.
//! No game addresses, input codes or drawing calls belong here.

#[derive(Clone, Copy)]
pub(super) enum Action<P, C> {
    Open(P),
    NativePage(u32),
    NativeRow(usize),
    Button(C),
    Toggle(&'static str),
    Bind(&'static str),
    Step(&'static str),
}

impl<P, C> Action<P, C> {
    pub fn activates_on_press(&self) -> bool {
        matches!(self, Self::Open(_) | Self::NativePage(_) | Self::Button(_))
    }
}

/// Offsets and indices are zero-based. The adapter owns the offset so it
/// can keep drawing the previous frame while the next selection settles.
#[derive(Clone, Copy)]
pub(super) struct List {
    count: usize,
    visible: usize,
}

impl List {
    pub fn new(count: usize, visible: usize) -> Self {
        assert!(visible > 0);
        Self { count, visible }
    }

    pub fn last(self) -> usize {
        self.count.saturating_sub(self.visible)
    }

    pub fn window(self, offset: usize) -> std::ops::Range<usize> {
        let start = offset.min(self.last());
        start..start + self.visible.min(self.count)
    }

    pub fn reveal(self, offset: usize, index: usize) -> usize {
        offset
            .clamp(index.saturating_sub(self.visible - 1), index)
            .min(self.last())
    }

    pub fn scroll(self, offset: usize, remainder: &mut f32, delta: f32) -> usize {
        let limit = self.last() as f32;
        let total = (*remainder + if delta.is_finite() { delta } else { 0.0 }).clamp(-limit, limit);
        *remainder = total.fract();
        offset
            .saturating_add_signed(total.trunc() as isize)
            .min(self.last())
    }

    pub fn thumb(self, offset: usize, [x, y, width, height]: [f32; 4]) -> [f32; 4] {
        if self.last() == 0 {
            return [x, y, width, height];
        }
        let step = height / self.count as f32;
        [
            x,
            y + self.window(offset).start as f32 * step,
            width,
            self.visible as f32 * step,
        ]
    }

    pub fn drag(
        self,
        offset: usize,
        grab: &mut Option<f32>,
        y: f32,
        began: bool,
        track: [f32; 4],
        thumb: [f32; 4],
    ) -> usize {
        if !y.is_finite() || track[3] <= thumb[3] {
            return offset.min(self.last());
        }
        if began {
            *grab = Some(if (thumb[1]..thumb[1] + thumb[3]).contains(&y) {
                y - thumb[1]
            } else {
                thumb[3] * 0.5
            });
        }
        let Some(grab) = *grab else {
            return offset.min(self.last());
        };
        let fraction = ((y - track[1] - grab) / (track[3] - thumb[3])).clamp(0.0, 1.0);
        (fraction * self.last() as f32).round() as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_drag_and_hit_testing_agree_even_after_a_list_shrinks() {
        let track = [2., 20., 10., 143.];
        for visible in [4, 6] {
            for count in 0..32 {
                let list = List::new(count, visible);
                assert_eq!(list.window(100).end, count);
                for index in 0..count {
                    let offset = list.reveal(100, index);
                    assert!(list.window(offset).contains(&index));
                    let thumb = list.thumb(offset, track);
                    let mut grab = None;
                    assert_eq!(
                        list.drag(offset, &mut grab, thumb[1], true, track, thumb),
                        offset
                    );
                    assert_eq!(
                        list.drag(offset, &mut grab, 300., false, track, thumb),
                        list.last()
                    );
                }
            }
        }
    }

    #[test]
    fn fractional_wheel_motion_survives_invalid_events() {
        let list = List::new(10, 4);
        let mut remainder = 0.;
        for delta in [0.5, f32::NAN, 0.25] {
            assert_eq!(list.scroll(0, &mut remainder, delta), 0);
        }
        assert_eq!(list.scroll(0, &mut remainder, 0.25), 1);
        assert_eq!(list.scroll(1, &mut remainder, -100.), 0);
    }
}

impl super::AimMouse {
    pub(super) fn menu_toggle(&self, key: &str) -> Option<bool> {
        if key == "flick" {
            Some(self.flick_to_dash)
        } else {
            self.row_settings.value(key)
        }
    }

    pub(super) fn set_menu_toggle(&mut self, key: &str, on: bool) {
        if key == "flick" {
            self.set_flick_to_dash(on);
        } else {
            self.row_settings.set_value(key, on);
            self.row_settings_changed = true;
        }
    }
}
