//! Real generators and production SID sampling against pinned C++ traces.
#[path = "support/wave_reference.rs"]
mod reference;
use sidv_core::{ChipConfig, Sid};

fn chip(trace: &reference::Trace) -> Sid {
    let mut cfg = ChipConfig::new(trace.model);
    if trace.strong {
        cfg.circuit.wave_mixer = sidv_core::circuit::WaveMixer::StrongPs;
    }
    let mut sid = Sid::from_chip_config(&cfg);
    for r in [4, 11, 18] {
        sid.write(r, 0x28);
    }
    sid.clock_delta(3);
    for r in [4, 11, 18] {
        sid.write(r, 0);
    }
    sid.clock_delta(2);
    sid
}

fn advance(sid: &mut Sid, mut cycles: u64, sampled: bool) {
    if !sampled {
        sid.clock_delta(cycles as u32);
        return;
    }
    let mut samples = [0; 7];
    while cycles > 0 {
        let delta = cycles.min(113) as u32;
        let (n, rest) = sid.sample(delta, &mut samples, 1);
        assert!(n > 0 || rest < delta);
        cycles -= u64::from(delta - rest);
    }
}

fn verify(sampled: bool) {
    for trace in reference::traces() {
        let mut sid = chip(&trace);
        let (mut now, mut write) = (0, 0);
        for (cycle, expected) in &trace.rows {
            while write < trace.writes.len() && trace.writes[write].0 < *cycle {
                let (at, reg, value) = trace.writes[write];
                advance(&mut sid, at - now, sampled);
                now = at;
                sid.write(reg, value);
                write += 1;
            }
            advance(&mut sid, *cycle - now, sampled);
            now = *cycle;
            let before = sid.read_digital_state();
            let actual = reference::observed(sid.probe(), sid.read(0x1b));
            assert_eq!(
                actual, *expected,
                "{} cycle {cycle}, sampled={sampled}",
                trace.name
            );
            assert_eq!(sid.read(0x1b), expected[6] as u8);
            assert_eq!(sid.read_digital_state(), before, "inspection must be pure");
        }
    }
}

#[test]
fn scalar_sid_matches_all_pinned_waveform_traces() {
    verify(false);
}

#[test]
fn buffered_sid_matches_all_pinned_waveform_traces() {
    verify(true);
}

#[test]
fn standalone_cycle_and_delta_interfaces_follow_the_same_pinned_phase() {
    use sidv_core::wave::WaveformGenerator;
    for trace in reference::traces() {
        if trace.strong
            || trace.name.starts_with("ring")
            || trace.name.starts_with("hard-sync")
            || trace.name.starts_with("sync")
        {
            continue;
        }
        let mut wave = WaveformGenerator::new(trace.model);
        wave.set_control(0x28);
        wave.clock_delta(3);
        wave.set_control(0);
        wave.clock_delta(2);
        let (mut now, mut write) = (0, 0);
        for (cycle, expected) in trace.rows {
            while write < trace.writes.len() && trace.writes[write].0 < cycle {
                let (at, reg, value) = trace.writes[write];
                wave.clock_delta((at - now) as u32);
                now = at;
                match reg {
                    14 => wave.set_frequency_lo(value),
                    15 => wave.set_frequency_hi(value),
                    16 => wave.set_pulse_width_lo(value),
                    17 => wave.set_pulse_width_hi(value),
                    18 => wave.set_control(value),
                    _ => panic!("unexpected standalone write"),
                }
                write += 1;
            }
            wave.clock_delta((cycle - now) as u32);
            now = cycle;
            assert_eq!(
                [
                    wave.get_acc(),
                    u32::from(wave.output()),
                    u32::from(wave.read_osc())
                ],
                [expected[2], expected[5], expected[6]],
                "{} cycle {cycle}",
                trace.name
            );
        }
    }
}
