//! The 1541 Patch Drive Library modal: save the selected patch, and browse, load,
//! rename, delete, import and export `.svp` patches on the virtual drive, sized
//! cleanly for the 960×500+ 2X 16-bit console screen.

use eframe::egui::{self, RichText, Vec2};

use crate::engine::EngineCommand;
use crate::library::{Library, drive_path};
use crate::pixel;
use crate::synth::Synth;
use crate::theme::{caption, px_btn, px_btn_colored, px_label, px_panel, px_well};

#[derive(Default)]
pub struct LibraryUi {
    pub open: bool,
    library: Option<Library>,
    folder: String,
    selected: Option<String>,
    save_name: String,
    rename_to: Option<String>,
    new_folder: String,
    confirm_delete: Option<String>,
    status: String,
}

impl LibraryUi {
    fn lib(&mut self) -> Result<&mut Library, String> {
        if self.library.is_none() {
            self.library = Some(Library::open(&drive_path())?);
        }
        self.library.as_mut().ok_or_else(|| "no drive".to_string())
    }

    fn say(&mut self, r: Result<String, String>) {
        self.status = match r {
            Ok(s) => s,
            Err(e) => format!("ERR: {e}"),
        };
    }

    pub fn select(&mut self, name: &str) {
        self.open = true;
        self.selected = Some(name.to_string());
    }

    pub fn save(&mut self, synth: &mut Synth) {
        match synth.home(synth.slot) {
            Some((folder, name)) => {
                let r = self.save_to(synth, &folder, &name);
                self.say(r);
            }
            None => self.save_as(synth),
        }
    }

    pub fn save_as(&mut self, synth: &Synth) {
        self.open = true;
        self.save_name = synth.names[synth.slot].clone();
        if let Some((folder, _)) = synth.home(synth.slot) {
            self.folder = folder;
        }
    }

    fn save_to(&mut self, synth: &mut Synth, folder: &str, name: &str) -> Result<String, String> {
        let slot = synth.slot;
        let chips: Vec<_> = synth.slot_chips(slot).into_iter().map(|c| synth.chips[c]).collect();
        let patch = synth.patches[slot];
        self.lib()?.save(folder, name, &patch, &chips)?;
        synth.mark_saved(slot, folder, name);
        Ok(format!("Saved {name}"))
    }

    fn load(&mut self, synth: &mut Synth, name: &str, emit: &mut impl FnMut(EngineCommand)) -> Result<String, String> {
        let folder = self.folder.clone();
        let (patch, chips) = self.lib()?.load(&folder, name)?;
        let notice = self.lib()?.load_notice().map(str::to_owned);
        let slot = synth.slot;
        synth.load_patch(slot, patch, chips, emit);
        synth.mark_saved(slot, &folder, name);
        Ok(if let Some(notice) = notice {
            format!("Loaded {name} into P{}. {notice}", slot + 1)
        } else {
            format!("Loaded {name} into patch {}", slot + 1)
        })
    }

    pub fn show(&mut self, ctx: &egui::Context, synth: &mut Synth, emit: &mut impl FnMut(EngineCommand)) {
        if !self.open {
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.open = false;
            return;
        }
        if self.save_name.is_empty() {
            self.save_name = synth.names[synth.slot].clone();
        }
        let p = pixel::palette(ctx);
        let screen = ctx.screen_rect();
        let size = Vec2::new(620.0_f32.min(screen.width() - 24.0), 348.0_f32.min(screen.height() - 36.0));
        let pos = screen.center() - size * 0.5;
        let mut close = false;

        egui::Area::new(egui::Id::new("sidv_library_modal")).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
            px_panel(ui, size, "1541 PATCH DRIVE · LIBRARY", p.env, 5, |hdr, ui| {
                if px_btn_colored(hdr, Vec2::new(34.0, 12.0), "ESC X", false, p.err, p.err, 4).clicked() {
                    close = true;
                }
                let (folders, free, path) = match self.lib() {
                        Ok(lib) => (lib.folders().unwrap_or_default(), lib.free_bytes(), lib.path().display().to_string()),
                        Err(e) => {
                            px_label(ui, &format!("DRIVE ERROR: {e}"), p.err);
                            return;
                        }
                    };
                    if !folders.contains(&self.folder) {
                        self.folder.clear();
                    }
                    let folder = self.folder.clone();
                    let patches: Vec<(String, u32)> = self.lib().and_then(|l| l.patches(&folder)).unwrap_or_default();
                    let slot = synth.slot;
                    let iw = ui.available_width();

                    // Save As strip
                    px_well(ui, Vec2::new(iw, 24.0), false, None, |ui| {
                        ui.horizontal(|ui| {
                            caption(ui, &format!("SAVE P{} AS:", slot + 1), p.osc[slot % 3]);
                            ui.add(egui::TextEdit::singleline(&mut self.save_name).desired_width(160.0).char_limit(24));
                            caption(ui, &format!("IN {}", if folder.is_empty() { "/" } else { folder.as_str() }), p.tx_dim);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if px_btn(ui, Vec2::new(82.0, 15.0), "SAVE TO DRIVE", true, p.mint, 4).clicked() {
                                    let name = self.save_name.trim().to_string();
                                    let r = self.save_to(synth, &folder, &name);
                                    self.say(r);
                                }
                            });
                        });
                    });

                    // Folders & Patches columns
                    let body_h = (ui.available_height() - 42.0).max(160.0);
                    let col_l = 178.0;
                    let col_r = (iw - col_l - 4.0).max(220.0);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        // Folders column
                        px_well(ui, Vec2::new(col_l, body_h), true, None, |ui| {
                            caption(ui, "FOLDERS", p.tx_dim);
                            egui::ScrollArea::vertical().id_salt("lib folders").max_height(body_h - 46.0).auto_shrink([false, false]).show(ui, |ui| {
                                for f in &folders {
                                    let label = if f.is_empty() { "/ (ROOT)".to_string() } else { format!("{f}/") };
                                    if ui.selectable_label(self.folder == *f, RichText::new(label).monospace().size(11.0)).clicked() {
                                        self.folder = f.clone();
                                        self.selected = None;
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut self.new_folder).hint_text("new folder").desired_width(108.0).char_limit(24));
                                if px_btn(ui, Vec2::new(42.0, 15.0), "MKDIR", false, p.cyan, 4).clicked() {
                                    let name = self.new_folder.trim().to_string();
                                    let r = self.lib().and_then(|l| l.mkdir(&name)).map(|()| format!("Created {name}"));
                                    if r.is_ok() {
                                        self.new_folder.clear();
                                    }
                                    self.say(r);
                                }
                            });
                            if !folder.is_empty() && patches.is_empty() && px_btn(ui, Vec2::new(col_l - 8.0, 14.0), "DEL EMPTY FOLDER", false, p.err, 4).clicked() {
                                let r = self.lib().and_then(|l| l.delete("", &folder)).map(|()| format!("Deleted {folder}"));
                                self.say(r);
                            }
                        });

                        // Patches column
                        px_well(ui, Vec2::new(col_r, body_h), true, None, |ui| {
                            caption(ui, &format!("PATCHES IN {} (DOUBLE-CLICK TO LOAD)", if folder.is_empty() { "/" } else { folder.as_str() }), p.tx_dim);
                            egui::ScrollArea::vertical().id_salt("lib patches").max_height(body_h - 52.0).auto_shrink([false, false]).show(ui, |ui| {
                                if patches.is_empty() {
                                    caption(ui, "NO PATCHES HERE YET", p.tx_dim);
                                }
                                for (name, sz) in &patches {
                                    let on = self.selected.as_deref() == Some(name.as_str());
                                    let r = ui.selectable_label(on, RichText::new(format!("{name:<24} {sz:>4} B")).monospace().size(11.0));
                                    if r.clicked() {
                                        self.selected = Some(name.clone());
                                        self.rename_to = None;
                                        self.confirm_delete = None;
                                    }
                                    if r.double_clicked() {
                                        let res = self.load(synth, name, emit);
                                        self.say(res);
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                if let Some(name) = self.selected.clone() {
                                    if px_btn(ui, Vec2::new(66.0, 15.0), &format!("LOAD P{}", slot + 1), true, p.mint, 4).clicked() {
                                        let r = self.load(synth, &name, emit);
                                        self.say(r);
                                    }
                                    if px_btn(ui, Vec2::new(46.0, 15.0), "RENAME", false, p.tx_main, 4).clicked() {
                                        self.rename_to = Some(name.clone());
                                    }
                                    let del = if self.confirm_delete.as_deref() == Some(name.as_str()) { "CONFIRM?" } else { "DELETE" };
                                    if px_btn_colored(ui, Vec2::new(50.0, 15.0), del, false, p.err, p.err, 4).clicked() {
                                        if self.confirm_delete.as_deref() == Some(name.as_str()) {
                                            let r = self.lib().and_then(|l| l.delete(&folder, &name)).map(|()| format!("Deleted {name}"));
                                            self.selected = None;
                                            self.confirm_delete = None;
                                            self.say(r);
                                        } else {
                                            self.confirm_delete = Some(name.clone());
                                        }
                                    }
                                    if px_btn(ui, Vec2::new(50.0, 15.0), "EXPORT", false, p.cyan, 4).clicked()
                                        && let Some(to) = rfd::FileDialog::new().set_file_name(format!("{name}.svp")).add_filter("SIDVicious patch", &["svp"]).save_file()
                                    {
                                        let r = self.lib().and_then(|l| l.export(&folder, &name, &to)).map(|()| format!("Exported {}", to.display()));
                                        self.say(r);
                                    }
                                }
                                if px_btn_colored(ui, Vec2::new(54.0, 15.0), "IMPORT", false, p.cyan, p.cyan, 4).clicked()
                                    && let Some(from) = rfd::FileDialog::new().add_filter("SIDVicious patch", &["svp"]).pick_file()
                                {
                                    let r = self.lib().and_then(|l| l.import(&from, &folder)).map(|n| format!("Imported {n}"));
                                    self.say(r);
                                }
                            });
                            if let Some(name) = self.selected.clone()
                                && let Some(mut to) = self.rename_to.take()
                            {
                                ui.horizontal(|ui| {
                                    ui.add(egui::TextEdit::singleline(&mut to).desired_width(140.0).char_limit(24));
                                    if px_btn(ui, Vec2::new(32.0, 14.0), "OK", true, p.mint, 4).clicked() {
                                        let r = self.lib().and_then(|l| l.rename(&folder, &name, to.trim())).map(|()| format!("Renamed to {}", to.trim()));
                                        if r.is_ok() {
                                            self.selected = Some(to.trim().to_string());
                                        }
                                        self.say(r);
                                    } else {
                                        self.rename_to = Some(to);
                                    }
                                });
                            }
                        });
                    });

                    // Footer status
                    ui.horizontal(|ui| {
                        let st_col = if self.status.starts_with("ERR") { p.err } else { p.mint };
                        caption(ui, &self.status, st_col);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let short_path: String = path.chars().rev().take(36).collect::<String>().chars().rev().collect();
                            caption(ui, &format!("{short_path} · {} KB FREE", free / 1024), p.tx_dim);
                        });
                    });
                },
            );
        });
        if close {
            self.open = false;
        }
    }
}
