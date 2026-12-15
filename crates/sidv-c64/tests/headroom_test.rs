use sidv_c64::{Machine,MachineConfig,SidSlot,VideoStandard,mix_mono};
use sidv_core::{ChipConfig,ChipModel,SamplingMethod};

fn machine(model:ChipModel,count:usize)->Machine {
    let mut chip=ChipConfig::new(model);chip.sampling_method=SamplingMethod::Resample;
    Machine::new(&MachineConfig{video:VideoStandard::Pal,sids:(0..count).map(|i|SidSlot{base:0xd400+i as u16*0x20,chip}).collect()})
}

#[test]
fn real_loaded_jacks_sum_without_chip_count_gain_or_numeric_saturation() {
    for model in [ChipModel::Mos6581,ChipModel::Mos8580] {
        let mut one=machine(model,1);let mut eight=machine(model,8);
        for sid in 0..8 {
            for base in [0,7,14] {for(reg,value)in[(0,0x69),(1,0x42),(5,0),(6,0xf0),(4,0x21)] {
                eight.write_sid(sid,base+reg,value);if sid==0{one.write_sid(0,base+reg,value);}
            }}
            eight.write_sid(sid,24,15);if sid==0{one.write_sid(0,24,15);}
        }
        one.run(100_000);eight.run(100_000);
        let single=one.take_audio();let branches=eight.take_audio();
        for branch in &branches {assert_eq!(branch,single.first().unwrap());}
        let summed=mix_mono(&branches);let peak=summed.iter().map(|v|v.abs()).fold(0.0f64,f64::max);
        assert!(peak>sidv_core::output::HOST_FULL_SCALE_VOLTS,"actual summer peak {peak}");
        for (sum,&v) in summed.iter().zip(&single[0]) {assert!((sum-8.0*v).abs()<1e-12);}
        let mut idle=machine(model,8);idle.run(100_000);let mut idle_branches=idle.take_audio();
        idle_branches[0]=single[0].clone();
        let mixed=mix_mono(&idle_branches);
        for i in 0..mixed.len() {
            let idle_sum: f64=idle_branches[1..].iter().map(|b|b[i]).sum();
            assert!((mixed[i]-idle_sum-single[0][i]).abs()<1e-12);
        }
    }
}
