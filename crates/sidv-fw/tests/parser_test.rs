//! The MIDI byte parser.

use sidv_fw::midi::{Event, Parser, Source};

fn parse(p: &mut Parser, bytes: &[u8]) -> Vec<Event> {
    bytes.iter().filter_map(|&b| p.push(b)).collect()
}

fn cc7(v: u32) -> u32 {
    v << 25
}

#[test]
fn notes_and_running_status() {
    let ev = parse(&mut Parser::new(), &[0x90, 0x3C, 0x64, 0x3E, 0x64, 0x80, 0x3C, 0x00]);
    assert_eq!(ev, [Event::NoteOn { ch: 0, note: 60, vel: 100 }, Event::NoteOn { ch: 0, note: 62, vel: 100 }, Event::NoteOff { ch: 0, note: 60 }]);
}

#[test]
fn velocity_zero_is_note_off() {
    assert_eq!(parse(&mut Parser::new(), &[0x93, 0x3C, 0x00]), [Event::NoteOff { ch: 3, note: 60 }]);
}

#[test]
fn realtime_inside_a_message() {
    let ev = parse(&mut Parser::new(), &[0x90, 0xF8, 0x3C, 0xF8, 0x64]);
    assert_eq!(ev, [Event::Clock, Event::Clock, Event::NoteOn { ch: 0, note: 60, vel: 100 }]);
}

#[test]
fn sysex_is_skipped() {
    let ev = parse(&mut Parser::new(), &[0xF0, 0x7D, 0x01, 0x02, 0xF7, 0x90, 0x3C, 0x64]);
    assert_eq!(ev, [Event::NoteOn { ch: 0, note: 60, vel: 100 }]);
}

#[test]
fn nrpn_assembles() {
    let mut p = Parser::new();
    p.set_wide(true);
    let ev = parse(&mut p, &[0xB0, 0x63, 0x01, 0xB0, 0x62, 0x05, 0xB0, 0x06, 0x40, 0xB0, 0x26, 0x00]);
    assert_eq!(ev, [Event::Control { ch: 0, source: Source::Nrpn(0x85), value: cc7(64) }, Event::Control { ch: 0, source: Source::Nrpn(0x85), value: (64 << 7) << 18 }]);
}

#[test]
fn nrpn_without_wide_is_seven_bit() {
    let ev = parse(&mut Parser::new(), &[0xB0, 0x63, 0x01, 0x62, 0x05, 0x06, 0x40, 0x26, 0x10]);
    assert_eq!(ev, [Event::Control { ch: 0, source: Source::Nrpn(0x85), value: cc7(64) }]);
}

#[test]
fn rpn_and_null_deselect() {
    let ev = parse(&mut Parser::new(), &[0xB0, 0x65, 0x00, 0x64, 0x00, 0x06, 0x0C, 0x65, 0x7F, 0x64, 0x7F, 0x06, 0x05]);
    assert_eq!(ev, [Event::Control { ch: 0, source: Source::Rpn(0), value: cc7(12) }, Event::Control { ch: 0, source: Source::Cc(6), value: cc7(5) }]);
}

#[test]
fn fourteen_bit_cc_pairs() {
    let mut p = Parser::new();
    p.set_wide(true);
    let ev = parse(&mut p, &[0xB0, 0x07, 0x40, 0xB0, 0x27, 0x7F]);
    assert_eq!(ev, [Event::Control { ch: 0, source: Source::Cc(7), value: cc7(0x40) }, Event::Control { ch: 0, source: Source::Cc(7), value: ((0x40 << 7) | 0x7F) << 18 }]);
}

#[test]
fn lsb_ccs_are_plain_ccs_without_wide() {
    let ev = parse(&mut Parser::new(), &[0xB0, 0x07, 0x40, 0xB0, 0x27, 0x7F]);
    assert_eq!(ev, [Event::Control { ch: 0, source: Source::Cc(7), value: cc7(0x40) }, Event::Control { ch: 0, source: Source::Cc(39), value: cc7(0x7F) }]);
}

#[test]
fn pitch_bend_centre() {
    assert_eq!(parse(&mut Parser::new(), &[0xE0, 0x00, 0x40]), [Event::Control { ch: 0, source: Source::PitchBend, value: 0x8000_0000 }]);
}

#[test]
fn pressure_and_program() {
    let ev = parse(&mut Parser::new(), &[0xD1, 0x7F, 0xA2, 0x3C, 0x10, 0xC4, 0x05]);
    assert_eq!(
        ev,
        [
            Event::Control { ch: 1, source: Source::ChannelPressure, value: cc7(127) },
            Event::Control { ch: 2, source: Source::PolyPressure(60), value: cc7(16) },
            Event::ProgramChange { ch: 4, program: 5 }
        ]
    );
}

#[test]
fn song_position_and_transport() {
    let ev = parse(&mut Parser::new(), &[0xF2, 0x10, 0x00, 0xFA, 0xFB, 0xFC, 0xFF]);
    assert_eq!(ev, [Event::SongPosition(16), Event::Start, Event::Continue, Event::Stop, Event::Reset]);
}

#[test]
fn stray_data_is_ignored() {
    assert_eq!(parse(&mut Parser::new(), &[0x3C, 0x64, 0x90, 0x3C, 0x64]), [Event::NoteOn { ch: 0, note: 60, vel: 100 }]);
}

#[test]
fn nrpn_null_deselects() {
    let ev = parse(&mut Parser::new(), &[0xB0, 0x63, 0x01, 0x62, 0x05, 0x63, 0x7F, 0x62, 0x7F, 0x06, 0x05]);
    assert_eq!(ev, [Event::Control { ch: 0, source: Source::Cc(6), value: cc7(5) }]);
}

#[test]
fn parser_nrpn_increment() {
    let step = |n: i32| n as u32;
    let ev = parse(&mut Parser::new(), &[0xB0, 0x63, 0x01, 0x62, 0x05, 0x60, 0x01, 0x61, 0x03, 0x60, 0x00]);
    assert_eq!(
        ev,
        [
            Event::Control { ch: 0, source: Source::NrpnStep(0x85), value: step(1) },
            Event::Control { ch: 0, source: Source::NrpnStep(0x85), value: step(-3) },
            Event::Control { ch: 0, source: Source::NrpnStep(0x85), value: step(1) },
        ]
    );
}
