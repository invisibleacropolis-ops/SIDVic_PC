//! The envelope component (the filter envelope and Env 1-4).

use sidv_fw::os::env::Envelope;

/// Updates until the level reaches `target` (from the current stage).
fn updates_until(e: &mut Envelope, adsr: (u8, u8, u8, u8), mut done: impl FnMut(&Envelope) -> bool) -> usize {
    let mut n = 0;
    while !done(e) && n < 100_000 {
        e.update(adsr.0, adsr.1, adsr.2, adsr.3);
        n += 1;
    }
    n
}

#[test]
fn filter_envelope_is_unchanged() {
    // Attack 0: the peak in one update.
    let mut e = Envelope::default();
    assert!(e.idle());
    e.trigger();
    e.update(0, 40, 64, 40);
    assert_eq!(e.level(), 1.0);
    // Attack 64: 1 + 64 * 64 / 32 = 129 updates.
    let mut e = Envelope::default();
    e.trigger();
    let n = updates_until(&mut e, (64, 40, 64, 40), |e| e.level() >= 1.0);
    assert!((128..=130).contains(&n), "attack took {n}");
    // Decay to the sustain level and stay.
    let sus = 64.0 / 127.0;
    let n = updates_until(&mut e, (64, 40, 64, 40), |e| (e.level() - sus).abs() < 1e-6);
    assert!(n > 0);
    for _ in 0..100 {
        e.update(64, 40, 64, 40);
        assert!((e.level() - sus).abs() < 1e-6);
    }
    // Release to zero, then idle.
    e.release();
    updates_until(&mut e, (64, 40, 64, 40), |e| e.level() <= 0.0);
    assert!(e.idle());
}

#[test]
fn release_before_peak() {
    let mut e = Envelope::default();
    e.trigger();
    for _ in 0..50 {
        e.update(64, 40, 64, 40);
    }
    let mid = e.level();
    assert!(mid > 0.2 && mid < 1.0);
    e.release();
    e.update(64, 40, 64, 40);
    assert!(e.level() < mid, "falls from where it is");
    // A retrigger rises from the current level, not from zero.
    let now = e.level();
    e.trigger();
    e.update(64, 40, 64, 40);
    assert!(e.level() > now);
}
