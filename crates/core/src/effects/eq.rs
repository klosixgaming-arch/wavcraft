//! Filters and EQ (f27): Parametric EQ, High-Pass and Low-Pass quick filters, Notch, and DC Offset
//! removal. The biquad designs are `soundcraft-dsp`'s (RBJ cookbook). Each effect starts a
//! [`Run`] that keeps every channel's filter memory from one 64 K-frame chunk to the next, so
//! chunk joins are seamless; the filters start at rest at the first frame of the range.

use std::f64::consts::PI;
use std::io;

use soundcraft_dsp::biquad::{Biquad, Coeffs, FilterType};

use super::{Effect, EffectStream, ParamDesc, Run, RunContext};

/// Butterworth Q values of the two sections of a 24 dB/oct (fourth order) filter.
const BUTTERWORTH_4: [f32; 2] = [0.541_196_1, 1.306_563];
/// Butterworth Q of one 12 dB/oct (second order) section.
const BUTTERWORTH_2: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// The Q of a standard 12 dB/oct shelf.
const SHELF_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// The Q of a gentler 6 dB/oct-style shelf.
const GENTLE_SHELF_Q: f32 = 0.5;

/// HP / LP filter slopes offered by the Parametric Equalizer (6..48 dB/Oct).
pub const PEQ_PASS_SLOPES: &[&str] = &["6 dB/Oct", "12 dB/Oct", "18 dB/Oct", "24 dB/Oct", "30 dB/Oct", "36 dB/Oct", "48 dB/Oct"];

/// Parameter indices of [`ParametricEq`], shared with the custom EQ UI.
pub mod peq {
    pub const LOW_FREQ: usize = 0;
    pub const LOW_GAIN: usize = 1;
    pub const B1_FREQ: usize = 2;
    pub const B1_GAIN: usize = 3;
    pub const B1_Q: usize = 4;
    pub const B2_FREQ: usize = 5;
    pub const B2_GAIN: usize = 6;
    pub const B2_Q: usize = 7;
    pub const HIGH_FREQ: usize = 8;
    pub const HIGH_GAIN: usize = 9;
    pub const B3_FREQ: usize = 10;
    pub const B3_GAIN: usize = 11;
    pub const B3_Q: usize = 12;
    pub const B4_FREQ: usize = 13;
    pub const B4_GAIN: usize = 14;
    pub const B4_Q: usize = 15;
    pub const B5_FREQ: usize = 16;
    pub const B5_GAIN: usize = 17;
    pub const B5_Q: usize = 18;
    pub const HP_ON: usize = 19;
    pub const HP_FREQ: usize = 20;
    pub const HP_SLOPE: usize = 21;
    pub const LP_ON: usize = 22;
    pub const LP_FREQ: usize = 23;
    pub const LP_SLOPE: usize = 24;
    pub const MASTER_GAIN: usize = 25;
    pub const BAND_MASK: usize = 26;
    pub const SHELF_FLAGS: usize = 27;
    pub const CONSTANT_WIDTH: usize = 28;
    pub const ULTRA_QUIET: usize = 29;
    pub const RANGE_96: usize = 30;
    pub const POWER: usize = 31;
    pub const COUNT: usize = 32;

    pub const BIT_LOW: u32 = 1 << 0;
    pub const BIT_B1: u32 = 1 << 1;
    pub const BIT_B2: u32 = 1 << 2;
    pub const BIT_B3: u32 = 1 << 3;
    pub const BIT_B4: u32 = 1 << 4;
    pub const BIT_B5: u32 = 1 << 5;
    pub const BIT_HIGH: u32 = 1 << 6;
    pub const ALL_BANDS: u32 = 0x7F;

    pub const SHELF_LOW_GENTLE: u32 = 1 << 0;
    pub const SHELF_HIGH_GENTLE: u32 = 1 << 1;
}

/// One filter chain per channel; every channel gets the same design.
struct Chains {
    chains: Vec<Vec<Biquad>>,
}

impl Chains {
    fn new(channels: usize, design: impl Fn() -> Vec<Biquad>) -> Chains {
        Chains { chains: (0..channels).map(|_| design()).collect() }
    }

    /// Copies `input` to `output` and runs every channel's sections over it. No allocation.
    fn run_into(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        for ((i, o), chain) in input.iter().zip(output.iter_mut()).zip(self.chains.iter_mut()) {
            o.copy_from_slice(i);
            for section in chain.iter_mut() {
                section.process_block(o);
            }
        }
    }
}

impl Run for Chains {
    fn process(&mut self, _first_frame: u64, input: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()> {
        self.run_into(input, output);
        Ok(())
    }
}

impl EffectStream for Chains {
    fn process_block(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        self.run_into(input, output);
    }

    fn reset(&mut self) {
        for chain in self.chains.iter_mut() {
            for section in chain.iter_mut() {
                section.reset();
            }
        }
    }
}

/// Double-precision transposed direct form II biquad for Ultra-Quiet mode.
#[derive(Clone, Copy)]
struct Biquad64 {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad64 {
    fn from_coeffs(c: Coeffs) -> Self {
        Self { b0: f64::from(c.b0), b1: f64::from(c.b1), b2: f64::from(c.b2), a1: f64::from(c.a1), a2: f64::from(c.a2), z1: 0.0, z2: 0.0 }
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    fn process_block(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            let x = f64::from(*s);
            let y = self.b0 * x + self.z1;
            self.z1 = self.b1 * x - self.a1 * y + self.z2;
            self.z2 = self.b2 * x - self.a2 * y;
            if y.is_finite() {
                *s = y as f32;
            } else {
                self.reset();
                *s = 0.0;
            }
        }
    }
}

/// Parametric EQ processor supporting bypass, master output gain, standard f32 biquads and
/// double-precision Ultra-Quiet processing.
struct ParametricRun {
    bypass: bool,
    gain: f32,
    chains_f32: Vec<Vec<Biquad>>,
    chains_f64: Vec<Vec<Biquad64>>,
}

impl ParametricRun {
    fn new(params: &[f64], channels: usize, sr: f32) -> Self {
        let power = param_or(params, peq::POWER, 1.0) >= 0.5;
        if !power {
            return Self { bypass: true, gain: 1.0, chains_f32: Vec::new(), chains_f64: Vec::new() };
        }
        let master_db = param_or(params, peq::MASTER_GAIN, 0.0);
        let gain = if master_db.abs() < 1e-6 { 1.0 } else { 10f64.powf(master_db / 20.0) as f32 };
        let ultra_quiet = param_or(params, peq::ULTRA_QUIET, 0.0) >= 0.5;
        let sections = parametric_coeffs(params, sr);
        if ultra_quiet {
            let chains_f64 = (0..channels).map(|_| sections.iter().copied().map(Biquad64::from_coeffs).collect()).collect();
            Self { bypass: false, gain, chains_f32: Vec::new(), chains_f64 }
        } else {
            let chains_f32 = (0..channels).map(|_| sections.iter().copied().map(Biquad::new).collect()).collect();
            Self { bypass: false, gain, chains_f32, chains_f64: Vec::new() }
        }
    }

    fn run_into(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        if self.bypass {
            for (i, o) in input.iter().zip(output.iter_mut()) {
                o.copy_from_slice(i);
            }
            return;
        }
        if !self.chains_f64.is_empty() {
            for ((i, o), chain) in input.iter().zip(output.iter_mut()).zip(self.chains_f64.iter_mut()) {
                o.copy_from_slice(i);
                for section in chain.iter_mut() {
                    section.process_block(o);
                }
            }
        } else {
            for ((i, o), chain) in input.iter().zip(output.iter_mut()).zip(self.chains_f32.iter_mut()) {
                o.copy_from_slice(i);
                for section in chain.iter_mut() {
                    section.process_block(o);
                }
            }
        }
        if (self.gain - 1.0).abs() > 1e-6 {
            let g = self.gain;
            for o in output.iter_mut() {
                for s in o.iter_mut() {
                    *s *= g;
                }
            }
        }
    }
}

impl Run for ParametricRun {
    fn process(&mut self, _first_frame: u64, input: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()> {
        self.run_into(input, output);
        Ok(())
    }
}

impl EffectStream for ParametricRun {
    fn process_block(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        self.run_into(input, output);
    }

    fn reset(&mut self) {
        for chain in self.chains_f32.iter_mut() {
            for section in chain.iter_mut() {
                section.reset();
            }
        }
        for chain in self.chains_f64.iter_mut() {
            for section in chain.iter_mut() {
                section.reset();
            }
        }
    }
}

fn rate(ctx: &RunContext) -> f32 {
    ctx.sample_rate as f32
}

fn param_or(params: &[f64], idx: usize, fallback: f64) -> f64 {
    params.get(idx).copied().filter(|v| v.is_finite()).unwrap_or(fallback)
}

/// Filter order for a [`PEQ_PASS_SLOPES`] choice index (6..48 dB/Oct).
fn pass_order(slope_idx: usize) -> usize {
    match slope_idx {
        0 => 1, // 6 dB/Oct
        1 => 2, // 12 dB/Oct
        2 => 3, // 18 dB/Oct
        3 => 4, // 24 dB/Oct
        4 => 5, // 30 dB/Oct
        5 => 6, // 36 dB/Oct
        _ => 8, // 48 dB/Oct
    }
}

/// Design cascaded Butterworth high-pass or low-pass sections of order 1..=8.
fn design_pass_sections(high: bool, cutoff: f32, slope_idx: usize, sr: f32, out: &mut Vec<Coeffs>) {
    let order = pass_order(slope_idx);
    let (k1, k2) = if high { (FilterType::HighPass1, FilterType::HighPass) } else { (FilterType::LowPass1, FilterType::LowPass) };
    if order % 2 == 1 {
        out.push(Coeffs::design(k1, cutoff, BUTTERWORTH_2, 0.0, sr));
    }
    let pairs = order / 2;
    for k in 0..pairs {
        let theta = PI * (2 * k + 1) as f64 / (2 * order) as f64;
        let q = (1.0 / (2.0 * theta.sin())) as f32;
        out.push(Coeffs::design(k2, cutoff, q, 0.0, sr));
    }
}

/// All active biquad sections of [`ParametricEq`] in signal order. Bands at 0 dB or disabled in
/// `band_mask` are omitted so flat settings stay bit-exact with [`Biquad::design`].
pub fn parametric_coeffs(params: &[f64], sr: f32) -> Vec<Coeffs> {
    if param_or(params, peq::POWER, 1.0) < 0.5 {
        return Vec::new();
    }
    let mask = param_or(params, peq::BAND_MASK, f64::from(peq::ALL_BANDS)).round() as u32;
    let shelf = param_or(params, peq::SHELF_FLAGS, 0.0).round() as u32;
    let mut out = Vec::with_capacity(15);
    if param_or(params, peq::HP_ON, 0.0) >= 0.5 {
        let f = param_or(params, peq::HP_FREQ, 40.0) as f32;
        let s = param_or(params, peq::HP_SLOPE, 3.0).round().clamp(0.0, 6.0) as usize;
        design_pass_sections(true, f, s, sr, &mut out);
    }
    let low_g = param_or(params, peq::LOW_GAIN, 0.0);
    if (mask & peq::BIT_LOW) != 0 && low_g != 0.0 {
        let q = if (shelf & peq::SHELF_LOW_GENTLE) != 0 { GENTLE_SHELF_Q } else { SHELF_Q };
        out.push(Coeffs::design(FilterType::LowShelf, param_or(params, peq::LOW_FREQ, 40.0) as f32, q, low_g as f32, sr));
    }
    let bells = [
        (peq::BIT_B1, peq::B1_FREQ, peq::B1_GAIN, peq::B1_Q, 50.0, 2.0),
        (peq::BIT_B2, peq::B2_FREQ, peq::B2_GAIN, peq::B2_Q, 200.0, 2.0),
        (peq::BIT_B3, peq::B3_FREQ, peq::B3_GAIN, peq::B3_Q, 800.0, 2.0),
        (peq::BIT_B4, peq::B4_FREQ, peq::B4_GAIN, peq::B4_Q, 3200.0, 2.0),
        (peq::BIT_B5, peq::B5_FREQ, peq::B5_GAIN, peq::B5_Q, 12800.0, 2.0),
    ];
    for (bit, fi, gi, qi, df, dq) in bells {
        let g = param_or(params, gi, 0.0);
        if (mask & bit) != 0 && g != 0.0 {
            let f = param_or(params, fi, df) as f32;
            let q = param_or(params, qi, dq) as f32;
            out.push(Coeffs::design(FilterType::Peak, f, q, g as f32, sr));
        }
    }
    let high_g = param_or(params, peq::HIGH_GAIN, 0.0);
    if (mask & peq::BIT_HIGH) != 0 && high_g != 0.0 {
        let q = if (shelf & peq::SHELF_HIGH_GENTLE) != 0 { GENTLE_SHELF_Q } else { SHELF_Q };
        out.push(Coeffs::design(FilterType::HighShelf, param_or(params, peq::HIGH_FREQ, 18000.0) as f32, q, high_g as f32, sr));
    }
    if param_or(params, peq::LP_ON, 0.0) >= 0.5 {
        let f = param_or(params, peq::LP_FREQ, 18000.0) as f32;
        let s = param_or(params, peq::LP_SLOPE, 3.0).round().clamp(0.0, 6.0) as usize;
        design_pass_sections(false, f, s, sr, &mut out);
    }
    out
}

/// Combined magnitude response in dB at `freq_hz` for `params` (including master output gain;
/// returns 0 dB when master power is off).
pub fn parametric_eq_response_db(params: &[f64], freq_hz: f64, sample_rate: f64) -> f64 {
    if param_or(params, peq::POWER, 1.0) < 0.5 {
        return 0.0;
    }
    let sr = sample_rate.max(8000.0) as f32;
    let coeffs = parametric_coeffs(params, sr);
    let mut db = param_or(params, peq::MASTER_GAIN, 0.0);
    for c in coeffs {
        db += f64::from(c.magnitude_db(freq_hz as f32, sr));
    }
    db
}

/// Built-in Parametric Equalizer presets `(name, 32-value param array)`.
pub fn parametric_eq_factory_presets() -> Vec<(&'static str, Vec<f64>)> {
    let base = || ParametricEq.parameters().iter().map(|d| d.default).collect::<Vec<f64>>();
    let mut vocal = base();
    vocal[peq::HP_ON] = 1.0;
    vocal[peq::HP_FREQ] = 80.0;
    vocal[peq::B2_FREQ] = 250.0;
    vocal[peq::B2_GAIN] = -2.5;
    vocal[peq::B2_Q] = 1.6;
    vocal[peq::B4_FREQ] = 3500.0;
    vocal[peq::B4_GAIN] = 3.5;
    vocal[peq::B4_Q] = 1.4;
    vocal[peq::HIGH_FREQ] = 10000.0;
    vocal[peq::HIGH_GAIN] = 2.0;

    let mut loudness = base();
    loudness[peq::LOW_FREQ] = 100.0;
    loudness[peq::LOW_GAIN] = 4.5;
    loudness[peq::B3_FREQ] = 1000.0;
    loudness[peq::B3_GAIN] = -2.0;
    loudness[peq::B3_Q] = 0.8;
    loudness[peq::HIGH_FREQ] = 8000.0;
    loudness[peq::HIGH_GAIN] = 4.0;

    let mut radio = base();
    radio[peq::HP_ON] = 1.0;
    radio[peq::HP_FREQ] = 350.0;
    radio[peq::HP_SLOPE] = 3.0;
    radio[peq::LP_ON] = 1.0;
    radio[peq::LP_FREQ] = 3200.0;
    radio[peq::LP_SLOPE] = 3.0;
    radio[peq::B3_FREQ] = 1400.0;
    radio[peq::B3_GAIN] = 5.0;
    radio[peq::B3_Q] = 1.5;

    let mut rap = base();
    rap[peq::HP_ON] = 1.0;
    rap[peq::HP_FREQ] = 90.0;
    rap[peq::B2_FREQ] = 300.0;
    rap[peq::B2_GAIN] = -3.0;
    rap[peq::B2_Q] = 2.0;
    rap[peq::B4_FREQ] = 4500.0;
    rap[peq::B4_GAIN] = 4.0;
    rap[peq::B4_Q] = 1.6;
    rap[peq::HIGH_FREQ] = 12000.0;
    rap[peq::HIGH_GAIN] = 3.0;

    let mut acoustic = base();
    acoustic[peq::HP_ON] = 1.0;
    acoustic[peq::HP_FREQ] = 75.0;
    acoustic[peq::B2_FREQ] = 220.0;
    acoustic[peq::B2_GAIN] = -2.5;
    acoustic[peq::B2_Q] = 1.8;
    acoustic[peq::B4_FREQ] = 4200.0;
    acoustic[peq::B4_GAIN] = 2.5;
    acoustic[peq::B4_Q] = 1.2;
    acoustic[peq::HIGH_FREQ] = 10000.0;
    acoustic[peq::HIGH_GAIN] = 3.5;

    let mut rumble = base();
    rumble[peq::HP_ON] = 1.0;
    rumble[peq::HP_FREQ] = 80.0;
    rumble[peq::HP_SLOPE] = 3.0;

    vec![
        ("(Default)", base()),
        ("Vocal Enhancer", vocal),
        ("Loudness Maximizer", loudness),
        ("Old Time Radio", radio),
        ("Rap Vocals", rap),
        ("Acoustic Guitar", acoustic),
        ("High-Pass 80 Hz", rumble),
    ]
}

/// Parametric Equalizer: high-pass (6..48 dB/Oct), low shelf, five peaking bells, high shelf,
/// low-pass (6..48 dB/Oct), master gain (-80..+40 dB), band enables, Ultra-Quiet mode, and bypass.
pub struct ParametricEq;

impl Effect for ParametricEq {
    fn id(&self) -> &'static str {
        "parametric_eq"
    }
    fn name(&self) -> &'static str {
        "Parametric EQ"
    }
    fn parameters(&self) -> &'static [ParamDesc] {
        const P: &[ParamDesc] = &[
            ParamDesc::frequency("low_freq", "Low shelf frequency", 20.0, 20000.0, 40.0),
            ParamDesc::db("low_gain_db", "Low shelf gain", -48.0, 48.0, 0.0),
            ParamDesc::frequency("mid1_freq", "Band 1 frequency", 20.0, 20000.0, 50.0),
            ParamDesc::db("mid1_gain_db", "Band 1 gain", -48.0, 48.0, 0.0),
            ParamDesc::number("mid1_q", "Band 1 Q", 0.1, 100.0, 2.0, ""),
            ParamDesc::frequency("mid2_freq", "Band 2 frequency", 20.0, 20000.0, 200.0),
            ParamDesc::db("mid2_gain_db", "Band 2 gain", -48.0, 48.0, 0.0),
            ParamDesc::number("mid2_q", "Band 2 Q", 0.1, 100.0, 2.0, ""),
            ParamDesc::frequency("high_freq", "High shelf frequency", 20.0, 20000.0, 18000.0),
            ParamDesc::db("high_gain_db", "High shelf gain", -48.0, 48.0, 0.0),
            ParamDesc::frequency("mid3_freq", "Band 3 frequency", 20.0, 20000.0, 800.0),
            ParamDesc::db("mid3_gain_db", "Band 3 gain", -48.0, 48.0, 0.0),
            ParamDesc::number("mid3_q", "Band 3 Q", 0.1, 100.0, 2.0, ""),
            ParamDesc::frequency("mid4_freq", "Band 4 frequency", 20.0, 20000.0, 3200.0),
            ParamDesc::db("mid4_gain_db", "Band 4 gain", -48.0, 48.0, 0.0),
            ParamDesc::number("mid4_q", "Band 4 Q", 0.1, 100.0, 2.0, ""),
            ParamDesc::frequency("mid5_freq", "Band 5 frequency", 20.0, 20000.0, 12800.0),
            ParamDesc::db("mid5_gain_db", "Band 5 gain", -48.0, 48.0, 0.0),
            ParamDesc::number("mid5_q", "Band 5 Q", 0.1, 100.0, 2.0, ""),
            ParamDesc::number("hp_on", "High-pass enabled", 0.0, 1.0, 0.0, ""),
            ParamDesc::frequency("hp_freq", "High-pass frequency", 20.0, 20000.0, 40.0),
            ParamDesc::choice("hp_slope", "High-pass slope", PEQ_PASS_SLOPES, 3),
            ParamDesc::number("lp_on", "Low-pass enabled", 0.0, 1.0, 0.0, ""),
            ParamDesc::frequency("lp_freq", "Low-pass frequency", 20.0, 20000.0, 18000.0),
            ParamDesc::choice("lp_slope", "Low-pass slope", PEQ_PASS_SLOPES, 3),
            ParamDesc::db("master_gain_db", "Master gain", -80.0, 40.0, 0.0),
            ParamDesc::number("band_mask", "Enabled bands", 0.0, 127.0, 127.0, ""),
            ParamDesc::number("shelf_flags", "Shelf slope flags", 0.0, 3.0, 0.0, ""),
            ParamDesc::number("constant_width", "Constant Width mode", 0.0, 1.0, 0.0, ""),
            ParamDesc::number("ultra_quiet", "Ultra-Quiet mode", 0.0, 1.0, 0.0, ""),
            ParamDesc::number("range_96", "96 dB graph range", 0.0, 1.0, 0.0, ""),
            ParamDesc::number("power", "Master power", 0.0, 1.0, 1.0, ""),
        ];
        P
    }
    fn begin(&self, params: &[f64], ctx: &RunContext) -> io::Result<Option<Box<dyn Run>>> {
        Ok(Some(Box::new(ParametricRun::new(params, ctx.channels.len(), rate(ctx)))))
    }
    fn stream(&self, params: &[f64], channels: usize, rate: u32) -> Result<Option<Box<dyn EffectStream>>, String> {
        if params.len() != peq::COUNT && params.len() != 10 {
            return Ok(None);
        }
        Ok(Some(Box::new(ParametricRun::new(params, channels, rate as f32))))
    }
    fn process(&self, _params: &[f64], _first_frame: u64, _input: &[&[f32]], _output: &mut [&mut [f32]]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Parametric Equalizer needs the sample rate: run it through effects::apply"))
    }
}

const SLOPES: &[&str] = &["12", "24"];

fn cut_chain(kind: FilterType, cutoff: f64, slope: f64, sr: f32) -> Vec<Biquad> {
    let qs: &[f32] = if slope >= 1.0 { &BUTTERWORTH_4 } else { &[BUTTERWORTH_2] };
    qs.iter().map(|&q| Biquad::design(kind, cutoff as f32, q, 0.0, sr)).collect()
}

fn cut_chains(kind: FilterType, params: &[f64], channels: usize, sr: f32) -> Chains {
    let (cutoff, slope) = (params[0], params[1]);
    Chains::new(channels, move || cut_chain(kind, cutoff, slope, sr))
}

/// High-pass quick filter: cuts below the cutoff at 12 or 24 dB per octave.
pub struct HighPass;

impl Effect for HighPass {
    fn id(&self) -> &'static str {
        "high_pass"
    }
    fn name(&self) -> &'static str {
        "High-Pass Filter"
    }
    fn parameters(&self) -> &'static [ParamDesc] {
        const P: &[ParamDesc] =
            &[ParamDesc::frequency("cutoff", "Cutoff", 20.0, 20000.0, 80.0), ParamDesc::choice("slope", "Slope (dB/oct)", SLOPES, 0)];
        P
    }
    fn begin(&self, params: &[f64], ctx: &RunContext) -> io::Result<Option<Box<dyn Run>>> {
        Ok(Some(Box::new(cut_chains(FilterType::HighPass, params, ctx.channels.len(), rate(ctx)))))
    }
    fn stream(&self, params: &[f64], channels: usize, rate: u32) -> Result<Option<Box<dyn EffectStream>>, String> {
        if params.len() != 2 {
            return Ok(None);
        }
        Ok(Some(Box::new(cut_chains(FilterType::HighPass, params, channels, rate as f32))))
    }
    fn process(&self, _params: &[f64], _first_frame: u64, _input: &[&[f32]], _output: &mut [&mut [f32]]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "High-Pass Filter needs the sample rate: run it through effects::apply"))
    }
}

/// Low-pass quick filter: cuts above the cutoff at 12 or 24 dB per octave.
pub struct LowPass;

impl Effect for LowPass {
    fn id(&self) -> &'static str {
        "low_pass"
    }
    fn name(&self) -> &'static str {
        "Low-Pass Filter"
    }
    fn parameters(&self) -> &'static [ParamDesc] {
        const P: &[ParamDesc] =
            &[ParamDesc::frequency("cutoff", "Cutoff", 20.0, 20000.0, 12000.0), ParamDesc::choice("slope", "Slope (dB/oct)", SLOPES, 0)];
        P
    }
    fn begin(&self, params: &[f64], ctx: &RunContext) -> io::Result<Option<Box<dyn Run>>> {
        Ok(Some(Box::new(cut_chains(FilterType::LowPass, params, ctx.channels.len(), rate(ctx)))))
    }
    fn stream(&self, params: &[f64], channels: usize, rate: u32) -> Result<Option<Box<dyn EffectStream>>, String> {
        if params.len() != 2 {
            return Ok(None);
        }
        Ok(Some(Box::new(cut_chains(FilterType::LowPass, params, channels, rate as f32))))
    }
    fn process(&self, _params: &[f64], _first_frame: u64, _input: &[&[f32]], _output: &mut [&mut [f32]]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Low-Pass Filter needs the sample rate: run it through effects::apply"))
    }
}

/// Notch Filter settings: six notches of three values each (frequency, gain, on), then the
/// shared ones.
pub mod notch {
    /// Values per notch, and the notch count.
    pub const STRIDE: usize = 3;
    pub const COUNT: usize = 6;
    /// Notch Width (0 Narrow, 1 Very Narrow, 2 Super Narrow).
    pub const WIDTH: usize = 18;
    pub const ULTRA_QUIET: usize = 19;
    /// "Fix Gain to": when on, every notch takes this one gain.
    pub const FIX_GAIN: usize = 20;
    pub const FIX_GAIN_DB: usize = 21;
    /// The Q behind each Notch Width.
    pub const WIDTH_Q: [f32; 3] = [8.0, 20.0, 50.0];
}

/// The peaking sections of the Notch Filter's enabled notches (a gain of 0 dB adds none).
pub fn notch_coeffs(params: &[f64], sr: f32) -> Vec<Coeffs> {
    let width = param_or(params, notch::WIDTH, 0.0).round().clamp(0.0, 2.0) as usize;
    let q = notch::WIDTH_Q[width];
    let fixed = (param_or(params, notch::FIX_GAIN, 0.0) >= 0.5).then(|| param_or(params, notch::FIX_GAIN_DB, 0.0));
    let nyquist = sr * 0.49;
    (0..notch::COUNT)
        .filter_map(|n| {
            let at = n * notch::STRIDE;
            let on = param_or(params, at + 2, 0.0) >= 0.5;
            let f = param_or(params, at, 1000.0) as f32;
            let g = fixed.unwrap_or_else(|| param_or(params, at + 1, 0.0));
            (on && g != 0.0 && f < nyquist).then(|| Coeffs::design(FilterType::Peak, f, q, g as f32, sr))
        })
        .collect()
}

/// The Notch Filter's magnitude response in dB at `freq_hz`.
pub fn notch_response_db(params: &[f64], freq_hz: f64, sample_rate: f64) -> f64 {
    let sr = sample_rate.max(8000.0) as f32;
    notch_coeffs(params, sr).iter().map(|c| f64::from(c.magnitude_db(freq_hz as f32, sr))).sum()
}

fn notch_run(params: &[f64], channels: usize, sr: f32) -> ParametricRun {
    let sections = notch_coeffs(params, sr);
    if param_or(params, notch::ULTRA_QUIET, 0.0) >= 0.5 {
        let chains_f64 = (0..channels).map(|_| sections.iter().copied().map(Biquad64::from_coeffs).collect()).collect();
        ParametricRun { bypass: false, gain: 1.0, chains_f32: Vec::new(), chains_f64 }
    } else {
        let chains_f32 = (0..channels).map(|_| sections.iter().copied().map(Biquad::new).collect()).collect();
        ParametricRun { bypass: false, gain: 1.0, chains_f32, chains_f64: Vec::new() }
    }
}

/// Notch Filter, as Audition's: up to six narrow peaking cuts (or boosts, with a positive gain),
/// a shared Notch Width, Ultra Quiet (double-precision filters) and "Fix Gain to", which gives
/// every notch the same gain.
pub struct Notch;

macro_rules! notch_band {
    ($f:literal, $g:literal, $on:literal, $hz:expr, $db:expr) => {
        [
            ParamDesc::frequency($f, "Frequency", 20.0, 20000.0, $hz),
            ParamDesc::db($g, "Gain", -96.0, 48.0, $db),
            ParamDesc::choice($on, "Enabled", &["off", "on"], 1),
        ]
    };
}

const NOTCH_PARAMS: [ParamDesc; 22] = {
    let b = [
        notch_band!("freq1", "gain1", "on1", 60.0, -25.0),
        notch_band!("freq2", "gain2", "on2", 180.0, -18.0),
        notch_band!("freq3", "gain3", "on3", 300.0, -12.0),
        notch_band!("freq4", "gain4", "on4", 420.0, -8.0),
        notch_band!("freq5", "gain5", "on5", 540.0, -3.0),
        notch_band!("freq6", "gain6", "on6", 660.0, -2.0),
    ];
    [
        b[0][0],
        b[0][1],
        b[0][2],
        b[1][0],
        b[1][1],
        b[1][2],
        b[2][0],
        b[2][1],
        b[2][2],
        b[3][0],
        b[3][1],
        b[3][2],
        b[4][0],
        b[4][1],
        b[4][2],
        b[5][0],
        b[5][1],
        b[5][2],
        ParamDesc::choice("width", "Notch Width", &["Narrow", "Very Narrow", "Super Narrow"], 0),
        ParamDesc::choice("ultra_quiet", "Ultra Quiet", &["off", "on"], 0),
        ParamDesc::choice("fix_gain", "Fix Gain to", &["off", "on"], 0),
        ParamDesc::db("fix_gain_db", "Fixed gain", -96.0, 48.0, 30.0),
    ]
};

impl Effect for Notch {
    fn id(&self) -> &'static str {
        "notch"
    }
    fn name(&self) -> &'static str {
        "Notch Filter"
    }
    fn parameters(&self) -> &'static [ParamDesc] {
        &NOTCH_PARAMS
    }
    fn begin(&self, params: &[f64], ctx: &RunContext) -> io::Result<Option<Box<dyn Run>>> {
        Ok(Some(Box::new(notch_run(params, ctx.channels.len(), rate(ctx)))))
    }
    fn stream(&self, params: &[f64], channels: usize, rate: u32) -> Result<Option<Box<dyn EffectStream>>, String> {
        if params.len() != NOTCH_PARAMS.len() {
            return Ok(None);
        }
        Ok(Some(Box::new(notch_run(params, channels, rate as f32))))
    }
    fn process(&self, _params: &[f64], _first_frame: u64, _input: &[&[f32]], _output: &mut [&mut [f32]]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Notch Filter needs the sample rate: run it through effects::apply"))
    }
}

/// DC Offset removal: subtracts each channel's mean over the processed range.
pub struct DcOffset;

struct Subtract(Vec<f32>);

impl Run for Subtract {
    fn process(&mut self, _first_frame: u64, input: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()> {
        for ((i, o), m) in input.iter().zip(output.iter_mut()).zip(&self.0) {
            for (a, b) in i.iter().zip(o.iter_mut()) {
                *b = *a - m;
            }
        }
        Ok(())
    }
}

impl Effect for DcOffset {
    fn id(&self) -> &'static str {
        "dc_offset"
    }
    fn name(&self) -> &'static str {
        "Remove DC Offset"
    }
    fn begin(&self, _params: &[f64], ctx: &RunContext) -> io::Result<Option<Box<dyn Run>>> {
        // One streaming pass to measure the means (64 K frames at a time, never the whole file).
        let mut buf = vec![0.0f32; crate::store::BLOCK_FRAMES];
        let mut means = Vec::with_capacity(ctx.channels.len());
        for &c in &ctx.channels {
            let (mut sum, mut at) = (0.0f64, ctx.range.start);
            while at < ctx.range.end {
                let m = (ctx.range.end - at).min(buf.len() as u64) as usize;
                let got = ctx.doc.read(c, at, &mut buf[..m])?;
                if got != m {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "document shorter than its length"));
                }
                sum += buf[..m].iter().filter(|v| v.is_finite()).map(|&v| f64::from(v)).sum::<f64>();
                at += m as u64;
            }
            means.push((sum / ctx.range.end.saturating_sub(ctx.range.start).max(1) as f64) as f32);
        }
        Ok(Some(Box::new(Subtract(means))))
    }
    fn process(&self, _params: &[f64], _first_frame: u64, _input: &[&[f32]], _output: &mut [&mut [f32]]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Remove DC Offset measures the range first: run it through effects::apply"))
    }
}
