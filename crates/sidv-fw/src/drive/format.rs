//! The drive header, the partition table, and formatting.

use super::{BLOCK, BlockDevice, DriveError, PartitionInfo, PartitionKind, fs, get_u32, put_u32};

const MAGIC: &[u8; 6] = b"SIDVHD";
const VERSION: u8 = 1;
/// Partition table: 8 slots of 28 bytes from byte 16 (name 16, type, first, blocks).
const TABLE: usize = 16;
const SLOT: usize = 28;
/// PATCHES gets 16,384 blocks (4 MB), at most a quarter of a small drive.
const PATCHES_BLOCKS: u32 = 16_384;

/// Format the whole drive: the header, PATCHES, and DATA on the rest.
pub fn format(dev: &mut impl BlockDevice) -> Result<(), DriveError> {
    let total = dev.blocks();
    if total < 64 {
        return Err(DriveError::TooLarge);
    }
    let patches = PATCHES_BLOCKS.min((total - 1) / 4);
    if total - 1 - patches > fs::MAX_PARTITION_BLOCKS { return Err(DriveError::TooLarge); }
    let parts = [
        PartitionInfo { name: name16("PATCHES"), kind: PartitionKind::Patches, first: 1, blocks: patches },
        PartitionInfo { name: name16("DATA"), kind: PartitionKind::Data, first: 1 + patches, blocks: total - 1 - patches },
    ];
    let mut h = [0u8; BLOCK];
    h[..6].copy_from_slice(MAGIC);
    h[6] = VERSION;
    put_u32(&mut h, 8, total);
    for (i, p) in parts.iter().enumerate() {
        let s = TABLE + i * SLOT;
        h[s..s + 16].copy_from_slice(&p.name);
        h[s + 16] = match p.kind {
            PartitionKind::Patches => 1,
            PartitionKind::Data => 2,
        };
        put_u32(&mut h, s + 20, p.first);
        put_u32(&mut h, s + 24, p.blocks);
        fs::format_partition(dev, p)?;
    }
    dev.write(0, &h)?;
    dev.flush()
}

/// The partition table.
pub fn partitions(dev: &mut impl BlockDevice) -> Result<[Option<PartitionInfo>; 8], DriveError> {
    let mut h = [0u8; BLOCK];
    dev.read(0, &mut h)?;
    if &h[..6] != MAGIC {
        return Err(DriveError::NotFormatted);
    }
    if h[6] != VERSION {
        return Err(DriveError::Corrupt);
    }
    if get_u32(&h, 8) != dev.blocks() { return Err(DriveError::Corrupt); }
    let mut out = [None; 8];
    for (i, slot) in out.iter_mut().enumerate() {
        let s = TABLE + i * SLOT;
        let kind = match h[s + 16] {
            1 => PartitionKind::Patches,
            2 => PartitionKind::Data,
            0 if h[s..s + SLOT].iter().all(|&b| b == 0) => continue,
            _ => return Err(DriveError::Corrupt),
        };
        let mut name = [0u8; 16];
        name.copy_from_slice(&h[s..s + 16]);
        let (first, blocks) = (get_u32(&h, s + 20), get_u32(&h, s + 24));
        if first == 0 || blocks <= 2 + blocks.div_ceil(2048) || blocks > fs::MAX_PARTITION_BLOCKS
            || u64::from(first) + u64::from(blocks) > u64::from(dev.blocks()) {
            return Err(DriveError::Corrupt);
        }
        *slot = Some(PartitionInfo { name, kind, first, blocks });
    }
    for (i, a) in out.iter().enumerate().filter_map(|(i, p)| p.map(|p| (i, p))) {
        for b in out[..i].iter().flatten() {
            if a.first < b.first + b.blocks && b.first < a.first + a.blocks { return Err(DriveError::Corrupt); }
        }
    }
    Ok(out)
}

/// The first partition of `kind`.
pub fn find(dev: &mut impl BlockDevice, kind: PartitionKind) -> Result<PartitionInfo, DriveError> {
    partitions(dev)?.into_iter().flatten().find(|p| p.kind == kind).ok_or(DriveError::NotFound)
}

fn name16(s: &str) -> [u8; 16] {
    let mut n = [0u8; 16];
    n[..s.len()].copy_from_slice(s.as_bytes());
    n
}
