//! Tune loader: builds a [`Machine`] for a [`SidFile`], loads the payload and
//! the in-RAM [`driver`](crate::driver), and watches the tune as it runs.
//!
//! # How the CPU is started
//!
//! The CPU registers are set directly, as a reset would leave them, rather
//! than through a reset sequence (the stub's `$FFFC` vector points at its
//! `JMP $FCE2` spin): PC = driver start, SP = `$FF`, I set, A = X = Y = 0. The
//! first tick fetches the driver's `SEI`. Everything after that is the 6510
//! executing the driver from RAM; init's `RTS` returns into the driver.
//!
//! # Defaults
//!
//! The video standard comes from the file's clock (NTSC → NTSC, otherwise
//! PAL) and each SID's model from the file (8580 → 8580, otherwise 6581,
//! through [`ChipConfig::new`]); [`TuneOptions`] overrides either.
//!
//! # Driver variants
//!
//! - PSID with a play address: `$01 = psid_iomap(init)` for init and
//!   `psid_iomap(play)` for play; CIA1 timer A is programmed (`$4025` PAL,
//!   `$4295` NTSC) and running before init; play is called from the raster
//!   interrupt, or from the timer interrupt when the song's speed bit is set.
//! - PSID with play address 0: as above up to `JSR init` (the timer is still
//!   running before init, `$01` still follows the init address), then the
//!   driver idles: the tune owns its interrupts.
//! - RSID: the post-reset KERNAL environment, started as BASIC `SYS` would:
//!   `$01 = $37`, CIA1 timer A at the 60 Hz latch, running, with its
//!   interrupt enabled, `$0314` at the stub's `$EA31` (seeded by
//!   [`Memory::new`](crate::Memory::new)), and I clear when init is called;
//!   the driver idles (I clear) after `JSR init`. The tune's own handler, or
//!   the stub's default one, takes the interrupts.
//!
//! # Driver placement
//!
//! `start_page == $FF` means the tune leaves no free page:
//! [`TuneError::NoFreePage`]. A non-zero `start_page` with `page_length >= 1`
//! is used when it lies in `$04-$CF` and does not overlap the payload;
//! otherwise (and when `start_page` is 0) the driver goes into the lowest
//! page of `$04-$CF` that does not overlap `[load, load + len)` (the screen
//! at `$04-$07` is allowed, `$00-$03` never). No such page:
//! [`TuneError::NoFreePage`].
//!
//! # Watchdog
//!
//! [`Tune::run`] checks after every cycle and records each event at most
//! once (see [`TuneEvent`]):
//! - [`InitReturned`](TuneEvent::InitReturned) when the CPU reaches the
//!   driver code after `JSR init`;
//! - [`InitDidNotReturn`](TuneEvent::InitDidNotReturn) if that has not
//!   happened after 100 frames (information only; for an RSID whose init
//!   never returns this is normal);
//! - [`Jammed`](TuneEvent::Jammed) when the CPU executes a JAM opcode;
//! - [`PlayOverrun`](TuneEvent::PlayOverrun) when, for 5 consecutive
//!   interrupts, the next one fell due while the driver's `JSR play` was still
//!   running. An interrupt falls due when the IRQ line (VIC or CIA1) rises;
//!   while it stays asserted during play (the source is latched and not yet
//!   acknowledged), another one falls due every frame.

use alloc::vec::Vec;

use sidv_core::{ChipConfig, ChipModel};

use crate::cpu::{FLAG_I, FLAG_U};
use crate::driver::{self, DriverParams, Labels, Timing};
use crate::machine::{Machine, MachineConfig};
use crate::sid_bus::{SidSlot, valid_sid_base};
use crate::sid_file::{ClockPref, ModelPref, SidFile, SidFileError, SidKind};
use crate::vic::VideoStandard;

/// Frames without init returning before [`TuneEvent::InitDidNotReturn`].
const INIT_TIMEOUT_FRAMES: u32 = 100;
/// Consecutive overrun interrupts before [`TuneEvent::PlayOverrun`].
const OVERRUN_FRAMES: u32 = 5;
/// CIA1 timer A latch for 60 Hz play calls on PAL.
const CIA_LATCH_PAL: u16 = 0x4025;
/// CIA1 timer A latch for 60 Hz play calls on NTSC.
const CIA_LATCH_NTSC: u16 = 0x4295;
/// `$01` for RSID init: the C64's power-on banking.
const DEFAULT_IOMAP: u8 = 0x37;
/// Lowest and highest page the driver may be placed in automatically.
const FIRST_DRIVER_PAGE: u8 = 0x04;
const LAST_DRIVER_PAGE: u8 = 0xCF;

/// How to load a tune; `Default` takes everything from the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TuneOptions {
    /// Song to play, 1-based; `None` is the file's start song.
    pub song: Option<u16>,
    /// Video standard; `None` follows the file's clock.
    pub video: Option<VideoStandard>,
    /// Chip of SID slot `i` (`models[i]`); slots without an entry follow the
    /// file. The clock is always replaced by the video standard's.
    pub models: Vec<ChipConfig>,
}

/// Why a tune could not be loaded.
#[derive(Debug, PartialEq)]
pub enum TuneError {
    /// A chip override is invalid before construction.
    Configuration(sidv_core::ConfigError),
    /// The file did not parse.
    File(SidFileError),
    /// The requested song is 0 or past the last song.
    SongOutOfRange {
        /// Requested song.
        song: u16,
        /// Songs in the file.
        songs: u16,
    },
    /// No page is free for the driver.
    NoFreePage,
    /// A valid file this player cannot run.
    Unsupported(&'static str),
}

impl From<SidFileError> for TuneError {
    fn from(e: SidFileError) -> Self {
        Self::File(e)
    }
}

impl core::fmt::Display for TuneError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Configuration(e) => write!(f, "chip configuration: {e}"),
            Self::File(e) => write!(f, "bad SID file: {e}"),
            Self::SongOutOfRange { song, songs } => {
                write!(f, "song {song} out of range (the file has {songs})")
            }
            Self::NoFreePage => f.write_str("no free memory page for the player driver"),
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
        }
    }
}

impl core::error::Error for TuneError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::File(e) => Some(e),
            _ => None,
        }
    }
}

/// Something the watchdog noticed; see the module documentation.
#[derive(Clone, Debug, PartialEq)]
pub enum TuneEvent {
    /// Init returned into the driver at this machine cycle.
    InitReturned {
        /// [`Machine::cycle`] when the driver's post-init code was reached.
        cycle: u64,
    },
    /// Init had not returned after this many frames.
    InitDidNotReturn {
        /// Frames run.
        after_frames: u32,
    },
    /// The CPU executed a JAM opcode.
    Jammed {
        /// Address of the JAM opcode.
        pc: u16,
        /// [`Machine::cycle`] when it was noticed.
        cycle: u64,
    },
    /// Play was still running when the next interrupt fell due, this many
    /// times in a row.
    PlayOverrun {
        /// Consecutive overruns.
        frames: u32,
    },
}

/// A loaded tune: the machine, running the driver.
pub struct Tune {
    /// The machine. Its CPU starts at the driver.
    pub machine: Machine,
    /// The file the tune came from.
    pub file: SidFile,
    /// Song being played, 1-based.
    pub song: u16,
    /// Page holding the driver (always `Some` in this version).
    pub driver_page: Option<u8>,
    config: MachineConfig,
    labels: Labels,
    frame_cycles: u64,
    events: Vec<TuneEvent>,
    init_returned: bool,
    init_timeout_seen: bool,
    jam_seen: bool,
    overrun_seen: bool,
    /// The driver's `JSR play` is running.
    in_play: bool,
    /// IRQ line level after the previous cycle.
    irq_line: bool,
    /// Cycle the last interrupt fell due.
    last_due: u64,
    /// Consecutive interrupts that fell due during play.
    overruns: u32,
}

impl Tune {
    /// Build the machine for `file` and position the CPU at the driver.
    /// Nothing runs until [`run`](Self::run).
    pub fn load(file: SidFile, opts: &TuneOptions) -> Result<Self, TuneError> {
        let song = opts.song.unwrap_or(file.start_song);
        if song == 0 || song > file.songs {
            return Err(TuneError::SongOutOfRange { song, songs: file.songs });
        }
        let video = opts.video.unwrap_or(match file.clock {
            ClockPref::Ntsc => VideoStandard::Ntsc,
            _ => VideoStandard::Pal,
        });
        let config = MachineConfig { video, sids: sid_slots(&file, &opts.models)? };
        if opts.models.len() > 8 { return Err(TuneError::Unsupported("chip override count exceeds 8")); }
        for slot in &config.sids { sidv_core::CheckedConfig::validate_render(&slot.chip).map_err(TuneError::Configuration)?; }
        let page = driver_page(&file)?;

        let rsid = file.kind == SidKind::Rsid;
        let timing = if rsid || file.play_address == 0 {
            Timing::None
        } else if file.uses_cia(song) {
            Timing::Cia
        } else {
            Timing::Vbi
        };
        let params = DriverParams {
            init: file.init_address,
            play: file.play_address,
            // A byte, as on the real driver: songs past 256 wrap.
            song_index: (song - 1) as u8,
            init_iomap: if rsid { DEFAULT_IOMAP } else { psid_iomap(file.init_address) },
            play_iomap: psid_iomap(file.play_address),
            cia_latch: Some(match video {
                VideoStandard::Pal => CIA_LATCH_PAL,
                VideoStandard::Ntsc => CIA_LATCH_NTSC,
            }),
            kernal_irq: rsid,
            timing,
        };
        let code = driver::build(page, &params);
        let labels = driver::labels(page, &params);

        let mut machine = Machine::new(&config);
        let ram = machine.mem.ram_mut();
        let load = usize::from(file.load_address);
        ram[load..load + file.data.len()].copy_from_slice(&file.data);
        let base = usize::from(labels.start);
        ram[base..base + code.len()].copy_from_slice(&code);
        let regs = &mut machine.cpu.regs;
        regs.pc = labels.start;
        regs.sp = 0xFF;
        regs.p = FLAG_I | FLAG_U;

        Ok(Self {
            machine,
            file,
            song,
            driver_page: Some(page),
            config,
            labels,
            frame_cycles: u64::from(video.cycles_per_frame()),
            events: Vec::with_capacity(4), // Each of the four watchdog kinds is reported once.
            init_returned: false,
            init_timeout_seen: false,
            jam_seen: false,
            overrun_seen: false,
            in_play: false,
            irq_line: false,
            last_due: 0,
            overruns: 0,
        })
    }

    /// Run the machine for `cycles` cycles, watching the tune after each one.
    pub fn run(&mut self, cycles: u64) {
        for _ in 0..cycles {
            self.machine.tick();
            self.watch();
        }
    }

    /// Events recorded so far, oldest first.
    pub fn events(&self) -> &[TuneEvent] {
        &self.events
    }

    /// The configuration the machine was built from (video standard and SID
    /// slots; each chip's clock is replaced by the video standard's).
    pub fn config(&self) -> &MachineConfig {
        &self.config
    }

    /// The watchdog's per-cycle check.
    fn watch(&mut self) {
        let m = &self.machine;
        let now = m.cycle();

        if !self.jam_seen
            && let Some(pc) = m.cpu.jammed()
        {
            self.jam_seen = true;
            self.events.push(TuneEvent::Jammed { pc, cycle: now });
        }

        if m.cpu.at_instruction_boundary() {
            let pc = m.cpu.regs.pc;
            if !self.init_returned && pc == self.labels.init_return {
                self.init_returned = true;
                self.events.push(TuneEvent::InitReturned { cycle: now });
            }
            if Some(pc) == self.labels.play_call {
                self.in_play = true;
            } else if Some(pc) == self.labels.play_return {
                self.in_play = false;
            }
        }

        if !self.init_returned
            && !self.init_timeout_seen
            && now >= u64::from(INIT_TIMEOUT_FRAMES) * self.frame_cycles
        {
            self.init_timeout_seen = true;
            self.events.push(TuneEvent::InitDidNotReturn { after_frames: INIT_TIMEOUT_FRAMES });
        }

        if self.labels.play_call.is_some() && !self.overrun_seen {
            let line = m.vic.interrupt() || m.cia1.interrupt();
            let rose = line && !self.irq_line;
            let still_due = line && self.in_play && now - self.last_due >= self.frame_cycles;
            self.irq_line = line;
            if rose || still_due {
                self.last_due = now;
                if self.in_play {
                    self.overruns += 1;
                    if self.overruns == OVERRUN_FRAMES {
                        self.overrun_seen = true;
                        self.events.push(TuneEvent::PlayOverrun { frames: self.overruns });
                    }
                } else {
                    self.overruns = 0;
                }
            }
        }
    }
}

/// SID slots for `file`: its addresses, with `models[i]` or the file's model.
fn sid_slots(file: &SidFile, models: &[ChipConfig]) -> Result<Vec<SidSlot>, TuneError> {
    for (i, &base) in file.sid_addresses.iter().enumerate().skip(1) {
        if !valid_sid_base(base) || file.sid_addresses[..i].contains(&base) {
            return Err(TuneError::Unsupported("SID address"));
        }
    }
    Ok(file
        .sid_addresses
        .iter()
        .zip(&file.sid_models)
        .enumerate()
        .map(|(i, (&base, &pref))| {
            let chip = models.get(i).copied().unwrap_or_else(|| {
                ChipConfig::new(match pref {
                    ModelPref::Mos8580 => ChipModel::Mos8580,
                    _ => ChipModel::Mos6581,
                })
            });
            SidSlot { base, chip }
        })
        .collect())
}

/// The page the driver goes into; see the module documentation.
fn driver_page(file: &SidFile) -> Result<u8, TuneError> {
    if file.start_page == 0xFF {
        return Err(TuneError::NoFreePage);
    }
    let lo = u32::from(file.load_address);
    let hi = lo + file.data.len() as u32;
    let free = |page: u8| {
        let start = u32::from(page) << 8;
        start + 0x100 <= lo || start >= hi
    };
    let range = FIRST_DRIVER_PAGE..=LAST_DRIVER_PAGE;
    if file.start_page != 0
        && file.page_length >= 1
        && range.contains(&file.start_page)
        && free(file.start_page)
    {
        return Ok(file.start_page);
    }
    range.into_iter().find(|&p| free(p)).ok_or(TuneError::NoFreePage)
}

/// The `$01` banking a PSID's code at `addr` needs (crabsid's `psid_iomap`,
/// after libsidplayfp's psiddrv): `$37` below `$A000`, `$36` for the BASIC
/// area, `$35` for `$C000-$CFFF` and the KERNAL area (KERNAL out, I/O in),
/// `$34` for the I/O area (all RAM).
pub const fn psid_iomap(addr: u16) -> u8 {
    match addr {
        0x0000..=0x9FFF => 0x37,
        0xA000..=0xBFFF => 0x36,
        0xC000..=0xCFFF => 0x35,
        0xD000..=0xDFFF => 0x34,
        0xE000..=0xFFFF => 0x35,
    }
}
