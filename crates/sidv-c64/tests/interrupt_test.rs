//! IRQ, NMI, RDY and reset timing of the 6510 core, checked against the exact
//! bus traffic of each cycle.
//!
//! Model (NMOS 6502): IRQ (level, masked by I) and NMI (edge) are sampled at
//! the end of each instruction's second-to-last cycle; a taken branch without
//! a page cross does not sample on its last cycle. The interrupt sequence is 7
//! cycles; an NMI that arrives before the vector fetch of a BRK or IRQ
//! hijacks it to $FFFA. RDY low stalls read cycles; write cycles proceed.

use sidv_c64::cpu::{FLAG_B, FLAG_C, FLAG_I, FLAG_U};
use sidv_c64::{Cpu, CpuBus, Lines, Registers};

const PROGRAM: u16 = 0x0200;
const IRQ_HANDLER: u16 = 0x0300;
const NMI_HANDLER: u16 = 0x0400;
const RESET_HANDLER: u16 = 0x0500;

/// One logged bus access: (address, value, is_write).
type Access = (u16, u8, bool);

const fn r(addr: u16, value: u8) -> Access {
    (addr, value, false)
}

const fn w(addr: u16, value: u8) -> Access {
    (addr, value, true)
}

/// 64 KB of RAM that logs every access.
struct Bus {
    ram: Vec<u8>,
    log: Vec<Access>,
}

impl CpuBus for Bus {
    fn read(&mut self, addr: u16) -> u8 {
        let value = self.ram[addr as usize];
        self.log.push(r(addr, value));
        value
    }

    fn write(&mut self, addr: u16, value: u8) {
        self.ram[addr as usize] = value;
        self.log.push(w(addr, value));
    }
}

impl Bus {
    fn reads_of(&self, addr: u16) -> usize {
        self.log.iter().filter(|&&(a, _, write)| a == addr && !write).count()
    }

    fn writes(&self) -> usize {
        self.log.iter().filter(|&&(_, _, write)| write).count()
    }
}

/// RAM filled with NOPs, `code` at $0200, and the three vectors pointing at
/// their handlers (which are NOPs too). The CPU is at an opcode fetch at $0200
/// with SP = $FD and flags `p`.
fn setup(code: &[u8], p: u8) -> (Cpu, Bus) {
    let mut ram = vec![0xEA; 0x10000];
    ram[PROGRAM as usize..PROGRAM as usize + code.len()].copy_from_slice(code);
    for (vector, target) in [(0xFFFA, NMI_HANDLER), (0xFFFC, RESET_HANDLER), (0xFFFE, IRQ_HANDLER)] {
        ram[vector] = target as u8;
        ram[vector + 1] = (target >> 8) as u8;
    }
    let mut cpu = Cpu::new();
    cpu.regs = Registers { pc: PROGRAM, sp: 0xFD, p, ..Registers::default() };
    (cpu, Bus { ram, log: Vec::new() })
}

fn run(cpu: &mut Cpu, bus: &mut Bus, lines: Lines, ticks: usize) {
    for _ in 0..ticks {
        let before = bus.log.len();
        cpu.tick(bus, lines);
        assert_eq!(bus.log.len(), before + 1, "one bus access per tick");
    }
}

const IRQ: Lines = Lines { irq: true, ..Lines::RUN };
const NMI: Lines = Lines { nmi: true, ..Lines::RUN };

/// The bus traffic of an IRQ/NMI sequence that interrupts the instruction at
/// `pc`, with SP = $FD on entry.
fn interrupt_sequence(pc: u16, p_pushed: u8, vector: u16, target: u16) -> [Access; 7] {
    interrupt_sequence_sp(pc, 0xFD, p_pushed, vector, target)
}

/// As [`interrupt_sequence`] with SP = `sp` on entry.
fn interrupt_sequence_sp(pc: u16, sp: u8, p_pushed: u8, vector: u16, target: u16) -> [Access; 7] {
    let opcode = 0xEA;
    let stack = 0x0100 | sp as u16;
    [
        r(pc, opcode),
        r(pc, opcode),
        w(stack, (pc >> 8) as u8),
        w(stack - 1, pc as u8),
        w(stack - 2, p_pushed),
        r(vector, target as u8),
        r(vector + 1, (target >> 8) as u8),
    ]
}

#[test]
fn irq_taken_after_current_instruction() {
    let (mut cpu, mut bus) = setup(&[0xEA, 0xEA], FLAG_U);
    run(&mut cpu, &mut bus, IRQ, 2); // first NOP
    assert!(cpu.at_instruction_boundary());
    assert_eq!(bus.log, [r(0x0200, 0xEA), r(0x0201, 0xEA)]);
    bus.log.clear();

    run(&mut cpu, &mut bus, IRQ, 7);
    assert_eq!(bus.log, interrupt_sequence(0x0201, FLAG_U, 0xFFFE, IRQ_HANDLER));
    let pushed = bus.ram[0x01FB];
    assert_eq!(pushed & FLAG_B, 0, "B clear in the pushed P");
    assert_ne!(pushed & FLAG_U, 0, "bit 5 set in the pushed P");
    assert!(cpu.at_instruction_boundary());
    assert_eq!(cpu.regs.pc, IRQ_HANDLER);
    assert_eq!(cpu.regs.sp, 0xFA);
    assert_ne!(cpu.regs.p & FLAG_I, 0, "I set by the sequence");
}

#[test]
fn irq_masked_when_i_set() {
    let (mut cpu, mut bus) = setup(&[], FLAG_U | FLAG_I);
    run(&mut cpu, &mut bus, IRQ, 40);
    assert_eq!(bus.writes(), 0);
    assert_eq!(bus.reads_of(0xFFFE), 0);
    assert_eq!(cpu.regs.pc, PROGRAM + 20);
}

#[test]
fn irq_late_assert_waits_one_instruction() {
    // LDA #$00; NOP. IRQ is asserted from LDA's last cycle on.
    let (mut cpu, mut bus) = setup(&[0xA9, 0x00, 0xEA], FLAG_U);
    run(&mut cpu, &mut bus, Lines::RUN, 1);
    run(&mut cpu, &mut bus, IRQ, 1 + 2 + 7);

    let mut expected = vec![r(0x0200, 0xA9), r(0x0201, 0x00), r(0x0202, 0xEA), r(0x0203, 0xEA)];
    expected.extend(interrupt_sequence(0x0203, FLAG_U | 0x02, 0xFFFE, IRQ_HANDLER));
    assert_eq!(bus.log, expected, "LDA and NOP both run before the interrupt");
    assert_eq!(cpu.regs.pc, IRQ_HANDLER);
}

#[test]
fn branch_quirk() {
    // BCC +2 (taken, same page: $0202 -> $0204); NOP at the target. IRQ is
    // asserted from the branch's 2nd cycle on, which for any other instruction
    // would be early enough.
    let (mut cpu, mut bus) = setup(&[0x90, 0x02], FLAG_U);
    run(&mut cpu, &mut bus, Lines::RUN, 1);
    run(&mut cpu, &mut bus, IRQ, 2 + 2 + 7);

    let mut expected = vec![r(0x0200, 0x90), r(0x0201, 0x02), r(0x0202, 0xEA)];
    expected.extend([r(0x0204, 0xEA), r(0x0205, 0xEA)]); // one more instruction
    expected.extend(interrupt_sequence(0x0205, FLAG_U, 0xFFFE, IRQ_HANDLER));
    assert_eq!(bus.log, expected);
    assert_eq!(cpu.regs.pc, IRQ_HANDLER);
}

#[test]
fn branch_with_page_cross_polls_before_its_last_cycle() {
    // BCC +$20 at $02F0: $02F2 -> $0312 crosses a page (4 cycles). IRQ from
    // the 2nd cycle on is seen at the end of the 3rd, so it is taken at once.
    let (mut cpu, mut bus) = setup(&[], FLAG_U);
    bus.ram[0x02F0] = 0x90;
    bus.ram[0x02F1] = 0x20;
    cpu.regs.pc = 0x02F0;
    run(&mut cpu, &mut bus, Lines::RUN, 1);
    run(&mut cpu, &mut bus, IRQ, 3 + 7);

    let mut expected = vec![r(0x02F0, 0x90), r(0x02F1, 0x20), r(0x02F2, 0xEA), r(0x0212, 0xEA)];
    expected.extend(interrupt_sequence(0x0312, FLAG_U, 0xFFFE, IRQ_HANDLER));
    assert_eq!(bus.log, expected);
}

#[test]
fn nmi_edge_triggered() {
    // I set: NMI is not maskable.
    let (mut cpu, mut bus) = setup(&[], FLAG_U | FLAG_I);
    run(&mut cpu, &mut bus, NMI, 2 + 7);
    assert_eq!(
        bus.log[2..],
        interrupt_sequence(0x0201, FLAG_U | FLAG_I, 0xFFFA, NMI_HANDLER),
        "taken after the first NOP"
    );
    assert_eq!(cpu.regs.pc, NMI_HANDLER);

    // Held high: no new edge, no second NMI.
    run(&mut cpu, &mut bus, NMI, 40);
    assert_eq!(bus.reads_of(0xFFFA), 1);
    assert_eq!(cpu.regs.pc, NMI_HANDLER + 20);

    // Released and raised again: a second edge, a second NMI.
    run(&mut cpu, &mut bus, Lines::RUN, 1);
    run(&mut cpu, &mut bus, NMI, 40);
    assert_eq!(bus.reads_of(0xFFFA), 2);
    assert_eq!(bus.reads_of(0xFFFE), 0);
}

#[test]
fn nmi_hijacks_brk() {
    // BRK at $0200; NMI rises during BRK's first push cycle and stays high.
    let (mut cpu, mut bus) = setup(&[0x00, 0xEA], FLAG_U);
    run(&mut cpu, &mut bus, Lines::RUN, 2);
    run(&mut cpu, &mut bus, NMI, 5);

    let p = FLAG_U | FLAG_B;
    let expected = [
        r(0x0200, 0x00),
        r(0x0201, 0xEA),
        w(0x01FD, 0x02),
        w(0x01FC, 0x02),
        w(0x01FB, p),
        r(0xFFFA, NMI_HANDLER as u8),
        r(0xFFFB, (NMI_HANDLER >> 8) as u8),
    ];
    assert_eq!(bus.log, expected, "vector $FFFA, B set in the pushed P");
    assert_eq!(cpu.regs.pc, NMI_HANDLER);
    assert_ne!(cpu.regs.p & FLAG_I, 0);

    // The hijack consumed the NMI: it is not taken again.
    run(&mut cpu, &mut bus, NMI, 40);
    assert_eq!(bus.reads_of(0xFFFA), 1);
    assert_eq!(bus.reads_of(0xFFFE), 0);
}

#[test]
fn nmi_hijacks_irq() {
    // IRQ taken after the first NOP; NMI rises during its push cycles.
    let (mut cpu, mut bus) = setup(&[], FLAG_U);
    run(&mut cpu, &mut bus, IRQ, 2 + 3);
    run(&mut cpu, &mut bus, Lines { irq: true, nmi: true, rdy: true }, 4);
    assert_eq!(bus.log[2..], interrupt_sequence(0x0201, FLAG_U, 0xFFFA, NMI_HANDLER));
    assert_eq!(cpu.regs.pc, NMI_HANDLER);
    run(&mut cpu, &mut bus, Lines { irq: true, nmi: true, rdy: true }, 40);
    assert_eq!(bus.reads_of(0xFFFA), 1);
    assert_eq!(bus.reads_of(0xFFFE), 0, "the IRQ is masked once in the handler");
}

#[test]
fn nmi_during_vector_fetch_waits_for_first_handler_instruction() {
    // NMI rises on the IRQ sequence's vector-low read: too late to hijack, and
    // the sequence does not poll, so the handler's first NOP runs first.
    let (mut cpu, mut bus) = setup(&[], FLAG_U);
    run(&mut cpu, &mut bus, IRQ, 2 + 5);
    run(&mut cpu, &mut bus, Lines { irq: true, nmi: true, rdy: true }, 2 + 2 + 7);
    assert_eq!(bus.log[2..9], interrupt_sequence(0x0201, FLAG_U, 0xFFFE, IRQ_HANDLER));
    assert_eq!(bus.log[9..11], [r(IRQ_HANDLER, 0xEA), r(IRQ_HANDLER + 1, 0xEA)]);
    let p = FLAG_U | FLAG_I;
    let handler_pc = IRQ_HANDLER + 1;
    let expected = [
        r(handler_pc, 0xEA),
        r(handler_pc, 0xEA),
        w(0x01FA, (handler_pc >> 8) as u8),
        w(0x01F9, handler_pc as u8),
        w(0x01F8, p),
        r(0xFFFA, NMI_HANDLER as u8),
        r(0xFFFB, (NMI_HANDLER >> 8) as u8),
    ];
    assert_eq!(bus.log[11..], expected);
}

#[test]
fn rdy_stalls_reads_not_writes() {
    // STA $1000 with A = $42. RDY: high, low x3, high x2, low x4, high.
    let (mut cpu, mut bus) = setup(&[0x8D, 0x00, 0x10], FLAG_U);
    cpu.regs.a = 0x42;
    let stall = Lines { rdy: false, ..Lines::RUN };
    run(&mut cpu, &mut bus, Lines::RUN, 1); // opcode fetch
    run(&mut cpu, &mut bus, stall, 3); // the operand read repeats
    assert_eq!(cpu.regs.pc, 0x0201, "no progress while stalled");
    run(&mut cpu, &mut bus, Lines::RUN, 2); // both operand reads
    run(&mut cpu, &mut bus, stall, 1); // the write cycle proceeds
    assert!(cpu.at_instruction_boundary());
    run(&mut cpu, &mut bus, stall, 3); // the next opcode fetch repeats
    assert_eq!(cpu.regs.pc, 0x0203);
    assert!(cpu.at_instruction_boundary());
    run(&mut cpu, &mut bus, Lines::RUN, 1);
    assert_eq!(cpu.regs.pc, 0x0204);

    let expected = [
        r(0x0200, 0x8D),
        r(0x0201, 0x00),
        r(0x0201, 0x00),
        r(0x0201, 0x00),
        r(0x0201, 0x00),
        r(0x0202, 0x10),
        w(0x1000, 0x42),
        r(0x0203, 0xEA),
        r(0x0203, 0xEA),
        r(0x0203, 0xEA),
        r(0x0203, 0xEA),
    ];
    assert_eq!(bus.log, expected);
    assert_eq!(bus.ram[0x1000], 0x42);
}

#[test]
fn rdy_stalls_interrupt_entry_reads() {
    // A stalled IRQ sequence: the dummy reads repeat, the pushes do not wait.
    let (mut cpu, mut bus) = setup(&[], FLAG_U);
    let stall = Lines { irq: true, nmi: false, rdy: false };
    run(&mut cpu, &mut bus, IRQ, 2); // NOP
    run(&mut cpu, &mut bus, stall, 2); // first dummy read repeats
    run(&mut cpu, &mut bus, IRQ, 2); // both dummy reads
    run(&mut cpu, &mut bus, stall, 3); // pushes
    run(&mut cpu, &mut bus, stall, 2); // vector read repeats
    run(&mut cpu, &mut bus, IRQ, 2);
    let mut expected = vec![r(0x0200, 0xEA), r(0x0201, 0xEA), r(0x0201, 0xEA), r(0x0201, 0xEA)];
    let seq = interrupt_sequence(0x0201, FLAG_U, 0xFFFE, IRQ_HANDLER);
    expected.extend(&seq[..5]);
    expected.extend([seq[5], seq[5]]);
    expected.extend(&seq[5..]);
    assert_eq!(bus.log, expected);
    assert_eq!(cpu.regs.pc, IRQ_HANDLER);
}

#[test]
fn reset_sequence() {
    let (mut cpu, mut bus) = setup(&[], FLAG_U);
    // Latch an NMI edge mid-instruction, then reset: reset drops it.
    run(&mut cpu, &mut bus, NMI, 1);
    cpu.reset();
    bus.log.clear();

    for _ in 0..7 {
        assert!(!cpu.at_instruction_boundary());
        run(&mut cpu, &mut bus, NMI, 1);
    }
    let expected = [
        r(0x0201, 0xEA),
        r(0x0201, 0xEA),
        r(0x01FD, 0xEA),
        r(0x01FC, 0xEA),
        r(0x01FB, 0xEA),
        r(0xFFFC, RESET_HANDLER as u8),
        r(0xFFFD, (RESET_HANDLER >> 8) as u8),
    ];
    assert_eq!(bus.log, expected, "7 cycles, no writes");
    assert!(cpu.at_instruction_boundary());
    assert_eq!(cpu.regs.sp, 0xFA, "SP drops by 3");
    assert_eq!(cpu.regs.pc, RESET_HANDLER);
    assert_ne!(cpu.regs.p & FLAG_I, 0, "I set");

    // NMI held high since before the reset: no edge, no NMI.
    run(&mut cpu, &mut bus, NMI, 40);
    assert_eq!(bus.reads_of(0xFFFA), 0);
    assert_eq!(bus.writes(), 0);
}

#[test]
fn jammed_cpu_ignores_interrupts_until_reset() {
    let (mut cpu, mut bus) = setup(&[0x02], FLAG_U);
    run(&mut cpu, &mut bus, Lines { irq: true, nmi: true, rdy: true }, 30);
    run(&mut cpu, &mut bus, Lines::RUN, 1);
    run(&mut cpu, &mut bus, Lines { irq: true, nmi: true, rdy: true }, 30);
    assert_eq!(cpu.jammed(), Some(PROGRAM));
    assert_eq!(bus.writes(), 0);
    assert_eq!(bus.reads_of(0xFFFA), 0);

    cpu.reset();
    run(&mut cpu, &mut bus, Lines::RUN, 7);
    assert_eq!(cpu.jammed(), None);
    assert_eq!(cpu.regs.pc, RESET_HANDLER);
    // Running again; the next NMI edge is taken after the handler's first NOP.
    run(&mut cpu, &mut bus, NMI, 2 + 7);
    assert_eq!(cpu.regs.pc, NMI_HANDLER);
}

#[test]
fn sei_and_cli_take_effect_one_instruction_late() {
    // CLI; NOP; NOP with IRQ held: the IRQ is taken after the first NOP, not
    // right after CLI.
    let (mut cpu, mut bus) = setup(&[0x58], FLAG_U | FLAG_I | FLAG_C);
    run(&mut cpu, &mut bus, IRQ, 2 + 2 + 7);
    let p = FLAG_U | FLAG_C;
    assert_eq!(bus.log[4..], interrupt_sequence(0x0202, p, 0xFFFE, IRQ_HANDLER));

    // SEI with IRQ held: one interrupt still gets in after SEI, with I set
    // in the pushed P.
    let (mut cpu, mut bus) = setup(&[0x78], FLAG_U);
    run(&mut cpu, &mut bus, IRQ, 2 + 7);
    assert_eq!(bus.log[2..], interrupt_sequence(0x0201, FLAG_U | FLAG_I, 0xFFFE, IRQ_HANDLER));
}

const IRQ_NMI: Lines = Lines { irq: true, nmi: true, rdy: true };

#[test]
fn nmi_on_push_p_cycle_misses_irq_hijack() {
    // NMI first seen on the IRQ sequence's push-P cycle (its 5th): too late
    // for the vector choice, so the IRQ handler's first NOP runs, then the NMI.
    let (mut cpu, mut bus) = setup(&[], FLAG_U);
    run(&mut cpu, &mut bus, IRQ, 2 + 4);
    run(&mut cpu, &mut bus, IRQ_NMI, 1 + 2 + 2 + 7);
    assert_eq!(bus.log[2..9], interrupt_sequence(0x0201, FLAG_U, 0xFFFE, IRQ_HANDLER));
    assert_eq!(bus.log[9..11], [r(IRQ_HANDLER, 0xEA), r(IRQ_HANDLER + 1, 0xEA)]);
    let nmi = interrupt_sequence_sp(IRQ_HANDLER + 1, 0xFA, FLAG_U | FLAG_I, 0xFFFA, NMI_HANDLER);
    assert_eq!(bus.log[11..], nmi);
    assert_eq!(cpu.regs.pc, NMI_HANDLER);
}

#[test]
fn nmi_on_push_p_cycle_misses_brk_hijack() {
    // As above for BRK: the BRK vector is used and B is set in the pushed P.
    let (mut cpu, mut bus) = setup(&[0x00, 0xEA], FLAG_U);
    run(&mut cpu, &mut bus, Lines::RUN, 4);
    run(&mut cpu, &mut bus, NMI, 1 + 2 + 2 + 7);
    let expected = [
        r(0x0200, 0x00),
        r(0x0201, 0xEA),
        w(0x01FD, 0x02),
        w(0x01FC, 0x02),
        w(0x01FB, FLAG_U | FLAG_B),
        r(0xFFFE, IRQ_HANDLER as u8),
        r(0xFFFF, (IRQ_HANDLER >> 8) as u8),
        r(IRQ_HANDLER, 0xEA),
        r(IRQ_HANDLER + 1, 0xEA),
    ];
    assert_eq!(bus.log[..9], expected);
    let nmi = interrupt_sequence_sp(IRQ_HANDLER + 1, 0xFA, FLAG_U | FLAG_I, 0xFFFA, NMI_HANDLER);
    assert_eq!(bus.log[9..], nmi);
}

#[test]
fn irq_rising_during_stalled_last_cycle_is_taken_after_it() {
    // A NOP whose 2nd (last) cycle is held 40 cycles by RDY; IRQ rises in the
    // middle of the stall. The detector samples during the repeats, so the
    // IRQ is taken right after this NOP.
    let (mut cpu, mut bus) = setup(&[], FLAG_U);
    let stall = Lines { rdy: false, ..Lines::RUN };
    run(&mut cpu, &mut bus, Lines::RUN, 1);
    run(&mut cpu, &mut bus, stall, 20);
    run(&mut cpu, &mut bus, Lines { irq: true, ..stall }, 20);
    run(&mut cpu, &mut bus, IRQ, 1 + 7);
    let mut expected = vec![r(0x0200, 0xEA); 1];
    expected.extend([r(0x0201, 0xEA); 41]);
    expected.extend(interrupt_sequence(0x0201, FLAG_U, 0xFFFE, IRQ_HANDLER));
    assert_eq!(bus.log, expected);
}

#[test]
fn nmi_rising_during_stalled_last_cycle_is_taken_after_it() {
    // As above with a short NMI pulse that is gone before the stall ends.
    let (mut cpu, mut bus) = setup(&[], FLAG_U | FLAG_I);
    let stall = Lines { rdy: false, ..Lines::RUN };
    run(&mut cpu, &mut bus, Lines::RUN, 1);
    run(&mut cpu, &mut bus, stall, 20);
    run(&mut cpu, &mut bus, Lines { nmi: true, ..stall }, 5);
    run(&mut cpu, &mut bus, stall, 15);
    run(&mut cpu, &mut bus, Lines::RUN, 1 + 7);
    let mut expected = vec![r(0x0200, 0xEA); 1];
    expected.extend([r(0x0201, 0xEA); 41]);
    expected.extend(interrupt_sequence(0x0201, FLAG_U | FLAG_I, 0xFFFA, NMI_HANDLER));
    assert_eq!(bus.log, expected);
}

#[test]
fn branch_quirk_holds_through_a_stalled_last_cycle() {
    // BCC +2 (taken, same page) with its last cycle held 10 cycles by RDY and
    // IRQ rising mid-stall: that cycle does not poll, repeats included, so
    // the NOP at the target still runs first.
    let (mut cpu, mut bus) = setup(&[0x90, 0x02], FLAG_U);
    let stall = Lines { rdy: false, ..Lines::RUN };
    run(&mut cpu, &mut bus, Lines::RUN, 2);
    run(&mut cpu, &mut bus, stall, 5);
    run(&mut cpu, &mut bus, Lines { irq: true, ..stall }, 5);
    run(&mut cpu, &mut bus, IRQ, 1 + 2 + 7);
    let mut expected = vec![r(0x0200, 0x90), r(0x0201, 0x02)];
    expected.extend([r(0x0202, 0xEA); 11]);
    expected.extend([r(0x0204, 0xEA), r(0x0205, 0xEA)]);
    expected.extend(interrupt_sequence(0x0205, FLAG_U, 0xFFFE, IRQ_HANDLER));
    assert_eq!(bus.log, expected);
}
