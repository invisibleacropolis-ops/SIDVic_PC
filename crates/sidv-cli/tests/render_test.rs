use sidv_cli::render::render;
use sidv_cli::script::parse;

fn median(v: &[i16]) -> i16 {
    let mut s = v.to_vec();
    s.sort_unstable();
    s[s.len() / 2]
}

#[test]
fn silence_is_flat() {
    // No writes at all: a volume write alone causes a small, physically real DC step.
    let s = parse("model 8580\nduration 0.25\n").unwrap();
    let out = render(&s);
    let m = median(&out);
    assert!(out.iter().all(|&x| (x - m).abs() <= 4), "median {m}, extremes {:?}", (out.iter().min(), out.iter().max()));
}

const SAW: &str = "model 6581\nfilter ekv\nduration 0.5\n\
@0 w 18 0f\n@0 w 05 09\n@0 w 06 f0\n@0 w 00 d6\n@0 w 01 1c\n@0 w 04 21\n";

#[test]
fn gated_saw_is_loud() {
    let out = render(&parse(SAW).unwrap());
    assert_eq!(out.len(), 24000);
    let peak = out.iter().map(|&x| (x as i32).abs()).max().unwrap();
    assert!(peak > 4000, "peak {peak}");
}

#[test]
fn deterministic() {
    let s = parse(SAW).unwrap();
    assert_eq!(render(&s), render(&s));
}

#[test]
fn length_matches_rate_and_duration() {
    let s = parse("model 8580\nrate 44100\nclock ntsc\nduration 0.3\n").unwrap();
    assert_eq!(render(&s).len(), 13230);
}
