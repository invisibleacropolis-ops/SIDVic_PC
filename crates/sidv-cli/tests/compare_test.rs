use sidv_cli::compare::compare;
use sidv_cli::wav::WavSpec;

fn spec(rate: u32) -> WavSpec {
    WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }
}

#[test]
fn identical() {
    let a = (spec(48_000), vec![1i16, 2, 3, -4]);
    let d = compare(&a, &a.clone()).unwrap();
    assert!(d.identical);
    assert_eq!(d.max_abs, 0);
    assert_eq!(d.rms, 0.0);
    assert_eq!(d.first_diff_sample, None);
}

#[test]
fn one_sample_differs() {
    let a: Vec<i16> = (0..100).collect();
    let mut b = a.clone();
    b[10] += 7;
    let d = compare(&(spec(48_000), a), &(spec(48_000), b)).unwrap();
    assert!(!d.identical);
    assert_eq!(d.max_abs, 7);
    assert_eq!(d.first_diff_sample, Some(10));
    assert!((d.rms - (49.0f64 / 100.0).sqrt()).abs() < 1e-12);
}

#[test]
fn length_mismatch_is_error() {
    assert!(compare(&(spec(48_000), vec![0; 10]), &(spec(48_000), vec![0; 11])).is_err());
}

#[test]
fn rate_mismatch_is_error() {
    assert!(compare(&(spec(44_100), vec![0; 10]), &(spec(48_000), vec![0; 10])).is_err());
}

#[test]
fn channel_mismatch_is_error() {
    let mut stereo = spec(48_000);
    stereo.channels = 2;
    assert!(compare(&(stereo, vec![0; 10]), &(spec(48_000), vec![0; 10])).is_err());
}

#[test]
fn extreme_difference_does_not_overflow() {
    let d = compare(&(spec(48_000), vec![i16::MIN]), &(spec(48_000), vec![i16::MAX])).unwrap();
    assert_eq!(d.max_abs, 65535);
}
