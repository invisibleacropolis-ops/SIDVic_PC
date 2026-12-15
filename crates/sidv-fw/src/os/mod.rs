//! The SIDVicious OS: per SID the voice control, filter envelope, four LFOs with
//! their routing and three tracker tables (`engine`, `patch`). Its first feature set
//! was shaped after the Elektron SidStation (roadmap Phase 5); from here it grows on
//! its own.

pub mod curves;
pub mod engine;
pub mod env;
pub mod modulation;
pub mod patch;
pub mod rack;
pub mod sync;

pub use engine::Engine;
pub use patch::Patch;
