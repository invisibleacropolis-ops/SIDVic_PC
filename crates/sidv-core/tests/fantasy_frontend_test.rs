//! Phase 2 verification: Fantasy defect-free ADSR, physical-time/zero-drift
//! waveform bus, DC-balanced multiplying DAC, configurable 6581 cutoff DAC,
//! and smooth continuous live Bit Crush interpolation.
#![cfg(feature = "ekv-filter")]

use sidv_core::circuit::{Circuit, Circuit6581};
use sidv_core::envelope::{AdsrMode, EnvelopeGenerator};
use sidv_core::{
    AdsrMode as CoreAdsrMode, BusLeakage, ChipConfig, ChipModel, DacBank, DacParams, FilterModel,
    SamplingMethod, Sid,
};

#[test]
fn fantasy_adsr_eliminates_delay_bug_and_wraparound_glitches() {
    // 1. Delay bug: lowering attack rate mid-cycle must never stall 32,768 cycles.
    let mut env = EnvelopeGenerator::default();
    env.set_mode(AdsrMode::Fantasy);
    env.set_attack_decay(0x70); // period 313
    env.set_control(0x01);
    for _ in 0..200 {
        env.clock();
    }
    assert_eq!(env.read_env(), 0);
    env.set_attack_decay(0x20); // period 63 (< current rate_counter 200)
    env.clock();
    assert_eq!(
        env.read_env(),
        1,
        "Fantasy ADSR must trigger immediately instead of stalling 32,768 cycles"
    );

    // 2. 0xFF -> 0x00 freeze glitch: rapid release->attack at peak must stay at 0xFF/Decay, not freeze at 0.
    let mut env = EnvelopeGenerator::default();
    env.set_mode(AdsrMode::Fantasy);
    env.set_attack_decay(0x07);
    env.set_sustain_release(0x77);
    env.set_control(0x01);
    while env.read_env() < 0xff {
        env.clock();
    }
    env.set_control(0x00);
    for _ in 0..3 {
        env.clock();
    }
    env.set_control(0x01);
    for _ in 0..400 {
        env.clock();
    }
    assert!(
        env.read_env() >= 0x77,
        "Fantasy ADSR must not wrap 0xFF->0x00 and freeze (got {})",
        env.read_env()
    );

    // 3. 0x00 -> 0xFF pop glitch: rapid attack->release from zero must stay at 0.
    let mut env = EnvelopeGenerator::default();
    env.set_mode(AdsrMode::Fantasy);
    env.set_attack_decay(0x77);
    env.set_sustain_release(0x77);
    env.set_control(0x01);
    for _ in 0..3 {
        env.clock();
    }
    env.set_control(0x00);
    for _ in 0..400 {
        env.clock();
    }
    assert_eq!(
        env.read_env(),
        0,
        "Fantasy ADSR must not wrap 0x00->0xFF pop on rapid release"
    );

    // 4. Raising sustain while in DecaySustain below sustain must not underflow to 0.
    let mut env = EnvelopeGenerator::default();
    env.set_mode(AdsrMode::Fantasy);
    env.set_attack_decay(0x00);
    env.set_sustain_release(0x20); // sustain = 0x22
    env.set_control(0x01);
    for _ in 0..50_000 {
        env.clock();
    }
    assert_eq!(env.read_env(), 0x22);
    env.set_sustain_release(0x80); // raise sustain to 0x88
    for _ in 0..50_000 {
        env.clock();
    }
    assert_eq!(
        env.read_env(),
        0x22,
        "Fantasy ADSR must hold cleanly instead of decaying past raised sustain to 0"
    );
}

#[test]
fn physical_time_bus_leakage_is_clock_invariant_and_zero_drift_is_clean() {
    // PhysicalTime: decaying floating bus for 60 ms at 1x vs 4x clock must match.
    let run_physical = |bend: f64| -> u8 {
        let mut cfg = ChipConfig::new(ChipModel::Mos6581);
        cfg.clock_freq = 1_000_000;
        cfg.sampling_method = SamplingMethod::None;
        cfg.circuit.bus_leakage = BusLeakage::PhysicalTime;
        cfg.circuit.clock_bend = bend;
        let mut sid = Sid::from_chip_config(&cfg);
        sid.write(0x0e, 0x00);
        sid.write(0x0f, 0x20);
        sid.write(0x10, 0x00);
        sid.write(0x11, 0x00); // pulse width 0 -> high pulse output 0xfff
        sid.write(0x12, 0x40); // voice 3 pulse
        sid.clock_delta(8);
        assert_eq!(sid.read(0x1b), 0xff);
        sid.write(0x12, 0x00); // float bus
        let cycles = (0.060 * 1_000_000.0 * bend).round() as u32;
        sid.clock_delta(cycles);
        sid.read(0x1b)
    };
    let at_1x = run_physical(1.0);
    let at_4x = run_physical(4.0);
    assert!(at_1x < 0xff && at_1x > 0, "expected partial physical decay, got {at_1x}");
    assert_eq!(
        at_1x, at_4x,
        "PhysicalTime floating bus decay must be clock-bend invariant"
    );

    // ZeroDrift: turning off waveform drives cleanly to DAC zero (0.0 AC, no bit-rot).
    let mut cfg = ChipConfig::new(ChipModel::Mos6581);
    cfg.clock_freq = 1_000_000;
    cfg.sampling_method = SamplingMethod::None;
    cfg.circuit.bus_leakage = BusLeakage::ZeroDrift;
    cfg.circuit.dac_balanced = true;
    let mut sid = Sid::from_chip_config(&cfg);
    sid.write(0x12, 0x40);
    sid.clock_delta(8);
    sid.write(0x12, 0x00);
    sid.clock_delta(2);
    assert_eq!(
        sid.read(0x1b),
        0x80,
        "ZeroDrift + balanced DAC must drive cleanly to 0x800 (OSC3 = 0x80)"
    );
    sid.clock_delta(100_000);
    assert_eq!(
        sid.read(0x1b),
        0x80,
        "ZeroDrift must remain completely stable over time"
    );
}

#[test]
fn balanced_dac_eliminates_6581_envelope_dc_thump() {
    let measure_step = |balanced: bool| -> f64 {
        let mut cfg = ChipConfig::new(ChipModel::Mos6581);
        cfg.filter_model = FilterModel::Ekv;
        cfg.sampling_method = SamplingMethod::None;
        cfg.circuit.dac_balanced = balanced;
        cfg.circuit.adsr_mode = CoreAdsrMode::Fantasy;
        cfg.circuit.bus_leakage = BusLeakage::ZeroDrift;
        let mut sid = Sid::from_chip_config(&cfg);
        sid.write(0x05, 0x00); // fast attack
        sid.write(0x06, 0xf0); // full sustain
        sid.write(0x17, 0x01); // route voice 1 into filter
        sid.write(0x18, 0x1f); // LP + full volume
        sid.write(0x16, 0x80); // mid cutoff
        // Let filter and board settle, then compare gate-ON vs gate-OFF control.
        sid.clock_delta(40_000);
        let mut control = sid.clone();
        // Gate ON with waveform still idle -> only envelope ramps 0 -> 255!
        sid.write(0x04, 0x01);
        let mut peak_delta = 0.0f64;
        for _ in 0..8_000 {
            sid.clock();
            control.clock();
            peak_delta = peak_delta.max((sid.output_volts() - control.output_volts()).abs());
        }
        peak_delta
    };
    let vintage_thump = measure_step(false);
    let balanced_thump = measure_step(true);
    assert!(
        vintage_thump > 0.05,
        "vintage 6581 should exhibit envelope DC thump, got {vintage_thump} V"
    );
    assert!(
        balanced_thump < 1e-9,
        "DC-balanced multiplying DAC must eliminate envelope DC thump, got {balanced_thump} V"
    );
}

#[test]
fn configurable_6581_cutoff_dac_is_monotonic_when_clean() {
    let mut stock = ChipConfig::new(ChipModel::Mos6581);
    stock.filter_model = FilterModel::Ekv;
    stock.sampling_method = SamplingMethod::None;
    let mut clean = stock;
    clean.circuit.mos6581 = Circuit6581 {
        cutoff_dac: DacParams {
            r2r_ratio: 2.0,
            leakage: 0.0,
            terminated: true,
        },
        ..Circuit6581::STOCK
    };
    let mut sid_stock = Sid::from_chip_config(&stock);
    let mut sid_clean = Sid::from_chip_config(&clean);
    let read_fc = |sid: &mut Sid, fc: u16| {
        sid.write(0x15, (fc & 7) as u8);
        sid.write(0x16, (fc >> 3) as u8);
        sid.probe().filter.cutoff_dac
    };
    // Vintage 6581 drops across power-of-two carry 1023 -> 1024; clean monotonic must strictly rise.
    assert!(
        read_fc(&mut sid_stock, 1023) > read_fc(&mut sid_stock, 1024),
        "stock 6581 cutoff DAC should be non-monotonic at 1023->1024"
    );
    let mut prev = -1;
    for fc in 0..2048u16 {
        let cur = read_fc(&mut sid_clean, fc);
        assert!(
            cur >= prev,
            "clean 6581 cutoff DAC must be monotonic at fc={fc}: {cur} < {prev}"
        );
        prev = cur;
    }
    assert!(read_fc(&mut sid_clean, 1024) > read_fc(&mut sid_clean, 1023));
}

#[test]
fn continuous_bit_crush_interpolates_smoothly_between_bank_steps() {
    let mut cfg = ChipConfig::new(ChipModel::Mos8580);
    cfg.filter_model = FilterModel::Ekv;
    cfg.sampling_method = SamplingMethod::None;
    cfg.circuit = Circuit::FANTASY;
    let mut sid = Sid::from_chip_config(&cfg);
    sid.set_dac_bank(DacBank::build_for(cfg.model, cfg.dac));
    sid.write(0x00, 0x00);
    sid.write(0x01, 0x10);
    sid.write(0x04, 0x21); // saw + gate
    sid.write(0x05, 0x00);
    sid.write(0x06, 0xf0);
    sid.write(0x18, 0x0f);
    sid.clock_delta(4000);

    // Measure audio output at 2.00, 2.025 (midpoint between 2.00 and 2.05 steps), and 2.05.
    let eval = |ratio: f64| {
        let mut s = sid.clone();
        s.set_live_dac_ratio(Some(ratio));
        s.clock_delta(128);
        s.output_volts()
    };
    let v_lo = eval(2.00);
    let v_mid = eval(2.025);
    let v_hi = eval(2.05);
    assert!(
        (v_hi - v_lo).abs() > 1e-5,
        "2.00 vs 2.05 DAC ratio must produce distinct voltages"
    );
    assert!(
        (v_mid - v_lo).abs() > 1e-6 && (v_mid - v_hi).abs() > 1e-6,
        "2.025 must smoothly interpolate rather than snap to 2.00 or 2.05: lo={v_lo}, mid={v_mid}, hi={v_hi}"
    );
}
