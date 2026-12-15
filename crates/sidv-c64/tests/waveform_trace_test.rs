//! Actual CPU/machine bus and lazy SID sampling against pinned C++ traces.
#[path = "../../sidv-core/tests/support/wave_reference.rs"]
mod reference;
use sidv_c64::{Machine, MachineConfig, SidSlot, VideoStandard};
use sidv_core::ChipConfig;

#[test]
fn current_time_machine_reads_match_waveform_reference_for_both_video_clocks() {
    for video in [VideoStandard::Pal, VideoStandard::Ntsc] {
        for trace in reference::traces() {
            let mut cfg = ChipConfig::new(trace.model);
            cfg.clock_freq = video.clock_hz();
            if trace.strong {
                cfg.circuit.wave_mixer = sidv_core::circuit::WaveMixer::StrongPs;
            }
            let mut machine = Machine::new(&MachineConfig {
                video,
                sids: vec![SidSlot {
                    base: 0xd400,
                    chip: cfg,
                }],
            });
            machine.mem.ram_mut()[0xc000..0xc003].copy_from_slice(&[0x4c, 0, 0xc0]);
            machine.cpu.regs.pc = 0xc000;
            machine.cpu.regs.sp = 0xff;
            machine.cpu.regs.p = 0x24;
            for r in [4, 11, 18] {
                machine.write_sid(0, r, 0x28);
            }
            machine.run(3);
            for r in [4, 11, 18] {
                machine.write_sid(0, r, 0);
            }
            machine.run(2);
            let (mut now, mut write) = (0, 0);
            for (cycle, expected) in trace.rows {
                while write < trace.writes.len() && trace.writes[write].0 < cycle {
                    let (at, reg, value) = trace.writes[write];
                    machine.run(at - now);
                    now = at;
                    machine.write_sid(0, reg, value);
                    write += 1;
                }
                machine.run(cycle - now);
                now = cycle;
                let osc3 = machine.read_sid(0, 0x1b);
                assert_eq!(
                    reference::observed(machine.sid(0).probe(), osc3),
                    expected,
                    "{} cycle {cycle}, {video:?}",
                    trace.name
                );
                assert_eq!(machine.read_sid(0, 0x1b), osc3);
            }
            assert!(!machine.take_audio()[0].is_empty());
        }
    }
}

#[test]
fn published_noise_writeback_programs_pass_on_the_real_6510_and_sid() {
    use sidv_core::ChipModel;
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/waveform/vice");
    for (model, suffix, second) in [
        (ChipModel::Mos6581, "old", 0x14),
        (ChipModel::Mos8580, "new", 0x12),
    ] {
        for test in [1, 2] {
            let bytes =
                std::fs::read(root.join(format!("noise_writeback_test{test}-{suffix}.prg")))
                    .unwrap();
            let start = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
            let mut machine = Machine::new(&MachineConfig {
                video: VideoStandard::Pal,
                sids: vec![SidSlot {
                    base: 0xd400,
                    chip: ChipConfig::new(model),
                }],
            });
            machine.mem.ram_mut()[start..start + bytes.len() - 2].copy_from_slice(&bytes[2..]);
            machine.cpu.regs.pc = 0x080d; // Published BASIC SYS 2061 entry.
            machine.cpu.regs.sp = 0xff;
            machine.cpu.regs.p = 0x24;
            let mut border = 0;
            for _ in 0..30000 {
                machine.run(1000);
                machine.take_audio();
                border = machine.vic.read(0x20) & 15;
                if border == 2 || border == 5 {
                    break;
                }
            }
            let result = &machine.mem.ram()[0x400..0x402];
            println!(
                "{model:?} published test {test}: cycle {}, border {border}, bytes {result:02x?}",
                machine.cycle()
            );
            assert_eq!(
                border, 5,
                "{model:?} published test {test}, bytes {result:02x?}"
            );
            let expected = if test == 1 { [0xfe, 0xfe] } else { [0, second] };
            assert_eq!(result, &expected);
        }
    }
}

#[test]
fn published_nata_tune_is_invariant_to_machine_render_partitions() {
    use sidv_c64::{SidFile, Tune, TuneOptions};
    use sidv_core::ChipModel;
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/waveform/vice/D1_+_81_wave_test.sid");
    let bytes = std::fs::read(path).unwrap();
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let render = |step: u64| {
            let opts = TuneOptions {
                song: Some(1),
                video: Some(VideoStandard::Pal),
                models: vec![ChipConfig::new(model)],
            };
            let mut tune = Tune::load(SidFile::parse(&bytes).unwrap(), &opts).unwrap();
            tune.machine.set_write_log(true);
            let (mut audio, mut writes) = (Vec::new(), Vec::new());
            let mut left = 1_000_000;
            while left > 0 {
                let count = left.min(step);
                tune.run(count);
                left -= count;
                audio.extend(tune.machine.take_audio()[0].iter().copied());
                writes.extend(tune.machine.take_write_log());
            }
            (audio, writes, tune.machine.sid(0).read_digital_state())
        };
        let a = render(64);
        let b = render(4096);
        assert_eq!(a, b, "{model:?}: actual player driver/CPU/SID paths");
        assert!(a.1.iter().any(|w| w.reg % 7 == 4 && w.value & 0xf0 == 0xd0));
        assert!(a.1.iter().any(|w| w.reg % 7 == 4 && w.value & 0xf0 == 0x80));
        assert!(!a.0.is_empty());
    }
}
