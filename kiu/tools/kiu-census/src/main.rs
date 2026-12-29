//! Counts what the game's own files ask of the native renderer.
//!
//! `kiu-census ROM.cci [--csv FILE] [--states FILE] [--surfaces FILE] [--pipelines FILE]` opens every archive under `us/`, reads each material, mesh, texture and shader
//! program, and runs the renderer's decoder over the materials. Nothing of the game is written, only names and counts.
//!
//! The layouts are in kiu/analysis/FINDINGS.md, "Chapter 1 meshes and materials". A pointer in a file counts from its
//! own address, as it does in memory.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::process::ExitCode;

use kiu_engine::geometry::{MaterialKey, TextureKey};
use kiu_engine::material::{Coordinates, Mapping, Material, Operation, Output, Source};
use kiu_engine::mesh::Usage;
use zakuro_fs::menu::{darc_read, lz11_decompress};
use zakuro_fs::romfs::DirEntry;
use zakuro_fs::{RomFs, Title};

/// Where something was found: the first few files of it, and how often.
#[derive(Default)]
struct Seen {
    count: usize,
    files: BTreeSet<String>,
}

/// What was found, by kind and then by name.
#[derive(Default)]
struct Census {
    found: BTreeMap<&'static str, BTreeMap<String, Seen>>,
    /// textures by name that are cube maps, and the materials' uses to check against them
    cubes: BTreeSet<String>,
    uses: Vec<(String, u32, String)>,
    /// every material's registers, for comparing with a recorded run
    states: BTreeSet<String>,
    /// the native renderer's pipelines for the materials, and how many use each
    pipelines: BTreeMap<String, usize>,
    /// every mesh with what its model, itself and its material say of it, for studying surfaces
    surfaces: Vec<String>,
}

impl Census {
    fn add(&mut self, kind: &'static str, name: impl Into<String>, file: &str) {
        let seen = self.found.entry(kind).or_default().entry(name.into()).or_default();
        seen.count += 1;
        if !seen.files.contains(file) {
            seen.files.insert(file.to_owned());
        }
    }
}

struct Blob<'a>(&'a [u8]);

impl Blob<'_> {
    fn word(&self, at: usize) -> u32 {
        self.0.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn relative(&self, at: usize) -> Option<usize> {
        let offset = self.word(at) as i32;
        let to = at.checked_add_signed(offset as isize)?;
        (offset != 0 && to < self.0.len()).then_some(to)
    }

    fn text(&self, at: usize) -> String {
        let bytes = self.0.get(at..).unwrap_or_default();
        bytes.iter().take(80).take_while(|b| **b != 0).map(|&b| char::from(b)).collect()
    }

    /// The structs with this magic. Their type is the word before it.
    fn structs(&self, magic: &[u8; 4]) -> Vec<usize> {
        (4..self.0.len().saturating_sub(4)).step_by(4).filter(|&at| &self.0[at..at + 4] == magic).map(|at| at - 4).collect()
    }
}

#[derive(Default)]
struct Registers(BTreeMap<usize, u32>);

impl Registers {
    fn set(&mut self, register: usize, value: u32, bytes: u32) {
        let mask = (0..4).filter(|byte| bytes >> byte & 1 != 0).fold(0, |mask, byte| mask | 0xFF << (byte * 8));
        let slot = self.0.entry(register).or_default();
        *slot = *slot & !mask | value & mask;
    }

    /// A list of the PICA200's commands: a value, a header, and maybe more values.
    fn commands(&mut self, blob: &Blob, start: usize, size: usize) {
        let mut at = start;
        while at + 8 <= start + size {
            let (value, header) = (blob.word(at), blob.word(at + 4));
            let (mut register, bytes, extra) = ((header & 0xFFFF) as usize, header >> 16 & 15, (header >> 20 & 0xFF) as usize);
            self.set(register, value, bytes);
            for i in 0..extra {
                register += usize::from(header >> 31 != 0);
                self.set(register, blob.word(at + 8 + i * 4), bytes);
            }
            at += (8 + extra * 4).next_multiple_of(8);
        }
    }

    fn get(&self, register: usize) -> u32 {
        self.0.get(&register).copied().unwrap_or(0)
    }
}

/// The same as `expected` in kiu-live's resources.rs, which reads a material in memory.
fn registers(blob: &Blob, at: usize) -> Option<Registers> {
    let light = blob.relative(at + 0x288)?;
    let mut found = Registers::default();
    found.commands(blob, at + 0x110, 8);
    let mut units = 0;
    for unit in 0..3 {
        if let Some(mapper) = blob.relative(at + 0x274 + unit * 4) {
            units |= 1 << unit;
            found.commands(blob, mapper + 0x10, blob.word(mapper + 0x48).min(0x100) as usize);
        }
    }
    for stage in 0..6 {
        found.commands(blob, light + 0x30 + stage * 0x1C, 24);
    }
    found.commands(blob, light + 0xDC, 24);
    found.commands(blob, light + 0xD4, 8);
    found.commands(blob, at + 0x11C, 16);
    found.commands(blob, at + 0x140, 24);
    found.commands(blob, at + 0x158, 16);
    let uses = [0, 0x2000, 0x2100, 0x2200][blob.word(at + 0x1C) as usize & 3];
    found.set(0x080, units | 0x1_0000 | uses | 0x1000, 0b1111);
    found.set(0x107, 0xF00 | (blob.word(at + 0x118) >> 1 & 1) << 12, 0b0010);
    Some(found)
}

const FORMATS: [&str; 14] = ["RGBA8", "RGB8", "RGB5A1", "RGB565", "RGBA4", "LA8", "HILO8", "L8", "A8", "LA4", "L4", "A4", "ETC1", "ETC1A4"];

fn material(census: &mut Census, blob: &Blob, at: usize, file: &str) {
    let name = blob.relative(at + 0xC).map_or("?".into(), |name| blob.text(name));
    let place = format!("{file} {name}");
    census.add("materials", "all", file);
    let made = registers(blob, at);
    let Some(found) = made else { return census.add("refused", "a material without its fragment settings", &place) };
    let light = blob.relative(at + 0x288).unwrap_or(at);
    let flags = blob.word(at + 0x18);
    census.add("material flags", format!("{flags:02X}"), file);
    let state: Vec<_> = found.0.iter().map(|(register, value)| format!("{register:03X}={value:X}")).collect();
    census.states.insert(format!("{name}\t{flags:X}\t{}", state.join(" ")));
    // a shader by name, or in the file itself
    let shader = blob.relative(at + 0x284).map_or("none".into(), |shader| {
        let names = [0xC, 0x18].map(|offset| blob.relative(shader + offset).map_or(String::new(), |name| blob.text(name)));
        format!("{:08X} {} {}", blob.word(shader), names[0], names[1])
    });
    census.add("vertex shader", format!("{shader} program {}", blob.word(at + 0x28C)), file);

    let made = match Material::decode(|register| found.get(register)) {
        Ok(made) => made,
        Err(error) => return census.add("refused", format!("register {:03X} holds {:X}", error.register, error.value), &place),
    };
    let sets = blob.word(at + 0x168).min(3) as usize;
    let mapping = |set: usize| if set < sets { blob.word(at + 0x16C + set * 0x58 + 4) } else { 0 };
    for set in 0..sets {
        census.add("texture coordinates", format!("mapping {}", mapping(set)), file);
        if Mapping::from_number(mapping(set)).is_none() {
            census.add("refused", format!("texture mapping {}", mapping(set)), &place);
        }
        if blob.word(at + 0x16C + set * 0x58) > 2 {
            census.add("refused", format!("texture coordinate set {}", blob.word(at + 0x16C + set * 0x58)), &place);
        }
    }

    let coordinates: Vec<_> = (0..sets)
        .map(|set| Coordinates {
            source: [Usage::Uv0, Usage::Uv1, Usage::Uv2][blob.word(at + 0x16C + set * 0x58).min(2) as usize],
            mapping: Mapping::from_number(mapping(set)).unwrap_or(Mapping::Uv),
            // where it scrolls to is no part of a pipeline
            matrix: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        })
        .collect();
    if let Ok(material) = made.resource(MaterialKey(0), [1.0; 4], &coordinates, |_| Some(TextureKey(0))) {
        for line in kiu_renderer::listed::of_material(&material) {
            *census.pipelines.entry(line).or_default() += 1;
        }
    }

    let used = |wanted: Source| {
        made.stages.iter().any(|stage| {
            let passes = |c: &kiu_engine::material::Combine| c.operation == Operation::Replace && c.sources[0] == Source::Previous && c.scale == 1;
            [&stage.color, &stage.alpha].into_iter().any(|part| !passes(part) && part.used().any(|(source, _)| source == wanted))
        })
    };
    for (unit, texture) in made.textures.iter().enumerate() {
        let Some(texture) = texture else { continue };
        let reads = used([Source::Texture0, Source::Texture1, Source::Texture2][unit]);
        census.add("texture units", format!("unit {unit} kind {} {}", texture.kind, if reads { "read" } else { "not read by the combiners" }), file);
        // the files leave the unit's kind empty, and the game fills it in from the texture
        let set = if unit == 2 && made.unit2_uses_uv1 { 1 } else { unit };
        let name = blob.relative(at + 0x274 + unit * 4).and_then(|mapper| blob.relative(mapper + 8)).and_then(|texture| {
            blob.relative(texture + if blob.word(texture) == 0x2000_0004 { 0x18 } else { 0xC })
        });
        if let (Some(name), true) = (name, reads) {
            census.uses.push((blob.text(name), mapping(set), format!("{unit} {place}")));
        }
    }
    if blob.relative(at + 0x280).is_some() || used(Source::Texture3) {
        census.add("drawn wrong", format!("procedural texture, {}", if used(Source::Texture3) { "read" } else { "not read" }), &place);
    }
    if let Some(stencil) = made.stencil {
        census.add("output", format!("stencil {:?} {:?}", stencil.test, stencil.operations), file);
    }
    match made.output {
        // 3 copies the color
        Output::Logic(3) => census.add("output", "copy", file),
        Output::Logic(operation) => census.add("drawn wrong", format!("logic operation {operation} drawn as a copy"), &place),
        Output::Blend { color, alpha, .. } => census.add("output", format!("{:?} {:?} {:?}, alpha {:?} {:?} {:?}", color.equation, color.source, color.target, alpha.equation, alpha.source, alpha.target), file),
    }
    if flags & 1 != 0 {
        lighting(census, blob, light + 0x10, file, &place, used(Source::LightPrimary) || used(Source::LightSecondary));
    }
    if flags & 1 == 0 && (used(Source::LightPrimary) || used(Source::LightSecondary)) {
        census.add("worth a look", "reads the lights with lighting off", &place);
    }
}

/// Settings as `lighting` in kiu-live packs them, against what `Light::decode` takes.
fn lighting(census: &mut Census, blob: &Blob, at: usize, file: &str, place: &str, read: bool) {
    let [flags, layer, fresnel, texture, mode, _] = [0, 4, 8, 12, 16, 20].map(|offset| blob.word(at + offset));
    let (layer, fresnel, texture, mode) = (layer & 0xFF, fresnel & 0xFF, texture & 0xFF, mode & 0xFF);
    let read = if read { "" } else { ", not read by the combiners" };
    census.add("lighting", format!("layer {layer} fresnel {fresnel} bump {mode} flags {flags:02X}{read}"), file);
    let mut refuse = |what: String| census.add("refused", format!("lighting: {what}{read}"), place);
    if !matches!(layer, 0 | 1 | 2 | 3 | 5) {
        refuse(format!("table layout {layer}"));
    }
    // red, green, blue, the two distributions and Fresnel, each with what it is read by
    let tables = blob.relative(at + 24);
    for i in 0..6 {
        let on = if i == 5 { fresnel != 0 } else { flags & [32, 32, 32, 2, 4][i] != 0 };
        let input = tables.and_then(|tables| blob.relative(tables + i * 4)).map_or(0, |table| blob.word(table));
        if on && input > 5 {
            refuse(format!("table {i} read by {input}"));
        }
    }
    if mode > 2 {
        refuse(format!("bump mode {mode}"));
    }
    if mode == 1 && texture > 2 {
        refuse(format!("bump map in unit {texture}"));
    }
}

fn shape(census: &mut Census, blob: &Blob, at: usize, file: &str) {
    match blob.word(at) {
        0x1000_0001 => {}
        kind @ 0x1000_0002 => return census.add("shapes", format!("{kind:08X} particles"), file),
        0x0100_0000 | 0x0200_0000 => return,
        kind => return census.add("shapes", format!("{kind:08X}"), file),
    }
    census.add("shapes", "10000001 mesh", file);
    let list = |count: usize, list: usize| {
        let (count, list) = (blob.word(at + count).min(4096) as usize, blob.relative(at + list));
        (0..count).filter_map(move |i| blob.relative(list? + i * 4))
    };
    for buffer in list(0x38, 0x3C) {
        let kind = blob.word(buffer);
        if kind != 0x4000_0002 && kind != 0x8000_0000 {
            census.add("refused", format!("vertex buffer {kind:08X}"), file);
            continue;
        }
        if kind == 0x4000_0002 {
            let Some(attributes) = blob.relative(buffer + 0x2C) else { continue };
            for i in 0..blob.word(buffer + 0x28).min(16) as usize {
                let Some(attribute) = blob.relative(attributes + i * 4) else { continue };
                let (usage, component) = (blob.word(attribute + 4), blob.word(attribute + 0x24));
                census.add("vertex attributes", format!("usage {usage} type {component:04X} count {}", blob.word(attribute + 0x28)), file);
                if usage > 8 || !matches!(component, 0x1400..=0x1402 | 0x1406) {
                    census.add("refused", format!("vertex attribute {usage} of type {component:04X}"), file);
                }
            }
        }
    }
    for submesh in list(0x2C, 0x30) {
        census.add("skinning", format!("mode {}", blob.word(submesh + 8)), file);
        let Some(primitives) = blob.relative(submesh + 0x10) else { continue };
        for i in 0..blob.word(submesh + 0xC).min(64) as usize {
            let Some(primitive) = blob.relative(primitives + i * 4) else { continue };
            let Some(streams) = blob.relative(primitive + 4) else { continue };
            for i in 0..blob.word(primitive).min(64) as usize {
                let Some(stream) = blob.relative(streams + i * 4) else { continue };
                let mode = blob.word(stream + 4) & 0xFF;
                census.add("triangles", format!("type {:04X} mode {mode}", blob.word(stream)), file);
            }
        }
    }
}

/// Every program in a DVLB: its kind, where it starts and how many instructions the binary has.
fn programs(census: &mut Census, blob: &Blob, at: usize, file: &str) {
    let count = blob.word(at + 4) as usize;
    if count == 0 || count > 64 {
        return;
    }
    let code = at + 8 + count * 4;
    let words = blob.word(code + 0xC);
    for i in 0..count {
        let program = at + blob.word(at + 8 + i * 4) as usize;
        if blob.word(program) != u32::from_le_bytes(*b"DVLE") {
            continue;
        }
        let kind = if blob.word(program + 4) >> 16 & 0xFF == 0 { "vertex" } else { "geometry" };
        census.add("shader programs", format!("{kind:8} starts {:4} of {words:4} words, {count} in binary, program {i}", blob.word(program + 8)), &format!("{file}+{at:X}"));
    }
}

/// The names and numbers someone attached to a model, a mesh or a material, from its list at +0x10.
fn notes(blob: &Blob, at: usize) -> String {
    let count = blob.word(at + 0x10).min(64) as usize;
    let Some(dict) = blob.relative(at + 0x14) else { return String::new() };
    let names = (1..=count).filter_map(|i| blob.relative(dict + 0xC + i * 16 + 8).map(|name| blob.text(name)));
    names.collect::<Vec<_>>().join(";")
}

const SURFACE_COLUMNS: &str = "file\tkind\tmodel\tflags\tcull\tlayer\tnotes\tanimations\tmesh\tvisible\tpriority\tnode\tskinning\tcolors\tnormals\tsize\tcenter\tvertices\tmaterial\tmaterial_notes\tmaterial_flags\ttranslucency\tface\tdepth\talpha_test\toutput\tmappings\ttextures\temission\tambient\tdiffuse\tspecular\tlight\tlight_config";

fn surfaces(census: &mut Census, blob: &Blob, at: usize, file: &str) {
    let name = |at: usize| blob.relative(at + 0xC).map_or("?".into(), |name| blob.text(name));
    let float = |at: usize| f32::from_bits(blob.word(at));
    let color = |at: usize| [0, 4, 8, 12].map(|i| format!("{:.2}", float(at + i))).join(",");
    // a dictionary has 16 bytes for each entry after a root's, and the entry's data last
    let entry = |list: usize, i: u32| blob.relative(list + 0xC + (i as usize + 1) * 16 + 12);
    let animations = blob.relative(at + 0x2C).map(|list| {
        let count = blob.word(at + 0x28).min(16) as usize;
        (1..=count).filter_map(|i| blob.relative(list + 0xC + i * 16 + 8)).map(|name| blob.text(name)).collect::<Vec<_>>().join(";")
    });
    let Some(meshes) = blob.relative(at + 0xB8) else { return };
    for i in 0..blob.word(at + 0xB4).min(4096) as usize {
        let Some(mesh) = blob.relative(meshes + i * 4) else { continue };
        let shape = blob.relative(at + 0xC8).and_then(|shapes| blob.relative(shapes + blob.word(mesh + 0x18) as usize * 4));
        let material = blob.relative(at + 0xC0).and_then(|list| entry(list, blob.word(mesh + 0x1C)));
        let state = blob.word(mesh + 0x24);
        let mut skinning = BTreeSet::new();
        let (mut colors, mut normals, mut size, mut center, mut vertices) = ("none".to_string(), false, String::new(), String::new(), 0);
        if let Some(shape) = shape {
            for j in 0..blob.word(shape + 0x2C).min(256) as usize {
                let submesh = blob.relative(shape + 0x30).and_then(|list| blob.relative(list + j * 4));
                skinning.extend(submesh.map(|submesh| blob.word(submesh + 8)));
            }
            for j in 0..blob.word(shape + 0x38).min(64) as usize {
                let Some(buffer) = blob.relative(shape + 0x3C).and_then(|list| blob.relative(list + j * 4)) else { continue };
                if blob.word(buffer) == 0x8000_0000 {
                    if blob.word(buffer + 4) == 3 {
                        colors = "constant".into();
                    }
                    continue;
                }
                let stride = blob.word(buffer + 0x24).max(1);
                for k in 0..blob.word(buffer + 0x28).min(16) as usize {
                    let Some(attribute) = blob.relative(buffer + 0x2C).and_then(|list| blob.relative(list + k * 4)) else { continue };
                    let usage = blob.word(attribute + 4);
                    normals |= usage == 1;
                    if usage == 3 {
                        colors = "vertices".into();
                    }
                    if usage != 0 {
                        continue;
                    }
                    vertices = blob.word(buffer + 0x14) / stride;
                    let Some(data) = blob.relative(buffer + 0x18) else { continue };
                    let (kind, scale, offset) = (blob.word(attribute + 0x24), float(attribute + 0x2C), blob.word(attribute + 0x30));
                    let (mut least, mut most) = ([f32::MAX; 3], [f32::MIN; 3]);
                    for v in 0..vertices.min(0x1_0000) {
                        for axis in 0..3 {
                            let base = data + (v * stride + offset) as usize;
                            let value = match kind {
                                0x1406 => float(base + axis * 4),
                                0x1402 => blob.0.get(base + axis * 2..base + axis * 2 + 2).map_or(0.0, |b| f32::from(i16::from_le_bytes([b[0], b[1]]))),
                                _ => blob.0.get(base + axis).map_or(0.0, |&b| f32::from(b as i8)),
                            } * scale;
                            (least[axis], most[axis]) = (least[axis].min(value), most[axis].max(value));
                        }
                    }
                    size = [0, 1, 2].map(|i| format!("{:.1}", most[i] - least[i])).join(",");
                    center = [0, 1, 2].map(|i| format!("{:.1}", (most[i] + least[i]) / 2.0)).join(",");
                }
            }
        }
        let mut row = vec![
            file.to_string(), format!("{:08X}", blob.word(at)), name(at), format!("{:X}", blob.word(at + 0xD4)),
            blob.word(at + 0xD8).to_string(), blob.word(at + 0xDC).to_string(), notes(blob, at), animations.clone().unwrap_or_default(),
            i.to_string(), (state & 0xFF).to_string(), (state >> 8 & 0xFF).to_string(), ((state >> 16) as i16).to_string(),
            skinning.iter().map(u32::to_string).collect::<Vec<_>>().join(","), colors, normals.to_string(), size, center, vertices.to_string(),
        ];
        if let Some(material) = material {
            let made = registers(blob, material);
            let made = made.and_then(|found| Material::decode(|register| found.get(register)).ok());
            let light = blob.relative(material + 0x288).unwrap_or(material);
            let sets = blob.word(material + 0x168).min(3) as usize;
            let textures = (0..3).filter_map(|unit| {
                let texture = blob.relative(blob.relative(material + 0x274 + unit * 4)? + 8)?;
                Some(blob.text(blob.relative(texture + if blob.word(texture) == 0x2000_0004 { 0x18 } else { 0xC })?))
            });
            row.extend([
                name(material), notes(blob, material), format!("{:X}", blob.word(material + 0x18)), blob.word(material + 0x20).to_string(),
                made.map_or(String::new(), |made| format!("{:?}", made.cull)),
                made.map_or(String::new(), |made| format!("{:?} write {}", made.depth_test, made.depth_write)),
                made.map_or(String::new(), |made| format!("{:?}", made.alpha_test)),
                made.map_or(String::new(), |made| match made.output {
                    Output::Logic(operation) => format!("logic {operation}"),
                    Output::Blend { color, .. } => format!("{:?} {:?} {:?}", color.equation, color.source, color.target),
                }),
                (0..sets).map(|set| blob.word(material + 0x16C + set * 0x58 + 4).to_string()).collect::<Vec<_>>().join(","),
                textures.collect::<Vec<_>>().join(";"),
                color(material + 0x24), color(material + 0x34), color(material + 0x44), format!("{} {}", color(material + 0x54), color(material + 0x64)),
                format!("{:X}", blob.word(light + 0x10)),
                [4, 8, 12, 16].map(|i| (blob.word(light + 0x10 + i) & 0xFF).to_string()).join(","),
            ]);
        }
        census.surfaces.push(row.join("\t"));
    }
}

fn model_file(census: &mut Census, blob: &Blob, file: &str) {
    for at in blob.structs(b"CMDL") {
        surfaces(census, blob, at, file);
    }
    for at in blob.structs(b"MTOB") {
        material(census, blob, at, file);
    }
    for at in blob.structs(b"SOBJ") {
        shape(census, blob, at, file);
    }
    for at in blob.structs(b"TXOB") {
        let kind = blob.word(at);
        let name = match kind {
            0x2000_0004 => "a reference".into(),
            _ => {
                let format = blob.word(at + 0x34) as usize;
                FORMATS.get(format).map_or(format!("{kind:08X} format {format}"), |name| format!("{kind:08X} {name}"))
            }
        };
        if !matches!(kind, 0x2000_0004 | 0x2000_0009 | 0x2000_0011) {
            census.add("worth a look", format!("texture object {kind:08X}"), file);
        }
        census.add("textures", name, file);
        if kind == 0x2000_0009 {
            census.cubes.extend(blob.relative(at + 0xC).map(|name| blob.text(name)));
        }
    }
    for (magic, name) in [(b"CHLT", "hemisphere light"), (b"CVLT", "vertex light"), (b"CALT", "ambient light"), (b"CFOG", "fog"), (b"PEMT", "particle emitter"), (b"LUTS", "light tables")] {
        for at in blob.structs(magic) {
            census.add("scene objects", format!("{name} {:08X}", blob.word(at)), file);
        }
    }
}

/// 0 is a directional light, 1 one with a place and 2 one that shines in a cone, which `Light::decode` refuses.
fn lights(census: &mut Census, blob: &Blob, file: &str) {
    for at in blob.structs(b"CFLT") {
        let name = blob.relative(at + 0xC).map_or(String::new(), |name| blob.text(name));
        let kind = blob.word(at + 0xB8);
        census.add("scene objects", format!("fragment light, kind {kind}"), file);
        if kind > 1 {
            census.add("refused", format!("a light of kind {kind}"), &format!("{file} {name}"));
        }
    }
}

/// The bitmap fonts in some data, by the size of a letter's cell and of their sheets.
fn fonts(census: &mut Census, data: &[u8], path: &str) {
    let word = |at: usize| data.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    for at in (0..data.len().saturating_sub(0x60)).step_by(4) {
        // the header, the metrics and then the sheets
        if !matches!(&data[at..at + 4], b"CFNT" | b"CFNU") || word(at + 4) != 0xFEFF {
            continue;
        }
        let sheets = at + usize::from(word(at + 6)) + 0x20;
        let shape = match data.get(sheets..sheets + 0x20) {
            Some(part) if part.starts_with(b"TGLP") => format!(
                "letters of {}x{}, {} sheets of {}x{} in format {}",
                part[8], part[9], word(sheets + 16), word(sheets + 24), word(sheets + 26), word(sheets + 18)
            ),
            _ => "without sheets after its metrics".into(),
        };
        census.add("fonts", shape, path);
    }
}

fn unpack(census: &mut Census, data: &[u8], file: &str, path: &str) {
    if data.first() == Some(&0x11) {
        if let Ok(data) = lz11_decompress(data) {
            return unpack(census, &data, file, path);
        }
    }
    if data.starts_with(b"darc") {
        match darc_read(data) {
            Ok(files) => files.iter().for_each(|(name, data)| unpack(census, data, file, &format!("{path}>{name}"))),
            Err(error) => census.add("unreadable", format!("{path}: {error}"), file),
        }
        return;
    }
    let blob = Blob(data);
    let kind: String = data.iter().take(4).map(|&b| if b.is_ascii_graphic() { char::from(b) } else { '.' }).collect();
    census.add("files", kind, file);
    fonts(census, data, path);
    if data.starts_with(b"CGFX") {
        model_file(census, &blob, file);
        lights(census, &blob, file);
    }
    for at in (0..data.len().saturating_sub(8)).step_by(4).filter(|&at| &data[at..at + 4] == b"DVLB") {
        programs(census, &blob, at, path);
    }
}

fn walk(romfs: &RomFs, dir: &DirEntry, path: &str, found: &mut Vec<(String, u64, usize)>) {
    for (_, file) in romfs.files(dir) {
        found.push((format!("{path}{}", file.name), romfs.file_data_offset(&file), file.data_size as usize));
    }
    for (_, dir) in romfs.subdirs(dir) {
        walk(romfs, &dir, &format!("{path}{}/", dir.name), found);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let rom = args.next().ok_or("usage: kiu-census ROM.cci [--csv FILE] [--states FILE] [--surfaces FILE] [--pipelines FILE]")?;
    let (mut csv, mut states, mut surfaces, mut pipelines) = (None, None, None, None);
    while let Some(option) = args.next() {
        let file = Some(args.next().ok_or(format!("{option} needs a file"))?);
        match option.as_str() {
            "--csv" => csv = file,
            "--states" => states = file,
            "--surfaces" => surfaces = file,
            "--pipelines" => pipelines = file,
            _ => return Err(format!("unknown argument {option}")),
        }
    }
    let title = Title::load(rom).map_err(|error| error.to_string())?;
    let image = title.shared_image();
    let romfs = title.romfs.as_ref().ok_or("no RomFS")?;
    let mut files = Vec::new();
    walk(romfs, &romfs.root().map_err(|error| error.to_string())?, "", &mut files);
    // the other languages repeat the same models with other words, and sound and film hold none
    files.retain(|(path, ..)| path.starts_with("us/") && !["us/music/", "us/voice/", "us/movie/"].iter().any(|skip| path.starts_with(skip)));
    files.sort();

    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let parts: Vec<Census> = std::thread::scope(|scope| {
        let work = || {
            let mut census = Census::default();
            while let Some((path, offset, size)) = files.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                match image.data().get(*offset as usize..*offset as usize + size) {
                    Some(data) => unpack(&mut census, data, path, path),
                    None => census.add("unreadable", "outside the image", path),
                }
            }
            census
        };
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        workers.into_iter().map(|worker| worker.join().expect("a worker panicked")).collect()
    });
    let mut census = Census::default();
    for part in parts {
        for (kind, names) in part.found {
            for (name, seen) in names {
                let all = census.found.entry(kind).or_default().entry(name).or_default();
                all.count += seen.count;
                all.files.extend(seen.files);
            }
        }
        census.cubes.extend(part.cubes);
        census.uses.extend(part.uses);
        census.states.extend(part.states);
        part.pipelines.into_iter().for_each(|(line, count)| *census.pipelines.entry(line).or_default() += count);
        census.surfaces.extend(part.surfaces);
    }
    for (texture, mapping, place) in std::mem::take(&mut census.uses) {
        let (unit, place) = place.split_once(' ').unwrap_or_default();
        let is_cube = census.cubes.contains(&texture);
        let made = if is_cube { unit == "0" } else { true };
        if !made {
            census.add("refused", format!("a cube map in unit {unit}"), &format!("{place} {texture}"));
        }
        if is_cube != (mapping == 1) {
            let what = if is_cube { "a cube map" } else { "a flat texture" };
            census.add("worth a look", format!("{what} with mapping {mapping} in unit {unit}"), &format!("{place} {texture}"));
        }
    }
    if let Ok(code) = title.code() {
        fonts(&mut census, &code, "code");
        let blob = Blob(&code);
        for at in (0..code.len().saturating_sub(8)).step_by(4).filter(|&at| &code[at..at + 4] == b"DVLB") {
            programs(&mut census, &blob, at, "code");
        }
    }

    println!("{} files of the game", files.len());
    let mut table = String::from("kind,name,count,file\n");
    for (kind, names) in &census.found {
        println!("\n## {kind}");
        let mut names: Vec<_> = names.iter().collect();
        names.sort_by_key(|(_, seen)| std::cmp::Reverse(seen.count));
        for (name, seen) in names {
            let examples: Vec<_> = seen.files.iter().take(3).map(String::as_str).collect();
            println!("{:7} in {:4}  {name}  [{}]", seen.count, seen.files.len(), examples.join("; "));
            for file in &seen.files {
                let _ = writeln!(table, "\"{kind}\",\"{}\",{},\"{}\"", name.replace('"', "'"), seen.count, file.replace('"', "'"));
            }
        }
    }
    if let Some(path) = csv {
        std::fs::write(&path, table).map_err(|error| format!("{path}: {error}"))?;
    }
    if let Some(path) = states {
        let lines: Vec<_> = census.states.iter().map(String::as_str).collect();
        std::fs::write(&path, lines.join("\n")).map_err(|error| format!("{path}: {error}"))?;
    }
    if let Some(path) = pipelines {
        let mut lines: Vec<_> = census.pipelines.iter().collect();
        lines.sort_by_key(|&(line, &count)| (std::cmp::Reverse(count), line));
        let text: String = lines.into_iter().map(|(line, _)| format!("{line}\n")).collect();
        std::fs::write(&path, text).map_err(|error| format!("{path}: {error}"))?;
    }
    if let Some(path) = surfaces {
        census.surfaces.sort();
        let table = format!("{SURFACE_COLUMNS}\n{}\n", census.surfaces.join("\n"));
        std::fs::write(&path, table).map_err(|error| format!("{path}: {error}"))?;
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_is_found_by_its_header_and_told_by_its_sheets() {
        let mut data = vec![0u8; 0x100];
        data[0x10..0x18].copy_from_slice(b"CFNT\xFF\xFE\x14\0");
        data[0x44..0x48].copy_from_slice(b"TGLP");
        data[0x4C..0x4E].copy_from_slice(&[24, 27]);
        data[0x54..0x5C].copy_from_slice(&[14, 0, 11, 0, 5, 0, 1, 0]);
        data[0x5C..0x60].copy_from_slice(&[128, 0, 32, 0]);
        let mut census = Census::default();
        fonts(&mut census, &data, "a");
        // the name alone is not a font
        fonts(&mut census, &[b"CFNT".as_slice(), &[0; 0x80]].concat(), "b");
        let found: Vec<_> = census.found["fonts"].keys().collect();
        assert_eq!(found, ["letters of 24x27, 14 sheets of 128x32 in format 11"]);
    }

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    #[test]
    fn commands_write_the_bytes_and_registers_they_name() {
        // one value for the low two bytes, then three in a row, the last followed by padding, then two for one register
        let data = bytes(&[0xAABB_CCDD, 0x0003_0040, 1, 0x802F_00C0, 2, 3, 7, 0x001F_00E0, 8, 0, 9, 0x000F_0100]);
        let mut found = Registers::default();
        found.set(0x040, 0x1111_1111, 15);
        found.commands(&Blob(&data), 0, data.len());
        let want = [(0x040, 0x1111_CCDD), (0x0C0, 1), (0x0C1, 2), (0x0C2, 3), (0x0E0, 8), (0x100, 9)];
        assert_eq!(found.0.into_iter().collect::<Vec<_>>(), want);
    }

    #[test]
    fn pointers_count_from_their_own_address() {
        let data = bytes(&[0, 8, 0xFFFF_FFFC, 100]);
        let blob = Blob(&data);
        assert_eq!([0, 4, 8, 12].map(|at| blob.relative(at)), [None, Some(12), Some(4), None]);
        assert_eq!(blob.word(14), 0, "past the end");
    }

    #[test]
    fn lighting_the_renderer_cannot_draw_is_refused() {
        let refused = |settings: [u32; 6]| {
            let mut census = Census::default();
            lighting(&mut census, &Blob(&bytes(&settings)), 0, "file", "file material", true);
            census.found.contains_key("refused")
        };
        for known in [[0x0E, 0, 0, 0, 0, 0], [0x0E, 2, 0, 2, 1, 0], [0x20, 5, 2, 0, 0, 0], [0, 1, 1, 0, 0, 0]] {
            assert!(!refused(known), "{known:X?}");
        }
        assert!(refused([0, 4, 0, 0, 0, 0]), "layout");
        assert!(refused([0, 0, 0, 0, 3, 0]), "bump mode");
        assert!(refused([0, 0, 0, 3, 1, 0]), "bump unit");
    }
}
