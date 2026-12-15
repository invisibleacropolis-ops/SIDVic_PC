//! Real preparation workers, command queues, firmware, SIDs and generated audio.
//! One test per binary keeps global filter-table build measurements independent.
use sidv_app::engine::{Engine, EngineCommand};
use sidv_app::synth::{ModelChoice, Synth};
use sidv_core::{ChipConfig, ChipModel, SupplyStatus};
use sidv_fw::midi::Event;
use sidv_fw::os::modulation::{MatrixSlot, ModSource};
use sidv_fw::param::ParamId;
use std::time::{Duration, Instant};

fn frames(engine: &mut Engine, count: usize) -> Vec<f32> {
    let mut out = vec![0.0; count];
    for part in out.chunks_mut(480) {
        engine.fill_at(part, 0);
    }
    out
}

fn wait_for_bank(synth: &mut Synth, mut ready: Vec<EngineCommand>) -> EngineCommand {
    let deadline = Instant::now() + Duration::from_secs(30);
    while ready.is_empty() {
        synth.poll_vdd_steps(&mut |cmd| ready.push(cmd));
        assert!(
            Instant::now() < deadline,
            "real supply worker did not finish"
        );
        if ready.is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert_eq!(ready.len(), 1);
    ready.pop().unwrap()
}

#[test]
fn voltage_survives_clocks_reconfiguration_and_delayed_resources() {
    for model in [ModelChoice::Ekv6581, ModelChoice::M8580] {
        let chip_model = if model == ModelChoice::Ekv6581 {
            ChipModel::Mos6581
        } else {
            ChipModel::Mos8580
        };
        let mut sampler_config = ChipConfig::new(chip_model);
        sampler_config.sample_freq = 48_000;
        sidv_core::prepare_reconstruction(&sampler_config);
        let mut synth = Synth::default();
        synth.chips[0].model = model;
        synth.patches[0].ctrl[0] = 127;
        synth.patches[0].matrix[0] = MatrixSlot {
            source: Some(ModSource::Ctrl(0)),
            dest: Some(ParamId(292)),
            amount: 11,
            bias: 64,
            ..MatrixSlot::EMPTY
        };
        let mut patch = synth.patches[0];
        let mut moved = Engine::new(48_000);
        let mut held = Engine::new(48_000);
        let mut ctl = moved.take_controller().unwrap();
        let mut held_ctl = held.take_controller().unwrap();
        moved.start_rack(synth.build_rack(48_000));
        held.start_rack(synth.build_rack(48_000));
        for q in [&mut ctl, &mut held_ctl] {
            q.push(EngineCommand::Event(Event::NoteOn {
                ch: 0,
                note: 48,
                vel: 100,
            }))
            .unwrap();
        }
        // First callback requests backend preparation; no completion can be
        // adopted until a later callback. Do not depend on worker wall speed.
        frames(&mut moved, 480);
        frames(&mut held, 480);
        let pending = moved.telemetry().lock().unwrap().probes[0].supply;
        let base = pending.applied_volts.unwrap();
        assert_eq!(pending.status, SupplyStatus::Pending);
        assert!(!pending.prepared);
        assert!(pending.requested_volts > base + 1.0);

        // H03 automatically prepares even without GUI polls. Independent workers
        // can apply at different render positions, leaving different capacitor
        // histories. Use fresh paused engines for the subsequent PCM comparison,
        // and install real banks before either physical timeline advances.
        drop(moved);
        drop(held);
        drop(ctl);
        drop(held_ctl);
        let mut moved = Engine::new(48_000);
        let mut held = Engine::new(48_000);
        let mut ctl = moved.take_controller().unwrap();
        let mut held_ctl = held.take_controller().unwrap();
        moved.start_rack(synth.build_rack(48_000));
        held.start_rack(synth.build_rack(48_000));
        moved.set_paused(true);
        held.set_paused(true);

        let command = wait_for_bank(&mut synth, Vec::new());
        if let EngineCommand::PrepareSupply { chip, config } = &command {
            held_ctl
                .push(EngineCommand::PrepareSupply {
                    chip: *chip,
                    config: config.clone(),
                })
                .unwrap();
        } else {
            panic!("expected actual prepared supply command");
        }
        ctl.push(command).unwrap();
        preparation::settle(&mut moved, &ctl);
        preparation::settle(&mut held, &held_ctl);
        moved.set_paused(false);
        held.set_paused(false);
        for q in [&mut ctl, &mut held_ctl] {
            q.push(EngineCommand::Event(Event::NoteOn {
                ch: 0,
                note: 48,
                vel: 100,
            }))
            .unwrap();
        }
        let built = sidv_core::resource_activity();
        assert_eq!(frames(&mut moved, 4800), frames(&mut held, 4800));
        let applied = moved.telemetry().lock().unwrap().probes[0].supply;
        assert_eq!(applied.status, SupplyStatus::Applied);
        assert!((applied.applied_volts.unwrap() - base - 1.0).abs() < 1e-9);
        assert_eq!(
            applied.requested_volts, pending.requested_volts,
            "arrival retries an unchanged request"
        );
        assert_eq!(sidv_core::resource_activity(), built);

        let mut zero = patch;
        zero.matrix[0].amount = 0;
        for q in [&mut ctl, &mut held_ctl] {
            q.push(EngineCommand::SetSlotPatch {
                slot: 0,
                patch: Box::new(zero),
            })
            .unwrap();
            q.push(EngineCommand::SetClock { sid: 0, bend: 2.0 })
                .unwrap();
        }
        assert_eq!(frames(&mut moved, 4800), frames(&mut held, 4800));
        ctl.push(EngineCommand::SetSlotPatch {
            slot: 0,
            patch: Box::new(patch),
        })
        .unwrap();
        let a = frames(&mut moved, 4800);
        let b = frames(&mut held, 4800);
        let changed = a.iter().zip(&b).filter(|(a, b)| a != b).count();
        assert!(
            changed > 100,
            "{model:?}: +1 V after 2x clock changed {changed} samples"
        );
        let state = moved.telemetry().lock().unwrap().probes[0].supply;
        assert_eq!(state.status, SupplyStatus::Applied);
        assert!(state.prepared);
        assert!((state.applied_volts.unwrap() - base - 1.0).abs() < 1e-9);
        assert_eq!(sidv_core::resource_activity(), built);

        // Runtime-only mods, DAC and board changes reuse the bank and invalidate
        // the rack's cached application even when the voltage offset is unchanged.
        let mut cfg = moved.telemetry().lock().unwrap().configs[0];
        cfg.circuit.ext_feedback = 0.1;
        cfg.circuit.res_drive = 0.05;
        cfg.circuit.wave_mixer = sidv_core::circuit::WaveMixer::Summed;
        cfg.dac.r2r_ratio = 1.4;
        cfg.ext_filter.load_ohms = 5000.0;
        sidv_core::prepare_tables(&cfg);
        let built = sidv_core::resource_activity();
        ctl.push(EngineCommand::Configure {
            sid: 0,
            config: Box::new(cfg),
        })
        .unwrap();
        patch.matrix[1] = MatrixSlot {
            source: Some(ModSource::Ctrl(0)),
            dest: Some(ParamId(288)),
            amount: 4,
            bias: 64,
            ..MatrixSlot::EMPTY
        };
        patch.matrix[2] = MatrixSlot {
            source: Some(ModSource::Ctrl(0)),
            dest: Some(ParamId(293)),
            amount: 5,
            bias: 64,
            ..MatrixSlot::EMPTY
        };
        ctl.push(EngineCommand::SetSlotPatch {
            slot: 0,
            patch: Box::new(patch),
        })
        .unwrap();
        frames(&mut moved, 960);
        assert!(moved.telemetry().lock().unwrap().chip_mods[0][0] > 2.0);
        assert!(moved.telemetry().lock().unwrap().chip_mods[0][5] > 15.0);
        assert_eq!(
            moved.telemetry().lock().unwrap().probes[0].supply.status,
            SupplyStatus::Applied
        );
        let actual_supply = moved.telemetry().lock().unwrap().probes[0].supply;
        assert!((actual_supply.applied_volts.unwrap() - base - 1.0).abs() < 1e-9);
        assert_eq!(sidv_core::resource_activity(), built);

        // New table dependencies: retain the old valid circuit until the actual
        // worker finishes. Change the clock while that job is in flight.
        if model == ModelChoice::Ekv6581 {
            cfg.circuit.mos6581.cap *= 0.75;
        } else {
            cfg.circuit.mos8580.cap *= 0.75;
            cfg.circuit.mos8580.vref += 0.02;
        }
        cfg.filter_curve = 0.6;
        synth.chips[0].circuit = cfg.circuit;
        synth.chips[0].curve = cfg.filter_curve;
        synth.chips[0].board = cfg.ext_filter;
        synth.chips[0].dac = Some(cfg.dac);
        sidv_core::prepare_tables(&cfg);
        let before = moved.telemetry().lock().unwrap().configs[0];
        let built = sidv_core::resource_activity();
        ctl.push(EngineCommand::Configure {
            sid: 0,
            config: Box::new(cfg),
        })
        .unwrap();
        ctl.push(EngineCommand::ChipKnobs {
            chip: 0,
            knobs: synth.chips[0].knobs(),
        })
        .unwrap();
        frames(&mut moved, 960);
        let state = moved.telemetry().lock().unwrap().probes[0].supply;
        assert_eq!(
            state.status,
            SupplyStatus::Applied,
            "the prior supply continues during configuration preparation"
        );
        assert!(state.prepared);
        assert!((state.applied_volts.unwrap() - base - 1.0).abs() < 1e-9);
        assert_eq!(
            moved.telemetry().lock().unwrap().configs[0],
            before,
            "pending config must hold the valid circuit"
        );
        assert_eq!(
            sidv_core::resource_activity(),
            built,
            "pending callback must not build missing tables"
        );
        let mut ready = Vec::new();
        synth.poll_vdd_steps(&mut |cmd| ready.push(cmd));
        synth.chips[0].circuit.clock_bend = 0.5;
        ctl.push(EngineCommand::SetClock { sid: 0, bend: 0.5 })
            .unwrap();
        frames(&mut moved, 960);
        let command = wait_for_bank(&mut synth, ready);
        let built = sidv_core::resource_activity();
        ctl.push(command).unwrap();
        preparation::settle(&mut moved, &ctl);
        preparation::settle(&mut held, &held_ctl);
        frames(&mut moved, 4800);
        let snap = moved.telemetry();
        let snap = snap.lock().unwrap();
        assert_eq!(snap.probes[0].supply.status, SupplyStatus::Applied);
        assert!(snap.probes[0].supply.prepared);
        assert!((snap.probes[0].supply.applied_volts.unwrap() - base - 1.0).abs() < 1e-9);
        assert_eq!(
            snap.configs[0].circuit.clock_bend, 0.5,
            "old job must not undo a newer clock edit"
        );
        assert_eq!(snap.configs[0].circuit.mos6581.cap, cfg.circuit.mos6581.cap);
        assert_eq!(snap.configs[0].circuit.mos8580.cap, cfg.circuit.mos8580.cap);
        assert_eq!(
            sidv_core::resource_activity(),
            built,
            "use bank-owned tables even after global cache eviction"
        );
        drop(snap);
        let mut cached = 0;
        synth.resend_all(|cmd| {
            if matches!(cmd, EngineCommand::PrepareSupply { .. }) {
                cached += 1;
            }
        });
        assert_eq!(
            cached, 1,
            "clock edits must not invalidate UI's cached bank"
        );
        let mut back = patch;
        back.matrix[0].on = false;
        ctl.push(EngineCommand::SetSlotPatch {
            slot: 0,
            patch: Box::new(back),
        })
        .unwrap();
        frames(&mut moved, 960);
        let state = moved.telemetry().lock().unwrap().probes[0].supply;
        assert_eq!(state.status, SupplyStatus::Applied);
        assert!((state.applied_volts.unwrap() - base).abs() < 1e-9);
        std::eprintln!(
            "{model:?}: delayed arrival, 2x change ({changed}/4800 samples), staged config and in-flight 0.5x edit verified"
        );
    }
}

#[path = "support/preparation.rs"]
mod preparation;
