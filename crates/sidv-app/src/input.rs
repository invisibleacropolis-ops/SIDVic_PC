//! Validate host commands before queue admission or resource construction.
use crate::engine::{EngineCommand, MAX_RACK};
use sidv_fw::os::rack::{ClockSource, MAX_INPUTS, MAX_PATCHES};
use sidv_fw::validation::{self as v, InputError, require};
/// Read at most limit+1 bytes, even if a host file grows after opening.
pub fn read_file(path: &std::path::Path, limit: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err(format!("{}: file.bytes exceeds {limit}", path.display()));
    }
    Ok(bytes)
}
pub fn command(c: &EngineCommand) -> Result<(), InputError> {
    let chip = |n: u8| require(usize::from(n) < MAX_RACK, "command.chip");
    let slot = |n: u8| require(usize::from(n) < MAX_PATCHES, "command.slot");
    let input = |n: u8| require(usize::from(n) < MAX_INPUTS, "command.input");
    match c {
        EngineCommand::Configure { sid, .. } | EngineCommand::SetClock { sid, .. } => chip(*sid)?,
        EngineCommand::PrepareSupply { chip: n, .. }
        | EngineCommand::VddSteps { chip: n, .. }
        | EngineCommand::ChipKnobs { chip: n, .. } => chip(*n)?,
        EngineCommand::AttachInput { input: n, .. }
        | EngineCommand::PreparedInput { input: n, .. }
        | EngineCommand::DetachInput { input: n }
        | EngineCommand::SetUnlimited { input: n, .. } => input(*n)?,
        _ => {}
    }
    match c {
        EngineCommand::SetClock { bend, .. } => require(
            bend.is_finite() && (1.0 / 128.0..=8.0).contains(bend),
            "clock_bend",
        )?,
        EngineCommand::SetSlotPatch { slot: n, patch } => {
            slot(*n)?;
            v::patch(patch)?;
        }
        EngineCommand::SetLayout(l) => v::layout(l)?,
        EngineCommand::SetBindings(b) => v::bindings(b)?,
        EngineCommand::SetParam {
            slot: n,
            param,
            value,
        } => {
            slot(*n)?;
            let info = sidv_fw::param::info(*param).ok_or(InputError {
                field: "command.parameter",
            })?;
            require(
                (info.min..=info.max).contains(value),
                "command.parameter.value",
            )?;
        }
        EngineCommand::Learn { slot: n, param } => {
            slot(*n)?;
            require(
                param.is_none_or(|p| sidv_fw::param::info(p).is_some()),
                "learn.parameter",
            )?;
        }
        EngineCommand::Event(e) => require(v::event(*e), "midi.event")?,
        EngineCommand::ClockSource(ClockSource::Internal(bpm)) => v::tempo(*bpm)?,
        EngineCommand::ClockSource(ClockSource::Input(n)) => input(*n)?,
        EngineCommand::Cartridge { crystal_hz, .. } => v::crystal(*crystal_hz)?,
        EngineCommand::Control(sidv_control::command::Command::WriteReg { sid, reg, .. }) => {
            chip(*sid)?;
            require(*reg <= 0x18, "sid.register")?;
        }
        EngineCommand::ChipKnobs { knobs, .. } => {
            for id in 288..295 {
                let id = sidv_fw::param::ParamId(id);
                let info = sidv_fw::param::info(id).unwrap();
                require(
                    (info.min..=info.max).contains(&sidv_fw::param::chip_get(knobs, id)),
                    "chip.knobs",
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}
