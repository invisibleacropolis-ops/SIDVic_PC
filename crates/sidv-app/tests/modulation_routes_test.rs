//! Actual UI-state preparation worker -> command queue -> firmware -> SID.
//! This binary runs its single test without competing table-build counters.
use sidv_app::engine::{Engine, EngineCommand};
use sidv_app::synth::{ModelChoice, Synth};
use sidv_fw::os::modulation::{MatrixSlot, ModSource};
use sidv_fw::os::patch::LfoShape;
use sidv_fw::param::ParamId;
use std::time::{Duration, Instant};

#[test]
fn matrix_only_voltage_prepares_and_reaches_the_real_rack() {
    for model in [ModelChoice::Ekv6581, ModelChoice::M8580] {
        let mut synth = Synth::default();
        synth.chips[0].model = model;
        synth.patches[0].lfo[0].shape = LfoShape::Flat;
        synth.patches[0].lfo[0].depth = 127;
        synth.patches[0].matrix[0] = MatrixSlot {
            source: Some(ModSource::Ctrl(0)),
            via: Some(ModSource::Ctrl(1)),
            dest: Some(ParamId(292)),
            bias: 64,
            ..MatrixSlot::EMPTY
        };
        let mut engine = Engine::new(48_000);
        let mut ctl = engine.take_controller().unwrap();
        engine.start_rack(synth.build_rack(48_000));
        // Same real initial state and clock grid; later use a fixed route as a
        // control. This is route parity, not a replacement SID or hardware oracle.
        let mut reference_synth = Synth::default();
        reference_synth.chips[0] = synth.chips[0];
        reference_synth.patches[0] = synth.patches[0];
        let mut reference = Engine::new(48_000);
        let mut reference_ctl = reference.take_controller().unwrap();
        reference.start_rack(reference_synth.build_rack(48_000));
        let mut audio = [0.0; 480];
        let mut reference_audio = [0.0; 480];
        for _ in 0..10 {
            engine.fill(&mut audio);
            reference.fill(&mut reference_audio);
        }
        let base = engine.telemetry().lock().unwrap().probes[0].ext.base_volts;

        // Zero base amount AND zero Via: assignment still requests real tables.
        let mut prepared = 0;
        let deadline = Instant::now() + Duration::from_secs(30);
        while prepared == 0 {
            synth.poll_vdd_steps(&mut |command| {
                assert!(matches!(&command, EngineCommand::PrepareSupply { chip: 0, .. }));
                if let EngineCommand::PrepareSupply { chip, config } = &command {
                    reference_ctl
                        .push(EngineCommand::PrepareSupply {
                            chip: *chip,
                            config: config.clone(),
                        })
                        .unwrap();
                }
                prepared += 1;
                ctl.push(command).unwrap();
            });
            assert!(
                Instant::now() < deadline,
                "{model:?}: real supply preparation did not finish"
            );
            if prepared == 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        synth.poll_vdd_steps(&mut |_| panic!("unchanged preparation must not be delivered twice"));
        assert_eq!(prepared, 1);
        preparation::settle(&mut engine, &ctl);
        preparation::settle(&mut reference, &reference_ctl);
        engine.fill(&mut audio); // apply real resources before changing the offset
        reference.fill(&mut reference_audio);

        let mut patch = synth.patches[0];
        patch.ctrl[0] = 127;
        patch.ctrl[1] = 127;
        patch.matrix[0].amount = 11; // 120 * 11/127 registry units -> nearest +1 V
        ctl.push(EngineCommand::SetSlotPatch {
            slot: 0,
            patch: Box::new(patch),
        })
        .unwrap();

        let mut reference_patch = patch;
        reference_patch.matrix[0] = MatrixSlot::EMPTY;
        reference_patch.lfo[0].dest = Some(ParamId(292));
        reference_patch.lfo[0].amount = 11;
        reference_ctl
            .push(EngineCommand::SetSlotPatch {
                slot: 0,
                patch: Box::new(reference_patch),
            })
            .unwrap();
        let builds = sidv_core::table_builds();
        for _ in 0..20 {
            engine.fill(&mut audio);
            reference.fill(&mut reference_audio);
            assert_eq!(
                audio, reference_audio,
                "{model:?}: Matrix and fixed routing PCM"
            );
        }
        let expected = reference.telemetry().lock().unwrap().probes[0];
        let telemetry = engine.telemetry();
        let snap = telemetry.lock().unwrap();
        assert!((snap.chip_mods[0][4] - 120.0 * 11.0 / 127.0).abs() < 1e-4);
        assert!(
            (snap.probes[0].ext.base_volts - base).abs() > 0.1,
            "{model:?}: the real operating point must change"
        );
        assert_eq!(
            snap.probes[0], expected,
            "{model:?}: actual Matrix/fixed SID and board states"
        );
        assert_eq!(
            sidv_core::table_builds(),
            builds,
            "no table construction during real rack rendering"
        );
    }
}

#[path = "support/preparation.rs"]
mod preparation;
