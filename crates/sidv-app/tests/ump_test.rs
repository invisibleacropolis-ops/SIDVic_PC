//! UMP words from the SIDVicious port: MIDI 1.0 messages become bytes (they go through
//! the cartridge like any input); MIDI 2.0 messages become events with their 32-bit
//! values (the wide path).

use sidv_app::midi_io::{Ump, decode_ump};
use sidv_fw::midi::{Event, Source};

#[test]
fn midi1_channel_voice_is_bytes() {
    assert_eq!(decode_ump(&[0x2090_3C64]), Some(Ump::Bytes(3, [0x90, 0x3C, 0x64])));
    assert_eq!(decode_ump(&[0x24C5_0700]), Some(Ump::Bytes(2, [0xC5, 0x07, 0])), "program change has one data byte");
}

#[test]
fn system_messages_are_bytes() {
    assert_eq!(decode_ump(&[0x10F8_0000]), Some(Ump::Bytes(1, [0xF8, 0, 0])));
    assert_eq!(decode_ump(&[0x10F2_1000]), Some(Ump::Bytes(3, [0xF2, 0x10, 0x00])));
}

#[test]
fn midi2_keeps_32_bits() {
    assert_eq!(decode_ump(&[0x40B0_0700, 0x8000_0000]), Some(Ump::Event(Event::Control { ch: 0, source: Source::Cc(7), value: 0x8000_0000 })));
    assert_eq!(decode_ump(&[0x4093_3C00, 0xFFFF_0000]), Some(Ump::Event(Event::NoteOn { ch: 3, note: 60, vel: 127 })));
    assert_eq!(decode_ump(&[0x4093_3C00, 0x0000_0000]), Some(Ump::Event(Event::NoteOn { ch: 3, note: 60, vel: 1 })), "MIDI 2.0 velocity 0 is still a note");
    assert_eq!(decode_ump(&[0x4083_3C00, 0x1234_0000]), Some(Ump::Event(Event::NoteOff { ch: 3, note: 60 })));
    assert_eq!(decode_ump(&[0x4030_0105, 0x1234_5678]), Some(Ump::Event(Event::Control { ch: 0, source: Source::Nrpn(0x85), value: 0x1234_5678 })));
    assert_eq!(decode_ump(&[0x4020_0000, 0x0200_0000]), Some(Ump::Event(Event::Control { ch: 0, source: Source::Rpn(0), value: 0x0200_0000 })));
    assert_eq!(decode_ump(&[0x40E1_0000, 0x8000_0000]), Some(Ump::Event(Event::Control { ch: 1, source: Source::PitchBend, value: 0x8000_0000 })));
    assert_eq!(decode_ump(&[0x40D2_0000, 0xFFFF_FFFF]), Some(Ump::Event(Event::Control { ch: 2, source: Source::ChannelPressure, value: 0xFFFF_FFFF })));
}

#[test]
fn others_are_skipped() {
    assert_eq!(decode_ump(&[0xF006_0100, 0, 0, 0]), None, "stream messages");
    assert_eq!(decode_ump(&[0x3016_0102, 0x0304_0506]), None, "SysEx (later)");
    assert_eq!(decode_ump(&[]), None);
}
