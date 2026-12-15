//! Klaus Dormann's 6502 functional test (GPL-3.0, see CREDITS.md). The binary
//! is a full 64 KB memory image loaded at $0000 and started at $0400. Every
//! failure and the final success end in a `jmp *` trap, so a CPU that reaches
//! the same instruction boundary pc twice in a row has stopped.

use sidv_c64::{Cpu, CpuBus, Lines};

const IMAGE: &[u8] = include_bytes!("fixtures/cpu/6502_functional_test.bin");
const START: u16 = 0x0400;
/// The success trap of this build of the test.
const SUCCESS: u16 = 0x3469;
const MAX_CYCLES: u64 = 100_000_000;

struct Ram(Vec<u8>);

impl CpuBus for Ram {
    fn read(&mut self, addr: u16) -> u8 {
        self.0[addr as usize]
    }

    fn write(&mut self, addr: u16, value: u8) {
        self.0[addr as usize] = value;
    }
}

#[test]
fn klaus_dormann_passes() {
    assert_eq!(IMAGE.len(), 0x10000);
    let mut bus = Ram(IMAGE.to_vec());
    let mut cpu = Cpu::new();
    cpu.regs.pc = START;

    let mut last_boundary_pc = None;
    let mut cycles = 0u64;
    while cycles < MAX_CYCLES {
        if cpu.at_instruction_boundary() {
            let pc = cpu.regs.pc;
            if last_boundary_pc == Some(pc) {
                assert_eq!(
                    pc, SUCCESS,
                    "trapped at {pc:#06x} after {cycles} cycles; regs {:?}, test number {:#04x}",
                    cpu.regs, bus.0[0x0200]
                );
                return;
            }
            last_boundary_pc = Some(pc);
        }
        cpu.tick(&mut bus, Lines::RUN);
        cycles += 1;
    }
    panic!("no trap within {MAX_CYCLES} cycles; pc {:#06x}", cpu.regs.pc);
}
