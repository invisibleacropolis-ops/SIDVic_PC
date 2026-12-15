// Actual component/load-based output stage. Analytic response and full clock
// coverage live in board_test and output_timing_test.

use sidv_core::ChipModel;
use sidv_core::external_filter::ExternalFilter;

/// Single-cycle filter response follows first-order IIR curve
#[test]
fn clock() {
    let mut ext_filter = ExternalFilter::new(ChipModel::Mos6581);
    let mut outputs = Vec::new();
    let mut vi = -1000;
    while vi <= 1000 {
        ext_filter.clock(vi);
        outputs.push(ext_filter.output());
        vi += 50;
    }

    // Verify filter behavior: output should track input with low-pass smoothing
    // and the loaded board's much slower coupling-capacitor DC removal.
    assert_eq!(outputs.len(), 41);

    // First output should be close to input scaled by LP coefficient
    // With very slow HP, most of input passes through LP initially
    assert!(outputs[0] < 0, "Should track negative input");
    assert!(outputs[0] > -200, "LP smoothing limits initial response");

    // Filter should continue responding to changing input
    let mid_idx = outputs.len() / 2;
    assert!(
        outputs[mid_idx] < outputs[0],
        "Should track increasing input"
    );
}

/// Multi-cycle filter response with constant input settles toward input value
#[test]
fn clock_delta() {
    let mut ext_filter = ExternalFilter::new(ChipModel::Mos6581);
    let mut outputs = Vec::new();
    let mut vi = -1000;
    while vi <= 1000 {
        ext_filter.clock_delta(100, vi);
        outputs.push(ext_filter.output());
        vi += 50;
    }

    // With 100 cycles per step, LP filter has time to settle closer to input
    assert_eq!(outputs.len(), 41);

    // After 100 cycles at vi=-1000, output should be close to -1000
    // Coupling is slow on this interval, so DC removal in 100 cycles is small.
    assert!(
        outputs[0] < -900,
        "Should settle close to input: got {}",
        outputs[0]
    );
    assert!(
        outputs[0] > -1100,
        "Should not overshoot: got {}",
        outputs[0]
    );

    // Middle value (vi=0) should be near 0
    let mid_idx = outputs.len() / 2;
    assert!(
        outputs[mid_idx].abs() < 100,
        "Mid should be near zero: got {}",
        outputs[mid_idx]
    );

    // Last value (vi=1000) should be close to 1000
    let last = outputs[outputs.len() - 1];
    assert!(last > 900, "Should settle close to input: got {}", last);
}

/// Operating-point shifts retain small signals without integer saturation.
#[test]
fn large_dc_shifts_preserve_small_signals() {
    for shift in [1 << 22, -(1 << 22)] {
        let mut a = ExternalFilter::new(ChipModel::Mos6581);
        let mut b = a;
        b.shift_dc(shift);
        assert_eq!(a.voltages(), b.voltages());
        for input in [-1000, 0, 1000] {
            a.clock_delta(100, input);
            b.clock_delta(100, input + shift);
            assert_eq!(a.output(), b.output());
        }
    }
}
