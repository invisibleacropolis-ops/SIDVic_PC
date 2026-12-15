//! Production rack, firmware and SID lanes; no substitute devices.
use super::*;

#[test]
fn firmware_batches_use_finite_lanes_and_publish_committed_state() {
    let mut engine = Engine::new(48_000);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![ChipConfig::new(sidv_core::ChipModel::Mos8580); 8])
        .with_os(&[crate::synth::init_patch()], Layout::default()));
    controller.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 60, vel: 100 })).unwrap();
    if let Source::Rack(rack) = &mut engine.source {
        rack.machine.set_write_log(true);
        rack.run(1, &mut StorageStats::default());
        for i in 0..8 {
            rack.machine.read_sid(i, 27);
            let lane = rack.machine.sid_lane_status(i);
            assert!(lane.accepted > 1);
            assert_eq!(lane.committed, 1, "one cycle cannot latch the entire firmware batch");
        }
        rack.run(31, &mut StorageStats::default());
        let _ = rack.machine.take_audio();
        let commits = rack.machine.take_lane_log();
        assert!(commits.iter().any(|a| commits.iter().any(|b| a.sid != b.sid && a.at == b.at)));
        for i in 0..8 {
            let lane = rack.machine.sid_lane_status(i);
            assert_eq!(lane.accepted, lane.committed);
            assert_eq!(lane.pending, 0);
            assert_eq!(lane.rejected, 0);
        }
    } else { unreachable!(); }
    engine.fill_at(&mut [0.0; 480], 1_000_000);
    let telemetry = engine.telemetry();
    let snapshot = telemetry.lock().unwrap();
    assert_eq!(snapshot.sid_lanes.len(), 8);
    assert!(snapshot.sid_lanes.iter().all(|s| s.committed > 0 && s.last_commit.is_some()));
}

#[test]
fn a_slow_full_lane_stalls_only_its_firmware_writer_not_the_physical_machine() {
    let mut rack = Rack::new(VideoStandard::Pal, vec![ChipConfig::new(sidv_core::ChipModel::Mos8580); 2])
        .with_os(&[crate::synth::init_patch()], Layout::default());
    rack.machine.sid_mut(0).set_live_clock(1.0 / 128.0);
    for value in 0..sidv_c64::LANE_CAPACITY { rack.machine.queue_sid_write(0, 24, value as u8).unwrap(); }
    rack.run(256, &mut StorageStats::default());
    rack.machine.read_sid(0, 27);
    rack.machine.read_sid(1, 27);
    assert_eq!(rack.machine.cycle(), 256);
    assert_eq!(rack.machine.sid(0).cycle(), 2);
    let slow = rack.machine.sid_lane_status(0);
    let normal = rack.machine.sid_lane_status(1);
    assert!(slow.backpressure > 0);
    assert_eq!(slow.committed, 2);
    assert_eq!(slow.rejected, 0);
    assert!(normal.committed > 0);
    assert_eq!(normal.backpressure, 0);
    assert_eq!(rack.os.as_ref().unwrap().engine(0).updates(), 0);
    assert_eq!(rack.os.as_ref().unwrap().engine(1).updates(), 1);
}

#[test]
fn raw_host_register_commands_share_the_finite_lane_and_report_overflow() {
    let mut engine = Engine::new(48_000);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![ChipConfig::new(sidv_core::ChipModel::Mos8580)]));
    for value in 0..sidv_c64::LANE_CAPACITY + 1 {
        controller.push(EngineCommand::Control(Command::WriteReg { sid: 0, reg: 24, value: value as u8 })).unwrap();
    }
    engine.fill_at(&mut [0.0; 480], 1_000_000);
    let telemetry = engine.telemetry();
    let snapshot = telemetry.lock().unwrap();
    assert_eq!(snapshot.sid_lanes[0].rejected, 1);
    assert_eq!(snapshot.sid_lanes[0].committed, sidv_c64::LANE_CAPACITY as u64);
    assert_eq!(snapshot.storage.command_drops, 1);
}
