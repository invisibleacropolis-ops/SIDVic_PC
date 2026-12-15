//! Production SID operation and owned configuration handovers.
use sidv_core::{CheckedConfig, ChipConfig, ChipModel, PreparedConfig, SamplingMethod, Sid};

fn tone(sid: &mut Sid) {
    for (r, v) in [
        (0, 0x23),
        (1, 0x31),
        (4, 0x21),
        (5, 0),
        (6, 0xf0),
        (21, 3),
        (22, 100),
        (23, 0xa1),
        (24, 0x1f),
    ] {
        sid.write(r, v);
    }
}
fn render(sid: &mut Sid, cycles: u32) -> Vec<i16> {
    let mut remaining = cycles;
    let mut out = Vec::new();
    let mut block = [0; 127];
    while remaining > 0 {
        let (n, rest) = sid.sample(remaining, &mut block, 1);
        out.extend_from_slice(&block[..n]);
        remaining = rest;
    }
    out
}

#[test]
fn unchanged_handover_preserves_the_actual_running_trajectory_and_live_controls() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for method in [SamplingMethod::None, SamplingMethod::Resample] {
            let mut cfg = ChipConfig::new(model);
            cfg.sampling_method = method;
            let mut sid = Sid::from_chip_config(&cfg);
            sid.set_dac_bank(sidv_core::DacBank::build(model));
            sid.set_live_dac_ratio(Some(1.4));
            sid.set_live_filter_range(0.3);
            sid.set_live_res_drive(0.2);
            sid.set_live_ext_feedback(0.1);
            sid.set_live_clock(0.5);
            tone(&mut sid);
            render(&mut sid, 12000);
            let mut control = sid.clone();
            let mut prepared = PreparedConfig::build(CheckedConfig::new(cfg).unwrap(), 17);
            let before = sidv_core::resource_activity();
            sid.apply_prepared(&mut prepared);
            assert_eq!(sidv_core::resource_activity(), before);
            assert_eq!(sid.read_digital_state(), control.read_digital_state());
            assert_eq!(sid.probe(), control.probe(), "{model:?}/{method:?}");
            assert_eq!(
                render(&mut sid, 30000),
                render(&mut control, 30000),
                "{model:?}/{method:?}"
            );
            sid.set_live_dac_ratio(None);
            control.set_live_dac_ratio(None);
            assert_eq!(render(&mut sid, 2000), render(&mut control, 2000));
        }
    }
}

#[test]
fn component_edits_conserve_charge_digital_phase_and_board_volts_without_clocking() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = ChipConfig::new(model);
        let mut sid = Sid::from_chip_config(&cfg);
        tone(&mut sid);
        render(&mut sid, 10000);
        let digital = sid.read_digital_state();
        let before = sid.probe();
        let mut target = cfg;
        target.circuit.mos6581.cap *= 10.0;
        target.circuit.mos8580.cap *= 10.0;
        target.ext_filter.load_ohms *= 0.5;
        let mut prepared = PreparedConfig::build(CheckedConfig::new(target).unwrap(), 1);
        let activity = sidv_core::resource_activity();
        sid.apply_prepared(&mut prepared);
        assert_eq!(sidv_core::resource_activity(), activity);
        let after = sid.probe();
        assert_eq!(sid.read_digital_state(), digital);
        assert_eq!(after.cycle, before.cycle);
        let a=after.physical_filter.unwrap();let b=before.physical_filter.unwrap();
        for i in 0..2 {
            let quant=a.requested_capacitance_farads[i]*a.volts_per_coordinate/16384.0;
            assert!((a.charge_coulombs[i]-b.charge_coulombs[i]).abs()<=2.0*quant);
        }
        assert!((after.ext.base_volts - before.ext.base_volts).abs() < 1e-12);
        assert!((after.ext.coupling_volts - before.ext.coupling_volts).abs() < 1e-12);
        assert!((after.ext.output_volts - before.ext.output_volts).abs() < 1e-12);
        assert!(!render(&mut sid, 10000).is_empty());
    }
}

#[test]
fn invalid_preparation_data_are_rejected_before_resource_work() {
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut examples = Vec::new();
        macro_rules! invalid { ($($field:ident).+) => {{ let mut c=ChipConfig::new(ChipModel::Mos6581); c.$($field).+ = value; examples.push(c); }} }
        invalid!(filter_curve);
        invalid!(filter_bias);
        invalid!(circuit.clock_bend);
        invalid!(circuit.ext_feedback);
        invalid!(circuit.res_drive);
        invalid!(circuit.mos6581.vdd);
        invalid!(circuit.mos6581.vth);
        invalid!(circuit.mos6581.cap);
        invalid!(circuit.mos6581.cap2);
        invalid!(circuit.mos6581.ucox);
        invalid!(circuit.mos6581.wl_vcr);
        invalid!(circuit.mos6581.wl_snake);
        invalid!(circuit.mos6581.dac_zero);
        invalid!(circuit.mos6581.dac_scale);
        invalid!(circuit.mos6581.voice_range);
        invalid!(circuit.mos6581.voice_dc);
        invalid!(circuit.mos6581.voice_dc_env);
        invalid!(circuit.mos6581.mixer_tr_ratio);
        invalid!(circuit.mos6581.mixer_ratio);
        invalid!(circuit.mos6581.volume_div);
        invalid!(circuit.mos6581.ext_in_gain);
        invalid!(circuit.mos8580.vdd);
        invalid!(circuit.mos8580.vth);
        invalid!(circuit.mos8580.vref);
        invalid!(circuit.mos8580.cap);
        invalid!(circuit.mos8580.cap2);
        invalid!(circuit.mos8580.ucox);
        invalid!(circuit.mos8580.dac_wl0);
        invalid!(circuit.mos8580.voice_range);
        invalid!(circuit.mos8580.mixer_ratio);
        invalid!(circuit.mos8580.volume_div);
        invalid!(circuit.mos8580.ext_in_gain);
        invalid!(dac.r2r_ratio);
        invalid!(dac.leakage);
        invalid!(env_dac.r2r_ratio);
        invalid!(env_dac.leakage);
        invalid!(ext_filter.r_base);
        invalid!(ext_filter.c_lp);
        invalid!(ext_filter.c_out);
        invalid!(ext_filter.load_ohms);
        for i in 0..16 {
            let mut c = ChipConfig::new(ChipModel::Mos6581);
            c.circuit.mos6581.resonance[i] = value;
            examples.push(c);
        }
        for i in 0..4 {
            let mut c = ChipConfig::new(ChipModel::Mos6581);
            c.circuit.mos8580.res_feedback[i] = value;
            examples.push(c);
            c = ChipConfig::new(ChipModel::Mos6581);
            c.circuit.mos8580.res_input[i] = value;
            examples.push(c);
        }
        let before = sidv_core::resource_activity();
        for c in examples {
            assert!(CheckedConfig::new(c).is_err());
        }
        assert_eq!(sidv_core::resource_activity(), before);
    }
    let mut bad = ChipConfig::new(ChipModel::Mos6581);
    bad.sample_freq = 7999; // outside the fixed-time output-rate envelope
    assert!(CheckedConfig::new(bad).is_err());
    bad = ChipConfig::new(ChipModel::Mos6581);
    bad.circuit.mos8580.res_input[0] = 0.0;
    assert!(CheckedConfig::new(bad).is_err());
}
