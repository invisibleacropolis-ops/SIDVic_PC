//! Opcode semantics: what an instruction does with the data its cycle program
//! moves over the bus. Timing lives in `cycles.rs`; this file is pure ALU and
//! register work.

use super::Cpu;
use super::regs::{FLAG_C, FLAG_D, FLAG_I, FLAG_N, FLAG_V, FLAG_Z};

/// The "magic" constant ORed into A by ANE and LXA. It varies between chips;
/// $EE is what the SingleStepTests fixture was generated with.
const MAGIC: u8 = 0xEE;

/// The operation an opcode performs. Which kind of value it consumes or
/// produces (read operand, store value, read-modify-write, implied) is fixed
/// by the cycle program the opcode is paired with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    /// The cycle program alone defines the instruction (jumps, stack ops).
    None,
    /// BRK and the interrupt/reset sequences: the vector they load PC from.
    Interrupt { vector: u16 },
    // Read operand.
    Lda,
    Ldx,
    Ldy,
    And,
    Ora,
    Eor,
    Adc,
    Sbc,
    Cmp,
    Cpx,
    Cpy,
    Bit,
    // Store value.
    Sta,
    Stx,
    Sty,
    // Read-modify-write (or accumulator when implied).
    Asl,
    Lsr,
    Rol,
    Ror,
    Inc,
    Dec,
    // Undocumented read operand.
    /// LAX: load A and X.
    Lax,
    /// ANC: A &= data; C = N.
    Anc,
    /// ALR: A &= data, then LSR A.
    Alr,
    /// ARR: A &= data, then ROR A with its own C/V rules.
    Arr,
    /// SBX: X = (A & X) - data, without borrow; C as for CMP.
    Sbx,
    /// LAS: A = X = SP = data & SP.
    Las,
    /// ANE (XAA): A = (A | magic) & X & data.
    Ane,
    /// LXA: A = X = (A | magic) & data.
    Lxa,
    // Undocumented store value.
    /// SAX: store A & X.
    Sax,
    /// SHA: store A & X & (H + 1).
    Sha,
    /// SHX: store X & (H + 1).
    Shx,
    /// SHY: store Y & (H + 1).
    Shy,
    /// TAS: SP = A & X, store SP & (H + 1).
    Tas,
    // Undocumented read-modify-write: the RMW op, then a read op on the result.
    Slo,
    Rla,
    Sre,
    Rra,
    Dcp,
    Isc,
    // Implied.
    Clc,
    Sec,
    Cli,
    Sei,
    Clv,
    Cld,
    Sed,
    Tax,
    Tay,
    Txa,
    Tya,
    Tsx,
    Txs,
    Inx,
    Iny,
    Dex,
    Dey,
    Nop,
    /// JAM: the CPU halts.
    Jam,
    /// Conditional branch: taken when `p & mask` is nonzero == `set`.
    Branch { mask: u8, set: bool },
}

impl Cpu {
    pub(super) fn set_flag(&mut self, flag: u8, on: bool) {
        if on {
            self.regs.p |= flag;
        } else {
            self.regs.p &= !flag;
        }
    }

    fn flag(&self, flag: u8) -> bool {
        self.regs.p & flag != 0
    }

    pub(super) fn set_nz(&mut self, value: u8) -> u8 {
        self.set_flag(FLAG_Z, value == 0);
        self.set_flag(FLAG_N, value & 0x80 != 0);
        value
    }

    /// A read-class operation consuming `data`.
    pub(super) fn exec_read(&mut self, op: Op, data: u8) {
        let r = self.regs;
        match op {
            Op::Lda => self.regs.a = self.set_nz(data),
            Op::Ldx => self.regs.x = self.set_nz(data),
            Op::Ldy => self.regs.y = self.set_nz(data),
            Op::And => self.regs.a = self.set_nz(r.a & data),
            Op::Ora => self.regs.a = self.set_nz(r.a | data),
            Op::Eor => self.regs.a = self.set_nz(r.a ^ data),
            Op::Adc => self.adc(data),
            Op::Sbc => self.sbc(data),
            Op::Nop => {}
            Op::Lax => {
                self.regs.a = data;
                self.regs.x = self.set_nz(data);
            }
            Op::Anc => {
                self.regs.a = self.set_nz(r.a & data);
                self.set_flag(FLAG_C, self.regs.a & 0x80 != 0);
            }
            Op::Alr => {
                self.regs.a = self.exec_rmw(Op::Lsr, r.a & data);
            }
            Op::Arr => self.arr(data),
            Op::Ane => self.regs.a = self.set_nz((r.a | MAGIC) & r.x & data),
            Op::Lxa => {
                let value = self.set_nz((r.a | MAGIC) & data);
                self.regs.a = value;
                self.regs.x = value;
            }
            Op::Sbx => {
                let and = r.a & r.x;
                self.set_flag(FLAG_C, and >= data);
                self.regs.x = self.set_nz(and.wrapping_sub(data));
            }
            Op::Las => {
                let value = self.set_nz(data & r.sp);
                self.regs.a = value;
                self.regs.x = value;
                self.regs.sp = value;
            }
            Op::Cmp => self.compare(r.a, data),
            Op::Cpx => self.compare(r.x, data),
            Op::Cpy => self.compare(r.y, data),
            Op::Bit => {
                self.set_flag(FLAG_Z, r.a & data == 0);
                self.set_flag(FLAG_N, data & 0x80 != 0);
                self.set_flag(FLAG_V, data & 0x40 != 0);
            }
            _ => unreachable!("{op:?} is not a read operation"),
        }
    }

    /// The byte a store-class operation writes.
    pub(super) fn store_value(&self, op: Op) -> u8 {
        match op {
            Op::Sta => self.regs.a,
            Op::Stx => self.regs.x,
            Op::Sty => self.regs.y,
            Op::Sax => self.regs.a & self.regs.x,
            _ => unreachable!("{op:?} is not a store operation"),
        }
    }

    /// The address and byte a store-class operation writes. Plain stores use
    /// the effective address; SHA/SHX/SHY/TAS AND the register with the
    /// address's high byte + 1 (the unfixed high byte, plus one), and when the
    /// indexing crossed a page that value also replaces the address's high
    /// byte.
    pub(super) fn store_target(&mut self, op: Op) -> (u16, u8) {
        let r = self.regs;
        let reg = match op {
            Op::Sha => r.a & r.x,
            Op::Shx => r.x,
            Op::Shy => r.y,
            Op::Tas => {
                self.regs.sp = r.a & r.x;
                r.a & r.x
            }
            _ => return (self.ea, self.store_value(op)),
        };
        // `ea` holds the fixed address after a page cross, else the unfixed one.
        let unfixed_hi = ((self.ea >> 8) as u8).wrapping_sub(self.fix as u8);
        let value = reg & unfixed_hi.wrapping_add(1);
        let addr = if self.fix { (value as u16) << 8 | (self.ea & 0x00FF) } else { self.ea };
        (addr, value)
    }

    /// A read-modify-write operation: returns the modified byte.
    pub(super) fn exec_rmw(&mut self, op: Op, data: u8) -> u8 {
        // The undocumented combinations: the RMW op, then a read op that
        // consumes its result (the flags of the second op win).
        let combined = match op {
            Op::Slo => Some((Op::Asl, Op::Ora)),
            Op::Rla => Some((Op::Rol, Op::And)),
            Op::Sre => Some((Op::Lsr, Op::Eor)),
            Op::Rra => Some((Op::Ror, Op::Adc)),
            Op::Dcp => Some((Op::Dec, Op::Cmp)),
            Op::Isc => Some((Op::Inc, Op::Sbc)),
            _ => None,
        };
        if let Some((rmw, read)) = combined {
            let result = self.exec_rmw(rmw, data);
            self.exec_read(read, result);
            return result;
        }
        let carry_in = self.flag(FLAG_C);
        let (result, carry_out) = match op {
            Op::Asl => (data << 1, Some(data & 0x80 != 0)),
            Op::Lsr => (data >> 1, Some(data & 0x01 != 0)),
            Op::Rol => ((data << 1) | carry_in as u8, Some(data & 0x80 != 0)),
            Op::Ror => ((data >> 1) | ((carry_in as u8) << 7), Some(data & 0x01 != 0)),
            Op::Inc => (data.wrapping_add(1), None),
            Op::Dec => (data.wrapping_sub(1), None),
            _ => unreachable!("{op:?} is not a read-modify-write operation"),
        };
        if let Some(c) = carry_out {
            self.set_flag(FLAG_C, c);
        }
        self.set_nz(result)
    }

    /// An implied (or accumulator) operation.
    pub(super) fn exec_implied(&mut self, op: Op) {
        let r = self.regs;
        match op {
            Op::Clc => self.set_flag(FLAG_C, false),
            Op::Sec => self.set_flag(FLAG_C, true),
            Op::Cli => self.set_flag(FLAG_I, false),
            Op::Sei => self.set_flag(FLAG_I, true),
            Op::Clv => self.set_flag(FLAG_V, false),
            Op::Cld => self.set_flag(FLAG_D, false),
            Op::Sed => self.set_flag(FLAG_D, true),
            Op::Tax => self.regs.x = self.set_nz(r.a),
            Op::Tay => self.regs.y = self.set_nz(r.a),
            Op::Txa => self.regs.a = self.set_nz(r.x),
            Op::Tya => self.regs.a = self.set_nz(r.y),
            Op::Tsx => self.regs.x = self.set_nz(r.sp),
            Op::Txs => self.regs.sp = r.x,
            Op::Inx => self.regs.x = self.set_nz(r.x.wrapping_add(1)),
            Op::Iny => self.regs.y = self.set_nz(r.y.wrapping_add(1)),
            Op::Dex => self.regs.x = self.set_nz(r.x.wrapping_sub(1)),
            Op::Dey => self.regs.y = self.set_nz(r.y.wrapping_sub(1)),
            Op::Nop => {}
            Op::Asl | Op::Lsr | Op::Rol | Op::Ror => self.regs.a = self.exec_rmw(op, r.a),
            _ => unreachable!("{op:?} is not an implied operation"),
        }
    }

    /// Whether a branch operation is taken.
    pub(super) fn branch_taken(&self, op: Op) -> bool {
        match op {
            Op::Branch { mask, set } => self.flag(mask) == set,
            _ => unreachable!("{op:?} is not a branch"),
        }
    }

    /// ARR: AND, then ROR A. Binary mode takes C and V from bits 6 and 5 of
    /// the result. Decimal mode (NMOS) takes V from the pre-fix-up result,
    /// applies a BCD fix-up to each nibble, and takes C from the high nibble.
    fn arr(&mut self, data: u8) {
        let and = (self.regs.a & data) as u16;
        let carry = self.flag(FLAG_C) as u16;
        let mut result = (and >> 1) | (carry << 7);
        self.set_nz(result as u8);
        if !self.flag(FLAG_D) {
            self.set_flag(FLAG_V, (result ^ (result << 1)) & 0x40 != 0);
            self.set_flag(FLAG_C, result & 0x40 != 0);
        } else {
            self.set_flag(FLAG_V, (result ^ and) & 0x40 != 0);
            if (and & 0x0F) + (and & 0x01) > 5 {
                result = (result & 0xF0) | ((result + 6) & 0x0F);
            }
            if (and & 0xF0) + (and & 0x10) > 0x50 {
                result = (result & 0x0F) | ((result + 0x60) & 0xF0);
                self.set_flag(FLAG_C, true);
            } else {
                self.set_flag(FLAG_C, false);
            }
        }
        self.regs.a = result as u8;
    }

    fn compare(&mut self, reg: u8, data: u8) {
        self.set_flag(FLAG_C, reg >= data);
        self.set_nz(reg.wrapping_sub(data));
    }

    /// ADC, including NMOS decimal mode: Z comes from the binary sum, N and V
    /// from the intermediate after the low-nibble fix-up, and invalid BCD
    /// digits are processed as the NMOS adder does.
    fn adc(&mut self, data: u8) {
        let a = self.regs.a as u16;
        let v = data as u16;
        let c = self.flag(FLAG_C) as u16;
        let binary = a + v + c;
        if !self.flag(FLAG_D) {
            self.set_flag(FLAG_C, binary > 0xFF);
            self.set_flag(FLAG_V, (!(a ^ v) & (a ^ binary) & 0x80) != 0);
            self.regs.a = self.set_nz(binary as u8);
            return;
        }
        let mut lo = (a & 0x0F) + (v & 0x0F) + c;
        if lo > 0x09 {
            lo += 0x06;
        }
        let mut t = (a & 0xF0) + (v & 0xF0) + if lo > 0x0F { 0x10 } else { 0 } + (lo & 0x0F);
        self.set_flag(FLAG_Z, binary & 0xFF == 0);
        self.set_flag(FLAG_N, t & 0x80 != 0);
        self.set_flag(FLAG_V, ((a ^ t) & 0x80 != 0) && ((a ^ v) & 0x80 == 0));
        if (t & 0x1F0) > 0x90 {
            t += 0x60;
        }
        self.set_flag(FLAG_C, (t & 0xFF0) > 0xF0);
        self.regs.a = t as u8;
    }

    /// SBC, including NMOS decimal mode: all flags come from the binary
    /// difference; only the accumulator gets the decimal fix-up.
    fn sbc(&mut self, data: u8) {
        let a = self.regs.a as u16;
        let v = data as u16;
        let borrow = !self.flag(FLAG_C) as u16;
        let binary = a.wrapping_sub(v).wrapping_sub(borrow);
        self.set_flag(FLAG_C, binary < 0x100);
        self.set_flag(FLAG_V, ((a ^ binary) & (a ^ v) & 0x80) != 0);
        self.set_nz(binary as u8);
        if !self.flag(FLAG_D) {
            self.regs.a = binary as u8;
            return;
        }
        let mut lo = (a & 0x0F).wrapping_sub(v & 0x0F).wrapping_sub(borrow);
        let mut t = if lo & 0x10 != 0 {
            lo = lo.wrapping_sub(0x06) & 0x0F;
            lo | (a & 0xF0).wrapping_sub(v & 0xF0).wrapping_sub(0x10)
        } else {
            (lo & 0x0F) | (a & 0xF0).wrapping_sub(v & 0xF0)
        };
        if t & 0x100 != 0 {
            t = t.wrapping_sub(0x60);
        }
        self.regs.a = t as u8;
    }
}
