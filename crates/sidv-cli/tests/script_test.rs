use sidv_cli::script::{Clock, FilterChoice, Write, parse};
use sidv_core::ChipModel;

fn w(cycle: u64, reg: u8, value: u8) -> Write {
    Write { cycle, reg, value }
}

#[test]
fn parses_minimal() {
    let s = parse("model 6581\nduration 0.5\n@0 w 18 0f\n+100 w 04 21\n").unwrap();
    assert_eq!(s.variant.model, ChipModel::Mos6581);
    assert_eq!(s.variant.filter, FilterChoice::Ekv);
    assert_eq!(s.clock, Clock::Pal);
    assert_eq!(s.rate, 48000);
    assert_eq!(s.duration_s, 0.5);
    assert_eq!(s.writes, vec![w(0, 0x18, 0x0f), w(100, 0x04, 0x21)]);
}

#[test]
fn comments_and_options() {
    let src = "# header\nmodel 8580 # trailing\nfilter spline\nclock ntsc\nrate 44100\n\nduration 1\n@5 w 00 ff\n";
    let s = parse(src).unwrap();
    assert_eq!(s.variant.model, ChipModel::Mos8580);
    assert_eq!(s.variant.filter, FilterChoice::Spline);
    assert_eq!(s.clock, Clock::Ntsc);
    assert_eq!(s.rate, 44100);
    assert_eq!(s.writes, vec![w(5, 0x00, 0xff)]);
}

#[test]
fn ramp_expands_cutoff() {
    let s = parse("model 6581\nduration 1\n@0 ramp cutoff 000 7ff 2048 1024\n").unwrap();
    let cycles: Vec<u64> = s.writes.iter().map(|w| w.cycle).collect();
    assert_eq!(cycles, vec![0, 0, 1024, 1024, 2048, 2048]);
    assert_eq!(&s.writes[0..2], &[w(0, 0x15, 0x00), w(0, 0x16, 0x00)]);
    assert_eq!(&s.writes[4..6], &[w(2048, 0x15, 0x07), w(2048, 0x16, 0xff)]);
}

#[test]
fn ramp_expands_freq_lo_then_hi() {
    let s = parse("model 6581\nduration 1\n@10 ramp freq2 1000 2000 100 100\n").unwrap();
    assert_eq!(
        s.writes,
        vec![w(10, 0x07, 0x00), w(10, 0x08, 0x10), w(110, 0x07, 0x00), w(110, 0x08, 0x20)]
    );
}

#[test]
fn relative_after_ramp_is_from_ramp_start() {
    let s = parse("model 6581\nduration 1\n@100 ramp pw1 000 fff 50 50\n+10 w 04 41\n").unwrap();
    assert!(s.writes.contains(&w(110, 0x04, 0x41)), "{:?}", s.writes);
}

#[test]
fn clock_hz() {
    assert_eq!(Clock::Pal.hz(), 985_248);
    assert_eq!(Clock::Ntsc.hz(), 1_022_727);
}

fn err_line(src: &str) -> usize {
    match parse(src) {
        Ok(_) => panic!("expected an error for:\n{src}"),
        Err(e) => e.line,
    }
}

#[test]
fn errors_name_line() {
    assert_eq!(err_line("model 6581\nduration 1\n@0 w 20 00\n"), 3, "register 20");
    assert_eq!(err_line("model 6581\nduration 1\n@0 w 18 100\n"), 3, "value 100");
    assert_eq!(err_line("model 6581\nduration 1\n@100 w 18 0f\n@50 w 18 00\n"), 4, "time going backwards");
    assert_eq!(err_line("model 6581\nduration 0.001\n@5000 w 18 0f\n"), 3, "past duration");
    assert_eq!(err_line("model 6581\nduration 1\n@0 wrte 18 0f\n"), 3, "unknown keyword");
    assert_eq!(err_line("duration 1\n@0 w 18 0f\n"), 2, "event before model");
    assert_eq!(err_line("model 6581\n@0 w 18 0f\n"), 0, "missing duration");
    assert_eq!(err_line("duration 1\n"), 0, "missing model");
    assert_eq!(err_line("model 6581\nduration 1\nbogus\n"), 3, "unknown statement");
}

#[test]
fn error_message_is_displayable() {
    let e = parse("model 6581\nduration 1\n@0 w 20 00\n").unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("line 3"), "{msg}");
}

#[test]
fn hostile_numbers_are_errors_not_panics() {
    let h = "model 6581\nduration 1\n";
    assert_eq!(err_line(&format!("{h}@0 w 18 00\n+18446744073709551615 w 18 00\n")), 4, "relative time overflow");
    assert_eq!(err_line(&format!("{h}@0 ramp freq1 0 ffff 1000000000000000 999999999999999\n")), 3, "ramp past end");
    assert_eq!(err_line(&format!("{h}@18446744073709551615 ramp freq1 0 ffff 10 1\n")), 3, "ramp end overflow");
    assert_eq!(err_line("model 6581\nrate 1\nduration 1\n"), 2, "rate too low");
    assert_eq!(err_line("model 6581\nrate 4000000000\nduration 1\n"), 2, "rate too high");
    assert_eq!(err_line("model 6581\nduration 1e12\n"), 2, "duration too long");
}

/// A ramp running past the end must be rejected before it is expanded, and an
/// in-range ramp that would expand to millions of writes is refused.
#[test]
fn oversized_ramps_fail_fast() {
    let t = std::time::Instant::now();
    assert_eq!(err_line("model 6581\nduration 1\n@0 ramp freq1 0 ffff 20000000 1\n"), 3);
    assert_eq!(err_line("model 6581\nduration 3600\n@0 ramp freq1 0 ffff 3000000000 1\n"), 3);
    assert!(t.elapsed() < std::time::Duration::from_millis(500), "took {:?}", t.elapsed());
}

#[test]
fn strict_statements() {
    assert_eq!(err_line("model 6581\nduration 0.5 junk\n"), 2, "trailing token");
    assert_eq!(err_line("model 6581\nmodel 8580\nduration 1\n"), 2, "repeated model");
    assert_eq!(err_line("model 6581\nduration 1\nduration 2\n"), 3, "repeated duration");
    assert_eq!(err_line("model 6581\nduration 1\n@0 w +1 00\n"), 3, "signed hex");
    assert_eq!(err_line("model 6581\nduration 1\n@+5 w 18 00\n"), 3, "signed time");
}
