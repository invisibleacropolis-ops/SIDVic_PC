//! Actual SVP codecs, disposable drive images and the production rack load path.
use sidv_app::synth::{ChipSlot, ModelChoice};
use sidv_core::circuit::{Circuit, Circuit6581, Circuit8580, WaveMixer};
use sidv_fw::store::{ChipSetup, PatchFile, decode, encode};

fn through_svp(chip: ChipSlot) -> ChipSlot {
    ChipSlot::from_setup(&encoded_setup(chip.setup()))
}

fn encoded_setup(setup: ChipSetup) -> ChipSetup {
    let mut file = PatchFile {
        chip_count: 1,
        ..PatchFile::default()
    };
    file.chips[0] = setup;
    let mut bytes = vec![0; 65536];
    let size = encode(&file, &mut bytes).unwrap();
    decode(&bytes[..size]).unwrap().chips[0]
}

#[test]
fn every_wave_mixer_survives_actual_svp_encoding() {
    for mixer in [WaveMixer::Stock, WaveMixer::StrongPs, WaveMixer::Summed] {
        let mut chip = ChipSlot::default();
        chip.circuit.wave_mixer = mixer;
        assert_eq!(through_svp(chip), chip, "{mixer:?}");
    }
}

#[test]
fn cutoff_dac_transistor_weight_survives_actual_svp_encoding() {
    let mut chip = ChipSlot {
        model: ModelChoice::M8580,
        ..ChipSlot::default()
    };
    chip.circuit.mos8580.dac_wl0 = 0.0123;
    assert_eq!(through_svp(chip), chip);
}

#[test]
fn legacy_svp_shared_components_migrate_to_equal_caps_and_both_ladders() {
    let mut old=ChipSetup::default();
    for(id,value)in[(87,1.0),(12,330e-12),(53,33e-9),(70,1.0),(71,1.7),(72,0.012),(73,1.0)] {old.push(id,value);}
    let (chip,report)=ChipSlot::try_from_setup_with_migration(&encoded_setup(old)).unwrap();
    assert!(report.legacy_components);
    assert_eq!(chip.circuit.mos6581.cap2,330e-12);assert_eq!(chip.circuit.mos8580.cap2,33e-9);
    assert_eq!(chip.dac,chip.env_dac);assert!(chip.link_caps);
    assert_eq!(through_svp(chip),chip);
}

#[test]
fn generated_variation_recipe_and_result_survive_the_actual_svp_codec() {
    let recipe=sidv_core::variation::ComponentVariation{seed:0xfedcba98,tolerance_ppm:50_000};
    let cfg=sidv_core::ChipConfig::new(sidv_core::ChipModel::Mos6581).with_stock_variation(recipe).unwrap();
    let chip=ChipSlot{circuit:cfg.circuit,dac:Some(cfg.dac),env_dac:Some(cfg.env_dac),variation:recipe,link_caps:false,..ChipSlot::default()};
    assert_eq!(through_svp(chip),chip);
}

// Exhaustive struct literals make newly added circuit components require an
// explicit persistence decision here. Values also cover the inactive die.
fn full_chip(model: ModelChoice, mixer: WaveMixer) -> ChipSlot {
    ChipSlot {
        model,
        curve: 0.56,
        bias: 0.46,
        circuit: Circuit {
            wave_mixer: mixer,
            adsr_mode: sidv_core::AdsrMode::Fantasy,
            bus_leakage: sidv_core::BusLeakage::PhysicalTime,
            dac_balanced: true,
            opamp_mode: sidv_core::OpAmpMode::Fantasy,
            feedback_tap: sidv_core::FeedbackTap::PostBoardJack,
            ext_feedback: 0.234567,
            clock_bend: 1.25,
            res_drive: 0.123456,
            mos6581: Circuit6581 {
                vdd: 12.25,
                vth: 1.32,
                cap: 480e-12,
                cap2: 510e-12,
                ucox: 20.5e-6,
                wl_vcr: 9.1,
                wl_snake: 0.0088,
                dac_zero: 7.16,
                dac_scale: 2.64,
                voice_range: 1.51,
                voice_dc: 5.08,
                voice_dc_env: 0.215,
                mixer_tr_ratio: 1.08,
                mixer_ratio: 1.25,
                volume_div: 12.1,
                resonance: core::array::from_fn(|k| (16 - k) as f64 / 8.1),
                ext_in_gain: 1.60,
                cutoff_dac: sidv_core::DacParams {
                    r2r_ratio: 2.02,
                    leakage: 0.001,
                    terminated: true,
                },
            },
            mos8580: Circuit8580 {
                vdd: 9.12,
                vth: 0.81,
                vref: 4.81,
                cap: 23e-9,
                cap2: 27e-9,
                ucox: 101e-6,
                dac_wl0: 0.0123,
                res_feedback: [1.41, 15.4, 7.4, 4.8],
                res_input: [1.01, 1.41, 2.01, 2.81],
                voice_range: 0.48,
                mixer_ratio: 1.61,
                volume_div: 16.1,
                ext_in_gain: 0.69,
            },
        },
        board: sidv_core::Board {
            topology: sidv_core::BoardTopology::FullC64,
            r_base: 8200.0,
            load_ohms: 12000.0,
            c_lp: 1200e-12,
            c_out: 22e-6,
            modulator: false,
        },
        dac: Some(sidv_core::DacParams {
            r2r_ratio: 2.05,
            leakage: 0.005,
            terminated: false,
        }),
        env_dac:Some(sidv_core::DacParams{r2r_ratio:2.13,leakage:0.006,terminated:true}),
        link_caps:false,
        variation:sidv_core::variation::ComponentVariation{seed:98765,tolerance_ppm:12345},
        pan: -0.45,
        gain: 1.35,
    }
}

#[test]
fn every_component_and_model_round_trips_with_stable_ids() {
    for (id, model) in [
        (0, ModelChoice::Ekv6581),
        (1, ModelChoice::Spline6581),
        (2, ModelChoice::M8580),
        (3, ModelChoice::Spline8580),
    ] {
        for (code, mixer) in [
            (0.0, WaveMixer::Stock),
            (1.0, WaveMixer::StrongPs),
            (2.0, WaveMixer::Summed),
        ] {
            let chip = full_chip(model, mixer);
            let setup = chip.setup();
            assert_eq!(setup.model, id);
            assert_eq!(setup.count, 87, "complete non-default field inventory");
            let unique: std::collections::HashSet<_> =
                setup.values().iter().map(|(id, _)| id).collect();
            assert_eq!(unique.len(), setup.count, "each field is written once");
            assert!(
                !setup.values().iter().any(|(id, _)| *id == 3),
                "old Boolean is decode-only"
            );
            for value in [
                (7, code),
                (67, 0.0123),
                (80, 1.0),
                (86, 1.0),
                (87, 2.0),
                (100, 1.0),
                (101, 1.0),
                (102, 1.0),
                (103, 2.02),
                (104, 0.001),
                (105, 1.0),
                (106, 1.0),
                (107, 2.0),
                (108, 1.0),
                (109, -0.45),
                (110, 1.35),
            ] {
                assert_eq!(setup.values().iter().filter(|v| **v == value).count(), 1);
            }
            assert_eq!(through_svp(chip), chip);
        }
    }
}

#[test]
fn field_order_unknown_fields_and_legacy_enum_precedence_are_explicit() {
    let chip = full_chip(ModelChoice::M8580, WaveMixer::StrongPs);
    let mut setup = chip.setup();
    setup.push(3, 1.0); // Legacy Summed must not override the complete enum.
    setup.push(250, 123.0); // A valid future extension.
    setup.values[..setup.count].reverse(); // Includes DAC data before presence.
    let (restored, report) = ChipSlot::from_setup_with_migration(&encoded_setup(setup));
    assert_eq!(restored, chip);
    assert!(report.is_empty());
    setup.push(71, 1.95); // Last occurrence of the same ID wins, regardless of ordering.
    let (mut expected, report) = ChipSlot::from_setup_with_migration(&encoded_setup(setup));
    assert!(report.is_empty());
    assert_eq!(expected.dac.unwrap().r2r_ratio, 1.95);
    expected.dac.as_mut().unwrap().r2r_ratio = 2.05;
    assert_eq!(expected, chip);
}

struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new() -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("sidv-f08-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        // Only files inside the exact unique directory created by this test.
        if let Ok(files) = std::fs::read_dir(&self.0) {
            for file in files.flatten() {
                let _ = std::fs::remove_file(file.path());
            }
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn write_svp(path: &std::path::Path, file: &PatchFile, legacy: bool) {
    let mut bytes = vec![0; 65536];
    let n = encode(file, &mut bytes).unwrap();
    // V1 and V2 chunk layouts are identical. These old-field-only bytes are a
    // valid V1 setup, not a hardware capture or substitute codec.
    if legacy {
        bytes[3] = 1;
    }
    std::fs::write(path, &bytes[..n]).unwrap();
}

#[test]
fn real_drive_migrations_report_losses_and_clear_after_resave_or_failure() {
    use sidv_app::library::Library;
    let dir = Scratch::new();
    let mut library = Library::open(&dir.0.join("drive.img")).unwrap();
    for legacy_mixer in [None, Some(0.0), Some(1.0)] {
        let mut file = PatchFile {
            chip_count: 2,
            ..PatchFile::default()
        };
        file.name[..3].copy_from_slice(b"OLD");
        file.chips[1].model = 2;
        for s in &mut file.chips[..2] {
            if let Some(value) = legacy_mixer {
                s.push(3, value);
            }
        }
        let path = dir.0.join("old.svp");
        write_svp(&path, &file, true);
        library.import(&path, "").unwrap();
        let (patch, chips) = library.load("", "OLD").unwrap();
        let notice = library.load_notice().unwrap();
        assert!(notice.contains("SID 1") && notice.contains("SID 2"));
        assert!(notice.contains("Output-stage migration"));
        assert!(notice.contains("Strong P+S was not encoded and cannot be recovered"));
        assert!(notice.contains("dac_wl0 was absent"));
        for report in library.load_migrations() {
            assert!(report.legacy_output && report.legacy_mixer && report.defaulted_dac_wl0);
        }
        for chip in &chips {
            assert_eq!(
                chip.circuit.wave_mixer,
                if legacy_mixer == Some(1.0) {
                    WaveMixer::Summed
                } else {
                    WaveMixer::Stock
                }
            );
            assert_eq!(chip.circuit.mos8580.dac_wl0, 0.00615);
        }
        library.save("", "MIGRATED", &patch, &chips).unwrap();
        assert_eq!(library.load("", "MIGRATED").unwrap().1, chips);
        assert!(library.load_notice().is_none());
        assert!(library.load_migrations().iter().all(|r| r.is_empty()));
        library.load("", "OLD").unwrap();
        assert!(library.load("", "ABSENT").is_err());
        assert!(library.load_notice().is_none() && library.load_migrations().is_empty());
        library.delete("", "OLD").unwrap();
    }
    drop(library);
}

#[test]
fn unsupported_codes_are_reported_without_selecting_a_legacy_engine() {
    let mut setup = ChipSlot::default().setup();
    setup.model = 250;
    setup.push(7, 99.0);
    setup.push(87, 99.0);
    let (chip, report) = ChipSlot::from_setup_with_migration(&encoded_setup(setup));
    assert_eq!(chip.model, ModelChoice::Ekv6581);
    assert_eq!(chip.circuit.wave_mixer, WaveMixer::Stock);
    assert!(report.unknown_model && report.unknown_mixer && report.unsupported_revision);
    let mut setup = ChipSlot {
        model: ModelChoice::M8580,
        ..ChipSlot::default()
    }
    .setup();
    setup.physical = false;
    let (chip, report) = ChipSlot::from_setup_with_migration(&encoded_setup(setup));
    assert_eq!(
        chip.model,
        ModelChoice::M8580,
        "stable ID preserves the known chip family"
    );
    assert!(report.model_metadata_mismatch);
}

#[test]
fn full_setups_survive_disk_export_import_and_running_app_load() {
    use sidv_app::engine::{Engine, EngineCommand};
    use sidv_app::library::Library;
    use sidv_app::synth::Synth;
    let dir = Scratch::new();
    let choices = [ModelChoice::Ekv6581, ModelChoice::M8580];
    let mut chips = Vec::new();
    for model in choices {
        for mixer in [WaveMixer::Stock, WaveMixer::StrongPs, WaveMixer::Summed] {
            chips.push(full_chip(model, mixer));
        }
    }
    chips.push(full_chip(ModelChoice::Spline6581, WaveMixer::Stock));
    chips.push(full_chip(ModelChoice::Spline8580, WaveMixer::Summed));
    let mut patch = sidv_app::synth::init_patch();
    patch.filter.cutoff = 73;
    {
        let mut library = Library::open(&dir.0.join("drive.img")).unwrap();
        library.save("", "FULL SETUPS", &patch, &chips).unwrap();
        library
            .export("", "FULL SETUPS", &dir.0.join("full.svp"))
            .unwrap();
    }
    assert_eq!(std::fs::read(dir.0.join("full.svp")).unwrap()[3], 2);
    let mut library = Library::open(&dir.0.join("second.img")).unwrap();
    library.import(&dir.0.join("full.svp"), "").unwrap();
    let (loaded_patch, restored) = library.load("", "FULL SETUPS").unwrap();
    assert_eq!(loaded_patch, patch);
    assert_eq!(restored, chips);
    assert!(library.load_notice().is_none());
    let mut synth = Synth::default();
    synth.set_chip_count(8);
    let mut engine = Engine::new(48000);
    let mut controller = engine.take_controller().unwrap();
    // The bank is a real prepared dependency; don't build it in the measured render.
    sidv_core::prepare_reconstruction(&sidv_core::ChipConfig::new(sidv_core::ChipModel::Mos6581));
    engine.start_rack(synth.build_rack(48000));
    synth.load_patch(0, loaded_patch, restored, &mut |cmd| {
        controller.push(cmd).unwrap()
    });
    synth.resend_all(|cmd| controller.push(cmd).unwrap());
    preparation::settle(&mut engine, &controller);
    let mut pcm = [0.0; 480];
    engine.fill_at(&mut pcm, 0);
    for (i, chip) in chips.iter().enumerate() {
        let actual = engine.chip_config(i).unwrap();
        assert_eq!(actual.circuit, chip.circuit, "SID {i}");
        assert_eq!(actual.filter_curve, chip.curve);
        assert_eq!(actual.filter_bias, chip.bias);
        assert_eq!(actual.ext_filter, chip.board);
        assert_eq!(actual.dac, chip.dac.unwrap());
        assert_eq!(
            actual.model,
            if i < 3 || i == 6 {
                sidv_core::ChipModel::Mos6581
            } else {
                sidv_core::ChipModel::Mos8580
            }
        );
        assert_eq!(
            actual.filter_model,
            if i >= 6 {
                sidv_core::FilterModel::Spline
            } else {
                sidv_core::FilterModel::Ekv
            }
        );
        assert!(engine.probe(i).unwrap().cycle > 0);
    }
    controller
        .push(EngineCommand::Event(sidv_fw::midi::Event::NoteOn {
            ch: 0,
            note: 48,
            vel: 100,
        }))
        .unwrap();
    let mut nonzero = 0;
    for _ in 0..10 {
        engine.fill_at(&mut pcm, 0);
        nonzero += pcm.iter().filter(|v| **v != 0.0).count();
    }
    assert!(nonzero > 0 && pcm.iter().all(|v| v.is_finite()));
    drop(library);
}

#[path = "support/preparation.rs"]
mod preparation;
