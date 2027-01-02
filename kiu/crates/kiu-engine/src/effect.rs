//! What an Eye draws besides meshes: round shadows, sprites and strips.
//!
//! The game gives a geometry shader one point for each quad. Where the shader puts
//! the corners is worked out in [`Effect::quads`] instead, for the camera in use, so
//! that sprites also face an inspection camera.

use crate::geometry::MaterialKey;
use crate::ground::{GroundQuad, GROUND_UVS};
use crate::scene::EnvironmentIndex;
use crate::sprite::{Sprite, Strip};
use crate::surface::Surface;

/// A corner of a quad in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Corner {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// round shadows on the ground
    Ground(Vec<GroundQuad>),
    /// particles and target markers
    Sprites(Vec<Sprite>),
    /// trails behind shots
    Strips(Vec<Strip>),
}

/// Effects drawn together.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectBatch {
    pub material: MaterialKey,
    pub environment: Option<EnvironmentIndex>,
    pub effect: Effect,
    /// how many of the Eye's mesh draws come first
    pub after: usize,
    /// what it is, see [`crate::scene::SceneSnapshotBuilder::classify_effects`]
    pub surface: Surface,
}

impl Effect {
    /// The quads in drawing order, for a camera with this view. The two triangles of
    /// each are 0 1 2 and 1 3 2.
    pub fn quads(&self, view: &[f32; 12]) -> Vec<[Corner; 4]> {
        match self {
            Effect::Ground(quads) => {
                let made = quads.iter().filter_map(|quad| {
                    let corners = quad.corners()?;
                    Some(std::array::from_fn(|i| Corner {
                        position: corners[i],
                        uv: GROUND_UVS[i],
                        color: quad.color,
                    }))
                });
                made.collect()
            }
            Effect::Sprites(sprites) => sprites.iter().filter_map(|s| s.corners(view)).collect(),
            Effect::Strips(strips) => strips.iter().flat_map(|strip| strip.quads(view)).collect(),
        }
    }

    pub fn is_finite(&self) -> bool {
        match self {
            Effect::Ground(quads) => quads.iter().all(GroundQuad::is_finite),
            Effect::Sprites(sprites) => sprites.iter().all(Sprite::is_finite),
            Effect::Strips(strips) => strips.iter().all(Strip::is_finite),
        }
    }
}
