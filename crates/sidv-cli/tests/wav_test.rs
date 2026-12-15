use sidv_cli::wav::{read_wav, write_wav};

#[test]
fn wav_round_trip() {
    let dir = std::env::temp_dir().join(format!("sidv-wav-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rt.wav");
    let samples: Vec<i16> = (0..1000).map(|i| (i * 37 % 65536 - 32768) as i16).collect();
    write_wav(&path, 44_100, &samples).unwrap();
    let (spec, back) = read_wav(&path).unwrap();
    assert_eq!(spec.sample_rate, 44_100);
    assert_eq!(spec.channels, 1);
    assert_eq!(spec.bits_per_sample, 16);
    assert_eq!(back, samples);
    std::fs::remove_dir_all(&dir).unwrap();
}
