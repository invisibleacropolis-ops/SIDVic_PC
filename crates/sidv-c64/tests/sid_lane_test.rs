//! Actual machines and SID chips; requests and clocks exercise the real bridge.
use sidv_c64::{Machine, MachineConfig, SidSlot, VideoStandard, LANE_CAPACITY};
use sidv_core::{ChipConfig, ChipModel};

fn machine(chips: usize, model: ChipModel) -> Machine {
    let mut cfg = ChipConfig::new(model);
    cfg.sample_freq = 48_000;
    let mut m = Machine::new(&MachineConfig { video: VideoStandard::Pal,
        sids: (0..chips).map(|i| SidSlot { base: 0xd400 + i as u16 * 32, chip: cfg }).collect() });
    m.mem.ram_mut()[0xc000..0xc003].copy_from_slice(&[0x4c, 0, 0xc0]);
    m.cpu.regs.pc = 0xc000;
    m.cpu.regs.p = 0x24;
    m.set_write_log(true);
    m
}

#[test]
fn eight_lanes_serialize_25_writes_and_commit_concurrently() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut m = machine(8, model);
        for sid in 0..8 { for reg in 0..25 { m.queue_sid_write(sid, reg, reg + 1).unwrap(); } }
        for sid in 0..8 {
            assert_eq!(m.sid_lane_status(sid).committed, 0);
            assert_eq!(m.sid_lane_status(sid).pending, 25);
        }
        m.run(25);
        let _ = m.take_audio();
        let log = m.take_lane_log();
        assert_eq!(log.len(), 200);
        for (i, commit) in log.iter().enumerate() {
            assert_eq!(commit.at.cycle, (i / 8 + 1) as u64);
            assert_eq!(commit.at.fraction, 0);
            assert_eq!(commit.sid, (i % 8) as u8);
            assert_eq!(commit.write.reg, (i / 8) as u8);
            assert_eq!(commit.chip_cycle, commit.at.cycle);
        }
        for sid in 0..8 { assert_eq!(m.sid_lane_status(sid).committed, 25); }
    }
}

#[test]
fn slow_clock_has_bounded_credits_and_reads_do_not_flush_future_writes() {
    let mut m = machine(1, ChipModel::Mos8580);
    m.sid_mut(0).set_live_clock(1.0 / 128.0);
    for value in 0..LANE_CAPACITY { m.queue_sid_write(0, 24, value as u8).unwrap(); }
    let error = m.queue_sid_write(0, 24, 0xff).unwrap_err();
    assert_eq!(error.0.value, 0xff);
    m.read_sid(0, 27);
    assert_eq!(m.sid_lane_status(0).committed, 0);
    m.run(127);
    m.read_sid(0, 27);
    assert_eq!(m.sid_lane_status(0).pending, LANE_CAPACITY);
    m.run(1);
    m.read_sid(0, 27);
    let status = m.sid_lane_status(0);
    assert_eq!(status.committed, 1);
    assert_eq!(status.rejected, 1);
    assert_eq!(status.last_commit.unwrap().at.cycle, 128);
    assert_eq!(status.committed_regs[24], 0);
    assert_eq!(status.requested_regs[24], 0xff);
    m.run(128 * 63);
    m.read_sid(0, 27);
    let log = m.take_lane_log();
    assert_eq!(log.len(), LANE_CAPACITY);
    assert!(log.iter().enumerate().all(|(i, c)| c.write.value == i as u8 && c.at.cycle == 128 * (i as u64 + 1)));
}

#[test]
fn clock_edit_preserves_fractional_phase_and_retimes_pending_commit() {
    let mut m = machine(1, ChipModel::Mos8580);
    m.sid_mut(0).set_live_clock(0.5);
    m.queue_sid_write(0, 0, 0x34).unwrap();
    m.run(1);
    m.read_sid(0, 27);
    assert_eq!(m.sid_lane_status(0).committed, 0);
    m.sid_mut(0).set_live_clock(1.0);
    m.run(1);
    m.read_sid(0, 27);
    let log = m.take_lane_log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].at.cycle, 1);
    assert_eq!(log[0].at.fraction, 1 << 31);
    assert_eq!(log[0].chip_cycle, 1);
    assert_eq!(m.sid(0).probe().voices[0].freq, 0x34);
}

#[test]
fn real_6510_writes_keep_original_bus_cycles_and_bypass_native_queue() {
    let mut m = machine(1, ChipModel::Mos8580);
    m.mem.ram_mut()[0xc000..0xc00f].copy_from_slice(&[
        0xa9, 0x34, 0x8d, 0, 0xd4, 0xa9, 0x12, 0x8d, 1, 0xd4, 0x4c, 0x0a, 0xc0, 0xea, 0xea,
    ]);
    m.run(12);
    let log = m.take_write_log();
    assert_eq!(log.iter().map(|w| (w.cycle, w.reg, w.value)).collect::<Vec<_>>(), [(5, 0, 0x34), (11, 1, 0x12)]);
    assert_eq!(m.sid_lane_status(0).requested, 0);
    assert_eq!(m.sid(0).probe().voices[0].freq, 0x1234);
}

fn sequence(partition: u64, model: ChipModel) -> (Vec<sidv_c64::LaneCommit>, Vec<f64>) {
    let mut m = machine(1, model);
    let mut pcm = Vec::new();
    for (until, bend, writes) in [
        (0, 1.0, &[(0, 0x34), (1, 0x12), (5, 0), (6, 0xf0), (4, 0x21), (24, 15)][..]),
        (31, 0.5, &[(4, 0x28), (4, 0x20), (4, 0x21)][..]),
        (117, 2.5, &[(24, 0), (24, 15), (24, 0), (24, 15), (24, 15)][..]),
        (493, 0.7, &[(0, 0x78), (1, 0x56)][..]),
        (997, 8.0, &[(4, 0x28), (4, 0x21)][..]),
        (1499, 1.0, &[(24, 9)][..]),
        (30_000, 1.0, &[][..]),
    ] {
        while m.cycle() < until {
            m.run(partition.min(until - m.cycle()));
            pcm.extend(m.take_audio().remove(0));
        }
        m.sid_mut(0).set_live_clock(bend);
        for &(reg, value) in writes { m.queue_sid_write(0, reg, value).unwrap(); }
    }
    (m.take_lane_log(), pcm)
}

#[test]
fn frequency_test_and_volume_history_are_partition_invariant_through_clock_sweeps() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let expected = sequence(1, model);
        assert!(!expected.1.is_empty());
        assert_eq!(expected.0.iter().filter(|c| c.write.reg == 24 && c.write.value == 15).count(), 4, "even repeated volume writes are retained");
        for partition in [7, 64, 128, 2048] {
            let actual = sequence(partition, model);
            assert_eq!(actual.0, expected.0, "{model:?}, partition {partition}: exact commit history");
            assert_eq!(actual.1, expected.1, "{model:?}, partition {partition}: actual callback-source PCM");
        }
    }
}
