//! VIC-II raster and bus timing model for a SID player; no graphics renderer.
//!
//! Tune drivers only need the raster interrupt as a once-per-frame timebase
//! (`$D01A = $01`, `$D011 = $1B`, `$D012 = line`, acknowledge with
//! `STA $D019`). This models the raster counter, the 9-bit compare line,
//! the `$D019` interrupt latch and the `$D01A` mask, and stores every other
//! register so that it reads back what was written.
//!
//! Bad-line and sprite-data bus ownership stall CPU reads through RDY/AEC.
//! Graphics and sprite fetch data remain outside this timing-only model.
//! Nothing is drawn.
//!
//! The machine calls [`Vic::tick`] once per phi2 cycle (before the CIAs and
//! the CPU), routes `$D000-$D3FF` accesses to [`Vic::read`] / [`Vic::write`]
//! with `reg = addr & 0x3F`, and ORs [`Vic::interrupt`] into the CPU's IRQ
//! line together with CIA1.

/// Register indices (`address & 0x3F`) that the timing model gives meaning to.
pub mod reg {
    /// Control register 1: bit 7 = raster line bit 8 (read) / compare bit 8
    /// (write); the other bits are stored as written.
    pub const CTRL1: u8 = 0x11;
    /// Raster line bits 0-7 (read) / compare line bits 0-7 (write).
    pub const RASTER: u8 = 0x12;
    /// Interrupt latch; writing a 1 clears that bit.
    pub const IRQ_LATCH: u8 = 0x19;
    /// Interrupt enable mask.
    pub const IRQ_MASK: u8 = 0x1A;
    /// Sprite enable bits.
    pub const SPRITE_ENABLE: u8 = 0x15;
    /// Sprite vertical expansion bits.
    pub const SPRITE_Y_EXPAND: u8 = 0x17;
}

/// Raster-compare interrupt bit in `$D019` / `$D01A`.
const IRQ_RASTER: u8 = 0x01;
/// The four interrupt sources of `$D019` / `$D01A`.
const IRQ_SOURCES: u8 = 0x0F;

/// Video standard: fixes the clock and the raster geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoStandard {
    /// PAL (6569): 985 248 Hz, 312 lines of 63 cycles.
    Pal,
    /// NTSC (6567R8): 1 022 727 Hz, 263 lines of 65 cycles.
    Ntsc,
}

impl VideoStandard {
    /// Processor (phi2) clock in Hz.
    pub const fn clock_hz(self) -> u32 {
        match self {
            Self::Pal => 985_248,
            Self::Ntsc => 1_022_727,
        }
    }

    /// Raster lines per frame.
    pub const fn lines(self) -> u16 {
        match self {
            Self::Pal => 312,
            Self::Ntsc => 263,
        }
    }

    /// phi2 cycles per raster line.
    pub const fn cycles_per_line(self) -> u16 {
        match self {
            Self::Pal => 63,
            Self::Ntsc => 65,
        }
    }

    /// phi2 cycles per frame (`lines * cycles_per_line`).
    pub const fn cycles_per_frame(self) -> u32 {
        self.lines() as u32 * self.cycles_per_line() as u32
    }
}

/// The VIC-II raster and bus timing model; see the module documentation.
#[derive(Clone, Debug)]
pub struct Vic {
    std: VideoStandard,
    line: u16,
    cycle: u16,
    /// Raw register file; `$11` bit 7 and `$12` hold the compare line.
    regs: [u8; 64],
    /// `$D019` latch bits 0-3.
    latch: u8,
    /// `$D01A` mask bits 0-3.
    mask: u8,
    /// DEN seen anywhere on raster line $30 in this frame.
    den_latched: bool,
    /// Consecutive phi2 cycles with BA low; AEC follows after three cycles.
    ba_age: u8,
    /// Active sprite-data DMA, one bit per sprite.
    sprite_dma: u8,
    /// Sprite data-line counter, advanced by three bytes per unexpanded line.
    sprite_mcbase: [u8; 8],
    /// Vertical expansion advance-line state.
    sprite_advance: u8,
}

impl Vic {
    /// A VIC at raster line 0, cycle 0 with all registers zero.
    pub fn new(std: VideoStandard) -> Self {
        Self {
            std,
            line: 0,
            cycle: 0,
            regs: [0; 64],
            latch: 0,
            mask: 0,
            den_latched: false,
            ba_age: 0,
            sprite_dma: 0,
            sprite_mcbase: [0; 8],
            sprite_advance: 0xff,
        }
    }

    /// The video standard this chip was built for.
    pub fn standard(&self) -> VideoStandard {
        self.std
    }

    /// Current raster position as `(line, cycle)`.
    pub fn raster(&self) -> (u16, u16) {
        (self.line, self.cycle)
    }

    /// The 9-bit raster compare line (`$D011` bit 7 and `$D012`).
    fn compare_line(&self) -> u16 {
        (u16::from(self.regs[usize::from(reg::CTRL1)] & 0x80) << 1)
            | u16::from(self.regs[usize::from(reg::RASTER)])
    }

    /// Advance one phi2 cycle. The raster compare latches at cycle 0 of the
    /// matching line (cycle 1 on line 0), once per line.
    pub fn tick(&mut self) {
        self.cycle += 1;
        if self.cycle == self.std.cycles_per_line() {
            self.cycle = 0;
            self.line += 1;
            if self.line == self.std.lines() {
                self.line = 0;
                self.den_latched = false;
            }
        }
        if self.line == 0x30 && self.regs[usize::from(reg::CTRL1)] & 0x10 != 0 {
            self.den_latched = true;
        }
        let start_check = if self.std == VideoStandard::Pal { 55 } else { 56 };
        if self.cycle == start_check || self.cycle == start_check + 1 {
            let enabled = self.regs[usize::from(reg::SPRITE_ENABLE)];
            for sprite in 0..8 {
                let bit = 1u8 << sprite;
                if enabled & bit != 0
                    && self.regs[2 * sprite + 1] == self.line as u8
                    && self.sprite_dma & bit == 0
                {
                    self.sprite_dma |= bit;
                    self.sprite_mcbase[sprite] = 0;
                    self.sprite_advance |= bit;
                }
            }
        }
        if self.cycle == start_check + 1 {
            let expanded = self.regs[usize::from(reg::SPRITE_Y_EXPAND)];
            self.sprite_advance ^= self.sprite_dma & expanded;
            self.sprite_advance |= !expanded;
        }
        if self.cycle == 16 {
            for sprite in 0..8 {
                let bit = 1u8 << sprite;
                if self.sprite_dma & self.sprite_advance & bit != 0 {
                    self.sprite_mcbase[sprite] += 3;
                    if self.sprite_mcbase[sprite] >= 63 {
                        self.sprite_dma &= !bit;
                    }
                }
            }
        }
        let badline = self.den_latched
            && (0x30..=0xf7).contains(&self.line)
            && self.line & 7 == u16::from(self.regs[usize::from(reg::CTRL1)] & 7);
        if (badline && (12..=54).contains(&self.cycle)) || self.sprite_ba() {
            self.ba_age = self.ba_age.saturating_add(1);
        } else {
            self.ba_age = 0;
        }
        let compare_cycle = u16::from(self.line == 0);
        if self.cycle == compare_cycle && self.line == self.compare_line() {
            self.latch |= IRQ_RASTER;
        }
    }

    /// BA lead-in from VICE's 6569/6567R8 sprite-access cycle tables. Each
    /// active sprite occupies five BA-low cycles for two phi2 data fetches.
    fn sprite_ba(&self) -> bool {
        let (period, starts) = match self.std {
            VideoStandard::Pal => (63, [55, 57, 59, 61, 63, 2, 4, 6]),
            VideoStandard::Ntsc => (65, [56, 58, 60, 62, 64, 1, 3, 5]),
        };
        let cycle = if self.cycle == 0 { period } else { self.cycle };
        starts.iter().enumerate().any(|(sprite, &start)| {
            self.sprite_dma & (1 << sprite) != 0
                && (cycle + period - start) % period < 5
        })
    }

    /// RDY level from VIC BA: reads wait from bad-line cycle 12 onward.
    pub fn cpu_ready(&self) -> bool {
        self.ba_age == 0
    }

    /// AEC grants phi2 bus ownership to the CPU for the first three BA-low
    /// cycles, then gives the VIC the bus for its character-pointer accesses.
    pub fn cpu_bus_owned(&self) -> bool {
        self.ba_age < 4
    }

    /// True while an enabled interrupt source is latched (the VIC's /IRQ).
    pub fn interrupt(&self) -> bool {
        self.latch & self.mask != 0
    }

    /// Read register `reg & 0x3F`.
    ///
    /// `$11` bit 7 and `$12` return the current raster line; `$19` returns
    /// the latch with the unused bits 4-6 set, and bit 7 set while an enabled
    /// source is latched; `$1A` returns the mask with bits 4-7 set (as on
    /// hardware). Everything else reads back what was written.
    pub fn read(&self, reg: u8) -> u8 {
        let reg = reg & 0x3F;
        match reg {
            reg::CTRL1 => (self.regs[usize::from(reg)] & 0x7F) | (((self.line >> 1) & 0x80) as u8),
            reg::RASTER => (self.line & 0xFF) as u8,
            reg::IRQ_LATCH => self.latch | 0x70 | if self.interrupt() { 0x80 } else { 0 },
            reg::IRQ_MASK => self.mask | 0xF0,
            _ => self.regs[usize::from(reg)],
        }
    }

    /// Write register `reg & 0x3F`.
    ///
    /// `$11` bit 7 and `$12` set the compare line (they do not move the
    /// raster); writing 1s to `$19` clears those latch bits; `$1A` sets the
    /// mask. Everything else is stored unchanged.
    pub fn write(&mut self, reg: u8, value: u8) {
        let reg = reg & 0x3F;
        match reg {
            reg::IRQ_LATCH => self.latch &= !(value & IRQ_SOURCES),
            reg::IRQ_MASK => self.mask = value & IRQ_SOURCES,
            _ => {
                self.regs[usize::from(reg)] = value;
                if reg == reg::CTRL1 && self.line == 0x30 && value & 0x10 != 0 {
                    self.den_latched = true;
                }
            }
        }
    }
}
