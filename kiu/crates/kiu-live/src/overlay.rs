//! Turns what the game draws flat, such as the HUD over the finished picture and the bottom screen, into quads.
//! docs/reconstruction/r4-effects.md has the layout.
use kiu_engine::overlay::ScreenQuad;

use crate::sprites::Input;

/// The first two rows of the projection to a screen of this size, which is on its side, with x up and y to the left.
fn usual([width, height]: [f32; 2]) -> [[f32; 4]; 2] {
    [[0.0, -2.0 / height, 0.0, 1.0], [-2.0 / width, 0.0, 0.0, 1.0]]
}

fn is_close(rows: [[f32; 4]; 2], wanted: [[f32; 4]; 2]) -> bool {
    rows.as_flattened().iter().zip(wanted.as_flattened()).all(|(a, b)| (a - b).abs() <= 1e-6)
}

/// `inputs` are in drawing order. `rows` are the first two of the projection. A draw without colors is white.
/// `uvs` is the input with the texture coordinates, if there is a texture.
pub fn decode(inputs: &[Input], screen: [f32; 2], rows: [[f32; 4]; 2], colored: bool, uvs: Option<usize>) -> Result<Vec<ScreenQuad>, String> {
    if !is_close(rows, usual(screen)) {
        return Err(format!("another projection {rows:?}"));
    }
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
            corners: corners.map(|input| [input[0][0], input[0][1]]),
            uvs: corners.map(|input| uvs.map_or([0.0; 2], |uvs| [input[uvs][0], input[uvs][1]])),
            colors: corners.map(|input| if colored { input[1].map(|v| v / 255.0) } else { [1.0; 4] }),
        })
    };
    quads.iter().map(quad).collect()
}

/// Four numbers from the last to the first, as the letters' shader reads them.
fn turned([x, y, z, w]: [f32; 4]) -> [f32; 4] {
    [w, z, y, x]
}

/// Whether the projection is the one of the shader for letters.
pub fn has_letters(rows: [[f32; 4]; 2], screen: [f32; 2]) -> bool {
    is_close(rows.map(turned), usual(screen))
}

/// The quads of a draw of up to 16 letters. Its vertices only have the letter's number and the corner's, and the uniforms the
/// rest: the corners' colors from 35 on, and two for each letter from 64 on, with the edges of its image and with its size and
/// place. 32 and 33 move them all.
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
    let mut colors = [[0.0; 4]; 4];
    for (number, color) in (35..).zip(&mut colors) {
        *color = read(number)?;
    }
    let one = |(number, vertices): (usize, &[Input; 6])| {
        let wanted = ORDER.map(|corner| {
            let [x, y] = CORNERS[corner];
            [number as f32, corner as f32, x, y]
        });
        if vertices.map(|input| input[0]) != wanted {
            return Err("letters with other corners".to_string());
        }
        let first = 64 + number as u32 * 2;
        let [left, top, right, bottom] = read(first)?;
        let [width, height, x, y] = read(first + 1)?;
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
    use kiu_engine::overlay::{BOTTOM, SCREEN};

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
        let quads = decode(&[quad(0.0), quad(204.0)].concat(), SCREEN, ROWS, true, Some(2)).unwrap();
        assert_eq!(quads.len(), 2);
        assert_eq!(quads[1].corners, [[204.0, 0.0], [255.0, 0.0], [204.0, 25.0], [255.0, 25.0]]);
        assert_eq!(quads[0].uvs[3], [0.51, 0.25]);
        assert_eq!((quads[0].colors[0], quads[1].colors[1]), ([1.0, 0.2, 0.0, 0.0], [1.0, 0.2, 0.0, 1.0]));
        let plain = decode(&quad(0.0), SCREEN, ROWS, true, None).unwrap();
        assert_eq!((plain[0].uvs, plain[0].colors[1]), ([[0.0; 2]; 4], [1.0, 0.2, 0.0, 0.2]));
        let white = decode(&quad(0.0), SCREEN, ROWS, false, None).unwrap();
        assert_eq!(white[0].colors, [[1.0; 4]; 4]);
        // the coordinates take the colors' place
        let picture = decode(&quad(0.0), SCREEN, ROWS, false, Some(1)).unwrap();
        assert_eq!((picture[0].uvs[0], picture[0].colors), ([255.0, 51.0], [[1.0; 4]; 4]));
    }

    #[test]
    fn other_layouts_are_refused() {
        let refused = |inputs: &[Input], rows| decode(inputs, SCREEN, rows, true, Some(2)).unwrap_err();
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
        assert!(decode(&inputs, BOTTOM, wide, true, Some(2)).is_ok(), "it is the bottom screen's");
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
                35..=38 => [1.0, 0.0, 0.5, (number - 35) as f32],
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
        assert_eq!(quads[1].colors[2], [2.0, 0.5, 0.0, 1.0]);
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
