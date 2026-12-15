//! Real machine scheduling against explicitly clocked real SID intervals.
use sidv_c64::{Machine, MachineConfig, SidSlot, VideoStandard};
use sidv_core::{ChipConfig, ChipModel, SamplingMethod};

fn machine(model: ChipModel, bend: f64) -> Machine {
    let mut chip = ChipConfig::new(model);
    chip.sampling_method = SamplingMethod::Resample;
    chip.circuit.clock_bend = bend;
    let mut m = Machine::new(&MachineConfig {
        video: VideoStandard::Pal,
        sids: vec![SidSlot { base: 0xd400, chip }],
    });
    m.mem.ram_mut()[0xc000..0xc003].copy_from_slice(&[0x4c, 0, 0xc0]);
    m.cpu.regs.pc = 0xc000;
    for (r, v) in [
        (0, 0x34),
        (1, 0x12),
        (4, 0x21),
        (5, 0),
        (6, 0xf0),
        (21, 0),
        (22, 100),
        (23, 8),
        (24, 31),
    ] {
        m.write_sid(0, r, v);
    }
    m.sid_mut(0).set_ext_in_volts(0.1);
    m
}

#[test]
fn analog_evolves_during_partial_holds_without_a_digital_edge() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut m = machine(model, 1.0 / 128.0);
        let before = m.sid(0).probe();
        let mut explicit = m.sid(0).clone();
        m.queue_sid_write(0, 0, 0x77).unwrap();
        m.run(63);
        m.read_sid(0, 27);
        for _ in 0..63 {
            assert!(
                explicit.advance_analog_seconds(1.0 / f64::from(VideoStandard::Pal.clock_hz()))
            );
        }
        let after = m.sid(0).probe();
        assert_eq!(after.cycle, before.cycle);
        assert_eq!(after.voices, before.voices);
        assert_eq!(m.sid_lane_status(0).committed, 0);
        assert_ne!(
            after.physical_filter.unwrap().charge_coulombs,
            before.physical_filter.unwrap().charge_coulombs
        );
        assert_eq!(after.physical_filter, explicit.probe().physical_filter);
        assert_eq!(after.ext, explicit.probe().ext);
        let held = after;
        m.read_sid(0, 27);
        m.read_sid(0, 28);
        assert_eq!(
            m.sid(0).probe(),
            held,
            "inspection may not consume analog time twice"
        );
    }
}

#[test]
fn clock_change_preserves_prior_elapsed_time_and_splits_the_next_edge() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut m = machine(model, 0.5);
        let mut explicit = m.sid(0).clone();
        let dt = 1.0 / f64::from(VideoStandard::Pal.clock_hz());
        m.run(1);
        m.read_sid(0, 27);
        explicit.advance_analog_seconds(dt);
        assert_eq!(
            m.sid(0).probe().physical_filter,
            explicit.probe().physical_filter
        );
        let previous = m.sid(0).probe().physical_filter.unwrap();
        m.sid_mut(0).set_live_clock(1.0);
        let edited = m.sid(0).probe().physical_filter.unwrap();
        assert_eq!(
            edited.last_step_current_amps,
            previous.last_step_current_amps
        );
        assert_eq!(edited.step_seconds, previous.step_seconds);
        explicit.set_live_clock(1.0);
        m.run(1);
        m.read_sid(0, 27);
        explicit.advance_analog_seconds(dt * 0.5);
        explicit.clock_digital_edge();
        explicit.advance_analog_seconds(dt * 0.5);
        assert_eq!(m.sid(0).probe().cycle, 1);
        assert_eq!(
            m.sid(0).probe().physical_filter,
            explicit.probe().physical_filter
        );
        assert_eq!(m.sid(0).probe().ext, explicit.probe().ext);
        assert_eq!(m.sid(0).probe().voices, explicit.probe().voices);
    }
}

fn partitioned(model: ChipModel, partition: u64) -> (sidv_core::Probe, Vec<f64>) {
    let mut m = machine(model, 1.0 / 128.0);
    let mut audio = Vec::new();
    for (end, bend) in [
        (1000, 1.0 / 128.0),
        (2000, 0.713),
        (3000, 2.35),
        (4000, 8.0),
        (5000, 1.0),
    ] {
        m.sid_mut(0).set_live_clock(bend);
        while m.cycle() < end {
            m.run(partition.min(end - m.cycle()));
            audio.extend(m.take_audio().remove(0));
        }
    }
    (m.sid(0).probe(), audio)
}

#[test]
fn reads_and_drains_preserve_canonical_time_across_fractional_clock_edits() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let expected = partitioned(model, 512);
        for partition in [1, 64, 127, 2048] {
            assert_eq!(
                partitioned(model, partition),
                expected,
                "{model:?}/{partition}"
            );
        }
    }
}
