//! Real SID/board voltage acquisition through the actual reconstruction kernel.
//! Reference convolution computes continuous-phase coefficients independently.
use sidv_core::external_filter::ExternalFilter;
use sidv_core::sampler::fixed::{
    CubicVoltageAcquisition, FixedReconstruction, ReconstructionError, ReconstructionKernel,
};
use sidv_core::{Board, ChipConfig, ChipModel, SamplingMethod, Sid};

fn source(model: ChipModel) -> Vec<f64> {
    let mut cfg = ChipConfig::new(model);
    cfg.clock_freq = 1_000_000;
    cfg.sampling_method = SamplingMethod::None;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [
        (0, 0x34),
        (1, 0x12),
        (4, 0x21),
        (5, 0),
        (6, 0xf0),
        (23, 0x81),
        (24, 31),
        (22, 90),
    ] {
        sid.write(r, v);
    }
    let mut raw = vec![0.0];
    for _ in 0..12_000 {
        sid.clock();
        raw.push(sid.output_volts());
    }
    raw
}

fn stream(raw: &[f64], rate: u32, partition: usize) -> Vec<f64> {
    let mut r = FixedReconstruction::new(ReconstructionKernel::prepare(1_000_000, rate).unwrap());
    let mut out = Vec::new();
    for block in raw[1..].chunks(partition) {
        for &v in block {
            if let Err(error) = r.push_voltage(v) {
                assert_eq!(error, ReconstructionError::OutputBackpressure);
                while let Some(v) = r.pop_voltage() {
                    out.push(v);
                }
                r.push_voltage(v).unwrap();
            }
        }
        while let Some(v) = r.pop_voltage() {
            out.push(v);
        }
    }
    assert_eq!(r.input_ticks(), 12_000);
    assert_eq!(
        out.len(),
        (12_000u64 * u64::from(rate) / 1_000_000) as usize
    );
    out
}

// Independent series and direct mathematical window, not production FIR tables.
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
fn expected(raw: &[f64], rate: u32, n: usize) -> f64 {
    let time = n as f64 * 1_000_000.0 / f64::from(rate);
    let newest = time.floor() as usize;
    let radius = 64.0 * 1_000_000.0 / f64::from(rate);
    let center = time - radius;
    let cutoff = (20_000.0f64.min(f64::from(rate) * 0.45) + f64::from(rate) * 0.5) * 0.5;
    let beta = 9.62026;
    let mut value = 0.0;
    let mut gain = 0.0;
    for lag in 0..=(2.0 * radius).ceil() as usize + 1 {
        let sample_tick = newest as i64 - lag as i64;
        let distance = center - sample_tick as f64;
        if distance.abs() > radius {
            continue;
        }
        let angle = 2.0 * core::f64::consts::PI * cutoff * distance / 1_000_000.0;
        let sinc = if angle.abs() < 1e-12 {
            1.0
        } else {
            angle.sin() / angle
        };
        let w = sinc * bessel(beta * (1.0 - (distance / radius).powi(2)).sqrt());
        gain += w;
        if sample_tick >= 0 {
            value += w * raw[sample_tick as usize];
        }
    }
    value / gain
}

#[test]
fn actual_sid_voltages_match_independent_continuous_phase_convolution() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let raw = source(model);
        for rate in [8_000, 44_100, 48_000, 96_000, 192_000, 384_000] {
            let actual = stream(&raw, rate, 1);
            let worst = actual
                .iter()
                .enumerate()
                .map(|(i, v)| (v - expected(&raw, rate, i + 1)).abs())
                .fold(0.0, f64::max);
            println!("{model:?}/{rate}: max raw convolution error {worst:.12e} V");
            assert!(worst <= 5e-6, "{model:?}/{rate}: {worst} V");
            for partition in [64, 127, 512, 1000] {
                assert_eq!(stream(&raw, rate, partition), actual);
            }
        }
    }
}

#[test]
fn unread_output_has_real_backpressure_and_rejected_inputs_preserve_time() {
    let raw = source(ChipModel::Mos6581);
    let kernel = ReconstructionKernel::prepare(1_000_000, 48_000).unwrap();
    let mut buffered = FixedReconstruction::new(kernel.clone());
    let mut reference = FixedReconstruction::new(kernel);
    let mut expected = Vec::new();
    for &v in &raw[1..] {
        reference.push_voltage(v).unwrap();
        while let Some(v) = reference.pop_voltage() {
            expected.push(v);
        }
    }
    let mut actual = Vec::new();
    let mut backpressure = false;
    for &v in &raw[1..] {
        match buffered.push_voltage(v) {
            Ok(()) => {}
            Err(ReconstructionError::OutputBackpressure) => {
                backpressure = true;
                while let Some(v) = buffered.pop_voltage() {
                    actual.push(v);
                }
                buffered.push_voltage(v).unwrap();
            }
            other => panic!("unexpected actual operation: {other:?}"),
        }
    }
    while let Some(v) = buffered.pop_voltage() {
        actual.push(v);
    }
    assert!(backpressure);
    assert_eq!(actual, expected);
    let tick = buffered.input_ticks();
    assert_eq!(
        buffered.push_voltage(f64::NAN),
        Err(ReconstructionError::InvalidVoltage)
    );
    assert_eq!(buffered.input_ticks(), tick);
}

#[test]
fn prepared_handover_preserves_actual_voltage_history_and_due_frame_timing() {
    let raw = source(ChipModel::Mos8580);
    let kernel = ReconstructionKernel::prepare(1_000_000, 48_000).unwrap();
    let mut running = FixedReconstruction::new(kernel.clone());
    let mut prepared = FixedReconstruction::new(kernel);
    let mut different_acquisition = FixedReconstruction::new(
        ReconstructionKernel::prepare_acquired(1_000_000, 48_000).unwrap(),
    );
    assert!(!different_acquisition.inherit_history_from(&mut running));
    let mut out = Vec::new();
    for &v in &raw[1..=3000] {
        running.push_voltage(v).unwrap();
        if running.input_ticks() < 2950 {
            while let Some(v) = running.pop_voltage() {
                out.push(v);
            }
        }
    }
    let before = sidv_core::resource_activity();
    assert!(prepared.inherit_history_from(&mut running));
    assert_eq!(sidv_core::resource_activity(), before);
    assert_eq!(running.input_ticks(), 0);
    assert_eq!(prepared.input_ticks(), 3000);
    while let Some(v) = prepared.pop_voltage() {
        out.push(v);
    }
    for &v in &raw[3001..] {
        prepared.push_voltage(v).unwrap();
        while let Some(v) = prepared.pop_voltage() {
            out.push(v);
        }
    }
    assert_eq!(out, stream(&raw, 48_000, 1));
}

fn coefficient(x: &[f64], rate: f64, hz: f64, first_index: usize) -> (f64, f64) {
    let mut sine = 0.0;
    let mut cosine = 0.0;
    for (i, &v) in x.iter().enumerate() {
        let a = 2.0 * core::f64::consts::PI * hz * (i + first_index) as f64 / rate;
        sine += v * a.sin();
        cosine += v * a.cos();
    }
    (2.0 * sine / x.len() as f64, 2.0 * cosine / x.len() as f64)
}

#[test]
fn real_board_voltage_transfer_meets_the_frozen_passband_and_alias_budgets() {
    for rate in [8_000, 44_100, 48_000, 96_000, 192_000, 384_000] {
        let kernel = ReconstructionKernel::prepare(1_000_000, rate).unwrap();
        let pass = 20_000.0f64.min(f64::from(rate) * 0.45);
        for hz in [1000.0, pass * 0.5, pass, 300_000.0, 400_000.0, 480_000.0] {
            let mut board = ExternalFilter::with_params(
                ChipModel::Mos6581,
                Board {
                    c_lp: 0.0,
                    ..Board::STOCK
                },
                1_000_000.0,
            );
            board.set_operating_point(6.0, 1e-6);
            let mut reconstruction = FixedReconstruction::new(kernel.clone());
            let mut source = Vec::new();
            let mut output = Vec::new();
            for tick in 1..=100_000 {
                // A real electrical input drives the actual board stage. No SID,
                // callback or physical circuit is replaced by a mock object.
                let voltage =
                    (2.0 * core::f64::consts::PI * hz * f64::from(tick) / 1_000_000.0).sin();
                board.clock((voltage / 1e-6) as i32);
                let v = board.output_volts();
                source.push(v);
                reconstruction.push_voltage(v).unwrap();
                while let Some(v) = reconstruction.pop_voltage() {
                    output.push(v);
                }
            }
            let src = coefficient(&source[20_000..], 1_000_000.0, hz, 20_001);
            let first = rate as usize / 50;
            let alias = (hz - (hz / f64::from(rate)).round() * f64::from(rate)).abs();
            let dst = coefficient(&output[first..], f64::from(rate), alias, first + 1);
            let gain = dst.0.hypot(dst.1) / src.0.hypot(src.1);
            let db = 20.0 * gain.log10();
            if hz <= pass {
                let phase = dst.1.atan2(dst.0) - src.1.atan2(src.0)
                    + 2.0 * core::f64::consts::PI * hz * kernel.delay_seconds();
                let wrapped = (phase + core::f64::consts::PI)
                    .rem_euclid(2.0 * core::f64::consts::PI)
                    - core::f64::consts::PI;
                println!("{rate}/{hz}: gain {db:.6} dB phase {wrapped:.8} rad");
                assert!(db.abs() <= 0.05 && wrapped.abs() <= 0.01);
            } else {
                println!("{rate}/{hz}: alias {alias} Hz {db:.3} dB");
                assert!(db <= -80.0, "{rate}/{hz}: alias {db} dB");
            }
        }
    }
}

fn acquired(raw: &[f64], rate: u32, subdivisions: u64) -> Vec<f64> {
    let mut acquisition = CubicVoltageAcquisition::default();
    let mut r =
        FixedReconstruction::new(ReconstructionKernel::prepare_acquired(1_000_000, rate).unwrap());
    let mut out = Vec::new();
    for pair in raw.windows(2) {
        for piece in 1..=subdivisions {
            let end = piece * CubicVoltageAcquisition::END / subdivisions;
            let fraction = end as f64 / CubicVoltageAcquisition::END as f64;
            let v = pair[0] + (pair[1] - pair[0]) * fraction;
            if let Some(v) = acquisition.push_endpoint(end, v).unwrap() {
                r.push_voltage(v).unwrap();
            }
        }
        while let Some(v) = r.pop_voltage() {
            out.push(v);
        }
    }
    out
}

// Integrate the actual acquired polyline against the continuous sinc window.
// Three-point Gaussian quadrature is independent of production moment formulas,
// cubic projection, phase tables and inverse-filter approximation.
fn expected_polyline(raw: &[f64], rate: u32, n: usize) -> f64 {
    let time = n as f64 * 1_000_000.0 / f64::from(rate);
    let delay = 64.0 * 1_000_000.0 / f64::from(rate);
    let center = time - delay;
    let radius = delay - 7.0;
    let lo = center - radius;
    let hi = center + radius;
    let cutoff = (20_000.0f64.min(f64::from(rate) * 0.45) + f64::from(rate) * 0.5) * 0.5;
    let mut value = 0.0;
    let mut gain = 0.0;
    for bin in lo.floor() as i64..hi.ceil() as i64 {
        let a = (bin as f64).max(lo);
        let b = (bin as f64 + 1.0).min(hi);
        for (node, weight) in [
            (-0.7745966692414834, 5.0 / 9.0),
            (0.0, 8.0 / 9.0),
            (0.7745966692414834, 5.0 / 9.0),
        ] {
            let t = (a + b) * 0.5 + (b - a) * 0.5 * node;
            let distance = center - t;
            let angle = 2.0 * core::f64::consts::PI * cutoff * distance / 1_000_000.0;
            let sinc = if angle.abs() < 1e-12 {
                1.0
            } else {
                angle.sin() / angle
            };
            let w = sinc
                * bessel(9.62026 * (1.0 - (distance / radius).powi(2)).max(0.0).sqrt())
                * weight
                * (b - a)
                * 0.5;
            gain += w;
            if bin >= 0 {
                let i = bin as usize;
                value += w * (raw[i] + (raw[i + 1] - raw[i]) * (t - bin as f64));
            }
        }
    }
    value / gain
}

#[test]
fn integrated_actual_sid_history_matches_independent_time_integrals() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let raw = source(model);
        for rate in [8_000, 44_100, 48_000, 96_000, 192_000, 384_000] {
            let out = acquired(&raw, rate, 1);
            let mut worst = 0.0f64;
            for (i, v) in out.iter().enumerate().step_by(17) {
                worst = worst.max((v - expected_polyline(&raw, rate, i + 1)).abs());
            }
            println!("{model:?}/{rate}: integrated history error {worst:.12e} V");
            assert!(worst <= 5e-6, "{model:?}/{rate}: {worst} V");
            let finer = acquired(&raw, rate, 7);
            let difference = out
                .iter()
                .zip(finer)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f64::max);
            assert!(
                difference < 1e-13,
                "segment moment subdivision changed by {difference} V"
            );
        }
    }
}

#[test]
fn subinterval_acquisition_rejects_ultrasonic_source_grid_images() {
    for rate in [8_000, 44_100, 48_000, 96_000, 192_000, 384_000] {
        let kernel = ReconstructionKernel::prepare_acquired(1_000_000, rate).unwrap();
        let pass = 20_000.0f64.min(f64::from(rate) * 0.45);
        for hz in [1000.0, pass, 990_000.0, 1_010_000.0, 2_015_000.0] {
            let mut board = ExternalFilter::with_params(
                ChipModel::Mos6581,
                Board {
                    c_lp: 0.0,
                    ..Board::STOCK
                },
                8_000_000.0,
            );
            board.set_operating_point(6.0, 1e-6);
            let mut acquisition = CubicVoltageAcquisition::default();
            let mut reconstruction = FixedReconstruction::new(kernel.clone());
            let mut source = Vec::new();
            let mut output = Vec::new();
            for tick in 0..50_000 {
                for piece in 1..=8 {
                    let raw_tick = tick * 8 + piece;
                    let voltage = (2.0 * core::f64::consts::PI * hz * f64::from(raw_tick)
                        / 8_000_000.0)
                        .sin();
                    board.clock((voltage / 1e-6) as i32);
                    let v = board.output_volts();
                    source.push(v);
                    if let Some(v) = acquisition
                        .push_endpoint(piece as u64 * CubicVoltageAcquisition::END / 8, v)
                        .unwrap()
                    {
                        reconstruction.push_voltage(v).unwrap();
                    }
                }
                while let Some(v) = reconstruction.pop_voltage() {
                    output.push(v);
                }
            }
            let src = coefficient(&source[80_000..], 8_000_000.0, hz, 80_001);
            let first = rate as usize / 100;
            let alias = (hz - (hz / f64::from(rate)).round() * f64::from(rate)).abs();
            // Grid folding happens before host conversion: reconstruct the
            // frequency after folding to the one-MHz acquisition grid as well.
            let grid_alias = (hz - (hz / 1_000_000.0).round() * 1_000_000.0).abs();
            let alias = if hz > 500_000.0 {
                (grid_alias - (grid_alias / f64::from(rate)).round() * f64::from(rate)).abs()
            } else {
                alias
            };
            let dst = coefficient(&output[first..], f64::from(rate), alias, first + 1);
            let db = 20.0 * (dst.0.hypot(dst.1) / src.0.hypot(src.1)).log10();
            if hz <= pass {
                let phase = dst.1.atan2(dst.0) - src.1.atan2(src.0)
                    + 2.0 * core::f64::consts::PI * hz * kernel.delay_seconds();
                let phase = (phase + core::f64::consts::PI).rem_euclid(2.0 * core::f64::consts::PI)
                    - core::f64::consts::PI;
                println!("acquired {rate}/{hz}: {db:.7} dB, {phase:.9} rad");
                assert!(db.abs() <= 0.05 && phase.abs() <= 0.01);
            } else {
                println!("acquired {rate}/{hz}: grid image {alias} Hz {db:.3} dB");
                assert!(db <= -80.0, "{rate}/{hz}: {db} dB");
            }
        }
    }
}
