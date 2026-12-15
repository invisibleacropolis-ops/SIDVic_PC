//! The conversions the SidStation manual does not give, in one place. Each is an
//! **estimate** (marked so), chosen to be musical and to respect what the manual does
//! say; replace with measurements of a real SidStation if one becomes available.
//! Everything the manual does state is exact in the engine instead (rates as counts
//! of updates, HCut, detune range, PWM start 1..64 = sharpest..square, note numbers).

/// LFO cycle length in updates for speed 0-127. Manual: "a divisor from the system
/// sync speed; a higher value means slower". Estimate: 2 x (speed + 1) updates per
/// cycle (speed 0 at 100 Hz = 50 Hz, 9 = 5 Hz, 127 = 0.39 Hz).
pub fn lfo_cycle_updates(speed: f32) -> f32 {
    2.0 * (speed + 1.0)
}

/// Filter envelope stage time in updates for 0-127 ("a low value gets the envelope
/// up quicker"). Estimate: 1 + v^2 / 32 updates (127 at 100 Hz = 5 s).
pub fn filter_env_updates(v: u8) -> f32 {
    let v = f32::from(v);
    1.0 + v * v / 32.0
}

/// Portamento glide time in updates for 0-127 (the same time between any two notes,
/// as on the TB-303). Estimate: as many updates as the value (127 at 100 Hz = 1.27 s).
pub fn portamento_updates(v: u8) -> f32 {
    f32::from(v)
}

/// Vibrato swing in semitones at full LFO for depth 0-127. Estimate: an octave at
/// 127 ("crazy video game sounds can easily be done").
pub fn vibrato_semitones(depth: f32) -> f32 {
    depth / 127.0 * 12.0
}

/// Pulse width (12-bit) for start 0-127: manual "from the most sharp pulse (1) to
/// square (64)" -> start x 32 (64 = 2048 = 50%).
pub fn pwm_start(start: u8) -> f32 {
    f32::from(start) * 32.0
}

/// Pulse width change per update for add 0-127. Estimate: x 4 (add 3 at 100 Hz sweeps
/// the full width in ~3.4 s: "let the note play a while").
pub fn pwm_add(add: u8) -> f32 {
    f32::from(add) * 4.0
}

/// Pulse width swing (12-bit) at full LFO for depth 0-127. Estimate: x 16 (127 =
/// +-2032, nearly the whole width).
pub fn pwm_lfo(depth: f32) -> f32 {
    depth * 16.0
}

/// Fade-in time in updates for 1-127. Estimate: x 4 (127 at 100 Hz = 5 s).
pub fn fade_in_updates(v: u8) -> f32 {
    f32::from(v) * 4.0
}

/// Pitch bend wheel and mod wheel are 0..1 (bend -1..1); filter cutoff is in the
/// SidStation's 0-127 units, mapped onto the SID's 11-bit register.
pub fn cutoff_register(cutoff: f32) -> u16 {
    (cutoff.clamp(0.0, 127.0) * (2047.0 / 127.0)) as u16
}
