//! The OS: patches on channels, voices across chips, controllers, the CC/NRPN map,
//! MIDI Learn.

use sidv_fw::RegWrite;
use sidv_fw::midi::cartridge::{Cartridge, CartridgeType};
use sidv_fw::midi::{Event, Source};
use sidv_fw::os::patch::Patch;
use sidv_fw::os::rack::{Layout, MAX_CHIPS, Os, RelativeFormat, Slot};
use sidv_fw::param::ParamId;

const TICK_HZ: f32 = 30_789.0;
const PAL: f64 = 985_248.0;
const CUTOFF: ParamId = ParamId(96);

fn slot(channel: u8, chips: u8) -> Slot {
    Slot { enabled: true, channel, chips }
}

fn os_with(chips: usize, slots: &[Slot], poly: bool) -> Box<Os> {
    let mut os = Box::new(Os::new(chips, TICK_HZ, PAL as f32));
    let mut l = Layout::default();
    l.slots[0].enabled = false;
    for (i, s) in slots.iter().enumerate() {
        l.slots[i] = *s;
    }
    os.set_layout(l);
    for i in 0..slots.len() {
        os.set_patch(i, Patch { poly, ..Default::default() });
    }
    os
}

fn note_on(os: &mut Os, ch: u8, note: u8) {
    os.event(0, Event::NoteOn { ch, note, vel: 100 });
}

fn note_off(os: &mut Os, ch: u8, note: u8) {
    os.event(0, Event::NoteOff { ch, note });
}

fn cc(os: &mut Os, ch: u8, n: u8, v: u8) {
    os.event(0, Event::Control { ch, source: Source::Cc(n), value: u32::from(v) << 25 });
}

fn held(os: &Os, chip: usize) -> Vec<u8> {
    os.engine(chip).held().to_vec()
}

fn tick(os: &mut Os) {
    let mut out = [[RegWrite::default(); 25]; MAX_CHIPS];
    let mut n = [0; MAX_CHIPS];
    os.tick(&mut out, &mut n);
}

#[test]
fn layered_poly_across_four_chips_gives_four_voices() {
    let mut os = os_with(4, &[slot(0, 0b1111)], false);
    for n in [60, 62, 64, 65] {
        note_on(&mut os, 0, n);
    }
    let all: Vec<Vec<u8>> = (0..4).map(|c| held(&os, c)).collect();
    for c in &all {
        assert_eq!(c.len(), 1, "one note per chip: {all:?}");
    }
    let chip60 = all.iter().position(|h| h == &[60]).unwrap();
    note_on(&mut os, 0, 67);
    assert_eq!(held(&os, chip60), [67], "the 5th note steals note 60's chip");
}

#[test]
fn poly3_across_four_chips_gives_twelve_voices() {
    let mut os = os_with(4, &[slot(0, 0b1111)], true);
    for n in 0..12 {
        note_on(&mut os, 0, 48 + n);
    }
    for c in 0..4 {
        assert_eq!(held(&os, c).len(), 3, "chip {c}");
    }
    note_on(&mut os, 0, 80);
    let total: usize = (0..4).map(|c| held(&os, c).len()).sum();
    assert_eq!(total, 12);
    assert!((0..4).all(|c| !held(&os, c).contains(&48)), "the oldest (48) was stolen");
    assert!((0..4).any(|c| held(&os, c).contains(&80)));
}

#[test]
fn note_off_after_steal_releases_nothing_else() {
    let mut os = os_with(2, &[slot(0, 0b11)], false);
    for n in [60, 62, 64] {
        note_on(&mut os, 0, n);
    }
    let before: Vec<Vec<u8>> = (0..2).map(|c| held(&os, c)).collect();
    note_off(&mut os, 0, 60);
    let after: Vec<Vec<u8>> = (0..2).map(|c| held(&os, c)).collect();
    assert_eq!(before, after);
    note_off(&mut os, 0, 99);
    assert_eq!(after, (0..2).map(|c| held(&os, c)).collect::<Vec<_>>());
}

#[test]
fn velocity_zero_is_note_off() {
    let mut os = os_with(1, &[slot(0, 0b1)], false);
    let mut cart = Cartridge::new(CartridgeType::Sequential, PAL);
    cart.set_unlimited(true);
    for b in [0x90, 60, 100] {
        cart.send(b);
    }
    os.poll(0, &mut cart);
    assert_eq!(held(&os, 0), [60]);
    for b in [60, 0] {
        cart.send(b);
    }
    os.poll(0, &mut cart);
    assert!(held(&os, 0).is_empty());
}

#[test]
fn multitimbral_channels() {
    let mut os = os_with(4, &[slot(0, 1), slot(1, 2), slot(2, 4), slot(3, 8)], false);
    note_on(&mut os, 2, 60);
    for c in 0..4 {
        assert_eq!(held(&os, c).len(), usize::from(c == 2), "chip {c}");
    }
}

#[test]
fn same_channel_layers() {
    let mut os = os_with(2, &[slot(0, 1), slot(0, 2)], false);
    note_on(&mut os, 0, 60);
    assert_eq!(held(&os, 0), [60]);
    assert_eq!(held(&os, 1), [60]);
}

#[test]
fn omni_hears_every_channel() {
    let mut os = os_with(1, &[slot(sidv_fw::os::rack::OMNI, 1)], false);
    note_on(&mut os, 9, 60);
    assert_eq!(held(&os, 0), [60]);
}

#[test]
fn cc_reaches_the_slots_patch() {
    let mut os = os_with(2, &[slot(0, 1), slot(1, 2)], false);
    cc(&mut os, 1, 102, 127);
    assert_eq!(os.patch(1).filter.cutoff, 127);
    assert_eq!(os.engine(1).patch.filter.cutoff, 127, "the slot's chips get it");
    assert_eq!(os.patch(0).filter.cutoff, Patch::default().filter.cutoff);
    let mut changes = Vec::new();
    os.take_changes(|s, id, v| changes.push((s, id, v)));
    assert_eq!(changes, [(1, CUTOFF, 127)]);
    os.take_changes(|_, _, _| panic!("reported once"));
}

#[test]
fn nrpn_fourteen_bit() {
    let mut os = os_with(1, &[slot(0, 1)], false);
    // LFO 1 speed: group 4, k 1. 14-bit 8192 of 16383 -> the middle of 0..127.
    os.event(0, Event::Control { ch: 0, source: Source::Nrpn((4 << 7) | 1), value: 8192 << 18 });
    assert_eq!(os.patch(0).lfo[0].speed, 64);
}

#[test]
fn learn_binds_and_overrides() {
    let mut os = os_with(1, &[slot(0, 1)], false);
    let release = os.patch(0).osc[2].release;
    os.learn(0, Some(CUTOFF));
    cc(&mut os, 0, 20, 10);
    assert_eq!(os.bindings().len(), 1);
    let b = os.bindings()[0];
    assert_eq!((b.input, b.channel, b.source, b.slot, b.param), (0, 0, Source::Cc(20), 0, CUTOFF));
    cc(&mut os, 0, 20, 127);
    assert_eq!(os.patch(0).filter.cutoff, 127);
    assert_eq!(os.patch(0).osc[2].release, release, "the map's CC 20 (OSC 3 release) is overridden");
    os.set_bindings(&[]);
    cc(&mut os, 0, 20, 0);
    assert_eq!(os.patch(0).osc[2].release, 0, "forgotten: the map again");
}

#[test]
fn sustain_holds_notes() {
    let mut os = os_with(1, &[slot(0, 1)], false);
    cc(&mut os, 0, 64, 127);
    note_on(&mut os, 0, 60);
    note_off(&mut os, 0, 60);
    assert_eq!(held(&os, 0), [60]);
    cc(&mut os, 0, 64, 0);
    assert!(held(&os, 0).is_empty());
}

#[test]
fn level_and_all_notes_off() {
    let mut os = os_with(1, &[slot(0, 1)], false);
    note_on(&mut os, 0, 60);
    cc(&mut os, 0, 123, 0);
    assert!(held(&os, 0).is_empty());
    cc(&mut os, 0, 7, 0);
    let mut out = [[RegWrite::default(); 25]; MAX_CHIPS];
    let mut n = [0; MAX_CHIPS];
    os.tick(&mut out, &mut n);
    let vol = out[0][..n[0]].iter().rev().find(|w| w.reg == 0x18).map(|w| w.value & 0x0f);
    assert_eq!(vol, Some(0), "CC 7 = 0 silences the chip's volume");
}

#[test]
fn ctrl_macros_are_patch_values() {
    let mut os = os_with(1, &[slot(0, 1)], false);
    os.event(0, Event::Control { ch: 0, source: Source::Nrpn((8 << 7) | 6), value: 100 << 25 });
    assert_eq!(os.patch(0).ctrl[1], 100);
}

#[test]
fn shared_lfos_in_step() {
    let mut os = os_with(4, &[slot(0, 0b1111)], false);
    note_on(&mut os, 0, 60);
    note_on(&mut os, 0, 64);
    for _ in 0..20_000 {
        tick(&mut os);
        let a = os.lfo_out(0, 0);
        for c in 1..4 {
            assert_eq!(os.lfo_out(c, 0), a);
        }
    }
}

#[test]
fn flooded_input_keeps_note_order() {
    let mut os = os_with(1, &[slot(0, 1)], true);
    let mut cart = Cartridge::new(CartridgeType::Sequential, PAL);
    let mut bytes = Vec::new();
    for i in 0..100u8 {
        bytes.extend([0xF8, 0x90, 20 + i, 100, 0xF8, 0x80, 20 + i, 0]);
    }
    let mut sent = 0;
    let mut order = Vec::new();
    for _ in 0..200_000 {
        while sent < bytes.len() && cart.send(bytes[sent]) {
            sent += 1;
        }
        cart.clock(32);
        os.poll(0, &mut cart);
        if let Some(&n) = os.engine(0).held().last()
            && order.last() != Some(&n)
        {
            order.push(n);
        }
        tick(&mut os);
        if sent == bytes.len() && order.len() == 100 {
            break;
        }
    }
    assert_eq!(order, (0..100).map(|i| 20 + i).collect::<Vec<u8>>());
}

#[test]
fn all_notes_off_on_input_loss() {
    let mut os = os_with(2, &[slot(0, 0b11)], false);
    os.event(1, Event::NoteOn { ch: 0, note: 60, vel: 100 });
    os.event(2, Event::NoteOn { ch: 0, note: 64, vel: 100 });
    os.input_lost(1);
    let all: Vec<u8> = (0..2).flat_map(|c| held(&os, c)).collect();
    assert_eq!(all, [64]);
}

#[test]
fn clock_from_the_chosen_input_only() {
    use sidv_fw::os::rack::ClockSource;
    let mut os = os_with(1, &[slot(0, 1)], false);
    os.set_clock_source(ClockSource::Input(1));
    os.event(2, Event::Start);
    assert!(!os.beat().running, "input 2 is not the clock source");
    os.event(1, Event::Start);
    assert!(os.beat().running);
}

#[test]
fn layout_validate_keeps_a_chip_in_one_slot() {
    let mut l = Layout::default();
    l.slots[1] = slot(1, 0b11);
    l.validate();
    assert_eq!(l.slots[0].chips, 0xFF);
    assert_eq!(l.slots[1].chips, 0, "slot 0 owns every chip");
}

fn with_lfo_route(os: &mut Os, slot: usize, dest: ParamId) {
    let mut p = *os.patch(slot);
    p.lfo[0].dest = Some(dest);
    p.lfo[0].amount = 0;
    os.set_patch(slot, p);
}

#[test]
fn relative_on_modulated() {
    let mut os = os_with(1, &[slot(0, 1)], false);
    with_lfo_route(&mut os, 0, CUTOFF);
    let base = os.patch(0).filter.cutoff;
    cc(&mut os, 0, 102, 1);
    assert_eq!(os.patch(0).filter.cutoff, base + 1, "two's complement +1");
    cc(&mut os, 0, 102, 127);
    assert_eq!(os.patch(0).filter.cutoff, base, "two's complement -1");
    os.set_relative_format(RelativeFormat::BinaryOffset);
    cc(&mut os, 0, 102, 65);
    assert_eq!(os.patch(0).filter.cutoff, base + 1, "binary offset +1");
    os.set_relative_format(RelativeFormat::SignMagnitude);
    cc(&mut os, 0, 102, 64 + 2);
    assert_eq!(os.patch(0).filter.cutoff, base - 1, "sign-magnitude -2");
}

#[test]
fn matrix_only_assignment_keeps_cc_relative_at_zero_amount_and_via() {
    use sidv_fw::os::modulation::{MatrixSlot, ModSource};
    let mut os = os_with(1, &[slot(0, 1)], false);
    let mut p = *os.patch(0);
    p.filter.cutoff = 64;
    p.matrix[0] = MatrixSlot { source: Some(ModSource::Ctrl(0)),
        via: Some(ModSource::Ctrl(1)), dest: Some(CUTOFF), ..MatrixSlot::EMPTY };
    os.set_patch(0, p);
    cc(&mut os, 0, 102, 1);
    assert_eq!(os.patch(0).filter.cutoff, 65,
        "an assigned Matrix route reserves relative control even when silent");
}

#[test]
fn fixed_and_matrix_assignments_share_relative_control_policy() {
    use sidv_fw::os::modulation::{MatrixSlot, ModSource};
    for kind in 0..4 {
        let mut os = os_with(1, &[slot(0, 1)], false);
        let mut p = *os.patch(0);
        p.filter.cutoff = 64;
        match kind {
            0 => p.env[0].dest = Some(CUTOFF), // zero depth
            1 => p.lfo[0].dest = Some(CUTOFF), // zero amount
            _ => p.matrix[0] = MatrixSlot { source: Some(ModSource::Ctrl(0)),
                via: Some(ModSource::Ctrl(1)), amount: if kind == 3 { 127 } else { 0 },
                dest: Some(CUTOFF), ..MatrixSlot::EMPTY },
        }
        os.set_patch(0, p);
        cc(&mut os, 0, 102, 1);
        assert_eq!(os.patch(0).filter.cutoff, 65, "kind {kind}: +1");
        cc(&mut os, 0, 102, 127);
        assert_eq!(os.patch(0).filter.cutoff, 64, "kind {kind}: -1");
    }
}

#[test]
fn disabled_incomplete_and_invalid_matrix_routes_leave_cc_absolute() {
    use sidv_fw::os::modulation::{MatrixSlot, ModSource};
    let assigned = MatrixSlot { source: Some(ModSource::Ctrl(0)),
        dest: Some(CUTOFF), amount: 127, ..MatrixSlot::EMPTY };
    for m in [
        MatrixSlot { on: false, ..assigned },
        MatrixSlot { source: None, ..assigned },
        MatrixSlot { dest: None, ..assigned },
        MatrixSlot { source: Some(ModSource::Ctrl(4)), ..assigned },
        MatrixSlot { via: Some(ModSource::Env(4)), ..assigned },
        MatrixSlot { dest: Some(ParamId(u16::MAX)), ..assigned },
    ] {
        let mut os = os_with(1, &[slot(0, 1)], false);
        let mut p = *os.patch(0);
        p.filter.cutoff = 64;
        p.matrix[0] = m;
        os.set_patch(0, p);
        cc(&mut os, 0, 102, 1);
        assert_eq!(os.patch(0).filter.cutoff, 1, "unassigned {m:?}");
    }
}

#[test]
fn absolute_without_route() {
    let mut os = os_with(1, &[slot(0, 1)], false);
    cc(&mut os, 0, 102, 1);
    assert_eq!(os.patch(0).filter.cutoff, 1);
}

#[test]
fn relative_clamps() {
    let mut os = os_with(1, &[slot(0, 1)], false);
    with_lfo_route(&mut os, 0, CUTOFF);
    for _ in 0..200 {
        cc(&mut os, 0, 102, 5);
    }
    assert_eq!(os.patch(0).filter.cutoff, 127);
    for _ in 0..200 {
        cc(&mut os, 0, 102, 128 - 5);
    }
    assert_eq!(os.patch(0).filter.cutoff, 0);
}

#[test]
fn nrpn_step_is_relative() {
    let mut os = os_with(1, &[slot(0, 1)], false);
    let base = os.patch(0).filter.cutoff;
    os.event(0, Event::Control { ch: 0, source: Source::NrpnStep(3 << 7), value: (-4i32) as u32 });
    assert_eq!(os.patch(0).filter.cutoff, base - 4);
}

#[test]
fn chip_knob_over_nrpn() {
    let mut os = os_with(2, &[slot(0, 0b11)], false);
    os.event(0, Event::Control { ch: 0, source: Source::Nrpn((9 << 7) | 1), value: u32::MAX });
    for c in 0..2 {
        assert_eq!(os.chip_knobs(c).res_boost, 100, "chip {c}");
    }
    let mut changes = Vec::new();
    os.take_changes(|s, id, v| changes.push((s, id, v)));
    assert_eq!(changes, [(0, ParamId(289), 100)]);
}

#[test]
fn modulated_poly_keeps_voices_valid() {
    let mut p = Patch { poly: true, ..Default::default() };
    p.lfo[0] = sidv_fw::os::patch::Lfo { shape: sidv_fw::os::patch::LfoShape::Pulse, speed: 0, depth: 127, dest: Some(ParamId(256)), amount: 127, ..Default::default() };
    let mut os = os_with(2, &[slot(0, 0b11)], true);
    os.set_patch(0, p);
    for n in [60, 64, 67, 70] {
        note_on(&mut os, 0, n);
    }
    for _ in 0..(TICK_HZ as usize * 2) {
        tick(&mut os);
    }
    for c in 0..2 {
        assert!(held(&os, c).len() <= 3);
    }
    for n in [60, 64, 67, 70] {
        note_off(&mut os, 0, n);
    }
    for c in 0..2 {
        assert!(held(&os, c).is_empty(), "chip {c}: {:?}", held(&os, c));
    }
}

#[test]
fn readback_reaches_engine() {
    use sidv_fw::os::modulation::{MatrixSlot, ModSource};
    let mut os = os_with(1, &[slot(0, 1)], false);
    let mut p = Patch::default();
    p.filter.cutoff = 0;
    p.matrix[0] = MatrixSlot { source: Some(ModSource::Osc3), amount: 127, bias: 64, dest: Some(CUTOFF), ..MatrixSlot::EMPTY };
    os.set_patch(0, p);
    os.readback(0, 255, 0);
    let mut out = [[RegWrite::default(); 25]; MAX_CHIPS];
    let mut n = [0; MAX_CHIPS];
    for _ in 0..400 {
        os.tick(&mut out, &mut n);
    }
    assert_eq!(os.engine(0).effective().filter.cutoff, 127);
}
