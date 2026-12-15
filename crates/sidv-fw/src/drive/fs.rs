//! The native file system of one partition.
//!
//! Partition block 0 is its header; then the block allocation map (BAM, a bit per
//! block, set = used); then the root directory. Files are chains of blocks: each block
//! starts with a 4-byte link to the next one, or `END | bytes used` in the last, then
//! 252 data bytes. Directories are chains of blocks of 7 entries of 36 bytes.

use super::{BLOCK, BlockDevice, DriveError, PartitionInfo, PartitionKind, get_u32, put_u32};

pub(crate) const PART_MAGIC: &[u8; 4] = b"SVPT";
pub(crate) const PART_VERSION: u8 = 2;
/// Data bytes per file block (after the link).
pub const DATA: usize = BLOCK - 4;
/// The last block of a chain: `END | bytes used`.
pub(crate) const END: u32 = 0xFFFF_FF00;
pub(crate) const ENTRY: usize = 36;
pub(crate) const ENTRIES: usize = DATA / ENTRY;
pub const NAME: usize = 24;
const BAM_BITS: u32 = (BLOCK * 8) as u32;
/// Bounded validation workspace: 128 KiB, no allocator; 256 MiB per partition.
pub const MAX_PARTITION_BLOCKS: u32 = 1 << 20;
const JOURNAL_START: usize = 64;
const RECORD: usize = 96;

fn checksum(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

/// Format one partition: its header, an empty BAM (header, BAM and root marked used)
/// and an empty root directory.
pub(crate) fn format_partition(dev: &mut impl BlockDevice, p: &PartitionInfo) -> Result<(), DriveError> {
    if p.blocks > MAX_PARTITION_BLOCKS || p.blocks <= 2 + p.blocks.div_ceil(BAM_BITS) {
        return Err(DriveError::TooLarge);
    }
    let bam_blocks = p.blocks.div_ceil(BAM_BITS);
    let root = 1 + bam_blocks;
    let used = root + 1;
    let mut h = [0u8; BLOCK];
    h[..4].copy_from_slice(PART_MAGIC);
    h[4] = PART_VERSION;
    h[5] = match p.kind {
        PartitionKind::Patches => 1,
        PartitionKind::Data => 2,
    };
    h[8..24].copy_from_slice(&p.name);
    put_u32(&mut h, 24, p.blocks);
    put_u32(&mut h, 28, 1);
    put_u32(&mut h, 32, bam_blocks);
    put_u32(&mut h, 36, root);
    put_u32(&mut h, 40, p.blocks - used);
    dev.write(p.first, &h)?;
    for b in 0..bam_blocks {
        let mut m = [0u8; BLOCK];
        for bit in 0..BAM_BITS {
            let n = b * BAM_BITS + bit;
            if n < used || n >= p.blocks {
                m[(bit / 8) as usize] |= 1 << (bit % 8);
            }
        }
        dev.write(p.first + 1 + b, &m)?;
    }
    let mut d = [0u8; BLOCK];
    put_u32(&mut d, 0, END | DATA as u32);
    dev.write(p.first + root, &d)
}


/// What a directory entry holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Patch = 1,
    Data = 2,
    Dir = 3,
}

impl FileKind {
    fn from_byte(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::Patch),
            2 => Some(Self::Data),
            3 => Some(Self::Dir),
            _ => None,
        }
    }
}

/// A directory: the first block of its chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dir(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: FileKind,
    pub name: [u8; NAME],
    pub size: u32,
    /// Days since 2026-01-01.
    pub modified: u16,
    pub first: u32,
}

impl Entry {
    pub fn name_str(&self) -> &str {
        let n = self.name.iter().position(|&b| b == 0).unwrap_or(NAME);
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }
}

const CLOSED: u8 = 1;
/// Folders the validator follows at once (depth-first stack).
const MAX_STACK: usize = 64;

/// Where an entry lives: (directory block, slot).
#[derive(Clone, Copy, PartialEq, Eq)]
struct Slot(u32, usize);

fn check_name(name: &str) -> Result<[u8; NAME], DriveError> {
    let b = name.as_bytes();
    if b.is_empty() || b.len() > NAME || !b.iter().all(|c| (0x20..=0x7E).contains(c)) {
        return Err(DriveError::BadName);
    }
    let mut n = [0u8; NAME];
    n[..b.len()].copy_from_slice(b);
    Ok(n)
}

/// A mounted partition.
pub struct Fs<'d, D: BlockDevice> {
    dev: &'d mut D,
    first: u32,
    blocks: u32,
    bam_first: u32,
    bam_blocks: u32,
    root: u32,
    free: u32,
    /// One BAM block cached: (index, contents, dirty).
    bam: Option<(u32, [u8; BLOCK], bool)>,
    generation: u64,
    pending: Option<(Slot, Entry)>,
    failed: bool,
}

impl<'d, D: BlockDevice> Fs<'d, D> {
    /// Validate ownership, replay a committed replacement, and reclaim orphans.
    pub fn mount(dev: &'d mut D, part: PartitionInfo) -> Result<Self, DriveError> {
        if part.first == 0 || part.blocks > MAX_PARTITION_BLOCKS
            || part.blocks <= 2 + part.blocks.div_ceil(BAM_BITS)
            || u64::from(part.first) + u64::from(part.blocks) > u64::from(dev.blocks())
        {
            return Err(DriveError::Corrupt);
        }
        let mut h = [0u8; BLOCK];
        dev.read(part.first, &mut h)?;
        if &h[..4] != PART_MAGIC {
            return Err(DriveError::NotFormatted);
        }
        if h[4] != 1 && h[4] != PART_VERSION { return Err(DriveError::Corrupt); }
        let legacy = h[4] == 1;
        let mut fs = Self {
            first: part.first,
            blocks: get_u32(&h, 24),
            bam_first: get_u32(&h, 28),
            bam_blocks: get_u32(&h, 32),
            root: get_u32(&h, 36),
            free: get_u32(&h, 40),
            dev,
            bam: None,
            generation: 0,
            pending: None,
            failed: false,
        };
        let kind = match part.kind { PartitionKind::Patches => 1, PartitionKind::Data => 2 };
        if fs.blocks != part.blocks || fs.bam_first != 1
            || fs.bam_blocks != part.blocks.div_ceil(BAM_BITS)
            || fs.root != 1 + fs.bam_blocks || h[5] != kind || h[8..24] != part.name
            || (legacy && h[JOURNAL_START..].iter().any(|&b| b != 0))
        {
            return Err(DriveError::Corrupt);
        }
        fs.load_record(&h)?;
        fs.validate_recover(legacy)?;
        Ok(fs)
    }

    pub fn root(&self) -> Dir {
        Dir(self.root)
    }

    pub fn free_blocks(&self) -> u32 {
        self.free
    }

    // ---- blocks

    fn read(&mut self, b: u32, buf: &mut [u8; BLOCK]) -> Result<(), DriveError> {
        if b >= self.blocks {
            return Err(DriveError::Corrupt);
        }
        self.dev.read(self.first + b, buf)
    }

    fn write(&mut self, b: u32, buf: &[u8; BLOCK]) -> Result<(), DriveError> {
        if b >= self.blocks {
            return Err(DriveError::Corrupt);
        }
        self.dev.write(self.first + b, buf)
    }

    /// The next block of a chain (`Ok`), or the bytes used in the last one (`Err`).
    fn link(buf: &[u8; BLOCK]) -> Result<Result<u32, usize>, DriveError> {
        let l = get_u32(buf, 0);
        if l & 0xFFFF_FF00 == END {
            let used = (l & 0xFF) as usize;
            return if used <= DATA { Ok(Err(used)) } else { Err(DriveError::Corrupt) };
        }
        Ok(Ok(l))
    }

    // ---- the BAM

    fn bam_block(&mut self, i: u32) -> Result<&mut [u8; BLOCK], DriveError> {
        if i >= self.bam_blocks { return Err(DriveError::Corrupt); }
        if self.bam.as_ref().is_none_or(|(idx, _, _)| *idx != i) {
            self.flush_bam()?;
            let mut buf = [0u8; BLOCK];
            self.read(self.bam_first + i, &mut buf)?;
            self.bam = Some((i, buf, false));
        }
        match &mut self.bam {
            Some((_, buf, _)) => Ok(buf),
            None => Err(DriveError::Corrupt),
        }
    }

    fn flush_bam(&mut self) -> Result<(), DriveError> {
        if let Some((i, buf, true)) = self.bam {
            self.write(self.bam_first + i, &buf)?;
            if let Some(c) = &mut self.bam {
                c.2 = false;
            }
        }
        Ok(())
    }

    fn used(&mut self, b: u32) -> Result<bool, DriveError> {
        if b >= self.blocks { return Err(DriveError::Corrupt); }
        let bits = (BLOCK * 8) as u32;
        let bit = b % bits;
        let m = self.bam_block(b / bits)?;
        Ok(m[(bit / 8) as usize] & (1 << (bit % 8)) != 0)
    }

    fn set_used(&mut self, b: u32, used: bool) -> Result<(), DriveError> {
        let bits = (BLOCK * 8) as u32;
        if self.used(b)? == used {
            return Ok(());
        }
        let bit = b % bits;
        let m = self.bam_block(b / bits)?;
        if used {
            m[(bit / 8) as usize] |= 1 << (bit % 8);
        } else {
            m[(bit / 8) as usize] &= !(1 << (bit % 8));
        }
        if let Some(c) = &mut self.bam {
            c.2 = true;
        }
        if used {
            self.free = self.free.checked_sub(1).ok_or(DriveError::Corrupt)?;
        } else {
            self.free += 1;
        }
        Ok(())
    }

    /// The first free block at or after `from`.
    fn find_free(&mut self, from: u32) -> Result<u32, DriveError> {
        for b in from..self.blocks {
            if !self.used(b)? {
                return Ok(b);
            }
        }
        Err(DriveError::Full)
    }

    /// Write the BAM and the free count.
    fn commit(&mut self) -> Result<(), DriveError> {
        self.flush_bam()?;
        let mut h = [0u8; BLOCK];
        self.read(0, &mut h)?;
        put_u32(&mut h, 40, self.free);
        self.write(0, &h)?;
        self.dev.flush()
    }

    /// Mark (or free) every block of a chain.
    fn walk_chain(&mut self, mut b: u32, used: bool) -> Result<(), DriveError> {
        let mut buf = [0u8; BLOCK];
        for _ in 0..self.blocks {
            if b < self.root { return Err(DriveError::Corrupt); }
            self.read(b, &mut buf)?;
            self.set_used(b, used)?;
            match Self::link(&buf)? {
                Ok(next) => b = next,
                Err(_) => return Ok(()),
            }
        }
        Err(DriveError::Corrupt)
    }

    // ---- directories

    fn entry_at(buf: &[u8; BLOCK], slot: usize) -> Option<(Entry, bool)> {
        let o = 4 + slot * ENTRY;
        let kind = FileKind::from_byte(buf[o])?;
        let mut name = [0u8; NAME];
        name.copy_from_slice(&buf[o + 10..o + 10 + NAME]);
        let e = Entry { kind, name, size: get_u32(buf, o + 6), modified: u16::from_le_bytes([buf[o + 34], buf[o + 35]]), first: get_u32(buf, o + 2) };
        Some((e, buf[o + 1] & CLOSED != 0))
    }

    fn put_entry(buf: &mut [u8; BLOCK], slot: usize, e: Option<(&Entry, bool)>) {
        let o = 4 + slot * ENTRY;
        buf[o..o + ENTRY].fill(0);
        if let Some((e, closed)) = e {
            buf[o] = e.kind as u8;
            buf[o + 1] = if closed { CLOSED } else { 0 };
            put_u32(buf, o + 2, e.first);
            put_u32(buf, o + 6, e.size);
            buf[o + 10..o + 10 + NAME].copy_from_slice(&e.name);
            buf[o + 34..o + 36].copy_from_slice(&e.modified.to_le_bytes());
        }
    }

    /// Visit a directory's entries, closed or not: `f(slot, entry, closed)`, stopping
    /// when it returns true. Returns the chain's last block and its first free slot.
    fn scan(&mut self, dir: Dir, mut f: impl FnMut(Slot, &Entry, bool) -> bool) -> Result<(u32, Option<Slot>), DriveError> {
        if dir.0 < self.root { return Err(DriveError::Corrupt); }
        let mut b = dir.0;
        let mut buf = [0u8; BLOCK];
        let mut free_slot = None;
        for _ in 0..self.blocks {
            if b < self.root { return Err(DriveError::Corrupt); }
            self.read(b, &mut buf)?;
            for s in 0..ENTRIES {
                match self.visible_entry(&buf, Slot(b, s)) {
                    Some((e, closed)) => {
                        if f(Slot(b, s), &e, closed) {
                            return Ok((b, free_slot));
                        }
                    }
                    None => {
                        free_slot.get_or_insert(Slot(b, s));
                    }
                }
            }
            match Self::link(&buf)? {
                Ok(next) => b = next,
                Err(_) => return Ok((b, free_slot)),
            }
        }
        Err(DriveError::Corrupt)
    }

    fn find(&mut self, dir: Dir, name: &[u8; NAME]) -> Result<Option<(Slot, Entry)>, DriveError> {
        let mut found = None;
        self.scan(dir, |s, e, closed| {
            if closed && e.name == *name {
                found = Some((s, *e));
                return true;
            }
            false
        })?;
        Ok(found)
    }

    fn write_slot(&mut self, s: Slot, e: Option<(&Entry, bool)>) -> Result<(), DriveError> {
        let mut buf = [0u8; BLOCK];
        self.read(s.0, &mut buf)?;
        Self::put_entry(&mut buf, s.1, e);
        self.write(s.0, &buf)
    }

    /// A free slot in `dir`, growing it by a block when it is full.
    fn free_slot(&mut self, dir: Dir) -> Result<Slot, DriveError> {
        let (last, free) = self.scan(dir, |_, _, _| false)?;
        if let Some(s) = free {
            return Ok(s);
        }
        let nb = self.find_free(0)?;
        let mut d = [0u8; BLOCK];
        put_u32(&mut d, 0, END | DATA as u32);
        self.write(nb, &d)?;
        self.dev.flush()?;
        self.set_used(nb, true)?;
        let mut buf = [0u8; BLOCK];
        self.read(last, &mut buf)?;
        put_u32(&mut buf, 0, nb);
        self.write(last, &buf)?;
        self.commit()?;
        Ok(Slot(nb, 0))
    }

    /// Visit the closed entries of `dir`.
    pub fn list(&mut self, dir: Dir, mut f: impl FnMut(&Entry)) -> Result<(), DriveError> {
        self.ready()?;
        self.scan(dir, |_, e, closed| {
            if closed {
                f(e);
            }
            false
        })?;
        Ok(())
    }

    pub fn open_dir(&mut self, dir: Dir, name: &str) -> Result<Dir, DriveError> {
        self.ready()?;
        match self.find(dir, &check_name(name)?)? {
            Some((_, e)) if e.kind == FileKind::Dir => Ok(Dir(e.first)),
            _ => Err(DriveError::NotFound),
        }
    }

    pub fn mkdir(&mut self, dir: Dir, name: &str) -> Result<Dir, DriveError> {
        self.mutate(|fs| fs.mkdir_inner(dir, name))
    }

    fn mkdir_inner(&mut self, dir: Dir, name: &str) -> Result<Dir, DriveError> {
        let n = check_name(name)?;
        if self.find(dir, &n)?.is_some() {
            return Err(DriveError::Exists);
        }
        if self.free < 2 {
            return Err(DriveError::Full);
        }
        let slot = self.free_slot(dir)?;
        let b = self.find_free(0)?;
        let mut d = [0u8; BLOCK];
        put_u32(&mut d, 0, END | DATA as u32);
        self.write(b, &d)?;
        self.set_used(b, true)?;
        self.commit()?;
        self.write_slot(slot, Some((&Entry { kind: FileKind::Dir, name: n, size: 0, modified: 0, first: b }, true)))?;
        self.dev.flush()?;
        Ok(Dir(b))
    }

    /// Write a file; one of the same name is replaced only once the new one is safe.
    pub fn write_file(&mut self, dir: Dir, name: &str, kind: FileKind, data: &[u8], modified: u16) -> Result<(), DriveError> {
        self.mutate(|fs| fs.write_file_inner(dir, name, kind, data, modified))
    }

    fn write_file_inner(&mut self, dir: Dir, name: &str, kind: FileKind, data: &[u8], modified: u16) -> Result<(), DriveError> {
        let n = check_name(name)?;
        if kind == FileKind::Dir {
            return Err(DriveError::BadName);
        }
        let old = self.find(dir, &n)?;
        if old.is_some_and(|(_, e)| e.kind == FileKind::Dir) {
            return Err(DriveError::Exists);
        }
        let size = u32::try_from(data.len()).map_err(|_| DriveError::TooLarge)?;
        // Reserve both sequence increments before any mutation.
        self.generation.checked_add(2).ok_or(DriveError::Corrupt)?;
        let needed = data.len().div_ceil(DATA).max(1);
        if needed as u64 > u64::from(self.free) {
            return Err(DriveError::Full);
        }
        let slot = match old { Some((slot, _)) => slot, None => self.free_slot(dir)? };
        if needed as u64 > u64::from(self.free) {
            return Err(DriveError::Full);
        }
        let first = self.find_free(0)?;
        let e = Entry { kind, name: n, size, modified, first };
        // Keep the old slot untouched until the redo record commits. New names
        // have an unclosed marker, ignored unless a committed record names it.
        if old.is_none() { self.write_slot(slot, Some((&e, false)))?; }
        self.dev.checkpoint("entry-prepared")?;
        // 2. The data, each block linked to the next free one.
        let mut b = first;
        for i in 0..needed {
            let chunk = &data[(i * DATA).min(data.len())..((i + 1) * DATA).min(data.len())];
            let mut buf = [0u8; BLOCK];
            buf[4..4 + chunk.len()].copy_from_slice(chunk);
            let next = if i + 1 < needed { self.find_free(b + 1)? } else { 0 };
            put_u32(&mut buf, 0, if i + 1 < needed { next } else { END | chunk.len() as u32 });
            self.write(b, &buf)?;
            if i == 0 { self.dev.checkpoint("first-data-block")?; }
            b = next;
        }
        // 3. The BAM.
        self.walk_chain(first, true)?;
        self.commit()?;
        self.dev.checkpoint("data-durable")?;
        // This durable sequence-numbered redo record is the commit point.
        self.store_record(Some((slot, e)))?;
        self.dev.checkpoint("generation-committed")?;
        self.write_slot(slot, Some((&e, true)))?;
        self.dev.flush()?;
        self.dev.checkpoint("entry-published")?;
        if let Some((_, oe)) = old {
            self.walk_chain(oe.first, false)?;
            self.commit()?;
        }
        self.dev.checkpoint("old-chain-reclaimed")?;
        self.store_record(None)?;
        self.dev.checkpoint("save-complete")
    }

    /// Read a file into `out`; returns its size.
    pub fn read_file(&mut self, dir: Dir, name: &str, out: &mut [u8]) -> Result<usize, DriveError> {
        self.ready()?;
        let Some((_, e)) = self.find(dir, &check_name(name)?)? else { return Err(DriveError::NotFound) };
        if e.kind == FileKind::Dir {
            return Err(DriveError::NotFound);
        }
        if e.size as usize > out.len() {
            return Err(DriveError::TooLarge);
        }
        let mut b = e.first;
        let mut at = 0;
        let mut buf = [0u8; BLOCK];
        for _ in 0..self.blocks {
            self.read(b, &mut buf)?;
            let (n, next) = match Self::link(&buf)? {
                Ok(next) => (DATA, Some(next)),
                Err(used) => (used, None),
            };
            if at + n > out.len() {
                return Err(DriveError::Corrupt);
            }
            out[at..at + n].copy_from_slice(&buf[4..4 + n]);
            at += n;
            match next {
                Some(next) => b = next,
                None => return if at == e.size as usize { Ok(at) } else { Err(DriveError::Corrupt) },
            }
        }
        Err(DriveError::Corrupt)
    }

    pub fn rename(&mut self, dir: Dir, from: &str, to: &str) -> Result<(), DriveError> {
        self.mutate(|fs| fs.rename_inner(dir, from, to))
    }

    fn rename_inner(&mut self, dir: Dir, from: &str, to: &str) -> Result<(), DriveError> {
        let (from, to) = (check_name(from)?, check_name(to)?);
        if self.find(dir, &to)?.is_some() {
            return Err(DriveError::Exists);
        }
        let Some((s, mut e)) = self.find(dir, &from)? else { return Err(DriveError::NotFound) };
        e.name = to;
        self.write_slot(s, Some((&e, true)))?;
        self.dev.flush()
    }

    /// Delete a file, or a folder that is empty.
    pub fn delete(&mut self, dir: Dir, name: &str) -> Result<(), DriveError> {
        self.mutate(|fs| fs.delete_inner(dir, name))
    }

    fn delete_inner(&mut self, dir: Dir, name: &str) -> Result<(), DriveError> {
        let Some((s, e)) = self.find(dir, &check_name(name)?)? else { return Err(DriveError::NotFound) };
        if e.kind == FileKind::Dir {
            let mut any = false;
            self.list(Dir(e.first), |_| any = true)?;
            if any {
                return Err(DriveError::NotEmpty);
            }
        }
        self.write_slot(s, None)?;
        // Persist unlink before allowing its blocks to be reused.
        self.dev.flush()?;
        self.walk_chain(e.first, false)?;
        self.commit()
    }

    // ---- validation

    /// Every directory's first block (depth-first), calling `f` on each.
    fn each_dir(&mut self, mut f: impl FnMut(&mut Self, Dir) -> Result<(), DriveError>) -> Result<(), DriveError> {
        let mut stack = [0u32; MAX_STACK];
        let mut depth = 1;
        stack[0] = self.root;
        let mut visited = 0u32;
        while depth > 0 {
            visited += 1;
            if visited > self.blocks { return Err(DriveError::Corrupt); }
            depth -= 1;
            let dir = Dir(stack[depth]);
            f(self, dir)?;
            let mut overflow = false;
            self.scan(dir, |_, e, closed| {
                if closed && e.kind == FileKind::Dir {
                    if depth == MAX_STACK {
                        overflow = true;
                        return true;
                    }
                    stack[depth] = e.first;
                    depth += 1;
                }
                false
            })?;
            if overflow {
                return Err(DriveError::Corrupt);
            }
        }
        Ok(())
    }

    /// Clear unclosed entries everywhere; true when there were any.
    fn reclaim(&mut self) -> Result<bool, DriveError> {
        let mut found = false;
        self.each_dir(|fs, dir| {
            loop {
                let mut hit = None;
                fs.scan(dir, |s, _, closed| {
                    if !closed {
                        hit = Some(s);
                    }
                    !closed
                })?;
                match hit {
                    Some(s) => {
                        fs.write_slot(s, None)?;
                        found = true;
                    }
                    None => return Ok(()),
                }
            }
        })?;
        Ok(found)
    }

    fn ready(&self) -> Result<(), DriveError> {
        if self.failed { Err(DriveError::Corrupt) } else { Ok(()) }
    }

    fn mutate<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, DriveError>) -> Result<T, DriveError> {
        self.ready()?;
        let result = f(self);
        if matches!(result, Err(DriveError::Io | DriveError::Corrupt)) { self.failed = true; }
        result
    }

    fn visible_entry(&self, buf: &[u8; BLOCK], slot: Slot) -> Option<(Entry, bool)> {
        match self.pending {
            Some((target, e)) if target == slot => Some((e, true)),
            _ => Self::entry_at(buf, slot.1),
        }
    }

    // Two checksummed records in formerly reserved header bytes. They share one
    // host block: this is a process-crash protocol, not a torn-sector guarantee.
    fn load_record(&mut self, h: &[u8; BLOCK]) -> Result<(), DriveError> {
        for i in 0..2 {
            let r = &h[JOURNAL_START + i * RECORD..JOURNAL_START + (i + 1) * RECORD];
            if r.iter().all(|&b| b == 0) { continue; }
            if &r[..4] != b"SVTX" || checksum(&r[..92]) != get_u32(r, 92) || r[16] > 1 {
                return Err(DriveError::Corrupt);
            }
            let generation = u64::from_le_bytes(r[8..16].try_into().map_err(|_| DriveError::Corrupt)?);
            if generation == 0 || generation % 2 != i as u64 { return Err(DriveError::Corrupt); }
            if generation <= self.generation { continue; }
            self.generation = generation;
            self.pending = if r[16] == 1 {
                let slot = Slot(get_u32(r, 20), get_u32(r, 24) as usize);
                if slot.0 < self.root || slot.0 >= self.blocks || slot.1 >= ENTRIES { return Err(DriveError::Corrupt); }
                let mut buf = [0; BLOCK];
                buf[4..4 + ENTRY].copy_from_slice(&r[28..28 + ENTRY]);
                let Some((e, true)) = Self::entry_at(&buf, 0) else { return Err(DriveError::Corrupt); };
                if e.kind == FileKind::Dir || check_name(e.name_str())? != e.name { return Err(DriveError::Corrupt); }
                Some((slot, e))
            } else { None };
        }
        Ok(())
    }

    fn store_record(&mut self, pending: Option<(Slot, Entry)>) -> Result<(), DriveError> {
        let generation = self.generation.checked_add(1).ok_or(DriveError::Corrupt)?;
        let mut h = [0; BLOCK];
        self.read(0, &mut h)?;
        let at = JOURNAL_START + generation as usize % 2 * RECORD;
        let r = &mut h[at..at + RECORD];
        r.fill(0);
        r[..4].copy_from_slice(b"SVTX");
        r[8..16].copy_from_slice(&generation.to_le_bytes());
        if let Some((slot, e)) = pending {
            r[16] = 1;
            put_u32(r, 20, slot.0);
            put_u32(r, 24, slot.1 as u32);
            let mut buf = [0; BLOCK];
            Self::put_entry(&mut buf, 0, Some((&e, true)));
            r[28..28 + ENTRY].copy_from_slice(&buf[4..4 + ENTRY]);
        }
        let crc = checksum(&r[..92]);
        put_u32(r, 92, crc);
        self.write(0, &h)?;
        self.dev.flush()?;
        self.generation = generation;
        self.pending = pending;
        Ok(())
    }

    /// Claim each block exactly once. A cycle, metadata link or shared owner is
    /// rejected immediately, before any recovery writes. File sizes are exact.
    fn claim_chain(&mut self, mut b: u32, owners: &mut [u8], size: Option<u32>) -> Result<(), DriveError> {
        let mut total = 0u64;
        for _ in 0..self.blocks {
            if b < self.root || b >= self.blocks { return Err(DriveError::Corrupt); }
            let byte = &mut owners[(b / 8) as usize];
            let mask = 1 << (b % 8);
            if *byte & mask != 0 { return Err(DriveError::Corrupt); }
            *byte |= mask;
            let mut buf = [0; BLOCK];
            self.read(b, &mut buf)?;
            match Self::link(&buf)? {
                Ok(next) => {
                    total += DATA as u64;
                    if size.is_some_and(|n| total >= u64::from(n)) { return Err(DriveError::Corrupt); }
                    b = next;
                }
                Err(used) => {
                    total += used as u64;
                    return if size.map_or(used == DATA, |n| total == u64::from(n)) { Ok(()) } else { Err(DriveError::Corrupt) };
                }
            }
        }
        Err(DriveError::Corrupt)
    }

    fn validate_recover(&mut self, legacy: bool) -> Result<(), DriveError> {
        let mut owners = [0u8; MAX_PARTITION_BLOCKS as usize / 8];
        for b in 0..self.root { owners[(b / 8) as usize] |= 1 << (b % 8); }
        let mut stack = [0u32; MAX_STACK];
        stack[0] = self.root;
        let mut depth = 1;
        let mut pending_seen = false;
        while depth > 0 {
            depth -= 1;
            let dir = Dir(stack[depth]);
            self.claim_chain(dir.0, &mut owners, None)?;
            let mut b = dir.0;
            let mut buf = [0; BLOCK];
            for _ in 0..self.blocks {
                self.read(b, &mut buf)?;
                for s in 0..ENTRIES {
                    let slot = Slot(b, s);
                    let offset = 4 + s * ENTRY;
                    if buf[offset] == 0 && buf[offset..offset + ENTRY].iter().any(|&b| b != 0) {
                        return Err(DriveError::Corrupt);
                    }
                    if buf[offset] != 0 && (FileKind::from_byte(buf[offset]).is_none() || buf[offset + 1] > CLOSED) {
                        return Err(DriveError::Corrupt);
                    }
                    if let Some((target, e)) = self.pending && target == slot {
                        let Some((current, _)) = Self::entry_at(&buf, s) else { return Err(DriveError::Corrupt); };
                        if current.name != e.name || current.kind == FileKind::Dir { return Err(DriveError::Corrupt); }
                        pending_seen = true;
                    }
                    let Some((e, true)) = self.visible_entry(&buf, slot) else { continue; };
                    if check_name(e.name_str()).ok() != Some(e.name) { return Err(DriveError::Corrupt); }
                    // The first matching closed name must be this very slot.
                    if self.find(dir, &e.name)?.map(|(s, _)| s) != Some(slot) { return Err(DriveError::Corrupt); }
                    if e.kind == FileKind::Dir {
                        if e.size != 0 || depth == MAX_STACK { return Err(DriveError::Corrupt); }
                        stack[depth] = e.first;
                        depth += 1;
                    } else {
                        self.claim_chain(e.first, &mut owners, Some(e.size))?;
                    }
                }
                match Self::link(&buf)? { Ok(next) => b = next, Err(_) => break }
            }
        }
        if self.pending.is_some() && !pending_seen { return Err(DriveError::Corrupt); }
        // All geometry, chains, names, sizes and ownership passed before writes.
        if legacy {
            let mut h = [0; BLOCK];
            self.read(0, &mut h)?;
            h[4] = PART_VERSION;
            self.write(0, &h)?;
            self.dev.flush()?;
        }
        let replay = self.pending;
        if let Some((slot, e)) = replay {
            self.write_slot(slot, Some((&e, true)))?;
            self.dev.flush()?;
            self.pending = None;
            self.dev.checkpoint("recovery-published")?;
        }
        let reclaimed = self.reclaim()?;
        if reclaimed { self.dev.flush()?; }
        let mut changed = reclaimed || replay.is_some();
        let mut free = 0;
        for i in 0..self.bam_blocks {
            let mut expected = [0u8; BLOCK];
            for bit in 0..BAM_BITS {
                let b = i * BAM_BITS + bit;
                if b >= self.blocks || owners[(b / 8) as usize] & (1 << (b % 8)) != 0 {
                    expected[(bit / 8) as usize] |= 1 << (bit % 8);
                } else { free += 1; }
            }
            let mut actual = [0; BLOCK];
            self.read(self.bam_first + i, &mut actual)?;
            if expected != actual {
                self.write(self.bam_first + i, &expected)?;
                changed = true;
            }
        }
        changed |= self.free != free;
        self.free = free;
        if changed { self.commit()?; }
        if replay.is_some() {
            self.dev.checkpoint("recovery-bam-durable")?;
            self.store_record(None)?;
        }
        Ok(())
    }
}
