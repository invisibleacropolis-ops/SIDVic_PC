//! Tune loader and the in-RAM PSID driver. Every tune is synthetic: a PSID or
//! RSID header assembled here around hand-assembled 6502 code.

use sidv_c64::sid_file::SidFile;
use sidv_c64::tune::{Tune, TuneError, TuneEvent, TuneOptions, psid_iomap};
use sidv_c64::{SidWrite, VideoStandard};

const LOAD: u16 = 0x1000;
const PAL_FRAME: u64 = 19_656;
const NTSC_FRAME: u64 = 17_095;
/// Intervals measured per period test: at least 50, and a multiple of 3 so
/// that the IRQ-latency jitter of the driver's 3-cycle `JMP idle` loop (which
/// repeats every 3 frames on NTSC) cancels out of the span.
const INTERVALS: usize = 60;

/// `INC $FB : LDA $FB : STA $D400 : RTS`: an incrementing counter to `$D400`.
const PLAY_COUNTER: [u8; 8] = [0xE6, 0xFB, 0xA5, 0xFB, 0x8D, 0x00, 0xD4, 0x60];
/// `RTS`.
const INIT_RTS: [u8; 1] = [0x60];

/// A version 2 header (`$7C` bytes) followed by `data`, loaded at `load`.
fn file(magic: &[u8; 4], load: u16, init: u16, play: u16, speed: u32, songs: u16, data: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 0x7C];
    b[0..4].copy_from_slice(magic);
    b[4..6].copy_from_slice(&2u16.to_be_bytes());
    b[6..8].copy_from_slice(&0x7Cu16.to_be_bytes());
    b[8..10].copy_from_slice(&load.to_be_bytes());
    b[10..12].copy_from_slice(&init.to_be_bytes());
    b[12..14].copy_from_slice(&play.to_be_bytes());
    b[14..16].copy_from_slice(&songs.to_be_bytes());
    b[16..18].copy_from_slice(&1u16.to_be_bytes());
    b[18..22].copy_from_slice(&speed.to_be_bytes());
    b.extend_from_slice(data);
    b
}

/// A PSID at `$1000`: `init` first, `play` right after it.
fn psid(init: &[u8], play: &[u8], speed: u32, songs: u16) -> Vec<u8> {
    let play_addr = LOAD + init.len() as u16;
    file(b"PSID", LOAD, LOAD, play_addr, speed, songs, &[init, play].concat())
}

/// Set the v2 flags word.
fn set_flags(bytes: &mut [u8], flags: u16) {
    bytes[0x76..0x78].copy_from_slice(&flags.to_be_bytes());
}

/// Set the v2 free-page range.
fn set_pages(bytes: &mut [u8], start_page: u8, page_length: u8) {
    bytes[0x78] = start_page;
    bytes[0x79] = page_length;
}

/// Flags for an NTSC tune.
const FLAGS_NTSC: u16 = 2 << 2;

fn try_load(bytes: &[u8], opts: &TuneOptions) -> Result<Tune, TuneError> {
    Tune::load(SidFile::parse(bytes).expect("valid test file"), opts)
}

/// Load with the write log on.
fn load(bytes: &[u8], opts: &TuneOptions) -> Tune {
    let mut t = try_load(bytes, opts).expect("tune loads");
    t.machine.set_write_log(true);
    t
}

fn load_default(bytes: &[u8]) -> Tune {
    load(bytes, &TuneOptions::default())
}

/// Writes to register `reg` of SID 0 in `log`.
fn writes_to(log: &[SidWrite], reg: u8) -> Vec<SidWrite> {
    log.iter().filter(|w| w.sid == 0 && w.reg == reg).copied().collect()
}

/// Run until `INTERVALS + 1` writes to `$D400` were seen and check the
/// interval between consecutive ones: the mean over the span exactly
/// `period`, each interval within ±3 cycles. Returns the intervals.
fn assert_play_period(t: &mut Tune, period: u64) -> Vec<u64> {
    t.run(period * (INTERVALS as u64 + 4));
    let writes = writes_to(&t.machine.take_write_log(), 0);
    assert!(writes.len() > INTERVALS, "only {} play writes", writes.len());
    let w = &writes[..=INTERVALS];
    for (i, pair) in w.windows(2).enumerate() {
        assert_eq!(pair[1].value, pair[0].value.wrapping_add(1), "counter step {i}");
    }
    let intervals: Vec<u64> = w.windows(2).map(|p| p[1].cycle - p[0].cycle).collect();
    let span = w[INTERVALS].cycle - w[0].cycle;
    assert_eq!(span, period * INTERVALS as u64, "mean interval, intervals {intervals:?}");
    for (i, &iv) in intervals.iter().enumerate() {
        assert!(iv.abs_diff(period) <= 3, "interval {i} = {iv}, want {period} ± 3");
    }
    intervals
}

#[test]
fn vbi_play_period_pal() {
    let mut t = load_default(&psid(&INIT_RTS, &PLAY_COUNTER, 0, 1));
    assert_eq!(t.machine.vic.standard(), VideoStandard::Pal);
    let iv = assert_play_period(&mut t, PAL_FRAME);
    println!("PAL VBI intervals: min {} max {} first {:?}", iv.iter().min().unwrap(), iv.iter().max().unwrap(), &iv[..9]);
    assert!(t.events().iter().any(|e| matches!(e, TuneEvent::InitReturned { .. })));
}

#[test]
fn vbi_play_period_ntsc() {
    let mut b = psid(&INIT_RTS, &PLAY_COUNTER, 0, 1);
    set_flags(&mut b, FLAGS_NTSC);
    let mut t = load_default(&b);
    assert_eq!(t.machine.vic.standard(), VideoStandard::Ntsc);
    let iv = assert_play_period(&mut t, NTSC_FRAME);
    println!("NTSC VBI intervals: min {} max {}", iv.iter().min().unwrap(), iv.iter().max().unwrap());
}

#[test]
fn video_option_overrides_file_clock() {
    let mut b = psid(&INIT_RTS, &PLAY_COUNTER, 0, 1);
    set_flags(&mut b, FLAGS_NTSC);
    let opts = TuneOptions { video: Some(VideoStandard::Pal), ..TuneOptions::default() };
    let mut t = load(&b, &opts);
    assert_play_period(&mut t, PAL_FRAME);
}

#[test]
fn cia_play_period() {
    let mut t = load_default(&psid(&INIT_RTS, &PLAY_COUNTER, 1, 1));
    let iv = assert_play_period(&mut t, 0x4025 + 1);
    assert_eq!(0x4025 + 1, 16_422);
    println!("PAL CIA intervals: min {} max {}", iv.iter().min().unwrap(), iv.iter().max().unwrap());
}

#[test]
fn cia_play_period_ntsc() {
    let mut b = psid(&INIT_RTS, &PLAY_COUNTER, 1, 1);
    set_flags(&mut b, FLAGS_NTSC);
    let mut t = load_default(&b);
    assert_play_period(&mut t, 0x4295 + 1);
}

/// `STA $D401 : RTS`.
const INIT_STORE_A: [u8; 4] = [0x8D, 0x01, 0xD4, 0x60];

#[test]
fn init_receives_song_minus_one() {
    let b = psid(&INIT_STORE_A, &PLAY_COUNTER, 0, 3);
    let mut t = load(&b, &TuneOptions { song: Some(3), ..TuneOptions::default() });
    assert_eq!(t.song, 3);
    t.run(PAL_FRAME);
    let log = t.machine.take_write_log();
    assert_eq!(log[0], SidWrite { cycle: log[0].cycle, sid: 0, reg: 1, value: 2 });

    // No song given: the file's start song (1), so A = 0.
    let mut t = load_default(&b);
    assert_eq!(t.song, 1);
    t.run(PAL_FRAME);
    assert_eq!(writes_to(&t.machine.take_write_log(), 1)[0].value, 0);

    for song in [0, 4] {
        let r = try_load(&b, &TuneOptions { song: Some(song), ..TuneOptions::default() });
        assert_eq!(r.err(), Some(TuneError::SongOutOfRange { song, songs: 3 }));
    }
}

#[test]
fn speed_bit_is_per_song() {
    // Song 1 VBI, song 2 CIA.
    let b = psid(&INIT_RTS, &PLAY_COUNTER, 0b10, 2);
    let mut t = load(&b, &TuneOptions { song: Some(2), ..TuneOptions::default() });
    assert_play_period(&mut t, 16_422);
    let mut t = load(&b, &TuneOptions { song: Some(1), ..TuneOptions::default() });
    assert_play_period(&mut t, PAL_FRAME);
}

#[test]
fn init_may_reprogram_cia() {
    // LDA #$00 : STA $DC04 : LDA #$20 : STA $DC05 : RTS
    let init = [0xA9, 0x00, 0x8D, 0x04, 0xDC, 0xA9, 0x20, 0x8D, 0x05, 0xDC, 0x60];
    let mut t = load_default(&psid(&init, &PLAY_COUNTER, 1, 1));
    assert_play_period(&mut t, 8193);
}

/// RSID init at `$1000`: installs `irq` at `$0314`, runs CIA1 timer A with
/// latch `$0FFE` and its interrupt enabled, CLI, then `RTS` (or loops forever
/// with `JMP *` when `loops`). `irq` writes the counter to `$D400`, acks
/// `$DC0D` and leaves through `JMP $EA31`.
fn rsid(loops: bool) -> Vec<u8> {
    let init_len: u16 = if loops { 35 } else { 33 };
    let irq = LOAD + init_len;
    let [irq_lo, irq_hi] = irq.to_le_bytes();
    let mut code = vec![
        0x78, //                 SEI
        0xA9, irq_lo, //         LDA #<irq
        0x8D, 0x14, 0x03, //     STA $0314
        0xA9, irq_hi, //         LDA #>irq
        0x8D, 0x15, 0x03, //     STA $0315
        0xA9, 0xFE, //           LDA #$FE
        0x8D, 0x04, 0xDC, //     STA $DC04
        0xA9, 0x0F, //           LDA #$0F
        0x8D, 0x05, 0xDC, //     STA $DC05
        0xA9, 0x11, //           LDA #$11
        0x8D, 0x0E, 0xDC, //     STA $DC0E   force load, start
        0xA9, 0x81, //           LDA #$81
        0x8D, 0x0D, 0xDC, //     STA $DC0D   timer A IRQ on
        0x58, //                 CLI
    ];
    if loops {
        let [lo, hi] = (LOAD + 32).to_le_bytes();
        code.extend_from_slice(&[0x4C, lo, hi]); // JMP *
    } else {
        code.push(0x60); // RTS
    }
    assert_eq!(code.len(), usize::from(init_len));
    code.extend_from_slice(&[
        0xE6, 0xFB, //       INC $FB
        0xA5, 0xFB, //       LDA $FB
        0x8D, 0x00, 0xD4, // STA $D400
        0xAD, 0x0D, 0xDC, // LDA $DC0D
        0x4C, 0x31, 0xEA, // JMP $EA31
    ]);
    file(b"RSID", LOAD, LOAD, 0, 0, 1, &code)
}

#[test]
fn rsid_runs_own_irq() {
    let mut t = load_default(&rsid(false));
    assert_play_period(&mut t, 0x0FFE + 1);
    assert!(t.events().iter().any(|e| matches!(e, TuneEvent::InitReturned { .. })));

    // Init never returns: reported once after 100 frames, IRQs keep going.
    let mut t = load_default(&rsid(true));
    t.run(PAL_FRAME * 99);
    assert!(t.events().is_empty(), "{:?}", t.events());
    t.run(PAL_FRAME * 2);
    assert_eq!(t.events(), &[TuneEvent::InitDidNotReturn { after_frames: 100 }]);
    t.machine.take_write_log();
    assert_play_period(&mut t, 0x0FFE + 1);
    assert_eq!(t.events().len(), 1, "recorded once");
}

/// RSID whose init only hooks `$0314` and returns (no CIA programming, no
/// CLI): it relies on the KERNAL's post-reset 60 Hz timer A interrupt. The
/// handler writes the counter to `$D400` and leaves through `JMP $EA31`.
fn rsid_hook_only() -> Vec<u8> {
    let irq = LOAD + 11;
    let [irq_lo, irq_hi] = irq.to_le_bytes();
    let code = [
        0xA9, irq_lo, //     LDA #<irq
        0x8D, 0x14, 0x03, // STA $0314
        0xA9, irq_hi, //     LDA #>irq
        0x8D, 0x15, 0x03, // STA $0315
        0x60, //             RTS
        0xE6, 0xFB, //       irq: INC $FB
        0xA5, 0xFB, //       LDA $FB
        0x8D, 0x00, 0xD4, // STA $D400
        0x4C, 0x31, 0xEA, // JMP $EA31   (the stub acks $DC0D)
    ];
    file(b"RSID", LOAD, LOAD, 0, 0, 1, &code)
}

#[test]
fn rsid_gets_kernal_default_irq() {
    let mut t = load_default(&rsid_hook_only());
    let iv = assert_play_period(&mut t, 0x4025 + 1);
    println!("RSID default IRQ PAL: min {} max {}", iv.iter().min().unwrap(), iv.iter().max().unwrap());
    assert!(t.events().iter().any(|e| matches!(e, TuneEvent::InitReturned { .. })));

    let mut b = rsid_hook_only();
    set_flags(&mut b, FLAGS_NTSC);
    let mut t = load_default(&b);
    assert_eq!(t.machine.vic.standard(), VideoStandard::Ntsc);
    let iv = assert_play_period(&mut t, 0x4295 + 1);
    println!("RSID default IRQ NTSC: min {} max {}", iv.iter().min().unwrap(), iv.iter().max().unwrap());
}

#[test]
fn psid_init_did_not_return() {
    // JMP $1000
    let mut t = load_default(&psid(&[0x4C, 0x00, 0x10], &PLAY_COUNTER, 0, 1));
    t.run(PAL_FRAME * 101);
    assert_eq!(t.events(), &[TuneEvent::InitDidNotReturn { after_frames: 100 }]);
    assert!(writes_to(&t.machine.take_write_log(), 0).is_empty(), "play never ran");
}

/// Long enough for 10 VBI play calls: the first comes at raster line 0 of
/// the second frame, after init.
const TEN_PLAYS: u64 = PAL_FRAME * 10 + PAL_FRAME / 2;

/// A tune of exactly 256 bytes at `$1000`: init `RTS`, the counter play
/// routine, `$EA` padding.
fn page_tune() -> Vec<u8> {
    let mut data = [&INIT_RTS[..], &PLAY_COUNTER[..]].concat();
    data.resize(0x100, 0xEA);
    data
}

#[test]
fn driver_avoids_tune() {
    let data = page_tune();
    let b = file(b"PSID", LOAD, LOAD, LOAD + 1, 0, 1, &data);
    let mut t = load_default(&b);
    let page = t.driver_page.expect("a driver page");
    assert!((0x04..=0xCF).contains(&page), "page ${page:02X}");
    assert_ne!(page, 0x10, "driver inside the tune");
    assert_eq!(page, 0x04, "lowest free page");
    t.run(TEN_PLAYS);
    assert_eq!(&t.machine.mem.ram()[0x1000..0x1100], &data[..], "tune bytes changed");
    assert_eq!(writes_to(&t.machine.take_write_log(), 0).len(), 10);

    // A tune covering $0400-$04FF pushes the driver to $05.
    let b = file(b"PSID", 0x0400, 0x0400, 0x0401, 0, 1, &data);
    assert_eq!(load_default(&b).driver_page, Some(0x05));

    // The file's free range is honoured.
    let mut b = file(b"PSID", LOAD, LOAD, LOAD + 1, 0, 1, &data);
    set_pages(&mut b, 0xC0, 0x01);
    let mut t = load_default(&b);
    assert_eq!(t.driver_page, Some(0xC0));
    t.run(TEN_PLAYS);
    assert_eq!(writes_to(&t.machine.take_write_log(), 0).len(), 10);
}

#[test]
fn no_free_page() {
    let mut data = vec![0xEA; 0xD000 - 0x0400];
    data[0] = 0x60;
    let b = file(b"PSID", 0x0400, 0x0400, 0x0401, 0, 1, &data);
    assert_eq!(try_load(&b, &TuneOptions::default()).err(), Some(TuneError::NoFreePage));

    let mut b = psid(&INIT_RTS, &PLAY_COUNTER, 0, 1);
    set_pages(&mut b, 0xFF, 0x00);
    assert_eq!(try_load(&b, &TuneOptions::default()).err(), Some(TuneError::NoFreePage));
}

#[test]
fn banking_for_high_tunes() {
    let init = [
        0xA5, 0x01, //       LDA $01
        0x8D, 0x01, 0xD4, // STA $D401
        0x60, //             RTS
    ];
    let play = [
        0xA5, 0x01, //       LDA $01
        0x8D, 0x02, 0xD4, // STA $D402
        0xE6, 0xFB, //       INC $FB
        0xA5, 0xFB, //       LDA $FB
        0x8D, 0x00, 0xD4, // STA $D400
        0x60, //             RTS
    ];
    let b = file(b"PSID", 0xE000, 0xE000, 0xE006, 0, 1, &[&init[..], &play[..]].concat());
    let mut t = load_default(&b);
    t.run(TEN_PLAYS);
    let log = t.machine.take_write_log();
    let at_init = writes_to(&log, 1);
    assert_eq!(at_init.len(), 1, "init ran from RAM");
    assert_eq!(at_init[0].value & 0x07, 0x05, "$01 at init");
    let at_play = writes_to(&log, 2);
    assert_eq!(at_play.len(), 10, "play ran from RAM every frame");
    assert!(at_play.iter().all(|w| w.value & 0x07 == 0x05), "$01 at play");
    assert_eq!(writes_to(&log, 0).len(), 10);
}

#[test]
fn psid_iomap_ranges() {
    assert_eq!(psid_iomap(0x0000), 0x37);
    assert_eq!(psid_iomap(0x9FFF), 0x37);
    assert_eq!(psid_iomap(0xA000), 0x36);
    assert_eq!(psid_iomap(0xBFFF), 0x36);
    assert_eq!(psid_iomap(0xC000), 0x35);
    assert_eq!(psid_iomap(0xCFFF), 0x35);
    assert_eq!(psid_iomap(0xD000), 0x34);
    assert_eq!(psid_iomap(0xDFFF), 0x34);
    assert_eq!(psid_iomap(0xE000), 0x35);
    assert_eq!(psid_iomap(0xFFFF), 0x35);
}

#[test]
fn jammed_is_reported_once() {
    // Play is a JAM opcode.
    let b = psid(&INIT_RTS, &[0x02], 0, 1);
    let mut t = load_default(&b);
    t.run(PAL_FRAME * 3);
    let jams: Vec<_> = t.events().iter().filter(|e| matches!(e, TuneEvent::Jammed { .. })).collect();
    assert_eq!(jams.len(), 1, "{:?}", t.events());
    assert!(matches!(jams[0], TuneEvent::Jammed { pc: 0x1001, .. }), "{jams:?}");
}

#[test]
fn play_overrun_after_five_frames() {
    // Play never returns: JMP $1001.
    let b = psid(&INIT_RTS, &[0x4C, 0x01, 0x10], 0, 1);
    let mut t = load_default(&b);
    t.run(PAL_FRAME * 5);
    assert!(!t.events().iter().any(|e| matches!(e, TuneEvent::PlayOverrun { .. })));
    t.run(PAL_FRAME * 2);
    let overruns: Vec<_> =
        t.events().iter().filter(|e| matches!(e, TuneEvent::PlayOverrun { .. })).collect();
    assert_eq!(overruns, [&TuneEvent::PlayOverrun { frames: 5 }]);
    t.run(TEN_PLAYS);
    assert_eq!(t.events().iter().filter(|e| matches!(e, TuneEvent::PlayOverrun { .. })).count(), 1);

    // A play routine that fits in a frame never overruns.
    let mut t = load_default(&psid(&INIT_RTS, &PLAY_COUNTER, 0, 1));
    t.run(PAL_FRAME * 20);
    assert!(!t.events().iter().any(|e| matches!(e, TuneEvent::PlayOverrun { .. })));
}

#[test]
fn models_follow_file_or_options() {
    use sidv_core::{ChipConfig, ChipModel};
    let mut b = psid(&INIT_RTS, &PLAY_COUNTER, 0, 1);
    set_flags(&mut b, 2 << 4); // 8580
    let t = load_default(&b);
    assert_eq!(t.config().sids[0].chip.model, ChipModel::Mos8580);
    assert_eq!(t.config().sids[0].base, 0xD400);
    assert_eq!(t.config().video, VideoStandard::Pal);
    let opts = TuneOptions { models: vec![ChipConfig::new(ChipModel::Mos6581)], ..TuneOptions::default() };
    let t = load(&b, &opts);
    assert_eq!(t.config().sids[0].chip.model, ChipModel::Mos6581);
}

#[test]
fn errors_display() {
    assert!(TuneError::NoFreePage.to_string().contains("page"));
    let e = TuneError::SongOutOfRange { song: 9, songs: 3 };
    assert!(e.to_string().contains('9'));
    let e: &dyn std::error::Error = &TuneError::File(sidv_c64::SidFileError::NoSongs);
    assert!(e.source().is_some());
}
