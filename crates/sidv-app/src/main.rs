//! `sidvicious`: realtime SID player running the SIDVicious emulation.
//!
//! Usage: `sidvicious [FILES_OR_FOLDERS...]` — paths given on the command line are
//! added to the playlist.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use eframe::egui;
use sidv_app::app::PlayerApp;

fn main() -> eframe::Result<()> {
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SIDVicious")
            .with_inner_size([1920.0, 1080.0])
            .with_maximized(true)
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("SIDVicious", options, Box::new(|_cc| Ok(Box::new(PlayerApp::new(files)))))
}
