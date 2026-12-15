//! Programmer-visible 6502 registers and status-flag bits.

/// Carry.
pub const FLAG_C: u8 = 0x01;
/// Zero.
pub const FLAG_Z: u8 = 0x02;
/// Interrupt disable.
pub const FLAG_I: u8 = 0x04;
/// Decimal mode.
pub const FLAG_D: u8 = 0x08;
/// Break. Not a real flip-flop: set only in the byte pushed by PHP/BRK.
pub const FLAG_B: u8 = 0x10;
/// Unused bit 5; always reads as 1.
pub const FLAG_U: u8 = 0x20;
/// Overflow.
pub const FLAG_V: u8 = 0x40;
/// Negative.
pub const FLAG_N: u8 = 0x80;

/// The 6502 register file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Registers {
    /// Accumulator.
    pub a: u8,
    /// X index.
    pub x: u8,
    /// Y index.
    pub y: u8,
    /// Stack pointer (low byte of an address in page 1).
    pub sp: u8,
    /// Program counter.
    pub pc: u16,
    /// Processor status (`FLAG_*` bits).
    pub p: u8,
}
