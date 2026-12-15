//! Actual SID/board/reconstruction operations; no substituted audio generator.
use sidv_core::{ChipConfig,ChipModel,SamplingMethod,Sid};

fn sounding(model:ChipModel,method:SamplingMethod)->Sid {
    let mut c=ChipConfig::new(model);c.sampling_method=method;
    let mut sid=Sid::from_chip_config(&c);
    for base in [0,7,14] {for (reg,value) in [(0,0x69),(1,0x42),(5,0),(6,0xf0),(4,0x21)] {sid.write(base+reg,value);}}
    sid.write(24,15);sid
}

#[test]
fn actual_physical_samples_are_quantized_only_at_the_requested_pcm_boundary() {
    for model in [ChipModel::Mos6581,ChipModel::Mos8580] {
        for method in [SamplingMethod::None,SamplingMethod::Resample] {
            let mut voltage=sounding(model,method);let mut pcm=voltage.clone();
            let mut raw=[0.0f64;1024];let mut encoded=[0i16;1024];
            for _ in 0..12 {
                let n=voltage.sample_frames(&mut raw,1);assert_eq!(pcm.sample_frames(&mut encoded,1),n);
                for i in 0..n {assert_eq!(encoded[i],sidv_core::output::pcm16(raw[i]));assert!(raw[i].is_finite());}
            }
            assert!(voltage.output_diagnostics().peak_abs_volts>0.01);
            assert_eq!(voltage.output_diagnostics().pcm_clipped,0);
            let probe=voltage.probe();let p=probe.physical_filter.unwrap();
            assert_eq!(probe.sample_volts,voltage.output_volts());
            assert_eq!(probe.sample_volts,probe.ext.output_volts);
            for i in 0..2 {
                assert_eq!(p.charge_coulombs[i],p.capacitor_volts[i]*p.requested_capacitance_farads[i]);
                assert!(p.last_step_current_amps[i].is_finite());
                assert!(p.opamp_constraint_residual_volts[i].abs()<0.02);
            }
        }
    }
}

#[test]
fn raw_cycle_voltage_matches_an_independently_clocked_actual_board_probe() {
    for model in [ChipModel::Mos6581,ChipModel::Mos8580] {
        let mut sampled=sounding(model,SamplingMethod::None);let mut stepped=sampled.clone();
        let mut raw=[0.0f64;512];let(n,rest)=sampled.sample(512,&mut raw,1);assert_eq!((n,rest),(512,0));
        for &volts in &raw {stepped.clock();assert_eq!(volts,stepped.probe().ext.output_volts);}
    }
}
