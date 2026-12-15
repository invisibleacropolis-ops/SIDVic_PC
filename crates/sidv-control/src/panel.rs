//! A control surface's view of the rack: one register shadow per SID, turning
//! parameter changes into the register-write commands that realise them.

use alloc::vec::Vec;

use crate::command::Command;
use crate::param::{Registers, SidParam};

/// Register shadows for every SID in the rack.
#[derive(Clone, Debug)]
pub struct Panel {
    sids: Vec<Registers>,
}

impl Panel {
    /// A panel for `sids` chips, all registers 0 (the state after reset).
    pub fn new(sids: usize) -> Self {
        Self { sids: alloc::vec![Registers::default(); sids] }
    }

    pub fn sid_count(&self) -> usize {
        self.sids.len()
    }

    /// Grow or shrink to `sids` chips, keeping the state of the chips that remain.
    pub fn resize(&mut self, sids: usize) {
        self.sids.resize(sids, Registers::default());
    }

    /// Current value of `p` on chip `sid` (0 for a chip outside the rack).
    pub fn get(&self, sid: usize, p: SidParam) -> u32 {
        self.sids.get(sid).map_or(0, |r| r.get(p))
    }

    /// Shadow registers of chip `sid`.
    pub fn registers(&self, sid: usize) -> Option<&Registers> {
        self.sids.get(sid)
    }

    /// Set `p` on chip `sid` and emit the register writes, in order. A chip outside
    /// the rack is ignored.
    pub fn set(&mut self, sid: usize, p: SidParam, value: u32, mut emit: impl FnMut(Command)) {
        let Some(regs) = self.sids.get_mut(sid) else { return };
        for &(reg, value) in regs.set(p, value).as_slice() {
            emit(Command::WriteReg { sid: sid as u8, reg, value });
        }
    }

    /// Emit writes for all 25 registers of chip `sid` (e.g. after a chip is rebuilt).
    pub fn resend(&self, sid: usize, mut emit: impl FnMut(Command)) {
        let Some(regs) = self.sids.get(sid) else { return };
        for (reg, &value) in regs.raw().iter().enumerate() {
            emit(Command::WriteReg { sid: sid as u8, reg: reg as u8, value });
        }
    }
}
