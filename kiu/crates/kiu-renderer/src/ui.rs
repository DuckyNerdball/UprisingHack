//! How flat pictures are read: letters, words that the game put together, and its artists' pictures.
//!
//! What a batch shows is [`UiKind`]'s to say. The player's texture settings, such as anisotropy, are for the world and
//! count for nothing here. docs/reconstruction/ui-rendering.md has the reasons.

use std::sync::Arc;

use kiu_engine::geometry::{BorderColor, MaterialResource, TextureFilter, TextureKey, WrapMode};
use kiu_engine::overlay::{OverlayBatch, SCREEN, ScreenQuad};
use kiu_engine::scene::ResourceStore;
use kiu_engine::ui::{Composition, Content, UiKind, alpha_is_coverage};

use crate::{Reads, SamplerKey, inset_overlay_uvs};

/// Times the game's size that words are put together at. More than the font's sheets have is no use.
const MOST_TIMES: u32 = 8;
/// The longest side of an image that words are put together in.
const LONGEST: u32 = 4096;

pub(crate) const UNUSED: (Option<Reads>, SamplerKey) = (None, ([WrapMode::Repeat; 2], FLAT, false));

/// One size, smooth between its texels.
const FLAT: TextureFilter = TextureFilter {
    linear_magnify: true,
    linear_minify: true,
    linear_mipmaps: false,
    bias: 0,
    levels: [0, 0],
    border: BorderColor::Transparent,
};

/// How the shader reads the first texture unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Smoothing {
    /// as the sampler does
    #[default]
    Sampler,
    /// by a curve through four texels a side, which keeps edges tighter than a line between two
    Curve,
    /// the same, where clear texels lend no color to those beside them
    CurveOfCovered,
    /// for letters: their outline, which is where the texture says they cover half of what they cover nearby
    Outline,
}

/// An image that a frame needs of a [`Composition`], so many times the game's size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ComposedKey {
    pub id: u64,
    pub times: u32,
}

/// The images that a frame's words need, each once.
#[derive(Default)]
pub(crate) struct Wanted {
    pub images: Vec<(ComposedKey, Arc<Composition>)>,
}

impl Wanted {
    pub fn of<'a>(
        batches: impl Iterator<Item = &'a OverlayBatch>,
        target: [u32; 2],
        is_there: impl Fn(TextureKey) -> bool,
    ) -> Wanted {
        let mut wanted = Wanted::default();
        for batch in batches {
            let Content::Composed(composition) = &batch.content else {
                continue;
            };
            let times = times(batch, composition.size, target);
            if times < 2 || !composition.textures().all(&is_there) {
                continue;
            }
            let id = composition.id;
            match wanted.images.iter_mut().find(|(key, _)| key.id == id) {
                Some((key, _)) => key.times = key.times.max(times),
                None => wanted
                    .images
                    .push((ComposedKey { id, times }, composition.clone())),
            }
        }
        wanted
    }

    fn find(&self, id: u64) -> Option<ComposedKey> {
        let mut keys = self.images.iter().map(|(key, _)| *key);
        keys.find(|key| key.id == id)
    }
}

/// The least whole number of times the game's size at which the picture gets no finer.
fn times(batch: &OverlayBatch, size: [u32; 2], target: [u32; 2]) -> u32 {
    let most = MOST_TIMES.min(LONGEST / size[0].max(size[1]).max(1));
    let finest = batch
        .quads
        .iter()
        .map(|quad| magnification(quad, batch.screen, target, size));
    let finest = finest.fold(0.0, f32::max);
    // a whole size stays one in spite of rounding
    ((finest - 0.01).ceil() as u32).clamp(1, most.max(1))
}

/// Pixels of the picture for each texel along the quad's sides, where there are more.
fn magnification(quad: &ScreenQuad, screen: [f32; 2], target: [u32; 2], size: [u32; 2]) -> f32 {
    let between = |a: usize, b: usize, pairs: &[[f32; 2]; 4], scale: [f32; 2]| {
        let along = |i: usize| (pairs[b][i] - pairs[a][i]) * scale[i];
        along(0).hypot(along(1))
    };
    let pixels = [0, 1].map(|i| target[i] as f32 / screen[i]);
    let texels = size.map(|side| side as f32);
    let sides = [(0, 1), (0, 2)].map(|(a, b)| {
        let read = between(a, b, &quad.uvs, texels);
        if read > 0.0 {
            between(a, b, &quad.corners, pixels) / read
        } else {
            0.0
        }
    });
    sides[0].max(sides[1])
}

/// How a batch's texture is read in a picture of some size.
pub(crate) struct Reading {
    pub reads: Option<Reads>,
    pub sampler: SamplerKey,
    pub smoothing: Smoothing,
    /// of what is read. None leaves the coordinates alone.
    size: Option<[u32; 2]>,
}

impl Reading {
    pub fn of(
        batch: &OverlayBatch,
        target: [u32; 2],
        wanted: &Wanted,
        store: &ResourceStore,
    ) -> Reading {
        let unit = batch.material.texture_units[0];
        let (wrap, filter) = unit.map_or((UNUSED.1.0, UNUSED.1.1), |unit| (unit.wrap, unit.filter));
        let texture = batch.texture.and_then(|key| store.texture(key));
        let finer = texture.map_or(0, |texture| texture.finer_levels());
        let levels = texture.map_or(1, |texture| texture.mip_levels().len());
        let kind = batch.kind().value;
        if let Content::Composed(composition) = &batch.content {
            if let Some(key) = wanted.find(composition.id) {
                return Reading {
                    reads: Some(Reads::Composed(key)),
                    sampler: (wrap, FLAT, false),
                    smoothing: Smoothing::Sampler,
                    size: Some(composition.size.map(|side| side * key.times)),
                };
            }
        }
        let is_larger = target[0] as f32 > batch.screen[0] || target[1] as f32 > batch.screen[1];
        let filter = sharp(filter, kind, finer);
        let is_drawn_larger = is_larger && filter.linear_magnify && levels == 1;
        let smoothing = match texture {
            Some(_) if kind.is_text() && is_larger => Smoothing::Outline,
            Some(_) if kind.is_art() && is_drawn_larger => smoothing(&batch.material),
            _ => Smoothing::Sampler,
        };
        Reading {
            reads: batch.texture.map(Reads::Texture),
            sampler: (wrap, filter, false),
            smoothing,
            size: texture
                .filter(|_| filter.linear_magnify)
                .map(|texture| [texture.width(), texture.height()]),
        }
    }

    /// Where a quad's corners read, so that a larger picture shows nothing of what is beside it on its sheet.
    pub fn uvs(&self, quad: &ScreenQuad, screen: [f32; 2], target: [u32; 2]) -> [[f32; 2]; 4] {
        self.size.map_or(quad.uvs, |size| {
            inset_overlay_uvs(quad, screen, target, size)
        })
    }
}

/// The curve that suits what a material does with its texture's alpha.
pub(crate) fn smoothing(material: &MaterialResource) -> Smoothing {
    if alpha_is_coverage(material) {
        Smoothing::CurveOfCovered
    } else {
        Smoothing::Curve
    }
}

/// The same for a mesh of a menu's page, whose first unit shows a picture.
pub(crate) fn page_smoothing(
    material: &MaterialResource,
    target: [u32; 2],
    store: &ResourceStore,
) -> Smoothing {
    let is_larger = target[1] as f32 > SCREEN[1];
    let unit = material.texture_units[0]
        .filter(|unit| is_larger && !unit.cube && unit.filter.linear_magnify);
    let texture = unit.and_then(|unit| store.texture(unit.texture?));
    match texture {
        Some(texture) if texture.mip_levels().len() == 1 => smoothing(material),
        _ => Smoothing::Sampler,
    }
}

/// The filter for a picture that may stand in for the game's, which has one size, with several larger ones. What the
/// game shows in blocks on purpose stays so.
pub(crate) fn with_finer(filter: TextureFilter, levels: usize) -> TextureFilter {
    if levels < 2 || filter.levels != [0, 0] || !filter.linear_minify {
        return filter;
    }
    TextureFilter {
        linear_mipmaps: true,
        levels: [0, (levels - 1).min(255) as u8],
        ..filter
    }
}

/// The same for what is flat. Letters are always smooth, as their finer sheets are not made of blocks.
fn sharp(mut filter: TextureFilter, kind: UiKind, levels: usize) -> TextureFilter {
    if kind.is_text() && levels > 1 {
        (filter.linear_magnify, filter.linear_minify) = (true, true);
    }
    let mut finer = with_finer(filter, levels);
    if finer != filter {
        // between two sizes the larger is the sharper, and still has a texel for each pixel or two
        finer.bias = -128;
    }
    finer
}

#[cfg(test)]
mod tests;
