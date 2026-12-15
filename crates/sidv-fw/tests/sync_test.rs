//! Tempo and transport sync of LFOs and tables.

use sidv_fw::RegWrite;
use sidv_fw::os::Engine;
use sidv_fw::os::patch::{LfoShape, Patch};
use sidv_fw::os::sync::{Beat, DIVISIONS, Division, SyncMode};
use sidv_fw::param::{self, ParamId};
use sidv_fw::tracker::{Command, Note, Row};

const UPDATE_HZ: f32 = 100.0;

fn division(name: &str) -> Division {
    Division(DIVISIONS.iter().position(|d| d.0 == name).unwrap() as u8)
}

/// An engine ticking once per update (tick rate = update rate).
fn engine(p: Patch) -> Engine {
    Engine::new(p, UPDATE_HZ, 985_248.0)
}

fn step(e: &mut Engine, beat: Beat) {
    let mut out = [RegWrite::default(); 25];
    e.set_beat(beat);
    e.tick(&mut out);
}

fn lfo_patch(sync: SyncMode, div: &str) -> Patch {
    let mut p = Patch::default();
    p.lfo[0].shape = LfoShape::Triangle;
    p.lfo[0].depth = 127;
    p.lfo[0].sync = sync;
    p.lfo[0].division = division(div);
    p
}

fn crossings(xs: &[f32]) -> usize {
    xs.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
}

#[test]
fn divisions_in_beats() {
    assert_eq!(DIVISIONS.len(), 19);
    assert_eq!(division("1 bar").beats(), 4.0);
    assert_eq!(division("1/4").beats(), 1.0);
    assert_eq!(division("1/16").beats(), 0.25);
    assert!((division("1/8T").beats() - 1.0 / 3.0).abs() < 1e-12);
    assert_eq!(division("1/128").beats(), 0.03125);
}

#[test]
fn free_lfo_follows_tempo() {
    let mut e = engine(lfo_patch(SyncMode::Free, "1/4"));
    let mut out = Vec::new();
    for i in 0..500 {
        // Running for 250 updates, then stopped: a free LFO keeps going.
        step(&mut e, Beat { position: 0.0, tempo: 2.0, running: i < 250 });
        out.push(e.lfo_out(0));
    }
    // 2 beats/s, a cycle per beat, 100 updates/s: a cycle every 50 updates.
    assert_eq!(crossings(&out[..250]), 5);
    assert_eq!(crossings(&out[250..]), 5);
}

#[test]
fn transport_lfo_follows_position() {
    let mut e = engine(lfo_patch(SyncMode::Transport, "1/4"));
    step(&mut e, Beat { position: 0.5, tempo: 2.0, running: true });
    assert!((e.lfo_out(0) - 1.0).abs() < 1e-3, "peak at half a cycle: {}", e.lfo_out(0));
    step(&mut e, Beat { position: 3.0, tempo: 2.0, running: true });
    assert!((e.lfo_out(0) + 1.0).abs() < 1e-3, "trough at a whole beat: {}", e.lfo_out(0));
    let held = e.lfo_out(0);
    for _ in 0..50 {
        step(&mut e, Beat { position: 3.0, tempo: 2.0, running: false });
        assert_eq!(e.lfo_out(0), held, "stopped: frozen");
    }
}

#[test]
fn two_engines_share_transport_phase() {
    let p = lfo_patch(SyncMode::Transport, "1/8");
    let (mut a, mut b) = (engine(p), engine(p));
    a.note_on(60, 100);
    for i in 0..300 {
        let beat = Beat { position: f64::from(i) * 0.02, tempo: 2.0, running: true };
        step(&mut a, beat);
        step(&mut b, beat);
        assert_eq!(a.lfo_out(0), b.lfo_out(0), "update {i}");
    }
}

fn table_patch(sync: SyncMode, div: &str) -> Patch {
    let mut p = Patch::default();
    let t = &mut p.tables[0];
    for (i, n) in [0u8, 3, 7, 12].iter().enumerate() {
        t.rows[i] = Row { note: Note::Up(*n), ..Row::EMPTY };
    }
    t.rows[4] = Row { command: Command::Jump(0), ..Row::EMPTY };
    p.osc[0].table_sync = sync;
    p.osc[0].table_division = division(div);
    p
}

#[test]
fn free_table_steps_per_division() {
    let mut e = engine(table_patch(SyncMode::Free, "1/16"));
    e.note_on(60, 100);
    let mut rows = Vec::new();
    for _ in 0..50 {
        step(&mut e, Beat { position: 0.0, tempo: 2.0, running: false });
        rows.push(e.table_position(0).unwrap());
    }
    // 1/16 at 2 beats/s = 8 rows/s = a row every 12.5 updates.
    let changes: Vec<usize> = rows.windows(2).enumerate().filter(|(_, w)| w[0] != w[1]).map(|(i, _)| i + 1).collect();
    assert_eq!(&rows[..1], [0]);
    assert_eq!(changes.len(), 3, "rows {rows:?}");
    for (k, at) in changes.iter().enumerate() {
        let want = 12.5 * (k + 1) as f64;
        assert!((*at as f64 - want).abs() <= 1.0, "row {} at update {at}, want {want}", k + 1);
    }
}

#[test]
fn transport_table_waits_for_the_step() {
    let mut e = engine(table_patch(SyncMode::Transport, "1/4"));
    let mut pos = 0.1;
    step(&mut e, Beat { position: pos, tempo: 2.0, running: true });
    e.note_on(60, 100);
    let mut seen = Vec::new();
    while pos < 2.5 {
        pos += 0.02;
        step(&mut e, Beat { position: pos, tempo: 2.0, running: true });
        seen.push((pos, e.table_position(0)));
    }
    for (p, row) in seen {
        let want = if p < 1.0 { None } else if p < 2.0 { Some(0) } else { Some(1) };
        assert_eq!(row, want, "at position {p:.2}");
    }
}

#[test]
fn param_registry_has_sync() {
    let ids = [ParamId(25), ParamId(26), ParamId(128 + 16), ParamId(128 + 17)];
    for (id, nrpn) in ids.iter().zip([25, 26, (4 << 7) | 16, (4 << 7) | 17]) {
        let info = param::info(*id).unwrap();
        assert_eq!(info.nrpn, nrpn);
        assert_eq!(info.cc, None, "{} is NRPN only", info.name);
        assert_eq!(param::from_nrpn(nrpn), Some(*id));
        let mut p = Patch::default();
        param::set(&mut p, *id, info.max);
        assert_eq!(param::get(&p, *id), info.max);
    }
    let mut p = Patch::default();
    param::set(&mut p, ParamId(128 + 16), 2);
    assert_eq!(p.lfo[0].sync, SyncMode::Transport);
    param::set(&mut p, ParamId(26), 3);
    assert_eq!(p.osc[0].table_division, Division(3));
}
