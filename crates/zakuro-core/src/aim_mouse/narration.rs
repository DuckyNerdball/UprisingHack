//! The battle UI composites a whole line into a small texture before drawing
//! the shadow and foreground. Match that exact region to the active message.
use super::{context, System, NARRATION};
use crate::services::shared_font;
use ab_glyph::{point, Font, PxScale};
use std::hash::{DefaultHasher, Hash, Hasher};

pub struct Narration {
    text: String,
    size: [u32; 2],
}

const SCALE: f32 = 5.0;

pub fn narration_message(system: &System) -> Option<u32> {
    context(system)?.checked_add(NARRATION)
}

impl Narration {
    pub fn decode(data: &[u8], width: f32, height: f32) -> Option<Self> {
        if !data.len().is_multiple_of(2)
            || data.len() > 512
            || !(1.0..=400.0).contains(&width)
            || !(1.0..=100.0).contains(&height)
        {
            return None;
        }
        let text = char::decode_utf16(
            data.as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes),
        )
        .collect::<Result<String, _>>()
        .ok()?;
        if text
            .chars()
            .any(|c| (c.is_control() && c != '\n') || ('\u{e000}'..='\u{f8ff}').contains(&c))
        {
            return None;
        }
        let lines = text.split('\n').count();
        if lines > 4 || text.trim().is_empty() {
            return None;
        }
        Some(Narration {
            text,
            size: [width, height].map(|v| (v * SCALE).ceil() as u32),
        })
    }

    pub fn key(&self) -> u64 {
        let mut h = DefaultHasher::new();
        ("native narration", &self.text, self.size).hash(&mut h);
        h.finish()
    }

    /// Rasterize just the message rectangle. The existing quads supply
    /// position, foreground and shadow colors, clipping and opacity.
    pub fn picture(&self) -> Option<([u32; 2], Vec<u8>)> {
        let font = shared_font::host_font()?;
        let [width, height] = self.size;
        let em = font.units_per_em()?;
        let mut longest = 0.0f32;
        for line in self.text.split('\n') {
            let mut advance = 0.0;
            for c in line.chars() {
                let id = font.glyph_id(c);
                if id.0 == 0 {
                    return None;
                }
                advance += font.h_advance_unscaled(id);
            }
            longest = longest.max(advance);
        }
        if longest <= 0.0 {
            return None;
        }
        // The narration rectangle includes blank margins. Its height grows
        // by one line pitch per newline, with a shared top and bottom inset.
        let pitch = (height as f32 - 10.63 * SCALE) / self.text.split('\n').count() as f32;
        let sx = ((width as f32 - 24.0 * SCALE) / longest).min(pitch / em);
        if pitch <= 0.0 || sx <= 0.0 {
            return None;
        }
        let scale = PxScale {
            x: sx * font.height_unscaled(),
            y: 0.9 * pitch * font.height_unscaled() / em,
        };
        let left = (width as f32 - longest * sx) * 0.5;
        // The subtitle combiner samples color for coverage. Replicate the
        // mask to all four channels, including transparent padding.
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        for (row, line) in self.text.split('\n').enumerate() {
            let mut pen = point(left, 3.75 * SCALE + (row + 1) as f32 * pitch);
            for c in line.chars() {
                let id = font.glyph_id(c);
                if !c.is_whitespace() {
                    let glyph = font.outline_glyph(id.with_scale_and_position(scale, pen))?;
                    let origin = glyph.px_bounds().min;
                    glyph.draw(|x, y, coverage| {
                        let x = (origin.x as i32 + x as i32) as u32;
                        let y = (origin.y as i32 + y as i32) as u32;
                        if x < width && y < height {
                            let start = ((y * width + x) * 4) as usize;
                            let alpha = pixels[start].max((coverage * 255.0).round() as u8);
                            pixels[start..start + 4].fill(alpha);
                        }
                    });
                }
                pen.x += font.h_advance_unscaled(id) * sx;
            }
        }
        Some((self.size, pixels))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str) -> Option<Narration> {
        let data: Vec<_> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        Narration::decode(&data, 100.0, 40.87)
    }

    #[test]
    fn invalid_text_preserves_original_image() {
        for text in ["", "  ", "a\0b", "\u{e000}", "1\n2\n3\n4\n5"] {
            assert!(message(text).is_none());
        }
        assert!(message(&"x".repeat(257)).is_none());
        assert!(Narration::decode(&[65], 80.0, 26.0).is_none());
        assert!(Narration::decode(&[0, 0xd8], 80.0, 26.0).is_none());
        assert!(Narration::decode(&[65, 0], f32::NAN, 26.0).is_none());
    }

    #[test]
    fn two_lines_have_separate_coverage_and_clear_margins() {
        let line = message("Left\nRight").unwrap();
        assert_ne!(line.key(), message("Right\nLeft").unwrap().key());
        if shared_font::host_font().is_none() {
            assert!(line.picture().is_none());
            return;
        }
        let ([w, h], mask) = line.picture().unwrap();
        assert_eq!([w, h], [500, 205]);
        assert!(mask.chunks_exact(4).all(|p| p == [p[3]; 4]));
        let rows: Vec<bool> = mask
            .chunks_exact(4 * w as usize)
            .map(|row| row.iter().any(|&x| x != 0))
            .collect();
        assert!(!rows[0] && !rows[rows.len() - 1]);
        assert_eq!(rows.windows(2).filter(|p| *p == [false, true]).count(), 2);
    }
}
