//! Times the renderer's frames with an original scene, from outside. Needs no game data.
//!
//! `render_eye` prepares, submits, waits for the GPU and reads the picture back in one call, so
//! every time here has all of that in it unless it says otherwise.
//! docs/reconstruction/r5-frame-cost.md has the results.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use kiu_renderer::{RenderedFrame, UnlitRenderer};

mod memory;
mod scene;

use scene::{checksum, render, Failure, Stage, STAGES};

const SECOND: [u32; 2] = [320, 240];

struct Options {
    sizes: Vec<[u32; 2]>,
    warmup: usize,
    samples: usize,
    pictures: Option<std::path::PathBuf>,
}

fn options() -> Result<Options, Failure> {
    let mut options = Options {
        sizes: Vec::new(),
        warmup: 30,
        samples: 200,
        pictures: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(name) = args.next() {
        let value = args.next().ok_or(format!("{name} needs a value"))?;
        match name.as_str() {
            "--size" => {
                let (width, height) = value.split_once('x').ok_or("a size is like 400x240")?;
                options.sizes.push([width.parse()?, height.parse()?]);
            }
            "--warmup" => options.warmup = value.parse()?,
            "--samples" => options.samples = value.parse()?,
            "--pictures" => options.pictures = Some(value.into()),
            _ => return Err(format!("unknown option {name}").into()),
        }
    }
    if options.samples == 0 {
        return Err("no samples".into());
    }
    if options.sizes.is_empty() {
        options.sizes = vec![[400, 240], [800, 480], [1280, 720]];
    }
    Ok(options)
}

/// The engine's errors are not `Error`s.
fn describe(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

/// The nearest-rank percentile, in milliseconds.
fn percentile(times: &[f64], share: f64) -> f64 {
    let mut sorted = times.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (share * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn ms(times: &[Duration]) -> Vec<f64> {
    times
        .iter()
        .map(|time| time.as_secs_f64() * 1000.0)
        .collect()
}

fn row(name: &str, times: &[f64]) {
    let (p50, p95) = (percentile(times, 0.5), percentile(times, 0.95));
    println!("  {name:<44} p50 {p50:>7.3}  p95 {p95:>7.3} ms");
}

/// What each sample of `more` took beyond the one of the same round in `less`.
fn beyond(more: &[Duration], less: &[Duration]) -> Vec<f64> {
    let (more, less) = (ms(more), ms(less));
    more.iter().zip(less).map(|(a, b)| a - b).collect()
}

fn same(what: &str, frame: &RenderedFrame, want: u64) -> Result<(), Failure> {
    let got = checksum(frame);
    if got != want {
        return Err(format!("{what}: picture {got:016X}, not {want:016X}").into());
    }
    Ok(())
}

/// The checksum that each stage's picture must have, once its contents are checked.
fn references(size: [u32; 2], options: &Options) -> Result<BTreeMap<Stage, u64>, Failure> {
    let mut renderer = UnlitRenderer::new(size[0], size[1])?;
    let mut store = scene::store();
    let mut sums = BTreeMap::new();
    let mut before: Option<RenderedFrame> = None;
    for stage in STAGES {
        let snapshot = scene::snapshot(&store, stage, size).map_err(describe)?;
        let frame = render(&mut renderer, &mut store, &snapshot)?;
        scene::check(stage, &frame, before.as_ref())?;
        // a stage without its work must not pass
        if let Some(before) = &before {
            if scene::check(stage, before, Some(before)).is_ok() {
                return Err(format!("{stage:?} passes without its work").into());
            }
        }
        if let Some(folder) = &options.pictures {
            std::fs::create_dir_all(folder)?;
            frame.write_ppm(&folder.join(format!("{stage:?}-{}x{}.ppm", size[0], size[1])))?;
        }
        if sums.values().any(|&sum| sum == checksum(&frame)) {
            return Err(format!("{stage:?} changed nothing").into());
        }
        sums.insert(stage, checksum(&frame));
        before = Some(frame);
    }
    Ok(sums)
}

fn stages(size: [u32; 2], sums: &BTreeMap<Stage, u64>, options: &Options) -> Result<(), Failure> {
    let mut renderer = UnlitRenderer::new(size[0], size[1])?;
    let mut store = scene::store();
    let mut times = vec![Vec::new(); STAGES.len()];
    let mut building = Vec::new();
    for round in 0..options.warmup + options.samples {
        for turn in 0..STAGES.len() {
            // another one is first each round, so that none always follows the same
            let at = (round + turn) % STAGES.len();
            let begun = Instant::now();
            let snapshot = scene::snapshot(&store, STAGES[at], size).map_err(describe)?;
            let built = begun.elapsed();
            let begun = Instant::now();
            let frame = render(&mut renderer, &mut store, &snapshot)?;
            let taken = begun.elapsed();
            same(&format!("{:?}", STAGES[at]), &frame, sums[&STAGES[at]])?;
            if round >= options.warmup {
                times[at].push(taken);
                if STAGES[at] == Stage::Overlay {
                    building.push(built);
                }
            }
        }
    }
    println!(" whole frames: prepare, submit, wait and read back");
    let names = [
        "cleared picture",
        "+ geometry (41 draws)",
        "+ transparent (4 draws)",
        "+ postprocessing (4 passes)",
        "+ overlay (7 batches), the full frame",
    ];
    for (name, times) in names.iter().zip(&times) {
        row(name, &ms(times));
    }
    println!(" what each group adds, from frames of the same round");
    let groups = ["geometry", "transparent", "postprocessing", "overlay"];
    for (at, name) in groups.into_iter().enumerate() {
        row(name, &beyond(&times[at + 1], &times[at]));
    }
    println!(" not in the above");
    row("building the full frame's snapshot", &ms(&building));
    Ok(())
}

fn two_surfaces(size: [u32; 2], want: u64, options: &Options) -> Result<(), Failure> {
    let open = |[width, height]: [u32; 2]| UnlitRenderer::new(width, height);
    let mut store = scene::store();
    let primary = scene::snapshot(&store, Stage::Overlay, size).map_err(describe)?;
    let second = scene::second_snapshot().map_err(describe)?;
    let (mut first_renderer, mut second_renderer) = (open(size)?, open(SECOND)?);
    // the store's fences belong to one renderer
    let mut second_store = scene::store();
    let mut shared = open(size)?;
    let mut shared_store = scene::store();

    let frame = render(&mut second_renderer, &mut second_store, &second)?;
    scene::check_second(&frame)?;
    let second_want = checksum(&frame);

    let (mut alone, mut both, mut extra, mut resized) = (vec![], vec![], vec![], vec![]);
    for round in 0..options.warmup + options.samples {
        let counts = round >= options.warmup;
        for turn in 0..3 {
            let begun = Instant::now();
            match (round + turn) % 3 {
                0 => {
                    let frame = render(&mut first_renderer, &mut store, &primary)?;
                    let taken = begun.elapsed();
                    same("the primary alone", &frame, want)?;
                    counts.then(|| alone.push(taken));
                }
                1 => {
                    let frame = render(&mut first_renderer, &mut store, &primary)?;
                    let halfway = begun.elapsed();
                    let other = render(&mut second_renderer, &mut second_store, &second)?;
                    let taken = begun.elapsed();
                    same("the primary", &frame, want)?;
                    same("the second", &other, second_want)?;
                    counts.then(|| both.push(taken));
                    counts.then(|| extra.push(taken - halfway));
                }
                _ => {
                    shared.resize(size[0], size[1])?;
                    let frame = render(&mut shared, &mut shared_store, &primary)?;
                    shared.resize(SECOND[0], SECOND[1])?;
                    let other = render(&mut shared, &mut shared_store, &second)?;
                    let taken = begun.elapsed();
                    same("the resized primary", &frame, want)?;
                    same("the resized second", &other, second_want)?;
                    counts.then(|| resized.push(taken));
                }
            }
        }
    }
    println!(
        " two surfaces, the second {}x{}, one after the other",
        SECOND[0], SECOND[1]
    );
    row("the primary alone", &ms(&alone));
    row("both, a renderer each", &ms(&both));
    row("  of which the second", &ms(&extra));
    row("both, one renderer resized twice a frame", &ms(&resized));
    Ok(())
}

/// Goes through the sizes again and again with one renderer, with several frames at each.
fn resizes(sizes: &[[u32; 2]], sums: &[BTreeMap<Stage, u64>]) -> Result<(), Failure> {
    const CYCLES: usize = 20;
    const FRAMES: usize = 5;
    let mut renderer = UnlitRenderer::new(sizes[0][0], sizes[0][1])?;
    let mut store = scene::store();
    println!("resizing through {sizes:?} {CYCLES} times, {FRAMES} frames at each");
    let mut times = vec![[vec![], vec![], vec![]]; sizes.len()];
    let mut held = None;
    for cycle in 0..=CYCLES {
        for (at, &size) in sizes.iter().enumerate() {
            let snapshot = scene::snapshot(&store, Stage::Overlay, size).map_err(describe)?;
            let begun = Instant::now();
            renderer.resize(size[0], size[1])?;
            let resize = begun.elapsed();
            for number in 0..FRAMES {
                let begun = Instant::now();
                let frame = render(&mut renderer, &mut store, &snapshot)?;
                let taken = begun.elapsed();
                same("after a resize", &frame, sums[at][&Stage::Overlay])?;
                // the first cycle uploads and makes pipelines
                if cycle > 0 {
                    times[at][if number == 0 { 1 } else { 2 }].push(taken);
                }
            }
            if cycle > 0 && sizes.len() > 1 {
                times[at][0].push(resize);
            }
        }
        let now = (
            renderer.pipeline_count(),
            renderer.sampler_count(),
            renderer.descriptor_set_count(),
        );
        if held.is_some_and(|held| cycle > 1 && held != now) {
            return Err(format!("resizing holds on to more: {held:?}, then {now:?}").into());
        }
        held = Some(now);
    }
    for (size, [resize, first, later]) in sizes.iter().zip(&times) {
        println!(" to {}x{}", size[0], size[1]);
        if !resize.is_empty() {
            row("resize", &ms(resize));
        }
        row("the first full frame", &ms(first));
        row("later full frames", &ms(later));
    }
    Ok(())
}

fn main() -> Result<(), Failure> {
    let options = options()?;
    let renderer = UnlitRenderer::new(8, 8)?;
    let device = renderer.device_name().to_owned();
    drop(renderer);
    let build = if cfg!(debug_assertions) {
        "with"
    } else {
        "without"
    };
    println!(
        "{device}; {} warmup and {} measured rounds; built {build} debug assertions",
        options.warmup, options.samples
    );
    let mut sums = Vec::new();
    for &size in &options.sizes {
        println!("\n{}x{}", size[0], size[1]);
        let wanted = references(size, &options)?;
        println!(" full frame checksum {:016X}", wanted[&Stage::Overlay]);
        stages(size, &wanted, &options)?;
        two_surfaces(size, wanted[&Stage::Overlay], &options)?;
        sums.push(wanted);
    }
    println!();
    resizes(&options.sizes, &sums)?;
    println!("\nreading a cleared picture back through each kind of memory");
    for &size in &options.sizes {
        println!(" {}x{}, {} KiB", size[0], size[1], size[0] * size[1] / 256);
        for kind in memory::measure(&device, size, options.warmup, options.samples)? {
            let mark = if kind.is_renderers {
                ", as the renderer"
            } else {
                ""
            };
            let (names, count) = (memory::names(kind.flags), kind.read.len());
            println!("  type {}: {names}{mark}; {count} samples", kind.index);
            row("  submit, clear, copy and wait", &ms(&kind.gpu));
            row("  copy to a vector", &ms(&kind.read));
        }
    }
    println!("\nevery picture was the expected one");
    Ok(())
}
