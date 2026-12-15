#![cfg(feature = "ekv-filter")]

use sidv_core::{ChipModel, Sid};

fn ekv_sid_mid_note() -> Sid {
    let mut a = Sid::new(ChipModel::Mos6581);
    assert!(a.toggle_ekv_filter());
    for (r, v) in [(0x15, 0x07), (0x16, 0x80), (0x17, 0xf1), (0x18, 0x1f), (0x05, 0x09), (0x06, 0xf0), (0x00, 0xd6), (0x01, 0x1c), (0x04, 0x21)] {
        a.write(r, v);
    }
    for _ in 0..20_000 {
        a.clock();
    }
    a
}

/// A cloned SID must carry the filter registers and integrator state with it.
#[test]
fn clone_continues_identically() {
    let mut a = ekv_sid_mid_note();
    let mut b = a.clone();
    assert!(b.is_ekv_filter_enabled());
    for i in 0..(50_000 / 22) {
        a.clock_delta(22);
        b.clock_delta(22);
        assert_eq!(a.output(), b.output(), "diverged at step {i}");
    }
}

/// Review Focus 3: eight independently built 6581 EKV chips share one table set,
/// and a 6581 -> 8580 -> 6581 round trip reuses it instead of rebuilding.
#[cfg(feature = "std")]
#[test]
fn independently_built_chips_share_tables() {
    use sidv_core::ChipConfig;
    let cfg = ChipConfig::new(ChipModel::Mos6581);
    let chips: Vec<Sid> = (0..8).map(|_| Sid::from_chip_config(&cfg)).collect();
    for c in &chips[1..] {
        assert!(chips[0].shares_filter_tables_with(c));
    }
    let mut roundtrip = Sid::from_chip_config(&cfg);
    let mut c8580 = cfg;
    c8580.model = ChipModel::Mos8580;
    roundtrip.apply_config(&c8580);
    assert!(!roundtrip.shares_filter_tables_with(&chips[0]), "8580 has no EKV tables");
    roundtrip.apply_config(&cfg);
    assert!(roundtrip.shares_filter_tables_with(&chips[0]));
}
