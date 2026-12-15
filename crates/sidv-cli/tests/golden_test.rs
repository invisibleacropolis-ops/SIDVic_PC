use sidv_cli::golden::{GOLDEN_VARIANTS, repo_root, run_golden};
use sidv_cli::render::render;
use sidv_cli::script::{Variant, parse};

#[test]
fn golden_matches() {
    let results = run_golden(false).expect(
        "golden check failed; if goldens are missing run `cargo run -p sidv-cli -- golden --write`",
    );
    assert_eq!(results.len(), 17 * GOLDEN_VARIANTS.len());
    let bad: Vec<_> = results.iter().filter(|(_, d)| !d.identical).collect();
    assert!(bad.is_empty(), "renders differ from golden: {bad:#?}");
}

/// Debug test binaries keep overflow checks on, so integer overflow anywhere in the
/// chip or resampler panics here instead of silently wrapping in release.
#[test]
fn torture_does_not_overflow() {
    let src = std::fs::read_to_string(repo_root().join("tests/scripts/torture.sidw")).unwrap();
    let mut s = parse(&src).unwrap();
    for v in GOLDEN_VARIANTS {
        s.variant = Variant::parse(v).unwrap();
        let out = render(&s);
        assert_eq!(out.len(), 48_000);
    }
}
