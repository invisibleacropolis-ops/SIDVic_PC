//! The OS of the whole rack: up to eight patches, each on its MIDI channel and its
//! own set of chips. A patch over N chips plays N voices (Layered: each chip one
//! voice, its oscillators layered) or 3N (Poly 3); notes go to the free voice idle
//! longest, and with none free the oldest note is stolen. Every chip of a patch runs
//! the same settings, so their LFOs run in step.
//!
//! MIDI comes in through the cartridges (`poll`) or as events (`event`, e.g. the
//! computer keyboard), and the controller map (`param`), NRPN and MIDI Learn set the
//! patches' parameters.

use super::engine::Engine;
use super::modulation::destination_assigned;
use super::patch::Patch;
use super::sync::Beat;
use crate::RegWrite;
use crate::midi::cartridge::Cartridge;
use crate::midi::clock::Clock;
use crate::midi::{Event, Parser, Source};
use crate::param::{self, ChipKnobs, ParamId};

pub const MAX_CHIPS: usize = 8;
pub const MAX_PATCHES: usize = 8;
pub const MAX_INPUTS: usize = 8;
/// A slot on this channel hears every channel.
pub const OMNI: u8 = 16;
/// The input number of events that come from inside the app (computer keyboard).
pub const INTERNAL: u8 = 255;
pub const MAX_BINDINGS: usize = 128;
const MAX_SOUNDING: usize = MAX_CHIPS * 3;
const CHANGES: usize = 256;
const POLY: ParamId = ParamId(256);

/// One patch's place in the rack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub enabled: bool,
    /// MIDI channel 0-15, or `OMNI`.
    pub channel: u8,
    /// Bit i: rack chip i plays this patch.
    pub chips: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub slots: [Slot; MAX_PATCHES],
}

impl Default for Layout {
    /// Patch 1 on channel 1 owns every chip.
    fn default() -> Self {
        let mut slots = [Slot { enabled: false, channel: 0, chips: 0 }; MAX_PATCHES];
        for (i, s) in slots.iter_mut().enumerate() {
            s.channel = i as u8;
        }
        slots[0] = Slot { enabled: true, channel: 0, chips: 0xFF };
        Self { slots }
    }
}

impl Layout {
    /// A chip belongs to the first enabled slot that names it.
    pub fn validate(&mut self) {
        let mut owned = 0u8;
        for s in &mut self.slots {
            s.channel = s.channel.min(OMNI);
            s.chips &= !owned;
            if s.enabled {
                owned |= s.chips;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClockSource {
    /// The OS is the master, at this BPM.
    Internal(f32),
    /// MIDI clock and transport from this input.
    Input(u8),
}

/// How a relative (endless encoder) controller encodes its steps in 7 bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RelativeFormat {
    /// 1..63 up, 127..65 down.
    #[default]
    TwosComplement,
    /// 64 = no change, 65.. up, 63.. down.
    BinaryOffset,
    /// Bit 6 = down, bits 0-5 = the step.
    SignMagnitude,
}

impl RelativeFormat {
    pub const ALL: [RelativeFormat; 3] = [Self::TwosComplement, Self::BinaryOffset, Self::SignMagnitude];

    /// The signed step of a 7-bit value.
    pub fn delta(self, v: u8) -> i16 {
        let v = i16::from(v & 0x7F);
        match self {
            Self::TwosComplement => if v < 64 { v } else { v - 128 },
            Self::BinaryOffset => v - 64,
            Self::SignMagnitude => if v & 64 != 0 { -(v & 63) } else { v & 63 },
        }
    }
}

/// A learned controller: (input, channel, source) sets `param` of slot `slot`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub input: u8,
    pub channel: u8,
    pub source: Source,
    pub slot: u8,
    pub param: ParamId,
}

const NO_BINDING: Binding = Binding { input: 0, channel: 0, source: Source::Cc(0), slot: 0, param: ParamId(0) };

#[derive(Clone, Copy)]
struct Sounding {
    slot: u8,
    input: u8,
    ch: u8,
    note: u8,
    chip: u8,
    token: u8,
    order: u64,
    sustained: bool,
}

/// A voice of a chip as the allocator sees it.
#[derive(Clone, Copy, Default)]
struct Token {
    busy: bool,
    since: u64,
}

pub struct Os {
    chips: usize,
    engines: [Engine; MAX_CHIPS],
    patches: [Patch; MAX_PATCHES],
    layout: Layout,
    parsers: [Parser; MAX_INPUTS],
    clock: Clock,
    clock_source: ClockSource,
    tokens: [[Token; 3]; MAX_CHIPS],
    sounding: [Option<Sounding>; MAX_SOUNDING],
    order: u64,
    sustain: [u16; MAX_PATCHES],
    learning: Option<(u8, ParamId)>,
    bindings: [Binding; MAX_BINDINGS],
    bindings_len: usize,
    changes: [(u8, ParamId, i16); CHANGES],
    changes_head: usize,
    changes_len: usize,
    changes_lost: u64,
    relative: RelativeFormat,
    /// Each chip's knobs (the app's chip slots mirrored), for MIDI on chip parameters.
    chip_knobs: [ChipKnobs; MAX_CHIPS],
}

impl Os {
    /// An OS for `chips` rack chips, ticked at `tick_hz`, the SIDs clocked at `clock_hz`.
    pub fn new(chips: usize, tick_hz: f32, clock_hz: f32) -> Self {
        let mut os = Self {
            chips: chips.min(MAX_CHIPS),
            engines: core::array::from_fn(|_| Engine::new(Patch::default(), tick_hz, clock_hz)),
            patches: [Patch::default(); MAX_PATCHES],
            layout: Layout::default(),
            parsers: core::array::from_fn(|_| Parser::new()),
            clock: Clock::new(tick_hz),
            clock_source: ClockSource::Internal(120.0),
            tokens: [[Token::default(); 3]; MAX_CHIPS],
            sounding: [None; MAX_SOUNDING],
            order: 0,
            sustain: [0; MAX_PATCHES],
            learning: None,
            bindings: [NO_BINDING; MAX_BINDINGS],
            bindings_len: 0,
            changes: [(0, ParamId(0), 0); CHANGES],
            changes_head: 0,
            changes_len: 0,
            changes_lost: 0,
            relative: RelativeFormat::default(),
            chip_knobs: [ChipKnobs::default(); MAX_CHIPS],
        };
        os.clock.set_internal(Some(120.0));
        os
    }

    pub fn chip_count(&self) -> usize {
        self.chips
    }

    pub fn engine(&self, chip: usize) -> &Engine {
        &self.engines[chip]
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn set_layout(&mut self, mut l: Layout) {
        l.validate();
        self.all_notes_off();
        self.layout = l;
        for s in 0..MAX_PATCHES {
            self.push_patch(s);
        }
    }

    pub fn patch(&self, slot: usize) -> &Patch {
        &self.patches[slot]
    }

    pub fn set_patch(&mut self, slot: usize, mut p: Patch) {
        p.clamp();
        if p.poly != self.patches[slot].poly {
            self.slot_notes_off(slot);
        }
        self.patches[slot] = p;
        self.push_patch(slot);
    }

    pub fn set_relative_format(&mut self, f: RelativeFormat) {
        self.relative = f;
    }

    pub fn set_chip_knobs(&mut self, chip: usize, k: ChipKnobs) {
        if chip < MAX_CHIPS {
            self.chip_knobs[chip] = k;
        }
    }

    pub fn chip_knobs(&self, chip: usize) -> ChipKnobs {
        self.chip_knobs[chip.min(MAX_CHIPS - 1)]
    }

    /// A parameter's base value in a slot (a chip parameter: the slot's first chip).
    pub fn param_value(&self, slot: usize, id: ParamId) -> i16 {
        if param::is_chip(id) {
            let m = self.chips_of(slot);
            let first = (0..self.chips).find(|c| m & (1 << c) != 0).unwrap_or(0);
            return param::chip_get(&self.chip_knobs[first], id);
        }
        param::get(&self.patches[slot], id)
    }

    /// One parameter of a slot's patch (from the panels).
    pub fn set_param(&mut self, slot: usize, id: ParamId, v: i16) {
        if param::is_chip(id) {
            let m = self.chips_of(slot);
            for c in 0..self.chips {
                if m & (1 << c) != 0 {
                    param::chip_set(&mut self.chip_knobs[c], id, v);
                }
            }
            return;
        }
        if id == POLY && (v != 0) != self.patches[slot].poly {
            self.slot_notes_off(slot);
        }
        param::set(&mut self.patches[slot], id, v);
        self.push_patch(slot);
    }

    /// The chips of `slot` that exist.
    fn chips_of(&self, slot: usize) -> u8 {
        let s = self.layout.slots[slot];
        if !s.enabled {
            return 0;
        }
        s.chips & ((1u16 << self.chips) - 1) as u8
    }

    fn push_patch(&mut self, slot: usize) {
        let m = self.chips_of(slot);
        for c in 0..self.chips {
            if m & (1 << c) != 0 {
                self.engines[c].patch = self.patches[slot];
            }
        }
    }

    pub fn set_clock_source(&mut self, s: ClockSource) {
        self.clock_source = s;
        self.clock.set_internal(match s {
            ClockSource::Internal(bpm) => Some(bpm),
            ClockSource::Input(_) => None,
        });
    }

    pub fn clock_source(&self) -> ClockSource {
        self.clock_source
    }

    pub fn beat(&self) -> Beat {
        self.clock.beat()
    }

    pub fn clock_locked(&self) -> bool {
        self.clock.locked()
    }

    /// Wide mode for an input: 14-bit pairs and NRPN LSBs refine values.
    pub fn set_wide(&mut self, input: u8, on: bool) {
        if let Some(p) = self.parsers.get_mut(usize::from(input)) {
            p.set_wide(on);
        }
    }

    // ---- MIDI in

    /// Read everything the cartridge of `input` has received, as its driver does.
    pub fn poll(&mut self, input: u8, cart: &mut Cartridge) {
        if usize::from(input) >= MAX_INPUTS {
            return;
        }
        let r = cart.kind().registers();
        for _ in 0..64 {
            if cart.read(r.status) & 0x01 == 0 {
                break;
            }
            let byte = cart.read(r.rx);
            if let Some(e) = self.parsers[usize::from(input)].push(byte) {
                self.event(input, e);
            }
        }
    }

    pub fn event(&mut self, input: u8, e: Event) {
        match e {
            Event::Clock | Event::Start | Event::Continue | Event::Stop | Event::SongPosition(_) => {
                if self.clock_source == ClockSource::Input(input) {
                    self.clock.event(&e);
                }
            }
            Event::Reset => {
                self.all_notes_off();
                for parser in &mut self.parsers { parser.reset_stream(); }
            }
            Event::NoteOn { ch, note, vel } => {
                for s in 0..MAX_PATCHES {
                    if self.hears(s, ch) {
                        self.note_on(s, input, ch, note, vel);
                    }
                }
            }
            Event::NoteOff { ch, note } => {
                for s in 0..MAX_PATCHES {
                    if self.hears(s, ch) {
                        self.note_off(s, input, ch, note);
                    }
                }
            }
            Event::Control { ch, source, value } => self.control(input, ch, source, value),
            Event::ProgramChange { .. } => {}
        }
    }

    fn hears(&self, slot: usize, ch: u8) -> bool {
        let s = self.layout.slots[slot];
        s.enabled && (s.channel == ch || s.channel == OMNI) && self.chips_of(slot) != 0
    }

    // ---- voices

    fn note_on(&mut self, slot: usize, input: u8, ch: u8, note: u8, vel: u8) {
        if let Some(i) = self.find(slot, input, ch, note) {
            self.release(i);
        }
        let token = match self.free_token(slot) {
            Some(t) => t,
            None => {
                // Steal the oldest note of the slot.
                let oldest = (0..MAX_SOUNDING).filter(|&i| self.sounding[i].is_some_and(|s| usize::from(s.slot) == slot)).min_by_key(|&i| self.sounding[i].map_or(u64::MAX, |s| s.order));
                let Some(i) = oldest else { return };
                self.release(i);
                match self.free_token(slot) {
                    Some(t) => t,
                    None => return,
                }
            }
        };
        let Some(free) = self.sounding.iter().position(Option::is_none) else { return };
        let (chip, t) = token;
        self.order += 1;
        self.tokens[chip][t].busy = true;
        self.sounding[free] = Some(Sounding { slot: slot as u8, input, ch, note, chip: chip as u8, token: t as u8, order: self.order, sustained: false });
        self.engines[chip].note_on(note, vel);
    }

    /// The free voice of `slot` idle longest: (chip, token).
    fn free_token(&self, slot: usize) -> Option<(usize, usize)> {
        let m = self.chips_of(slot);
        let per_chip = if self.patches[slot].poly { 3 } else { 1 };
        (0..self.chips).filter(|c| m & (1 << c) != 0).flat_map(|c| (0..per_chip).map(move |t| (c, t))).filter(|&(c, t)| !self.tokens[c][t].busy).min_by_key(|&(c, t)| self.tokens[c][t].since)
    }

    fn find(&self, slot: usize, input: u8, ch: u8, note: u8) -> Option<usize> {
        self.sounding.iter().position(|s| s.is_some_and(|s| usize::from(s.slot) == slot && s.input == input && s.ch == ch && s.note == note))
    }

    fn note_off(&mut self, slot: usize, input: u8, ch: u8, note: u8) {
        let Some(i) = self.find(slot, input, ch, note) else { return };
        if self.sustain[slot] & Self::input_bit(input) != 0 {
            if let Some(s) = &mut self.sounding[i] {
                s.sustained = true;
            }
        } else {
            self.release(i);
        }
    }

    fn release(&mut self, i: usize) {
        let Some(s) = self.sounding[i].take() else { return };
        self.order += 1;
        self.tokens[usize::from(s.chip)][usize::from(s.token)] = Token { busy: false, since: self.order };
        self.engines[usize::from(s.chip)].note_off(s.note);
    }

    fn release_where(&mut self, f: impl Fn(&Sounding) -> bool) {
        for i in 0..MAX_SOUNDING {
            if self.sounding[i].as_ref().is_some_and(&f) {
                self.release(i);
            }
        }
    }

    fn slot_notes_off(&mut self, slot: usize) {
        self.release_where(|s| usize::from(s.slot) == slot);
        self.sustain[slot] = 0;
    }

    pub fn all_notes_off(&mut self) {
        self.release_where(|_| true);
        self.sustain = [0; MAX_PATCHES];
        for e in &mut self.engines {
            e.all_notes_off();
        }
        self.tokens = [[Token::default(); 3]; MAX_CHIPS];
    }

    /// An input went away: release the notes it holds.
    pub fn input_lost(&mut self, input: u8) {
        self.release_where(|s| s.input == input);
        let bit = Self::input_bit(input);
        for sustain in &mut self.sustain { *sustain &= !bit; }
        if let Some(parser) = self.parsers.get_mut(usize::from(input)) { parser.reset_stream(); }
    }

    fn input_bit(input: u8) -> u16 { 1 << usize::from(input).min(MAX_INPUTS) }

    // ---- controllers

    fn control(&mut self, input: u8, ch: u8, source: Source, value: u32) {
        if let Some((slot, param)) = self.learning.take() {
            let b = Binding { input, channel: ch, source, slot, param };
            // One binding per controller and per parameter: the new one replaces both.
            let mut keep = 0;
            for i in 0..self.bindings_len {
                let o = self.bindings[i];
                if (o.input, o.channel, o.source) != (input, ch, source) && (o.slot, o.param) != (slot, param) {
                    self.bindings[keep] = o;
                    keep += 1;
                }
            }
            self.bindings_len = keep;
            if self.bindings_len < MAX_BINDINGS {
                self.bindings[self.bindings_len] = b;
                self.bindings_len += 1;
            }
            return;
        }
        let mut bound = false;
        for i in 0..self.bindings_len {
            let b = self.bindings[i];
            if (b.input, b.channel, b.source) == (input, ch, source) {
                self.control_param(usize::from(b.slot), b.param, source, value);
                bound = true;
            }
        }
        if bound {
            return;
        }
        for s in 0..MAX_PATCHES {
            if self.hears(s, ch) {
                self.slot_control(s, input, source, value);
            }
        }
    }

    fn slot_control(&mut self, slot: usize, input: u8, source: Source, value: u32) {
        let unit = value as f32 / 4_294_967_296.0;
        let on = value >= 0x8000_0000;
        let m = self.chips_of(slot);
        let each = |os: &mut Self, f: &dyn Fn(&mut Engine)| {
            for c in 0..os.chips {
                if m & (1 << c) != 0 {
                    f(&mut os.engines[c]);
                }
            }
        };
        match source {
            Source::Cc(1) => each(self, &|e| e.mod_wheel = unit),
            Source::PitchBend => each(self, &|e| e.pitch_bend = unit * 2.0 - 1.0),
            Source::ChannelPressure => each(self, &|e| e.aftertouch = unit),
            Source::Cc(7) => each(self, &|e| e.set_level((value >> 25) as f32 / 127.0)),
            Source::Cc(64) => {
                let bit = Self::input_bit(input);
                if on { self.sustain[slot] |= bit; } else { self.sustain[slot] &= !bit; }
                if !on {
                    self.release_where(|s| usize::from(s.slot) == slot && s.input == input && s.sustained);
                }
            }
            Source::Cc(120) | Source::Cc(123) => self.slot_notes_off(slot),
            Source::Cc(121) => {
                each(self, &|e| {
                    e.mod_wheel = 0.0;
                    e.pitch_bend = 0.0;
                    e.aftertouch = 0.0;
                });
                self.sustain[slot] &= !Self::input_bit(input);
                self.release_where(|s| usize::from(s.slot) == slot && s.input == input && s.sustained);
            }
            Source::Rpn(0) => {
                let semitones = (value >> 25) as i16;
                for n in 0..3 {
                    self.change(slot, ParamId(n * 32 + 12), semitones);
                }
            }
            Source::Cc(n) => {
                if let Some(id) = param::from_cc(n) {
                    self.control_param(slot, id, source, value);
                }
            }
            Source::Nrpn(n) | Source::NrpnStep(n) => {
                if let Some(id) = param::from_nrpn(n) {
                    self.control_param(slot, id, source, value);
                }
            }
            _ => {}
        }
    }

    /// A controller on a parameter: relative (a step from the base) when a route
    /// modulates it or for NRPN steps, else absolute.
    fn control_param(&mut self, slot: usize, id: ParamId, source: Source, value: u32) {
        let Some(info) = param::info(id) else { return };
        let v = if let Source::NrpnStep(_) = source {
            self.param_value(slot, id).saturating_add((value as i32).clamp(-1000, 1000) as i16)
        } else if destination_assigned(&self.patches[slot], id) {
            self.param_value(slot, id).saturating_add(self.relative.delta((value >> 25) as u8))
        } else {
            param::scale(&info, value)
        };
        self.change(slot, id, v.clamp(info.min, info.max));
    }

    /// A parameter changed by MIDI: set it, and report it to the panels.
    fn change(&mut self, slot: usize, id: ParamId, v: i16) {
        self.set_param(slot, id, v);
        let v = self.param_value(slot, id);
        if self.changes_len == CHANGES {
            self.changes_lost = self.changes_lost.saturating_add(1);
            self.changes_head = (self.changes_head + 1) % CHANGES;
            self.changes_len -= 1;
        }
        self.changes[(self.changes_head + self.changes_len) % CHANGES] = (slot as u8, id, v);
        self.changes_len += 1;
    }

    /// Parameters MIDI changed since the last call: (slot, parameter, value).
    pub fn take_changes(&mut self, mut f: impl FnMut(u8, ParamId, i16)) {
        while self.changes_len > 0 {
            let (s, id, v) = self.changes[self.changes_head];
            self.changes_head = (self.changes_head + 1) % CHANGES;
            self.changes_len -= 1;
            f(s, id, v);
        }
    }

    pub fn take_lost_changes(&mut self) -> u64 { core::mem::take(&mut self.changes_lost) }

    // ---- MIDI Learn

    /// Learn `param` of `slot` from the next controller that moves (None: stop).
    pub fn learn(&mut self, slot: u8, param: Option<ParamId>) {
        self.learning = param.map(|p| (slot, p));
    }

    pub fn learning(&self) -> Option<(u8, ParamId)> {
        self.learning
    }

    pub fn bindings(&self) -> &[Binding] {
        &self.bindings[..self.bindings_len]
    }

    pub fn set_bindings(&mut self, b: &[Binding]) {
        self.bindings_len = b.len().min(MAX_BINDINGS);
        self.bindings[..self.bindings_len].copy_from_slice(&b[..self.bindings_len]);
    }

    // ---- running

    /// One control tick: the clock, then every chip's engine.
    pub fn tick(&mut self, out: &mut [[RegWrite; 25]; MAX_CHIPS], n: &mut [usize; MAX_CHIPS]) {
        self.tick_ready(out, n, u8::MAX);
    }

    /// Bitmask of chips whose next `tick_ready` will read OSC3/ENV3 or emit writes.
    pub fn due_mask(&self) -> u8 {
        let mut mask = 0u8;
        for c in 0..self.chips {
            if self.engines[c].will_tick() {
                mask |= 1 << c;
            }
        }
        mask
    }

    /// Bitmask of chips with active analog circuit modulation routes (`P11`).
    pub fn chip_mod_mask(&self) -> u8 {
        let mut mask = 0u8;
        for c in 0..self.chips {
            if self.engines[c].has_chip_mod_routes() {
                mask |= 1 << c;
            }
        }
        mask
    }

    /// High-rate continuous analog circuit modulation offsets for chip `c` (`P11`).
    pub fn high_rate_chip_mod(&self, chip: usize) -> super::modulation::ChipMod {
        self.engines[chip.min(MAX_CHIPS - 1)].eval_high_rate_chip_mod()
    }

    /// Advance the common clock; each blocked lane waits in its firmware writer.
    /// Already generated register batches must be admitted before ticking that
    /// writer again. Other lanes and physical SID clocks continue independently.
    pub fn tick_ready(&mut self, out: &mut [[RegWrite; 25]; MAX_CHIPS], n: &mut [usize; MAX_CHIPS], ready: u8) {
        self.clock.tick();
        let beat = self.clock.beat();
        for c in 0..self.chips {
            self.engines[c].set_beat(beat);
            n[c] = if ready & (1 << c) != 0 { self.engines[c].tick(&mut out[c]) } else { 0 };
        }
    }

    /// Chip `chip`'s voice 3 as read back from the chip ($D41B OSC3, $D41C ENV3): the
    /// OSC3 / ENV3 modulation sources. Call before each `tick`.
    pub fn readback(&mut self, chip: usize, osc3: u8, env3: u8) {
        if let Some(e) = self.engines.get_mut(chip) {
            e.set_readback(osc3, env3);
        }
    }

    pub fn table_position(&self, chip: usize, osc: usize) -> Option<usize> {
        self.engines[chip].table_position(osc)
    }

    /// Chip knob offsets the routes of chip `chip`'s patch ask for.
    pub fn chip_mod(&self, chip: usize) -> super::modulation::ChipMod {
        self.engines[chip].chip_mod()
    }

    pub fn lfo_out(&self, chip: usize, k: usize) -> f32 {
        self.engines[chip].lfo_out(k)
    }
}
