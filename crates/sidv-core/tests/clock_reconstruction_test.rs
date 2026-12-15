//! Actual clock-modulated SID voltages versus independent physical-time integrals.
//! Reference does not use production timestamps, aperture, FIR rows or inverse.
use sidv_core::{ChipConfig, ChipModel, Sid};
const BASE: f64 = 1_000_000.0;

#[derive(Clone, Copy, Debug)]
enum Profile {
    Constant(f64),
    Steps,
    Sweep,
    Chirp,
    Fm,
}
impl Profile {
    fn ratio(self, seconds: f64) -> f64 {
        match self {
            Self::Constant(v) => v,
            Self::Steps => {
                if seconds < 0.002 {
                    0.5
                } else if seconds < 0.004 {
                    8.0
                } else if seconds < 0.006 {
                    1.0 / 128.0
                } else {
                    1.0
                }
            }
            Self::Sweep => (1.0 / 128.0) * 1024.0f64.powf((seconds / 0.008).min(1.0)),
            Self::Chirp => {
                1.0 + 0.3
                    * (std::f64::consts::TAU * (100.0 * seconds + 120_000.0 * seconds * seconds))
                        .sin()
            }
            Self::Fm => 1.0 + 0.25 * (std::f64::consts::TAU * 700.0 * seconds).sin(),
        }
    }
}

#[derive(Clone, Copy)]
struct Point {
    time: f64,
    volts: f64,
}

fn capture(model: ChipModel, rate: u32, profile: Profile, duration: f64) -> (Vec<Point>, Vec<f64>) {
    let mut cfg = ChipConfig::new(model);
    cfg.clock_freq = BASE as u32;
    cfg.sample_freq = rate;
    let mut direct = Sid::from_chip_config(&cfg);
    for (r, v) in [
        (0, 0x89),
        (1, 0x41),
        (4, 0x21),
        (5, 0),
        (6, 0xf0),
        (22, 90),
        (23, 0x81),
        (24, 0x1f),
    ] {
        direct.write(r, v);
    }
    // Actual physical startup, before either observed output epoch begins.
    direct.clock_delta(4000);
    let mut reference = direct.clone();
    let mut trace = vec![Point {
        time: 0.0,
        volts: reference.output_volts(),
    }];
    let mut out = Vec::new();
    let mut seconds = 0.0;
    while seconds < duration {
        let ratio = profile.ratio(seconds);
        direct.set_live_clock(ratio);
        reference.set_live_clock(ratio);
        let dt = 1.0 / (BASE * ratio);
        reference.clock_with_capture(|part, parts, volts| {
            trace.push(Point {
                time: (seconds + dt * f64::from(part) / f64::from(parts)) * BASE,
                volts,
            });
        });
        // 384 kHz output yields up to 50 frames per 1 MHz / 128 cycle.
        let mut block = [0.0f64; 64];
        let (n, rest) = direct.sample(1, &mut block, 1);
        assert_eq!(rest, 0);
        out.extend_from_slice(&block[..n]);
        seconds += dt;
    }
    assert_eq!(direct.read_digital_state(), reference.read_digital_state());
    let actual = direct.probe();
    let mut expected = reference.probe();
    expected.output_diagnostics = actual.output_diagnostics;
    assert_eq!(actual, expected);
    let grid = (seconds * BASE + 1e-6).floor() as u64;
    assert_eq!(out.len() as u64, grid * u64::from(rate) / BASE as u64);
    (trace, out)
}

// Independent analytic Kaiser window/continuous sinc and Gaussian quadrature.
fn bessel(x: f64) -> f64 {
    let mut term = 1.0;
    let mut sum = 1.0;
    for n in 1..100 {
        term *= x * x / (4.0 * f64::from(n * n));
        sum += term;
        if term < sum * 1e-14 {
            break;
        }
    }
    sum
}
struct Reference {
    radius: f64,
    delay: f64,
    cutoff: f64,
    gain: f64,
}
impl Reference {
    fn new(rate: u32) -> Self {
        let delay = 64.0 * BASE / f64::from(rate);
        let mut r = Self {
            radius: delay - 7.0,
            delay,
            cutoff: (20_000.0f64.min(f64::from(rate) * 0.45) + f64::from(rate) * 0.5) * 0.5,
            gain: 0.0,
        };
        for bin in -(r.radius.ceil() as i64)..r.radius.ceil() as i64 {
            let a = (bin as f64).max(-r.radius);
            let b = (bin as f64 + 1.0).min(r.radius);
            if b > a {
                r.gain += gaussian(a, b, |x| r.kernel(x));
            }
        }
        r
    }
    fn kernel(&self, distance: f64) -> f64 {
        let angle = std::f64::consts::TAU * self.cutoff * distance / BASE;
        let sinc = if angle.abs() < 1e-12 {
            1.0
        } else {
            angle.sin() / angle
        };
        sinc * bessel(9.62026 * (1.0 - (distance / self.radius).powi(2)).max(0.0).sqrt())
    }
    fn sample(&self, trace: &[Point], rate: u32, frame: usize) -> f64 {
        let center = frame as f64 * BASE / f64::from(rate) - self.delay;
        let lo = (center - self.radius).max(0.0);
        let hi = center + self.radius;
        if hi <= 0.0 {
            return 0.0;
        }
        let start = trace.partition_point(|p| p.time <= lo).saturating_sub(1);
        let mut sum = 0.0;
        for pair in trace[start..].windows(2) {
            if pair[0].time >= hi {
                break;
            }
            let a = pair[0].time.max(lo);
            let b = pair[1].time.min(hi);
            if b <= a {
                continue;
            }
            sum += gaussian(a, b, |t| {
                let voltage = pair[0].volts
                    + (pair[1].volts - pair[0].volts) * (t - pair[0].time)
                        / (pair[1].time - pair[0].time);
                voltage * self.kernel(center - t)
            });
        }
        sum / self.gain
    }
}
fn gaussian(a: f64, b: f64, mut f: impl FnMut(f64) -> f64) -> f64 {
    let mut value = 0.0;
    for (x, w) in [
        (-0.7745966692414834, 5.0 / 9.0),
        (0.0, 8.0 / 9.0),
        (0.7745966692414834, 5.0 / 9.0),
    ] {
        value += w * f((a + b) * 0.5 + (b - a) * 0.5 * x);
    }
    value * (b - a) * 0.5
}

#[test]
fn actual_extreme_clocks_steps_sweeps_and_chirps_match_independent_time_integrals() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for rate in [8_000, 44_100, 48_000, 96_000, 192_000, 384_000] {
            let reference = Reference::new(rate);
            for profile in [
                Profile::Constant(1.0 / 128.0),
                Profile::Constant(0.5),
                Profile::Constant(1.0),
                Profile::Constant(8.0),
                Profile::Steps,
                Profile::Sweep,
                Profile::Chirp,
            ] {
                let (trace, out) = capture(model, rate, profile, 0.008);
                let error = out
                    .iter()
                    .enumerate()
                    .step_by(29)
                    .map(|(i, v)| (v - reference.sample(&trace, rate, i + 1)).abs())
                    .fold(0.0f64, f64::max);
                println!(
                    "{model:?}/{rate}/{profile:?}: {} frames, peak independent error {error:.12e} V",
                    out.len()
                );
                assert!(error <= 5e-6, "{model:?}/{rate}/{profile:?}: {error} V");
            }
        }
    }
}

fn coefficient(values: &[f64], rate: u32, hz: f64) -> (f64, f64) {
    let first = 128;
    let values = &values[first..];
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let (mut re, mut im, mut weight) = (0.0, 0.0, 0.0);
    for (i, &v) in values.iter().enumerate() {
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (values.len() - 1) as f64).cos();
        let a = std::f64::consts::TAU * hz * (i + first + 1) as f64 / f64::from(rate);
        re += (v - mean) * w * a.cos();
        im += (v - mean) * w * a.sin();
        weight += w;
    }
    (2.0 * re / weight, 2.0 * im / weight)
}

#[test]
fn actual_audio_rate_clock_fm_preserves_reference_carrier_and_sidebands() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for rate in [8_000, 44_100, 48_000, 96_000, 192_000, 384_000] {
            // At 8 kHz, the 128-frame startup exclusion is 16 ms; retain a
            // sufficiently long physical observation window for spectral fits.
            let duration = if rate == 8_000 { 0.050 } else { 0.020 };
            let (trace, out) = capture(model, rate, Profile::Fm, duration);
            let reference = Reference::new(rate);
            let expected: Vec<_> = (1..=out.len())
                .map(|n| reference.sample(&trace, rate, n))
                .collect();
            let worst = out
                .iter()
                .zip(&expected)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f64, f64::max);
            println!("FM {model:?}/{rate}: peak independent error {worst:.12e} V");
            assert!(worst <= 5e-6);
            let carrier = 16_777.0 * BASE / 16_777_216.0;
            let mut qualified = 0;
            for hz in [
                carrier - 700.0,
                carrier,
                carrier + 700.0,
                carrier + 1400.0,
                carrier + 2100.0,
            ] {
                let a = coefficient(&out, rate, hz);
                let b = coefficient(&expected, rate, hz);
                let amplitude = b.0.hypot(b.1);
                if amplitude < 1e-4 {
                    println!("{hz:.3} Hz below 100 uV qualification: {amplitude:.12e} V");
                    continue;
                }
                let db = 20.0 * (a.0.hypot(a.1) / amplitude).log10();
                let phase = (a.1.atan2(a.0) - b.1.atan2(b.0) + std::f64::consts::PI)
                    .rem_euclid(std::f64::consts::TAU)
                    - std::f64::consts::PI;
                println!(
                    "FM {model:?}/{rate}/{hz:.3} Hz: {amplitude:.9} V, error {db:.9} dB, {phase:.9} rad"
                );
                assert!(db.abs() <= 0.05 && phase.abs() <= 0.01);
                qualified += 1;
            }
            assert!(
                qualified >= 3,
                "carrier and at least two sidebands must be measurable"
            );
            let peak = (0..=40)
                .map(|i| carrier - 10.0 + f64::from(i) * 0.5)
                .max_by(|&a, &b| {
                    let a = coefficient(&out, rate, a);
                    let b = coefficient(&out, rate, b);
                    a.0.hypot(a.1).total_cmp(&b.0.hypot(b.1))
                })
                .unwrap();
            println!("FM carrier {model:?}/{rate}: {peak:.6} Hz, physical mean {carrier:.6} Hz");
            assert!((peak / carrier - 1.0).abs() <= 0.005);
        }
    }
}
