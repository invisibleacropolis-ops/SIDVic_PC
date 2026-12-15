//! Finite native-controller lanes; the cycle-stepped 6510 uses its own bus.

/// Fixed FIFO capacity of each independent lane.
pub const LANE_CAPACITY: usize = 64;
pub(crate) const ONE: u128 = 1 << 32;

/// Master bus time with 32 fractional bits (not a host timestamp).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct BusTime {
    /// Completed master cycles.
    pub cycle: u64,
    /// Fraction of the next master cycle, in units of 2^-32.
    pub fraction: u32,
}
impl BusTime {
    pub(crate) fn fixed(self) -> u128 { (u128::from(self.cycle) << 32) | u128::from(self.fraction) }
    pub(crate) fn from_fixed(time: u128) -> Self { Self { cycle: (time >> 32) as u64, fraction: time as u32 } }
}

/// One ordered, accepted native write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneWrite {
    /// Master-cycle request boundary.
    pub requested_cycle: u64,
    /// Monotonic lane-local request number, including rejected requests.
    pub sequence: u64,
    /// Mirrored SID address, 0..31.
    pub reg: u8,
    /// Data held by the bridge.
    pub value: u8,
}

/// Actual register latch event, recorded only when machine write logging is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneCommit {
    /// Independent SID lane index.
    pub sid: u8,
    /// Original accepted request.
    pub write: LaneWrite,
    /// Falling SID edge on the authoritative master timeline.
    pub at: BusTime,
    /// Actual SID cycles completed before latching the new data.
    pub chip_cycle: u64,
}

/// Copyable lane telemetry; fixed storage, no history allocation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneStatus {
    /// Attempted native requests.
    pub requested: u64,
    /// Requests admitted to the FIFO.
    pub accepted: u64,
    /// Requests physically committed by the bridge.
    pub committed: u64,
    /// Explicitly rejected requests; accepted writes are never overwritten.
    pub rejected: u64,
    /// Firmware control ticks waiting for a full-batch credit reservation.
    pub backpressure: u64,
    /// Accepted writes not yet committed.
    pub pending: usize,
    /// Largest observed queue occupancy.
    pub high_water: usize,
    /// Latest attempted request (may have been rejected).
    pub last_request: Option<LaneWrite>,
    /// Latest actual commit.
    pub last_commit: Option<LaneCommit>,
    /// Latest requested register values; only native writes represented here.
    pub requested_regs: [u8; 32],
    /// Native register latch shadow; physical probes remain authoritative.
    pub committed_regs: [u8; 32],
}

/// Backpressure retains the rejected request for an explicit caller decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneFull(
    /// Original unadmitted request, including its lane-local sequence.
    pub LaneWrite,
);

pub(crate) struct SidLane {
    queue: [LaneWrite; LANE_CAPACITY],
    head: usize,
    pub status: LaneStatus,
    last_at: u128,
}
impl Default for SidLane {
    fn default() -> Self {
        Self { queue: [LaneWrite::default(); LANE_CAPACITY], head: 0, status: LaneStatus::default(), last_at: 0 }
    }
}
impl SidLane {
    pub fn push(&mut self, cycle: u64, reg: u8, value: u8) -> Result<LaneWrite, LaneFull> {
        self.status.requested += 1;
        let write = LaneWrite { requested_cycle: cycle, sequence: self.status.requested, reg: reg & 31, value };
        self.status.last_request = Some(write);
        self.status.requested_regs[usize::from(write.reg)] = value;
        if self.status.pending == LANE_CAPACITY {
            self.status.rejected += 1;
            return Err(LaneFull(write));
        }
        self.queue[(self.head + self.status.pending) % LANE_CAPACITY] = write;
        self.status.pending += 1;
        self.status.accepted += 1;
        self.status.high_water = self.status.high_water.max(self.status.pending);
        Ok(write)
    }
    pub fn eligible(&self) -> Option<u128> {
        let write = self.front()?;
        // Half a controller cycle of hold, then half a cycle of setup.
        // The SID edge may stretch the setup interval further.
        Some((u128::from(write.requested_cycle) << 32).max(self.last_at) + ONE)
    }
    pub fn front(&self) -> Option<LaneWrite> {
        (self.status.pending != 0).then(|| self.queue[self.head])
    }
    pub fn commit(&mut self, sid: u8, at: BusTime, chip_cycle: u64) -> LaneCommit {
        let write = self.front().expect("nonempty lane");
        self.head = (self.head + 1) % LANE_CAPACITY;
        self.status.pending -= 1;
        self.status.committed += 1;
        self.status.committed_regs[usize::from(write.reg)] = write.value;
        let commit = LaneCommit { sid, write, at, chip_cycle };
        self.status.last_commit = Some(commit);
        self.last_at = at.fixed();
        commit
    }
}
