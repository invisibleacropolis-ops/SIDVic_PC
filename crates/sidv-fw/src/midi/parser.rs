//! MIDI bytes in, events out: running status, realtime bytes anywhere (even inside a
//! message), SysEx skipped, NRPN / RPN assembled, and in wide mode 14-bit values kept.
//!
//! Every controller value is a 32-bit normalised number: 7-bit values << 25, 14-bit
//! << 18 (so a MIDI 2.0 32-bit value can travel the same way).

/// What a controller event comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Cc(u8),
    Nrpn(u16),
    Rpn(u16),
    PitchBend,
    ChannelPressure,
    PolyPressure(u8),
    /// NRPN data increment / decrement (CC 96 / 97): the value is the signed step
    /// (an `i32` as `u32`).
    NrpnStep(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    NoteOn { ch: u8, note: u8, vel: u8 },
    NoteOff { ch: u8, note: u8 },
    Control { ch: u8, source: Source, value: u32 },
    ProgramChange { ch: u8, program: u8 },
    Clock,
    Start,
    Continue,
    Stop,
    SongPosition(u16),
    Reset,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Selected {
    #[default]
    None,
    Nrpn,
    Rpn,
}

/// Per channel NRPN / RPN selection and 14-bit pairing state.
#[derive(Clone, Copy, Default)]
struct Channel {
    selected: Selected,
    msb: u8,
    lsb: u8,
    /// The last data entry MSB (for the LSB refinement).
    data: u8,
    /// The previous message was CC `n` (0-31) with this value (a pair may follow).
    pair: Option<(u8, u8)>,
}

pub struct Parser {
    status: u8,
    data: [u8; 2],
    count: usize,
    sysex: bool,
    wide: bool,
    channels: [Channel; 16],
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

const fn seven(v: u8) -> u32 {
    (v as u32) << 25
}

const fn fourteen(msb: u8, lsb: u8) -> u32 {
    (((msb as u32) << 7) | lsb as u32) << 18
}

impl Parser {
    pub const fn new() -> Self {
        Self { status: 0, data: [0; 2], count: 0, sysex: false, wide: false, channels: [Channel { selected: Selected::None, msb: 0, lsb: 0, data: 0, pair: None }; 16] }
    }

    /// Wide mode: 14-bit CC pairs and NRPN / RPN data LSBs refine their values.
    pub fn set_wide(&mut self, on: bool) {
        self.wide = on;
    }

    /// Discard running status, partial messages, SysEx and controller assembly.
    pub fn reset_stream(&mut self) {
        let wide = self.wide;
        *self = Self::new();
        self.wide = wide;
    }

    /// One byte in; at most one event out.
    pub fn push(&mut self, byte: u8) -> Option<Event> {
        if byte >= 0xF8 {
            return match byte {
                0xF8 => Some(Event::Clock),
                0xFA => Some(Event::Start),
                0xFB => Some(Event::Continue),
                0xFC => Some(Event::Stop),
                0xFF => Some(Event::Reset),
                _ => None,
            };
        }
        if byte >= 0x80 {
            self.sysex = byte == 0xF0;
            // System common messages cancel running status.
            self.status = if byte >= 0xF0 { if byte == 0xF2 { 0xF2 } else { 0 } } else { byte };
            self.count = 0;
            return None;
        }
        if self.sysex || self.status == 0 {
            return None;
        }
        self.data[self.count] = byte;
        self.count += 1;
        let needed = match self.status & 0xF0 {
            0xC0 | 0xD0 => 1,
            0xF0 => 2, // F2 song position
            _ => 2,
        };
        if self.count < needed {
            return None;
        }
        self.count = 0;
        let (d0, d1) = (self.data[0], self.data[1]);
        if self.status == 0xF2 {
            self.status = 0;
            return Some(Event::SongPosition(u16::from(d0) | u16::from(d1) << 7));
        }
        let ch = self.status & 0x0F;
        let event = match self.status & 0xF0 {
            0x80 => Some(Event::NoteOff { ch, note: d0 }),
            0x90 if d1 == 0 => Some(Event::NoteOff { ch, note: d0 }),
            0x90 => Some(Event::NoteOn { ch, note: d0, vel: d1 }),
            0xA0 => Some(Event::Control { ch, source: Source::PolyPressure(d0), value: seven(d1) }),
            0xB0 => return self.control(ch, d0, d1),
            0xC0 => Some(Event::ProgramChange { ch, program: d0 }),
            0xD0 => Some(Event::Control { ch, source: Source::ChannelPressure, value: seven(d0) }),
            _ => Some(Event::Control { ch, source: Source::PitchBend, value: fourteen(d1, d0) }),
        };
        self.channels[usize::from(ch)].pair = None;
        event
    }

    fn control(&mut self, ch: u8, cc: u8, v: u8) -> Option<Event> {
        let wide = self.wide;
        let c = &mut self.channels[usize::from(ch)];
        let pair = c.pair.take();
        let selected = |c: &Channel| match c.selected {
            Selected::Nrpn => Some(Source::Nrpn(u16::from(c.msb) << 7 | u16::from(c.lsb))),
            Selected::Rpn => Some(Source::Rpn(u16::from(c.msb) << 7 | u16::from(c.lsb))),
            Selected::None => None,
        };
        match cc {
            98 | 99 => {
                if cc == 99 { c.msb = v } else { c.lsb = v }
                c.selected = if c.msb == 0x7F && c.lsb == 0x7F { Selected::None } else { Selected::Nrpn };
                None
            }
            100 | 101 => {
                if cc == 101 { c.msb = v } else { c.lsb = v }
                c.selected = if c.msb == 0x7F && c.lsb == 0x7F { Selected::None } else { Selected::Rpn };
                None
            }
            96 | 97 if c.selected == Selected::Nrpn => {
                let n = i32::from(v.max(1));
                let step = if cc == 96 { n } else { -n };
                Some(Event::Control { ch, source: Source::NrpnStep(u16::from(c.msb) << 7 | u16::from(c.lsb)), value: step as u32 })
            }
            6 if c.selected != Selected::None => {
                c.data = v;
                selected(c).map(|source| Event::Control { ch, source, value: seven(v) })
            }
            38 if c.selected != Selected::None => {
                if !wide {
                    return None;
                }
                let data = c.data;
                selected(c).map(|source| Event::Control { ch, source, value: fourteen(data, v) })
            }
            32..=63 if wide && pair.is_some_and(|(msb_cc, _)| msb_cc == cc - 32) => {
                let (msb_cc, msb) = pair.unwrap_or_default();
                Some(Event::Control { ch, source: Source::Cc(msb_cc), value: fourteen(msb, v) })
            }
            _ => {
                if cc < 32 {
                    c.pair = Some((cc, v));
                }
                Some(Event::Control { ch, source: Source::Cc(cc), value: seven(v) })
            }
        }
    }
}
