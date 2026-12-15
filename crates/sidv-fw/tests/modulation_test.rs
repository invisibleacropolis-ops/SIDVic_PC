//! Modulation: sources, routes and the effective patch the engine runs on.

use sidv_fw::RegWrite;
use sidv_fw::os::Engine;
use sidv_fw::os::modulation::ModSource;
use sidv_fw::os::patch::{LfoShape, Patch};
use sidv_fw::param::ParamId;

const CUTOFF: ParamId = ParamId(96);
const TRANSPOSE_1: ParamId = ParamId(9);
const WAVE_1: ParamId = ParamId(1);
const LFO1_SPEED: ParamId = ParamId(129);
const FILTER_RANGE: ParamId = ParamId(288);

/// One update per tick.
fn engine(p: Patch) -> Engine {
    Engine::new(p, 100.0, 985_248.0)
}

fn tick(e: &mut Engine) {
    let mut out = [RegWrite::default(); 25];
    e.tick(&mut out);
}

#[test]
fn no_routes_no_change() {
    let mut e = engine(Patch::default());
    e.note_on(60, 100);
    for i in 0..200 {
        tick(&mut e);
        if i == 100 {
            e.note_off(60);
        }
        assert_eq!(*e.effective(), e.patch, "update {i}");
    }
}

#[test]
fn env_route_moves_cutoff() {
    let mut p = Patch::default();
    p.filter.cutoff = 0;
    p.env[0].depth = 127;
    (p.env[0].attack, p.env[0].decay, p.env[0].sustain, p.env[0].release) = (0, 0, 64, 0);
    p.env[0].dest = Some(CUTOFF);
    let mut e = engine(p);
    tick(&mut e);
    assert_eq!(e.effective().filter.cutoff, 0, "no note, no envelope");
    e.note_on(60, 100);
    tick(&mut e);
    tick(&mut e);
    assert_eq!(e.effective().filter.cutoff, 127, "the peak");
    for _ in 0..5 {
        tick(&mut e);
    }
    assert_eq!(e.effective().filter.cutoff, 64, "the sustain level");
    assert_eq!(e.patch.filter.cutoff, 0, "the base is untouched");
    e.note_off(60);
    for _ in 0..5 {
        tick(&mut e);
    }
    assert_eq!(e.effective().filter.cutoff, 0, "released");
    // Inverted: down from the base.
    let mut p = e.patch;
    p.filter.cutoff = 127;
    p.env[0].invert = true;
    let mut e = engine(p);
    e.note_on(60, 100);
    tick(&mut e);
    tick(&mut e);
    assert_eq!(e.effective().filter.cutoff, 0);
}

#[test]
fn lfo_route_with_amount() {
    let mut p = Patch::default();
    p.lfo[0] = sidv_fw::os::patch::Lfo { shape: LfoShape::Pulse, speed: 9, depth: 127, dest: Some(TRANSPOSE_1), amount: 32, ..Default::default() };
    let mut e = engine(p);
    // Routes read the sources of the update before (the LFO starts at 0).
    tick(&mut e);
    let mut seen = Vec::new();
    for _ in 0..100 {
        tick(&mut e);
        let t = e.effective().osc[0].transpose;
        assert!(t == 12 || t == -12, "transpose {t}");
        seen.push(t);
    }
    assert!(seen.contains(&12) && seen.contains(&-12));
}

#[test]
fn routes_sum_and_clamp() {
    let mut p = Patch::default();
    p.filter.cutoff = 100;
    for k in 0..2 {
        p.env[k].depth = 127;
        p.env[k].attack = 0;
        p.env[k].dest = Some(CUTOFF);
    }
    let mut e = engine(p);
    e.note_on(60, 100);
    tick(&mut e);
    tick(&mut e);
    assert_eq!(e.effective().filter.cutoff, 127);
}

#[test]
fn switches_and_choices_round() {
    let mut p = Patch::default();
    p.lfo[0] = sidv_fw::os::patch::Lfo { shape: LfoShape::Triangle, speed: 3, depth: 127, dest: Some(WAVE_1), amount: 127, ..Default::default() };
    let mut e = engine(p);
    let mut seen = [false; 5];
    for _ in 0..200 {
        tick(&mut e);
        let w = e.effective().osc[0].wave;
        let i = sidv_fw::param::get(e.effective(), WAVE_1);
        assert!((0..=4).contains(&i), "{w:?}");
        seen[i as usize] = true;
    }
    assert!(seen.iter().filter(|s| **s).count() >= 3, "{seen:?}");
}

#[test]
fn self_modulation_is_bounded() {
    let mut p = Patch::default();
    p.lfo[0] = sidv_fw::os::patch::Lfo { depth: 127, dest: Some(LFO1_SPEED), amount: 127, ..Default::default() };
    let mut e = engine(p);
    for _ in 0..1000 {
        tick(&mut e);
        assert!(e.lfo_out(0).is_finite());
        let s = e.effective().lfo[0].speed;
        assert!(s <= 127);
    }
}

#[test]
fn chip_route_reports_offset() {
    let mut p = Patch::default();
    p.env[0].depth = 127;
    p.env[0].attack = 0;
    p.env[0].dest = Some(FILTER_RANGE);
    let mut e = engine(p);
    assert_eq!(e.chip_mod().offsets, [0.0; 7]);
    e.note_on(60, 100);
    tick(&mut e);
    tick(&mut e);
    // The full span of Filter range (-30..40 tenths of an octave) at the peak.
    assert!((e.chip_mod().offsets[0] - 70.0).abs() < 1e-3, "{:?}", e.chip_mod().offsets);
}

#[test]
fn sources_read_controllers() {
    let mut p = Patch::default();
    p.ctrl[1] = 127;
    let mut e = engine(p);
    e.mod_wheel = 0.5;
    e.pitch_bend = -0.5;
    e.aftertouch = 0.25;
    e.note_on(60, 127);
    tick(&mut e);
    assert_eq!(e.source(ModSource::ModWheel), 0.5);
    assert_eq!(e.source(ModSource::PitchBend), -0.5);
    assert_eq!(e.source(ModSource::Aftertouch), 0.25);
    assert_eq!(e.source(ModSource::Velocity), 1.0);
    assert_eq!(e.source(ModSource::Ctrl(1)), 1.0);
    assert_eq!(e.source(ModSource::Lfo(0)), e.lfo_out(0));
    assert_eq!(ModSource::ALL.len(), 21);
    assert_eq!(ModSource::Env(2).name(), "Env 3");
}

// ---- The Mod Matrix ----

use sidv_fw::os::modulation::{MATRIX_SLOTS, MatrixSlot, matrix_offset};

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-5
}

#[test]
fn matrix_offset_bias() {
    assert!(close(matrix_offset(0.0, 1.0, 127, 0), -0.5));
    assert!(close(matrix_offset(1.0, 1.0, 127, 0), 0.5));
    assert!(close(matrix_offset(0.0, 1.0, 127, 64), 0.0));
    assert!(close(matrix_offset(1.0, 1.0, 127, 64), 1.0));
    assert!(close(matrix_offset(0.0, 1.0, 127, -64), -1.0));
    assert!(close(matrix_offset(1.0, 1.0, 127, -64), 0.0));
    assert!(close(matrix_offset(1.0, 0.0, 127, 64), 0.0), "via 0: nothing");
    assert!(close(matrix_offset(1.0, 1.0, -127, 64), -1.0), "negative amount inverts");
}

#[test]
fn source_codes_round_trip() {
    for s in ModSource::ALL {
        assert_eq!(ModSource::from_code(s.code()), Some(s), "{}", s.name());
    }
    assert_eq!(ModSource::ALL.len(), 21);
    assert_eq!(ModSource::from_code(21), None);
}

/// A patch with cutoff 64 and slot 0: Ctrl 1 -> cutoff.
fn ctrl_slot(amount: i8, bias: i8) -> Patch {
    let mut p = Patch::default();
    p.filter.cutoff = 64;
    p.matrix[0] = MatrixSlot { source: Some(ModSource::Ctrl(0)), amount, bias, dest: Some(CUTOFF), ..MatrixSlot::EMPTY };
    p
}

fn cutoff_at(mut p: Patch, ctrl1: u8) -> u8 {
    p.ctrl[0] = ctrl1;
    let mut e = engine(p);
    tick(&mut e);
    e.effective().filter.cutoff
}

#[test]
fn slot_bias_directions() {
    let (lo, hi) = (cutoff_at(ctrl_slot(64, 0), 0), cutoff_at(ctrl_slot(64, 0), 127));
    assert!(lo.abs_diff(32) <= 1 && hi.abs_diff(96) <= 1, "centred: {lo} {hi}");
    assert_eq!((cutoff_at(ctrl_slot(64, 64), 0), cutoff_at(ctrl_slot(64, 64), 127)), (64, 127), "only above");
    assert_eq!((cutoff_at(ctrl_slot(64, -64), 0), cutoff_at(ctrl_slot(64, -64), 127)), (0, 64), "only below");
}

#[test]
fn slot_via_scales() {
    let mut p = ctrl_slot(64, 64);
    p.matrix[0].via = Some(ModSource::Ctrl(1));
    p.ctrl[1] = 0;
    assert_eq!(cutoff_at(p, 127), 64, "via at 0");
    p.ctrl[1] = 127;
    assert_eq!(cutoff_at(p, 127), 127, "via at full");
}

#[test]
fn slots_sum_and_clamp() {
    let mut p = Patch::default();
    p.filter.cutoff = 10;
    p.ctrl[0] = 127;
    for k in 0..3 {
        p.matrix[k] = MatrixSlot { source: Some(ModSource::Ctrl(0)), amount: 50, bias: 64, dest: Some(CUTOFF), ..MatrixSlot::EMPTY };
    }
    let mut e = engine(p);
    tick(&mut e);
    assert_eq!(e.effective().filter.cutoff, 127);
}

#[test]
fn incomplete_slots_do_nothing() {
    let mut p = Patch::default();
    p.ctrl[0] = 127;
    p.matrix[0] = MatrixSlot { source: Some(ModSource::Ctrl(0)), amount: 127, ..MatrixSlot::EMPTY };
    p.matrix[1] = MatrixSlot { amount: 127, dest: Some(CUTOFF), ..MatrixSlot::EMPTY };
    p.matrix[2] = MatrixSlot { on: false, source: Some(ModSource::Ctrl(0)), amount: 127, dest: Some(CUTOFF), ..MatrixSlot::EMPTY };
    assert!(p.matrix[0].in_use() && !p.matrix[0].active());
    assert!(!p.matrix[2].active());
    let mut e = engine(p);
    tick(&mut e);
    assert_eq!(*e.effective(), p);
    assert!(!MatrixSlot::EMPTY.in_use());
    assert_eq!(MATRIX_SLOTS, 64);
}

const SLOT0_AMOUNT: ParamId = ParamId(384);
const SLOT1_AMOUNT: ParamId = ParamId(385);

#[test]
fn slot_modulates_slot_amount() {
    let mut p = ctrl_slot(0, 64);
    p.matrix[0].dest = Some(CUTOFF);
    p.matrix[1] = MatrixSlot { source: Some(ModSource::Ctrl(1)), amount: 127, bias: 64, dest: Some(SLOT0_AMOUNT), ..MatrixSlot::EMPTY };
    p.ctrl[1] = 0;
    assert_eq!(cutoff_at(p, 127), 64, "slot 0 has no depth");
    p.ctrl[1] = 127;
    assert_eq!(cutoff_at(p, 127), 127, "slot 1 opened slot 0");
}

#[test]
fn one_level_only() {
    // Slot 1 -> slot 0's amount -> nothing else: slot 2 modulating slot 1's amount
    // still reaches slot 0 (one level), but slot 3 modulating slot 2's amount does not
    // chain further.
    let mut p = ctrl_slot(0, 64);
    p.matrix[1] = MatrixSlot { source: Some(ModSource::Ctrl(1)), amount: 0, bias: 64, dest: Some(SLOT0_AMOUNT), ..MatrixSlot::EMPTY };
    p.matrix[2] = MatrixSlot { source: Some(ModSource::Ctrl(1)), amount: 127, bias: 64, dest: Some(SLOT1_AMOUNT), ..MatrixSlot::EMPTY };
    p.ctrl[1] = 127;
    assert_eq!(cutoff_at(p, 127), 64, "slot 2 opened slot 1, but slot 1 ran on its base amount");
}

#[test]
fn empty_slot_target_harmless() {
    let mut p = Patch::default();
    p.ctrl[0] = 127;
    p.matrix[0] = MatrixSlot { source: Some(ModSource::Ctrl(0)), amount: 127, bias: 64, dest: Some(ParamId(384 + 9)), ..MatrixSlot::EMPTY };
    let mut e = engine(p);
    tick(&mut e);
    assert_eq!(e.effective().filter, p.filter);
    assert_eq!(e.effective().osc, p.osc);
}

#[test]
fn note_random_readback_sources() {
    let mut e = engine(Patch::default());
    e.note_on(127, 100);
    tick(&mut e);
    assert!(close(e.source_position(ModSource::Note), 1.0));
    let r1 = e.source_position(ModSource::Random);
    e.note_on(60, 100);
    let r2 = e.source_position(ModSource::Random);
    assert!((0.0..=1.0).contains(&r1) && (0.0..=1.0).contains(&r2) && r1 != r2, "{r1} {r2}");
    e.set_readback(255, 0);
    assert!(close(e.source_position(ModSource::Osc3), 1.0));
    assert!(close(e.source_position(ModSource::Env3), 0.0));
    assert!(close(e.source_position(ModSource::PitchBend), 0.5), "bipolar centre");
}
