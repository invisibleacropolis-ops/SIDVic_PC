//! The native file system of a partition.

use sidv_fw::drive::fs::{FileKind, Fs};
use sidv_fw::drive::{BLOCK, BlockDevice, DriveError, PartitionKind, find, format};

/// A drive in memory; with a write budget, it fails once the budget is spent.
struct Mem {
    blocks: Vec<[u8; BLOCK]>,
    budget: Option<usize>,
}

impl Mem {
    fn new(n: usize) -> Self {
        let mut m = Self { blocks: vec![[0; BLOCK]; n], budget: None };
        format(&mut m).unwrap();
        m
    }
}

impl BlockDevice for Mem {
    fn blocks(&self) -> u32 {
        self.blocks.len() as u32
    }
    fn read(&mut self, block: u32, buf: &mut [u8; BLOCK]) -> Result<(), DriveError> {
        *buf = *self.blocks.get(block as usize).ok_or(DriveError::Io)?;
        Ok(())
    }
    fn write(&mut self, block: u32, buf: &[u8; BLOCK]) -> Result<(), DriveError> {
        if let Some(b) = &mut self.budget {
            if *b == 0 {
                return Err(DriveError::Io);
            }
            *b -= 1;
        }
        *self.blocks.get_mut(block as usize).ok_or(DriveError::Io)? = *buf;
        Ok(())
    }
    fn flush(&mut self) -> Result<(), DriveError> {
        Ok(())
    }
}

fn mount(m: &mut Mem) -> Fs<'_, Mem> {
    let p = find(m, PartitionKind::Patches).unwrap();
    Fs::mount(m, p).unwrap()
}

fn bytes(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

fn names(fs: &mut Fs<'_, Mem>, dir: sidv_fw::drive::fs::Dir) -> Vec<String> {
    let mut v = Vec::new();
    fs.list(dir, |e| v.push(e.name_str().to_string())).unwrap();
    v
}

#[test]
fn write_read_round_trip() {
    let mut m = Mem::new(4096);
    let mut fs = mount(&mut m);
    let root = fs.root();
    for (i, n) in [0usize, 1, 252, 253, 10_000].into_iter().enumerate() {
        let data = bytes(n, i as u8);
        let name = format!("FILE {n}");
        fs.write_file(root, &name, FileKind::Patch, &data, 7).unwrap();
        let mut out = vec![0u8; n + 10];
        let got = fs.read_file(root, &name, &mut out).unwrap();
        assert_eq!(&out[..got], &data[..], "{n} bytes");
    }
    let mut small = [0u8; 10];
    assert_eq!(fs.read_file(root, "FILE 10000", &mut small).unwrap_err(), DriveError::TooLarge);
    assert_eq!(fs.read_file(root, "NOPE", &mut small).unwrap_err(), DriveError::NotFound);
}

#[test]
fn folders() {
    let mut m = Mem::new(4096);
    let mut fs = mount(&mut m);
    let root = fs.root();
    let bass = fs.mkdir(root, "BASS").unwrap();
    fs.write_file(bass, "ACID", FileKind::Patch, b"303", 1).unwrap();
    let again = fs.open_dir(root, "BASS").unwrap();
    let mut out = [0u8; 8];
    assert_eq!(fs.read_file(again, "ACID", &mut out).unwrap(), 3);
    assert_eq!(names(&mut fs, root), ["BASS"]);
    let mut kinds = Vec::new();
    fs.list(root, |e| kinds.push(e.kind)).unwrap();
    assert_eq!(kinds, [FileKind::Dir]);
    assert_eq!(fs.mkdir(root, "BASS").unwrap_err(), DriveError::Exists);
}

#[test]
fn rename_and_delete_free_blocks() {
    let mut m = Mem::new(4096);
    let mut fs = mount(&mut m);
    let root = fs.root();
    let free = fs.free_blocks();
    fs.write_file(root, "A", FileKind::Patch, &bytes(1000, 1), 1).unwrap();
    assert_eq!(fs.free_blocks(), free - 4);
    fs.rename(root, "A", "B").unwrap();
    assert_eq!(names(&mut fs, root), ["B"]);
    fs.delete(root, "B").unwrap();
    assert_eq!(fs.free_blocks(), free);
    assert!(names(&mut fs, root).is_empty());
}

#[test]
fn many_files() {
    let mut m = Mem::new(8192);
    let mut fs = mount(&mut m);
    let root = fs.root();
    for i in 0..300 {
        fs.write_file(root, &format!("P{i:03}"), FileKind::Patch, &bytes(40, i as u8), 1).unwrap();
    }
    let n = names(&mut fs, root);
    assert_eq!(n.len(), 300);
    let mut out = [0u8; 64];
    assert_eq!(fs.read_file(root, "P299", &mut out).unwrap(), 40);
    assert_eq!(&out[..40], &bytes(40, 299u16 as u8)[..]);
}

#[test]
fn replace_keeps_one_file() {
    let mut m = Mem::new(4096);
    let mut fs = mount(&mut m);
    let root = fs.root();
    let free = fs.free_blocks();
    fs.write_file(root, "A", FileKind::Patch, &bytes(600, 1), 1).unwrap();
    fs.write_file(root, "A", FileKind::Patch, &bytes(100, 2), 2).unwrap();
    assert_eq!(names(&mut fs, root), ["A"]);
    let mut out = [0u8; 700];
    assert_eq!(fs.read_file(root, "A", &mut out).unwrap(), 100);
    assert_eq!(fs.free_blocks(), free - 1);
}

#[test]
fn full_partition_keeps_old_file() {
    let mut m = Mem::new(4096);
    let mut fs = mount(&mut m);
    let root = fs.root();
    fs.write_file(root, "A", FileKind::Patch, b"old", 1).unwrap();
    let free = fs.free_blocks();
    let huge = bytes(300_000, 3);
    assert_eq!(fs.write_file(root, "A", FileKind::Patch, &huge, 2).unwrap_err(), DriveError::Full);
    let mut out = [0u8; 8];
    assert_eq!(fs.read_file(root, "A", &mut out).unwrap(), 3);
    assert_eq!(&out[..3], b"old");
    assert_eq!(fs.free_blocks(), free, "nothing leaked");
}

#[test]
fn unclosed_entry_is_reclaimed() {
    let mut m = Mem::new(4096);
    let free = {
        let mut fs = mount(&mut m);
        let root = fs.root();
        fs.write_file(root, "KEEP", FileKind::Patch, b"keep", 1).unwrap();
        fs.free_blocks()
    };
    // A save interrupted after its entry and a data block were written.
    m.budget = Some(2);
    {
        let mut fs = mount(&mut m);
        let root = fs.root();
        assert_eq!(fs.write_file(root, "LOST", FileKind::Patch, &bytes(2000, 9), 1).unwrap_err(), DriveError::Io);
    }
    m.budget = None;
    let mut fs = mount(&mut m);
    let root = fs.root();
    assert_eq!(names(&mut fs, root), ["KEEP"]);
    assert_eq!(fs.free_blocks(), free);
}

#[test]
fn names_are_checked() {
    let mut m = Mem::new(4096);
    let mut fs = mount(&mut m);
    let root = fs.root();
    for bad in ["", "A NAME LONGER THAN 24 CHARS", "TAB\tHERE", "é"] {
        assert_eq!(fs.write_file(root, bad, FileKind::Patch, b"x", 1).unwrap_err(), DriveError::BadName, "{bad:?}");
    }
    fs.write_file(root, "EXACTLY 24 CHARACTERS OK", FileKind::Patch, b"x", 1).unwrap();
}

#[test]
fn delete_nonempty_folder_refused() {
    let mut m = Mem::new(4096);
    let mut fs = mount(&mut m);
    let root = fs.root();
    let d = fs.mkdir(root, "PADS").unwrap();
    fs.write_file(d, "WARM", FileKind::Patch, b"x", 1).unwrap();
    assert_eq!(fs.delete(root, "PADS").unwrap_err(), DriveError::NotEmpty);
    fs.delete(d, "WARM").unwrap();
    fs.delete(root, "PADS").unwrap();
}
