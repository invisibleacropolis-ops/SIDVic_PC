//! Caller-owned drains compared with actual offline SID render/mix operations.
use sidv_c64::{Machine, MachineConfig, SidSlot, VideoStandard, mix_mono};
use sidv_core::{ChipConfig, ChipModel, SamplingMethod};

#[test]
fn reusable_mono_drain_matches_offline_mix_and_small_output_retains_audio() {
    for video in [VideoStandard::Pal, VideoStandard::Ntsc] {
        for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
            for method in [SamplingMethod::Resample, SamplingMethod::None] {
                for count in [1, 8] {
                    let mut cfg = ChipConfig::new(model);
                    cfg.sampling_method = method;
                    if method == SamplingMethod::None {
                        cfg.circuit.clock_bend = 8.0;
                    }
                    let machine = MachineConfig {
                        video,
                        sids: (0..count)
                            .map(|c| SidSlot {
                                base: 0xd400 + c * 0x20,
                                chip: cfg,
                            })
                            .collect(),
                    };
                    let mut reference = Machine::new(&machine);
                    let mut reusable = Machine::new(&machine);
                    reusable.prepare_audio_storage(4160);
                    for m in [&mut reference, &mut reusable] {
                        m.mem.ram_mut()[0xc000..0xc003].copy_from_slice(&[0x4c, 0, 0xc0]);
                        m.cpu.regs.pc = 0xc000;
                        for c in 0..usize::from(count) {
                            for (r, v) in
                                [(0, 0x29), (1, 0x41), (4, 0x21), (5, 0), (6, 0xf0), (24, 15)]
                            {
                                m.write_sid(c, r, v);
                            }
                        }
                    }
                    let mut output = [0.0f64; 4160];
                    let mut audible = false;
                    for _ in 0..8 {
                        reference.run(512);
                        reusable.run(512);
                        let expected = mix_mono(&reference.take_audio());
                        if !expected.is_empty() {
                            assert_eq!(reusable.drain_mono_into(&mut []), Err(expected.len()));
                        }
                        let n = reusable.drain_mono_into(&mut output).unwrap();
                        assert_eq!(n, expected.len(), "{video:?}/{model:?}/{method:?}/{count}");
                        for (i, (&actual, &want)) in output[..n].iter().zip(&expected).enumerate() {
                            assert!(
                                (actual - want).abs() <= 1e-13,
                                "{video:?}/{model:?}/{method:?}/{count} sample {i}: {actual} vs {want}"
                            );
                        }
                        audible |= output[..n].iter().any(|&v| v != 0.0);
                        assert_eq!(reusable.drain_mono_into(&mut output), Ok(0));
                    }
                    assert!(audible);
                }
            }
        }
    }
}
