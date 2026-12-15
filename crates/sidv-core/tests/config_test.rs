#![cfg(all(feature = "std", feature = "ekv-filter"))]

use sidv_core::{Board, ChipConfig, ChipModel, DacParams, FilterModel, SamplingMethod, Sid, SidConfig, clock};

/// Clock `sid` for `cycles` cycles and return the produced samples.
fn render(sid: &mut Sid, mut cycles: u32) -> Vec<i16> {
    let mut out = Vec::new();
    let mut buf = [0i16; 4096];
    while cycles > 0 {
        let (n, rest) = sid.sample(cycles, &mut buf, 1);
        out.extend_from_slice(&buf[..n]);
        cycles = rest;
    }
    out
}

/// Voice 1 sawtooth at $1CD6, full sustain, volume 15, optionally through the filter.
fn play_note(sid: &mut Sid, filtered: bool) {
    for (r, v) in [(0x05, 0x09), (0x06, 0xf0), (0x00, 0xd6), (0x01, 0x1c), (0x15, 0x03), (0x16, 0x30)] {
        sid.write(r, v);
    }
    sid.write(0x17, if filtered { 0xa1 } else { 0x00 });
    sid.write(0x18, if filtered { 0x1f } else { 0x0f });
    sid.write(0x04, 0x21);
}



const MS_100: u32 = 98_525;

#[test]
fn defaults() {
    let c = ChipConfig::new(ChipModel::Mos6581);
    assert_eq!(c.filter_model, FilterModel::Ekv);
    assert_eq!(c.filter_curve, 0.5);
    assert_eq!(c.clock_freq, clock::PAL);
    assert_eq!(c.sample_freq, 48_000);
    assert_eq!(c.sampling_method, SamplingMethod::Resample);
    assert_eq!(c.dac, DacParams::for_model(ChipModel::Mos6581));
    assert_eq!(c.filter_bias, 0.5);
    assert_eq!(c.ext_filter, Board::STOCK);
    // The 8580 also defaults to the physical (libresidfp) filter.
    assert_eq!(ChipConfig::new(ChipModel::Mos8580).filter_model, FilterModel::Ekv);
    assert_eq!(ChipConfig::new(ChipModel::Mos8580).ext_filter, Board::STOCK);
    assert!(Sid::from_chip_config(&ChipConfig::new(ChipModel::Mos8580)).is_ekv_filter_enabled());
    assert!(Sid::from_chip_config(&c).is_ekv_filter_enabled());
}

#[test]
fn public_constructors_use_the_same_component_board() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.filter_model = FilterModel::Spline;
        let mut a = Sid::from_chip_config(&cfg);
        let mut b = Sid::from_config(SidConfig {
            chip_model: model,
            sampling_method: SamplingMethod::Resample,
            clock_freq: clock::PAL,
            sample_freq: 48_000,
        });
        play_note(&mut a, true);
        play_note(&mut b, true);
        assert_eq!(render(&mut a, 5 * MS_100), render(&mut b, 5 * MS_100), "{model:?}");
    }
}

#[test]
fn apply_same_config_is_noop() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut a = Sid::from_chip_config(&cfg);
    let mut b = Sid::from_chip_config(&cfg);
    play_note(&mut a, true);
    play_note(&mut b, true);
    assert_eq!(render(&mut a, MS_100), render(&mut b, MS_100));
    a.apply_config(&a.chip_config().clone());
    assert_eq!(render(&mut a, 2 * MS_100), render(&mut b, 2 * MS_100));
}

#[test]
fn model_switch_keeps_registers() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut sid = Sid::from_chip_config(&cfg);
    for reg in 0x00..=0x18u8 {
        sid.write(reg, reg.wrapping_mul(37) | 0x01);
    }
    render(&mut sid, 10_000);
    let before = sid.read_digital_state();
    let mut other = cfg;
    other.model = ChipModel::Mos8580;
    sid.apply_config(&other);
    assert_eq!(sid.chip_config().model, ChipModel::Mos8580);
    sid.apply_config(&cfg);
    let after = sid.read_digital_state();
    assert_eq!(after.sid_register, before.sid_register);
    assert_eq!(after.envelope_counter, before.envelope_counter);
    assert_eq!(after.envelope_state, before.envelope_state);
    assert_eq!(after.accumulator, before.accumulator);
}

/// The external filter's coefficients depend on the clock; a model switch must not
/// silently fall back to PAL coefficients on an NTSC machine.
#[test]
fn ntsc_survives_model_switch() {
    let mut c6581 = ChipConfig::new(ChipModel::Mos6581);
    c6581.clock_freq = clock::NTSC;
    let c8580 = c6581.with_model(ChipModel::Mos8580);
    let mut switched = Sid::from_chip_config(&c6581);
    let mut fresh = Sid::from_chip_config(&c8580);
    play_note(&mut switched, false);
    play_note(&mut fresh, false);
    render(&mut switched, 5 * MS_100);
    render(&mut fresh, 5 * MS_100);
    switched.apply_config(&c8580);
    assert_eq!(switched.chip_config().clock_freq, clock::NTSC);
    // Let the external filter's 1.6 Hz high-pass settle, then compare.
    render(&mut switched, 20 * MS_100);
    render(&mut fresh, 20 * MS_100);
    let a = render(&mut switched, 5 * MS_100);
    let b = render(&mut fresh, 5 * MS_100);
    let max_diff = a.iter().zip(&b).map(|(&x, &y)| (x as i32 - y as i32).abs()).max().unwrap();
    assert!(max_diff <= 2, "max diff {max_diff}");
}

#[test]
fn filter_curve_reads_back() {
    for fm in [FilterModel::Ekv, FilterModel::Spline] {
        let mut cfg = ChipConfig::new(ChipModel::Mos6581);
        cfg.filter_model = fm;
        cfg.filter_curve = 0.8;
        let sid = Sid::from_chip_config(&cfg);
        assert_eq!(sid.get_filter_curve(), 0.8, "{fm:?}");
        assert_eq!(sid.chip_config().filter_curve, 0.8);
    }
}

#[test]
fn instances_independent() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut a = Sid::from_chip_config(&cfg);
    let mut b = Sid::from_chip_config(&cfg);
    let mut untouched = Sid::from_chip_config(&cfg);
    let mut bright = cfg;
    bright.filter_curve = 0.9;
    b.apply_config(&bright);
    for s in [&mut a, &mut b, &mut untouched] {
        play_note(s, true);
    }
    let (ra, rb, ru) = (render(&mut a, 3 * MS_100), render(&mut b, 3 * MS_100), render(&mut untouched, 3 * MS_100));
    assert_ne!(ra, rb, "curve change on b had no audible effect");
    assert_eq!(ra, ru, "changing b changed a");
}

/// Curve 0.5 is the stock filter: moving away and back must restore it exactly.
#[test]
fn ekv_curve_half_is_stock() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut a = Sid::from_chip_config(&cfg);
    let mut b = Sid::from_chip_config(&cfg);
    let mut moved = cfg;
    moved.filter_curve = 0.8;
    b.apply_config(&moved);
    b.apply_config(&cfg);
    play_note(&mut a, true);
    play_note(&mut b, true);
    assert_eq!(render(&mut a, 3 * MS_100), render(&mut b, 3 * MS_100));
}

/// A filter bypass (`set_filter_enabled(false)`) must survive model and filter-model switches.
#[test]
fn filter_bypass_survives_switches() {
    let mut cfg = ChipConfig::new(ChipModel::Mos6581);
    cfg.filter_model = FilterModel::Spline;
    let mut sid = Sid::from_chip_config(&cfg);
    sid.set_filter_enabled(false);
    let mut steps = vec![];
    let mut c = cfg;
    c.filter_model = FilterModel::Ekv;
    steps.push(c);
    c.model = ChipModel::Mos8580;
    steps.push(c);
    c.model = ChipModel::Mos6581;
    c.filter_model = FilterModel::Spline;
    steps.push(c);
    for step in steps {
        sid.apply_config(&step);
        assert!(!sid.is_filter_enabled(), "bypass lost after switching to {:?}/{:?}", step.model, step.filter_model);
    }
}

/// Minor 1: a switch that changes the DACs and the filter model at once must warm
/// the new filter with the new DACs, i.e. equal applying the two changes in turn.
#[test]
fn one_step_switch_equals_two_steps() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut target = cfg;
    target.filter_model = FilterModel::Spline;
    target.dac = DacParams::for_model(ChipModel::Mos8580);
    let mut half = cfg;
    half.dac = target.dac;
    let mut one = Sid::from_chip_config(&cfg);
    play_note(&mut one, true);
    render(&mut one, 2 * MS_100);
    let mut two = one.clone();
    one.apply_config(&target);
    two.apply_config(&half);
    two.apply_config(&target);
    assert_eq!(render(&mut one, MS_100), render(&mut two, MS_100));
}

/// H01: configuration admission rejects invalid values before changing a SID.
#[test]
fn filter_curve_is_validated() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut sid = Sid::from_chip_config(&cfg);
    let mut c = cfg;
    c.filter_curve = 1.7;
    assert_eq!(sid.try_apply_config(&c).unwrap_err().field, "filter_curve");
    assert_eq!(*sid.chip_config(), cfg);
    c.filter_curve = f64::NAN;
    assert_eq!(sid.try_apply_config(&c).unwrap_err().field, "filter_curve");
    assert_eq!(*sid.chip_config(), cfg);
    sid.set_filter_curve(-3.0);
    assert_eq!(sid.chip_config().filter_curve, 0.0);
    assert_eq!(sid.get_filter_curve(), 0.0);
    sid.set_filter_curve(f64::NAN);
    assert_eq!(sid.get_filter_curve(), 0.0);
}

/// An identical 8580 configuration does not build or exchange resources.
#[test]
fn identical_8580_config_is_noop() {
    let cfg = ChipConfig::new(ChipModel::Mos8580);
    let mut sid = Sid::from_chip_config(&cfg);
    let mut other = cfg;
    other.filter_model = FilterModel::Ekv;
    let t = std::time::Instant::now();
    for i in 0..100 {
        sid.apply_config(if i % 2 == 0 { &other } else { &cfg });
    }
    assert!(t.elapsed() < std::time::Duration::from_millis(30), "took {:?}", t.elapsed());
}

/// Minor 6: a zero clock or sample rate is reported clearly.
#[test]
#[should_panic(expected = "clock_freq")]
fn zero_clock_panics_clearly() {
    let mut cfg = ChipConfig::new(ChipModel::Mos6581);
    cfg.clock_freq = 0;
    let _ = Sid::from_chip_config(&cfg);
}

/// Minor: a stock model switch resets the chip-specific fields but keeps the
/// machine (clock, rate, method) and the board (output stage) and the curve.
#[test]
fn with_model_gives_stock_chip_on_same_machine() {
    let mut cfg = ChipConfig::new(ChipModel::Mos6581);
    cfg.clock_freq = clock::NTSC;
    cfg.sample_freq = 44_100;
    cfg.filter_curve = 0.3;
    let c = cfg.with_model(ChipModel::Mos8580);
    let mut expected = ChipConfig::new(ChipModel::Mos8580);
    expected.clock_freq = clock::NTSC;
    expected.sample_freq = 44_100;
    expected.filter_curve = 0.3;
    assert_eq!(c, expected);
    assert_eq!(c.with_model(ChipModel::Mos6581), cfg);
}


/// The old peak ceiling relied on active-input warm-up and synthetic DC matching.
/// This checks the actual replacement policy instead of hiding its transient.
#[test]
fn model_and_filter_replacements_keep_board_volts_and_digital_phase() {
    let a=ChipConfig::new(ChipModel::Mos6581);
    let b=ChipConfig::new(ChipModel::Mos8580);
    let mut spline=a; spline.filter_model=FilterModel::Spline;
    for (from,to) in [(a,b),(b,a),(a,spline),(spline,a)] {
        let idle=Sid::from_chip_config(&to).probe().filter;
        let mut sid=Sid::from_chip_config(&from);
        play_note(&mut sid,true);
        render(&mut sid,4*MS_100);
        let before=sid.probe();
        let digital=sid.read_digital_state();
        sid.apply_config(&to);
        let after=sid.probe();
        assert_eq!(sid.read_digital_state(),digital);
        assert_eq!(after.cycle,before.cycle);
        assert_eq!([after.filter.vhp,after.filter.vbp,after.filter.vlp], [idle.vhp,idle.vbp,idle.vlp]);
        assert!((after.ext.base_volts-before.ext.base_volts).abs()<1e-10);
        assert!((after.ext.coupling_volts-before.ext.coupling_volts).abs()<1e-10);
        let audio=render(&mut sid,MS_100);
        assert!(audio.iter().any(|&v|v!=0));
        println!("{:?}/{:?} -> {:?}/{:?}: first 100ms peak {}", from.model,from.filter_model,to.model,to.filter_model,audio.iter().map(|&v|i32::from(v).abs()).max().unwrap());
    }
}
