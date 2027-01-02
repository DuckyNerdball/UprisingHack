//! What a flat draw is, and how the pictures the game composes for its screens are made.
//!
//! The renderer chooses how to read a picture by [`UiKind`]. It has no rules of its own about what is text or art.
//! docs/reconstruction/ui-rendering.md has the evidence.

use std::sync::Arc;

use crate::geometry::{BlendFactor, MaterialResource, TextureKey};
use crate::material::{Material, Source};
use crate::overlay::{OverlayBatch, ScreenQuad};
use crate::surface::{Known, Origin};

/// What a batch of flat quads shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum UiKind {
    /// a color without a picture: fades, bars and frames
    Fill,
    /// letters straight from the font's sheets
    Glyphs,
    /// words that the game put together in a picture before, such as subtitles
    Text,
    /// one picture all over the screen
    Backdrop,
    /// one whole picture of its own, such as a portrait
    Picture,
    /// parts of a sheet of pictures: icons, counters, frames
    Sprite,
}

impl UiKind {
    /// Letters, whose edges the font gives at any size.
    pub fn is_text(self) -> bool {
        matches!(self, UiKind::Glyphs | UiKind::Text)
    }

    /// Drawn by the game's artists for the console's pixels, with nothing finer to be had from the game.
    pub fn is_art(self) -> bool {
        matches!(self, UiKind::Backdrop | UiKind::Picture | UiKind::Sprite)
    }
}

/// Where a batch's picture comes from, as far as the game's own draws tell.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Content {
    /// an image in memory, or none
    #[default]
    Image,
    /// a sheet of the font, read by the shader for letters
    Glyphs,
    /// an image that the game drew itself, whose draws are known
    Composed(Arc<Composition>),
    /// one whose draws are not, as they came before anything looked
    Drawn,
}

/// The draws that made an image which the game reads later. Drawn again at another size, the image gets as sharp as
/// what it was made of.
#[derive(Clone, Debug, PartialEq)]
pub struct Composition {
    /// another number whenever the draws change, and never one twice
    pub id: u64,
    /// in the game's pixels
    pub size: [u32; 2],
    /// What the image has in memory. It shows where none of the draws did.
    pub base: TextureKey,
    /// In order. Their corners are in the image's pixels from its first row, which is where v is 0.
    pub steps: Vec<OverlayBatch>,
}

impl Composition {
    /// Every texture that drawing it again needs.
    pub fn textures(&self) -> impl Iterator<Item = TextureKey> + '_ {
        let read = self.steps.iter().filter_map(|step| step.texture);
        std::iter::once(self.base).chain(read)
    }

    /// What memory has, as it is and all over, which goes before the steps.
    pub fn base_step(&self) -> OverlayBatch {
        let [width, height] = self.size;
        let material = Material::decode(|register| match register {
            0x080 => 1,
            0x082 => width << 16 | height,
            // linear, and no wrapping
            0x083 => 6,
            0x0C0 => 0x0003_0003,
            0x0C8 | 0x0D0 | 0x0D8 | 0x0F0 | 0x0F8 => 0x000F_000F,
            0x100 => 0x100,
            0x101 => 0x0101 << 16,
            0x107 => 0xF00,
            _ => 0,
        });
        let material = material
            .expect("registers of ours")
            .filter()
            .expect("nothing but a texture");
        let screen = self.size.map(|side| side as f32);
        let uvs = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
        let quad = ScreenQuad {
            corners: uvs.map(|[u, v]| [u * screen[0], v * screen[1]]),
            uvs,
            colors: [[1.0; 4]; 4],
        };
        OverlayBatch {
            texture: Some(self.base),
            content: Content::Image,
            material,
            screen,
            clip: None,
            writes: [true; 4],
            quads: vec![quad],
            after: None,
        }
    }

    /// Whether all that quads with these uvs show was drawn anew since the draws are known.
    pub fn covers(&self, uvs: &[[f32; 2]; 4]) -> bool {
        let size = self.size.map(|v| v as f32);
        let wanted = bounds(uvs.map(|uv| [uv[0] * size[0], uv[1] * size[1]]));
        let fills = self.steps.iter().filter(|step| step.replaces());
        let mut quads = fills.flat_map(|step| &step.quads);
        quads.any(|quad| contains(bounds(quad.corners), wanted))
    }
}

/// The left, top, right and bottom of four points.
pub fn bounds(points: [[f32; 2]; 4]) -> [f32; 4] {
    let [first, rest @ ..] = points;
    rest.iter()
        .fold([first[0], first[1], first[0], first[1]], |b, p| {
            [
                b[0].min(p[0]),
                b[1].min(p[1]),
                b[2].max(p[0]),
                b[3].max(p[1]),
            ]
        })
}

/// Whether the first rectangle has all of the second, but for a hundredth of a pixel.
pub fn contains(outer: [f32; 4], inner: [f32; 4]) -> bool {
    const SLACK: f32 = 0.01;
    outer[0] <= inner[0] + SLACK
        && outer[1] <= inner[1] + SLACK
        && outer[2] >= inner[2] - SLACK
        && outer[3] >= inner[3] - SLACK
}

impl OverlayBatch {
    /// What it shows, and how that is known. The game tells text from other pictures. Which of those is a portrait and
    /// which an icon is only a guess from the part of the picture that is shown.
    pub fn kind(&self) -> Known<UiKind> {
        let known = |kind| Known::new(kind, Origin::Recovered);
        match &self.content {
            Content::Glyphs => return known(UiKind::Glyphs),
            Content::Composed(_) => return known(UiKind::Text),
            Content::Image if self.texture.is_none() => return known(UiKind::Fill),
            // the game keeps the words of three messages in one image, one in each color
            Content::Drawn if is_mask(&self.material) => {
                return Known::new(UiKind::Text, Origin::Inferred);
            }
            Content::Image | Content::Drawn => {}
        }
        let [quad] = &self.quads[..] else {
            return Known::new(UiKind::Sprite, Origin::Inferred);
        };
        if quad.covers(self.screen) {
            return known(UiKind::Backdrop);
        }
        let [left, top, right, bottom] = bounds(quad.uvs);
        let is_whole = [right - left, bottom - top]
            .iter()
            .all(|span| (span - 1.0).abs() < 1e-3);
        let kind = if is_whole {
            UiKind::Picture
        } else {
            UiKind::Sprite
        };
        Known::new(kind, Origin::Inferred)
    }

    /// Whether nothing drawn before shows where its quads are, in the channels it changes.
    pub fn replaces(&self) -> bool {
        let blend = &self.material.blend;
        self.texture.is_none()
            && self.clip.is_none()
            && self.material.alpha_test.is_none()
            && (!blend.enabled
                || blend.src_color == BlendFactor::One && blend.dst_color == BlendFactor::Zero)
    }
}

/// Whether a row-major projection has no perspective, as those that lay out pages and not figures.
pub fn is_flat(projection: &[f32; 16]) -> bool {
    projection[12..] == [0.0, 0.0, 0.0, 1.0]
}

/// Whether the texture's alpha says how much of its color shows, so that the color of a clear texel means nothing.
/// Not so if the combiners take color from it for something else, or add it up whatever its alpha.
pub fn alpha_is_coverage(material: &MaterialResource) -> bool {
    let blend = &material.blend;
    if !blend.enabled || blend.src_color != BlendFactor::SrcAlpha {
        return false;
    }
    let Some(tev) = &material.tev else {
        return true;
    };
    let mut alphas = tev.stages.iter().flat_map(|stage| stage.alpha.used());
    alphas.any(|(source, operand)| (source, operand) == (Source::Texture0, 0))
}

/// Whether the first texture only says, in one of its channels, how much of a pixel is covered, and with what comes from
/// elsewhere.
pub fn is_mask(material: &MaterialResource) -> bool {
    const UNKNOWN: u8 = u8::MAX;
    let Some(tev) = &material.tev else {
        return false;
    };
    // which channels of the texture went into the color and into the alpha, as an alpha's operands name them
    let (mut color, mut alpha) = (Vec::new(), Vec::new());
    for stage in &tev.stages {
        let from = |(source, operand): (Source, u8), is_color: bool| {
            let is_alpha = matches!((is_color, operand), (true, 2 | 3) | (false, 0 | 1));
            match source {
                Source::Texture0 => vec![operand / 2],
                Source::Previous if is_alpha => alpha.clone(),
                Source::Previous => color.clone(),
                Source::Buffer => vec![UNKNOWN],
                _ => Vec::new(),
            }
        };
        let of_color = stage.color.used().flat_map(|used| from(used, true));
        let of_alpha = stage.alpha.used().flat_map(|used| from(used, false));
        let made: (Vec<u8>, Vec<u8>) = (of_color.collect(), of_alpha.collect());
        (color, alpha) = made;
    }
    let is_one = |channel: &u8| *channel == alpha[0] && *channel != UNKNOWN;
    color.is_empty() && !alpha.is_empty() && alpha.iter().all(is_one)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::{BOTTOM, SCREEN};

    /// Reads a texture or not, blended by the PICA200's number.
    fn material(units: u32, blending: u32) -> MaterialResource {
        let made = Material::decode(|register| match register {
            0x080 => units,
            0x082 => 64 << 16 | 64,
            0x0C0 if units != 0 => 0x0003_0003,
            0x0C8 | 0x0D0 | 0x0D8 | 0x0F0 | 0x0F8 => 0x000F_000F,
            0x100 => 0x100,
            0x101 => blending,
            0x107 => 0xF00,
            _ => 0,
        });
        made.unwrap().filter().unwrap()
    }

    const OVER: u32 = 0x7676 << 16;
    const REPLACE: u32 = 0x0101 << 16;

    fn quad([left, top, right, bottom]: [f32; 4], [u, v, end_u, end_v]: [f32; 4]) -> ScreenQuad {
        ScreenQuad {
            corners: [[left, top], [right, top], [left, bottom], [right, bottom]],
            uvs: [[u, v], [end_u, v], [u, end_v], [end_u, end_v]],
            colors: [[1.0; 4]; 4],
        }
    }

    fn batch(texture: Option<u64>, content: Content, quads: Vec<ScreenQuad>) -> OverlayBatch {
        OverlayBatch {
            texture: texture.map(TextureKey),
            content,
            material: material(texture.is_some().into(), OVER),
            screen: SCREEN,
            clip: None,
            writes: [true; 4],
            quads,
            after: None,
        }
    }

    const ALL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
    const CORNER: [f32; 4] = [0.0, 0.0, 64.0, 64.0];

    #[test]
    fn a_batch_is_what_the_game_draws_it_as() {
        let kind = |batch: OverlayBatch| (batch.kind().value, batch.kind().origin);
        let image = |quads| batch(Some(1), Content::Image, quads);
        let (told, guess) = (Origin::Recovered, Origin::Inferred);
        let some = || vec![quad(CORNER, ALL)];
        assert_eq!(
            kind(batch(None, Content::Image, some())),
            (UiKind::Fill, told)
        );
        assert_eq!(
            kind(batch(Some(1), Content::Glyphs, some())),
            (UiKind::Glyphs, told)
        );
        let made = Arc::new(Composition {
            id: 1,
            size: [64; 2],
            base: TextureKey(1),
            steps: Vec::new(),
        });
        assert_eq!(
            kind(batch(Some(1), Content::Composed(made), some())),
            (UiKind::Text, told)
        );
        // all of its screen, whichever that is
        assert_eq!(
            kind(image(vec![quad([0.0, 0.0, 400.0, 240.0], ALL)])),
            (UiKind::Backdrop, told)
        );
        let below = image(vec![quad([0.0, 0.0, 320.0, 240.0], ALL)]);
        assert_eq!(kind(below.clone()).0, UiKind::Picture);
        assert_eq!(
            kind(OverlayBatch {
                screen: BOTTOM,
                ..below
            })
            .0,
            UiKind::Backdrop
        );
        // a whole picture, also mirrored, and a part of one
        assert_eq!(kind(image(some())), (UiKind::Picture, guess));
        assert_eq!(
            kind(image(vec![quad(CORNER, [1.0, 0.0, 0.0, 1.0])])),
            (UiKind::Picture, guess)
        );
        assert_eq!(
            kind(image(vec![quad(CORNER, [0.0, 0.0, 0.5, 1.0])])),
            (UiKind::Sprite, guess)
        );
        assert_eq!(
            kind(image([some(), some()].concat())),
            (UiKind::Sprite, guess)
        );
        let text = [UiKind::Glyphs, UiKind::Text];
        let art = [UiKind::Backdrop, UiKind::Picture, UiKind::Sprite];
        assert!(text.iter().all(|kind| kind.is_text() && !kind.is_art()));
        assert!(art.iter().all(|kind| kind.is_art() && !kind.is_text()));
        assert!(!UiKind::Fill.is_text() && !UiKind::Fill.is_art());
    }

    /// The first stage by the PICA200's numbers for its sources, operands and operations. The others pass it on.
    fn staged(sources: u32, operands: u32, operations: u32) -> MaterialResource {
        let made = Material::decode(|register| match register {
            0x080 => 1,
            0x082 => 64 << 16 | 64,
            0x0C0 => sources,
            0x0C1 => operands,
            0x0C2 => operations,
            0x0C8 | 0x0D0 | 0x0D8 | 0x0F0 | 0x0F8 => 0x000F_000F,
            0x100 => 0x100,
            0x101 => OVER,
            0x107 => 0xF00,
            _ => 0,
        });
        made.unwrap().filter().unwrap()
    }

    #[test]
    fn words_are_a_mask_in_one_color_of_an_image_the_game_drew() {
        // the corners' color, with alpha from the texture's blue times the corners' alpha
        let blue = staged(0x0003_0000, 6 << 12, 1 << 16);
        assert!(is_mask(&blue) && is_mask(&staged(0x0003_0000, 0, 1 << 16)));
        // the texture's own color, and alpha from two of its colors
        assert!(!is_mask(&staged(0x0003_0003, 6 << 12, 1 << 16)));
        assert!(!is_mask(&staged(0x0033_0000, 2 << 12 | 4 << 16, 2 << 16)));
        // no texture at all
        assert!(!is_mask(&staged(0, 0, 0)));

        let of = |content, material| {
            let made = batch(Some(1), content, vec![quad(CORNER, ALL)]);
            OverlayBatch { material, ..made }.kind()
        };
        let guess = |kind| Known::new(kind, Origin::Inferred);
        assert_eq!(of(Content::Drawn, blue.clone()), guess(UiKind::Text));
        // a mask from the game's files may be anything, and an image it drew need not be words
        assert_eq!(of(Content::Image, blue), guess(UiKind::Picture));
        assert_eq!(
            of(Content::Drawn, material(1, OVER)),
            guess(UiKind::Picture)
        );
    }

    #[test]
    fn a_composition_covers_what_was_cleared() {
        let clear = OverlayBatch {
            material: material(0, REPLACE),
            screen: [64.0; 2],
            ..batch(
                None,
                Content::Image,
                vec![quad([8.0, 0.0, 40.0, 16.0], [0.0; 4])],
            )
        };
        assert!(clear.replaces());
        let made = |step: &OverlayBatch| Composition {
            id: 1,
            size: [64; 2],
            base: TextureKey(5),
            steps: vec![step.clone()],
        };
        let within = quad(CORNER, [0.125, 0.0, 0.625, 0.25]).uvs;
        assert!(made(&clear).covers(&within));
        assert!(!made(&clear).covers(&quad(CORNER, [0.0, 0.0, 0.625, 0.25]).uvs));
        // what blends or is cut leaves something of before
        for step in [
            OverlayBatch {
                material: material(0, OVER),
                ..clear.clone()
            },
            OverlayBatch {
                clip: Some([0.0, 0.0, 9.0, 9.0]),
                ..clear.clone()
            },
            OverlayBatch {
                texture: Some(TextureKey(7)),
                ..clear.clone()
            },
        ] {
            assert!(!step.replaces() && !made(&step).covers(&within));
        }
        // memory's image comes first and is all over
        let base = made(&clear).base_step();
        assert_eq!(
            (base.texture, base.quads[0].corners[3]),
            (Some(TextureKey(5)), [64.0; 2])
        );
        assert!(!base.material.blend.enabled || base.material.blend.dst_color == BlendFactor::Zero);
        let read = OverlayBatch {
            texture: Some(TextureKey(7)),
            ..clear.clone()
        };
        assert_eq!(
            made(&read).textures().collect::<Vec<_>>(),
            [TextureKey(5), TextureKey(7)]
        );
    }

    #[test]
    fn clear_texels_have_no_color_only_where_alpha_covers() {
        assert!(alpha_is_coverage(&material(1, OVER)));
        // added up, or as it is
        assert!(!alpha_is_coverage(&material(1, REPLACE)));
        // the alpha is the corners'
        let mut plain = material(1, OVER);
        for stage in &mut plain.tev.as_mut().unwrap().stages {
            stage.alpha.sources[0] = Source::Primary;
        }
        assert!(!alpha_is_coverage(&plain));
    }

    #[test]
    fn pages_have_no_perspective() {
        let mut projection: [f32; 16] = std::array::from_fn(|i| f32::from(u8::from(i % 5 == 0)));
        assert!(is_flat(&projection));
        projection[12..].copy_from_slice(&[0.0, 0.0, -1.0, 0.0]);
        assert!(!is_flat(&projection));
    }
}
