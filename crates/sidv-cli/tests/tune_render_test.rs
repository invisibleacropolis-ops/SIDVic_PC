//! `sidv render <tune.sid>`: length, errors, watchdog events, determinism and the
//! tune write-log goldens.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sidv_cli::golden::repo_root;
use sidv_cli::tune_render::{self, TUNE_GOLDEN_SECONDS};

fn tune(name: &str) -> PathBuf {
    repo_root().join("tests/tunes/synthetic").join(format!("{name}.sid"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sidv-tune-render-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sidv(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sidv")).args(args).output().unwrap()
}

/// Run `sidv render <tune> -o <out> --seconds 2 <extra>`; returns (output, wav path).
fn render_cli(tune: &Path, dir: &Path, extra: &[&str]) -> (Output, PathBuf) {
    let wav = dir.join("out.wav");
    let mut args = vec!["render", tune.to_str().unwrap(), "-o", wav.to_str().unwrap(), "--seconds", "2"];
    args.extend_from_slice(extra);
    (sidv(&args), wav)
}

fn stdout_json(out: &Output) -> serde_json::Value {
    let text = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("stdout is not one JSON line ({e}): {text:?}"))
}

fn event_names(json: &serde_json::Value) -> Vec<String> {
    json["events"].as_array().unwrap().iter().map(|e| e["event"].as_str().unwrap().to_string()).collect()
}

#[test]
fn renders_requested_length() {
    let dir = temp_dir("length");
    let (out, wav) = render_cli(&tune("vbi"), &dir, &[]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let (spec, samples) = sidv_cli::wav::read_wav(&wav).unwrap();
    assert_eq!((spec.channels, spec.sample_rate), (1, 48_000));
    assert_eq!(samples.len(), 96_000);
    assert!(samples.iter().any(|&s| s != 0), "the tune is audible");

    let json = stdout_json(&out);
    assert_eq!(json["song"], 1);
    assert_eq!(json["songs"], 2);
    assert_eq!(json["video"], "PAL");
    assert_eq!(json["sids"], 1);

    // Another rate and the 2-SID tune (mixed to mono).
    let (out, wav) = render_cli(&tune("two_sid"), &dir, &["--rate", "44100", "--variant", "8580"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(stdout_json(&out)["sids"], 2);
    let (spec, samples) = sidv_cli::wav::read_wav(&wav).unwrap();
    assert_eq!((spec.sample_rate, samples.len()), (44_100, 88_200));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn song_out_of_range_is_error() {
    let dir = temp_dir("song");
    for bad in ["0", "3"] {
        let (out, wav) = render_cli(&tune("vbi"), &dir, &["--song", bad]);
        assert_eq!(out.status.code(), Some(2), "--song {bad}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("1..=2"), "--song {bad}: {err}");
        assert!(!wav.exists(), "no output on error");
    }
    let (out, _) = render_cli(&tune("vbi"), &dir, &["--song", "2"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout_json(&out)["song"], 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn errors_exit_2() {
    let dir = temp_dir("errors");
    let (out, _) = render_cli(&dir.join("missing.sid"), &dir, &[]);
    assert_eq!(out.status.code(), Some(2), "missing file");
    let junk = dir.join("junk.sid");
    std::fs::write(&junk, b"not a sid file at all, definitely not one, no way, nope, nothing here").unwrap();
    let (out, _) = render_cli(&junk, &dir, &[]);
    assert_eq!(out.status.code(), Some(2), "junk file");
    let (out, _) = render_cli(&tune("vbi"), &dir, &["--variant", "9999"]);
    assert_eq!(out.status.code(), Some(2), "bad variant");
    // Version 2 header with start_page = $FF: no free page for the driver.
    let mut bytes = std::fs::read(tune("vbi")).unwrap();
    bytes[0x78] = 0xFF;
    let nopage = dir.join("nopage.sid");
    std::fs::write(&nopage, &bytes).unwrap();
    let (out, _) = render_cli(&nopage, &dir, &[]);
    assert_eq!(out.status.code(), Some(2), "no free page");
    assert!(String::from_utf8_lossy(&out.stderr).contains("free"), "{}", String::from_utf8_lossy(&out.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn jam_does_not_hang() {
    let dir = temp_dir("jam");
    let (out, wav) = render_cli(&tune("jam_play"), &dir, &[]);
    assert_eq!(out.status.code(), Some(0), "events are not failures");
    let (_, samples) = sidv_cli::wav::read_wav(&wav).unwrap();
    assert_eq!(samples.len(), 96_000);
    let json = stdout_json(&out);
    assert!(event_names(&json).contains(&"Jammed".to_string()), "{json}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn endless_play_reports_overrun() {
    let dir = temp_dir("endless");
    let (out, wav) = render_cli(&tune("endless_play"), &dir, &[]);
    assert_eq!(out.status.code(), Some(0));
    let (_, samples) = sidv_cli::wav::read_wav(&wav).unwrap();
    assert_eq!(samples.len(), 96_000);
    let json = stdout_json(&out);
    assert!(event_names(&json).contains(&"PlayOverrun".to_string()), "{json}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn deterministic() {
    let dir = temp_dir("det");
    for name in ["vbi", "cia", "two_sid", "rsid"] {
        let mut runs = Vec::new();
        for i in 0..2 {
            let wav = dir.join(format!("{name}{i}.wav"));
            let csv = dir.join(format!("{name}{i}.csv"));
            let out = sidv(&[
                "render",
                tune(name).to_str().unwrap(),
                "-o",
                wav.to_str().unwrap(),
                "--seconds",
                "1",
                "--writes",
                csv.to_str().unwrap(),
            ]);
            assert_eq!(out.status.code(), Some(0), "{name}");
            runs.push((std::fs::read(&wav).unwrap(), std::fs::read(&csv).unwrap(), out.stdout));
        }
        assert_eq!(runs[0], runs[1], "{name}: repeat run differs");
        let csv = String::from_utf8(runs[0].1.clone()).unwrap();
        assert!(csv.starts_with("cycle,sid,reg,value\n"), "{name}: {csv:.60}");
        assert!(csv.lines().count() > 5, "{name}: the tune writes the SID");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn variant_changes_audio_not_writes() {
    let r = |v: Option<&str>| {
        let variant = v.map(|s| sidv_cli::script::Variant::parse(s).unwrap());
        tune_render::render_tune(&tune("vbi"), None, 1.0, variant, 48_000).unwrap()
    };
    let (a, b) = (r(Some("6581-ekv")), r(Some("8580")));
    assert_eq!(a.writes, b.writes);
    assert_ne!(a.audio, b.audio);
    assert_eq!(a.audio.len(), 48_000);
    assert_eq!(r(None).audio.len(), 48_000);
}

#[test]
fn tune_info_prints_header() {
    let out = sidv(&["tune-info", tune("two_sid").to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["kind"], "PSID");
    assert_eq!(json["songs"], 1);
    assert_eq!(json["sid_addresses"], serde_json::json!([0xD400, 0xD420]));
    assert_eq!(sidv(&["tune-info", "no-such-file.sid"]).status.code(), Some(2));
}

#[test]
fn synthetic_files_match_builders() {
    for (name, bytes) in sidv_cli::synthetic::all() {
        let on_disk = std::fs::read(tune(name)).unwrap_or_default();
        assert_eq!(on_disk, bytes, "{name}.sid is stale; run `sidv golden-tunes --write`");
    }
}

/// Each synthetic tune's write log over a fresh 2 s render equals its golden.
/// `SIDV_WRITE_GOLDEN=1` (or `sidv golden-tunes --write`) rewrites them.
#[test]
fn golden_write_logs() {
    assert_eq!(TUNE_GOLDEN_SECONDS, 2.0);
    let write = std::env::var_os("SIDV_WRITE_GOLDEN").is_some();
    let results = tune_render::golden_tunes(write).unwrap();
    assert_eq!(results.len(), sidv_cli::synthetic::all().len());
    let bad: Vec<_> = results.iter().filter(|(_, ok)| !ok).map(|(n, _)| n.as_str()).collect();
    assert!(bad.is_empty(), "write log differs from golden: {bad:?}");
}
