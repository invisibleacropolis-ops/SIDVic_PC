//! Actual 6510/SID timing under VIC bus ownership, without a graphics renderer.
use sidv_c64::machine::{Machine, MachineConfig};
use sidv_c64::vic::VideoStandard;
use sidv_c64::SidSlot;
use sidv_core::{ChipConfig, ChipModel};

fn running_machine(display: bool, std: VideoStandard) -> Machine {
    let cfg = MachineConfig {
        video: std,
        sids: vec![SidSlot { base: 0xd400, chip: ChipConfig::new(ChipModel::Mos6581) }],
    };
    let mut machine = Machine::new(&cfg);
    // LDA #$0f; STA $d418; JMP $1000: repeated real CPU writes to the SID.
    machine.mem.ram_mut()[0x1000..0x1008]
        .copy_from_slice(&[0xa9, 0x0f, 0x8d, 0x18, 0xd4, 0x4c, 0x00, 0x10]);
    machine.cpu.regs.pc = 0x1000;
    machine.cpu.regs.sp = 0xff;
    machine.vic.write(0x11, if display { 0x1b } else { 0x0b });
    machine.set_write_log(true);
    machine
}

#[test]
fn badline_delays_real_sid_writes_without_altering_register_values() {
    for std in [VideoStandard::Pal, VideoStandard::Ntsc] {
        let mut display = running_machine(true, std);
        let mut blank = running_machine(false, std);
        let end = 0x33 * u64::from(std.cycles_per_line()) + 110;
        display.run(end);
        blank.run(end);
        let active = display.take_write_log();
        let idle = blank.take_write_log();
        assert!(active.len() < idle.len(), "{std:?}: badline must consume CPU time");
        assert!(active.iter().all(|w| w.reg == 0x18 && w.value == 0x0f));
        let start = 0x33 * u64::from(std.cycles_per_line());
        let before = |log: &[sidv_c64::machine::SidWrite]| {
            log.iter().filter(|w| w.cycle < start + 12).count()
        };
        assert_eq!(before(&active), before(&idle), "{std:?}: pre-badline trace");
        let index = before(&active);
        let late = active[index];
        let same = idle[index];
        // PAL reaches a read at BA assertion. NTSC reaches one write during
        // the three-cycle BA lead-in, so only 42 of its 43 BA-low cycles stall.
        let expected_hold = if std == VideoStandard::Pal { 43 } else { 42 };
        assert_eq!(late.cycle - same.cycle, expected_hold, "{std:?}: same SID write after BA hold");
        assert!(late.cycle > start + 54, "{std:?}: write resumes after badline");
        println!("{std:?}: same SID write {} vs no-display {}, total {} vs {}", late.cycle, same.cycle, active.len(), idle.len());
    }
}

#[test]
fn sprite_dma_moves_real_cpu_sid_writes() {
    for std in [VideoStandard::Pal, VideoStandard::Ntsc] {
        let mut sprites = running_machine(false, std);
        let mut blank = running_machine(false, std);
        sprites.vic.write(0x01, 20);
        sprites.vic.write(0x15, 1);
        let start = 20 * u64::from(std.cycles_per_line());
        let end = start + 100;
        sprites.run(end);
        blank.run(end);
        let active = sprites.take_write_log();
        let idle = blank.take_write_log();
        let slot = if std == VideoStandard::Pal { 55 } else { 56 };
        let count = active.iter().take_while(|w| w.cycle < start + slot).count();
        assert_eq!(count, idle.iter().take_while(|w| w.cycle < start + slot).count());
        let delay = active[count].cycle - idle[count].cycle;
        assert!((4..=5).contains(&delay), "{std:?}: sprite write delay {delay}");
        assert!(active.iter().all(|w| w.reg == 0x18 && w.value == 0x0f));
        println!("{std:?}: sprite DMA delays the same SID write by {delay} cycles");
    }
}

#[test]
fn badline_aec_holds_the_real_cpu_read_cycle_until_bus_release() {
    for std in [VideoStandard::Pal, VideoStandard::Ntsc] {
        let mut machine = running_machine(true, std);
        while machine.vic.raster() != (0x33, 15) {
            machine.tick();
        }
        let held_pc = machine.cpu.regs.pc;
        assert!(!machine.vic.cpu_ready());
        assert!(!machine.vic.cpu_bus_owned());
        for _ in 16..=54 {
            machine.tick();
            assert_eq!(machine.cpu.regs.pc, held_pc, "{std:?}: CPU advanced during VIC ownership");
        }
        assert_eq!(machine.vic.raster(), (0x33, 54));
        machine.tick();
        assert!(machine.vic.cpu_ready());
        assert!(machine.vic.cpu_bus_owned());
        let mut resumed = machine.cpu.regs.pc != held_pc;
        for _ in 0..8 {
            machine.tick();
            resumed |= machine.cpu.regs.pc != held_pc;
        }
        assert!(resumed, "{std:?}: CPU did not resume after VIC released the bus");
    }
}
