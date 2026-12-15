#[macro_use]
extern crate criterion;

mod sampler_bench;
mod sid_bench;

criterion_group!(
    benches,
    sid_bench::bench_sid,
    sampler_bench::bench_fixed_reconstruction
);

criterion_main!(benches);
