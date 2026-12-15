//! The parameter registry: every patch parameter has an id, a range, an NRPN address,
//! and (oscillators and filter) a CC.

use sidv_fw::os::Patch;
use sidv_fw::param::{self, Group, ParamId};

fn osc(n: u16, k: u16) -> ParamId {
    ParamId(n * 32 + k)
}

fn filter(k: u16) -> ParamId {
    ParamId(96 + k)
}

const RESERVED: [u8; 31] = [0, 1, 6, 7, 10, 11, 32, 33, 38, 64, 65, 66, 67, 68, 69, 96, 97, 98, 99, 100, 101, 120, 121, 122, 123, 124, 125, 126, 127, 127, 127];

#[test]
fn cc_map_covers_every_oscillator_and_filter_control() {
    let mut used = [false; 128];
    let ids = (0..3).flat_map(|n| (0..25).map(move |k| osc(n, k))).chain((0..18).map(filter));
    for id in ids {
        let info = param::info(id).unwrap_or_else(|| panic!("{id:?} missing"));
        let cc = info.cc.unwrap_or_else(|| panic!("{} has no CC", info.name));
        assert_eq!(param::from_cc(cc), Some(id), "CC {cc}");
        assert!(!used[usize::from(cc)], "CC {cc} used twice");
        used[usize::from(cc)] = true;
        assert!(!RESERVED.contains(&cc), "{} on reserved CC {cc}", info.name);
    }
    // Exactly the oscillator and filter controls are on CC.
    assert_eq!(param::all().filter(|i| i.cc.is_some()).count(), 75 + 18);
    // The published layout.
    assert_eq!(param::info(osc(0, 0)).unwrap().cc, Some(39));
    assert_eq!(param::info(osc(0, 24)).unwrap().cc, Some(63));
    assert_eq!(param::info(osc(1, 0)).unwrap().cc, Some(70));
    assert_eq!(param::info(osc(2, 0)).unwrap().cc, Some(12));
    assert_eq!(param::info(osc(2, 20)).unwrap().cc, Some(34));
    assert_eq!(param::info(osc(2, 24)).unwrap().cc, Some(95));
    assert_eq!(param::info(filter(0)).unwrap().cc, Some(102));
    assert_eq!(param::info(filter(17)).unwrap().cc, Some(119));
}

#[test]
fn nrpn_round_trips_every_parameter() {
    let mut n = 0;
    for info in param::all() {
        assert_eq!(param::from_nrpn(info.nrpn), Some(info.id), "{}", info.name);
        n += 1;
    }
    assert!(n >= 75 + 18 + 4 * 16 + 5, "{n} parameters");
    assert_eq!(param::info(osc(1, 3)).unwrap().nrpn, (1 << 7) | 3);
    assert_eq!(param::info(filter(2)).unwrap().nrpn, (3 << 7) | 2);
    assert_eq!(param::info(ParamId(128 + 32 + 1)).unwrap().nrpn, (5 << 7) | 1);
    assert_eq!(param::info(ParamId(256)).unwrap().group, Group::Play);
}

#[test]
fn get_set_round_trip() {
    for info in param::all().filter(|i| !param::is_chip(i.id)) {
        let mut p = Patch::default();
        param::set(&mut p, info.id, info.max);
        assert_eq!(param::get(&p, info.id), info.max, "{} max", info.name);
        param::set(&mut p, info.id, info.min);
        assert_eq!(param::get(&p, info.id), info.min, "{} min", info.name);
        param::set(&mut p, info.id, info.max.saturating_add(5));
        assert_eq!(param::get(&p, info.id), info.max, "{} clamps", info.name);
        let mut c = p;
        c.clamp();
        assert_eq!(c, p, "{}: set keeps the patch in range", info.name);
    }
}

#[test]
fn scale_values() {
    let cc = |v: u32| v << 25;
    let transpose = param::info(osc(0, 9)).unwrap();
    assert_eq!((transpose.min, transpose.max), (-24, 24));
    assert_eq!(param::scale(&transpose, cc(0)), -24);
    assert_eq!(param::scale(&transpose, cc(127)), 24);
    assert_eq!(param::scale(&transpose, cc(64)), 0);
    let sync = param::info(osc(0, 2)).unwrap();
    assert_eq!(param::scale(&sync, cc(63)), 0);
    assert_eq!(param::scale(&sync, cc(64)), 1);
    let wave = param::info(osc(0, 1)).unwrap();
    assert_eq!(param::scale(&wave, cc(127)), 4);
    let cutoff = param::info(filter(0)).unwrap();
    assert_eq!(param::scale(&cutoff, 16383 << 18), 127);
    assert_eq!(param::scale(&cutoff, u32::MAX), 127);
}

/// Every CC and NRPN mapping in the parameter registry is unique and round-trips.
#[test]
fn midi_map_is_consistent() {
    let mut seen_cc = std::collections::HashSet::new();
    let mut seen_nrpn = std::collections::HashSet::new();
    for info in param::all() {
        assert!(seen_nrpn.insert(info.nrpn), "duplicate NRPN {}", info.nrpn);
        assert_eq!(param::from_nrpn(info.nrpn), Some(info.id));
        if let Some(cc) = info.cc {
            assert!(seen_cc.insert(cc), "duplicate CC {cc}");
            assert_eq!(param::from_cc(cc), Some(info.id));
        }
    }
    assert!(!seen_cc.is_empty());
}

#[test]
fn chip_and_env_groups() {
    let chip = [(-30, 40), (0, 100), (0, 100), (0, 1), (-60, 60), (0, 400), (-84, 36)];
    for (k, (min, max)) in chip.iter().enumerate() {
        let id = ParamId(288 + k as u16);
        let i = param::info(id).unwrap();
        assert_eq!(i.group, Group::Chip);
        assert_eq!((i.min, i.max), (*min, *max), "{}", i.name);
        assert_eq!(i.nrpn, (9 << 7) | k as u16);
        assert_eq!(i.cc, None);
        assert!(param::is_chip(id));
        assert_eq!(param::from_nrpn(i.nrpn), Some(id));
    }
    assert!(param::info(ParamId(288 + 7)).is_none());
    for n in 0..4u16 {
        for k in 0..6u16 {
            let id = ParamId(304 + n * 16 + k);
            let i = param::info(id).unwrap_or_else(|| panic!("env {n} k {k}"));
            assert_eq!(i.group, Group::Env(n as u8));
            assert_eq!(i.nrpn, ((10 + n) << 7) | k);
            assert_eq!(param::from_nrpn(i.nrpn), Some(id));
            assert_eq!(i.max, if k == 5 { 1 } else { 127 });
        }
        assert!(param::info(ParamId(304 + n * 16 + 6)).is_none());
    }
    let mut p = Patch::default();
    param::set(&mut p, ParamId(304 + 2 * 16 + 3), 99);
    assert_eq!(p.env[2].sustain, 99);
    param::set(&mut p, ParamId(304 + 16 + 5), 1);
    assert!(p.env[1].invert);
}

#[test]
fn lfo_amount() {
    for n in 0..4u16 {
        let id = ParamId(128 + n * 32 + 18);
        let i = param::info(id).unwrap();
        assert_eq!((i.min, i.max), (-127, 127));
        assert_eq!(i.nrpn, ((4 + n) << 7) | 18);
    }
    let mut p = Patch::default();
    param::set(&mut p, ParamId(128 + 32 + 18), -50);
    assert_eq!(p.lfo[1].amount, -50);
}

#[test]
fn chip_get_set_round_trip() {
    use sidv_fw::param::ChipKnobs;
    for i in param::all().filter(|i| param::is_chip(i.id)) {
        let mut k = ChipKnobs::default();
        param::chip_set(&mut k, i.id, i.max);
        assert_eq!(param::chip_get(&k, i.id), i.max, "{}", i.name);
        param::chip_set(&mut k, i.id, i.min);
        assert_eq!(param::chip_get(&k, i.id), i.min, "{}", i.name);
        param::chip_set(&mut k, i.id, i.max.saturating_add(9));
        assert_eq!(param::chip_get(&k, i.id), i.max, "{} clamps", i.name);
    }
    assert_eq!(param::destinations().count(), param::all().count());
}

#[test]
fn matrix_group_ids() {
    assert_eq!(param::matrix_id(3, false), ParamId(387));
    assert_eq!(param::matrix_id(3, true), ParamId(451));
    assert_eq!(param::matrix_slot(ParamId(451)), Some((3, true)));
    assert_eq!(param::matrix_slot(ParamId(96)), None);
    let a = param::info(param::matrix_id(3, false)).unwrap();
    assert_eq!((a.group, a.name, a.min, a.max, a.cc), (Group::Matrix, "Amount", -127, 127, None));
    let b = param::info(param::matrix_id(3, true)).unwrap();
    assert_eq!((b.name, b.min, b.max), ("Bias", -64, 64));
    assert_eq!(param::from_nrpn(14 << 7 | 67), Some(param::matrix_id(3, true)));
    let mut p = Patch::default();
    param::set(&mut p, param::matrix_id(3, true), 100);
    assert_eq!(p.matrix[3].bias, 64, "clamped");
    param::set(&mut p, param::matrix_id(3, false), -127);
    assert_eq!(p.matrix[3].amount, -127);
    assert_eq!(param::get(&p, param::matrix_id(3, false)), -127);
    assert!(param::is_matrix(ParamId(511)) && !param::is_matrix(ParamId(512)));
}
