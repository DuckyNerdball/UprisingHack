//! egui drawn on the CPU, for the popped-out layout editor's own window:
//! its textured triangles into a 0RGB pixel buffer that softbuffer shows.
//! Small panels only; the game window keeps drawing egui on the GPU.

use std::collections::HashMap;

use egui::epaint::{ClippedPrimitive, Primitive};
use egui::{TextureId, TexturesDelta};

/// one egui texture: premultiplied RGBA, row by row.
struct Texture {
    size: [usize; 2],
    pixels: Vec<[u8; 4]>,
    linear: bool,
}

#[derive(Default)]
pub struct SoftRaster {
    textures: HashMap<TextureId, Texture>,
    /// Reusable linear RGB scratch buffer so resizing/redrawing doesn't allocate every frame.
    target: Vec<[f32; 3]>,
}

impl SoftRaster {
    /// takes egui's new and patched textures; frees come after the frame
    /// is drawn, through `free`.
    pub fn set_textures(&mut self, delta: &TexturesDelta) {
        for (id, changes) in &delta.set {
            for change in changes {
                let egui::ImageData::Color(image) = &change.image;
                let [width, height] = image.size;
                let pixels: Vec<[u8; 4]> = image.pixels.iter().map(|color| color.to_array()).collect();
                let linear = change.options.magnification == egui::TextureFilter::Linear;
                match change.pos {
                    None => { self.textures.insert(*id, Texture { size: [width, height], pixels, linear }); }
                    Some([x, y]) => {
                        let Some(texture) = self.textures.get_mut(id) else { continue };
                        for row in 0..height {
                            let at = (y + row) * texture.size[0] + x;
                            let Some(target) = texture.pixels.get_mut(at..at + width) else { continue };
                            target.copy_from_slice(&pixels[row * width..(row + 1) * width]);
                        }
                    }
                }
            }
        }
    }

    pub fn free(&mut self, delta: &TexturesDelta) {
        for id in &delta.free { self.textures.remove(id); }
    }

    /// draws `primitives` over `buffer` (0RGB, `size` pixels), cleared to `clear` first.
    pub fn draw(&mut self, primitives: &[ClippedPrimitive], pixels_per_point: f32, size: [usize; 2], clear: [u8; 3], buffer: &mut [u32]) {
        let [width, height] = size;
        let fill_clear = [clear[0] as f32, clear[1] as f32, clear[2] as f32];
        let count = width * height;
        self.target.resize(count, fill_clear);
        self.target.fill(fill_clear);
        for clipped in primitives {
            let Primitive::Mesh(mesh) = &clipped.primitive else { continue };
            let Some(texture) = self.textures.get(&mesh.texture_id) else { continue };
            let clip = clipped.clip_rect;
            let clip = [
                (clip.min.x * pixels_per_point).round().clamp(0.0, width as f32) as usize,
                (clip.min.y * pixels_per_point).round().clamp(0.0, height as f32) as usize,
                (clip.max.x * pixels_per_point).round().clamp(0.0, width as f32) as usize,
                (clip.max.y * pixels_per_point).round().clamp(0.0, height as f32) as usize,
            ];
            if clip[0] >= clip[2] || clip[1] >= clip[3] { continue; }
            for triangle in mesh.indices.as_chunks::<3>().0 {
                let corner = |at: u32| {
                    let vertex = &mesh.vertices[at as usize];
                    let colour = vertex.color.to_array();
                    Corner {
                        at: [vertex.pos.x * pixels_per_point, vertex.pos.y * pixels_per_point],
                        uv: [vertex.uv.x, vertex.uv.y],
                        colour: colour.map(|value| value as f32 / 255.0),
                    }
                };
                fill(&mut self.target, width, clip, [corner(triangle[0]), corner(triangle[1]), corner(triangle[2])], texture);
            }
        }
        for (out, pixel) in buffer.iter_mut().zip(&self.target) {
            let [r, g, b] = pixel.map(|value| value.round().clamp(0.0, 255.0) as u32);
            *out = (r << 16) | (g << 8) | b;
        }
    }
}

#[derive(Clone, Copy)]
struct Corner {
    at: [f32; 2],
    uv: [f32; 2],
    colour: [f32; 4],
}

/// a premultiplied texel, 0..=1, at `uv`.
fn sample(texture: &Texture, uv: [f32; 2]) -> [f32; 4] {
    let [width, height] = texture.size;
    if width == 0 || height == 0 { return [0.0; 4]; }
    let texel = |x: isize, y: isize| {
        let x = x.clamp(0, width as isize - 1) as usize;
        let y = y.clamp(0, height as isize - 1) as usize;
        texture.pixels[y * width + x].map(|value| value as f32 / 255.0)
    };
    let x = uv[0] * width as f32 - 0.5;
    let y = uv[1] * height as f32 - 0.5;
    if !texture.linear {
        return texel((x + 0.5).floor() as isize, (y + 0.5).floor() as isize);
    }
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (x0, y0) = (x0 as isize, y0 as isize);
    let [a, b, c, d] = [texel(x0, y0), texel(x0 + 1, y0), texel(x0, y0 + 1), texel(x0 + 1, y0 + 1)];
    std::array::from_fn(|i| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy)
}

/// one triangle, premultiplied over `target` (0..=255 per channel) within `clip`.
fn fill(target: &mut [[f32; 3]], width: usize, clip: [usize; 4], corners: [Corner; 3], texture: &Texture) {
    let [a, mut b, mut c] = corners;
    let edge = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
    // one winding for every triangle, so an edge two of them share is
    // walked one way by each and the tie rule below gives it to one
    if edge(a.at, b.at, c.at) < 0.0 { std::mem::swap(&mut b, &mut c); }
    let area = edge(a.at, b.at, c.at);
    if area.abs() < 1e-6 { return; }
    // a pixel centre exactly on an edge is inside only on its "top-left"
    // edges, as the GPU does it
    let owns = |p: [f32; 2], q: [f32; 2]| q[1] > p[1] || (q[1] == p[1] && q[0] < p[0]);
    let own0 = owns(b.at, c.at);
    let own1 = owns(c.at, a.at);
    let own2 = owns(a.at, b.at);
    let min_x = a.at[0].min(b.at[0]).min(c.at[0]).floor().max(clip[0] as f32) as usize;
    let min_y = a.at[1].min(b.at[1]).min(c.at[1]).floor().max(clip[1] as f32) as usize;
    let max_x = (a.at[0].max(b.at[0]).max(c.at[0]).ceil() as usize).min(clip[2]);
    let max_y = (a.at[1].max(b.at[1]).max(c.at[1]).ceil() as usize).min(clip[3]);
    if min_x >= max_x || min_y >= max_y { return; }
    // egui's solid shapes all sample the atlas's one white texel; skip the
    // lookup when every corner points at the same place
    let flat = a.uv == b.uv && b.uv == c.uv;
    let flat_texel = flat.then(|| sample(texture, a.uv));
    let uniform_colour = flat_texel.and_then(|texel| {
        (a.colour == b.colour && b.colour == c.colour).then(|| {
            let c: [f32; 4] = std::array::from_fn(|i| a.colour[i] * texel[i]);
            ([c[0] * 255.0, c[1] * 255.0, c[2] * 255.0], c[3], 1.0 - c[3])
        })
    });
    if let Some((rgb, alpha, _)) = uniform_colour {
        if alpha <= 0.0 && rgb[0] <= 0.0 && rgb[1] <= 0.0 && rgb[2] <= 0.0 { return; }
    }
    let inv_area = 1.0 / area;
    let de0_dx = -(c.at[1] - b.at[1]);
    let de0_dy = c.at[0] - b.at[0];
    let de1_dx = -(a.at[1] - c.at[1]);
    let de1_dy = a.at[0] - c.at[0];
    let de2_dx = -(b.at[1] - a.at[1]);
    let de2_dy = b.at[0] - a.at[0];
    let start_p = [min_x as f32 + 0.5, min_y as f32 + 0.5];
    let mut row_e0 = edge(b.at, c.at, start_p);
    let mut row_e1 = edge(c.at, a.at, start_p);
    let mut row_e2 = edge(a.at, b.at, start_p);
    for y in min_y..max_y {
        let mut e0 = row_e0;
        let mut e1 = row_e1;
        let mut e2 = row_e2;
        let row_offset = y * width;
        if let Some((rgb, _, inv_alpha)) = uniform_colour {
            for x in min_x..max_x {
                if (e0 > 0.0 || (e0 == 0.0 && own0))
                    && (e1 > 0.0 || (e1 == 0.0 && own1))
                    && (e2 > 0.0 || (e2 == 0.0 && own2))
                {
                    let pixel = &mut target[row_offset + x];
                    pixel[0] = rgb[0] + pixel[0] * inv_alpha;
                    pixel[1] = rgb[1] + pixel[1] * inv_alpha;
                    pixel[2] = rgb[2] + pixel[2] * inv_alpha;
                }
                e0 += de0_dx;
                e1 += de1_dx;
                e2 += de2_dx;
            }
        } else {
            for x in min_x..max_x {
                if (e0 > 0.0 || (e0 == 0.0 && own0))
                    && (e1 > 0.0 || (e1 == 0.0 && own1))
                    && (e2 > 0.0 || (e2 == 0.0 && own2))
                {
                    let (w0, w1) = (e0 * inv_area, e1 * inv_area);
                    let w2 = 1.0 - w0 - w1;
                    let texel = match flat_texel {
                        Some(texel) => texel,
                        None => sample(texture, [
                            a.uv[0] * w0 + b.uv[0] * w1 + c.uv[0] * w2,
                            a.uv[1] * w0 + b.uv[1] * w1 + c.uv[1] * w2,
                        ]),
                    };
                    let colour: [f32; 4] = std::array::from_fn(|i| (a.colour[i] * w0 + b.colour[i] * w1 + c.colour[i] * w2) * texel[i]);
                    let alpha = colour[3];
                    if alpha > 0.0 || colour[0] > 0.0 || colour[1] > 0.0 || colour[2] > 0.0 {
                        let inv_alpha = 1.0 - alpha;
                        let pixel = &mut target[row_offset + x];
                        pixel[0] = colour[0] * 255.0 + pixel[0] * inv_alpha;
                        pixel[1] = colour[1] * 255.0 + pixel[1] * inv_alpha;
                        pixel[2] = colour[2] * 255.0 + pixel[2] * inv_alpha;
                    }
                }
                e0 += de0_dx;
                e1 += de1_dx;
                e2 += de2_dx;
            }
        }
        row_e0 += de0_dy;
        row_e1 += de1_dy;
        row_e2 += de2_dy;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::{ImageDelta, Mesh, Vertex};
    use egui::{pos2, Color32, ColorImage, Rect, TextureOptions};

    fn white_texture(raster: &mut SoftRaster) {
        let mut delta = TexturesDelta::default();
        delta.set.insert(TextureId::Managed(0), [ImageDelta::full(ColorImage::new([1, 1], vec![Color32::WHITE]), TextureOptions::LINEAR)].into_iter().collect());
        raster.set_textures(&delta);
        delta.clear();
    }

    fn quad(rect: Rect, colour: Color32) -> ClippedPrimitive {
        let mut mesh = Mesh::default();
        let corner = |x: f32, y: f32| Vertex { pos: pos2(x, y), uv: pos2(0.0, 0.0), color: colour };
        mesh.vertices = vec![corner(rect.min.x, rect.min.y), corner(rect.max.x, rect.min.y), corner(rect.max.x, rect.max.y), corner(rect.min.x, rect.max.y)];
        mesh.indices = vec![0, 1, 2, 0, 2, 3];
        ClippedPrimitive { clip_rect: Rect::EVERYTHING, primitive: Primitive::Mesh(mesh) }
    }

    /// a solid quad covers exactly its pixels, once each.
    #[test]
    fn a_quad_fills_its_pixels_once() {
        let mut raster = SoftRaster::default();
        white_texture(&mut raster);
        let mut buffer = vec![0u32; 8 * 8];
        let half = Color32::from_rgba_premultiplied(100, 0, 0, 128);
        raster.draw(&[quad(Rect::from_min_max(pos2(2.0, 2.0), pos2(6.0, 6.0)), half)], 1.0, [8, 8], [0, 0, 0], &mut buffer);
        for y in 0..8 {
            for x in 0..8 {
                let inside = (2..6).contains(&x) && (2..6).contains(&y);
                assert_eq!(buffer[y * 8 + x], if inside { 100 << 16 } else { 0 }, "pixel {x},{y}");
            }
        }
    }

    /// premultiplied colour goes over what is there, and the clip cuts it.
    #[test]
    fn colours_blend_over_and_the_clip_cuts() {
        let mut raster = SoftRaster::default();
        white_texture(&mut raster);
        let mut buffer = vec![0u32; 4];
        let mut clipped = quad(Rect::from_min_max(pos2(0.0, 0.0), pos2(2.0, 2.0)), Color32::from_rgba_premultiplied(0, 0, 128, 128));
        clipped.clip_rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 2.0));
        raster.draw(&[clipped], 1.0, [2, 2], [200, 200, 200], &mut buffer);
        // 128 blue + 200 * (1 - 128/255) of the grey
        let grey = (200.0 * (1.0 - 128.0 / 255.0) as f32).round() as u32;
        assert_eq!(buffer[0], (grey << 16) | (grey << 8) | (grey + 128).min(255));
        assert_eq!(buffer[1], (200 << 16) | (200 << 8) | 200);
    }

    /// a patch lands in the texture it names.
    #[test]
    fn a_texture_patch_is_applied() {
        let mut raster = SoftRaster::default();
        let mut delta = TexturesDelta::default();
        delta.set.insert(TextureId::Managed(1), [
            ImageDelta::full(ColorImage::new([2, 2], vec![Color32::BLACK; 4]), TextureOptions::NEAREST),
            ImageDelta::partial([1, 1], ColorImage::new([1, 1], vec![Color32::WHITE]), TextureOptions::NEAREST),
        ].into_iter().collect());
        raster.set_textures(&delta);
        delta.clear();
        let texture = &raster.textures[&TextureId::Managed(1)];
        assert_eq!(texture.pixels[3], [255; 4]);
        assert_eq!(texture.pixels[0], [0, 0, 0, 255]);
    }
}
