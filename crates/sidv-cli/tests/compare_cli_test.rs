//! `sidv compare` exit codes: 0 identical, 1 different, 2 error.

use std::process::Command;

use sidv_cli::wav::write_wav;

fn sidv_compare(a: &std::path::Path, b: &std::path::Path) -> i32 {
    Command::new(env!("CARGO_BIN_EXE_sidv")).arg("compare").arg(a).arg(b).output().unwrap().status.code().unwrap()
}

#[test]
fn compare_exit_codes() {
    let dir = std::env::temp_dir().join(format!("sidv-compare-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b, c) = (dir.join("a.wav"), dir.join("b.wav"), dir.join("c.wav"));
    write_wav(&a, 48_000, &[1, 2, 3]).unwrap();
    write_wav(&b, 48_000, &[1, 2, 4]).unwrap();
    write_wav(&c, 48_000, &[1, 2]).unwrap();
    assert_eq!(sidv_compare(&a, &a), 0, "identical");
    assert_eq!(sidv_compare(&a, &b), 1, "different");
    assert_eq!(sidv_compare(&a, &c), 2, "length mismatch is an error");
    assert_eq!(sidv_compare(&a, &dir.join("missing.wav")), 2, "missing file is an error");
    std::fs::remove_dir_all(&dir).unwrap();
}
