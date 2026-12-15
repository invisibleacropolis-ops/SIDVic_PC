//! PSID/RSID tune file parser.
//!
//! Ported from crabsid's `sid_file.rs` (MIT, Mikael Lund). Errors are a plain
//! enum so the parser works without `std`, and the header is validated
//! against the HVSC `SID_file_format.txt` specification.

use alloc::string::String;
use alloc::vec::Vec;

/// Primary SID register base address on the C64.
const PRIMARY_SID_ADDRESS: u16 = 0xD400;

/// Header size of a version 1 file; also the minimum for any version.
const HEADER_V1: usize = 0x76;
/// Header size of a version 2+ file.
const HEADER_V2: usize = 0x7C;

const OFFSET_VERSION: usize = 0x04;
const OFFSET_DATA: usize = 0x06;
const OFFSET_LOAD: usize = 0x08;
const OFFSET_INIT: usize = 0x0A;
const OFFSET_PLAY: usize = 0x0C;
const OFFSET_SONGS: usize = 0x0E;
const OFFSET_START: usize = 0x10;
const OFFSET_SPEED: usize = 0x12;
const OFFSET_NAME: usize = 0x16;
const OFFSET_AUTHOR: usize = 0x36;
const OFFSET_RELEASED: usize = 0x56;
const OFFSET_FLAGS: usize = 0x76;
const OFFSET_START_PAGE: usize = 0x78;
const OFFSET_PAGE_LENGTH: usize = 0x79;
const OFFSET_SECOND_SID: usize = 0x7A;
const OFFSET_THIRD_SID: usize = 0x7B;

/// File family: PlaySID or Real C64 (the tune expects a real machine).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidKind {
    /// `PSID`.
    Psid,
    /// `RSID`.
    Rsid,
}

/// Video standard the tune was written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockPref {
    /// Not specified.
    Unknown,
    /// PAL.
    Pal,
    /// NTSC.
    Ntsc,
    /// Works on both.
    Any,
}

/// SID chip model the tune was written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelPref {
    /// Not specified.
    Unknown,
    /// MOS 6581.
    Mos6581,
    /// MOS 8580.
    Mos8580,
    /// Works with either.
    Any,
}

/// Why a SID file was rejected.
#[derive(Debug, PartialEq)]
pub enum SidFileError {
    /// Fewer bytes than the header needs.
    TooShort,
    /// Not `PSID` or `RSID`.
    BadMagic,
    /// Version outside 1..=4 (RSID needs 2..=4).
    BadVersion(u16),
    /// Data offset inside the header or past the end of the file.
    BadDataOffset,
    /// `songs` is 0.
    NoSongs,
    /// The payload does not fit below `$10000`.
    DataPastEnd,
    /// Load address 0 but fewer than two data bytes to take it from.
    MissingLoadAddress,
    /// A valid file that this player cannot handle (MUS data, RSID BASIC
    /// tunes) or, from `SidFile::load`, a file that could not be read.
    Unsupported(&'static str),
}

impl core::fmt::Display for SidFileError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooShort => f.write_str("file too short for a SID header"),
            Self::BadMagic => f.write_str("not a PSID/RSID file"),
            Self::BadVersion(v) => write!(f, "unsupported SID header version {v}"),
            Self::BadDataOffset => f.write_str("bad data offset"),
            Self::NoSongs => f.write_str("the file has no songs"),
            Self::DataPastEnd => f.write_str("tune data runs past $FFFF"),
            Self::MissingLoadAddress => f.write_str("missing embedded load address"),
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
        }
    }
}

impl core::error::Error for SidFileError {}

/// A parsed PSID/RSID file.
#[derive(Debug, Clone, PartialEq)]
pub struct SidFile {
    /// `PSID` or `RSID`.
    pub kind: SidKind,
    /// Header version, 1..=4.
    pub version: u16,
    /// Address the payload is loaded at (resolved if the header said 0).
    pub load_address: u16,
    /// Song init routine (PSID: the load address if the header said 0).
    pub init_address: u16,
    /// Play routine; 0 means the tune installs its own interrupt handler.
    pub play_address: u16,
    /// Number of songs, at least 1.
    pub songs: u16,
    /// Default song, 1..=`songs` (a header value of 0 or past `songs` is
    /// normalised to 1).
    pub start_song: u16,
    /// Per-song timing bitmap (bit set = CIA 1 timer, clear = vertical blank).
    pub speed: u32,
    /// Title.
    pub name: String,
    /// Composer.
    pub author: String,
    /// Release year and publisher.
    pub released: String,
    /// Raw v2+ flags word (0 for v1).
    pub flags: u16,
    /// First page (`$xx00`) of the free area the tune must not use; 0 = unspecified.
    pub start_page: u8,
    /// Number of pages in that area; `$FF` means no free space.
    pub page_length: u8,
    /// Register base of each SID: `$D400`, then the 2nd and 3rd if present.
    pub sid_addresses: Vec<u16>,
    /// Preferred model of each SID, one per entry of `sid_addresses`.
    pub sid_models: Vec<ModelPref>,
    /// Preferred video standard.
    pub clock: ClockPref,
    /// RSID "C64 BASIC" flag. RSID files that set it are rejected as
    /// unsupported, so this is always `false` on a successfully parsed file.
    pub basic: bool,
    /// Payload without the embedded 2-byte load address, if there was one.
    pub data: Vec<u8>,
}

impl SidFile {
    /// Reads and parses a file from disk. An I/O failure is reported as
    /// `Unsupported("unreadable file")`.
    #[cfg(feature = "std")]
    pub fn load(path: &std::path::Path) -> Result<Self, SidFileError> {
        let bytes =
            std::fs::read(path).map_err(|_| SidFileError::Unsupported("unreadable file"))?;
        Self::parse(&bytes)
    }

    /// Parses PSID/RSID bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self, SidFileError> {
        if bytes.len() < HEADER_V1 {
            return Err(SidFileError::TooShort);
        }
        let kind = match &bytes[0..4] {
            b"PSID" => SidKind::Psid,
            b"RSID" => SidKind::Rsid,
            _ => return Err(SidFileError::BadMagic),
        };
        let version = be16(bytes, OFFSET_VERSION);
        if !(1..=4).contains(&version) || (kind == SidKind::Rsid && version < 2) {
            return Err(SidFileError::BadVersion(version));
        }
        let header_len = if version == 1 { HEADER_V1 } else { HEADER_V2 };
        if bytes.len() < header_len {
            return Err(SidFileError::TooShort);
        }
        let data_offset = usize::from(be16(bytes, OFFSET_DATA));
        if data_offset < header_len || data_offset > bytes.len() {
            return Err(SidFileError::BadDataOffset);
        }

        let mut load_address = be16(bytes, OFFSET_LOAD);
        let mut init_address = be16(bytes, OFFSET_INIT);
        let play_address = be16(bytes, OFFSET_PLAY);
        let songs = be16(bytes, OFFSET_SONGS);
        let start_song = be16(bytes, OFFSET_START);
        let speed = u32::from_be_bytes([
            bytes[OFFSET_SPEED],
            bytes[OFFSET_SPEED + 1],
            bytes[OFFSET_SPEED + 2],
            bytes[OFFSET_SPEED + 3],
        ]);
        if songs == 0 {
            return Err(SidFileError::NoSongs);
        }
        // Real players are lenient: a start song of 0 or past the last song
        // plays song 1.
        let start_song = if start_song == 0 || start_song > songs {
            1
        } else {
            start_song
        };

        let flags = if version >= 2 {
            be16(bytes, OFFSET_FLAGS)
        } else {
            0
        };
        if flags & 1 != 0 {
            return Err(SidFileError::Unsupported("MUS"));
        }
        // Bit 1 is "PlaySID specific" for PSID and "C64 BASIC" for RSID.
        let basic = kind == SidKind::Rsid && flags & 2 != 0;
        if basic {
            return Err(SidFileError::Unsupported("RSID C64 BASIC"));
        }
        let clock = match (flags >> 2) & 3 {
            1 => ClockPref::Pal,
            2 => ClockPref::Ntsc,
            3 => ClockPref::Any,
            _ => ClockPref::Unknown,
        };

        let (start_page, page_length) = if version >= 2 {
            (bytes[OFFSET_START_PAGE], bytes[OFFSET_PAGE_LENGTH])
        } else {
            (0, 0)
        };

        // Extra SIDs. The 3rd only counts when a 2nd exists, so chip indices
        // stay aligned with the model bits.
        let second = if version >= 3 {
            extra_sid_address(bytes[OFFSET_SECOND_SID])
        } else {
            None
        };
        let third = if version >= 4 && second.is_some() {
            extra_sid_address(bytes[OFFSET_THIRD_SID]).filter(|&a| Some(a) != second)
        } else {
            None
        };
        let mut sid_addresses = alloc::vec![PRIMARY_SID_ADDRESS];
        sid_addresses.extend(second);
        sid_addresses.extend(third);

        let mut sid_models: Vec<ModelPref> = Vec::with_capacity(sid_addresses.len());
        for i in 0..sid_addresses.len() {
            let bits = if version >= 2 {
                (flags >> (4 + 2 * i)) & 3
            } else {
                0
            };
            let pref = match bits {
                1 => ModelPref::Mos6581,
                2 => ModelPref::Mos8580,
                3 => ModelPref::Any,
                _ => ModelPref::Unknown,
            };
            // An unspecified extra SID follows the first one.
            let pref = if i > 0 && pref == ModelPref::Unknown {
                sid_models[0]
            } else {
                pref
            };
            sid_models.push(pref);
        }

        let mut data = &bytes[data_offset..];
        if load_address == 0 {
            if data.len() < 2 {
                return Err(SidFileError::MissingLoadAddress);
            }
            load_address = u16::from_le_bytes([data[0], data[1]]);
            data = &data[2..];
        }
        if usize::from(load_address) + data.len() > 0x1_0000 {
            return Err(SidFileError::DataPastEnd);
        }
        if init_address == 0 && kind == SidKind::Psid {
            init_address = load_address;
        }

        Ok(Self {
            kind,
            version,
            load_address,
            init_address,
            play_address,
            songs,
            start_song,
            speed,
            name: latin1(&bytes[OFFSET_NAME..OFFSET_AUTHOR]),
            author: latin1(&bytes[OFFSET_AUTHOR..OFFSET_RELEASED]),
            released: latin1(&bytes[OFFSET_RELEASED..OFFSET_FLAGS]),
            flags,
            start_page,
            page_length,
            sid_addresses,
            sid_models,
            clock,
            basic,
            data: data.to_vec(),
        })
    }

    /// Whether `song` (1-based) is driven by a CIA 1 timer rather than the
    /// vertical blank. Songs above 32 use the speed bit of song 32.
    pub fn uses_cia(&self, song: u16) -> bool {
        let bit = u32::from(song.clamp(1, 32) - 1);
        (self.speed >> bit) & 1 != 0
    }
}

fn be16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

/// Decodes the header byte of an extra SID: address `$D000 | (byte << 4)`,
/// valid only if even and within `$42..=$7F` or `$E0..=$FE`.
fn extra_sid_address(byte: u8) -> Option<u16> {
    let valid = byte & 1 == 0 && ((0x42..=0x7F).contains(&byte) || (0xE0..=0xFE).contains(&byte));
    valid.then(|| 0xD000 | (u16::from(byte) << 4))
}

/// Decodes a NUL-terminated (or full-width) Latin-1 header string.
fn latin1(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].iter().map(|&b| char::from(b)).collect()
}
