//! Actual Engine configuration application; no substitute chip or allocator.
use sidv_app::engine::{ConfigurationStatus, Controller};
use sidv_app::engine::{Engine, EngineCommand, Rack};
use sidv_c64::VideoStandard;
use sidv_core::{ChipConfig, ChipModel};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

struct CountedSystem;
thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static FREES: Cell<usize> = const { Cell::new(0) };
    static FREE_SIZES: Cell<[usize;8]> = const { Cell::new([0;8]) };
}
unsafe impl GlobalAlloc for CountedSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        TRACK.with(|t| {
            if t.get() {
                ALLOCS.with(|n| n.set(n.get() + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        TRACK.with(|t| {
            if t.get() {
                FREE_SIZES.with(|sizes| {
                    let mut a = sizes.get();
                    let index = FREES.with(Cell::get);
                    if index < 8 {
                        a[index] = layout.size();
                    }
                    sizes.set(a);
                });
                FREES.with(|n| n.set(n.get() + 1));
            }
        });
        unsafe {
            System.dealloc(ptr, layout);
        }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        TRACK.with(|t| {
            if t.get() {
                ALLOCS.with(|n| n.set(n.get() + 1));
                FREES.with(|n| n.set(n.get() + 1));
            }
        });
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: CountedSystem = CountedSystem;

fn measured(engine: &mut Engine) -> (usize, usize) {
    measured_render(engine, &mut [])
}

fn measured_render(engine: &mut Engine, output: &mut [f32]) -> (usize, usize) {
    ALLOCS.with(|n| n.set(0));
    FREES.with(|n| n.set(0));
    FREE_SIZES.with(|n| n.set([0; 8]));
    TRACK.with(|t| t.set(true));
    let before = sidv_core::resource_activity();
    engine.fill_at(output, 0);
    let after = sidv_core::resource_activity();
    TRACK.with(|t| t.set(false));
    if FREES.with(Cell::get) > 0 {
        println!("callback free sizes: {:?}", FREE_SIZES.with(Cell::get));
    }
    assert_eq!(
        before, after,
        "callback must not access caches, build or warm"
    );
    (ALLOCS.with(Cell::get), FREES.with(Cell::get))
}

#[test]
fn full_render_reuses_audio_midi_and_command_storage() {
    let cfg = ChipConfig::new(ChipModel::Mos8580);
    let patch = sidv_app::synth::init_patch();
    let mut engine = Engine::new(48000);
    let mut controller = engine.take_controller().unwrap();
    engine
        .start_rack(Rack::new(VideoStandard::Pal, vec![cfg]).with_os(&[patch], Default::default()));
    let (_midi, rx) = sidv_app::midi_io::midi_channel(4096);
    controller
        .push(EngineCommand::AttachInput {
            input: 0,
            rx: Box::new(rx),
        })
        .unwrap();
    controller
        .push(EngineCommand::SetSlotPatch {
            slot: 0,
            patch: Box::new(patch),
        })
        .unwrap();
    controller
        .push(EngineCommand::Event(sidv_fw::midi::Event::NoteOn {
            ch: 0,
            note: 48,
            vel: 100,
        }))
        .unwrap();
    let mut output = [0.0; 480];
    assert_eq!(
        measured_render(&mut engine, &mut output),
        (0, 0),
        "actual complete callback"
    );
    assert!(output.iter().any(|&v| v != 0.0));
    let mut edited = patch;
    edited.ctrl[0] = 33;
    controller
        .push(EngineCommand::SetParam {
            slot: 0,
            param: sidv_fw::param::ParamId(261),
            value: 111,
        })
        .unwrap();
    controller
        .push(EngineCommand::SetSlotPatch {
            slot: 0,
            patch: Box::new(edited),
        })
        .unwrap();
    assert_eq!(measured_render(&mut engine, &mut output), (0, 0));
    assert_eq!(
        engine.telemetry().lock().unwrap().effective[0].ctrl[0],
        33,
        "resource and lightweight commands retain order when not backpressured"
    );
    controller
        .push(EngineCommand::SetSlotPatch {
            slot: 0,
            patch: Box::new(edited),
        })
        .unwrap();
    controller
        .push(EngineCommand::SetParam {
            slot: 0,
            param: sidv_fw::param::ParamId(261),
            value: 77,
        })
        .unwrap();
    assert_eq!(measured_render(&mut engine, &mut output), (0, 0));
    assert_eq!(engine.telemetry().lock().unwrap().effective[0].ctrl[0], 77);
}

#[test]
fn full_callbacks_cover_eight_chip_lifecycle_and_bounded_midi() {
    use sidv_app::midi_io::MidiBytes;
    use sidv_fw::midi::{Event, Source};
    use sidv_fw::os::rack::{Binding, Layout};
    use sidv_fw::param::ParamId;
    let patch = sidv_app::synth::init_patch();
    let configs: Vec<_> = (0..8)
        .map(|c| {
            ChipConfig::new(if c % 2 == 0 {
                ChipModel::Mos6581
            } else {
                ChipModel::Mos8580
            })
        })
        .collect();
    let mut layout = Layout::default();
    layout.slots[0].chips = 0xff;
    let mut engine = Engine::with_reclaim_capacity(48000, 1);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, configs.clone()).with_os(&[patch], layout));
    let (mut midi, rx) = sidv_app::midi_io::midi_channel(8192);
    controller
        .push(EngineCommand::AttachInput {
            input: 0,
            rx: Box::new(rx),
        })
        .unwrap();
    controller
        .push(EngineCommand::SetLayout(Box::new(layout)))
        .unwrap();
    let bindings = (0..128)
        .map(|c| Binding {
            input: 0,
            channel: 0,
            source: Source::Cc(c),
            slot: 0,
            param: ParamId(96),
        })
        .collect();
    controller
        .push(EngineCommand::SetBindings(Box::new(bindings)))
        .unwrap();
    controller
        .push(EngineCommand::Event(Event::NoteOn {
            ch: 0,
            note: 48,
            vel: 100,
        }))
        .unwrap();
    let mut output = [0.0; 480];
    assert_eq!(measured_render(&mut engine, &mut output), (0, 0));
    settle_measured(&mut engine, &controller);
    assert_eq!(engine.telemetry().lock().unwrap().bindings.len(), 128);
    assert!(output.iter().any(|&v| v != 0.0));

    engine.set_paused(true);
    for n in 0..2000 {
        midi.push(MidiBytes {
            input: 0,
            at_us: 1_000_000,
            len: 3,
            data: [0xb0, 1, (n % 128) as u8],
            event: None,
        })
        .unwrap();
    }
    assert_eq!(measured_render(&mut engine, &mut output), (0, 0));
    assert!(output.iter().all(|&v| v == 0.0));
    assert_eq!(
        midi.slots(),
        8192,
        "paused inputs are discarded, never replayed on resume"
    );
    assert!(engine.telemetry().lock().unwrap().storage.midi_discarded >= 2000);
    let telemetry = engine.telemetry();
    let held = telemetry.lock().unwrap();
    assert_eq!(
        measured_render(&mut engine, &mut output),
        (0, 0),
        "contended telemetry must not wait or allocate"
    );
    drop(held);
    drop(midi); // The receiver's eventual final release must occur on the worker.
    controller
        .push(EngineCommand::DetachInput { input: 0 })
        .unwrap();
    settle_measured(&mut engine, &controller);

    let (_next_midi, rx) = sidv_app::midi_io::midi_channel(64);
    controller
        .push(EngineCommand::AttachInput {
            input: 0,
            rx: Box::new(rx),
        })
        .unwrap();
    controller
        .push(EngineCommand::Cartridge {
            kind: sidv_fw::midi::cartridge::CartridgeType::Passport,
            crystal_hz: 500_000.0,
            wide: true,
        })
        .unwrap();
    controller
        .push(EngineCommand::SetUnlimited { input: 0, on: true })
        .unwrap();
    settle_measured(&mut engine, &controller);
    engine.set_paused(false);
    let mut next = configs[0];
    next.filter_curve = 0.63;
    request(&mut controller, 0, next);
    let deadline = Instant::now() + Duration::from_secs(30);
    while controller.has_pending_preparations() {
        assert_eq!(
            measured_render(&mut engine, &mut output),
            (0, 0),
            "configuration while actually rendering"
        );
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(engine.chip_config(0), Some(next));
    let mut large = vec![0.0; 20_000];
    assert_eq!(
        measured_render(&mut engine, &mut large),
        (0, 0),
        "large callbacks stream through fixed storage"
    );
    assert!(engine.telemetry().lock().unwrap().storage.large_callbacks > 0);
    for _ in 0..sidv_app::configuration::RESOURCE_COMMAND_CAPACITY {
        controller
            .push(EngineCommand::SetSlotPatch {
                slot: 0,
                patch: Box::new(patch),
            })
            .unwrap();
    }
    assert!(
        controller
            .push(EngineCommand::SetSlotPatch {
                slot: 0,
                patch: Box::new(patch)
            })
            .is_err(),
        "resource queue overload returns ownership to its sender"
    );
    controller
        .push(EngineCommand::Event(Event::NoteOff { ch: 0, note: 48 }))
        .unwrap();
    assert_eq!(measured_render(&mut engine, &mut output), (0, 0));
    assert_eq!(
        engine.probe(0).unwrap().voices[0].control & 1,
        0,
        "NoteOff is delivered while resource commands wait"
    );
    settle_measured(&mut engine, &controller);

    controller
        .push(EngineCommand::SetSlotPatch {
            slot: 0,
            patch: Box::new(patch),
        })
        .unwrap();
    engine.start_rack(Rack::new(VideoStandard::Ntsc, configs).with_os(&[patch], layout));
    assert_eq!(
        measured_render(&mut engine, &mut output),
        (0, 0),
        "first callback after off-thread restart and stale command retirement"
    );
    engine.stop();
    assert_eq!(measured_render(&mut engine, &mut output), (0, 0));
    assert!(output.iter().all(|&v| v == 0.0));
}

#[test]
fn published_tune_uses_prepared_audio_and_watchdog_storage_from_its_first_callback() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/waveform/vice/D1_+_81_wave_test.sid");
    let loaded = sidv_app::engine::Loaded::load(&path, None, None, 48000).unwrap();
    let mut engine = Engine::new(48000);
    engine.start(loaded);
    let mut output = vec![0.0; 20_000];
    assert_eq!(measured_render(&mut engine, &mut output), (0, 0));
    assert!(output.iter().any(|&v| v != 0.0));
    assert!(
        !engine.telemetry().lock().unwrap().events.is_empty(),
        "actual tune watchdog recorded its init return"
    );
}

#[test]
fn device_output_adapter_uses_fixed_storage_and_rejects_oversized_buffers() {
    let cfg = ChipConfig::new(ChipModel::Mos8580);
    let mut engine = Engine::new(48000);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(
        Rack::new(VideoStandard::Pal, vec![cfg])
            .with_os(&[sidv_app::synth::init_patch()], Default::default()),
    );
    controller
        .push(EngineCommand::Event(sidv_fw::midi::Event::NoteOn {
            ch: 0,
            note: 48,
            vel: 100,
        }))
        .unwrap();
    let mut adapter = sidv_app::audio::OutputBuffer::default();
    let mut output = vec![0.0f32; 960];
    ALLOCS.with(|n| n.set(0));
    FREES.with(|n| n.set(0));
    TRACK.with(|t| t.set(true));
    let accepted = adapter.render(&mut output, 2, &mut |mono| engine.fill_at(mono, 0));
    TRACK.with(|t| t.set(false));
    assert!(accepted);
    assert_eq!((ALLOCS.with(Cell::get), FREES.with(Cell::get)), (0, 0));
    assert!(output.iter().any(|&v| v != 0.0));
    assert!(output.chunks_exact(2).all(|f| f[0] == f[1]));
    let cycle = engine.probe(0).unwrap().cycle;
    let mut oversized = vec![1.0f32; (sidv_app::audio::MAX_DEVICE_FRAMES + 1) * 2];
    ALLOCS.with(|n| n.set(0));
    FREES.with(|n| n.set(0));
    TRACK.with(|t| t.set(true));
    let accepted = adapter.render(&mut oversized, 2, &mut |mono| engine.fill_at(mono, 0));
    TRACK.with(|t| t.set(false));
    assert!(!accepted);
    assert_eq!((ALLOCS.with(Cell::get), FREES.with(Cell::get)), (0, 0));
    assert!(oversized.iter().all(|&v| v == 0.0));
    assert_eq!(adapter.rejected_callbacks, 1);
    assert_eq!(engine.probe(0).unwrap().cycle, cycle);
}

fn settle_measured(engine: &mut Engine, controller: &Controller) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while controller.has_pending_preparations() {
        assert_eq!(measured(engine), (0, 0));
        assert!(Instant::now() < deadline, "actual preparation timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn ready(controller: &Controller, chips: usize) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while (0..chips).any(|c| controller.progress(c).status != ConfigurationStatus::Ready) {
        assert!(
            Instant::now() < deadline,
            "actual preparation did not become ready"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn request(controller: &mut Controller, chip: usize, cfg: ChipConfig) {
    controller
        .push(EngineCommand::Configure {
            sid: chip as u8,
            config: Box::new(cfg),
        })
        .unwrap();
}

#[test]
fn component_handover_does_no_callback_allocation_or_destruction() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut engine = Engine::new(48_000);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![cfg]));
    engine.set_paused(true);
    engine.fill_at(&mut [], 0);
    assert_eq!(measured(&mut engine), (0, 0), "idle control");
    let mut changed = cfg;
    changed.circuit.mos6581.cap *= 1.1;
    sidv_core::prepare_tables(&changed);
    controller
        .push(EngineCommand::Configure {
            sid: 0,
            config: Box::new(changed),
        })
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while controller.progress(0).requested != controller.progress(0).applied {
        assert_eq!(
            measured(&mut engine),
            (0, 0),
            "real preparation/application callback"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "configuration worker timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(engine.chip_config(0).unwrap(), changed);
}

#[test]
fn eight_chip_replacements_and_cache_churn_do_no_callback_resource_work() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut engine = Engine::new(48000);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![cfg; 8]));
    engine.set_paused(true);
    engine.fill_at(&mut [], 0);
    let targets: Vec<_> = (0..8)
        .map(|c| {
            let mut next = ChipConfig::new(if c % 2 == 0 {
                ChipModel::Mos8580
            } else {
                ChipModel::Mos6581
            });
            if c % 4 >= 2 {
                next.filter_model = sidv_core::FilterModel::Spline;
            }
            next.filter_curve = 0.61 + c as f64 * 0.01;
            next.circuit.mos6581.cap *= 1.05 + c as f64 * 0.01;
            next.dac.r2r_ratio = 1.7;
            next
        })
        .collect();
    for (c, target) in targets.iter().enumerate() {
        request(&mut controller, c, *target);
    }
    ready(&controller, 8);
    controller
        .push(EngineCommand::SetClock { sid: 0, bend: 0.5 })
        .unwrap();
    // Actual process-wide cache pressure after payload construction.
    for n in 0..12 {
        let mut pressure = cfg;
        pressure.filter_curve = 0.13 + n as f64 * 0.01;
        pressure.circuit.mos6581.cap *= 1.02 + n as f64 * 0.001;
        sidv_core::prepare_tables(&pressure);
    }
    settle_measured(&mut engine, &controller);
    for (c, target) in targets.iter().enumerate() {
        let mut expected = *target;
        if c == 0 {
            expected.circuit.clock_bend = 0.5;
        }
        assert_eq!(engine.chip_config(c), Some(expected));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while controller.statistics().retired != controller.statistics().reclaimed {
        assert!(
            Instant::now() < deadline,
            "retired owners were not reclaimed"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let stats = controller.statistics();
    assert!(stats.retired >= 8);
    println!(
        "eight-chip handover: {stats:?}; callback allocations/frees/cache/build/warm activity = 0"
    );
}

#[test]
fn burst_requests_coalesce_and_queued_stale_results_cannot_revert_the_rack() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut engine = Engine::new(48000);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![cfg; 8]));
    engine.set_paused(true);
    engine.fill_at(&mut [], 0);
    let mut stale = cfg;
    stale.filter_curve = 0.62;
    for c in 0..8 {
        request(&mut controller, c, stale);
    }
    ready(&controller, 8); // Eight genuine completed payloads now await consumption.
    let mut final_cfg = cfg;
    final_cfg.filter_curve = 0.71;
    for n in 0..5000 {
        let mut candidate = cfg;
        candidate.filter_curve = 0.3 + (n % 20) as f64 * 0.01;
        request(&mut controller, n % 8, candidate);
    }
    for c in 0..8 {
        request(&mut controller, c, final_cfg);
    }
    assert_eq!(measured(&mut engine), (0, 0));
    assert!((0..8).all(|c| engine.chip_config(c).unwrap() != stale));
    settle_measured(&mut engine, &controller);
    for c in 0..8 {
        assert_eq!(engine.chip_config(c), Some(final_cfg));
    }
    let stats = controller.statistics();
    assert!(
        stats.coalesced > 4000,
        "bounded latest slots should coalesce this burst: {stats:?}"
    );
    assert!(
        stats.stale >= 8,
        "queued stale results must be rejected: {stats:?}"
    );
    println!("5000-request burst: {stats:?}");
}

#[test]
fn a_full_reclaim_queue_defers_handover_and_still_delivers_note_off() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut engine = Engine::with_reclaim_capacity(48000, 1);
    let mut controller = engine.take_controller().unwrap();
    let rack = Rack::new(VideoStandard::Pal, vec![cfg; 8])
        .with_os(&[sidv_app::synth::init_patch()], Default::default());
    engine.start_rack(rack);
    controller
        .push(EngineCommand::Event(sidv_fw::midi::Event::NoteOn {
            ch: 0,
            note: 48,
            vel: 100,
        }))
        .unwrap();
    engine.fill_at(&mut [0.0; 480], 0);
    assert_ne!(engine.probe(0).unwrap().voices[0].control & 1, 0);
    engine.set_paused(true);
    engine.fill_at(&mut [], 0);
    let mut next = cfg;
    next.ext_filter.load_ohms = 5000.0;
    for c in 0..8 {
        request(&mut controller, c, next);
    }
    ready(&controller, 8);
    controller
        .push(EngineCommand::Event(sidv_fw::midi::Event::NoteOff {
            ch: 0,
            note: 48,
        }))
        .unwrap();
    assert_eq!(measured(&mut engine), (0, 0));
    assert!(
        (0..8).any(|c| controller.progress(c).status == ConfigurationStatus::ReclaimBlocked),
        "real one-slot reclaim queue should apply backpressure"
    );
    settle_measured(&mut engine, &controller);
    engine.set_paused(false);
    engine.fill_at(&mut [0.0; 480], 0);
    assert_eq!(
        engine.probe(0).unwrap().voices[0].control & 1,
        0,
        "NoteOff survives resource backpressure"
    );
}

#[test]
fn invalid_inputs_and_completions_from_a_previous_rack_keep_the_valid_chip() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let mut engine = Engine::new(48000);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![cfg]));
    engine.set_paused(true);
    engine.fill_at(&mut [], 0);
    let mut invalid = cfg;
    invalid.circuit.mos8580.cap = f64::NAN;
    let resources = sidv_core::resource_activity();
    assert!(Rack::try_new(VideoStandard::Pal, vec![invalid]).is_err());
    assert_eq!(resources, sidv_core::resource_activity());
    assert_eq!(
        controller
            .push(EngineCommand::Configure {
                sid: 0,
                config: Box::new(invalid)
            })
            .unwrap_err()
            .field,
        Some("8580.cap")
    );
    assert_eq!(controller.progress(0).status, ConfigurationStatus::Rejected);
    assert_eq!(controller.progress(0).rejected, 1);
    assert_eq!(controller.requested_config(0), None);
    assert_eq!(measured(&mut engine), (0, 0));
    assert_eq!(engine.chip_config(0), Some(cfg));
    request(&mut controller, 0, ChipConfig::new(ChipModel::Mos8580));
    ready(&controller, 1);
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![cfg]));
    engine.set_paused(true);
    engine.fill_at(&mut [], 0);
    assert_eq!(measured(&mut engine), (0, 0));
    assert_eq!(engine.chip_config(0), Some(cfg));
}

#[test]
fn physical_feedback_networks_do_not_allocate_in_real_engine_callbacks() {
    let mut cfg6581 = ChipConfig::new(ChipModel::Mos6581);
    let mut cfg8580 = ChipConfig::new(ChipModel::Mos8580);
    for cfg in [&mut cfg6581, &mut cfg8580] {
        cfg.circuit.res_drive = 0.6;
        cfg.circuit.ext_feedback = 0.5;
    }
    let mut engine = Engine::new(48_000);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(
        Rack::new(VideoStandard::Pal, vec![cfg6581, cfg8580])
            .with_os(&[sidv_app::synth::init_patch()], Default::default()),
    );
    controller
        .push(EngineCommand::Event(sidv_fw::midi::Event::NoteOn {
            ch: 0,
            note: 48,
            vel: 100,
        }))
        .unwrap();
    let mut output = [0.0f32; 128];
    for _ in 0..4 {
        assert_eq!(measured_render(&mut engine, &mut output), (0, 0));
    }
    for chip in 0..2 {
        let probe = engine.probe(chip).unwrap();
        assert!(
            probe.resonance.unwrap().amount > 0.0,
            "actual physical resonance active"
        );
        assert!(
            probe.ext_feedback.unwrap().amount > 0.0,
            "actual physical return active"
        );
        assert!(probe.cycle > 0);
    }
    assert!(output.iter().all(|v| v.is_finite()));
}

#[test]
#[ignore = "Continuous supply candidate is inactive until realtime capacity is resolved"]
fn fractional_supply_feedback_uses_no_resources_in_real_engine_callbacks() {
    use sidv_fw::param::ChipKnobs;
    let mut a = ChipConfig::new(ChipModel::Mos6581);
    let mut b = ChipConfig::new(ChipModel::Mos8580);
    for cfg in [&mut a, &mut b] {
        cfg.circuit.res_drive = 0.6;
        cfg.circuit.ext_feedback = 0.5;
    }
    let mut engine = Engine::new(48_000);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(
        Rack::new(VideoStandard::Pal, vec![a, b])
            .with_os(&[sidv_app::synth::init_patch()], Default::default()),
    );
    for (chip, cfg) in [a, b].into_iter().enumerate() {
        controller
            .push(EngineCommand::VddSteps {
                chip: chip as u8,
                steps: sidv_core::VddSteps::prepare_live(&cfg),
            })
            .unwrap();
        controller
            .push(EngineCommand::ChipKnobs {
                chip: chip as u8,
                knobs: ChipKnobs {
                    range: 0,
                    res_boost: 60,
                    feedback: 50,
                    wave_stack: false,
                    voltage: 2,
                    crush: 0,
                    clock: 0,
                },
            })
            .unwrap();
    }
    controller
        .push(EngineCommand::Event(sidv_fw::midi::Event::NoteOn {
            ch: 0,
            note: 48,
            vel: 100,
        }))
        .unwrap();
    settle_measured(&mut engine, &controller);
    let mut out = [0.0f32; 128];
    for _ in 0..4 {
        assert_eq!(measured_render(&mut engine, &mut out), (0, 0));
    }
    for (chip, cfg) in [a, b].into_iter().enumerate() {
        let p = engine.probe(chip).unwrap();
        let stock = match cfg.model {
            ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
            ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
        };
        assert_eq!(p.supply.status, sidv_core::SupplyStatus::Applied);
        assert!((p.supply.applied_volts.unwrap() - stock - 0.2).abs() < 1e-6);
        assert!(p.resonance.unwrap().amount > 0.0 && p.ext_feedback.unwrap().amount > 0.0);
        assert!(p.cycle > 0);
    }
    assert!(out.iter().all(|v| v.is_finite()));
}

#[test]
#[ignore = "Explicit bounded live-callback cost measurement; not an audio-device certification"]
fn fractional_supply_actual_engine_callback_deadlines() {
    use sidv_fw::param::ChipKnobs;
    let mut cfg6581 = ChipConfig::new(ChipModel::Mos6581);
    let mut cfg8580 = ChipConfig::new(ChipModel::Mos8580);
    for cfg in [&mut cfg6581, &mut cfg8580] {
        cfg.circuit.res_drive = 0.6;
        cfg.circuit.ext_feedback = 0.5;
    }
    let bank6581 = sidv_core::VddSteps::prepare_live(&cfg6581);
    let bank8580 = sidv_core::VddSteps::prepare_live(&cfg8580);
    for voltage in [0, 2] {
        for count in [1usize, 8] {
            let configs: Vec<_> = (0..count)
                .map(|i| if i % 2 == 0 { cfg6581 } else { cfg8580 })
                .collect();
            let mut layout = sidv_fw::os::rack::Layout::default();
            layout.slots[0].chips = if count == 8 { 0xff } else { 1 };
            let mut engine = Engine::new(48_000);
            let mut ctl = engine.take_controller().unwrap();
            engine.start_rack(
                Rack::new(VideoStandard::Pal, configs)
                    .with_os(&[sidv_app::synth::init_patch()], layout),
            );
            for i in 0..count {
                let steps = if i % 2 == 0 {
                    bank6581.clone()
                } else {
                    bank8580.clone()
                };
                ctl.push(EngineCommand::VddSteps {
                    chip: i as u8,
                    steps,
                })
                .unwrap();
                ctl.push(EngineCommand::ChipKnobs {
                    chip: i as u8,
                    knobs: ChipKnobs {
                        range: 0,
                        res_boost: 60,
                        feedback: 50,
                        wave_stack: false,
                        voltage,
                        crush: 0,
                        clock: 0,
                    },
                })
                .unwrap();
            }
            ctl.push(EngineCommand::Event(sidv_fw::midi::Event::NoteOn {
                ch: 0,
                note: 48,
                vel: 100,
            }))
            .unwrap();
            settle_measured(&mut engine, &ctl);
            let mut out = [0.0f32; 128];
            for _ in 0..4 {
                engine.fill_at(&mut out, 0);
            }
            for i in 0..count {
                let p = engine.probe(i).unwrap();
                assert_eq!(p.supply.status, sidv_core::SupplyStatus::Applied);
                assert!((p.supply.applied_volts.unwrap() - p.supply.requested_volts).abs() < 1e-9);
            }
            let mut times = [0.0f64; 8];
            for t in &mut times {
                let start = Instant::now();
                engine.fill_at(&mut out, 0);
                *t = start.elapsed().as_secs_f64() * 1e6;
            }
            times.sort_by(f64::total_cmp);
            let deadline = 128.0 / 48_000.0 * 1e6;
            let misses = times.iter().filter(|&&x| x > deadline).count();
            println!(
                "voltage={voltage} tenths, {count} actual SIDs, 128 frames: p50={:.1} us max={:.1} us misses={misses}/8 deadline={deadline:.1} us",
                times[4], times[7]
            );
        }
    }
}
