//! The bodies of the effect dialogs, each laid out after the matching Audition 2025 dialog
//! (recorded 2026-12-09): Amplify, Analog Delay, Channel Mixer, Chorus, Chorus/Flanger, DeEsser,
//! Delay, Dynamics, Echo, Flanger, Graphic Equalizer, Guitar Suite, Notch Filter, Phaser, Pitch
//! Shifter, Speech Volume Leveler and
//! Normalize, plus an Audition-styled body for every other effect (dim right-aligned labels,
//! tick-labelled sliders, blue values). The frame around them is [`crate::effect_frame`].
//!
//! Controls Audition has and WavCraft's effect does not (the Pitch Shifter's precision and
//! splicing, the DeEsser's live gain-reduction meter) are drawn greyed out, as Audition greys out
//! what does not apply.

use egui::{Align2, FontId, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use wavcraft_core::effects::{CENTRES_10, CENTRES_20, CENTRES_30, GEQ_MASTER, GEQ_RANGE, ParamDesc, ParamKind, notch, notch_response_db};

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
        "notch" => notch_filter(ui, values),
        "delay" => delay(ui, values),
        "speech_leveler" => speech_leveler(ui, values),
        "dynamics" => dynamics(ui, values),
        "echo" => echo(ui, values),
        "analog_delay" => analog_delay(ui, values),
        "chorus" => chorus(ui, values),
        "flanger" => flanger(ui, values),
        "phaser" => phaser(ui, values),
        "guitar_suite" => guitar_suite(ui, values),
        "chorus_flanger" => chorus_flanger(ui, values),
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

/// A checkbox over a 0/1 setting; returns whether it changed.
fn toggle(ui: &mut Ui, v: &mut f64, label: &str) -> bool {
    let mut on = *v >= 0.5;
    let changed = ui.checkbox(&mut on, label).changed();
    if changed {
        *v = if on { 1.0 } else { 0.0 };
    }
    changed
}

/// A menu over a choice setting.
fn choice_menu(ui: &mut Ui, id: &str, v: &mut f64, choices: &[&str]) {
    let shown = choices.get(*v as usize).copied().unwrap_or("");
    egui::ComboBox::from_id_salt(id).selected_text(shown).show_ui(ui, |ui| {
        for (n, name) in choices.iter().enumerate() {
            ui.selectable_value(v, n as f64, *name);
        }
    });
}

/// A response graph: the frequency grid, a dB scale from `top` to `bottom` and the curve
/// `db_at(hz)`.
fn response_graph(ui: &mut Ui, top: f64, bottom: f64, step: f64, db_at: impl Fn(f64) -> f64) -> (Rect, egui::Response) {
    let pal = theme::pal();
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(480.0), GRAPH_H), Sense::click_and_drag());
    let plot = Rect::from_min_max(rect.min + vec2(4.0, 4.0), rect.max - vec2(34.0, 18.0));
    let painter = ui.painter_at(rect);
    painter.rect_filled(plot, 0.0, pal.black);
    freq_grid(&painter, plot);
    let y_at = |db: f64| plot.top() + plot.height() * ((top - db) / (top - bottom)).clamp(0.0, 1.0) as f32;
    let mut db = top;
    while db >= bottom - 1e-9 {
        let y = y_at(db);
        painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0, pal.grid));
        painter.text(pos2(plot.right() + 4.0, y), Align2::LEFT_CENTER, tick_text(db), FontId::proportional(9.0), pal.text_dim);
        db -= step;
    }
    let points: Vec<_> = (0..=plot.width() as usize)
        .map(|k| {
            let x = plot.left() + k as f32;
            pos2(x, y_at(db_at(x_hz(x, plot))))
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.5, pal.ok)));
    (plot, resp)
}

/// Notch Filter: the response graph, then six rows (enabled, Frequency and Gain), Notch Width,
/// Ultra Quiet and Fix Gain to.
fn notch_filter(ui: &mut Ui, v: &mut [f64]) {
    let shown = v.to_vec();
    response_graph(ui, 30.0, -100.0, 10.0, |hz| notch_response_db(&shown, hz, 48_000.0));
    ui.add_space(6.0);
    let fixed = v[notch::FIX_GAIN] >= 0.5;
    group(ui, "", |ui| {
        for n in 0..notch::COUNT {
            let at = n * notch::STRIDE;
            ui.horizontal(|ui| {
                toggle(ui, &mut v[at + 2], "");
                ui.add_enabled_ui(v[at + 2] >= 0.5, |ui| {
                    row_label(ui, "Frequency:", 64.0);
                    tick_slider(ui, &mut v[at], 20.0..=20_000.0, &[100.0, 1000.0, 10_000.0], SLIDER_W, true);
                    value_field(ui, &mut v[at], 20.0..=20_000.0, "Hz", 1);
                    ui.add_enabled_ui(!fixed, |ui| {
                        row_label(ui, "Gain:", 36.0);
                        tick_slider(ui, &mut v[at + 1], -96.0..=48.0, &[-80.0, -40.0, 0.0, 40.0], 110.0, false);
                        value_field(ui, &mut v[at + 1], -96.0..=48.0, "dB", 1);
                    });
                });
            });
        }
    });
    ui.horizontal(|ui| {
        ui.label("Notch Width:");
        choice_menu(ui, "notch_width", &mut v[notch::WIDTH], &["Narrow", "Very Narrow", "Super Narrow"]);
        ui.add_space(12.0);
        toggle(ui, &mut v[notch::ULTRA_QUIET], "Ultra Quiet");
        ui.add_space(12.0);
        toggle(ui, &mut v[notch::FIX_GAIN], "Fix Gain to:");
        ui.add_enabled_ui(v[notch::FIX_GAIN] >= 0.5, |ui| {
            value_field(ui, &mut v[notch::FIX_GAIN_DB], -96.0..=48.0, "dB", 1);
        });
    });
}

/// Delay: a Left Channel and a Right Channel box (Delay Time -500 to 500 ms, Mix from Dry to Wet,
/// Invert), then Delay Time Units (milliseconds only, so greyed out).
fn delay(ui: &mut Ui, v: &mut [f64]) {
    let pal = theme::pal();
    for (title, at) in [("Left Channel", 0), ("Right Channel", 3)] {
        group(ui, title, |ui| {
            slider_row(ui, "Delay Time:", 80.0, &mut v[at], -500.0..=500.0, &[-400.0, -200.0, 0.0, 200.0, 400.0], "ms", 2);
            slider_row(ui, "Mix:", 80.0, &mut v[at + 1], 0.0..=100.0, &[0.0, 20.0, 40.0, 60.0, 80.0, 100.0], "%", 0);
            ui.horizontal(|ui| {
                ui.add_space(84.0);
                ui.label(egui::RichText::new("Dry").size(9.0).color(pal.text_dim));
                ui.add_space(SLIDER_W - 40.0);
                ui.label(egui::RichText::new("Wet").size(9.0).color(pal.text_dim));
            });
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                toggle(ui, &mut v[at + 2], "Invert");
            });
        });
    }
    ui.horizontal(|ui| {
        ui.label("Delay Time Units:");
        ui.add_enabled_ui(false, |ui| {
            egui::ComboBox::from_id_salt("delay_units").selected_text("ms").show_ui(ui, |_| {});
        });
    });
}

/// Speech Volume Leveler: Target Volume Level and Leveling Amount, then the Advanced Settings
/// (Target Dynamic Range, Boost Low Signals, Compressor with its Threshold, Noise Gate with its
/// Noise Offset).
fn speech_leveler(ui: &mut Ui, v: &mut [f64]) {
    use wavcraft_core::effects::speech_leveler::{BOOST_LOW, COMP_THRESHOLD, COMPRESSOR, DYNAMIC_RANGE, GATE_OFFSET, NOISE_GATE};
    const W: f32 = 150.0;
    slider_row(ui, "Target Volume Level:", W, &mut v[0], -40.0..=0.0, &[-40.0, -30.0, -20.0, -10.0, 0.0], "dB", 1);
    slider_row(ui, "Leveling Amount:", W, &mut v[1], 0.0..=100.0, &[0.0, 20.0, 40.0, 60.0, 80.0, 100.0], "%", 0);
    group(ui, "Advanced Settings", |ui| {
        slider_row(ui, "Target Dynamic Range:", W, &mut v[DYNAMIC_RANGE], 0.0..=100.0, &[0.0, 50.0, 100.0], "dB", 1);
        ui.horizontal(|ui| {
            ui.add_space(W / 2.0);
            toggle(ui, &mut v[BOOST_LOW], "Boost Low Signals");
        });
        ui.horizontal(|ui| {
            ui.add_space(W / 2.0);
            toggle(ui, &mut v[COMPRESSOR], "Compressor");
        });
        let comp = v[COMPRESSOR] >= 0.5;
        ui.add_enabled_ui(comp, |ui| {
            slider_row(ui, "Threshold:", W, &mut v[COMP_THRESHOLD], -20.0..=0.0, &[-20.0, -15.0, -10.0, -5.0, 0.0], "dB", 1);
        });
        ui.horizontal(|ui| {
            ui.add_space(W / 2.0);
            toggle(ui, &mut v[NOISE_GATE], "Noise Gate");
        });
        let gate = v[NOISE_GATE] >= 0.5;
        ui.add_enabled_ui(gate, |ui| {
            slider_row(ui, "Noise Offset:", W, &mut v[GATE_OFFSET], 0.0..=25.0, &[0.0, 5.0, 10.0, 15.0, 20.0, 25.0], "dB", 1);
        });
    });
}

/// A round knob over `range` (drag up or down), its blue value and a dim label under it, as in
/// Audition's Dynamics.
fn knob(ui: &mut Ui, label: &str, v: &mut f64, range: std::ops::RangeInclusive<f64>, unit: &str, decimals: usize, log: bool) {
    let pal = theme::pal();
    ui.vertical(|ui| {
        ui.set_width(70.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(70.0, 34.0), Sense::drag());
        let (lo, hi) = (*range.start(), *range.end());
        let to_f = |x: f64| if log { (x / lo).ln() / (hi / lo).ln() } else { (x - lo) / (hi - lo) };
        let from_f = |f: f64| if log { lo * (hi / lo).powf(f) } else { lo + f * (hi - lo) };
        if resp.dragged() {
            let f = (to_f(*v) - f64::from(resp.drag_delta().y) / 150.0).clamp(0.0, 1.0);
            *v = from_f(f);
        }
        let c = rect.center();
        let r = 13.0;
        let painter = ui.painter_at(rect);
        painter.circle_stroke(c, r, Stroke::new(1.5, if resp.hovered() { pal.text_strong } else { pal.text }));
        // 270 degrees of travel, from lower left to lower right.
        let a = (135.0 + 270.0 * to_f(*v).clamp(0.0, 1.0)) as f32;
        let dir = vec2(a.to_radians().cos(), a.to_radians().sin());
        painter.line_segment([c + dir * 4.0, c + dir * r], Stroke::new(1.5, pal.text));
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            value_field(ui, v, range.clone(), unit, decimals);
        });
        ui.label(egui::RichText::new(label).color(pal.text_dim));
    });
}

/// Dynamics: AutoGate, Compressor, Expander and Limiter side by side, each switched by its box,
/// with Audition's knobs.
fn dynamics(ui: &mut Ui, v: &mut [f64]) {
    use wavcraft_core::effects::dynamics::{AUTOGATE_DB, COMP_ON, EXPAND_ON, GATE_ATTACK, GATE_HOLD, GATE_ON, GATE_RELEASE, LIMIT_ON, LIMIT_RELEASE};
    ui.horizontal_top(|ui| {
        group(ui, "", |ui| {
            toggle(ui, &mut v[GATE_ON], "AutoGate");
            ui.add_enabled_ui(v[GATE_ON] >= 0.5, |ui| {
                ui.horizontal(|ui| {
                    knob(ui, "Threshold", &mut v[AUTOGATE_DB], -80.0..=0.0, "dB", 1, false);
                    knob(ui, "Attack", &mut v[GATE_ATTACK], 0.1..=200.0, "ms", 1, true);
                });
                ui.horizontal(|ui| {
                    knob(ui, "Release", &mut v[GATE_RELEASE], 1.0..=2000.0, "ms", 1, true);
                    knob(ui, "Hold", &mut v[GATE_HOLD], 0.1..=1000.0, "ms", 1, true);
                });
            });
        });
        group(ui, "", |ui| {
            toggle(ui, &mut v[COMP_ON], "Compressor");
            ui.add_enabled_ui(v[COMP_ON] >= 0.5, |ui| {
                ui.horizontal(|ui| {
                    knob(ui, "Threshold", &mut v[2], -60.0..=0.0, "dB", 1, false);
                    knob(ui, "Ratio", &mut v[3], 1.0..=20.0, "", 1, true);
                });
                ui.horizontal(|ui| {
                    knob(ui, "Attack", &mut v[6], 0.1..=200.0, "ms", 1, true);
                    knob(ui, "Release", &mut v[7], 5.0..=2000.0, "ms", 1, true);
                });
                knob(ui, "MakeUp", &mut v[9], -12.0..=24.0, "dB", 1, false);
            });
        });
        group(ui, "", |ui| {
            toggle(ui, &mut v[EXPAND_ON], "Expander");
            ui.add_enabled_ui(v[EXPAND_ON] >= 0.5, |ui| {
                ui.horizontal(|ui| {
                    knob(ui, "Threshold", &mut v[0], -80.0..=0.0, "dB", 1, false);
                    knob(ui, "Ratio", &mut v[1], 1.0..=20.0, "", 1, true);
                });
            });
            ui.separator();
            toggle(ui, &mut v[LIMIT_ON], "Limiter");
            ui.add_enabled_ui(v[LIMIT_ON] >= 0.5, |ui| {
                ui.horizontal(|ui| {
                    knob(ui, "Threshold", &mut v[5], -60.0..=0.0, "dB", 1, false);
                    knob(ui, "Release", &mut v[LIMIT_RELEASE], 5.0..=2000.0, "ms", 1, true);
                });
            });
        });
    });
}

/// Echo: Left Channel and Right Channel boxes (Delay Time, Feedback, Echo Level) beside the
/// Successive Echo Equalization (eight vertical +/-15 dB sliders), then Delay Time Units, Lock
/// Left & Right and Echo Bounce.
fn echo(ui: &mut Ui, v: &mut [f64]) {
    use wavcraft_core::effects::echo::{BOUNCE, EQ, EQ_HZ, LOCK, RIGHT_MS};
    let pal = theme::pal();
    let lock = v[LOCK] >= 0.5;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            for (title, at) in [("Left Channel", 0), ("Right Channel", RIGHT_MS)] {
                group(ui, title, |ui| {
                    let before = [v[at], v[at + 1], v[at + 2]];
                    slider_row(ui, "Delay Time:", 80.0, &mut v[at], 1.0..=2000.0, &[0.0, 500.0, 1000.0, 1500.0, 2000.0], "ms", 2);
                    slider_row(ui, "Feedback:", 80.0, &mut v[at + 1], 0.0..=100.0, &[0.0, 20.0, 40.0, 60.0, 80.0, 100.0], "%", 2);
                    slider_row(ui, "Echo Level:", 80.0, &mut v[at + 2], 0.0..=100.0, &[0.0, 20.0, 40.0, 60.0, 80.0, 100.0], "%", 2);
                    if lock {
                        let other = RIGHT_MS - at;
                        for k in 0..3 {
                            if v[at + k] != before[k] {
                                v[other + k] = v[at + k];
                            }
                        }
                    }
                });
            }
        });
        group(ui, "Successive Echo Equalization", |ui| {
            ui.horizontal(|ui| {
                for (k, hz) in EQ_HZ.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.set_width(40.0);
                        ui.label(egui::RichText::new(tick_text(*hz)).color(pal.text_dim));
                        band_slider(ui, &mut v[EQ + k], 15.0, 5.0, BAND_H, 40.0, k == 0 || k + 1 == EQ_HZ.len());
                        ui.label(egui::RichText::new(format!("{:.1}", v[EQ + k])).color(pal.timecode));
                    });
                }
            });
        });
    });
    ui.horizontal(|ui| {
        ui.label("Delay Time Units:");
        ui.add_enabled_ui(false, |ui| {
            egui::ComboBox::from_id_salt("echo_units").selected_text("ms").show_ui(ui, |_| {});
        });
        ui.add_space(12.0);
        if toggle(ui, &mut v[LOCK], "Lock Left & Right") && v[LOCK] >= 0.5 {
            for k in 0..3 {
                v[RIGHT_MS + k] = v[k];
            }
        }
        ui.add_space(12.0);
        toggle(ui, &mut v[BOUNCE], "Echo Bounce");
    });
}

/// Analog Delay: Mode radio buttons, then Dry Out, Wet Out, Delay (log, 10 ms to 8 s), Feedback,
/// Trash and Spread.
fn analog_delay(ui: &mut Ui, v: &mut [f64]) {
    use wavcraft_core::effects::analog_delay::{DELAY, DRY, FEEDBACK, MODE, MODES, SPREAD, TRASH, WET};
    const W: f32 = 70.0;
    const PCT: [f64; 6] = [0.0, 20.0, 40.0, 60.0, 80.0, 100.0];
    const PCT2: [f64; 5] = [0.0, 50.0, 100.0, 150.0, 200.0];
    ui.horizontal(|ui| {
        row_label(ui, "Mode:", W + 60.0);
        for (k, name) in MODES.iter().enumerate() {
            if ui.radio(v[MODE] as usize == k, *name).clicked() {
                v[MODE] = k as f64;
            }
        }
    });
    slider_row(ui, "Dry Out:", W, &mut v[DRY], 0.0..=100.0, &PCT, "%", 0);
    slider_row(ui, "Wet Out:", W, &mut v[WET], 0.0..=100.0, &PCT, "%", 0);
    ui.horizontal(|ui| {
        row_label(ui, "Delay:", W);
        tick_slider(ui, &mut v[DELAY], 10.0..=8000.0, &[10.0, 100.0, 1000.0, 8000.0], SLIDER_W, true);
        value_field(ui, &mut v[DELAY], 10.0..=8000.0, "ms", 0);
    });
    slider_row(ui, "Feedback:", W, &mut v[FEEDBACK], 0.0..=200.0, &PCT2, "%", 0);
    slider_row(ui, "Trash:", W, &mut v[TRASH], 0.0..=100.0, &PCT, "%", 0);
    slider_row(ui, "Spread:", W, &mut v[SPREAD], 0.0..=200.0, &PCT2, "%", 0);
}

/// A menu of whole numbers `lo..=hi` over a setting (Audition's Voices and Stages).
fn count_menu(ui: &mut Ui, id: &str, v: &mut f64, lo: usize, hi: usize) {
    egui::ComboBox::from_id_salt(id).selected_text(format!("{}", v.round() as usize)).show_ui(ui, |ui| {
        for n in lo..=hi {
            ui.selectable_value(v, n as f64, n.to_string());
        }
    });
}

/// Chorus: Characteristics (Voices, Delay Time, Delay Rate, Feedback, Spread, Modulation Depth
/// and Rate, Highest Quality) beside Stereo Width and Output Level.
fn chorus(ui: &mut Ui, v: &mut [f64]) {
    use wavcraft_core::effects::modulation::chorus::*;
    const W: f32 = 110.0;
    ui.horizontal_top(|ui| {
        group(ui, "Characteristics", |ui| {
            ui.horizontal(|ui| {
                row_label(ui, "Voices:", W);
                count_menu(ui, "chorus_voices", &mut v[VOICES], 1, 12);
            });
            slider_row(ui, "Delay Time:", W, &mut v[DELAY], 0.0..=50.0, &[0.0, 10.0, 20.0, 30.0, 40.0, 50.0], "ms", 1);
            slider_row(ui, "Delay Rate:", W, &mut v[DELAY_RATE], 0.0..=12.0, &[0.0, 2.0, 4.0, 6.0, 8.0, 10.0, 12.0], "Hz", 1);
            slider_row(ui, "Feedback:", W, &mut v[FEEDBACK], 0.0..=50.0, &[0.0, 10.0, 20.0, 30.0, 40.0, 50.0], "%", 1);
            slider_row(ui, "Spread:", W, &mut v[SPREAD], 0.0..=200.0, &[0.0, 50.0, 100.0, 150.0, 200.0], "ms", 0);
            slider_row(ui, "Modulation Depth:", W, &mut v[MOD_DEPTH], 0.0..=15.0, &[0.0, 2.0, 4.0, 6.0, 8.0, 10.0, 12.0, 14.0], "dB", 1);
            slider_row(ui, "Modulation Rate:", W, &mut v[MOD_RATE], 0.0..=30.0, &[0.0, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0], "Hz", 1);
            ui.horizontal(|ui| {
                ui.add_space(W / 2.0);
                toggle(ui, &mut v[QUALITY], "Highest Quality (utilizes more processing)");
            });
        });
        ui.vertical(|ui| {
            group(ui, "Stereo Width", |ui| {
                toggle(ui, &mut v[AVERAGE], "Average Left & Right channel input");
                toggle(ui, &mut v[BINAURAL], "Add Binaural Cues");
                slider_row(ui, "Stereo Field:", 80.0, &mut v[FIELD], 0.0..=100.0, &[0.0, 20.0, 40.0, 60.0, 80.0, 100.0], "%", 0);
            });
            group(ui, "Output Level", |ui| {
                slider_row(ui, "Dry:", 80.0, &mut v[DRY], 0.0..=200.0, &[0.0, 50.0, 100.0, 150.0, 200.0], "%", 0);
                slider_row(ui, "Wet:", 80.0, &mut v[WET], 0.0..=200.0, &[0.0, 50.0, 100.0, 150.0, 200.0], "%", 0);
            });
        });
    });
}

/// Flanger: Characteristics (Initial and Final Delay Time, Stereo Phasing, Feedback,
/// Modulation Rate with its length in beats at 120 BPM), Mode, and Mix from Dry to Wet.
fn flanger(ui: &mut Ui, v: &mut [f64]) {
    use wavcraft_core::effects::modulation::flanger::*;
    let pal = theme::pal();
    const W: f32 = 120.0;
    group(ui, "Characteristics", |ui| {
        slider_row(ui, "Initial Delay Time:", W, &mut v[INITIAL], 0.0..=20.0, &[0.0, 5.0, 10.0, 15.0, 20.0], "ms", 2);
        slider_row(ui, "Final Delay Time:", W, &mut v[FINAL], 0.0..=20.0, &[0.0, 5.0, 10.0, 15.0, 20.0], "ms", 2);
        slider_row(ui, "Stereo Phasing:", W, &mut v[PHASING], 0.0..=360.0, &[0.0, 100.0, 200.0, 300.0], "°", 0);
        slider_row(ui, "Feedback:", W, &mut v[FEEDBACK], 0.0..=100.0, &[0.0, 20.0, 40.0, 60.0, 80.0, 100.0], "%", 0);
        slider_row(ui, "Modulation Rate:", W, &mut v[RATE], 0.01..=60.0, &[0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0], "Hz", 3);
        ui.horizontal(|ui| {
            ui.add_space(W + crate::effect_frame::SLIDER_W);
            ui.label(egui::RichText::new(format!("{:.3} beats", 2.0 / v[RATE].max(0.01))).color(pal.timecode));
        });
    });
    group(ui, "Mode", |ui| {
        toggle(ui, &mut v[INVERTED], "Inverted");
        toggle(ui, &mut v[SPECIAL], "Special Effects");
        toggle(ui, &mut v[SINE], "Sinusoidal");
    });
    slider_row(ui, "Mix:", 60.0, &mut v[MIX], 0.0..=100.0, &[0.0, 20.0, 40.0, 60.0, 80.0, 100.0], "%", 0);
}

/// Phaser: Stages, then Intensity, Depth, Mod Rate, Phase Diff, Upper Freq (log), Feedback, Mix
/// and Output Gain.
fn phaser(ui: &mut Ui, v: &mut [f64]) {
    use wavcraft_core::effects::modulation::phaser::*;
    const W: f32 = 80.0;
    ui.horizontal(|ui| {
        row_label(ui, "Stages:", W);
        count_menu(ui, "phaser_stages", &mut v[STAGES], 1, 12);
    });
    slider_row(ui, "Intensity:", W, &mut v[INTENSITY], 0.0..=100.0, &[0.0, 20.0, 40.0, 60.0, 80.0, 100.0], "%", 1);
    slider_row(ui, "Depth:", W, &mut v[DEPTH], 0.0..=100.0, &[0.0, 20.0, 40.0, 60.0, 80.0, 100.0], "%", 1);
    slider_row(ui, "Mod Rate:", W, &mut v[RATE], 0.0..=5.0, &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0], "Hz", 2);
    slider_row(ui, "Phase Diff:", W, &mut v[PHASE_DIFF], -180.0..=180.0, &[-180.0, -100.0, 0.0, 100.0, 180.0], "°", 0);
    ui.horizontal(|ui| {
        row_label(ui, "Upper Freq:", W);
        tick_slider(ui, &mut v[UPPER], 20.0..=20_000.0, &[20.0, 200.0, 2000.0, 20_000.0], SLIDER_W, true);
        value_field(ui, &mut v[UPPER], 20.0..=20_000.0, "Hz", 0);
    });
    slider_row(ui, "Feedback:", W, &mut v[FEEDBACK], -90.0..=90.0, &[-90.0, -60.0, -30.0, 0.0, 30.0, 60.0, 90.0], "%", 0);
    slider_row(ui, "Mix:", W, &mut v[MIX], 0.0..=100.0, &[0.0, 20.0, 40.0, 60.0, 80.0, 100.0], "%", 0);
    slider_row(ui, "Output Gain:", W, &mut v[GAIN], -18.0..=6.0, &[-18.0, -15.0, -10.0, -5.0, 0.0, 5.0], "dB", 1);
}

/// Guitar Suite: Compressor and Filter on the left, Distortion, Amplifier and Mix on the right,
/// each box with its Bypass.
fn guitar_suite(ui: &mut Ui, v: &mut [f64]) {
    use wavcraft_core::effects::guitar_suite::*;
    const W: f32 = 80.0;
    let pct = [0.0, 20.0, 40.0, 60.0, 80.0, 100.0];
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            group(ui, "Compressor", |ui| {
                slider_row(ui, "Amount:", W, &mut v[COMP_AMOUNT], 0.0..=100.0, &pct, "%", 0);
                toggle(ui, &mut v[COMP_BYPASS], "Bypass");
            });
            group(ui, "Filter", |ui| {
                ui.horizontal(|ui| {
                    row_label(ui, "Filter:", W);
                    choice_menu(ui, "gs_filter", &mut v[FILTER], &FILTERS);
                });
                ui.horizontal(|ui| {
                    row_label(ui, "Type:", W);
                    choice_menu(ui, "gs_filter_type", &mut v[FILTER_TYPE], &FILTER_TYPES);
                });
                ui.horizontal(|ui| {
                    row_label(ui, "Frequency:", W);
                    tick_slider(ui, &mut v[FILTER_FREQ], 20.0..=20_000.0, &[20.0, 200.0, 2000.0, 20_000.0], SLIDER_W, true);
                    value_field(ui, &mut v[FILTER_FREQ], 20.0..=20_000.0, "Hz", 0);
                });
                slider_row(ui, "Resonance:", W, &mut v[FILTER_RES], 0.0..=100.0, &pct, "%", 0);
                toggle(ui, &mut v[FILTER_BYPASS], "Bypass");
            });
        });
        ui.vertical(|ui| {
            group(ui, "Distortion", |ui| {
                ui.horizontal(|ui| {
                    row_label(ui, "Type:", W);
                    choice_menu(ui, "gs_dist", &mut v[DIST_TYPE], &DISTORTIONS);
                });
                slider_row(ui, "Amount:", W, &mut v[DIST_AMOUNT], 0.0..=100.0, &pct, "%", 0);
                toggle(ui, &mut v[DIST_BYPASS], "Bypass");
            });
            group(ui, "Amplifier", |ui| {
                ui.horizontal(|ui| {
                    row_label(ui, "Box:", W);
                    choice_menu(ui, "gs_box", &mut v[BOX], &BOXES);
                });
                toggle(ui, &mut v[BOX_BYPASS], "Bypass");
            });
            group(ui, "Mix", |ui| {
                slider_row(ui, "Amount:", W, &mut v[MIX], 0.0..=100.0, &pct, "%", 0);
            });
        });
    });
}

/// Chorus/Flanger: Mode, then Speed, Width, Intensity and Transience.
fn chorus_flanger(ui: &mut Ui, v: &mut [f64]) {
    use wavcraft_core::effects::chorus_flanger::*;
    const W: f32 = 80.0;
    let pct = [0.0, 20.0, 40.0, 60.0, 80.0, 100.0];
    ui.horizontal(|ui| {
        row_label(ui, "Mode:", W + 40.0);
        if ui.radio(v[MODE] < 0.5, "Chorus").clicked() {
            v[MODE] = 0.0;
        }
        if ui.radio(v[MODE] >= 0.5, "Flanger").clicked() {
            v[MODE] = 1.0;
        }
    });
    slider_row(ui, "Speed:", W, &mut v[SPEED], 0.0..=10.0, &[0.0, 2.0, 4.0, 6.0, 8.0, 10.0], "Hz", 1);
    slider_row(ui, "Width:", W, &mut v[WIDTH], 0.0..=100.0, &pct, "%", 0);
    slider_row(ui, "Intensity:", W, &mut v[INTENSITY], 0.0..=100.0, &pct, "%", 0);
    slider_row(ui, "Transience:", W, &mut v[TRANSIENCE], 0.0..=100.0, &pct, "%", 0);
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
