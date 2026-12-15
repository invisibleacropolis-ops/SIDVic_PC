//! Minimal KERNAL stub: 8 KB image for `$E000-$FFFF`, assembled by hand.
//!
//! There is no KERNAL ROM here. The stub provides just enough of the C64's
//! interrupt plumbing that tunes which install `$0314`/`$0318` handlers (or
//! rely on the default ones) behave as on the real machine. Every other byte
//! is `RTS`, so a stray `JSR` into the KERNAL returns harmlessly.
//!
//! The IRQ path mirrors the real KERNAL: `$FFFE -> $FF48` pushes A, X, Y,
//! tests the pushed B flag and jumps through `$0316` (BRK) or `$0314` (IRQ);
//! the default `$0314` handler acknowledges CIA1 and pops back out.
//!
//! The entry-point layout and the hardware-vector idea follow crabsid's
//! `memory.rs` (MIT); see `CREDITS.md`.

/// First address covered by the stub.
pub const BASE: u16 = 0xE000;
/// Size of the stub in bytes (`$E000-$FFFF`).
pub const SIZE: usize = 0x2000;

/// `RTS`, the fill byte.
const RTS: u8 = 0x60;

/// Default RAM IRQ vector (`$0314`): the "normal" IRQ routine.
pub const DEFAULT_IRQ_VECTOR: u16 = 0xEA31;
/// Default RAM BRK vector (`$0316`): pops registers and returns.
pub const DEFAULT_BRK_VECTOR: u16 = 0xEA81;
/// Default RAM NMI vector (`$0318`): a bare `RTI`.
pub const DEFAULT_NMI_VECTOR: u16 = 0xFEC1;

const IRQ_ENTRY: u16 = 0xFF48;
const NMI_ENTRY: u16 = 0xFE43;
const RESET_ENTRY: u16 = 0xFCE2;

/// Copy `bytes` into `image` at CPU address `addr`.
fn put(image: &mut [u8; SIZE], addr: u16, bytes: &[u8]) {
    let start = usize::from(addr - BASE);
    image[start..start + bytes.len()].copy_from_slice(bytes);
}

/// Build the stub image; index 0 is `$E000`.
pub fn image() -> [u8; SIZE] {
    let mut image = [RTS; SIZE];

    // $FF48: hardware IRQ/BRK entry. Pushes A, X, Y, then reads the saved
    // status byte (the CPU pushed it above them, at $0104,X after TSX) and
    // dispatches on its B flag (bit 4).
    put(
        &mut image,
        IRQ_ENTRY,
        &[
            0x48, //             PHA
            0x8A, //             TXA
            0x48, //             PHA
            0x98, //             TYA
            0x48, //             PHA
            0xBA, //             TSX
            0xBD, 0x04, 0x01, // LDA $0104,X
            0x29, 0x10, //       AND #$10
            0xF0, 0x03, //       BEQ +3      (B clear: a real IRQ)
            0x6C, 0x16, 0x03, // JMP ($0316)   BRK vector
            0x6C, 0x14, 0x03, // JMP ($0314)   IRQ vector
        ],
    );

    // $EA31: default IRQ routine; the real one scans the keyboard, here it
    // goes straight to the acknowledge step.
    put(&mut image, 0xEA31, &[0x4C, 0x7E, 0xEA]); // JMP $EA7E

    // $EA7E: acknowledge the CIA1 interrupt by reading its ICR ($DC0D).
    // Falls through into $EA81.
    put(&mut image, 0xEA7E, &[0xAD, 0x0D, 0xDC]); // LDA $DC0D

    // $EA81: default BRK vector and IRQ exit: restore Y, X, A and return.
    put(&mut image, 0xEA81, &[0x68, 0xA8, 0x68, 0xAA, 0x68, 0x40]); // PLA TAY PLA TAX PLA RTI

    // $FE43: hardware NMI entry; jumps through the RAM NMI vector at $0318.
    put(&mut image, NMI_ENTRY, &[0x78, 0x6C, 0x18, 0x03]); // SEI JMP ($0318)

    // $FEBC: the real KERNAL's NMI/IRQ exit: restore Y, X, A and return.
    put(&mut image, 0xFEBC, &[0x68, 0xA8, 0x68, 0xAA, 0x68, 0x40]); // PLA TAY PLA TAX PLA RTI

    // $FEC1: default RAM NMI handler: just return.
    put(&mut image, 0xFEC1, &[0x40]); // RTI

    // $FCE2: reset entry. There is no cold start; spin so a stray reset is
    // visible and harmless.
    put(&mut image, RESET_ENTRY, &[0x4C, 0xE2, 0xFC]); // JMP $FCE2

    // Hardware vectors: NMI, RESET, IRQ.
    put(&mut image, 0xFFFA, &NMI_ENTRY.to_le_bytes());
    put(&mut image, 0xFFFC, &RESET_ENTRY.to_le_bytes());
    put(&mut image, 0xFFFE, &IRQ_ENTRY.to_le_bytes());

    image
}
