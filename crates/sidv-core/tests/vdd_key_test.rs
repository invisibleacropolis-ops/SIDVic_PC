#![cfg(feature = "ekv-filter")]
use sidv_core::{ChipConfig, ChipModel, FilterModel, VddKey};

#[test]
fn supply_keys_follow_table_dependencies_and_ignore_live_controls() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut c = ChipConfig::new(model);
        c.filter_model = FilterModel::Ekv;
        let key = VddKey::from_config(&c).unwrap();
        let mut moved = c;
        moved.circuit.clock_bend = 2.0;
        moved.clock_freq = sidv_core::clock::NTSC;
        moved.sample_freq = 96_000;
        moved.circuit.ext_feedback = 0.5;
        moved.circuit.res_drive = 0.25;
        moved.circuit.wave_mixer = sidv_core::circuit::WaveMixer::Summed;
        moved.dac.r2r_ratio = 1.4;
        moved.ext_filter.load_ohms = 32.0;
        if model == ChipModel::Mos6581 {
            moved.circuit.mos6581.vdd += 1.0;
            moved.circuit.mos6581.ext_in_gain *= 0.5;
            moved.circuit.mos8580.voice_range *= 0.5;
        } else {
            moved.circuit.mos8580.vdd += 1.0;
            moved.circuit.mos8580.cap *= 0.5;
            moved.circuit.mos8580.ucox *= 0.5;
            moved.circuit.mos8580.dac_wl0 *= 0.5;
            moved.circuit.mos8580.ext_in_gain *= 0.5;
            moved.filter_curve = 0.75;
            moved.filter_bias = 0.25;
            moved.circuit.mos6581.voice_range *= 0.5;
        }
        assert_eq!(VddKey::from_config(&moved), Some(key));
        let mut changed = c;
        if model == ChipModel::Mos6581 {
            changed.circuit.mos6581.voice_range *= 0.5;
        } else {
            changed.circuit.mos8580.voice_range *= 0.5;
        }
        assert_ne!(VddKey::from_config(&changed), Some(key));
        changed = c;
        if model == ChipModel::Mos6581 {
            changed.circuit.mos6581.cap *= 0.5;
        } else {
            changed.circuit.mos8580.vref += 0.1;
        }
        assert_ne!(VddKey::from_config(&changed), Some(key));
        changed = c;
        changed.filter_curve = 0.75;
        assert_eq!(
            VddKey::from_config(&changed) == Some(key),
            model == ChipModel::Mos8580
        );
        changed.filter_model = FilterModel::Spline;
        assert_eq!(VddKey::from_config(&changed), None);
    }
}

#[test]
fn live_plan_reuses_grid_bases_and_tracks_an_off_grid_restore_point() {
    use sidv_core::VddPreparationKey;
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut c = ChipConfig::new(model);
        c.filter_model = FilterModel::Ekv;
        let key = VddPreparationKey::from_config(&c);
        if model == ChipModel::Mos6581 {
            c.circuit.mos6581.vdd += 1.0;
        } else {
            c.circuit.mos8580.vdd += 1.0;
        }
        c.circuit.clock_bend = 2.0;
        assert_eq!(VddPreparationKey::from_config(&c), key);
        if model == ChipModel::Mos6581 {
            c.circuit.mos6581.vdd += 0.13;
        } else {
            c.circuit.mos8580.vdd += 0.13;
        }
        assert_ne!(VddPreparationKey::from_config(&c), key);
    }
}
