//! Flat pictures in the world: particles, target markers, and the trails of shots.

use crate::effect::Corner;
use crate::ground::{cross, normalized};

/// Which way a sprite's plane lies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Facing {
    /// Always seen from the front, and upright on the screen.
    Camera,
    /// Upright along `axis` and turned about it to the camera, both in a space of its own.
    /// Where that space's x, y and z are in the world may stretch the sprite.
    Axis {
        axis: [f32; 3],
        space: [[f32; 3]; 3],
    },
    /// The directions of its right and its top in the world. It does not follow the camera.
    Plane([[f32; 3]; 2]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sprite {
    /// in the world
    pub center: [f32; 3],
    pub facing: Facing,
    /// how far it is turned against the clock in its own plane, in radians
    pub turn: f32,
    /// Where opposite corners are, to the right and up from the center. The first is
    /// where the texture coordinates `uvs[0]` are.
    pub corners: [[f32; 2]; 2],
    /// Those of (first right, first up), (second right, first up), (first right, second
    /// up) and (second right, second up).
    pub uvs: [[f32; 2]; 4],
    pub color: [f32; 4],
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Sprite {
    /// Nothing if its axis points at the camera. The two triangles are 0 1 2 and 1 3 2.
    pub fn corners(&self, view: &[f32; 12]) -> Option<[Corner; 4]> {
        let row = |i: usize| [view[i * 4], view[i * 4 + 1], view[i * 4 + 2]];
        let [right, up] = match self.facing {
            Facing::Camera => [row(0), row(1)],
            Facing::Axis { axis, space } => {
                let axis = normalized(axis)?;
                let [x, y, z] = space;
                // The camera looks along -z. This is z in the sprite's space, but for its length.
                let whole = dot(x, cross(y, z));
                let back = [cross(y, z), cross(z, x), cross(x, y)].map(|v| dot(v, row(2)) / whole);
                let right = normalized(cross(axis, back))?;
                let world = |v: [f32; 3]| std::array::from_fn(|i| dot(v, [x[i], y[i], z[i]]));
                [world(right), world(axis)]
            }
            Facing::Plane(sides) => sides,
        };
        let (sin, cos) = self.turn.sin_cos();
        let [first, second] = self.corners;
        Some(std::array::from_fn(|i| {
            let x = if i % 2 == 0 { first[0] } else { second[0] };
            let y = if i < 2 { first[1] } else { second[1] };
            let (x, y) = (x * cos - y * sin, x * sin + y * cos);
            Corner {
                position: std::array::from_fn(|i| self.center[i] + x * right[i] + y * up[i]),
                uv: self.uvs[i],
                color: self.color,
            }
        }))
    }

    pub fn is_finite(&self) -> bool {
        let facing = match self.facing {
            Facing::Camera => [[0.0; 3]; 4],
            Facing::Axis {
                axis,
                space: [x, y, z],
            } => [axis, x, y, z],
            Facing::Plane([right, up]) => [right, up, right, up],
        };
        let places = self.center.iter().chain(facing.as_flattened());
        let pairs = self.corners.as_flattened().iter();
        let mut numbers = places.chain(pairs).chain(self.uvs.as_flattened());
        numbers.all(|v| v.is_finite())
            && self.color.iter().all(|v| v.is_finite())
            && self.turn.is_finite()
    }
}

/// A place along a strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StripPoint {
    /// the strip's two sides, in the world
    pub sides: [[f32; 3]; 2],
    pub uvs: [[f32; 2]; 2],
    pub color: [f32; 4],
}

/// A ribbon through its points.
#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    pub points: Vec<StripPoint>,
    /// It cannot be seen up to the first distance in front of the camera, and is whole from the second.
    pub fade: [f32; 2],
}

impl Strip {
    pub fn quads(&self, view: &[f32; 12]) -> Vec<[Corner; 4]> {
        let [gone, whole] = self.fade;
        let corner = |point: &StripPoint, side: usize| {
            let position = point.sides[side];
            let row = view[8..11].iter().zip(position);
            let away = -(row.map(|(a, b)| a * b).sum::<f32>() + view[11]);
            let mut color = point.color;
            color[3] *= ((away - gone) / (whole - gone)).clamp(0.0, 1.0);
            Corner {
                position,
                uv: point.uvs[side],
                color,
            }
        };
        let pairs = self.points.windows(2);
        pairs
            .map(|pair| {
                let [from, to] = [&pair[0], &pair[1]];
                [
                    corner(from, 0),
                    corner(from, 1),
                    corner(to, 0),
                    corner(to, 1),
                ]
            })
            .collect()
    }

    pub fn is_finite(&self) -> bool {
        let point = |point: &StripPoint| {
            let sides = point.sides.as_flattened().iter();
            let mut numbers = sides.chain(point.uvs.as_flattened()).chain(&point.color);
            numbers.all(|v| v.is_finite())
        };
        let [gone, whole] = self.fade;
        self.points.iter().all(point) && gone.is_finite() && whole.is_finite() && gone < whole
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRONT: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    /// from the world's +x, looking at -x
    const SIDE: [f32; 12] = [0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

    fn sprite(facing: Facing) -> Sprite {
        Sprite {
            center: [10.0, 20.0, 30.0],
            facing,
            turn: 0.0,
            corners: [[-1.0, -2.0], [3.0, 4.0]],
            uvs: [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
            color: [1.0; 4],
        }
    }

    fn places(sprite: Sprite, view: &[f32; 12]) -> [[f32; 3]; 4] {
        let corners = sprite.corners(view).unwrap();
        corners.map(|corner| corner.position.map(|v| (v * 1000.0).round() / 1000.0))
    }

    #[test]
    fn a_sprite_follows_the_camera() {
        let facing = sprite(Facing::Camera);
        let front = [
            [9.0, 18.0, 30.0],
            [13.0, 18.0, 30.0],
            [9.0, 24.0, 30.0],
            [13.0, 24.0, 30.0],
        ];
        assert_eq!(places(facing, &FRONT), front);
        let side = [
            [10.0, 18.0, 31.0],
            [10.0, 18.0, 27.0],
            [10.0, 24.0, 31.0],
            [10.0, 24.0, 27.0],
        ];
        assert_eq!(places(facing, &SIDE), side);
        let uvs = facing.corners(&FRONT).unwrap().map(|corner| corner.uv);
        assert_eq!(uvs, facing.uvs);
        let plane = sprite(Facing::Plane([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]));
        assert_eq!(places(plane, &FRONT), front);
        assert_eq!(places(plane, &SIDE), front);
    }

    #[test]
    fn a_sprite_turns_against_the_clock() {
        let mut turned = sprite(Facing::Camera);
        turned.turn = std::f32::consts::FRAC_PI_2;
        // right becomes up, and up becomes left
        assert_eq!(places(turned, &FRONT)[1], [12.0, 23.0, 30.0]);
    }

    #[test]
    fn a_sprite_turns_about_its_axis() {
        // lying along x, seen from the front: its right is down
        let along_x = |space| {
            sprite(Facing::Axis {
                axis: [2.0, 0.0, 0.0],
                space,
            })
        };
        let lying = along_x([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        assert_eq!(places(lying, &FRONT)[0], [8.0, 21.0, 30.0]);
        assert_eq!(places(lying, &FRONT)[3], [14.0, 17.0, 30.0]);
        // and from its end nothing is seen
        assert_eq!(lying.corners(&SIDE), None);
        // a space twice as long along its x, which is the world's y
        let stretched = along_x([[0.0, 2.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]);
        assert_eq!(places(stretched, &FRONT)[3], [13.0, 28.0, 30.0]);
        // one that leans: the sprite's right leans with it
        let leaning = along_x([[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        assert_eq!(places(leaning, &FRONT)[3], [11.0, 17.0, 30.0]);
        // a mirrored one still turns to the camera the same way
        let mirrored = along_x([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]]);
        assert_eq!(places(mirrored, &FRONT)[3], [14.0, 23.0, 30.0]);
    }

    fn point(x: f32, z: f32) -> StripPoint {
        StripPoint {
            sides: [[x, 0.0, z], [x, 1.0, z]],
            uvs: [[x, 0.0], [x, 1.0]],
            color: [1.0; 4],
        }
    }

    #[test]
    fn a_strip_joins_its_points_and_fades_near_the_camera() {
        let strip = Strip {
            points: vec![point(0.0, -5.0), point(1.0, -20.0), point(2.0, -50.0)],
            fade: [10.0, 30.0],
        };
        let quads = strip.quads(&FRONT);
        assert_eq!(quads.len(), 2);
        assert_eq!(quads[0][2], quads[1][0]);
        assert_eq!(quads[0][1].position, [0.0, 1.0, -5.0]);
        assert_eq!(quads[0][3].uv, [1.0, 1.0]);
        // half a strip fades to a quarter, and a camera 20 farther back sees all of it
        let mut half = strip.clone();
        half.points[1].color[3] = 0.5;
        assert_eq!(half.quads(&FRONT)[0][3].color[3], 0.25);
        let mut back = FRONT;
        back[11] = -20.0;
        assert_eq!(half.quads(&back)[0][3].color[3], 0.5);
        let alphas = [quads[0][0], quads[0][3], quads[1][3]].map(|corner| corner.color[3]);
        assert_eq!(alphas, [0.0, 0.5, 1.0]);
        // one point has no length
        let short = Strip {
            points: vec![point(0.0, -5.0)],
            fade: [10.0, 30.0],
        };
        assert!(short.quads(&FRONT).is_empty() && short.is_finite());
        let never = Strip {
            fade: [30.0, 30.0],
            ..short
        };
        assert!(!never.is_finite());
    }
}
