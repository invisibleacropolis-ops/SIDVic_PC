//! MIDI from outside the app: the shared time base the bytes are stamped with, the
//! message type the inputs hand the audio engine, and the list of hardware inputs
//! (USB, DIN through an interface), opened with `midir` and kept open across
//! unplugging and replugging.

use std::sync::{Arc, OnceLock, atomic::{AtomicBool, AtomicU64, Ordering}};
use std::time::{Duration, Instant};

use crate::engine::EngineCommand;
use crate::setup::SavedInput;

/// Microseconds since the first call (one process-wide origin, monotonic).
pub fn now_us() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Up to three MIDI bytes from one input, stamped on arrival; or a decoded MIDI 2.0
/// event (`event`, with `len` 0), which skips the serial line (the wide path).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiBytes {
    pub input: u8,
    pub at_us: u64,
    pub len: u8,
    pub data: [u8; 3],
    pub event: Option<sidv_fw::midi::Event>,
}

/// Input numbers 0-6 are hardware ports; 7 is the SIDVicious port.
pub const PORT_INPUT: u8 = 7;
/// Bytes an input can queue between two audio callbacks.
const QUEUE: usize = 4096;
pub const MAX_INGRESS: usize = 8192;
pub const MAX_HOST_MESSAGE: usize = 4096;

#[derive(Debug, Default)]
struct IngressHealth {
    dropped: AtomicU64,
    recovering: AtomicBool,
}

/// One producer per port. Overflow quarantines the stream until audio has
/// discarded queued fragments and reset that input's parser, cartridge and notes.
pub struct MidiSender {
    tx: rtrb::Producer<MidiBytes>,
    health: Arc<IngressHealth>,
}
#[derive(Debug)]
pub struct MidiReceiver {
    rx: rtrb::Consumer<MidiBytes>,
    health: Arc<IngressHealth>,
    observed_drops: u64,
}

pub fn midi_channel(capacity: usize) -> (MidiSender, MidiReceiver) {
    assert!((1..=MAX_INGRESS).contains(&capacity), "invalid MIDI ingress capacity");
    let (tx, rx) = rtrb::RingBuffer::new(capacity);
    let health = Arc::new(IngressHealth::default());
    (MidiSender { tx, health: health.clone() }, MidiReceiver { rx, health, observed_drops: 0 })
}
impl MidiSender {
    pub fn slots(&self) -> usize { self.tx.slots() }
    pub fn dropped(&self) -> u64 { self.health.dropped.load(Ordering::Relaxed) }
    fn reject(&self, packets: usize) {
        self.health.dropped.fetch_add(packets as u64, Ordering::Relaxed);
        self.health.recovering.store(true, Ordering::Release);
    }
    pub fn push(&mut self, message: MidiBytes) -> Result<(), rtrb::PushError<MidiBytes>> {
        if self.health.recovering.load(Ordering::Acquire) || self.tx.slots() == 0 || self.tx.is_abandoned() {
            self.reject(1);
            return Err(rtrb::PushError::Full(message));
        }
        self.tx.push(message)
    }
}
impl MidiReceiver {
    pub fn pop(&mut self) -> Result<MidiBytes, rtrb::PopError> { self.rx.pop() }
    pub fn is_empty(&self) -> bool { self.rx.is_empty() }
    pub fn is_abandoned(&self) -> bool { self.rx.is_abandoned() }
    pub(crate) fn recovering(&self) -> bool { self.health.recovering.load(Ordering::Acquire) }
    pub(crate) fn discard(&mut self) -> u64 {
        let mut discarded = 0;
        for _ in 0..MAX_INGRESS {
            if self.rx.pop().is_err() { break; }
            discarded += 1;
        }
        discarded
    }
    pub(crate) fn acknowledge_recovery(&self) { self.health.recovering.store(false, Ordering::Release); }
    pub(crate) fn take_drops(&mut self) -> u64 {
        let dropped = self.health.dropped.load(Ordering::Acquire);
        let delta = dropped.wrapping_sub(self.observed_drops);
        self.observed_drops = dropped;
        delta
    }
}

/// An open input (closed when dropped).
pub trait Connection {}

/// Where input ports come from (`midir`, or a fake in tests).
pub trait PortSource {
    fn names(&mut self) -> Vec<String>;
    /// Open `name`, delivering its bytes as input `input` into `tx`.
    fn open(&mut self, name: &str, input: u8, tx: MidiSender) -> Result<Box<dyn Connection>, String>;
}

/// Hand a message to the engine in pieces of up to three bytes, stamped now.
pub fn forward(input: u8, msg: &[u8], tx: &mut MidiSender) {
    let packets = msg.len().div_ceil(3);
    // Admit the whole host message or none of it. There is only one producer;
    // consumer progress can only increase available capacity during this loop.
    if msg.len() > MAX_HOST_MESSAGE || tx.health.recovering.load(Ordering::Acquire) || packets > tx.slots() {
        tx.reject(packets);
        return;
    }
    let at_us = now_us();
    for chunk in msg.chunks(3) {
        let mut data = [0; 3];
        data[..chunk.len()].copy_from_slice(chunk);
        let _ = tx.push(MidiBytes { input, at_us, len: chunk.len() as u8, data, event: None });
    }
}

struct MidirConnection(#[allow(dead_code)] midir::MidiInputConnection<MidiSender>);

impl Connection for MidirConnection {}

/// The system's MIDI inputs through `midir` (WinMM on Windows).
pub struct MidirSource;

impl PortSource for MidirSource {
    fn names(&mut self) -> Vec<String> {
        let Ok(mi) = midir::MidiInput::new("SIDVicious scan") else { return Vec::new() };
        mi.ports().iter().filter_map(|p| mi.port_name(p).ok()).collect()
    }

    fn open(&mut self, name: &str, input: u8, tx: MidiSender) -> Result<Box<dyn Connection>, String> {
        let mut mi = midir::MidiInput::new("SIDVicious").map_err(|e| e.to_string())?;
        mi.ignore(midir::Ignore::None);
        let port = mi.ports().into_iter().find(|p| mi.port_name(p).is_ok_and(|n| n == name)).ok_or_else(|| format!("{name}: not found"))?;
        let conn = mi.connect(&port, "SIDVicious in", move |_, msg, tx| forward(input, msg, tx), tx).map_err(|e| e.to_string())?;
        Ok(Box::new(MidirConnection(conn)))
    }
}

/// One input port as the bar shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortInfo {
    pub name: String,
    pub online: bool,
    pub enabled: bool,
    /// No line time (USB): bytes skip the 31,250 baud cable.
    pub unlimited: bool,
    /// The input number while it has one (kept across replugging).
    pub input: Option<u8>,
}

pub struct MidiInputs {
    source: Box<dyn PortSource>,
    ports: Vec<PortInfo>,
    conns: Vec<Option<Box<dyn Connection>>>,
    last_scan: Option<Instant>,
}

impl Default for MidiInputs {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiInputs {
    pub fn new() -> Self {
        Self::with_source(Box::new(MidirSource))
    }

    pub fn with_source(source: Box<dyn PortSource>) -> Self {
        Self { source, ports: Vec::new(), conns: Vec::new(), last_scan: None }
    }

    pub fn ports(&self) -> &[PortInfo] {
        &self.ports
    }

    fn index(&mut self, name: &str) -> usize {
        if let Some(i) = self.ports.iter().position(|p| p.name == name) {
            return i;
        }
        self.ports.push(PortInfo { name: name.into(), online: false, enabled: false, unlimited: false, input: None });
        self.conns.push(None);
        self.ports.len() - 1
    }

    /// Refresh which ports exist (no opening or closing).
    pub fn scan(&mut self) -> &[PortInfo] {
        let names = self.source.names();
        for n in &names {
            self.index(n);
        }
        for p in &mut self.ports {
            p.online = names.contains(&p.name);
        }
        self.last_scan = Some(Instant::now());
        &self.ports
    }

    /// Scan, then open the wanted ports that came back and close the ones that went.
    pub fn rescan(&mut self, emit: &mut impl FnMut(EngineCommand)) {
        self.scan();
        for i in 0..self.ports.len() {
            let p = &self.ports[i];
            if p.enabled && p.online && self.conns[i].is_none() {
                self.open(i, emit);
            } else if !p.online
                && self.conns[i].take().is_some()
                && let Some(input) = p.input
            {
                emit(EngineCommand::DetachInput { input });
            }
        }
    }

    /// A rejected attachment/mode command must not leave an open host connection
    /// feeding a receiver that the engine never adopted. Closing the producer
    /// also lets the backend release existing notes independently of GUI redraw.
    pub fn retry_rejected(&mut self, inputs: u8) {
        for (port, connection) in self.ports.iter().zip(&mut self.conns) {
            if port.input.is_some_and(|input| inputs & (1 << input) != 0) {
                *connection = None;
            }
        }
        // Keep the normal one-second scan cadence rather than spinning on a
        // full command queue. Enabled, online inputs reopen at the next scan.
    }

    /// Every frame: a rescan once a second (hot-plugging).
    pub fn poll(&mut self, emit: &mut impl FnMut(EngineCommand)) {
        if self.last_scan.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
            self.rescan(emit);
        }
    }

    fn open(&mut self, i: usize, emit: &mut impl FnMut(EngineCommand)) {
        let input = match self.ports[i].input {
            Some(n) => n,
            None => {
                let Some(n) = (0..PORT_INPUT).find(|n| !self.ports.iter().any(|p| p.input == Some(*n))) else { return };
                self.ports[i].input = Some(n);
                n
            }
        };
        let (tx, rx) = midi_channel(QUEUE);
        let name = self.ports[i].name.clone();
        match self.source.open(&name, input, tx) {
            Ok(conn) => {
                self.conns[i] = Some(conn);
                emit(EngineCommand::AttachInput { input, rx: Box::new(rx) });
                emit(EngineCommand::SetUnlimited { input, on: self.ports[i].unlimited });
            }
            Err(_) => self.ports[i].online = false,
        }
    }

    /// Close and reopen every wanted port (a new rack needs new queues).
    pub fn reopen(&mut self, emit: &mut impl FnMut(EngineCommand)) {
        for c in &mut self.conns {
            *c = None;
        }
        self.rescan(emit);
    }

    pub fn set_enabled(&mut self, name: &str, on: bool, emit: &mut impl FnMut(EngineCommand)) {
        let i = self.index(name);
        self.ports[i].enabled = on;
        if on && self.ports[i].online && self.conns[i].is_none() {
            self.open(i, emit);
        } else if !on
            && self.conns[i].take().is_some()
            && let Some(input) = self.ports[i].input
        {
            emit(EngineCommand::DetachInput { input });
        }
    }

    pub fn set_unlimited(&mut self, name: &str, on: bool, emit: &mut impl FnMut(EngineCommand)) {
        let i = self.index(name);
        self.ports[i].unlimited = on;
        if let (Some(input), Some(_)) = (self.ports[i].input, &self.conns[i]) {
            emit(EngineCommand::SetUnlimited { input, on });
        }
    }

    /// Bring back saved ports with their input numbers; with nothing saved (first
    /// run), enable every port there is.
    pub fn restore(&mut self, saved: &[SavedInput], emit: &mut impl FnMut(EngineCommand)) {
        self.scan();
        if saved.is_empty() {
            let names: Vec<String> = self.ports.iter().filter(|p| p.online).map(|p| p.name.clone()).collect();
            for n in names {
                self.set_enabled(&n, true, emit);
            }
            return;
        }
        for s in saved {
            let i = self.index(&s.name);
            let p = &mut self.ports[i];
            (p.input, p.unlimited, p.enabled) = (Some(s.id.min(PORT_INPUT - 1)), s.unlimited, s.enabled);
        }
        for i in 0..self.ports.len() {
            if self.ports[i].enabled && self.ports[i].online {
                self.open(i, emit);
            }
        }
    }

    /// The ports to save (every one that has an input number).
    pub fn saved(&self) -> Vec<SavedInput> {
        self.ports.iter().filter_map(|p| p.input.map(|id| SavedInput { name: p.name.clone(), id, enabled: p.enabled, unlimited: p.unlimited })).collect()
    }
}

/// A decoded UMP (Universal MIDI Packet) from the SIDVicious port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ump {
    /// A MIDI 1.0 message: its length and bytes (it takes the cartridge like any input).
    Bytes(u8, [u8; 3]),
    /// A MIDI 2.0 message, with its full-resolution value (the wide path).
    Event(sidv_fw::midi::Event),
}

/// Decode one UMP; None for what the OS does not take (stream messages, SysEx, ...).
pub fn decode_ump(words: &[u32]) -> Option<Ump> {
    use sidv_fw::midi::{Event, Source};
    let w0 = *words.first()?;
    let [_, status, d1, d2] = w0.to_be_bytes();
    match w0 >> 28 {
        // System common / realtime.
        1 => {
            let len = match status {
                0xF2 => 3,
                0xF1 | 0xF3 => 2,
                _ => 1,
            };
            Some(Ump::Bytes(len, [status, d1, d2]))
        }
        // MIDI 1.0 channel voice.
        2 => Some(Ump::Bytes(if matches!(status >> 4, 0xC | 0xD) { 2 } else { 3 }, [status, d1, d2])),
        // MIDI 2.0 channel voice: 32-bit data in the second word.
        4 => {
            let value = *words.get(1)?;
            let ch = status & 0x0F;
            let control = |source| Some(Ump::Event(Event::Control { ch, source, value }));
            match status >> 4 {
                0x8 => Some(Ump::Event(Event::NoteOff { ch, note: d1 & 0x7F })),
                // 16-bit velocity; in MIDI 2.0 velocity 0 is a (very quiet) note.
                0x9 => Some(Ump::Event(Event::NoteOn { ch, note: d1 & 0x7F, vel: ((value >> 25) as u8).max(1) })),
                0xA => control(Source::PolyPressure(d1 & 0x7F)),
                0xB => control(Source::Cc(d1 & 0x7F)),
                0xD => control(Source::ChannelPressure),
                0xE => control(Source::PitchBend),
                0x2 => control(Source::Rpn(u16::from(d1 & 0x7F) << 7 | u16::from(d2 & 0x7F))),
                0x3 => control(Source::Nrpn(u16::from(d1 & 0x7F) << 7 | u16::from(d2 & 0x7F))),
                _ => None,
            }
        }
        _ => None,
    }
}
