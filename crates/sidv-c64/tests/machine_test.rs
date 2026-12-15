//! `Machine`: the cycle loop, cycle-exact SID access and interrupt wiring.

use sidv_c64::machine::{Machine, MachineConfig, SidWrite, mix_mono};
use sidv_c64::{SidSlot, VideoStandard};
use sidv_core::{ChipConfig, ChipModel, Sid};

const PROGRAM: u16 = 0x1000;
const PAL_HZ: u32 = 985_248;

/// A stock chip (6581, EKV filter, 48 kHz) at `base`.
fn slot(base: u16) -> SidSlot {
    SidSlot { base, chip: ChipConfig::new(ChipModel::Mos6581) }
}

/// The chip config a standalone SID needs to match slot 0 of a PAL machine.
fn standalone_config() -> ChipConfig {
    let mut chip = slot(0xD400).chip;
    chip.clock_freq = PAL_HZ;
    chip
}

/// A PAL machine with SIDs at `bases`, `code` at `$1000`, `$01 = port` and
/// the CPU about to fetch the first opcode at cycle 0.
fn machine(bases: &[u16], port: u8, code: &[u8]) -> Machine {
    let cfg = MachineConfig {
        video: VideoStandard::Pal,
        sids: bases.iter().map(|&b| slot(b)).collect(),
    };
    let mut m = Machine::new(&cfg);
    let ram = m.mem.ram_mut();
    ram[0x01] = port;
    ram[usize::from(PROGRAM)..usize::from(PROGRAM) + code.len()].copy_from_slice(code);
    m.cpu.regs.pc = PROGRAM;
    m.cpu.regs.sp = 0xFF;
    m
}

/// Clock `sid` for `cycles` cycles, appending the samples to `out`
/// (the `sidv-cli` renderer's `advance`).
fn advance(sid: &mut Sid, mut cycles: u32, out: &mut Vec<f64>) {
    let mut buf = [0.0f64; 4096];
    while cycles > 0 {
        let (n, remaining) = sid.sample(cycles, &mut buf, 1);
        out.extend_from_slice(&buf[..n]);
        cycles = remaining;
    }
}

/// Apply `writes` (all to SID 0) to a fresh standalone chip, a write at cycle
/// `c` landing after `c` cycles have been rendered, and render up to `end`.
fn render_standalone(writes: &[SidWrite], end: u64) -> (Sid, Vec<f64>) {
    let mut sid = Sid::from_chip_config(&standalone_config());
    let mut out = Vec::new();
    let mut now = 0u64;
    for w in writes {
        assert_eq!(w.sid, 0);
        advance(&mut sid, (w.cycle - now) as u32, &mut out);
        now = w.cycle;
        sid.write(w.reg, w.value);
    }
    advance(&mut sid, (end - now) as u32, &mut out);
    (sid, out)
}

#[test]
fn sid_writes_land_on_exact_cycle() {
    let code = [
        0xA9, 0x0F, //       0: LDA #$0F      cycles 0-1
        0x8D, 0x18, 0xD4, // 2: STA $D418     cycles 2-5 (write on 5)
        0xA9, 0x21, //       5: LDA #$21      cycles 6-7
        0x8D, 0x04, 0xD4, // 7: STA $D404     cycles 8-11 (write on 11)
        0x4C, 0x0A, 0x10, // A: JMP $100A
    ];
    let mut m = machine(&[0xD400], 0x37, &code);
    m.set_write_log(true);
    m.run(100);
    assert_eq!(m.cycle(), 100);
    let log = m.take_write_log();
    let sta_fetch = 2;
    assert_eq!(
        log,
        vec![
            SidWrite { cycle: sta_fetch + 3, sid: 0, reg: 0x18, value: 0x0F },
            SidWrite { cycle: sta_fetch + 3 + 6, sid: 0, reg: 0x04, value: 0x21 },
        ]
    );
    assert!(m.take_write_log().is_empty(), "take drains the log");
}

#[test]
fn write_log_is_off_by_default() {
    let code = [0xA9, 0x0F, 0x8D, 0x18, 0xD4, 0x4C, 0x05, 0x10];
    let mut m = machine(&[0xD400], 0x37, &code);
    m.run(100);
    assert!(m.take_write_log().is_empty());
}

#[test]
fn audio_matches_direct_rendering() {
    let code = [
        0xA9, 0x0F, 0x8D, 0x18, 0xD4, //       LDA #$0F  STA $D418
        0xA9, 0x10, 0x8D, 0x01, 0xD4, //       LDA #$10  STA $D401
        0xA9, 0x09, 0x8D, 0x05, 0xD4, //       LDA #$09  STA $D405
        0xA9, 0xF0, 0x8D, 0x06, 0xD4, //       LDA #$F0  STA $D406
        0xA9, 0x21, 0x8D, 0x04, 0xD4, //       LDA #$21  STA $D404
        0xA2, 0x00, //                 $1019: LDX #$00
        0xCA, //                       $101B: DEX
        0xD0, 0xFD, //                        BNE $101B
        0xEE, 0x01, 0xD4, //                  INC $D401 (RMW: two writes)
        0x4C, 0x19, 0x10, //                  JMP $1019
    ];
    let mut m = machine(&[0xD400], 0x37, &code);
    m.set_write_log(true);
    let total = u64::from(PAL_HZ);
    // Drain in uneven chunks: the stream must not depend on when it is taken.
    let mut audio = Vec::new();
    let mut done = 0;
    while done < total {
        let step = (total - done).min(98_765);
        m.run(step);
        done += step;
        let mut chips = m.take_audio();
        assert_eq!(chips.len(), 1);
        audio.append(&mut chips[0]);
    }
    let log = m.take_write_log();
    assert!(log.len() > 1000, "the loop keeps writing: {} writes", log.len());

    let (_, expected) = render_standalone(&log, total);
    assert!(audio.len() > 47_000, "{} samples", audio.len());
    assert!(audio.iter().any(|&s| s != audio[0]), "audio is not silent");
    assert_eq!(audio.len(), expected.len());
    let peak_error = audio.iter().zip(&expected).map(|(a, b)| (a - b).abs()).fold(0.0_f64, f64::max);
    let rms_error = (audio.iter().zip(&expected).map(|(a, b)| (a - b).powi(2)).sum::<f64>() / audio.len() as f64).sqrt();
    println!("PAL machine/direct voltage error: peak {peak_error} V, RMS {rms_error} V");
    // The machine reconstructs on its PAL 985,248 Hz master grid; direct SID
    // sampling acquires on a separate 1 MHz grid. The physical output should
    // agree within 0.5 mV despite their distinct acquisition timestamps.
    assert!(peak_error < 0.0005, "peak error {peak_error} V; RMS {rms_error} V");
    assert!(rms_error < 0.00005, "RMS error {rms_error} V; peak {peak_error} V");
}

#[test]
fn osc3_read_is_cycle_exact() {
    let code = [
        0xA9, 0xFF, //       $1000: LDA #$FF       cycles 0-1
        0x8D, 0x0E, 0xD4, // $1002: STA $D40E      2-5
        0x8D, 0x0F, 0xD4, // $1005: STA $D40F      6-9
        0xA9, 0x20, //       $1008: LDA #$20       10-11
        0x8D, 0x12, 0xD4, // $100A: STA $D412      12-15 (sawtooth)
        0xA2, 0x00, //       $100D: LDX #$00       16-17
        0xCA, //             $100F: DEX            } 255 * 5 + 4 = 1279
        0xD0, 0xFD, //       $1010: BNE $100F      } cycles 18-1296
        0xAD, 0x1B, 0xD4, // $1012: LDA $D41B      1297-1300 (read on 1300)
        0x8D, 0x00, 0x30, // $1015: STA $3000
        0x4C, 0x18, 0x10, // $1018: JMP $1018
    ];
    let read_cycle = 1300;
    let mut m = machine(&[0xD400], 0x37, &code);
    m.set_write_log(true);
    m.run(2000);
    let log = m.take_write_log();
    assert_eq!(log.iter().map(|w| w.cycle).collect::<Vec<_>>(), [5, 9, 15]);

    let (sid, _) = render_standalone(&log, read_cycle);
    let expected = sid.read(0x1B);
    assert_ne!(expected, 0, "the oscillator has moved");
    assert_eq!(m.mem.ram()[0x3000], expected);
}

/// RAM handlers behind the hardware vectors (KERNAL banked out with
/// `$01 = $35`): the IRQ handler stores `$42` at `$3000`, the NMI handler
/// `$43` at `$3001`.
fn with_handlers(m: &mut Machine) {
    let ram = m.mem.ram_mut();
    ram[0x2000..0x2008].copy_from_slice(&[0xA9, 0x42, 0x8D, 0x00, 0x30, 0x4C, 0x05, 0x20]);
    ram[0x2100..0x2108].copy_from_slice(&[0xA9, 0x43, 0x8D, 0x01, 0x30, 0x4C, 0x05, 0x21]);
    ram[0xFFFA..0xFFFC].copy_from_slice(&0x2100u16.to_le_bytes());
    ram[0xFFFE..0x10000].copy_from_slice(&0x2000u16.to_le_bytes());
}

/// Program a CIA at `$DC00`/`$DD00` (`page` = `$DC`/`$DD`): timer A latch
/// $0020, enable its interrupt, start it with a force load, then spin.
fn cia_timer_program(page: u8) -> Vec<u8> {
    vec![
        0x58, //              $1000: CLI
        0xA9, 0x20, 0x8D, 0x04, page, // LDA #$20 STA $xx04
        0xA9, 0x00, 0x8D, 0x05, page, // LDA #$00 STA $xx05
        0xA9, 0x81, 0x8D, 0x0D, page, // LDA #$81 STA $xx0D
        0xA9, 0x11, 0x8D, 0x0E, page, // LDA #$11 STA $xx0E
        0x4C, 0x15, 0x10, //  $1015: JMP $1015
    ]
}

#[test]
fn cia1_irq_reaches_cpu() {
    let mut m = machine(&[0xD400], 0x35, &cia_timer_program(0xDC));
    with_handlers(&mut m);
    m.run(30);
    assert_eq!(m.mem.ram()[0x3000], 0, "no IRQ before the timer runs out");
    m.run(400);
    assert_eq!(m.mem.ram()[0x3000], 0x42, "IRQ handler ran");
    assert_eq!(m.mem.ram()[0x3001], 0, "no NMI");
    assert!((0x2005..0x2008).contains(&m.cpu.regs.pc));
}

#[test]
fn cia2_nmi_reaches_cpu() {
    let mut m = machine(&[0xD400], 0x35, &cia_timer_program(0xDD));
    with_handlers(&mut m);
    m.run(30);
    assert_eq!(m.mem.ram()[0x3001], 0, "no NMI before the timer runs out");
    m.run(400);
    assert_eq!(m.mem.ram()[0x3001], 0x43, "NMI handler ran");
    assert_eq!(m.mem.ram()[0x3000], 0, "no IRQ");
    assert!((0x2105..0x2108).contains(&m.cpu.regs.pc));
}

#[test]
fn vic_irq_reaches_cpu() {
    let code = [
        0xA9, 0x1B, 0x8D, 0x11, 0xD0, // LDA #$1B STA $D011 (compare bit 8 = 0)
        0xA9, 0x10, 0x8D, 0x12, 0xD0, // LDA #$10 STA $D012 (line 16)
        0xA9, 0xFF, 0x8D, 0x19, 0xD0, // LDA #$FF STA $D019 (ack the line-0 match)
        0xA9, 0x01, 0x8D, 0x1A, 0xD0, // LDA #$01 STA $D01A (raster IRQ on)
        0x58, //                         CLI
        0x4C, 0x15, 0x10, //      $1015: JMP $1015
    ];
    let mut m = machine(&[0xD400], 0x35, &code);
    with_handlers(&mut m);
    m.run(15 * 63);
    assert_eq!(m.mem.ram()[0x3000], 0, "no IRQ before line 16");
    m.run(2 * 63);
    assert_eq!(m.mem.ram()[0x3000], 0x42, "IRQ handler ran");
    assert_eq!(m.mem.ram()[0x3001], 0, "no NMI");
}

#[test]
fn write_sid_direct() {
    let mut m = machine(&[0xD400, 0xD420], 0x37, &[0x4C, 0x00, 0x10]);
    assert_eq!(m.sid_count(), 2);
    m.set_write_log(true);
    m.run(100);
    m.write_sid(1, 0x18, 0x0F);
    assert_eq!(
        m.take_write_log(),
        vec![SidWrite { cycle: 100, sid: 1, reg: 0x18, value: 0x0F }]
    );
    let audio = m.take_audio();
    assert_eq!(audio.len(), 2);
}

#[test]
fn second_sid_is_addressed_by_its_base() {
    let code = [
        0xA9, 0x0F, 0x8D, 0x38, 0xD4, // LDA #$0F STA $D438 (SID 1, reg $18)
        0x8D, 0x18, 0xD4, //             STA $D418 (SID 0)
        0x4C, 0x08, 0x10, //             JMP $1008
    ];
    let mut m = machine(&[0xD400, 0xD420], 0x37, &code);
    m.set_write_log(true);
    m.run(50);
    let log = m.take_write_log();
    assert_eq!(
        log,
        vec![
            SidWrite { cycle: 5, sid: 1, reg: 0x18, value: 0x0F },
            SidWrite { cycle: 9, sid: 0, reg: 0x18, value: 0x0F },
        ]
    );
}

#[test]
fn port_reads_return_ddr_and_effective_value() {
    let code = [
        0xA5, 0x00, 0x8D, 0x00, 0x30, // LDA $00 STA $3000
        0xA5, 0x01, 0x8D, 0x01, 0x30, // LDA $01 STA $3001
        0x4C, 0x0A, 0x10, //             JMP $100A
    ];
    let mut m = machine(&[0xD400], 0x37, &code);
    m.mem.ram_mut()[0x00] = 0x2F;
    m.run(50);
    assert_eq!(m.mem.ram()[0x3000], 0x2F);
    assert_eq!(m.mem.ram()[0x3001], (0x37 & 0x2F) | !0x2F);
}

#[test]
fn mix_mono_rules() {
    let one = vec![vec![1.0, -2.0, 3.0]];
    assert_eq!(mix_mono(&one), one[0]);
    assert_eq!(mix_mono(&[vec![100.0, -4.0], vec![300.0, 8.0]]), vec![400.0, 4.0]);
    assert_eq!(mix_mono(&[vec![-3.0], vec![0.0]]), vec![-3.0], "unity gain for an idle added branch");
    assert!(mix_mono(&[]).is_empty());
}

#[test]
#[should_panic(expected = "unaligned audio streams")]
fn mix_mono_rejects_unaligned_streams() {
    mix_mono(&[vec![1.0, 2.0, 3.0], vec![1.0, 2.0]]);
}

/// Throughput of `Machine::run` with one 6581 (EKV) and a SID write every
/// ~1300 cycles, draining audio once per frame. Run with
/// `cargo test --release -p sidv-c64 --test machine_test -- --ignored --nocapture`.
#[test]
#[ignore]
fn throughput_one_sid() {
    let code = [
        0xA9, 0x0F, 0x8D, 0x18, 0xD4, //       LDA #$0F  STA $D418
        0xA9, 0x21, 0x8D, 0x04, 0xD4, //       LDA #$21  STA $D404
        0xA2, 0x00, //                 $100A: LDX #$00
        0xCA, //                       $100C: DEX
        0xD0, 0xFD, //                        BNE $100C
        0xEE, 0x01, 0xD4, //                  INC $D401
        0x4C, 0x0A, 0x10, //                  JMP $100A
    ];
    let mut m = machine(&[0xD400], 0x37, &code);
    let frames = 50 * 20;
    let frame = u64::from(VideoStandard::Pal.cycles_per_frame());
    let start = std::time::Instant::now();
    let mut samples = 0;
    for _ in 0..frames {
        m.run(frame);
        samples += m.take_audio()[0].len();
    }
    let secs = start.elapsed().as_secs_f64();
    let cycles = frames as f64 * frame as f64;
    println!(
        "{cycles} cycles in {secs:.3} s: {:.0} cycles/s ({:.1}x real time), {samples} samples",
        cycles / secs,
        cycles / secs / f64::from(PAL_HZ)
    );
}

/// `sid_mut` hands out the chip rendered up to `cycle()`, so a configuration change
/// takes effect at exactly that cycle.
#[test]
fn sid_mut_is_caught_up_to_now() {
    use sidv_core::{ChipConfig, ChipModel};
    let mut chip = ChipConfig::new(ChipModel::Mos8580);
    chip.sample_freq = 48_000;
    let mut m = Machine::new(&MachineConfig { video: VideoStandard::Pal, sids: vec![SidSlot { base: 0xd400, chip }] });
    m.run(10_000);
    assert_eq!(m.sid_mut(0).cycle(), 10_000);
    let audio = m.take_audio();
    assert!(audio[0].len() >= 480, "samples for 10 000 cycles are kept: {}", audio[0].len());
}
