//! Where each mesh of a picture was in the picture before, for motion vectors.
//!
//! The tracker takes an address alone as no proof that an object is still the same. A model's address
//! together with how often one was made there is one, so that is what links two pictures here. Only the
//! last picture is kept, with its poses, which the tracker does not have.

use std::collections::HashMap;
use std::rc::Rc;

use crate::feed::MeshDraw;

/// The model, its asset, and the part of which mesh. The pass is no help, as its number goes up all the time.
type Key = ((u32, u32), u32, u64, usize);

fn key(draw: &MeshDraw) -> Key {
    (draw.model, draw.asset, draw.mesh.0, draw.submesh)
}

/// Where a mesh was, and its bones.
#[derive(Clone, Debug, PartialEq)]
pub struct Pose {
    pub world: [f32; 12],
    pub palette: Rc<Vec<[f32; 12]>>,
}

/// The poses of one picture.
#[derive(Default)]
pub struct History {
    tick: u64,
    poses: HashMap<Key, Vec<Pose>>,
}

impl History {
    /// The tick of the picture that this is of. It means nothing before there is one.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Where each of these was. A model can draw the same part several times, which are then told apart by
    /// their order. If there are not as many as before, nobody knows which is missing, and none has a past.
    pub fn before(&self, draws: &[MeshDraw]) -> Vec<Option<&Pose>> {
        let mut counts = HashMap::<Key, usize>::new();
        for draw in draws {
            *counts.entry(key(draw)).or_default() += 1;
        }
        let mut seen = HashMap::<Key, usize>::new();
        let find = |draw: &MeshDraw| {
            let key = key(draw);
            let place = seen.entry(key).or_default();
            *place += 1;
            let poses = self.poses.get(&key).filter(|poses| poses.len() == counts[&key])?;
            let pose = poses.get(*place - 1)?;
            (pose.palette.len() == draw.palette.len()).then_some(pose)
        };
        draws.iter().map(find).collect()
    }

    /// Takes a picture in place of the last one.
    pub fn keep(&mut self, tick: u64, draws: &[MeshDraw]) {
        self.tick = tick;
        self.poses.clear();
        for draw in draws {
            let palette = Rc::clone(&draw.palette);
            self.poses.entry(key(draw)).or_default().push(Pose { world: draw.world, palette });
        }
    }

    pub fn forget(&mut self) {
        self.poses.clear();
    }
}
