//! Per-opcode cycle programs.
//!
//! Every instruction is its opcode fetch followed by a static list of
//! [`Uop`]s. Each uop is exactly one bus access plus the internal work done in
//! that cycle, so a cycle program is a cycle-by-cycle transcript of the NMOS
//! bus, dummy reads and RMW double writes included. A few uops may end the
//! program early (no page crossing, branch not taken). Interrupt and reset
//! sequences are programs too, so they share the same stepping machinery.

use super::exec::Op;
use super::regs::{FLAG_C, FLAG_N, FLAG_V, FLAG_Z};

/// One CPU cycle: one bus access and its internal work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Uop {
    // Operand and address fetch.
    /// Read PC++, execute the read op on it (immediate mode).
    Immediate,
    /// Dummy read of PC, execute the implied op.
    Implied,
    /// Read PC++ into the effective-address low byte (high byte cleared).
    FetchAdl,
    /// Read PC++ into the effective-address high byte.
    FetchAdh,
    /// Read PC++ as the high byte; add X to the low byte without carrying into
    /// the high byte, remembering whether a fix-up is needed.
    FetchAdhX,
    /// As [`Uop::FetchAdhX`] with Y.
    FetchAdhY,
    /// Dummy read of the zero-page address, then add X within page zero.
    ZpIndexX,
    /// As [`Uop::ZpIndexX`] with Y.
    ZpIndexY,
    /// Read PC++ into the zero-page pointer.
    FetchPtr,
    /// Dummy read of the pointer, then add X within page zero.
    PtrIndexX,
    /// Read the pointer into the effective-address low byte; pointer++
    /// (wrapping within page zero).
    FetchPtrLo,
    /// Read the pointer into the effective-address high byte.
    FetchPtrHi,
    /// Read the pointer as the high byte; add Y to the low byte as
    /// [`Uop::FetchAdhX`] does.
    FetchPtrHiY,
    /// Read the (possibly unfixed) effective address. Without a page
    /// crossing this is the operand read and the instruction ends; with one
    /// it is a dummy read and the high byte is fixed.
    ReadOrFix,
    /// Dummy read of the unfixed effective address, then fix the high byte.
    DummyFix,

    // Data access at the effective address.
    /// Read the effective address and execute the read op.
    Read,
    /// Write the op's store value to the effective address.
    Write,
    /// RMW: read the effective address into the data latch.
    RmwRead,
    /// RMW: write the unmodified byte back, then modify it.
    RmwDummyWrite,
    /// RMW: write the modified byte.
    RmwWrite,

    // Control flow.
    /// Read PC as the high byte and jump to the effective address.
    FetchAdhJump,
    /// JMP (ind): read the pointer's low byte.
    ReadIndirectLo,
    /// JMP (ind): read the pointer's high byte without carrying into the
    /// pointer's high byte (the NMOS page-wrap bug), and jump.
    ReadIndirectHiJump,
    /// Read PC++ as the branch offset; end unless the branch is taken.
    BranchOffset,
    /// Dummy read of PC, add the offset to PCL; end unless the page changed.
    BranchTaken,
    /// Dummy read of the unfixed PC, then fix PCH.
    BranchFix,

    // Stack and vectors.
    /// Dummy read of PC.
    DummyReadPc,
    /// Dummy read of PC, then PC++.
    DummyReadPcInc,
    /// Dummy read of the stack top.
    DummyStack,
    /// Dummy read of the stack top, then SP-- (reset's suppressed pushes).
    DummyStackDec,
    /// Push PCH.
    PushPch,
    /// Push PCL.
    PushPcl,
    /// Push A.
    PushA,
    /// Push P with the B bit set (PHP, BRK). For BRK, an NMI latched by now
    /// switches the vector to $FFFA first (NMI hijack).
    PushPBreak,
    /// Push P with the B bit clear and bit 5 set (IRQ, NMI), with the same
    /// NMI hijack check as [`Uop::PushPBreak`].
    PushPIrq,
    /// SP++, pull A (sets N and Z).
    PullA,
    /// SP++, pull P (B cleared, bit 5 set).
    PullP,
    /// SP++, pull PCL.
    PullPcl,
    /// SP++, pull PCH.
    PullPch,
    /// Read the vector's low byte and set I.
    VectorLo,
    /// Read the vector's high byte and jump.
    VectorHi,

    // Halted CPU.
    /// JAM: read a fixed address.
    JamRead(u16),
    /// JAM: read $FFFF and stay on this uop, so the CPU never fetches again.
    JamHold,
}

impl Uop {
    /// `true` for the uops whose bus access is a write. RDY does not stall
    /// these cycles.
    pub(crate) const fn is_write(self) -> bool {
        matches!(
            self,
            Write | RmwDummyWrite | RmwWrite | PushPch | PushPcl | PushA | PushPBreak | PushPIrq
        )
    }
}

use Uop::*;

const IMP: &[Uop] = &[Implied];
const IMM: &[Uop] = &[Immediate];

const ZP_R: &[Uop] = &[FetchAdl, Read];
const ZP_W: &[Uop] = &[FetchAdl, Write];
const ZP_M: &[Uop] = &[FetchAdl, RmwRead, RmwDummyWrite, RmwWrite];
const ZPX_R: &[Uop] = &[FetchAdl, ZpIndexX, Read];
const ZPX_W: &[Uop] = &[FetchAdl, ZpIndexX, Write];
const ZPX_M: &[Uop] = &[FetchAdl, ZpIndexX, RmwRead, RmwDummyWrite, RmwWrite];
const ZPY_R: &[Uop] = &[FetchAdl, ZpIndexY, Read];
const ZPY_W: &[Uop] = &[FetchAdl, ZpIndexY, Write];

const ABS_R: &[Uop] = &[FetchAdl, FetchAdh, Read];
const ABS_W: &[Uop] = &[FetchAdl, FetchAdh, Write];
const ABS_M: &[Uop] = &[FetchAdl, FetchAdh, RmwRead, RmwDummyWrite, RmwWrite];
const ABY_M: &[Uop] = &[FetchAdl, FetchAdhY, DummyFix, RmwRead, RmwDummyWrite, RmwWrite];
const ABX_R: &[Uop] = &[FetchAdl, FetchAdhX, ReadOrFix, Read];
const ABX_W: &[Uop] = &[FetchAdl, FetchAdhX, DummyFix, Write];
const ABX_M: &[Uop] = &[FetchAdl, FetchAdhX, DummyFix, RmwRead, RmwDummyWrite, RmwWrite];
const ABY_R: &[Uop] = &[FetchAdl, FetchAdhY, ReadOrFix, Read];
const ABY_W: &[Uop] = &[FetchAdl, FetchAdhY, DummyFix, Write];

const IZX_R: &[Uop] = &[FetchPtr, PtrIndexX, FetchPtrLo, FetchPtrHi, Read];
const IZX_W: &[Uop] = &[FetchPtr, PtrIndexX, FetchPtrLo, FetchPtrHi, Write];
const IZY_R: &[Uop] = &[FetchPtr, FetchPtrLo, FetchPtrHiY, ReadOrFix, Read];
const IZY_W: &[Uop] = &[FetchPtr, FetchPtrLo, FetchPtrHiY, DummyFix, Write];

const IZX_M: &[Uop] =
    &[FetchPtr, PtrIndexX, FetchPtrLo, FetchPtrHi, RmwRead, RmwDummyWrite, RmwWrite];
const IZY_M: &[Uop] =
    &[FetchPtr, FetchPtrLo, FetchPtrHiY, DummyFix, RmwRead, RmwDummyWrite, RmwWrite];

/// The fixture's JAM read pattern after the opcode fetch: PC (not advanced),
/// then $FFFF, $FFFE, $FFFE, $FFFF, and $FFFF for as long as the CPU is on.
const JAM: &[Uop] = &[DummyReadPc, JamRead(0xFFFF), JamRead(0xFFFE), JamRead(0xFFFE), JamRead(0xFFFF), JamHold];

const BRANCH: &[Uop] = &[BranchOffset, BranchTaken, BranchFix];
const JMP_ABS: &[Uop] = &[FetchAdl, FetchAdhJump];
const JMP_IND: &[Uop] = &[FetchAdl, FetchAdh, ReadIndirectLo, ReadIndirectHiJump];
const JSR: &[Uop] = &[FetchAdl, DummyStack, PushPch, PushPcl, FetchAdhJump];
const RTS: &[Uop] = &[DummyReadPc, DummyStack, PullPcl, PullPch, DummyReadPcInc];
const RTI: &[Uop] = &[DummyReadPc, DummyStack, PullP, PullPcl, PullPch];
const BRK: &[Uop] = &[DummyReadPcInc, PushPch, PushPcl, PushPBreak, VectorLo, VectorHi];
const PHA: &[Uop] = &[DummyReadPc, PushA];
const PHP: &[Uop] = &[DummyReadPc, PushPBreak];
const PLA: &[Uop] = &[DummyReadPc, DummyStack, PullA];
const PLP: &[Uop] = &[DummyReadPc, DummyStack, PullP];

/// NMI vector.
pub(crate) const NMI_VECTOR: u16 = 0xFFFA;
/// BRK/IRQ vector.
pub(crate) const IRQ_VECTOR: u16 = 0xFFFE;
/// Reset vector.
pub(crate) const RESET_VECTOR: u16 = 0xFFFC;

/// The IRQ/NMI sequence after its first cycle, a read of PC that replaces the
/// opcode fetch (PC is not incremented): 7 cycles in all. It starts with the
/// IRQ vector; `PushPIrq` switches to the NMI vector if an NMI is latched.
pub(crate) const INTERRUPT: &[Uop] = &[DummyReadPc, PushPch, PushPcl, PushPIrq, VectorLo, VectorHi];

/// The reset sequence: 7 cycles including the discarded opcode fetch. The
/// three stack pushes happen as reads, so SP still drops by 3.
pub(crate) const RESET: &[Uop] = &[
    DummyReadPc,
    DummyReadPc,
    DummyStackDec,
    DummyStackDec,
    DummyStackDec,
    VectorLo,
    VectorHi,
];

const fn branch(mask: u8, set: bool) -> (&'static [Uop], Op) {
    (BRANCH, Op::Branch { mask, set })
}

/// The cycle program (after the opcode fetch) and operation for `opcode`.
pub(crate) fn decode(opcode: u8) -> (&'static [Uop], Op) {
    match opcode {
        // Loads.
        0xA9 => (IMM, Op::Lda),
        0xA5 => (ZP_R, Op::Lda),
        0xB5 => (ZPX_R, Op::Lda),
        0xAD => (ABS_R, Op::Lda),
        0xBD => (ABX_R, Op::Lda),
        0xB9 => (ABY_R, Op::Lda),
        0xA1 => (IZX_R, Op::Lda),
        0xB1 => (IZY_R, Op::Lda),
        0xA2 => (IMM, Op::Ldx),
        0xA6 => (ZP_R, Op::Ldx),
        0xB6 => (ZPY_R, Op::Ldx),
        0xAE => (ABS_R, Op::Ldx),
        0xBE => (ABY_R, Op::Ldx),
        0xA0 => (IMM, Op::Ldy),
        0xA4 => (ZP_R, Op::Ldy),
        0xB4 => (ZPX_R, Op::Ldy),
        0xAC => (ABS_R, Op::Ldy),
        0xBC => (ABX_R, Op::Ldy),

        // Stores.
        0x85 => (ZP_W, Op::Sta),
        0x95 => (ZPX_W, Op::Sta),
        0x8D => (ABS_W, Op::Sta),
        0x9D => (ABX_W, Op::Sta),
        0x99 => (ABY_W, Op::Sta),
        0x81 => (IZX_W, Op::Sta),
        0x91 => (IZY_W, Op::Sta),
        0x86 => (ZP_W, Op::Stx),
        0x96 => (ZPY_W, Op::Stx),
        0x8E => (ABS_W, Op::Stx),
        0x84 => (ZP_W, Op::Sty),
        0x94 => (ZPX_W, Op::Sty),
        0x8C => (ABS_W, Op::Sty),

        // ALU group: ORA AND EOR ADC CMP SBC share one addressing layout.
        0x09 => (IMM, Op::Ora),
        0x05 => (ZP_R, Op::Ora),
        0x15 => (ZPX_R, Op::Ora),
        0x0D => (ABS_R, Op::Ora),
        0x1D => (ABX_R, Op::Ora),
        0x19 => (ABY_R, Op::Ora),
        0x01 => (IZX_R, Op::Ora),
        0x11 => (IZY_R, Op::Ora),
        0x29 => (IMM, Op::And),
        0x25 => (ZP_R, Op::And),
        0x35 => (ZPX_R, Op::And),
        0x2D => (ABS_R, Op::And),
        0x3D => (ABX_R, Op::And),
        0x39 => (ABY_R, Op::And),
        0x21 => (IZX_R, Op::And),
        0x31 => (IZY_R, Op::And),
        0x49 => (IMM, Op::Eor),
        0x45 => (ZP_R, Op::Eor),
        0x55 => (ZPX_R, Op::Eor),
        0x4D => (ABS_R, Op::Eor),
        0x5D => (ABX_R, Op::Eor),
        0x59 => (ABY_R, Op::Eor),
        0x41 => (IZX_R, Op::Eor),
        0x51 => (IZY_R, Op::Eor),
        0x69 => (IMM, Op::Adc),
        0x65 => (ZP_R, Op::Adc),
        0x75 => (ZPX_R, Op::Adc),
        0x6D => (ABS_R, Op::Adc),
        0x7D => (ABX_R, Op::Adc),
        0x79 => (ABY_R, Op::Adc),
        0x61 => (IZX_R, Op::Adc),
        0x71 => (IZY_R, Op::Adc),
        0xC9 => (IMM, Op::Cmp),
        0xC5 => (ZP_R, Op::Cmp),
        0xD5 => (ZPX_R, Op::Cmp),
        0xCD => (ABS_R, Op::Cmp),
        0xDD => (ABX_R, Op::Cmp),
        0xD9 => (ABY_R, Op::Cmp),
        0xC1 => (IZX_R, Op::Cmp),
        0xD1 => (IZY_R, Op::Cmp),
        0xE9 => (IMM, Op::Sbc),
        0xE5 => (ZP_R, Op::Sbc),
        0xF5 => (ZPX_R, Op::Sbc),
        0xED => (ABS_R, Op::Sbc),
        0xFD => (ABX_R, Op::Sbc),
        0xF9 => (ABY_R, Op::Sbc),
        0xE1 => (IZX_R, Op::Sbc),
        0xF1 => (IZY_R, Op::Sbc),
        0xE0 => (IMM, Op::Cpx),
        0xE4 => (ZP_R, Op::Cpx),
        0xEC => (ABS_R, Op::Cpx),
        0xC0 => (IMM, Op::Cpy),
        0xC4 => (ZP_R, Op::Cpy),
        0xCC => (ABS_R, Op::Cpy),
        0x24 => (ZP_R, Op::Bit),
        0x2C => (ABS_R, Op::Bit),

        // Shifts, rotates, increments: accumulator or read-modify-write.
        0x0A => (IMP, Op::Asl),
        0x06 => (ZP_M, Op::Asl),
        0x16 => (ZPX_M, Op::Asl),
        0x0E => (ABS_M, Op::Asl),
        0x1E => (ABX_M, Op::Asl),
        0x2A => (IMP, Op::Rol),
        0x26 => (ZP_M, Op::Rol),
        0x36 => (ZPX_M, Op::Rol),
        0x2E => (ABS_M, Op::Rol),
        0x3E => (ABX_M, Op::Rol),
        0x4A => (IMP, Op::Lsr),
        0x46 => (ZP_M, Op::Lsr),
        0x56 => (ZPX_M, Op::Lsr),
        0x4E => (ABS_M, Op::Lsr),
        0x5E => (ABX_M, Op::Lsr),
        0x6A => (IMP, Op::Ror),
        0x66 => (ZP_M, Op::Ror),
        0x76 => (ZPX_M, Op::Ror),
        0x6E => (ABS_M, Op::Ror),
        0x7E => (ABX_M, Op::Ror),
        0xE6 => (ZP_M, Op::Inc),
        0xF6 => (ZPX_M, Op::Inc),
        0xEE => (ABS_M, Op::Inc),
        0xFE => (ABX_M, Op::Inc),
        0xC6 => (ZP_M, Op::Dec),
        0xD6 => (ZPX_M, Op::Dec),
        0xCE => (ABS_M, Op::Dec),
        0xDE => (ABX_M, Op::Dec),

        // Implied.
        0x18 => (IMP, Op::Clc),
        0x38 => (IMP, Op::Sec),
        0x58 => (IMP, Op::Cli),
        0x78 => (IMP, Op::Sei),
        0xB8 => (IMP, Op::Clv),
        0xD8 => (IMP, Op::Cld),
        0xF8 => (IMP, Op::Sed),
        0xAA => (IMP, Op::Tax),
        0xA8 => (IMP, Op::Tay),
        0x8A => (IMP, Op::Txa),
        0x98 => (IMP, Op::Tya),
        0xBA => (IMP, Op::Tsx),
        0x9A => (IMP, Op::Txs),
        0xE8 => (IMP, Op::Inx),
        0xC8 => (IMP, Op::Iny),
        0xCA => (IMP, Op::Dex),
        0x88 => (IMP, Op::Dey),
        0xEA => (IMP, Op::Nop),

        // Branches.
        0x10 => branch(FLAG_N, false),
        0x30 => branch(FLAG_N, true),
        0x50 => branch(FLAG_V, false),
        0x70 => branch(FLAG_V, true),
        0x90 => branch(FLAG_C, false),
        0xB0 => branch(FLAG_C, true),
        0xD0 => branch(FLAG_Z, false),
        0xF0 => branch(FLAG_Z, true),

        // Jumps, subroutines, interrupts, stack.
        0x4C => (JMP_ABS, Op::None),
        0x6C => (JMP_IND, Op::None),
        0x20 => (JSR, Op::None),
        0x60 => (RTS, Op::None),
        0x40 => (RTI, Op::None),
        0x00 => (BRK, Op::Interrupt { vector: IRQ_VECTOR }),
        0x48 => (PHA, Op::None),
        0x08 => (PHP, Op::None),
        0x68 => (PLA, Op::None),
        0x28 => (PLP, Op::None),

        // Stable undocumented opcodes. Combined read-modify-write ops.
        0x03 => (IZX_M, Op::Slo),
        0x07 => (ZP_M, Op::Slo),
        0x0F => (ABS_M, Op::Slo),
        0x13 => (IZY_M, Op::Slo),
        0x17 => (ZPX_M, Op::Slo),
        0x1B => (ABY_M, Op::Slo),
        0x1F => (ABX_M, Op::Slo),
        0x23 => (IZX_M, Op::Rla),
        0x27 => (ZP_M, Op::Rla),
        0x2F => (ABS_M, Op::Rla),
        0x33 => (IZY_M, Op::Rla),
        0x37 => (ZPX_M, Op::Rla),
        0x3B => (ABY_M, Op::Rla),
        0x3F => (ABX_M, Op::Rla),
        0x43 => (IZX_M, Op::Sre),
        0x47 => (ZP_M, Op::Sre),
        0x4F => (ABS_M, Op::Sre),
        0x53 => (IZY_M, Op::Sre),
        0x57 => (ZPX_M, Op::Sre),
        0x5B => (ABY_M, Op::Sre),
        0x5F => (ABX_M, Op::Sre),
        0x63 => (IZX_M, Op::Rra),
        0x67 => (ZP_M, Op::Rra),
        0x6F => (ABS_M, Op::Rra),
        0x73 => (IZY_M, Op::Rra),
        0x77 => (ZPX_M, Op::Rra),
        0x7B => (ABY_M, Op::Rra),
        0x7F => (ABX_M, Op::Rra),
        0xC3 => (IZX_M, Op::Dcp),
        0xC7 => (ZP_M, Op::Dcp),
        0xCF => (ABS_M, Op::Dcp),
        0xD3 => (IZY_M, Op::Dcp),
        0xD7 => (ZPX_M, Op::Dcp),
        0xDB => (ABY_M, Op::Dcp),
        0xDF => (ABX_M, Op::Dcp),
        0xE3 => (IZX_M, Op::Isc),
        0xE7 => (ZP_M, Op::Isc),
        0xEF => (ABS_M, Op::Isc),
        0xF3 => (IZY_M, Op::Isc),
        0xF7 => (ZPX_M, Op::Isc),
        0xFB => (ABY_M, Op::Isc),
        0xFF => (ABX_M, Op::Isc),
        // SAX, LAX.
        0x83 => (IZX_W, Op::Sax),
        0x87 => (ZP_W, Op::Sax),
        0x8F => (ABS_W, Op::Sax),
        0x97 => (ZPY_W, Op::Sax),
        0xA3 => (IZX_R, Op::Lax),
        0xA7 => (ZP_R, Op::Lax),
        0xAF => (ABS_R, Op::Lax),
        0xB3 => (IZY_R, Op::Lax),
        0xB7 => (ZPY_R, Op::Lax),
        0xBF => (ABY_R, Op::Lax),
        // Immediate-mode oddities, LAS, and the SBC duplicate.
        0x0B | 0x2B => (IMM, Op::Anc),
        0x4B => (IMM, Op::Alr),
        0x6B => (IMM, Op::Arr),
        0xCB => (IMM, Op::Sbx),
        0xBB => (ABY_R, Op::Las),
        0xEB => (IMM, Op::Sbc),
        // NOP variants: the operand is fetched (dummy reads included) and ignored.
        0x1A | 0x3A | 0x5A | 0x7A | 0xDA | 0xFA => (IMP, Op::Nop),
        0x80 | 0x82 | 0x89 | 0xC2 | 0xE2 => (IMM, Op::Nop),
        0x04 | 0x44 | 0x64 => (ZP_R, Op::Nop),
        0x14 | 0x34 | 0x54 | 0x74 | 0xD4 | 0xF4 => (ZPX_R, Op::Nop),
        0x0C => (ABS_R, Op::Nop),
        0x1C | 0x3C | 0x5C | 0x7C | 0xDC | 0xFC => (ABX_R, Op::Nop),

        // Unstable opcodes. ANE and LXA are immediate; the SH* stores share
        // the plain indexed-write programs and differ in what they write.
        0x8B => (IMM, Op::Ane),
        0xAB => (IMM, Op::Lxa),
        0x93 => (IZY_W, Op::Sha),
        0x9F => (ABY_W, Op::Sha),
        0x9E => (ABY_W, Op::Shx),
        0x9C => (ABX_W, Op::Shy),
        0x9B => (ABY_W, Op::Tas),

        // JAM (KIL): the CPU halts.
        0x02 | 0x12 | 0x22 | 0x32 | 0x42 | 0x52 | 0x62 | 0x72 | 0x92 | 0xB2 | 0xD2 | 0xF2 => {
            (JAM, Op::Jam)
        }
    }
}
