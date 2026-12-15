//! Actual mixed-clock physical chips on a shared fixed host output timeline.
use sidv_c64::{Machine, MachineConfig, SidSlot, VideoStandard};
use sidv_core::{ChipConfig, ChipModel};

#[test]
fn different_digital_clocks_keep_exact_shared_host_frame_counts() {
    for video in [VideoStandard::Pal, VideoStandard::Ntsc] {
        for rate in [44_100, 48_000] {
            let sids = [ChipModel::Mos6581, ChipModel::Mos8580]
                .into_iter()
                .enumerate()
                .map(|(i, model)| {
                    let mut chip = ChipConfig::new(model);
                    chip.sample_freq = rate;
                    chip.circuit.clock_bend = if i == 0 { 1.0 / 128.0 } else { 8.0 };
                    SidSlot {
                        base: 0xd400 + i as u16 * 32,
                        chip,
                    }
                })
                .collect();
            let mut m = Machine::new(&MachineConfig { video, sids });
            m.mem.ram_mut()[0xc000..0xc003].copy_from_slice(&[0x4c, 0, 0xc0]);
            m.cpu.regs.pc = 0xc000;
            for chip in 0..2 {
                for (r, v) in [(0, 0xff), (1, 0xff), (4, 0x21), (5, 0), (6, 0xf0), (24, 15)] {
                    m.write_sid(chip, r, v);
                }
            }
            let mut frames = 0usize;
            for (end, ratio) in [
                (1000, 1.0 / 128.0),
                (2000, 0.713),
                (3000, 2.35),
                (4000, 8.0),
                (10000, 1.0),
            ] {
                m.sid_mut(0).set_live_clock(ratio);
                m.run(end - m.cycle());
                let out = m.take_audio();
                assert_eq!(
                    out[0].len(),
                    out[1].len(),
                    "mixed clocks may not discard surplus frames"
                );
                frames += out[0].len();
                assert_eq!(
                    frames,
                    (u128::from(end) * u128::from(rate) / u128::from(video.clock_hz())) as usize
                );
                assert_eq!(m.sid(0).output_diagnostics().samples, frames as u64);
                assert_eq!(m.sid(1).output_diagnostics().samples, frames as u64);
                assert!(out.iter().flatten().all(|v| v.is_finite()));
            }
            assert_ne!(m.sid(0).cycle(), m.sid(1).cycle());
        }
    }
}
