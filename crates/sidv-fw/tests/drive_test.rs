//! The machine's hard drive: block device and format.

use sidv_fw::drive::{BLOCK, BlockDevice, DriveError, PartitionKind, find, format, partitions};

/// A drive in memory.
pub struct MemDevice(pub Vec<[u8; BLOCK]>);

impl BlockDevice for MemDevice {
    fn blocks(&self) -> u32 {
        self.0.len() as u32
    }
    fn read(&mut self, block: u32, buf: &mut [u8; BLOCK]) -> Result<(), DriveError> {
        *buf = *self.0.get(block as usize).ok_or(DriveError::Io)?;
        Ok(())
    }
    fn write(&mut self, block: u32, buf: &[u8; BLOCK]) -> Result<(), DriveError> {
        *self.0.get_mut(block as usize).ok_or(DriveError::Io)? = *buf;
        Ok(())
    }
    fn flush(&mut self) -> Result<(), DriveError> {
        Ok(())
    }
}

#[test]
fn format_lays_out_two_partitions() {
    let mut d = MemDevice(vec![[0; BLOCK]; 409_600]);
    format(&mut d).unwrap();
    let parts = partitions(&mut d).unwrap();
    let p = parts[0].unwrap();
    assert_eq!((p.kind, p.first, p.blocks), (PartitionKind::Patches, 1, 16_384));
    assert_eq!(&p.name[..7], b"PATCHES");
    let q = parts[1].unwrap();
    assert_eq!((q.kind, q.first, q.blocks), (PartitionKind::Data, 16_385, 409_600 - 16_385));
    assert!(parts[2..].iter().all(Option::is_none));
    assert_eq!(find(&mut d, PartitionKind::Data).unwrap(), q);
}

#[test]
fn unformatted_is_reported() {
    let mut d = MemDevice(vec![[0; BLOCK]; 1024]);
    assert_eq!(partitions(&mut d).unwrap_err(), DriveError::NotFormatted);
}

#[test]
fn small_device() {
    let mut d = MemDevice(vec![[0; BLOCK]; 4096]);
    format(&mut d).unwrap();
    let p = find(&mut d, PartitionKind::Patches).unwrap();
    assert_eq!(p.blocks, 4095 / 4);
    let q = find(&mut d, PartitionKind::Data).unwrap();
    assert_eq!(q.first + q.blocks, 4096);
}
