//! Multi-chip real-time headroom benchmark.

use std::time::Instant;

use serde::Serialize;
use sidv_c64::mix_mono;
use sidv_core::Sid;

use crate::golden::repo_root;
use crate::render::chip_config;
use crate::tune_render::load_tune;
use crate::script::{Variant, Write, parse};

/// Result of one benchmark run.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BenchResult {
    pub sids: usize,
    pub variant: String,
    pub audio_seconds: f64,
    pub wall_seconds: f64,
    /// Seconds of audio produced per second of wall time (> 1 means faster than real time).
    pub realtime_factor: f64,
    /// Time to construct all chips.
    pub construct_ms: f64,
}

/// `writes` repeated every `period` cycles up to (not including) cycle `total`.
pub fn torture_schedule(writes: &[Write], period: u64, total: u64) -> Vec<Write> {
    let mut out = Vec::new();
    let mut base = 0;
    while base < total {
        out.extend(
            writes
                .iter()
                .map(|w| Write { cycle: base + w.cycle, ..*w })
                .take_while(|w| w.cycle < total),
        );
        base += period.max(1);
    }
    out
}

/// Samples per processing block (20 ms at 48 kHz), as an audio callback would ask for.
const BLOCK: usize = 960;

/// Render `audio_seconds` of `sids` independent chips, all driven by the `torture`
/// register pattern (repeated for the whole run), at 48 kHz with sinc resampling,
/// mixed block by block.
///
/// Chips 2..n are clones of chip 1, so EKV filter tables are built once and shared.
pub fn bench(sids: usize, variant: Variant, audio_seconds: f64) -> anyhow::Result<BenchResult> {
    anyhow::ensure!((1..=8).contains(&sids), "SID count must be 1..8");
    anyhow::ensure!(audio_seconds.is_finite() && (0.001..=3600.0).contains(&audio_seconds), "duration must be 0.001..3600 seconds");
    let src = std::fs::read_to_string(repo_root().join("tests/scripts/torture.sidw"))?;
    let script = parse(&src)?;
    let cfg = chip_config(variant, script.clock.hz(), 48_000);

    let t0 = Instant::now();
    let first = Sid::from_chip_config(&cfg);
    let mut chips: Vec<Sid> = (1..sids).map(|_| first.clone()).collect();
    chips.insert(0, first);
    let construct_ms = t0.elapsed().as_secs_f64() * 1e3;

    let total_samples = (audio_seconds * 48_000.0).round() as usize;
    let cycles_per_sample = cfg.clock_freq as f64 / 48_000.0;
    let total_cycles = (total_samples as f64 * cycles_per_sample).round() as u64 + 1;
    let writes = torture_schedule(&script.writes, script.total_cycles(), total_cycles);
    let mut mix = vec![0i32; BLOCK];
    let mut buf = vec![0i16; BLOCK];
    let mut next_write = vec![0usize; sids];
    let mut now = vec![0u64; sids];
    let mut done = 0usize;

    let t1 = Instant::now();
    while done < total_samples {
        let n = BLOCK.min(total_samples - done);
        let block_end = ((done + n) as f64 * cycles_per_sample).round() as u64;
        mix[..n].fill(0);
        for (i, sid) in chips.iter_mut().enumerate() {
            let mut written = 0;
            while now[i] < block_end {
                // Next stop: the next register write inside this block, or the block end.
                let stop = match writes.get(next_write[i]) {
                    Some(w) if w.cycle < block_end => w.cycle.max(now[i]),
                    _ => block_end,
                };
                let mut cycles = (stop - now[i]) as u32;
                while cycles > 0 && written < n {
                    let (k, rest) = sid.sample(cycles, &mut buf[written..n], 1);
                    written += k;
                    cycles = rest;
                }
                now[i] = stop - cycles as u64;
                if cycles > 0 {
                    break; // block buffer full
                }
                while let Some(w) = writes.get(next_write[i]).filter(|w| w.cycle <= now[i]) {
                    sid.write(w.reg, w.value);
                    next_write[i] += 1;
                }
            }
            for (m, &s) in mix[..written].iter_mut().zip(&buf[..written]) {
                *m += s as i32;
            }
        }
        std::hint::black_box(&mix);
        done += n;
    }
    let wall_seconds = t1.elapsed().as_secs_f64();
    let audio = total_samples as f64 / 48_000.0;
    Ok(BenchResult {
        sids,
        variant: variant.tag().to_string(),
        audio_seconds: audio,
        wall_seconds,
        realtime_factor: audio / wall_seconds.max(1e-9),
        construct_ms,
    })
}

/// Time the whole C64 machine (6510, VIC/CIA timing, memory and every SID) running
/// the tune at `path` for `audio_seconds` of emulated time, at 48 kHz, one thread.
///
/// Output is drained and mixed to mono once per video frame, as `sidv render` does,
/// but nothing is stored. `variant` replaces every chip's model and filter; without
/// it each chip is the tune's own choice and `variant` reads `"tune"`. Loading and
/// chip construction are timed separately (`construct_ms`), not in the wall time.
pub fn bench_tune(path: &std::path::Path, audio_seconds: f64, variant: Option<Variant>) -> anyhow::Result<BenchResult> {
    anyhow::ensure!(audio_seconds.is_finite() && (0.001..=3600.0).contains(&audio_seconds), "duration must be 0.001..3600 seconds");
    anyhow::ensure!(audio_seconds.is_finite() && audio_seconds > 0.0, "--seconds must be positive");
    const RATE: u32 = 48_000;
    let t0 = Instant::now();
    let (mut tune, info) = load_tune(path, None, variant, RATE)?;
    let construct_ms = t0.elapsed().as_secs_f64() * 1e3;

    let total_samples = (audio_seconds * f64::from(RATE)).round() as u64;
    let clock = u128::from(info.video.clock_hz());
    let total_cycles = (u128::from(total_samples) * clock).div_ceil(u128::from(RATE)) as u64;
    let frame = u64::from(info.video.cycles_per_frame());

    let t1 = Instant::now();
    let mut done = 0;
    let mut sink = 0i64;
    while done < total_cycles {
        let n = frame.min(total_cycles - done);
        tune.run(n);
        done += n;
        let mono = mix_mono(&tune.machine.take_audio());
        sink += mono.len() as i64;
    }
    std::hint::black_box(sink);
    let wall_seconds = t1.elapsed().as_secs_f64();
    let audio = audio_seconds;
    Ok(BenchResult {
        sids: info.sids,
        variant: variant.map_or("tune", |v| v.tag()).to_string(),
        audio_seconds: audio,
        wall_seconds,
        realtime_factor: audio / wall_seconds.max(1e-9),
        construct_ms,
    })
}

/// Result of the bare-CPU benchmark.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CpuBenchResult {
    pub cycles: u64,
    pub instructions: u64,
    pub wall_seconds: f64,
    /// Emulated CPU cycles per second of wall time, in MHz.
    pub effective_mhz: f64,
    /// Average cycles per instruction of the loop.
    pub cycles_per_instruction: f64,
}

/// Flat 64 KB RAM, no I/O: the cheapest possible bus.
struct FlatBus {
    ram: Box<[u8; 65536]>,
}

impl sidv_c64::CpuBus for FlatBus {
    #[inline]
    fn read(&mut self, addr: u16) -> u8 {
        self.ram[usize::from(addr)]
    }
    #[inline]
    fn write(&mut self, addr: u16, value: u8) {
        self.ram[usize::from(addr)] = value;
    }
}

/// Run the cycle-stepped 6510 alone for `cycles` cycles on a flat bus, executing a
/// mixed loop (indexed loads/stores, ADC, ROL, INC, branches, JSR/RTS, JMP) that
/// resembles a music player's inner loop.
pub fn bench_cpu(cycles: u64) -> CpuBenchResult {
    #[rustfmt::skip]
    let program: [u8; 30] = [
        0xa2, 0x00,             // $1000 LDX #$00
        0xbd, 0x00, 0x20,       // $1002 LDA $2000,X
        0x69, 0x03,             // $1005 ADC #$03
        0x9d, 0x00, 0x21,       // $1007 STA $2100,X
        0xe8,                   // $100a INX
        0xd0, 0xf5,             // $100b BNE $1002
        0x20, 0x13, 0x10,       // $100d JSR $1013
        0x4c, 0x00, 0x10,       // $1010 JMP $1000
        0xe6, 0x30,             // $1013 INC $30
        0x2a,                   // $1015 ROL A
        0xb1, 0x40,             // $1016 LDA ($40),Y
        0x91, 0x42,             // $1018 STA ($42),Y
        0xc8,                   // $101a INY
        0x60,                   // $101b RTS
        0xea, 0xea,
    ];
    let mut ram = Box::new([0u8; 65536]);
    ram[0x1000..0x1000 + program.len()].copy_from_slice(&program);
    ram[0xfffc] = 0x00;
    ram[0xfffd] = 0x10;
    ram[0x40] = 0x00;
    ram[0x41] = 0x22;
    ram[0x42] = 0x00;
    ram[0x43] = 0x23;
    let mut bus = FlatBus { ram };
    let mut cpu = sidv_c64::Cpu::new();
    cpu.reset();
    // Let the reset sequence finish.
    for _ in 0..16 {
        cpu.tick(&mut bus, sidv_c64::Lines::RUN);
    }
    let t0 = Instant::now();
    let mut instructions = 0u64;
    for _ in 0..cycles {
        cpu.tick(&mut bus, sidv_c64::Lines::RUN);
        instructions += u64::from(cpu.at_instruction_boundary());
    }
    let wall_seconds = t0.elapsed().as_secs_f64();
    let pc = cpu.regs.pc;
    assert!((0x1000..0x101c).contains(&pc), "CPU left the benchmark loop (PC ${pc:04x})");
    assert_ne!(bus.ram[0x30], 0, "the loop's subroutine never ran");
    CpuBenchResult {
        cycles,
        instructions,
        wall_seconds,
        effective_mhz: cycles as f64 / wall_seconds / 1e6,
        cycles_per_instruction: cycles as f64 / instructions.max(1) as f64,
    }
}
