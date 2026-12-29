//! Owned data crossing the simulation/presentation boundary. No guest pointers.
#![forbid(unsafe_code)]

pub mod convert;
pub mod effect;
pub mod filter;
pub mod flare;
pub mod geometry;
pub mod ground;
pub mod identity;
pub mod lifetime;
pub mod lighting;
pub mod material;
pub mod mesh;
pub mod overlay;
pub mod replacement;
pub mod scene;
pub mod sprite;
pub mod surface;
pub mod ui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Battle {
    Air,
    Land,
}

/// One continuous camera shot. Advance the generation on loads, cuts and rewinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shot {
    pub generation: u64,
    pub battle: Battle,
}

/// Unconverted 3x4 view and 4x4 projection in submission order.
/// The adapter must identify the view and coordinate convention before rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSample {
    pub shot: Shot,
    pub tick: u64,
    pub view: [f32; 12],
    pub projection: [f32; 16],
}

/// One history per eye, advanced on simulation ticks, never presentation repeats.
#[derive(Default)]
pub struct CameraHistory {
    latest: Option<CameraSample>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct NonFiniteMatrix;

impl CameraHistory {
    pub fn reset(&mut self) {
        self.latest = None;
    }

    /// Only adjacent samples in the same shot can contribute to motion.
    pub fn push(&mut self, current: CameraSample) -> Result<Option<CameraSample>, NonFiniteMatrix> {
        if !current
            .view
            .iter()
            .chain(&current.projection)
            .all(|x| x.is_finite())
        {
            self.reset();
            return Err(NonFiniteMatrix);
        }
        Ok(self.latest.replace(current).filter(|old| {
            old.shot == current.shot && old.tick.checked_add(1) == Some(current.tick)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(tick: u64, battle: Battle, generation: u64) -> CameraSample {
        CameraSample {
            shot: Shot { generation, battle },
            tick,
            view: [1.; 12],
            projection: [1.; 16],
        }
    }

    #[test]
    fn transition_and_cut_discard_history() {
        let mut history = CameraHistory::default();
        let air = sample(8, Battle::Air, 1);
        assert_eq!(history.push(air), Ok(None));
        assert_eq!(history.push(sample(9, Battle::Air, 1)), Ok(Some(air)));
        let land = sample(10, Battle::Land, 1);
        assert_eq!(history.push(land), Ok(None));
        assert_eq!(history.push(sample(11, Battle::Land, 1)), Ok(Some(land)));
        assert_eq!(history.push(sample(12, Battle::Land, 2)), Ok(None));
        history.reset();
        assert_eq!(history.push(sample(13, Battle::Land, 2)), Ok(None));
    }

    #[test]
    fn invalid_and_discontinuous_samples_break_history() {
        let mut history = CameraHistory::default();
        for tick in [1, 1, 4, 2, u64::MAX, 0] {
            assert_eq!(history.push(sample(tick, Battle::Air, 1)), Ok(None));
        }
        let mut bad = sample(1, Battle::Air, 1);
        bad.projection[3] = f32::NAN;
        assert_eq!(history.push(bad), Err(NonFiniteMatrix));
        assert_eq!(history.push(sample(1, Battle::Air, 1)), Ok(None));
    }
}
