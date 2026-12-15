//! SID placement on the C64 bus: slots, valid base addresses.

use sidv_core::ChipConfig;

/// Most SID chips on one machine.
pub const MAX_SIDS: usize = 8;

/// Address of the first SID, always slot 0.
pub const PRIMARY_SID_BASE: u16 = 0xD400;

/// One SID chip: where it sits on the bus and how it is built.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidSlot {
    /// Base address of the 32-byte register window.
    pub base: u16,
    /// Chip configuration passed to `sidv-core`.
    pub chip: ChipConfig,
}

/// Whether `base` is a valid address for an extra SID: `$D420-$D7E0` or
/// `$DE00-$DFE0`, aligned to 32 bytes. Slot 0 is always `$D400` and is not an
/// "extra" base.
pub fn valid_sid_base(base: u16) -> bool {
    base.is_multiple_of(0x20) && ((0xD420..=0xD7E0).contains(&base) || (0xDE00..=0xDFE0).contains(&base))
}
