//! Golden regression renders: every test script in every variant, compared bit-exactly.

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::compare::{Diff, compare};
use crate::render::render;
use crate::script::{Variant, parse};
use crate::wav::{read_wav, write_wav};

/// Variants every golden script is rendered in.
pub const GOLDEN_VARIANTS: [&str; 3] = ["6581-spline", "6581-ekv", "8580"];

/// Repository root (two levels above this crate).
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `tests/golden/<stem>.<variant>.wav`.
pub fn golden_path(stem: &str, variant: &str) -> PathBuf {
    repo_root().join("tests/golden").join(format!("{stem}.{variant}.wav"))
}

/// Golden test scripts in `tests/scripts`, sorted by name, as (stem, path).
/// Scripts named `check_*` are measurement-only and get no golden.
pub fn golden_scripts() -> anyhow::Result<Vec<(String, PathBuf)>> {
    let dir = repo_root().join("tests/scripts");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "sidw") {
            let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
            if !stem.starts_with("check_") {
                out.push((stem, path));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Render every script × variant. With `write`, (re)write the goldens; otherwise
/// compare against them. Returns `("<stem>.<variant>", diff)` per render.
pub fn run_golden(write: bool) -> anyhow::Result<Vec<(String, Diff)>> {
    let mut results = Vec::new();
    for (stem, path) in golden_scripts()? {
        let src = std::fs::read_to_string(&path)?;
        let mut script = parse(&src).with_context(|| path.display().to_string())?;
        for v in GOLDEN_VARIANTS {
            script.variant = Variant::parse(v).unwrap();
            let samples = render(&script);
            let gpath = golden_path(&stem, v);
            let rendered = (
                crate::wav::WavSpec {
                    channels: 1,
                    sample_rate: script.rate,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
                samples,
            );
            if write {
                write_wav(&gpath, script.rate, &rendered.1)?;
            }
            let golden = read_wav(&gpath).with_context(|| format!("golden {stem}.{v} missing"))?;
            results.push((format!("{stem}.{v}"), compare(&golden, &rendered)?));
        }
    }
    Ok(results)
}
