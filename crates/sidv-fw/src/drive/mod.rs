//! The machine's hard drive: a block device split into partitions, each with a
//! native C64-style file system (`fs`). Built on the CMD HD's foundation (partitions,
//! 256-byte blocks, linked block chains, a block allocation map, directories of
//! fixed entries, sub-directories) and evolved as our own: 32-bit block numbers for a
//! 100 MB drive, 24-character names, our own file types.
//!
//! Block 0 of the drive is its header (magic, version, block count, partition table).
//! Every number is little-endian; block numbers inside a partition are relative to
//! its first block.

mod format;
pub mod fs;

pub use format::{find, format, partitions};

pub const BLOCK: usize = 256;

/// A drive: blocks of `BLOCK` bytes (an image file in the app, memory in tests).
pub trait BlockDevice {
    fn blocks(&self) -> u32;
    fn read(&mut self, block: u32, buf: &mut [u8; BLOCK]) -> Result<(), DriveError>;
    fn write(&mut self, block: u32, buf: &[u8; BLOCK]) -> Result<(), DriveError>;
    /// Request a durability barrier for all preceding writes. Actual power-loss
    /// guarantees depend on the device, host filesystem and storage hardware.
    fn flush(&mut self) -> Result<(), DriveError>;
    /// Observation boundary for real-device recovery diagnostics. Implementations
    /// must not change I/O semantics; normally this is a no-op.
    fn checkpoint(&mut self, _phase: &'static str) -> Result<(), DriveError> { Ok(()) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveError {
    InvalidField(&'static str),
    Io,
    NotFormatted,
    Corrupt,
    Full,
    NotFound,
    Exists,
    BadName,
    NotEmpty,
    TooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartitionKind {
    Patches,
    Data,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartitionInfo {
    pub name: [u8; 16],
    pub kind: PartitionKind,
    /// The partition's first block on the drive, and its size in blocks.
    pub first: u32,
    pub blocks: u32,
}

pub(crate) fn get_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub(crate) fn put_u32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
