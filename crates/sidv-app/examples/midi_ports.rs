//! Lists the MIDI inputs `midir` sees (checks the hardware path).

use sidv_app::midi_io::{MidirSource, PortSource};

fn main() {
    let names = MidirSource.names();
    println!("{} MIDI input(s)", names.len());
    for n in names {
        println!("  {n}");
    }
}
