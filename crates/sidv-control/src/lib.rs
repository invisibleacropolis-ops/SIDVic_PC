//! SIDVicious control layer: SID parameters and their register mapping, and the
//! realtime command path between a UI (or MIDI, VST host, hardware panel) and the
//! audio engine. `no_std` + `alloc` so the same mapping can run on embedded targets.

#![no_std]

extern crate alloc;

pub mod param;
pub mod command;
pub mod panel;
pub mod voice;
