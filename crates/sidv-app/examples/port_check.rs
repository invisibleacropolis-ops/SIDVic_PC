//! Opens the SIDVicious port, sends it a note, a clock and a CC from a WinMM output
//! (as another app would), and prints what reaches the rack's queue.

use std::time::{Duration, Instant};

use sidv_app::engine::EngineCommand;
use sidv_app::virtual_port::VirtualPort;

fn direct_input(args: &[String]) -> bool {
    use sidv_app::midi_io::{MidirSource, PortSource, midi_channel};
    let list = args.iter().any(|arg| arg == "--list-inputs");
    let selected = args.iter().position(|arg| arg == "--input");
    if !list && selected.is_none() { return false; }
    let mut source = MidirSource;
    let names = source.names();
    println!("Actual WinMM inputs: {names:?}");
    if list { return true; }
    let name = selected.and_then(|index| args.get(index + 1)).expect("--input requires an exact input name; use --list-inputs");
    let (tx, mut rx) = midi_channel(4096);
    let connection = source.open(name, 0, tx).expect("open actual selected MIDI input");
    println!("Opened {name:?}; send MIDI to that input now (up to 45 seconds)");
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if let Ok(message) = rx.pop() {
            println!("Real MIDI received at {}us: {:?}", message.at_us, &message.data[..usize::from(message.len)]);
            break;
        }
        assert!(Instant::now() < deadline, "no actual MIDI received within 45 seconds");
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(connection);
    assert!(rx.is_abandoned(), "actual input connection must release its producer on close");
    println!("Actual input reception and connection close confirmed; no virtual endpoint was requested");
    true
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if direct_input(&args) { return; }
    let name = format!("SIDVicious check {}", std::process::id());
    let instance = format!("SIDVCHECK-{:08X}", std::process::id());
    let port = match VirtualPort::open_named(&name, &instance) {
        Ok(p) => p,
        Err(e) => {
            println!("Virtual endpoint creation failed: {e}");
            // A second real request must not accumulate another stuck worker.
            if args.iter().any(|arg| arg == "--check-pending") {
                let started = Instant::now();
                let second = match VirtualPort::open_named(&name, &instance) {
                    Ok(port) => { drop(port); panic!("unexpected second endpoint creation"); }
                    Err(error) => error,
                };
                assert!(second.contains("still outstanding"), "second creation result: {second}");
                assert!(started.elapsed() < Duration::from_secs(1));
                println!("Second actual creation request rejected without another worker: {second}");
            }
            std::process::exit(2);
        }
    };
    if std::env::args().any(|arg| arg == "--creation-only") {
        println!("actual virtual endpoint creation succeeded");
        port.close(Duration::from_secs(5)).expect("confirm native endpoint shutdown");
        println!("actual native endpoint shutdown confirmed");
        return;
    }
    let mut rx = None;
    port.attach(false, &mut |c| {
        if let EngineCommand::AttachInput { rx: r, .. } = c {
            rx = Some(r);
        }
    });
    let mut rx = rx.expect("attached");
    std::thread::sleep(Duration::from_millis(500));
    let out = midir::MidiOutput::new("port check").unwrap();
    let names: Vec<String> = out.ports().iter().filter_map(|p| out.port_name(p).ok()).collect();
    println!("WinMM outputs: {names:?}");
    let port_out = out.ports().into_iter().find(|p| out.port_name(p).is_ok_and(|n| n == name)).expect("diagnostic SIDVicious endpoint is listed");
    let mut conn = out.connect(&port_out, "port check").unwrap();
    for msg in [&[0x90u8, 60, 100][..], &[0xF8], &[0xB0, 102, 127]] {
        conn.send(msg).unwrap();
    }
    std::thread::sleep(Duration::from_millis(300));
    while let Ok(m) = rx.pop() {
        println!("received {:?}", &m.data[..usize::from(m.len)]);
    }
    // Actual WinMM -> service -> virtual UMP callback. This measures the host
    // transport stage, not physical DIN acquisition or audio-device latency.
    let mut sent = [0u64; 64];
    for (sequence, stamp) in sent.iter_mut().enumerate() {
        *stamp = sidv_app::midi_io::now_us();
        conn.send(&[0xb0, 102, sequence as u8]).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut latency = Vec::new();
    let mut seen = [false; 64];
    while latency.len() < 64 && Instant::now() < deadline {
        if let Ok(m) = rx.pop() {
            if m.len == 3 && m.data[..2] == [0xb0, 102] && usize::from(m.data[2]) < sent.len() {
                let sequence = usize::from(m.data[2]);
                assert!(!seen[sequence], "duplicate loopback packet");
                seen[sequence] = true;
                latency.push(m.at_us.checked_sub(sent[sequence]).expect("callback cannot precede send"));
            }
        } else { std::thread::sleep(Duration::from_millis(1)); }
    }
    assert_eq!(latency.len(), 64, "real loopback must deliver every packet");
    assert_eq!(port.dropped(), 0);
    latency.sort_unstable();
    println!("WinMM/service callback loopback: packets={}, dropped={}, min={}us p50={}us p95={}us max={}us range={}us; ingress=4096, send spacing=1ms; audio-device and physical-DIN latency unmeasured",
        latency.len(), port.dropped(), latency[0], latency[32], latency[60], latency[63], latency[63] - latency[0]);
    drop(conn);
    drop(rx);
    port.close(Duration::from_secs(5)).expect("confirm actual MIDI endpoint shutdown");
    println!("virtual endpoint shutdown confirmed");
}
