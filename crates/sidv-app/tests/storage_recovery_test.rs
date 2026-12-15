//! Recovery checks use the shipped filesystem and real, disposable ImageDevice files.
use sidv_app::library::ImageDevice;
use sidv_fw::drive::fs::{Dir, FileKind, Fs};
use sidv_fw::drive::{BLOCK, BlockDevice, DriveError, PartitionInfo, PartitionKind, find};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

static SERIAL: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let unique = format!("sidv-h02-{}-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
            SERIAL.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn image(&self) -> PathBuf { self.0.join("disposable.img") }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        // Only files created by this test; no recursive deletion or external drive path.
        for name in ["disposable.img", "checkpoint"] {
            let _ = std::fs::remove_file(self.0.join(name));
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn seeded() -> (Scratch, ImageDevice, PartitionInfo, u32) {
    let scratch = Scratch::new();
    let mut dev = ImageDevice::open_or_create(&scratch.image()).unwrap();
    let part = find(&mut dev, PartitionKind::Patches).unwrap();
    let root = {
        let mut fs = Fs::mount(&mut dev, part).unwrap();
        let root = fs.root();
        fs.write_file(root, "SAVED", FileKind::Patch, b"old generation", 1).unwrap();
        root.0
    };
    (scratch, dev, part, root)
}

#[test]
fn ambiguous_closed_duplicates_are_diagnosed() {
    let (_scratch, mut dev, part, root) = seeded();
    {
        let mut fs = Fs::mount(&mut dev, part).unwrap();
        fs.write_file(Dir(root), "OTHER", FileKind::Patch, b"new generation", 2).unwrap();
    }
    // The old save window left two closed entries of the same name. Recreate that
    // exact on-disk condition, retaining two independent, valid data chains.
    let mut block = [0; BLOCK];
    dev.read(part.first + root, &mut block).unwrap();
    let name = block[14..38].to_vec();
    block[50..74].copy_from_slice(&name);
    dev.write(part.first + root, &block).unwrap();
    dev.flush().unwrap();
    assert!(matches!(Fs::mount(&mut dev, part), Err(DriveError::Corrupt)),
        "ambiguous closed generations must not silently choose the first entry");
}

#[test]
fn unreferenced_allocation_is_reclaimed_on_mount() {
    let (_scratch, mut dev, part, _) = seeded();
    let free = Fs::mount(&mut dev, part).unwrap().free_blocks();
    let orphan = part.blocks - 1;
    let mut bam = [0; BLOCK];
    let bam_block = part.first + 1 + orphan / 2048;
    dev.read(bam_block, &mut bam).unwrap();
    let bit = orphan % 2048;
    assert_eq!(bam[(bit / 8) as usize] & (1 << (bit % 8)), 0);
    bam[(bit / 8) as usize] |= 1 << (bit % 8);
    dev.write(bam_block, &bam).unwrap();
    let mut header = [0; BLOCK];
    dev.read(part.first, &mut header).unwrap();
    header[40..44].copy_from_slice(&(free - 1).to_le_bytes());
    dev.write(part.first, &header).unwrap();
    dev.flush().unwrap();
    assert_eq!(Fs::mount(&mut dev, part).unwrap().free_blocks(), free);
}

// Observation only: every read, write and durability barrier goes through the
// shipped ImageDevice unchanged. The parent terminates the actual writer process.
struct ObservedImage {
    image: ImageDevice,
    phase: String,
    marker: PathBuf,
}
impl BlockDevice for ObservedImage {
    fn blocks(&self) -> u32 { self.image.blocks() }
    fn read(&mut self, b: u32, out: &mut [u8; BLOCK]) -> Result<(), DriveError> { self.image.read(b, out) }
    fn write(&mut self, b: u32, data: &[u8; BLOCK]) -> Result<(), DriveError> { self.image.write(b, data) }
    fn flush(&mut self) -> Result<(), DriveError> { self.image.flush() }
    fn checkpoint(&mut self, phase: &'static str) -> Result<(), DriveError> {
        if phase == self.phase {
            std::fs::write(&self.marker, phase).unwrap();
            let deadline = Instant::now() + Duration::from_secs(8);
            while Instant::now() < deadline { std::thread::sleep(Duration::from_millis(5)); }
            panic!("parent failed to terminate writer at {phase}");
        }
        Ok(())
    }
}

fn new_payload() -> Vec<u8> { (0..3000).map(|n| (n as u8).wrapping_mul(37)).collect() }

#[test]
#[ignore = "child-process entry point, exercised by the crash tests with --ignored"]
fn storage_child() {
    let image = std::env::var_os("SIDV_H02_CHILD_IMAGE").expect("child image supplied by crash test");
    let path = PathBuf::from(image);
    let mut dev = ObservedImage {
        image: ImageDevice::open_or_create(&path).unwrap(),
        phase: std::env::var("SIDV_H02_CHILD_PHASE").unwrap(),
        marker: path.parent().unwrap().join("checkpoint"),
    };
    let part = find(&mut dev, PartitionKind::Patches).unwrap();
    let mut fs = Fs::mount(&mut dev, part).unwrap();
    if std::env::var("SIDV_H02_CHILD_MODE").unwrap() == "write" {
        let root = fs.root();
        let name = std::env::var("SIDV_H02_CHILD_NAME").unwrap();
        fs.write_file(root, &name, FileKind::Patch, &new_payload(), 2).unwrap();
    }
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
}

fn terminate_at(scratch: &Scratch, phase: &str, name: &str, mode: &str) {
    let marker = scratch.0.join("checkpoint");
    if marker.exists() { std::fs::remove_file(&marker).unwrap(); }
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "storage_child", "--ignored", "--nocapture"])
        .env("SIDV_H02_CHILD_IMAGE", scratch.image())
        .env("SIDV_H02_CHILD_PHASE", phase)
        .env("SIDV_H02_CHILD_NAME", name)
        .env("SIDV_H02_CHILD_MODE", mode)
        .stdout(Stdio::null()).stderr(Stdio::inherit()).spawn().unwrap();
    let mut child = ChildGuard(child);
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if marker.exists() { break; }
        assert!(child.0.try_wait().unwrap().is_none(), "writer exited before {phase}");
        assert!(Instant::now() < deadline, "writer did not reach {phase}");
        std::thread::sleep(Duration::from_millis(5));
    }
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success(), "writer must actually be terminated");
    std::fs::remove_file(marker).unwrap();
}

#[test]
fn real_process_crashes_select_only_the_committed_generation() {
    let phases = ["entry-prepared", "first-data-block", "data-durable", "generation-committed",
        "entry-published", "old-chain-reclaimed", "save-complete"];
    // A third case forces directory growth before the interrupted creation.
    for mode in [0, 1, 2] {
        let creation = mode != 0;
        for (i, phase) in phases.into_iter().enumerate() {
            let (scratch, mut dev, part, root) = seeded();
            if mode == 2 {
                let mut fs = Fs::mount(&mut dev, part).unwrap();
                for n in 0..6 {
                    fs.write_file(Dir(root), &format!("FILL{n}"), FileKind::Data, b"filler", 0).unwrap();
                }
            }
            let free = Fs::mount(&mut dev, part).unwrap().free_blocks();
            drop(dev);
            let name = if creation { "CREATED" } else { "SAVED" };
            terminate_at(&scratch, phase, name, "write");
            let mut dev = ImageDevice::open_or_create(&scratch.image()).unwrap();
            let mut fs = Fs::mount(&mut dev, part).unwrap();
            let mut out = vec![0; 4000];
            let result = fs.read_file(Dir(root), name, &mut out);
            let committed = i >= 3;
            // A reachable empty directory extension is retained structural capacity.
            let free = free - u32::from(mode == 2);
            let expected_free = if committed { free - 12 + u32::from(!creation) } else { free };
            if committed {
                let size = result.unwrap();
                assert_eq!(&out[..size], new_payload());
            } else if creation {
                assert_eq!(result, Err(DriveError::NotFound));
            } else {
                assert_eq!(&out[..result.unwrap()], b"old generation");
            }
            assert_eq!(fs.free_blocks(), expected_free, "{name} at {phase}: no orphan leak");
            let mut matches = 0;
            fs.list(Dir(root), |e| matches += usize::from(e.name_str() == name)).unwrap();
            assert_eq!(matches, usize::from(committed || !creation));
            drop(dev);
            let mut dev = ImageDevice::open_or_create(&scratch.image()).unwrap();
            assert_eq!(Fs::mount(&mut dev, part).unwrap().free_blocks(), expected_free, "idempotent remount");
            println!("{name} mode={mode}: killed at {phase}; committed={committed}; free={expected_free}; one unambiguous name");
        }
    }
}

#[test]
fn recovery_itself_can_be_interrupted_and_replayed() {
    for phase in ["recovery-published", "recovery-bam-durable"] {
        let (scratch, dev, part, root) = seeded();
        drop(dev);
        terminate_at(&scratch, "generation-committed", "SAVED", "write");
        terminate_at(&scratch, phase, "SAVED", "recover");
        let mut dev = ImageDevice::open_or_create(&scratch.image()).unwrap();
        let mut fs = Fs::mount(&mut dev, part).unwrap();
        let mut out = vec![0; 4000];
        let size = fs.read_file(Dir(root), "SAVED", &mut out).unwrap();
        assert_eq!(&out[..size], new_payload());
        println!("recovery killed at {phase}; committed payload recovered");
    }
}

#[test]
fn malformed_geometry_cycles_ownership_and_journal_are_bounded_errors() {
    for issue in ["directory-chain-cycle", "directory-tree-cycle", "file-cycle", "shared-owner", "metadata-owner",
        "bam-geometry", "root-geometry", "journal-checksum", "unknown-entry", "file-size"] {
        let (_scratch, mut dev, part, root) = seeded();
        {
            let mut fs = Fs::mount(&mut dev, part).unwrap();
            fs.write_file(Dir(root), "OTHER", FileKind::Patch, b"old generation", 1).unwrap();
        }
        let mut h = [0; BLOCK];
        let mut d = [0; BLOCK];
        dev.read(part.first, &mut h).unwrap();
        dev.read(part.first + root, &mut d).unwrap();
        let file = u32::from_le_bytes(d[6..10].try_into().unwrap());
        match issue {
            "directory-chain-cycle" => d[..4].copy_from_slice(&root.to_le_bytes()),
            "directory-tree-cycle" => {
                d[4] = FileKind::Dir as u8;
                d[6..10].copy_from_slice(&root.to_le_bytes());
                d[10..14].copy_from_slice(&0u32.to_le_bytes());
            }
            "file-cycle" => {
                let mut f = [0; BLOCK];
                dev.read(part.first + file, &mut f).unwrap();
                f[..4].copy_from_slice(&file.to_le_bytes());
                dev.write(part.first + file, &f).unwrap();
            }
            "shared-owner" => d[42..46].copy_from_slice(&file.to_le_bytes()),
            "metadata-owner" => d[6..10].copy_from_slice(&0u32.to_le_bytes()),
            "bam-geometry" => h[28..32].copy_from_slice(&2u32.to_le_bytes()),
            "root-geometry" => h[36..40].copy_from_slice(&0u32.to_le_bytes()),
            "journal-checksum" => h[64 + 8] ^= 1,
            "unknown-entry" => d[4] = 255,
            "file-size" => d[10..14].copy_from_slice(&999u32.to_le_bytes()),
            _ => unreachable!(),
        }
        dev.write(part.first, &h).unwrap();
        dev.write(part.first + root, &d).unwrap();
        dev.flush().unwrap();
        let start = Instant::now();
        assert!(matches!(Fs::mount(&mut dev, part), Err(DriveError::Corrupt)), "{issue}");
        assert!(start.elapsed() < Duration::from_secs(2), "{issue}: bounded diagnostic");
        let mut after_h = [0; BLOCK];
        let mut after_d = [0; BLOCK];
        dev.read(part.first, &mut after_h).unwrap();
        dev.read(part.first + root, &mut after_d).unwrap();
        assert_eq!(h, after_h, "{issue}: validation must precede repair");
        assert_eq!(d, after_d, "{issue}: validation must precede repair");
        println!("{issue}: Corrupt, bounded, no metadata rewrite");
    }
}

#[test]
fn legacy_image_upgrades_explicitly_and_host_block_bounds_hold() {
    let (scratch, mut dev, part, root) = seeded();
    let mut h = [0; BLOCK];
    dev.read(part.first, &mut h).unwrap();
    h[4] = 1;
    h[64..].fill(0);
    dev.write(part.first, &h).unwrap();
    dev.flush().unwrap();
    {
        let mut fs = Fs::mount(&mut dev, part).unwrap();
        let mut out = [0; 32];
        let n = fs.read_file(Dir(root), "SAVED", &mut out).unwrap();
        assert_eq!(&out[..n], b"old generation");
        fs.write_file(Dir(root), "SAVED", FileKind::Patch, b"upgraded", 3).unwrap();
    }
    dev.read(part.first, &mut h).unwrap();
    assert_eq!(h[4], 2, "old writers must reject the new commit protocol");
    let len = std::fs::metadata(scratch.image()).unwrap().len();
    let blocks = dev.blocks();
    #[cfg(windows)]
    assert!(ImageDevice::open_or_create(&scratch.image()).is_err(), "concurrent image writer must be rejected");
    assert_eq!(dev.write(blocks, &[0; BLOCK]), Err(DriveError::Io));
    assert_eq!(dev.read(blocks, &mut h), Err(DriveError::Io));
    assert_eq!(std::fs::metadata(scratch.image()).unwrap().len(), len);
}

#[test]
fn malformed_drive_partition_tables_are_rejected() {
    for issue in ["overlap", "empty", "unknown-kind", "wrong-total", "overflow"] {
        let (scratch, mut dev, _, _) = seeded();
        let mut h = [0; BLOCK];
        dev.read(0, &mut h).unwrap();
        match issue {
            "overlap" => h[64..68].copy_from_slice(&1u32.to_le_bytes()),
            "empty" => h[40..44].copy_from_slice(&0u32.to_le_bytes()),
            "unknown-kind" => h[32] = 255,
            "wrong-total" => h[8..12].copy_from_slice(&64u32.to_le_bytes()),
            "overflow" => h[36..40].copy_from_slice(&u32::MAX.to_le_bytes()),
            _ => unreachable!(),
        }
        dev.write(0, &h).unwrap();
        dev.flush().unwrap();
        drop(dev);
        assert!(ImageDevice::open_or_create(&scratch.image()).is_err(), "{issue}");
    }
}
