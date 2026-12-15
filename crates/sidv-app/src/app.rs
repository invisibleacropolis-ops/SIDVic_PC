//! The SIDVicious 16-bit pixel-art console window: Layout C Synth dashboard,
//! full-height Tracker Tables, dedicated Engineering Chip Lab, `.sid` Player,
//! Chip Debugger / MIDI Map / Log, consolidated submenus (`[MIDI/IO]`, `[RACK]`,
//! `[LOOK]`, `[LIBRARY]`), and the persistent RECON-style bottom telemetry &
//! dual-channel oscilloscope deck.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Sense, Vec2};
use sidv_c64::{TuneEvent, VideoStandard};
use sidv_cli::script::Variant;
use sidv_fw::midi::cartridge::CartridgeType;
use sidv_fw::os::rack::Binding;

use crate::audio::AudioOutput;
use crate::debug;
use crate::engine::{Engine, EngineCommand, Loaded, NowPlaying, Snapshot};
use crate::knob;
use crate::midi_bar::{MidiBar, any_midi_activity, clock_source, midi_bar};
use crate::midi_io::MidiInputs;
use crate::pixel::{self, LookConfig, LookPreset, Palette, PixelScale};
use crate::playlist::Playlist;
use crate::setup::{SavedClock, SavedInput, Setup};
use crate::synth::{Action, PatchBarAction, Synth};
use crate::theme::{caption, hslider_f32, px_btn, px_btn_colored, px_label, px_panel, px_well};
use crate::virtual_port::{PortStatus, VirtualPort};

/// Chip-model override choices for tune playback.
const MODELS: [(Option<&str>, &str); 4] = [
    (None, "Tune's own model"),
    (Some("6581-ekv"), "6581 (EKV filter)"),
    (Some("6581-spline"), "6581 (spline filter)"),
    (Some("8580"), "8580"),
];

/// The app's top-level console pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Synth,
    Tables,
    ChipLab,
    Player,
    Debug,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Popover {
    Midi,
    Rack,
    Look,
    Help,
}

pub struct PlayerApp {
    engine: Arc<Mutex<Engine>>,
    telemetry: Arc<Mutex<Snapshot>>,
    controller: Option<crate::engine::Controller>,
    rate: u32,
    _stream: Option<cpal::Stream>,
    tab: Tab,
    popover: Option<Popover>,
    look: LookConfig,
    synth: Synth,
    debug_sid: usize,
    // Player
    playlist: Playlist,
    current: Option<usize>,
    selected: Option<usize>,
    now_playing: Option<NowPlaying>,
    variant: Option<Variant>,
    volume: f32,
    song_length: u32,
    auto_advance: bool,
    // Log
    started: Instant,
    log: Vec<String>,
    /// `SIDV_SCREENSHOT=<file.png>`: save a screenshot of the window and exit.
    screenshot: Option<PathBuf>,
    frames: u64,
    // MIDI
    midi: MidiInputs,
    saved_inputs: Option<Vec<SavedInput>>,
    midi_clock: SavedClock,
    cartridge: (CartridgeType, f64, bool),
    bindings: Vec<Binding>,
    port: PortStatus,
    port_unlimited: bool,
    library: crate::library_ui::LibraryUi,
    target_return: Option<Tab>,
    picker_preview: bool,
}

fn mmss(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

fn describe_event(e: &TuneEvent) -> String {
    match e {
        TuneEvent::InitReturned { .. } => "init returned".into(),
        TuneEvent::InitDidNotReturn { after_frames } => {
            format!("init still running after {after_frames} frames (normal for RSID tunes)")
        }
        TuneEvent::Jammed { pc, .. } => format!("CPU jammed at ${pc:04X}"),
        TuneEvent::PlayOverrun { frames } => format!("play routine overran {frames} frames"),
    }
}

fn emit_into(controller: &mut Option<crate::engine::Controller>, c: EngineCommand) {
    if let Some(p) = controller.as_mut() {
        let _ = p.push(c);
    }
}

impl PlayerApp {
    pub fn new(files: Vec<PathBuf>) -> Self {
        let mut log = Vec::new();
        let (rate, output) = match AudioOutput::probe() {
            Ok(out) => (out.sample_rate, Some(out)),
            Err(e) => {
                log.push(format!("No audio output: {e}"));
                (48_000, None)
            }
        };
        let mut eng = Engine::new(rate);
        let controller = eng.take_controller();
        let telemetry = eng.telemetry();
        let engine = Arc::new(Mutex::new(eng));
        let stream = output.and_then(|out| {
            let shared = Arc::clone(&engine);
            match out.start_stereo(move |buf| match shared.try_lock() {
                Ok(mut e) => e.fill_stereo(buf),
                Err(_) => buf.fill([0.0, 0.0]),
            }) {
                Ok(s) => Some(s),
                Err(e) => {
                    log.push(format!("Could not start audio: {e}"));
                    None
                }
            }
        });
        let mut playlist = Playlist::default();
        playlist.add_paths(files);
        let screenshot = std::env::var_os("SIDV_SCREENSHOT").map(PathBuf::from);
        let mut look = if screenshot.is_none() { LookConfig::load() } else { LookConfig::default() };
        if let Ok(name) = std::env::var("SIDV_LOOK")
            && let Some(preset) = LookConfig::from_env_name(&name)
        {
            look = preset;
        }
        let popover = match std::env::var("SIDV_POPOVER").map(|s| s.to_ascii_lowercase()).as_deref() {
            Ok("midi") => Some(Popover::Midi),
            Ok("rack") => Some(Popover::Rack),
            Ok("look") => Some(Popover::Look),
            Ok("help") => Some(Popover::Help),
            _ => None,
        };
        let mut app = Self {
            engine,
            telemetry,
            controller,
            rate,
            _stream: stream,
            tab: Tab::Synth,
            popover,
            look,
            synth: Synth::default(),
            debug_sid: 0,
            playlist,
            current: None,
            selected: None,
            now_playing: None,
            variant: None,
            volume: 0.8,
            song_length: 180,
            auto_advance: true,
            started: Instant::now(),
            log,
            screenshot,
            frames: 0,
            midi: MidiInputs::new(),
            saved_inputs: Some(Vec::new()),
            midi_clock: SavedClock::Internal(120.0),
            cartridge: Setup::default().cartridge,
            bindings: Vec::new(),
            port: PortStatus::Off,
            port_unlimited: false,
            library: crate::library_ui::LibraryUi::default(),
            target_return: None,
            picker_preview: std::env::var_os("SIDV_PICKER").is_some(),
        };
        match std::env::var("SIDV_LIBRARY").as_deref() {
            Ok("1") => app.library.open = true,
            Ok(name) => app.library.select(name),
            Err(_) => {}
        }
        if app.screenshot.is_none() {
            app.port = PortStatus::standalone();
            match Setup::try_load_from(&Setup::path()) {
                Ok(s) => {
                    app.saved_inputs = Some(s.inputs);
                    app.midi_clock = s.clock;
                    app.cartridge = s.cartridge;
                    app.bindings = s.bindings;
                    app.synth.layout = s.layout;
                    for (i, p) in s.patches.into_iter().enumerate().take(app.synth.patches.len()) {
                        app.synth.patches[i] = p;
                    }
                }
                Err(error) => {
                    if Setup::path().exists() {
                        app.log.push(format!("Saved setup rejected: {error}"));
                    }
                }
            }
        } else {
            app.saved_inputs = None;
        }
        if matches!(app.port, PortStatus::Off)
            && matches!(&app.midi_clock, SavedClock::Input(name) if name == VirtualPort::NAME)
        {
            app.midi_clock = SavedClock::Internal(120.0);
            app.log.push("Saved clock used deferred bridge; using internal 120 BPM.".into());
        }
        match std::env::var("SIDV_TAB").map(|t| t.to_ascii_lowercase()).as_deref() {
            Ok("tables") => app.tab = Tab::Tables,
            Ok("chiplab" | "analysis") => app.tab = Tab::ChipLab,
            Ok("player") => app.tab = Tab::Player,
            Ok("debug") => app.tab = Tab::Debug,
            _ => {}
        }
        if std::env::var_os("SIDV_DEMO").is_some() {
            if std::env::var("SIDV_CHIPS").is_ok_and(|n| n == "4") {
                app.synth.set_chip_count(4);
                app.synth.add_slot();
                for c in 1..4 {
                    app.synth.toggle_chip(1, c);
                }
                app.synth.patches[1].poly = true;
                app.synth.slot = 0;
            }
            for (t, k) in [(0, 0), (1, 3), (2, 6)] {
                app.synth.apply_template(t, k);
            }
            let p = &mut app.synth.patches[0];
            p.filter.env_depth = 90;
            p.filter.lfo_depth = 60;
            p.lfo[0].sample_hold = 6;
            p.env[0] = sidv_fw::os::patch::ModEnv {
                depth: 90,
                attack: 10,
                decay: 50,
                sustain: 40,
                release: 60,
                dest: Some(sidv_fw::param::ParamId(96)),
                ..Default::default()
            };
            p.lfo[0].dest = Some(sidv_fw::param::ParamId(288));
            p.lfo[0].amount = 40;
            use sidv_fw::os::modulation::{MatrixSlot, ModSource};
            p.matrix[0] = MatrixSlot { source: Some(ModSource::Lfo(1)), amount: 50, dest: Some(sidv_fw::param::ParamId(16)), ..MatrixSlot::EMPTY };
            p.matrix[1] = MatrixSlot { source: Some(ModSource::Velocity), via: Some(ModSource::ModWheel), amount: 70, bias: 64, dest: Some(sidv_fw::param::ParamId(96)), ..MatrixSlot::EMPTY };
            p.matrix[2] = MatrixSlot { source: Some(ModSource::Note), amount: -40, bias: -64, dest: Some(sidv_fw::param::ParamId(97)), ..MatrixSlot::EMPTY };
        }
        if let Some(n) = std::env::var("SIDV_TARGET").ok().and_then(|n| n.parse::<usize>().ok()) {
            let k = n.clamp(1, 64) - 1;
            let p = &mut app.synth.patches[app.synth.slot];
            if !p.matrix[k].in_use() {
                p.matrix[k].source = Some(sidv_fw::os::modulation::ModSource::Lfo(0));
            }
            let m = p.matrix[k];
            let colour = m.source.map_or(crate::theme::GLOBAL, crate::modview::source_colour);
            app.synth.learn.mods.start(crate::modview::TargetFor::Matrix(k as u8), colour, f32::from(m.bias) / 64.0, 1.0, m.amount, format!("Slot {}", k + 1));
        }
        if let Some(n) = std::env::var("SIDV_SLOT").ok().and_then(|n| n.parse::<usize>().ok()) {
            app.synth.slot = n.clamp(1, 8) - 1;
        }
        if let Some(n) = std::env::var("SIDV_CHIPS").ok().and_then(|n| n.parse().ok()) {
            app.synth.set_chip_count(n);
        }
        if let Some(ohms) = std::env::var("SIDV_BOARD").ok().and_then(|n| n.parse().ok()) {
            app.synth.chips[0].board.load_ohms = ohms;
        }
        if let Ok(spec) = std::env::var("SIDV_CIRCUIT") {
            let slot = &mut app.synth.chips[0];
            for (key, value) in spec.split(',').filter_map(|kv| kv.split_once('=')) {
                match (key, value.parse::<f64>()) {
                    ("cap", Ok(v)) => {
                        slot.circuit.mos6581.cap = v;
                        slot.circuit.mos6581.cap2 = v;
                    }
                    ("cap2", Ok(v)) => {
                        slot.circuit.mos6581.cap2 = v;
                        slot.link_caps = false;
                    }
                    ("vdd", Ok(v)) => slot.circuit.mos6581.vdd = v,
                    ("bend", Ok(v)) => slot.circuit.clock_bend = v,
                    ("drive", Ok(v)) => slot.circuit.res_drive = v,
                    ("dac", Ok(v)) => {
                        let model = sidv_core::ChipModel::Mos6581;
                        slot.dac = Some(sidv_core::DacParams { r2r_ratio: v, ..sidv_core::DacParams::for_model(model) });
                    }
                    _ => {}
                }
            }
        }
        app.log(format!("Audio output {rate} Hz"));
        std::thread::spawn(move || {
            let mut cfg = sidv_core::ChipConfig::new(sidv_core::ChipModel::Mos6581);
            cfg.sample_freq = rate;
            sidv_core::prepare_reconstruction(&cfg);
        });
        app.start_rack();
        app
    }

    fn log(&mut self, msg: impl Into<String>) {
        let t = self.started.elapsed().as_secs_f64();
        self.log.push(format!("[{t:6.1}s] {}", msg.into()));
        if self.log.len() > 500 {
            self.log.remove(0);
        }
    }

    fn engine(&self) -> MutexGuard<'_, Engine> {
        self.engine.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn snapshot(&self) -> Snapshot {
        self.telemetry
            .lock()
            .map(|mut s| {
                let snap = s.clone();
                s.changes.clear();
                snap
            })
            .unwrap_or_default()
    }

    fn setup(&self) -> Setup {
        Setup {
            inputs: self.midi.saved(),
            clock: self.midi_clock.clone(),
            cartridge: self.cartridge,
            layout: self.synth.layout,
            bindings: self.bindings.clone(),
            patches: self.synth.patches.clone(),
        }
    }

    fn attach_midi(&mut self) {
        let ctl = &mut self.controller;
        let mut emit = |c| emit_into(ctl, c);
        match self.saved_inputs.take() {
            Some(saved) => self.midi.restore(&saved, &mut emit),
            None => self.midi.reopen(&mut emit),
        }
        if let PortStatus::Open(p) = &self.port {
            p.attach(self.port_unlimited, &mut emit);
        }
        let (kind, crystal_hz, wide) = self.cartridge;
        emit(EngineCommand::Cartridge { kind, crystal_hz, wide });
        emit(EngineCommand::ClockSource(clock_source(&self.midi_clock, &self.midi, &self.port)));
        emit(EngineCommand::SetBindings(Box::new(self.bindings.clone())));
    }

    fn start_rack(&mut self) {
        match self.synth.try_build_rack(self.rate) {
            Ok(rack) => self.install_rack(rack),
            Err(error) => {
                self.synth.configuration_error = Some(error.to_string());
                self.log(error.to_string());
            }
        }
    }

    fn install_rack(&mut self, rack: crate::engine::Rack) {
        {
            let mut e = self.engine();
            e.set_volume(self.volume);
            e.start_rack(rack);
        }
        self.current = None;
        self.now_playing = None;
        let ctl = &mut self.controller;
        self.synth.resend_all(|c| emit_into(ctl, c));
        if self.screenshot.is_none() {
            self.attach_midi();
        }
        let n = self.synth.chips.len();
        let video = if self.synth.video == VideoStandard::Pal { "PAL" } else { "NTSC" };
        self.log(format!("Live rack: {n}x SID {video}"));
    }

    fn apply_pixel_scale(&self, ctx: &egui::Context) {
        let native = ctx.native_pixels_per_point().unwrap_or(1.0).max(0.5);
        let cur_ppp = ctx.pixels_per_point();
        let rect = ctx.screen_rect();
        let phys_w = rect.width() * cur_ppp;
        let phys_h = rect.height() * cur_ppp;
        let target_ppp = match self.look.scale {
            PixelScale::X2 => 2.0,
            PixelScale::X15 => 1.5,
            PixelScale::X1 => 1.0,
            PixelScale::Auto => {
                if phys_w >= 1900.0 && phys_h >= 1000.0 {
                    2.0
                } else if phys_w >= 1400.0 && phys_h >= 750.0 {
                    1.5
                } else {
                    (phys_w / 960.0).min(phys_h / 500.0).clamp(1.0, 2.0)
                }
            }
        };
        let target_zoom = (target_ppp / native).clamp(0.5, 4.0);
        if (ctx.zoom_factor() - target_zoom).abs() > 0.005 {
            ctx.set_zoom_factor(target_zoom);
        }
    }

    // ---- Player ----

    fn play(&mut self, index: usize, song: Option<u16>) {
        let Some(entry) = self.playlist.entries().get(index) else { return };
        let path = entry.path.clone();
        match Loaded::load(&path, song, self.variant, self.rate) {
            Ok(loaded) => {
                self.synth.all_notes_off(|_| {});
                let np = {
                    let mut e = self.engine();
                    e.set_volume(self.volume);
                    e.start(loaded);
                    e.now_playing()
                };
                self.current = Some(index);
                self.selected = Some(index);
                if let Some(np) = &np {
                    self.log(format!("Playing {} - {} ({}/{})", np.author, np.name, np.song, np.songs));
                }
                self.now_playing = np;
            }
            Err(err) => self.log(format!("{err:#}")),
        }
    }

    fn stop(&mut self) {
        self.engine().stop();
        self.current = None;
        self.now_playing = None;
    }

    fn next(&mut self) {
        match self.playlist.next_index(self.current) {
            Some(i) => self.play(i, None),
            None => self.stop(),
        }
    }

    fn prev(&mut self) {
        if let Some(i) = self.playlist.prev_index(self.current) {
            self.play(i, None);
        }
    }

    fn change_song(&mut self, delta: i32) {
        let Some(np) = &self.now_playing else { return };
        let song = (i32::from(np.song) + delta).clamp(1, i32::from(np.songs)) as u16;
        if song != np.song
            && let Some(i) = self.current
        {
            self.play(i, Some(song));
        }
    }

    fn toggle_play(&mut self, paused: bool) {
        if self.now_playing.is_some() {
            self.engine().set_paused(!paused);
        } else if let Some(i) = self.selected.or(self.playlist.next_index(None)) {
            self.play(i, None);
        }
    }

    fn add_files(&mut self, paths: Vec<PathBuf>) {
        let before = self.playlist.rejected().len();
        let added = self.playlist.add_paths(paths);
        let rejected: Vec<String> = self.playlist.rejected()[before..].to_vec();
        self.log(format!("Added {added} tune(s)"));
        for r in rejected {
            self.log(format!("Skipped {r}"));
        }
    }

    // ---- Top Command Bar ----

    fn top_bar(&mut self, ui: &mut egui::Ui, snap: &Snapshot, p: Palette) {
        let full_w = ui.available_width();
        let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(full_w, 22.0), Sense::hover());
        let painter = ui.painter_at(bar_rect);
        pixel::px_rect(&painter, bar_rect.left(), bar_rect.top(), bar_rect.width(), bar_rect.height(), p.hdr_bg);
        pixel::px_rect(&painter, bar_rect.left(), bar_rect.bottom() - 2.0, bar_rect.width(), 1.0, p.bevel_outer);
        pixel::px_rect(&painter, bar_rect.left(), bar_rect.bottom() - 1.0, bar_rect.width(), 1.0, p.bevel_hi);

        // C64 5-stripe rainbow badge + Title
        pixel::draw_c64_badge(&painter, Pos2::new(bar_rect.left() + 4.0, bar_rect.top() + 3.0), p);
        pixel::draw_text(&painter, Pos2::new(bar_rect.left() + 20.0, bar_rect.top() + 3.0), "SIDVICIOUS", p.tx_hi, 5, true);
        pixel::draw_text(&painter, Pos2::new(bar_rect.left() + 20.0, bar_rect.top() + 12.0), "6581/8580", p.cyan, 4, false);
        pixel::px_rect(&painter, bar_rect.left() + 84.0, bar_rect.top() + 3.0, 1.0, 14.0, p.bevel_mid);

        let nav_rect = egui::Rect::from_min_max(Pos2::new(bar_rect.left() + 89.0, bar_rect.top() + 2.0), Pos2::new(bar_rect.right() - 4.0, bar_rect.bottom() - 3.0));
        let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(nav_rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        bar_ui.spacing_mut().item_spacing = Vec2::new(3.0, 0.0);

        for (t, lbl, w) in [
            (Tab::Synth, "SYNTH", 44.0),
            (Tab::Tables, "TABLES", 48.0),
            (Tab::ChipLab, "CHIP LAB", 56.0),
            (Tab::Player, "PLAYER", 48.0),
            (Tab::Debug, "DEBUG", 42.0),
        ] {
            if px_btn(&mut bar_ui, Vec2::new(w, 15.0), lbl, self.tab == t, p.cyan, 5).clicked() {
                self.tab = t;
            }
        }

        // Right-aligned Submenu Triggers: [MIDI/IO] [RACK] VOL [LOOK] [2X] [?]
        bar_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            if px_btn(ui, Vec2::new(18.0, 15.0), "?", self.popover == Some(Popover::Help), p.cyan, 4)
                .on_hover_text("Shortcuts & quick help")
                .clicked()
            {
                self.toggle_popover(Popover::Help);
            }
            if px_btn(ui, Vec2::new(30.0, 15.0), self.look.scale.label(), true, p.cyan, 4)
                .on_hover_text("Cycle integer pixel scaling: AUTO / 2X / 1.5X / 1X")
                .clicked()
            {
                self.look.scale = self.look.scale.next();
            }
            if px_btn_colored(ui, Vec2::new(38.0, 15.0), "LOOK", self.popover == Some(Popover::Look), p.cyan, p.cyan, 4)
                .on_hover_text("16-bit color scheme presets & variable Hue/Sat/Scanline sliders")
                .clicked()
            {
                self.toggle_popover(Popover::Look);
            }
            if hslider_f32(ui, 44.0, &mut self.volume, 0.0, 1.0, 0.8, p.cyan, "Master output volume").changed() {
                let v = self.volume;
                self.engine().set_volume(v);
            }
            caption(ui, "VOL", p.tx_dim);

            // RACK status & submenu button
            let wanted = (self.synth.chips.len(), self.synth.video);
            let (rack_col, rack_lbl) = match snap.rack {
                Some(r) if r == wanted => (p.mint, format!("  RACK {}×SID {} ▾", wanted.0, if wanted.1 == VideoStandard::Pal { "PAL" } else { "NTSC" })),
                Some(_) => (p.env, format!("  RACK {}×SID* ▾", wanted.0)),
                None => (p.tx_dim, "  RACK STOPPED ▾".into()),
            };
            let rw = (pixel::text_width(&rack_lbl, 4) + 12.0).max(96.0);
            let rack_r = px_btn_colored(ui, Vec2::new(rw, 15.0), &rack_lbl, self.popover == Some(Popover::Rack), rack_col, rack_col, 4)
                .on_hover_text("Rack config: chip count (1-8), PAL/NTSC, Start/Restart & Stereo Console Mixer");
            pixel::px_rect(ui.painter(), rack_r.rect.left() + 4.0, rack_r.rect.top() + 5.0, 4.0, 5.0, if self.popover == Some(Popover::Rack) { p.bevel_outer } else { rack_col });
            if rack_r.clicked() {
                self.toggle_popover(Popover::Rack);
            }

            // MIDI/IO + BPM submenu button
            let bpm = match self.midi_clock {
                SavedClock::Internal(b) => b,
                SavedClock::Input(_) => snap.beat.tempo * 60.0,
            };
            let midi_lbl = format!("  MIDI/IO · {:.0} BPM ▾", bpm);
            let mw = (pixel::text_width(&midi_lbl, 4) + 12.0).max(114.0);
            let midi_lit = any_midi_activity(ui.ctx(), snap);
            let midi_r = px_btn_colored(ui, Vec2::new(mw, 15.0), &midi_lbl, self.popover == Some(Popover::Midi), p.env, p.tx_hi, 4)
                .on_hover_text("MIDI inputs, Clock source & C64 Cartridge emulation");
            let led_c = if midi_lit { p.mint } else { p.mint_dim };
            pixel::px_rect(ui.painter(), midi_r.rect.left() + 4.0, midi_r.rect.top() + 5.0, 4.0, 5.0, led_c);
            if midi_r.clicked() {
                self.toggle_popover(Popover::Midi);
            }
        });
    }

    // ---- RECON-Style Bottom Telemetry & Dual-Channel Pixel Oscilloscope Deck ----

    fn bottom_deck(&mut self, ui: &mut egui::Ui, snap: &Snapshot, p: Palette) {
        let full_w = ui.available_width();
        let (deck_rect, _) = ui.allocate_exact_size(Vec2::new(full_w, 36.0), Sense::hover());
        let painter = ui.painter_at(deck_rect);
        pixel::px_rect(&painter, deck_rect.left(), deck_rect.top(), deck_rect.width(), deck_rect.height(), p.hdr_bg);
        pixel::px_rect(&painter, deck_rect.left(), deck_rect.top(), deck_rect.width(), 1.0, p.bevel_hi);
        pixel::px_rect(&painter, deck_rect.left(), deck_rect.top() + 1.0, deck_rect.width(), 1.0, p.bevel_outer);

        let inner = egui::Rect::from_min_max(Pos2::new(deck_rect.left() + 4.0, deck_rect.top() + 3.0), Pos2::new(deck_rect.right() - 4.0, deck_rect.bottom() - 2.0));
        let mut deck_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)));
        deck_ui.spacing_mut().item_spacing = Vec2::new(4.0, 0.0);

        let lcd_w = 144.0;
        let term_w = 310.0;
        let scope_w = (inner.width() - lcd_w - term_w - 8.0).max(160.0);
        let h = inner.height();

        // 1. 7-Segment BPM & BAR.BEAT LCD
        let (lcd_rect, lcd_resp) = deck_ui.allocate_exact_size(Vec2::new(lcd_w, h), Sense::click());
        let lp = deck_ui.painter_at(lcd_rect);
        pixel::draw_well(&lp, lcd_rect, true, None, p);
        let bpm = match self.midi_clock {
            SavedClock::Internal(b) => b,
            SavedClock::Input(_) => snap.beat.tempo * 60.0,
        };
        let (bar_no, beat) = ((snap.beat.position / 4.0).floor() as i64 + 1, (snap.beat.position % 4.0).floor() as i64 + 1);
        let off_cyan = pixel::dim_col(p.cyan, 0.14);
        let off_mint = pixel::dim_col(p.mint, 0.14);
        pixel::draw_7seg(&lp, Pos2::new(lcd_rect.left() + 4.0, lcd_rect.top() + 4.0), &format!("{bpm:5.1}"), p.cyan, off_cyan);
        pixel::draw_text(&lp, Pos2::new(lcd_rect.left() + 57.0, lcd_rect.top() + 11.0), "BPM", p.tx_dim, 4, false);
        pixel::draw_7seg(&lp, Pos2::new(lcd_rect.left() + 78.0, lcd_rect.top() + 4.0), &format!("{:02}.{}", bar_no.clamp(0, 99), beat.clamp(1, 4)), p.mint, off_mint);
        pixel::draw_text(&lp, Pos2::new(lcd_rect.left() + 121.0, lcd_rect.top() + 11.0), "BAR", p.tx_dim, 4, false);
        let clk_txt = match &self.midi_clock {
            SavedClock::Internal(_) => "INT CLOCK · LOCKED",
            SavedClock::Input(_) if snap.clock_locked => "EXT MIDI · LOCKED",
            SavedClock::Input(_) => "EXT MIDI · HOLDING",
        };
        pixel::draw_text(&lp, Pos2::new(lcd_rect.left() + 5.0, lcd_rect.bottom() - 7.0), clk_txt, p.tx_dim, 4, false);
        if lcd_resp.on_hover_text("Click to configure MIDI Clock & Transport").clicked() {
            self.toggle_popover(Popover::Midi);
        }

        // 2. Wide Dual-Channel L/R Pixel Oscilloscope
        knob::dual_scope(&mut deck_ui, &snap.scope, Vec2::new(scope_w, h));

        // 3. Green Phosphor Telemetry Console
        let (t_rect, _) = deck_ui.allocate_exact_size(Vec2::new(term_w, h), Sense::hover());
        let tp = deck_ui.painter_at(t_rect);
        pixel::draw_well(&tp, t_rect, true, Some(p.mint_dim), p);
        let load_pct = snap.load * 100.0;
        let line1_col = if snap.storage.host_overrange_samples > 0 || load_pct >= 90.0 {
            p.err
        } else if load_pct >= 55.0 {
            p.env
        } else {
            p.term
        };
        let rack_desc = match snap.rack {
            Some((n, v)) => format!("{n}×SID {}", if v == VideoStandard::Pal { "PAL" } else { "NTSC" }),
            None => if snap.probes.is_empty() { "IDLE".into() } else { "PLAYING SID".into() },
        };
        let line1 = if snap.storage.host_overrange_samples > 0 {
            format!("CPAL {:.1}K  LOAD {:.0}%  CLIP:{} PK {:.2}", self.rate as f32 / 1000.0, load_pct, snap.storage.host_overrange_samples, snap.storage.peak_host_output)
        } else {
            format!("CPAL {:.1}K  LOAD {:2.0}%  {rack_desc}", self.rate as f32 / 1000.0, load_pct)
        };
        let patch_name = self.synth.title(self.synth.slot);
        let line2 = format!("P{}:{}  CH {}  VOX {:02}  MOD 2KHZ", self.synth.slot + 1, patch_name.chars().take(10).collect::<String>(), self.synth.channel() + 1, self.synth.active_voices_count());
        let hover = pixel::hover_msg(deck_ui.ctx());
        let msg = if !hover.is_empty() {
            hover
        } else if let Some(last) = self.log.last() {
            last.clone()
        } else {
            "LIVE RACK READY · R-CLICK KNOBS FOR MIDI LEARN".into()
        };
        let msg_trim: String = msg.chars().take(50).collect();
        pixel::draw_text(&tp, Pos2::new(t_rect.left() + 5.0, t_rect.top() + 3.0), &line1, line1_col, 4, true);
        pixel::draw_text(&tp, Pos2::new(t_rect.left() + 5.0, t_rect.top() + 12.0), &line2, p.term, 4, true);
        pixel::draw_text(&tp, Pos2::new(t_rect.left() + 5.0, t_rect.top() + 22.0), &format!("MSG> {msg_trim}"), p.tx_hi, 4, true);
    }

    fn toggle_popover(&mut self, pop: Popover) {
        self.popover = if self.popover == Some(pop) { None } else { Some(pop) };
    }

    // ---- Floating Submenu Popovers ([MIDI/IO], [RACK], [LOOK], [?]) ----

    fn draw_popovers(&mut self, ctx: &egui::Context, snap: &Snapshot, p: Palette) {
        let Some(pop) = self.popover else { return };
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.popover = None;
            return;
        }
        let screen = ctx.screen_rect();
        let mut close = false;
        let mut open_tab: Option<Tab> = None;

        match pop {
            Popover::Midi => {
                let size = Vec2::new(390.0, 224.0);
                let pos = Pos2::new((screen.right() - size.x - 160.0).max(screen.left() + 10.0), screen.top() + 26.0);
                egui::Area::new(egui::Id::new("pop_midi")).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
                    px_panel(ui, size, "MIDI I/O · CLOCK · C64 CARTRIDGE", p.env, 4, |hdr, ui| {
                        if px_btn_colored(hdr, Vec2::new(34.0, 12.0), "ESC X", false, p.err, p.err, 4).clicked() {
                            close = true;
                        }
                        let bar = MidiBar {
                            inputs: &mut self.midi,
                            port: &self.port,
                            port_unlimited: &mut self.port_unlimited,
                            clock: &mut self.midi_clock,
                            cartridge: &mut self.cartridge,
                        };
                        let ctl = &mut self.controller;
                        midi_bar(ui, bar, snap, &mut |c| emit_into(ctl, c));
                        ui.horizontal(|ui| {
                            caption(ui, "R-CLICK ANY KNOB OR FADER FOR MIDI LEARN", p.tx_dim);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if px_btn_colored(ui, Vec2::new(86.0, 14.0), "MIDI CC MAP ▶", false, p.cyan, p.cyan, 4).clicked() {
                                    open_tab = Some(Tab::Debug);
                                    close = true;
                                }
                            });
                        });
                    });
                });
            }
            Popover::Rack => {
                let size = Vec2::new(410.0, 232.0);
                let pos = Pos2::new((screen.right() - size.x - 90.0).max(screen.left() + 10.0), screen.top() + 26.0);
                let rate = self.rate;
                let mut rack_action = Action::None;
                egui::Area::new(egui::Id::new("pop_rack")).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
                    px_panel(ui, size, "RACK & STEREO CONSOLE MIXER", p.mint, 4, |hdr, ui| {
                        if px_btn_colored(hdr, Vec2::new(34.0, 12.0), "ESC X", false, p.err, p.err, 4).clicked() {
                            close = true;
                        }
                        let ctl = &mut self.controller;
                        rack_action = self.synth.rack_popover(ui, rate, snap.rack, &mut |c| emit_into(ctl, c));
                    });
                });
                match rack_action {
                    Action::StartRack(rack) => self.install_rack(*rack),
                    Action::ShowChipLab => {
                        open_tab = Some(Tab::ChipLab);
                        close = true;
                    }
                    Action::ShowTables(o) => {
                        self.synth.tracker.table = o;
                        open_tab = Some(Tab::Tables);
                        close = true;
                    }
                    Action::None => {}
                }
            }
            Popover::Look => {
                let size = Vec2::new(344.0, 240.0);
                let pos = Pos2::new((screen.right() - size.x - 16.0).max(screen.left() + 10.0), screen.top() + 26.0);
                egui::Area::new(egui::Id::new("pop_look")).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
                    px_panel(ui, size, "LOOK · VARIABLE 16-BIT THEME", p.cyan, 3, |hdr, ui| {
                        if px_btn_colored(hdr, Vec2::new(34.0, 12.0), "ESC X", false, p.err, p.err, 4).clicked() {
                            close = true;
                        }
                        let iw = ui.available_width();
                        // 1. Built-in 1-click presets
                        ui.horizontal(|ui| {
                            let bw = ((iw - 4.0) / 3.0).floor();
                            for preset in LookPreset::ALL {
                                let pcfg = LookConfig::from_preset(preset);
                                let active = (self.look.chassis_hue - pcfg.chassis_hue).abs() < 2.0
                                    && (self.look.chassis_sat - pcfg.chassis_sat).abs() < 0.03
                                    && (self.look.accent_shift - pcfg.accent_shift).abs() < 2.0;
                                if px_btn(ui, Vec2::new(bw, 15.0), preset.name(), active, p.cyan, 4).clicked() {
                                    let keep_scale = self.look.scale;
                                    self.look = pcfg;
                                    self.look.scale = keep_scale;
                                }
                            }
                        });

                        // 2. Variable Color Scheme Sliders!
                        px_well(ui, Vec2::new(iw, 148.0), false, None, |ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let sw = iw - 124.0;
                            let row = |ui: &mut egui::Ui, name: &str, val: &mut f32, min: f32, max: f32, def: f32, fmt: fn(f32) -> String, col: Color32| {
                                ui.horizontal(|ui| {
                                    ui.allocate_ui_with_layout(Vec2::new(72.0, 13.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                        caption(ui, name, p.tx_main);
                                    });
                                    hslider_f32(ui, sw, val, min, max, def, col, name);
                                    caption(ui, &fmt(*val), col);
                                });
                            };
                            row(ui, "CHASSIS HUE", &mut self.look.chassis_hue, 0.0, 360.0, 210.0, |v| format!("{v:.0}"), p.cyan);
                            row(ui, "CHASSIS SAT", &mut self.look.chassis_sat, 0.0, 1.0, 0.42, |v| format!("{:.0}%", v * 100.0), p.cyan);
                            row(ui, "BRIGHTNESS", &mut self.look.chassis_bright, -0.25, 0.25, 0.0, |v| format!("{:+.0}%", v * 100.0), p.tx_hi);
                            row(ui, "ACCENT HUE", &mut self.look.accent_shift, -180.0, 180.0, 0.0, |v| format!("{v:+.0}"), p.osc[0]);
                            row(ui, "VIBRANCE", &mut self.look.accent_vibrance, 0.4, 1.3, 1.0, |v| format!("{:.0}%", v * 100.0), p.fantasy);
                            row(ui, "SCANLINES", &mut self.look.scanlines, 0.0, 1.0, 0.55, |v| format!("{:.0}%", v * 100.0), p.mint);
                            row(ui, "HATCH TEX", &mut self.look.hatch, 0.0, 1.0, 0.65, |v| format!("{:.0}%", v * 100.0), p.env);
                        });

                        // 3. Pixel Scale & Live Swatch Preview
                        ui.horizontal(|ui| {
                            caption(ui, "SCALE", p.tx_dim);
                            for sc in [PixelScale::Auto, PixelScale::X2, PixelScale::X15, PixelScale::X1] {
                                if px_btn(ui, Vec2::new(34.0, 14.0), sc.label(), self.look.scale == sc, p.cyan, 4).clicked() {
                                    self.look.scale = sc;
                                }
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if px_btn(ui, Vec2::new(42.0, 14.0), "RESET", false, p.tx_main, 4).clicked() {
                                    self.look = LookConfig::default();
                                }
                            });
                        });

                        // Swatch strip showing derived palette live
                        let (sw_rect, _) = ui.allocate_exact_size(Vec2::new(iw, 12.0), Sense::hover());
                        let sp = ui.painter_at(sw_rect);
                        let swatches = [p.panel_bg, p.hdr_plaque, p.bevel_hi, p.osc[0], p.osc[1], p.osc[2], p.filter, p.env, p.fantasy, p.term];
                        let w1 = (sw_rect.width() / swatches.len() as f32).floor();
                        for (k, &c) in swatches.iter().enumerate() {
                            pixel::px_rect(&sp, sw_rect.left() + k as f32 * w1, sw_rect.top(), w1 - 1.0, 10.0, c);
                        }
                    });
                });
            }
            Popover::Help => {
                let size = Vec2::new(360.0, 180.0);
                let pos = Pos2::new((screen.right() - size.x - 16.0).max(screen.left() + 10.0), screen.top() + 26.0);
                egui::Area::new(egui::Id::new("pop_help")).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
                    px_panel(ui, size, "SIDVICIOUS · QUICK CONTROLS", p.cyan, 3, |hdr, ui| {
                        if px_btn_colored(hdr, Vec2::new(34.0, 12.0), "ESC X", false, p.err, p.err, 4).clicked() {
                            close = true;
                        }
                        let iw = ui.available_width();
                        px_well(ui, Vec2::new(iw, 146.0), true, None, |ui| {
                            for line in [
                                "KEYBOARD PLAY: Z-M (BASE OCT) · Q-O (+1 OCT)",
                                "MOUSE KEYBED:  CLICK/DRAG 2-OCTAVE PIXEL PIANO",
                                "KNOBS/FADERS:  DRAG=EDIT · SHIFT=FINE · DBL=RESET",
                                "MIDI LEARN:    RIGHT-CLICK ANY KNOB OR FADER",
                                "MOD TARGET:    CLICK ⌖ THEN DRAG ANY KNOB/FADER",
                                "FILTER XY CRT: DRAG X=CUTOFF · Y=RESONANCE",
                                "LOOK THEME:    SLIDE HUE/SAT/SCANLINES LIVE",
                                "SCALE MODE:    2X = EXACT 960×540 ON 1080P",
                            ] {
                                caption(ui, line, p.tx_hi);
                            }
                        });
                    });
                });
            }
        }

        if let Some(t) = open_tab {
            self.tab = t;
        }
        if close {
            self.popover = None;
        }
    }

    // ---- Dedicated Secondary Pages (Zero Overlap!) ----

    fn chip_lab_page(&mut self, ui: &mut egui::Ui, snap: &Snapshot, p: Palette) {
        let avail = ui.available_size();
        let left_w = (avail.x * 0.32).clamp(280.0, 340.0).floor();
        let right_w = (avail.x - left_w - 4.0).max(400.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let ctl = &mut self.controller;
            self.synth.chip_lab_left(ui, Vec2::new(left_w, avail.y), snap, p, &mut |c| emit_into(ctl, c));
            let go_synth = self.synth.chip_lab_right(ui, Vec2::new(right_w, avail.y), p, &mut |c| emit_into(ctl, c));
            if go_synth {
                self.tab = Tab::Synth;
            }
        });
    }

    fn player_page(&mut self, ui: &mut egui::Ui, snap: &Snapshot, p: Palette) {
        let avail = ui.available_size();
        let right_w = (avail.x * 0.36).clamp(280.0, 360.0).floor();
        let left_w = (avail.x - right_w - 4.0).max(380.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let paused = snap.paused;
            let mut to_play = None;
            px_panel(ui, Vec2::new(left_w, avail.y), "C64 .SID TUNE PLAYER & PLAYLIST", p.mint, 5, |hdr, ui| {
                if px_btn(hdr, Vec2::new(24.0, 12.0), ">>", false, p.tx_hi, 4).on_hover_text("Next tune (N)").clicked() {
                    self.next();
                }
                if px_btn(hdr, Vec2::new(22.0, 12.0), "■", false, p.err, 4).on_hover_text("Stop").clicked() {
                    self.stop();
                }
                let play_lbl = if self.now_playing.is_some() && !paused { "||" } else { "▶" };
                if px_btn(hdr, Vec2::new(28.0, 12.0), play_lbl, self.now_playing.is_some() && !paused, p.mint, 4).on_hover_text("Play / Pause (Space)").clicked() {
                    self.toggle_play(paused);
                }
                if px_btn(hdr, Vec2::new(24.0, 12.0), "<<", false, p.tx_hi, 4).on_hover_text("Previous tune (P)").clicked() {
                    self.prev();
                }
                let iw = ui.available_width();
                    // Now playing LCD plaque
                    px_well(ui, Vec2::new(iw, 48.0), true, Some(p.cyan), |ui| {
                        match self.now_playing.clone() {
                            Some(np) => {
                                let title = if np.name.trim().is_empty() { "(UNTITLED)".to_string() } else { np.name.clone() };
                                px_label(ui, &format!("{title}  //  {}", np.author), p.tx_hi);
                                ui.horizontal(|ui| {
                                    if px_btn(ui, Vec2::new(14.0, 12.0), "◀", false, p.cyan, 4).clicked() {
                                        self.change_song(-1);
                                    }
                                    caption(ui, &format!("SONG {}/{}", np.song, np.songs), p.cyan);
                                    if px_btn(ui, Vec2::new(14.0, 12.0), "▶", false, p.cyan, 4).clicked() {
                                        self.change_song(1);
                                    }
                                    let video = if np.video == VideoStandard::Pal { "PAL" } else { "NTSC" };
                                    let model = np.variant.map_or("TUNE MODEL".to_string(), |v| v.tag().to_string());
                                    let elapsed = Duration::from_secs_f64(snap.elapsed_samples as f64 / f64::from(self.rate));
                                    caption(ui, &format!("· {video} · {}×SID · {model} · {}/{}", np.sids, mmss(elapsed), mmss(Duration::from_secs(u64::from(self.song_length)))), p.env);
                                });
                            }
                            None => {
                                px_label(ui, "NO TUNE PLAYING (LIVE SYNTH RACK ACTIVE)", p.tx_main);
                                caption(ui, "DROP .SID FILES OR FOLDERS HERE · DOUBLE-CLICK A TUNE TO PLAY", p.tx_dim);
                            }
                        }
                    });

                    // Playlist actions & model override
                    ui.horizontal_wrapped(|ui| {
                        if px_btn(ui, Vec2::new(56.0, 14.0), "+ FILES", false, p.tx_hi, 4).clicked()
                            && let Some(files) = rfd::FileDialog::new().add_filter("SID tunes", &["sid"]).pick_files()
                        {
                            self.add_files(files);
                        }
                        if px_btn(ui, Vec2::new(58.0, 14.0), "+ FOLDER", false, p.tx_hi, 4).clicked()
                            && let Some(dir) = rfd::FileDialog::new().pick_folder()
                        {
                            self.add_files(vec![dir]);
                        }
                        if px_btn(ui, Vec2::new(42.0, 14.0), "REMOVE", false, p.err, 4).clicked()
                            && let Some(i) = self.selected
                        {
                            if self.current == Some(i) {
                                self.stop();
                            } else if let Some(c) = self.current.filter(|&c| c > i) {
                                self.current = Some(c - 1);
                            }
                            self.playlist.remove(i);
                            self.selected = None;
                        }
                        if px_btn(ui, Vec2::new(36.0, 14.0), "CLEAR", false, p.tx_main, 4).clicked() {
                            if self.now_playing.is_some() {
                                self.stop();
                            }
                            self.playlist.clear();
                            self.selected = None;
                        }
                        if px_btn(ui, Vec2::new(56.0, 14.0), "LOAD M3U", false, p.cyan, 4).clicked()
                            && let Some(f) = rfd::FileDialog::new().add_filter("Playlist", &["m3u", "m3u8"]).pick_file()
                        {
                            match self.playlist.load_m3u(&f) {
                                Ok(n) => self.log(format!("Loaded {n} tune(s)")),
                                Err(e) => self.log(format!("{}: {e}", f.display())),
                            }
                        }
                        if px_btn(ui, Vec2::new(56.0, 14.0), "SAVE M3U", false, p.cyan, 4).clicked()
                            && let Some(f) = rfd::FileDialog::new().add_filter("Playlist", &["m3u"]).set_file_name("playlist.m3u").save_file()
                            && let Err(e) = self.playlist.save_m3u(&f)
                        {
                            self.log(format!("{}: {e}", f.display()));
                        }
                        let current_label = MODELS.iter().find(|(tag, _)| tag.and_then(Variant::parse) == self.variant).map_or("Tune's own model", |(_, l)| l);
                        let mut chosen = self.variant;
                        egui::ComboBox::from_id_salt("model").width(115.0).selected_text(current_label).show_ui(ui, |ui| {
                            for (tag, label) in MODELS {
                                ui.selectable_value(&mut chosen, tag.and_then(Variant::parse), label);
                            }
                        });
                        if chosen != self.variant {
                            self.variant = chosen;
                            if let (Some(i), Some(np)) = (self.current, self.now_playing.clone()) {
                                self.play(i, Some(np.song));
                            }
                        }
                        ui.checkbox(&mut self.auto_advance, "Auto");
                        ui.add(egui::DragValue::new(&mut self.song_length).range(10..=3600).suffix("s"));
                    });

                    // Playlist ScrollArea
                    let list_h = ui.available_height().max(80.0);
                    px_well(ui, Vec2::new(iw, list_h), true, None, |ui| {
                        egui::ScrollArea::vertical().id_salt("playlist").max_height(list_h - 4.0).auto_shrink(false).show(ui, |ui| {
                            for (i, e) in self.playlist.entries().iter().enumerate() {
                                let marker = if self.current == Some(i) { "▶" } else { " " };
                                let chips = if e.sids > 1 { format!(" [{}SID]", e.sids) } else { String::new() };
                                let songs = if e.songs > 1 { format!(" ({}s)", e.songs) } else { String::new() };
                                let text = format!("{marker} {:>3}. {} — {}{songs}{chips}", i + 1, e.title(), e.author);
                                let row = ui.selectable_label(self.selected == Some(i), egui::RichText::new(text).monospace().size(11.0));
                                if row.clicked() {
                                    self.selected = Some(i);
                                }
                                if row.double_clicked() {
                                    to_play = Some(i);
                                }
                                row.on_hover_text(e.path.display().to_string());
                            }
                            if self.playlist.entries().is_empty() {
                                caption(ui, "PLAYLIST EMPTY · DROP .SID FILES OR CLICK + FILES / + FOLDER", p.tx_dim);
                            }
                        });
                    });
                },
            );
            if let Some(i) = to_play {
                self.play(i, None);
            }

            // Right panel: Large CRT Waveform Scope & Return to Live Rack
            px_panel(ui, Vec2::new(right_w, avail.y), "CRT WAVEFORM SCOPE", p.cyan, 3, |_, ui| {
                    let iw = ui.available_width();
                    let sh = (ui.available_height() - 28.0).max(120.0);
                    knob::scope(ui, &snap.scope, Vec2::new(iw, sh));
                    if px_btn(ui, Vec2::new(iw, 20.0), "◀ RETURN TO LIVE SYNTH RACK", snap.rack.is_none(), p.osc[0], 5).clicked() {
                        if snap.rack.is_none() {
                            self.start_rack();
                        }
                        self.tab = Tab::Synth;
                    }
                },
            );
        });
    }

    fn debug_page(&mut self, ui: &mut egui::Ui, snap: &Snapshot, p: Palette) {
        let avail = ui.available_size();
        let col1 = (avail.x * 0.44).floor();
        let col2 = (avail.x * 0.29).floor();
        let col3 = (avail.x - col1 - col2 - 8.0).max(190.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // 1. Live Chip Probe Debugger
            let chips = snap.probes.len();
            self.debug_sid = self.debug_sid.min(chips.saturating_sub(1));
            px_panel(ui, Vec2::new(col1, avail.y), &format!("CHIP DEBUGGER · SID {}", self.debug_sid + 1), p.cyan, 3, |hdr, ui| {
                for i in (0..chips.max(1)).rev() {
                    if px_btn(hdr, Vec2::new(22.0, 12.0), &format!("S{}", i + 1), self.debug_sid == i, p.cyan, 4).clicked() {
                        self.debug_sid = i;
                    }
                }
                let probe = snap.probes.get(self.debug_sid).copied();
                let config = snap.configs.get(self.debug_sid).copied();
                let lane = snap.sid_lanes.get(self.debug_sid).copied();
                egui::ScrollArea::vertical().id_salt("debug_scroll").auto_shrink(false).show(ui, |ui| {
                    debug::page(ui, &mut self.debug_sid, chips, probe, config, None, lane);
                });
            });

            // 2. MIDI CC & NRPN Map + Learned Bindings
            px_panel(ui, Vec2::new(col2, avail.y), "MIDI CC & NRPN MAP", p.env, 3, |_, ui| {
                egui::ScrollArea::vertical().id_salt("midi_map_scroll").auto_shrink(false).show(ui, |ui| {
                    midi_map(ui, &snap.bindings);
                });
            });

            // 3. Engine & Watchdog Log
            px_panel(ui, Vec2::new(col3, avail.y), "ENGINE & WATCHDOG LOG", p.mint, 3, |_, ui| {
                    let iw = ui.available_width();
                    let ih = ui.available_height();
                    px_well(ui, Vec2::new(iw, ih), true, Some(p.mint_dim), |ui| {
                        egui::ScrollArea::vertical().id_salt("log_scroll").stick_to_bottom(true).auto_shrink(false).show(ui, |ui| {
                            for line in &self.log {
                                ui.colored_label(p.term, egui::RichText::new(line).monospace().size(10.5));
                            }
                            for ev in snap.events.iter().filter(|e| !matches!(e, TuneEvent::InitReturned { .. })) {
                                ui.colored_label(p.env, egui::RichText::new(format!("tune: {}", describe_event(ev))).monospace().size(10.5));
                            }
                        });
                    });
                },
            );
        });
    }
}

/// The controller map: every CC, then the learned controllers.
fn midi_map(ui: &mut egui::Ui, bindings: &[Binding]) {
    use sidv_fw::param::{self, Group};
    let p = pixel::palette(ui.ctx());
    let group = |g: Group| match g {
        Group::Osc(n) => format!("OSC {}", n + 1),
        Group::Filter => "Filter".into(),
        Group::Lfo(n) => format!("LFO {}", n + 1),
        Group::Play => "Play".into(),
        Group::Chip => "Chip".into(),
        Group::Env(n) => format!("Env {}", n + 1),
        Group::Matrix => "Matrix".to_string(),
    };
    ui.weak("On each patch's channel. Every parameter also has an NRPN (14-bit with Wide).");
    ui.weak("NRPN groups: OSC 1-3=0-2, Filter=3, LFO 1-4=4-7, Play=8, Chip=9, Env 1-4=10-13.");
    let mut ccs: Vec<_> = param::all().filter(|i| i.cc.is_some()).collect();
    ccs.sort_by_key(|i| i.cc);
    egui::Grid::new("cc map").num_columns(3).striped(true).spacing([8.0, 1.0]).show(ui, |ui| {
        for i in ccs {
            ui.colored_label(p.env, egui::RichText::new(format!("CC {:3}", i.cc.unwrap_or(0))).monospace().size(10.5));
            ui.colored_label(p.cyan, egui::RichText::new(group(i.group)).monospace().size(10.5));
            ui.label(egui::RichText::new(i.name).monospace().size(10.5));
            ui.end_row();
        }
    });
    ui.add_space(6.0);
    px_label(ui, "LEARNED CONTROLLERS", p.mint);
    if bindings.is_empty() {
        ui.weak("Nothing yet: right-click a knob or fader, MIDI Learn, move a controller.");
    }
    for b in bindings {
        let name = param::info(b.param).map_or("?".into(), |i| format!("{} {}", group(i.group), i.name));
        ui.colored_label(p.mint, egui::RichText::new(format!("in {} ch {} {:?} -> P{} {name}", b.input, b.channel + 1, b.source, b.slot + 1)).monospace().size(10.5));
    }
}

impl eframe::App for PlayerApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.screenshot.is_none() {
            let _ = self.setup().save();
            self.look.save();
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_pixel_scale(ctx);
        let p = pixel::begin_frame(ctx, &self.look);
        let snap = self.snapshot();
        self.frames += 1;

        {
            let ctl = &mut self.controller;
            self.synth.apply_changes(&snap.changes);
            if self.screenshot.is_none() {
                self.synth.poll_vdd_steps(&mut |c| emit_into(ctl, c));
            }
        }
        if snap.rack.is_some() && snap.bindings != self.bindings {
            self.bindings = snap.bindings.clone();
        }
        if self.screenshot.is_none() {
            let failed_inputs = self.controller.as_ref().map_or(0, |ctl| ctl.take_failed_inputs());
            if failed_inputs != 0 {
                self.midi.retry_rejected(failed_inputs);
                self.log(format!("MIDI command rejected ({failed_inputs:#04x}); reopening"));
            }
            let ctl = &mut self.controller;
            if failed_inputs & (1 << crate::midi_io::PORT_INPUT) != 0
                && let PortStatus::Open(port) = &self.port
            {
                port.attach(self.port_unlimited, &mut |c| emit_into(ctl, c));
            }
            self.midi.poll(&mut |c| emit_into(ctl, c));
            let was_opening = matches!(self.port, PortStatus::Opening(_));
            if self.port.poll() {
                if let PortStatus::Open(port) = &self.port {
                    port.attach(self.port_unlimited, &mut |c| emit_into(ctl, c));
                }
                emit_into(ctl, EngineCommand::ClockSource(clock_source(&self.midi_clock, &self.midi, &self.port)));
                self.log("MIDI port \"SIDVicious\" open");
            } else if was_opening
                && let PortStatus::Failed(e) = &self.port
            {
                self.log(format!("MIDI port: {e}"));
            }
        }

        if let Some(path) = self.screenshot.clone() {
            if self.frames == 20 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            }
            let shot = ctx.input(|i| {
                i.raw.events.iter().find_map(|e| match e {
                    egui::Event::Screenshot { image, .. } => Some(image.clone()),
                    _ => None,
                })
            });
            if let Some(img) = shot {
                let [w, h] = img.size;
                let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, rgba) {
                    let _ = buf.save(&path);
                }
                let ppp = ctx.pixels_per_point();
                let _ = std::fs::write(path.with_extension("txt"), format!("{w}x{h} px, pixels_per_point {ppp}, {:.0}x{:.0} points\n", w as f32 / ppp, h as f32 / ppp));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.add_files(dropped);
            self.tab = Tab::Player;
        }

        match self.tab {
            Tab::Synth | Tab::ChipLab => {
                let ctl = &mut self.controller;
                self.synth.handle_keys(ctx, &[], |c| emit_into(ctl, c));
            }
            Tab::Tables => {
                let skip = self.synth.tracker_skip_keys();
                let ctl = &mut self.controller;
                self.synth.handle_keys(ctx, &skip, |c| emit_into(ctl, c));
            }
            Tab::Player if !ctx.wants_keyboard_input() => {
                let (space, n, pr, left, right, enter) = ctx.input(|i| {
                    (
                        i.key_pressed(egui::Key::Space),
                        i.key_pressed(egui::Key::N),
                        i.key_pressed(egui::Key::P),
                        i.key_pressed(egui::Key::ArrowLeft),
                        i.key_pressed(egui::Key::ArrowRight),
                        i.key_pressed(egui::Key::Enter),
                    )
                });
                if space {
                    self.toggle_play(snap.paused);
                }
                if n {
                    self.next();
                }
                if pr {
                    self.prev();
                }
                if enter && let Some(i) = self.selected {
                    self.play(i, None);
                }
                if left || right {
                    self.change_song(if right { 1 } else { -1 });
                }
            }
            Tab::Player | Tab::Debug => {}
        }

        if self.now_playing.is_some()
            && self.auto_advance
            && snap.elapsed_samples >= u64::from(self.song_length) * u64::from(self.rate)
        {
            self.next();
        }

        // Target mode picks knobs/faders on the Synth page.
        if self.synth.learn.mods.targeting().is_some() && self.tab != Tab::Synth {
            self.target_return = Some(self.tab);
            self.tab = Tab::Synth;
        }

        let zero_frame = egui::Frame::new().fill(p.bg_outer).inner_margin(egui::Margin::ZERO);
        egui::TopBottomPanel::top("sidv_top").frame(zero_frame).show_separator_line(false).show(ctx, |ui| {
            self.top_bar(ui, &snap, p);
        });

        egui::TopBottomPanel::bottom("sidv_bottom").frame(zero_frame).show_separator_line(false).show(ctx, |ui| {
            self.bottom_deck(ui, &snap, p);
        });

        let central_frame = egui::Frame::new().fill(p.bg_outer).inner_margin(egui::Margin::symmetric(3, 2));
        egui::CentralPanel::default().frame(central_frame).show(ctx, |ui| {
            match self.tab {
                Tab::Synth => {
                    let bar_action = self.synth.patch_bar(ui);
                    match bar_action {
                        PatchBarAction::Save => self.library.save(&mut self.synth),
                        PatchBarAction::SaveAs => self.library.save_as(&self.synth),
                        PatchBarAction::Browse => self.library.open = true,
                        PatchBarAction::None => {}
                    }
                    ui.add_space(2.0);
                    let rate = self.rate;
                    let ctl = &mut self.controller;
                    let action = self.synth.dashboard(ui, rate, &snap, |c| emit_into(ctl, c));
                    match action {
                        Action::StartRack(rack) => self.install_rack(*rack),
                        Action::ShowTables(osc) => {
                            self.synth.tracker.table = osc;
                            self.tab = Tab::Tables;
                        }
                        Action::ShowChipLab => self.tab = Tab::ChipLab,
                        Action::None => {}
                    }
                }
                Tab::Tables => {
                    let ctl = &mut self.controller;
                    self.synth.tables_page(ui, &snap, |c| emit_into(ctl, c));
                }
                Tab::ChipLab => self.chip_lab_page(ui, &snap, p),
                Tab::Player => self.player_page(ui, &snap, p),
                Tab::Debug => self.debug_page(ui, &snap, p),
            }
        });

        // Floating submenus & Library drive modal
        self.draw_popovers(ctx, &snap, p);
        let ctl = &mut self.controller;
        self.library.show(ctx, &mut self.synth, &mut |c| emit_into(ctl, c));

        // Target mode draws over everything
        if let Some(o) = self.synth.learn.mods.overlay(ctx) {
            let slot = self.synth.slot;
            crate::modview::apply(o, &mut self.synth.patches[slot]);
            if let Some(t) = self.target_return.take() {
                self.tab = t;
            }
        }
        if self.picker_preview {
            crate::modview::picker_preview(ctx, &self.synth.matrix_in_use());
        }

        ctx.request_repaint_after(Duration::from_millis(33));
    }
}
