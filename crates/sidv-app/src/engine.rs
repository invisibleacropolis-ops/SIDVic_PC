//! Realtime playback engine: runs the SIDVicious C64 machine from inside the audio
//! callback and hands out exactly the samples the machine renders.
//!
//! Two sources can play: a loaded SID tune (the machine runs the tune's code), or a
//! live rack of 1-8 SIDs driven directly by register writes from a control surface
//! (the CPU idles; writes arrive over a lock-free command queue, then serialize
//! through finite per-SID lanes before latching on SID clock edges).
//!
//! The machine is advanced lazily, just far enough to cover each callback's request;
//! any surplus samples wait in a small FIFO for the next callback, so the output is
//! identical to an uninterrupted render whatever buffer sizes the device uses.

use std::collections::VecDeque;

#[cfg(test)]
#[path = "engine_bus_tests.rs"]
mod bus_tests;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sidv_c64::{Machine, MachineConfig, SidSlot, Tune, TuneEvent, VideoStandard};
use sidv_cli::script::Variant;
use sidv_cli::tune_render::{RenderInfo, load_tune};
use sidv_control::command::Command;
use sidv_core::{ChipConfig, Probe};
use sidv_fw::RegWrite;
use sidv_fw::midi::Event;
use sidv_fw::midi::cartridge::{Cartridge, CartridgeType};
use sidv_fw::os;
use sidv_fw::os::rack::{Binding, ClockSource, INTERNAL, Layout, MAX_CHIPS, MAX_INPUTS, Os};
use sidv_fw::os::sync::Beat;
use sidv_fw::param::{ChipKnobs, ParamId};

use crate::midi_io::{MidiReceiver, now_us};
use crate::configuration::{Preparation, Retired};
pub use crate::configuration::{Controller, ConfigurationProgress, ConfigurationStatus};

#[cfg(test)]
#[path = "engine_readback_tests.rs"]
mod readback_tests;

#[cfg(test)]
#[path = "engine_os_timing_tests.rs"]
mod os_timing_tests;

#[cfg(test)]
#[path = "engine_circuit_tests.rs"]
mod circuit_tests;

/// Samples of recent output kept for the oscilloscope.
pub const SCOPE_LEN: usize = 2048;

/// A command for the audio engine: a control-layer command, or a live change of one
/// rack chip's analog configuration (model, filter model, curve, DACs).
#[derive(Debug)]
pub enum EngineCommand {
    Control(Command),
    /// Request off-thread preparation. Controller validates/coalesces this;
    /// the raw configuration is never sent to the audio callback.
    Configure {
        sid: u8,
        config: Box<ChipConfig>,
    },
    /// Run rack chip `sid` at `bend` x the bus clock now (the clock pot): cheap,
    /// with prepared fixed-time reconstruction; no clock-bank lookup or rebuild.
    SetClock { sid: u8, bend: f64 },
    /// MIDI input `input` delivers into `rx` (its cartridge is fitted).
    AttachInput { input: u8, rx: Box<MidiReceiver> },
    /// Controller-owned input handover; the old receiver is reclaimed off audio.
    PreparedInput { input: u8, rx: Option<Box<MidiReceiver>> },
    /// The input went away (its held notes are released).
    DetachInput { input: u8 },
    /// No line time on this input (USB, app ports).
    SetUnlimited { input: u8, on: bool },
    /// The cartridges: type, crystal (Hz; the type's stock = authentic), wide mode.
    Cartridge { kind: CartridgeType, crystal_hz: f64, wide: bool },
    SetLayout(Box<Layout>),
    SetSlotPatch { slot: u8, patch: Box<os::Patch> },
    SetParam { slot: u8, param: ParamId, value: i16 },
    ClockSource(ClockSource),
    /// Learn `param` of `slot` from the next controller (None: stop learning).
    Learn { slot: u8, param: Option<ParamId> },
    SetBindings(Box<Vec<Binding>>),
    /// An event from inside the app (the computer keyboard).
    Event(Event),
    /// Chip `chip`'s knobs (the base its modulation moves from).
    ChipKnobs { chip: u8, knobs: ChipKnobs },
    /// Prepared supply steps for chip `chip` (live Voltage).
    VddSteps { chip: u8, steps: std::sync::Arc<sidv_core::VddSteps> },
    /// Request supply coverage on the same bounded preparation worker.
    PrepareSupply { chip: u8, config: Box<ChipConfig> },
    /// Configure rack power-rail mode (`Regulated` default vs `SharedRail` sag).
    SetSupplyConfig(sidv_core::RackSupplyConfig),
    /// Update one SID's stereo console strip (pan, trim gain, mute).
    SetChannelStrip { sid: u8, strip: sidv_core::ChannelStrip },
    /// Release every note.
    AllNotesOff,
}

impl From<Command> for EngineCommand {
    fn from(c: Command) -> Self {
        Self::Control(c)
    }
}

/// Commands the queue holds between two audio callbacks.
pub const QUEUE_CAPACITY: usize = 4096;

/// Most chips a rack holds.
pub const MAX_RACK: usize = 8;
/// Maximum render span before audio is drained, including raw-cycle sampling.
pub const RENDER_BUS_CYCLES: u64 = 512;
/// 512 bus cycles at 8x, plus room for sampler phase/rounding.
pub const AUDIO_STORAGE: usize = 4160;
pub const MIDI_PENDING_CAPACITY: usize = 4096;
pub const TELEMETRY_CHANGES: usize = 4096;
pub const OUTPUT_CHUNK: usize = 256;
/// Fixed host-arrival scheduling lead, independent of callback size.
pub const MIDI_LOOKAHEAD_US: u64 = 10_000;

#[derive(Clone, Copy, Debug, Default)]
pub struct StorageStats {
    /// Mixed physical signal above the fixed host calibration, before clipping.
    pub host_overrange_samples: u64,
    /// Invalid model output, separately counted from ordinary overrange.
    pub nonfinite_output_samples: u64,
    /// Peak floating host units before the final device boundary.
    pub peak_host_output: f32,
    pub invalid_midi: u64,
    pub midi_dropped: u64,
    pub midi_discarded: u64,
    pub midi_recoveries: u64,
    pub midi_late: u64,
    pub midi_reordered: u64,
    pub midi_serial_overruns: u64,
    pub command_drops: u64,
    pub large_callbacks: u64,
    pub midi_backpressure: u64,
    pub telemetry_overflow: u64,
    pub resource_deferrals: u64,
}

/// Rack slot base addresses: slot 0 at $D400, then every $20.
pub const RACK_BASES: [u16; 8] = [
    0xd400, 0xd420, 0xd440, 0xd460, 0xd480, 0xd4a0, 0xd4c0, 0xd4e0,
];

/// Where the parked CPU idles in rack mode (`JMP *`).
const IDLE_PC: u16 = 0xc000;

/// A tune loaded and ready to play, built outside the audio lock.
pub struct Loaded {
    tune: Tune,
    info: RenderInfo,
    path: PathBuf,
    variant: Option<Variant>,
}

impl Loaded {
    /// Load `path` (song `song`, default the file's start song) with every SID at
    /// `rate`; `variant` overrides every chip's model and filter.
    pub fn load(
        path: &Path,
        song: Option<u16>,
        variant: Option<Variant>,
        rate: u32,
    ) -> anyhow::Result<Self> {
        let (tune, info) = load_tune(path, song, variant, rate)?;
        Ok(Self {
            tune,
            info,
            path: path.to_path_buf(),
            variant,
        })
    }
}

/// A live rack of SIDs on the C64 machine with the CPU parked, built outside the
/// audio lock.
pub struct Rack {
    machine: Machine,
    video: VideoStandard,
    /// The OS (None: the chips are driven by register writes).
    os: Option<Box<Os>>,
    /// One MIDI cartridge per attached input.
    inputs: Vec<RackInput>,
    cartridge: (CartridgeType, f64, bool),
    /// Each chip's knobs, and the modulation offsets last applied to it.
    chip_base: Vec<ChipKnobs>,
    /// Exact user/configured clock ratio, separate from the semitone registry view.
    chip_clock_base: Vec<f64>,
    chip_applied: Vec<[f32; 7]>,
    /// A live-supply configuration waits for compatible prepared tables while
    /// the last valid circuit keeps running. Fixed capacity, one per rack chip.

    pending_knobs: Vec<Option<ChipKnobs>>,
    /// Bus cycles to the next firmware control tick, and run so far.
    to_tick: u64,
    /// Sub-tick counter for >= 2 kHz continuous analog circuit modulation (`P11`).
    mod_sub_tick: u32,
    cycle: u64,
    time_origin: Option<(u64, u64)>,
    control_base_changed: u8,
}

/// A MIDI input on the rack: its queue from the outside, bytes waiting for their
/// bus cycle, and its cartridge.
struct RackInput {
    rx: Option<Box<MidiReceiver>>,
    pending: VecDeque<(u64, Pending)>,
    cart: Cartridge,
    unlimited: bool,
    activity: u32,
    last_at: u64,
    last_stamp: u64,
    disconnected: bool,
    started: bool,
}

/// What waits for its bus cycle: a byte for the line, or a wide event for the OS.
#[derive(Clone, Copy)]
enum Pending {
    Byte(u8),
    Event(Event),
}

/// Move chip `sid`'s knobs from `base` by `offsets` (registry units), live: Filter
/// range, Res boost, Feedback, Wave stack, Voltage (prepared steps), Bit crush (the
/// DAC bank). The base itself is in the chip's configuration.
fn apply_chip_mod(sid: &mut sidv_core::Sid, base: &ChipKnobs, base_clock: f64, offsets: &[f32; 7]) -> bool {
    let cfg = *sid.chip_config();
    let total = |b: i16, k: usize, lo: f32, hi: f32| (f32::from(b) + offsets[k]).clamp(lo, hi);
    let range = total(base.range, 0, -30.0, 40.0);
    let configured = configured_knobs(&cfg);
    let range_delta = if offsets[0] == 0.0 && base.range == configured.range { 0.0 }
        else { f64::from(range - f32::from(configured.range)) / 10.0 };
    sid.set_live_filter_range(range_delta);
    // Registry knobs are integer views of exact circuit values. Idle controls
    // must not round a loaded setup; a deliberately moved base still takes effect.
    let drive = if offsets[1] == 0.0 && base.res_boost == (cfg.circuit.res_drive * 100.0).round() as i16 {
        cfg.circuit.res_drive
    } else { f64::from(total(base.res_boost, 1, 0.0, 100.0)) / 100.0 };
    let feedback = if offsets[2] == 0.0 && base.feedback == (cfg.circuit.ext_feedback * 100.0).round() as i16 {
        cfg.circuit.ext_feedback
    } else { f64::from(total(base.feedback, 2, 0.0, 100.0)) / 100.0 };
    sid.set_live_res_drive(drive);
    sid.set_live_ext_feedback(feedback);
    let stack = f32::from(u8::from(base.wave_stack)) + offsets[3] >= 0.5;
    let unstacked = match cfg.circuit.wave_mixer {
        sidv_core::circuit::WaveMixer::StrongPs => sidv_core::circuit::WaveMixer::StrongPs,
        _ => sidv_core::circuit::WaveMixer::Stock,
    };
    sid.set_live_wave_mixer(if stack { sidv_core::circuit::WaveMixer::Summed } else { unstacked });
    let (stock_vdd, vdd) = match cfg.model {
        sidv_core::ChipModel::Mos6581 => (sidv_core::circuit::Circuit6581::STOCK.vdd, cfg.circuit.mos6581.vdd),
        sidv_core::ChipModel::Mos8580 => (sidv_core::circuit::Circuit8580::STOCK.vdd, cfg.circuit.mos8580.vdd),
    };
    let supply = if offsets[4] == 0.0 && base.voltage == configured.voltage {
        sid.set_live_vdd(vdd)
    } else {
        sid.set_live_vdd(stock_vdd + f64::from(total(base.voltage, 4, -60.0, 60.0)) / 10.0)
    };
    if offsets[5] == 0.0 && (base.crush == configured.crush || base.crush < 100) {
        sid.set_live_dac_ratio(None);
    } else {
        sid.set_live_dac_ratio(Some(f64::from(total(base.crush, 5, 100.0, 400.0)) / 100.0));
    }
    // The physical oscillator/analog clock changes without retiming the master
    // bus or firmware phase. An idle route preserves the exact configured ratio.
    let bend = if offsets[6] == 0.0 && base.clock == (12.0 * base_clock.log2()).round() as i16 {
        base_clock
    } else {
        2f64.powf(f64::from(total(base.clock, 6, -84.0, 36.0)) / 12.0)
    };
    if sid.live_clock() != bend {
        sid.set_live_clock(bend);
    }
    supply == sidv_core::SupplyStatus::Applied
        || (supply == sidv_core::SupplyStatus::Unsupported && offsets[4] == 0.0)
}

/// The bus cycle a byte stamped `at_us` goes onto the line: the same delay after its
/// arrival for every byte (`lead_us`), from a stable cycle/host-time origin.
pub fn byte_cycle(first_cycle: u64, now_us: u64, at_us: u64, lead_us: u64, clock_hz: f64) -> u64 {
    let delta = (i128::from(at_us) - i128::from(now_us) + i128::from(lead_us)).max(0);
    first_cycle.saturating_add((delta as f64 * clock_hz / 1e6) as u64)
}

/// Bus cycles per firmware control tick (~30.8 kHz at PAL).
pub const CONTROL_CYCLES: u64 = 32;
/// Control ticks per high-rate analog circuit modulation update (`15 * 32 = 480`
/// bus cycles => ~2.05 kHz at PAL, ~2.13 kHz at NTSC; `P11`).
pub const CIRCUIT_MOD_DIV: u32 = 15;

fn configured_knobs(cfg: &ChipConfig) -> ChipKnobs {
    let (cap, stock_cap, vdd, stock_vdd) = match cfg.model {
        sidv_core::ChipModel::Mos6581 => { let c=cfg.circuit.mos6581; let s=sidv_core::circuit::Circuit6581::STOCK; (c.cap,s.cap,c.vdd,s.vdd) },
        sidv_core::ChipModel::Mos8580 => { let c=cfg.circuit.mos8580; let s=sidv_core::circuit::Circuit8580::STOCK; (c.cap,s.cap,c.vdd,s.vdd) },
    };
    ChipKnobs { range: (10.0 * (stock_cap/cap).log2()).round() as i16,
        voltage: ((vdd-stock_vdd)*10.0).round() as i16,
        res_boost: (cfg.circuit.res_drive*100.0).round() as i16,
        feedback: (cfg.circuit.ext_feedback*100.0).round() as i16,
        wave_stack: cfg.circuit.wave_mixer == sidv_core::circuit::WaveMixer::Summed,
        crush: if cfg.dac == sidv_core::DacParams::for_model(cfg.model) { 0 } else { (cfg.dac.r2r_ratio*100.0).round() as i16 },
        clock: (12.0 * cfg.circuit.clock_bend.log2()).round() as i16 }
}

impl Rack {
    /// A rack with one chip per entry of `chips` (at most 8; each chip's clock is set
    /// from `video`, its sample rate is taken from the config).
    pub fn new(video: VideoStandard, chips: Vec<ChipConfig>) -> Self {
        Self::try_new(video, chips).expect("invalid rack configuration")
    }

    /// Checked construction for external data, before creating any SID resources.
    pub fn try_new(video: VideoStandard, mut chips: Vec<ChipConfig>) -> Result<Self, sidv_core::ConfigError> {
        if chips.iter().any(|cfg|cfg.sampling_method==sidv_core::SamplingMethod::None) {
            return Err(sidv_core::ConfigError{field:"raw diagnostic output is not a live rack stream"});
        }
        if let Some(first)=chips.first()
            && chips.iter().any(|cfg|cfg.sample_freq!=first.sample_freq) {
                return Err(sidv_core::ConfigError{field:"rack output stream mismatch"});
        }
        for cfg in &mut chips {
            cfg.clock_freq = video.clock_hz();
            sidv_core::CheckedConfig::new(*cfg)?;
        }
        let chip_clock_base = chips.iter().map(|cfg| cfg.circuit.clock_bend).collect();
        let sids = chips
            .into_iter()
            .zip(RACK_BASES)
            .map(|(chip, base)| SidSlot { base, chip })
            .collect();
        let mut machine = Machine::new(&MachineConfig { video, sids });
        machine.prepare_audio_storage(AUDIO_STORAGE);
        let ram = machine.mem.ram_mut();
        let [lo, hi] = IDLE_PC.to_le_bytes();
        ram[usize::from(IDLE_PC)..usize::from(IDLE_PC) + 3].copy_from_slice(&[0x4c, lo, hi]);
        machine.cpu.regs.pc = IDLE_PC;
        machine.cpu.regs.sp = 0xff;
        machine.cpu.regs.p = 0x24; // I set: nothing interrupts the idle loop
        let cartridge = (CartridgeType::Sequential, CartridgeType::Sequential.stock_crystal_hz(), false);
        let n = machine.sid_count();
        let chip_base = (0..n).map(|c| configured_knobs(machine.sid(c).chip_config())).collect();
        Ok(Self { machine, video, os: None, inputs: (0..MAX_INPUTS).map(|_| RackInput {
            rx: None, pending: VecDeque::with_capacity(MIDI_PENDING_CAPACITY), cart: Cartridge::new(cartridge.0, f64::from(video.clock_hz())), unlimited: false, activity: 0, last_at: 0, last_stamp: 0, disconnected: false, started: false,
        }).collect(), cartridge, chip_base, chip_clock_base, chip_applied: vec![[0.0; 7]; n],
            pending_knobs: vec![None; n], to_tick: 0, mod_sub_tick: 0, cycle: 0, time_origin: None, control_base_changed: 0 })
    }

    /// Drive the chips from the OS: `patches` (by slot) laid out by `layout`.
    pub fn with_os(mut self, patches: &[os::Patch], layout: Layout) -> Self {
        let clock = self.video.clock_hz() as f32;
        let mut o = Box::new(Os::new(self.machine.sid_count(), clock / CONTROL_CYCLES as f32, clock));
        o.set_layout(layout);
        for (i, p) in patches.iter().enumerate().take(sidv_fw::os::rack::MAX_PATCHES) {
            o.set_patch(i, *p);
        }
        self.os = Some(o);
        // Live Bit crush picks from a bank of DAC tables per model.
        let banks = [sidv_core::ChipModel::Mos6581, sidv_core::ChipModel::Mos8580].map(sidv_core::DacBank::build);
        for i in 0..self.machine.sid_count() {
            let b = if self.machine.sid(i).chip_config().model == sidv_core::ChipModel::Mos6581 { &banks[0] } else { &banks[1] };
            self.machine.sid_mut(i).set_dac_bank(std::sync::Arc::clone(b));
            self.os.as_mut().unwrap().set_chip_knobs(i, self.chip_base[i]);
        }
        self
    }

    fn new_cartridge(&self, unlimited: bool) -> Cartridge {
        let (kind, crystal, _) = self.cartridge;
        let mut c = Cartridge::new(kind, f64::from(self.video.clock_hz()));
        c.set_crystal(crystal);
        c.set_unlimited(unlimited);
        c
    }

    /// Take the bytes the inputs received, each scheduled for its bus cycle.
    fn receive(&mut self, first_cycle: u64, now_us: u64, stats: &mut StorageStats) {
        let (origin_cycle, origin_us) = *self.time_origin.get_or_insert((first_cycle, now_us));
        let clock = f64::from(self.video.clock_hz());
        for (index, inp) in self.inputs.iter_mut().enumerate() {
            let Some(rx) = &mut inp.rx else { continue };
            stats.midi_dropped += rx.take_drops();
            let disconnected = rx.is_abandoned();
            if rx.recovering() || (disconnected && !inp.disconnected) {
                stats.midi_discarded += rx.discard();
                inp.pending.clear();
                let (kind, crystal, _) = self.cartridge;
                inp.cart = Cartridge::new(kind, clock);
                inp.cart.set_crystal(crystal);
                inp.cart.set_unlimited(inp.unlimited);
                inp.last_at = self.cycle;
                inp.last_stamp = 0;
                if let Some(os) = &mut self.os { os.input_lost(index as u8); }
                rx.acknowledge_recovery();
                stats.midi_recoveries += 1;
            }
            inp.disconnected = disconnected;
            if disconnected { continue; }
            for _ in 0..MIDI_PENDING_CAPACITY {
                if inp.pending.len() + 4 > MIDI_PENDING_CAPACITY { break; }
                let Ok(m) = rx.pop() else { break };
                if usize::from(m.input) != index || m.len > 3 || m.event.is_some_and(|e| !sidv_fw::validation::event(e)) || m.at_us > now_us.saturating_add(60_000_000) {
                    stats.invalid_midi += 1;
                    if let Some(os) = &mut self.os { os.input_lost(index as u8); }
                    inp.pending.clear();
                    inp.last_at = self.cycle;
                    inp.last_stamp = 0;
                    inp.started = false;
                    // Discard any bytes already shifting or waiting in the receiver.
                    let (kind, crystal, _) = self.cartridge;
                    inp.cart = Cartridge::new(kind, clock);
                    inp.cart.set_crystal(crystal);
                    inp.cart.set_unlimited(inp.unlimited);
                    continue;
                }
                let scheduled = byte_cycle(origin_cycle, origin_us, m.at_us, MIDI_LOOKAHEAD_US, clock);
                inp.started = true;
                if scheduled < self.cycle { stats.midi_late += 1; }
                if m.at_us < inp.last_stamp { stats.midi_reordered += 1; }
                inp.last_stamp = inp.last_stamp.max(m.at_us);
                let at = scheduled.max(self.cycle).max(inp.last_at);
                inp.last_at = at;
                for &b in &m.data[..usize::from(m.len.min(3))] {
                    inp.pending.push_back((at, Pending::Byte(b)));
                }
                if let Some(e) = m.event {
                    inp.pending.push_back((at, Pending::Event(e)));
                }
            }
            if !rx.is_empty() { stats.midi_backpressure += 1; }
        }
    }

    fn silence_inputs(&mut self, stats: &mut StorageStats) {
        for (index, inp) in self.inputs.iter_mut().enumerate() {
            if let Some(rx) = &mut inp.rx {
                stats.midi_dropped += rx.take_drops();
                stats.midi_discarded += rx.discard();
                rx.acknowledge_recovery();
            }
            inp.pending.clear();
            inp.last_at = self.cycle;
            inp.last_stamp = 0;
            let (kind, crystal, _) = self.cartridge;
            inp.cart = Cartridge::new(kind, f64::from(self.video.clock_hz()));
            inp.cart.set_crystal(crystal);
            inp.cart.set_unlimited(inp.unlimited);
            if let Some(os) = &mut self.os { os.input_lost(index as u8); }
        }
        if let Some(os) = &mut self.os { os.all_notes_off(); }
    }

    /// Run `cycles` bus cycles, ticking the OS every `CONTROL_CYCLES`.
    fn run(&mut self, mut cycles: u64, stats: &mut StorageStats) {
        let Some(os) = &mut self.os else {
            self.machine.run(cycles);
            self.cycle += cycles;
            return;
        };
        let mut out = [[RegWrite::default(); 25]; MAX_CHIPS];
        let mut n = [0; MAX_CHIPS];
        while cycles > 0 {
            if self.to_tick == 0 {
                for (i, inp) in self.inputs.iter_mut().enumerate() {
                    if inp.rx.is_none() { continue; }
                    while let Some(&(at, item)) = inp.pending.front() {
                        if at > self.cycle {
                            break;
                        }
                        match item {
                            Pending::Byte(b) => {
                                if !inp.cart.send(b) {
                                    break;
                                }
                            }
                            Pending::Event(e) => os.event(i as u8, e),
                        }
                        inp.pending.pop_front();
                        inp.activity = inp.activity.wrapping_add(1);
                    }
                    inp.cart.clock(CONTROL_CYCLES as u32);
                    if inp.cart.read(inp.cart.kind().registers().status) & 0x20 != 0 {
                        stats.midi_serial_overruns += 1;
                        os.input_lost(i as u8);
                    }
                    os.poll(i as u8, &mut inp.cart);
                }
                // Only catch up SIDs that will actually consume OSC3/ENV3 or
                // could experience lane backpressure on this 32-cycle control tick;
                // otherwise let all chips batch across RENDER_BUS_CYCLES in parallel.
                let due = os.due_mask();
                let mut need_catchup = due != 0;
                if !need_catchup {
                    for c in 0..self.machine.sid_count().min(MAX_CHIPS) {
                        if self.machine.sid_lane_pending(c) > sidv_c64::LANE_CAPACITY - 25 {
                            need_catchup = true;
                            break;
                        }
                    }
                }
                if need_catchup {
                    self.machine.catch_up_all();
                }
                for c in 0..self.machine.sid_count().min(MAX_CHIPS) {
                    if due & (1 << c) != 0 {
                        let osc3 = self.machine.read_sid(c, 0x1b);
                        let env3 = self.machine.read_sid(c, 0x1c);
                        os.readback(c, osc3, env3);
                    }
                }
                let mut ready = 0;
                for c in 0..self.machine.sid_count().min(MAX_CHIPS) {
                    let free_guaranteed =
                        self.machine.sid_lane_pending(c) <= sidv_c64::LANE_CAPACITY - 25;
                    if free_guaranteed || self.machine.sid_lane_slots(c) >= 25 {
                        ready |= 1 << c;
                    } else {
                        self.machine.sid_lane_backpressure(c);
                    }
                }
                os.tick_ready(&mut out, &mut n, ready);
                let hr_due = self.mod_sub_tick == 0;
                self.mod_sub_tick = (self.mod_sub_tick + 1) % CIRCUIT_MOD_DIV;
                let hr_mask = if hr_due { os.chip_mod_mask() } else { 0 };
                if hr_mask != 0 && !need_catchup {
                    self.machine.catch_up_all();
                }
                for c in 0..self.machine.sid_count().min(MAX_CHIPS) {
                    for w in &out[c][..n[c]] {
                        self.machine.queue_sid_write(c, w.reg, w.value).expect("reserved whole firmware batch");
                    }
                    let base = os.chip_knobs(c);
                    let base_changed = base != self.chip_base[c];
                    if base_changed {
                        if base.clock != self.chip_base[c].clock {
                            self.chip_clock_base[c] = 2f64.powf(f64::from(base.clock) / 12.0);
                        }
                        self.chip_base[c] = base;
                        self.chip_applied[c] = [f32::NAN; 7];
                        self.control_base_changed |= 1 << c;
                    }
                    let os_updated = due & (1 << c) != 0;
                    let hr_updated = !os_updated && (hr_mask & (1 << c) != 0);
                    if os_updated || hr_updated || base_changed {
                        let offsets = if hr_updated {
                            os.high_rate_chip_mod(c).offsets
                        } else {
                            os.chip_mod(c).offsets
                        };
                        if offsets != self.chip_applied[c] {
                            if apply_chip_mod(self.machine.sid_mut(c), &self.chip_base[c], self.chip_clock_base[c], &offsets) {
                                self.chip_applied[c] = offsets;
                            } else {
                                self.chip_applied[c] = [f32::NAN; 7];
                            }
                        }
                    }
                }
                self.to_tick = CONTROL_CYCLES;
            }
            let step = self.to_tick.min(cycles);
            self.machine.run(step);
            self.to_tick -= step;
            self.cycle += step;
            cycles -= step;
        }
    }

    fn set_chip_base(&mut self, c: usize, knobs: ChipKnobs) {
        if knobs.clock != self.chip_base[c].clock {
            self.chip_clock_base[c] = 2f64.powf(f64::from(knobs.clock) / 12.0);
        }
        self.chip_base[c] = knobs;
        self.chip_applied[c] = [f32::NAN; 7];
        if let Some(os) = &mut self.os { os.set_chip_knobs(c, knobs); }
    }

    fn supply_state(&self, c: usize) -> sidv_core::SupplyState {
        self.machine.sid(c).supply_state()
    }

    fn command(&mut self, cmd: &mut EngineCommand) {
        match cmd {
            EngineCommand::PreparedInput { input, rx } => {
                let cart = self.new_cartridge(false);
                if let Some(slot) = self.inputs.get_mut(usize::from(*input)) {
                    core::mem::swap(&mut slot.rx, rx);
                    slot.pending.clear();
                    slot.cart = cart;
                    slot.unlimited = false;
                    slot.activity = 0;
                    slot.last_at = self.cycle;
                    slot.last_stamp = 0;
                    slot.disconnected = false;
                    slot.started = false;
                    if let Some(os) = &mut self.os {
                        os.input_lost(*input);
                        os.set_wide(*input, self.cartridge.2);
                    }
                }
            }
            EngineCommand::AttachInput { .. } | EngineCommand::DetachInput { .. } => unreachable!("unprepared input command"),
            EngineCommand::SetUnlimited { input, on } => {
                let replacement = self.new_cartridge(*on);
                if let Some(inp) = self.inputs.get_mut(usize::from(*input)) {
                    if inp.unlimited != *on {
                        inp.pending.clear();
                        inp.last_at = self.cycle;
                        inp.last_stamp = 0;
                        inp.cart = replacement;
                        if inp.started && let Some(rx) = &mut inp.rx { rx.discard(); rx.acknowledge_recovery(); }
                        inp.started = false;
                        if let Some(os) = &mut self.os { os.input_lost(*input); }
                    }
                    inp.unlimited = *on;
                    inp.cart.set_unlimited(*on);
                }
            }
            EngineCommand::Cartridge { kind, crystal_hz, wide } => {
                self.cartridge = (*kind, *crystal_hz, *wide);
                for (i, inp) in self.inputs.iter_mut().enumerate() {
                    let mut c = Cartridge::new(*kind, f64::from(self.video.clock_hz()));
                    c.set_crystal(*crystal_hz);
                    c.set_unlimited(inp.unlimited);
                    inp.cart = c;
                    inp.pending.clear();
                    inp.last_at = self.cycle;
                    inp.last_stamp = 0;
                    if inp.started && let Some(rx) = &mut inp.rx { rx.discard(); rx.acknowledge_recovery(); }
                    inp.started = false;
                    if let Some(os) = &mut self.os { os.input_lost(i as u8); os.set_wide(i as u8, *wide); }
                }
            }
            EngineCommand::ChipKnobs { chip, knobs } => {
                let c = usize::from(*chip);
                if c < self.chip_base.len() { self.set_chip_base(c, *knobs); }
            }
            cmd => {
                let Some(os) = &mut self.os else { return };
                match cmd {
                    EngineCommand::SetLayout(l) => os.set_layout(**l),
                    EngineCommand::SetSlotPatch { slot, patch } => os.set_patch(usize::from(*slot).min(7), **patch),
                    EngineCommand::SetParam { slot, param, value } => os.set_param(usize::from(*slot).min(7), *param, *value),
                    EngineCommand::ClockSource(s) => os.set_clock_source(*s),
                    EngineCommand::Learn { slot, param } => os.learn(*slot, *param),
                    EngineCommand::SetBindings(b) => os.set_bindings(b),
                    EngineCommand::Event(e) => os.event(INTERNAL, *e),
                    EngineCommand::AllNotesOff => os.all_notes_off(),
                    _ => {}
                }
            }
        }
    }
}
enum Source {
    Idle,
    Tune(Box<Loaded>),
    Rack(Box<Rack>),
}

/// What is playing, for the UI.
#[derive(Clone, Debug, PartialEq)]
pub struct NowPlaying {
    pub path: PathBuf,
    pub name: String,
    pub author: String,
    pub released: String,
    pub song: u16,
    pub songs: u16,
    pub video: VideoStandard,
    pub sids: usize,
    /// `None` = each chip is the tune's own model.
    pub variant: Option<Variant>,
}

/// What the UI shows, published by the audio callback after every buffer (with
/// `try_lock`, so the audio thread never waits for the UI). Buffers are allocated
/// once; publishing only copies into them.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub storage: StorageStats,
    pub load: f64,
    pub elapsed_samples: u64,
    pub paused: bool,
    /// Recent output, oldest first (`SCOPE_LEN` samples).
    pub scope: Vec<f32>,
    /// Every chip of whatever is playing.
    pub probes: Vec<Probe>,
    pub configs: Vec<ChipConfig>,
    /// Native FIFO counters and requested versus committed register shadows.
    pub sid_lanes: Vec<sidv_c64::LaneStatus>,
    pub configuration: [ConfigurationProgress; MAX_RACK],
    /// Chip count and video standard of the live rack, if one is playing.
    pub rack: Option<(usize, VideoStandard)>,
    /// Watchdog events of the playing tune.
    pub events: Vec<TuneEvent>,
    /// Per rack chip: the row each oscillator's table is playing.
    pub table_rows: Vec<[Option<u8>; 3]>,
    /// Per rack chip: LFO 1-4's output (-1..1).
    pub lfo_levels: Vec<[f32; 4]>,
    /// The OS's clock.
    pub beat: Beat,
    pub clock_locked: bool,
    /// Bytes each MIDI input has delivered (the bar's activity lights).
    pub input_activity: [u32; MAX_INPUTS],
    /// Parameters MIDI changed: (slot, parameter, value). They accumulate until the UI
    /// takes them (`std::mem::take`).
    pub changes: Vec<(u8, ParamId, i16)>,
    /// Per rack chip: the chip knob offsets its routes ask for (registry units).
    pub chip_mods: Vec<[f32; 7]>,
    /// Per rack chip: the patch its last update ran on (base + routes): the knobs' live
    /// modulation dots.
    pub effective: Vec<os::Patch>,
    /// The learned controllers, and what is being learned.
    pub bindings: Vec<Binding>,
    pub learning: Option<(u8, ParamId)>,
}

/// The playback engine shared between the UI and the audio callback.
pub struct Engine {
    rate: u32,
    source: Source,
    commands: rtrb::Consumer<crate::configuration::QueuedCommand>,
    controller: Option<Controller>,
    preparation: Preparation,

    fifo: VecDeque<f64>,
    fifo_stereo: VecDeque<[f64; 2]>,
    mix_buffer: Box<[f64]>,
    mix_stereo_buffer: Box<[[f64; 2]]>,
    storage: StorageStats,
    paused: bool,
    volume: f32,
    played: u64,
    scope: Vec<f32>,
    scope_pos: usize,
    /// Smoothed fraction of each callback's real-time budget spent emulating.
    load: f64,
    telemetry: Arc<Mutex<Snapshot>>,
    panic_floor: u64,
}

impl Engine {
    /// An idle engine producing audio at `rate` Hz.
    pub fn new(rate: u32) -> Self {
        Self::with_reclaim_capacity(rate, crate::configuration::RECLAIM_CAPACITY)
    }

    /// Construct with an explicit bounded reclamation capacity (minimum one).
    /// A smaller budget delays handovers under backpressure; musical events run.
    pub fn with_reclaim_capacity(rate: u32, reclaim_capacity: usize) -> Self {
        assert!((8_000..=192_000).contains(&rate), "invalid engine.sample_rate: expected 8000..192000");
        let (producer, consumer) = rtrb::RingBuffer::new(QUEUE_CAPACITY);
        let (preparation, controller) = Preparation::new(rate, producer, reclaim_capacity);
        Self {
            rate,
            source: Source::Idle,
            commands: consumer,
            controller: Some(controller),
            preparation,
            panic_floor: 0,

            fifo: VecDeque::with_capacity(8192),
            fifo_stereo: VecDeque::with_capacity(8192),
            mix_buffer: vec![0.0; AUDIO_STORAGE].into_boxed_slice(),
            mix_stereo_buffer: vec![[0.0; 2]; AUDIO_STORAGE].into_boxed_slice(),
            storage: StorageStats::default(),
            paused: false,
            volume: 1.0,
            played: 0,
            scope: vec![0.0; SCOPE_LEN],
            scope_pos: 0,
            load: 0.0,
            telemetry: Arc::new(Mutex::new(Snapshot {
                scope: vec![0.0; SCOPE_LEN],
                probes: Vec::with_capacity(MAX_RACK),
                sid_lanes: Vec::with_capacity(MAX_RACK),
                configs: Vec::with_capacity(MAX_RACK),
                events: Vec::with_capacity(8),
                table_rows: Vec::with_capacity(MAX_RACK),
                lfo_levels: Vec::with_capacity(MAX_RACK),
                chip_mods: Vec::with_capacity(MAX_RACK),
                effective: Vec::with_capacity(MAX_RACK),
                bindings: Vec::with_capacity(sidv_fw::os::rack::MAX_BINDINGS),
                changes: Vec::with_capacity(TELEMETRY_CHANGES),
                ..Snapshot::default()
            })),
        }
    }

    /// The snapshot the audio callback publishes (clone the `Arc` once; lock briefly).
    pub fn telemetry(&self) -> Arc<Mutex<Snapshot>> {
        Arc::clone(&self.telemetry)
    }

    /// Copy the current state into the shared snapshot unless the UI is reading it.
    fn publish(&mut self) {
        let Ok(mut t) = self.telemetry.try_lock() else {
            return;
        };
        t.load = self.load;
        t.storage = self.storage;
        t.elapsed_samples = self.played;
        t.paused = self.paused;
        let (a, b) = self.scope.split_at(self.scope_pos);
        t.scope[..b.len()].copy_from_slice(b);
        t.scope[b.len()..].copy_from_slice(a);
        t.probes.clear();
        t.sid_lanes.clear();
        t.configs.clear();
        t.configuration = std::array::from_fn(|c| self.preparation.shared.progress(c));
        t.events.clear();
        t.rack = None;
        t.table_rows.clear();
        t.lfo_levels.clear();
        t.chip_mods.clear();
        t.effective.clear();
        let mut supplies = [None; MAX_RACK];
        let machine = match &mut self.source {
            Source::Idle => None,
            Source::Tune(l) => {
                t.events.extend(l.tune.events().iter().take(8).cloned());
                Some(&l.tune.machine)
            }
            Source::Rack(r) => {
                for (c, state) in supplies.iter_mut().enumerate().take(r.machine.sid_count()) {
                    *state = Some(r.supply_state(c));
                }
                t.rack = Some((r.machine.sid_count(), r.video));
                for (i, inp) in r.inputs.iter().enumerate() {
                    t.input_activity[i] = if inp.rx.is_some() { inp.activity } else { 0 };
                }
                if let Some(os) = &mut r.os {
                    for c in 0..os.chip_count() {
                        t.table_rows.push([0, 1, 2].map(|i| os.table_position(c, i).map(|p| p as u8)));
                        t.lfo_levels.push([0, 1, 2, 3].map(|k| os.lfo_out(c, k)));
                        t.chip_mods.push(os.chip_mod(c).offsets);
                        t.effective.push(*os.engine(c).effective());
                    }
                    t.beat = os.beat();
                    t.clock_locked = os.clock_locked();
                    os.take_changes(|s, id, v| {
                        if let Some(entry) = t.changes.iter_mut().find(|e| e.0 == s && e.1 == id) { entry.2 = v; }
                        else if t.changes.len() < TELEMETRY_CHANGES { t.changes.push((s,id,v)); }
                        else { self.storage.telemetry_overflow += 1; }
                    });
                    self.storage.telemetry_overflow += os.take_lost_changes();
                    t.bindings.clear();
                    t.bindings.extend_from_slice(os.bindings());
                    t.learning = os.learning();
                }
                Some(&r.machine)
            }
        };
        if let Some(m) = machine {
            for (i, supply) in supplies.iter().enumerate().take(m.sid_count().min(MAX_RACK)) {
                let mut probe = m.sid(i).probe();
                if let Some(supply) = supply { probe.supply = *supply; }
                t.probes.push(probe);
                t.sid_lanes.push(m.sid_lane_status(i));
                t.configs.push(*m.sid(i).chip_config());
            }
        }
        t.storage = self.storage;
    }

    /// The sending end of the command queue (handed out once). Commands reach the
    /// rack at the start of the next audio callback without taking any lock.
    pub fn take_controller(&mut self) -> Option<Controller> {
        self.controller.take()
    }

    /// Output sample rate.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    fn restart(&mut self, source: Source) {
        self.source = source;
        self.fifo.clear();
        self.fifo_stereo.clear();
        self.played = 0;
        self.paused = false;
    }

    /// Start playing `loaded` from its beginning (unpauses).
    pub fn start(&mut self, mut loaded: Loaded) {
        loaded.tune.machine.prepare_audio_storage(AUDIO_STORAGE);
        self.preparation.restart(loaded.info.video.clock_hz());
        self.restart(Source::Tune(Box::new(loaded)));
    }

    /// Switch to live play on `rack` (unpauses).
    pub fn start_rack(&mut self, rack: Rack) {
        self.preparation.restart(rack.video.clock_hz());
        self.preparation.seed_configs((0..rack.machine.sid_count()).map(|c| *rack.machine.sid(c).chip_config()));
        self.restart(Source::Rack(Box::new(rack)));
    }

    /// Stop and unload.
    pub fn stop(&mut self) {
        self.preparation.restart(sidv_core::clock::PAL);
        self.source = Source::Idle;
        self.fifo.clear();
        self.played = 0;
        self.scope.fill(0.0);
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Output gain, 0.0..=1.0.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
    }

    /// Samples played since the source started (pauses excluded).
    pub fn elapsed_samples(&self) -> u64 {
        self.played
    }

    pub fn elapsed(&self) -> Duration {
        Duration::from_secs_f64(self.played as f64 / f64::from(self.rate))
    }

    /// Smoothed emulation load: time spent filling a buffer divided by the buffer's
    /// playback time. Above 1.0 the emulation cannot keep up in real time.
    pub fn load(&self) -> f64 {
        self.load
    }

    pub fn now_playing(&self) -> Option<NowPlaying> {
        let Source::Tune(l) = &self.source else {
            return None;
        };
        let f = &l.tune.file;
        Some(NowPlaying {
            path: l.path.clone(),
            name: f.name.clone(),
            author: f.author.clone(),
            released: f.released.clone(),
            song: l.info.song,
            songs: l.info.songs,
            video: l.info.video,
            sids: l.info.sids,
            variant: l.variant,
        })
    }

    /// Chip count and video standard of the live rack, if one is playing.
    pub fn rack_info(&self) -> Option<(usize, VideoStandard)> {
        match &self.source {
            Source::Rack(r) => Some((r.machine.sid_count(), r.video)),
            _ => None,
        }
    }

    /// Internal state of chip `sid` of whatever is playing, as of the last callback.
    pub fn probe(&self, sid: usize) -> Option<Probe> {
        let m = match &self.source {
            Source::Idle => return None,
            Source::Tune(l) => &l.tune.machine,
            Source::Rack(r) => &r.machine,
        };
        (sid < m.sid_count()).then(|| m.sid(sid).probe())
    }

    /// Analog configuration of chip `sid` of whatever is playing.
    pub fn chip_config(&self, sid: usize) -> Option<ChipConfig> {
        let m = match &self.source {
            Source::Idle => return None,
            Source::Tune(l) => &l.tune.machine,
            Source::Rack(r) => &r.machine,
        };
        (sid < m.sid_count()).then(|| *m.sid(sid).chip_config())
    }

    /// Watchdog events of the playing tune.
    pub fn events(&self) -> Vec<TuneEvent> {
        match &self.source {
            Source::Tune(l) => l.tune.events().to_vec(),
            _ => Vec::new(),
        }
    }

    /// The most recent `SCOPE_LEN` output samples, oldest first.
    pub fn scope(&self) -> Vec<f32> {
        let (a, b) = self.scope.split_at(self.scope_pos);
        b.iter().chain(a).copied().collect()
    }

    fn apply_preparations(&mut self) {
        // At most eight handovers per callback. Backpressure never stalls the
        // independent musical-event queue; retain one result when reclaim is full.
        for _ in 0..crate::configuration::READY_CAPACITY {
            if self.preparation.pending.is_none() {
                self.preparation.pending = self.preparation.ready.pop().ok();
            }
            let Some(mut ready) = self.preparation.pending.take() else { break };
            if self.preparation.retired.slots() == 0 {
                self.preparation.shared.blocked(&ready);
                self.preparation.pending = Some(ready);
                break;
            }
            if !self.preparation.shared.current(&ready) { self.preparation.shared.stale(); }
            if self.preparation.shared.current(&ready)
                && !matches!(&self.source, Source::Rack(rack) if ready.chip < rack.machine.sid_count()) {
                self.preparation.shared.unavailable(&ready);
            }
            if self.preparation.shared.current(&ready)
                && let Source::Rack(rack) = &mut self.source
                && ready.chip < rack.machine.sid_count() {
                let c = ready.chip;
                match &mut ready.payload {
                    Retired::Configuration(prepared) => {
                        // A subsequent clock-pot edit stays authoritative.
                        rack.machine.sid_mut(c).apply_prepared(prepared);
                        let cfg = *rack.machine.sid(c).chip_config();
                        rack.chip_clock_base[c] = cfg.circuit.clock_bend;
                        let knobs = rack.pending_knobs[c].take().unwrap_or_else(|| configured_knobs(&cfg));
                        rack.set_chip_base(c, knobs);
                        self.preparation.shared.applied(&ready);
                    }
                    Retired::Supply(bank) => {
                        if bank.as_ref().is_some_and(|s| s.compatible(rack.machine.sid(c).chip_config())) {
                            *bank = rack.machine.sid_mut(c).replace_vdd_steps(bank.take().unwrap());
                            rack.chip_applied[c] = [f32::NAN; 7];
                        }
                        self.preparation.shared.applied(&ready);
                    }
                    Retired::Command(_) => unreachable!("commands do not arrive through preparation results"),
                }
            }
            // Sole producer; the consumer can only increase the checked capacity.
            if self.preparation.retired.push(ready.payload).is_err() {
                unreachable!("reclaim capacity changed without its producer");
            }
            self.preparation.shared.retired();
        }
    }

    fn apply_commands(&mut self) {
        for _ in 0..QUEUE_CAPACITY + crate::configuration::RESOURCE_COMMAND_CAPACITY {
            let event = self.commands.peek().ok().map(|c| c.0);
            let resource = self.preparation.resources.peek().ok().map(|c| c.0);
            let can_retire = self.preparation.retired.slots() > 0;
            if resource.is_some() && !can_retire { self.storage.resource_deferrals += 1; }
            let resource_first = can_retire && resource.is_some_and(|r| event.is_none_or(|e| (r.wrapping_sub(e) as i64) < 0));
            let command = if resource_first { self.preparation.resources.pop().ok() }
                else { self.commands.pop().ok() };
            let Some((sequence, epoch, mut cmd)) = command else { break };
            if matches!(cmd, EngineCommand::Event(_)) && sequence <= self.panic_floor { continue; }
            if epoch == self.preparation.shared.epoch() && let Source::Rack(rack) = &mut self.source {
                if sequence <= self.panic_floor && let EngineCommand::PreparedInput { rx: Some(rx), .. } = &mut cmd {
                    self.storage.midi_discarded += rx.discard();
                }
                match &mut cmd {
                    EngineCommand::Control(Command::WriteReg { sid, reg, value }) => {
                        if usize::from(*sid) < rack.machine.sid_count()
                            && rack.machine.queue_sid_write(usize::from(*sid), *reg, *value).is_err()
                        { self.preparation.shared.command_drops.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
                    }
                    EngineCommand::Configure { .. } | EngineCommand::VddSteps { .. } | EngineCommand::PrepareSupply { .. } => unreachable!("raw preparation command bypassed Controller"),
                    EngineCommand::ChipKnobs { chip, knobs } if usize::from(*chip) < rack.machine.sid_count()
                        && self.preparation.shared.progress(usize::from(*chip)).requested != self.preparation.shared.progress(usize::from(*chip)).applied => {
                        rack.pending_knobs[usize::from(*chip)] = Some(*knobs);
                    }
                    EngineCommand::SetClock { sid, bend } => {
                        let c = usize::from(*sid);
                        if c < rack.machine.sid_count() {
                            rack.machine.sid_mut(c).set_live_clock(*bend);
                            let mut knobs = rack.chip_base[c];
                            knobs.clock = (12.0 * bend.log2()).round() as i16;
                            rack.set_chip_base(c, knobs);
                            rack.chip_clock_base[c] = *bend;
                            if let Some(pending) = &mut rack.pending_knobs[c] {
                                pending.clock = knobs.clock;
                            }
                        }
                    }
                    EngineCommand::SetSupplyConfig(cfg) => {
                        rack.machine.set_supply_config(*cfg);
                    }
                    EngineCommand::SetChannelStrip { sid, strip } => {
                        rack.machine.console_mut().set_strip(usize::from(*sid), *strip);
                    }
                    cmd => rack.command(cmd),
                }
            }
            if resource_first {
                if self.preparation.retired.push(Retired::Command(cmd)).is_err() { unreachable!("reserved reclaim slot"); }
                self.preparation.shared.retired();
            }
        }
    }

    /// Fill `out` with mono samples (silence when idle or paused).
    pub fn fill(&mut self, out: &mut [f32]) {
        self.fill_at(out, now_us());
    }

    /// `fill`, at time `now_us` (`midi_io::now_us`; tests pass simulated time).
    pub fn fill_at(&mut self, out: &mut [f32], now_us: u64) {
        let start = Instant::now();
        let panic = self.preparation.shared.panic_sequence.swap(0, std::sync::atomic::Ordering::AcqRel);
        if panic != 0 { self.panic_floor = panic; }
        self.apply_preparations();
        if panic != 0 && let Source::Rack(rack) = &mut self.source { rack.silence_inputs(&mut self.storage); }
        self.apply_commands();
        self.storage.command_drops = self.preparation.shared.command_drops.load(std::sync::atomic::Ordering::Relaxed);
        // MIDI bytes: scheduled from the cycle of this block's first sample.
        if let Source::Rack(rack) = &mut self.source {
            let clock = f64::from(rack.video.clock_hz());
            let queued = (self.fifo.len() as f64 * clock / f64::from(self.rate)) as u64;
            if self.paused { rack.silence_inputs(&mut self.storage); }
            if self.paused { rack.time_origin = None; }
            else { rack.receive(rack.cycle.saturating_sub(queued), now_us, &mut self.storage); }
        }
        if self.paused {
            out.fill(0.0);
            self.publish();
            return;
        }
        let video = match &self.source {
            Source::Idle => {
                out.fill(0.0);
                self.publish();
                return;
            }
            Source::Tune(l) => l.info.video,
            Source::Rack(r) => r.video,
        };
        let (rate, clock) = (u64::from(self.rate), u64::from(video.clock_hz()));
        if out.len() > 8192 { self.storage.large_callbacks += 1; }
        for part in out.chunks_mut(OUTPUT_CHUNK) {
            while self.fifo.len() < part.len() {
                let missing = (part.len() - self.fifo.len()) as u64;
                let cycles = ((missing * clock).div_ceil(rate) + 64).min(RENDER_BUS_CYCLES);
                let machine = match &mut self.source {
                    Source::Tune(l) => { l.tune.run(cycles); &mut l.tune.machine }
                    Source::Rack(r) => { r.run(cycles, &mut self.storage); &mut r.machine }
                    Source::Idle => unreachable!("checked above"),
                };
                let count = machine.drain_mono_into(&mut self.mix_buffer).expect("prepared audio/mix capacity");
                assert!(self.fifo.len()+count <= self.fifo.capacity(), "prepared FIFO capacity");
                self.fifo.extend(self.mix_buffer[..count].iter().copied());
            }
            for s in part {
                let v = sidv_core::output::host_sample(self.fifo.pop_front().unwrap_or(0.0)) * self.volume;
                if v.is_finite() {
                    self.storage.peak_host_output=self.storage.peak_host_output.max(v.abs());
                    if v.abs()>1.0 {self.storage.host_overrange_samples=self.storage.host_overrange_samples.saturating_add(1);}
                } else {self.storage.nonfinite_output_samples=self.storage.nonfinite_output_samples.saturating_add(1);}
                *s = v;
                self.scope[self.scope_pos] = v;
                self.scope_pos = (self.scope_pos + 1) % SCOPE_LEN;
            }
        }
        if let Source::Rack(rack) = &mut self.source {
            for c in 0..rack.machine.sid_count() {
                let progress = self.preparation.shared.progress(c);
                if rack.control_base_changed & (1 << c) != 0 && progress.requested != progress.applied {
                    rack.pending_knobs[c] = Some(rack.chip_base[c]);
                }
                if rack.supply_state(c).status == sidv_core::SupplyStatus::Pending {
                    self.preparation.shared.request_supply(c);
                }
            }
            rack.control_base_changed = 0;
        }
        self.played += out.len() as u64;
        let budget = out.len() as f64 / f64::from(self.rate);
        if budget > 0.0 {
            let now = start.elapsed().as_secs_f64() / budget;
            self.load = if self.load == 0.0 {
                now
            } else {
                self.load * 0.9 + now * 0.1
            };
        }
        self.publish();
    }

    /// Fill `out` with true stereo `[left, right]` samples from the active stereo console.
    pub fn fill_stereo(&mut self, out: &mut [[f32; 2]]) {
        self.fill_stereo_at(out, now_us());
    }

    /// `fill_stereo`, at time `now_us` (`midi_io::now_us`; tests pass simulated time).
    pub fn fill_stereo_at(&mut self, out: &mut [[f32; 2]], now_us: u64) {
        let start = Instant::now();
        let panic = self.preparation.shared.panic_sequence.swap(0, std::sync::atomic::Ordering::AcqRel);
        if panic != 0 { self.panic_floor = panic; }
        self.apply_preparations();
        if panic != 0 && let Source::Rack(rack) = &mut self.source { rack.silence_inputs(&mut self.storage); }
        self.apply_commands();
        self.storage.command_drops = self.preparation.shared.command_drops.load(std::sync::atomic::Ordering::Relaxed);
        if let Source::Rack(rack) = &mut self.source {
            let clock = f64::from(rack.video.clock_hz());
            let queued = (self.fifo_stereo.len() as f64 * clock / f64::from(self.rate)) as u64;
            if self.paused { rack.silence_inputs(&mut self.storage); }
            if self.paused { rack.time_origin = None; }
            else { rack.receive(rack.cycle.saturating_sub(queued), now_us, &mut self.storage); }
        }
        if self.paused {
            out.fill([0.0, 0.0]);
            self.publish();
            return;
        }
        let video = match &self.source {
            Source::Idle => {
                out.fill([0.0, 0.0]);
                self.publish();
                return;
            }
            Source::Tune(l) => l.info.video,
            Source::Rack(r) => r.video,
        };
        let (rate, clock) = (u64::from(self.rate), u64::from(video.clock_hz()));
        if out.len() > 8192 { self.storage.large_callbacks += 1; }
        for part in out.chunks_mut(OUTPUT_CHUNK) {
            while self.fifo_stereo.len() < part.len() {
                let missing = (part.len() - self.fifo_stereo.len()) as u64;
                let cycles = ((missing * clock).div_ceil(rate) + 64).min(RENDER_BUS_CYCLES);
                let machine = match &mut self.source {
                    Source::Tune(l) => { l.tune.run(cycles); &mut l.tune.machine }
                    Source::Rack(r) => { r.run(cycles, &mut self.storage); &mut r.machine }
                    Source::Idle => unreachable!("checked above"),
                };
                let count = machine.drain_stereo_into(&mut self.mix_stereo_buffer).expect("prepared stereo audio/mix capacity");
                assert!(self.fifo_stereo.len() + count <= self.fifo_stereo.capacity(), "prepared stereo FIFO capacity");
                self.fifo_stereo.extend(self.mix_stereo_buffer[..count].iter().copied());
            }
            for s in part {
                let [vl, vr] = self.fifo_stereo.pop_front().unwrap_or([0.0, 0.0]);
                let l = sidv_core::output::host_sample(vl) * self.volume;
                let r = sidv_core::output::host_sample(vr) * self.volume;
                for v in [l, r] {
                    if v.is_finite() {
                        self.storage.peak_host_output = self.storage.peak_host_output.max(v.abs());
                        if v.abs() > 1.0 { self.storage.host_overrange_samples = self.storage.host_overrange_samples.saturating_add(1); }
                    } else { self.storage.nonfinite_output_samples = self.storage.nonfinite_output_samples.saturating_add(1); }
                }
                *s = [l, r];
                self.scope[self.scope_pos] = 0.5 * (l + r);
                self.scope_pos = (self.scope_pos + 1) % SCOPE_LEN;
            }
        }
        if let Source::Rack(rack) = &mut self.source {
            for c in 0..rack.machine.sid_count() {
                let progress = self.preparation.shared.progress(c);
                if rack.control_base_changed & (1 << c) != 0 && progress.requested != progress.applied {
                    rack.pending_knobs[c] = Some(rack.chip_base[c]);
                }
                if rack.supply_state(c).status == sidv_core::SupplyStatus::Pending {
                    self.preparation.shared.request_supply(c);
                }
            }
            rack.control_base_changed = 0;
        }
        self.played += out.len() as u64;
        let budget = out.len() as f64 / f64::from(self.rate);
        if budget > 0.0 {
            let now = start.elapsed().as_secs_f64() / budget;
            self.load = if self.load == 0.0 { now } else { self.load * 0.9 + now * 0.1 };
        }
        self.publish();
    }
}
