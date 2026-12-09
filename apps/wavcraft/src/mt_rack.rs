//! Multitrack Effects Rack panel (Track Effects and Clip Effects): keeps Multitrack effects
//! strictly scoped to the selected Multitrack track or clip so applying an effect in Multitrack
//! never touches the Waveform Editor document.
//!
//! - **Track Effects**: edits `track.mixer.inserts[0..10]` directly (processed in real time by
//!   `soundcraft-mix` during playback and mixdown), with a floating live parameter editor window
//!   (including an interactive frequency-response plot for `eq_7band` / `eq_1band`).
//! - **Clip Effects**: builds a WavCraft `RackConfig` and applies it to the selected clip(s)
//!   (automatically converting shared sources to unique copies first, with full Multitrack Undo).

use egui::{Align2, FontId, Pos2, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use soundcraft_dsp::{ParamInfo, PluginInfo, Unit, eq1_response, eq7_response};
use wavcraft_core::effects;
use wavcraft_core::multitrack::Multitrack;
use wavcraft_core::multitrack::soundcraft_model::{ClipId, INSERT_SLOTS, Insert, TrackId};
use wavcraft_core::rack::{GAIN_DB, RackConfig};

use crate::rack_panel::slot_effects;
use crate::theme;
use crate::v1;

/// Which target the Multitrack Effects Rack operates on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MtRackMode {
    #[default]
    Track,
    Clip,
}

/// Floating parameter editor open for one real-time Track Insert slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InsertEditor {
    pub track: TrackId,
    pub slot: usize,
}

/// Actions the Multitrack Effects Rack asks `MtView` / `WaveApp` to carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MtRackAction {
    TogglePlay,
    ApplyClipRack,
    EditClipSlot(usize),
}

/// UI state for the Multitrack Track / Clip Effects Rack.
pub struct MtRackState {
    pub mode: MtRackMode,
    pub clip_rack: RackConfig,
    pub open_insert: Option<InsertEditor>,
    pub note: String,
    pub actions: Vec<MtRackAction>,
}

impl Default for MtRackState {
    fn default() -> Self {
        Self { mode: MtRackMode::Track, clip_rack: RackConfig::new(), open_insert: None, note: String::new(), actions: Vec::new() }
    }
}

/// Curated real-time built-in `soundcraft-dsp` plugins suitable for Track Inserts (excludes instruments/generators).
pub fn track_plugins() -> Vec<&'static PluginInfo> {
    soundcraft_dsp::plugins().iter().copied().filter(|p| !p.is_instrument && !soundcraft_dsp::is_generator(p.id)).collect()
}

/// Count active (non-bypassed) track inserts on `track`.
pub fn active_insert_summary(mt: &Multitrack, track: TrackId) -> (usize, Option<String>) {
    let Some(t) = mt.session.track(track) else { return (0, None) };
    let mut count = 0usize;
    let mut first = None;
    for ins in t.mixer.inserts.iter().flatten() {
        if ins.active && !ins.bypass {
            count += 1;
            if first.is_none() {
                let label = soundcraft_dsp::plugin_info(&ins.plugin).map_or(ins.plugin.as_str(), |p| p.name);
                first = Some(label.to_string());
            }
        }
    }
    (count, first)
}

impl MtRackState {
    /// Draw the Multitrack Effects Rack inside the left-bottom sidebar (or Standard right dock).
    /// Returns `true` if a track insert was modified (so the caller can record undo & sync playback).
    pub fn show(&mut self, ui: &mut Ui, mt: &mut Multitrack, selected_track: Option<TrackId>, sel_clips: &[ClipId], playing: bool) -> bool {
        let pal = theme::pal();
        let mut session_edited = false;

        // Header: Track Effects | Clip Effects toggle.
        ui.horizontal(|ui| {
            let trk_on = self.mode == MtRackMode::Track;
            let trk_btn = egui::Button::new(egui::RichText::new("Track Effects").small().color(if trk_on { pal.accent } else { pal.text_dim }))
                .fill(if trk_on { pal.well } else { pal.track_header });
            if ui.add(trk_btn).on_hover_text("Real-time effects on the selected track").clicked() {
                self.mode = MtRackMode::Track;
            }
            let clp_on = self.mode == MtRackMode::Clip;
            let clp_btn = egui::Button::new(egui::RichText::new("Clip Effects").small().color(if clp_on { pal.accent } else { pal.text_dim }))
                .fill(if clp_on { pal.well } else { pal.track_header });
            if ui.add(clp_btn).on_hover_text("Apply WavCraft effects directly to the selected clip(s)").clicked() {
                self.mode = MtRackMode::Clip;
            }
        });
        ui.separator();

        match self.mode {
            MtRackMode::Track => {
                let tid = selected_track.filter(|id| mt.session.track(*id).is_some()).or_else(|| mt.track_ids().first().copied());
                let Some(tid) = tid else {
                    ui.weak("Select a track in Multitrack to add Track Effects.");
                    return false;
                };
                let track_name = mt.session.track(tid).map_or_else(|| "Track".to_string(), |t| t.name.clone());
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("Track: {track_name}")).strong().color(pal.accent));
                });
                ui.separator();

                let plugins = track_plugins();
                // Always keep strict margin so slot widgets can NEVER widen the sidebar panel.
                let slot_w = (ui.available_width() - 108.0).clamp(64.0, 260.0);
                for slot in 0..INSERT_SLOTS {
                    let current = mt.session.track(tid).and_then(|t| t.mixer.inserts.get(slot)).and_then(|o| o.clone());
                    let has_fx = current.is_some();
                    let active = current.as_ref().is_some_and(|i| i.active && !i.bypass);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.add_sized([16.0, 18.0], egui::Label::new(egui::RichText::new(format!("{}", slot + 1)).weak().monospace()));
                        let led_fill = if has_fx && active { pal.ok } else { pal.button_off };
                        let led_fg = if has_fx && active { pal.white } else { pal.text_dim };
                        if ui
                            .add_enabled(
                                has_fx,
                                egui::Button::new(egui::RichText::new(if active { "I" } else { "O" }).small().color(led_fg))
                                    .min_size(vec2(18.0, 18.0))
                                    .fill(led_fill),
                            )
                            .on_hover_text("Toggle track insert bypass")
                            .clicked()
                            && let Some(tr) = mt.session.track_mut(tid)
                            && let Some(Some(ins)) = tr.mixer.inserts.get_mut(slot)
                        {
                            ins.bypass = !ins.bypass;
                            ins.active = true;
                            session_edited = true;
                        }

                        let cur_id = current.as_ref().map(|i| i.plugin.as_str());
                        let shown = cur_id.map_or("(empty)", |id| soundcraft_dsp::plugin_info(id).map_or(id, |p| p.name));
                        let mut pick: Option<Option<&'static str>> = None;
                        egui::ComboBox::from_id_salt(("mt_track_slot", tid.0, slot)).selected_text(shown).width(slot_w).show_ui(ui, |ui| {
                            if ui.selectable_label(cur_id.is_none(), "(empty)").clicked() {
                                pick = Some(None);
                            }
                            for p in &plugins {
                                if ui.selectable_label(cur_id == Some(p.id), p.name).clicked() {
                                    pick = Some(Some(p.id));
                                }
                            }
                        });
                        if let Some(choice) = pick
                            && let Some(tr) = mt.session.track_mut(tid)
                        {
                            if tr.mixer.inserts.len() <= slot {
                                tr.mixer.inserts.resize(INSERT_SLOTS, None);
                            }
                            match choice {
                                None => {
                                    tr.mixer.inserts[slot] = None;
                                    if self.open_insert.as_ref().is_some_and(|e| e.track == tid && e.slot == slot) {
                                        self.open_insert = None;
                                    }
                                    session_edited = true;
                                }
                                Some(pid) if cur_id != Some(pid) => {
                                    tr.mixer.inserts[slot] = Some(Insert::new(pid));
                                    session_edited = true;
                                    if soundcraft_dsp::plugin_info(pid).is_some_and(|i| !i.params.is_empty()) {
                                        self.open_insert = Some(InsertEditor { track: tid, slot });
                                    }
                                }
                                _ => {}
                            }
                        }

                        let has_params = cur_id.and_then(soundcraft_dsp::plugin_info).is_some_and(|i| !i.params.is_empty());
                        if ui.add_enabled(has_params, egui::Button::new("Edit").small()).on_hover_text("Open track effect parameters").clicked() {
                            self.open_insert = Some(InsertEditor { track: tid, slot });
                        }
                    });
                }

                ui.separator();
                let any_active = mt.session.track(tid).is_some_and(|t| t.mixer.inserts.iter().flatten().any(|i| i.active && !i.bypass));
                let any_present = mt.session.track(tid).is_some_and(|t| t.mixer.inserts.iter().any(Option::is_some));
                ui.horizontal(|ui| {
                    let pwr_fill = if any_active { pal.ok } else { pal.button_off };
                    let pwr_fg = if any_active { pal.white } else { pal.text_dim };
                    if ui
                        .add_enabled(any_present, egui::Button::new(egui::RichText::new("Power").color(pwr_fg)).small().fill(pwr_fill))
                        .on_hover_text("Bypass or enable all inserts on this track")
                        .clicked()
                        && let Some(tr) = mt.session.track_mut(tid)
                    {
                        let next_bypass = any_active;
                        for ins in tr.mixer.inserts.iter_mut().flatten() {
                            ins.bypass = next_bypass;
                            ins.active = true;
                        }
                        session_edited = true;
                    }
                    if ui
                        .add(egui::Button::new(if playing { "\u{25A0} Stop" } else { "\u{25B6} Preview" }).small())
                        .on_hover_text("Play Multitrack session with track inserts live")
                        .clicked()
                    {
                        self.actions.push(MtRackAction::TogglePlay);
                    }
                    if ui.add_enabled(any_present, egui::Button::new("Clear").small()).on_hover_text("Clear all inserts on this track").clicked()
                        && let Some(tr) = mt.session.track_mut(tid)
                    {
                        tr.mixer.inserts.iter_mut().for_each(|s| *s = None);
                        self.open_insert = None;
                        session_edited = true;
                    }
                });
                ui.weak("Track Effects run live in real time during playback and mixdown.");
            }
            MtRackMode::Clip => {
                let valid_clips: Vec<ClipId> = sel_clips.iter().copied().filter(|c| mt.clip(*c).is_some_and(|x| x.is_audio())).collect();
                let clip_label = match valid_clips.len() {
                    0 => "(no audio clip selected)".to_string(),
                    1 => mt.clip(valid_clips[0]).map_or_else(|| "Clip".to_string(), |c| format!("Clip: {}", c.name)),
                    n => format!("{n} selected clips"),
                };
                ui.label(egui::RichText::new(clip_label).strong().color(if valid_clips.is_empty() { pal.text_dim } else { pal.accent }));
                ui.separator();

                let slot_w = (ui.available_width() - 108.0).clamp(64.0, 260.0);
                for i in 0..self.clip_rack.slots.len() {
                    self.clip_slot_row(ui, i, slot_w);
                }
                ui.separator();
                egui::Grid::new("mt_clip_rack_levels").num_columns(2).spacing([6.0, 3.0]).show(ui, |ui| {
                    ui.weak("Input:");
                    ui.add(
                        egui::Slider::new(&mut self.clip_rack.input_db, GAIN_DB.0..=GAIN_DB.1).suffix(" dB").clamping(egui::SliderClamping::Always),
                    );
                    ui.end_row();
                    ui.weak("Output:");
                    ui.add(
                        egui::Slider::new(&mut self.clip_rack.output_db, GAIN_DB.0..=GAIN_DB.1).suffix(" dB").clamping(egui::SliderClamping::Always),
                    );
                    ui.end_row();
                    ui.weak("Mix:");
                    ui.add(egui::Slider::new(&mut self.clip_rack.mix_pct, 0.0..=100.0).suffix(" %").clamping(egui::SliderClamping::Always));
                    ui.end_row();
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let pwr_fill = if self.clip_rack.power { pal.ok } else { pal.button_off };
                    let pwr_fg = if self.clip_rack.power { pal.white } else { pal.text_dim };
                    if ui
                        .add(egui::Button::new(egui::RichText::new("Power").color(pwr_fg)).small().fill(pwr_fill))
                        .on_hover_text("Toggle Clip Effects rack power")
                        .clicked()
                    {
                        self.clip_rack.power = !self.clip_rack.power;
                    }
                    if ui
                        .add(egui::Button::new(if playing { "\u{25A0} Stop" } else { "\u{25B6} Preview" }).small())
                        .on_hover_text("Play Multitrack session")
                        .clicked()
                    {
                        self.actions.push(MtRackAction::TogglePlay);
                    }
                    let can_apply = !valid_clips.is_empty() && self.clip_rack.is_active();
                    if ui
                        .add_enabled(can_apply, egui::Button::new("Apply").small())
                        .on_hover_text("Process selected Multitrack clip(s) through this rack (Undoable)")
                        .clicked()
                    {
                        self.actions.push(MtRackAction::ApplyClipRack);
                    }
                });
            }
        }

        if !self.note.is_empty() {
            ui.add_space(2.0);
            ui.weak(&self.note);
        }
        session_edited
    }

    fn clip_slot_row(&mut self, ui: &mut Ui, i: usize, slot_w: f32) {
        let pal = theme::pal();
        let current = self.clip_rack.slots[i].effect.clone();
        let has_fx = current.is_some();
        let enabled = self.clip_rack.slots[i].enabled;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_sized([16.0, 18.0], egui::Label::new(egui::RichText::new(format!("{}", i + 1)).weak().monospace()));
            let lit = has_fx && enabled && self.clip_rack.power;
            let led_fill = if lit { pal.ok } else { pal.button_off };
            let led_fg = if lit { pal.white } else { pal.text_dim };
            if ui
                .add_sized([18.0, 18.0], egui::Button::new(egui::RichText::new(if enabled { "I" } else { "O" }).small().color(led_fg)).fill(led_fill))
                .on_hover_text("Toggle clip effect slot bypass")
                .clicked()
            {
                self.clip_rack.slots[i].enabled = !enabled;
            }
            let shown = current.as_deref().map_or("(empty)", |c| effects::find(c).map_or(c, |e| e.name()));
            let mut pick = None;
            egui::ComboBox::from_id_salt(("mt_clip_slot", i)).selected_text(shown).width(slot_w).show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), "(empty)").clicked() {
                    pick = Some(None);
                }
                for e in slot_effects(v1::RELEASE) {
                    if ui.selectable_label(current.as_deref() == Some(e.id()), e.name()).clicked() {
                        pick = Some(Some(e.id().to_string()));
                    }
                }
            });
            match pick {
                Some(None) => {
                    let _ = self.clip_rack.clear_slot(i);
                }
                Some(Some(id)) if current.as_deref() != Some(id.as_str()) => {
                    if let Err(e) = self.clip_rack.set_slot(i, &id, None) {
                        self.note = format!("ERR {e}");
                    }
                }
                _ => {}
            }
            let effect = self.clip_rack.slots[i].effect.as_deref().and_then(effects::find);
            if ui
                .add_enabled(effect.is_some_and(|e| !e.parameters().is_empty()), egui::Button::new("Edit").small())
                .on_hover_text("Edit clip effect parameters")
                .clicked()
            {
                self.actions.push(MtRackAction::EditClipSlot(i));
            }
        });
    }

    /// Floating parameter editor window for the currently open real-time Track Insert.
    /// Returns `true` if any insert parameter or bypass changed.
    pub fn insert_editor_ui(&mut self, ctx: &egui::Context, mt: &mut Multitrack) -> bool {
        let Some(ed) = self.open_insert.clone() else { return false };
        let Some(tr) = mt.session.track(ed.track) else {
            self.open_insert = None;
            return false;
        };
        let Some(Some(ins_snap)) = tr.mixer.inserts.get(ed.slot) else {
            self.open_insert = None;
            return false;
        };
        let Some(info) = soundcraft_dsp::plugin_info(&ins_snap.plugin) else {
            self.open_insert = None;
            return false;
        };
        let track_name = tr.name.clone();
        let mut edited = false;
        let mut open = true;
        let title = format!("Track Effect - {} ({}, Slot {})", info.name, track_name, ed.slot + 1);
        egui::Window::new(title)
            .id(egui::Id::new(("mt_insert_editor", ed.track.0, ed.slot)))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                let Some(tr) = mt.session.track_mut(ed.track) else { return };
                let Some(Some(ins)) = tr.mixer.inserts.get_mut(ed.slot) else { return };
                if info.id == "eq_7band" || info.id == "eq_1band" {
                    draw_insert_eq_graph(ui, info, ins);
                    ui.add_space(6.0);
                }
                egui::ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
                    egui::Grid::new(("mt_insert_params", ed.track.0, ed.slot)).num_columns(2).spacing([10.0, 5.0]).show(ui, |ui| {
                        for p in info.params {
                            let cur = ins.params.get(p.id).copied().unwrap_or(p.default);
                            let mut val = cur;
                            ui.label(p.name);
                            draw_plugin_param(ui, p, &mut val);
                            if (val - cur).abs() > 1e-6 {
                                ins.params.insert(p.id.to_string(), p.clamp(val));
                                edited = true;
                            }
                            ui.end_row();
                        }
                    });
                });
                ui.add_space(6.0);
                ui.separator();
                ui.horizontal(|ui| {
                    let pal = theme::pal();
                    let active = ins.active && !ins.bypass;
                    let fill = if active { pal.ok } else { pal.button_off };
                    let fg = if active { pal.white } else { pal.text_dim };
                    if ui.add(egui::Button::new(egui::RichText::new("Power").color(fg)).small().fill(fill)).clicked() {
                        ins.bypass = !ins.bypass;
                        ins.active = true;
                        edited = true;
                    }
                    if ui.small_button("Reset").clicked() {
                        ins.params.clear();
                        edited = true;
                    }
                });
            });
        if !open {
            self.open_insert = None;
        }
        edited
    }
}

fn draw_plugin_param(ui: &mut Ui, p: &ParamInfo, val: &mut f32) {
    match p.unit {
        Unit::Toggle => {
            let mut on = *val >= 0.5;
            let label = if on { "On" } else { "Off" };
            if ui.checkbox(&mut on, label).changed() {
                *val = if on { 1.0 } else { 0.0 };
            }
        }
        Unit::Choice => {
            let idx = (val.round() as usize).min(p.choices.len().saturating_sub(1));
            let label = p.choices.get(idx).copied().unwrap_or("");
            egui::ComboBox::from_id_salt(p.id).selected_text(label).show_ui(ui, |ui| {
                for (i, ch) in p.choices.iter().enumerate() {
                    ui.selectable_value(val, i as f32, *ch);
                }
            });
        }
        _ => {
            let mut slider = egui::Slider::new(val, p.min..=p.max).clamping(egui::SliderClamping::Always);
            if p.taper == soundcraft_dsp::Taper::Log && p.min > 0.0 {
                slider = slider.logarithmic(true);
            }
            let suffix = match p.unit {
                Unit::Db => " dB",
                Unit::Hz => " Hz",
                Unit::Ms => " ms",
                Unit::Percent => " %",
                Unit::Ratio => ":1",
                Unit::Semitones => " st",
                Unit::Cents => " ct",
                Unit::Seconds => " s",
                _ => "",
            };
            if !suffix.is_empty() {
                slider = slider.suffix(suffix);
            }
            ui.add(slider);
        }
    }
}

fn draw_insert_eq_graph(ui: &mut Ui, info: &PluginInfo, ins: &Insert) {
    let pal = theme::pal();
    let (rect, _) = ui.allocate_exact_size(vec2(380.0, 140.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, pal.background);
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, pal.divider), StrokeKind::Inside);

    let freqs: Vec<f32> = (0..=160)
        .map(|i| {
            let t = i as f32 / 160.0;
            20.0 * (20_000.0_f32 / 20.0).powf(t)
        })
        .collect();
    let params: Vec<(&str, f32)> = ins.params.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let resp = if info.id == "eq_7band" { eq7_response(&params, &freqs, 48_000.0) } else { eq1_response(&params, &freqs, 48_000.0) };

    let max_db = 24.0_f32;
    let y_of = |db: f32| rect.top() + ((max_db - db.clamp(-max_db, max_db)) / (2.0 * max_db)) * rect.height();
    for db in [-12.0, 0.0, 12.0] {
        let y = y_of(db);
        p.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], Stroke::new(1.0, if db == 0.0 { pal.divider } else { pal.hairline }));
        p.text(pos2(rect.left() + 3.0, y), Align2::LEFT_BOTTOM, format!("{db:+.0}"), FontId::monospace(9.0), pal.canvas_text);
    }
    for hz in [100.0_f32, 1000.0, 10_000.0] {
        let t = (hz / 20.0).ln() / (20_000.0_f32 / 20.0).ln();
        let x = rect.left() + t * rect.width();
        p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.0, pal.hairline));
    }
    let pts: Vec<Pos2> = resp
        .iter()
        .enumerate()
        .map(|(i, &db)| {
            let x = rect.left() + (i as f32 / (resp.len().saturating_sub(1).max(1) as f32)) * rect.width();
            pos2(x, y_of(db))
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(2.0, if ins.bypass { pal.text_faint } else { pal.accent })));
}
