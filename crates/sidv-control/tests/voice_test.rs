use sidv_control::voice::{Allocator, note_freq_reg, note_name};

#[test]
fn a4_is_440_hz() {
    // 440 * 2^24 / 985248 = 7492.6
    assert_eq!(note_freq_reg(69, 985_248), 7493);
    // NTSC: 440 * 2^24 / 1022727 = 7218.0
    assert_eq!(note_freq_reg(69, 1_022_727), 7218);
    // Out-of-range notes clamp to the 16-bit register.
    assert_eq!(note_freq_reg(127, 985_248), 0xffff);
    assert_eq!(note_name(60), "C4");
    assert_eq!(note_name(70), "A#4");
}

#[test]
fn allocates_free_voices_round_robin() {
    let mut a = Allocator::new(2, 3); // 2 chips x 3 voices = 6 voices
    let v: Vec<_> = (60..64).map(|n| a.note_on(n)).collect();
    assert_eq!(v, [(0, 0), (0, 1), (0, 2), (1, 0)]);
    assert_eq!(a.note_off(61), Some((0, 1)));
    // A freed voice is reused before untouched ones only after the round robin passes it.
    assert_eq!(a.note_on(70), (1, 1));
    assert_eq!(a.note_on(71), (1, 2));
    assert_eq!(a.note_on(72), (0, 1), "the released voice");
}

#[test]
fn steals_the_oldest_note_when_full() {
    let mut a = Allocator::new(1, 3);
    a.note_on(60);
    a.note_on(62);
    a.note_on(64);
    assert_eq!(a.note_on(65), (0, 0), "oldest (60) stolen");
    assert_eq!(a.note_off(60), None, "60 no longer sounds");
    assert_eq!(a.note_off(65), Some((0, 0)));
}

#[test]
fn same_note_retriggers_its_voice() {
    let mut a = Allocator::new(1, 3);
    assert_eq!(a.note_on(60), (0, 0));
    assert_eq!(a.note_on(60), (0, 0));
    assert_eq!(a.held(), 1);
}

#[test]
fn release_all() {
    let mut a = Allocator::new(1, 3);
    a.note_on(60);
    a.note_on(61);
    let mut freed = a.release_all();
    freed.sort();
    assert_eq!(freed, [(0, 0), (0, 1)]);
    assert_eq!(a.held(), 0);
}
