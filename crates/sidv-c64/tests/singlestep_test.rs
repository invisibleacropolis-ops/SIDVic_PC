//! Per-cycle CPU conformance against SingleStepTests/65x02 samples
//! (commit 2f6980a, MIT): 16 samples for each of the 256 opcodes. Each sample
//! checks the registers, the RAM, and the exact bus access on every cycle.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

use serde_json::Value;
use sidv_c64::{Cpu, CpuBus, Lines, Registers};

const FIXTURE: &str = include_str!("fixtures/cpu/singlestep_6502_16.json");

/// The 151 documented NMOS 6502 opcodes.
const DOCUMENTED: [u8; 151] = [
    0x69, 0x65, 0x75, 0x6D, 0x7D, 0x79, 0x61, 0x71, // ADC
    0x29, 0x25, 0x35, 0x2D, 0x3D, 0x39, 0x21, 0x31, // AND
    0x0A, 0x06, 0x16, 0x0E, 0x1E, // ASL
    0x90, 0xB0, 0xF0, 0x30, 0xD0, 0x10, 0x50, 0x70, // branches
    0x24, 0x2C, // BIT
    0x00, // BRK
    0x18, 0xD8, 0x58, 0xB8, // CLC CLD CLI CLV
    0xC9, 0xC5, 0xD5, 0xCD, 0xDD, 0xD9, 0xC1, 0xD1, // CMP
    0xE0, 0xE4, 0xEC, // CPX
    0xC0, 0xC4, 0xCC, // CPY
    0xC6, 0xD6, 0xCE, 0xDE, 0xCA, 0x88, // DEC DEX DEY
    0x49, 0x45, 0x55, 0x4D, 0x5D, 0x59, 0x41, 0x51, // EOR
    0xE6, 0xF6, 0xEE, 0xFE, 0xE8, 0xC8, // INC INX INY
    0x4C, 0x6C, 0x20, // JMP JSR
    0xA9, 0xA5, 0xB5, 0xAD, 0xBD, 0xB9, 0xA1, 0xB1, // LDA
    0xA2, 0xA6, 0xB6, 0xAE, 0xBE, // LDX
    0xA0, 0xA4, 0xB4, 0xAC, 0xBC, // LDY
    0x4A, 0x46, 0x56, 0x4E, 0x5E, // LSR
    0xEA, // NOP
    0x09, 0x05, 0x15, 0x0D, 0x1D, 0x19, 0x01, 0x11, // ORA
    0x48, 0x08, 0x68, 0x28, // PHA PHP PLA PLP
    0x2A, 0x26, 0x36, 0x2E, 0x3E, // ROL
    0x6A, 0x66, 0x76, 0x6E, 0x7E, // ROR
    0x40, 0x60, // RTI RTS
    0xE9, 0xE5, 0xF5, 0xED, 0xFD, 0xF9, 0xE1, 0xF1, // SBC
    0x38, 0xF8, 0x78, // SEC SED SEI
    0x85, 0x95, 0x8D, 0x9D, 0x99, 0x81, 0x91, // STA
    0x86, 0x96, 0x8E, // STX
    0x84, 0x94, 0x8C, // STY
    0xAA, 0xA8, 0xBA, 0x8A, 0x9A, 0x98, // TAX TAY TSX TXA TXS TYA
];

/// JAM (KIL) opcodes: the CPU halts, so it never reaches a boundary.
const JAM: [u8; 12] = [
    0x02, 0x12, 0x22, 0x32, 0x42, 0x52, 0x62, 0x72, 0x92, 0xB2, 0xD2, 0xF2,
];

/// Unstable undocumented opcodes (ANE, LXA, SHA, SHS, SHY, SHX, TAS): their
/// results depend on analogue behaviour and are handled separately.
const UNSTABLE: [u8; 7] = [0x8B, 0xAB, 0x93, 0x9F, 0x9E, 0x9C, 0x9B];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Read,
    Write,
}

/// 64 KB of RAM that logs every access.
struct LoggingBus {
    ram: Vec<u8>,
    log: Vec<(u16, u8, Access)>,
}

impl CpuBus for LoggingBus {
    fn read(&mut self, addr: u16) -> u8 {
        let value = self.ram[addr as usize];
        self.log.push((addr, value, Access::Read));
        value
    }

    fn write(&mut self, addr: u16, value: u8) {
        self.ram[addr as usize] = value;
        self.log.push((addr, value, Access::Write));
    }
}

fn fixture() -> &'static Value {
    static PARSED: OnceLock<Value> = OnceLock::new();
    PARSED.get_or_init(|| serde_json::from_str(FIXTURE).expect("fixture parses"))
}

fn num(v: &Value) -> u64 {
    v.as_u64().expect("fixture number")
}

fn regs_of(state: &Value) -> Registers {
    Registers {
        a: num(&state["a"]) as u8,
        x: num(&state["x"]) as u8,
        y: num(&state["y"]) as u8,
        sp: num(&state["s"]) as u8,
        pc: num(&state["pc"]) as u16,
        p: num(&state["p"]) as u8,
    }
}

fn ram_of(state: &Value) -> impl Iterator<Item = (u16, u8)> + '_ {
    state["ram"].as_array().expect("ram array").iter().map(|cell| {
        (num(&cell[0]) as u16, num(&cell[1]) as u8)
    })
}

fn cycles_of(sample: &Value) -> Vec<(u16, u8, Access)> {
    sample["cycles"]
        .as_array()
        .expect("cycles array")
        .iter()
        .map(|c| {
            let access = match c[2].as_str().expect("access kind") {
                "read" => Access::Read,
                "write" => Access::Write,
                other => panic!("unknown access kind {other}"),
            };
            (num(&c[0]) as u16, num(&c[1]) as u8, access)
        })
        .collect()
}

/// Runs one sample; `Err` describes the first mismatch.
fn run_sample(opcode: u8, sample: &Value) -> Result<(), String> {
    let initial = &sample["initial"];
    let fin = &sample["final"];
    let expected_cycles = cycles_of(sample);

    let mut bus = LoggingBus { ram: vec![0; 0x10000], log: Vec::new() };
    for (addr, value) in ram_of(initial) {
        bus.ram[addr as usize] = value;
    }
    let mut cpu = Cpu::new();
    cpu.regs = regs_of(initial);

    for i in 0..expected_cycles.len() {
        cpu.tick(&mut bus, Lines::RUN);
        if bus.log.len() != i + 1 {
            return Err(format!(
                "tick {i} made {} bus accesses, expected exactly 1",
                bus.log.len() as isize - i as isize
            ));
        }
    }

    if bus.log != expected_cycles {
        return Err(format!("bus log\n  got      {:?}\n  expected {:?}", bus.log, expected_cycles));
    }
    let want = regs_of(fin);
    if cpu.regs != want {
        return Err(format!("registers\n  got      {:?}\n  expected {:?}", cpu.regs, want));
    }
    for (addr, value) in ram_of(fin) {
        let got = bus.ram[addr as usize];
        if got != value {
            return Err(format!("ram[{addr:#06x}] = {got:#04x}, expected {value:#04x}"));
        }
    }
    if JAM.contains(&opcode) {
        let jam_pc = regs_of(initial).pc;
        if cpu.jammed() != Some(jam_pc) {
            return Err(format!("jammed() = {:?}, expected Some({jam_pc:#06x})", cpu.jammed()));
        }
        if cpu.at_instruction_boundary() {
            return Err("a jammed CPU must not be at an instruction boundary".into());
        }
    } else {
        if !cpu.at_instruction_boundary() {
            return Err("not at an instruction boundary after the last cycle".into());
        }
        if cpu.jammed().is_some() {
            return Err("jammed() is Some for a non-JAM opcode".into());
        }
    }
    Ok(())
}

/// Runs every sample of every opcode accepted by `filter`. Returns the names
/// of the failing samples (details go to stderr) and how many samples ran.
fn run_opcodes(filter: impl Fn(u8) -> bool) -> (Vec<String>, usize) {
    let opcodes = fixture()["opcodes"].as_object().expect("opcodes object");
    let mut failures = Vec::new();
    let mut ran = 0;
    for (key, entry) in opcodes {
        let opcode = u8::from_str_radix(key, 16).expect("hex opcode key");
        if !filter(opcode) {
            continue;
        }
        for sample in entry["samples"].as_array().expect("samples array") {
            ran += 1;
            let name = sample["name"].as_str().expect("sample name");
            let outcome = catch_unwind(AssertUnwindSafe(|| run_sample(opcode, sample)))
                .unwrap_or_else(|_| Err("panicked".into()));
            if let Err(why) = outcome {
                eprintln!("{name}: {why}");
                failures.push(name.to_string());
            }
        }
    }
    (failures, ran)
}

#[test]
fn fixture_covers_every_opcode() {
    let opcodes = fixture()["opcodes"].as_object().expect("opcodes object");
    assert_eq!(opcodes.len(), 256);
    for entry in opcodes.values() {
        assert_eq!(entry["samples"].as_array().map(Vec::len), Some(16));
    }
}

#[test]
fn documented_opcodes() {
    let mut sorted = DOCUMENTED;
    sorted.sort_unstable();
    assert!(sorted.windows(2).all(|w| w[0] != w[1]), "duplicate opcode in DOCUMENTED");

    let (failures, ran) = run_opcodes(|op| DOCUMENTED.contains(&op));
    assert_eq!(ran, 2416, "151 documented opcodes x 16 samples");
    assert!(
        failures.is_empty(),
        "{} of {} documented samples failed; first: {:?}",
        failures.len(),
        DOCUMENTED.len() * 16,
        &failures[..failures.len().min(20)]
    );
}

#[test]
fn stable_undocumented_opcodes() {
    let (failures, ran) = run_opcodes(|op| {
        !DOCUMENTED.contains(&op) && !JAM.contains(&op) && !UNSTABLE.contains(&op)
    });
    assert_eq!(ran, 86 * 16, "86 stable undocumented opcodes x 16 samples");
    assert!(
        failures.is_empty(),
        "{} of {ran} stable undocumented samples failed; first: {:?}",
        failures.len(),
        &failures[..failures.len().min(20)]
    );
}

#[test]
fn unstable_opcodes() {
    let (failures, ran) = run_opcodes(|op| UNSTABLE.contains(&op));
    assert_eq!(ran, 7 * 16, "7 unstable opcodes x 16 samples");
    assert!(
        failures.is_empty(),
        "{} of {ran} unstable samples failed; first: {:?}",
        failures.len(),
        &failures[..failures.len().min(20)]
    );
}

#[test]
fn jam_opcodes() {
    let (failures, ran) = run_opcodes(|op| JAM.contains(&op));
    assert_eq!(ran, 12 * 16, "12 JAM opcodes x 16 samples");
    assert!(
        failures.is_empty(),
        "{} of {ran} JAM samples failed; first: {:?}",
        failures.len(),
        &failures[..failures.len().min(20)]
    );
}

/// A jammed CPU keeps reading $FFFF forever and never fetches again.
#[test]
fn jam_stays_jammed() {
    let mut bus = LoggingBus { ram: vec![0; 0x10000], log: Vec::new() };
    bus.ram[0x0800] = 0x02;
    let mut cpu = Cpu::new();
    cpu.regs.pc = 0x0800;
    for _ in 0..100 {
        cpu.tick(&mut bus, Lines::RUN);
    }
    assert_eq!(cpu.jammed(), Some(0x0800));
    assert_eq!(cpu.regs.pc, 0x0801);
    assert!(bus.log[10..].iter().all(|&(addr, _, access)| addr == 0xFFFF && access == Access::Read));
    assert_eq!(bus.log.len(), 100);
    cpu.reset();
    assert_eq!(cpu.jammed(), None);
}

#[test]
fn all_opcodes() {
    let (failures, ran) = run_opcodes(|_| true);
    assert_eq!(ran, 256 * 16, "256 opcodes x 16 samples");
    assert!(
        failures.is_empty(),
        "{} of {ran} samples failed; first: {:?}",
        failures.len(),
        &failures[..failures.len().min(20)]
    );
}
