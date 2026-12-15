//! Real engine, parser, cartridge and queues; no MIDI service or chip substitute.
use sidv_app::engine::{Engine, EngineCommand, Rack, QUEUE_CAPACITY};
use sidv_c64::VideoStandard;
use sidv_core::{ChipConfig, ChipModel};
use sidv_fw::midi::{Event, Source};
use sidv_app::midi_io::{MidiBytes, MidiSender, midi_channel, forward};

fn engine() -> (Engine, sidv_app::engine::Controller) {
    let mut engine = Engine::new(48_000);
    let control = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![ChipConfig::new(ChipModel::Mos8580)])
        .with_os(&[sidv_app::synth::init_patch()], Default::default()));
    (engine, control)
}

#[test]
fn chip_control_applies_while_gui_telemetry_is_locked() {
    let (mut engine, mut control) = engine();
    let (mut reference, mut reference_control) = self::engine();
    let (mut unchanged, mut unchanged_control) = self::engine();
    let mut patch = sidv_app::synth::init_patch();
    patch.osc[0].wave = sidv_fw::os::patch::Wave::Mixed;
    for controller in [&mut control, &mut reference_control, &mut unchanged_control] {
        controller.push(EngineCommand::SetSlotPatch { slot: 0, patch: Box::new(patch) }).unwrap();
        controller.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 60, vel: 100 })).unwrap();
    }
    let telemetry = engine.telemetry();
    let _held = telemetry.lock().unwrap();
    control.push(EngineCommand::Event(Event::Control {
        ch: 0, source: Source::Nrpn(9 * 128 + 3), value: u32::MAX,
    })).unwrap();
    reference_control.push(EngineCommand::ChipKnobs { chip: 0, knobs: sidv_fw::param::ChipKnobs {
        wave_stack: true, ..Default::default()
    }}).unwrap();
    let mut actual_audio = vec![0.0; 4800];
    let mut expected_audio = vec![0.0; 4800];
    let mut unchanged_audio = vec![0.0; 4800];
    engine.fill_at(&mut actual_audio, 1_000_000);
    reference.fill_at(&mut expected_audio, 1_000_000);
    unchanged.fill_at(&mut unchanged_audio, 1_000_000);
    assert_ne!(expected_audio, unchanged_audio, "control must change actual rendered sound");
    let different = actual_audio.iter().zip(&expected_audio).filter(|(a, b)| a != b).count();
    assert_eq!(different, 0, "MIDI must apply without a GUI echo or telemetry lock");
}

#[test]
fn panic_is_admitted_even_when_event_queue_is_full() {
    let (mut engine, mut control) = engine();
    for _ in 0..QUEUE_CAPACITY {
        control.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 60, vel: 100 })).unwrap();
    }
    assert!(control.push(EngineCommand::AllNotesOff).is_ok(), "panic must bypass a saturated event queue");
    engine.fill_at(&mut [0.0; 480], 1_000_000);
    assert!(engine.probe(0).unwrap().voices.iter().all(|v| v.control & 1 == 0));
}

fn attach(engine: &mut Engine, control: &mut sidv_app::engine::Controller, input: u8, capacity: usize) -> MidiSender {
    let (tx, rx) = midi_channel(capacity);
    control.push(EngineCommand::AttachInput { input, rx: Box::new(rx) }).unwrap();
    control.push(EngineCommand::SetUnlimited { input, on: true }).unwrap();
    engine.fill_at(&mut [0.0; 480], 1_000_000);
    tx
}
fn bytes(tx: &mut MidiSender, input: u8, data: &[u8]) {
    let mut padded = [0; 3];
    padded[..data.len()].copy_from_slice(data);
    tx.push(MidiBytes { input, at_us: 1_000_000, len: data.len() as u8, data: padded, event: None }).unwrap();
}
fn advance(engine: &mut Engine) {
    for _ in 0..3 { engine.fill_at(&mut [0.0; 480], 1_100_000); }
}
fn gates(engine: &Engine) -> usize {
    engine.probe(0).unwrap().voices.iter().filter(|v| v.control & 1 != 0).count()
}

#[test]
fn ingress_overflow_releases_notes_and_resets_partial_parser_and_pedal() {
    let (mut engine, mut control) = engine();
    let mut tx = attach(&mut engine, &mut control, 0, 2);
    bytes(&mut tx, 0, &[0x90, 60, 100]);
    advance(&mut engine);
    assert!(gates(&engine) > 0);
    bytes(&mut tx, 0, &[0xb0, 64, 127]);
    bytes(&mut tx, 0, &[0x80, 60, 0]);
    advance(&mut engine);
    assert!(gates(&engine) > 0, "sustain must actually hold the released note");
    bytes(&mut tx, 0, &[0xb0, 99, 9]);
    bytes(&mut tx, 0, &[0xb0, 98, 3]);
    advance(&mut engine);
    bytes(&mut tx, 0, &[0x90, 61]); // genuine unfinished NoteOn in the parser
    advance(&mut engine);
    bytes(&mut tx, 0, &[0xf8]);
    bytes(&mut tx, 0, &[0xf8]);
    let lost_release = MidiBytes { input: 0, at_us: 1_000_000, len: 3, data: [0x80, 60, 0], event: None };
    assert!(tx.push(lost_release).is_err());
    assert!(tx.push(lost_release).is_err(), "quarantine holds until consumer resets input");
    advance(&mut engine);
    assert_eq!(gates(&engine), 0, "a dropped release cannot leave a held voice");
    bytes(&mut tx, 0, &[127]); // must not complete the pre-loss NoteOn
    bytes(&mut tx, 0, &[0xb0, 6, 127]); // must not reuse the pre-loss NRPN selection
    advance(&mut engine);
    assert_eq!(gates(&engine), 0);
    assert!(!engine.telemetry().lock().unwrap().changes.iter().any(|e| e.1.0 == 291 && e.2 != 0));
    bytes(&mut tx, 0, &[0x90, 62, 100]);
    advance(&mut engine);
    assert!(gates(&engine) > 0, "fresh status restores normal input");
    bytes(&mut tx, 0, &[0x80, 62, 0]);
    advance(&mut engine);
    assert_eq!(gates(&engine), 0, "stale sustain cannot retain the next note");
    let stats = engine.telemetry().lock().unwrap().storage;
    assert_eq!(stats.midi_dropped, 2);
    assert_eq!(stats.midi_recoveries, 1);
    assert!(stats.midi_discarded >= 2);
    println!("overflow recovery: {stats:?}");
}

#[test]
fn source_loss_does_not_release_another_inputs_sustained_note() {
    let (mut engine, mut control) = engine();
    let mut patch = sidv_app::synth::init_patch();
    patch.poly = true;
    control.push(EngineCommand::SetSlotPatch { slot: 0, patch: Box::new(patch) }).unwrap();
    let mut a = attach(&mut engine, &mut control, 0, 8);
    let mut b = attach(&mut engine, &mut control, 1, 8);
    for (input, tx, note) in [(0, &mut a, 60), (1, &mut b, 67)] {
        bytes(tx, input, &[0x90, note, 100]);
        bytes(tx, input, &[0xb0, 64, 127]);
        bytes(tx, input, &[0x80, note, 0]);
    }
    advance(&mut engine);
    assert_eq!(gates(&engine), 2);
    drop(a); // actual producer disconnect, no GUI detach command
    advance(&mut engine);
    assert_eq!(gates(&engine), 1);
    bytes(&mut b, 1, &[0xb0, 64, 0]);
    advance(&mut engine);
    assert_eq!(gates(&engine), 0);
}

#[test]
fn host_message_admission_is_whole_and_bounded() {
    let (mut tx, mut rx) = midi_channel(2);
    forward(0, &[0xb0, 99, 9, 0xb0, 98, 3, 0xb0, 6, 127], &mut tx);
    assert!(rx.pop().is_err(), "do not enqueue the prefix of a rejected message");
    assert_eq!(tx.dropped(), 3);
    forward(0, &vec![0; sidv_app::midi_io::MAX_HOST_MESSAGE + 1], &mut tx);
    assert!(rx.pop().is_err());
    assert!(tx.dropped() > 3);
}

#[test]
fn command_overload_recovers_a_lost_release_and_panic_respects_later_notes() {
    let (mut engine, mut control) = engine();
    control.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 60, vel: 100 })).unwrap();
    advance(&mut engine);
    assert!(gates(&engine) > 0);
    for _ in 0..QUEUE_CAPACITY {
        control.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 60, vel: 100 })).unwrap();
    }
    assert!(control.push(EngineCommand::Event(Event::NoteOff { ch: 0, note: 60 })).is_err());
    advance(&mut engine);
    assert_eq!(gates(&engine), 0);
    assert_eq!(engine.telemetry().lock().unwrap().storage.command_drops, 1);
    control.push(EngineCommand::AllNotesOff).unwrap();
    control.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 65, vel: 100 })).unwrap();
    advance(&mut engine);
    assert!(gates(&engine) > 0, "a later admitted note follows the panic barrier");
}

#[test]
fn absolute_arrival_schedule_is_invariant_to_callback_partitioning() {
    fn render(blocks: &[usize]) -> Vec<f32> {
        let (mut engine, mut control) = engine();
        let (mut tx, rx) = midi_channel(16);
        control.push(EngineCommand::AttachInput { input: 0, rx: Box::new(rx) }).unwrap();
        control.push(EngineCommand::SetUnlimited { input: 0, on: true }).unwrap();
        for (at, data) in [(500, [0x90, 60, 100]), (19_000, [0xb0, 102, 100]),
            (31_000, [0x80, 60, 0]), (42_000, [0x90, 67, 100]), (72_000, [0x80, 67, 0])] {
            tx.push(MidiBytes { input: 0, at_us: 1_000_000 + at, len: 3, data, event: None }).unwrap();
        }
        let mut pcm = Vec::new();
        let mut cursor = 0;
        while pcm.len() < 4800 {
            let count = blocks[cursor % blocks.len()].min(4800 - pcm.len());
            let mut out = vec![0.0; count];
            let now = 1_000_000 + pcm.len() as u64 * 1_000_000 / 48_000;
            engine.fill_at(&mut out, now);
            pcm.extend(out);
            cursor += 1;
        }
        pcm
    }
    let fixed = render(&[480]);
    assert!(fixed.iter().any(|&v| v.abs() > 0.001));
    assert_eq!(fixed, render(&[64, 511, 128, 480, 32]));
}

#[test]
fn serial_cartridge_and_high_resolution_bypass_have_separate_timing() {
    use sidv_fw::midi::cartridge::{Cartridge, CartridgeType};
    let bus = f64::from(VideoStandard::Pal.clock_hz());
    for kind in CartridgeType::ALL {
        let mut cart = Cartridge::new(kind, bus);
        for b in [0x90, 60, 100] { assert!(cart.send(b)); }
        let regs = kind.registers();
        let mut completions = Vec::new();
        for cycle in 1..=1000 {
            cart.clock(1);
            if cart.read(regs.status) & 1 != 0 {
                completions.push((cycle, cart.read(regs.rx)));
            }
        }
        assert_eq!(completions.iter().map(|e| e.1).collect::<Vec<_>>(), [0x90, 60, 100]);
        for (i, &(cycle, _)) in completions.iter().enumerate() {
            let expected = (10.0 * f64::from(kind.divide()) * bus / kind.stock_crystal_hz() * (i + 1) as f64).ceil() as i32;
            assert!((cycle - expected).abs() <= 1);
        }
        println!("{} stock serial completion bus cycles: {completions:?}", kind.name());
        let mut bypass = Cartridge::new(kind, bus);
        bypass.set_unlimited(true);
        assert!(bypass.send(0xf8));
        assert_eq!(bypass.read(regs.status) & 1, 1);
        assert_eq!(bypass.read(regs.rx), 0xf8, "zero serial clocks in fast transport");
    }
    let value = 0x89ab_cdef;
    assert_eq!(sidv_app::midi_io::decode_ump(&[0x40b0_6600, value]),
        Some(sidv_app::midi_io::Ump::Event(Event::Control { ch: 0, source: Source::Cc(102), value })));
}

#[test]
fn unprepared_supply_is_built_by_backend_without_gui_polling() {
    let (mut engine, mut control) = engine();
    let telemetry = engine.telemetry();
    let _held = telemetry.lock().unwrap();
    // NRPN step +10 = +1 V; no PrepareSupply command and no UI poll.
    control.push(EngineCommand::Event(Event::Control {
        ch: 0, source: Source::NrpnStep(9 * 128 + 4), value: 10,
    })).unwrap();
    engine.fill_at(&mut [0.0; 480], 1_000_000);
    let requested = engine.probe(0).unwrap().supply.requested_volts;
    assert!((requested - 10.09).abs() < 1e-6);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        engine.fill_at(&mut [0.0; 480], 1_000_000);
        let supply = engine.probe(0).unwrap().supply;
        if supply.status == sidv_core::SupplyStatus::Applied {
            assert!(supply.prepared);
            assert!((supply.applied_volts.unwrap() - requested).abs() < 0.51);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "backend supply preparation timed out: {supply:?}");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn panel_reports_preserve_unedited_exact_circuit_values() {
    let mut synth = sidv_app::synth::Synth::default();
    synth.chips[0].circuit.wave_mixer = sidv_core::circuit::WaveMixer::StrongPs;
    synth.chips[0].circuit.res_drive = 0.123456;
    synth.chips[0].circuit.ext_feedback = 0.234567;
    synth.chips[0].circuit.mos6581.cap = 331e-12;
    synth.chips[0].circuit.mos6581.vdd = 11.2345;
    let mut expected = synth.chips[0];
    synth.apply_changes(&[(0, sidv_fw::param::ParamId(289), 12)]);
    assert_eq!(synth.chips[0], expected, "unchanged registry view preserves the exact loaded value");
    expected.circuit.res_drive = 0.5;
    synth.apply_changes(&[(0, sidv_fw::param::ParamId(289), 50)]);
    assert_eq!(synth.chips[0], expected);
}

#[test]
fn invalid_packet_cannot_leave_a_stale_future_timestamp_barrier() {
    let (mut engine, mut control) = engine();
    let mut tx = attach(&mut engine, &mut control, 0, 8);
    tx.push(MidiBytes { input: 0, at_us: 31_000_000, len: 3, data: [0x90, 60, 100], event: None }).unwrap();
    tx.push(MidiBytes { input: 0, at_us: 1_000_000, len: 4, data: [0; 3], event: None }).unwrap();
    bytes(&mut tx, 0, &[0x90, 67, 100]);
    advance(&mut engine);
    assert!(gates(&engine) > 0, "resync must clear the old scheduled-time barrier too");
    assert_eq!(engine.telemetry().lock().unwrap().storage.invalid_midi, 1);
}

#[test]
fn rejected_input_attachment_is_reported_and_a_fresh_queue_can_play() {
    let (mut engine, mut control) = engine();
    for _ in 0..sidv_app::configuration::RESOURCE_COMMAND_CAPACITY {
        control.push(EngineCommand::SetBindings(Box::default())).unwrap();
    }
    let (mut rejected, rx) = midi_channel(8);
    let error = control.push(EngineCommand::AttachInput { input: 0, rx: Box::new(rx) }).unwrap_err();
    assert!(error.field.is_none());
    drop(error);
    assert!(rejected.push(MidiBytes { input: 0, at_us: 1_000_000, len: 1, data: [0xf8, 0, 0], event: None }).is_err());
    assert_eq!(control.take_failed_inputs(), 1);
    assert_eq!(control.take_failed_inputs(), 0);
    for _ in 0..256 {
        if !control.has_pending_preparations() { break; }
        engine.fill_at(&mut [0.0; 480], 1_000_000);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(!control.has_pending_preparations());
    let mut tx = attach(&mut engine, &mut control, 0, 8);
    for _ in 0..256 {
        if !control.has_pending_preparations() { break; }
        engine.fill_at(&mut [0.0; 480], 1_000_000);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(!control.has_pending_preparations(), "wait for the actual input handover, including reclamation backpressure");
    bytes(&mut tx, 0, &[0x90, 60, 100]);
    advance(&mut engine);
    assert!(gates(&engine) > 0, "a fresh, admitted input must drive the real SID");
    for _ in 0..QUEUE_CAPACITY {
        control.push(EngineCommand::Event(Event::Control { ch: 0, source: Source::Cc(1), value: 0 })).unwrap();
    }
    assert!(control.push(EngineCommand::SetUnlimited { input: 0, on: true }).is_err());
    assert_eq!(control.take_failed_inputs(), 1, "a rejected input mode must also request a reopen");
}
