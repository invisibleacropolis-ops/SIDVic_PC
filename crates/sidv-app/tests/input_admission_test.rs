//! Actual files, codec, filesystem, worker/engine and SID admission operations.
use sidv_app::engine::{Engine, EngineCommand, Rack};
use sidv_app::library::Library;
use sidv_app::setup::Setup;
use sidv_app::synth::ChipSlot;
use sidv_c64::VideoStandard;
use sidv_core::{CheckedConfig, ChipConfig, ChipModel, Sid, resource_activity};
use sidv_fw::midi::Event;
use sidv_fw::store::{ChipSetup, PatchFile, encode};

struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new() -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("sidv-h01-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Ok(files) = std::fs::read_dir(&self.0) {
            for f in files.flatten() {
                let _ = std::fs::remove_file(f.path());
            }
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[test]
fn malformed_svp_imports_are_rejected_before_solver_or_drive_mutation() {
    let temp = Scratch::new();
    let mut library = Library::open(&temp.0.join("disposable.img")).unwrap();
    for (id, value, field) in [
        (12, f64::NAN, "finite"),
        (12, f64::INFINITY, "finite"),
        (12, f64::NEG_INFINITY, "finite"),
        (12, 0.0, "6581.cap"),
        (12, -1e-9, "6581.cap"),
        (23, 0.0, "6581.volume_div"),
        (81, -1.0, "board.load_ohms"),
        (59, 0.0, "8580.resistors"),
    ] {
        let mut chip = ChipSetup::default();
        chip.push(id, 0.123456789);
        let mut f = PatchFile::default();
        f.chips[0] = chip;
        f.chip_count = 1;
        let mut bytes = vec![0u8; 65536];
        let n = encode(&f, &mut bytes).unwrap();
        bytes.truncate(n);
        let offset = bytes
            .windows(8)
            .position(|b| b == 0.123456789f64.to_le_bytes())
            .unwrap();
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        let path = temp.0.join("bad.svp");
        std::fs::write(&path, &bytes).unwrap();
        let before = resource_activity();
        let error = library.import(&path, "").unwrap_err();
        assert!(error.contains(field), "{id}: {error}");
        assert_eq!(
            resource_activity(),
            before,
            "invalid file must not construct resources"
        );
        assert!(library.patches("").unwrap().is_empty());
    }
    let big = temp.0.join("large.svp");
    std::fs::write(&big, vec![0; 65537]).unwrap();
    assert!(library.import(&big, "").unwrap_err().contains("file.bytes"));
}

#[test]
fn checked_core_rejects_all_fields_before_work_and_preserves_running_state() {
    let cfg = ChipConfig::new(ChipModel::Mos8580);
    let mut sid = Sid::try_from_chip_config(&cfg).unwrap();
    let mut bad = cfg;
    bad.circuit.mos6581.cap = 0.0; // Inactive die still validated.
    let before = resource_activity();
    assert_eq!(
        Sid::try_from_chip_config(&bad).err().unwrap().field,
        "6581.cap"
    );
    assert_eq!(sid.try_apply_config(&bad).unwrap_err().field, "6581.cap");
    assert_eq!(resource_activity(), before);
    assert_eq!(*sid.chip_config(), cfg);
    let mut offline = cfg;
    offline.sample_freq = 8000;
    assert!(CheckedConfig::new(offline).is_ok(), "fixed-time history does not grow at 8x SID clocks");
    assert!(
        CheckedConfig::validate_render(&offline).is_ok(),
        "fixed-grid reconstruction admits the same physical source history"
    );
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut c = ChipConfig::new(model);
        c.circuit.clock_bend = 8.0;
        c.circuit.mos6581.cap = 10e-12;
        c.circuit.mos8580.cap = 2.2e-6;
        if model == ChipModel::Mos6581 {
            // P05 replaced the old capacitance floor with explicit work
            // admission. A finite value can exceed the supported live solver.
            assert_eq!(CheckedConfig::new(c).unwrap_err().field, "live analog solver capacity");
            c.circuit.mos6581.cap = 330e-12;
        }
        assert!(CheckedConfig::new(c).is_ok(), "admitted fantasy circuit");
    }
}

#[test]
fn malformed_setup_files_have_diagnostics_and_bounded_shapes() {
    let temp = Scratch::new();
    let path = temp.0.join("setup.json");
    Setup::default().save_to(&path).unwrap();
    let valid: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut populated = Setup::default();
    populated.patches.push(sidv_fw::os::Patch::default());
    populated.save_to(&path).unwrap();
    let populated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut too_many = valid.clone();
    too_many["patches"] = serde_json::Value::Array(vec![populated["patches"][0].clone(); 9]);
    std::fs::write(&path, serde_json::to_vec(&too_many).unwrap()).unwrap();
    assert!(
        Setup::try_load_from(&path)
            .unwrap_err()
            .contains("setup.patches.count")
    );
    for (field, value, expected) in [
        ("version", serde_json::json!(999), "setup.version"),
        (
            "patches",
            serde_json::json!([{}, {}, {}, {}, {}, {}, {}, {}, {}]),
            "setup.json",
        ),
    ] {
        let mut f = valid.clone();
        f[field] = value;
        std::fs::write(&path, serde_json::to_vec(&f).unwrap()).unwrap();
        assert!(Setup::try_load_from(&path).unwrap_err().contains(expected));
    }
    let mut f = valid.clone();
    f["cartridge"]["crystal_hz"] = serde_json::json!(0);
    std::fs::write(&path, serde_json::to_vec(&f).unwrap()).unwrap();
    assert!(
        Setup::try_load_from(&path)
            .unwrap_err()
            .contains("cartridge.crystal_hz")
    );
    let mut f = valid.clone();
    f["clock"] = serde_json::json!({"Internal":0});
    std::fs::write(&path, serde_json::to_vec(&f).unwrap()).unwrap();
    assert!(
        Setup::try_load_from(&path)
            .unwrap_err()
            .contains("clock.tempo")
    );
    std::fs::write(&path, vec![b' '; 1024 * 1024 + 1]).unwrap();
    assert!(
        Setup::try_load_from(&path)
            .unwrap_err()
            .contains("file.bytes")
    );
    std::fs::write(&path, b"{\"cartridge\":{\"crystal_hz\":NaN}}").unwrap();
    assert!(Setup::try_load_from(&path).is_err());
}

#[test]
fn command_and_midi_admission_cannot_alias_slots_or_corrupt_the_real_engine() {
    let mut engine = Engine::new(48000);
    let mut control = engine.take_controller().unwrap();
    let patch = sidv_app::synth::init_patch();
    engine.start_rack(
        Rack::new(
            VideoStandard::Pal,
            vec![ChipConfig::new(ChipModel::Mos8580)],
        )
        .with_os(&[patch], Default::default()),
    );
    for command in [
        EngineCommand::SetParam {
            slot: 255,
            param: sidv_fw::param::ParamId(96),
            value: 1,
        },
        EngineCommand::Cartridge {
            kind: Default::default(),
            crystal_hz: f64::NAN,
            wide: false,
        },
        EngineCommand::Event(Event::NoteOn {
            ch: 255,
            note: 60,
            vel: 100,
        }),
    ] {
        let before = resource_activity();
        assert!(control.push(command).unwrap_err().field.is_some());
        assert_eq!(resource_activity(), before);
    }
    let (mut midi, rx) = sidv_app::midi_io::midi_channel(4096);
    control
        .push(EngineCommand::AttachInput {
            input: 0,
            rx: Box::new(rx),
        })
        .unwrap();
    control
        .push(EngineCommand::SetUnlimited { input: 0, on: true })
        .unwrap();
    for msg in [
        sidv_app::midi_io::MidiBytes {
            input: 0,
            at_us: 0,
            len: 4,
            data: [0; 3],
            event: None,
        },
        sidv_app::midi_io::MidiBytes {
            input: 0,
            at_us: u64::MAX,
            len: 0,
            data: [0; 3],
            event: None,
        },
        sidv_app::midi_io::MidiBytes {
            input: 0,
            at_us: 0,
            len: 0,
            data: [0; 3],
            event: Some(Event::NoteOn {
                ch: 255,
                note: 60,
                vel: 100,
            }),
        },
    ] {
        midi.push(msg).unwrap();
    }
    control
        .push(EngineCommand::Event(Event::NoteOn {
            ch: 0,
            note: 60,
            vel: 100,
        }))
        .unwrap();
    let mut out = [0.0; 480];
    engine.fill_at(&mut out, 0);
    assert_eq!(engine.telemetry().lock().unwrap().storage.invalid_midi, 3);
    assert!(out.iter().any(|v| *v != 0.0));
}

#[test]
fn actual_patch_codec_rejects_oversized_counts_and_legacy_chips_still_migrate() {
    for bytes in [
        vec![b'S', b'V', b'P', 2, 5, 1, 9, 0, 0],
        vec![b'S', b'V', b'P', 2, 6, 1, 65, 0, 0],
    ] {
        assert!(sidv_fw::store::decode(&bytes).is_err());
    }
    let legacy = ChipSetup::default();
    let (_, migration) = ChipSlot::try_from_setup_with_migration(&legacy).unwrap();
    assert!(migration.legacy_mixer);
    assert!(migration.defaulted_dac_wl0);
}

#[test]
fn explicit_supply_banks_reject_unbounded_or_undefined_ranges_before_work() {
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    for (from, to) in [
        (f64::NAN, 12.0),
        (12.0, f64::INFINITY),
        (1e308, 1e308),
        (0.0, 12.0),
        (12.0, 1e20),
    ] {
        let before = resource_activity();
        assert_eq!(
            sidv_core::VddSteps::try_prepare(&cfg, from, to)
                .unwrap_err()
                .field,
            "supply.range"
        );
        assert_eq!(resource_activity(), before);
    }
}
