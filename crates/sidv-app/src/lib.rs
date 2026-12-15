//! SIDVicious desktop app: a realtime SID player that runs the SIDVicious
//! emulation (sidv-c64 machine + sidv-core chips) end to end.

pub mod audio;
pub mod engine;
pub mod configuration;
pub mod input;
pub mod playlist;
pub mod setup;
pub mod app;
pub mod debug;
pub mod knob;
pub mod library;
pub mod library_ui;
pub mod midi_bar;
pub mod modview;
pub mod midi_io;
#[cfg(windows)]
mod midi2_bindings;
pub mod synth;
pub mod tables;
pub mod virtual_port;
pub mod pixel;
pub mod theme;
pub mod chip_setup;
