//! Speech Volume Leveler (B038): evens out loud and quiet talkers in one pass.
//!
//! A stateful effect on the [`Run`] seam. The level is the mean power over all active channels
//! (linked, so the stereo image holds) smoothed by a one-pole filter with a 400 ms time constant
//! and corrected for its start-up, which reads as a ~400 ms sliding window. The wanted gain is
//! `amount * (target - level)` in dB, clamped to the cut and boost limits, and the applied gain
//! chases it with an attack (gain falling) and a release (gain rising) time.
//!
//! Below the gate level the gain stops following the level: a cut is held, a boost eases back to
//! 0 dB at the attack rate, so silence and room noise are never raised. There is no lookahead
//! (the seam is length-preserving), so a sudden loud word is caught after the attack time.
//! The sample position is never read from `first_frame`; the run only counts what it has seen.
//!
//! Audition's controls come after the original seven settings: Target Dynamic Range (levels more
//! than that far below the target are background, held like the gate unless Boost Low Signals is
//! on), a Compressor (a 4:1 ratio on the levelled level above its threshold, in dBFS) and a Noise
//! Gate (levels a further Noise Offset below the dynamic range, read over 20 ms, are faded down 60 dB, opening in
//! 10 ms and closing in 100 ms). The dialog shows Audition's controls; the boost and cut limits,
//! the absolute gate level and the attack and release keep their defaults there.

use std::io;

use super::{Effect, ParamDesc, Run, RunContext};

/// Detector time constant, seconds.
const DETECTOR_TAU: f64 = 0.4;

/// Indexes of Audition's settings.
pub const DYNAMIC_RANGE: usize = 7;
pub const BOOST_LOW: usize = 8;
pub const COMPRESSOR: usize = 9;
pub const COMP_THRESHOLD: usize = 10;
pub const NOISE_GATE: usize = 11;
pub const GATE_OFFSET: usize = 12;
/// The Compressor's ratio, and how far the Noise Gate fades.
const COMP_RATIO: f64 = 4.0;
const GATE_DEPTH_DB: f64 = -60.0;
/// The Noise Gate's own, faster level detector, seconds.
const GATE_TAU: f64 = 0.02;

pub struct SpeechLeveler;

impl Effect for SpeechLeveler {
    fn id(&self) -> &'static str {
        "speech_leveler"
    }
    fn name(&self) -> &'static str {
        "Speech Volume Leveler"
    }
    fn parameters(&self) -> &'static [ParamDesc] {
        const P: &[ParamDesc] = &[
            ParamDesc::db("target_db", "Target Volume Level", -40.0, 0.0, -12.0),
            ParamDesc::percent("amount", "Leveling Amount", 0.0, 100.0, 100.0),
            ParamDesc::db("max_gain_db", "Maximum boost", 0.0, 30.0, 12.0),
            ParamDesc::db("max_cut_db", "Maximum cut", 0.0, 30.0, 12.0),
            ParamDesc::db("gate_db", "Gate level", -80.0, -20.0, -80.0),
            ParamDesc::time("attack_ms", "Attack", 10.0, 2000.0, 300.0, "ms"),
            ParamDesc::time("release_ms", "Release", 50.0, 5000.0, 1000.0, "ms"),
            ParamDesc::db("dynamic_range_db", "Target Dynamic Range", 0.0, 100.0, 45.0),
            ParamDesc::choice("boost_low", "Boost Low Signals", &["off", "on"], 0),
            ParamDesc::choice("compressor", "Compressor", &["off", "on"], 0),
            ParamDesc::db("comp_threshold_db", "Threshold", -20.0, 0.0, -6.0),
            ParamDesc::choice("noise_gate", "Noise Gate", &["off", "on"], 0),
            ParamDesc::db("gate_offset_db", "Noise Offset", 0.0, 25.0, 15.0),
        ];
        P
    }
    fn begin(&self, params: &[f64], ctx: &RunContext) -> io::Result<Option<Box<dyn Run>>> {
        let sr = ctx.sample_rate as f64;
        let coef = |ms: f64| 1.0 - (-1.0 / (ms / 1000.0 * sr)).exp();
        let get = |i: usize, d: f64| params.get(i).copied().filter(|v| v.is_finite()).unwrap_or(d);
        let on = |i: usize| get(i, 0.0) >= 0.5;
        let floor = params[0] - get(DYNAMIC_RANGE, 45.0);
        let gate = if on(BOOST_LOW) { params[4] } else { params[4].max(floor) };
        Ok(Some(Box::new(LevelerRun {
            target: params[0],
            amount: params[1] / 100.0,
            max_boost: params[2],
            max_cut: params[3],
            gate,
            compressor: on(COMPRESSOR).then(|| get(COMP_THRESHOLD, -6.0)),
            noise_gate: on(NOISE_GATE).then(|| floor - get(GATE_OFFSET, 15.0)),
            gate_open: coef(10.0),
            gate_close: coef(100.0),
            gate_db: 0.0,
            gate_decay: (-1.0 / (GATE_TAU * sr)).exp(),
            gate_power: 0.0,
            gate_weight: 0.0,
            attack: coef(params[5]),
            release: coef(params[6]),
            decay: (-1.0 / (DETECTOR_TAU * sr)).exp(),
            power: 0.0,
            weight: 0.0,
            gain_db: 0.0,
        })))
    }
    fn process(&self, _params: &[f64], _first_frame: u64, _input: &[&[f32]], _output: &mut [&mut [f32]]) -> io::Result<()> {
        Err(io::Error::other("the Speech Volume Leveler runs through its Run"))
    }
}

struct LevelerRun {
    target: f64,
    amount: f64,
    max_boost: f64,
    max_cut: f64,
    gate: f64,
    /// Compressor threshold (dBFS), Noise Gate level, when on.
    compressor: Option<f64>,
    noise_gate: Option<f64>,
    gate_open: f64,
    gate_close: f64,
    /// The Noise Gate's current gain, dB (0 open), and its detector.
    gate_db: f64,
    gate_decay: f64,
    gate_power: f64,
    gate_weight: f64,
    attack: f64,
    release: f64,
    decay: f64,
    /// Smoothed mean power, and the weight it has accumulated (1 once warmed up).
    power: f64,
    weight: f64,
    gain_db: f64,
}

impl Run for LevelerRun {
    fn process(&mut self, _first_frame: u64, input: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()> {
        let frames = input.first().map_or(0, |c| c.len());
        let n = input.len().max(1) as f64;
        for k in 0..frames {
            let p = input.iter().map(|c| (c[k] as f64).powi(2)).sum::<f64>() / n;
            self.power = self.decay * self.power + (1.0 - self.decay) * p;
            self.weight = self.decay * self.weight + (1.0 - self.decay);
            let level_db = 10.0 * (self.power / self.weight).max(1e-12).log10();
            if level_db < self.gate {
                if self.gain_db > 0.0 {
                    self.gain_db = (self.gain_db - self.attack * self.gain_db).max(0.0);
                }
            } else {
                let mut want = (self.amount * (self.target - level_db)).clamp(-self.max_cut, self.max_boost);
                if let Some(t) = self.compressor {
                    let over = level_db + want - t;
                    if over > 0.0 {
                        want -= over * (1.0 - 1.0 / COMP_RATIO);
                    }
                }
                let coef = if want < self.gain_db { self.attack } else { self.release };
                self.gain_db += coef * (want - self.gain_db);
            }
            if let Some(g) = self.noise_gate {
                self.gate_power = self.gate_decay * self.gate_power + (1.0 - self.gate_decay) * p;
                self.gate_weight = self.gate_decay * self.gate_weight + (1.0 - self.gate_decay);
                let fast_db = 10.0 * (self.gate_power / self.gate_weight).max(1e-12).log10();
                let (want, coef) = if fast_db < g { (GATE_DEPTH_DB, self.gate_close) } else { (0.0, self.gate_open) };
                self.gate_db += coef * (want - self.gate_db);
            }
            let total = self.gain_db + self.gate_db;
            let g = if total == 0.0 { 1.0 } else { 10f64.powf(total / 20.0) as f32 };
            for (i, o) in input.iter().zip(output.iter_mut()) {
                o[k] = i[k] * g;
            }
        }
        Ok(())
    }
}
