//! The pipelines that the game's materials ask for, so that they can be made ahead of the pictures.
//!
//! `listed.txt` has a line for each: those that were seen drawn, and those that the materials in the game's files ask
//! for. `kiu/scripts/pipeline_list.py` writes it. What depends on the settings is not in it but follows from it.
//! A pipeline that is missing is made when a picture needs it, and only costs that picture its time.

use std::fmt::Debug;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

use kiu_engine::geometry::{BlendFactor, BlendOp, BlendState, CompareOp, CullMode, MaterialResource};
use kiu_engine::material::{Stencil, StencilOperation};

use crate::ahead::Attachments;
use crate::shader::{self, AlphaTestMode, ShaderPath};
use crate::{can_use_scene_unlit, PipelineKey, TargetPass};

const LIST: &str = include_str!("listed.txt");

const PASSES: [TargetPass; 5] = [TargetPass::Scene, TargetPass::Beside, TargetPass::Translucent, TargetPass::Surface, TargetPass::Filter];
const PATHS: [ShaderPath; 5] = [ShaderPath::Flat2D, ShaderPath::Flat2DSmooth, ShaderPath::SceneUnlit, ShaderPath::Full, ShaderPath::FullSmooth];
const ALPHAS: [AlphaTestMode; 3] = [AlphaTestMode::Opaque, AlphaTestMode::Discard, AlphaTestMode::AlphaToCoverage];
const CULLS: [CullMode; 3] = [CullMode::None, CullMode::Back, CullMode::Front];
const COMPARES: [CompareOp; 8] = [
    CompareOp::Never,
    CompareOp::Always,
    CompareOp::Equal,
    CompareOp::NotEqual,
    CompareOp::Less,
    CompareOp::LessEqual,
    CompareOp::Greater,
    CompareOp::GreaterEqual,
];
const STENCILS: [StencilOperation; 8] = [
    StencilOperation::Keep,
    StencilOperation::Zero,
    StencilOperation::Replace,
    StencilOperation::Increment,
    StencilOperation::Decrement,
    StencilOperation::Invert,
    StencilOperation::IncrementWrap,
    StencilOperation::DecrementWrap,
];
const EQUATIONS: [BlendOp; 5] = [BlendOp::Add, BlendOp::Subtract, BlendOp::ReverseSubtract, BlendOp::Min, BlendOp::Max];
const FACTORS: [BlendFactor; 15] = [
    BlendFactor::Zero,
    BlendFactor::One,
    BlendFactor::SrcColor,
    BlendFactor::OneMinusSrcColor,
    BlendFactor::DstColor,
    BlendFactor::OneMinusDstColor,
    BlendFactor::SrcAlpha,
    BlendFactor::OneMinusSrcAlpha,
    BlendFactor::DstAlpha,
    BlendFactor::OneMinusDstAlpha,
    BlendFactor::ConstantColor,
    BlendFactor::OneMinusConstantColor,
    BlendFactor::ConstantAlpha,
    BlendFactor::OneMinusConstantAlpha,
    BlendFactor::SrcAlphaSaturate,
];

/// for what is off or not there
const NONE: &str = "-";

fn write(key: &PipelineKey) -> String {
    let depth = key.depth_test.map_or(NONE.into(), |test| format!("{test:?}"));
    let stencil = key.stencil.map_or(NONE.into(), |stencil| {
        let Stencil { test, reference, compares, writes, operations: [fail, depth_fail, pass] } = stencil;
        format!("{test:?}:{reference}:{compares}:{writes}:{fail:?}:{depth_fail:?}:{pass:?}")
    });
    let colors: String = "rgba".chars().zip(key.color_write).map(|(name, writes)| if writes { name } else { '-' }).collect();
    let BlendState { enabled, color_op, src_color, dst_color, alpha_op, src_alpha, dst_alpha } = key.blend;
    let blend = if enabled { format!("{color_op:?}:{src_color:?}:{dst_color:?}:{alpha_op:?}:{src_alpha:?}:{dst_alpha:?}") } else { NONE.into() };
    let writes = if key.depth_write { "write" } else { NONE };
    format!("{:?} {:?} {:?} {:?} {depth} {writes} {stencil} {colors} {blend}", key.pass, key.path, key.alpha, key.cull)
}

fn named<T: Copy + Debug>(all: &[T], name: &str) -> Option<T> {
    all.iter().copied().find(|value| format!("{value:?}") == name)
}

/// `None` inside if it is off, and outside if it can't be read
fn optional<T>(text: &str, read: impl Fn(&str) -> Option<T>) -> Option<Option<T>> {
    if text == NONE { Some(None) } else { read(text).map(Some) }
}

fn read_stencil(text: &str) -> Option<Stencil> {
    let [test, reference, compares, writes, operations @ ..] = &*text.split(':').collect::<Vec<_>>() else { return None };
    let [fail, depth_fail, pass] = operations else { return None };
    Some(Stencil {
        test: named(&COMPARES, test)?,
        reference: reference.parse().ok()?,
        compares: compares.parse().ok()?,
        writes: writes.parse().ok()?,
        operations: [named(&STENCILS, fail)?, named(&STENCILS, depth_fail)?, named(&STENCILS, pass)?],
    })
}

fn read_blend(text: &str) -> Option<BlendState> {
    let [color_op, src_color, dst_color, alpha_op, src_alpha, dst_alpha] = &*text.split(':').collect::<Vec<_>>() else { return None };
    Some(BlendState {
        enabled: true,
        color_op: named(&EQUATIONS, color_op)?,
        src_color: named(&FACTORS, src_color)?,
        dst_color: named(&FACTORS, dst_color)?,
        alpha_op: named(&EQUATIONS, alpha_op)?,
        src_alpha: named(&FACTORS, src_alpha)?,
        dst_alpha: named(&FACTORS, dst_alpha)?,
    })
}

fn read(line: &str) -> Option<PipelineKey> {
    let [pass, path, alpha, cull, depth, writes, stencil, colors, blend] = &*line.split(' ').collect::<Vec<_>>() else { return None };
    let mut color_write = [false; 4];
    for ((write, name), found) in color_write.iter_mut().zip("rgba".chars()).zip(colors.chars()) {
        *write = found == name;
    }
    Some(PipelineKey {
        cull: named(&CULLS, cull)?,
        depth_test: optional(depth, |name| named(&COMPARES, name))?,
        depth_write: *writes == "write",
        stencil: optional(stencil, read_stencil)?,
        color_write,
        blend: optional(blend, read_blend)?.unwrap_or(BlendState::OPAQUE),
        pass: named(&PASSES, pass)?,
        path: named(&PATHS, path)?,
        alpha: named(&ALPHAS, alpha)?,
    })
}

/// A model that fades is drawn for its depth alone first.
fn depth_only(key: PipelineKey) -> Option<PipelineKey> {
    (key.depth_write && key.blend == BlendState::OPAQUE).then_some(PipelineKey { color_write: [false; 4], ..key })
}

/// All that can be drawn to `scene`, the likeliest first and each once. `splits` says that what is see-through is
/// drawn by itself even without effects, as upscaling does.
pub(crate) fn for_scene(scene: Attachments, splits: bool) -> Vec<PipelineKey> {
    let mut keys = Vec::new();
    for listed in LIST.lines().filter(|line| !line.starts_with('#')).filter_map(read) {
        if listed.pass != TargetPass::Scene {
            keys.push(listed);
            // words and art larger than the game's are smoothed
            if listed.path == ShaderPath::Flat2D {
                keys.push(PipelineKey { path: ShaderPath::Flat2DSmooth, ..listed });
            }
            continue;
        }
        let mut key = listed;
        if scene.samples == ash::vk::SampleCountFlags::TYPE_1 && key.alpha == AlphaTestMode::AlphaToCoverage {
            key.alpha = AlphaTestMode::Discard;
        }
        let is_late = key.blend.enabled || !key.depth_write || key.color_write != [true; 4];
        if !scene.normal {
            keys.push(key);
            keys.extend(depth_only(key));
            if splits && is_late {
                keys.push(PipelineKey { pass: TargetPass::Translucent, ..key });
            }
            continue;
        }
        // the flat shaders have no normal to give
        key.path = match key.path {
            ShaderPath::Flat2D => ShaderPath::Full,
            ShaderPath::Flat2DSmooth => ShaderPath::FullSmooth,
            path => path,
        };
        keys.push(key);
        keys.extend(depth_only(key));
        // What the effects must not shade is drawn after them, see `last_surface`.
        if is_late {
            keys.push(PipelineKey { pass: TargetPass::Translucent, ..key });
        }
        // See-through floors are drawn once more for the effects.
        if key.blend.enabled && !key.depth_write && key.depth_test.is_some() {
            keys.push(PipelineKey {
                depth_write: true,
                stencil: None,
                color_write: [false; 4],
                blend: BlendState::OPAQUE,
                pass: TargetPass::Surface,
                alpha: AlphaTestMode::Discard,
                ..key
            });
        }
    }
    let mut seen = std::collections::HashSet::new();
    keys.retain(|&key| seen.insert(key));
    keys
}

/// The lines for a mesh with this material in a scene, with light and without.
pub fn of_material(material: &MaterialResource) -> Vec<String> {
    let has_texture = material.texture_units.map(|unit| unit.is_some_and(|unit| unit.texture.is_some()));
    let is_simple = can_use_scene_unlit(Some(material), has_texture, false, false);
    let paths = [Some(ShaderPath::Full), is_simple.then_some(ShaderPath::SceneUnlit)];
    let key = |path| PipelineKey {
        cull: material.cull_mode,
        depth_test: material.depth_test,
        depth_write: material.depth_write,
        stencil: material.stencil,
        color_write: [true; 4],
        blend: material.blend,
        pass: TargetPass::Scene,
        path,
        // with one sample it follows from this
        alpha: shader::alpha_test_mode(Some(material), 2),
    };
    paths.into_iter().flatten().map(|path| write(&key(path))).collect()
}

/// Adds a pipeline that a picture used to the file that `KIU_PIPELINE_LIST` names, for the script that writes the list.
pub(crate) fn record(key: PipelineKey) {
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    let open = || {
        let path = std::env::var_os("KIU_PIPELINE_LIST")?;
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok().map(Mutex::new)
    };
    if let Some(Ok(mut file)) = FILE.get_or_init(open).as_ref().map(Mutex::lock) {
        // it is only for whoever makes the list
        let _ = file.write_all(format!("{}\n", write(&key)).as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash::vk::SampleCountFlags as Samples;
    use std::collections::HashSet;

    fn scene(samples: Samples, normal: bool, material: bool) -> Attachments {
        Attachments { samples, normal, material, depth_store: normal, hdr: false }
    }

    #[test]
    fn every_line_is_read_and_written_the_same() {
        let lines: Vec<_> = LIST.lines().filter(|line| !line.starts_with('#')).collect();
        assert!(lines.len() > 100, "{} lines", lines.len());
        for line in &lines {
            let key = read(line).unwrap_or_else(|| panic!("can't read {line}"));
            assert_eq!(write(&key), *line);
            assert!(matches!(key.pass, TargetPass::Scene | TargetPass::Beside | TargetPass::Filter), "{line} follows from another");
        }
        assert_eq!(lines.iter().collect::<HashSet<_>>().len(), lines.len());
    }

    #[test]
    fn the_settings_decide_which_are_made() {
        let has = |keys: &[PipelineKey], test: fn(&PipelineKey) -> bool| keys.iter().any(test);
        let is_after = |key: &PipelineKey| matches!(key.pass, TargetPass::Translucent | TargetPass::Surface);
        let is_flat = |key: &PipelineKey| key.pass == TargetPass::Scene && matches!(key.path, ShaderPath::Flat2D | ShaderPath::Flat2DSmooth);
        let is_smooth = |key: &PipelineKey| key.alpha == AlphaTestMode::AlphaToCoverage;

        let plain = for_scene(scene(Samples::TYPE_1, false, false), false);
        assert!(!has(&plain, is_after) && has(&plain, is_flat) && !has(&plain, is_smooth));
        let effects = for_scene(scene(Samples::TYPE_4, true, true), false);
        assert!(has(&effects, is_after) && !has(&effects, is_flat) && has(&effects, is_smooth));
        // upscaling draws what is see-through by itself
        let upscaled = for_scene(scene(Samples::TYPE_1, false, false), true);
        assert!(has(&upscaled, is_after) && has(&upscaled, is_flat));
        for keys in [plain, effects, upscaled] {
            assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len());
        }
    }
}
