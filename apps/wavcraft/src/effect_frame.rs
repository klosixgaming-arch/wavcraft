//! The frame every effect dialog shares, after Audition 2025's "Effect - <name>" windows: the
//! Presets row (factory presets, then the user's, with save, delete and favourite), the body in
//! between, and the footer (In/Out channels, Power, Preview, Loop, Apply, Close). Also the small
//! controls Audition's dialogs are built from: the tick-labelled horizontal slider, the vertical
//! band slider, the blue value readout and the titled group box.

use std::ops::RangeInclusive;

use egui::{Align2, FontId, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use wavcraft_core::effects::factory_presets::{DEFAULT, factory_presets};
use wavcraft_core::presets::Presets;

use crate::effect_dialog::Answer;
use crate::theme;

/// Width of a horizontal slider, and of a value readout.
pub const SLIDER_W: f32 = 150.0;
pub const VALUE_W: f32 = 56.0;
/// Height of a horizontal slider with its tick labels.
const SLIDER_H: f32 = 28.0;
/// Radius of a slider's round knob.
const KNOB_R: f32 = 5.0;

/// What the frame keeps while a dialog is open (not part of the effect's settings).
#[derive(Debug, Clone, PartialEq)]
pub struct FrameState {
    /// The preset name the Presets box shows.
    pub active_preset: String,
    pub favorite: bool,
    /// The Power button: off plays the preview dry.
    pub power: bool,
    /// The save-name box is open.
    pub save_open: bool,
}

impl Default for FrameState {
    fn default() -> Self {
        FrameState { active_preset: DEFAULT.to_string(), favorite: false, power: true, save_open: false }
    }
}

/// A preset action for the dialog to carry out on the user's preset folder.
pub enum PresetAction {
    Save,
    Load(String),
    Delete(String),
}

/// The Presets row: factory presets (Audition's names), the user's own below a separator, then
/// save, delete and favourite. Loading a factory preset sets `values` here; a user preset is
/// left to the caller (it reads the file).
pub fn presets_row(
    ui: &mut Ui,
    effect_id: &str,
    values: &mut Vec<f64>,
    state: &mut FrameState,
    preset_name: &mut String,
    presets: Option<&Presets>,
) -> Option<PresetAction> {
    let pal = theme::pal();
    let mut action = None;
    let factory = factory_presets(effect_id);
    let user = presets.and_then(|p| p.list(effect_id).ok()).unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Presets:").color(pal.text_dim));
        egui::ComboBox::from_id_salt(("fx-presets", effect_id)).width(SLIDER_W + VALUE_W + 40.0).selected_text(&state.active_preset).show_ui(
            ui,
            |ui| {
                for (name, v) in &factory {
                    if ui.selectable_label(state.active_preset == *name, *name).clicked() {
                        *values = v.clone();
                        state.active_preset = (*name).to_string();
                    }
                }
                if !user.is_empty() {
                    ui.separator();
                    for name in &user {
                        if ui.selectable_label(state.active_preset == *name, name).clicked() {
                            state.active_preset = name.clone();
                            action = Some(PresetAction::Load(name.clone()));
                        }
                    }
                }
            },
        );
        if ui.small_button("\u{1F4BE}").on_hover_text("Save Settings as a Preset").clicked() {
            state.save_open = !state.save_open;
        }
        let can_delete = user.iter().any(|u| u == &state.active_preset);
        if ui.add_enabled(can_delete, egui::Button::new("\u{1F5D1}").small()).on_hover_text("Delete Preset").clicked() {
            action = Some(PresetAction::Delete(state.active_preset.clone()));
            state.active_preset = DEFAULT.to_string();
        }
        let star =
            egui::RichText::new(if state.favorite { "\u{2605}" } else { "\u{2606}" }).color(if state.favorite { pal.caution } else { pal.text_dim });
        if ui.add(egui::Button::new(star).small()).on_hover_text("Add to Favorites").clicked() {
            state.favorite = !state.favorite;
        }
    });
    if state.save_open {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Preset name:").color(pal.text_dim));
            ui.add(egui::TextEdit::singleline(preset_name).desired_width(SLIDER_W));
            if ui.small_button("OK").clicked() && !preset_name.trim().is_empty() {
                state.active_preset = preset_name.trim().to_string();
                action = Some(PresetAction::Save);
                state.save_open = false;
            }
            if ui.small_button("Cancel").clicked() {
                state.save_open = false;
            }
        });
    }
    action
}

/// The footer: In/Out channels, then Power, Preview and Loop on the left and Apply and Close on
/// the right. `preview` is whether this dialog offers a live preview.
pub fn footer(ui: &mut Ui, state: &mut FrameState, io_channels: usize, preview: bool, preview_on: bool) -> Option<Answer> {
    let pal = theme::pal();
    let mut answer = None;
    let names = match io_channels {
        1 => "1",
        6 => "L, R, C, LFE, Ls, Rs",
        _ => "L, R",
    };
    ui.separator();
    ui.label(egui::RichText::new(format!("In: {names} | Out: {names}")).small().color(pal.text_dim));
    ui.horizontal(|ui| {
        if preview {
            if power_button(ui, state.power).on_hover_text("Toggle the power state of the effect").clicked() {
                state.power = !state.power;
            }
            let (fill, fg) = if preview_on { (pal.accent, pal.white) } else { (pal.button_off, pal.text) };
            let tip = if preview_on { "Stop Preview" } else { "Preview Play" };
            if ui
                .add(egui::Button::new(egui::RichText::new(if preview_on { "\u{25A0}" } else { "\u{25B6}" }).color(fg)).fill(fill))
                .on_hover_text(tip)
                .clicked()
            {
                answer = Some(Answer::TogglePreview);
            }
            ui.add_enabled(false, egui::Button::new(egui::RichText::new("\u{1F501}").color(pal.accent)))
                .on_disabled_hover_text("Toggle Loop: the preview always loops the selection");
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Button::new("Close").min_size(vec2(VALUE_W + 12.0, 0.0))).clicked() {
                answer = Some(Answer::Cancel);
            }
            if ui.add(egui::Button::new("Apply").min_size(vec2(VALUE_W + 12.0, 0.0))).clicked() {
                answer = Some(Answer::Ok);
            }
        });
    });
    answer
}

/// Audition's power button: a green square with the power symbol when on, grey when off.
fn power_button(ui: &mut Ui, on: bool) -> egui::Response {
    let pal = theme::pal();
    let side = ui.spacing().interact_size.y;
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, if on { pal.ok } else { pal.button_off });
    let fg = if on { pal.white } else { pal.text_dim };
    let c = rect.center();
    let r = side * 0.28;
    // The ring, open at the top, and the bar through the gap.
    let points: Vec<egui::Pos2> = (0..=24)
        .map(|k| {
            let a = (-60.0_f32 + 300.0 * k as f32 / 24.0).to_radians() - std::f32::consts::FRAC_PI_2;
            pos2(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.5, fg)));
    painter.line_segment([pos2(c.x, c.y - r - 1.5), pos2(c.x, c.y)], Stroke::new(1.5, fg));
    resp
}

/// A titled box, as Audition groups a dialog's controls ("Gain", "Pitch Transpose", ...).
pub fn group<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let pal = theme::pal();
    egui::Frame::new()
        .stroke(Stroke::new(1.0, pal.hairline))
        .inner_margin(egui::Margin::same(8))
        .corner_radius(2.0)
        .show(ui, |ui| {
            ui.vertical(|ui| {
                if !title.is_empty() {
                    ui.label(egui::RichText::new(title).color(pal.text_dim));
                }
                add(ui)
            })
            .inner
        })
        .inner
}

/// A row label in Audition's style: dim and right-aligned in `width`.
pub fn row_label(ui: &mut Ui, text: &str, width: f32) {
    let pal = theme::pal();
    ui.allocate_ui_with_layout(vec2(width, ui.spacing().interact_size.y), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.label(egui::RichText::new(text).color(pal.text_dim));
    });
}

/// The blue number Audition shows beside a control (it can be dragged or typed), and its unit.
pub fn value_field(ui: &mut Ui, value: &mut f64, range: RangeInclusive<f64>, unit: &str, decimals: usize) -> egui::Response {
    let pal = theme::pal();
    let span = (range.end() - range.start()).abs();
    let r = ui
        .scope(|ui| {
            ui.visuals_mut().override_text_color = Some(pal.timecode);
            ui.visuals_mut().widgets.inactive.bg_fill = pal.background;
            ui.visuals_mut().widgets.inactive.weak_bg_fill = pal.background;
            ui.add_sized(
                vec2(VALUE_W, ui.spacing().interact_size.y),
                egui::DragValue::new(value).range(range).speed(span / 400.0).max_decimals(decimals).min_decimals(0),
            )
        })
        .inner;
    if !unit.is_empty() {
        ui.label(egui::RichText::new(unit).color(pal.text_dim));
    }
    r
}

/// Where `v` sits along `range` (0 to 1), on a log scale when `log`.
fn frac(v: f64, range: &RangeInclusive<f64>, log: bool) -> f32 {
    let (a, b) = (*range.start(), *range.end());
    let f = if log && a > 0.0 { (v.max(a).ln() - a.ln()) / (b.ln() - a.ln()) } else { (v - a) / (b - a) };
    f.clamp(0.0, 1.0) as f32
}

/// The value at `f` (0 to 1) along `range`.
fn unfrac(f: f32, range: &RangeInclusive<f64>, log: bool) -> f64 {
    let (a, b) = (*range.start(), *range.end());
    let f = f64::from(f.clamp(0.0, 1.0));
    if log && a > 0.0 { (a.ln() + f * (b.ln() - a.ln())).exp() } else { a + f * (b - a) }
}

/// Short tick text: 1000 as "1k", -20 as "-20", 0.5 as "0.5".
pub fn tick_text(v: f64) -> String {
    if v.abs() >= 1000.0 && (v / 1000.0).fract() == 0.0 {
        format!("{}k", v / 1000.0)
    } else if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v}")
    }
}

/// Audition's horizontal slider: tick labels above a hairline track with small ticks, and a
/// round knob. `labels` are the labelled ticks; four small ticks fall between each pair.
pub fn tick_slider(ui: &mut Ui, value: &mut f64, range: RangeInclusive<f64>, labels: &[f64], width: f32, log: bool) -> egui::Response {
    let pal = theme::pal();
    let (rect, mut resp) = ui.allocate_exact_size(vec2(width, SLIDER_H), Sense::click_and_drag());
    let track_y = rect.bottom() - KNOB_R - 2.0;
    let x0 = rect.left() + KNOB_R;
    let x1 = rect.right() - KNOB_R;
    let x_at = |v: f64| x0 + (x1 - x0) * frac(v, &range, log);
    if let Some(p) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        let v = unfrac((p.x - x0) / (x1 - x0).max(1.0), &range, log);
        if v != *value {
            *value = v;
            resp.mark_changed();
        }
    }
    // Wide enough for an end label such as "-100" to show whole.
    let painter = ui.painter_at(rect.expand2(vec2(14.0, 2.0)));
    let font = FontId::proportional(9.0);
    painter.line_segment([pos2(x0, track_y), pos2(x1, track_y)], Stroke::new(1.0, pal.text_faint));
    for w in labels.windows(2) {
        for k in 1..5 {
            let v = w[0] + (w[1] - w[0]) * f64::from(k) / 5.0;
            let x = x_at(v);
            painter.line_segment([pos2(x, track_y - 2.0), pos2(x, track_y)], Stroke::new(1.0, pal.text_faint));
        }
    }
    for &l in labels {
        let x = x_at(l);
        painter.line_segment([pos2(x, track_y - 4.0), pos2(x, track_y)], Stroke::new(1.0, pal.text_dim));
        painter.text(pos2(x, track_y - 5.0), Align2::CENTER_BOTTOM, tick_text(l), font.clone(), pal.text_dim);
    }
    let k = pos2(x_at(*value), track_y);
    let knob_fill = if resp.hovered() || resp.dragged() { pal.text_strong } else { pal.background };
    painter.circle(k, KNOB_R, knob_fill, Stroke::new(1.5, pal.text));
    resp
}

/// A slider row: dim label, tick slider and the blue value with its unit.
#[allow(clippy::too_many_arguments)]
pub fn slider_row(
    ui: &mut Ui,
    label: &str,
    label_w: f32,
    value: &mut f64,
    range: RangeInclusive<f64>,
    labels: &[f64],
    unit: &str,
    decimals: usize,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        row_label(ui, label, label_w);
        changed |= tick_slider(ui, value, range.clone(), labels, SLIDER_W, false).changed();
        changed |= value_field(ui, value, range, unit, decimals).changed();
    });
    changed
}

/// A vertical band slider, as in Audition's Graphic Equalizer: a scale of `±span` with labelled
/// ticks every `step`, and a round knob. Returns whether it changed.
pub fn band_slider(ui: &mut Ui, value: &mut f64, span: f64, step: f64, height: f32, width: f32, labels: bool) -> bool {
    let pal = theme::pal();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click_and_drag());
    let (y0, y1) = (rect.top() + KNOB_R + 2.0, rect.bottom() - KNOB_R - 2.0);
    let cx = rect.center().x;
    let y_at = |v: f64| y1 - (y1 - y0) * (((v + span) / (2.0 * span)).clamp(0.0, 1.0) as f32);
    let mut changed = false;
    if let Some(p) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        let v = ((f64::from((y1 - p.y) / (y1 - y0).max(1.0))) * 2.0 * span - span).clamp(-span, span);
        let v = (v * 10.0).round() / 10.0;
        if v != *value {
            *value = v;
            changed = true;
        }
    }
    if resp.double_clicked() {
        *value = 0.0;
        changed = true;
    }
    let painter = ui.painter_at(rect.expand(2.0));
    let font = FontId::proportional(9.0);
    // A tick every half step; every other one (each whole step) is longer and labelled.
    let halves = ((2.0 * span / step).round() as i64).max(1);
    for k in -halves..=halves {
        let t = k as f64 * step / 2.0;
        let y = y_at(t);
        let whole = k % 2 == 0;
        let half = if whole { 5.0 } else { 3.0 };
        painter.line_segment([pos2(cx - half, y), pos2(cx + half, y)], Stroke::new(1.0, pal.text_faint));
        if labels && whole {
            painter.text(pos2(rect.left(), y), Align2::LEFT_CENTER, tick_text(t), font.clone(), pal.text_dim);
        }
    }
    painter.line_segment([pos2(cx, y0), pos2(cx, y1)], Stroke::new(1.0, pal.text_faint));
    let k = pos2(cx, y_at(*value));
    painter.circle(k, KNOB_R + 1.0, if resp.hovered() || resp.dragged() { pal.text_strong } else { pal.background }, Stroke::new(1.5, pal.text));
    changed
}

/// A frequency axis on a log scale from 20 Hz to 20 kHz across `plot`, as Audition draws under
/// its EQ graphs, with grid lines in the plot.
pub fn freq_grid(painter: &egui::Painter, plot: Rect) {
    let pal = theme::pal();
    let font = FontId::proportional(9.0);
    let x_at = |hz: f64| plot.left() + plot.width() * ((hz / 20.0).log10() / 3.0) as f32;
    for decade in [10.0_f64, 100.0, 1000.0, 10_000.0] {
        for m in 1..10 {
            let hz = decade * f64::from(m);
            if !(20.0..=20_000.0).contains(&hz) {
                continue;
            }
            let x = x_at(hz);
            let strong = m == 1;
            painter.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], Stroke::new(1.0, if strong { pal.divider } else { pal.grid }));
            if strong || matches!(m, 2 | 5) {
                painter.text(pos2(x, plot.bottom() + 2.0), Align2::CENTER_TOP, tick_text(hz), font.clone(), pal.text_dim);
            }
        }
    }
    painter.rect_stroke(plot, 0.0, Stroke::new(1.0, pal.hairline), StrokeKind::Inside);
}

/// The x of `hz` across `plot` (log, 20 Hz to 20 kHz), and back.
pub fn hz_x(hz: f64, plot: Rect) -> f32 {
    plot.left() + plot.width() * ((hz.max(20.0) / 20.0).log10() / 3.0).clamp(0.0, 1.0) as f32
}
pub fn x_hz(x: f32, plot: Rect) -> f64 {
    20.0 * 10f64.powf(3.0 * f64::from(((x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_positions_round_trip_on_both_scales() {
        let r = -80.0..=40.0;
        for v in [-80.0, -12.5, 0.0, 40.0] {
            assert!((unfrac(frac(v, &r, false), &r, false) - v).abs() < 1e-3, "{v}");
        }
        let hz = 20.0..=20_000.0;
        for v in [20.0, 440.0, 5000.0, 20_000.0] {
            assert!((unfrac(frac(v, &hz, true), &hz, true) - v).abs() / v < 1e-3, "{v}");
        }
        assert_eq!((frac(-100.0, &r, false), frac(100.0, &r, false)), (0.0, 1.0), "outside the range sits at an end");
    }

    #[test]
    fn ticks_read_like_auditions() {
        assert_eq!([tick_text(1000.0), tick_text(16000.0), tick_text(-20.0), tick_text(0.5), tick_text(125.0)], ["1k", "16k", "-20", "0.5", "125"]);
    }
}
