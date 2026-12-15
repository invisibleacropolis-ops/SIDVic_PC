use sidv_cli::bench::bench;
use sidv_cli::script::Variant;

#[test]
fn bench_reports() {
    let r = bench(2, Variant::parse("6581-ekv").unwrap(), 0.1).unwrap();
    assert_eq!(r.sids, 2);
    assert_eq!(r.variant, "6581-ekv");
    assert!(r.realtime_factor > 0.0);
    assert!((r.audio_seconds - 0.1).abs() < 1e-9);
}


/// The bench repeats the torture writes for the whole run, not just the first second.
#[test]
fn torture_schedule_tiles_writes() {
    use sidv_cli::bench::torture_schedule;
    use sidv_cli::script::Write;
    let w = |cycle, value| Write { cycle, reg: 0x18, value };
    let got: Vec<u64> = torture_schedule(&[w(0, 1), w(10, 2)], 100, 250).iter().map(|x| x.cycle).collect();
    assert_eq!(got, vec![0, 10, 100, 110, 200, 210]);
}

/// `bench --tune` times the whole machine (CPU + SIDs) on a tune, one thread.
#[test]
fn bench_tune_reports() {
    use sidv_cli::bench::bench_tune;
    use sidv_cli::tune_render::synthetic_tune_path;

    let r = bench_tune(&synthetic_tune_path("vbi"), 0.5, None).unwrap();
    assert_eq!(r.sids, 1);
    assert_eq!(r.variant, "tune");
    assert!((r.audio_seconds - 0.5).abs() < 1e-9);
    assert!(r.wall_seconds > 0.0 && r.realtime_factor > 0.0);

    // Multi-SID tune with a forced model.
    let r = bench_tune(&synthetic_tune_path("two_sid"), 0.5, Some(Variant::parse("8580").unwrap())).unwrap();
    assert_eq!(r.sids, 2);
    assert_eq!(r.variant, "8580");

    // Errors are reported, not panics.
    assert!(bench_tune(&synthetic_tune_path("no_such_tune"), 0.5, None).is_err());
}

/// The CLI accepts `--tune` and prints one JSON line.
#[test]
fn bench_tune_cli() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_sidv"))
        .args(["bench", "--tune"])
        .arg(sidv_cli::tune_render::synthetic_tune_path("vbi"))
        .args(["--seconds", "0.5"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let json: serde_json::Value = serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    assert_eq!(json["sids"], 1);
    assert!(json["realtime_factor"].as_f64().unwrap() > 0.0);
}
