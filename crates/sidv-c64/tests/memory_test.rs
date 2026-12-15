//! Memory map: 6510 port banking, I/O decoding, KERNAL stub, SID bus.

use sidv_c64::kernal_stub;
use sidv_c64::{Cpu, CpuBus, IoTarget, Lines, MAX_SIDS, Memory, valid_sid_base};

fn memory() -> Memory {
    Memory::new(&[0xD400])
}

/// Set `$01` through the RAM, as the machine's port writes do.
fn set_port(mem: &mut Memory, value: u8) {
    mem.ram_mut()[1] = value;
}

#[test]
fn power_on_defaults() {
    let mem = memory();
    assert_eq!(mem.ram()[0], 0x2F);
    assert_eq!(mem.ram()[1], 0x37);
    assert_eq!(mem.port() & 0x07, 0x07);
    assert_eq!(&mem.ram()[0x0314..0x031A], &[0x31, 0xEA, 0x81, 0xEA, 0xC1, 0xFE]);
    assert_eq!(MAX_SIDS, 8);
}

#[test]
fn banking_table() {
    // $01 = 0..8 with DDR $2F, per the C64 PLA: I/O visible exactly for 5, 6, 7;
    // the KERNAL stub visible whenever HIRAM (bit 1) is set.
    for value in 0u8..8 {
        let mut mem = memory();
        set_port(&mut mem, value);
        let io = matches!(value, 5..=7);
        let hiram = value & 0x02 != 0;

        // BASIC area: always RAM.
        assert_eq!(mem.map(0xA000, false), IoTarget::Ram, "$01={value}");
        assert_eq!(mem.map(0xA000, true), IoTarget::Ram, "$01={value}");
        assert_eq!(mem.read_ram_or_rom(0xA000), 0x00, "$01={value}");

        let (read, write) = (mem.map(0xD400, false), mem.map(0xD400, true));
        let expect = if io { IoTarget::Sid(0, 0) } else { IoTarget::Ram };
        assert_eq!(read, expect, "$01={value}");
        assert_eq!(write, expect, "$01={value}");

        // KERNAL: reads at $E000 go through read_ram_or_rom and return the stub
        // (an RTS) when HIRAM is set, else RAM (0).
        assert_eq!(mem.map(0xE000, false), IoTarget::Ram, "$01={value}");
        let byte = if hiram { 0x60 } else { 0x00 };
        assert_eq!(mem.read_ram_or_rom(0xE000), byte, "$01={value}");
    }
}

#[test]
fn ddr_masks_port_bits() {
    let mut mem = memory();
    // DDR = 0: all port lines are inputs and float high (KERNAL, BASIC, I/O).
    mem.ram_mut()[0] = 0x00;
    mem.ram_mut()[1] = 0x00;
    assert_eq!(mem.port() & 0x07, 0x07);
    assert_eq!(mem.map(0xD000, false), IoTarget::Vic(0));
    // DDR bits 0..2 set: the output latch is used.
    mem.ram_mut()[0] = 0x07;
    mem.ram_mut()[1] = 0x01;
    assert_eq!(mem.port() & 0x07, 0x01);
    assert_eq!(mem.map(0xD000, false), IoTarget::Ram);
    // Only CHAREN driven (DDR $04): LORAM and HIRAM float high; CHAREN = 0.
    mem.ram_mut()[0] = 0x04;
    mem.ram_mut()[1] = 0x00;
    assert_eq!(mem.port() & 0x07, 0x03);
    assert_eq!(mem.map(0xD000, false), IoTarget::Ram);
}

#[test]
fn write_under_rom_goes_to_ram() {
    let mut mem = memory();
    assert_eq!(mem.map(0xE000, true), IoTarget::Ram);
    mem.ram_mut()[0xE000] = 0xAB; // what a CPU write to $E000 does
    assert_eq!(mem.read_ram_or_rom(0xE000), 0x60, "stub shadows RAM while HIRAM is set");
    set_port(&mut mem, 0x35); // HIRAM = 0
    assert_eq!(mem.read_ram_or_rom(0xE000), 0xAB);
    set_port(&mut mem, 0x37);
    assert_eq!(mem.read_ram_or_rom(0xE000), 0x60);
}

#[test]
fn io_map() {
    let mem = memory();
    assert_eq!(mem.map(0xD000, false), IoTarget::Vic(0x00));
    assert_eq!(mem.map(0xD012, true), IoTarget::Vic(0x12));
    assert_eq!(mem.map(0xD040, false), IoTarget::Vic(0x00), "VIC mirrors every $40");
    assert_eq!(mem.map(0xD3FF, false), IoTarget::Vic(0x3F));
    assert_eq!(mem.map(0xD800, false), IoTarget::ColorRam(0));
    assert_eq!(mem.map(0xDBFF, true), IoTarget::ColorRam(0x3FF));
    assert_eq!(mem.map(0xDC0D, false), IoTarget::Cia1(0x0D));
    assert_eq!(mem.map(0xDCFF, false), IoTarget::Cia1(0x0F));
    assert_eq!(mem.map(0xDD00, true), IoTarget::Cia2(0x00));
    assert_eq!(mem.map(0xDD1E, false), IoTarget::Cia2(0x0E));
    assert_eq!(mem.map(0xDE00, false), IoTarget::Open);
    assert_eq!(mem.map(0xDFFF, true), IoTarget::Open);
    // Outside the I/O window everything is RAM.
    assert_eq!(mem.map(0xCFFF, false), IoTarget::Ram);
    assert_eq!(mem.map(0xE000, false), IoTarget::Ram);
    assert_eq!(mem.map(0x0001, true), IoTarget::Ram);
}

#[test]
fn sid_mirrors_and_slots() {
    let mem = Memory::new(&[0xD400, 0xD420, 0xDE00]);
    assert_eq!(mem.map(0xD41F, false), IoTarget::Sid(0, 0x1F));
    assert_eq!(mem.map(0xD43F, true), IoTarget::Sid(1, 0x1F));
    assert_eq!(mem.map(0xD500, false), IoTarget::Sid(0, 0));
    assert_eq!(mem.map(0xD7FF, false), IoTarget::Sid(0, 0x1F));
    assert_eq!(mem.map(0xDE05, false), IoTarget::Sid(2, 5));
    assert_eq!(mem.map(0xDE20, false), IoTarget::Open);
    assert_eq!(mem.map(0xDF00, true), IoTarget::Open);
}

#[test]
fn invalid_sid_base_rejected() {
    assert!(!valid_sid_base(0xD410));
    assert!(!valid_sid_base(0xE000));
    assert!(!valid_sid_base(0xD400), "slot 0 is not an extra base");
    assert!(!valid_sid_base(0xD800));
    assert!(!valid_sid_base(0xDC00));
    assert!(valid_sid_base(0xD420));
    assert!(valid_sid_base(0xD7E0));
    assert!(valid_sid_base(0xDE00));
    assert!(valid_sid_base(0xDFE0));
}

#[test]
#[should_panic]
fn nine_sids_panic() {
    let bases = [0xD400, 0xD420, 0xD440, 0xD460, 0xD480, 0xD4A0, 0xD4C0, 0xD4E0, 0xD500];
    let _ = Memory::new(&bases);
}

#[test]
fn eight_sids_ok() {
    let bases = [0xD400, 0xD420, 0xD440, 0xD460, 0xD480, 0xD4A0, 0xD4C0, 0xD4E0];
    let mem = Memory::new(&bases);
    assert_eq!(mem.map(0xD4E3, false), IoTarget::Sid(7, 3));
}

#[test]
#[should_panic]
fn invalid_base_panics() {
    let _ = Memory::new(&[0xD400, 0xD410]);
}

#[test]
#[should_panic]
fn slot_zero_must_be_d400() {
    let _ = Memory::new(&[0xD420]);
}

#[test]
#[should_panic]
fn duplicate_base_panics() {
    let _ = Memory::new(&[0xD400, 0xD420, 0xD420]);
}

#[test]
fn kernal_stub_bytes() {
    let image = kernal_stub::image();
    assert_eq!(image.len(), 8192);
    let at = |addr: usize, bytes: &[u8]| {
        assert_eq!(&image[addr - 0xE000..addr - 0xE000 + bytes.len()], bytes, "${addr:04X}");
    };
    at(
        0xFF48,
        &[
            0x48, 0x8A, 0x48, 0x98, 0x48, 0xBA, 0xBD, 0x04, 0x01, 0x29, 0x10, 0xF0, 0x03, 0x6C,
            0x16, 0x03, 0x6C, 0x14, 0x03,
        ],
    );
    at(0xEA31, &[0x4C, 0x7E, 0xEA]);
    at(0xEA7E, &[0xAD, 0x0D, 0xDC]);
    at(0xEA81, &[0x68, 0xA8, 0x68, 0xAA, 0x68, 0x40]);
    at(0xFE43, &[0x78, 0x6C, 0x18, 0x03]);
    at(0xFEBC, &[0x68, 0xA8, 0x68, 0xAA, 0x68, 0x40]);
    at(0xFEC1, &[0x40]);
    at(0xFCE2, &[0x4C, 0xE2, 0xFC]);
    // Vectors: NMI, RESET, IRQ.
    at(0xFFFA, &[0x43, 0xFE, 0xE2, 0xFC, 0x48, 0xFF]);
    // Everything else is RTS.
    assert_eq!(image[0], 0x60);
    assert_eq!(image[0x1000], 0x60);
}

#[test]
fn memory_serves_vectors_through_the_stub() {
    let mem = memory();
    assert_eq!(mem.read_ram_or_rom(0xFFFE), 0x48);
    assert_eq!(mem.read_ram_or_rom(0xFFFF), 0xFF);
    assert_eq!(mem.read_ram_or_rom(0xFFFC), 0xE2);
    assert_eq!(mem.read_ram_or_rom(0xFFFD), 0xFC);
}

/// Bus that routes through `Memory::map`, ignoring the chips: enough to run the
/// stub with the real CPU.
struct TestBus {
    mem: Memory,
    cia1_icr_reads: u32,
}

impl CpuBus for TestBus {
    fn read(&mut self, addr: u16) -> u8 {
        match self.mem.map(addr, false) {
            IoTarget::Ram => self.mem.read_ram_or_rom(addr),
            IoTarget::Cia1(0x0D) => {
                self.cia1_icr_reads += 1;
                0
            }
            _ => 0,
        }
    }

    fn write(&mut self, addr: u16, value: u8) {
        if self.mem.map(addr, true) == IoTarget::Ram {
            self.mem.ram_mut()[addr as usize] = value;
        }
    }
}

/// A hardware IRQ runs the stub: `$FFFE -> $FF48 -> JMP ($0314) -> $EA31 ->
/// $EA7E` (reads CIA1 ICR) `-> $EA81` (pops and RTI) back to the program.
#[test]
fn irq_runs_through_the_default_kernal_path_and_returns() {
    let mut bus = TestBus { mem: memory(), cia1_icr_reads: 0 };
    // Program: CLI; JMP $0201 (spin).
    bus.mem.ram_mut()[0x0200..0x0204].copy_from_slice(&[0x58, 0x4C, 0x01, 0x02]);
    let mut cpu = Cpu::new();
    cpu.regs.pc = 0x0200;
    cpu.regs.sp = 0xFF;
    cpu.regs.a = 0x11;
    cpu.regs.x = 0x22;
    cpu.regs.y = 0x33;
    for _ in 0..4 {
        cpu.tick(&mut bus, Lines::RUN);
    }
    // One pulse of IRQ long enough to be sampled, then the line drops.
    let irq = Lines { irq: true, nmi: false, rdy: true };
    for _ in 0..3 {
        cpu.tick(&mut bus, irq);
    }
    for _ in 0..100 {
        cpu.tick(&mut bus, Lines::RUN);
    }
    assert_eq!(bus.cia1_icr_reads, 1, "the default handler acknowledges CIA1 once");
    assert_eq!(cpu.regs.a, 0x11);
    assert_eq!(cpu.regs.x, 0x22);
    assert_eq!(cpu.regs.y, 0x33);
    assert_eq!(cpu.regs.sp, 0xFF, "stack balanced after RTI");
    assert!((0x0200..0x0204).contains(&cpu.regs.pc), "back in the spin loop");
}

/// A BRK takes the `$0316` path, which pops and returns without reading CIA1.
#[test]
fn brk_takes_the_0316_vector() {
    let mut bus = TestBus { mem: memory(), cia1_icr_reads: 0 };
    // BRK; padding byte; then spin on $0202.
    bus.mem.ram_mut()[0x0200..0x0205].copy_from_slice(&[0x00, 0xEA, 0x4C, 0x02, 0x02]);
    let mut cpu = Cpu::new();
    cpu.regs.pc = 0x0200;
    cpu.regs.sp = 0xFF;
    for _ in 0..100 {
        cpu.tick(&mut bus, Lines::RUN);
    }
    assert_eq!(bus.cia1_icr_reads, 0);
    assert_eq!(cpu.regs.sp, 0xFF);
    assert!((0x0202..0x0205).contains(&cpu.regs.pc));
}
