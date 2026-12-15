//! Tempo sync: the beat the clock hands the engines.

/// Where the music is: `position` in beats since Start (frozen while stopped),
/// `tempo` in beats per second (held when the clock goes away).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beat {
    pub position: f64,
    pub tempo: f32,
    pub running: bool,
}

impl Default for Beat {
    fn default() -> Self {
        Self { position: 0.0, tempo: 2.0, running: false }
    }
}

/// How an LFO or table follows the beat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SyncMode {
    /// Its own rate (the speed knob).
    #[default]
    Off,
    /// The tempo, whether or not the transport runs.
    Free,
    /// The song position: locked to the transport, frozen while stopped.
    Transport,
}

impl SyncMode {
    pub const ALL: [SyncMode; 3] = [SyncMode::Off, SyncMode::Free, SyncMode::Transport];
}

/// A note value: an index into `DIVISIONS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Division(pub u8);

impl Division {
    pub const QUARTER: Division = Division(7);
    pub const SIXTEENTH: Division = Division(13);

    pub fn beats(self) -> f64 {
        DIVISIONS[usize::from(self.0).min(DIVISIONS.len() - 1)].1
    }

    pub fn name(self) -> &'static str {
        DIVISIONS[usize::from(self.0).min(DIVISIONS.len() - 1)].0
    }
}

/// Note values, longest first, with their length in beats (quarter notes).
pub const DIVISIONS: [(&str, f64); 19] = [
    ("8 bars", 32.0),
    ("4 bars", 16.0),
    ("2 bars", 8.0),
    ("1 bar", 4.0),
    ("1/2", 2.0),
    ("1/2T", 4.0 / 3.0),
    ("1/4.", 1.5),
    ("1/4", 1.0),
    ("1/4T", 2.0 / 3.0),
    ("1/8.", 0.75),
    ("1/8", 0.5),
    ("1/8T", 1.0 / 3.0),
    ("1/16.", 0.375),
    ("1/16", 0.25),
    ("1/16T", 1.0 / 6.0),
    ("1/32", 0.125),
    ("1/32T", 1.0 / 12.0),
    ("1/64", 0.0625),
    ("1/128", 0.03125),
];

/// The division names (for choices).
pub const DIVISION_NAMES: [&str; 19] = {
    let mut n = [""; 19];
    let mut i = 0;
    while i < 19 {
        n[i] = DIVISIONS[i].0;
        i += 1;
    }
    n
};
