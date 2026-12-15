//! The MIDI, Clock & Emulated Cartridge controls, presented in the 16-bit
//! `[MIDI/IO]` popover submenu (with live activity LEDs and compact status).

use eframe::egui::{self, Vec2};
use sidv_fw::midi::cartridge::CartridgeType;
use sidv_fw::os::rack::ClockSource;

use crate::engine::{EngineCommand, Snapshot};
use crate::midi_io::{MidiInputs, PORT_INPUT};
use crate::pixel;
use crate::setup::SavedClock;
use crate::theme::{self, caption, px_btn, px_label, px_well, toggle};
use crate::virtual_port::{PortStatus, VirtualPort};

/// The app's MIDI state edited by the popover.
pub struct MidiBar<'a> {
    pub inputs: &'a mut MidiInputs,
    pub port: &'a PortStatus,
    pub port_unlimited: &'a mut bool,
    pub clock: &'a mut SavedClock,
    pub cartridge: &'a mut (CartridgeType, f64, bool),
}

/// The engine's clock source for a saved one (an input by name; Internal if it is gone).
pub fn clock_source(clock: &SavedClock, inputs: &MidiInputs, port: &PortStatus) -> ClockSource {
    match clock {
        SavedClock::Internal(bpm) => ClockSource::Internal(*bpm),
        SavedClock::Input(name) if name == VirtualPort::NAME => {
            if matches!(port, PortStatus::Open(_)) {
                ClockSource::Input(PORT_INPUT)
            } else {
                ClockSource::Internal(120.0)
            }
        }
        SavedClock::Input(name) => match inputs.ports().iter().find(|p| &p.name == name).and_then(|p| p.input) {
            Some(i) => ClockSource::Input(i),
            None => ClockSource::Internal(120.0),
        },
    }
}

/// True if any MIDI input has seen traffic within the last 150 ms.
pub fn any_midi_activity(ctx: &egui::Context, snap: &Snapshot) -> bool {
    let total: u32 = snap.input_activity.iter().copied().fold(0u32, u32::wrapping_add);
    let now = ctx.input(|i| i.time);
    let id = egui::Id::new("sidv_midi_any_activity");
    let lit = ctx.data_mut(|d| {
        let (last, at): &mut (u32, f64) = d.get_temp_mut_or_default(id);
        if *last != total {
            (*last, *at) = (total, now);
        }
        now - *at < 0.15
    });
    if lit {
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
    }
    lit
}

/// A light that flashes for 150 ms whenever `count` moves.
fn activity_led(ui: &mut egui::Ui, input: u8, count: u32, colour: egui::Color32) {
    let now = ui.input(|i| i.time);
    let id = egui::Id::new(("midi activity", input));
    let lit = ui.data_mut(|d| {
        let (last, at): &mut (u32, f64) = d.get_temp_mut_or_default(id);
        if *last != count {
            (*last, *at) = (count, now);
        }
        now - *at < 0.15
    });
    theme::led(ui, if lit { colour } else { theme::dim(colour, 0.25) });
    if lit {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
    }
}

const CRYSTAL: [(f64, &str); 7] = [(1.0, "STK"), (2.0, "×2"), (4.0, "×4"), (8.0, "×8"), (16.0, "×16"), (32.0, "×32"), (64.0, "×64")];

/// Render the full MIDI I/O, Clock & Emulated Cartridge controls inside a 16-bit popover.
pub fn midi_bar(ui: &mut egui::Ui, bar: MidiBar<'_>, snap: &Snapshot, emit: &mut impl FnMut(EngineCommand)) {
    let MidiBar { inputs, port, port_unlimited, clock, cartridge } = bar;
    let p = pixel::palette(ui.ctx());
    let w = ui.available_width();

    // 1. MIDI Inputs
    px_well(ui, Vec2::new(w, 66.0), false, None, |ui| {
        caption(ui, "MIDI INPUT PORTS", p.tx_dim);
        let ports = inputs.ports().to_vec();
        egui::ScrollArea::vertical().id_salt("midi_ports_scroll").max_height(50.0).show(ui, |ui| {
            if ports.is_empty() {
                caption(ui, "NO HARDWARE MIDI INPUTS FOUND (PLUG ONE IN)", p.tx_dim);
            }
            for port_info in &ports {
                ui.horizontal(|ui| {
                    let count = port_info.input.map_or(0, |i| snap.input_activity[usize::from(i)]);
                    activity_led(ui, port_info.input.unwrap_or(0), count, p.mint);
                    let mut on = port_info.enabled;
                    let name = if port_info.online { port_info.name.clone() } else { format!("{} (OFFLINE)", port_info.name) };
                    if toggle(ui, &name, &mut on, if port_info.online { p.mint } else { p.tx_dim }).changed() {
                        inputs.set_enabled(&port_info.name, on, emit);
                    }
                    let mut fast = port_info.unlimited;
                    if toggle(ui, "FAST", &mut fast, p.fantasy).on_hover_text("Skip 31,250 baud cable delay (USB speed)").changed() {
                        inputs.set_unlimited(&port_info.name, fast, emit);
                    }
                });
            }
            let open = matches!(port, PortStatus::Open(_));
            if !matches!(port, PortStatus::Off) {
                ui.horizontal(|ui| {
                    activity_led(ui, PORT_INPUT, snap.input_activity[usize::from(PORT_INPUT)], if open { p.env } else { p.tx_dim });
                    px_label(ui, "SIDVICIOUS PORT", if open { p.env } else { p.tx_dim });
                    if open && toggle(ui, "FAST", port_unlimited, p.fantasy).on_hover_text("Skip 31,250 baud cable delay for the virtual port").changed() {
                        emit(EngineCommand::SetUnlimited { input: PORT_INPUT, on: *port_unlimited });
                    }
                });
            }
        });
    });

    // 2. Clock & Transport
    let ports = inputs.ports().to_vec();
    let open = matches!(port, PortStatus::Open(_));
    px_well(ui, Vec2::new(w, 46.0), false, None, |ui| {
        caption(ui, "CLOCK SOURCE & TRANSPORT", p.tx_dim);
        ui.horizontal(|ui| {
            let before = clock.clone();
            let label = match &*clock {
                SavedClock::Internal(_) => "Internal".to_string(),
                SavedClock::Input(n) => n.clone(),
            };
            egui::ComboBox::from_id_salt("clock source").width(115.0).selected_text(label).show_ui(ui, |ui| {
                let bpm = match &*clock {
                    SavedClock::Internal(b) => *b,
                    _ => 120.0,
                };
                ui.selectable_value(clock, SavedClock::Internal(bpm), "Internal");
                for p_in in ports.iter().filter(|p| p.enabled) {
                    ui.selectable_value(clock, SavedClock::Input(p_in.name.clone()), &p_in.name);
                }
                if open {
                    ui.selectable_value(clock, SavedClock::Input(VirtualPort::NAME.into()), "SIDVicious port");
                }
            });
            if let SavedClock::Internal(bpm) = clock {
                ui.add(egui::DragValue::new(bpm).range(20.0..=400.0).speed(0.5).suffix(" BPM"));
            }
            if *clock != before {
                emit(EngineCommand::ClockSource(clock_source(clock, inputs, port)));
            }
            let b = snap.beat;
            if !matches!(clock, SavedClock::Internal(_)) {
                let locked = snap.clock_locked;
                theme::led(ui, if locked { p.env } else { p.tx_dim });
                px_label(ui, &format!("{:.1} BPM", b.tempo * 60.0), if locked { p.env } else { p.tx_dim });
            }
            let (bar_no, beat) = ((b.position / 4.0).floor() as i64 + 1, (b.position % 4.0).floor() as i64 + 1);
            let (icon, col) = if b.running { ("▶", p.mint) } else { ("■", p.tx_dim) };
            px_label(ui, &format!("{icon} {bar_no}.{beat}"), col);
        });
    });

    // 3. Emulated C64 Cartridge
    px_well(ui, Vec2::new(w, 60.0), false, None, |ui| {
        caption(ui, "EMULATED C64 MIDI CARTRIDGE & CRYSTAL", p.tx_dim);
        let (kind, crystal, wide) = cartridge;
        let old = (*kind, *crystal, *wide);
        let stock = kind.stock_crystal_hz();
        let mult = (*crystal / old.0.stock_crystal_hz()).max(1.0);
        let mut chosen = mult;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("cartridge").width(105.0).selected_text(kind.name()).show_ui(ui, |ui| {
                for k in CartridgeType::ALL {
                    ui.selectable_value(kind, k, k.name());
                }
            });
            toggle(ui, "WIDE 14-BIT", wide, p.fantasy).on_hover_text("Keep 14-bit controller pairs and NRPN fine values (and MIDI 2.0's 32 bits)");
            let baud = 31_250.0 * mult;
            caption(ui, &format!("{:.0} KBAUD", baud / 1000.0), p.tx_dim);
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (m, name) in CRYSTAL {
                let colour = if m == 1.0 { p.cyan } else { p.fantasy };
                if px_btn(ui, Vec2::new(36.0, 14.0), name, (mult - m).abs() < 0.01, colour, 4).clicked() {
                    chosen = m;
                }
            }
        });
        *crystal = stock * chosen;
        if (*kind, *crystal, *wide) != old {
            emit(EngineCommand::Cartridge { kind: *kind, crystal_hz: *crystal, wide: *wide });
        }
    });
}
