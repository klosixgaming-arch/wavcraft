//! The bodies of the effect dialogs, each laid out after the matching Audition 2025 dialog
//! (recorded 2026-12-09): Amplify, Channel Mixer, DeEsser, Graphic Equalizer, Pitch Shifter and
//! Normalize, plus an Audition-styled body for every other effect (dim right-aligned labels,
//! tick-labelled sliders, blue values). The frame around them is [`crate::effect_frame`].
//!
//! Controls Audition has and WavCraft's effect does not (the Pitch Shifter's precision and
//! splicing, the DeEsser's live gain-reduction meter) are drawn greyed out, as Audition greys out
//! what does not apply.

use egui::{Align2, FontId, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use wavcraft_core::effects::{CENTRES_10, CENTRES_20, CENTRES_30, GEQ_MASTER, GEQ_RANGE, ParamDesc, ParamKind};

use crate::effect_frame::{SLIDER_W, band_slider, freq_grid, group, hz_x, row_label, slider_row, tick_slider, tick_text, value_field, x_hz};
use crate::theme;

/// Width of the label column in most bodies.
const LABEL_W: f32 = 118.0;
/// Height of the DeEsser's spectrum graph, and the Graphic Equalizer's band sliders.
const GRAPH_H: f32 = 200.0;
const BAND_H: f32 = 150.0;

/// What a body keeps while its dialog is open.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BodyState {
    /// Channel Mixer: the output channel tab (0 L, 1 R).
    pub mixer_tab: usize,
}

/// Draw the body for `effect_id`: a custom one where Audition's layout is known, else the
/// Audition-styled generic one.
pub fn body(ui: &mut Ui, effect_id: &str, descs: &[ParamDesc], values: &mut [f64], state: &mut BodyState, channels: usize) {
    match effect_id {
        "amplify" => amplify(ui, values, channels),
        "channel_mixer" => channel_mixer(ui, values, state),
        "deesser" => deesser(ui, values),
        "graphic_eq" => graphic_eq(ui, values),
        "pitch_shift" => pitch_shift(ui, values),
        _ => generic(ui, descs, values),
    }
}

/// The dialog title Audition uses for an effect, where it differs from WavCraft's name.
pub fn audition_title(effect_id: &str, name: &str, values: &[f64]) -> String {
    match effect_id {
        "graphic_eq" => format!("Graphic Equalizer ({} Bands)", [10, 20, 30][values.first().map_or(0, |b| (*b as usize).min(2))]),
        _ => name.to_string(),
    }
}

/// Amplify: a Gain box with one slider per channel (-80 to +40 dB) and Link Sliders.
fn amplify(ui: &mut Ui, v: &mut [f64], channels: usize) {
    const LABELS: [f64; 7] = [-80.0, -60.0, -40.0, -20.0, 0.0, 20.0, 40.0];
    let linked = v[2] >= 0.5;
    group(ui, "Gain", |ui| {
        let rows: &[(usize, &str)] = if channels == 1 { &[(0, "1")] } else { &[(0, "Left"), (1, "Right")] };
        for &(i, label) in rows {
            let before = v[i];
            slider_row(ui, label, 44.0, &mut v[i], -80.0..=40.0, &LABELS, "dB", 1);
            if linked && v[i] != before {
                let other = 1 - i;
                v[other] = v[i];
            }
        }
        let mut link = linked;
        if ui.checkbox(&mut link, "Link Sliders").changed() {
            v[2] = if link { 1.0 } else { 0.0 };
            if link {
                v[1] = v[0];
            }
        }
    });
}

/// Channel Mixer: tabs for the output channel, a 0-100 % slider per input channel and an Invert
/// box (a negative share).
fn channel_mixer(ui: &mut Ui, v: &mut [f64], state: &mut BodyState) {
    let pal = theme::pal();
    group(ui, "", |ui| {
        ui.horizontal(|ui| {
            for (t, name) in ["L", "R"].into_iter().enumerate() {
                if ui.selectable_label(state.mixer_tab == t, name).clicked() {
                    state.mixer_tab = t;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Input Channel").color(pal.text_dim));
            ui.add_space(SLIDER_W - 20.0);
            ui.label(egui::RichText::new("Invert").color(pal.text_dim));
        });
        let base = state.mixer_tab.min(1) * 2;
        for (k, name) in ["L", "R"].into_iter().enumerate() {
            let i = base + k;
            ui.horizontal(|ui| {
                row_label(ui, name, 20.0);
                let mut share = v[i].abs();
                let mut invert = v[i] < 0.0;
                let a = tick_slider(ui, &mut share, 0.0..=100.0, &[0.0, 50.0, 100.0], SLIDER_W, false).changed();
                let b = value_field(ui, &mut share, 0.0..=100.0, "%", 2).changed();
                let c = ui.checkbox(&mut invert, "").changed();
                if a || b || c {
                    v[i] = if invert { -share } else { share };
                }
            });
        }
    });
}

/// DeEsser: a frequency graph with the processed band shaded (drag to move it), Mode, Threshold,
/// Center Frequency, Bandwidth and Output Sibilance Only, beside a Gain Reduction scale.
fn deesser(ui: &mut Ui, v: &mut [f64]) {
    let pal = theme::pal();
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(420.0), GRAPH_H), Sense::click_and_drag());
    let plot = Rect::from_min_max(rect.min + vec2(4.0, 4.0), rect.max - vec2(34.0, 18.0));
    if let Some(p) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        v[0] = (x_hz(p.x, plot) / 100.0).round().clamp(10.0, 160.0) * 100.0;
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(plot, 0.0, pal.black);
    freq_grid(&painter, plot);
    let font = FontId::proportional(9.0);
    for db in (0..=120).step_by(10) {
        let y = plot.top() + plot.height() * db as f32 / 120.0;
        painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0, pal.grid));
        painter.text(
            pos2(plot.right() + 4.0, y),
            Align2::LEFT_CENTER,
            if db == 0 { "dB".to_string() } else { format!("-{db}") },
            font.clone(),
            pal.text_dim,
        );
    }
    let (lo, hi) = ((v[0] - v[4] / 2.0).max(20.0), (v[0] + v[4] / 2.0).min(20_000.0));
    let band = Rect::from_x_y_ranges(hz_x(lo, plot)..=hz_x(hi, plot), plot.y_range());
    painter.rect_filled(band, 0.0, pal.range_fill);
    for x in [band.left(), band.right()] {
        painter.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], Stroke::new(2.0, pal.text_strong));
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                row_label(ui, "Mode:", LABEL_W);
                if ui.radio(v[3] >= 0.5, "Broadband").clicked() {
                    v[3] = 1.0;
                }
                if ui.radio(v[3] < 0.5, "Multiband").clicked() {
                    v[3] = 0.0;
                }
            });
            slider_row(ui, "Threshold:", LABEL_W, &mut v[1], -80.0..=0.0, &[-80.0, -60.0, -40.0, -20.0, 0.0], "dB", 1);
            ui.horizontal(|ui| {
                row_label(ui, "CenterFrequency:", LABEL_W);
                value_field(ui, &mut v[0], 1000.0..=16000.0, "Hz", 0);
            });
            ui.horizontal(|ui| {
                row_label(ui, "Bandwidth:", LABEL_W);
                value_field(ui, &mut v[4], 0.0..=12000.0, "Hz", 0);
            });
            ui.horizontal(|ui| {
                ui.add_space(LABEL_W / 2.0);
                let mut only = v[5] >= 0.5;
                if ui.checkbox(&mut only, "Output Sibilance Only").changed() {
                    v[5] = if only { 1.0 } else { 0.0 };
                }
            });
        });
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.add(egui::Label::new(egui::RichText::new("Gain Reduction").color(pal.text_dim)).wrap_mode(egui::TextWrapMode::Extend));
            gain_reduction_scale(ui);
        });
    });
}

/// An empty gain-reduction meter scale, 0 to -24 dB (the reading comes with the live meter).
fn gain_reduction_scale(ui: &mut Ui) {
    let pal = theme::pal();
    let (rect, _) = ui.allocate_exact_size(vec2(40.0, 110.0), Sense::hover());
    let rect = rect.shrink2(vec2(0.0, 6.0));
    let bar = Rect::from_min_size(rect.min, vec2(12.0, rect.height()));
    let painter = ui.painter_at(rect.expand(6.0));
    painter.rect_filled(bar, 0.0, pal.black);
    painter.rect_stroke(bar, 0.0, Stroke::new(1.0, pal.hairline), StrokeKind::Inside);
    for (k, db) in [0, -6, -12, -18, -24].into_iter().enumerate() {
        let y = rect.top() + rect.height() * k as f32 / 4.0;
        painter.text(pos2(bar.right() + 4.0, y), Align2::LEFT_CENTER, db.to_string(), FontId::proportional(9.0), pal.text_dim);
    }
}

/// Graphic Equalizer: band labels, one vertical slider per band over the Range, its value below;
/// then Range, Bands and Gain.
fn graphic_eq(ui: &mut Ui, v: &mut [f64]) {
    let pal = theme::pal();
    let bands = (v[0] as usize).min(2);
    let centres: &[f64] = match bands {
        0 => &CENTRES_10,
        1 => &CENTRES_20,
        _ => &CENTRES_30,
    };
    let span = (v[GEQ_RANGE] / 2.0).clamp(6.0, 60.0);
    let step = if span > 30.0 { 10.0 } else { 5.0 };
    let col = if centres.len() > 10 { 26.0 } else { 44.0 };
    group(ui, "", |ui| {
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            for (k, c) in centres.iter().enumerate() {
                let text = match k {
                    0 => format!("<{}", tick_text(c.trunc())),
                    _ if k + 1 == centres.len() => format!(">{}", tick_text(c.trunc())),
                    _ => tick_text(c.trunc()),
                };
                ui.add_sized(vec2(col, 14.0), egui::Label::new(egui::RichText::new(text).small().color(pal.text_dim)));
            }
            ui.label(egui::RichText::new("Hz").small().color(pal.text_dim));
        });
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            for k in 0..centres.len() {
                band_slider(ui, &mut v[1 + k], span, step, BAND_H, col, k == 0 || k + 1 == centres.len());
            }
        });
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            for k in 0..centres.len() {
                let mut g = v[1 + k];
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size.x = col;
                    ui.visuals_mut().override_text_color = Some(pal.timecode);
                    if ui.add_sized(vec2(col, 16.0), egui::DragValue::new(&mut g).range(-span..=span).speed(0.1).max_decimals(1)).changed() {
                        v[1 + k] = g;
                    }
                });
            }
        });
    });
    group(ui, "", |ui| {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Range:").color(pal.text_dim));
            value_field(ui, &mut v[GEQ_RANGE], 12.0..=120.0, "dB", 0);
            ui.add_space(12.0);
            ui.label(egui::RichText::new("Bands:").color(pal.text_dim));
            egui::ComboBox::from_id_salt("geq-bands").selected_text(["10", "20", "30"][bands]).width(48.0).show_ui(ui, |ui| {
                for (n, name) in ["10", "20", "30"].into_iter().enumerate() {
                    ui.selectable_value(&mut v[0], n as f64, name);
                }
            });
            ui.add_space(12.0);
            ui.label(egui::RichText::new("Gain:").color(pal.text_dim));
            tick_slider(ui, &mut v[GEQ_MASTER], -50.0..=50.0, &[-50.0, 0.0, 50.0], 90.0, false);
            value_field(ui, &mut v[GEQ_MASTER], -50.0..=50.0, "dB", 1);
        });
    });
}

/// Pitch Shifter: Pitch Transpose (Semi-tones, Cents and the Ratio), then Precision and Pitch
/// Settings, greyed out: WavCraft's shifter has one quality and sets its own splicing.
fn pitch_shift(ui: &mut Ui, v: &mut [f64]) {
    let pal = theme::pal();
    group(ui, "Pitch Transpose", |ui| {
        slider_row(ui, "Semi-tones:", 80.0, &mut v[0], -24.0..=24.0, &[-20.0, -10.0, 0.0, 10.0, 20.0], "", 0);
        slider_row(ui, "Cents:", 80.0, &mut v[1], -100.0..=100.0, &[-100.0, -50.0, 0.0, 50.0, 100.0], "", 0);
        ui.horizontal(|ui| {
            row_label(ui, "Ratio:", 80.0);
            let ratio = 2f64.powf(v[0] / 12.0 + v[1] / 1200.0);
            ui.label(egui::RichText::new(format!("{ratio:.4}")).color(pal.timecode));
        });
    });
    ui.horizontal(|ui| {
        ui.add_enabled_ui(false, |ui| {
            group(ui, "Precision", |ui| {
                let _ = ui.radio(false, "Low Precision");
                let _ = ui.radio(false, "Medium Precision");
                let _ = ui.radio(true, "High Precision");
            });
            group(ui, "Pitch Settings", |ui| {
                ui.label("Splicing Frequency: auto");
                ui.label("Overlapping: auto");
                let mut d = true;
                ui.checkbox(&mut d, "Use appropriate default settings");
            });
        })
        .response
        .on_disabled_hover_text("WavCraft's Pitch Shifter sets its own precision and splicing");
    });
}

/// Audition's Normalize dialog (a process effect: no presets, no preview): Normalize To with %
/// or dB, Normalize All Channels Equally and DC Bias Adjust.
pub fn normalize(ui: &mut Ui, v: &mut [f64]) {
    let pal = theme::pal();
    ui.horizontal(|ui| {
        let mut on = true;
        ui.add_enabled(false, egui::Checkbox::new(&mut on, ""));
        ui.label("Normalize To:");
        if v[2] < 0.5 {
            value_field(ui, &mut v[0], 0.1..=100.0, "", 1);
        } else {
            value_field(ui, &mut v[1], -60.0..=0.0, "", 1);
        }
        if ui.radio(v[2] < 0.5, "%").clicked() {
            v[2] = 0.0;
        }
        if ui.radio(v[2] >= 0.5, "dB").clicked() {
            v[2] = 1.0;
        }
    });
    let mut equally = v[3] >= 0.5;
    if ui.checkbox(&mut equally, "Normalize All Channels Equally").changed() {
        v[3] = if equally { 1.0 } else { 0.0 };
    }
    ui.horizontal(|ui| {
        let mut dc = v[4] >= 0.5;
        if ui.checkbox(&mut dc, "DC Bias Adjust:").changed() {
            v[4] = if dc { 1.0 } else { 0.0 };
        }
        ui.label(egui::RichText::new("0.0 %").color(if dc { pal.timecode } else { pal.text_faint }));
    });
}

/// Labelled ticks for a slider over `min..max`: up to seven at a step of 1, 2 or 5 times a power of ten (decades on a log
/// scale).
pub fn nice_ticks(min: f64, max: f64, log: bool) -> Vec<f64> {
    if max.partial_cmp(&min) != Some(std::cmp::Ordering::Greater) {
        return vec![min];
    }
    if log && min > 0.0 {
        let mut out = Vec::new();
        let mut d = 10f64.powf(min.log10().ceil());
        while d <= max * 1.0001 {
            out.push(d);
            d *= 10.0;
        }
        if out.len() < 2 {
            return vec![min, max];
        }
        return out;
    }
    let raw = (max - min) / 6.0;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * mag).find(|s| *s >= raw).unwrap_or(10.0 * mag);
    let mut t = (min / step).ceil() * step;
    let mut out = Vec::new();
    while t <= max + step * 1e-6 {
        out.push(if t.abs() < step * 1e-6 { 0.0 } else { t });
        t += step;
    }
    out
}

/// Every other effect, in Audition's style: one row per setting with a dim right-aligned label,
/// a tick-labelled slider and the blue value (radio buttons or a menu for a choice).
fn generic(ui: &mut Ui, descs: &[ParamDesc], values: &mut [f64]) {
    group(ui, "", |ui| {
        for (d, v) in descs.iter().zip(values.iter_mut()) {
            match d.kind {
                ParamKind::Choice => {
                    ui.horizontal(|ui| {
                        row_label(ui, &format!("{}:", d.label), LABEL_W + 30.0);
                        if d.choices.len() <= 3 {
                            for (n, name) in d.choices.iter().enumerate() {
                                if ui.radio(*v as usize == n, *name).clicked() {
                                    *v = n as f64;
                                }
                            }
                        } else {
                            let shown = d.choices.get(*v as usize).copied().unwrap_or("");
                            egui::ComboBox::from_id_salt(d.id).selected_text(shown).show_ui(ui, |ui| {
                                for (n, name) in d.choices.iter().enumerate() {
                                    ui.selectable_value(v, n as f64, *name);
                                }
                            });
                        }
                    });
                }
                _ => {
                    let log = matches!(d.kind, ParamKind::Frequency | ParamKind::Number) && d.min > 0.0 && d.max / d.min >= 100.0;
                    let decimals = if d.max - d.min <= 2.0 {
                        2
                    } else if d.max - d.min <= 50.0 {
                        1
                    } else {
                        0
                    };
                    ui.horizontal(|ui| {
                        row_label(ui, &format!("{}:", d.label), LABEL_W + 30.0);
                        tick_slider(ui, v, d.min..=d.max, &nice_ticks(d.min, d.max, log), SLIDER_W, log);
                        value_field(ui, v, d.min..=d.max, d.unit, decimals);
                    });
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_ticks_land_on_round_numbers_inside_the_range() {
        assert_eq!(nice_ticks(-80.0, 40.0, false), vec![-80.0, -60.0, -40.0, -20.0, 0.0, 20.0, 40.0]);
        assert_eq!(nice_ticks(0.0, 100.0, false), vec![0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
        assert_eq!(nice_ticks(20.0, 20_000.0, true), vec![100.0, 1000.0, 10_000.0]);
        assert_eq!(nice_ticks(5.0, 5.0, false), vec![5.0]);
    }

    #[test]
    fn titles_follow_audition() {
        assert_eq!(audition_title("graphic_eq", "Graphic EQ", &[1.0]), "Graphic Equalizer (20 Bands)");
        assert_eq!(audition_title("amplify", "Amplify", &[]), "Amplify");
    }
}
