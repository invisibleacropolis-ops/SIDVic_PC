//! One coalescing preparation/reclamation worker per engine.
use crate::engine::{EngineCommand, MAX_RACK};
use sidv_core::{CheckedConfig, ChipConfig, PreparedConfig, VddSteps};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};
use std::time::Duration;

pub const READY_CAPACITY: usize = 8;
pub const RECLAIM_CAPACITY: usize = 16;
pub const RESOURCE_COMMAND_CAPACITY: usize = 128;
pub(crate) type QueuedCommand = (u64, u64, EngineCommand);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConfigurationStatus {
    #[default]
    Applied,
    Preparing,
    Ready,
    ReclaimBlocked,
    Rejected,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConfigurationProgress {
    pub requested: u64,
    pub applied: u64,
    pub rejected: u64,
    pub status: ConfigurationStatus,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PreparationStatistics {
    pub built: u64,
    pub coalesced: u64,
    pub stale: u64,
    pub retired: u64,
    pub reclaimed: u64,
}

struct Job {
    chip: usize,
    generation: u64,
    epoch: u64,
    checked: CheckedConfig,
    supply_only: bool,
}
struct Requests {
    jobs: [Option<Job>; MAX_RACK],
    configs: [Option<ChipConfig>; MAX_RACK],
    bases: [Option<ChipConfig>; MAX_RACK],
    supplies: [Option<Arc<VddSteps>>; MAX_RACK],
}
pub(crate) struct Shared {
    pending: Mutex<Requests>,
    wake: Condvar,
    stop: AtomicBool,
    epoch: AtomicU64,
    next: AtomicU64,
    pub(crate) latest: [AtomicU64; MAX_RACK],
    applied: [AtomicU64; MAX_RACK],
    rejected: [AtomicU64; MAX_RACK],
    status: [AtomicU32; MAX_RACK],
    wants_supply: [AtomicBool; MAX_RACK],
    supply_requested: [AtomicBool; MAX_RACK],
    pub(crate) panic_sequence: AtomicU64,
    pub(crate) command_drops: AtomicU64,
    failed_inputs: AtomicU32,
    supply_latest: [AtomicU64; MAX_RACK],
    supply_applied: [AtomicU64; MAX_RACK],
    clock: AtomicU32,
    rate: u32,
    built: AtomicU64,
    coalesced: AtomicU64,
    stale: AtomicU64,
    retired_count: AtomicU64,
    reclaimed: AtomicU64,
}
pub(crate) struct Ready {
    pub chip: usize,
    generation: u64,
    epoch: u64,
    pub payload: Retired,
}
pub(crate) enum Retired {
    Configuration(Box<PreparedConfig>),
    Supply(Option<Arc<VddSteps>>),
    Command(EngineCommand),
}
impl Retired {
    fn reclaim(self) {
        match self {
            Self::Configuration(p) => drop(p),
            Self::Supply(s) => drop(s),
            Self::Command(c) => drop(c),
        }
    }
}

/// Sending endpoint. Configuration requests are validated and coalesced here,
/// outside audio. Musical events continue through their independent SPSC queue.
pub struct Controller {
    events: rtrb::Producer<QueuedCommand>,
    resources: rtrb::Producer<QueuedCommand>,
    sequence: u64,
    shared: Arc<Shared>,
}
#[derive(Debug)]
pub struct CommandError {
    /// None means queue full/stopped; Some names a rejected input field.
    pub field: Option<&'static str>,
    pub command: EngineCommand,
}
impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.field { Some(field) => write!(f, "invalid command field: {field}"), None => f.write_str("command queue full or stopped") }
    }
}
impl std::error::Error for CommandError {}
impl Controller {
    pub fn push(&mut self, cmd: EngineCommand) -> Result<(), CommandError> {
        if self.shared.stop.load(Ordering::Acquire) {
            return Err(CommandError { field: None, command: cmd });
        }
        if let Err(error) = crate::input::command(&cmd) {
            return Err(CommandError { field: Some(error.field), command: cmd });
        }
        if matches!(cmd, EngineCommand::AllNotesOff) {
            self.sequence = self.sequence.wrapping_add(1);
            self.shared.panic_sequence.store(self.sequence, Ordering::Release);
            return Ok(());
        }
        if let EngineCommand::Configure { sid, config }
        | EngineCommand::PrepareSupply { chip: sid, config } = &cmd
        {
            let chip = usize::from(*sid);
            if chip >= MAX_RACK {
                return Ok(());
            }
            // Normalize against the same rack epoch under which the request is
            // admitted; restart updates both while holding this mutex.
            let mut pending = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut cfg = **config;
            cfg.clock_freq = self.shared.clock.load(Ordering::Acquire);
            cfg.sample_freq = self.shared.rate;
            let checked = CheckedConfig::new(cfg).and_then(|checked| {
                if matches!(cmd, EngineCommand::PrepareSupply { .. }) || self.shared.wants_supply[chip].load(Ordering::Acquire) {
                    VddSteps::validate_live(&cfg)?;
                }
                Ok(checked)
            });
            match checked {
                Ok(checked) => {
                    if matches!(cmd, EngineCommand::PrepareSupply { .. }) {
                        self.shared.wants_supply[chip].store(true, Ordering::Release);
                    }
                    let generation = self.shared.next.fetch_add(1, Ordering::Relaxed) + 1;
                    self.shared.latest[chip].store(generation, Ordering::Release);
                    self.shared.status[chip].store(1, Ordering::Release);
                    pending.configs[chip] = Some(cfg);
                    if pending.jobs[chip].is_some() {
                        self.shared.coalesced.fetch_add(1, Ordering::Relaxed);
                    }
                    pending.jobs[chip] = Some(Job {
                        chip,
                        generation,
                        epoch: self.shared.epoch.load(Ordering::Acquire),
                        checked,
                        supply_only: false,
                    });
                    self.shared.wake.notify_one();
                }
                Err(error) => {
                    self.shared.rejected[chip].fetch_add(1, Ordering::Relaxed);
                    self.shared.status[chip].store(4, Ordering::Release);
                    return Err(CommandError { field: Some(error.field), command: cmd });
                }
            }
            return Ok(()); // raw request and its box are destroyed on this caller.
        }
        if let EngineCommand::VddSteps { chip, steps } = &cmd
            && let Some(wanted) = self.shared.wants_supply.get(usize::from(*chip))
        {
            let mut pending = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            wanted.store(true, Ordering::Release);
            let generation = self.shared.next.fetch_add(1, Ordering::Relaxed) + 1;
            self.shared.supply_latest[usize::from(*chip)].store(generation, Ordering::Release);
            pending.supplies[usize::from(*chip)] = Some(steps.clone());
            self.shared.wake.notify_one();
            return Ok(());
        }
        let cmd = match cmd {
            EngineCommand::AttachInput { input, rx } => EngineCommand::PreparedInput {
                input,
                rx: Some(rx),
            },
            EngineCommand::DetachInput { input } => {
                EngineCommand::PreparedInput { input, rx: None }
            }
            EngineCommand::SetSupplyConfig(cfg) if !cfg.valid() => {
                return Err(CommandError {
                    field: Some("supply.config"),
                    command: EngineCommand::SetSupplyConfig(cfg),
                });
            }
            EngineCommand::SetChannelStrip { sid, strip }
                if usize::from(sid) >= MAX_RACK
                    || !strip.pan.is_finite()
                    || !(-1.0..=1.0).contains(&strip.pan)
                    || !strip.gain.is_finite()
                    || !(0.0..=2.0).contains(&strip.gain) =>
            {
                return Err(CommandError {
                    field: Some("console.strip"),
                    command: EngineCommand::SetChannelStrip { sid, strip },
                });
            }
            cmd => cmd,
        };
        let queue = if matches!(
            cmd,
            EngineCommand::PreparedInput { .. }
                | EngineCommand::SetLayout(_)
                | EngineCommand::SetSlotPatch { .. }
                | EngineCommand::SetBindings(_)
        ) {
            &mut self.resources
        } else {
            &mut self.events
        };
        self.sequence = self.sequence.wrapping_add(1);
        queue
            .push((
                self.sequence,
                self.shared.epoch.load(Ordering::Acquire),
                cmd,
            ))
            .map_err(|rtrb::PushError::Full((sequence, _, cmd))| {
                self.shared.command_drops.fetch_add(1, Ordering::Relaxed);
                if let EngineCommand::PreparedInput { input, .. } | EngineCommand::SetUnlimited { input, .. } = &cmd {
                    self.shared.failed_inputs.fetch_or(1 << input, Ordering::Release);
                }
                if matches!(cmd, EngineCommand::Event(sidv_fw::midi::Event::NoteOff { .. } | sidv_fw::midi::Event::Reset)
                    | EngineCommand::Event(sidv_fw::midi::Event::Control { source: sidv_fw::midi::Source::Cc(64 | 120 | 121 | 123), .. })) {
                    self.shared.panic_sequence.store(sequence, Ordering::Release);
                }
                CommandError { field: None, command: cmd }
            })
    }
    /// Input lifecycle commands need an off-audio reopen if queue admission fails.
    pub fn take_failed_inputs(&self) -> u8 {
        self.shared.failed_inputs.swap(0, Ordering::AcqRel) as u8
    }
    /// Latest admitted request, distinct from the running config in Snapshot.
    pub fn requested_config(&self, chip: usize) -> Option<ChipConfig> {
        self.shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .configs
            .get(chip)
            .copied()
            .flatten()
    }
    pub fn progress(&self, chip: usize) -> ConfigurationProgress {
        self.shared.progress(chip)
    }
    /// Whether admitted configuration/bank handovers are still outstanding.
    pub fn has_pending_preparations(&self) -> bool {
        self.resources.slots() != RESOURCE_COMMAND_CAPACITY
            || (0..MAX_RACK).any(|c| {
                self.shared.status[c].load(Ordering::Acquire) != 5
                    && (self.shared.supply_requested[c].load(Ordering::Acquire)
                        || self.shared.latest[c].load(Ordering::Acquire)
                        != self.shared.applied[c].load(Ordering::Acquire)
                        || self.shared.supply_latest[c].load(Ordering::Acquire)
                            != self.shared.supply_applied[c].load(Ordering::Acquire))
            })
    }
    pub fn statistics(&self) -> PreparationStatistics {
        PreparationStatistics {
            built: self.shared.built.load(Ordering::Acquire),
            coalesced: self.shared.coalesced.load(Ordering::Acquire),
            stale: self.shared.stale.load(Ordering::Acquire),
            retired: self.shared.retired_count.load(Ordering::Acquire),
            reclaimed: self.shared.reclaimed.load(Ordering::Acquire),
        }
    }
}

pub(crate) struct Preparation {
    pub shared: Arc<Shared>,
    pub ready: rtrb::Consumer<Ready>,
    pub retired: rtrb::Producer<Retired>,
    pub pending: Option<Ready>,
    pub resources: rtrb::Consumer<QueuedCommand>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Preparation {
    pub fn new(
        rate: u32,
        events: rtrb::Producer<QueuedCommand>,
        reclaim_capacity: usize,
    ) -> (Self, Controller) {
        let shared = Arc::new(Shared {
            pending: Mutex::new(Requests {
                jobs: std::array::from_fn(|_| None),
                configs: [None; MAX_RACK],
                bases: [None; MAX_RACK],
                supplies: std::array::from_fn(|_| None),
            }),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
            next: AtomicU64::new(0),
            latest: std::array::from_fn(|_| AtomicU64::new(0)),
            applied: std::array::from_fn(|_| AtomicU64::new(0)),
            rejected: std::array::from_fn(|_| AtomicU64::new(0)),
            status: std::array::from_fn(|_| AtomicU32::new(0)),
            wants_supply: std::array::from_fn(|_| AtomicBool::new(false)),
            supply_requested: std::array::from_fn(|_| AtomicBool::new(false)),
            panic_sequence: AtomicU64::new(0),
            command_drops: AtomicU64::new(0),
            failed_inputs: AtomicU32::new(0),
            supply_latest: std::array::from_fn(|_| AtomicU64::new(0)),
            supply_applied: std::array::from_fn(|_| AtomicU64::new(0)),
            clock: AtomicU32::new(sidv_core::clock::PAL),
            rate,
            built: AtomicU64::new(0),
            coalesced: AtomicU64::new(0),
            stale: AtomicU64::new(0),
            retired_count: AtomicU64::new(0),
            reclaimed: AtomicU64::new(0),
        });
        let (mut send, ready) = rtrb::RingBuffer::new(READY_CAPACITY);
        let (resource_tx, resources) = rtrb::RingBuffer::new(RESOURCE_COMMAND_CAPACITY);
        let (retired, mut reclaim) = rtrb::RingBuffer::<Retired>::new(reclaim_capacity.max(1));
        let state = shared.clone();
        let worker = std::thread::Builder::new()
            .name("sid-configuration".into())
            .spawn(move || {
                let mut complete: Option<Ready> = None;
                let mut cursor = 0;
                while !state.stop.load(Ordering::Acquire) {
                    while let Ok(resource) = reclaim.pop() {
                        resource.reclaim();
                        state.reclaimed.fetch_add(1, Ordering::Release);
                    }
                    if let Some(result) = complete.take() {
                        if state.current(&result) {
                            match send.push(result) {
                                Ok(()) => {}
                                Err(rtrb::PushError::Full(result)) => complete = Some(result),
                            }
                        } else {
                            state.stale.fetch_add(1, Ordering::Relaxed);
                        } // stale resources die here, on the worker.
                    }
                    if complete.is_some() {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    let job = {
                        let mut pending = state.pending.lock().unwrap_or_else(|e| e.into_inner());
                        let found = (0..MAX_RACK)
                            .map(|offset| (cursor + offset) % MAX_RACK)
                            .find(|&c| pending.jobs[c].is_some() || pending.supplies[c].is_some()
                                || state.supply_requested[c].load(Ordering::Acquire));
                        if let Some(c) = found {
                            cursor = (c + 1) % MAX_RACK;
                            if pending.jobs[c].is_some() {
                                state.supply_requested[c].store(false, Ordering::Release);
                                pending.jobs[c].take()
                            } else if pending.supplies[c].is_some() {
                                complete = Some(Ready {
                                    chip: c,
                                    generation: state.supply_latest[c].load(Ordering::Acquire),
                                    epoch: state.epoch.load(Ordering::Acquire),
                                    payload: Retired::Supply(pending.supplies[c].take()),
                                });
                                None
                            } else {
                                state.supply_requested[c].store(false, Ordering::Release);
                                pending.configs[c].or(pending.bases[c]).and_then(|cfg| {
                                    if cfg.circuit.opamp_mode == sidv_core::OpAmpMode::Fantasy {
                                        return None;
                                    }
                                    let checked = match CheckedConfig::new(cfg).and_then(|checked| {
                                        VddSteps::validate_live(&cfg)?;
                                        Ok(checked)
                                    }) {
                                        Ok(checked) => checked,
                                        Err(_) => {
                                            state.rejected[c].fetch_add(1, Ordering::Relaxed);
                                            state.status[c].store(4, Ordering::Release);
                                            return None;
                                        }
                                    };
                                    let generation = state.next.fetch_add(1, Ordering::Relaxed) + 1;
                                    state.supply_latest[c].store(generation, Ordering::Release);
                                    Some(Job { chip: c, generation, epoch: state.epoch.load(Ordering::Acquire), checked, supply_only: true })
                                })
                            }
                        } else {
                            let _ = state.wake.wait_timeout(pending, Duration::from_millis(2));
                            None
                        }
                    };
                    if let Some(job) = job {
                        if job.supply_only {
                            let steps = VddSteps::prepare_live(job.checked.config());
                            state.built.fetch_add(1, Ordering::Release);
                            complete = Some(Ready { chip: job.chip, generation: job.generation,
                                epoch: job.epoch, payload: Retired::Supply(Some(steps)) });
                            continue;
                        }
                        let mut prepared = PreparedConfig::build(job.checked, job.generation);
                        state.built.fetch_add(1, Ordering::Release);
                        if state.wants_supply[job.chip].load(Ordering::Acquire)
                            && job.checked.config().filter_model == sidv_core::FilterModel::Ekv
                            && job.checked.config().circuit.opamp_mode != sidv_core::OpAmpMode::Fantasy
                        {
                            prepared =
                                prepared.with_supply(VddSteps::prepare_live(job.checked.config()));
                        }
                        let result = Ready {
                            chip: job.chip,
                            generation: job.generation,
                            epoch: job.epoch,
                            payload: Retired::Configuration(Box::new(prepared)),
                        };
                        if state.current(&result) {
                            state.status[result.chip].store(2, Ordering::Release);
                            complete = Some(result);
                        } else {
                            state.stale.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                while let Ok(resource) = reclaim.pop() {
                    resource.reclaim();
                }
                let mut pending = state.pending.lock().unwrap_or_else(|e| e.into_inner());
                for c in 0..MAX_RACK {
                    pending.jobs[c] = None;
                    pending.supplies[c] = None;
                }
            })
            .expect("configuration worker");
        (
            Self {
                shared: shared.clone(),
                ready,
                retired,
                pending: None,
                resources,
                worker: Some(worker),
            },
            Controller {
                events,
                resources: resource_tx,
                sequence: 0,
                shared,
            },
        )
    }
    pub fn restart(&mut self, clock: u32) {
        let mut requests = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.shared.epoch.fetch_add(1, Ordering::AcqRel);
        self.shared.clock.store(clock, Ordering::Release);
        for c in 0..MAX_RACK {
            requests.jobs[c] = None;
            requests.supplies[c] = None;
            requests.configs[c] = None;
            requests.bases[c] = None;
            self.shared.latest[c].store(0, Ordering::Release);
            self.shared.applied[c].store(0, Ordering::Release);
            self.shared.status[c].store(0, Ordering::Release);
            self.shared.wants_supply[c].store(false, Ordering::Release);
            self.shared.supply_requested[c].store(false, Ordering::Release);
            self.shared.supply_latest[c].store(0, Ordering::Release);
            self.shared.supply_applied[c].store(0, Ordering::Release);
        }
    }

    pub fn seed_configs(&self, configs: impl Iterator<Item = ChipConfig>) {
        let mut pending = self.shared.pending.lock().unwrap_or_else(|e| e.into_inner());
        for (c, cfg) in configs.enumerate().take(MAX_RACK) { pending.bases[c] = Some(cfg); }
    }
}
impl Drop for Preparation {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.wake.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
impl Shared {
    /// Callback-safe signal; construction happens on the existing worker.
    pub fn request_supply(&self, chip: usize) {
        if !self.wants_supply[chip].swap(true, Ordering::AcqRel) {
            self.supply_requested[chip].store(true, Ordering::Release);
        }
    }
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }
    pub fn current(&self, ready: &Ready) -> bool {
        self.epoch.load(Ordering::Acquire) == ready.epoch
            && (if matches!(ready.payload, Retired::Supply(_)) {
                self.supply_latest[ready.chip].load(Ordering::Acquire)
            } else {
                self.latest[ready.chip].load(Ordering::Acquire)
            }) == ready.generation
    }
    pub fn applied(&self, ready: &Ready) {
        if matches!(ready.payload, Retired::Supply(_)) {
            self.supply_applied[ready.chip].store(ready.generation, Ordering::Release);
            return;
        }
        self.applied[ready.chip].store(ready.generation, Ordering::Release);
        if self.current(ready) {
            self.status[ready.chip].store(0, Ordering::Release);
        }
    }
    pub fn blocked(&self, ready: &Ready) {
        if self.current(ready) {
            self.status[ready.chip].store(3, Ordering::Release);
        }
    }
    pub fn retired(&self) {
        self.retired_count.fetch_add(1, Ordering::Release);
    }
    pub fn stale(&self) {
        self.stale.fetch_add(1, Ordering::Relaxed);
    }
    pub fn unavailable(&self, ready: &Ready) {
        self.status[ready.chip].store(5, Ordering::Release);
    }
    pub fn progress(&self, chip: usize) -> ConfigurationProgress {
        if chip >= MAX_RACK {
            return ConfigurationProgress::default();
        }
        ConfigurationProgress {
            requested: self.latest[chip].load(Ordering::Acquire),
            applied: self.applied[chip].load(Ordering::Acquire),
            rejected: self.rejected[chip].load(Ordering::Acquire),
            status: match self.status[chip].load(Ordering::Acquire) {
                1 => ConfigurationStatus::Preparing,
                2 => ConfigurationStatus::Ready,
                3 => ConfigurationStatus::ReclaimBlocked,
                4 => ConfigurationStatus::Rejected,
                5 => ConfigurationStatus::Unavailable,
                _ => ConfigurationStatus::Applied,
            },
        }
    }
}
