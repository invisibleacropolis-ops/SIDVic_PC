//! Prints the MIDI CC/NRPN implementation chart tables from the parameter registry.

use sidv_fw::param::{self, Group, Kind};

fn group(g: Group) -> String {
    match g {
        Group::Osc(n) => format!("OSC {}", n + 1),
        Group::Filter => "Filter".into(),
        Group::Lfo(n) => format!("LFO {}", n + 1),
        Group::Play => "Play".into(),
        Group::Chip => "Chip".into(),
        Group::Env(n) => format!("Env {}", n + 1),
        Group::Matrix => "Matrix".to_string(),
    }
}

fn values(k: Kind) -> String {
    match k {
        Kind::Knob => String::new(),
        Kind::Switch => "off / on".into(),
        Kind::Choice(o) => o.join(", "),
    }
}

fn main() {
    let mut ccs: Vec<_> = param::all().filter(|i| i.cc.is_some()).collect();
    ccs.sort_by_key(|i| i.cc);
    println!("| CC | Section | Parameter | Range | NRPN | Values |");
    println!("|----|---------|-----------|-------|------|--------|");
    for i in ccs {
        println!("| CC {} | {} | {} | {}..{} | NRPN {}/{} | {} |", i.cc.unwrap_or(0), group(i.group), i.name, i.min, i.max, i.nrpn >> 7, i.nrpn & 0x7f, values(i.kind));
    }
    println!();
    println!("| NRPN | Section | Parameter | Range | Values |");
    println!("|------|---------|-----------|-------|--------|");
    for i in param::all().filter(|i| i.cc.is_none() && !param::is_matrix(i.id)) {
        println!("| {}/{} | {} | {} | {}..{} | {} |", i.nrpn >> 7, i.nrpn & 0x7f, group(i.group), i.name, i.min, i.max, values(i.kind));
    }
    // The Matrix: 64 slots x (Amount, Bias), one row each.
    println!("| 14/0..63 | Matrix | Slot 1-64 Amount | -127..127 |  |");
    println!("| 14/64..127 | Matrix | Slot 1-64 Bias | -64..64 | 0 centred, + above the knob, - below |");
}
