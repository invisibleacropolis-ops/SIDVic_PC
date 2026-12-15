//! PSID/RSID parser tests. Headers are assembled in code; no HVSC files.

use sidv_c64::sid_file::{ClockPref, ModelPref, SidFile, SidFileError, SidKind};

/// Test-only header builder.
struct Hdr {
    magic: &'static [u8; 4],
    version: u16,
    data_offset: Option<u16>,
    load: u16,
    init: u16,
    play: u16,
    songs: u16,
    start: u16,
    speed: u32,
    name: Vec<u8>,
    author: Vec<u8>,
    released: Vec<u8>,
    flags: u16,
    start_page: u8,
    page_length: u8,
    sid2: u8,
    sid3: u8,
    data: Vec<u8>,
}

impl Hdr {
    fn new(magic: &'static [u8; 4], version: u16) -> Self {
        Hdr {
            magic,
            version,
            data_offset: None,
            load: 0x1000,
            init: 0x1000,
            play: 0x1003,
            songs: 1,
            start: 1,
            speed: 0,
            name: b"Name".to_vec(),
            author: b"Author".to_vec(),
            released: b"2026 Released".to_vec(),
            flags: 0,
            start_page: 0,
            page_length: 0,
            sid2: 0,
            sid3: 0,
            data: vec![0x60, 0x60, 0x60],
        }
    }

    fn psid(version: u16) -> Self {
        Self::new(b"PSID", version)
    }

    fn rsid(version: u16) -> Self {
        Self::new(b"RSID", version)
    }

    fn build(&self) -> Vec<u8> {
        let hdr_len: usize = if self.version == 1 { 0x76 } else { 0x7C };
        let mut b = vec![0u8; hdr_len];
        b[0..4].copy_from_slice(self.magic);
        b[4..6].copy_from_slice(&self.version.to_be_bytes());
        let off = self.data_offset.unwrap_or(hdr_len as u16);
        b[6..8].copy_from_slice(&off.to_be_bytes());
        b[8..10].copy_from_slice(&self.load.to_be_bytes());
        b[10..12].copy_from_slice(&self.init.to_be_bytes());
        b[12..14].copy_from_slice(&self.play.to_be_bytes());
        b[14..16].copy_from_slice(&self.songs.to_be_bytes());
        b[16..18].copy_from_slice(&self.start.to_be_bytes());
        b[18..22].copy_from_slice(&self.speed.to_be_bytes());
        b[0x16..0x16 + self.name.len()].copy_from_slice(&self.name);
        b[0x36..0x36 + self.author.len()].copy_from_slice(&self.author);
        b[0x56..0x56 + self.released.len()].copy_from_slice(&self.released);
        if self.version >= 2 {
            b[0x76..0x78].copy_from_slice(&self.flags.to_be_bytes());
            b[0x78] = self.start_page;
            b[0x79] = self.page_length;
            b[0x7A] = self.sid2;
            b[0x7B] = self.sid3;
        }
        b.extend_from_slice(&self.data);
        b
    }
}

#[test]
fn v2_psid_round_trip() {
    let mut h = Hdr::psid(2);
    h.load = 0x2000;
    h.init = 0x2000;
    h.play = 0x2009;
    h.songs = 5;
    h.start = 2;
    h.speed = 0b0101;
    h.flags = (1 << 2) | (2 << 4); // PAL, 8580
    h.start_page = 0x04;
    h.page_length = 0x10;
    h.data = (0..40u8).collect();
    let f = SidFile::parse(&h.build()).unwrap();
    assert_eq!(f.kind, SidKind::Psid);
    assert_eq!(f.version, 2);
    assert_eq!(f.load_address, 0x2000);
    assert_eq!(f.init_address, 0x2000);
    assert_eq!(f.play_address, 0x2009);
    assert_eq!(f.songs, 5);
    assert_eq!(f.start_song, 2);
    assert_eq!(f.speed, 0b0101);
    assert_eq!(f.name, "Name");
    assert_eq!(f.author, "Author");
    assert_eq!(f.released, "2026 Released");
    assert_eq!(f.flags, (1 << 2) | (2 << 4));
    assert_eq!(f.start_page, 0x04);
    assert_eq!(f.page_length, 0x10);
    assert_eq!(f.sid_addresses, vec![0xD400]);
    assert_eq!(f.sid_models, vec![ModelPref::Mos8580]);
    assert_eq!(f.clock, ClockPref::Pal);
    assert!(!f.basic);
    assert_eq!(f.data, (0..40u8).collect::<Vec<_>>());
}

#[test]
fn v1_has_no_flags_and_defaults() {
    let f = SidFile::parse(&Hdr::psid(1).build()).unwrap();
    assert_eq!(f.version, 1);
    assert_eq!(f.flags, 0);
    assert_eq!(f.clock, ClockPref::Unknown);
    assert_eq!(f.sid_models, vec![ModelPref::Unknown]);
    assert_eq!(f.sid_addresses, vec![0xD400]);
    assert_eq!(f.data, vec![0x60, 0x60, 0x60]);
}

#[test]
fn clock_bits() {
    for (bits, want) in [
        (0u16, ClockPref::Unknown),
        (1, ClockPref::Pal),
        (2, ClockPref::Ntsc),
        (3, ClockPref::Any),
    ] {
        let mut h = Hdr::psid(2);
        h.flags = bits << 2;
        assert_eq!(SidFile::parse(&h.build()).unwrap().clock, want);
    }
}

#[test]
fn model_bits_sid1() {
    for (bits, want) in [
        (0u16, ModelPref::Unknown),
        (1, ModelPref::Mos6581),
        (2, ModelPref::Mos8580),
        (3, ModelPref::Any),
    ] {
        let mut h = Hdr::psid(2);
        h.flags = bits << 4;
        assert_eq!(SidFile::parse(&h.build()).unwrap().sid_models, vec![want]);
    }
}

#[test]
fn v3_second_sid_and_models() {
    let mut h = Hdr::psid(3);
    h.sid2 = 0x42; // $D420
    h.flags = (1 << 4) | (2 << 6); // SID1 6581, SID2 8580
    let f = SidFile::parse(&h.build()).unwrap();
    assert_eq!(f.sid_addresses, vec![0xD400, 0xD420]);
    assert_eq!(f.sid_models, vec![ModelPref::Mos6581, ModelPref::Mos8580]);
}

#[test]
fn second_sid_unknown_model_inherits_first() {
    let mut h = Hdr::psid(3);
    h.sid2 = 0x50; // $D500
    h.flags = 2 << 4; // SID1 8580, SID2 unknown
    let f = SidFile::parse(&h.build()).unwrap();
    assert_eq!(f.sid_addresses, vec![0xD400, 0xD500]);
    assert_eq!(f.sid_models, vec![ModelPref::Mos8580, ModelPref::Mos8580]);
}

#[test]
fn v4_third_sid() {
    let mut h = Hdr::psid(4);
    h.sid2 = 0x42;
    h.sid3 = 0xF0; // $DF00
    h.flags = (1 << 4) | (2 << 6) | (3 << 8);
    let f = SidFile::parse(&h.build()).unwrap();
    assert_eq!(f.sid_addresses, vec![0xD400, 0xD420, 0xDF00]);
    assert_eq!(
        f.sid_models,
        vec![ModelPref::Mos6581, ModelPref::Mos8580, ModelPref::Any]
    );
}

#[test]
fn third_sid_ignored_in_v3_and_unknown_inherits() {
    let mut h = Hdr::psid(3);
    h.sid2 = 0x42;
    h.sid3 = 0x44; // reserved in v3
    let f = SidFile::parse(&h.build()).unwrap();
    assert_eq!(f.sid_addresses.len(), 2);

    let mut h = Hdr::psid(4);
    h.sid2 = 0x42;
    h.sid3 = 0x44;
    h.flags = 1 << 4;
    let f = SidFile::parse(&h.build()).unwrap();
    assert_eq!(f.sid_models, vec![ModelPref::Mos6581; 3]);
}

#[test]
fn invalid_extra_sid_bytes_mean_no_extra_sid() {
    // 0 = none, odd = invalid, $40/$80/$FF/$DE out of range.
    for b in [0x00u8, 0x43, 0x40, 0x80, 0xDE, 0xFF, 0x01] {
        let mut h = Hdr::psid(4);
        h.sid2 = b;
        let f = SidFile::parse(&h.build()).unwrap();
        assert_eq!(f.sid_addresses, vec![0xD400], "byte {b:#x}");
        assert_eq!(f.sid_models.len(), 1);
    }
    // Range edges are valid.
    for (b, addr) in [
        (0x42u8, 0xD420u16),
        (0x7E, 0xD7E0),
        (0xE0, 0xDE00),
        (0xFE, 0xDFE0),
    ] {
        let mut h = Hdr::psid(4);
        h.sid2 = b;
        let f = SidFile::parse(&h.build()).unwrap();
        assert_eq!(f.sid_addresses, vec![0xD400, addr], "byte {b:#x}");
    }
}

#[test]
fn third_sid_without_second_is_ignored() {
    let mut h = Hdr::psid(4);
    h.sid3 = 0x44;
    let f = SidFile::parse(&h.build()).unwrap();
    assert_eq!(f.sid_addresses, vec![0xD400]);
}

#[test]
fn load_address_zero_takes_first_two_data_bytes() {
    let mut h = Hdr::psid(2);
    h.load = 0;
    h.init = 0;
    h.data = vec![0x00, 0x30, 0xA9, 0x01, 0x60];
    let f = SidFile::parse(&h.build()).unwrap();
    assert_eq!(f.load_address, 0x3000);
    assert_eq!(f.init_address, 0x3000, "init 0 means load address");
    assert_eq!(f.data, vec![0xA9, 0x01, 0x60]);
}

#[test]
fn load_address_zero_with_short_data() {
    for data in [vec![], vec![0x00]] {
        let mut h = Hdr::psid(2);
        h.load = 0;
        h.data = data;
        assert_eq!(
            SidFile::parse(&h.build()),
            Err(SidFileError::MissingLoadAddress)
        );
    }
}

#[test]
fn init_zero_defaults_to_load_for_psid() {
    let mut h = Hdr::psid(2);
    h.load = 0x4000;
    h.init = 0;
    assert_eq!(SidFile::parse(&h.build()).unwrap().init_address, 0x4000);
}

#[test]
fn rsid_parses() {
    let mut h = Hdr::rsid(2);
    h.play = 0;
    let f = SidFile::parse(&h.build()).unwrap();
    assert_eq!(f.kind, SidKind::Rsid);
    assert_eq!(f.play_address, 0);
    assert!(!f.basic);
}

#[test]
fn strings_latin1_nul_padded() {
    let mut h = Hdr::psid(2);
    h.name = vec![b'C', 0xE9, b'l', 0xFC]; // Latin-1 bytes
    h.author = vec![b'x'; 32]; // full width, no NUL
    let f = SidFile::parse(&h.build()).unwrap();
    assert_eq!(f.name, "C\u{e9}l\u{fc}");
    assert_eq!(f.author, "x".repeat(32));
}

#[test]
fn data_to_exactly_end_of_memory_is_ok() {
    let mut h = Hdr::psid(2);
    h.load = 0xFFE0;
    h.init = 0xFFE0;
    h.data = vec![0xEA; 32];
    assert_eq!(SidFile::parse(&h.build()).unwrap().data.len(), 32);
}

#[test]
fn uses_cia_speed_bits() {
    let mut h = Hdr::psid(2);
    h.songs = 40;
    h.speed = 0b101 | (1 << 31);
    let f = SidFile::parse(&h.build()).unwrap();
    assert!(f.uses_cia(1));
    assert!(!f.uses_cia(2));
    assert!(f.uses_cia(3));
    assert!(!f.uses_cia(31));
    assert!(f.uses_cia(32));
    assert!(f.uses_cia(33), "songs > 32 use bit 31");
    assert!(f.uses_cia(40));
    h.speed = 0;
    let f = SidFile::parse(&h.build()).unwrap();
    assert!(!f.uses_cia(40));
}

// ---- error cases ----

#[test]
fn err_too_short() {
    let b = Hdr::psid(2).build();
    assert_eq!(SidFile::parse(&b[..50]), Err(SidFileError::TooShort));
    assert_eq!(SidFile::parse(&[]), Err(SidFileError::TooShort));
    // v2+ needs the full $7C header.
    assert_eq!(SidFile::parse(&b[..0x7B]), Err(SidFileError::TooShort));
}

#[test]
fn err_bad_magic() {
    let h = Hdr::new(b"XSID", 2);
    assert_eq!(SidFile::parse(&h.build()), Err(SidFileError::BadMagic));
}

#[test]
fn err_bad_version() {
    assert_eq!(
        SidFile::parse(&Hdr::psid(5).build()),
        Err(SidFileError::BadVersion(5))
    );
    assert_eq!(
        SidFile::parse(&Hdr::psid(0).build()),
        Err(SidFileError::BadVersion(0))
    );
    // RSID requires version >= 2.
    assert_eq!(
        SidFile::parse(&Hdr::rsid(1).build()),
        Err(SidFileError::BadVersion(1))
    );
}

#[test]
fn err_bad_data_offset() {
    let mut h = Hdr::psid(2);
    h.data_offset = Some(0x7C + 100); // past the end (only 3 data bytes)
    assert_eq!(SidFile::parse(&h.build()), Err(SidFileError::BadDataOffset));
    let mut h = Hdr::psid(2);
    h.data_offset = Some(0x10); // inside the header
    assert_eq!(SidFile::parse(&h.build()), Err(SidFileError::BadDataOffset));
}

#[test]
fn err_data_past_end() {
    let mut h = Hdr::psid(2);
    h.load = 0xFFF0;
    h.init = 0xFFF0;
    h.data = vec![0xEA; 32];
    assert_eq!(SidFile::parse(&h.build()), Err(SidFileError::DataPastEnd));
    // Also via an embedded load address.
    let mut h = Hdr::psid(2);
    h.load = 0;
    h.data = [vec![0xF0, 0xFF], vec![0xEA; 32]].concat();
    assert_eq!(SidFile::parse(&h.build()), Err(SidFileError::DataPastEnd));
}

#[test]
fn err_no_songs() {
    let mut h = Hdr::psid(2);
    h.songs = 0;
    assert_eq!(SidFile::parse(&h.build()), Err(SidFileError::NoSongs));
}

#[test]
fn start_song_out_of_range_normalised_to_1() {
    // Real players are lenient: 0 or past the last song means song 1.
    let mut h = Hdr::psid(2);
    h.songs = 2;
    h.start = 3;
    assert_eq!(SidFile::parse(&h.build()).unwrap().start_song, 1);
    h.start = 0;
    assert_eq!(SidFile::parse(&h.build()).unwrap().start_song, 1);
    h.start = 2;
    assert_eq!(SidFile::parse(&h.build()).unwrap().start_song, 2);
}

#[test]
fn errors_display() {
    assert!(!SidFileError::NoSongs.to_string().is_empty());
    assert!(SidFileError::BadVersion(7).to_string().contains('7'));
    assert!(SidFileError::Unsupported("MUS").to_string().contains("MUS"));
    let e: &dyn std::error::Error = &SidFileError::TooShort;
    assert!(e.source().is_none());
}

#[test]
fn err_unsupported_mus() {
    let mut h = Hdr::psid(2);
    h.flags = 1;
    assert_eq!(
        SidFile::parse(&h.build()),
        Err(SidFileError::Unsupported("MUS"))
    );
}

#[test]
fn err_rsid_basic_unsupported() {
    let mut h = Hdr::rsid(2);
    h.flags = 1 << 1;
    assert!(matches!(
        SidFile::parse(&h.build()),
        Err(SidFileError::Unsupported(_))
    ));
}

#[test]
fn psid_bit1_is_not_basic() {
    let mut h = Hdr::psid(2);
    h.flags = 1 << 1; // PlaySID-specific for PSID
    let f = SidFile::parse(&h.build()).unwrap();
    assert!(!f.basic);
}

#[test]
#[cfg(feature = "std")]
fn load_from_file() {
    let dir = std::env::temp_dir().join("sidv_c64_sid_file_test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.sid");
    std::fs::write(&path, Hdr::psid(2).build()).unwrap();
    let f = SidFile::load(&path).unwrap();
    assert_eq!(f.name, "Name");
    assert!(SidFile::load(&dir.join("missing.sid")).is_err());
}
