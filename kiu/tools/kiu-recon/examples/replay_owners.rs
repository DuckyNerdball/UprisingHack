//! Replay one short Chapter 1 owners trace after check_draw_owners.py.
//! Validate per-tick stereo identity without trusting guest lifetime counters.
use kiu_engine::{identity::*, Battle};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader},
};

#[derive(Deserialize)]
struct Mesh {
    recorded: u64,
    eye: String,
    model: String,
    asset: String,
    shape: u32,
    submesh: u32,
    pass: u32,
    generation: u32,
    world: [f32; 12],
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let battle = match args.next().as_deref() {
        Some("air") => Battle::Air,
        Some("land") => Battle::Land,
        _ => return Err("usage: replay_owners air|land LOG".into()),
    };
    let mut tracker = SceneTracker::new(battle);
    let mut parts = HashMap::new();
    let mut pairs = HashMap::new();
    let mut ticks = 0;
    for line in BufReader::new(File::open(args.next().ok_or("missing log")?)?).lines() {
        let line = line?;
        let Some(json) = line.strip_prefix("owner ") else {
            continue;
        };
        let event: serde_json::Value = serde_json::from_str(json)?;
        if event["event"] != "draw" || event["kind"] != "mesh" || event["geometry_shader"] != false
        {
            continue;
        }
        let draw: Mesh = serde_json::from_value(event)?;
        if tracker.active_tick() != Some(draw.recorded) {
            if tracker
                .active_tick()
                .is_some_and(|t| t.checked_add(1) != Some(draw.recorded))
            {
                return Err("nonconsecutive recording ticks".into());
            }
            tracker.begin_tick(draw.recorded);
            ticks += 1;
        }
        let (eye, bit) = match draw.eye.as_str() {
            "left" => (Eye::Left, 1u8),
            "right" => (Eye::Right, 2),
            _ => return Err("unknown Eye".into()),
        };
        // The keys below are scoped to this capture. Constructor counts can
        // distinguish observations, but do not establish continuous coverage.
        let slot = ObjectSlot(
            u64::from(u32::from_str_radix(&draw.model, 16)?) | (u64::from(draw.generation) << 32),
        );
        let asset = AssetKey(u64::from_str_radix(&draw.asset, 16)?);
        let next = MeshPart(parts.len().try_into()?);
        let part = *parts
            .entry((asset, draw.shape, draw.submesh))
            .or_insert(next);
        let result = tracker.submit(DrawSubmission {
            eye,
            asset,
            part,
            transform: draw.world,
            match_evidence: MatchEvidence::Identified {
                slot,
                lifetime: LifetimeProof::Unverified,
            },
        });
        let SubmissionResolution::Resolved {
            key,
            ephemeral: true,
            motion: MotionHistory::Suppressed(_),
            ..
        } = result
        else {
            return Err(format!("unexpected resolution {result:?}").into());
        };
        let pair = pairs
            .entry((draw.recorded, slot, asset, part, draw.pass))
            .or_insert((key, 0u8));
        if pair.0 != key || pair.1 & bit != 0 {
            return Err("duplicate Eye or inconsistent mesh identity".into());
        }
        pair.1 |= bit;
    }
    if ticks < 2 || pairs.values().any(|(_, mask)| *mask != 3) {
        return Err("incomplete stereo trace".into());
    }
    println!(
        "{ticks} ticks, {} stereo mesh pairs, unverified history suppressed",
        pairs.len()
    );
    Ok(())
}
