use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Parser, Subcommand};
use sidv_cli::{bench, compare, golden, measure, render, script, trace, tune_render, wav};

#[derive(Parser)]
#[command(name = "sidv", about = "Headless SIDVicious tool: render, trace, measure, compare")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Render a register script to a WAV file.
    RenderScript {
        script: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Override the script's model/filter: 6581-ekv, 6581-spline or 8580.
        #[arg(long)]
        variant: Option<String>,
    },
    /// Trace internal chip state to CSV, one row every --every cycles.
    Trace {
        script: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value_t = 20)]
        every: u64,
        /// Override the script's model/filter: 6581-ekv, 6581-spline or 8580.
        #[arg(long)]
        variant: Option<String>,
    },
    /// Measure real-time headroom (prints JSON): `--sids N` independent chips driven
    /// by the torture pattern, or `--tune FILE` the whole C64 machine running a tune.
    Bench {
        #[arg(long, default_value_t = 8)]
        sids: usize,
        /// Bench the full machine on this PSID/RSID tune instead of bare chips
        /// (`--sids` is ignored; `--variant` is applied only if given explicitly).
        #[arg(long)]
        tune: Option<PathBuf>,
        #[arg(long, default_value_t = 10.0)]
        seconds: f64,
        /// 6581-ekv, 6581-spline or 8580 (default 6581-ekv; with --tune: the tune's own model).
        #[arg(long)]
        variant: Option<String>,
    },
    /// Bare 6510 speed on a flat bus (prints JSON): effective emulated MHz per core.
    BenchCpu {
        #[arg(long, default_value_t = 500_000_000)]
        cycles: u64,
    },
    /// Print level, DC and spectral peaks of a WAV file as JSON.
    Measure { wav: PathBuf },
    /// Compare two WAV files; prints a JSON diff. Exits 0 if identical, 1 if they
    /// differ, 2 on error (unreadable file, format or length mismatch).
    Compare { a: PathBuf, b: PathBuf },
    /// Render a PSID/RSID tune to a mono WAV file. Prints one JSON line
    /// `{song, songs, video, sids, events}`; watchdog events (JAM, play overrun)
    /// are reported there and are not failures. Exits 2 on error.
    Render {
        tune: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Song to play, 1-based (default: the file's start song).
        #[arg(long)]
        song: Option<u16>,
        #[arg(long, default_value_t = 60.0)]
        seconds: f64,
        /// Override every SID's model and filter: 6581-ekv, 6581-spline or 8580.
        #[arg(long)]
        variant: Option<String>,
        #[arg(long, default_value_t = 48_000)]
        rate: u32,
        /// Also write every SID register write as CSV (`cycle,sid,reg,value`).
        #[arg(long)]
        writes: Option<PathBuf>,
    },
    /// Print a PSID/RSID header as JSON.
    TuneInfo { tune: PathBuf },
    /// Check the synthetic tunes' write logs against their goldens (or rewrite
    /// the tunes and goldens with --write).
    GoldenTunes {
        #[arg(long)]
        write: bool,
    },
    /// Check every test script against its golden render (or rewrite them with --write).
    Golden {
        #[arg(long)]
        write: bool,
    },
}

/// Load a script and apply an optional `--variant` override.
fn load_script(path: &Path, variant: Option<&str>) -> anyhow::Result<script::Script> {
    let src = script::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut s = script::parse(&src).with_context(|| path.display().to_string())?;
    if let Some(v) = variant {
        s.variant = script::Variant::parse(v).with_context(|| format!("unknown variant {v:?}"))?;
    }
    Ok(s)
}

/// `sidv render`: render a tune, write the files, print the JSON summary.
fn render_tune_command(
    tune: &Path,
    output: &Path,
    song: Option<u16>,
    seconds: f64,
    variant: Option<&str>,
    rate: u32,
    writes: Option<&Path>,
) -> anyhow::Result<()> {
    let variant = variant
        .map(|v| script::Variant::parse(v).with_context(|| format!("unknown variant {v:?}")))
        .transpose()?;
    let (r, info) = tune_render::render_tune_info(tune, song, seconds, variant, rate)?;
    wav::write_wav(output, r.rate, &r.audio)?;
    if let Some(path) = writes {
        std::fs::write(path, tune_render::writes_csv(&r.writes)).with_context(|| format!("writing {}", path.display()))?;
    }
    println!("{}", serde_json::to_string(&tune_render::RenderSummary::new(&info, &r.events))?);
    Ok(())
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Render { tune, output, song, seconds, variant, rate, writes } => {
            // Exit 2 on any error (events are not errors).
            if let Err(e) = render_tune_command(&tune, &output, song, seconds, variant.as_deref(), rate, writes.as_deref()) {
                eprintln!("Error: {e:#}");
                std::process::exit(2);
            }
        }
        Command::TuneInfo { tune } => match tune_render::tune_info(&tune) {
            Ok(info) => println!("{}", serde_json::to_string_pretty(&info)?),
            Err(e) => {
                eprintln!("Error: {e:#}");
                std::process::exit(2);
            }
        },
        Command::GoldenTunes { write } => {
            let results = tune_render::golden_tunes(write)?;
            let bad: Vec<_> = results.iter().filter(|(_, ok)| !ok).collect();
            for (name, _) in &bad {
                println!("DIFF {name}");
            }
            println!("{} tunes, {} differ{}", results.len(), bad.len(), if write { " (written)" } else { "" });
            if !bad.is_empty() {
                std::process::exit(1);
            }
        }
        Command::RenderScript { script, output, variant } => {
            let s = load_script(&script, variant.as_deref())?;
            wav::write_wav(&output, s.rate, &render::render(&s))?;
        }
        Command::Trace { script, output, every, variant } => {
            let s = load_script(&script, variant.as_deref())?;
            trace::trace(&s, every, &output)?;
        }
        Command::BenchCpu { cycles } => println!("{}", serde_json::to_string(&bench::bench_cpu(cycles))?),
        Command::Bench { sids, tune, seconds, variant } => {
            let v = variant
                .as_deref()
                .map(|v| script::Variant::parse(v).with_context(|| format!("unknown variant {v:?}")))
                .transpose()?;
            let result = match tune {
                Some(path) => bench::bench_tune(&path, seconds, v),
                None => bench::bench(sids, v.or_else(|| script::Variant::parse("6581-ekv")).expect("known variant"), seconds),
            };
            match result {
                Ok(r) => println!("{}", serde_json::to_string(&r)?),
                Err(e) => {
                    eprintln!("Error: {e:#}");
                    std::process::exit(2);
                }
            }
        }
        Command::Measure { wav: path } => {
            let (spec, samples) = wav::read_wav(&path)?;
            anyhow::ensure!(spec.channels == 1, "{}: only mono WAV is supported", path.display());
            println!("{}", serde_json::to_string_pretty(&measure::measure(spec.sample_rate, &samples))?);
        }
        Command::Compare { a, b } => {
            // Exit codes: 0 identical, 1 different, 2 error (so scripts can tell them apart).
            let result = (|| compare::compare(&wav::read_wav(&a)?, &wav::read_wav(&b)?))();
            match result {
                Ok(d) => {
                    println!("{}", serde_json::to_string_pretty(&d)?);
                    if !d.identical {
                        std::process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("Error: {e:#}");
                    std::process::exit(2);
                }
            }
        }
        Command::Golden { write } => {
            let results = golden::run_golden(write)?;
            let bad: Vec<_> = results.iter().filter(|(_, d)| !d.identical).collect();
            for (name, d) in &bad {
                println!("DIFF {name}: {}", serde_json::to_string(d)?);
            }
            println!("{} renders, {} differ{}", results.len(), bad.len(), if write { " (written)" } else { "" });
            if !bad.is_empty() {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}
