//! VIC-II raster stub: frame timing, raster IRQ, acknowledge, raster reads.

use sidv_c64::vic::{Vic, VideoStandard};

const STANDARDS: [VideoStandard; 2] = [VideoStandard::Pal, VideoStandard::Ntsc];

#[test]
fn standard_constants() {
    assert_eq!(VideoStandard::Pal.clock_hz(), 985_248);
    assert_eq!(VideoStandard::Ntsc.clock_hz(), 1_022_727);
    assert_eq!(VideoStandard::Pal.lines(), 312);
    assert_eq!(VideoStandard::Ntsc.lines(), 263);
    assert_eq!(VideoStandard::Pal.cycles_per_line(), 63);
    assert_eq!(VideoStandard::Ntsc.cycles_per_line(), 65);
    assert_eq!(VideoStandard::Pal.cycles_per_frame(), 19_656);
    assert_eq!(VideoStandard::Ntsc.cycles_per_frame(), 17_095);
}

#[test]
fn pal_and_ntsc_badlines_drive_ba_then_aec_on_real_raster_cycles() {
    for std in STANDARDS {
        let mut vic = Vic::new(std);
        vic.write(0x11, 0x1b); // DEN with YSCROLL=3, first bad line $33.
        for _ in 0..(0x33 * u32::from(std.cycles_per_line())) {
            vic.tick();
        }
        assert_eq!(vic.raster(), (0x33, 0));
        for cycle in 1..=std.cycles_per_line() {
            vic.tick();
            assert_eq!(vic.raster().1, cycle % std.cycles_per_line());
            assert_eq!(vic.cpu_ready(), !(12..=54).contains(&cycle), "{std:?} BA cycle {cycle}");
            assert_eq!(vic.cpu_bus_owned(), !(15..=54).contains(&cycle), "{std:?} AEC cycle {cycle}");
        }
    }
}

#[test]
fn den_latch_and_midline_yscroll_changes_control_bus_takeover() {
    let mut vic = Vic::new(VideoStandard::Pal);
    // DEN first asserted after line $30: no badline this frame.
    for _ in 0..(0x31 * 63) {
        vic.tick();
    }
    vic.write(0x11, 0x1b);
    for _ in 0..(0x33 - 0x31) * 63 + 55 {
        vic.tick();
        assert!(vic.cpu_ready());
    }
    // Next frame, latch DEN on $30 and switch YSCROLL during $33.
    for _ in 0..(VideoStandard::Pal.cycles_per_frame() - (0x33 * 63 + 55) + 0x33 * 63 + 19) {
        vic.tick();
    }
    assert_eq!(vic.raster(), (0x33, 19));
    vic.write(0x11, 0x18); // YSCROLL 0: no badline on $33.
    vic.tick();
    assert!(vic.cpu_ready());
    vic.write(0x11, 0x1b); // YSCROLL 3: BA starts on next cycle.
    for cycle in 21..=24 {
        vic.tick();
        assert!(!vic.cpu_ready(), "BA cycle {cycle}");
        assert_eq!(vic.cpu_bus_owned(), cycle < 24, "AEC cycle {cycle}");
    }
    vic.write(0x11, 0x18); // Cancel the condition before the end of the line.
    vic.tick();
    assert!(vic.cpu_ready());
    assert!(vic.cpu_bus_owned());
}

#[test]
fn sprite_zero_dma_uses_source_cycle_slots_for_21_or_42_lines() {
    for std in STANDARDS {
        for expanded in [false, true] {
            let mut vic = Vic::new(std);
            vic.write(0x01, 20); // Sprite 0 Y, sampled near the end of line 20.
            vic.write(0x15, 1);
            vic.write(0x17, u8::from(expanded));
            let mut held = Vec::new();
            let mut taken = Vec::new();
            for _ in 0..(100 * u32::from(std.cycles_per_line())) {
                vic.tick();
                if !vic.cpu_ready() {
                    held.push(vic.raster());
                }
                if !vic.cpu_bus_owned() {
                    taken.push(vic.raster());
                }
            }
            let start = if std == VideoStandard::Pal { 55 } else { 56 };
            assert_eq!(held.first().copied(), Some((20, start)), "{std:?}/{expanded}");
            assert_eq!(held.len(), if expanded { 210 } else { 105 }, "{std:?}/{expanded}");
            assert!(held.iter().filter(|&&(line, _)| line == 20).count() == 5);
            assert_eq!(taken.iter().filter(|&&(line, _)| line == 20).copied().collect::<Vec<_>>(), vec![(20, start + 3), (20, start + 4)]);
        }
    }
}

#[test]
fn sprite_dma_wraps_raster_boundary_at_documented_pal_ntsc_slots() {
    for (std, slots) in [
        (VideoStandard::Pal, [(0, 55), (3, 61), (7, 6)]),
        (VideoStandard::Ntsc, [(0, 56), (3, 62), (7, 5)]),
    ] {
        for (sprite, start) in slots {
            let mut vic = Vic::new(std);
            vic.write(2 * sprite + 1, 20);
            vic.write(0x15, 1 << sprite);
            let mut held = Vec::new();
            for _ in 0..(21 * u32::from(std.cycles_per_line()) + 11) {
                vic.tick();
                if !vic.cpu_ready() {
                    held.push(vic.raster());
                }
            }
            let first = if sprite == 7 { (21, start) } else { (20, start) };
            assert_eq!(held.first().copied(), Some(first), "{std:?} sprite {sprite}");
            assert_eq!(held.len(), 5, "{std:?} sprite {sprite}: first DMA window");
            if sprite == 3 {
                let last = if std == VideoStandard::Pal { 2 } else { 1 };
                assert_eq!(held.last().copied(), Some((21, last)), "{std:?} sprite 3 wraps");
            }
        }
    }
}

#[test]
fn frame_lengths() {
    for (std, expect) in [
        (VideoStandard::Pal, 19_656u32),
        (VideoStandard::Ntsc, 17_095),
    ] {
        let mut vic = Vic::new(std);
        assert_eq!(vic.raster(), (0, 0));
        let mut ticks = 0u32;
        let mut line_changes = 0u32;
        loop {
            let before = vic.raster().0;
            vic.tick();
            ticks += 1;
            if vic.raster().0 != before {
                line_changes += 1;
            }
            if vic.raster() == (0, 0) {
                break;
            }
        }
        assert_eq!(ticks, expect, "{std:?}");
        assert_eq!(line_changes, u32::from(std.lines()), "{std:?}");
    }
}

#[test]
fn raster_irq_fires_once_per_frame() {
    for std in STANDARDS {
        let frame = std.cycles_per_frame();
        let mut vic = Vic::new(std);
        vic.write(0x12, 100);
        vic.write(0x1A, 0x01);
        let mut rises: Vec<u32> = Vec::new();
        let mut prev = vic.interrupt();
        for t in 1..=(4 * frame) {
            vic.tick();
            let now = vic.interrupt();
            if now && !prev {
                rises.push(t);
                vic.write(0x19, 0x01); // acknowledge
                assert!(!vic.interrupt());
            }
            prev = vic.interrupt();
        }
        assert_eq!(rises.len(), 4, "{std:?}: {rises:?}");
        for w in rises.windows(2) {
            assert_eq!(w[1] - w[0], frame, "{std:?}");
        }
        // Line 100, cycle 0: 100 lines of cycles_per_line() ticks in.
        assert_eq!(rises[0], 100 * u32::from(std.cycles_per_line()));
    }
}

#[test]
fn unacknowledged_irq_stays_high() {
    let mut vic = Vic::new(VideoStandard::Pal);
    vic.write(0x12, 10);
    vic.write(0x1A, 0x01);
    for _ in 0..(2 * VideoStandard::Pal.cycles_per_frame()) {
        vic.tick();
    }
    assert!(vic.interrupt());
}

#[test]
fn disabled_mask_latches_but_does_not_interrupt() {
    let mut vic = Vic::new(VideoStandard::Pal);
    vic.write(0x12, 10);
    for _ in 0..(11 * 63) {
        vic.tick();
    }
    assert!(!vic.interrupt());
    assert_eq!(vic.read(0x19), 0x71); // latch set, no enabled latch, bit 7 clear
    vic.write(0x1A, 0x01);
    assert!(vic.interrupt());
    assert_eq!(vic.read(0x19), 0xF1);
}

#[test]
fn line_zero_compare_fires_at_cycle_one() {
    // The PSID driver programs $D012 = 0, $D011 = $1B.
    for std in STANDARDS {
        let mut vic = Vic::new(std);
        vic.write(0x11, 0x1B);
        vic.write(0x12, 0x00);
        vic.write(0x1A, 0x01);
        assert!(!vic.interrupt());
        vic.tick();
        assert_eq!(vic.raster(), (0, 1));
        assert!(vic.interrupt());
        vic.write(0x19, 0xFF);
        assert!(!vic.interrupt());
        // Exactly one frame later it fires again, not before.
        for _ in 0..(std.cycles_per_frame() - 1) {
            vic.tick();
            assert!(!vic.interrupt());
        }
        vic.tick();
        assert!(vic.interrupt(), "{std:?}: next frame");
    }
}

#[test]
fn ack_clears() {
    let mut vic = Vic::new(VideoStandard::Pal);
    vic.write(0x12, 5);
    vic.write(0x1A, 0x01);
    for _ in 0..(5 * 63) {
        vic.tick();
    }
    assert!(vic.interrupt());
    assert_eq!(vic.read(0x19), 0xF1);
    vic.write(0x19, 0x01);
    assert!(!vic.interrupt());
    assert_eq!(vic.read(0x19), 0x70);
}

#[test]
fn ack_only_clears_written_bits() {
    let mut vic = Vic::new(VideoStandard::Pal);
    vic.write(0x12, 5);
    vic.write(0x1A, 0x01);
    for _ in 0..(5 * 63) {
        vic.tick();
    }
    vic.write(0x19, 0x0E); // other bits: raster bit stays latched
    assert!(vic.interrupt());
}

#[test]
fn raster_reads() {
    let mut vic = Vic::new(VideoStandard::Pal);
    vic.write(0x11, 0x1B); // stored low bits, compare bit 8 = 0
    for line in 0..312u16 {
        for _ in 0..63 {
            let (l, _) = vic.raster();
            assert_eq!(l, line);
            assert_eq!(vic.read(0x12), (line & 0xFF) as u8);
            assert_eq!(vic.read(0x11) & 0x80, if line >= 256 { 0x80 } else { 0 });
            assert_eq!(vic.read(0x11) & 0x7F, 0x1B);
            vic.tick();
        }
    }
    assert_eq!(vic.raster(), (0, 0));
}

#[test]
fn compare_line_above_255_uses_d011_bit7() {
    let mut vic = Vic::new(VideoStandard::Pal);
    vic.write(0x11, 0x9B); // compare bit 8
    vic.write(0x12, 0x10); // compare line 272
    vic.write(0x1A, 0x01);
    for _ in 0..(271 * 63 + 62) {
        vic.tick();
    }
    assert!(!vic.interrupt());
    vic.tick();
    assert_eq!(vic.raster(), (272, 0));
    assert!(vic.interrupt());
    // Writing $D011 bit 7 does not change the current raster.
    assert_eq!(vic.read(0x11) & 0x80, 0x80);
}

#[test]
fn compare_line_beyond_frame_never_fires() {
    let mut vic = Vic::new(VideoStandard::Ntsc); // 263 lines
    vic.write(0x11, 0x80);
    vic.write(0x12, 0xFF); // line 511
    vic.write(0x1A, 0x01);
    for _ in 0..(3 * VideoStandard::Ntsc.cycles_per_frame()) {
        vic.tick();
    }
    assert!(!vic.interrupt());
}

#[test]
fn other_registers_read_back() {
    let mut vic = Vic::new(VideoStandard::Pal);
    vic.write(0x20, 0x0E);
    vic.write(0x00, 0x55);
    assert_eq!(vic.read(0x20), 0x0E);
    assert_eq!(vic.read(0x00), 0x55);
    // Register index is taken modulo 64.
    vic.write(0x40 + 0x21, 0x06);
    assert_eq!(vic.read(0x21), 0x06);
}
