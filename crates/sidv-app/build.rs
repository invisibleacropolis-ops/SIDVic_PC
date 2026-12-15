//! Puts the app-local Windows MIDI Services API (`vendor/midi2`) next to the built
//! executables (the app, its tests and examples), where the `windows` crate finds it.

use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-changed=vendor/midi2");
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    // OUT_DIR = target/<profile>/build/<crate>-<hash>/out
    let Some(profile) = out.ancestors().nth(3) else { return };
    let vendor = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir")).join("vendor").join("midi2");
    for dir in [profile.to_path_buf(), profile.join("deps"), profile.join("examples")] {
        let _ = std::fs::create_dir_all(&dir);
        for file in ["Windows.Devices.Midi2.dll", "Windows.Devices.Midi2.pri"] {
            let _ = std::fs::copy(vendor.join(file), dir.join(file));
        }
    }
}
