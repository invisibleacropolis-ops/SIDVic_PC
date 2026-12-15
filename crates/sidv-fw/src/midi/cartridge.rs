//! An emulated C64 MIDI cartridge: the serial line (start bit, 8 data bits, stop bit)
//! into a Motorola 6850 ACIA clocked by the cartridge's crystal, with the five register
//! layouts of the real cartridges (from VICE's `c64-midi.c` / `midi.h`).
//!
//! At the stock crystal it is the real chip: one receive register, and a byte that
//! completes while the previous one is unread is lost (OVRN). The mutation: a faster
//! crystal makes a faster line, and then the receiver gains a FIFO so the faster
//! stream is not lost at the OS's read rate. An "unlimited" input (USB, app ports)
//! skips line time altogether.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CartridgeType {
    #[default]
    Sequential,
    Passport,
    Datel,
    Namesoft,
    Maplin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrupt {
    Irq,
    Nmi,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Registers {
    pub ctrl: u16,
    pub status: u16,
    pub tx: u16,
    pub rx: u16,
}

impl CartridgeType {
    pub const ALL: [CartridgeType; 5] = [Self::Sequential, Self::Passport, Self::Datel, Self::Namesoft, Self::Maplin];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Sequential => "Sequential",
            Self::Passport => "Passport",
            Self::Datel => "Datel / JMS",
            Self::Namesoft => "Namesoft",
            Self::Maplin => "Maplin",
        }
    }

    pub const fn registers(self) -> Registers {
        match self {
            Self::Sequential | Self::Namesoft => Registers { ctrl: 0xDE00, status: 0xDE02, tx: 0xDE01, rx: 0xDE03 },
            Self::Passport => Registers { ctrl: 0xDE08, status: 0xDE08, tx: 0xDE09, rx: 0xDE09 },
            Self::Datel => Registers { ctrl: 0xDE04, status: 0xDE06, tx: 0xDE05, rx: 0xDE07 },
            Self::Maplin => Registers { ctrl: 0xDF00, status: 0xDF00, tx: 0xDF01, rx: 0xDF01 },
        }
    }

    pub const fn stock_crystal_hz(self) -> f64 {
        match self {
            Self::Sequential | Self::Passport | Self::Namesoft => 500_000.0,
            Self::Datel | Self::Maplin => 2_000_000.0,
        }
    }

    /// The counter divide that gives 31,250 baud from the stock crystal.
    pub const fn divide(self) -> u32 {
        match self {
            Self::Sequential | Self::Passport | Self::Namesoft => 16,
            Self::Datel | Self::Maplin => 64,
        }
    }

    pub const fn interrupt(self) -> Interrupt {
        match self {
            Self::Namesoft => Interrupt::Nmi,
            Self::Maplin => Interrupt::None,
            _ => Interrupt::Irq,
        }
    }
}

const LINE: usize = 256;
const FIFO: usize = 64;
/// Fixed point: 1/65536 bus cycle.
const ONE: u64 = 1 << 16;

const RDRF: u8 = 0x01;
const TDRE: u8 = 0x02;
const OVRN: u8 = 0x20;
const IRQ: u8 = 0x80;

pub struct Cartridge {
    kind: CartridgeType,
    bus_hz: f64,
    crystal_hz: f64,
    unlimited: bool,
    control: u8,
    /// Bytes waiting on the line, and the one being shifted in.
    line: [u8; LINE],
    line_head: usize,
    line_len: usize,
    in_flight: Option<u8>,
    progress: u64,
    byte_time: u64,
    rx: [u8; FIFO],
    rx_head: usize,
    rx_len: usize,
    last: u8,
    overrun: bool,
}

impl Cartridge {
    /// A cartridge on a bus clocked at `bus_hz`, configured as its driver leaves it:
    /// the stock divide, 8 data bits, receive interrupt on.
    pub fn new(kind: CartridgeType, bus_hz: f64) -> Self {
        let cd = if kind.divide() == 16 { 0b01 } else { 0b10 };
        let mut c = Self {
            kind,
            bus_hz,
            crystal_hz: kind.stock_crystal_hz(),
            unlimited: false,
            control: 0x80 | 0x14 | cd,
            line: [0; LINE],
            line_head: 0,
            line_len: 0,
            in_flight: None,
            progress: 0,
            byte_time: 0,
            rx: [0; FIFO],
            rx_head: 0,
            rx_len: 0,
            last: 0,
            overrun: false,
        };
        c.retime();
        c
    }

    pub fn kind(&self) -> CartridgeType {
        self.kind
    }

    pub fn crystal_hz(&self) -> f64 {
        self.crystal_hz
    }

    pub fn set_crystal(&mut self, hz: f64) {
        self.crystal_hz = hz.max(1_000.0);
        self.retime();
    }

    pub fn set_unlimited(&mut self, on: bool) {
        self.unlimited = on;
    }

    fn divide(&self) -> u32 {
        match self.control & 0b11 {
            0b00 => 1,
            0b01 => 16,
            _ => 64,
        }
    }

    fn reset(&self) -> bool {
        self.control & 0b11 == 0b11
    }

    fn fifo(&self) -> bool {
        self.unlimited || self.crystal_hz > self.kind.stock_crystal_hz() * 1.0001
    }

    fn retime(&mut self) {
        let cycles = 10.0 * f64::from(self.divide()) * self.bus_hz / self.crystal_hz;
        self.byte_time = ((cycles * ONE as f64) as u64).max(1);
    }

    /// Put a byte on the line (unlimited: straight into the receiver). False when full.
    pub fn send(&mut self, byte: u8) -> bool {
        if self.unlimited {
            if self.rx_len == FIFO {
                return false;
            }
            self.receive(byte);
            return true;
        }
        if self.line_len == LINE {
            return false;
        }
        self.line[(self.line_head + self.line_len) % LINE] = byte;
        self.line_len += 1;
        true
    }

    /// Advance the line by `cycles` bus cycles.
    pub fn clock(&mut self, cycles: u32) {
        let mut left = u64::from(cycles) * ONE;
        while left > 0 {
            let byte = match self.in_flight {
                Some(b) => b,
                None => {
                    if self.line_len == 0 {
                        return;
                    }
                    let b = self.line[self.line_head];
                    self.line_head = (self.line_head + 1) % LINE;
                    self.line_len -= 1;
                    self.in_flight = Some(b);
                    self.progress = 0;
                    b
                }
            };
            let need = self.byte_time - self.progress;
            if left >= need {
                left -= need;
                self.in_flight = None;
                self.progress = 0;
                self.receive(byte);
            } else {
                self.progress += left;
                left = 0;
            }
        }
    }

    fn receive(&mut self, byte: u8) {
        if self.reset() {
            return;
        }
        let capacity = if self.fifo() { FIFO } else { 1 };
        if self.rx_len >= capacity {
            self.overrun = true;
            return;
        }
        self.rx[(self.rx_head + self.rx_len) % FIFO] = byte;
        self.rx_len += 1;
    }

    fn status(&self) -> u8 {
        let mut s = TDRE;
        if self.rx_len > 0 {
            s |= RDRF;
        }
        if self.overrun {
            s |= OVRN;
        }
        if self.control & 0x80 != 0 && s & (RDRF | OVRN) != 0 {
            s |= IRQ;
        }
        s
    }

    /// Read a register: status, or the received byte (clears RDRF and OVRN).
    pub fn read(&mut self, addr: u16) -> u8 {
        let r = self.kind.registers();
        if addr == r.status {
            self.status()
        } else if addr == r.rx {
            if self.rx_len > 0 {
                self.last = self.rx[self.rx_head];
                self.rx_head = (self.rx_head + 1) % FIFO;
                self.rx_len -= 1;
            }
            self.overrun = false;
            self.last
        } else {
            0xFF
        }
    }

    /// Write a register: control (divide, master reset, receive interrupt enable).
    pub fn write(&mut self, addr: u16, value: u8) {
        if addr != self.kind.registers().ctrl {
            return;
        }
        self.control = value;
        if self.reset() {
            self.rx_len = 0;
            self.overrun = false;
            self.in_flight = None;
            self.progress = 0;
        }
        self.retime();
    }

    /// The cartridge is pulling its interrupt line (IRQ or NMI by type).
    pub fn interrupt_pending(&self) -> bool {
        self.kind.interrupt() != Interrupt::None && self.status() & IRQ != 0
    }
}
