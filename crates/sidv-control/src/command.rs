//! Commands sent from a control surface (UI, MIDI, VST host, hardware panel) to the
//! audio engine. Small and `Copy` so they fit a lock-free ring buffer.

/// One realtime command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Write `value` to register `reg` ($00-$18) of SID `sid` (0-based rack slot).
    WriteReg { sid: u8, reg: u8, value: u8 },
}
