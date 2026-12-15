//! The C64 memory map: 64 KB RAM, the 6510 on-chip port at `$00/$01`, PLA
//! banking of the KERNAL stub and the I/O area, and I/O decoding.
//!
//! [`Memory`] only decodes. The machine calls [`Memory::map`] on every CPU
//! access and routes the resulting [`IoTarget`] to the VIC, SID, CIA or color
//! RAM, so chip state stays out of this module.

use alloc::boxed::Box;
use alloc::vec;

use crate::kernal_stub;
use crate::sid_bus::{MAX_SIDS, PRIMARY_SID_BASE, valid_sid_base};

/// Where a CPU access lands after PLA decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoTarget {
    /// RAM. For reads use [`Memory::read_ram_or_rom`] (the KERNAL stub can
    /// shadow RAM); writes always go to RAM.
    Ram,
    /// VIC-II register (`addr & $3F`).
    Vic(u8),
    /// SID register: slot index and register (`addr & $1F`).
    Sid(usize, u8),
    /// Color RAM at this offset (0..1024); only the low nibble is stored.
    ColorRam(u16),
    /// CIA1 register (`addr & $0F`).
    Cia1(u8),
    /// CIA2 register (`addr & $0F`).
    Cia2(u8),
    /// Nothing answers: reads float, writes are lost.
    Open,
}

/// Port bit: LORAM (BASIC ROM; here only part of the I/O decode).
const LORAM: u8 = 0x01;
/// Port bit: HIRAM (KERNAL ROM).
const HIRAM: u8 = 0x02;
/// Port bit: CHAREN (I/O instead of character ROM).
const CHAREN: u8 = 0x04;

/// 64 KB RAM, the 6510 port and the wiring of everything mapped over it.
///
/// There are no ROM images: the KERNAL area is the small stub from
/// [`kernal_stub`], and the BASIC and character ROM areas read as RAM
/// (a documented limitation).
pub struct Memory {
    ram: Box<[u8; 65536]>,
    kernal: [u8; kernal_stub::SIZE],
    sid_bases: [u16; MAX_SIDS],
    sid_count: usize,
}

impl Memory {
    /// A powered-on memory with the SIDs at `sid_bases`: slot 0 first.
    ///
    /// Initialises `$00 = $2F`, `$01 = $37` and the RAM IRQ/BRK/NMI vectors at
    /// `$0314-$0319`.
    ///
    /// # Panics
    ///
    /// If `sid_bases` is empty or longer than [`MAX_SIDS`], if slot 0 is not
    /// `$D400`, if another base fails [`valid_sid_base`], or if a base repeats.
    pub fn new(sid_bases: &[u16]) -> Self {
        assert!(
            (1..=MAX_SIDS).contains(&sid_bases.len()),
            "need 1..={MAX_SIDS} SID slots, got {}",
            sid_bases.len()
        );
        assert_eq!(sid_bases[0], PRIMARY_SID_BASE, "slot 0 must be at $D400");
        for (i, &base) in sid_bases.iter().enumerate().skip(1) {
            assert!(valid_sid_base(base), "invalid SID base ${base:04X}");
            assert!(!sid_bases[..i].contains(&base), "duplicate SID base ${base:04X}");
        }
        let mut bases = [0; MAX_SIDS];
        bases[..sid_bases.len()].copy_from_slice(sid_bases);

        let ram: Box<[u8; 65536]> = vec![0u8; 65536]
            .into_boxed_slice()
            .try_into()
            .expect("65536-byte allocation");
        let mut mem = Self {
            ram,
            kernal: kernal_stub::image(),
            sid_bases: bases,
            sid_count: sid_bases.len(),
        };
        mem.ram[0x00] = 0x2F;
        mem.ram[0x01] = 0x37;
        for (vector, target) in [
            (0x0314, kernal_stub::DEFAULT_IRQ_VECTOR),
            (0x0316, kernal_stub::DEFAULT_BRK_VECTOR),
            (0x0318, kernal_stub::DEFAULT_NMI_VECTOR),
        ] {
            mem.ram[vector..vector + 2].copy_from_slice(&target.to_le_bytes());
        }
        mem
    }

    /// The 64 KB of RAM.
    pub fn ram(&self) -> &[u8; 65536] {
        &self.ram
    }

    /// Mutable RAM. `$00` (DDR) and `$01` (port latch) are plain RAM bytes
    /// here; [`port`](Self::port) derives the banking from them.
    pub fn ram_mut(&mut self) -> &mut [u8; 65536] {
        &mut self.ram
    }

    /// The effective port value that drives the banking: output lines (DDR
    /// bit set) take the `$01` latch, input lines float high.
    pub fn port(&self) -> u8 {
        let (ddr, latch) = (self.ram[0x00], self.ram[0x01]);
        (latch & ddr) | !ddr
    }

    /// The byte a read of `addr` sees when [`map`](Self::map) says
    /// [`IoTarget::Ram`]: the KERNAL stub at `$E000-$FFFF` while HIRAM is
    /// set, otherwise RAM. The BASIC area always reads RAM.
    pub fn read_ram_or_rom(&self, addr: u16) -> u8 {
        if addr >= kernal_stub::BASE && self.port() & HIRAM != 0 {
            self.kernal[usize::from(addr - kernal_stub::BASE)]
        } else {
            self.ram[usize::from(addr)]
        }
    }

    /// Decode a CPU access. Writes outside visible I/O always reach RAM, even
    /// under the KERNAL stub.
    ///
    /// `write` is part of the interface for symmetry with ROM-aware callers;
    /// the I/O window is visible to reads and writes alike, so it does not
    /// change the result.
    pub fn map(&self, addr: u16, _write: bool) -> IoTarget {
        if !(0xD000..=0xDFFF).contains(&addr) || !self.io_visible() {
            return IoTarget::Ram;
        }
        match addr {
            0xD000..=0xD3FF => IoTarget::Vic((addr & 0x3F) as u8),
            0xD400..=0xD7FF => {
                let slot = self.sid_slot(addr & 0xFFE0).unwrap_or(0);
                IoTarget::Sid(slot, (addr & 0x1F) as u8)
            }
            0xD800..=0xDBFF => IoTarget::ColorRam(addr - 0xD800),
            0xDC00..=0xDCFF => IoTarget::Cia1((addr & 0x0F) as u8),
            0xDD00..=0xDDFF => IoTarget::Cia2((addr & 0x0F) as u8),
            _ => match self.sid_slot(addr & 0xFFE0) {
                Some(slot) => IoTarget::Sid(slot, (addr & 0x1F) as u8),
                None => IoTarget::Open,
            },
        }
    }

    /// I/O is visible when CHAREN is set and at least one of LORAM, HIRAM is.
    fn io_visible(&self) -> bool {
        let port = self.port();
        port & CHAREN != 0 && port & (LORAM | HIRAM) != 0
    }

    /// The slot whose 32-byte window starts at `base`.
    fn sid_slot(&self, base: u16) -> Option<usize> {
        self.sid_bases[..self.sid_count].iter().position(|&b| b == base)
    }
}
