//! Lists what the native renderer is given to draw flat: what each batch shows, how its picture is read and at how many
//! of its texels a pixel of the console. docs/reconstruction/ui-rendering.md explains the kinds.

use kiu_engine::identity::Eye;
use kiu_engine::overlay::OverlayBatch;
use kiu_engine::scene::{ResourceStore, SceneSnapshot};
use kiu_engine::ui::Content;
use kiu_live::live;
use kiu_live::owners::Owners;
use zakuro_core::services::hid::InputState;
use zakuro_core::System;

/// Runs for so many refreshes and prints the batches of each picture that differ from those of the one before.
/// `place` is x,y in pixels of the console, and leaves only the batches that are there, or `-` for all.
pub fn list(system: &mut System, probe: &mut Owners, input: InputState, frames: u32, frame: &mut u64, place: &str) -> Result<(), String> {
    let place = place.split_once(',').and_then(|(x, y)| Some([x.parse().ok()?, y.parse().ok()?]));
    live::begin(system, probe)?;
    let mut before = [Vec::new(), Vec::new()];
    for _ in 0..frames {
        let top = live::refresh(system, probe, input.clone(), frame)?;
        let live = live::live(probe).ok_or("no live feed")?;
        let below = live.take_below();
        for ((name, made), before) in [("top", top), ("bottom", below)].into_iter().zip(&mut before) {
            match made {
                Some(Ok(snapshot)) => {
                    let lines = lines(&snapshot, &live.feed.store, place);
                    if lines != *before {
                        println!("{name} picture at {frame}: {} batches", lines.len());
                        lines.iter().for_each(|line| println!("  {line}"));
                        *before = lines;
                    }
                }
                Some(Err(error)) => println!("{name} picture at {frame} is left out: {error}"),
                None => {}
            }
        }
    }
    Ok(())
}

fn lines(snapshot: &SceneSnapshot, store: &ResourceStore, place: Option<[f32; 2]>) -> Vec<String> {
    let batches = snapshot.eye_view(Eye::Left).into_iter().flat_map(|view| &view.overlays);
    let is_there = |batch: &&OverlayBatch| place.is_none_or(|place| batch.quads.iter().any(|quad| holds(quad.corners, place)));
    batches.filter(is_there).map(|batch| line(batch, store)).collect()
}

fn holds(corners: [[f32; 2]; 4], place: [f32; 2]) -> bool {
    let [left, top, right, bottom] = kiu_engine::ui::bounds(corners);
    (left..right).contains(&place[0]) && (top..bottom).contains(&place[1])
}

fn line(batch: &OverlayBatch, store: &ResourceStore) -> String {
    let kind = batch.kind();
    let texture = batch.texture.and_then(|key| store.texture(key));
    let picture = match (batch.texture, texture) {
        (Some(key), Some(texture)) => format!("{:016X} {}x{} levels={}", key.0, texture.width(), texture.height(), texture.mip_levels().len()),
        (Some(key), None) => format!("{:016X} is lost", key.0),
        _ => "no picture".into(),
    };
    let made = match &batch.content {
        Content::Composed(made) => format!(" composed={} of {} draws", made.id, made.steps.len()),
        _ => String::new(),
    };
    let first = batch.quads.first().map_or(String::new(), |quad| {
        let [left, top, right, bottom] = kiu_engine::ui::bounds(quad.corners);
        let [u, v, end_u, end_v] = kiu_engine::ui::bounds(quad.uvs);
        let density = texture.map_or(String::new(), |texture| {
            let texels = [(end_u - u) * texture.width() as f32, (end_v - v) * texture.height() as f32];
            // either way round
            format!(" texels={:.0}x{:.0} for {:.0}x{:.0}", texels[0], texels[1], right - left, bottom - top)
        });
        format!(" at [{left:.1},{top:.1},{right:.1},{bottom:.1}]{density} color={:?}", quad.colors[0])
    });
    let filter = batch.material.texture_units[0].map_or(String::new(), |unit| {
        let word = |linear| if linear { "linear" } else { "nearest" };
        format!(" filter={}/{}", word(unit.filter.linear_magnify), word(unit.filter.linear_minify))
    });
    format!("{:?} ({:?}) after={:?} {picture}{made}{filter} quads={}{first}", kind.value, kind.origin, batch.after, batch.quads.len())
}
