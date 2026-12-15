//! Actual SID/preparation/DAC operations and analytic Q=C*V invariants.
use sidv_core::{CheckedConfig,ChipConfig,ChipModel,PreparedConfig,SamplingMethod,Sid};
use sidv_core::variation::ComponentVariation;

fn sounding(cfg:ChipConfig)->Sid {
    let mut s=Sid::from_chip_config(&cfg);
    for(r,v)in[(0,0x69),(1,0x42),(5,0),(6,0xf0),(4,0x21),(21,3),(22,100),(23,0xa1),(24,0x1f)]{s.write(r,v);}
    s
}

#[test]
fn actual_dac_ladders_are_independent_including_live_waveform_modulation() {
    for model in [ChipModel::Mos6581,ChipModel::Mos8580] {
        let mut base=ChipConfig::new(model);base.sampling_method=SamplingMethod::Resample;
        let mut wave=base;wave.dac.r2r_ratio=1.8;
        let mut env=base;env.env_dac.r2r_ratio=1.9;env.env_dac.leakage=0.014;
        let mut chips=[sounding(base),sounding(wave),sounding(env)];
        let mut wave_changed=false;let mut env_changed=false;
        for _ in 0..500 {
            for s in &mut chips {s.clock();}
            let p=chips.each_ref().map(|s|s.probe());
            assert_eq!(p[0].voices[0].envelope_dac_fraction,p[1].voices[0].envelope_dac_fraction);
            assert_eq!(p[0].voices[0].waveform_dac_fraction,p[2].voices[0].waveform_dac_fraction);
            wave_changed |= p[0].voices[0].waveform_dac_fraction!=p[1].voices[0].waveform_dac_fraction;
            env_changed |= p[0].voices[0].envelope_dac_fraction!=p[2].voices[0].envelope_dac_fraction;
        }
        assert!(wave_changed && env_changed);
        let mut s=chips[2].clone();let before=s.probe().voices[0].envelope_dac_fraction;
        s.set_dac_bank(sidv_core::DacBank::build(model));s.set_live_dac_ratio(Some(1.4));
        assert_eq!(s.probe().voices[0].envelope_dac_fraction,before,"live wave control preserves configured envelope ladder");
        let mut next=env;next.env_dac.r2r_ratio=2.3;
        let wave_before=s.probe().voices[0].waveform_dac_fraction;
        let mut ready=PreparedConfig::build(CheckedConfig::new(next).unwrap(),1);
        s.apply_prepared(&mut ready);
        assert_eq!(s.probe().voices[0].waveform_dac_fraction,wave_before,"envelope handover preserves live waveform ladder");
    }
}

#[test]
fn actual_component_and_range_changes_conserve_charge_in_each_capacitor() {
    for model in [ChipModel::Mos6581,ChipModel::Mos8580] {
        for prepared in [false,true] {
            let mut cfg=ChipConfig::new(model);cfg.sampling_method=SamplingMethod::Resample;
            let mut s=sounding(cfg);s.clock_delta(20_000);
            let old=s.probe().physical_filter.unwrap();let cycle=s.cycle();
            cfg.circuit.mos6581.cap2*=1.5;cfg.circuit.mos8580.cap2*=1.5;
            if prepared {let mut ready=PreparedConfig::build(CheckedConfig::new(cfg).unwrap(),2);s.apply_prepared(&mut ready);}
            else{s.try_apply_config(&cfg).unwrap();}
            assert_eq!(s.cycle(),cycle);
            let changed=s.probe().physical_filter.unwrap();
            for i in 0..2 {
                let quant=changed.requested_capacitance_farads[i]*changed.volts_per_coordinate/16384.0;
                assert!((old.charge_coulombs[i]-changed.charge_coulombs[i]).abs()<=2.0*quant,"{model:?}/{prepared}, cap {i}");
            }
            assert_eq!(changed.requested_capacitance_farads[0],old.requested_capacitance_farads[0]);
            assert_eq!(changed.requested_capacitance_farads[1],old.requested_capacitance_farads[1]*1.5);
            s.set_live_filter_range(1.0);
            let range=s.probe().physical_filter.unwrap();
            for i in 0..2 {
                let quant=range.requested_capacitance_farads[i]*range.volts_per_coordinate/16384.0;
                assert!((changed.charge_coulombs[i]-range.charge_coulombs[i]).abs()<=2.0*quant);
            }
        }
    }
}

#[test]
fn recorded_stock_variation_is_repeatable_idempotent_and_validated() {
    for model in [ChipModel::Mos6581,ChipModel::Mos8580] {
        let base=ChipConfig::new(model);let recipe=ComponentVariation{seed:424242,tolerance_ppm:50_000};
        let a=base.with_stock_variation(recipe).unwrap();let b=base.with_stock_variation(recipe).unwrap();
        assert_eq!(a,b);assert_eq!(a,a.with_stock_variation(recipe).unwrap());
        assert_ne!(a.circuit.mos6581.cap,a.circuit.mos6581.cap2);assert_ne!(a.dac,a.env_dac);
        assert!(CheckedConfig::new(a).is_ok());
        assert!(base.with_stock_variation(ComponentVariation{tolerance_ppm:100_001,..recipe}).is_err());
        let mut invalid=base;invalid.circuit.mos6581.cap2=f64::NAN;assert!(CheckedConfig::new(invalid).is_err());
        let mut invalid=base;invalid.env_dac.r2r_ratio=0.0;assert!(CheckedConfig::new(invalid).is_err());
    }
}
