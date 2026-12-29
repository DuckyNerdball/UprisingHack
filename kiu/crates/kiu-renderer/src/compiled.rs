//! The specialized shaders in SPIR-V, compiled ahead of the pictures that need them.
//!
//! Compiling one takes 10 ms and more, and a picture with a new kind of material needs several, so doing it
//! as the picture is drawn stops the game for as long. There are few variants, and what one compiles to
//! depends on nothing else, so a thread of its own compiles them all as the first renderer starts.

use std::sync::{Once, OnceLock};

use crate::shader::{self, AlphaTestMode, FragVariant, OutputMask, ShaderPath, VertVariant};

type Compiled = OnceLock<Result<Vec<u32>, String>>;

/// the likeliest first: a battle's materials, then its flat pictures, then the menus' smoothed ones
const PATHS: [ShaderPath; 5] = [ShaderPath::Full, ShaderPath::SceneUnlit, ShaderPath::Flat2D, ShaderPath::Flat2DSmooth, ShaderPath::FullSmooth];
const ALPHAS: [AlphaTestMode; 3] = [AlphaTestMode::Opaque, AlphaTestMode::AlphaToCoverage, AlphaTestMode::Discard];
const OUTPUTS: [OutputMask; 3] = [OutputMask::ColorNormalMaterial, OutputMask::ColorOnly, OutputMask::ColorNormal];
const VERTICES: [VertVariant; 4] = [VertVariant::Full, VertVariant::SceneUnlitWithNormal, VertVariant::SceneUnlitColorOnly, VertVariant::Flat2D];

static FRAGMENTS: [Compiled; PATHS.len() * ALPHAS.len() * OUTPUTS.len()] = [const { OnceLock::new() }; PATHS.len() * ALPHAS.len() * OUTPUTS.len()];
static VERTEX: [Compiled; VERTICES.len()] = [const { OnceLock::new() }; VERTICES.len()];

/// Starts compiling every variant on a thread of its own, once in the program's life. Without the thread
/// each is compiled when it is first needed.
pub fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let started = std::thread::Builder::new().name("shader variants".into()).spawn(|| {
            VERTICES.into_iter().for_each(|variant| drop(vertex(variant)));
            fragments().for_each(|variant| drop(fragment(variant)));
        });
        // the picture that needs one compiles it then
        drop(started);
    });
}

fn fragments() -> impl Iterator<Item = FragVariant> {
    PATHS.into_iter().flat_map(|path| ALPHAS.into_iter().flat_map(move |alpha| OUTPUTS.into_iter().map(move |outputs| FragVariant { path, alpha, outputs })))
}

/// The variant's SPIR-V. One being compiled is waited for, not compiled twice.
pub fn fragment(variant: FragVariant) -> Result<&'static [u32], String> {
    let at = |found: Option<usize>| found.expect("every variant is listed");
    let path = at(PATHS.iter().position(|&path| path == variant.path));
    let alpha = at(ALPHAS.iter().position(|&alpha| alpha == variant.alpha));
    let outputs = at(OUTPUTS.iter().position(|&outputs| outputs == variant.outputs));
    let place = (path * ALPHAS.len() + alpha) * OUTPUTS.len() + outputs;
    words(FRAGMENTS[place].get_or_init(|| shader::compile_fragment_variant(variant)))
}

/// The variant's SPIR-V, as [`fragment`].
pub fn vertex(variant: VertVariant) -> Result<&'static [u32], String> {
    let place = VERTICES.iter().position(|&listed| listed == variant).expect("every variant is listed");
    words(VERTEX[place].get_or_init(|| shader::compile_vertex_variant(variant)))
}

fn words(compiled: &'static Result<Vec<u32>, String>) -> Result<&'static [u32], String> {
    compiled.as_deref().map_err(Clone::clone)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// every variant is listed once and has a place of its own, and ahead of time they are what they were on demand
    #[test]
    fn every_variant_is_compiled_ahead_as_it_would_be_when_drawn() {
        // a variant added to one of these does not compile here until it is listed above
        fn listed(variant: FragVariant) -> bool {
            let path = match variant.path {
                ShaderPath::Flat2D | ShaderPath::Flat2DSmooth | ShaderPath::SceneUnlit | ShaderPath::Full | ShaderPath::FullSmooth => PATHS.contains(&variant.path),
            };
            let alpha = match variant.alpha {
                AlphaTestMode::Opaque | AlphaTestMode::Discard | AlphaTestMode::AlphaToCoverage => ALPHAS.contains(&variant.alpha),
            };
            let outputs = match variant.outputs {
                OutputMask::ColorOnly | OutputMask::ColorNormal | OutputMask::ColorNormalMaterial => OUTPUTS.contains(&variant.outputs),
            };
            path && alpha && outputs
        }
        start();
        let mut places = std::collections::HashSet::new();
        for variant in fragments() {
            assert!(listed(variant), "{variant:?}");
            let ahead = fragment(variant);
            assert_eq!(ahead.clone().map(<[u32]>::to_vec), shader::compile_fragment_variant(variant), "{variant:?}");
            if let Ok(words) = ahead {
                assert!(places.insert(words.as_ptr()), "{variant:?} shares a place");
            }
            assert!(VERTICES.contains(&variant.vertex_variant()));
        }
        assert_eq!(fragments().count(), FRAGMENTS.len());
        for variant in VERTICES {
            assert_eq!(vertex(variant).map(<[u32]>::to_vec), shader::compile_vertex_variant(variant), "{variant:?}");
        }
    }
}
