//! Guitar Suite, as Audition's: a Compressor, a Filter, a Distortion and an Amplifier box, each
//! with its own Bypass, in that order, and a Mix of the result with the dry sound.
//!
//! Measured on Audition 2025 (2026-12-09), each stage alone on the probe signal:
//! - The Amplifier boxes are linear and time-invariant (an impulse comes back the same on both
//!   channels and at any level; no harmonics): speaker-cabinet colourings 15 to 20 ms long. Each
//!   is rebuilt here from its measured magnitude response: a gain, a high-pass, a low-pass and
//!   ten peaking filters fitted by least squares ([`AMP_FITS`]; within 0.1 to 2 dB RMS).
//! - The Distortions are memoryless, odd-symmetric curves: Garage Fuzz is a `tanh` (4.5 times
//!   gain at 50 %, levelling at 0.316), Smooth Overdrive `sign(x)(1 - e^(-g|x|/c)) c` (5.8 times
//!   at 50 %, levelling at 0.19; its third harmonic grows with the level, not its square), and
//!   Straight Fuzz a hard clip (8.2 times at 50 %, at 0.207). The gain grows as a power of the
//!   Amount (to 40 to 45 dB at 100 %); Straight Fuzz's ceiling falls to 0.108 at 100 %.
//! - The Compressor and the Filter were not measured: the Compressor is a 2 to 8:1 compressor
//!   whose threshold falls with the Amount, made up to the same level; Retro is a 2-pole and Rez a
//!   steeper 4-pole resonant low-, high- or band-pass, and the Talkbox filters are three vowel
//!   formants (A, E, I, O, U) moved by the Frequency (1000 Hz leaves them in place) and sharpened
//!   by the Resonance.

use std::io;

use soundcraft_dsp::biquad::{Biquad, FilterType};

use super::{Effect, EffectStream, ParamDesc, Run, RunContext};

pub const COMP_AMOUNT: usize = 0;
pub const COMP_BYPASS: usize = 1;
pub const FILTER: usize = 2;
pub const FILTER_TYPE: usize = 3;
pub const FILTER_FREQ: usize = 4;
pub const FILTER_RES: usize = 5;
pub const FILTER_BYPASS: usize = 6;
pub const DIST_TYPE: usize = 7;
pub const DIST_AMOUNT: usize = 8;
pub const DIST_BYPASS: usize = 9;
pub const BOX: usize = 10;
pub const BOX_BYPASS: usize = 11;
pub const MIX: usize = 12;

pub const FILTERS: [&str; 7] = ["Retro", "Rez", "Talkbox A", "Talkbox E", "Talkbox I", "Talkbox O", "Talkbox U"];
pub const FILTER_TYPES: [&str; 3] = ["Lowpass", "Highpass", "Bandpass"];
pub const DISTORTIONS: [&str; 3] = ["Garage Fuzz", "Smooth Overdrive", "Straight Fuzz"];
pub const BOXES: [&str; 15] = [
    "Classic British Stack",
    "Classic American Combo",
    "Clean American Jazz",
    "Classic Warm",
    "Bass Cabinet",
    "Dual Chorus",
    "1960's American",
    "1970's Hard Rock",
    "Deep 4x12",
    "Non-Amp: Clock Radio",
    "Non-Amp: Metal Bowl",
    "Non-Amp: Tin Can",
    "Special Fx: Glassy High End",
    "Special Fx: Sharp Transients",
    "Special Fx: Resonant Tone Sweeps",
];

/// The number of peaking filters in each Amplifier fit.
const AMP_PEAKS: usize = 10;

/// Each Amplifier box, fitted to its response measured from Audition 2025 (an impulse through the
/// box alone, smoothed to a sixth of an octave, 40 Hz to 18 kHz at 48 kHz): gain dB, high-pass
/// Hz and Q, low-pass Hz and Q, then Hz, Q and gain dB of each peaking filter.
const AMP_FITS: [[f64; 35]; 15] = [
    [
        -2.69, 50.066, 0.843, 3182.208, 2.648, 637.066, 1.143, -19.303, 138.777, 1.409, 7.352, 281.081, 1.676, 3.962, 687.66, 0.945, 23.349, 97.499,
        0.876, 10.351, 4708.906, 1.879, 14.515, 2353.113, 7.363, 6.837, 16978.214, 1.05, 9.602, 7867.976, 8.236, -3.339, 16585.126, 6.006, -21.07,
    ],
    [
        0.478, 97.126, 2.24, 10506.393, 4.0, 1213.464, 1.566, -5.879, 100.058, 0.218, -14.062, 233.182, 1.16, 14.016, 4151.933, 4.827, 9.994,
        902.565, 7.405, 1.375, 13762.866, 1.397, 20.734, 1583.869, 5.367, -10.114, 3282.033, 2.497, 12.668, 6250.785, 3.353, 14.783, 11965.843,
        0.956, -30.0,
    ],
    [
        -21.112, 20.136, 0.696, 4619.539, 2.322, 443.822, 0.588, 8.357, 187.871, 3.115, -1.192, 135.994, 0.396, 19.346, 1034.316, 0.755, 30.0,
        1150.304, 1.409, -26.787, 778.284, 4.381, -12.594, 1940.746, 12.0, 12.546, 500.299, 3.058, -7.132, 9149.98, 0.244, 30.0, 14815.745, 2.694,
        13.734,
    ],
    [
        2.628, 135.573, 1.975, 1605.491, 1.936, 270.091, 0.591, 6.987, 92.803, 1.145, 7.142, 5807.281, 12.0, -1.848, 1371.408, 2.612, 19.388, 3200.5,
        3.887, 10.621, 1304.329, 1.304, -29.693, 9162.294, 8.345, -8.796, 4876.859, 0.59, 30.0, 7714.485, 8.859, -8.021, 16993.487, 0.29, -10.159,
    ],
    [
        6.252, 72.98, 1.265, 5907.793, 1.707, 189.344, 5.292, 3.454, 5386.82, 3.476, -6.495, 7701.898, 3.26, -14.537, 388.367, 1.053, -10.166,
        2119.007, 12.0, -3.073, 1231.691, 1.915, -8.462, 702.027, 2.218, -4.405, 16614.415, 3.095, 8.701, 2479.973, 1.0, 4.089, 8808.785, 3.454,
        -9.546,
    ],
    [
        16.286, 65.57, 0.786, 6191.419, 3.474, 195.807, 3.162, -5.552, 680.517, 1.357, 14.065, 3483.584, 1.835, 24.394, 1444.456, 3.569, 16.04,
        347.513, 2.572, -12.266, 53.129, 0.461, -12.019, 2795.232, 0.256, -30.0, 2905.13, 12.0, 11.656, 2158.085, 3.245, 19.629, 7442.096, 3.159,
        -23.76,
    ],
    [
        8.728, 297.683, 0.3, 1021.876, 1.565, 1369.442, 5.571, -8.128, 177.352, 0.2, 10.943, 13581.159, 0.491, -16.504, 5918.788, 1.005, 24.117,
        258.834, 0.729, -16.103, 3388.081, 3.543, 12.632, 2900.097, 1.602, 17.222, 4563.265, 7.858, 8.014, 7201.239, 4.755, -21.439, 9494.127, 1.805,
        -29.998,
    ],
    [
        -18.584, 49.471, 1.474, 2429.407, 0.626, 142.798, 0.308, 30.0, 91.844, 1.87, -5.065, 894.186, 5.704, -5.388, 2201.21, 0.756, 15.127, 266.566,
        2.162, -5.511, 5729.08, 1.367, -15.163, 8427.453, 0.662, 24.271, 4856.548, 0.596, 29.066, 16917.467, 0.2, -13.595, 11941.368, 1.554, 29.372,
    ],
    [
        -35.594, 46.085, 2.048, 3826.879, 4.0, 132.437, 0.858, 23.967, 200.868, 0.563, 25.018, 8105.934, 0.353, 30.0, 4737.635, 4.233, -15.214,
        2257.397, 2.056, 11.559, 849.628, 0.489, 30.0, 12831.173, 12.0, 3.084, 5858.673, 1.159, 21.922, 7377.081, 3.922, -13.324, 8115.758, 10.588,
        -20.325,
    ],
    [
        -1.266, 47.502, 0.3, 3803.748, 0.732, 72.129, 0.259, -13.676, 1868.592, 2.347, -1.279, 783.337, 1.54, -1.388, 411.51, 0.547, 3.321, 1704.948,
        0.2, -5.806, 4185.88, 1.796, 5.021, 3257.664, 0.2, 18.256, 4230.918, 0.959, -6.181, 8312.652, 9.677, 0.25, 7781.954, 0.535, -7.389,
    ],
    [
        5.16, 78.986, 1.421, 5264.531, 4.0, 1472.629, 4.436, 17.074, 2705.214, 7.494, 8.606, 497.332, 2.952, -5.23, 259.521, 1.456, 23.029, 728.755,
        4.026, 21.274, 883.982, 5.085, -9.767, 6635.476, 0.335, -30.0, 3616.388, 5.938, 6.059, 7959.39, 1.088, 23.76, 11176.733, 0.711, 22.185,
    ],
    [
        37.913, 338.398, 3.0, 16548.139, 1.779, 247.033, 0.2, -28.497, 563.278, 0.516, -30.0, 13288.076, 0.405, -30.0, 3574.772, 10.495, 20.71,
        3256.047, 12.0, -10.976, 3952.545, 12.0, 16.964, 6511.7, 6.284, 10.626, 9449.577, 0.372, -21.873, 2634.829, 12.0, 18.396, 5036.969, 5.822,
        16.048,
    ],
    [
        5.948, 86.628, 2.145, 7126.784, 0.561, 262.591, 11.597, 5.728, 138.321, 6.947, -8.125, 567.629, 5.788, -25.2, 564.43, 2.368, 30.0, 809.156,
        12.0, 3.504, 494.506, 0.222, -9.629, 3327.223, 1.464, -6.88, 5222.884, 8.92, -3.691, 8608.394, 0.239, 15.649, 7184.397, 1.14, -12.408,
    ],
    [
        -6.856, 59.709, 2.325, 9860.111, 1.622, 1484.053, 12.0, -2.044, 108.857, 4.75, -18.525, 380.199, 0.903, 9.325, 187.718, 6.687, 6.304, 631.57,
        12.0, 2.735, 1198.877, 0.68, 14.162, 2819.086, 3.655, 6.654, 4658.228, 1.27, 7.807, 110.124, 0.853, 12.697, 15520.117, 0.433, 12.724,
    ],
    [
        12.854, 37.24, 1.169, 7933.012, 0.3, 101.946, 4.483, 0.842, 174.712, 0.847, 1.308, 929.255, 4.385, 0.433, 504.03, 0.65, 5.733, 1391.016,
        0.659, 5.282, 2906.198, 0.548, 12.863, 4198.045, 0.777, 17.263, 5567.278, 0.42, -29.84, 4800.823, 2.154, 18.911, 10809.102, 0.284, -9.967,
    ],
];

pub struct GuitarSuite;

const PARAMS: [ParamDesc; 13] = [
    ParamDesc::percent("comp_amount", "Compressor Amount", 0.0, 100.0, 50.0),
    ParamDesc::choice("comp_bypass", "Compressor Bypass", &["off", "on"], 1),
    ParamDesc::choice("filter", "Filter", &FILTERS, 0),
    ParamDesc::choice("filter_type", "Type", &FILTER_TYPES, 0),
    ParamDesc::frequency("filter_hz", "Frequency", 20.0, 20000.0, 1000.0),
    ParamDesc::percent("filter_res", "Resonance", 0.0, 100.0, 20.0),
    ParamDesc::choice("filter_bypass", "Filter Bypass", &["off", "on"], 1),
    ParamDesc::choice("dist_type", "Distortion Type", &DISTORTIONS, 0),
    ParamDesc::percent("dist_amount", "Distortion Amount", 0.0, 100.0, 0.0),
    ParamDesc::choice("dist_bypass", "Distortion Bypass", &["off", "on"], 1),
    ParamDesc::choice("box", "Box", &BOXES, 0),
    ParamDesc::choice("box_bypass", "Amplifier Bypass", &["off", "on"], 1),
    ParamDesc::percent("mix", "Mix", 0.0, 100.0, 100.0),
];

impl Effect for GuitarSuite {
    fn id(&self) -> &'static str {
        "guitar_suite"
    }
    fn name(&self) -> &'static str {
        "Guitar Suite"
    }
    fn parameters(&self) -> &'static [ParamDesc] {
        &PARAMS
    }
    fn begin(&self, p: &[f64], ctx: &RunContext) -> io::Result<Option<Box<dyn Run>>> {
        Ok(Some(Box::new(SuiteRun::new(p, ctx.channels.len(), ctx.sample_rate))))
    }
    fn stream(&self, p: &[f64], channels: usize, rate: u32) -> Result<Option<Box<dyn EffectStream>>, String> {
        if p.len() != PARAMS.len() {
            return Ok(None);
        }
        Ok(Some(Box::new(SuiteRun::new(p, channels, rate))))
    }
    fn process(&self, _p: &[f64], _f: u64, _i: &[&[f32]], _o: &mut [&mut [f32]]) -> io::Result<()> {
        Err(io::Error::other("Guitar Suite runs through Effect::begin"))
    }
}

/// The distortion curve `kind` (0 Garage Fuzz, 1 Smooth Overdrive, 2 Straight Fuzz) at `amount`
/// percent: (small-signal gain, ceiling).
pub fn distortion_curve(kind: usize, amount: f64) -> (f64, f64) {
    let a = amount.clamp(0.0, 100.0) / 50.0;
    let (g50_db, p, c50, c100): (f64, f64, f64, f64) = match kind {
        1 => (15.28, 1.40, 0.193, 0.199),
        2 => (18.25, 1.29, 0.207, 0.108),
        _ => (13.05, 1.32, 0.316, 0.316),
    };
    let gain = 10f64.powf(g50_db * a.powf(p) / 20.0);
    let ceiling = if a <= 1.0 { c50 + (1.0 - a) * (c50 - c100).max(0.0) } else { c50 + (a - 1.0) * (c100 - c50) };
    (gain, ceiling.max(0.01))
}

fn distort(kind: usize, x: f64, gain: f64, ceiling: f64) -> f64 {
    match kind {
        1 => x.signum() * (1.0 - (-gain * x.abs() / ceiling).exp()) * ceiling,
        2 => (gain * x).clamp(-ceiling, ceiling),
        _ => ceiling * (gain * x / ceiling).tanh(),
    }
}

/// The vowel formants (Hz) of the Talkbox filters.
const VOWELS: [[f32; 3]; 5] =
    [[800.0, 1150.0, 2900.0], [400.0, 1600.0, 2700.0], [300.0, 2300.0, 3000.0], [450.0, 800.0, 2830.0], [325.0, 700.0, 2530.0]];

struct Chan {
    filter: Vec<Biquad>,
    amp: Vec<Biquad>,
    env: f64,
}

struct SuiteRun {
    chans: Vec<Chan>,
    comp: Option<(f64, f64, f64)>,
    attack: f64,
    release: f64,
    filter_gain: f32,
    dist: Option<(usize, f64, f64)>,
    amp_gain: f32,
    mix: f32,
}

impl SuiteRun {
    fn new(p: &[f64], channels: usize, rate: u32) -> SuiteRun {
        let get = |i: usize, d: f64| p.get(i).copied().filter(|v| v.is_finite()).unwrap_or(d);
        let on = |i: usize| get(i, 1.0) < 0.5;
        let sr = rate as f32;
        let top = sr * 0.45;
        let comp = on(COMP_BYPASS).then(|| {
            let a = get(COMP_AMOUNT, 50.0).clamp(0.0, 100.0) / 100.0;
            let threshold = -6.0 - 30.0 * a;
            let ratio = 2.0 + 6.0 * a;
            let makeup = -threshold * (1.0 - 1.0 / ratio) * 0.5;
            (threshold, ratio, makeup)
        });
        let mut filter_gain = 1.0;
        let filter: Vec<Biquad> = if on(FILTER_BYPASS) {
            let kind = get(FILTER, 0.0).round().clamp(0.0, 6.0) as usize;
            let ty = get(FILTER_TYPE, 0.0).round().clamp(0.0, 2.0) as usize;
            let hz = get(FILTER_FREQ, 1000.0).clamp(20.0, 20000.0) as f32;
            let res = (get(FILTER_RES, 20.0).clamp(0.0, 100.0) / 100.0) as f32;
            match kind {
                0 | 1 => {
                    let q = if kind == 0 { 0.7 + 6.0 * res } else { 0.7 + 14.0 * res };
                    let ft = [FilterType::LowPass, FilterType::HighPass, FilterType::BandPass][ty];
                    let sections = if kind == 0 { 1 } else { 2 };
                    (0..sections).map(|_| Biquad::design(ft, hz.min(top), q, 0.0, sr)).collect()
                }
                _ => {
                    let scale = hz / 1000.0;
                    let q = 4.0 + 16.0 * res;
                    filter_gain = 0.6;
                    VOWELS[kind - 2]
                        .iter()
                        .enumerate()
                        .map(|(k, f)| Biquad::design(FilterType::Peak, (f * scale).clamp(40.0, top), q, [18.0, 14.0, 10.0][k], sr))
                        .collect()
                }
            }
        } else {
            Vec::new()
        };
        let dist = on(DIST_BYPASS).then(|| {
            let kind = get(DIST_TYPE, 0.0).round().clamp(0.0, 2.0) as usize;
            let (g, c) = distortion_curve(kind, get(DIST_AMOUNT, 0.0));
            (kind, g, c)
        });
        let (amp, amp_gain) = if on(BOX_BYPASS) {
            let fit = &AMP_FITS[get(BOX, 0.0).round().clamp(0.0, 14.0) as usize];
            let mut v = vec![
                Biquad::design(FilterType::HighPass, (fit[1] as f32).min(top), fit[2] as f32, 0.0, sr),
                Biquad::design(FilterType::LowPass, (fit[3] as f32).min(top), fit[4] as f32, 0.0, sr),
            ];
            for k in 0..AMP_PEAKS {
                let (f, q, g) = (fit[5 + 3 * k] as f32, fit[6 + 3 * k] as f32, fit[7 + 3 * k] as f32);
                if f < top {
                    v.push(Biquad::design(FilterType::Peak, f, q, g, sr));
                }
            }
            (v, 10f32.powf(fit[0] as f32 / 20.0))
        } else {
            (Vec::new(), 1.0)
        };
        SuiteRun {
            chans: (0..channels).map(|_| Chan { filter: filter.clone(), amp: amp.clone(), env: 0.0 }).collect(),
            comp,
            attack: (-1.0 / (0.005 * f64::from(rate))).exp(),
            release: (-1.0 / (0.120 * f64::from(rate))).exp(),
            filter_gain,
            dist,
            amp_gain,
            mix: (get(MIX, 100.0).clamp(0.0, 100.0) / 100.0) as f32,
        }
    }

    fn run_into(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        for (ch, (i, o)) in self.chans.iter_mut().zip(input.iter().zip(output.iter_mut())) {
            for (x, y) in i.iter().zip(o.iter_mut()) {
                let mut v = f64::from(*x);
                if let Some((threshold, ratio, makeup)) = self.comp {
                    let level = v.abs();
                    let coef = if level > ch.env { self.attack } else { self.release };
                    ch.env = coef * ch.env + (1.0 - coef) * level;
                    let db = 20.0 * ch.env.max(1e-9).log10();
                    let over = (db - threshold).max(0.0);
                    v *= 10f64.powf((makeup - over * (1.0 - 1.0 / ratio)) / 20.0);
                }
                let mut s = v as f32;
                if !ch.filter.is_empty() {
                    for b in &mut ch.filter {
                        s = b.process_sample(s);
                    }
                    s *= self.filter_gain;
                }
                if let Some((kind, g, c)) = self.dist {
                    s = distort(kind, f64::from(s), g, c) as f32;
                }
                if !ch.amp.is_empty() {
                    for b in &mut ch.amp {
                        s = b.process_sample(s);
                    }
                    s *= self.amp_gain;
                }
                *y = (1.0 - self.mix) * *x + self.mix * s;
            }
        }
    }
}

impl Run for SuiteRun {
    fn process(&mut self, _first_frame: u64, input: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()> {
        self.run_into(input, output);
        Ok(())
    }
}

impl EffectStream for SuiteRun {
    fn process_block(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        self.run_into(input, output);
    }
    fn reset(&mut self) {
        for ch in &mut self.chans {
            ch.filter.iter_mut().for_each(Biquad::reset);
            ch.amp.iter_mut().for_each(Biquad::reset);
            ch.env = 0.0;
        }
    }
}
