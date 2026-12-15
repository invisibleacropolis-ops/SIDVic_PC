//! Real rack admission must reject incompatible output epochs before preparation.
use sidv_app::engine::Rack;
use sidv_c64::VideoStandard;
use sidv_core::{ChipConfig, ChipModel, SamplingMethod};

#[test]
fn incompatible_host_streams_are_rejected_before_actual_resource_work() {
    let a = ChipConfig::new(ChipModel::Mos6581);
    let mut b = ChipConfig::new(ChipModel::Mos8580);
    b.sample_freq = 44_100;
    assert_ne!(a.sample_freq, b.sample_freq);
    let before = sidv_core::resource_activity();
    assert_eq!(
        Rack::try_new(VideoStandard::Pal, vec![a, b])
            .err()
            .unwrap()
            .field,
        "rack output stream mismatch"
    );
    b = a;
    b.sampling_method = SamplingMethod::None;
    assert_eq!(
        Rack::try_new(VideoStandard::Pal, vec![b])
            .err()
            .unwrap()
            .field,
        "raw diagnostic output is not a live rack stream"
    );
    assert_eq!(sidv_core::resource_activity(), before);
}
