//! Real SID continuation evidence for the incomplete digital-state contract.
use sidv_core::{ChipConfig, ChipModel, Sid};

fn take_audio(sid: &mut Sid, frames: usize) -> Vec<f64> {
    let mut audio = vec![0.0; frames];
    let (written, _) = sid.sample(250_000, &mut audio, 1);
    assert_eq!(written, frames, "real SID produced the requested host frames");
    audio
}

#[test]
fn a_live_clone_continues_exactly_but_the_digital_state_does_not_restore_the_filter() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = ChipConfig::new(model);
        let mut original = Sid::from_chip_config(&cfg);
        for (reg, value) in [
            (0x18, 0x1f), (0x15, 0x07), (0x16, 0x80), (0x17, 0xf7),
            (0x00, 0x42), (0x01, 0x10), (0x04, 0x21), (0x05, 0x04), (0x06, 0xe8),
        ] {
            original.write(reg, value);
        }
        take_audio(&mut original, 1000);
        let mut live_clone = original.clone();
        let digital = original.read_digital_state();
        let mut partial = Sid::from_chip_config(&cfg);
        partial.write_digital_state(&digital);

        // The same future control operations reach each running chip.
        for sid in [&mut original, &mut live_clone, &mut partial] {
            sid.set_live_clock(1.5);
            sid.write(0x16, 0xa0);
        }
        let expected = take_audio(&mut original, 1000);
        assert_eq!(take_audio(&mut live_clone, 1000), expected, "{model:?}: full in-memory live state");
        assert_ne!(take_audio(&mut partial, 1000), expected, "{model:?}: digital-only state excludes analog/reconstruction history");
    }
}
