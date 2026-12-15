//! The C64 machine: the per-cycle loop that clocks the VIC, both CIAs and the
//! CPU, and the SID chips rendered lazily but cycle-exactly.
//!
//! # Timing
//!
//! [`Machine::tick`] is one phi2 cycle: the VIC, CIA1 and CIA2 advance, then
//! the CPU runs one cycle (one bus access) with IRQ = VIC or CIA1, NMI = CIA2
//! and RDY from VIC BA. [`Machine::cycle`] counts completed ticks; the bus access of
//! tick `c` happens "at cycle `c`".
//!
//! The SIDs are not clocked every tick. Each chip remembers how many cycles it
//! has rendered; any access to it first renders it up to the current cycle
//! on a canonical master-cycle grid split at digital edges, appending audio, then
//! does the read or write. So a write at cycle `c` lands after exactly `c`
//! elapsed cycles of analog time, and an oscillator read sees its completed edges:
//! the same result as clocking the chip every cycle, at a fraction of the
//! call overhead. [`Machine::take_audio`] renders every chip up to
//! [`cycle`](Machine::cycle) and drains the buffers.
//!
//! # Bus behaviour (phase 1b approximations)
//!
//! - `$00` reads the 6510 data direction register, `$01` the effective port
//!   value ([`Memory::port`]); both write to their RAM-backed latches.
//! - Unmapped I/O ([`IoTarget::Open`]) reads `$FF`; there is no "last value
//!   on the bus" model. Writes there are lost.
//! - Color RAM stores the low nibble; reads return it with the high nibble
//!   `$F` (the real high nibble floats with the bus).
//!
//! # Allocation
//!
//! `tick` allocates nothing beyond the amortized growth of the per-SID sample
//! buffers and, while enabled, the write log.

use alloc::vec::Vec;

use sidv_core::{Sid,SamplingMethod};
use sidv_core::sampler::fixed::{CubicVoltageAcquisition,FixedReconstruction,ReconstructionKernel};

use crate::cpu::{Cpu, CpuBus, Lines};
use crate::memory::{IoTarget, Memory};
use crate::sid_bus::SidSlot;
use crate::sid_lane::{BusTime, LaneCommit, LaneFull, LaneStatus, LaneWrite, SidLane, ONE, LANE_CAPACITY};
use crate::vic::{Vic, VideoStandard};
use crate::Cia;

/// Size of the color RAM in nibbles.
const COLOR_RAM_SIZE: usize = 1024;

/// How a machine is built.
#[derive(Clone, Debug, PartialEq)]
pub struct MachineConfig {
    /// Video standard; it also fixes the CPU and SID clock.
    pub video: VideoStandard,
    /// SID chips, slot 0 first. `sids[0].base` must be `$D400`.
    pub sids: Vec<SidSlot>,
}

/// One SID register write, as recorded by the write log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SidWrite {
    /// Machine cycle of CPU/direct writes; native fractional commits round up.
    /// Use [`Machine::take_lane_log`] for precise native edge timestamps.
    pub cycle: u64,
    /// SID slot index.
    pub sid: u8,
    /// Register, `0..32`.
    pub reg: u8,
    /// Value written.
    pub value: u8,
}

/// A SID chip and its render state.
struct SidChannel {
    sid: Sid,
    /// Bus cycles rendered so far.
    rendered: u64,
    /// Q32 fraction of a chip cycle carried over, including across clock edits.
    phase: u64,
    index: u8,
    lane: SidLane,
    log_on: bool,
    native_log: Vec<LaneCommit>,
    write_log: Vec<SidWrite>,
    /// Samples rendered and not yet taken.
    out: Vec<f64>,
    /// Master-grid acquired voltages when feeding Machine's shared pre-FIR summer.
    acquired: Vec<f64>,
    mixed_mode: bool,
    fixed: Option<FixedReconstruction>,
    acquisition: CubicVoltageAcquisition,
    /// Sample rate and clock, for sizing the output before a render.
    clock_freq: u64,
    audio_limit: Option<usize>,
}

impl SidChannel {
    fn new(slot: &SidSlot, clock_hz: u32, index: usize,kernel:Option<&alloc::sync::Arc<ReconstructionKernel>>) -> Self {
        let mut chip = slot.chip;
        chip.clock_freq = clock_hz;
        Self {
            sid: Sid::from_chip_config(&chip),
            rendered: 0,
            phase: 0,
            index: index as u8,
            lane: SidLane::default(),
            log_on: false,
            native_log: Vec::new(),
            write_log: Vec::new(),
            out: Vec::new(),
            acquired: Vec::new(),
            mixed_mode: false,
            fixed: kernel.map(|k|FixedReconstruction::new(k.clone())),
            acquisition: CubicVoltageAcquisition::default(),
            clock_freq: u64::from(chip.clock_freq),
            audio_limit: None,
        }
    }

    /// Service a canonical master-cycle grid, split by actual digital edges.
    /// Repeated reads/drains cannot repartition its analog integration intervals.
    fn catch_up(&mut self, now: u64) {
        let bend = self.sid.live_clock();
        let rate = (bend * ONE as f64 + 0.5) as u64;
        while self.rendered < now {
            let phase = u128::from(self.phase);
            let total = phase + u128::from(rate);
            let edges = (total >> 32) as u32;
            let base = u128::from(self.rendered) << 32;
            let mut previous = 0;
            for edge in 1..=edges {
                let fraction = ((u128::from(edge) * ONE - phase) * ONE).div_ceil(u128::from(rate));
                self.advance_analog_fraction(fraction - previous,fraction);
                self.sid.clock_digital_edge();
                if self.fixed.is_none() && !self.mixed_mode { self.push_output(self.sid.output_volts()); }
                let time = base + fraction;
                if self.lane.eligible().is_some_and(|eligible| eligible <= time) {
                    let write = self.lane.front().expect("eligible write");
                    self.sid.write(write.reg, write.value);
                    let commit = self.lane.commit(self.index, BusTime::from_fixed(time), self.sid.cycle());
                    if self.log_on {
                        self.native_log.push(commit);
                        self.write_log.push(SidWrite {
                            cycle: commit.at.cycle + u64::from(commit.at.fraction != 0),
                            sid: self.index, reg: write.reg, value: write.value,
                        });
                    }
                }
                previous = fraction;
            }
            self.advance_analog_fraction(ONE - previous,ONE);
            self.phase = (total & (ONE - 1)) as u64;
            self.rendered += 1;
        }
    }

    fn advance_analog_fraction(&mut self, fraction: u128,end:u128) {
        if fraction != 0 {
            let seconds = fraction as f64 / ONE as f64 / self.clock_freq as f64;
            assert!(self.sid.advance_analog_seconds(seconds), "invalid canonical analog interval");
            if self.mixed_mode {
                if let Some(volts)=self.acquisition.push_endpoint(end as u64,self.sid.output_volts())
                    .expect("invalid canonical acquisition interval") {
                    assert!(self.audio_limit.is_none_or(|limit|self.acquired.len()<limit),
                        "prepared audio capacity exhausted: drain the machine more frequently");
                    self.sid.observe_output_voltage(volts);
                    self.acquired.push(volts);
                }
            } else if self.fixed.is_some()
                && let Some(volts)=self.acquisition.push_endpoint(end as u64,self.sid.output_volts())
                    .expect("invalid canonical acquisition interval") {
                    self.fixed.as_mut().unwrap().push_voltage(volts).expect("undrained canonical reconstruction history");
                    while let Some(volts)=self.fixed.as_mut().unwrap().pop_voltage() {self.push_output(volts);}
            }
        }
    }
    fn push_output(&mut self,volts:f64) {
        assert!(self.audio_limit.is_none_or(|limit|self.out.len()<limit),
            "prepared audio capacity exhausted: drain the machine more frequently");
        self.sid.observe_output_voltage(volts);
        self.out.push(volts);
    }
    /// Render up to `now`, then write (and log the write when `log` is set).
    fn write(&mut self, now: u64, index: usize, reg: u8, value: u8, log: Option<&mut Vec<SidWrite>>) {
        self.catch_up(now);
        self.sid.write(reg, value);
        if let Some(log) = log {
            log.push(SidWrite { cycle: now, sid: index as u8, reg, value });
        }
    }
}

/// A C64 built around one or more SIDs; see the module documentation.
pub struct Machine {
    /// The 6510. [`Machine::new`] leaves it at an opcode fetch at `$0000`;
    /// the caller positions it (registers, PC) before running.
    pub cpu: Cpu,
    /// RAM, the 6510 port and the I/O decoder.
    pub mem: Memory,
    /// CIA1 (`$DC00`): drives IRQ.
    pub cia1: Cia,
    /// CIA2 (`$DD00`): drives NMI.
    pub cia2: Cia,
    /// The VIC-II raster stub (`$D000`): drives IRQ.
    pub vic: Vic,
    sids: Vec<SidChannel>,
    /// Shared host-rate reconstruction for pre-FIR mono/left summing in realtime mode.
    shared_fixed: Option<FixedReconstruction>,
    /// Shared host-rate reconstruction for right stereo bus in realtime mode.
    shared_fixed_r: Option<FixedReconstruction>,
    mixed_out: Vec<f64>,
    mixed_stereo_out: Vec<[f64; 2]>,
    /// Active virtual-earth stereo summing console (`P09`).
    console: sidv_core::StereoConsole,
    #[cfg(feature = "std")]
    pool: Option<ChipPool>,
    /// Rack power-supply configuration (`Regulated` default vs `SharedRail` mod).
    supply_config: sidv_core::RackSupplyConfig,
    /// Dedicated 12 V domain rail for 6581 chips when `SharedRail` is active.
    rail_6581: sidv_core::SupplyNetwork,
    /// Dedicated 9 V domain rail for 8580 chips when `SharedRail` is active.
    rail_8580: sidv_core::SupplyNetwork,
    rail_last_cycle: u64,
    clock_hz: u32,
    color_ram: [u8; COLOR_RAM_SIZE],
    cycle: u64,
    /// Cycles between two pulses of the CIAs' 50/60 Hz TOD input:
    /// `clock_hz / 50` (PAL) or `/ 60` (NTSC), rounded down (PAL: 19 704,
    /// so the TOD runs about 0.005 % fast).
    tod_period: u32,
    /// Cycles since the last TOD pulse.
    tod_count: u32,
    log_on: bool,
    log: Vec<SidWrite>,
}

impl Machine {
    /// A powered-on machine (see [`Memory::new`] for the initial RAM). Each
    /// SID is built from its slot's [`ChipConfig`](sidv_core::ChipConfig)
    /// with the clock replaced by `cfg.video.clock_hz()`.
    ///
    /// # Panics
    ///
    /// On an invalid SID layout (see [`Memory::new`]), or a chip config that
    /// [`Sid::from_chip_config`] rejects.
    pub fn new(cfg: &MachineConfig) -> Self {
        if let Some(first)=cfg.sids.first() {
            let raw=first.chip.sampling_method==SamplingMethod::None;
            assert!(cfg.sids.iter().all(|slot|(slot.chip.sampling_method==SamplingMethod::None)==raw),
                "raw diagnostic and host-rate SID streams cannot share a machine mixer");
            assert!(raw || cfg.sids.iter().all(|slot|slot.chip.sample_freq==first.chip.sample_freq),
                "machine host streams require one output sample rate");
        }
        let bases: Vec<u16> = cfg.sids.iter().map(|s| s.base).collect();
        let mem = Memory::new(&bases);
        let clock_hz = cfg.video.clock_hz();
        let kernel=cfg.sids.first().filter(|slot|slot.chip.sampling_method!=SamplingMethod::None)
            .map(|slot|ReconstructionKernel::prepare_acquired(clock_hz,slot.chip.sample_freq)
                .expect("unsupported machine reconstruction grid"));
        let mains_hz = match cfg.video {
            VideoStandard::Pal => 50,
            VideoStandard::Ntsc => 60,
        };
        let v6581 = cfg
            .sids
            .iter()
            .find(|s| s.chip.model == sidv_core::ChipModel::Mos6581)
            .map_or(sidv_core::circuit::Circuit6581::STOCK.vdd, |s| {
                s.chip.circuit.mos6581.vdd
            });
        let v8580 = cfg
            .sids
            .iter()
            .find(|s| s.chip.model == sidv_core::ChipModel::Mos8580)
            .map_or(sidv_core::circuit::Circuit8580::STOCK.vdd, |s| {
                s.chip.circuit.mos8580.vdd
            });
        let supply_config = sidv_core::RackSupplyConfig::REGULATED;
        Self {
            cpu: Cpu::new(),
            mem,
            cia1: Cia::new(),
            cia2: Cia::new(),
            vic: Vic::new(cfg.video),
            sids: cfg.sids.iter().enumerate().map(|(i, s)| SidChannel::new(s, clock_hz, i,kernel.as_ref())).collect(),
            shared_fixed: None,
            shared_fixed_r: None,
            mixed_out: Vec::new(),
            mixed_stereo_out: Vec::new(),
            console: sidv_core::StereoConsole::new(),
            #[cfg(feature = "std")]
            pool: None,
            supply_config,
            rail_6581: sidv_core::SupplyNetwork::new(
                v6581,
                supply_config.resistance_ohms,
                supply_config.capacitance_farads,
                v6581,
            )
            .expect("valid default 6581 rail"),
            rail_8580: sidv_core::SupplyNetwork::new(
                v8580,
                supply_config.resistance_ohms,
                supply_config.capacitance_farads,
                v8580,
            )
            .expect("valid default 8580 rail"),
            rail_last_cycle: 0,
            clock_hz,
            color_ram: [0; COLOR_RAM_SIZE],
            cycle: 0,
            tod_period: clock_hz / mains_hz,
            tod_count: 0,
            log_on: false,
            log: Vec::new(),
        }
    }

    /// One phi2 cycle: VIC, CIA1, CIA2 (and the TOD input when due), then one
    /// CPU cycle with IRQ = VIC or CIA1 and NMI = CIA2.
    pub fn tick(&mut self) {
        self.vic.tick();
        self.cia1.tick();
        self.cia2.tick();
        self.tod_count += 1;
        if self.tod_count == self.tod_period {
            self.tod_count = 0;
            self.cia1.tick_tod();
            self.cia2.tick_tod();
        }
        let lines = Lines {
            irq: self.vic.interrupt() || self.cia1.interrupt(),
            nmi: self.cia2.interrupt(),
            rdy: self.vic.cpu_ready(),
        };
        let cpu_bus_owned = self.vic.cpu_bus_owned();
        let mut bus = Bus {
            mem: &mut self.mem,
            vic: &mut self.vic,
            cia1: &mut self.cia1,
            cia2: &mut self.cia2,
            sids: &mut self.sids,
            color_ram: &mut self.color_ram,
            log: self.log_on.then_some(&mut self.log),
            cycle: self.cycle,
            cpu_bus_owned,
        };
        self.cpu.tick(&mut bus, lines);
        self.cycle += 1;
    }

    /// Run `cycles` ticks.
    pub fn run(&mut self, cycles: u64) {
        for _ in 0..cycles {
            self.tick();
        }
    }

    /// Ticks completed since power-on.
    pub fn cycle(&self) -> u64 {
        self.cycle
    }

    /// SID slot `i`, as of its last access or [`take_audio`](Self::take_audio)
    /// (it is rendered lazily, so it may lag [`cycle`](Self::cycle)).
    /// For current-time register values, use [`read_sid`](Self::read_sid).
    ///
    /// # Panics
    ///
    /// If `i >= sid_count()`.
    pub fn sid(&self, i: usize) -> &Sid {
        &self.sids[i].sid
    }

    /// Read a register of SID slot `i` at the current machine cycle, rendering
    /// the chip up to [`cycle`](Self::cycle) first. Generated audio is retained
    /// for [`take_audio`](Self::take_audio); this does not advance machine time.
    /// Register addresses are mirrored every 32 bytes, as with `write_sid`.
    ///
    /// # Panics
    ///
    /// If `i >= sid_count()`.
    pub fn read_sid(&mut self, i: usize, reg: u8) -> u8 {
        self.sid_mut(i).read(reg & 0x1F)
    }

    /// Mutable access to SID slot `i`, rendered up to `cycle()` first, so changes
    /// (e.g. `Sid::apply_config`) take effect at exactly the current cycle.
    /// Master/output rates and raw/host policy belong to this machine's stream
    /// epoch; changing those requires constructing a new machine.
    pub fn sid_mut(&mut self, i: usize) -> &mut Sid {
        let ch = &mut self.sids[i];
        ch.catch_up(self.cycle);
        &mut ch.sid
    }

    /// Number of SID slots.
    pub fn sid_count(&self) -> usize {
        self.sids.len()
    }

    /// Start or stop recording every SID write (CPU and
    /// [`write_sid`](Self::write_sid)). Off at power-on.
    pub fn set_write_log(&mut self, on: bool) {
        self.log_on = on;
        for ch in &mut self.sids { ch.log_on = on; }
    }

    /// The writes recorded since the last call, oldest first.
    pub fn take_write_log(&mut self) -> Vec<SidWrite> {
        for ch in &mut self.sids { self.log.append(&mut ch.write_log); }
        self.log.sort_by_key(|w| (w.cycle, w.sid));
        core::mem::take(&mut self.log)
    }

    /// Drain precise native commit history in time/lane/sequence order.
    /// Like the existing write log, explicit recording is an offline/debug API.
    pub fn take_lane_log(&mut self) -> Vec<LaneCommit> {
        let mut log = Vec::new();
        for ch in &mut self.sids { log.append(&mut ch.native_log); }
        log.sort_by_key(|c| (c.at, c.sid, c.write.sequence));
        log
    }

    /// Submit one native-controller write without advancing master time.
    /// Full lanes reject explicitly, preserving all already accepted writes.
    pub fn queue_sid_write(&mut self, i: usize, reg: u8, value: u8) -> Result<LaneWrite, LaneFull> {
        let ch = &mut self.sids[i];
        ch.catch_up(self.cycle);
        ch.lane.push(self.cycle, reg, value)
    }

    /// Available finite credits, after servicing through the current time.
    pub fn sid_lane_slots(&mut self, i: usize) -> usize {
        self.sids[i].catch_up(self.cycle);
        LANE_CAPACITY - self.sids[i].lane.status.pending
    }

    /// Pending writes currently queued in lane `i` (read-only, does not catch up).
    pub fn sid_lane_pending(&self, i: usize) -> usize {
        self.sids[i].lane.status.pending
    }

    /// Current rack power-supply configuration.
    pub const fn supply_config(&self) -> sidv_core::RackSupplyConfig {
        self.supply_config
    }

    /// Current reservoir rail voltage for `model` (`SharedRail` mode tracks
    /// real sag; `Regulated` reports nominal source voltage).
    pub const fn rail_volts(&self, model: sidv_core::ChipModel) -> f64 {
        match model {
            sidv_core::ChipModel::Mos6581 => self.rail_6581.volts(),
            sidv_core::ChipModel::Mos8580 => self.rail_8580.volts(),
        }
    }

    /// Configure rack power-rail mode and passive PSU components (`R_psu`, `C_res`).
    /// Invalid component values are ignored.
    pub fn set_supply_config(&mut self, cfg: sidv_core::RackSupplyConfig) {
        if !cfg.valid() {
            return;
        }
        let was_shared = self.supply_config.mode == sidv_core::SupplyMode::SharedRail;
        self.supply_config = cfg;
        self.rail_6581
            .set_components(cfg.resistance_ohms, cfg.capacitance_farads);
        self.rail_8580
            .set_components(cfg.resistance_ohms, cfg.capacitance_farads);
        self.rail_last_cycle = self.cycle;
        if was_shared && cfg.mode == sidv_core::SupplyMode::Regulated {
            for ch in &mut self.sids {
                let chip_cfg = *ch.sid.chip_config();
                let base = match chip_cfg.model {
                    sidv_core::ChipModel::Mos6581 => chip_cfg.circuit.mos6581.vdd,
                    sidv_core::ChipModel::Mos8580 => chip_cfg.circuit.mos8580.vdd,
                };
                ch.sid.set_live_vdd(base);
            }
        }
    }

    fn catch_up_to(&mut self, target: u64) {
        #[cfg(feature = "std")]
        if let Some(pool) = &self.pool {
            let max_lag = self
                .sids
                .iter()
                .map(|ch| target.saturating_sub(ch.rendered))
                .max()
                .unwrap_or(0);
            if max_lag >= 32 {
                pool.run_catch_up(&mut self.sids, target);
                return;
            }
        }
        for ch in &mut self.sids {
            ch.catch_up(target);
        }
    }

    /// Advance every SID chip to [`cycle`](Self::cycle), using the prepared
    /// deterministic worker pool when multiple chips have substantial work.
    /// When `SupplyMode::SharedRail` is active, couples per-SID `I_dd` draws
    /// through the shared RC reservoir on bounded chunks.
    pub fn catch_up_all(&mut self) {
        let now = self.cycle;
        if self.supply_config.mode != sidv_core::SupplyMode::SharedRail {
            self.catch_up_to(now);
            self.rail_last_cycle = now;
            return;
        }
        const RAIL_CHUNK_CYCLES: u64 = 64;
        let mut cursor = self.rail_last_cycle.min(now);
        if cursor == now {
            self.catch_up_to(now);
            return;
        }
        while cursor < now {
            let next = (cursor + RAIL_CHUNK_CYCLES).min(now);
            let dt = (next - cursor) as f64 / f64::from(self.clock_hz);
            self.catch_up_to(next);
            let mut b6581 = [0.0; sidv_core::supply_network::RAIL_BRANCHES];
            let mut b8580 = [0.0; sidv_core::supply_network::RAIL_BRANCHES];
            let mut has_6581 = false;
            let mut has_8580 = false;
            for (idx, ch) in self.sids.iter().enumerate() {
                let slot = idx.min(sidv_core::supply_network::RAIL_BRANCHES - 1);
                let i_dd = ch.sid.supply_current_amps();
                match ch.sid.chip_config().model {
                    sidv_core::ChipModel::Mos6581 => {
                        b6581[slot] += i_dd;
                        has_6581 = true;
                    }
                    sidv_core::ChipModel::Mos8580 => {
                        b8580[slot] += i_dd;
                        has_8580 = true;
                    }
                }
            }
            if has_6581
                && let Some(pt) = self.rail_6581.advance(dt, &b6581)
            {
                for ch in &mut self.sids {
                    if ch.sid.chip_config().model == sidv_core::ChipModel::Mos6581 {
                        ch.sid.set_live_vdd(pt.volts);
                    }
                }
            }
            if has_8580
                && let Some(pt) = self.rail_8580.advance(dt, &b8580)
            {
                for ch in &mut self.sids {
                    if ch.sid.chip_config().model == sidv_core::ChipModel::Mos8580 {
                        ch.sid.set_live_vdd(pt.volts);
                    }
                }
            }
            cursor = next;
        }
        self.rail_last_cycle = now;
    }

    /// Native-lane counters and requested/committed shadows as of last service.
    pub fn sid_lane_status(&self, i: usize) -> LaneStatus { self.sids[i].lane.status }

    /// Record one firmware tick waiting for a full batch reservation.
    pub fn sid_lane_backpressure(&mut self, i: usize) { self.sids[i].lane.status.backpressure += 1; }

    /// Render every SID up to [`cycle`](Self::cycle) and drain its samples:
    /// one buffer per slot, in slot order. Each chip's buffer keeps its
    /// capacity for the next period.
    pub fn take_audio(&mut self) -> Vec<Vec<f64>> {
        self.catch_up_all();
        // If `prepare_audio_storage` enabled shared pre-FIR summing (`mixed_mode`),
        // transition cleanly to per-chip reconstruction so offline per-chip `take_audio`
        // callers receive complete per-SID reconstructed streams and drain `acquired`.
        if let Some(template) = self.shared_fixed.take() {
            self.shared_fixed_r = None;
            for ch in &mut self.sids {
                if ch.mixed_mode {
                    ch.mixed_mode = false;
                    let mut fixed = template.clone();
                    for volts in ch.acquired.drain(..) {
                        fixed
                            .push_voltage(volts)
                            .expect("undrained canonical reconstruction history");
                        while let Some(v) = fixed.pop_voltage() {
                            ch.out.push(v);
                        }
                    }
                    ch.fixed = Some(fixed);
                }
            }
        }
        self.sids
            .iter_mut()
            .map(|ch| {
                let capacity = ch.out.capacity();
                core::mem::replace(&mut ch.out, Vec::with_capacity(capacity))
            })
            .collect()
    }

    /// Reserve bounded per-chip storage outside audio. The caller must run/drain
    /// in intervals that fit `samples`; exhaustion is a contract error, never a
    /// silent sample drop or allocation. Offline machines remain growable.
    pub fn prepare_audio_storage(&mut self, samples: usize) {
        assert!(samples > 0);
        #[cfg(feature = "std")]
        if self.pool.is_none() && self.sids.len() > 1 {
            self.pool = ChipPool::new(self.sids.len());
        }
        // When running host-rate reconstruction on a fresh machine, sum
        // master-grid acquired voltages across chips before one shared linear FIR.
        if self.cycle == 0
            && self.shared_fixed.is_none()
            && self.sids.first().is_some_and(|ch| ch.fixed.is_some())
        {
            self.shared_fixed = self.sids[0].fixed.clone();
            self.shared_fixed_r = self.sids[0].fixed.clone();
            if self.mixed_out.capacity() < samples {
                self.mixed_out.reserve_exact(samples - self.mixed_out.len());
            }
            if self.mixed_stereo_out.capacity() < samples {
                self.mixed_stereo_out
                    .reserve_exact(samples - self.mixed_stereo_out.len());
            }
            let sample_freq = self.sids[0].sid.chip_config().sample_freq.max(1);
            let master_per_host = (self.clock_hz / sample_freq + 2) as usize;
            let acquired_cap = samples.saturating_mul(master_per_host);
            for ch in &mut self.sids {
                ch.fixed = None;
                ch.mixed_mode = true;
                if ch.acquired.capacity() < acquired_cap {
                    ch.acquired.reserve_exact(acquired_cap - ch.acquired.len());
                }
                ch.audio_limit = Some(acquired_cap);
            }
            return;
        }
        for ch in &mut self.sids {
            assert!(ch.out.len() <= samples);
            if ch.out.capacity() < samples { ch.out.reserve_exact(samples - ch.out.len()); }
            ch.audio_limit = Some(samples);
        }
    }

    /// Catch up and mix into caller-owned storage, in deterministic slot order.
    /// Returns the required size without draining when `out` is too small.
    /// Physical voltages are summed without normalization or clipping. Host
    /// streams share the same fixed timestamps; mismatched diagnostic streams
    /// are rejected instead of silently dropping a branch's surplus samples.
    pub fn drain_mono_into(&mut self, out: &mut [f64]) -> Result<usize, usize> {
        self.catch_up_all();
        if let Some(shared) = &mut self.shared_fixed {
            let ticks = self.sids.first().map_or(0, |ch| ch.acquired.len());
            assert!(
                self.sids.iter().all(|ch| ch.acquired.len() == ticks),
                "unaligned machine audio streams"
            );
            for t in 0..ticks {
                let sum: f64 = self.sids.iter().map(|ch| ch.acquired[t]).sum();
                shared
                    .push_voltage(sum)
                    .expect("undrained canonical reconstruction history");
                while let Some(v) = shared.pop_voltage() {
                    self.mixed_out.push(v);
                }
            }
            for ch in &mut self.sids {
                ch.acquired.clear();
            }
            let frames = self.mixed_out.len();
            if frames > out.len() {
                return Err(frames);
            }
            out[..frames].copy_from_slice(&self.mixed_out);
            self.mixed_out.clear();
            return Ok(frames);
        }
        let frames = self.sids.first().map_or(0,|ch|ch.out.len());
        assert!(self.sids.iter().all(|ch|ch.out.len()==frames),"unaligned machine audio streams");
        if frames > out.len() { return Err(frames); }

        for (i, sample) in out[..frames].iter_mut().enumerate() {
            let sum: f64 = self.sids.iter().map(|ch| ch.out[i]).sum();
            *sample = sum;
        }
        for ch in &mut self.sids { ch.out.clear(); }
        Ok(frames)
    }

    /// Read the active virtual-earth stereo summing console.
    pub const fn console(&self) -> &sidv_core::StereoConsole {
        &self.console
    }

    /// Mutably access the active stereo summing console (pan, gain, mute, master).
    pub fn console_mut(&mut self) -> &mut sidv_core::StereoConsole {
        &mut self.console
    }

    /// Set stereo pan `-1.0..=1.0` for SID channel `i`.
    pub fn set_sid_pan(&mut self, i: usize, pan: f64) {
        self.console.set_pan(i, pan);
    }

    /// Set linear trim gain `0.0..=2.0` for SID channel `i`.
    pub fn set_sid_gain(&mut self, i: usize, gain: f64) {
        self.console.set_gain(i, gain);
    }

    /// Catch up and mix through the active virtual-earth stereo summing console
    /// into caller-owned stereo `[left, right]` volt pairs.
    pub fn drain_stereo_into(&mut self, out: &mut [[f64; 2]]) -> Result<usize, usize> {
        self.catch_up_all();
        let console = self.console;
        if let (Some(shared_l), Some(shared_r)) = (&mut self.shared_fixed, &mut self.shared_fixed_r)
        {
            let ticks = self.sids.first().map_or(0, |ch| ch.acquired.len());
            assert!(
                self.sids.iter().all(|ch| ch.acquired.len() == ticks),
                "unaligned machine audio streams"
            );
            let n_chips = self.sids.len().min(sidv_core::console::MAX_CONSOLE_CHANNELS);
            for t in 0..ticks {
                let mut sum_l = 0.0;
                let mut sum_r = 0.0;
                for i in 0..n_chips {
                    let v = self.sids[i].acquired[t];
                    let (gl, gr) = console.channel_gains(i);
                    sum_l += v * gl;
                    sum_r += v * gr;
                }
                let vl = console.opamp_bus(sum_l);
                let vr = console.opamp_bus(sum_r);
                shared_l
                    .push_voltage(vl)
                    .expect("undrained canonical reconstruction history");
                shared_r
                    .push_voltage(vr)
                    .expect("undrained canonical reconstruction history");
                while let (Some(l), Some(r)) = (shared_l.pop_voltage(), shared_r.pop_voltage()) {
                    self.mixed_stereo_out.push([l, r]);
                }
            }
            for ch in &mut self.sids {
                ch.acquired.clear();
            }
            let frames = self.mixed_stereo_out.len();
            if frames > out.len() {
                return Err(frames);
            }
            out[..frames].copy_from_slice(&self.mixed_stereo_out);
            self.mixed_stereo_out.clear();
            return Ok(frames);
        }
        let frames = self.sids.first().map_or(0, |ch| ch.out.len());
        assert!(
            self.sids.iter().all(|ch| ch.out.len() == frames),
            "unaligned machine audio streams"
        );
        if frames > out.len() {
            return Err(frames);
        }
        let n_chips = self.sids.len().min(sidv_core::console::MAX_CONSOLE_CHANNELS);
        for (i, sample) in out[..frames].iter_mut().enumerate() {
            let mut sum_l = 0.0;
            let mut sum_r = 0.0;
            for c in 0..n_chips {
                let v = self.sids[c].out[i];
                let (gl, gr) = console.channel_gains(c);
                sum_l += v * gl;
                sum_r += v * gr;
            }
            *sample = [console.opamp_bus(sum_l), console.opamp_bus(sum_r)];
        }
        for ch in &mut self.sids {
            ch.out.clear();
        }
        Ok(frames)
    }

    /// Externally timed write at [`cycle`](Self::cycle); the caller must already
    /// account for bus time, as a CPU/trace driver does. Native controllers use
    /// [`queue_sid_write`](Self::queue_sid_write) instead. Logged like a CPU write.
    ///
    /// # Panics
    ///
    /// If `i >= sid_count()`.
    pub fn write_sid(&mut self, i: usize, reg: u8, value: u8) {
        let log = self.log_on.then_some(&mut self.log);
        self.sids[i].write(self.cycle, i, reg & 0x1F, value, log);
    }
}

/// The CPU's view of the machine for one tick: the non-CPU parts, borrowed.
struct Bus<'a> {
    mem: &'a mut Memory,
    vic: &'a mut Vic,
    cia1: &'a mut Cia,
    cia2: &'a mut Cia,
    sids: &'a mut [SidChannel],
    color_ram: &'a mut [u8; COLOR_RAM_SIZE],
    log: Option<&'a mut Vec<SidWrite>>,
    cycle: u64,
    cpu_bus_owned: bool,
}

impl CpuBus for Bus<'_> {
    fn read(&mut self, addr: u16) -> u8 {
        if !self.cpu_bus_owned {
            // The CPU is held in a read cycle but AEC has removed its address
            // from phi2. Do not replay a memory-mapped read side effect.
            return 0xFF;
        }
        match addr {
            0x0000 => return self.mem.ram()[0],
            0x0001 => return self.mem.port(),
            _ => {}
        }
        match self.mem.map(addr, false) {
            IoTarget::Ram => self.mem.read_ram_or_rom(addr),
            IoTarget::Vic(reg) => self.vic.read(reg),
            IoTarget::Sid(i, reg) => {
                let ch = &mut self.sids[i];
                ch.catch_up(self.cycle);
                ch.sid.read(reg)
            }
            IoTarget::ColorRam(offset) => self.color_ram[usize::from(offset)] | 0xF0,
            IoTarget::Cia1(reg) => self.cia1.read(reg),
            IoTarget::Cia2(reg) => self.cia2.read(reg),
            IoTarget::Open => 0xFF,
        }
    }

    fn write(&mut self, addr: u16, value: u8) {
        debug_assert!(self.cpu_bus_owned, "6510 write outlasted the VIC BA lead-in");
        match self.mem.map(addr, true) {
            IoTarget::Ram => self.mem.ram_mut()[usize::from(addr)] = value,
            IoTarget::Vic(reg) => self.vic.write(reg, value),
            IoTarget::Sid(i, reg) => self.sids[i].write(self.cycle, i, reg, value, self.log.as_deref_mut()),
            IoTarget::ColorRam(offset) => self.color_ram[usize::from(offset)] = value & 0x0F,
            IoTarget::Cia1(reg) => self.cia1.write(reg, value),
            IoTarget::Cia2(reg) => self.cia2.write(reg, value),
            IoTarget::Open => {}
        }
    }
}

/// Ideal buffered unity-gain active summer of each loaded board jack in volts.
/// Each branch retains its board load; no chip-count-dependent gain or clipping.
/// The caller converts once at its host/output-file boundary.
pub fn mix_mono(chips: &[Vec<f64>]) -> Vec<f64> {
    let len=chips.first().map_or(0,Vec::len);
    assert!(chips.iter().all(|ch|ch.len()==len),"unaligned audio streams");
    (0..len).map(|i|chips.iter().map(|c|c[i]).sum()).collect()
}

/// Deterministic, allocation-free worker pool for parallel multi-SID catch-up.
/// Spawned off audio during `prepare_audio_storage` and torn down on `Drop`.
#[cfg(feature = "std")]
struct ChipPool {
    shared: alloc::sync::Arc<PoolShared>,
    workers: Vec<std::thread::JoinHandle<()>>,
    lanes: usize,
}

#[cfg(feature = "std")]
struct PoolShared {
    sids_ptr: core::sync::atomic::AtomicPtr<SidChannel>,
    sids_len: core::sync::atomic::AtomicUsize,
    target_cycle: core::sync::atomic::AtomicU64,
    generation: core::sync::atomic::AtomicU64,
    done_count: core::sync::atomic::AtomicUsize,
    worker_panicked: core::sync::atomic::AtomicBool,
    sleeping: core::sync::atomic::AtomicUsize,
    shutdown: core::sync::atomic::AtomicBool,
    park_mu: std::sync::Mutex<()>,
    park_cv: std::sync::Condvar,
}

#[cfg(feature = "std")]
// SAFETY: `PoolShared` only shares `sids_ptr` across an Acquire/Release barrier
// while `ChipPool::run_catch_up` holds `&mut [SidChannel]`, and every lane accesses
// a strictly disjoint set of indices `i % lanes == lane`.
unsafe impl Sync for PoolShared {}
#[cfg(feature = "std")]
unsafe impl Send for PoolShared {}

#[cfg(feature = "std")]
impl ChipPool {
    fn new(chip_count: usize) -> Option<Self> {
        let cores = std::thread::available_parallelism()
            .map_or(1, core::num::NonZeroUsize::get);
        let lanes = chip_count.min(cores);
        if lanes <= 1 {
            return None;
        }
        let num_workers = lanes - 1;
        let shared = alloc::sync::Arc::new(PoolShared {
            sids_ptr: core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()),
            sids_len: core::sync::atomic::AtomicUsize::new(0),
            target_cycle: core::sync::atomic::AtomicU64::new(0),
            generation: core::sync::atomic::AtomicU64::new(0),
            done_count: core::sync::atomic::AtomicUsize::new(0),
            worker_panicked: core::sync::atomic::AtomicBool::new(false),
            sleeping: core::sync::atomic::AtomicUsize::new(0),
            shutdown: core::sync::atomic::AtomicBool::new(false),
            park_mu: std::sync::Mutex::new(()),
            park_cv: std::sync::Condvar::new(),
        });
        let mut workers = Vec::with_capacity(num_workers);
        for w in 0..num_workers {
            let lane = w + 1;
            let s = alloc::sync::Arc::clone(&shared);
            workers.push(std::thread::spawn(move || worker_loop(s, lane, lanes)));
        }
        Some(Self {
            shared,
            workers,
            lanes,
        })
    }

    fn run_catch_up(&self, sids: &mut [SidChannel], now: u64) {
        use core::sync::atomic::Ordering;
        struct WaitGuard<'a> {
            shared: &'a PoolShared,
            num_workers: usize,
        }
        impl Drop for WaitGuard<'_> {
            fn drop(&mut self) {
                while self.shared.done_count.load(Ordering::Acquire) < self.num_workers {
                    core::hint::spin_loop();
                }
                self.shared
                    .sids_ptr
                    .store(core::ptr::null_mut(), Ordering::Relaxed);
            }
        }
        let s = &*self.shared;
        if s.worker_panicked.load(Ordering::Acquire) {
            for ch in sids {
                ch.catch_up(now);
            }
            return;
        }
        let num_workers = self.workers.len();
        s.sids_ptr.store(sids.as_mut_ptr(), Ordering::Relaxed);
        s.sids_len.store(sids.len(), Ordering::Relaxed);
        s.target_cycle.store(now, Ordering::Relaxed);
        s.done_count.store(0, Ordering::Relaxed);
        s.generation.fetch_add(1, Ordering::SeqCst);
        if s.sleeping.load(Ordering::SeqCst) > 0 {
            let _guard = s.park_mu.lock().unwrap_or_else(|e| e.into_inner());
            s.park_cv.notify_all();
        }
        let _wait = WaitGuard {
            shared: s,
            num_workers,
        };
        // Main thread processes lane 0 while workers process lanes 1..lanes.
        let mut i = 0;
        while i < sids.len() {
            sids[i].catch_up(now);
            i += self.lanes;
        }
        drop(_wait);
        assert!(
            !s.worker_panicked.load(Ordering::Acquire),
            "SID parallel worker panicked during catch_up"
        );
    }
}

#[cfg(feature = "std")]
impl Drop for ChipPool {
    fn drop(&mut self) {
        use core::sync::atomic::Ordering;
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        {
            let _guard = self.shared.park_mu.lock().unwrap_or_else(|e| e.into_inner());
            self.shared.park_cv.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

#[cfg(feature = "std")]
fn worker_loop(shared: alloc::sync::Arc<PoolShared>, lane: usize, lanes: usize) {
    use core::sync::atomic::Ordering;
    const SPIN_ITERS: usize = 8_000;
    let mut seen_gen = 0u64;
    loop {
        let mut current = shared.generation.load(Ordering::Acquire);
        if current == seen_gen {
            for _ in 0..SPIN_ITERS {
                core::hint::spin_loop();
                current = shared.generation.load(Ordering::Acquire);
                if current != seen_gen {
                    break;
                }
            }
        }
        if current == seen_gen {
            let mut guard = shared.park_mu.lock().unwrap_or_else(|e| e.into_inner());
            shared.sleeping.fetch_add(1, Ordering::SeqCst);
            loop {
                current = shared.generation.load(Ordering::SeqCst);
                if current != seen_gen || shared.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                guard = shared.park_cv.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            shared.sleeping.fetch_sub(1, Ordering::SeqCst);
        }
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }
        seen_gen = current;
        struct DoneGuard<'a> {
            shared: &'a PoolShared,
            completed: bool,
        }
        impl Drop for DoneGuard<'_> {
            fn drop(&mut self) {
                if !self.completed {
                    self.shared.worker_panicked.store(true, Ordering::Release);
                }
                self.shared.done_count.fetch_add(1, Ordering::Release);
            }
        }
        let mut done = DoneGuard {
            shared: &shared,
            completed: false,
        };
        let ptr = shared.sids_ptr.load(Ordering::Relaxed);
        let len = shared.sids_len.load(Ordering::Relaxed);
        let now = shared.target_cycle.load(Ordering::Relaxed);
        let mut i = lane;
        while i < len {
            // SAFETY: Disjoint index `i % lanes == lane` owned exclusively by this
            // worker while the caller holds `&mut [SidChannel]` until `done_count`.
            unsafe { (*ptr.add(i)).catch_up(now) };
            i += lanes;
        }
        done.completed = true;
    }
}
