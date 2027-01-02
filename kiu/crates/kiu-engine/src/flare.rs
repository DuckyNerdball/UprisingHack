//! The lens flare: sprites on a line from the sun through the middle of the screen.
//!
//! The game adds it to the finished picture, after the [`PictureFilter`](crate::filter::PictureFilter).

use crate::geometry::{MaterialResource, TextureKey};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlareSprite {
    /// 1 is at the sun, 0 in the middle of the screen, and less than 0 on its other side.
    pub along: f32,
    /// Half its side, in halves of the picture's height. It is as large however far the
    /// camera sees.
    pub size: f32,
    /// at its upper left, upper right, lower left and lower right
    pub uvs: [[f32; 2]; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct LensFlare {
    /// the sun's direction in the world
    pub toward: [f32; 3],
    pub sprites: Vec<FlareSprite>,
    pub texture: TextureKey,
    /// how strong it is, too
    pub material: MaterialResource,
}

/// A place on the screen, -1 to 1 from the upper left, and what the texture has there.
pub type ScreenCorner = ([f32; 2], [f32; 2]);

impl LensFlare {
    /// The sprites' corners in the order of their coordinates, or none if the sun is behind
    /// the camera. `projection` is by rows with y down, and `aspect` the picture's width
    /// over its height.
    pub fn quads(
        &self,
        view: &[f32; 12],
        projection: &[f32; 16],
        aspect: f32,
    ) -> Vec<[ScreenCorner; 4]> {
        let dot = |row: &[f32], v: [f32; 3]| row[0] * v[0] + row[1] * v[1] + row[2] * v[2];
        let seen = [0, 4, 8].map(|row| dot(&view[row..], self.toward));
        let away = -seen[2];
        if away <= 0.0 {
            return Vec::new();
        }
        let sun = [0, 4].map(|row| dot(&projection[row..], seen) / away);
        let quad = |sprite: &FlareSprite| {
            let half = [sprite.size / aspect, sprite.size];
            let signs = [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]];
            std::array::from_fn(|i| {
                let place = [0, 1].map(|k| sun[k] * sprite.along + signs[i][k] * half[k]);
                (place, sprite.uvs[i])
            })
        };
        self.sprites.iter().map(quad).collect()
    }

    pub fn is_finite(&self) -> bool {
        let sprite = |sprite: &FlareSprite| {
            let mut uvs = sprite.uvs.as_flattened().iter();
            sprite.along.is_finite() && sprite.size.is_finite() && uvs.all(|v| v.is_finite())
        };
        self.toward.iter().all(|v| v.is_finite()) && self.sprites.iter().all(sprite)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{AlphaMode, CullMode, MaterialKey, ResourceVersion};

    const FRONT: [f32; 12] = [1.0, 0.0, 0.0, 9.0, 0.0, 1.0, 0.0, 9.0, 0.0, 0.0, 1.0, 9.0];
    /// sees twice as far up as to the side, and y goes down
    const PROJECTION: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, -2.0, 0.0, 0.0, 0.0, 0.0, -1.0, -1.0, 0.0, 0.0, -1.0, 0.0,
    ];

    fn flare(toward: [f32; 3]) -> LensFlare {
        let material = MaterialResource::new(
            MaterialKey(0),
            ResourceVersion(0),
            [1.0; 4],
            None,
            AlphaMode::Blend,
            CullMode::None,
            false,
        );
        let sprite = |along| FlareSprite {
            along,
            size: 0.5,
            uvs: [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
        };
        LensFlare {
            toward,
            sprites: vec![sprite(1.0), sprite(-0.5)],
            texture: TextureKey(1),
            material: material.unwrap(),
        }
    }

    #[test]
    fn a_flare_lies_across_the_middle_of_the_screen() {
        // up and to the right. Neither how long it is nor where the camera is matters.
        let quads = flare([1.0, 0.5, -2.0]).quads(&FRONT, &PROJECTION, 2.0);
        let places = quads.iter().map(|quad| quad.map(|(place, _)| place));
        let sun = [[0.25, -1.0], [0.75, -1.0], [0.25, 0.0], [0.75, 0.0]];
        let other = [[-0.5, -0.25], [0.0, -0.25], [-0.5, 0.75], [0.0, 0.75]];
        assert!(places.eq([sun, other]));
        let uvs = quads[0].map(|(_, uv)| uv);
        assert_eq!(uvs, flare([0.0; 3]).sprites[0].uvs);
    }

    #[test]
    fn a_sun_behind_the_camera_has_no_flare() {
        assert!(flare([0.5, 0.25, 1.0])
            .quads(&FRONT, &PROJECTION, 2.0)
            .is_empty());
        assert!(flare([1.0, 0.0, 0.0])
            .quads(&FRONT, &PROJECTION, 2.0)
            .is_empty());
        // and from the other side it has
        let mut back = FRONT;
        (back[0], back[10]) = (-1.0, -1.0);
        assert_eq!(
            flare([0.5, 0.25, 1.0]).quads(&back, &PROJECTION, 2.0).len(),
            2
        );
    }

    #[test]
    fn broken_flares_are_known() {
        assert!(flare([0.0, 0.0, -1.0]).is_finite());
        assert!(!flare([f32::NAN, 0.0, -1.0]).is_finite());
        for edit in [
            |sprite: &mut FlareSprite| sprite.along = f32::NAN,
            |sprite: &mut FlareSprite| sprite.size = f32::INFINITY,
            |sprite: &mut FlareSprite| sprite.uvs[3][1] = f32::NAN,
        ] {
            let mut broken = flare([0.0, 0.0, -1.0]);
            edit(&mut broken.sprites[1]);
            assert!(!broken.is_finite());
        }
    }
}
