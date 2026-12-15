//! The saved setup, and the MIDI input list (with a fake set of ports).

use std::sync::{Arc, Mutex};

use sidv_app::engine::EngineCommand;
use sidv_app::midi_io::{Connection, MidiInputs, PortSource};
use sidv_app::setup::{SavedClock, SavedInput, Setup};
use sidv_fw::midi::Source;
use sidv_fw::midi::cartridge::CartridgeType;
use sidv_fw::os::patch::Patch;
use sidv_fw::os::rack::{Binding, Layout, Slot};
use sidv_fw::param::ParamId;
use sidv_fw::tracker::{Command, Note, Row, Switch, WaveCell};

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("sidv_setup_test");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn setup_round_trips() {
    let mut p = Patch::default();
    p.filter.cutoff = 99;
    p.osc[2].transpose = -7;
    p.lfo[3].ctrl_value = 55;
    p.ctrl[2] = 11;
    p.env[1].dest = Some(ParamId(96));
    p.env[1].depth = 77;
    p.lfo[2].dest = Some(ParamId(288));
    p.lfo[2].amount = -40;
    p.tables[1].rows[0] = Row { note: Note::Down(5), wave: WaveCell::Bits(0x41), sync: Switch::On, ring: Switch::Off, gate: Switch::Keep, pulse: Some(0x123), cutoff: Some(77), command: Command::None };
    p.tables[1].rows[1] = Row { command: Command::Jump(0), ..Row::EMPTY };
    let mut layout = Layout::default();
    layout.slots[0].chips = 0b0011;
    layout.slots[1] = Slot { enabled: true, channel: 4, chips: 0b1100 };
    let s = Setup {
        inputs: vec![SavedInput { name: "DONNER N32".into(), id: 0, enabled: true, unlimited: false }, SavedInput { name: "MOTU M Series".into(), id: 1, enabled: false, unlimited: true }],
        clock: SavedClock::Input("DONNER N32".into()),
        cartridge: (CartridgeType::Datel, 4_000_000.0, true),
        layout,
        bindings: vec![Binding { input: 0, channel: 3, source: Source::Nrpn(0x105), slot: 1, param: ParamId(96) }],
        patches: vec![p, Patch::default()],
    };
    let path = scratch("round_trip.json");
    s.save_to(&path).unwrap();
    let back = Setup::load_from(&path).unwrap();
    assert_eq!(back, s);
}

#[test]
fn missing_or_bad_file_is_none() {
    assert!(Setup::load_from(&scratch("nope.json")).is_none());
    let bad = scratch("bad.json");
    std::fs::write(&bad, "{ not json").unwrap();
    assert!(Setup::load_from(&bad).is_none());
}

/// Ports that come and go on command.
#[derive(Clone, Default)]
struct Fake {
    names: Arc<Mutex<Vec<String>>>,
}

struct FakeConn;
impl Connection for FakeConn {}

impl PortSource for Fake {
    fn names(&mut self) -> Vec<String> {
        self.names.lock().unwrap().clone()
    }

    fn open(&mut self, name: &str, _input: u8, _tx: sidv_app::midi_io::MidiSender) -> Result<Box<dyn Connection>, String> {
        if self.names.lock().unwrap().iter().any(|n| n == name) { Ok(Box::new(FakeConn)) } else { Err("gone".into()) }
    }
}

fn kinds(cmds: &[EngineCommand]) -> Vec<String> {
    cmds.iter()
        .map(|c| match c {
            EngineCommand::AttachInput { input, .. } => format!("attach {input}"),
            EngineCommand::DetachInput { input } => format!("detach {input}"),
            EngineCommand::SetUnlimited { input, on } => format!("unlimited {input} {on}"),
            _ => "other".into(),
        })
        .collect()
}

#[test]
fn vanished_port_is_offline_not_fatal() {
    let fake = Fake::default();
    fake.names.lock().unwrap().push("DONNER N32".into());
    let mut inputs = MidiInputs::with_source(Box::new(fake.clone()));
    inputs.scan();
    let mut cmds = Vec::new();
    inputs.set_enabled("DONNER N32", true, &mut |c| cmds.push(c));
    assert_eq!(kinds(&cmds), ["attach 0", "unlimited 0 false"]);
    let port = &inputs.ports()[0];
    assert!(port.online && port.enabled);
    assert_eq!(port.input, Some(0));
    // Unplugged.
    fake.names.lock().unwrap().clear();
    cmds.clear();
    inputs.rescan(&mut |c| cmds.push(c));
    assert_eq!(kinds(&cmds), ["detach 0"]);
    let port = &inputs.ports()[0];
    assert!(!port.online && port.enabled, "offline, still wanted");
    // Plugged back in: the same input number.
    fake.names.lock().unwrap().push("DONNER N32".into());
    cmds.clear();
    inputs.rescan(&mut |c| cmds.push(c));
    assert_eq!(kinds(&cmds), ["attach 0", "unlimited 0 false"]);
    assert!(inputs.ports()[0].online);
}

#[test]
fn inputs_get_their_saved_numbers() {
    let fake = Fake::default();
    fake.names.lock().unwrap().extend(["A".to_string(), "B".to_string()]);
    let mut inputs = MidiInputs::with_source(Box::new(fake));
    let saved = [SavedInput { name: "B".into(), id: 3, enabled: true, unlimited: true }, SavedInput { name: "A".into(), id: 0, enabled: false, unlimited: false }];
    let mut cmds = Vec::new();
    inputs.restore(&saved, &mut |c| cmds.push(c));
    assert_eq!(kinds(&cmds), ["attach 3", "unlimited 3 true"]);
    let b = inputs.ports().iter().find(|p| p.name == "B").unwrap();
    assert_eq!(b.input, Some(3));
    assert_eq!(inputs.saved().len(), 2);
}

#[test]
fn first_run_enables_every_port() {
    let fake = Fake::default();
    fake.names.lock().unwrap().extend(["A".to_string(), "B".to_string()]);
    let mut inputs = MidiInputs::with_source(Box::new(fake));
    let mut cmds = Vec::new();
    inputs.restore(&[], &mut |c| cmds.push(c));
    assert_eq!(kinds(&cmds), ["attach 0", "unlimited 0 false", "attach 1", "unlimited 1 false"]);
}

#[test]
fn matrix_survives_setup_json() {
    use sidv_fw::os::modulation::{MatrixSlot, ModSource};
    let mut p = Patch::default();
    p.matrix[0] = MatrixSlot { source: Some(ModSource::Lfo(1)), via: Some(ModSource::ModWheel), amount: -90, bias: 40, dest: Some(ParamId(96)), ..MatrixSlot::EMPTY };
    p.matrix[63] = MatrixSlot { on: false, source: Some(ModSource::Env3), dest: Some(ParamId(384)), ..MatrixSlot::EMPTY };
    let s = Setup { patches: vec![p], ..Setup::default() };
    let path = scratch("matrix.json");
    s.save_to(&path).unwrap();
    let back = Setup::load_from(&path).unwrap();
    assert_eq!(back.patches[0].matrix, p.matrix);
}
