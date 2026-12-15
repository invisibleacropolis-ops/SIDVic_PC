//! The Tables page: a full-height 16-bit pixel tracker editor for the edited
//! patch's three oscillator tables (`sidv_fw::tracker`), side by side like C64
//! tracker channels. (Mod Matrix now lives directly on the Synth front page,
//! giving Tables maximum vertical room.)

use eframe::egui::{self, Color32, Key, Pos2, Sense, Stroke, Vec2};
use sidv_fw::os::sync::{Division, SyncMode};
use sidv_fw::tracker::{Command, Note, ROWS, Row, Switch, Table, WaveCell};

use crate::engine::{EngineCommand, Snapshot};
use crate::pixel::{self, Palette};
use crate::synth::{KEYS, Synth, note_name};
use crate::theme::{self, caption, choice, knob_u8, px_btn, px_btn_colored, px_label, px_panel, px_well};

/// Tracker columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Col {
    Note,
    Wave,
    Sync,
    Ring,
    Gate,
    Pulse,
    Cutoff,
    Cmd,
}

const COLS: [Col; 8] = [Col::Note, Col::Wave, Col::Sync, Col::Ring, Col::Gate, Col::Pulse, Col::Cutoff, Col::Cmd];

impl Col {
    fn width(self) -> f32 {
        match self {
            Col::Note => 30.0,
            Col::Wave => 40.0,
            Col::Sync | Col::Ring | Col::Gate => 12.0,
            Col::Pulse => 26.0,
            Col::Cutoff => 20.0,
            Col::Cmd => 28.0,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Col::Note => "NOTE",
            Col::Wave => "WAVE",
            Col::Sync => "S",
            Col::Ring => "R",
            Col::Gate => "G",
            Col::Pulse => "PLS",
            Col::Cutoff => "CUT",
            Col::Cmd => "CMD",
        }
    }
}

/// The editor's cursor and state.
pub struct Tracker {
    pub table: usize,
    pub row: usize,
    pub col: Col,
    clipboard: Option<Row>,
    scroll_to_cursor: bool,
    scale: f32,
    pub audition: bool,
}

impl Default for Tracker {
    fn default() -> Self {
        Self { table: 0, row: 0, col: Col::Note, clipboard: None, scroll_to_cursor: false, scale: 1.0, audition: true }
    }
}

const ROW_H: f32 = 13.0;

/// Ready-made tables: (name, speed, rows).
fn templates() -> Vec<(&'static str, u8, Vec<Row>)> {
    let fixed = |wave: u8, n: u8| Row { wave: WaveCell::Bits(wave), note: Note::Fixed(n), gate: Switch::On, ..Row::EMPTY };
    let up = |n: u8| Row { note: Note::Up(n), ..Row::EMPTY };
    let hold = |at: u8| [Row { gate: Switch::Off, ..Row::EMPTY }, Row { command: Command::Jump(at), ..Row::EMPTY }];
    let mut kick = vec![fixed(0x80, 72), fixed(0x10, 48), fixed(0x10, 43), fixed(0x10, 39), fixed(0x10, 36), fixed(0x10, 33), fixed(0x10, 31)];
    kick.extend(hold(7));
    let mut snare = vec![fixed(0x80, 66), fixed(0x40, 50), fixed(0x80, 64), fixed(0x80, 62), fixed(0x80, 61), fixed(0x80, 60)];
    snare.extend(hold(6));
    let mut hat = vec![fixed(0x80, 92), fixed(0x80, 94)];
    hat.extend(hold(2));
    let pluck = vec![
        Row { pulse: Some(0x080), ..Row::EMPTY },
        Row { pulse: Some(0x200), ..Row::EMPTY },
        Row { pulse: Some(0x400), ..Row::EMPTY },
        Row { pulse: Some(0x600), ..Row::EMPTY },
        Row { command: Command::End, ..Row::EMPTY },
    ];
    vec![
        ("KICK", 1, kick),
        ("SNARE", 1, snare),
        ("HI-HAT", 1, hat),
        ("ARP MAJ", 3, vec![up(0), up(4), up(7), Row { command: Command::Jump(0), ..Row::EMPTY }]),
        ("ARP MIN", 3, vec![up(0), up(3), up(7), Row { command: Command::Jump(0), ..Row::EMPTY }]),
        ("OCTAVES", 3, vec![up(0), up(12), Row { command: Command::Jump(0), ..Row::EMPTY }]),
        ("PLUCK PWM", 2, pluck),
    ]
}

impl Synth {
    /// The full-height 16-bit Tracker Tables page.
    pub fn tables_page(&mut self, ui: &mut egui::Ui, snap: &Snapshot, mut emit: impl FnMut(EngineCommand)) {
        let p = pixel::palette(ui.ctx());
        let sid = self.slot_chips(self.slot).first().copied();
        self.learn.slot = self.slot as u8;
        self.learn.bindings.clone_from(&snap.bindings);
        self.learn.learning = snap.learning.filter(|(s, _)| usize::from(*s) == self.slot).map(|(_, pr)| pr);
        self.begin_mods(ui.ctx(), snap);
        let playing = sid.and_then(|c| snap.table_rows.get(c).copied()).unwrap_or([None; 3]);
        self.tracker_keys(ui.ctx());

        let avail = ui.available_size();
        let gap = 4.0;
        let side_w = (avail.x * 0.275).clamp(242.0, 290.0).floor();
        let grid_w = (avail.x - side_w - gap).max(520.0);
        self.tracker.scale = ((grid_w - 42.0) / (3.0 * table_width())).clamp(1.0, 1.8);

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let osc_col = p.osc[self.tracker.table];
            px_panel(ui, Vec2::new(grid_w, avail.y), &format!("TRACKER TABLES · PATCH {}", self.slot + 1), osc_col, 4, |hdr, ui| {
                theme::px_toggle(hdr, Vec2::new(72.0, 12.0), "AUDITION", &mut self.tracker.audition, p.mint, 4);
                if px_btn(hdr, Vec2::new(12.0, 12.0), "+", false, p.tx_hi, 4).clicked() {
                    self.octave = (self.octave + 1).min(7);
                }
                caption(hdr, &format!("OCT {}", self.octave), p.tx_hi);
                if px_btn(hdr, Vec2::new(12.0, 12.0), "-", false, p.tx_hi, 4).clicked() {
                    self.octave = self.octave.saturating_sub(1);
                }
                for s in (0..sidv_fw::os::rack::MAX_PATCHES).rev() {
                    if self.layout.slots[s].enabled && px_btn(hdr, Vec2::new(18.0, 12.0), &format!("P{}", s + 1), s == self.slot, p.osc[s % 3], 4).clicked() {
                        self.slot = s;
                    }
                }
                self.table_header(ui, playing, p);
                self.table_grid(ui, playing, p);
            });

            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = gap;
                let cell_h = 148.0;
                let tmpl_h = 110.0;
                let keys_h = (avail.y - cell_h - tmpl_h - 2.0 * gap).max(110.0);
                px_panel(ui, Vec2::new(side_w, cell_h), "CELL INSPECTOR", osc_col, 3, |_, ui| self.cell_inspector(ui, p));
                px_panel(ui, Vec2::new(side_w, tmpl_h), "TEMPLATES", p.env, 3, |_, ui| self.template_panel(ui, p));
                px_panel(ui, Vec2::new(side_w, keys_h), "TRACKER KEYS", p.cyan, 3, |_, ui| help(ui, p));
            });
        });

        self.commit_patches(&mut emit);
        self.commit_learn(&mut emit);
    }

    fn table_header(&mut self, ui: &mut egui::Ui, playing: [Option<u8>; 3], p: Palette) {
        let (patch, lr) = (&mut self.patches[self.slot], &mut self.learn);
        let s = self.tracker.scale;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(22.0);
            for (i, &now) in playing.iter().enumerate() {
                let accent = p.osc[i];
                let w = (table_width() * s).floor();
                px_well(ui, Vec2::new(w - 4.0, 50.0), false, Some(accent), |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        let id = |k: u16| sidv_fw::param::ParamId(i as u16 * 32 + k);
                        let o = &mut patch.osc[i];
                        if o.table_sync == SyncMode::Off {
                            lr.attach(&knob_u8(ui, "SPD", &mut o.table_speed, 127, 0, accent), id(24));
                        } else {
                            lr.attach(&crate::synth::division_knob(ui, "ROW", &mut o.table_division, Division::SIXTEENTH, p.env), id(26));
                        }
                        let update_hz = patch.speed;
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.horizontal(|ui| {
                                if px_btn_colored(ui, Vec2::new(36.0, 11.0), &format!("OSC {}", i + 1), self.tracker.table == i, accent, accent, 4).clicked() {
                                    self.tracker.table = i;
                                }
                                let st = match now {
                                    Some(r) => format!("▶{r:02X}"),
                                    None => "STOP".into(),
                                };
                                caption(ui, &st, if now.is_some() { accent } else { p.tx_dim });
                            });
                            let rate_str = if o.table_sync != SyncMode::Off {
                                format!("PER {}", o.table_division.name())
                            } else if o.table_speed == 0 {
                                "OFF (SPD 0)".into()
                            } else {
                                format!("{:.0} ROWS/S", f32::from(update_hz) / f32::from(o.table_speed))
                            };
                            caption(ui, &rate_str, if o.table_sync != SyncMode::Off { p.env } else { p.tx_dim });
                            lr.attach(&crate::synth::sync_choice(ui, &mut o.table_sync), id(25));
                        });
                    });
                });
                ui.add_space(4.0);
            }
        });
    }

    fn table_grid(&mut self, ui: &mut egui::Ui, playing: [Option<u8>; 3], p: Palette) {
        let s = self.tracker.scale;
        // Column headers
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let (r0, _) = ui.allocate_exact_size(Vec2::new(22.0, 11.0), Sense::hover());
            pixel::draw_text(ui.painter(), Pos2::new(r0.left() + 2.0, r0.top() + 2.0), "ROW", p.tx_dim, 4, false);
            for t in 0..3 {
                for c in COLS {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new((c.width() * s).floor(), 11.0), Sense::hover());
                    pixel::draw_text_center(ui.painter(), rect.center().x, rect.top() + 2.0, c.title(), p.osc[t], 4, false);
                }
                ui.add_space((8.0 * s).floor());
            }
        });

        let scroll_to = std::mem::take(&mut self.tracker.scroll_to_cursor);
        let grid_h = ui.available_height().max(80.0);
        let grid_w = ui.available_width();
        px_well(ui, Vec2::new(grid_w, grid_h), true, None, |ui| {
            egui::ScrollArea::vertical().id_salt("tracker").max_height(grid_h - 4.0).auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                for row in 0..ROWS {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(19.0, ROW_H), Sense::hover());
                        let beat = row % 4 == 0;
                        pixel::draw_text(ui.painter(), Pos2::new(rect.left() + 2.0, rect.top() + 3.0), &format!("{row:02X}"), if beat { p.tx_hi } else { p.tx_dim }, 4, beat);
                        for (t, &now) in playing.iter().enumerate() {
                            self.grid_row(ui, t, row, now == Some(row as u8), scroll_to, p);
                            ui.add_space((8.0 * s).floor());
                        }
                    });
                }
            });
        });
    }

    fn grid_row(&mut self, ui: &mut egui::Ui, t: usize, row: usize, playhead: bool, scroll_to: bool, p: Palette) {
        let accent = p.osc[t];
        let table = &self.patches[self.slot].tables[t];
        let r = table.rows[row];
        let live = reachable(table)[row];
        let s = self.tracker.scale;
        let beat_bg = if row.is_multiple_of(4) { pixel::with_alpha(Color32::WHITE, 10) } else { Color32::TRANSPARENT };

        for c in COLS {
            let (rect, resp) = ui.allocate_exact_size(Vec2::new((c.width() * s).floor(), ROW_H), Sense::click());
            let cursor = self.tracker.table == t && self.tracker.row == row && self.tracker.col == c;
            let painter = ui.painter();
            let fill = if playhead {
                theme::dim(accent, 0.45)
            } else if self.tracker.table == t && self.tracker.row == row {
                p.hdr_plaque
            } else {
                beat_bg
            };
            if fill != Color32::TRANSPARENT {
                painter.rect_filled(rect, 0.0, fill);
            }
            if cursor {
                painter.rect_stroke(rect.shrink(0.5), 0.0, Stroke::new(1.0, accent), egui::StrokeKind::Inside);
                if scroll_to {
                    resp.scroll_to_me(Some(egui::Align::Center));
                }
            }
            let dimk = if live { 1.0 } else { 0.45 };
            let empty = theme::dim(p.tx_dim, dimk * 0.7);
            let ink = |col: Color32| theme::dim(col, dimk);
            let ty = rect.top() + 3.0;
            match c {
                Col::Note => {
                    let (text, colour) = match r.note {
                        Note::Keep => ("···".to_string(), empty),
                        Note::Fixed(n) => (note_name(n + 12), ink(p.tx_hi)),
                        Note::Up(n) => (format!("+{n:02}"), ink(p.mint)),
                        Note::Down(n) => (format!("-{n:02}"), ink(p.err)),
                    };
                    pixel::draw_text_center(painter, rect.center().x, ty, &text, colour, 4, live);
                }
                Col::Wave => match r.wave {
                    WaveCell::Keep => pixel::draw_text_center(painter, rect.center().x, ty, "····", empty, 4, false),
                    WaveCell::Off => pixel::draw_text_center(painter, rect.center().x, ty, "OFF", ink(p.err), 4, live),
                    WaveCell::Bits(b) => {
                        let step = rect.width() / 4.0;
                        for (k, (bit, letter)) in [(0x10u8, "T"), (0x20, "S"), (0x40, "P"), (0x80, "N")].iter().enumerate() {
                            let cx = rect.left() + step * (k as f32 + 0.5);
                            let on = b & bit != 0;
                            pixel::draw_text_center(painter, cx, ty, letter, if on { ink(accent) } else { empty }, 4, on && live);
                        }
                    }
                },
                Col::Sync | Col::Ring | Col::Gate => {
                    let (sw, letter) = match c {
                        Col::Sync => (r.sync, "S"),
                        Col::Ring => (r.ring, "R"),
                        _ => (r.gate, "G"),
                    };
                    let (text, colour) = match sw {
                        Switch::Keep => ("·", empty),
                        Switch::On => (letter, ink(p.mint)),
                        Switch::Off => ("X", ink(p.err)),
                    };
                    pixel::draw_text_center(painter, rect.center().x, ty, text, colour, 4, sw != Switch::Keep && live);
                }
                Col::Pulse => {
                    let (text, colour) = r.pulse.map_or(("···".to_string(), empty), |v| (format!("{v:03X}"), ink(p.cyan)));
                    pixel::draw_text_center(painter, rect.center().x, ty, &text, colour, 4, r.pulse.is_some() && live);
                }
                Col::Cutoff => {
                    let (text, colour) = r.cutoff.map_or(("··".to_string(), empty), |v| (format!("{v:02X}"), ink(p.filter)));
                    pixel::draw_text_center(painter, rect.center().x, ty, &text, colour, 4, r.cutoff.is_some() && live);
                }
                Col::Cmd => {
                    let (text, colour) = match r.command {
                        Command::None => ("···".to_string(), empty),
                        Command::End => ("END".to_string(), ink(p.err)),
                        Command::Jump(to) => (format!("J{to:02X}"), ink(p.env)),
                    };
                    pixel::draw_text_center(painter, rect.center().x, ty, &text, colour, 4, r.command != Command::None && live);
                }
            }
            if resp.clicked() {
                (self.tracker.table, self.tracker.row, self.tracker.col) = (t, row, c);
            }
        }
    }

    fn cell_inspector(&mut self, ui: &mut egui::Ui, p: Palette) {
        let tr = &self.tracker;
        let (t, row, col) = (tr.table, tr.row, tr.col);
        let accent = p.osc[t];
        px_label(ui, &format!("OSC {} · ROW {row:02X} · {}", t + 1, col.title()), accent);
        let r = &mut self.patches[self.slot].tables[t].rows[row];
        match col {
            Col::Note => {
                let mut kind = match r.note {
                    Note::Keep => 0,
                    Note::Fixed(_) => 1,
                    Note::Up(_) => 2,
                    Note::Down(_) => 3,
                };
                let before = kind;
                choice(ui, &mut kind, &[(0, "KEEP"), (1, "FIXED"), (2, "UP"), (3, "DOWN")], accent);
                let mut v = match r.note {
                    Note::Keep => 0,
                    Note::Fixed(n) | Note::Up(n) | Note::Down(n) => n,
                };
                if kind != before && kind == 1 && before != 1 {
                    v = 48;
                }
                if kind != 0 {
                    ui.horizontal(|ui| {
                        ui.add(egui::Slider::new(&mut v, 0..=95));
                        let unit_txt = if kind == 1 { note_name(v + 12) } else { "ST".to_string() };
                        caption(ui, &unit_txt, p.tx_hi);
                    });
                }
                r.note = match kind {
                    1 => Note::Fixed(v),
                    2 => Note::Up(v),
                    3 => Note::Down(v),
                    _ => Note::Keep,
                };
            }
            Col::Wave => {
                let mut kind = match r.wave {
                    WaveCell::Keep => 0,
                    WaveCell::Off => 1,
                    WaveCell::Bits(_) => 2,
                };
                choice(ui, &mut kind, &[(0, "KEEP"), (1, "OFF"), (2, "WAVE")], accent);
                let mut bits = if let WaveCell::Bits(b) = r.wave { b } else { 0 };
                if kind == 2 {
                    ui.horizontal(|ui| {
                        for (bit, name) in [(0x10u8, "TRI"), (0x20, "SAW"), (0x40, "PLS"), (0x80, "NOI")] {
                            let mut on = bits & bit != 0;
                            if theme::toggle(ui, name, &mut on, accent).changed() {
                                bits ^= bit;
                            }
                        }
                    });
                    if bits == 0 {
                        bits = 0x40;
                    }
                }
                r.wave = match kind {
                    1 => WaveCell::Off,
                    2 => WaveCell::Bits(bits),
                    _ => WaveCell::Keep,
                };
            }
            Col::Sync | Col::Ring | Col::Gate => {
                let s = match col {
                    Col::Sync => &mut r.sync,
                    Col::Ring => &mut r.ring,
                    _ => &mut r.gate,
                };
                choice(ui, s, &[(Switch::Keep, "KEEP"), (Switch::On, "ON"), (Switch::Off, "OFF")], accent);
            }
            Col::Pulse => {
                let mut on = r.pulse.is_some();
                choice(ui, &mut on, &[(false, "KEEP"), (true, "SET")], accent);
                let mut v = r.pulse.unwrap_or(0x800);
                if on {
                    ui.add(egui::Slider::new(&mut v, 0..=4095).hexadecimal(3, false, true));
                    caption(ui, &format!("{:.0}% DUTY", f32::from(v) / 40.96), p.tx_dim);
                }
                r.pulse = on.then_some(v);
            }
            Col::Cutoff => {
                let mut on = r.cutoff.is_some();
                choice(ui, &mut on, &[(false, "KEEP"), (true, "SET")], accent);
                let mut v = r.cutoff.unwrap_or(64);
                if on {
                    ui.add(egui::Slider::new(&mut v, 0..=127));
                }
                r.cutoff = on.then_some(v);
            }
            Col::Cmd => {
                let mut kind = match r.command {
                    Command::None => 0,
                    Command::End => 1,
                    Command::Jump(_) => 2,
                };
                choice(ui, &mut kind, &[(0, "PLAY"), (1, "END"), (2, "JUMP")], accent);
                let mut to = if let Command::Jump(to) = r.command { to } else { 0 };
                if kind == 2 {
                    ui.add(egui::Slider::new(&mut to, 0..=(ROWS as u8 - 1)).hexadecimal(2, false, true));
                }
                r.command = match kind {
                    1 => Command::End,
                    2 => Command::Jump(to),
                    _ => Command::None,
                };
                caption(ui, "END & JUMP ROWS TAKE ZERO TIME", p.tx_dim);
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let bw = ((ui.available_width() - 6.0) / 3.0).floor();
            if px_btn(ui, Vec2::new(bw, 15.0), "CLR ROW", false, p.tx_main, 4).clicked() {
                self.patches[self.slot].tables[t].rows[row] = Row::EMPTY;
            }
            if px_btn(ui, Vec2::new(bw, 15.0), "INSERT", false, p.tx_main, 4).clicked() {
                insert_row(&mut self.patches[self.slot].tables[t], row);
            }
            if px_btn(ui, Vec2::new(bw, 15.0), "DELETE", false, p.err, 4).clicked() {
                delete_row(&mut self.patches[self.slot].tables[t], row);
            }
        });
    }

    /// Replace oscillator `t`'s table (of the edited chip) with template `k`.
    pub fn apply_template(&mut self, t: usize, k: usize) {
        let Some((_, speed, rows)) = templates().into_iter().nth(k) else { return };
        let p = &mut self.patches[self.slot];
        let mut table = Table::default();
        table.rows[0] = Row::EMPTY;
        for (i, r) in rows.into_iter().enumerate() {
            table.rows[i] = r;
        }
        p.tables[t] = table;
        p.osc[t].table_speed = speed;
    }

    fn template_panel(&mut self, ui: &mut egui::Ui, p: Palette) {
        let t = self.tracker.table;
        caption(ui, &format!("LOAD PRESET INTO OSC {}:", t + 1), p.tx_dim);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
            for (k, (name, _, _)) in templates().into_iter().enumerate() {
                let w = (pixel::text_width(name, 4) + 10.0).max(46.0);
                if px_btn(ui, Vec2::new(w, 15.0), name, false, p.env, 4).clicked() {
                    self.apply_template(t, k);
                }
            }
        });
        ui.horizontal(|ui| {
            if px_btn(ui, Vec2::new(56.0, 15.0), "CLEAR", false, p.err, 4).clicked() {
                self.patches[self.slot].tables[t] = Table::default();
            }
            for s in 0..3 {
                if s != t && px_btn(ui, Vec2::new(66.0, 15.0), &format!("COPY OSC{}", s + 1), false, p.osc[s], 4).clicked() {
                    let patch = &mut self.patches[self.slot];
                    patch.tables[t] = patch.tables[s];
                    patch.osc[t].table_speed = patch.osc[s].table_speed;
                }
            }
        });
    }

    /// The keys piano play leaves to the editor in the current column.
    pub fn tracker_skip_keys(&self) -> Vec<Key> {
        let mut skip = vec![Key::Delete, Key::Insert, Key::Backspace, Key::Space, Key::Period, Key::Tab];
        match self.tracker.col {
            Col::Wave => skip.extend([Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4]),
            Col::Pulse | Col::Cutoff | Col::Cmd => skip.extend(KEYS.iter().map(|k| k.0)),
            _ => {}
        }
        if !self.tracker.audition {
            skip.extend(KEYS.iter().map(|k| k.0));
        }
        skip
    }

    fn tracker_keys(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let octave = self.octave;
        let events = ctx.input(|i| i.events.clone());
        for ev in events {
            let egui::Event::Key { key, pressed: true, modifiers, .. } = ev else {
                continue;
            };
            let tr = &mut self.tracker;
            let table = &mut self.patches[self.slot].tables[tr.table];
            let r = &mut table.rows[tr.row];
            let ci = COLS.iter().position(|c| *c == tr.col).unwrap_or(0);
            let shift = modifiers.shift;
            match key {
                Key::ArrowUp if shift => step_value(r, tr.col, 1),
                Key::ArrowDown if shift => step_value(r, tr.col, -1),
                Key::ArrowUp => tr.row = tr.row.saturating_sub(1),
                Key::ArrowDown => tr.row = (tr.row + 1).min(ROWS - 1),
                Key::ArrowLeft => {
                    if ci > 0 {
                        tr.col = COLS[ci - 1];
                    } else if tr.table > 0 {
                        tr.table -= 1;
                        tr.col = Col::Cmd;
                    }
                }
                Key::ArrowRight => {
                    if ci + 1 < COLS.len() {
                        tr.col = COLS[ci + 1];
                    } else if tr.table < 2 {
                        tr.table += 1;
                        tr.col = Col::Note;
                    }
                }
                Key::Tab => tr.table = if shift { (tr.table + 2) % 3 } else { (tr.table + 1) % 3 },
                Key::PageUp => tr.row = tr.row.saturating_sub(16),
                Key::PageDown => tr.row = (tr.row + 16).min(ROWS - 1),
                Key::Home => tr.row = 0,
                Key::End => tr.row = table.used_rows().saturating_sub(1),
                Key::Delete | Key::Period => clear_cell(r, tr.col),
                Key::Insert => insert_row(table, tr.row),
                Key::Backspace => {
                    delete_row(table, tr.row);
                    tr.row = tr.row.saturating_sub(1);
                }
                Key::C if modifiers.command => tr.clipboard = Some(*r),
                Key::V if modifiers.command => {
                    if let Some(c) = tr.clipboard {
                        *r = c;
                        tr.row = (tr.row + 1).min(ROWS - 1);
                    }
                }
                _ => {
                    if modifiers.command {
                        continue;
                    }
                    let advance = edit_cell(r, tr.col, key, octave);
                    if advance {
                        tr.row = (tr.row + 1).min(ROWS - 1);
                    }
                }
            }
            tr.scroll_to_cursor = true;
        }
    }
}

fn table_width() -> f32 {
    COLS.iter().map(|c| c.width()).sum::<f32>() + 8.0
}

fn reachable(t: &Table) -> [bool; ROWS] {
    let mut seen = [false; ROWS];
    let mut pos = 0;
    for _ in 0..ROWS * 2 {
        if pos >= ROWS || seen[pos] {
            break;
        }
        seen[pos] = true;
        match t.rows[pos].command {
            Command::None => pos += 1,
            Command::End => break,
            Command::Jump(to) => pos = usize::from(to),
        }
    }
    seen
}

fn clear_cell(r: &mut Row, col: Col) {
    match col {
        Col::Note => r.note = Note::Keep,
        Col::Wave => r.wave = WaveCell::Keep,
        Col::Sync => r.sync = Switch::Keep,
        Col::Ring => r.ring = Switch::Keep,
        Col::Gate => r.gate = Switch::Keep,
        Col::Pulse => r.pulse = None,
        Col::Cutoff => r.cutoff = None,
        Col::Cmd => r.command = Command::None,
    }
}

fn insert_row(t: &mut Table, at: usize) {
    t.rows.copy_within(at..ROWS - 1, at + 1);
    t.rows[at] = Row::EMPTY;
    for r in &mut t.rows {
        if let Command::Jump(to) = &mut r.command
            && usize::from(*to) >= at
            && usize::from(*to) < ROWS - 1
        {
            *to += 1;
        }
    }
}

fn delete_row(t: &mut Table, at: usize) {
    t.rows.copy_within(at + 1..ROWS, at);
    t.rows[ROWS - 1] = Row::EMPTY;
    for r in &mut t.rows {
        if let Command::Jump(to) = &mut r.command
            && usize::from(*to) > at
        {
            *to -= 1;
        }
    }
}

fn hex_digit(key: Key) -> Option<u8> {
    use Key::*;
    Some(match key {
        Num0 => 0,
        Num1 => 1,
        Num2 => 2,
        Num3 => 3,
        Num4 => 4,
        Num5 => 5,
        Num6 => 6,
        Num7 => 7,
        Num8 => 8,
        Num9 => 9,
        A => 10,
        B => 11,
        C => 12,
        D => 13,
        E => 14,
        F => 15,
        _ => return None,
    })
}

fn edit_cell(r: &mut Row, col: Col, key: Key, octave: u8) -> bool {
    match col {
        Col::Note => {
            if let Some(&(_, off)) = KEYS.iter().find(|k| k.0 == key) {
                let midi = 12 * (u32::from(octave) + 1) + u32::from(off);
                r.note = Note::Fixed((midi.saturating_sub(12)).min(95) as u8);
                return true;
            }
            match key {
                Key::Plus | Key::Equals => r.note = Note::Up(note_value(r.note)),
                Key::Minus => r.note = Note::Down(note_value(r.note)),
                _ => {}
            }
            false
        }
        Col::Wave => {
            let bit = match key {
                Key::Num1 => 0x10,
                Key::Num2 => 0x20,
                Key::Num3 => 0x40,
                Key::Num4 => 0x80,
                Key::Num0 => {
                    r.wave = WaveCell::Off;
                    return false;
                }
                _ => return false,
            };
            let b = if let WaveCell::Bits(b) = r.wave { b } else { 0 };
            let b = b ^ bit;
            r.wave = if b == 0 { WaveCell::Off } else { WaveCell::Bits(b) };
            false
        }
        Col::Sync | Col::Ring | Col::Gate => {
            if key == Key::Space {
                let s = match col {
                    Col::Sync => &mut r.sync,
                    Col::Ring => &mut r.ring,
                    _ => &mut r.gate,
                };
                *s = match *s {
                    Switch::Keep => Switch::On,
                    Switch::On => Switch::Off,
                    Switch::Off => Switch::Keep,
                };
            }
            false
        }
        Col::Pulse => {
            if let Some(d) = hex_digit(key) {
                r.pulse = Some(((r.pulse.unwrap_or(0) << 4) | u16::from(d)) & 0xfff);
            }
            false
        }
        Col::Cutoff => {
            if let Some(d) = hex_digit(key) {
                r.cutoff = Some(((r.cutoff.unwrap_or(0) << 4) | d) & 0x7f);
            }
            false
        }
        Col::Cmd => {
            match key {
                Key::E => r.command = Command::End,
                Key::J => r.command = Command::Jump(0),
                _ => {
                    if let (Some(d), Command::Jump(to)) = (hex_digit(key), r.command) {
                        r.command = Command::Jump((((to << 4) | d) & 0x3f).min(ROWS as u8 - 1));
                    }
                }
            }
            false
        }
    }
}

fn note_value(n: Note) -> u8 {
    match n {
        Note::Keep => 0,
        Note::Fixed(v) | Note::Up(v) | Note::Down(v) => v,
    }
}

fn step_value(r: &mut Row, col: Col, d: i32) {
    let step = |v: i32, lo: i32, hi: i32| (v + d).clamp(lo, hi);
    match col {
        Col::Note => {
            r.note = match r.note {
                Note::Keep => Note::Fixed(48),
                Note::Fixed(v) => Note::Fixed(step(i32::from(v), 0, 95) as u8),
                Note::Up(v) => {
                    let s = i32::from(v) + d;
                    if s < 0 { Note::Down((-s) as u8) } else { Note::Up(s.min(95) as u8) }
                }
                Note::Down(v) => {
                    let s = -i32::from(v) + d;
                    if s < 0 { Note::Down((-s).min(95) as u8) } else { Note::Up(s as u8) }
                }
            }
        }
        Col::Pulse => r.pulse = Some(step(i32::from(r.pulse.unwrap_or(0x800)), 0, 4095) as u16),
        Col::Cutoff => r.cutoff = Some(step(i32::from(r.cutoff.unwrap_or(64)), 0, 127) as u8),
        Col::Cmd => {
            if let Command::Jump(to) = r.command {
                r.command = Command::Jump(step(i32::from(to), 0, ROWS as i32 - 1) as u8);
            }
        }
        _ => {}
    }
}

fn help(ui: &mut egui::Ui, p: Palette) {
    let iw = ui.available_width();
    let ih = ui.available_height();
    px_well(ui, Vec2::new(iw, ih), true, None, |ui| {
        egui::ScrollArea::vertical().id_salt("tracker_keys_scroll").auto_shrink([false, false]).show(ui, |ui| {
            for (k, what) in [
                ("ARROWS", "MOVE · SHIFT+UD: STEP"),
                ("TAB", "NEXT TABLE · PGUP/DN"),
                ("PIANO", "ENTER FIXED NOTE"),
                ("+ / -", "RELATIVE UP / DOWN"),
                ("1-4/0", "WAVE BITS / OFF"),
                ("SPACE", "CYCLE S / R / G"),
                ("0-9A-F", "HEX PULSE / CUTOFF"),
                ("E / J", "END / JUMP + HEX"),
                ("DEL/.", "CLEAR CELL"),
                ("INS/BS", "INSERT / DELETE ROW"),
                ("C-C/V", "COPY / PASTE ROW"),
            ] {
                ui.horizontal(|ui| {
                    caption(ui, k, p.env);
                    caption(ui, what, p.tx_main);
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jump(to: u8) -> Row {
        Row { command: Command::Jump(to), ..Row::EMPTY }
    }

    #[test]
    fn inserting_and_deleting_rows_keeps_jumps_on_their_rows() {
        let mut t = Table::default();
        t.rows[0] = Row { note: Note::Up(0), ..Row::EMPTY };
        t.rows[1] = Row { note: Note::Up(7), ..Row::EMPTY };
        t.rows[2] = jump(1);
        insert_row(&mut t, 1);
        assert_eq!(t.rows[3].command, Command::Jump(2), "the jump follows its target down");
        assert_eq!(t.rows[2].note, Note::Up(7));
        delete_row(&mut t, 1);
        assert_eq!(t.rows[2].command, Command::Jump(1), "and back up");
        assert_eq!(t.rows[1].note, Note::Up(7));
    }

    #[test]
    fn typing_fills_cells() {
        let mut r = Row::EMPTY;
        assert!(edit_cell(&mut r, Col::Note, Key::Z, 4));
        assert_eq!(r.note, Note::Fixed(48));
        assert_eq!(note_name(48 + 12), "C-4");
        edit_cell(&mut r, Col::Wave, Key::Num3, 4);
        edit_cell(&mut r, Col::Wave, Key::Num4, 4);
        assert_eq!(r.wave, WaveCell::Bits(0xc0));
        for k in [Key::Num8, Key::Num0, Key::Num0] {
            edit_cell(&mut r, Col::Pulse, k, 4);
        }
        assert_eq!(r.pulse, Some(0x800));
        edit_cell(&mut r, Col::Gate, Key::Space, 4);
        assert_eq!(r.gate, Switch::On);
        edit_cell(&mut r, Col::Cmd, Key::J, 4);
        edit_cell(&mut r, Col::Cmd, Key::Num4, 4);
        assert_eq!(r.command, Command::Jump(4));
        step_value(&mut r, Col::Note, 1);
        assert_eq!(r.note, Note::Fixed(49));
    }

    #[test]
    fn reachable_rows_stop_at_end_and_loops() {
        let mut t = Table::default();
        t.rows[0] = Row::EMPTY;
        t.rows[1] = jump(0);
        t.rows[2] = Row::EMPTY;
        let r = reachable(&t);
        assert!(r[0] && r[1] && !r[2]);
    }

    #[test]
    fn templates_fit_a_table() {
        for (name, _, rows) in templates() {
            assert!(rows.len() <= ROWS, "{name}");
            assert!(rows.iter().any(|r| r.command != Command::None), "{name} ends or loops");
        }
    }
}
