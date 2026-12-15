//! What the machine stores on its drive: the patch file (`patchfile`).

mod patchfile;
mod varint;

pub use patchfile::{ChipSetup, MAX_CHIP_VALUES, MAX_PATCH_BYTES, PatchFile, decode, encode};
