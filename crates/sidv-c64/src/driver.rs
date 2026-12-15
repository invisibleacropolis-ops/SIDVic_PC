//! The in-RAM PSID driver: a short 6502 program, assembled by hand, that the
//! CPU runs from RAM to start a tune the way a real C64 player would.
//!
//! The driver occupies part of one page (see [`MAX_LEN`]). It starts with
//! `SEI`, sets up the 6510 port and quietens the CIAs and the VIC, programs
//! and starts CIA1 timer A (the timer is already running when init is
//! called), loads A = X = Y = song index and does `JSR init`. Init returns
//! into the driver ([`Labels::init_return`]).
//!
//! For a PSID with a play routine, the driver then points `$0314` (used by
//! the KERNAL stub's IRQ entry) and the RAM hardware vector `$FFFE` (used
//! when the KERNAL is banked out) at its own interrupt handler, enables the
//! raster interrupt (`Timing::Vbi`) or the CIA1 timer A interrupt
//! (`Timing::Cia`), clears I and idles in `JMP idle`. Each interrupt
//! acknowledges both sources and calls `play` with `$01` set for the play
//! address, then restores `$01` and the registers.
//!
//! For an RSID, or a PSID without a play address (`Timing::None`), the tune
//! owns its interrupts: the driver idles straight after `JSR init`. An RSID
//! ([`DriverParams::kernal_irq`]) is started the way BASIC `SYS` would start
//! it after a reset: the KERNAL's 60 Hz timer A interrupt is enabled and I is
//! cleared before `JSR init`, so a tune that only hooks `$0314` (or keeps the
//! stub's default `$EA31`) gets its interrupts.
//!
//! The listing is assembled with one instruction per line below; operands
//! that depend on the tune are patched in from [`DriverParams`].

use alloc::vec::Vec;

/// Longest driver (bytes); it always fits in one page.
pub const MAX_LEN: usize = 0x100;

/// How the driver calls `play` once init has returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timing {
    /// Raster interrupt at line 0, once per frame.
    Vbi,
    /// CIA1 timer A interrupt.
    Cia,
    /// No play calls: the tune installs its own interrupts (RSID, or a PSID
    /// with play address 0). The driver idles after init.
    None,
}

/// The tune-dependent operands of the driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriverParams {
    /// Init routine.
    pub init: u16,
    /// Play routine (unused with [`Timing::None`]).
    pub play: u16,
    /// Value loaded into A, X and Y for init: song number - 1.
    pub song_index: u8,
    /// `$01` during init.
    pub init_iomap: u8,
    /// `$01` during play.
    pub play_iomap: u8,
    /// CIA1 timer A latch to program and start (force load, continuous)
    /// before init; `None` leaves the timer alone.
    pub cia_latch: Option<u16>,
    /// Recreate the post-reset KERNAL interrupt environment before init
    /// (RSID): enable the CIA1 timer A interrupt (`$81 -> $DC0D`) and `CLI`
    /// before `JSR init`. Needs `cia_latch`; only meaningful with
    /// [`Timing::None`].
    pub kernal_irq: bool,
    /// How play is called.
    pub timing: Timing,
}

/// Addresses inside an assembled driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Labels {
    /// First instruction (`SEI`); the CPU starts here.
    pub start: u16,
    /// The instruction after `JSR init`: reached only if init returns.
    pub init_return: u16,
    /// `idle: JMP idle`.
    pub idle: u16,
    /// Interrupt entry through the RAM vector at `$FFFE` (KERNAL banked out).
    pub hw_entry: Option<u16>,
    /// Interrupt entry through `$0314` (via the KERNAL stub).
    pub kernal_entry: Option<u16>,
    /// The `JSR play` instruction.
    pub play_call: Option<u16>,
    /// The instruction after `JSR play`.
    pub play_return: Option<u16>,
    /// One past the last driver byte.
    pub end: u16,
}

/// Driver code for `page` (it starts at `page * $100`).
pub fn build(page: u8, params: &DriverParams) -> Vec<u8> {
    assemble(page, params).0
}

/// The labels of [`build`]`(page, params)`.
pub fn labels(page: u8, params: &DriverParams) -> Labels {
    assemble(page, params).1
}

/// Code being assembled at a fixed base address.
struct Code {
    base: u16,
    bytes: Vec<u8>,
}

impl Code {
    /// Address of the next byte.
    fn pc(&self) -> u16 {
        self.base + self.bytes.len() as u16
    }

    /// Append one instruction.
    fn emit(&mut self, instruction: &[u8]) {
        self.bytes.extend_from_slice(instruction);
    }

    /// Store `value` at the address `at` (patching an operand).
    fn patch(&mut self, at: u16, value: u8) {
        self.bytes[usize::from(at - self.base)] = value;
    }
}

fn lo(addr: u16) -> u8 {
    addr.to_le_bytes()[0]
}

fn hi(addr: u16) -> u8 {
    addr.to_le_bytes()[1]
}

fn assemble(page: u8, p: &DriverParams) -> (Vec<u8>, Labels) {
    let mut c = Code { base: u16::from(page) << 8, bytes: Vec::with_capacity(MAX_LEN) };
    let start = c.pc();

    // ---- start: machine setup, then init ----
    c.emit(&[0x78]); //                              SEI
    c.emit(&[0xA9, 0x2F]); //                        LDA #$2F
    c.emit(&[0x85, 0x00]); //                        STA $00          6510 DDR
    c.emit(&[0xA9, p.init_iomap]); //                LDA #iomap(init)
    c.emit(&[0x85, 0x01]); //                        STA $01          banking for init
    c.emit(&[0xA9, 0x7F]); //                        LDA #$7F
    c.emit(&[0x8D, 0x0D, 0xDC]); //                  STA $DC0D        CIA1 IRQs off
    c.emit(&[0x8D, 0x0D, 0xDD]); //                  STA $DD0D        CIA2 NMIs off
    c.emit(&[0xAD, 0x0D, 0xDC]); //                  LDA $DC0D        clear pending CIA1
    c.emit(&[0xAD, 0x0D, 0xDD]); //                  LDA $DD0D        clear pending CIA2
    c.emit(&[0xA9, 0x00]); //                        LDA #$00
    c.emit(&[0x8D, 0x1A, 0xD0]); //                  STA $D01A        VIC IRQs off
    c.emit(&[0xA9, 0xFF]); //                        LDA #$FF
    c.emit(&[0x8D, 0x19, 0xD0]); //                  STA $D019        ack VIC
    if let Some(latch) = p.cia_latch {
        c.emit(&[0xA9, lo(latch)]); //               LDA #<latch
        c.emit(&[0x8D, 0x04, 0xDC]); //              STA $DC04        timer A latch lo
        c.emit(&[0xA9, hi(latch)]); //               LDA #>latch
        c.emit(&[0x8D, 0x05, 0xDC]); //              STA $DC05        timer A latch hi
        c.emit(&[0xA9, 0x11]); //                    LDA #$11
        c.emit(&[0x8D, 0x0E, 0xDC]); //              STA $DC0E        force load, start, continuous
    }
    if p.kernal_irq {
        debug_assert!(p.cia_latch.is_some() && p.timing == Timing::None);
        c.emit(&[0xA9, 0x81]); //                    LDA #$81
        c.emit(&[0x8D, 0x0D, 0xDC]); //              STA $DC0D        timer A IRQ on (KERNAL default)
    }
    c.emit(&[0xA2, p.song_index]); //                LDX #song-1
    c.emit(&[0x8A]); //                              TXA
    c.emit(&[0xA8]); //                              TAY              A = X = Y = song-1
    if p.kernal_irq {
        c.emit(&[0x58]); //                          CLI              as after SYS
    }
    c.emit(&[0x20, lo(p.init), hi(p.init)]); //      JSR init
    let init_return = c.pc();

    if p.timing == Timing::None {
        // The tune owns its interrupts: idle.
        let idle = c.pc();
        c.emit(&[0x4C, lo(idle), hi(idle)]); //      idle: JMP idle
        let end = c.pc();
        let labels = Labels {
            start,
            init_return,
            idle,
            hw_entry: None,
            kernal_entry: None,
            play_call: None,
            play_return: None,
            end,
        };
        return (c.bytes, labels);
    }

    // ---- reached only if init returns: install the handler ----
    let kernal_lo = c.pc() + 1;
    c.emit(&[0xA9, 0x00]); //                        LDA #<kernal_entry   (patched)
    c.emit(&[0x8D, 0x14, 0x03]); //                  STA $0314
    let kernal_hi = c.pc() + 1;
    c.emit(&[0xA9, 0x00]); //                        LDA #>kernal_entry   (patched)
    c.emit(&[0x8D, 0x15, 0x03]); //                  STA $0315
    let hw_lo = c.pc() + 1;
    c.emit(&[0xA9, 0x00]); //                        LDA #<hw_entry       (patched)
    c.emit(&[0x8D, 0xFE, 0xFF]); //                  STA $FFFE        RAM under the KERNAL
    let hw_hi = c.pc() + 1;
    c.emit(&[0xA9, 0x00]); //                        LDA #>hw_entry       (patched)
    c.emit(&[0x8D, 0xFF, 0xFF]); //                  STA $FFFF
    match p.timing {
        Timing::Vbi => {
            // Compare line first, then ack, then enable: init may have run
            // across raster line 0 and latched a match, which would otherwise
            // fire an immediate extra IRQ.
            c.emit(&[0xA9, 0x1B]); //                LDA #$1B
            c.emit(&[0x8D, 0x11, 0xD0]); //          STA $D011        compare bit 8 = 0
            c.emit(&[0xA9, 0x00]); //                LDA #$00
            c.emit(&[0x8D, 0x12, 0xD0]); //          STA $D012        compare line 0
            c.emit(&[0xA9, 0xFF]); //                LDA #$FF
            c.emit(&[0x8D, 0x19, 0xD0]); //          STA $D019        re-ack VIC
            c.emit(&[0xA9, 0x01]); //                LDA #$01
            c.emit(&[0x8D, 0x1A, 0xD0]); //          STA $D01A        raster IRQ on
        }
        Timing::Cia => {
            c.emit(&[0xA9, 0x81]); //                LDA #$81
            c.emit(&[0x8D, 0x0D, 0xDC]); //          STA $DC0D        CIA1 timer A IRQ on
        }
        Timing::None => unreachable!("handled above"),
    }
    c.emit(&[0x58]); //                              CLI
    let idle = c.pc();
    c.emit(&[0x4C, lo(idle), hi(idle)]); //          idle: JMP idle

    // ---- interrupt handler ----
    let hw_entry = c.pc();
    c.emit(&[0x48]); //                              hw_entry: PHA
    c.emit(&[0x8A]); //                              TXA
    c.emit(&[0x48]); //                              PHA
    c.emit(&[0x98]); //                              TYA
    c.emit(&[0x48]); //                              PHA      (as the KERNAL's $FF48 does)
    let kernal_entry = c.pc();
    c.emit(&[0xA5, 0x01]); //                        kernal_entry: LDA $01
    c.emit(&[0x48]); //                              PHA              save banking
    c.emit(&[0xA9, p.play_iomap]); //                LDA #iomap(play)
    c.emit(&[0x85, 0x01]); //                        STA $01          banking for play
    c.emit(&[0xA9, 0xFF]); //                        LDA #$FF
    c.emit(&[0x8D, 0x19, 0xD0]); //                  STA $D019        ack VIC
    c.emit(&[0xAD, 0x0D, 0xDC]); //                  LDA $DC0D        ack CIA1
    let play_call = c.pc();
    c.emit(&[0x20, lo(p.play), hi(p.play)]); //      JSR play
    let play_return = c.pc();
    c.emit(&[0x68]); //                              PLA
    c.emit(&[0x85, 0x01]); //                        STA $01          restore banking
    c.emit(&[0x68]); //                              PLA
    c.emit(&[0xA8]); //                              TAY
    c.emit(&[0x68]); //                              PLA
    c.emit(&[0xAA]); //                              TAX
    c.emit(&[0x68]); //                              PLA
    c.emit(&[0x40]); //                              RTI
    let end = c.pc();

    c.patch(kernal_lo, lo(kernal_entry));
    c.patch(kernal_hi, hi(kernal_entry));
    c.patch(hw_lo, lo(hw_entry));
    c.patch(hw_hi, hi(hw_entry));
    debug_assert!(c.bytes.len() <= MAX_LEN);

    let labels = Labels {
        start,
        init_return,
        idle,
        hw_entry: Some(hw_entry),
        kernal_entry: Some(kernal_entry),
        play_call: Some(play_call),
        play_return: Some(play_return),
        end,
    };
    (c.bytes, labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(timing: Timing, cia_latch: Option<u16>) -> DriverParams {
        DriverParams {
            init: 0x1000,
            play: 0x1003,
            song_index: 2,
            init_iomap: 0x37,
            play_iomap: 0x35,
            cia_latch,
            kernal_irq: false,
            timing,
        }
    }

    /// The whole VBI driver at page `$04`, byte for byte.
    #[test]
    fn vbi_listing() {
        let code = build(0x04, &params(Timing::Vbi, Some(0x4025)));
        #[rustfmt::skip]
        let want: &[u8] = &[
            0x78,                   // $0400 SEI
            0xA9, 0x2F,             // $0401 LDA #$2F
            0x85, 0x00,             // $0403 STA $00
            0xA9, 0x37,             // $0405 LDA #$37
            0x85, 0x01,             // $0407 STA $01
            0xA9, 0x7F,             // $0409 LDA #$7F
            0x8D, 0x0D, 0xDC,       // $040B STA $DC0D
            0x8D, 0x0D, 0xDD,       // $040E STA $DD0D
            0xAD, 0x0D, 0xDC,       // $0411 LDA $DC0D
            0xAD, 0x0D, 0xDD,       // $0414 LDA $DD0D
            0xA9, 0x00,             // $0417 LDA #$00
            0x8D, 0x1A, 0xD0,       // $0419 STA $D01A
            0xA9, 0xFF,             // $041C LDA #$FF
            0x8D, 0x19, 0xD0,       // $041E STA $D019
            0xA9, 0x25,             // $0421 LDA #$25
            0x8D, 0x04, 0xDC,       // $0423 STA $DC04
            0xA9, 0x40,             // $0426 LDA #$40
            0x8D, 0x05, 0xDC,       // $0428 STA $DC05
            0xA9, 0x11,             // $042B LDA #$11
            0x8D, 0x0E, 0xDC,       // $042D STA $DC0E
            0xA2, 0x02,             // $0430 LDX #$02
            0x8A,                   // $0432 TXA
            0xA8,                   // $0433 TAY
            0x20, 0x00, 0x10,       // $0434 JSR $1000
            0xA9, 0x68,             // $0437 LDA #<$0468  kernal_entry
            0x8D, 0x14, 0x03,       // $0439 STA $0314
            0xA9, 0x04,             // $043C LDA #>$0468
            0x8D, 0x15, 0x03,       // $043E STA $0315
            0xA9, 0x63,             // $0441 LDA #<$0463  hw_entry
            0x8D, 0xFE, 0xFF,       // $0443 STA $FFFE
            0xA9, 0x04,             // $0446 LDA #>$0463
            0x8D, 0xFF, 0xFF,       // $0448 STA $FFFF
            0xA9, 0x1B,             // $044B LDA #$1B
            0x8D, 0x11, 0xD0,       // $044D STA $D011
            0xA9, 0x00,             // $0450 LDA #$00
            0x8D, 0x12, 0xD0,       // $0452 STA $D012
            0xA9, 0xFF,             // $0455 LDA #$FF
            0x8D, 0x19, 0xD0,       // $0457 STA $D019
            0xA9, 0x01,             // $045A LDA #$01
            0x8D, 0x1A, 0xD0,       // $045C STA $D01A
            0x58,                   // $045F CLI
            0x4C, 0x60, 0x04,       // $0460 JMP $0460
            0x48,                   // $0463 PHA          hw_entry
            0x8A,                   // $0464 TXA
            0x48,                   // $0465 PHA
            0x98,                   // $0466 TYA
            0x48,                   // $0467 PHA
            0xA5, 0x01,             // $0468 LDA $01      kernal_entry
            0x48,                   // $046A PHA
            0xA9, 0x35,             // $046B LDA #$35
            0x85, 0x01,             // $046D STA $01
            0xA9, 0xFF,             // $046F LDA #$FF
            0x8D, 0x19, 0xD0,       // $0471 STA $D019
            0xAD, 0x0D, 0xDC,       // $0474 LDA $DC0D
            0x20, 0x03, 0x10,       // $0477 JSR $1003
            0x68,                   // $047A PLA
            0x85, 0x01,             // $047B STA $01
            0x68,                   // $047D PLA
            0xA8,                   // $047E TAY
            0x68,                   // $047F PLA
            0xAA,                   // $0480 TAX
            0x68,                   // $0481 PLA
            0x40,                   // $0482 RTI
        ];
        assert_eq!(code, want);
        let l = labels(0x04, &params(Timing::Vbi, Some(0x4025)));
        assert_eq!(l.start, 0x0400);
        assert_eq!(l.init_return, 0x0437);
        assert_eq!(l.idle, 0x0460);
        assert_eq!(l.hw_entry, Some(0x0463));
        assert_eq!(l.kernal_entry, Some(0x0468));
        assert_eq!(l.play_call, Some(0x0477));
        assert_eq!(l.play_return, Some(0x047A));
        assert_eq!(l.end, 0x0483);
    }

    /// CIA timing replaces the VIC block with `LDA #$81 : STA $DC0D`.
    #[test]
    fn cia_block() {
        let vbi = build(0x04, &params(Timing::Vbi, Some(0x4025)));
        let cia = build(0x04, &params(Timing::Cia, Some(0x4025)));
        assert_eq!(cia.len(), vbi.len() - 20 + 5);
        assert_eq!(&cia[0x4B..0x50], &[0xA9, 0x81, 0x8D, 0x0D, 0xDC]);
        assert_eq!(cia[0x50], 0x58, "CLI");
    }

    /// RSID: the post-reset KERNAL environment (timer A at the 60 Hz latch,
    /// running, its interrupt enabled), CLI, `JSR init`, then idle.
    #[test]
    fn rsid_driver() {
        let p = DriverParams { kernal_irq: true, init_iomap: 0x37, ..params(Timing::None, Some(0x4025)) };
        let code = build(0x20, &p);
        let l = labels(0x20, &p);
        #[rustfmt::skip]
        let want: &[u8] = &[
            0x78,                   // $2000 SEI
            0xA9, 0x2F,             // $2001 LDA #$2F
            0x85, 0x00,             // $2003 STA $00
            0xA9, 0x37,             // $2005 LDA #$37
            0x85, 0x01,             // $2007 STA $01
            0xA9, 0x7F,             // $2009 LDA #$7F
            0x8D, 0x0D, 0xDC,       // $200B STA $DC0D
            0x8D, 0x0D, 0xDD,       // $200E STA $DD0D
            0xAD, 0x0D, 0xDC,       // $2011 LDA $DC0D
            0xAD, 0x0D, 0xDD,       // $2014 LDA $DD0D
            0xA9, 0x00,             // $2017 LDA #$00
            0x8D, 0x1A, 0xD0,       // $2019 STA $D01A
            0xA9, 0xFF,             // $201C LDA #$FF
            0x8D, 0x19, 0xD0,       // $201E STA $D019
            0xA9, 0x25,             // $2021 LDA #$25
            0x8D, 0x04, 0xDC,       // $2023 STA $DC04
            0xA9, 0x40,             // $2026 LDA #$40
            0x8D, 0x05, 0xDC,       // $2028 STA $DC05
            0xA9, 0x11,             // $202B LDA #$11
            0x8D, 0x0E, 0xDC,       // $202D STA $DC0E
            0xA9, 0x81,             // $2030 LDA #$81
            0x8D, 0x0D, 0xDC,       // $2032 STA $DC0D
            0xA2, 0x02,             // $2035 LDX #$02
            0x8A,                   // $2037 TXA
            0xA8,                   // $2038 TAY
            0x58,                   // $2039 CLI
            0x20, 0x00, 0x10,       // $203A JSR $1000
            0x4C, 0x3D, 0x20,       // $203D JMP $203D
        ];
        assert_eq!(code, want);
        assert_eq!(l.init_return, 0x203D);
        assert_eq!(l.idle, 0x203D);
        assert_eq!(l.end, 0x2040);
        assert_eq!(l.play_call, None);
    }

    /// PSID with play address 0: the timer runs but its interrupt stays off,
    /// I stays set, idle after `JSR init`.
    #[test]
    fn psid_play_zero_driver() {
        let code = build(0x20, &params(Timing::None, Some(0x4025)));
        assert_eq!(&code[0x30..], &[0xA2, 0x02, 0x8A, 0xA8, 0x20, 0x00, 0x10, 0x4C, 0x37, 0x20]);
    }
}
