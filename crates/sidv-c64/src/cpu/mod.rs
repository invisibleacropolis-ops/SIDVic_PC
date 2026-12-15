//! Cycle-stepped NMOS 6502/6510 core.
//!
//! [`Cpu::tick`] runs one cycle, which is exactly one bus access. An
//! instruction is its opcode fetch followed by the opcode's cycle program (see
//! `cycles.rs`); `exec.rs` holds the operations themselves.
//!
//! Interrupts (NMOS behaviour): every cycle produces a poll sample, `IRQ && !I`
//! (I as it stands after the cycle) or an NMI latched by the edge detector.
//! The CPU keeps the last two samples; when an instruction ends, the older one
//! (the end of its second-to-last cycle) decides whether the next "opcode
//! fetch" becomes the IRQ/NMI sequence. A taken branch without a page cross
//! records no sample on its last cycle, so the decision falls on its first
//! cycle (the branch delays IRQ by one instruction). The BRK, IRQ, NMI and
//! reset sequences do not poll at their end: the handler's first instruction
//! always runs. RDY low repeats a read cycle without progress; writes proceed.
//! Each stalled repeat still records a poll sample (if that cycle polls), so a
//! line that rises during a stalled last cycle is taken right after it.
//!
//! NMI hijack: the vector is chosen at the start of the push-P cycle (the 5th
//! of BRK/IRQ), from the NMI latch as it stood at the end of the PCL push. An
//! NMI first seen on the push-P cycle misses it and is taken after the
//! handler's first instruction.

mod cycles;
mod exec;
mod regs;

pub use regs::{
    FLAG_B, FLAG_C, FLAG_D, FLAG_I, FLAG_N, FLAG_U, FLAG_V, FLAG_Z, Registers,
};

use cycles::{INTERRUPT, IRQ_VECTOR, NMI_VECTOR, RESET, RESET_VECTOR, Uop, decode};
use exec::Op;

/// One bus cycle. The CPU calls exactly one of these per [`Cpu::tick`].
pub trait CpuBus {
    /// Read the byte at `addr`.
    fn read(&mut self, addr: u16) -> u8;
    /// Write `value` to `addr`.
    fn write(&mut self, addr: u16, value: u8);
}

/// Input lines sampled by the CPU each cycle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lines {
    /// IRQ asserted (level-triggered).
    pub irq: bool,
    /// NMI asserted (edge-triggered).
    pub nmi: bool,
    /// RDY: `true` means "run"; `false` stalls on read cycles (the read
    /// repeats and the CPU makes no progress). Write cycles proceed.
    pub rdy: bool,
}

impl Lines {
    /// No interrupts asserted and RDY high: the CPU runs freely.
    ///
    /// `Lines::default()` has `rdy = false`, which stalls the CPU on its next
    /// read cycle, so use this for a free-running CPU.
    pub const RUN: Lines = Lines { irq: false, nmi: false, rdy: true };
}

/// The CPU.
#[derive(Clone, Debug)]
pub struct Cpu {
    /// Register file.
    pub regs: Registers,
    /// `true` when the next tick fetches an opcode.
    boundary: bool,
    /// The running cycle program and its operation.
    program: &'static [Uop],
    op: Op,
    /// Index of the next uop in `program`.
    step: usize,
    /// Effective address (also the branch target).
    ea: u16,
    /// Zero-page pointer for the indirect modes.
    ptr: u8,
    /// Data latch (RMW byte, branch offset, low byte of a jump target).
    data: u8,
    /// An indexed address crossed a page: its high byte still needs fixing.
    fix: bool,
    /// PC of the JAM opcode that halted the CPU.
    jam_pc: Option<u16>,
    /// NMI line level on the previous tick (edge detector input).
    nmi_line: bool,
    /// An NMI edge was seen and has not been serviced yet.
    nmi_latch: bool,
    /// Poll samples of the last two recorded cycles: `[older, newer]`.
    poll: [bool; 2],
    /// The next boundary tick starts the IRQ/NMI sequence instead of fetching.
    interrupt_pending: bool,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a uop ended its instruction early.
enum Flow {
    Next,
    Done,
}

impl Cpu {
    /// A CPU positioned at an opcode fetch at `regs.pc`.
    pub fn new() -> Self {
        Self {
            regs: Registers::default(),
            boundary: true,
            program: &[],
            op: Op::None,
            step: 0,
            ea: 0,
            ptr: 0,
            data: 0,
            fix: false,
            jam_pc: None,
            nmi_line: false,
            nmi_latch: false,
            poll: [false; 2],
            interrupt_pending: false,
        }
    }

    /// Abandon whatever is running (a JAM included) and drop any pending
    /// interrupt or latched NMI; the next 7 ticks run the reset sequence:
    /// three stack reads (SP drops by 3, nothing is written), then I is set
    /// and PC is loaded from $FFFC/$FFFD. The NMI edge detector keeps the
    /// line's last level, so an NMI held through reset is not a new edge.
    pub fn reset(&mut self) {
        self.jam_pc = None;
        self.nmi_latch = false;
        self.poll = [false; 2];
        self.interrupt_pending = false;
        self.start(RESET, Op::Interrupt { vector: RESET_VECTOR });
    }

    /// Run one cycle: exactly one bus access.
    pub fn tick<B: CpuBus>(&mut self, bus: &mut B, lines: Lines) {
        let stalled = !lines.rdy && !self.next_is_write();
        let polls = if stalled {
            // Stalled read: do the cycle's read, then forget its effects. The
            // interrupt detector keeps sampling during the repeats.
            let saved = self.clone();
            let polls = self.cycle(bus);
            *self = saved;
            polls
        } else {
            self.cycle(bus)
        };
        self.detect_nmi(lines.nmi);
        if polls {
            let sample = (lines.irq && self.regs.p & FLAG_I == 0) || self.nmi_latch;
            self.poll = [self.poll[1], sample];
        }
        if !stalled && self.boundary {
            // The instruction just ended: decide on the sample from the end of
            // its second-to-last cycle. Interrupt sequences do not poll.
            self.interrupt_pending = !matches!(self.op, Op::Interrupt { .. }) && self.poll[0];
        }
    }

    /// One cycle's bus access and work. Returns `false` when the cycle does
    /// not poll the interrupt lines.
    fn cycle<B: CpuBus>(&mut self, bus: &mut B) -> bool {
        if self.boundary {
            if self.interrupt_pending {
                self.interrupt_pending = false;
                bus.read(self.regs.pc);
                self.start(INTERRUPT, Op::Interrupt { vector: IRQ_VECTOR });
                return true;
            }
            let opcode = self.read_pc_inc(bus);
            let (program, op) = decode(opcode);
            if op == Op::Jam {
                self.jam_pc = Some(self.regs.pc.wrapping_sub(1));
            }
            self.start(program, op);
            return true;
        }
        let uop = self.program[self.step];
        self.step += 1;
        let flow = self.run(uop, bus);
        let done = matches!(flow, Flow::Done);
        if done || self.step == self.program.len() {
            self.boundary = true;
        }
        // A taken branch that stays in its page ends without polling.
        !(done && uop == Uop::BranchTaken)
    }

    /// `true` when the next cycle is a write (which RDY does not stall).
    fn next_is_write(&self) -> bool {
        !self.boundary && self.program[self.step].is_write()
    }

    /// NMI hijack of BRK/IRQ, decided at the start of the push-P cycle: an NMI
    /// latched by the end of the PCL push takes over the vector and is
    /// serviced by this sequence.
    fn hijack_vector(&mut self) {
        if self.nmi_latch && self.op == (Op::Interrupt { vector: IRQ_VECTOR }) {
            self.nmi_latch = false;
            self.op = Op::Interrupt { vector: NMI_VECTOR };
        }
    }

    /// NMI edge detector: a rising edge latches an NMI until it is serviced.
    fn detect_nmi(&mut self, nmi: bool) {
        if nmi && !self.nmi_line {
            self.nmi_latch = true;
        }
        self.nmi_line = nmi;
    }

    /// `true` when the next tick fetches an opcode.
    pub fn at_instruction_boundary(&self) -> bool {
        self.boundary
    }

    /// `Some(pc)` after a JAM opcode halted the CPU.
    pub fn jammed(&self) -> Option<u16> {
        self.jam_pc
    }

    fn start(&mut self, program: &'static [Uop], op: Op) {
        self.program = program;
        self.op = op;
        self.step = 0;
        self.boundary = program.is_empty();
    }

    fn read_pc_inc<B: CpuBus>(&mut self, bus: &mut B) -> u8 {
        let value = bus.read(self.regs.pc);
        self.regs.pc = self.regs.pc.wrapping_add(1);
        value
    }

    fn stack_addr(&self) -> u16 {
        0x0100 | self.regs.sp as u16
    }

    fn push<B: CpuBus>(&mut self, bus: &mut B, value: u8) {
        bus.write(self.stack_addr(), value);
        self.regs.sp = self.regs.sp.wrapping_sub(1);
    }

    fn pull<B: CpuBus>(&mut self, bus: &mut B) -> u8 {
        self.regs.sp = self.regs.sp.wrapping_add(1);
        bus.read(self.stack_addr())
    }

    /// Set `ea` to `hi:(ea_lo + index)` without carrying into `hi`; `fix`
    /// records whether the carry is still owed.
    fn index_unfixed(&mut self, hi: u8, index: u8) {
        let (lo, carry) = (self.ea as u8).overflowing_add(index);
        self.ea = (hi as u16) << 8 | lo as u16;
        self.fix = carry;
    }

    fn vector(&self) -> u16 {
        match self.op {
            Op::Interrupt { vector } => vector,
            op => unreachable!("{op:?} has no vector"),
        }
    }

    fn run<B: CpuBus>(&mut self, uop: Uop, bus: &mut B) -> Flow {
        let pc = self.regs.pc;
        match uop {
            Uop::Immediate => {
                let value = self.read_pc_inc(bus);
                self.exec_read(self.op, value);
            }
            Uop::Implied => {
                bus.read(pc);
                self.exec_implied(self.op);
            }
            Uop::FetchAdl => self.ea = self.read_pc_inc(bus) as u16,
            Uop::FetchAdh => self.ea |= (self.read_pc_inc(bus) as u16) << 8,
            Uop::FetchAdhX => {
                let hi = self.read_pc_inc(bus);
                self.index_unfixed(hi, self.regs.x);
            }
            Uop::FetchAdhY => {
                let hi = self.read_pc_inc(bus);
                self.index_unfixed(hi, self.regs.y);
            }
            Uop::ZpIndexX => {
                bus.read(self.ea);
                self.ea = (self.ea as u8).wrapping_add(self.regs.x) as u16;
            }
            Uop::ZpIndexY => {
                bus.read(self.ea);
                self.ea = (self.ea as u8).wrapping_add(self.regs.y) as u16;
            }
            Uop::FetchPtr => self.ptr = self.read_pc_inc(bus),
            Uop::PtrIndexX => {
                bus.read(self.ptr as u16);
                self.ptr = self.ptr.wrapping_add(self.regs.x);
            }
            Uop::FetchPtrLo => {
                self.ea = bus.read(self.ptr as u16) as u16;
                self.ptr = self.ptr.wrapping_add(1);
            }
            Uop::FetchPtrHi => self.ea |= (bus.read(self.ptr as u16) as u16) << 8,
            Uop::FetchPtrHiY => {
                let hi = bus.read(self.ptr as u16);
                self.index_unfixed(hi, self.regs.y);
            }
            Uop::ReadOrFix => {
                let value = bus.read(self.ea);
                if !self.fix {
                    self.exec_read(self.op, value);
                    return Flow::Done;
                }
                self.ea = self.ea.wrapping_add(0x100);
            }
            Uop::DummyFix => {
                bus.read(self.ea);
                if self.fix {
                    self.ea = self.ea.wrapping_add(0x100);
                }
            }

            Uop::Read => {
                let value = bus.read(self.ea);
                self.exec_read(self.op, value);
            }
            Uop::Write => {
                let (addr, value) = self.store_target(self.op);
                bus.write(addr, value);
            }
            Uop::RmwRead => self.data = bus.read(self.ea),
            Uop::RmwDummyWrite => {
                bus.write(self.ea, self.data);
                self.data = self.exec_rmw(self.op, self.data);
            }
            Uop::RmwWrite => bus.write(self.ea, self.data),

            Uop::FetchAdhJump => {
                let hi = bus.read(pc);
                self.regs.pc = (hi as u16) << 8 | (self.ea & 0x00FF);
            }
            Uop::ReadIndirectLo => self.data = bus.read(self.ea),
            Uop::ReadIndirectHiJump => {
                let hi_addr = (self.ea & 0xFF00) | (self.ea as u8).wrapping_add(1) as u16;
                let hi = bus.read(hi_addr);
                self.regs.pc = (hi as u16) << 8 | self.data as u16;
            }
            Uop::BranchOffset => {
                self.data = self.read_pc_inc(bus);
                if !self.branch_taken(self.op) {
                    return Flow::Done;
                }
            }
            Uop::BranchTaken => {
                bus.read(pc);
                let target = pc.wrapping_add(self.data as i8 as u16);
                self.ea = target;
                self.regs.pc = (pc & 0xFF00) | (target & 0x00FF);
                if target & 0xFF00 == pc & 0xFF00 {
                    return Flow::Done;
                }
            }
            Uop::BranchFix => {
                bus.read(pc);
                self.regs.pc = self.ea;
            }

            Uop::DummyReadPc => {
                bus.read(pc);
            }
            Uop::DummyReadPcInc => {
                self.read_pc_inc(bus);
            }
            Uop::DummyStack => {
                bus.read(self.stack_addr());
            }
            Uop::DummyStackDec => {
                bus.read(self.stack_addr());
                self.regs.sp = self.regs.sp.wrapping_sub(1);
            }
            Uop::PushPch => self.push(bus, (pc >> 8) as u8),
            Uop::PushPcl => self.push(bus, pc as u8),
            Uop::PushA => self.push(bus, self.regs.a),
            Uop::PushPBreak => {
                self.hijack_vector(); // BRK; a no-op for PHP
                self.push(bus, self.regs.p | FLAG_B | FLAG_U);
            }
            Uop::PushPIrq => {
                self.hijack_vector();
                self.push(bus, (self.regs.p & !FLAG_B) | FLAG_U);
            }
            Uop::PullA => {
                let value = self.pull(bus);
                self.regs.a = self.set_nz(value);
            }
            Uop::PullP => self.regs.p = (self.pull(bus) & !FLAG_B) | FLAG_U,
            Uop::PullPcl => self.regs.pc = (pc & 0xFF00) | self.pull(bus) as u16,
            Uop::PullPch => self.regs.pc = (self.pull(bus) as u16) << 8 | (pc & 0x00FF),
            Uop::VectorLo => {
                self.data = bus.read(self.vector());
                self.set_flag(FLAG_I, true);
            }
            Uop::VectorHi => {
                let hi = bus.read(self.vector().wrapping_add(1));
                self.regs.pc = (hi as u16) << 8 | self.data as u16;
            }
            Uop::JamRead(addr) => {
                bus.read(addr);
            }
            Uop::JamHold => {
                bus.read(0xFFFF);
                self.step -= 1;
            }
        }
        Flow::Next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    struct Ram {
        mem: Vec<u8>,
        log: Vec<(u16, bool)>,
    }

    impl CpuBus for Ram {
        fn read(&mut self, addr: u16) -> u8 {
            self.log.push((addr, false));
            self.mem[addr as usize]
        }
        fn write(&mut self, addr: u16, value: u8) {
            self.log.push((addr, true));
            self.mem[addr as usize] = value;
        }
    }

    #[test]
    fn reset_runs_seven_read_cycles_and_loads_the_vector() {
        let mut bus = Ram { mem: vec![0; 0x10000], log: Vec::new() };
        bus.mem[0xFFFC] = 0x34;
        bus.mem[0xFFFD] = 0x12;
        let mut cpu = Cpu::new();
        cpu.regs = Registers { pc: 0x0800, sp: 0x50, p: FLAG_U, ..Registers::default() };
        // Interrupt an instruction mid-way: reset abandons it.
        bus.mem[0x0800] = 0xAD; // LDA abs
        let lines = Lines::RUN;
        cpu.tick(&mut bus, lines);
        bus.log.clear();

        cpu.reset();
        for _ in 0..7 {
            assert!(!cpu.at_instruction_boundary());
            cpu.tick(&mut bus, lines);
        }

        let expected = [0x0801, 0x0801, 0x0150, 0x014F, 0x014E, 0xFFFC, 0xFFFD];
        assert_eq!(bus.log, expected.map(|a| (a, false)));
        assert!(cpu.at_instruction_boundary());
        assert_eq!(cpu.regs.pc, 0x1234);
        assert_eq!(cpu.regs.sp, 0x4D);
        assert_ne!(cpu.regs.p & FLAG_I, 0);
    }
}
