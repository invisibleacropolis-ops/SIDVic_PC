//! MIDI: the parser (bytes to events), and later the emulated C64 MIDI cartridge and
//! the clock.

pub mod cartridge;
pub mod clock;
pub mod parser;

pub use parser::{Event, Parser, Source};
