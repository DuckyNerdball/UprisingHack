//! Follows what the running game draws and makes scenes of it with kiu-adapter. All reads of the game's memory are here,
//! and it writes nothing. `kiutrace` and the port's native preview use it.
//! docs/reconstruction/r5-live.md explains it.

pub mod compose;
pub mod kept;
pub mod live;
pub mod overlay;
pub mod owners;
pub mod resources;
pub mod sprites;
pub mod watch;

use zakuro_core::System;
