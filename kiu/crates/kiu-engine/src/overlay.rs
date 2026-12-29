//! What is drawn flat: the HUD over the finished picture, its text and fades, the words of
//! menus, and all of the bottom screen in battle.

use crate::geometry::{MaterialResource, TextureKey};
use crate::ui::Content;

/// The game places what it draws over the top screen in the pixels of a picture this wide and
/// high.
pub const SCREEN: [f32; 2] = [400.0, 240.0];
/// The same for the bottom screen.
pub const BOTTOM: [f32; 2] = [320.0, 240.0];

/// The two triangles are 0 1 2 and 1 3 2. Corners need not make a rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenQuad {
    /// Pixels to the right and down from the upper left of the batch's screen, whatever size
    /// the picture has. They may be outside.
    pub corners: [[f32; 2]; 4],
    pub uvs: [[f32; 2]; 4],
    pub colors: [[f32; 4]; 4],
}

/// Quads drawn together, in their order.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayBatch {
    /// what the material's first unit reads, if it has one
    pub texture: Option<TextureKey>,
    /// where that picture comes from
    pub content: Content,
    pub material: MaterialResource,
    /// The size its pixels are counted in: [`SCREEN`] or [`BOTTOM`].
    pub screen: [f32; 2],
    /// The left, top, right and bottom of the only part it draws in, in those pixels.
    pub clip: Option<[f32; 4]>,
    /// which of red, green, blue and alpha it changes
    pub writes: [bool; 4],
    pub quads: Vec<ScreenQuad>,
    /// How many of the Eye's mesh draws come first. Without a number it goes over the finished
    /// picture, after its filter.
    pub after: Option<usize>,
}

impl ScreenQuad {
    /// Where the corners are from -1 to 1, from the upper left of a picture of this size.
    pub fn places(&self, [width, height]: [f32; 2]) -> [[f32; 2]; 4] {
        self.corners
            .map(|[x, y]| [x / width * 2.0 - 1.0, y / height * 2.0 - 1.0])
    }

    /// Whether it is upright and reaches every edge of a screen of this size.
    pub fn covers(&self, [width, height]: [f32; 2]) -> bool {
        let [[left, top], [right, bottom]] = [self.corners[0], self.corners[3]];
        self.corners[1] == [right, top]
            && self.corners[2] == [left, bottom]
            && left <= 0.0
            && top <= 0.0
            && right >= width
            && bottom >= height
    }

    pub fn is_finite(&self) -> bool {
        let pairs = self.corners.as_flattened().iter();
        let mut numbers = pairs
            .chain(self.uvs.as_flattened())
            .chain(self.colors.as_flattened());
        numbers.all(|v| v.is_finite())
    }
}

impl OverlayBatch {
    pub fn is_finite(&self) -> bool {
        let clip = self.clip.iter().flatten();
        clip.chain(&self.screen).all(|v| v.is_finite())
            && self.quads.iter().all(ScreenQuad::is_finite)
    }

    /// The left, top, width and height of its clip in a picture with so many pixels.
    pub fn clip_in(&self, size: [u32; 2]) -> Option<[u32; 4]> {
        let clip = self.clip?;
        Some(share_in(
            std::array::from_fn(|i| clip[i] / self.screen[i % 2]),
            size,
        ))
    }
}

/// The left, top, width and height in pixels of a part of a picture, given as shares of it.
pub fn share_in(part: [f32; 4], size: [u32; 2]) -> [u32; 4] {
    let at = |i: usize| (part[i].clamp(0.0, 1.0) * size[i % 2] as f32).round() as u32;
    let [left, top, right, bottom] = [at(0), at(1), at(2), at(3)];
    let (width, height) = (right.saturating_sub(left), bottom.saturating_sub(top));
    [left, top, width, height]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material::Material;

    const QUAD: ScreenQuad = ScreenQuad {
        corners: [[0.0, 0.0], [400.0, 0.0], [100.0, 60.0], [200.0, 240.0]],
        uvs: [[0.0; 2]; 4],
        colors: [[1.0; 4]; 4],
    };

    #[test]
    fn a_quad_is_placed_in_the_games_pixels() {
        let places = [[-1.0, -1.0], [1.0, -1.0], [-0.5, -0.5], [0.0, 1.0]];
        assert_eq!(QUAD.places(SCREEN), places);
        let bottom = QUAD.places(BOTTOM);
        assert_eq!((bottom[1], bottom[3]), ([1.5, -1.0], [0.25, 1.0]));
    }

    #[test]
    fn only_a_whole_quad_covers_a_screen() {
        assert!(!QUAD.covers(SCREEN));
        let mut whole = QUAD;
        whole.corners = [[0.0, -1.0], [400.0, -1.0], [0.0, 240.0], [400.0, 240.0]];
        assert!(whole.covers(SCREEN) && whole.covers(BOTTOM));
        whole.corners[1][1] = 0.0;
        assert!(!whole.covers(SCREEN), "it leans");
        whole.corners = [[0.0, 0.0], [320.0, 0.0], [0.0, 240.0], [320.0, 240.0]];
        assert!(whole.covers(BOTTOM) && !whole.covers(SCREEN));
    }

    #[test]
    fn a_clip_grows_with_the_picture() {
        let mut batch = OverlayBatch {
            after: None,
            texture: None,
            content: Content::default(),
            material: Material::decode(|_| 0).unwrap().filter().unwrap(),
            screen: BOTTOM,
            clip: Some([8.0, 196.0, 124.0, 240.0]),
            writes: [true; 4],
            quads: vec![QUAD],
        };
        assert_eq!(batch.clip_in([320, 240]), Some([8, 196, 116, 44]));
        assert_eq!(batch.clip_in([640, 480]), Some([16, 392, 232, 88]));
        // outside, and the wrong way around
        batch.clip = Some([-5.0, 0.0, 999.0, 240.0]);
        assert_eq!(batch.clip_in([320, 240]), Some([0, 0, 320, 240]));
        batch.clip = Some([20.0, 0.0, 10.0, 240.0]);
        assert_eq!(batch.clip_in([320, 240]), Some([20, 0, 0, 240]));
        assert!(batch.is_finite());
        batch.clip = Some([0.0, 0.0, f32::NAN, 1.0]);
        assert!(!batch.is_finite());
        batch.clip = None;
        assert_eq!((batch.is_finite(), batch.clip_in([320, 240])), (true, None));
    }

    #[test]
    fn broken_quads_are_known() {
        assert!(QUAD.is_finite());
        for edit in [
            |quad: &mut ScreenQuad| quad.corners[3][1] = f32::NAN,
            |quad: &mut ScreenQuad| quad.uvs[3][1] = f32::INFINITY,
            |quad: &mut ScreenQuad| quad.colors[3][3] = f32::NAN,
        ] {
            let mut broken = QUAD;
            edit(&mut broken);
            assert!(!broken.is_finite());
        }
    }
}
