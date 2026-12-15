//! The patch library on the machine's drive image.

use std::path::PathBuf;

use sidv_app::library::Library;
use sidv_app::synth::{ChipSlot, ModelChoice, Synth};
use sidv_fw::os::patch::Patch;
use sidv_fw::param::ParamId;
use sidv_fw::tracker::{Note, Row};

fn image(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("sidv_library_test").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("hd0.img")
}

fn a_patch() -> Patch {
    let mut p = sidv_app::synth::init_patch();
    p.filter.cutoff = 99;
    p.env[2].dest = Some(ParamId(96));
    p.env[2].depth = 70;
    p.lfo[3].dest = Some(ParamId(290));
    p.lfo[3].amount = -33;
    p.tables[1].rows[0] = Row { note: Note::Up(7), pulse: Some(0x123), ..Row::EMPTY };
    p
}

fn modded_chips() -> Vec<ChipSlot> {
    let mut a = ChipSlot::default();
    a.circuit.mos6581.cap = 330e-12;
    a.circuit.res_drive = 0.25;
    a.curve = 0.7;
    a.dac = Some(sidv_core::DacParams { r2r_ratio: 1.6, ..sidv_core::DacParams::for_model(sidv_core::ChipModel::Mos6581) });
    let mut b = ChipSlot { model: ModelChoice::M8580, ..ChipSlot::default() };
    b.circuit.mos8580.vdd = 8.0;
    b.circuit.clock_bend = 1.5;
    b.board = sidv_core::Board { load_ohms: 32.0, r_base: 8.2e3, c_out: 22e-6, ..sidv_core::Board::STOCK };
    vec![a, b]
}

#[test]
fn missing_image_is_created() {
    let path = image("created");
    let mut lib = Library::open(&path).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 100 * 1024 * 1024);
    assert!(lib.patches("").unwrap().is_empty());
    assert!(lib.free_bytes() > 3_000_000);
}

#[test]
fn bad_image_is_reported() {
    let path = image("bad");
    std::fs::write(&path, [7u8; 1000]).unwrap();
    assert!(Library::open(&path).is_err());
}

#[test]
fn save_load_round_trip() {
    let path = image("round_trip");
    {
        let mut lib = Library::open(&path).unwrap();
        lib.save("", "WARM PAD", &a_patch(), &modded_chips()).unwrap();
    }
    let mut lib = Library::open(&path).unwrap();
    assert_eq!(lib.patches("").unwrap().iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["WARM PAD"]);
    let (p, chips) = lib.load("", "WARM PAD").unwrap();
    assert_eq!(p, a_patch());
    assert_eq!(chips, modded_chips());
}

#[test]
fn chip_setups_map_in_order() {
    let mut chips = modded_chips();
    chips.push(ChipSlot { curve: 0.1, ..ChipSlot::default() });
    let mut s = Synth::default();
    s.set_chip_count(4);
    s.load_patch(0, a_patch(), chips.clone(), &mut |_| {});
    assert_eq!(s.patches[0], a_patch());
    assert_eq!(s.chips[..3], chips[..]);
    assert_eq!(s.chips[3], chips[2], "the last setup repeats");
    let mut one = Synth::default();
    one.load_patch(0, a_patch(), chips.clone(), &mut |_| {});
    assert_eq!(one.chips, [chips[0]], "extras are ignored");
}

#[test]
fn folders_rename_delete() {
    let path = image("folders");
    let mut lib = Library::open(&path).unwrap();
    lib.mkdir("BASS").unwrap();
    lib.save("BASS", "ACID", &a_patch(), &[]).unwrap();
    assert_eq!(lib.folders().unwrap(), ["", "BASS"]);
    lib.rename("BASS", "ACID", "ACID 2").unwrap();
    assert_eq!(lib.patches("BASS").unwrap()[0].0, "ACID 2");
    assert!(lib.delete("", "BASS").is_err(), "a folder with patches stays");
    lib.delete("BASS", "ACID 2").unwrap();
    lib.delete("", "BASS").unwrap();
    assert_eq!(lib.folders().unwrap(), [""]);
}

#[test]
fn export_import() {
    let path = image("export");
    let out = path.with_file_name("lead.svp");
    let mut lib = Library::open(&path).unwrap();
    lib.save("", "LEAD", &a_patch(), &modded_chips()).unwrap();
    lib.export("", "LEAD", &out).unwrap();
    lib.delete("", "LEAD").unwrap();
    let name = lib.import(&out, "").unwrap();
    assert_eq!(name, "LEAD");
    assert_eq!(lib.load("", "LEAD").unwrap().0, a_patch());
    std::fs::write(&out, b"not a patch").unwrap();
    assert!(lib.import(&out, "").is_err());
}
