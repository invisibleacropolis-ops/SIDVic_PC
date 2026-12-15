use criterion::Criterion;
use sidv_core::sampler::fixed::{FixedReconstruction, ReconstructionKernel};
use sidv_core::{ChipConfig, ChipModel, SamplingMethod, Sid};

pub fn bench_fixed_reconstruction(c: &mut Criterion) {
    let mut cfg = ChipConfig::new(ChipModel::Mos6581);
    cfg.clock_freq = 1_000_000;
    cfg.sampling_method = SamplingMethod::None;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [(0, 52), (1, 18), (4, 0x21), (6, 0xf0), (24, 15)] {
        sid.write(r, v);
    }
    let samples: Vec<_> = (0..1024)
        .map(|_| {
            sid.clock();
            sid.output_volts()
        })
        .collect();
    let mut stream =
        FixedReconstruction::new(ReconstructionKernel::prepare(1_000_000, 48_000).unwrap());
    c.bench_function("actual_sid_fixed_voltage_reconstruction", |b| {
        b.iter(|| {
            for &v in &samples {
                stream.push_voltage(v).unwrap();
                while let Some(v) = stream.pop_voltage() {
                    std::hint::black_box(v);
                }
            }
        })
    });
}
