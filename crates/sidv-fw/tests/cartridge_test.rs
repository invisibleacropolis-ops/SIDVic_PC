//! The emulated C64 MIDI cartridge: the serial line and the 6850 ACIA.

use sidv_fw::midi::cartridge::{Cartridge, CartridgeType, Interrupt};

const PAL: f64 = 985_248.0;
const RDRF: u8 = 0x01;
const FE: u8 = 0x10;
const OVRN: u8 = 0x20;
const IRQ: u8 = 0x80;

fn status(c: &mut Cartridge) -> u8 {
    let r = c.kind().registers();
    c.read(r.status)
}

fn data(c: &mut Cartridge) -> u8 {
    let r = c.kind().registers();
    c.read(r.rx)
}

/// Send `bytes` as the line takes them, reading the receiver every `every` cycles.
fn stream(c: &mut Cartridge, bytes: &[u8], every: u32, max_cycles: u32) -> (Vec<u8>, u8) {
    let (mut sent, mut got, mut flags) = (0, Vec::new(), 0);
    let mut t = 0;
    while t < max_cycles && got.len() < bytes.len() {
        while sent < bytes.len() && c.send(bytes[sent]) {
            sent += 1;
        }
        c.clock(every);
        t += every;
        loop {
            let s = status(c);
            flags |= s & (OVRN | FE);
            if s & RDRF == 0 {
                break;
            }
            got.push(data(c));
        }
    }
    (got, flags)
}

#[test]
fn stock_byte_takes_320_us() {
    let mut c = Cartridge::new(CartridgeType::Sequential, PAL);
    assert!(c.send(0x90));
    c.clock(315);
    assert_eq!(status(&mut c) & RDRF, 0, "not before 320 us");
    c.clock(1);
    assert_ne!(status(&mut c) & RDRF, 0, "by 320 us");
    assert_eq!(data(&mut c), 0x90);
    assert_eq!(status(&mut c) & RDRF, 0, "reading clears RDRF");
}

#[test]
fn each_type_has_its_registers() {
    for (kind, status_addr, rx_addr, irq) in [
        (CartridgeType::Sequential, 0xDE02, 0xDE03, Interrupt::Irq),
        (CartridgeType::Passport, 0xDE08, 0xDE09, Interrupt::Irq),
        (CartridgeType::Datel, 0xDE06, 0xDE07, Interrupt::Irq),
        (CartridgeType::Namesoft, 0xDE02, 0xDE03, Interrupt::Nmi),
        (CartridgeType::Maplin, 0xDF00, 0xDF01, Interrupt::None),
    ] {
        assert_eq!(kind.interrupt(), irq, "{kind:?}");
        let mut c = Cartridge::new(kind, PAL);
        c.send(0x42);
        c.clock(400);
        assert_ne!(c.read(status_addr) & RDRF, 0, "{kind:?} status");
        assert_eq!(c.read(rx_addr), 0x42, "{kind:?} data");
    }
    assert_eq!(CartridgeType::Datel.divide(), 64);
    assert_eq!(CartridgeType::Datel.stock_crystal_hz(), 2_000_000.0);
    assert_eq!(CartridgeType::Sequential.divide(), 16);
    assert_eq!(CartridgeType::Sequential.stock_crystal_hz(), 500_000.0);
}

#[test]
fn receive_interrupt() {
    let mut c = Cartridge::new(CartridgeType::Sequential, PAL);
    c.send(0x90);
    c.clock(400);
    assert_ne!(status(&mut c) & IRQ, 0);
    assert!(c.interrupt_pending());
    data(&mut c);
    assert!(!c.interrupt_pending());
    // Receive interrupt disabled (control bit 7 clear).
    c.write(0xDE00, 0x01);
    c.send(0x90);
    c.clock(400);
    assert!(!c.interrupt_pending());
    let mut m = Cartridge::new(CartridgeType::Maplin, PAL);
    m.send(0x90);
    m.clock(400);
    assert!(!m.interrupt_pending(), "Maplin has no interrupt line");
}

#[test]
fn overrun_at_stock_when_not_read() {
    let mut c = Cartridge::new(CartridgeType::Sequential, PAL);
    c.send(0x90);
    c.send(0x3C);
    c.clock(700);
    let s = status(&mut c);
    assert_ne!(s & OVRN, 0);
    assert_eq!(data(&mut c), 0x90, "the first byte stays, the second is lost");
    assert_eq!(status(&mut c) & (OVRN | RDRF), 0);
}

#[test]
fn stock_line_never_overruns_at_control_tick_reads() {
    let mut c = Cartridge::new(CartridgeType::Sequential, PAL);
    let bytes: Vec<u8> = (0..300).map(|i| (i % 128) as u8).collect();
    let (got, flags) = stream(&mut c, &bytes, 32, 200_000);
    assert_eq!(got, bytes);
    assert_eq!(flags, 0);
}

#[test]
fn crystal_x64_is_64_times_faster() {
    let mut c = Cartridge::new(CartridgeType::Sequential, PAL);
    c.set_crystal(32_000_000.0);
    c.send(0x90);
    c.clock(4);
    assert_eq!(status(&mut c) & RDRF, 0);
    c.clock(1);
    assert_ne!(status(&mut c) & RDRF, 0, "a byte in 4.9 cycles");
    data(&mut c);
    let bytes: Vec<u8> = (0..300).map(|i| (i % 128) as u8).collect();
    let (got, flags) = stream(&mut c, &bytes, 32, 20_000);
    assert_eq!(got, bytes, "the mutant receiver's FIFO keeps every byte");
    assert_eq!(flags, 0);
}

#[test]
fn unlimited_has_no_line_time() {
    let mut c = Cartridge::new(CartridgeType::Sequential, PAL);
    c.set_unlimited(true);
    for b in [0x90, 0x3C, 0x64] {
        assert!(c.send(b));
    }
    c.clock(1);
    let got: Vec<u8> = (0..3).map(|_| data(&mut c)).collect();
    assert_eq!(got, [0x90, 0x3C, 0x64]);
}

#[test]
fn master_reset_clears_the_receiver() {
    let mut c = Cartridge::new(CartridgeType::Sequential, PAL);
    c.send(0x90);
    c.clock(400);
    c.write(0xDE00, 0x03);
    assert_eq!(status(&mut c) & RDRF, 0);
    c.write(0xDE00, 0x81);
    c.send(0x91);
    c.clock(400);
    assert_eq!(data(&mut c), 0x91);
}

#[test]
fn a_full_line_refuses_bytes() {
    let mut c = Cartridge::new(CartridgeType::Sequential, PAL);
    let accepted = (0..300).filter(|_| c.send(0xF8)).count();
    assert_eq!(accepted, 256);
}
