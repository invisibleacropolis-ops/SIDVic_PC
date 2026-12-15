//! Modulation: the sources, and routes from a source to any parameter (a destination
//! from the registry, chip knobs included). The mod envelopes' and the LFOs' own
//! destinations are routes; the Mod Matrix's 64 slots per patch are more routes with
//! a Via and a Bias. To add a source: a variant here (in `ALL`, with a new code that
//! is never reused, a category and its polarity), and its value in `Engine::source`.

use super::patch::Patch;
use crate::param::ParamId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModSource {
    Lfo(u8),
    Env(u8),
    FilterEnv,
    Velocity,
    ModWheel,
    PitchBend,
    Aftertouch,
    Ctrl(u8),
    /// The chip's latest note (0..1 over 0-127).
    Note,
    /// A new random value at each note-on.
    Random,
    /// Voice 3's oscillator and envelope read back from the chip ($D41B / $D41C).
    Osc3,
    Env3,
}

/// Where a source is listed (and the colour it is drawn in).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceCategory {
    Lfo,
    Envelope,
    Performance,
    Controller,
    Random,
    Chip,
}

impl ModSource {
    /// Indexed sources must refer to an existing one of the four generators.
    /// File codes and display names do not establish route validity by masking.
    pub const fn valid(self) -> bool {
        match self {
            Self::Lfo(n) | Self::Env(n) | Self::Ctrl(n) => n < 4,
            _ => true,
        }
    }

    /// Position used by Matrix sources and Via (fixed routes use the raw value).
    pub fn position(self, value: f32) -> f32 {
        (if self.bipolar() {
            (value + 1.0) / 2.0
        } else {
            value
        })
        .clamp(0.0, 1.0)
    }

    pub const ALL: [ModSource; 21] = [
        Self::Lfo(0),
        Self::Lfo(1),
        Self::Lfo(2),
        Self::Lfo(3),
        Self::Env(0),
        Self::Env(1),
        Self::Env(2),
        Self::Env(3),
        Self::FilterEnv,
        Self::Velocity,
        Self::ModWheel,
        Self::PitchBend,
        Self::Aftertouch,
        Self::Ctrl(0),
        Self::Ctrl(1),
        Self::Ctrl(2),
        Self::Ctrl(3),
        Self::Note,
        Self::Random,
        Self::Osc3,
        Self::Env3,
    ];

    /// The source's number in files: fixed forever once used.
    pub const fn code(self) -> u8 {
        match self {
            Self::Lfo(n) => n & 3,
            Self::Env(n) => 4 + (n & 3),
            Self::FilterEnv => 8,
            Self::Velocity => 9,
            Self::ModWheel => 10,
            Self::PitchBend => 11,
            Self::Aftertouch => 12,
            Self::Ctrl(n) => 13 + (n & 3),
            Self::Note => 17,
            Self::Random => 18,
            Self::Osc3 => 19,
            Self::Env3 => 20,
        }
    }

    pub fn from_code(c: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.code() == c)
    }

    /// Bipolar sources swing -1..1 (their position is `(s + 1) / 2`); the rest 0..1.
    pub const fn bipolar(self) -> bool {
        matches!(self, Self::Lfo(_) | Self::PitchBend)
    }

    pub const fn category(self) -> SourceCategory {
        match self {
            Self::Lfo(_) => SourceCategory::Lfo,
            Self::Env(_) | Self::FilterEnv => SourceCategory::Envelope,
            Self::Velocity | Self::Note | Self::ModWheel | Self::PitchBend | Self::Aftertouch => {
                SourceCategory::Performance
            }
            Self::Ctrl(_) => SourceCategory::Controller,
            Self::Random => SourceCategory::Random,
            Self::Osc3 | Self::Env3 => SourceCategory::Chip,
        }
    }

    pub const fn name(self) -> &'static str {
        const LFO: [&str; 4] = ["LFO 1", "LFO 2", "LFO 3", "LFO 4"];
        const ENV: [&str; 4] = ["Env 1", "Env 2", "Env 3", "Env 4"];
        const CTRL: [&str; 4] = ["Ctrl 1", "Ctrl 2", "Ctrl 3", "Ctrl 4"];
        match self {
            Self::Lfo(n) => LFO[n as usize & 3],
            Self::Env(n) => ENV[n as usize & 3],
            Self::FilterEnv => "Filter env",
            Self::Velocity => "Velocity",
            Self::ModWheel => "Mod wheel",
            Self::PitchBend => "Pitch bend",
            Self::Aftertouch => "Aftertouch",
            Self::Ctrl(n) => CTRL[n as usize & 3],
            Self::Note => "Note",
            Self::Random => "Random",
            Self::Osc3 => "OSC3",
            Self::Env3 => "ENV3",
        }
    }
}

/// Stable enumeration order: Env 1-4, LFO 1-4, then Matrix slots 1-64.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteOrigin {
    Env(u8),
    Lfo(u8),
    Matrix(u8),
}

/// A valid, enabled assignment. Assignment does not depend on a live source,
/// Via value or amount, so relative MIDI and resource preparation cannot lose a
/// destination just because its signal is currently zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssignedRoute {
    pub origin: RouteOrigin,
    pub source: ModSource,
    pub dest: ParamId,
    pub via: Option<ModSource>,
    pub amount: i8,
    pub bias: i8,
}

impl AssignedRoute {
    /// Instantaneous offset as a fraction of the destination span. This is a
    /// separate question from assignment. Matrix callers apply the first-pass
    /// effective amount/bias before evaluating the second pass; zero base amount
    /// must never be used to discard an assignment.
    pub fn offset(&self, source: impl Fn(ModSource) -> f32) -> f32 {
        let value = source(self.source);
        if matches!(self.origin, RouteOrigin::Matrix(_)) {
            matrix_offset(
                self.source.position(value),
                self.via.map_or(1.0, |s| s.position(source(s))),
                self.amount,
                self.bias,
            )
        } else {
            value * f32::from(self.amount) / 127.0
        }
    }
}

/// All enabled, complete assignments, with registry-valid destinations and valid
/// source/Via indices. Allocation-free, lazy, and independent of current signals.
pub fn assigned_routes(p: &Patch) -> impl Iterator<Item = AssignedRoute> + Clone + '_ {
    (0..8 + MATRIX_SLOTS).filter_map(move |index| {
        let route = if index < 4 {
            let e = p.env[index];
            AssignedRoute {
                origin: RouteOrigin::Env(index as u8),
                source: ModSource::Env(index as u8),
                dest: e.dest?,
                via: None,
                amount: e.depth.min(127) as i8 * if e.invert { -1 } else { 1 },
                bias: 0,
            }
        } else if index < 8 {
            let k = index - 4;
            let l = p.lfo[k];
            AssignedRoute {
                origin: RouteOrigin::Lfo(k as u8),
                source: ModSource::Lfo(k as u8),
                dest: l.dest?,
                via: None,
                amount: l.amount,
                bias: 0,
            }
        } else {
            let k = index - 8;
            let m = p.matrix[k];
            if !m.active() {
                return None;
            }
            AssignedRoute {
                origin: RouteOrigin::Matrix(k as u8),
                source: m.source?,
                dest: m.dest?,
                via: m.via,
                amount: m.amount,
                bias: m.bias,
            }
        };
        crate::param::info(route.dest).map(|_| route)
    })
}

/// Relative-control reservation and conservative resource reachability. Never
/// replace this with an instantaneous nonzero-offset check.
pub fn destination_assigned(p: &Patch, dest: ParamId) -> bool {
    assigned_routes(p).any(|r| r.dest == dest)
}

/// Mod Matrix slots per patch (a fixed pool: the firmware does not allocate).
pub const MATRIX_SLOTS: usize = 64;

/// One Mod Matrix slot: `source` moves `dest` by `amount`, scaled by `via`, the range
/// placed by `bias` (see `matrix_offset`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatrixSlot {
    pub on: bool,
    pub source: Option<ModSource>,
    pub via: Option<ModSource>,
    /// -127..127: the range's width; negative inverts.
    pub amount: i8,
    /// -64..64: 0 centred on the base, 64 only above it, -64 only below.
    pub bias: i8,
    pub dest: Option<ParamId>,
}

impl MatrixSlot {
    pub const EMPTY: MatrixSlot = MatrixSlot {
        on: true,
        source: None,
        via: None,
        amount: 0,
        bias: 0,
        dest: None,
    };

    /// Shown in the panel and saved.
    pub fn in_use(&self) -> bool {
        *self != Self::EMPTY
    }

    /// Assigned, independently of amount or current source/Via value.
    pub fn active(&self) -> bool {
        self.on
            && self.source.is_some_and(ModSource::valid)
            && self.via.is_none_or(ModSource::valid)
            && self.dest.is_some_and(|d| crate::param::info(d).is_some())
    }
}

/// A slot's offset as a fraction of the destination's span, for a source at position
/// `u` (0..1) and a Via at `via` (0..1, 1 without one).
pub fn matrix_offset(u: f32, via: f32, amount: i8, bias: i8) -> f32 {
    let a = f32::from(amount) / 127.0;
    let b = f32::from(bias) / 64.0;
    a * via * (u - (1.0 - b) / 2.0)
}

/// Chip knob offsets in registry units (chip group k 0-6), for the rack to apply.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChipMod {
    pub offsets: [f32; 7],
}
