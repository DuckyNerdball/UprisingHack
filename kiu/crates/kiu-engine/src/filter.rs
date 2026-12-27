//! What the game does to an Eye's finished picture: passes that each draw one
//! picture over all of another, through the combiners.
//!
//! In Chapter 1 they first change the picture's saturation and contrast, then
//! add a small blurred copy of its bright parts. On land they add a glow from a
//! texture as well.

use crate::convert::ConvertError;
use crate::geometry::{MaterialKey, MaterialResource, TextureKey};
use crate::material::Material;

/// No game picture is wider.
const MOST_PIXELS: u32 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Image {
    /// the Eye's own
    Picture,
    /// a small one for the time being, by its place in [`PictureFilter::sizes`]
    Work(usize),
    /// one of the game's textures, which can only be read
    Texture(TextureKey),
}

#[derive(Clone, Debug, PartialEq)]
pub struct FilterPass {
    pub target: Image,
    /// what each texture unit reads. A pass may read the picture it draws to, as it was.
    pub sources: [Option<Image>; 3],
    /// Where each unit reads at the target's upper left, upper right, lower left and
    /// lower right: shares of the source's width and height, from its upper left. A
    /// texture has the game's own coordinates instead.
    pub corners: [[[f32; 2]; 3]; 4],
    pub material: MaterialResource,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PictureFilter {
    sizes: Vec<[u32; 2]>,
    passes: Vec<FilterPass>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterError {
    BadSize([u32; 2]),
    /// There is no such work image, or it draws to a texture.
    NoSuchImage {
        pass: usize,
    },
    /// It reads a work image that nothing was drawn to.
    ReadsNothing {
        pass: usize,
    },
    /// It reads the work image it draws to.
    ReadsItself {
        pass: usize,
    },
    /// Its material uses other units than it has sources for.
    WrongUnits {
        pass: usize,
    },
    NonFinite {
        pass: usize,
    },
}

impl PictureFilter {
    /// Leaves out passes that the picture does not depend on. The game has some to
    /// measure how bright the picture is.
    pub fn new(
        sizes: Vec<[u32; 2]>,
        passes: Vec<FilterPass>,
    ) -> Result<PictureFilter, FilterError> {
        for &size in &sizes {
            if size.iter().any(|&side| side == 0 || side > MOST_PIXELS) {
                return Err(FilterError::BadSize(size));
            }
        }
        let mut drawn = vec![false; sizes.len()];
        for (number, pass) in passes.iter().enumerate() {
            for (unit, source) in pass.sources.iter().enumerate() {
                if source.is_some() != pass.material.texture_units[unit].is_some() {
                    return Err(FilterError::WrongUnits { pass: number });
                }
                let Some(Image::Work(work)) = *source else {
                    continue;
                };
                if pass.target == Image::Work(work) {
                    return Err(FilterError::ReadsItself { pass: number });
                }
                match drawn.get(work) {
                    None => return Err(FilterError::NoSuchImage { pass: number }),
                    Some(false) => return Err(FilterError::ReadsNothing { pass: number }),
                    Some(true) => {}
                }
            }
            if !pass
                .corners
                .as_flattened()
                .as_flattened()
                .iter()
                .all(|v| v.is_finite())
            {
                return Err(FilterError::NonFinite { pass: number });
            }
            match pass.target {
                Image::Picture => {}
                Image::Work(work) if work < drawn.len() => drawn[work] = true,
                _ => return Err(FilterError::NoSuchImage { pass: number }),
            }
        }

        let mut needed = vec![false; sizes.len()];
        let mut kept = Vec::new();
        for pass in passes.into_iter().rev() {
            if let Image::Work(work) = pass.target {
                if !needed[work] {
                    continue;
                }
                // what was there before still counts if this lets it through
                needed[work] = pass.material.blend.enabled || pass.material.alpha_test.is_some();
            }
            for source in pass.sources.into_iter().flatten() {
                if let Image::Work(work) = source {
                    needed[work] = true;
                }
            }
            kept.push(pass);
        }
        kept.reverse();
        let is_used = |work| kept.iter().any(|pass| pass.target == Image::Work(work));
        let used: Vec<usize> = (0..sizes.len()).filter(|&work| is_used(work)).collect();
        let sizes = used.iter().map(|&work| sizes[work]).collect();
        let renumber = |image: &mut Image| {
            if let Image::Work(work) = image {
                *work = used.iter().take_while(|&used| used < work).count();
            }
        };
        for pass in &mut kept {
            renumber(&mut pass.target);
            pass.sources.iter_mut().flatten().for_each(renumber);
        }
        Ok(PictureFilter {
            sizes,
            passes: kept,
        })
    }

    /// The work images' widths and heights.
    pub fn sizes(&self) -> &[[u32; 2]] {
        &self.sizes
    }

    pub fn passes(&self) -> &[FilterPass] {
        &self.passes
    }

    /// The game's textures that the passes read.
    pub fn textures(&self) -> impl Iterator<Item = TextureKey> + '_ {
        let sources = self.passes.iter().flat_map(|pass| pass.sources);
        sources.flatten().filter_map(|source| match source {
            Image::Texture(key) => Some(key),
            _ => None,
        })
    }
}

/// Turns coordinates in a texture that the game drew itself into shares of the picture
/// from its upper left. The picture is on its side in the texture, `used` pixels of the
/// `texture`'s, and both start at the picture's lower right.
pub fn upright(uv: [f32; 2], texture: [u32; 2], used: [u32; 2]) -> [f32; 2] {
    let share = |i: usize| 1.0 - uv[i] * texture[i] as f32 / used[i] as f32;
    [share(1), share(0)]
}

impl Material {
    /// Its state for a [`FilterPass`], where each unit has coordinates of its own.
    pub fn filter(&self) -> Result<MaterialResource, ConvertError> {
        let mut made = self.resource(MaterialKey(0), [1.0; 4], &[], |_| None)?;
        for (unit, binding) in made.texture_units.iter_mut().enumerate() {
            if let Some(binding) = binding {
                binding.uv_channel = unit as u8;
            }
        }
        Ok(made)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads as many units as it has sources.
    fn pass(target: Image, sources: &[Image], blends: bool) -> FilterPass {
        let units = (1 << sources.len()) - 1;
        let material = Material::decode(|register| match register {
            0x080 => units,
            0x082 | 0x092 | 0x09A => 64 << 16 | 32,
            0x100 => 0x100,
            0x101 if blends => 0x0101 << 16 | 0x0101 << 20,
            0x101 => 0x0101 << 16,
            0x107 => 0xF00,
            _ => 0,
        });
        FilterPass {
            target,
            sources: std::array::from_fn(|unit| sources.get(unit).copied()),
            corners: [[[0.0; 2]; 3]; 4],
            material: material.unwrap().filter().unwrap(),
        }
    }

    use Image::{Picture, Texture, Work};

    #[test]
    fn each_unit_has_its_own_coordinates() {
        let material = pass(Picture, &[Work(0); 3], false).material;
        let channels = material.texture_units.map(|unit| unit.unwrap().uv_channel);
        assert_eq!(channels, [0, 1, 2]);
        assert!(!material.blend.enabled && material.depth_test.is_none());
        assert!(pass(Picture, &[], true).material.blend.enabled);
    }

    #[test]
    fn passes_the_picture_does_not_need_are_left_out() {
        let passes = vec![
            // measured by the game, then drawn over
            pass(Work(1), &[Picture], false),
            pass(Work(0), &[Work(1)], false),
            pass(Picture, &[Picture], false),
            pass(Work(1), &[Picture], false),
            pass(Work(1), &[Picture], true),
            pass(Picture, &[Work(1), Texture(TextureKey(5))], true),
            pass(Work(1), &[Picture, Texture(TextureKey(6))], false),
        ];
        let filter = PictureFilter::new(vec![[8, 8], [256, 128]], passes).unwrap();
        // the images that are left have new numbers
        let kept = [
            pass(Picture, &[Picture], false),
            pass(Work(0), &[Picture], false),
            pass(Work(0), &[Picture], true),
            pass(Picture, &[Work(0), Texture(TextureKey(5))], true),
        ];
        assert_eq!(filter.passes(), kept);
        assert!(filter.textures().eq([TextureKey(5)]));
        assert_eq!(filter.sizes(), [[256, 128]]);
    }

    #[test]
    fn impossible_passes_are_refused() {
        let refused = |sizes: &[[u32; 2]], passes: &[FilterPass]| {
            PictureFilter::new(sizes.to_vec(), passes.to_vec()).unwrap_err()
        };
        let size = [8, 8];
        assert_eq!(refused(&[[0, 8]], &[]), FilterError::BadSize([0, 8]));
        assert_eq!(refused(&[[8, 2048]], &[]), FilterError::BadSize([8, 2048]));
        let reads = [pass(Picture, &[Work(0)], false)];
        assert_eq!(
            refused(&[size], &reads),
            FilterError::ReadsNothing { pass: 0 }
        );
        assert_eq!(refused(&[], &reads), FilterError::NoSuchImage { pass: 0 });
        let draws = [pass(Work(1), &[Picture], false)];
        assert_eq!(
            refused(&[size], &draws),
            FilterError::NoSuchImage { pass: 0 }
        );
        let texture = [pass(Texture(TextureKey(5)), &[Picture], false)];
        assert_eq!(
            refused(&[size], &texture),
            FilterError::NoSuchImage { pass: 0 }
        );
        let itself = [
            pass(Work(0), &[Picture], false),
            pass(Work(0), &[Work(0)], false),
        ];
        assert_eq!(
            refused(&[size], &itself),
            FilterError::ReadsItself { pass: 1 }
        );
        let mut units = pass(Picture, &[Picture], false);
        units.sources[1] = Some(Picture);
        assert_eq!(refused(&[], &[units]), FilterError::WrongUnits { pass: 0 });
        let mut corner = pass(Picture, &[Picture], false);
        corner.corners[3][2][1] = f32::NAN;
        assert_eq!(refused(&[], &[corner]), FilterError::NonFinite { pass: 0 });
    }

    #[test]
    fn a_picture_on_its_side_is_turned_upright() {
        // 400 by 240 pixels in a texture 256 wide and 512 high
        let turned = |u, v| upright([u, v], [256, 512], [240, 400]);
        assert_eq!(turned(0.9375, 0.78125), [0.0, 0.0]);
        assert_eq!(turned(0.9375, 0.0), [1.0, 0.0]);
        assert_eq!(turned(0.0, 0.78125), [0.0, 1.0]);
        assert_eq!(upright([0.75, 1.0], [32, 64], [32, 64]), [0.0, 0.25]);
    }
}
