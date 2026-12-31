//! Turns what the game draws flat, such as the HUD over the finished picture and the bottom screen, into quads.
//! docs/reconstruction/r4-effects.md has the layout.
use kiu_engine::overlay::{BOTTOM, SCREEN, ScreenQuad};

use crate::compose::Target;
use crate::resources::viewport;
use crate::sprites::Input;

/// The first two rows of the projection to a screen of this size, which is on its side, with x up and y to the left.
fn usual([width, height]: [f32; 2]) -> [[f32; 4]; 2] {
    [[0.0, -2.0 / height, 0.0, 1.0], [-2.0 / width, 0.0, 0.0, 1.0]]
}

fn is_close(rows: [[f32; 4]; 2], wanted: [[f32; 4]; 2]) -> bool {
    rows.as_flattened().iter().zip(wanted.as_flattened()).all(|(a, b)| (a - b).abs() <= 1e-6)
}

/// `inputs` are in drawing order. `rows` are the first two of the projection and `last` its last one. A draw without colors is white.
/// `uvs` is the input with the texture coordinates, if there is a texture.
pub fn decode(inputs: &[Input], screen: [f32; 2], rows: [[f32; 4]; 2], last: Option<[f32; 4]>, colored: bool, uvs: Option<usize>) -> Result<Vec<ScreenQuad>, String> {
    // some backdrops of menus have their corners where the projection would put them
    // and the AR viewer's camera picture is moved and scaled from there
    let is_projected = is_close(rows, [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]]);
    let is_usual = is_close(rows, usual(screen));
    if !is_usual && !is_projected && last != Some([0.0, 0.0, 0.0, 1.0]) {
        return Err(format!("another projection {rows:?} {last:?}"));
    }
    let place = |[x, y, z, _]: [f32; 4]| if is_usual { [x, y] } else { projected(rows, [x, y, z], screen) };
    quads(inputs, place, colored, uvs)
}

/// Where a projection that divides nothing puts a point on a screen of this size, which is on its side.
fn projected(rows: [[f32; 4]; 2], [x, y, z]: [f32; 3], [width, height]: [f32; 2]) -> [f32; 2] {
    let [down, across] = rows.map(|row| row[0] * x + row[1] * y + row[2] * z + row[3]);
    [(1.0 - across) * width / 2.0, (1.0 - down) * height / 2.0]
}

/// Every six vertices as a quad, with its corners where `place` has them.
fn quads(inputs: &[Input], place: impl Fn([f32; 4]) -> [f32; 2], colored: bool, uvs: Option<usize>) -> Result<Vec<ScreenQuad>, String> {
    let (quads, rest) = inputs.as_chunks::<6>();
    if !rest.is_empty() {
        return Err(format!("{} vertices", inputs.len()));
    }
    let quad = |&[a, b, c, d, e, f]: &[Input; 6]| {
        if d != b || f != c {
            return Err("triangles that do not make quads".to_string());
        }
        let corners = [a, b, c, e];
        Ok(ScreenQuad {
            corners: corners.map(|input| place(input[0])),
            uvs: corners.map(|input| uvs.map_or([0.0; 2], |uvs| [input[uvs][0], input[uvs][1]])),
            colors: corners.map(|input| if colored { input[1].map(|v| v / 255.0) } else { [1.0; 4] }),
        })
    };
    quads.iter().map(quad).collect()
}

/// The quads of a draw on another image than a screen, with the corners in its pixels, and whether they are letters.
/// `letters` says if the draw's shader is the one for them.
pub fn on_image(inputs: &[Input], target: &Target, uniform: impl Fn(u32) -> Option<[f32; 4]>, letters: bool, colored: bool, uvs: Option<usize>) -> Result<Vec<ScreenQuad>, String> {
    let row = |number| uniform(number).ok_or(format!("uniform {number} was not seen"));
    let rows = [row(0)?, row(1)?];
    if !letters {
        return quads(inputs, |place| target.place(rows, place), colored, uvs);
    }
    let mut made = self::letters(inputs, uniform)?;
    for corner in made.iter_mut().flat_map(|quad| &mut quad.corners) {
        *corner = target.place(rows.map(turned), [corner[0], corner[1], 0.0, 1.0]);
    }
    Ok(made)
}

/// The left, top, right and bottom of the part of a screen that a draw's viewport covers, which may reach out of it.
/// The port draws a menu's parts apart this way. None if it is all of the screen.
pub fn part(registers: &[u32], [width, height]: [f32; 2]) -> Option<[f32; 4]> {
    let signed = |value: u32| (((value & 0x3FF) << 22) as i32 >> 22) as f32;
    let (up, left) = (signed(registers[0x068]), signed(registers[0x068] >> 16));
    let [across, down] = viewport(registers);
    let part = [width - left - across, height - up - down, width - left, height - up];
    (part != [0.0, 0.0, width, height]).then_some(part)
}

/// The left, top, right and bottom of the only part of a screen that a draw can change: its viewport's, cut by its scissor.
pub fn limits(registers: &[u32], screen: [f32; 2]) -> Option<[f32; 4]> {
    let (part, clip) = (part(registers, screen), clip(registers, screen));
    let inside = |part: [f32; 4]| [part[0].max(0.0), part[1].max(0.0), part[2].min(screen[0]), part[3].min(screen[1])];
    let limits = match (part.map(inside), clip) {
        (Some(a), Some(b)) => [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])],
        (a, b) => a.or(b)?,
    };
    (limits != [0.0, 0.0, screen[0], screen[1]]).then_some(limits)
}

/// The size of the screen that a draw's quads or letters are laid out for. The port draws what is made for the bottom one
/// into the top one too.
pub fn area(rows: [[f32; 4]; 2]) -> Option<[f32; 2]> {
    [SCREEN, BOTTOM].into_iter().find(|&screen| is_close(rows, usual(screen)) || has_letters(rows, screen))
}

/// Moves quads laid out for a screen of this size to that part of a screen.
pub fn move_to(quads: &mut [ScreenQuad], [left, top, right, bottom]: [f32; 4], [width, height]: [f32; 2]) {
    for [x, y] in quads.iter_mut().flat_map(|quad| &mut quad.corners) {
        *x = left + *x / width * (right - left);
        *y = top + *y / height * (bottom - top);
    }
}

/// Moves what a projection shows to that part of its screen, which is on its side.
pub fn project_to(projection: &mut [[f32; 4]; 4], [left, top, right, bottom]: [f32; 4], [width, height]: [f32; 2]) {
    let [x, y, _, w] = projection;
    for (row, from, to, size) in [(x, top, bottom, height), (y, left, right, width)] {
        for (value, w) in row.iter_mut().zip(*w) {
            *value = *value * (to - from) / size + w * (1.0 - (from + to) / size);
        }
    }
}

/// Four numbers from the last to the first, as the letters' shader reads them.
fn turned([x, y, z, w]: [f32; 4]) -> [f32; 4] {
    [w, z, y, x]
}

/// Whether the projection is the one of the shader for letters.
pub fn has_letters(rows: [[f32; 4]; 2], screen: [f32; 2]) -> bool {
    is_close(rows.map(turned), usual(screen))
}

/// The quads of a draw of letters under another projection than a screen's, such as one that moves them.
pub fn moved_letters(inputs: &[Input], screen: [f32; 2], uniform: impl Fn(u32) -> Option<[f32; 4]>) -> Result<Vec<ScreenQuad>, String> {
    let mut made = letters(inputs, &uniform)?;
    let row = |number| uniform(number).map(turned).ok_or(format!("uniform {number} was not seen"));
    let (rows, last) = ([row(0)?, row(1)?], row(3)?);
    if last != [0.0, 0.0, 0.0, 1.0] {
        return Err(format!("letters with another projection {rows:?} {last:?}"));
    }
    for corner in made.iter_mut().flat_map(|quad| &mut quad.corners) {
        *corner = projected(rows, [corner[0], corner[1], 0.0], screen);
    }
    Ok(made)
}

/// The quads of a draw of up to 16 letters. Its vertices only have the letter's number and the corner's, and the uniforms the
/// rest. From 6 on each letter has one with where its corners' colors are, counted from 32, and the edges of its image and its
/// size and place, counted from 64. 32 and 33 move them all.
pub fn letters(inputs: &[Input], uniform: impl Fn(u32) -> Option<[f32; 4]>) -> Result<Vec<ScreenQuad>, String> {
    // the numbers of a letter's corners, and where each corner is in sizes from the letter's place
    const ORDER: [usize; 6] = [1, 0, 3, 3, 0, 2];
    const CORNERS: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [0.0, -1.0], [1.0, -1.0]];
    let read = |number| uniform(number).map(turned).ok_or(format!("uniform {number} was not seen"));
    let (letters, rest) = inputs.as_chunks::<6>();
    if !rest.is_empty() || letters.len() > 16 {
        return Err(format!("{} vertices of letters", inputs.len()));
    }
    let moves = [read(32)?, read(33)?];
    let one = |(number, vertices): (usize, &[Input; 6])| {
        let wanted = ORDER.map(|corner| {
            let [x, y] = CORNERS[corner];
            [number as f32, corner as f32, x, y]
        });
        if vertices.map(|input| input[0]) != wanted {
            return Err("letters with other corners".to_string());
        }
        let at = 6 + number as u32;
        let [color, edges, place, _] = uniform(at).ok_or(format!("uniform {at} was not seen"))?;
        let mut colors = [[0.0; 4]; 4];
        for (corner, made) in (32 + color as u32..).zip(&mut colors) {
            *made = read(corner)?;
        }
        let [left, top, right, bottom] = read(64 + edges as u32)?;
        let [width, height, x, y] = read(64 + place as u32)?;
        let places = CORNERS.map(|[across, up]| [x + across * width, y + up * height]);
        Ok(ScreenQuad {
            corners: places.map(|[x, y]| moves.map(|row| row[0] * x + row[1] * y + row[3])),
            uvs: [[left, top], [right, top], [left, bottom], [right, bottom]],
            colors,
        })
    };
    letters.iter().enumerate().map(one).collect()
}

/// The left, top, right and bottom of the only part of the screen that a draw with these registers changes, if it is not all.
pub fn clip(registers: &[u32], [width, height]: [f32; 2]) -> Option<[f32; 4]> {
    if registers[0x065] & 3 != 3 {
        return None;
    }
    // the first and the last pixel, with x up and y to the left
    let [[bottom, right], [top, left]] = [0x066, 0x067].map(|at| [registers[at] & 0x3FF, registers[at] >> 16 & 0x3FF]);
    let part = [width - left as f32 - 1.0, height - top as f32 - 1.0, width - right as f32, height - bottom as f32];
    let part = [part[0].max(0.0), part[1].max(0.0), part[2], part[3]];
    (part != [0.0, 0.0, width, height]).then_some(part)
}

pub fn json(quads: &[ScreenQuad]) -> String {
    let one = |quad: &ScreenQuad| format!("{{\"corners\":{:?},\"uvs\":{:?},\"colors\":{:?}}}", quad.corners, quad.uvs, quad.colors);
    format!("[{}]", quads.iter().map(one).collect::<Vec<_>>().join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: [[f32; 4]; 2] = [[0.0, -1.0 / 120.0, 0.0, 1.0], [-0.005, 0.0, 0.0, 1.0]];

    fn corner(x: f32, y: f32) -> Input {
        let mut input = [[0.0; 4]; 9];
        input[0] = [x, y, 7.0, 1.0];
        input[1] = [255.0, 51.0, 0.0, x];
        input[2] = [x / 100.0, y / 100.0, 0.0, 1.0];
        input
    }

    fn quad(x: f32) -> [Input; 6] {
        let [a, b, c, d] = [corner(x, 0.0), corner(x + 51.0, 0.0), corner(x, 25.0), corner(x + 51.0, 25.0)];
        [a, b, c, b, d, c]
    }

    #[test]
    fn two_triangles_make_a_quad() {
        let quads = decode(&[quad(0.0), quad(204.0)].concat(), SCREEN, ROWS, None, true, Some(2)).unwrap();
        assert_eq!(quads.len(), 2);
        assert_eq!(quads[1].corners, [[204.0, 0.0], [255.0, 0.0], [204.0, 25.0], [255.0, 25.0]]);
        assert_eq!(quads[0].uvs[3], [0.51, 0.25]);
        assert_eq!((quads[0].colors[0], quads[1].colors[1]), ([1.0, 0.2, 0.0, 0.0], [1.0, 0.2, 0.0, 1.0]));
        let plain = decode(&quad(0.0), SCREEN, ROWS, None, true, None).unwrap();
        assert_eq!((plain[0].uvs, plain[0].colors[1]), ([[0.0; 2]; 4], [1.0, 0.2, 0.0, 0.2]));
        let white = decode(&quad(0.0), SCREEN, ROWS, None, false, None).unwrap();
        assert_eq!(white[0].colors, [[1.0; 4]; 4]);
        // the coordinates take the colors' place
        let picture = decode(&quad(0.0), SCREEN, ROWS, None, false, Some(1)).unwrap();
        assert_eq!((picture[0].uvs[0], picture[0].colors), ([255.0, 51.0], [[1.0; 4]; 4]));
    }

    #[test]
    fn a_backdrop_may_be_projected_already() {
        let rows = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]];
        // the screen is on its side
        let corners = [[1.0, 1.0], [1.0, -1.0], [-1.0, 1.0], [-1.0, -1.0]].map(|[x, y]| corner(x, y));
        let [a, b, c, d] = corners;
        let inputs = [a, b, c, b, d, c];
        let made = decode(&inputs, BOTTOM, rows, None, false, None).unwrap();
        assert_eq!(made[0].corners, [[0.0, 0.0], [320.0, 0.0], [0.0, 240.0], [320.0, 240.0]]);
        assert!(made[0].covers(BOTTOM));

        // half the size and up by a quarter of the screen, where nothing is divided
        let moved = [[0.5, 0.0, 0.0, 0.5], [0.0, 0.5, 0.0, 0.0]];
        let made = decode(&inputs, BOTTOM, moved, Some([0.0, 0.0, 0.0, 1.0]), false, None).unwrap();
        assert_eq!(made[0].corners, [[80.0, 0.0], [240.0, 0.0], [80.0, 120.0], [240.0, 120.0]]);
        for last in [None, Some([0.0, 0.0, -1.0, 0.0])] {
            assert!(decode(&inputs, BOTTOM, moved, last, false, None).unwrap_err().contains("projection"));
        }
    }

    /// Registers with a viewport of this size and place on the screen's side.
    fn placed([width, height]: [f32; 2], [up, left]: [i32; 2]) -> Vec<u32> {
        let half = |value: f32| {
            let bits = (value / 2.0).to_bits();
            ((bits >> 23) - 64) << 16 | (bits & 0x7F_FFFF) >> 7
        };
        let mut registers = vec![0; 0x300];
        (registers[0x043], registers[0x041]) = (half(width), half(height));
        registers[0x068] = (left as u32 & 0x3FF) << 16 | up as u32 & 0x3FF;
        registers
    }

    #[test]
    fn the_projection_tells_which_screen_a_draw_is_laid_out_for() {
        for screen in [SCREEN, BOTTOM] {
            assert_eq!(area(usual(screen)), Some(screen));
            assert_eq!(area(usual(screen).map(turned)), Some(screen));
        }
        assert_eq!(area([[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]]), None);
    }

    #[test]
    fn a_viewport_is_a_part_of_the_screen() {
        assert_eq!(part(&placed(SCREEN, [0, 0]), SCREEN), None);
        let whole = placed([800.0, 480.0], [-120, -200]);
        assert_eq!(part(&whole, SCREEN), Some([-200.0, -120.0, 600.0, 360.0]));
        assert_eq!(limits(&whole, SCREEN), None);
        let mut small = placed([168.0, 101.0], [0, 116]);
        let place = part(&small, SCREEN).unwrap();
        assert_eq!(place, [116.0, 139.0, 284.0, 240.0]);
        assert_eq!(limits(&small, SCREEN), Some(place));
        // a scissor that leaves 100 to 299 and 0 to 199
        (small[0x065], small[0x066], small[0x067]) = (3, 100 << 16 | 40, 299 << 16 | 239);
        assert_eq!(limits(&small, SCREEN), Some([116.0, 139.0, 284.0, 200.0]));

        let mut quads = decode(&quad(0.0), SCREEN, ROWS, None, false, None).unwrap();
        quads[0].corners[3] = [400.0, 240.0];
        move_to(&mut quads, place, SCREEN);
        assert_eq!((quads[0].corners[0], quads[0].corners[3]), ([116.0, 139.0], [284.0, 240.0]));

        // where the middle and the upper left of what it showed go
        let mut projection = std::array::from_fn(|i| std::array::from_fn(|k| f32::from(u8::from(i == k))));
        project_to(&mut projection, place, SCREEN);
        let pixel = |[x, y]: [f32; 2]| {
            let [up, left] = [0, 1].map(|row: usize| projection[row][0] * x + projection[row][1] * y + projection[row][3]);
            [(1.0 - left) * 200.0, (1.0 - up) * 120.0].map(f32::round)
        };
        assert_eq!((pixel([0.0, 0.0]), pixel([1.0, 1.0])), ([200.0, 190.0], [116.0, 139.0]));
    }

    #[test]
    fn other_layouts_are_refused() {
        let refused = |inputs: &[Input], rows| decode(inputs, SCREEN, rows, None, true, Some(2)).unwrap_err();
        let inputs = quad(0.0);
        assert!(refused(&inputs[..5], ROWS).contains("5 vertices"));
        for (from, to) in [(0, 3), (0, 5)] {
            let mut other = inputs;
            other[to] = other[from];
            assert!(refused(&other, ROWS).contains("quads"));
        }
        let mut wide = ROWS;
        wide[1][0] = -0.00625;
        assert!(refused(&inputs, wide).contains("projection"));
        assert!(decode(&inputs, BOTTOM, wide, None, true, Some(2)).is_ok(), "it is the bottom screen's");
    }

    /// The vertices of letters, as the game always has them.
    fn numbered(count: usize) -> Vec<Input> {
        let corners = [[1.0, 1.0, 0.0], [0.0, 0.0, 0.0], [3.0, 1.0, -1.0], [3.0, 1.0, -1.0], [0.0, 0.0, 0.0], [2.0, 0.0, -1.0]];
        let vertex = |i: usize| {
            let [corner, x, y] = corners[i % 6];
            let mut input = [[0.0; 4]; 9];
            input[0] = [(i / 6) as f32, corner, x, y];
            input
        };
        (0..count * 6).map(vertex).collect()
    }

    #[test]
    fn letters_come_from_the_uniforms() {
        let uniform = |number| {
            Some(match number {
                // 3 to the right
                32 => [3.0, 0.0, 0.0, 1.0],
                33 => [0.0, 0.0, 1.0, 0.0],
                // each has colors of its own
                6..=8 => [[3.0, 0.0, 1.0, 0.0], [7.0, 2.0, 3.0, 0.0], [3.0, 4.0, 5.0, 0.0]][number as usize - 6],
                35..=38 => [1.0, 0.0, 0.5, (number - 35) as f32],
                39..=42 => [1.0, 0.25, 0.0, 0.0],
                66 => [0.5, 0.75, 0.625, 0.25],
                67 => [16.0, 20.0, -15.0, 8.0],
                64 | 65 => [0.0; 4],
                _ => return None,
            })
        };
        let quads = letters(&numbered(2), uniform).unwrap();
        assert_eq!((quads.len(), quads[0].corners[0]), (2, [3.0, 0.0]));
        assert_eq!(quads[1].corners, [[23.0, 16.0], [31.0, 16.0], [23.0, 31.0], [31.0, 31.0]]);
        assert_eq!(quads[1].uvs, [[0.25, 0.625], [0.75, 0.625], [0.25, 0.5], [0.75, 0.5]]);
        assert_eq!(quads[0].colors[2], [2.0, 0.5, 0.0, 1.0]);
        assert_eq!(quads[1].colors, [[0.0, 0.0, 0.25, 1.0]; 4]);
        assert!(letters(&numbered(3), uniform).unwrap_err().contains("uniform 68"));
        assert!(letters(&numbered(2)[1..], uniform).unwrap_err().contains("11 vertices"));
        assert!(letters(&numbered(17), uniform).is_err());
        let mut other = numbered(2);
        other.swap(6, 7);
        assert!(letters(&other, uniform).unwrap_err().contains("corners"));

        let rows = [[1.0, 0.0, -1.0 / 120.0, 0.0], [1.0, 0.0, 0.0, -0.00625]];
        assert!(has_letters(rows, BOTTOM) && !has_letters(rows, SCREEN) && !has_letters(ROWS, SCREEN));
    }

    #[test]
    fn letters_may_be_moved_by_the_projection() {
        // half the size and in the middle of the top screen, with each row from the last number to the first
        let half = [[0.0, -1.0 / 240.0, 0.0, 0.5], [-0.0025, 0.0, 0.0, 0.5]].map(turned);
        let read = |last: [f32; 4]| {
            move |number| {
                Some(match number {
                    0 | 1 => half[number as usize],
                    3 => last,
                    6 => [32.0, 0.0, 1.0, 0.0],
                    32 => [0.0, 0.0, 0.0, 1.0],
                    33 => [0.0, 0.0, 1.0, 0.0],
                    // its top left corner at 100, 40, and 8 by 16
                    65 => [40.0, 100.0, -16.0, 8.0],
                    _ => [0.0; 4],
                })
            }
        };
        let flat = turned([0.0, 0.0, 0.0, 1.0]);
        let made = moved_letters(&numbered(1), SCREEN, read(flat)).unwrap();
        assert_eq!(made[0].corners, [[150.0, 80.0], [154.0, 80.0], [150.0, 88.0], [154.0, 88.0]]);
        assert!(moved_letters(&numbered(1), SCREEN, read([0.0, 1.0, 0.0, 0.0])).unwrap_err().contains("projection"));
        // under a screen's own projection they are where the usual way has them
        let usual = |number| if number < 2 { Some(turned(usual(SCREEN)[number as usize])) } else { read(flat)(number) };
        let (moved, plain) = (moved_letters(&numbered(1), SCREEN, usual).unwrap(), letters(&numbered(1), usual).unwrap());
        let near = |a: [f32; 2], b: [f32; 2]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
        assert!(moved[0].corners.iter().zip(plain[0].corners).all(|(&a, b)| near(a, b)), "{moved:?} {plain:?}");
    }

    #[test]
    fn a_clip_is_turned_upright() {
        let mut registers = vec![0; 0x100];
        (registers[0x065], registers[0x066], registers[0x067]) = (3, 0x00C4_0000, 0x0137_002B);
        assert_eq!(clip(&registers, BOTTOM), Some([8.0, 196.0, 124.0, 240.0]));
        (registers[0x066], registers[0x067]) = (0, 0x013F_00EF);
        assert_eq!(clip(&registers, BOTTOM), None);
        assert_eq!(clip(&registers, SCREEN), Some([80.0, 0.0, 400.0, 240.0]));
        (registers[0x065], registers[0x067]) = (0, 0x0137_002B);
        assert_eq!(clip(&registers, BOTTOM), None);
    }
}
