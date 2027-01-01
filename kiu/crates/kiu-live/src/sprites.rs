//! Turns what the game gives its geometry shaders into sprites and strips. The shaders are explained in
//! docs/reconstruction/r4-effects.md.
//!
//! Places are relative to the camera, but turned as the world is.
use kiu_engine::flare::FlareSprite;
use kiu_engine::sprite::{Facing, Sprite, Strip, StripPoint};
use std::f32::consts::PI;

type Row = [f32; 4];
/// the vertex shader's input registers
pub type Input = [Row; 9];

/// where each geometry shader starts
const PARTICLES: u32 = 276;
const FACING: u32 = 182;
const TRAILS: u32 = 89;
const TUBES: u32 = 75;

/// The geometry shader's own numbers follow the vertex shader's from here.
pub const GEOMETRY: u32 = 128;
const FLARE: u32 = 5;

/// a trail nearer than the first is gone and one farther than the second whole, counted from the near plane as clip z is
const TRAIL_FADE: [f32; 2] = [2.0, 20.0];

/// for strips whose colors have it already
const NO_FADE: [f32; 2] = [-2e6, -1e6];

/// a beam whose ends are this close together on the screen, as the cosine between them, is only its round sprite
const END_ON: f32 = 0.999_595_64;

pub enum Shapes {
    Sprites(Vec<Sprite>),
    Strips(Vec<Strip>),
    /// the sun's direction and what lies on its line
    Flare([f32; 3], Vec<FlareSprite>),
}

/// The rows of the uniforms that hold the draw's view and the last two of its projection.
pub fn matrices(entry: u32) -> Option<([u32; 3], [u32; 2])> {
    match entry {
        PARTICLES => Some(([90, 91, 92], [88, 89])),
        FACING | TRAILS | TUBES => Some(([4, 5, 6], [2, 3])),
        FLARE => Some(([25, 26, 27], [88, 89])),
        _ => None,
    }
}

/// `uniform` gives the vertex shader's numbers and `switches` its bools.
pub fn decode(entry: u32, inputs: &[Input], uniform: impl Fn(u32) -> Option<Row>, switches: u32) -> Result<Shapes, String> {
    let row = |number| uniform(number).ok_or(format!("uniform {number} was not seen"));
    match entry {
        PARTICLES => particles(inputs, row, switches).map(Shapes::Sprites),
        FLARE => flare(inputs, row),
        FACING => {
            let mut sprites = Vec::new();
            for input in inputs {
                facing(input, row, &mut sprites)?;
            }
            Ok(Shapes::Sprites(sprites))
        }
        TRAILS => {
            let [z, w] = [row(2)?, row(3)?];
            // the depth is the view's z made positive, times almost 1, and what is added to it
            if z[..2] != [0.0; 2] || !(0.5..2.0).contains(&z[2]) || w != [0.0, 0.0, -1.0, 0.0] {
                return Err(format!("trails with another projection {z:?} {w:?}"));
            }
            trails(inputs, TRAIL_FADE.map(|depth| (depth + z[3]) / z[2])).map(Shapes::Strips)
        }
        TUBES => tubes(inputs, row).map(Shapes::Strips),
        _ => Err(format!("geometry shader {entry}")),
    }
}

fn dot(a: Row, b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(v: [f32; 3]) -> f32 {
    v.iter().map(|v| v * v).sum::<f32>().sqrt()
}

/// Bools 1 to 4 choose how a particle is turned. The shader asks for the third first, then the second, then the fourth. The
/// first makes the turn that the third and second need, and changes nothing else.
fn particles(inputs: &[Input], row: impl Fn(u32) -> Result<Row, String>, switches: u32) -> Result<Vec<Sprite>, String> {
    let rows = |first: u32| -> Result<[Row; 3], String> { Ok([row(first)?, row(first + 1)?, row(first + 2)?]) };
    // zeros are not always sent
    let or_zero = |number| row(number).unwrap_or_default();
    let (moved, pivot, scale, turned) = (or_zero(6), or_zero(41), row(42)?, or_zero(43));
    let (view, to_view, to_world, coordinates) = (rows(90)?, rows(29)?, rows(38)?, rows(11)?);
    // a direction of the particles' own, in the world
    let world = |direction: [f32; 3]| -> [f32; 3] {
        let seen = to_view.map(|row| dot(row, direction));
        std::array::from_fn(|i| (0..3).map(|k| view[k][i] * seen[k]).sum())
    };
    let is_on = |bool: u32| switches >> bool & 1 != 0;
    inputs
        .iter()
        .map(|input| {
            let half: [f32; 2] = std::array::from_fn(|i| scale[i] * input[1][i] * input[8][i]);
            let angles: [f32; 3] = std::array::from_fn(|i| turned[i] + input[2][i]);
            let [sx, sy, sz] = angles.map(f32::sin);
            let [cx, cy, cz] = angles.map(f32::cos);
            // the first two columns of a turn about x, then y, then z
            let right = [cy * cz, cy * sz, -sy];
            let up = [sx * sy * cz - cx * sz, sx * sy * sz + cx * cz, sx * cy];
            let space = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(world);
            let (facing, turn, stretch) = match [1, 2, 3, 4].map(is_on) {
                [true, _, true, _] => (Facing::Plane([world(right), world(up)]), 0.0, 1.0),
                [true, true, false, _] => (Facing::Axis { axis: up, space }, 0.0, 1.0),
                [_, false, false, is_level] => {
                    let sizes = space.map(length);
                    if is_level || sizes.iter().any(|size| (size / sizes[0] - 1.0).abs() > 0.01) {
                        let sides = flattened(rows(32)?, to_view, angles[2], is_level).ok_or("a space without a depth")?;
                        // from the screen into the world
                        let world = |[x, y]: [f32; 2]| std::array::from_fn(|i| view[0][i] * x + view[1][i] * y);
                        (Facing::Plane(sides.map(world)), 0.0, 1.0)
                    } else {
                        (Facing::Camera, angles[2], sizes[0])
                    }
                }
                _ => return Err(format!("particles turned in way {:04b}", switches >> 1 & 15)),
            };
            // the pivot is in halves of the size
            let corner = |sign: f32| std::array::from_fn(|i| (sign - pivot[i]) * half[i] * stretch);
            let place = [0, 1, 2].map(|i| moved[i] + input[0][i]);
            let color = [input[3][0], input[3][1], input[3][2], input[4][0]];
            let center = to_world.map(|row| dot(row, place) + row[3]);
            let uvs = particle_uvs(input, coordinates);
            Ok(Sprite { center, facing, turn, corners: [corner(1.0), corner(-1.0)], uvs, color })
        })
        .collect()
}

/// The sides on the screen of a particle that faces the camera in a stretched space, as instructions 119 to 189 make them:
/// right and up are square to the camera's direction in the space itself, and the screen gets their shadows, turned.
/// A level one has the space's y up, or its x seen along y, and not the camera's.
fn flattened(from_view: [Row; 3], to_view: [Row; 3], turn: f32, is_level: bool) -> Option<[[f32; 2]; 2]> {
    /// how far from y the shader still takes it, as a cosine
    const ALONG_Y: f32 = 0.999_984_74;
    let normalized = |v: [f32; 3]| Some(v.map(|x| x / length(v))).filter(|v| v.iter().all(|x| x.is_finite()));
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let back = normalized(from_view.map(|row| row[2]))?;
    let up = match is_level {
        true if back[1].abs() < ALONG_Y => [0.0, 1.0, 0.0],
        true => [1.0, 0.0, 0.0],
        false => normalized(from_view.map(|row| row[1]))?,
    };
    let up = normalized(cross(back, cross(up, back)))?;
    let right = normalized(cross(up, back))?;
    let (sin, cos) = turn.sin_cos();
    Some([right, up].map(|side| {
        let [x, y] = [0, 1].map(|i| dot(to_view[i], side));
        [cos * x - sin * y, sin * x + cos * y]
    }))
}

/// A part of the texture with a corner, a size and a turn about the texture's middle.
fn particle_uvs(input: &Input, rows: [Row; 3]) -> [[f32; 2]; 4] {
    let ([left, bottom, ..], [width, height, ..]) = (input[5], input[6]);
    let (sin, cos) = input[7][0].sin_cos();
    let at = |x: f32, y: f32| {
        let (x, y) = (x - 0.5 - left, y - 0.5 + bottom);
        let (u, v) = (0.5 + width * (cos * x - sin * y), 0.5 + height * (sin * x + cos * y));
        [0, 1].map(|i| rows[i][0] * u + rows[i][1] * v + rows[i][3])
    };
    [at(1.0, 1.0), at(0.0, 1.0), at(1.0, 0.0), at(0.0, 0.0)]
}

/// Target markers and glows, and beams, which go from a place to another. A turn of 8 or more says it is a beam, and is 16 too much.
fn facing(input: &Input, row: impl Fn(u32) -> Result<Row, String>, sprites: &mut Vec<Sprite>) -> Result<(), String> {
    let [place, line, [x0, y0, x1, y1], color, [u0, v0, u1, v1], ..] = *input;
    let (center, size) = ([place[0], place[1], place[2]], place[3]);
    let beam = line[3].abs() >= 8.0;
    let turn = if beam { line[3].abs() - 16.0 } else { line[3] };
    let color = color.map(|v| v / 255.0);
    let round = |[left, right]: [f32; 2], alpha: f32| Sprite {
        center,
        facing: Facing::Camera,
        // the shader has right, up and the turn the other way around, and turns no further than half around
        turn: if turn.abs() < PI { -turn } else { PI },
        corners: [[-x0 * size, -y0 * size], [-x1 * size, -y1 * size]],
        uvs: [[left, v0], [right, v0], [left, v1], [right, v1]],
        color: [color[0], color[1], color[2], alpha],
    };
    if !beam {
        sprites.push(round([u0, u1], color[3]));
        return Ok(());
    }

    // instructions 65 to 170, where the screen is on its side
    let (across, down, depth) = (row(0)?, row(1)?, row(3)?);
    let view = [row(4)?, row(5)?, row(6)?];
    let end: [f32; 3] = std::array::from_fn(|i| center[i] + line[i]);
    let seen = |place: [f32; 3]| {
        let place = view.map(|row| dot(row, place) + row[3]);
        [across, down, depth].map(|row| dot(row, place) + row[3])
    };
    let normalized = |v: [f32; 3]| v.map(|x| x / length(v));
    let cosine = |a: [f32; 3], b: [f32; 3]| (0..3).map(|i| a[i] * b[i]).sum::<f32>();
    let (from, to) = (seen(center), seen(end));
    let (a, b) = (normalized(from), normalized(to));
    let side = [a[1] * b[2] - b[1] * a[2], a[2] * b[0] - b[2] * a[0]];
    let far = side[0].hypot(side[1]);
    // the share of the beam that is seen from its side, the rest goes to a round sprite at its beginning
    let mut share = 0.0;
    if far > 0.0 {
        let [x, y] = side.map(|v| v / far);
        let (right, up) = (view[0], view[1]);
        let along: [f32; 3] = std::array::from_fn(|i| (right[i] * x + up[i] * y) * size);
        let wide: [f32; 3] = std::array::from_fn(|i| (up[i] * x - right[i] * y) * size);
        let straight = cosine(a, b);
        if straight <= END_ON {
            let moved = |[p, q, w]: [f32; 3], by: f32| normalized([p + y * across[1] * size * by, q + x * down[0] * size * by, w]);
            let ends = (1.0 - cosine(a, moved(from, x0))) + (1.0 - cosine(b, moved(to, x1)));
            share = ((1.0 - straight) / ends - 0.2).clamp(0.0, 1.0);
        }
        if share > 0.0 {
            sprites.push(Sprite {
                center: std::array::from_fn(|i| center[i] + along[i] * x0),
                facing: Facing::Plane([std::array::from_fn(|i| line[i] + along[i] * (x1 - x0)), wide]),
                turn: 0.0,
                corners: [[0.0, y0], [1.0, y1]],
                uvs: [[u0, v0], [u1, v0], [u0, v1], [u1, v1]],
                color: [color[0], color[1], color[2], color[3] * share],
            });
        }
    }
    let alpha = color[3] * (1.0 - share);
    if alpha > 0.0 {
        // its picture is left of the beam's, and the farther of the two is drawn first
        let cap = round([(u0 + 2.0 * (v1 - v0)).max(0.0), u0], alpha);
        let at = sprites.len() - usize::from(share > 0.0 && from[2] > to[2]);
        sprites.insert(at, cap);
    }
    Ok(())
}

/// Sprites placed on the screen, which is on its side: x goes up and y to the left, from -1 to 1. The last one is at the sun and
/// the others on the line from there through the middle. Sizes are in pixels.
fn flare(inputs: &[Input], row: impl Fn(u32) -> Result<Row, String>) -> Result<Shapes, String> {
    let [sun_up, sun_left, ..] = inputs.last().ok_or("a flare without sprites")?[0];
    let view = [row(25)?, row(26)?, row(27)?];
    let ([a, up, b, c], [left, d, e, f]) = (row(86)?, row(87)?);
    if [a, b, c, d, e, f] != [0.0; 6] || up == 0.0 || left == 0.0 {
        return Err(format!("another projection {:?} {:?}", row(86)?, row(87)?));
    }
    let seen = [sun_left / left, sun_up / up, -1.0];
    let far = length(seen);
    let toward = std::array::from_fn(|i| (0..3).map(|k| view[k][i] * seen[k]).sum::<f32>() / far);
    let whole = sun_up * sun_up + sun_left * sun_left;
    let sprites = inputs.iter().map(|input| {
        let [[x, y, ..], [u, v, ..], [size, other, ..], ..] = *input;
        let along = if whole > 0.0 { (x * sun_up + y * sun_left) / whole } else { 0.0 };
        if (x - along * sun_up).abs().max((y - along * sun_left).abs()) > 1e-4 || size != other {
            return Err("a flare that is not on a line of squares".to_string());
        }
        // each shows a quarter of the texture
        let uvs = [[u + 0.5, v + 0.5], [u, v + 0.5], [u + 0.5, v], [u, v]];
        Ok(FlareSprite { along, size: size / 120.0, uvs })
    });
    Ok(Shapes::Flare(toward, sprites.collect::<Result<_, _>>()?))
}

/// Two points make a piece of a trail, each a side of it: a curve from a place through three others given from it. A piece
/// goes on from the one before unless the first point's w is negative.
fn trails(inputs: &[Input], fade: [f32; 2]) -> Result<Vec<Strip>, String> {
    let mut strips: Vec<Strip> = Vec::new();
    for pair in inputs.as_chunks::<2>().0 {
        let [first, second] = pair;
        if first[0][3] < 0.0 || strips.is_empty() {
            strips.push(Strip { points: Vec::new(), fade });
        }
        let points = &mut strips.last_mut().expect("one was pushed").points;
        let ([mut along, mut shade, mut u, v0], [step, shade_step, u_step, v1]) = (first[4], second[4]);
        let mut left = second[0][3];
        if left.is_nan() || left >= 256.0 {
            return Err(format!("a trail of {left} steps"));
        }
        while left > 0.0 {
            let back = 1.0 - along;
            let [b, c, d] = [3.0 * back * back * along, 3.0 * back * along * along, along * along * along];
            // the four add up to 1
            let sides = pair.map(|side| [0, 1, 2].map(|i| side[0][i] + b * side[1][i] + c * side[2][i] + d * side[3][i]));
            let color = std::array::from_fn(|i| (first[5][i] + (second[5][i] - first[5][i]) * shade) / 255.0);
            points.push(StripPoint { sides, uvs: [[u, v0], [u, v1]], color });
            (along, shade, u, left) = (along + step, shade + shade_step, u + u_step, left - 1.0);
        }
    }
    Ok(strips)
}

/// Four points make a tube around a curve from the first to the last. All four pull the middle and its two sides along. The
/// first and last have the colors and radii of the ends. The second and third have how many corners the nearer half's rings
/// have, and the texture's place along the tube.
fn tubes(inputs: &[Input], row: impl Fn(u32) -> Result<Row, String>) -> Result<Vec<Strip>, String> {
    #[derive(Clone, Copy)]
    struct Ring {
        /// the middle and the directions of its corners
        frame: [[f32; 3]; 3],
        radius: f32,
        along: f32,
        color: Row,
        corners: f32,
    }
    let view = [row(4)?, row(5)?, row(6)?];
    // Unlike the others', these places are not relative to the camera. Each tube has its own origin.
    let origin: [f32; 3] = std::array::from_fn(|k| view.iter().map(|row| row[k] * row[3]).sum());
    let (depth, [_, gone, whole, slope]) = (row(2)?, row(GEOMETRY + 4)?);
    let faded = |ring: Ring| {
        let seen = view.map(|row| dot(row, ring.frame[0]) + row[3]);
        let away = -(dot(depth, seen) + depth[3]);
        let mut color = ring.color;
        color[3] *= if away < whole { (slope * (away - gone)).max(0.0) } else { 1.0 };
        color
    };
    // The next corner's direction and place around the ring. One with fewer corners than the other waits at its last.
    let next = |([x, y], u, left): ([f32; 2], f32, f32), corners: f32| {
        if left <= LAST {
            return ([1.0, 0.0], 1.0, left - 1.0);
        }
        let (sin, cos) = if corners > 2.0 { (2.0 * PI / corners).sin_cos() } else { (0.0, -1.0) };
        ([cos * x - sin * y, sin * x + cos * y], u + 1.0 / corners, left - 1.0)
    };
    /// as the shader counts, with room for rounding
    const LAST: f32 = 1.01;

    let mut strips = Vec::new();
    for piece in inputs.as_chunks::<4>().0 {
        let modes = piece.map(|point| point[4]);
        if modes.map(|mode| mode[0] < 0.01) != [true, false, false, true] {
            return Err("a tube's points in another order".into());
        }
        let [[_, steps, first_radius, _], [_, first_corners, first_along, _], [_, last_corners, last_along, _], [_, _, last_radius, _]] = modes;
        if [steps, first_corners, last_corners].iter().any(|count| !(0.0..256.0).contains(count)) {
            return Err(format!("a tube of {steps} steps with {first_corners} and {last_corners} corners"));
        }
        let end = |point: &Input, radius, along, corners| Ring {
            frame: [0, 1, 2].map(|i| [point[i][0], point[i][1], point[i][2]]),
            radius,
            along,
            color: point[3].map(|v| v / 255.0),
            corners,
        };
        let first = end(&piece[0], first_radius, first_along, first_corners);
        let last = end(&piece[3], last_radius, last_along, last_corners);
        let mut from = first;
        for step in 1..=steps.round() as u32 {
            let t = step as f32 / steps;
            let mix = |a: f32, b: f32| a + (b - a) * t;
            let to = if step as f32 + LAST > steps + 1.0 {
                last
            } else {
                let back = 1.0 - t;
                let shares = [back * back * back, 3.0 * back * back * t, 3.0 * back * t * t, t * t * t];
                let pulled = |i: usize| std::array::from_fn(|k| (0..4).map(|point| shares[point] * piece[point][i][k]).sum());
                let direction = |i| {
                    let v: [f32; 3] = pulled(i);
                    v.map(|x| x / length(v))
                };
                Ring {
                    frame: [pulled(0), direction(1), direction(2)],
                    radius: mix(first.radius, last.radius),
                    along: mix(first.along, last.along),
                    color: std::array::from_fn(|i| mix(first.color[i], last.color[i])),
                    corners: if t <= 0.5 { first.corners } else { last.corners },
                }
            };
            let rings = [from, to];
            let colors = rings.map(faded);
            let corner = |i: usize, ([x, y], u, _): ([f32; 2], f32, f32)| {
                let Ring { frame: [middle, right, up], radius, along, .. } = rings[i];
                (std::array::from_fn(|k| origin[k] + middle[k] + radius * (x * right[k] + y * up[k])), [along, u])
            };
            let mut at = rings.map(|ring| ([1.0, 0.0], 0.0, ring.corners));
            while at.iter().any(|(_, _, left)| *left > 0.01) {
                let to = [0, 1].map(|i| next(at[i], rings[i].corners));
                let points = [0, 1].map(|i| {
                    let [(a, a_uv), (b, b_uv)] = [corner(i, to[i]), corner(i, at[i])];
                    StripPoint { sides: [a, b], uvs: [a_uv, b_uv], color: colors[i] }
                });
                strips.push(Strip { points: points.to_vec(), fade: NO_FADE });
                at = to;
            }
            from = to;
        }
    }
    Ok(strips)
}

pub fn json(shapes: &Shapes) -> String {
    let list = |items: Vec<String>| format!("[{}]", items.join(","));
    match shapes {
        Shapes::Sprites(sprites) => {
            let one = |s: &Sprite| {
                let facing = match s.facing {
                    Facing::Camera => "\"camera\"".into(),
                    Facing::Axis { axis, space } => format!("{{\"axis\":{{\"axis\":{axis:?},\"space\":{space:?}}}}}"),
                    Facing::Plane(sides) => format!("{{\"plane\":{sides:?}}}"),
                };
                format!(
                    "{{\"center\":{:?},\"facing\":{facing},\"turn\":{:?},\"corners\":{:?},\"uvs\":{:?},\"color\":{:?}}}",
                    s.center, s.turn, s.corners, s.uvs, s.color
                )
            };
            format!("\"sprites\":{}", list(sprites.iter().map(one).collect()))
        }
        Shapes::Flare(toward, sprites) => {
            let one = |s: &FlareSprite| format!("{{\"along\":{:?},\"size\":{:?},\"uvs\":{:?}}}", s.along, s.size, s.uvs);
            format!("\"flare\":{{\"toward\":{toward:?},\"sprites\":{}}}", list(sprites.iter().map(one).collect()))
        }
        Shapes::Strips(strips) => {
            let point = |p: &StripPoint| format!("{{\"sides\":{:?},\"uvs\":{:?},\"color\":{:?}}}", p.sides, p.uvs, p.color);
            let one = |s: &Strip| format!("{{\"fade\":{:?},\"points\":{}}}", s.fade, list(s.points.iter().map(point).collect()));
            format!("\"strips\":{}", list(strips.iter().map(one).collect()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    const ONES: Row = [1.0; 4];

    /// A particle at 1, 2, 3 with halves of 4 and 6.
    fn particle() -> Input {
        let mut input = [[0.0; 4]; 9];
        input[0] = [1.0, 2.0, 3.0, 1.0];
        input[1] = [2.0, 3.0, 1.0, 1.0];
        input[3] = [0.5, 0.25, 1.0, 0.0];
        input[4] = [0.75, 0.0, 0.0, 1.0];
        input[6] = [1.0, 1.0, 0.0, 0.0];
        input[8] = [2.0, 2.0, 1.0, 1.0];
        input
    }

    /// A tube of three steps, from three corners to five, that turns, grows and fades from red to blue.
    fn tube() -> [Input; 4] {
        let mut points = [[[0.0; 4]; 9]; 4];
        let places = [[0.0, 0.0, -6.0], [1.0, 0.5, -8.0], [2.0, -0.5, -10.0], [4.0, 1.0, -30.0]];
        for (point, place) in points.iter_mut().zip(places) {
            point[0] = [place[0], place[1], place[2], 1.0];
            point[1] = [1.0, 0.1 * place[0], 0.0, 1.0];
            point[2] = [0.0, 1.0, 0.1 * place[1], 1.0];
        }
        (points[0][3], points[3][3]) = ([255.0, 0.0, 0.0, 255.0], [0.0, 0.0, 255.0, 51.0]);
        points[0][4] = [0.0, 3.0, 0.5, 1.0];
        points[1][4] = [1.0, 3.0, 0.25, 1.0];
        points[2][4] = [1.0, 5.0, 0.75, 1.0];
        points[3][4] = [0.0, 0.0, 2.0, 1.0];
        points
    }

    /// Looks from a place of its own, turned about the y axis.
    fn tube_uniform(number: u32) -> Option<Row> {
        Some(match number {
            0 => [1.5, 0.0, 0.0, 0.0],
            1 => [0.0, 2.0, 0.0, 0.0],
            2 => [0.0, 0.0, 0.99, 0.5],
            3 => [0.0, 0.0, -1.0, 0.0],
            4 => [0.8, 0.0, 0.6, -2.0],
            5 => [0.0, 1.0, 0.0, 0.5],
            6 => [-0.6, 0.0, 0.8, 1.0],
            7..=10 => [0.0; 4],
            132 => [0.0, 2.0, 12.0, 0.1],
            _ => return None,
        })
    }

    #[test]
    fn four_points_make_a_tube() {
        let Ok(Shapes::Strips(strips)) = decode(TUBES, &tube(), tube_uniform, 0) else { panic!("no tube") };
        // rings of 3, 3, 5 and 5 corners, joined by as many sides as the larger has
        assert_eq!(strips.len(), 3 + 5 + 5);
        let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
        let start = strips[0].points[0];
        assert!(near(&start.sides[1], &[-1.7, 0.5, -6.4]), "{start:?}");
        // a third around, with 0.866 up
        assert!(near(&start.sides[0], &[-2.45, 0.933, -6.4]), "{start:?}");
        assert!(near(start.uvs.as_flattened(), &[0.25, 1.0 / 3.0, 0.25, 0.0]));
        // 3.262 away, of which 2 do not show and 10 make it whole
        assert!(near(&start.color, &[1.0, 0.0, 0.0, 0.1262]), "{start:?}");
        let end = strips[12].points[1];
        assert!(near(&end.sides[0], &[3.8, 2.3, -30.4]) && near(&end.color, &[0.0, 0.0, 1.0, 0.2]), "{end:?}");
        assert!(near(end.uvs.as_flattened(), &[0.75, 1.0, 0.75, 0.8]));

        let mut other = tube();
        other[1][4][0] = 0.0;
        assert!(decode(TUBES, &other, tube_uniform, 0).is_err());
        other[1][4] = [1.0, 1e9, 0.0, 0.0];
        assert!(decode(TUBES, &other, tube_uniform, 0).is_err());
    }

    /// `KIU_SHADER=10.bin cargo test -p kiu-live tubes_are -- --ignored`, with that file out of `us/0.arc`
    #[test]
    #[ignore = "needs a shader of the game"]
    fn tubes_are_where_the_games_shader_puts_them() {
        use zakuro_gpu::shader::{continue_geometry, run_vertices, Emitter, ShaderState, ShaderUnit};
        let file = std::fs::read(std::env::var("KIU_SHADER").unwrap()).unwrap();
        let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        let binary = 8 + word(4) as usize * 4;
        let unit = |program: usize| {
            let mut unit = ShaderUnit::new();
            let (code, codes, swizzles, count) = (word(binary + 8), word(binary + 12), word(binary + 16), word(binary + 20));
            (0..codes).for_each(|i| unit.upload_program(word(binary + (code + i * 4) as usize)));
            (0..count).for_each(|i| unit.upload_descriptor(word(binary + (swizzles + i * 8) as usize)));
            let at = word(8 + program * 4) as usize;
            unit.entry_point = word(at + 8);
            for i in 0..word(at + 0x1C) as usize {
                let constant = at + word(at + 0x18) as usize + i * 20;
                match word(constant) & 0xFFFF {
                    0 => unit.bool_uniforms |= ((word(constant + 4) & 1) as u16) << (word(constant) >> 16),
                    2 => {
                        unit.float_uniforms[(word(constant) >> 16) as usize] = [4, 8, 12, 16].map(|k| {
                            let bits = word(constant + k);
                            if bits & 0x7F_FFFF == 0 { 0.0 } else { f32::from_bits(bits >> 23 << 31 | ((bits >> 16 & 0x7F) + 64) << 23 | (bits & 0xFFFF) << 7) }
                        });
                    }
                    kind => panic!("constant {kind}"),
                }
            }
            unit
        };
        let (mut vertex, mut geometry) = (unit(0), unit(1));
        for i in 0..11 {
            vertex.float_uniforms[i as usize] = tube_uniform(i).unwrap();
        }
        for i in 0..4 {
            geometry.float_uniforms[i as usize] = tube_uniform(i).unwrap();
        }
        geometry.float_uniforms[4] = tube_uniform(132).unwrap();

        for [steps, first, last] in [[3, 3, 5], [1, 4, 4], [7, 6, 2], [4, 1, 3], [16, 12, 12], [2, 8, 3]] {
            let mut points = tube();
            (points[0][4][1], points[1][4][1], points[2][4][1]) = (steps as f32, first as f32, last as f32);
            let mut inputs = [[[0.0; 4]; 16]; 4];
            for (all, some) in inputs.iter_mut().zip(points) {
                all[..9].copy_from_slice(&some);
            }
            for (i, made) in run_vertices(&vertex, &inputs).iter().enumerate() {
                geometry.float_uniforms[20 + i * 5..25 + i * 5].copy_from_slice(&made[..5]);
            }
            let mut emitter = Emitter::default();
            continue_geometry(&geometry, &mut ShaderState::new(), &mut emitter);
            let Ok(Shapes::Strips(strips)) = decode(TUBES, &points, tube_uniform, 0) else { panic!("no tube") };
            assert_eq!(emitter.triangles.len(), strips.len() * 2, "{steps} {first} {last}");
            for (strip, pair) in strips.iter().zip(emitter.triangles.as_chunks::<2>().0) {
                let [from, to] = [strip.points[0], strip.points[1]];
                let want = |(point, side): (StripPoint, usize)| {
                    let row = |i| tube_uniform(i).unwrap();
                    let seen = [4, 5, 6].map(|i| dot(row(i), point.sides[side]));
                    let mut all: Vec<f32> = (0..4).map(|i| dot(row(i), seen) + row(i)[3]).collect();
                    all.extend(point.color);
                    all.extend(point.uvs[side]);
                    all
                };
                // any corner may be first, but they turn the same way
                let [a, b, next_a, next_b] = [(from, 1), (to, 1), (from, 0), (to, 0)].map(want);
                for (triangle, want) in pair.iter().zip([[&a, &b, &next_a], [&b, &next_b, &next_a]]) {
                    let got = triangle.map(|vertex| [vertex[0].as_slice(), &vertex[1], &vertex[2][..2]].concat());
                    let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
                    let same = (0..3).any(|first| (0..3).all(|i| near(&got[(first + i) % 3], want[i])));
                    assert!(same, "{steps} {first} {last}: {got:?}, not {want:?}");
                }
            }
        }
    }

    /// The particles' space is the world moved by 10 along x and twice as large.
    fn uniform(number: u32) -> Option<Row> {
        Some(match number {
            11 | 90 => [1.0, 0.0, 0.0, 0.0],
            12 | 91 => [0.0, 1.0, 0.0, 0.0],
            13 | 92 => [0.0, 0.0, 1.0, 0.0],
            29 => [2.0, 0.0, 0.0, 0.0],
            30 => [0.0, 2.0, 0.0, 0.0],
            31 => [0.0, 0.0, 2.0, 0.0],
            38 => [2.0, 0.0, 0.0, 10.0],
            39 => [0.0, 2.0, 0.0, 0.0],
            40 => [0.0, 0.0, 2.0, 0.0],
            42 => ONES,
            _ => return None,
        })
    }

    fn sprite(input: Input, uniform: impl Fn(u32) -> Option<Row>, switches: u32) -> Result<Sprite, String> {
        match decode(PARTICLES, &[input], uniform, switches)? {
            Shapes::Sprites(sprites) => Ok(sprites[0]),
            _ => panic!("not a sprite"),
        }
    }

    #[test]
    fn a_particle_has_the_size_of_its_space() {
        let made = sprite(particle(), uniform, 0).unwrap();
        assert_eq!((made.center, made.facing), ([12.0, 4.0, 6.0], Facing::Camera));
        assert_eq!(made.corners, [[8.0, 12.0], [-8.0, -12.0]]);
        assert_eq!(made.uvs, [[1.0, 1.0], [0.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
        assert_eq!(made.color, [0.5, 0.25, 1.0, 0.75]);
        // hung from its top, and moved with all others
        let hung = |number| match number {
            41 => Some([0.0, 1.0, 0.0, 0.0]),
            6 => Some([0.0, 0.0, 1.0, 0.0]),
            43 => Some([0.0, 0.0, 0.5, 0.0]),
            _ => uniform(number),
        };
        let made = sprite(particle(), hung, 0).unwrap();
        assert_eq!(made.corners, [[8.0, 0.0], [-8.0, -24.0]]);
        assert_eq!((made.center, made.turn), ([12.0, 4.0, 8.0], 0.5));
    }

    #[test]
    fn a_particle_turns_in_the_ways_seen() {
        let mut input = particle();
        input[2] = [FRAC_PI_2, 0.0, 0.0, 0.0];
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        // y turned about x is z
        let Facing::Axis { axis, space } = sprite(input, uniform, 0b0110).unwrap().facing else { panic!("no axis") };
        assert!(near(axis, [0.0, 0.0, 1.0]), "{axis:?}");
        assert_eq!(space, [[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]]);
        input[2] = [FRAC_PI_2, FRAC_PI_2, 0.0, 0.0];
        let Facing::Plane([right, up]) = sprite(input, uniform, 0b1010).unwrap().facing else { panic!("no plane") };
        assert!(near(right, [0.0, 0.0, -2.0]) && near(up, [2.0, 0.0, 0.0]), "{right:?} {up:?}");
        input[2] = [0.0, 0.0, FRAC_PI_2, 0.0];
        let Facing::Plane([right, up]) = sprite(input, uniform, 0b1010).unwrap().facing else { panic!("no plane") };
        assert!(near(right, [0.0, 2.0, 0.0]) && near(up, [-2.0, 0.0, 0.0]), "{right:?} {up:?}");

        // the third bool goes before the second, and both before the fourth
        assert_eq!(sprite(input, uniform, 0b11110), sprite(input, uniform, 0b01010));
        assert_eq!(sprite(input, uniform, 0b10110), sprite(input, uniform, 0b00110));
        assert_eq!(sprite(input, uniform, 0b00010), sprite(input, uniform, 0));
        // without the first, those two have no turn
        assert!(sprite(input, uniform, 0b00100).unwrap_err().contains("way 0010"));
        let stretched = |number| if number == 31 { Some([0.0, 0.0, 3.0, 0.0]) } else { uniform(number) };
        assert!(sprite(input, stretched, 0).unwrap_err().contains("uniform 32"));
        assert!(sprite(input, stretched, 0b0110).is_ok());
        let unseen = |number| if number == 38 { None } else { uniform(number) };
        assert_eq!(sprite(input, unseen, 0).unwrap_err(), "uniform 38 was not seen");
    }

    #[test]
    fn a_stretched_space_is_flattened_on_the_screen() {
        let near = |a: [[f32; 2]; 2], b: [[f32; 2]; 2]| a.as_flattened().iter().zip(b.as_flattened()).all(|(a, b)| (a - b).abs() < 1e-5);
        let row = |x, y, z| [x, y, z, 0.0];
        // twice as big all over is the same as without the detour
        let plain = flattened([row(0.5, 0.0, 0.0), row(0.0, 0.5, 0.0), row(0.0, 0.0, 0.5)], [row(2.0, 0.0, 0.0), row(0.0, 2.0, 0.0), row(0.0, 0.0, 2.0)], FRAC_PI_2, false);
        assert!(near(plain.unwrap(), [[0.0, 2.0], [-2.0, 0.0]]), "{plain:?}");
        // a depth stretched along the camera does not show
        let deep = flattened([row(1.0, 0.0, 0.0), row(0.0, 1.0, 0.0), row(0.0, 0.0, 0.25)], [row(1.0, 0.0, 0.0), row(0.0, 1.0, 0.0), row(0.0, 0.0, 4.0)], 0.0, false);
        assert!(near(deep.unwrap(), [[1.0, 0.0], [0.0, 1.0]]), "{deep:?}");
        // z of 2 seen from halfway between y and z: up in the space is 1 of y for 2 of z
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let tilted = flattened(
            [row(1.0, 0.0, 0.0), row(0.0, half, half), row(0.0, -half / 2.0, half / 2.0)],
            [row(1.0, 0.0, 0.0), row(0.0, half, -2.0 * half), row(0.0, half, 2.0 * half)],
            0.0,
            false,
        );
        let up = half * (0.2f32.sqrt() + 2.0 * 2.0 * 0.2f32.sqrt());
        assert!(near(tilted.unwrap(), [[1.0, 0.0], [0.0, up]]), "{tilted:?} {up}");
        assert_eq!(flattened([row(0.0, 0.0, 0.0); 3], [row(1.0, 0.0, 0.0); 3], 0.0, false), None);
    }

    #[test]
    fn a_level_particle_has_its_spaces_y_up() {
        // the camera leans an eighth of a turn to its left, and its place in the space does not matter
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let leaning = |number| match number {
            29 | 90 => Some([half, half, 0.0, 5.0]),
            30 | 91 => Some([-half, half, 0.0, 6.0]),
            32 => Some([half, -half, 0.0, 7.0]),
            33 => Some([half, half, 0.0, 8.0]),
            31 | 34 => Some([0.0, 0.0, 1.0, 9.0]),
            _ => uniform(number),
        };
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        for switches in [0b10000, 0b10010] {
            let Facing::Plane([right, up]) = sprite(particle(), leaning, switches).unwrap().facing else { panic!("no plane") };
            assert!(near(right, [1.0, 0.0, 0.0]) && near(up, [0.0, 1.0, 0.0]), "{right:?} {up:?}");
        }
        // one that isn't level leans with the camera
        assert_eq!(sprite(particle(), leaning, 0).unwrap().facing, Facing::Camera);

        // seen from above, where y is at the camera, x is up
        let (to_view, from_view) = ([[0.0, 0.0, 1.0, 0.0], [1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]], [[0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [1.0, 0.0, 0.0, 0.0]]);
        assert_eq!(flattened(from_view, to_view, 0.0, true), Some([[1.0, 0.0], [0.0, 1.0]]));
    }

    #[test]
    fn a_particle_shows_a_part_of_its_texture() {
        let mut input = particle();
        // half as wide, from its corner, and upside down
        input[5] = [-0.5, -0.5, 0.0, 0.0];
        input[6] = [0.5, -1.0, 0.0, 0.0];
        let uvs = |input| sprite(input, uniform, 0).unwrap().uvs;
        assert_eq!(uvs(input), [[1.0, 0.5], [0.5, 0.5], [1.0, 1.5], [0.5, 1.5]]);
        // a quarter turn
        let mut turned = particle();
        turned[7] = [FRAC_PI_2, 0.0, 0.0, 0.0];
        let rounded = uvs(turned).map(|uv| uv.map(f32::round));
        assert_eq!(rounded, [[0.0, 1.0], [0.0, 0.0], [1.0, 1.0], [1.0, 0.0]]);
    }

    #[test]
    fn a_marker_stands_above_its_place() {
        let marker = [[1.0, 2.0, 3.0, 2.0], [0.0, 0.0, 0.0, 0.5], [4.0, -9.0, -4.0, -1.0], [255.0, 51.0, 0.0, 255.0], [0.1, 0.2, 0.3, 0.4]];
        let mut input = [[0.0; 4]; 9];
        input[..5].copy_from_slice(&marker);
        let decoded = |input| decode(FACING, &[input], |_| None, 0);
        let Ok(Shapes::Sprites(made)) = decoded(input) else { panic!("no sprite") };
        assert_eq!((made[0].center, made[0].turn), ([1.0, 2.0, 3.0], -0.5));
        assert_eq!(made[0].corners, [[-8.0, 18.0], [8.0, 2.0]]);
        assert_eq!(made[0].uvs, [[0.1, 0.2], [0.3, 0.2], [0.1, 0.4], [0.3, 0.4]]);
        assert_eq!(made[0].color, [1.0, 0.2, 0.0, 1.0]);
        // a line without the turn that makes it a beam changes nothing
        input[1][0] = 1.0;
        let Ok(Shapes::Sprites(same)) = decoded(input) else { panic!("no sprite") };
        assert_eq!(same, made);
    }

    /// A beam of 2 to the right, 10 away, as thick as 1. The screen is on its side.
    fn beam(line: [f32; 3]) -> Vec<Sprite> {
        let mut input = [[0.0; 4]; 9];
        input[..5].copy_from_slice(&[
            [0.0, 0.0, -10.0, 1.0],
            [line[0], line[1], line[2], 16.5],
            [-0.5, -0.5, 0.5, 0.5],
            [255.0, 255.0, 255.0, 255.0],
            [0.25, 1.0, 1.0, 0.75],
        ]);
        let rows = |number| match number {
            0 => Some([0.0, 2.0, 0.0, 0.0]),
            1 => Some([-1.5, 0.0, 0.0, 0.0]),
            3 => Some([0.0, 0.0, -1.0, 0.0]),
            4 => Some([1.0, 0.0, 0.0, 0.0]),
            5 => Some([0.0, 1.0, 0.0, 0.0]),
            6 => Some([0.0, 0.0, 1.0, 0.0]),
            _ => None,
        };
        let Ok(Shapes::Sprites(made)) = decode(FACING, &[input], rows, 0) else { panic!("no beam") };
        made
    }

    #[test]
    fn a_beam_seen_from_its_side_goes_from_a_place_to_another() {
        let made = beam([2.0, 0.0, 0.0]);
        assert_eq!(made.len(), 1);
        let Facing::Plane([along, wide]) = made[0].facing else { panic!("it follows the camera") };
        // it is longer by half its thickness at both ends
        assert_eq!((made[0].center, along), ([-0.5, 0.0, -10.0], [3.0, 0.0, 0.0]));
        assert_eq!((wide, made[0].corners), ([0.0, 1.0, 0.0], [[0.0, -0.5], [1.0, 0.5]]));
        assert_eq!(made[0].uvs, [[0.25, 1.0], [1.0, 1.0], [0.25, 0.75], [1.0, 0.75]]);
        assert_eq!(made[0].color, [1.0; 4]);
    }

    #[test]
    fn a_beam_seen_from_its_end_is_round() {
        let made = beam([0.0, 0.0, -5.0]);
        assert_eq!(made.len(), 1);
        assert_eq!((made[0].facing, made[0].center, made[0].turn), (Facing::Camera, [0.0, 0.0, -10.0], -0.5));
        // the picture left of the beam's, which would begin before the texture does
        assert_eq!(made[0].uvs, [[0.0, 1.0], [0.25, 1.0], [0.0, 0.75], [0.25, 0.75]]);
        assert_eq!(made[0].color[3], 1.0);
    }

    #[test]
    fn a_beam_between_the_two_is_both() {
        let away = beam([0.6, 0.0, -5.0]);
        let near = beam([0.4, 0.0, 5.0]);
        for (made, plane) in [(&away, 0), (&near, 1)] {
            assert_eq!(made.len(), 2);
            assert!(matches!(made[plane].facing, Facing::Plane(_)) && made[1 - plane].facing == Facing::Camera);
            assert!((made[0].color[3] + made[1].color[3] - 1.0).abs() < 1e-6);
            assert!((0.05..0.95).contains(&made[0].color[3]));
        }
    }

    #[test]
    fn a_flares_line_begins_at_the_sun() {
        let sprite = |x, y, size| {
            let mut input = [[0.0; 4]; 9];
            (input[0], input[1], input[2]) = ([x, y, 0.0, 1.0], [0.5, 0.0, 0.0, 1.0], [size, size, 0.0, 1.0]);
            input
        };
        // looks along the world's -x, so its -z is to the right
        let rows = |number| match number {
            25 => Some([0.0, 0.0, -1.0, 7.0]),
            26 => Some([0.0, 1.0, 0.0, 7.0]),
            27 => Some([1.0, 0.0, 0.0, 7.0]),
            86 => Some([0.0, 2.0, 0.0, 0.0]),
            87 => Some([-1.0, -0.0, -0.0, -0.0]),
            _ => None,
        };
        // the sun is up and to the left
        let inputs = [sprite(-0.5, -0.25, 30.0), sprite(1.0, 0.5, 60.0)];
        let Ok(Shapes::Flare(toward, sprites)) = decode(FLARE, &inputs, rows, 0) else { panic!("no flare") };
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6);
        assert!(near(toward.map(|v| v * 1.5f32.sqrt()), [-1.0, 0.5, 0.5]), "{toward:?}");
        assert_eq!(sprites.iter().map(|s| (s.along, s.size)).collect::<Vec<_>>(), [(-0.5, 0.25), (1.0, 0.5)]);
        assert_eq!(sprites[0].uvs, [[1.0, 0.5], [0.5, 0.5], [1.0, 0.0], [0.5, 0.0]]);

        // in the middle of the screen all are in one place
        let Ok(Shapes::Flare(ahead, middle)) = decode(FLARE, &[sprite(0.0, 0.0, 30.0)], rows, 0) else { panic!("no flare") };
        assert_eq!(middle[0].along, 0.0);
        assert!(near(ahead, [-1.0, 0.0, 0.0]));
        let refused = |inputs: &[Input]| decode(FLARE, inputs, rows, 0).err().unwrap();
        assert!(refused(&[sprite(0.5, 0.0, 30.0), inputs[1]]).contains("line"));
        let mut wide = inputs;
        wide[0][2][1] = 31.0;
        assert!(refused(&wide).contains("squares"));
        assert!(refused(&[]).contains("without"));
        let other = |number| if number == 86 { Some([0.5, 2.0, 0.0, 0.0]) } else { rows(number) };
        assert!(decode(FLARE, &inputs, other, 0).err().unwrap().contains("projection"));
    }

    #[test]
    fn pieces_of_a_trail_go_on() {
        // a side of a piece along x, with even control points
        let side = |x: f32, y: f32, w: f32, along: Row, color: f32| {
            let mut input = [[0.0; 4]; 9];
            input[0] = [x, y, 0.0, w];
            for (i, input) in input[1..4].iter_mut().enumerate() {
                *input = [i as f32 + 1.0, 0.0, 0.0, 1.0];
            }
            (input[4], input[5]) = (along, [color; 4]);
            input
        };
        let piece = |x, w, start, steps| {
            let first = side(x, 0.0, w, [start, 0.0, start, 0.25], 0.0);
            [first, side(x, 1.0, steps, [0.5, 0.5, 0.5, 0.75], 255.0)]
        };
        let rows = |number| Some(if number == 2 { [0.0, 0.0, 1.0, 10.0] } else { [0.0, 0.0, -1.0, 0.0] });
        let inputs = [piece(0.0, -1.0, 0.0, 2.5), piece(3.0, 2.0, 0.5, 1.5), piece(50.0, -1.0, 0.0, 2.5)].concat();
        let Ok(Shapes::Strips(strips)) = decode(TRAILS, &inputs, rows, 0) else { panic!("no strips") };
        let xs: Vec<Vec<f32>> = strips.iter().map(|strip| strip.points.iter().map(|point| point.sides[0][0]).collect()).collect();
        assert_eq!(xs, [vec![0.0, 1.5, 3.0, 4.5, 6.0], vec![50.0, 51.5, 53.0]]);
        let point = strips[0].points[1];
        assert_eq!(point.sides[1], [1.5, 1.0, 0.0]);
        assert_eq!((point.uvs, point.color), ([[0.5, 0.25], [0.5, 0.75]], [0.5; 4]));
        assert_eq!(strips[0].fade, [12.0, 30.0]);
        // a depth that counts a little faster
        let faster = |number| Some(if number == 2 { [0.0, 0.0, 1.25, 10.0] } else { [0.0, 0.0, -1.0, 0.0] });
        let Ok(Shapes::Strips(strips)) = decode(TRAILS, &inputs, faster, 0) else { panic!("no strips") };
        assert_eq!(strips[0].fade, [9.6, 24.0]);
        // the fade is only known for this projection
        assert!(decode(TRAILS, &inputs, |_| Some(ONES), 0).is_err());
        let endless = piece(0.0, -1.0, 0.0, f32::INFINITY);
        assert!(decode(TRAILS, &endless, rows, 0).is_err());
    }
}
