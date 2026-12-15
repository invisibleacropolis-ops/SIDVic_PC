//! The patch file: everything in a few bytes, extensible, robust.

use sidv_fw::os::patch::Patch;
use sidv_fw::param::{self, ParamId};
use sidv_fw::store::{ChipSetup, PatchFile, decode, encode};
use sidv_fw::tracker::{Command, Note, ROWS, Row, Switch, WaveCell};

fn name(s: &str) -> [u8; 24] {
    let mut n = [0u8; 24];
    n[..s.len()].copy_from_slice(s.as_bytes());
    n
}

fn file(patch: Patch, chips: &[ChipSetup]) -> PatchFile {
    let mut f = PatchFile { patch, name: name("TEST"), ..PatchFile::default() };
    for (i, c) in chips.iter().enumerate() {
        f.chips[i] = *c;
    }
    f.chip_count = chips.len();
    f
}

fn chip(model: u8, values: &[(u8, f64)]) -> ChipSetup {
    let mut c = ChipSetup { model, physical: true, ..ChipSetup::default() };
    for &(id, v) in values {
        c.push(id, v);
    }
    c
}

fn round_trip(f: &PatchFile) -> (PatchFile, usize) {
    let mut buf = [0u8; 16384];
    let n = encode(f, &mut buf).unwrap();
    (decode(&buf[..n]).unwrap(), n)
}

/// A row with every column set (cycling through each column's kinds by `i`).
fn row(i: usize) -> Row {
    let note = [Note::Fixed(i as u8 % 96), Note::Up(i as u8 % 48), Note::Down(i as u8 % 48), Note::Keep][i % 4];
    let wave = [WaveCell::Bits(0x50), WaveCell::Off, WaveCell::Keep][i % 3];
    let sw = [Switch::On, Switch::Off, Switch::Keep];
    let command = [Command::None, Command::End, Command::Jump((i % ROWS) as u8)][i % 3];
    Row { note, wave, sync: sw[i % 3], ring: sw[(i + 1) % 3], gate: sw[(i + 2) % 3], pulse: i.is_multiple_of(2).then_some((i * 61) as u16 % 4096), cutoff: i.is_multiple_of(3).then_some(i as u8 % 128), command }
}

#[test]
fn round_trip_everything() {
    let mut p = Patch::default();
    for info in param::all().filter(|i| !param::is_chip(i.id)) {
        let d = param::get(&p, info.id);
        param::set(&mut p, info.id, if d == info.max { info.min } else { info.max });
    }
    for k in 0..4 {
        p.env[k].dest = Some(ParamId(96 + k as u16));
        p.lfo[k].dest = Some(ParamId(288 + k as u16));
    }
    for t in 0..3 {
        for r in 0..ROWS {
            p.tables[t].rows[r] = row(r + t);
        }
    }
    let chips = [chip(0, &[(1, 330e-12), (7, 9.5)]), chip(2, &[(3, 0.25)]), chip(1, &[]), chip(3, &[(40, -1.5), (41, 1e-9)])];
    let f = file(p, &chips);
    let (back, _) = round_trip(&f);
    assert_eq!(back.patch, p);
    assert_eq!(back.chip_count, 4);
    for (got, want) in back.chips.iter().zip(&chips) {
        assert_eq!(got.model, want.model);
        assert_eq!(got.values(), want.values());
    }
    assert_eq!(back.name, name("TEST"));
}

#[test]
fn default_is_tiny() {
    let (back, n) = round_trip(&file(Patch::default(), &[]));
    assert!(n < 16, "{n} bytes");
    assert_eq!(back.patch, Patch::default());
}

#[test]
fn version_two_writes_and_version_one_remains_readable() {
    let f = file(Patch::default(), &[chip(2, &[(7, 1.0), (67, 0.0123), (87, 1.0)])]);
    let mut bytes = [0; 4096];
    let n = encode(&f, &mut bytes).unwrap();
    assert_eq!(&bytes[..4], b"SVP\x02");
    assert_eq!(decode(&bytes[..n]).unwrap(), f);
    // Legacy chunk layout is unchanged; these are valid V1 field/value records.
    bytes[3] = 1;
    assert_eq!(decode(&bytes[..n]).unwrap(), f);
    for version in [0, 3, 255] {
        bytes[3] = version;
        assert!(decode(&bytes[..n]).is_err());
    }
}

#[test]
fn typical_fits_two_blocks() {
    let mut p = Patch::default();
    for (id, v) in [(1u16, 1), (5, 2), (6, 9), (9, 7), (10, 6), (16, 40), (18, 40), (32 + 1, 1), (32 + 9, 7), (96, 36), (97, 9), (105, 60), (106, 4), (107, 40), (108, 30), (109, 40), (128 + 1, 30), (128 + 2, 127)] {
        param::set(&mut p, ParamId(id), v);
    }
    p.env[0].dest = Some(ParamId(96));
    p.lfo[0].dest = Some(ParamId(16));
    p.lfo[1].dest = Some(ParamId(288));
    for r in 0..16 {
        p.tables[0].rows[r] = Row { note: Note::Up(r as u8 % 12), wave: WaveCell::Bits(0x40), pulse: Some(r as u16 * 200), ..Row::EMPTY };
    }
    p.tables[0].rows[16] = Row { command: Command::Jump(0), ..Row::EMPTY };
    let (_, n) = round_trip(&file(p, &[chip(0, &[(1, 330e-12), (2, 0.3), (3, 0.5)])]));
    assert!(n <= 2 * 252, "{n} bytes");
}

#[test]
fn unknown_chunk_is_skipped() {
    let mut buf = [0u8; 4096];
    let n = encode(&file(Patch { speed: 150, ..Patch::default() }, &[]), &mut buf).unwrap();
    // Insert an unknown chunk (tag 200, 3 bytes) before the END chunk (the last 2 bytes).
    let mut v = buf[..n - 2].to_vec();
    v.extend_from_slice(&[200, 3, 1, 2, 3]);
    v.extend_from_slice(&buf[n - 2..n]);
    assert_eq!(decode(&v).unwrap().patch.speed, 150);
}

#[test]
fn missing_chunk_is_default() {
    // Just the header, a name and the end.
    let v = [b'S', b'V', b'P', 1, 1, 1, b'X', 0, 0];
    let f = decode(&v).unwrap();
    assert_eq!(f.patch, Patch::default());
    assert_eq!(f.chip_count, 0);
    assert_eq!(&f.name[..1], b"X");
}

#[test]
fn truncated_is_an_error() {
    let mut p = Patch::default();
    p.env[1].dest = Some(ParamId(5));
    p.tables[2].rows[3] = row(3);
    let f = file(p, &[chip(0, &[(1, 1.0)])]);
    let mut buf = [0u8; 4096];
    let n = encode(&f, &mut buf).unwrap();
    for len in 0..n {
        assert!(decode(&buf[..len]).is_err(), "prefix of {len} bytes");
    }
    assert!(decode(&buf[..n]).is_ok());
    // Garbage never panics.
    for seed in 0..200u32 {
        let junk: Vec<u8> = (0..64).map(|i| (seed.wrapping_mul(2_654_435_761).wrapping_add(i * 97) >> 7) as u8).collect();
        let _ = decode(&junk);
    }
}

// ---- The Mod Matrix ----

use sidv_fw::os::modulation::{MATRIX_SLOTS, MatrixSlot, ModSource};

fn full_matrix() -> Patch {
    let mut p = Patch::default();
    for k in 0..MATRIX_SLOTS {
        let s = ModSource::ALL[k % ModSource::ALL.len()];
        p.matrix[k] = MatrixSlot {
            on: k % 5 != 0,
            source: Some(s),
            via: (k % 3 == 0).then_some(ModSource::ALL[(k + 7) % ModSource::ALL.len()]),
            amount: (k as i32 * 4 - 127) as i8,
            bias: (k as i32 * 2 - 64) as i8,
            dest: (k % 7 != 0).then(|| param::all().nth(k * 3).unwrap().id),
        };
    }
    p
}

#[test]
fn matrix_round_trip() {
    let p = full_matrix();
    let (back, _) = round_trip(&file(p, &[]));
    assert_eq!(back.patch.matrix, p.matrix);
}

#[test]
fn empty_matrix_no_chunk() {
    let mut buf = [0u8; 4096];
    let n = encode(&file(Patch::default(), &[]), &mut buf).unwrap();
    assert!(!buf[..n].contains(&6), "no MATRIX tag in {:?}", &buf[..n]);
}

/// A file holding just a MATRIX chunk with the given body.
fn matrix_file(body: &[u8]) -> Vec<u8> {
    let mut v = vec![b'S', b'V', b'P', 1, 6, body.len() as u8];
    v.extend_from_slice(body);
    v.extend_from_slice(&[0, 0]);
    v
}

#[test]
fn unknown_matrix_bits_skipped() {
    // One slot: index 2, record length 6: mask (source | dest | bit 7), source 9
    // (Velocity), dest 96, then 3 bytes of a field this build does not know.
    let body = [1, 2, 6, 0b1000_1010, 9, 96, 7, 7, 7];
    let f = decode(&matrix_file(&body)).unwrap();
    assert_eq!(f.patch.matrix[2], MatrixSlot { source: Some(ModSource::Velocity), dest: Some(ParamId(96)), ..MatrixSlot::EMPTY });
}

#[test]
fn unknown_source_code_dropped() {
    let body = [1, 0, 3, 0b0000_1010, 99, 96];
    let f = decode(&matrix_file(&body)).unwrap();
    assert_eq!(f.patch.matrix[0].source, None);
    assert_eq!(f.patch.matrix[0].dest, Some(ParamId(96)));
}

#[test]
fn pre_matrix_file_loads() {
    let v = [b'S', b'V', b'P', 1, 1, 1, b'X', 0, 0];
    let f = decode(&v).unwrap();
    assert!(f.patch.matrix.iter().all(|m| !m.in_use()));
}
