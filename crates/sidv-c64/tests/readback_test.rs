//! Host-side current-time reads against independently advanced real SID instances.

use sidv_c64::{Machine, MachineConfig, SidSlot, VideoStandard};
use sidv_core::sampler::fixed::{
    CubicVoltageAcquisition, FixedReconstruction, ReconstructionKernel,
};
use sidv_core::{ChipConfig, ChipModel, Sid};

#[test]
fn host_reads_catch_up_without_writes_or_losing_audio() {
    for video in [VideoStandard::Pal, VideoStandard::Ntsc] {
        for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
            for count in [1, 8] {
                let mut config = ChipConfig::new(model);
                config.clock_freq = video.clock_hz();
                let mut machine = Machine::new(&MachineConfig {
                    video,
                    sids: (0..count)
                        .map(|i| SidSlot {
                            base: 0xd400 + i as u16 * 0x20,
                            chip: config,
                        })
                        .collect(),
                });
                // Park the actual CPU; it must not accidentally touch a SID.
                machine.mem.ram_mut()[0xc000..0xc003].copy_from_slice(&[0x4c, 0x00, 0xc0]);
                machine.cpu.regs.pc = 0xc000;
                machine.cpu.regs.sp = 0xff;
                machine.cpu.regs.p = 0x24;
                let mut references: Vec<_> =
                    (0..count).map(|_| Sid::from_chip_config(&config)).collect();
                for (i, sid) in references.iter_mut().enumerate() {
                    for (reg, value) in [
                        (0x0e, 0x34 + i as u8),
                        (0x0f, 0x12),
                        (0x13, 0x00),
                        (0x14, 0xf0),
                        (0x12, 0x21),
                        (0x18, 0x0f),
                    ] {
                        machine.write_sid(i, reg, value);
                        sid.write(reg, value);
                    }
                }
                machine.set_write_log(true);
                let mut reference_audio = vec![Vec::new(); count];
                let kernel =
                    ReconstructionKernel::prepare_acquired(video.clock_hz(), config.sample_freq)
                        .unwrap();
                let mut acquisition = vec![CubicVoltageAcquisition::default(); count];
                let mut reconstruction: Vec<_> = (0..count)
                    .map(|_| FixedReconstruction::new(kernel.clone()))
                    .collect();
                let mut previous = 0;
                for now in [1, 31, 32, 1000, 1001, 10_000] {
                    machine.run(now - previous);
                    // Inspection is intentionally lazy; reads, not register writes
                    // or an audio drain, must make OSC3 and ENV3 current.
                    assert_eq!(machine.sid(0).probe().cycle, previous);
                    for (i, sid) in references.iter_mut().enumerate() {
                        for _ in previous..now {
                            sid.clock();
                            let v = acquisition[i]
                                .push_endpoint(CubicVoltageAcquisition::END, sid.output_volts())
                                .unwrap()
                                .unwrap();
                            reconstruction[i].push_voltage(v).unwrap();
                            while let Some(v) = reconstruction[i].pop_voltage() {
                                reference_audio[i].push(v);
                            }
                        }
                        assert_eq!(
                            machine.read_sid(i, 0x1b),
                            sid.read(0x1b),
                            "OSC3 {video:?} {model:?} slot {i} at {now}"
                        );
                        assert_eq!(
                            machine.read_sid(i, 0x1c),
                            sid.read(0x1c),
                            "ENV3 {video:?} {model:?} slot {i} at {now}"
                        );
                        assert_eq!(machine.sid(i).probe().cycle, now);
                        // A second read at the same time must not advance twice.
                        assert_eq!(machine.read_sid(i, 0x3b), sid.read(0x1b));
                        assert_eq!(machine.sid(i).probe().cycle, now);
                    }
                    assert_eq!(machine.cycle(), now);
                    previous = now;
                }
                assert!(
                    references
                        .iter()
                        .all(|sid| sid.read(0x1b) != 0 && sid.read(0x1c) != 0)
                );
                assert!(
                    machine.take_write_log().is_empty(),
                    "reads must not force writes"
                );
                assert_eq!(
                    machine.take_audio(),
                    reference_audio,
                    "current reads retain every sample"
                );
                assert!(
                    machine.take_audio().iter().all(Vec::is_empty),
                    "audio drains once"
                );
            }
        }
    }
}
