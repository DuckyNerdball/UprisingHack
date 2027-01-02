//! Quads the game lays flat on the ground: the round shadows under Pit and the enemies.
//!
//! The game gives a geometry shader one point for each. Where the shader puts the
//! corners is worked out here instead.

/// Texture coordinates of [`GroundQuad::corners`]. The texture is a quarter of the
/// shadow, and mirrored.
pub const GROUND_UVS: [[f32; 2]; 4] = [[0.0, 1.0], [2.0, 1.0], [0.0, -1.0], [2.0, -1.0]];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundQuad {
    /// in the world
    pub center: [f32; 3],
    /// away from the ground
    pub normal: [f32; 3],
    /// which way it is turned. The game always has z.
    pub axis: [f32; 3],
    /// from the center to its sides, across the axis and along it. They differ under some Idols.
    pub size: [f32; 2],
    pub color: [f32; 4],
}

pub(crate) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(crate) fn normalized(v: [f32; 3]) -> Option<[f32; 3]> {
    let size = v.iter().map(|v| v * v).sum::<f32>().sqrt();
    (size > 1e-6).then(|| v.map(|v| v / size))
}

impl GroundQuad {
    /// Nothing if the axis is along the normal. The two triangles are 0 1 2 and 1 3 2.
    pub fn corners(&self) -> Option<[[f32; 3]; 4]> {
        let side = normalized(cross(self.axis, self.normal))?;
        let along = normalized(cross(self.normal, side))?;
        let corner = |a: f32, b: f32| {
            let (a, b) = (a * self.size[0], b * self.size[1]);
            std::array::from_fn(|i| self.center[i] + a * side[i] + b * along[i])
        };
        Some([
            corner(-1.0, -1.0),
            corner(1.0, -1.0),
            corner(-1.0, 1.0),
            corner(1.0, 1.0),
        ])
    }

    pub fn is_finite(&self) -> bool {
        let places = [self.center, self.normal, self.axis];
        let numbers = places.as_flattened().iter().chain(&self.color);
        numbers.chain(&self.size).all(|v| v.is_finite())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(normal: [f32; 3], axis: [f32; 3]) -> GroundQuad {
        GroundQuad {
            center: [10.0, 2.0, -5.0],
            normal,
            axis,
            size: [3.0; 2],
            color: [1.0; 4],
        }
    }

    #[test]
    fn a_quad_lies_on_the_ground() {
        let flat = quad([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]).corners().unwrap();
        let want = [
            [13.0, 2.0, -8.0],
            [7.0, 2.0, -8.0],
            [13.0, 2.0, -2.0],
            [7.0, 2.0, -2.0],
        ];
        assert_eq!(flat, want);
        // on a slope it keeps its size, and its normal need not be of length 1
        let tilted = quad([0.0, 4.0, 3.0], [0.0, 0.0, 1.0]).corners().unwrap();
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        assert!(near(tilted[0], [13.0, 3.8, -7.4]), "{tilted:?}");
        assert!(near(tilted[3], [7.0, 0.2, -2.6]), "{tilted:?}");
    }

    #[test]
    fn a_long_quad_is_long_along_its_axis() {
        // as the game's shader has it under an Idol, whose half sides are 18 and 20
        let axis = [-0.629_321_2, 0.0, 0.777_145_6];
        let long = GroundQuad { size: [18.0, 20.0], ..quad([0.0, 1.0, 0.0], axis) };
        let corners = long.corners().unwrap();
        let length = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum::<f32>().sqrt();
        assert!((length(corners[0], corners[1]) - 36.0).abs() < 1e-4);
        assert!((length(corners[0], corners[2]) - 40.0).abs() < 1e-4);
        let along: [f32; 3] = std::array::from_fn(|i| (corners[2][i] - corners[0][i]) / 40.0);
        assert!(along.iter().zip(axis).all(|(a, b)| (a - b).abs() < 1e-5), "{along:?}");
    }

    #[test]
    fn an_axis_along_the_normal_gives_nothing() {
        assert_eq!(quad([0.0, 0.0, 2.0], [0.0, 0.0, 1.0]).corners(), None);
        assert_eq!(quad([0.0; 3], [0.0, 0.0, 1.0]).corners(), None);
    }
}
