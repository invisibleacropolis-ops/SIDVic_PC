use std::path::PathBuf;

use sidv_app::engine::{Engine, Loaded};
use sidv_cli::script::Variant;
use sidv_cli::tune_render::render_tune;

fn tune(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/tunes/synthetic")
        .join(name)
}

/// Pull `total` samples through the engine in uneven callback-sized chunks.
fn pull(engine: &mut Engine, total: usize) -> Vec<f32> {
    let sizes = [441usize, 1024, 17, 512, 960, 1];
    let mut out = Vec::new();
    let mut i = 0;
    while out.len() < total {
        let n = sizes[i % sizes.len()].min(total - out.len());
        let mut buf = vec![0f32; n];
        engine.fill(&mut buf);
        out.extend_from_slice(&buf);
        i += 1;
    }
    out
}

/// Realtime playback is our emulation, sample for sample: whatever buffer sizes the
/// audio device asks for, the engine produces exactly what the machine renders.
#[test]
fn realtime_output_equals_machine_output() {
    for (name, variant) in [
        ("vbi.sid", None),
        ("cia.sid", Some("8580")),
        ("two_sid.sid", Some("6581-ekv")),
        ("rsid.sid", None),
    ] {
        let variant = variant.map(|v| Variant::parse(v).unwrap());
        let rate = 44_100;
        let reference = render_tune(&tune(name), None, 1.0, variant, rate)
            .unwrap()
            .volts;
        let mut engine = Engine::new(rate);
        engine.start(Loaded::load(&tune(name), None, variant, rate).unwrap());
        let got = pull(&mut engine, reference.len());
        let want: Vec<f32> = reference.iter().map(|&s| sidv_core::output::host_sample(s)).collect();
        assert_eq!(got, want, "{name}");
    }
}

#[test]
fn silent_when_nothing_loaded_or_paused() {
    let mut engine = Engine::new(48_000);
    let mut buf = vec![1f32; 256];
    engine.fill(&mut buf);
    assert!(buf.iter().all(|&s| s == 0.0));

    engine.start(Loaded::load(&tune("vbi.sid"), None, None, 48_000).unwrap());
    engine.set_paused(true);
    let mut buf = vec![1f32; 256];
    engine.fill(&mut buf);
    assert!(buf.iter().all(|&s| s == 0.0));
    assert_eq!(engine.elapsed_samples(), 0, "paused time does not count");
}

#[test]
fn pause_resumes_where_it_stopped() {
    let rate = 48_000;
    let reference = render_tune(&tune("vbi.sid"), None, 0.5, None, rate)
        .unwrap()
        .volts;
    let mut engine = Engine::new(rate);
    engine.start(Loaded::load(&tune("vbi.sid"), None, None, rate).unwrap());
    let mut first = pull(&mut engine, 10_000);
    engine.set_paused(true);
    let mut gap = vec![0f32; 5_000];
    engine.fill(&mut gap);
    engine.set_paused(false);
    first.extend(pull(&mut engine, reference.len() - 10_000));
    let want: Vec<f32> = reference.iter().map(|&s| sidv_core::output::host_sample(s)).collect();
    assert_eq!(first, want);
}

#[test]
fn elapsed_counts_played_samples() {
    let mut engine = Engine::new(48_000);
    engine.start(Loaded::load(&tune("vbi.sid"), None, None, 48_000).unwrap());
    pull(&mut engine, 24_000);
    assert_eq!(engine.elapsed_samples(), 24_000);
    assert_eq!(engine.elapsed().as_millis(), 500);
}

#[test]
fn now_playing_reports_the_tune() {
    let mut engine = Engine::new(48_000);
    assert!(engine.now_playing().is_none());
    engine.start(Loaded::load(&tune("vbi.sid"), Some(2), None, 48_000).unwrap());
    let np = engine.now_playing().unwrap();
    assert_eq!(np.song, 2);
    assert_eq!(np.songs, 2);
    assert_eq!(np.sids, 1);
    engine.stop();
    assert!(engine.now_playing().is_none());
}

#[test]
fn actual_eight_sid_callback_preserves_raw_headroom_and_clips_only_at_device() {
    use sidv_app::{audio::OutputBuffer,engine::Rack};
    use sidv_c64::VideoStandard;
    use sidv_control::command::Command;
    use sidv_core::{ChipConfig,ChipModel};
    let mut engine=Engine::new(48_000);
    let mut ctl=engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal,vec![ChipConfig::new(ChipModel::Mos8580);8]));
    for sid in 0..8 {
        for base in [0,7,14] {for(reg,value)in[(0,0x69),(1,0x42),(5,0),(6,0xf0),(4,0x21)] {
            ctl.push(Command::WriteReg{sid,reg:base+reg,value}.into()).unwrap();
        }}
        ctl.push(Command::WriteReg{sid,reg:24,value:15}.into()).unwrap();
    }
    let mut adapter=OutputBuffer::default();let mut device=[0.0f32;1024];let mut raw_peak=0.0f32;
    for _ in 0..12 {
        assert!(adapter.render(&mut device,2,&mut |mono| {
            engine.fill(mono);
            raw_peak=mono.iter().map(|v|v.abs()).fold(raw_peak,f32::max);
        }));
        assert!(device.iter().all(|v|v.is_finite() && v.abs()<=1.0));
    }
    assert!(raw_peak>1.0,"actual eight-chip host peak {raw_peak}");
    assert!(adapter.clipped_frames>0);
    assert_eq!(adapter.nonfinite_frames,0);
    assert_eq!(adapter.rejected_callbacks,0);
}

#[test]
fn volume_scales_output() {
    let rate = 48_000;
    let mut full = Engine::new(rate);
    full.start(Loaded::load(&tune("vbi.sid"), None, None, rate).unwrap());
    let mut half = Engine::new(rate);
    half.start(Loaded::load(&tune("vbi.sid"), None, None, rate).unwrap());
    half.set_volume(0.5);
    let a = pull(&mut full, 4_800);
    let b = pull(&mut half, 4_800);
    for (x, y) in a.iter().zip(&b) {
        assert!((x * 0.5 - y).abs() < 1e-6);
    }
}

/// The audio callback must keep up: rendering 2 s of a 2-SID EKV tune through the
/// engine must take well under 2 s (debug test binaries build sidv-core at opt-level 2).
#[test]
fn engine_runs_faster_than_realtime() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    engine
        .start(Loaded::load(&tune("two_sid.sid"), None, Variant::parse("6581-ekv"), rate).unwrap());
    let t = std::time::Instant::now();
    pull(&mut engine, 2 * rate as usize);
    let wall = t.elapsed().as_secs_f64();
    assert!(wall < 2.0, "2 s of audio took {wall:.2} s");
    assert!(
        engine.load() > 0.0 && engine.load() < 1.0,
        "load {}",
        engine.load()
    );
}

mod rack {
    use sidv_app::engine::{Engine, Rack};
    use sidv_c64::{Machine, MachineConfig, SidSlot, VideoStandard};
    use sidv_control::command::Command;
    use sidv_core::{ChipConfig, ChipModel};

    const NOTE: [(u8, u8); 6] = [
        (0x18, 0x0f),
        (0x05, 0x09),
        (0x06, 0xf0),
        (0x00, 0xd6),
        (0x01, 0x1c),
        (0x04, 0x21),
    ];

    fn chips(n: usize, rate: u32) -> Vec<ChipConfig> {
        (0..n)
            .map(|_| {
                let mut c = ChipConfig::new(ChipModel::Mos8580);
                c.sample_freq = rate;
                c
            })
            .collect()
    }

    fn pull(engine: &mut Engine, total: usize) -> Vec<f32> {
        let mut out = Vec::new();
        while out.len() < total {
            let mut buf = vec![0f32; 512.min(total - out.len())];
            engine.fill(&mut buf);
            out.extend_from_slice(&buf);
        }
        out
    }

    /// Live register writes through the command queue play exactly what our machine
    /// renders for the same writes.
    #[test]
    fn rack_plays_queued_writes_exactly() {
        let rate = 48_000;
        let mut engine = Engine::new(rate);
        let mut ctl = engine.take_controller().unwrap();
        engine.start_rack(Rack::new(VideoStandard::Pal, chips(1, rate)));
        for (reg, value) in NOTE {
            ctl.push(Command::WriteReg { sid: 0, reg, value }.into())
                .unwrap();
        }
        let got = pull(&mut engine, rate as usize);

        let bases = [0xd400u16];
        let mut m = Machine::new(&MachineConfig {
            video: VideoStandard::Pal,
            sids: chips(1, rate)
                .into_iter()
                .zip(bases)
                .map(|(chip, base)| SidSlot { base, chip })
                .collect(),
        });
        // Independent stock-clock reference: one actual master/SID cycle per
        // latch, without calling the native scheduler under test.
        for (reg, value) in NOTE {
            m.run(1);
            m.write_sid(0, reg, value);
        }
        let mut want = Vec::new();
        while want.len() < got.len() {
            m.run(19_656);
            want.extend(sidv_c64::mix_mono(&m.take_audio()));
        }
        let want: Vec<f32> = want[..got.len()]
            .iter()
            .map(|&s| sidv_core::output::host_sample(s))
            .collect();
        assert_eq!(got, want);
        assert!(got.iter().any(|&s| s.abs() > 0.05), "the note sounds");
    }

    /// The synth's patch through a 6581 rack: EKV and spline filters must sound
    /// different, both when the rack is built that way and after a live switch.
    #[test]
    fn ekv_and_spline_racks_differ() {
        use sidv_core::FilterModel;
        let rate = 48_000;
        let patch: [(u8, u8); 10] = [
            (0x18, 0x1f),
            (0x15, 0x00),
            (0x16, 0x80),
            (0x17, 0xf1),
            (0x02, 0x00),
            (0x03, 0x08),
            (0x05, 0x18),
            (0x06, 0xa6),
            (0x00, 0xd6),
            (0x01, 0x1c),
        ];
        let render = |filter: FilterModel, switch_to: Option<FilterModel>| {
            let mut cfg = ChipConfig::new(ChipModel::Mos6581);
            cfg.filter_model = filter;
            cfg.sample_freq = rate;
            let mut engine = Engine::new(rate);
            let mut ctl = engine.take_controller().unwrap();
            engine.start_rack(Rack::new(VideoStandard::Pal, vec![cfg]));
            if let Some(f) = switch_to {
                let mut to = cfg;
                to.filter_model = f;
                ctl.push(sidv_app::engine::EngineCommand::Configure {
                    sid: 0,
                    config: Box::new(to),
                })
                .unwrap();
            }
            crate::preparation::settle(&mut engine, &ctl);
            for (reg, value) in patch.into_iter().chain([(0x04, 0x41)]) {
                ctl.push(Command::WriteReg { sid: 0, reg, value }.into())
                    .unwrap();
            }
            pull(&mut engine, rate as usize / 2)[rate as usize / 10..].to_vec()
        };
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let ekv = render(FilterModel::Ekv, None);
        let spline = render(FilterModel::Spline, None);
        let diff: Vec<f32> = ekv.iter().zip(&spline).map(|(a, b)| a - b).collect();
        assert!(
            rms(&ekv) > 0.01 && rms(&spline) > 0.01,
            "both sound: {} {}",
            rms(&ekv),
            rms(&spline)
        );
        assert!(
            rms(&diff) > 0.3 * rms(&ekv),
            "EKV and spline nearly identical: diff {} vs {}",
            rms(&diff),
            rms(&ekv)
        );
        let switched = render(FilterModel::Spline, Some(FilterModel::Ekv));
        let d2: Vec<f32> = switched.iter().zip(&spline).map(|(a, b)| a - b).collect();
        assert!(
            rms(&d2) > 0.3 * rms(&ekv),
            "live switch to EKV had no effect: {} vs {}",
            rms(&d2),
            rms(&ekv)
        );
    }

    #[test]
    fn writes_reach_the_addressed_chip_only() {
        let rate = 48_000;
        for (target, audible) in [(7u8, true), (8u8, false)] {
            let mut engine = Engine::new(rate);
            let mut ctl = engine.take_controller().unwrap();
            engine.start_rack(Rack::new(VideoStandard::Pal, chips(8, rate)));
            for (reg, value) in NOTE {
                let result = ctl.push(
                    Command::WriteReg {
                        sid: target,
                        reg,
                        value,
                    }
                    .into(),
                );
                if target < 8 { result.unwrap(); } else { assert_eq!(result.unwrap_err().field, Some("command.chip")); }
            }
            let out = pull(&mut engine, 9_600);
            let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
            assert_eq!(peak > 0.005, audible, "sid {target}: peak {peak}");
        }
    }

    #[test]
    fn controller_is_handed_out_once() {
        let mut engine = Engine::new(48_000);
        assert!(engine.take_controller().is_some());
        assert!(engine.take_controller().is_none());
    }

    #[test]
    fn rack_reports_its_chips_and_probes() {
        let rate = 48_000;
        let mut engine = Engine::new(rate);
        let mut ctl = engine.take_controller().unwrap();
        engine.start_rack(Rack::new(VideoStandard::Ntsc, chips(3, rate)));
        assert_eq!(engine.rack_info(), Some((3, VideoStandard::Ntsc)));
        ctl.push(
            Command::WriteReg {
                sid: 2,
                reg: 0x18,
                value: 0x0f,
            }
            .into(),
        )
        .unwrap();
        pull(&mut engine, 480);
        assert_eq!(engine.probe(2).unwrap().filter.vol, 0x0f);
        assert!(engine.probe(3).is_none());
    }

    /// Realtime headroom for the full 8-SID rack on the EKV 6581 (run with --release --ignored).
    #[test]
    #[ignore]
    fn eight_ekv_sids_realtime_load() {
        let rate = 48_000;
        let mut engine = Engine::new(rate);
        let mut ctl = engine.take_controller().unwrap();
        let ekv: Vec<ChipConfig> = (0..8)
            .map(|_| {
                let mut c = ChipConfig::new(ChipModel::Mos6581);
                c.sample_freq = rate;
                c
            })
            .collect();
        engine.start_rack(Rack::new(VideoStandard::Pal, ekv));
        for sid in 0..8 {
            for (reg, value) in NOTE {
                ctl.push(Command::WriteReg { sid, reg, value }.into())
                    .unwrap();
            }
        }
        let t = std::time::Instant::now();
        pull(&mut engine, 5 * rate as usize);
        let wall = t.elapsed().as_secs_f64();
        println!(
            "8 x 6581-EKV rack: 5 s of audio in {wall:.2} s = {:.2}x realtime, load {:.2}",
            5.0 / wall,
            engine.load()
        );
    }
}

mod configure {
    use sidv_app::engine::{Engine, EngineCommand, Rack};
    use sidv_c64::VideoStandard;
    use sidv_core::{ChipConfig, ChipModel};

    #[test]
    fn configure_switches_a_live_chip_and_keeps_its_rate() {
        let rate = 44_100;
        let mut engine = Engine::new(rate);
        let mut ctl = engine.take_controller().unwrap();
        let mut c = ChipConfig::new(ChipModel::Mos6581);
        c.sample_freq = rate;
        engine.start_rack(Rack::new(VideoStandard::Pal, vec![c, c]));
        let mut target = ChipConfig::new(ChipModel::Mos8580); // 48 kHz PAL by default
        target.filter_curve = 0.7;
        ctl.push(EngineCommand::Configure {
            sid: 1,
            config: Box::new(target),
        })
        .unwrap();
        ctl.push(EngineCommand::Configure {
            sid: 9,
            config: Box::new(target),
        })
        .map_err(|e| e.field).expect_err("invalid chip is rejected at admission");
        crate::preparation::settle(&mut engine, &ctl);
        let mut buf = vec![0f32; 441];
        engine.fill(&mut buf);
        assert!(engine.probe(1).is_some());
        let cfg = engine.chip_config(1).unwrap();
        assert_eq!(cfg.model, ChipModel::Mos8580);
        assert_eq!(cfg.filter_curve, 0.7);
        assert_eq!(cfg.sample_freq, rate, "the engine's rate is kept");
        assert_eq!(
            engine.chip_config(0).unwrap().model,
            ChipModel::Mos6581,
            "chip 0 untouched"
        );
    }
}

mod telemetry {
    use sidv_app::engine::{Engine, Rack};
    use sidv_c64::VideoStandard;
    use sidv_control::command::Command;
    use sidv_core::{ChipConfig, ChipModel};

    /// The UI reads a snapshot the audio callback publishes, never the engine itself.
    #[test]
    fn fill_publishes_a_snapshot() {
        let rate = 48_000;
        let mut engine = Engine::new(rate);
        let tel = engine.telemetry();
        let mut ctl = engine.take_controller().unwrap();
        let mut c = ChipConfig::new(ChipModel::Mos8580);
        c.sample_freq = rate;
        engine.start_rack(Rack::new(VideoStandard::Pal, vec![c, c]));
        for (reg, value) in [
            (0x18u8, 0x0fu8),
            (0x05, 0x00),
            (0x06, 0xf0),
            (0x01, 0x1c),
            (0x04, 0x21),
        ] {
            ctl.push(Command::WriteReg { sid: 1, reg, value }.into())
                .unwrap();
        }
        let mut buf = vec![0f32; 960];
        engine.fill(&mut buf);
        let snap = tel.lock().unwrap().clone();
        assert_eq!(snap.elapsed_samples, 960);
        assert_eq!(snap.probes.len(), 2);
        assert_eq!(snap.probes[1].filter.vol, 0x0f);
        assert_eq!(snap.configs[1].model, ChipModel::Mos8580);
        assert_eq!(snap.rack, Some((2, VideoStandard::Pal)));
        assert_eq!(*snap.scope.last().unwrap(), buf[959]);
        assert!(snap.load > 0.0);
    }
}

/// A rack with firmware: a note through the command queue sounds, and the
/// snapshot reports the tables' play positions and the LFO levels.
#[test]
fn the_firmware_rack_plays_notes() {
    use sidv_app::engine::{EngineCommand, Rack};
    use sidv_c64::VideoStandard;
    let rate = 48_000;
    let mut cfg = sidv_core::ChipConfig::new(sidv_core::ChipModel::Mos8580);
    cfg.sample_freq = rate;
    let mut patch = sidv_app::synth::init_patch();
    // OSC 1's table: an octave arpeggio, looping.
    use sidv_fw::tracker::{Command, Note, Row};
    patch.tables[0].rows[0] = Row { note: Note::Up(0), ..Row::EMPTY };
    patch.tables[0].rows[1] = Row { note: Note::Up(12), ..Row::EMPTY };
    patch.tables[0].rows[2] = Row { command: Command::Jump(0), ..Row::EMPTY };
    patch.osc[0].table_speed = 2;
    let mut engine = Engine::new(rate);
    let mut ctl = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![cfg]).with_os(&[patch], sidv_fw::os::rack::Layout::default()));
    // AC level: the power-on volume write leaves a decaying DC step, not sound.
    let rms = |x: &[f32]| {
        let m = x.iter().sum::<f32>() / x.len() as f32;
        (x.iter().map(|v| (v - m) * (v - m)).sum::<f32>() / x.len() as f32).sqrt()
    };
    let silent = rms(&pull(&mut engine, rate as usize / 5));
    ctl.push(EngineCommand::Event(sidv_fw::midi::Event::NoteOn { ch: 0, note: 60, vel: 100 })).unwrap();
    let playing = rms(&pull(&mut engine, rate as usize / 5));
    assert!(playing > 10.0 * silent.max(1e-4), "note on: rms {playing} vs {silent} before");
    let tel = engine.telemetry();
    let snap = tel.lock().unwrap();
    assert_eq!(snap.table_rows.len(), 1);
    assert!(snap.table_rows[0][0].is_some(), "OSC 1's table is playing");
    assert_eq!(snap.lfo_levels.len(), 1);
}

#[path = "support/preparation.rs"]
mod preparation;
