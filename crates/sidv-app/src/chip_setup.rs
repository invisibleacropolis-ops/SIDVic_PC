//! Engineering Chip Lab: dedicated 2-column 16-bit console page with zero overlap.
//!
//! Left column: every rack chip's model, preset, Curve, Bias, Stereo Console Pan
//! & Trim, and pixel DIP-28 IC graphic.
//! Right column: the selected chip's full physical/fantasy circuit parameters
//! (all 87 persisted parameters: capacitors, component tolerance, wave mixer,
//! feedback/resonance, Vdd, clock, Fantasy Clean digital front-end, R-2R DAC
//! ladders, and board output stage).

use eframe::egui::{self, Sense, Vec2};
use sidv_core::circuit::{Circuit, WaveMixer};
use sidv_core::{AdsrMode, Board, BoardTopology, BusLeakage, FeedbackTap, OpAmpMode};

use crate::engine::{ConfigurationStatus, EngineCommand, Snapshot};
use crate::pixel::{self, Palette};
use crate::synth::{CAPS_6581, ChipSlot, ModelChoice, PRESETS_6581, Synth, chip_colour_pal};
use crate::theme::{caption, hslider_f32, px_btn, px_btn_colored, px_label, px_panel, px_toggle, px_well};

impl Synth {
    /// Left column of Chip Lab: all rack SIDs + Stereo Console Pan/Trim.
    pub fn chip_lab_left(
        &mut self,
        ui: &mut egui::Ui,
        size: Vec2,
        snap: &Snapshot,
        p: Palette,
        emit: &mut impl FnMut(EngineCommand),
    ) {
        px_panel(ui, size, "RACK CHIPS & CONSOLE", p.chip_6581, 3, |_, ui| {
                let iw = ui.available_width();
                for (c, progress) in snap.configuration.iter().enumerate().take(self.chips.len()) {
                    if progress.status != ConfigurationStatus::Applied {
                        caption(ui, &format!("SID {}: {:?}", c + 1, progress.status), p.env);
                    }
                }
                egui::ScrollArea::vertical().id_salt("chip_lab_left_scroll").auto_shrink([false, false]).show(ui, |ui| {
                    for i in 0..self.chips.len() {
                        let old = self.chips[i];
                        let mut slot = old;
                        let col = chip_colour_pal(slot.model, p);
                        let selected = self.selected == i;
                        let mut settled = true;
                        let mut released = false;

                        px_well(ui, Vec2::new(iw - 4.0, 96.0), false, if selected { Some(col) } else { None }, |ui| {
                            ui.horizontal_top(|ui| {
                                let (ic_r, ic_resp) = ui.allocate_exact_size(Vec2::new(54.0, 28.0), Sense::click());
                                pixel::draw_sid_chip(&ui.painter_at(ic_r), ic_r.min, slot.model.is_6581(), slot.is_fantasy_clean(), p);
                                if ic_resp.clicked() {
                                    self.selected = i;
                                }
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        if px_btn_colored(ui, Vec2::new(54.0, 13.0), &format!("SID {}", i + 1), selected, col, col, 4).clicked() {
                                            self.selected = i;
                                        }
                                        egui::ComboBox::from_id_salt(("lab_model", i))
                                            .width(116.0)
                                            .selected_text(slot.model.label())
                                            .show_ui(ui, |ui| {
                                                for m in ModelChoice::ALL {
                                                    ui.selectable_value(&mut slot.model, m, m.label());
                                                }
                                            });
                                    });
                                    ui.horizontal(|ui| {
                                        let preset = PRESETS_6581
                                            .iter()
                                            .find(|pr| pr.1 == slot.curve && pr.2 == slot.bias)
                                            .map_or("Custom", |pr| pr.0);
                                        caption(ui, "CHIP", p.tx_dim);
                                        ui.add_enabled_ui(slot.model.has_bias(), |ui| {
                                            egui::ComboBox::from_id_salt(("lab_preset", i))
                                                .width(68.0)
                                                .selected_text(preset)
                                                .show_ui(ui, |ui| {
                                                    for &(name, curve, bias) in &PRESETS_6581 {
                                                        if ui.selectable_label(preset == name, name).clicked() {
                                                            (slot.curve, slot.bias) = (curve, bias);
                                                        }
                                                    }
                                                });
                                        });
                                        let mut fc = slot.is_fantasy_clean();
                                        if px_toggle(ui, Vec2::new(56.0, 12.0), "FANTASY", &mut fc, p.fantasy, 4).changed() {
                                            slot.set_fantasy_clean(fc);
                                        }
                                    });
                                });
                            });

                            // Curve & Bias sliders
                            ui.horizontal(|ui| {
                                let sw = ((iw - 110.0) * 0.5).clamp(48.0, 100.0);
                                caption(ui, "CRV", p.tx_dim);
                                let mut c_f = slot.curve as f32;
                                let r1 = hslider_f32(ui, sw, &mut c_f, 0.0, 1.0, 0.5, col, "Filter brightness curve (0 dark .. 1 bright)");
                                if r1.changed() {
                                    slot.curve = f64::from(c_f);
                                }
                                settled &= !r1.dragged();
                                released |= r1.drag_stopped();
                                caption(ui, &format!("{:.2}", slot.curve), col);

                                caption(ui, "BIA", p.tx_dim);
                                ui.add_enabled_ui(slot.model.has_bias(), |ui| {
                                    let mut b_f = slot.bias as f32;
                                    let r2 = hslider_f32(ui, sw, &mut b_f, 0.0, 1.0, 0.5, col, "6581 cutoff DAC bias");
                                    if r2.changed() {
                                        slot.bias = f64::from(b_f);
                                    }
                                    settled &= !r2.dragged();
                                    released |= r2.drag_stopped();
                                    caption(ui, &format!("{:.2}", slot.bias), col);
                                });
                            });

                            // Stereo Console Pan & Trim sliders
                            ui.horizontal(|ui| {
                                let sw = ((iw - 110.0) * 0.5).clamp(48.0, 100.0);
                                caption(ui, "PAN", p.tx_dim);
                                let mut pan = slot.pan as f32;
                                if hslider_f32(ui, sw, &mut pan, -1.0, 1.0, 0.0, p.mint, "Stereo console pan (-1 L .. +1 R)").changed() {
                                    slot.pan = f64::from(pan);
                                }
                                caption(ui, &format!("{:+.1}", slot.pan), p.mint);

                                caption(ui, "TRM", p.tx_dim);
                                let mut gain = slot.gain as f32;
                                if hslider_f32(ui, sw, &mut gain, 0.0, 2.0, 1.0, p.mint, "Channel trim gain (0..2x)").changed() {
                                    slot.gain = f64::from(gain);
                                }
                                caption(ui, &format!("{:.1}×", slot.gain), p.mint);
                            });
                        });

                        self.commit_chip(i, old, slot, settled, released, emit);
                    }
                });
            },
        );
    }

    /// Right column of Chip Lab: full engineering parameters for the selected SID.
    /// Returns true if the user clicked `◀ SYNTH`.
    pub fn chip_lab_right(
        &mut self,
        ui: &mut egui::Ui,
        size: Vec2,
        p: Palette,
        emit: &mut impl FnMut(EngineCommand),
    ) -> bool {
        let mut go_synth = false;
        let i = self.selected;
        let old = self.chips[i];
        let mut slot = old;
        let mut settled = true;
        let mut released = false;
        let modded = old.circuit != Circuit::default() || old.board != Board::STOCK || old.dac.is_some() || old.env_dac.is_some();
        let title = format!("ENGINEERING CIRCUIT LAB · SID {}{}", i + 1, if modded { " · MODDED" } else { "" });

        px_panel(ui, size, &title, p.fantasy, 4, |hdr, ui| {
            if px_btn_colored(hdr, Vec2::new(56.0, 12.0), "◀ SYNTH", false, p.cyan, p.cyan, 4).clicked() {
                go_synth = true;
            }
            if px_btn(hdr, Vec2::new(56.0, 12.0), "ALL STOCK", false, p.tx_main, 4).clicked() {
                let stock = ChipSlot { model: slot.model, ..ChipSlot::default() };
                (slot.circuit, slot.board, slot.dac, slot.env_dac) = (stock.circuit, stock.board, None, None);
            }
            let mut fc = slot.is_fantasy_clean();
            if px_toggle(hdr, Vec2::new(86.0, 12.0), "★ FANTASY CLEAN", &mut fc, p.fantasy, 4).changed() {
                slot.set_fantasy_clean(fc);
            }
            egui::ScrollArea::vertical().id_salt("chip_lab_right_scroll").auto_shrink([false, false]).show(ui, |ui| {
                    let iw = ui.available_width() - 4.0;
                    let half = ((iw - 4.0) * 0.5).floor().max(240.0);
                    ui.spacing_mut().slider_width = 56.0;

                    // Row 1: Capacitors & Tolerance | Fantasy Digital Front-End & Op-Amp
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        px_well(ui, Vec2::new(half, 134.0), true, Some(p.osc[2]), |ui| {
                            px_label(ui, "1. FILTER CAPACITORS & TOLERANCE", p.osc[2]);
                            self.caps_block(ui, &mut slot, &old, &mut settled, &mut released, p);
                        });
                        px_well(ui, Vec2::new(half, 134.0), true, Some(p.fantasy), |ui| {
                            px_label(ui, "2. FANTASY DIGITAL & OP-AMP", p.fantasy);
                            self.fantasy_block(ui, &mut slot, p);
                        });
                    });

                    // Row 2: R-2R DAC Ladders | Resonance, Feedback, Power & Clock
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        px_well(ui, Vec2::new(half, 136.0), true, Some(p.env), |ui| {
                            px_label(ui, "3. R-2R MULTIPLYING DAC LADDERS", p.env);
                            self.dac_block(ui, &mut slot, &mut settled, &mut released, p);
                        });
                        px_well(ui, Vec2::new(half, 136.0), true, Some(p.err), |ui| {
                            px_label(ui, "4. FEEDBACK, RESONANCE, VDD & CLOCK", p.err);
                            self.power_clock_block(ui, &mut slot, &mut settled, &mut released, p);
                        });
                    });

                    // Row 3: Full-Width Board Output Stage
                    px_well(ui, Vec2::new(iw, 114.0), true, Some(p.mint), |ui| {
                        px_label(ui, "5. BOARD OUTPUT STAGE & JACK LOADING", p.mint);
                        self.output_stage_block(ui, &mut slot, &mut settled, &mut released, p);
                    });
                });
            },
        );

        self.commit_chip(i, old, slot, settled, released, emit);
        go_synth
    }

    /// Backwards-compatible wrapper for any callers of `Synth::chip_setup`.
    pub fn chip_setup(&mut self, ui: &mut egui::Ui, emit: &mut impl FnMut(EngineCommand)) {
        let p = pixel::palette(ui.ctx());
        let avail = ui.available_size();
        self.chip_lab_right(ui, Vec2::new(avail.x, avail.y.max(400.0)), p, emit);
    }

    fn caps_block(&self, ui: &mut egui::Ui, slot: &mut ChipSlot, old: &ChipSlot, settled: &mut bool, released: &mut bool, p: Palette) {
        ui.horizontal(|ui| {
            let mut slider = |ui: &mut egui::Ui, value: &mut f64, range: core::ops::RangeInclusive<f64>, unit: &str, scale: f64| {
                let mut v = *value / scale;
                let r = ui.add(egui::Slider::new(&mut v, range).logarithmic(true).suffix(unit).fixed_decimals(1));
                if r.changed() {
                    *value = v * scale;
                }
                *settled &= !r.dragged();
                *released |= r.drag_stopped();
            };
            match slot.model {
                ModelChoice::Ekv6581 => {
                    caption(ui, "C1", p.tx_dim);
                    let cap = &mut slot.circuit.mos6581.cap;
                    let preset = CAPS_6581.iter().find(|pr| pr.1 == *cap).map_or("Custom", |pr| pr.0);
                    egui::ComboBox::from_id_salt("caps6581").width(105.0).selected_text(preset).show_ui(ui, |ui| {
                        for &(name, value) in &CAPS_6581 {
                            if ui.selectable_label(preset == name, name).clicked() {
                                *cap = value;
                            }
                        }
                    });
                    slider(ui, cap, 10.0..=100_000.0, " pF", 1e-12);
                    if !(100e-12..=4.7e-9).contains(cap) {
                        caption(ui, "FNT", p.fantasy);
                    }
                }
                ModelChoice::M8580 => {
                    caption(ui, "C1", p.tx_dim);
                    let cap = &mut slot.circuit.mos8580.cap;
                    if px_btn(ui, Vec2::new(42.0, 14.0), "22NF", *cap == 22e-9, p.osc[2], 4).clicked() {
                        *cap = 22e-9;
                    }
                    slider(ui, cap, 0.22..=2200.0, " nF", 1e-9);
                    if !(2.2e-9..=220e-9).contains(cap) {
                        caption(ui, "FNT", p.fantasy);
                    }
                }
                _ => caption(ui, "SPLINE FILTER: PICK PHYSICAL MODEL FOR CIRCUIT", p.tx_dim),
            }
        });
        if slot.model.is_physical() {
            ui.horizontal(|ui| {
                let linked = ui.checkbox(&mut slot.link_caps, "Link C1/C2").changed();
                let (c1, c2, old_c1, scale, range, unit) = if slot.model.is_6581() {
                    (slot.circuit.mos6581.cap, &mut slot.circuit.mos6581.cap2, old.circuit.mos6581.cap, 1e-12, 10.0..=100_000.0, " pF")
                } else {
                    (slot.circuit.mos8580.cap, &mut slot.circuit.mos8580.cap2, old.circuit.mos8580.cap, 1e-9, 0.22..=2200.0, " nF")
                };
                if slot.link_caps && (linked || old_c1 != c1) {
                    *c2 = c1;
                }
                caption(ui, "C2", p.tx_dim);
                let mut value = *c2 / scale;
                let r = ui.add_enabled(!slot.link_caps, egui::Slider::new(&mut value, range).logarithmic(true).suffix(unit));
                if r.changed() {
                    *c2 = value * scale;
                }
                *settled &= !r.dragged();
                *released |= r.drag_stopped();
            });
            ui.horizontal(|ui| {
                caption(ui, "SEED", p.tx_dim);
                ui.add(egui::DragValue::new(&mut slot.variation.seed));
                caption(ui, "PPM", p.tx_dim);
                ui.add(egui::DragValue::new(&mut slot.variation.tolerance_ppm).range(0..=100_000));
                if px_btn(ui, Vec2::new(66.0, 14.0), "GEN VAR", false, p.osc[2], 4).clicked()
                    && let Err(error) = slot.generate_variation()
                {
                    pixel::set_hover_msg(ui.ctx(), error);
                }
            });
        }
        ui.horizontal(|ui| {
            caption(ui, "MIXER", p.tx_dim);
            let is6581 = slot.model.is_6581();
            let label = |m: WaveMixer| match m {
                WaveMixer::Stock => "Stock (AND)",
                WaveMixer::StrongPs => "Strong P+S (6581)",
                WaveMixer::Summed => "Summed DACs (mod)",
            };
            let mixer = &mut slot.circuit.wave_mixer;
            egui::ComboBox::from_id_salt("wavemixer").width(128.0).selected_text(label(*mixer)).show_ui(ui, |ui| {
                for m in [WaveMixer::Stock, WaveMixer::StrongPs, WaveMixer::Summed] {
                    if m != WaveMixer::StrongPs || is6581 {
                        ui.selectable_value(mixer, m, label(m));
                    }
                }
            });
        });
    }

    fn fantasy_block(&self, ui: &mut egui::Ui, slot: &mut ChipSlot, p: Palette) {
        ui.horizontal(|ui| {
            caption(ui, "ADSR", p.tx_dim);
            egui::ComboBox::from_id_salt("adsr_mode")
                .width(105.0)
                .selected_text(match slot.circuit.adsr_mode {
                    AdsrMode::Vintage => "Vintage 1982",
                    AdsrMode::Fantasy => "Fantasy Clean",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut slot.circuit.adsr_mode, AdsrMode::Vintage, "Vintage 1982");
                    ui.selectable_value(&mut slot.circuit.adsr_mode, AdsrMode::Fantasy, "Fantasy Clean");
                });
            caption(ui, "BUS", p.tx_dim);
            egui::ComboBox::from_id_salt("bus_leakage")
                .width(100.0)
                .selected_text(match slot.circuit.bus_leakage {
                    BusLeakage::VintageCycles => "Vintage",
                    BusLeakage::PhysicalTime => "Physical RC",
                    BusLeakage::ZeroDrift => "Zero-drift",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut slot.circuit.bus_leakage, BusLeakage::VintageCycles, "Vintage");
                    ui.selectable_value(&mut slot.circuit.bus_leakage, BusLeakage::PhysicalTime, "Physical RC");
                    ui.selectable_value(&mut slot.circuit.bus_leakage, BusLeakage::ZeroDrift, "Zero-drift");
                });
        });
        ui.horizontal(|ui| {
            caption(ui, "OPAMP", p.tx_dim);
            egui::ComboBox::from_id_salt("opamp_mode")
                .width(115.0)
                .selected_text(match slot.circuit.opamp_mode {
                    OpAmpMode::Vintage => "Vintage CAP1",
                    OpAmpMode::Fantasy => "Fantasy Analytic",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut slot.circuit.opamp_mode, OpAmpMode::Vintage, "Vintage CAP1");
                    ui.selectable_value(&mut slot.circuit.opamp_mode, OpAmpMode::Fantasy, "Fantasy Analytic");
                });
            ui.checkbox(&mut slot.circuit.dac_balanced, "DC-bal DAC");
        });
        caption(ui, "FANTASY ANALYTIC ENABLES INSTANT CONTINUOUS LIVE VDD", p.tx_dim);
    }

    fn dac_block(&self, ui: &mut egui::Ui, slot: &mut ChipSlot, settled: &mut bool, released: &mut bool, p: Palette) {
        let stock = sidv_core::DacParams::for_model(slot.chip_model());
        for envelope in [false, true] {
            ui.push_id(envelope, |ui| {
                ui.horizontal(|ui| {
                    let target = if envelope { &mut slot.env_dac } else { &mut slot.dac };
                    let mut dac = target.unwrap_or(stock);
                    caption(ui, if envelope { "ENV" } else { "WAV" }, p.env);
                    let mut ratio = dac.r2r_ratio;
                    let r = ui.add(egui::Slider::new(&mut ratio, 1.0..=4.0).fixed_decimals(2));
                    if r.changed() {
                        dac.r2r_ratio = ratio;
                    }
                    *settled &= !r.dragged();
                    *released |= r.drag_stopped();
                    caption(ui, "LK", p.tx_dim);
                    let mut leak = dac.leakage * 100.0;
                    let r = ui.add(egui::Slider::new(&mut leak, 0.0..=20.0).logarithmic(true).fixed_decimals(1).suffix("%"));
                    if r.changed() {
                        dac.leakage = leak / 100.0;
                    }
                    *settled &= !r.dragged();
                    *released |= r.drag_stopped();
                    ui.checkbox(&mut dac.terminated, "T");
                    *target = (dac != stock).then_some(dac);
                    if target.is_some() && px_btn(ui, Vec2::new(26.0, 12.0), "STK", false, p.fantasy, 4).clicked() {
                        *target = None;
                    }
                });
            });
        }
        if slot.model.is_6581() && slot.model.is_physical() {
            let stock_cutoff = sidv_core::DacParams::for_model(sidv_core::ChipModel::Mos6581);
            let dac = &mut slot.circuit.mos6581.cutoff_dac;
            ui.push_id("cutoff_dac", |ui| {
                ui.horizontal(|ui| {
                    caption(ui, "CUT", p.filter);
                    let r = ui.add(egui::Slider::new(&mut dac.r2r_ratio, 1.0..=4.0).fixed_decimals(2));
                    *settled &= !r.dragged();
                    *released |= r.drag_stopped();
                    caption(ui, "LK", p.tx_dim);
                    let mut leak = dac.leakage * 100.0;
                    let r = ui.add(egui::Slider::new(&mut leak, 0.0..=20.0).logarithmic(true).fixed_decimals(1).suffix("%"));
                    if r.changed() {
                        dac.leakage = leak / 100.0;
                    }
                    *settled &= !r.dragged();
                    *released |= r.drag_stopped();
                    ui.checkbox(&mut dac.terminated, "T");
                    if *dac != stock_cutoff && px_btn(ui, Vec2::new(26.0, 12.0), "STK", false, p.fantasy, 4).clicked() {
                        *dac = stock_cutoff;
                    }
                });
            });
        }
    }

    fn power_clock_block(&self, ui: &mut egui::Ui, slot: &mut ChipSlot, settled: &mut bool, released: &mut bool, p: Palette) {
        let physical = slot.model.is_physical();
        ui.add_enabled_ui(physical, |ui| {
            ui.horizontal(|ui| {
                let fb = &mut slot.circuit.ext_feedback;
                let mut on = *fb > 0.0;
                if ui.checkbox(&mut on, "EXT Fdbk").changed() {
                    *fb = if on { 0.5 } else { 0.0 };
                }
                if on {
                    let mut pot = *fb;
                    let r = ui.add(egui::Slider::new(&mut pot, 0.01..=1.0).fixed_decimals(2));
                    if r.changed() {
                        *fb = pot;
                    }
                    *settled &= !r.dragged();
                    *released |= r.drag_stopped();
                    egui::ComboBox::from_id_salt("fb_tap")
                        .width(86.0)
                        .selected_text(match slot.circuit.feedback_tap {
                            FeedbackTap::PreBoard => "Pre-board",
                            FeedbackTap::PostBoardJack => "Board jack",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut slot.circuit.feedback_tap, FeedbackTap::PreBoard, "Pre-board");
                            ui.selectable_value(&mut slot.circuit.feedback_tap, FeedbackTap::PostBoardJack, "Board jack");
                        });
                }
            });
            ui.horizontal(|ui| {
                caption(ui, "RES DRV", p.lfo[2]);
                let mut d = slot.circuit.res_drive;
                let r = ui.add(egui::Slider::new(&mut d, 0.0..=1.0).fixed_decimals(2));
                if r.changed() {
                    slot.circuit.res_drive = d;
                }
                *settled &= !r.dragged();
                *released |= r.drag_stopped();
                if slot.circuit.res_drive > 0.0 && px_btn(ui, Vec2::new(26.0, 12.0), "OFF", false, p.fantasy, 4).clicked() {
                    slot.circuit.res_drive = 0.0;
                }
            });
            ui.horizontal(|ui| {
                let (vdd, stock, range) = match slot.model {
                    ModelChoice::Ekv6581 => (&mut slot.circuit.mos6581.vdd, sidv_core::circuit::Circuit6581::STOCK.vdd, 3.0..=30.0),
                    ModelChoice::M8580 => (&mut slot.circuit.mos8580.vdd, sidv_core::circuit::Circuit8580::STOCK.vdd, 2.5..=24.0),
                    _ => return,
                };
                caption(ui, "VDD", p.err);
                let mut v = *vdd;
                let r = ui.add(egui::Slider::new(&mut v, range).fixed_decimals(2).suffix(" V"));
                if r.changed() {
                    *vdd = v;
                }
                *settled &= !r.dragged();
                *released |= r.drag_stopped();
                if (*vdd - stock).abs() > 1e-6 && px_btn(ui, Vec2::new(26.0, 12.0), "STK", false, p.err, 4).clicked() {
                    *vdd = stock;
                }
            });
        });
        let bus_hz = f64::from(self.clock());
        ui.horizontal(|ui| {
            caption(ui, "PHI2", p.env);
            let bend = &mut slot.circuit.clock_bend;
            let mut v = *bend;
            let r = ui.add(egui::Slider::new(&mut v, 0.01..=8.0).logarithmic(true).fixed_decimals(3).suffix("x"));
            if r.changed() {
                *bend = v;
            }
            let mhz = bus_hz * *bend / 1e6;
            caption(ui, &format!("{mhz:.3}MHZ {:+.1}ST", 12.0 * bend.log2()), p.tx_main);
            if (*bend - 1.0).abs() > 1e-5 && px_btn(ui, Vec2::new(26.0, 12.0), "STK", false, p.env, 4).clicked() {
                *bend = 1.0;
            }
        });
    }

    fn output_stage_block(&self, ui: &mut egui::Ui, slot: &mut ChipSlot, settled: &mut bool, released: &mut bool, p: Palette) {
        ui.horizontal(|ui| {
            caption(ui, "TOPOLOGY", p.tx_dim);
            let board = &mut slot.board;
            egui::ComboBox::from_id_salt("board_topology")
                .width(120.0)
                .selected_text(match board.topology {
                    BoardTopology::VintageLinear => "Vintage C64",
                    BoardTopology::FantasyStudio => "Fantasy Studio",
                    BoardTopology::FullC64 => "Full C64 (BJT+RF)",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut board.topology, BoardTopology::VintageLinear, "Vintage C64");
                    if ui.selectable_value(&mut board.topology, BoardTopology::FantasyStudio, "Fantasy Studio").clicked() {
                        *board = Board::FANTASY_STUDIO;
                    }
                    ui.selectable_value(&mut board.topology, BoardTopology::FullC64, "Full C64 (BJT+RF)");
                });
            const LOADS: [(&str, f64); 4] = [("32 Ω phones", 32.0), ("600 Ω", 600.0), ("10 kΩ line", 10e3), ("47 kΩ hi-Z", 47e3)];
            let preset = LOADS.iter().find(|pr| pr.1 == board.load_ohms).map_or("Custom", |pr| pr.0);
            caption(ui, "LOAD", p.tx_dim);
            egui::ComboBox::from_id_salt("outload").width(90.0).selected_text(preset).show_ui(ui, |ui| {
                for &(name, value) in &LOADS {
                    if ui.selectable_label(preset == name, name).clicked() {
                        board.load_ohms = value;
                    }
                }
            });
            let mut kohm = board.load_ohms / 1e3;
            let r = ui.add(egui::Slider::new(&mut kohm, 0.016..=100.0).logarithmic(true).suffix(" kΩ").fixed_decimals(3));
            if r.changed() {
                board.load_ohms = kohm * 1e3;
            }
            *settled &= !r.dragged();
            *released |= r.drag_stopped();
        });

        let board = &mut slot.board;
        ui.horizontal(|ui| {
            let mut c37 = board.c_lp > 0.0;
            if ui.checkbox(&mut c37, "C37 LP").changed() {
                board.c_lp = if c37 { Board::STOCK.c_lp } else { 0.0 };
            }
            ui.checkbox(&mut board.modulator, "RF Mod");
            for (label, value, scale, unit, range) in [
                ("BASE R", &mut board.r_base, 1e3, " kΩ", 0.1..=100.0),
                ("C OUT", &mut board.c_out, 1e-6, " uF", 0.01..=100.0),
            ] {
                caption(ui, label, p.tx_dim);
                let mut v = *value / scale;
                let r = ui.add(egui::Slider::new(&mut v, range).logarithmic(true).suffix(unit));
                if r.changed() {
                    *value = v * scale;
                }
                *settled &= !r.dragged();
                *released |= r.drag_stopped();
            }
        });

        let (is6581, vdd_scale) = if slot.model.is_6581() {
            (true, slot.circuit.mos6581.vdd_scale())
        } else {
            (false, slot.circuit.mos8580.vdd_scale())
        };
        let pin_dc = if is6581 { 6.0 } else { 4.75 } * vdd_scale;
        let resp = slot.board.response(pin_dc);
        let lp = if resp.lp_hz.is_finite() { format!("{:.1} KHZ", resp.lp_hz / 1e3) } else { "NONE".into() };
        let max_peak = if is6581 { 2.0 } else { 1.425 } * vdd_scale;
        ui.horizontal(|ui| {
            caption(ui, &format!("RESPONSE: HP {:.1} HZ · LP {lp} · {:+.1} DB", resp.hp_hz, 20.0 * resp.gain.log10()), p.cyan);
            if resp.clip_volts >= max_peak {
                caption(ui, "· NO CLIPPING", p.mint);
            } else {
                caption(ui, &format!("· CLIPS ABOVE {:.2}V PEAK", resp.clip_volts), p.env);
            }
        });
    }
}
