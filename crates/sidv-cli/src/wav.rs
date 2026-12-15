//! 16-bit mono PCM WAV input and output.

use std::path::Path;

use anyhow::Context;
pub use hound::WavSpec;

/// Write `samples` as a 16-bit mono WAV file.
pub fn write_wav(path: &Path, rate: u32, samples: &[i16]) -> anyhow::Result<()> {
    let spec = WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).with_context(|| format!("creating {}", path.display()))?;
    for &s in samples {
        w.write_sample(s)?;
    }
    w.finalize()?;
    Ok(())
}

/// Read a 16-bit integer WAV file (any channel count; samples stay interleaved).
pub fn read_wav(path: &Path) -> anyhow::Result<(WavSpec, Vec<i16>)> {
    let mut r = hound::WavReader::open(path).with_context(|| format!("opening {}", path.display()))?;
    let spec = r.spec();
    anyhow::ensure!(
        spec.bits_per_sample == 16 && spec.sample_format == hound::SampleFormat::Int,
        "{}: only 16-bit integer WAV is supported",
        path.display()
    );
    let samples = r.samples::<i16>().collect::<Result<Vec<_>, _>>()?;
    Ok((spec, samples))
}
