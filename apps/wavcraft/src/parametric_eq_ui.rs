//! Custom Audition-style Parametric Equalizer dialog UI: interactive frequency-response graph
//! with draggable L/1-5/H (and HP/LP) nodes, vertical Gain fader (-80..+40 dB), 9-column
//! HP/L/1-5/H/LP parameter matrix, Constant Q/Width, Ultra-Quiet, 30/96 dB range, Presets row,
//! and Power / Preview / Loop / Apply / Close controls.

use egui::{Align2, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use wavcraft_core::effects::{Effect, PEQ_PASS_SLOPES, parametric_eq_factory_presets, parametric_eq_response_db, peq};
use wavcraft_core::presets::Presets;

use crate::effect_dialog::Answer;
use crate::theme;

const MIN_HZ: f64 = 20.0;
const MAX_HZ: f64 = 20_000.0;
const GRAPH_W: f32 = 576.0;
const GRAPH_H: f32 = 236.0;
const GAIN_W: f32 = 58.0;
const DB_AXIS_W: f32 = 34.0;
const FREQ_AXIS_H: f32 = 22.0;

/// Persistent UI-only state kept on an open Parametric Equalizer dialog.
#[derive(Debug, Clone, PartialEq)]
pub struct PeqUiState {
    pub active_preset: String,
    pub favorite: bool,
    pub loop_preview: bool,
    pub dragging_node: Option<usize>,
    pub save_popup: bool,
}

impl Default for PeqUiState {
    fn default() -> Self {
        Self { active_preset: "(Default)".to_string(), favorite: false, loop_preview: true, dragging_node: None, save_popup: false }
    }
}

/// Action requested on the dialog's preset store.
pub enum PeqPresetAction {
    Save,
    LoadUser(String),
    DeleteUser(String),
}

struct BandSpec {
    label: &'static str,
    freq_idx: usize,
    gain_idx: usize,
    q_idx: Option<usize>,
    mask_bit: u32,
}

const GRAPH_BANDS: [BandSpec; 7] = [
    BandSpec { label: "L", freq_idx: peq::LOW_FREQ, gain_idx: peq::LOW_GAIN, q_idx: None, mask_bit: peq::BIT_LOW },
    BandSpec { label: "1", freq_idx: peq::B1_FREQ, gain_idx: peq::B1_GAIN, q_idx: Some(peq::B1_Q), mask_bit: peq::BIT_B1 },
    BandSpec { label: "2", freq_idx: peq::B2_FREQ, gain_idx: peq::B2_GAIN, q_idx: Some(peq::B2_Q), mask_bit: peq::BIT_B2 },
    BandSpec { label: "3", freq_idx: peq::B3_FREQ, gain_idx: peq::B3_GAIN, q_idx: Some(peq::B3_Q), mask_bit: peq::BIT_B3 },
    BandSpec { label: "4", freq_idx: peq::B4_FREQ, gain_idx: peq::B4_GAIN, q_idx: Some(peq::B4_Q), mask_bit: peq::BIT_B4 },
    BandSpec { label: "5", freq_idx: peq::B5_FREQ, gain_idx: peq::B5_GAIN, q_idx: Some(peq::B5_Q), mask_bit: peq::BIT_B5 },
    BandSpec { label: "H", freq_idx: peq::HIGH_FREQ, gain_idx: peq::HIGH_GAIN, q_idx: None, mask_bit: peq::BIT_HIGH },
];

fn hz_to_x(hz: f64, plot: Rect) -> f32 {
    let f = hz.clamp(MIN_HZ, MAX_HZ);
    let t = (f / MIN_HZ).ln() / (MAX_HZ / MIN_HZ).ln();
    plot.left() + t as f32 * plot.width()
}

fn x_to_hz(x: f32, plot: Rect) -> f64 {
    let t = f64::from(((x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0));
    (MIN_HZ * (MAX_HZ / MIN_HZ).powf(t)).clamp(MIN_HZ, MAX_HZ)
}

fn db_to_y(db: f64, max_db: f64, plot: Rect) -> f32 {
    let t = ((max_db - db.clamp(-max_db, max_db)) / (2.0 * max_db)).clamp(0.0, 1.0);
    plot.top() + t as f32 * plot.height()
}

fn y_to_db(y: f32, max_db: f64, plot: Rect) -> f64 {
    let t = f64::from(((y - plot.top()) / plot.height().max(1.0)).clamp(0.0, 1.0));
    (max_db - t * 2.0 * max_db).clamp(-48.0, 48.0)
}

fn band_mask(values: &[f64]) -> u32 {
    values.get(peq::BAND_MASK).copied().unwrap_or(f64::from(peq::ALL_BANDS)).round() as u32
}

fn set_band_mask(values: &mut [f64], mask: u32) {
    if let Some(slot) = values.get_mut(peq::BAND_MASK) {
        *slot = f64::from(mask & peq::ALL_BANDS);
    }
}

fn shelf_flags(values: &[f64]) -> u32 {
    values.get(peq::SHELF_FLAGS).copied().unwrap_or(0.0).round() as u32
}

fn set_shelf_flags(values: &mut [f64], flags: u32) {
    if let Some(slot) = values.get_mut(peq::SHELF_FLAGS) {
        *slot = f64::from(flags & 3);
    }
}

/// Draw the full Parametric Equalizer window content.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ctx: &egui::Context,
    values: &mut Vec<f64>,
    state: &mut PeqUiState,
    preview_on: bool,
    preset_name: &mut String,
    note: &str,
    presets: Option<&Presets>,
    reset_requested: &mut bool,
) -> (Option<Answer>, Option<PeqPresetAction>) {
    if values.len() < peq::COUNT {
        let defaults: Vec<f64> = wavcraft_core::effects::ParametricEq.parameters().iter().map(|d| d.default).collect();
        while values.len() < defaults.len() {
            values.push(defaults[values.len()]);
        }
    }
    let mut answer = None;
    let mut preset_action = None;
    let mut open = true;
    egui::Window::new("Effect - Parametric Equalizer")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            let pal = theme::pal();
            // 1. Top Presets row: dropdown + Save + Delete + Favorite star.
            let user_presets = presets.and_then(|p| p.list("parametric_eq").ok()).unwrap_or_default();
            let factory = parametric_eq_factory_presets();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Presets:").color(pal.text_dim));
                egui::ComboBox::from_id_salt("peq-presets").width(240.0).selected_text(&state.active_preset).show_ui(ui, |ui| {
                    for (fname, fvals) in &factory {
                        if ui.selectable_label(state.active_preset == *fname, *fname).clicked() {
                            *values = fvals.clone();
                            state.active_preset = (*fname).to_string();
                        }
                    }
                    if !user_presets.is_empty() {
                        ui.separator();
                        for uname in &user_presets {
                            if ui.selectable_label(state.active_preset == *uname, uname).clicked() {
                                state.active_preset = uname.clone();
                                preset_action = Some(PeqPresetAction::LoadUser(uname.clone()));
                            }
                        }
                    }
                });
                if ui.small_button("Save").on_hover_text("Save current EQ settings as a preset").clicked() {
                    state.save_popup = !state.save_popup;
                    if preset_name.is_empty() && state.active_preset != "(Default)" {
                        *preset_name = state.active_preset.clone();
                    }
                }
                let can_delete = user_presets.iter().any(|u| u == &state.active_preset);
                if ui.add_enabled(can_delete, egui::Button::new("Del").small()).on_hover_text("Delete selected user preset").clicked() {
                    preset_action = Some(PeqPresetAction::DeleteUser(state.active_preset.clone()));
                    state.active_preset = "(Default)".to_string();
                }
                let star_col = if state.favorite { pal.caution } else { pal.text_dim };
                if ui
                    .add(egui::Button::new(egui::RichText::new(if state.favorite { "\u{2605}" } else { "\u{2606}" }).color(star_col)).small())
                    .on_hover_text("Mark preset as favorite")
                    .clicked()
                {
                    state.favorite = !state.favorite;
                }
                if state.save_popup {
                    ui.add(egui::TextEdit::singleline(preset_name).desired_width(130.0).hint_text("Preset name"));
                    if ui.small_button("OK").clicked() && !preset_name.trim().is_empty() {
                        state.active_preset = preset_name.trim().to_string();
                        preset_action = Some(PeqPresetAction::Save);
                        state.save_popup = false;
                    }
                }
            });
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);

            // 2. Main row: Left vertical Master Gain fader + Center frequency-response graph.
            let range_96 = values[peq::RANGE_96] >= 0.5;
            let max_db = if range_96 { 48.0 } else { 15.0 };
            ui.horizontal(|ui| {
                draw_gain_fader(ui, &mut values[peq::MASTER_GAIN]);
                ui.add_space(4.0);
                draw_response_graph(ui, values, state, max_db);
            });
            ui.add_space(6.0);

            // 3. Per-band 9-column control matrix (HP | L | 1 | 2 | 3 | 4 | 5 | H | LP).
            draw_band_table(ui, values);
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            // 4. Options row: Constant Q / Width | Ultra-Quiet | Range 30 dB / 96 dB.
            ui.horizontal(|ui| {
                ui.add_space(120.0);
                ui.label(egui::RichText::new("Constant:").color(pal.text_dim));
                let mut const_w = values[peq::CONSTANT_WIDTH] >= 0.5;
                if ui.radio(!const_w, "Q").clicked() {
                    const_w = false;
                }
                if ui.radio(const_w, "Width").clicked() {
                    const_w = true;
                }
                values[peq::CONSTANT_WIDTH] = if const_w { 1.0 } else { 0.0 };

                ui.add_space(16.0);
                let mut uq = values[peq::ULTRA_QUIET] >= 0.5;
                if ui.checkbox(&mut uq, "Ultra-Quiet").on_hover_text("Use 64-bit floating-point filter precision").changed() {
                    values[peq::ULTRA_QUIET] = if uq { 1.0 } else { 0.0 };
                }

                ui.add_space(16.0);
                ui.label(egui::RichText::new("Range:").color(pal.text_dim));
                let mut r96 = values[peq::RANGE_96] >= 0.5;
                if ui.radio(!r96, "30 dB").clicked() {
                    r96 = false;
                }
                if ui.radio(r96, "96 dB").clicked() {
                    r96 = true;
                }
                values[peq::RANGE_96] = if r96 { 1.0 } else { 0.0 };
            });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            // 5. Footer: In/Out info + Power, Preview, Loop, Reset, Apply, Close.
            ui.label(egui::RichText::new("In: L, R | Out: L, R").small().color(pal.text_dim));
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let power_on = values[peq::POWER] >= 0.5;
                let pwr_fill = if power_on { pal.ok } else { pal.button_off };
                let pwr_fg = if power_on { pal.white } else { pal.text_dim };
                if ui
                    .add_sized([28.0, 22.0], egui::Button::new(egui::RichText::new("I/O").small().color(pwr_fg)).fill(pwr_fill))
                    .on_hover_text("Toggle effect power (bypass)")
                    .clicked()
                {
                    values[peq::POWER] = if power_on { 0.0 } else { 1.0 };
                }
                let play_fill = if preview_on { pal.accent } else { pal.button_off };
                let play_fg = if preview_on { pal.white } else { pal.text };
                if ui
                    .add_sized(
                        [28.0, 22.0],
                        egui::Button::new(egui::RichText::new(if preview_on { "\u{25A0}" } else { "\u{25B6}" }).color(play_fg)).fill(play_fill),
                    )
                    .on_hover_text(if preview_on { "Stop live preview" } else { "Preview effect live" })
                    .clicked()
                {
                    answer = Some(Answer::TogglePreview);
                }
                let loop_fill = if state.loop_preview { pal.well } else { pal.button_off };
                let loop_fg = if state.loop_preview { pal.accent } else { pal.text_dim };
                if ui
                    .add_sized([42.0, 22.0], egui::Button::new(egui::RichText::new("Loop").small().color(loop_fg)).fill(loop_fill))
                    .on_hover_text("Loop live preview")
                    .clicked()
                {
                    state.loop_preview = !state.loop_preview;
                }
                if ui.button("Reset").clicked() {
                    *reset_requested = true;
                    state.active_preset = "(Default)".to_string();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new("Close").min_size(vec2(68.0, 22.0))).clicked() {
                        answer = Some(Answer::Cancel);
                    }
                    if ui.add(egui::Button::new("Apply").min_size(vec2(68.0, 22.0))).clicked() {
                        answer = Some(Answer::Ok);
                    }
                });
            });
            if !note.is_empty() {
                ui.add_space(2.0);
                ui.label(egui::RichText::new(note).small().color(pal.text_dim));
            }
        });

    if !open && answer.is_none() {
        answer = Some(Answer::Cancel);
    }
    (answer, preset_action)
}

/// Vertical Gain slider (-80..+40 dB) with calibrated ticks and accent readout.
fn draw_gain_fader(ui: &mut Ui, gain_db: &mut f64) {
    let pal = theme::pal();
    ui.vertical(|ui| {
        ui.set_width(GAIN_W);
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            ui.label(egui::RichText::new("Gain").color(pal.text_dim));
        });
        let (rect, resp) = ui.allocate_exact_size(vec2(GAIN_W, GRAPH_H - 18.0), Sense::click_and_drag());
        let p = ui.painter_at(rect);
        let track_x = rect.right() - 16.0;
        let top_y = rect.top() + 10.0;
        let bot_y = rect.bottom() - 10.0;
        let span_y = (bot_y - top_y).max(1.0);
        let y_of = |db: f64| top_y + ((40.0 - db.clamp(-80.0, 40.0)) / 120.0) as f32 * span_y;

        p.line_segment([pos2(track_x, top_y), pos2(track_x, bot_y)], Stroke::new(2.0, pal.divider));
        for tick in [40, 20, 0, -20, -40, -60, -80] {
            let y = y_of(f64::from(tick));
            p.line_segment([pos2(track_x - 5.0, y), pos2(track_x + 5.0, y)], Stroke::new(1.0, pal.divider));
            p.text(pos2(track_x - 8.0, y), Align2::RIGHT_CENTER, format!("{tick}"), FontId::monospace(9.5), pal.text_dim);
        }
        if (resp.clicked() || resp.dragged())
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let frac = f64::from(((pos.y - top_y) / span_y).clamp(0.0, 1.0));
            *gain_db = (40.0 - frac * 120.0).clamp(-80.0, 40.0);
        }
        if resp.double_clicked() {
            *gain_db = 0.0;
        }
        let thumb_y = y_of(*gain_db);
        p.circle_filled(pos2(track_x, thumb_y), 6.0, pal.well);
        p.circle_stroke(pos2(track_x, thumb_y), 6.0, Stroke::new(2.0, if resp.hovered() || resp.dragged() { pal.accent } else { pal.text }));

        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let dv = ui.add(egui::DragValue::new(gain_db).speed(0.2).range(-80.0..=40.0).fixed_decimals(1).suffix(" dB"));
            if dv.double_clicked() {
                *gain_db = 0.0;
            }
        });
    });
}

/// Interactive frequency-response graph with log-frequency grid, exact biquad curve, and draggable nodes.
fn draw_response_graph(ui: &mut Ui, values: &mut [f64], state: &mut PeqUiState, max_db: f64) {
    let pal = theme::pal();
    let total_size = vec2(GRAPH_W + DB_AXIS_W, GRAPH_H + FREQ_AXIS_H);
    let (outer, resp) = ui.allocate_exact_size(total_size, Sense::click_and_drag());
    let plot = Rect::from_min_size(outer.min, vec2(GRAPH_W, GRAPH_H));
    let p = ui.painter_at(outer);

    // Pure dark canvas + border.
    p.rect_filled(plot, 0.0, pal.background);
    p.rect_stroke(plot, 0.0, Stroke::new(1.0, pal.divider), StrokeKind::Inside);

    // Horizontal dB gridlines and right-hand dB ruler labels.
    let db_ticks: &[f64] = if max_db > 20.0 { &[48.0, 32.0, 16.0, 0.0, -16.0, -32.0, -48.0] } else { &[15.0, 10.0, 5.0, 0.0, -5.0, -10.0, -15.0] };
    let minor_step = if max_db > 20.0 { 8.0 } else { 2.5 };
    let mut g = -max_db;
    while g <= max_db + 0.01 {
        let y = db_to_y(g, max_db, plot);
        let major = db_ticks.iter().any(|t| (*t - g).abs() < 0.01);
        let col = if g.abs() < 0.01 {
            pal.divider
        } else if major {
            pal.hairline
        } else {
            theme::with_alpha(pal.hairline, 90)
        };
        p.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0, col));
        g += minor_step;
    }
    p.text(pos2(plot.right() + 14.0, plot.top() + 2.0), Align2::CENTER_TOP, "dB", FontId::proportional(9.5), pal.text_dim);
    for &t in db_ticks {
        let y = db_to_y(t, max_db, plot);
        p.line_segment([pos2(plot.right(), y), pos2(plot.right() + 4.0, y)], Stroke::new(1.0, pal.divider));
        p.text(pos2(plot.right() + 7.0, y), Align2::LEFT_CENTER, format!("{t:.0}"), FontId::monospace(9.5), pal.text_dim);
    }

    // Vertical log-frequency gridlines and bottom Hz axis labels.
    let freq_lines: &[(f64, Option<&str>)] = &[
        (20.0, Some("Hz")),
        (30.0, Some("30")),
        (40.0, Some("40")),
        (50.0, Some("50")),
        (60.0, Some("60")),
        (70.0, Some("70")),
        (80.0, Some("80")),
        (90.0, None),
        (100.0, Some("100")),
        (200.0, Some("200")),
        (300.0, Some("300")),
        (400.0, Some("400")),
        (500.0, Some("500")),
        (600.0, None),
        (700.0, Some("700")),
        (800.0, None),
        (900.0, None),
        (1000.0, Some("1k")),
        (2000.0, Some("2k")),
        (3000.0, Some("3k")),
        (4000.0, Some("4k")),
        (5000.0, Some("5k")),
        (6000.0, Some("6k")),
        (7000.0, Some("7k")),
        (8000.0, Some("8k")),
        (9000.0, None),
        (10000.0, Some("10k")),
        (20000.0, Some("20k")),
    ];
    for &(hz, label) in freq_lines {
        let x = hz_to_x(hz, plot);
        let decade = matches!(hz as u32, 100 | 1000 | 10000);
        let col = if decade { pal.divider } else { pal.hairline };
        p.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], Stroke::new(1.0, col));
        if let Some(txt) = label {
            p.line_segment([pos2(x, plot.bottom()), pos2(x, plot.bottom() + 4.0)], Stroke::new(1.0, pal.divider));
            let text_col = if decade { pal.text } else { pal.text_dim };
            p.text(pos2(x, plot.bottom() + 6.0), Align2::CENTER_TOP, txt, FontId::monospace(9.0), text_col);
        }
    }

    // Combined frequency-response curve (exact biquad transfer function).
    let plot_p = ui.painter_at(plot);
    let power_on = values[peq::POWER] >= 0.5;
    let curve_col = if power_on { pal.accent } else { pal.text_faint };
    let samples = 240usize;
    let mut curve_pts = Vec::with_capacity(samples + 1);
    let zero_y = db_to_y(0.0, max_db, plot);
    for i in 0..=samples {
        let t = i as f64 / samples as f64;
        let hz = MIN_HZ * (MAX_HZ / MIN_HZ).powf(t);
        let db = parametric_eq_response_db(values, hz, 48_000.0);
        let x = plot.left() + t as f32 * plot.width();
        let y = db_to_y(db, max_db, plot);
        curve_pts.push(pos2(x, y));
    }
    // Subtle translucent area fill between 0 dB and the curve.
    if power_on {
        let fill_col = theme::with_alpha(pal.accent, 36);
        for w in curve_pts.windows(2) {
            let quad = vec![pos2(w[0].x, zero_y), w[0], w[1], pos2(w[1].x, zero_y)];
            plot_p.add(Shape::convex_polygon(quad, fill_col, Stroke::NONE));
        }
    }
    plot_p.add(Shape::line(curve_pts, Stroke::new(2.0, curve_col)));

    // Compute screen positions of all draggable nodes (0..7 = L, 1..5, H; 7 = HP; 8 = LP).
    let mask = band_mask(values);
    let mut node_pos: Vec<(usize, Pos2, &'static str, bool)> = Vec::with_capacity(9);
    for (idx, b) in GRAPH_BANDS.iter().enumerate() {
        let on = (mask & b.mask_bit) != 0;
        let x = hz_to_x(values[b.freq_idx], plot);
        let y = db_to_y(values[b.gain_idx], max_db, plot);
        node_pos.push((idx, pos2(x, y), b.label, on));
    }
    if values[peq::HP_ON] >= 0.5 {
        let x = hz_to_x(values[peq::HP_FREQ], plot);
        let y = db_to_y(-3.0, max_db, plot);
        node_pos.push((7, pos2(x, y), "HP", true));
    }
    if values[peq::LP_ON] >= 0.5 {
        let x = hz_to_x(values[peq::LP_FREQ], plot);
        let y = db_to_y(-3.0, max_db, plot);
        node_pos.push((8, pos2(x, y), "LP", true));
    }

    // Handle node picking, dragging, wheel-Q, and double-click flatten.
    let hit_radius = 12.0_f32;
    let nearest = |pt: Pos2| -> Option<usize> {
        node_pos
            .iter()
            .filter(|(_, _, _, on)| *on)
            .filter_map(|&(idx, pos, _, _)| {
                let d = pos.distance(pt);
                (d <= hit_radius).then_some((idx, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(idx, _)| idx)
    };

    if resp.drag_started()
        && let Some(pt) = ui.input(|i| i.pointer.press_origin()).or_else(|| resp.interact_pointer_pos())
    {
        state.dragging_node = nearest(pt);
    }
    if resp.dragged()
        && let (Some(idx), Some(pt)) = (state.dragging_node, resp.interact_pointer_pos())
    {
        let hz = x_to_hz(pt.x, plot);
        let db = y_to_db(pt.y, max_db, plot);
        match idx {
            0..=6 => {
                let b = &GRAPH_BANDS[idx];
                values[b.freq_idx] = hz.round().clamp(MIN_HZ, MAX_HZ);
                values[b.gain_idx] = (db * 10.0).round() / 10.0;
            }
            7 => values[peq::HP_FREQ] = hz.round().clamp(MIN_HZ, MAX_HZ),
            8 => values[peq::LP_FREQ] = hz.round().clamp(MIN_HZ, MAX_HZ),
            _ => {}
        }
    }
    if resp.drag_stopped() {
        state.dragging_node = None;
    }
    if resp.double_clicked()
        && let Some(pt) = resp.interact_pointer_pos()
        && let Some(idx) = nearest(pt)
        && idx < GRAPH_BANDS.len()
    {
        values[GRAPH_BANDS[idx].gain_idx] = 0.0;
    }
    // Mouse wheel over a peaking bell node adjusts Q smoothly.
    if let Some(hover_pt) = ui.input(|i| i.pointer.hover_pos())
        && plot.contains(hover_pt)
    {
        let wheel_y = ui.input(|i| i.smooth_scroll_delta.y);
        if wheel_y.abs() > 0.1
            && let Some(idx) = state.dragging_node.or_else(|| nearest(hover_pt))
            && let Some(b) = GRAPH_BANDS.get(idx)
            && let Some(qi) = b.q_idx
        {
            let factor = if wheel_y > 0.0 { 1.12 } else { 1.0 / 1.12 };
            values[qi] = (values[qi] * factor).clamp(0.1, 100.0);
        }
    }

    // Draw nodes and labels.
    let hovered = ui.input(|i| i.pointer.hover_pos()).and_then(nearest);
    for (idx, pos, label, on) in node_pos {
        if !on {
            continue;
        }
        let active = state.dragging_node == Some(idx) || hovered == Some(idx);
        let sz = if active { 9.0 } else { 7.0 };
        let sq = Rect::from_center_size(pos, vec2(sz, sz));
        if active {
            plot_p.rect_filled(sq.expand(2.5), 2.0, theme::with_alpha(pal.accent, 110));
        }
        plot_p.rect_filled(sq, 1.0, pal.white);
        plot_p.rect_stroke(sq, 1.0, Stroke::new(1.0, if active { pal.accent } else { pal.black }), StrokeKind::Outside);
        let label_y = (pos.y - 12.0).max(plot.top() + 8.0);
        plot_p.text(pos2(pos.x, label_y), Align2::CENTER_CENTER, label, FontId::proportional(10.5), if active { pal.accent } else { pal.white });
    }
}

/// 9-column band control table matching Audition: HP | L | 1 | 2 | 3 | 4 | 5 | H | LP.
fn draw_band_table(ui: &mut Ui, values: &mut [f64]) {
    let pal = theme::pal();
    let const_width = values[peq::CONSTANT_WIDTH] >= 0.5;
    let mut mask = band_mask(values);
    let mut sflags = shelf_flags(values);
    let mut hp_on = values[peq::HP_ON] >= 0.5;
    let mut lp_on = values[peq::LP_ON] >= 0.5;

    egui::Grid::new("peq-band-grid").num_columns(10).spacing([6.0, 5.0]).show(ui, |ui| {
        // Row 1: Frequency
        ui.label(egui::RichText::new("Frequency").color(pal.text_dim));
        freq_cell(ui, &mut values[peq::HP_FREQ], hp_on);
        for b in &GRAPH_BANDS {
            freq_cell(ui, &mut values[b.freq_idx], (mask & b.mask_bit) != 0);
        }
        freq_cell(ui, &mut values[peq::LP_FREQ], lp_on);
        ui.end_row();

        // Row 2: Gain / HP-LP Slope
        ui.label(egui::RichText::new("Gain").color(pal.text_dim));
        slope_cell(ui, "peq-hp-slope", &mut values[peq::HP_SLOPE], hp_on);
        for b in &GRAPH_BANDS {
            gain_cell(ui, &mut values[b.gain_idx], (mask & b.mask_bit) != 0);
        }
        slope_cell(ui, "peq-lp-slope", &mut values[peq::LP_SLOPE], lp_on);
        ui.end_row();

        // Row 3: Q / Width & L/H shelf order icon buttons
        ui.label(egui::RichText::new(if const_width { "Width" } else { "Q / Width" }).color(pal.text_dim));
        ui.label(""); // HP column
        if shelf_button(ui, true, (sflags & peq::SHELF_LOW_GENTLE) != 0, (mask & peq::BIT_LOW) != 0) {
            sflags ^= peq::SHELF_LOW_GENTLE;
        }
        for b in &GRAPH_BANDS[1..=5] {
            let on = (mask & b.mask_bit) != 0;
            if let Some(qi) = b.q_idx {
                if const_width {
                    let freq = values[b.freq_idx].max(MIN_HZ);
                    let mut width_hz = (freq / values[qi].max(0.1)).clamp(1.0, 20_000.0);
                    let resp =
                        ui.add_enabled(on, egui::DragValue::new(&mut width_hz).speed(5.0).range(1.0..=20_000.0).fixed_decimals(0).suffix(" Hz"));
                    if resp.changed() {
                        values[qi] = (freq / width_hz.max(1.0)).clamp(0.1, 100.0);
                    }
                    if resp.double_clicked() {
                        values[qi] = 2.0;
                    }
                } else {
                    let resp = ui.add_enabled(on, egui::DragValue::new(&mut values[qi]).speed(0.05).range(0.1..=100.0).fixed_decimals(2));
                    if resp.double_clicked() {
                        values[qi] = 2.0;
                    }
                }
            }
        }
        if shelf_button(ui, false, (sflags & peq::SHELF_HIGH_GENTLE) != 0, (mask & peq::BIT_HIGH) != 0) {
            sflags ^= peq::SHELF_HIGH_GENTLE;
        }
        ui.label(""); // LP column
        ui.end_row();

        // Row 4: Band enable toggle buttons
        ui.label(egui::RichText::new("Band").color(pal.text_dim));
        if band_toggle(ui, "HP", hp_on) {
            hp_on = !hp_on;
        }
        for b in &GRAPH_BANDS {
            let on = (mask & b.mask_bit) != 0;
            if band_toggle(ui, b.label, on) {
                mask ^= b.mask_bit;
            }
        }
        if band_toggle(ui, "LP", lp_on) {
            lp_on = !lp_on;
        }
        ui.end_row();
    });

    values[peq::HP_ON] = if hp_on { 1.0 } else { 0.0 };
    values[peq::LP_ON] = if lp_on { 1.0 } else { 0.0 };
    set_band_mask(values, mask);
    set_shelf_flags(values, sflags);
}

fn freq_cell(ui: &mut Ui, hz: &mut f64, enabled: bool) {
    let speed = (*hz * 0.015).max(1.0);
    let resp = ui.add_enabled(enabled, egui::DragValue::new(hz).speed(speed).range(MIN_HZ..=MAX_HZ).fixed_decimals(0).suffix(" Hz"));
    let _ = resp;
}

fn gain_cell(ui: &mut Ui, db: &mut f64, enabled: bool) {
    let resp = ui.add_enabled(enabled, egui::DragValue::new(db).speed(0.1).range(-48.0..=48.0).fixed_decimals(1).suffix(" dB"));
    if resp.double_clicked() {
        *db = 0.0;
    }
}

fn slope_cell(ui: &mut Ui, id: &str, slope: &mut f64, enabled: bool) {
    let cur = slope.round().clamp(0.0, (PEQ_PASS_SLOPES.len() - 1) as f64) as usize;
    ui.add_enabled_ui(enabled, |ui| {
        egui::ComboBox::from_id_salt(id).width(74.0).selected_text(PEQ_PASS_SLOPES.get(cur).copied().unwrap_or("24 dB/Oct")).show_ui(ui, |ui| {
            for (i, label) in PEQ_PASS_SLOPES.iter().enumerate() {
                ui.selectable_value(slope, i as f64, *label);
            }
        });
    });
}

fn band_toggle(ui: &mut Ui, label: &str, on: bool) -> bool {
    let pal = theme::pal();
    let fg = if on { pal.accent } else { pal.text_dim };
    let fill = if on { pal.well } else { pal.button_off };
    let stroke = Stroke::new(1.0, if on { pal.accent } else { pal.hairline });
    ui.add_sized([34.0, 22.0], egui::Button::new(egui::RichText::new(label).strong().color(fg)).fill(fill).stroke(stroke))
        .on_hover_text(format!("Toggle {label} band"))
        .clicked()
}

/// Miniature shelf shape toggle button (switches between 12 dB/oct and 6 dB/oct shelf slope).
fn shelf_button(ui: &mut Ui, low: bool, gentle: bool, enabled: bool) -> bool {
    let pal = theme::pal();
    let (rect, resp) = ui.allocate_exact_size(vec2(34.0, 20.0), if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter_at(rect);
    let fill = if !enabled {
        pal.track_header_idle
    } else if resp.hovered() {
        pal.track_header_selected
    } else {
        pal.well
    };
    p.rect_filled(rect, 2.0, fill);
    p.rect_stroke(rect, 2.0, Stroke::new(1.0, if gentle && enabled { pal.accent } else { pal.divider }), StrokeKind::Inside);
    let col = if !enabled {
        pal.text_faint
    } else if gentle {
        pal.accent
    } else {
        pal.text
    };
    let r = rect.shrink2(vec2(6.0, 5.0));
    let pts = if low {
        if gentle {
            vec![
                pos2(r.left(), r.top() + 1.0),
                pos2(r.center().x - 3.0, r.top() + 2.0),
                pos2(r.center().x + 4.0, r.bottom() - 1.0),
                pos2(r.right(), r.bottom()),
            ]
        } else {
            vec![pos2(r.left(), r.top()), pos2(r.center().x - 1.0, r.top()), pos2(r.center().x + 2.0, r.bottom()), pos2(r.right(), r.bottom())]
        }
    } else if gentle {
        vec![
            pos2(r.left(), r.bottom()),
            pos2(r.center().x - 4.0, r.bottom() - 1.0),
            pos2(r.center().x + 3.0, r.top() + 2.0),
            pos2(r.right(), r.top() + 1.0),
        ]
    } else {
        vec![pos2(r.left(), r.bottom()), pos2(r.center().x - 2.0, r.bottom()), pos2(r.center().x + 1.0, r.top()), pos2(r.right(), r.top())]
    };
    p.add(Shape::line(pts, Stroke::new(1.5, col)));
    let tip = if gentle { "6 dB/oct gentle shelf (click for 12 dB/oct)" } else { "12 dB/oct shelf (click for 6 dB/oct gentle)" };
    resp.on_hover_text(tip).clicked()
}
