//! Read-only USA probe that follows a model from the scene list to its GPU draws.
//! Sites and layouts are explained in docs/reconstruction/r3-ownership.md.
//!
//! Each line is `owner ` and one JSON object. Addresses are guest addresses and
//! mean something only inside the capture that printed them.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt::Write;

use super::System;
use super::live::MeshOwner;
use super::watch::{Part, enter};
use super::resources::{Resource, Resources, note};

// models are built and destroyed as one of three classes, by the vtable in their first word
const SKELETAL_CREATED: u32 = 0x005424AC;
const MODEL_CREATED: u32 = 0x00542D18;
const PARTICLES_CREATED: u32 = 0x0058858C;
const SKELETAL_DESTROYED: u32 = 0x008E0684;
const MODEL_DESTROYED: u32 = 0x008F72E4;
const PARTICLES_DESTROYED: u32 = 0x008DDF40;
/// after a model's own callback said if it is in view, before it joins the scene
const SKELETAL_VISITED: u32 = 0x008E0634;
const MODEL_VISITED: u32 = 0x008F7294;
/// after a mesh's visibility test and its model's callback, for skeletal models and the rest
const SKELETAL_MESH_SHOWN: u32 = 0x00BA6AB0;
const SKELETAL_MESH_IN_VIEW: u32 = 0x00BA6ADC;
const MODEL_MESH_SHOWN: u32 = 0x00BA6C7C;
const MODEL_MESH_IN_VIEW: u32 = 0x00BA6CA4;
const SUBMIT: u32 = 0x00BA67A4;
const PUSH: u32 = 0x00BA6484;
const QUEUE: u32 = 0x009115AC;
const ELEMENT: u32 = 0x00910E3C;
const ELEMENT_DONE: u32 = 0x009115D8;
/// a particle set's shape, drawn straight from the scene's own list after the queue
const PARTICLES: u32 = 0x008DC5CC;
const PARTICLES_DONE: u32 = 0x008DC5AC;
const BONE: u32 = 0x008DC3B4;
const RIGID: u32 = 0x008DCAF8;
const SUBMESH: u32 = 0x008DCB70;
const STREAM: u32 = 0x008DEBE8;
const LEFT: u32 = 0x0099F4A4;
const RIGHT: u32 = 0x0099F4EC;
const EYES_DONE: u32 = 0x0099F510;
const COPY: u32 = 0x00168CF0;
const COPY_TAIL: u32 = 0x00168DD4;
const CLEAR: u32 = 0x001688E0;
const REUSED: u32 = 0x00168E8C;
/// where 0x003D90B8 gives the GPU a request of type 1, a command list. Type 0, sent at 0x003D914C, copies memory: its
/// registers are a destination and a source, and what it copies is not commands.
const KICK: u32 = 0x003D916C;

/// no two lists of a frame are further apart, in the CPU's cycles
const BETWEEN_LISTS: u64 = 500_000;

/// where the game's next GPU command goes
const COMMANDS: u32 = 0x00D4D19C;
/// the bound command list object, its buffer at +4 and size at +8
const BOUND_LIST: u32 = 0x00DBC4F8 + 0x9C;

/// the instruction at each site, so another build stops here
const SITES: [(u32, u32); 31] = [
    (SKELETAL_CREATED, 0xE12FFF32),
    (MODEL_CREATED, 0xE580A148),
    (PARTICLES_CREATED, 0xE580A148),
    (SKELETAL_DESTROYED, 0xE92D4FF8),
    (MODEL_DESTROYED, 0xE92D4FF8),
    (PARTICLES_DESTROYED, 0xE92D4FF8),
    (SKELETAL_VISITED, 0xE3500000),
    (MODEL_VISITED, 0xE3500000),
    (SKELETAL_MESH_SHOWN, 0xE3500000),
    (SKELETAL_MESH_IN_VIEW, 0xE3500000),
    (MODEL_MESH_SHOWN, 0xE3500000),
    (MODEL_MESH_IN_VIEW, 0xE3500000),
    (SUBMIT, 0xE92D4FF0),
    (PUSH, 0xE92D5FF0),
    (QUEUE, 0xE92D4070),
    (ELEMENT, 0xE92D47F0),
    (ELEMENT_DONE, 0xE2844010),
    (PARTICLES, 0xE92D4FF0),
    (PARTICLES_DONE, 0xE2844001),
    (BONE, 0x10815200),
    (RIGID, 0xEBEDBDAA),
    (SUBMESH, 0xEB0007EB),
    (STREAM, 0xEBF35A17),
    (LEFT, 0xEBFDDC6E),
    (RIGHT, 0xEBFDDC5C),
    (EYES_DONE, 0xE8BD81F0),
    (COPY, 0xEB0B8D46),
    (COPY_TAIL, 0xEB0B8D0D),
    (CLEAR, 0xE59F007C),
    (REUSED, 0xEBFF9316),
    (KICK, 0xEBF76433),
];

/// Instruction boundaries observed by the USA preview.
pub fn hook_addresses() -> impl Iterator<Item = u32> {
    SITES.iter().map(|&(address, _)| address)
}

/// Asked before every step of the game, so it must cost little.
fn is_site(address: u32) -> bool {
    matches!(
        address,
        SKELETAL_CREATED | MODEL_CREATED | PARTICLES_CREATED | SKELETAL_DESTROYED
            | MODEL_DESTROYED | PARTICLES_DESTROYED | SKELETAL_VISITED | MODEL_VISITED
            | SKELETAL_MESH_SHOWN | SKELETAL_MESH_IN_VIEW | MODEL_MESH_SHOWN | MODEL_MESH_IN_VIEW
            | SUBMIT | PUSH | QUEUE | ELEMENT | ELEMENT_DONE | PARTICLES | PARTICLES_DONE | BONE
            | RIGID | SUBMESH | STREAM | LEFT | RIGHT | EYES_DONE | COPY | COPY_TAIL | CLEAR
            | REUSED | KICK
    )
}

/// The command list the game gives the GPU here, its address and size in bytes.
fn list_given(registers: &[u32; 16]) -> Option<(u32, u32)> {
    (registers[15] == KICK).then_some((registers[0], registers[1]))
}

/// Has the game stop at each site. An error leaves the game as it was.
pub fn check(system: &mut System) -> Result<(), String> {
    if system.title.as_ref().map(|title| title.program_id()) != Some(0x0004000000030100) {
        return Err("the probe only knows the USA version".into());
    }
    for (site, word) in SITES {
        if system.memory.plain_read32(site) != Some(word) {
            return Err(format!("unexpected instruction at {site:08X}"));
        }
    }
    // Older libraries lack some or all of the in-place observer callbacks.
    if let Some(library) = &mut system.recompiled {
        let mut marked = Vec::new();
        for site in hook_addresses() {
            if library.has_hook(site) { continue; }
            if library.interpret_at(site) == 0 {
                library.stop_interpreting(&marked, &mut system.memory);
                return Err(format!("the library has no function around {site:08X}"));
            }
            marked.push(site);
        }
    }
    Ok(())
}

/// Lets recompiled code run again what [`check`] had interpreted.
pub fn release(system: &mut System) {
    if let Some(library) = &mut system.recompiled {
        let marked: Vec<_> = hook_addresses().filter(|&site| !library.has_hook(site)).collect();
        if !marked.is_empty() {
            library.stop_interpreting(&marked, &mut system.memory);
        }
    }
}

/// Prints an event, unless a live feed takes them.
macro_rules! say {
    ($owners:expr, $($what:tt)*) => {
        if !$owners.is_live() {
            println!($($what)*);
        }
    };
}

/// what one queue element or particle shape draws, as the fields every event about it repeats
#[derive(Default)]
struct Owner {
    frame: u64,
    json: String,
    /// what the live feed needs of a mesh
    drawn: Option<DrawnMesh>,
}

#[derive(Clone, Copy)]
struct DrawnMesh {
    model: (u32, u32),
    asset: u32,
    pass: u32,
    material: u32,
}

#[derive(Clone)]
struct Draw {
    owner: std::rc::Rc<Owner>,
    submesh: i32,
    /// the resource's own draw commands, the same for every copy of the mesh
    source: u32,
    count: u32,
    /// world matrix behind palette slot 0
    world: Option<[f32; 12]>,
    /// every slot of the palette, and what the mesh was made of, when resources are read
    palette: std::rc::Rc<Vec<[f32; 12]>>,
    resource: Option<std::rc::Rc<Resource>>,
    /// what the renderer adds to a world position before the shader gets it, the camera's place negated
    offset: Option<[f32; 3]>,
    eye: &'static str,
}

/// commands copied from a mesh while an element is recorded
struct Stream {
    start: u32,
    end: u32,
    source: u32,
    submesh: i32,
    world: Option<[f32; 12]>,
    palette: std::rc::Rc<Vec<[f32; 12]>>,
}

struct Recording {
    owner: std::rc::Rc<Owner>,
    start: u32,
    submesh: i32,
    world: Option<[f32; 12]>,
    palette: Vec<[f32; 12]>,
    /// the queue element's (mesh, model)
    drawn: Option<(u32, u32)>,
    offset: Option<[f32; 3]>,
    streams: Vec<Stream>,
}

#[derive(Default)]
pub struct Owners {
    /// reads meshes and materials too, when asked to
    pub resources: Option<Resources>,
    pass: u32,
    order: u32,
    /// (mesh, model) in the order pushed: since the last pass, and for the pass being drawn
    pushed: Vec<(u32, u32)>,
    queued: Vec<(u32, u32)>,
    recording: Option<Recording>,
    eye: &'static str,
    /// draws by the guest address of the command that starts them
    draws: BTreeMap<u32, Draw>,
    /// how often each address was built as a model since the probe started
    generations: HashMap<u32, u32>,
    /// Eyes by the queue request that runs a saved list for them
    requests: HashMap<u32, &'static str>,
    registers: Option<Vec<u32>>,
    kicked: VecDeque<usize>,
    seen: Option<(u64, u64)>,
    list: u32,
    /// the CPU's cycles when the last observed frame ended
    stopped: Option<u64>,
    /// the same when the game last gave the GPU a list
    kicked_at: u64,
}

impl Owners {
    fn is_live(&self) -> bool {
        self.resources.as_ref().is_some_and(|resources| resources.live.is_some())
    }

    pub fn observe(&mut self, mut observation: zakuro_core::Observation<'_>, frame: u64) {
        self.catch_up(&mut observation);
        let system = observation.system();
        // GPU work happens inside a step, look for it before anything else
        let counts = (system.gpu.command_lists, system.gpu.draw_calls);
        if let Some(seen) = self.seen.filter(|&seen| seen != counts) {
            let lists = (counts.0 - seen.0) as usize;
            if lists > self.kicked.len() {
                say!(self,
                    "owner {{\"event\":\"executed\",\"frame\":{frame},\"lists\":{lists},\"draws\":{},\"expected\":null}}",
                    counts.1 - seen.1
                );
                self.kicked.clear();
                self.registers = None;
            } else if lists > 0 {
                let expected: usize = self.kicked.drain(..lists).sum();
                say!(self,
                    "owner {{\"event\":\"executed\",\"frame\":{frame},\"lists\":{lists},\"draws\":{},\"expected\":{expected}}}",
                    counts.1 - seen.1
                );
            }
        }
        self.seen = Some(counts);

        let r = &system.cpu.regs;
        if !is_site(r[15]) {
            return;
        }
        let _within = enter(Part::Sites);
        let word = |address| system.memory.plain_read32(address);
        match r[15] {
            SKELETAL_CREATED | MODEL_CREATED | PARTICLES_CREATED => {
                self.lifetime(system, frame, true)
            }
            SKELETAL_DESTROYED | MODEL_DESTROYED | PARTICLES_DESTROYED => {
                self.lifetime(system, frame, false)
            }
            SKELETAL_VISITED | MODEL_VISITED if r[0] == 0 => say!(self,
                "owner {{\"event\":\"culled\",\"frame\":{frame},\"model\":\"{:08X}\",\"generation\":{},\"asset\":\"{:08X}\"}}",
                r[4],
                self.generation(r[4]),
                word(r[4] + 8).unwrap_or(0)
            ),
            SKELETAL_MESH_SHOWN | SKELETAL_MESH_IN_VIEW | MODEL_MESH_SHOWN | MODEL_MESH_IN_VIEW
                if r[0] == 0 =>
            {
                let skeletal = matches!(r[15], SKELETAL_MESH_SHOWN | SKELETAL_MESH_IN_VIEW);
                let model = if skeletal {
                    word(r[13] + 0x24).unwrap_or(0)
                } else {
                    r[6]
                };
                say!(self,
                    "owner {{\"event\":\"mesh_culled\",\"frame\":{frame},\"model\":\"{model:08X}\",\"generation\":{},\"mesh\":\"{:08X}\",\"why\":\"{}\"}}",
                    self.generation(model),
                    r[5],
                    if matches!(r[15], SKELETAL_MESH_SHOWN | MODEL_MESH_SHOWN) {
                        "hidden"
                    } else {
                        "out_of_view"
                    }
                );
            }
            SUBMIT => self.submit(system, frame),
            PUSH => {
                let element = r[1];
                if let (Some(mesh), Some(model)) = (word(element + 8), word(element + 12)) {
                    self.pushed.push((mesh, model));
                }
            }
            QUEUE => {
                self.pass += 1;
                self.order = 0;
                if !self.pushed.is_empty() {
                    self.queued = std::mem::take(&mut self.pushed);
                }
                let queue = r[1];
                let (start, end) = (
                    word(queue + 0xC).unwrap_or(0),
                    word(queue + 0x10).unwrap_or(0),
                );
                say!(self,
                    "owner {{\"event\":\"pass\",\"frame\":{frame},\"pass\":{},\"caller\":\"{:08X}\",\"elements\":{},\"pushed\":{}}}",
                    self.pass,
                    r[14],
                    end.saturating_sub(start) / 16,
                    self.queued.len()
                );
            }
            ELEMENT => self.element(system, frame),
            ELEMENT_DONE => self.recorded(system),
            // a queued element reaches PARTICLES too, that one is being recorded already
            PARTICLES if self.recording.is_none() => self.particles(system, frame),
            PARTICLES_DONE => self.recorded(system),
            BONE => {
                if let Some(recording) = &mut self.recording {
                    let matrix = floats(system, r[1].wrapping_add(r[0] << 4));
                    if r[4] == 0 {
                        recording.world = matrix;
                        recording.palette.clear();
                    }
                    recording.palette.extend(matrix);
                }
            }
            RIGID => {
                if let Some(recording) = &mut self.recording {
                    recording.world = floats(system, r[1]);
                    recording.palette = recording.world.into_iter().collect();
                }
            }
            SUBMESH => {
                if let Some(recording) = &mut self.recording {
                    recording.submesh += 1;
                }
            }
            STREAM => {
                if let Some(recording) = &mut self.recording {
                    let (submesh, world) = (recording.submesh, recording.world);
                    recording.streams.push(Stream {
                        start: r[0],
                        end: r[0].wrapping_add(r[2]),
                        source: r[1],
                        submesh,
                        world,
                        palette: std::rc::Rc::new(recording.palette.clone()),
                    });
                }
            }
            LEFT => self.eye = "left",
            RIGHT => self.eye = "right",
            EYES_DONE => self.eye = "",
            COPY | COPY_TAIL => self.copy(frame, r[1], r[0], r[2]),
            CLEAR => {
                if let Some(list) = word(BOUND_LIST) {
                    let start = word(list + 4).unwrap_or(0);
                    self.forget(start, start.saturating_add(word(list + 8).unwrap_or(0)));
                }
            }
            // a saved list was queued again, as r8 requests at the end of list r6's
            REUSED => {
                let first = word(r[6] + 0x18)
                    .unwrap_or(0)
                    .wrapping_add(word(r[6] + 0x20).unwrap_or(0).wrapping_mul(28));
                for i in 0..r[8].min(64) {
                    self.requests.insert(first.wrapping_add(i * 28), self.eye);
                }
            }
            KICK => {
                if let Some((start, size)) = list_given(r) {
                    self.kick(system, frame, start, size);
                }
            }
            _ => {}
        }
    }

    /// A new model at an address is another instance, whatever its asset.
    fn lifetime(&mut self, system: &System, frame: u64, created: bool) {
        let word = |address| system.memory.plain_read32(address);
        let model = system.cpu.regs[0];
        let generation = self.generations.entry(model).or_insert(0);
        *generation += created as u32;
        let generation = *generation;
        say!(self,
            "owner {{\"event\":\"{}\",\"frame\":{frame},\"model\":\"{model:08X}\",\"generation\":{generation},\"class\":\"{:08X}\",\"asset\":\"{:08X}\"}}",
            if created { "created" } else { "destroyed" },
            word(model).unwrap_or(0),
            word(model + 8).unwrap_or(0)
        );
    }

    /// The next `begin` starts afresh.
    pub fn interrupted(&mut self) {
        self.stopped = None;
    }

    /// Start observing. What was learned holds only while nothing ran unobserved.
    pub fn begin(&mut self, system: &System) {
        if self.stopped != Some(system.cpu.cycles) {
            *self = Owners {
                resources: self.resources.take().map(Resources::restart),
                ..Owners::default()
            };
        }
    }

    pub fn end(&mut self, system: &System) {
        self.stopped = Some(system.cpu.cycles);
        // if the refresh ends among the lists of a frame, a screen may get more
        if system.cpu.cycles.saturating_sub(self.kicked_at) >= BETWEEN_LISTS {
            self.resources.iter_mut().for_each(Resources::frame_done);
        }
    }

    fn submit(&mut self, system: &System, frame: u64) {
        if self.is_live() {
            return;
        }
        let r = &system.cpu.regs;
        let word = |address| system.memory.plain_read32(address);
        let context = r[3];
        let mut models = String::new();
        for slot in slots(word(context + 0x2C), word(context + 0x30), 4) {
            let Some(model) = word(slot) else { continue };
            // both tests are the loop's own, at BA6868 and BA6874
            let visible = word(model + 0x1F4).is_some_and(|w| w >> 16 & 0xFF != 0);
            let enabled = word(model + 0x38).is_some_and(|w| w & 1 != 0);
            let asset = word(model + 8).unwrap_or(0);
            let _ = write!(
                models,
                "{}{{\"model\":\"{model:08X}\",\"generation\":{},\"class\":\"{:08X}\",\"asset\":\"{asset:08X}\",\"parent\":\"{:08X}\",\"visible\":{visible},\"enabled\":{enabled}}}",
                if models.is_empty() { "" } else { "," },
                self.generation(model),
                word(model).unwrap_or(0),
                word(model + 0xC).unwrap_or(0)
            );
        }
        say!(self,
            "owner {{\"event\":\"scene\",\"frame\":{frame},\"context\":\"{context:08X}\",\"queue\":\"{:08X}\",\"models\":[{models}]}}",
            r[2]
        );
    }

    fn element(&mut self, system: &System, frame: u64) {
        let r = &system.cpu.regs;
        let memory = &system.memory;
        let word = |address| memory.plain_read32(address);
        let (renderer, element) = (r[0], r[1]);
        let key =
            u64::from(word(element + 4).unwrap_or(0)) << 32 | u64::from(word(element).unwrap_or(0));
        let (pass, order) = (self.pass, self.order);
        self.order += 1;
        // this bit marks an element that is a callback, with no mesh (910E4C)
        let callback = key >> 53 & 1 != 0;
        if self.is_live() {
            let drawn = (!callback).then(|| {
                let (mesh, model) = (word(element + 8)?, word(element + 12)?);
                let materials = word(model + 0x164)?;
                Some(DrawnMesh {
                    model: (model, self.generation(model)),
                    asset: word(model + 8)?,
                    pass,
                    material: word(materials.wrapping_add(word(mesh + 0x1C)?.wrapping_mul(4)))?,
                })
            });
            let drawn = drawn.flatten();
            self.record(system, Owner { frame, json: String::new(), drawn }, renderer);
            if let Some(recording) = self.recording.as_mut().filter(|_| drawn.is_some()) {
                recording.drawn = word(element + 8).zip(word(element + 12));
            }
            return;
        }
        let mut json = format!(
            "\"pass\":{pass},\"kind\":\"{}\",\"order\":{order},\"key\":\"{key:016X}\"",
            if callback { "callback" } else { "mesh" }
        );
        if callback {
            let _ = write!(json, ",\"callback\":\"{:08X}\"", key as u32);
        } else {
            let (mesh, model) = (
                word(element + 8).unwrap_or(0),
                word(element + 12).unwrap_or(0),
            );
            let asset = word(model + 8).unwrap_or(0);
            let shape = word(mesh + 0x18).unwrap_or(0);
            let index = word(mesh + 0x1C).unwrap_or(0);
            let material = word(model + 0x164)
                .and_then(|list| word(list.wrapping_add(index.wrapping_mul(4))))
                .unwrap_or(0);
            let node = (word(mesh + 0x24).unwrap_or(0) >> 16) as i16;
            let place = self.queued.iter().position(|&pair| pair == (mesh, model));
            let _ = write!(
                json,
                ",\"model\":\"{model:08X}\",\"generation\":{},\"asset\":\"{asset:08X}\",\"name\":\"{}\",\"mesh\":\"{mesh:08X}\",\"shape\":{shape},\"node\":\"{}\",\"material\":\"{material:08X}\",\"material_name\":\"{}\",\"pushed\":{}",
                self.generation(model),
                text(system, relative(system, asset + 0xC)),
                u32::try_from(node)
                    .ok()
                    .map(|node| entry(system, asset + 0xD0, node))
                    .unwrap_or_default(),
                entry(system, asset + 0xC0, index),
                place.map_or("null".into(), |place| place.to_string())
            );
        }
        self.record(system, Owner { frame, json, drawn: None }, renderer);
        if let Some(recording) = self.recording.as_mut().filter(|_| !callback) {
            recording.drawn = word(element + 8).zip(word(element + 12));
        }
    }

    fn particles(&mut self, system: &System, frame: u64) {
        let r = &system.cpu.regs;
        let word = |address| system.memory.plain_read32(address);
        let (model, shape) = (r[1], r[3]);
        let asset = word(model + 8).unwrap_or(0);
        let generation = self.generation(model);
        if self.is_live() {
            return self.record(system, Owner { frame, ..Owner::default() }, 0);
        }
        let owner = Owner {
            frame,
            drawn: None,
            json: format!(
                "\"pass\":{},\"kind\":\"particles\",\"model\":\"{model:08X}\",\"generation\":{generation},\"asset\":\"{asset:08X}\",\"name\":\"{}\",\"shape\":{shape}",
                self.pass,
                text(system, relative(system, asset + 0xC))
            ),
        };
        self.record(system, owner, 0);
    }

    fn record(&mut self, system: &System, owner: Owner, renderer: u32) {
        let context = system.memory.plain_read32(renderer + 0x28).unwrap_or(0);
        self.recording = Some(Recording {
            owner: std::rc::Rc::new(owner),
            start: system.memory.plain_read32(COMMANDS).unwrap_or(0),
            submesh: -1,
            world: None,
            palette: Vec::new(),
            drawn: None,
            offset: floats(system, context + 0x134),
            streams: Vec::new(),
        });
    }

    fn recorded(&mut self, system: &System) {
        let Some(recording) = self.recording.take() else {
            return;
        };
        let end = system.memory.plain_read32(COMMANDS).unwrap_or(0);
        self.forget(recording.start, end);
        let mut found = String::new();
        let read = |address| system.memory.plain_read32(address);
        let mut registers = vec![0; 0x300];
        let mut material_state = false;
        let live = self.is_live();
        let resource = self.resources.as_mut().zip(recording.drawn).map(|(resources, (mesh, model))| {
            let mut wrote = BTreeMap::new();
            if !live {
                walk(recording.start, end, read, |_| None, |register, _, mask, _| note(&mut wrote, register, mask));
            }
            std::rc::Rc::new(resources.read(system, model, mesh, &wrote))
        });
        walk(
            recording.start,
            end,
            read,
            |_| None,
            |register, value, mask, at| {
                material_state |= register == 0xC0;
                if !write_register(&mut registers, register, value, mask) {
                    return;
                }
                let stream = recording
                    .streams
                    .iter()
                    .find(|stream| (stream.start..stream.end).contains(&at));
                let draw = Draw {
                    owner: recording.owner.clone(),
                    submesh: stream.map_or(-1, |stream| stream.submesh),
                    source: stream.map_or(0, |stream| stream.source),
                    count: registers[0x228],
                    world: stream.and_then(|stream| stream.world),
                    palette: stream.map(|stream| stream.palette.clone()).unwrap_or_default(),
                    resource: resource.clone(),
                    offset: recording.offset,
                    eye: "",
                };
                if live {
                    self.draws.insert(at, draw);
                    return;
                }
                let _ = write!(
                    found,
                    "{}{{\"at\":\"{at:08X}\",\"submesh\":{},\"source\":\"{:08X}\",\"count\":{}}}",
                    if found.is_empty() { "" } else { "," },
                    draw.submesh,
                    draw.source,
                    draw.count
                );
                self.draws.insert(at, draw);
            },
        );
        say!(self,
            "owner {{\"event\":\"recorded\",\"frame\":{},{},\"start\":\"{:08X}\",\"end\":\"{end:08X}\",\"sets_material\":{material_state},\"draws\":[{found}]}}",
            recording.owner.frame, recording.owner.json, recording.start
        );
    }

    fn copy(&mut self, frame: u64, from: u32, to: u32, len: u32) {
        let moved: Vec<_> = self
            .draws
            .range(from..from.saturating_add(len))
            .map(|(&at, draw)| (at - from + to, draw.clone()))
            .collect();
        self.forget(to, to.saturating_add(len));
        say!(self,
            "owner {{\"event\":\"copied\",\"frame\":{frame},\"eye\":\"{}\",\"from\":\"{from:08X}\",\"to\":\"{to:08X}\",\"bytes\":{len},\"draws\":{}}}",
            self.eye,
            moved.len()
        );
        let eye = self.eye;
        self.draws.extend(
            moved
                .into_iter()
                .map(|(at, draw)| (at, Draw { eye, ..draw })),
        );
    }

    /// The host GPU may hold what a texture is made of, such as text, until something asks for it.
    fn catch_up(&mut self, observation: &mut zakuro_core::Observation<'_>) {
        let system = observation.system();
        let Some((start, size)) = list_given(&system.cpu.regs) else { return };
        let Some(resources) = &self.resources else { return };
        let _within = enter(Part::Lists);
        let registers = self.registers.clone().unwrap_or_else(|| system.gpu.internal.to_vec());
        for (address, size) in resources.read_by(system, start, size, registers, |at| self.draws.contains_key(&at)) {
            let _within = enter(Part::Sync);
            observation.sync_gpu(physical(observation.system(), address), size);
        }
    }

    /// Print every draw of a list the game gives the GPU, with its owner if the probe saw one record it.
    fn kick(&mut self, system: &System, frame: u64, start: u32, size: u32) {
        let _within = enter(Part::Lists);
        if system.cpu.cycles.saturating_sub(self.kicked_at) >= BETWEEN_LISTS {
            self.resources.iter_mut().for_each(Resources::frame_done);
            if self.kicked_at != 0 {
                self.resources.iter_mut().for_each(Resources::first_done);
            }
        }
        self.kicked_at = system.cpu.cycles;
        self.list += 1;
        let list = self.list;
        let eye = self.requests.remove(&system.cpu.regs[4]).unwrap_or("");
        let mut registers = self
            .registers
            .take()
            .unwrap_or_else(|| system.gpu.internal.to_vec());
        let (mut count, mut owned, mut jumps) = (0, 0, 0);
        let live = self.is_live();
        let mut targets = BTreeSet::new();
        let read = |address| system.memory.plain_read32(address);
        let follow = |address| Some(physical(system, address));
        walk(
            start,
            start.saturating_add(size),
            read,
            follow,
            |register, value, mask, at| {
                jumps += (register == 0x23C || register == 0x23D) as u32;
                let draws = write_register(&mut registers, register, value, mask);
                if let Some(resources) = &mut self.resources {
                    resources.register(&registers, register);
                }
                if !draws {
                    return;
                }
                if live {
                    count += 1;
                    targets.insert(registers[0x11D] << 3);
                    let Some(resources) = &mut self.resources else { return };
                    let draw = self.draws.get(&at).filter(|draw| draw.count == registers[0x228]);
                    match draw.and_then(|draw| Some((draw, draw.resource.as_ref()?, draw.owner.drawn?))) {
                        Some((draw, resource, drawn)) => {
                            let owner = MeshOwner {
                                recorded: draw.owner.frame,
                                eye: if eye.is_empty() { draw.eye } else { eye },
                                submesh: draw.submesh,
                                model: drawn.model,
                                asset: drawn.asset,
                                pass: drawn.pass,
                                material: drawn.material,
                                world: draw.world,
                                offset: draw.offset,
                                palette: draw.palette.clone(),
                            };
                            resources.feed(system, owner, resource, &registers);
                        }
                        None => resources.unowned(system, frame, list, at, &registers, register == 0x22F),
                    }
                    return;
                }
                let state = format!(
                    "\"at\":\"{at:08X}\",\"target\":\"{:08X}\",\"viewport\":[{},{}],\"count\":{},\"indexed\":{},\"geometry_shader\":{},\"color_write\":{},\"texture\":\"{:08X}\"",
                    registers[0x11D] << 3,
                    half_float(registers[0x41]),
                    half_float(registers[0x43]),
                    registers[0x228],
                    register == 0x22F,
                    registers[0x229] & 3 == 2,
                    registers[0x107] >> 8 & 0xF,
                    registers[0x85] << 3
                );
                count += 1;
                match self
                    .draws
                    .get(&at)
                    .filter(|draw| draw.count == registers[0x228])
                {
                    Some(draw) => {
                        owned += 1;
                        let world = draw
                            .world
                            .map_or("null".into(), |world| format!("{world:?}"));
                        let offset = draw
                            .offset
                            .map_or("null".into(), |offset| format!("{offset:?}"));
                        println!(
                            "owner {{\"event\":\"draw\",\"frame\":{frame},\"list\":{list},{state},\"eye\":\"{}\",\"recorded\":{},\"submesh\":{},\"source\":\"{:08X}\",{},\"world\":{world},\"offset\":{offset}}}",
                            if eye.is_empty() { draw.eye } else { eye },
                            draw.owner.frame,
                            draw.submesh,
                            draw.source,
                            draw.owner.json
                        );
                        if let Some((resources, resource)) = self.resources.as_mut().zip(draw.resource.as_ref()) {
                            resources.draw(system, frame, list, at, resource, draw.submesh, &draw.palette, &registers);
                        } else if let Some(resources) = &mut self.resources {
                            resources.unowned(system, frame, list, at, &registers, register == 0x22F);
                        }
                    }
                    None => {
                        println!("owner {{\"event\":\"draw\",\"frame\":{frame},\"list\":{list},{state},\"model\":null}}");
                        if let Some(resources) = &mut self.resources {
                            resources.unowned(system, frame, list, at, &registers, register == 0x22F);
                        }
                    }
                }
            },
        );
        say!(self,
            "owner {{\"event\":\"kicked\",\"frame\":{frame},\"list\":{list},\"start\":\"{start:08X}\",\"bytes\":{size},\"draws\":{count},\"owned\":{owned},\"jumps\":{jumps}}}"
        );
        if let Some(resources) = &mut self.resources {
            resources.list_done(&targets);
        }
        self.registers = Some(registers);
        self.kicked.push_back(count);
    }

    fn generation(&self, model: u32) -> u32 {
        self.generations.get(&model).copied().unwrap_or(0)
    }

    fn forget(&mut self, start: u32, end: u32) {
        if start < end {
            let stale: Vec<u32> = self.draws.range(start..end).map(|(&at, _)| at).collect();
            for at in stale {
                self.draws.remove(&at);
            }
        }
    }
}

/// Call `write` with each register write (register, value, byte mask, address of the command) from start to end.
/// A jump to another list goes on there if `follow` turns its physical address into a guest one.
pub(super) fn walk(
    start: u32,
    end: u32,
    read: impl Fn(u32) -> Option<u32>,
    follow: impl Fn(u32) -> Option<u32>,
    mut write: impl FnMut(usize, u32, u32, u32),
) {
    let (mut at, mut end) = (start, end);
    // sizes and addresses of the two jump channels, 238..23B
    let mut channels = [0; 4];
    let mut jumps = 0;
    while at.checked_add(8).is_some_and(|next| next <= end) {
        let (Some(first), Some(header)) = (read(at), read(at + 4)) else {
            return;
        };
        let register = (header & 0xFFFF) as usize;
        let mask = header >> 16 & 0xF;
        let extra = header >> 20 & 0xFF;
        let consecutive = header >> 31 != 0;
        let mut jump = None;
        for i in 0..=extra {
            let Some(value) = (if i == 0 {
                Some(first)
            } else {
                read(at + 4 + i * 4)
            }) else {
                return;
            };
            let register = if consecutive {
                register + i as usize
            } else {
                register
            };
            match register {
                0x238..=0x23B => channels[register - 0x238] = value,
                0x23C | 0x23D => jump = Some(register - 0x23C),
                _ => {}
            }
            write(register, value, mask, at);
        }
        // each command is padded to two words
        at += 8 + extra.next_multiple_of(2) * 4;
        if let Some(target) =
            jump.and_then(|channel| follow((channels[channel + 2] & 0x1FFF_FFFF) * 8))
        {
            at = target;
            end = target.saturating_add((channels[jump.unwrap_or(0)] & 0x1F_FFFF) * 8);
            jumps += 1;
            if jumps > 0x1000 {
                return;
            }
        }
    }
}

const BYTE_MASKS: [u32; 16] = [
    0x0000_0000, 0x0000_00FF, 0x0000_FF00, 0x0000_FFFF,
    0x00FF_0000, 0x00FF_00FF, 0x00FF_FF00, 0x00FF_FFFF,
    0xFF00_0000, 0xFF00_00FF, 0xFF00_FF00, 0xFF00_FFFF,
    0xFFFF_0000, 0xFFFF_00FF, 0xFFFF_FF00, 0xFFFF_FFFF,
];

/// Keep a register's value. True if the write starts a draw.
#[inline]
pub(super) fn write_register(registers: &mut [u32], register: usize, value: u32, mask: u32) -> bool {
    let Some(slot) = registers.get_mut(register) else {
        return false;
    };
    let bits = BYTE_MASKS[(mask & 0xF) as usize];
    *slot = (*slot & !bits) | (value & bits);
    register == 0x22E || register == 0x22F
}

/// The GPU's 24-bit float, as a viewport's half size, doubled into pixels.
pub(super) fn half_float(value: u32) -> f32 {
    let value = value & 0xFF_FFFF;
    if value & 0x7F_FFFF == 0 {
        return 0.0;
    }
    f32::from_bits((value >> 23) << 31 | ((value >> 16 & 0x7F) + 64) << 23 | (value & 0xFFFF) << 7)
        * 2.0
}

/// where the program sees a physical address
pub(super) fn physical(system: &System, address: u32) -> u32 {
    zakuro_core::services::gsp::physical_to_virtual(system, address)
}

fn slots(start: Option<u32>, end: Option<u32>, step: usize) -> impl Iterator<Item = u32> {
    let (start, end) = (start.unwrap_or(0), end.unwrap_or(0));
    // no scene seen has a hundred models, a bad pointer pair must not run for long
    (start..end.max(start)).step_by(step).take(512)
}

pub(super) fn floats<const N: usize>(system: &System, address: u32) -> Option<[f32; N]> {
    let mut values = [0.0; N];
    for (i, value) in values.iter_mut().enumerate() {
        *value = f32::from_bits(
            system
                .memory
                .plain_read32(address.checked_add(i as u32 * 4)?)?,
        );
    }
    values
        .iter()
        .all(|value| value.is_finite())
        .then_some(values)
}

/// a resource's pointers count from where they are, 0 is none
pub(super) fn relative(system: &System, address: u32) -> u32 {
    system
        .memory
        .plain_read32(address)
        .filter(|&offset| offset != 0)
        .map_or(0, |offset| address.wrapping_add(offset))
}

/// the name of a DICT's entry, the DICT's pointer being at address
fn entry(system: &System, address: u32, index: u32) -> String {
    let dict = relative(system, address);
    if system.memory.plain_read32(dict) != Some(u32::from_le_bytes(*b"DICT"))
        || system
            .memory
            .plain_read32(dict + 8)
            .is_none_or(|count| index >= count)
    {
        return String::new();
    }
    text(system, relative(system, dict + 0x1C + index * 16 + 8))
}

pub(super) fn text(system: &System, address: u32) -> String {
    let byte = |address: u32| {
        system
            .memory
            .plain_read32(address & !3)
            .map(|word| word.to_le_bytes()[(address & 3) as usize])
    };
    if address == 0 {
        return String::new();
    }
    (0..64)
        .map_while(|i| byte(address.wrapping_add(i)).filter(|&c| c != 0))
        .map(|c| {
            if c.is_ascii_graphic() && c != b'"' && c != b'\\' {
                c as char
            } else {
                '?'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(words: &[u32]) -> impl Fn(u32) -> Option<u32> + '_ {
        |address| words.get((address / 4) as usize).copied()
    }

    #[test]
    fn walks_padded_bursts_and_finds_the_draw() {
        // count, then a run of three words over 0x100.., then a draw
        let words = [891, 0x000F_0228, 7, 0x802F_0100, 8, 9, 1, 0x000F_022F];
        let mut registers = vec![0; 0x300];
        let mut draws = Vec::new();
        walk(
            0,
            32,
            read(&words),
            |_| None,
            |register, value, mask, at| {
                if write_register(&mut registers, register, value, mask) {
                    draws.push((at, registers[0x228]));
                }
            },
        );
        assert_eq!(draws, [(24, 891)]);
        assert_eq!(registers[0x100..0x103], [7, 8, 9]);
    }

    #[test]
    fn the_probe_looks_at_each_of_its_sites() {
        assert!(SITES.iter().all(|&(site, _)| is_site(site) && !is_site(site + 2)));
    }

    /// The probe once took the memory copy at 0x003D914C for a list. Its size was then the copy's source, a VRAM
    /// address, and loads froze for up to seconds while hundreds of megabytes were read as commands.
    #[test]
    fn a_memory_copy_is_not_a_list() {
        let mut registers = [0; 16];
        (registers[0], registers[1], registers[2]) = (0x1400_0000, 0x1F00_0000, 0x4000);
        registers[15] = 0x003D_914C;
        assert!(!is_site(registers[15]) && list_given(&registers).is_none());
        registers[15] = KICK;
        assert_eq!(list_given(&registers), Some((0x1400_0000, 0x1F00_0000)));
    }

    #[test]
    fn a_mask_keeps_the_other_bytes() {
        let mut registers = vec![0x1122_3344; 0x300];
        write_register(&mut registers, 0x40, 0xAABB_CCDD, 0b0101);
        assert_eq!(registers[0x40], 0x11BB_33DD);
    }

    #[test]
    fn a_list_cut_short_stops() {
        let words = [0, 0x00FF_022F, 1];
        let mut writes = 0;
        walk(0, 0x100, read(&words), |_| None, |_, _, _, _| writes += 1);
        assert_eq!(writes, 2);
    }

    #[test]
    fn a_jump_goes_on_in_the_other_list_and_back() {
        // at 0: jump through channel 0 to 32, which draws and jumps through channel 1 back to 24, which draws
        let mut words = vec![
            4,
            0x000F_0238,
            32 / 8,
            0x000F_023A,
            1,
            0x000F_023C,
            1,
            0x000F_022F,
        ];
        words.extend([
            1,
            0x000F_0239,
            24 / 8,
            0x000F_023B,
            1,
            0x000F_022E,
            1,
            0x000F_023D,
        ]);
        let mut draws = Vec::new();
        walk(0, 32, read(&words), Some, |register, _, _, at| {
            if register == 0x22E || register == 0x22F {
                draws.push(at);
            }
        });
        assert_eq!(draws, [48, 24]);
        // while an element is recorded only its own commands count
        draws.clear();
        walk(
            0,
            32,
            read(&words),
            |_| None,
            |register, _, _, at| {
                if register == 0x22E || register == 0x22F {
                    draws.push(at);
                }
            },
        );
        assert_eq!(draws, [24]);
    }

    fn draw(order: u64) -> Draw {
        Draw {
            owner: std::rc::Rc::new(Owner {
                frame: order,
                ..Owner::default()
            }),
            submesh: 0,
            source: 0,
            count: 3,
            world: None,
            palette: Default::default(),
            resource: None,
            offset: None,
            eye: "",
        }
    }

    #[test]
    fn a_copy_keeps_owners_and_replaces_what_was_there() {
        let mut owners = Owners::default();
        owners.draws.insert(0x110, draw(1));
        owners.draws.insert(0x120, draw(2));
        owners.draws.insert(0x218, draw(9)); // left from an earlier frame
        owners.eye = "left";
        owners.copy(0, 0x100, 0x200, 0x40);
        let got: Vec<_> = owners
            .draws
            .range(0x200..)
            .map(|(&at, draw)| (at, draw.owner.frame, draw.eye))
            .collect();
        assert_eq!(got, [(0x210, 1, "left"), (0x220, 2, "left")]);
        // the saved list stays, the other Eye copies it next
        assert_eq!(owners.draws.range(..0x200).count(), 2);
    }

    #[test]
    fn viewport_sizes_come_out_in_pixels() {
        assert_eq!(half_float(0x45E000), 240.0);
        assert_eq!(half_float(0x469000), 400.0);
    }
}
