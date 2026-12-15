//! Shared admission rules for files, host commands and decoded MIDI events.
use crate::midi::{Event, Source};
use crate::os::patch::Patch;
use crate::os::rack::{Binding, INTERNAL, Layout, MAX_BINDINGS, MAX_INPUTS, MAX_PATCHES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputError {
    pub field: &'static str,
}
impl core::fmt::Display for InputError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "invalid input field: {}", self.field)
    }
}
impl core::error::Error for InputError {}
pub fn require(ok: bool, field: &'static str) -> Result<(), InputError> {
    if ok {
        Ok(())
    } else {
        Err(InputError { field })
    }
}
pub fn source(s: Source) -> bool {
    match s {
        Source::Cc(n) | Source::PolyPressure(n) => n < 128,
        Source::Nrpn(n) | Source::Rpn(n) | Source::NrpnStep(n) => n < 16384,
        _ => true,
    }
}
pub fn event(e: Event) -> bool {
    match e {
        Event::NoteOn { ch, note, vel } => ch < 16 && note < 128 && vel < 128,
        Event::NoteOff { ch, note } => ch < 16 && note < 128,
        Event::Control { ch, source: s, .. } => ch < 16 && source(s),
        Event::ProgramChange { ch, program } => ch < 16 && program < 128,
        Event::SongPosition(n) => n < 16384,
        _ => true,
    }
}
pub fn patch(p: &Patch) -> Result<(), InputError> {
    for m in &p.matrix {
        require(
            m.source.is_none_or(|s| s.valid()) && m.via.is_none_or(|s| s.valid()),
            "patch.matrix.source",
        )?;
        require(
            m.dest.is_none_or(|d| crate::param::info(d).is_some()),
            "patch.matrix.destination",
        )?;
    }
    let mut normalized = *p;
    normalized.clamp();
    require(normalized == *p, "patch.parameter")
}
pub fn layout(l: &Layout) -> Result<(), InputError> {
    let mut used = 0;
    for s in l.slots {
        require(s.channel <= 16, "layout.channel")?;
        if s.enabled {
            require(used & s.chips == 0, "layout.chip_ownership")?;
            used |= s.chips;
        }
    }
    Ok(())
}
pub fn bindings(b: &[Binding]) -> Result<(), InputError> {
    require(b.len() <= MAX_BINDINGS, "bindings.count")?;
    for b in b {
        require(
            usize::from(b.input) < MAX_INPUTS || b.input == INTERNAL,
            "binding.input",
        )?;
        require(b.channel < 16, "binding.channel")?;
        require(usize::from(b.slot) < MAX_PATCHES, "binding.slot")?;
        require(source(b.source), "binding.source")?;
        require(crate::param::info(b.param).is_some(), "binding.parameter")?;
    }
    Ok(())
}
pub fn tempo(bpm: f32) -> Result<(), InputError> {
    require(
        bpm.is_finite() && (20.0..=999.0).contains(&bpm),
        "clock.tempo",
    )
}
pub fn crystal(hz: f64) -> Result<(), InputError> {
    require(
        hz.is_finite() && (1_000.0..=128_000_000.0).contains(&hz),
        "cartridge.crystal_hz",
    )
}
