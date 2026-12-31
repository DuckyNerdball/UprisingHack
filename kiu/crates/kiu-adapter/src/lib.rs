//! Makes scenes of what the probe in kiutrace sees the game draw.
//!
//! It knows the game's registers and addresses as numbers but never reads its memory. A capture's lines and the running
//! game go through the same rules, so what holds for one holds for the other.
//! docs/reconstruction/r5-live.md explains the live side.

pub mod effects;
pub mod environment;
pub mod feed;
pub mod motion;

pub type Failure = Box<dyn std::error::Error>;
