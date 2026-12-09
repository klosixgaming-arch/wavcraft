//! Dynamics (B029): a gate/expander, a compressor and a limiter in one stateful effect, for
//! cleaning up voice.
//!
//! The static curve ([`static_curve`], in dB) has four regions: below `gate_db` the level is
//! expanded by `expand_ratio`; between the gate and `comp_db` it is left alone; above `comp_db`
//! it is compressed by `comp_ratio` through a soft knee `knee_db` wide; and nothing leaves above
//! `limit_db` (a ratio of infinity). `makeup_db` is added before the limiter, so the limiter is the
//! final ceiling whatever the makeup.
//!
//! The detector is a peak follower in the log domain: the level in dB rises and falls through
//! one-pole smoothers (`attack_ms`, `release_ms`), and the gain applied is the curve's output
//! minus its input at that smoothed level. Its state is kept in `f64` and carried across chunks.
//! "Linked" takes the louder channel as the level for every channel; "per channel" gives each
//! channel its own detector.
//!
//! Lookahead: with `lookahead_ms` above zero the audio is delayed by that many frames inside the
//! fixed length of the range while the detector sees the undelayed signal, so the gain is ready
//! when the loud part arrives. The first lookahead frames of the range are therefore silence
//! (the delay line starts empty) and the last lookahead frames of the audio are lost off the end.
//! With a lookahead, a final per-sample ceiling keeps every output sample at or below
//! `limit_db`, whatever the attack time; with none, the limiter is only as fast
//! as the attack.
//!
//! The same processor also serves the Effects Rack, through `Effect::stream`.
//!
//! Audition's sections: the settings after the first eleven switch the Expander (`gate_db` and
//! `expand_ratio`), the Compressor (`comp_db`, `comp_ratio`, the knee, the attack and release and
//! the makeup) and the Limiter (`limit_db`) on and off, as Audition's section boxes do, and add
//! the AutoGate (a gate that closes 96 dB below its threshold, opening at its attack time,
//! closing at its release time after holding open for its hold time) and the Limiter's own
//! release. The limiter reads a second detector with the same attack and that release. All four
//! sections are off by default, as in Audition, which leaves the audio as it is.

use std::io;

use super::{Effect, EffectStream, ParamDesc, Run, RunContext};

const GATE: usize = 0;
const EXPAND: usize = 1;
const COMP: usize = 2;
const RATIO: usize = 3;
const KNEE: usize = 4;
const LIMIT: usize = 5;
const ATTACK: usize = 6;
const RELEASE: usize = 7;
const LOOKAHEAD: usize = 8;
const MAKEUP: usize = 9;
const LINK: usize = 10;
pub const GATE_ON: usize = 11;
pub const AUTOGATE_DB: usize = 12;
pub const GATE_ATTACK: usize = 13;
pub const GATE_RELEASE: usize = 14;
pub const GATE_HOLD: usize = 15;
pub const COMP_ON: usize = 16;
pub const EXPAND_ON: usize = 17;
pub const LIMIT_ON: usize = 18;
pub const LIMIT_RELEASE: usize = 19;

/// How far a closed AutoGate turns the audio down, dB.
const GATE_CLOSED_DB: f64 = -96.0;

/// The level floor, in dB, for silence.
const FLOOR_DB: f64 = -140.0;

pub struct Dynamics;

fn on(p: &[f64], i: usize) -> bool {
    p.get(i).copied().unwrap_or(1.0) >= 0.5
}

/// The curve before the makeup and the limiter.
fn curve_core(p: &[f64], x: f64) -> f64 {
    if on(p, EXPAND_ON) && x < p[GATE] {
        p[GATE] + (x - p[GATE]) * p[EXPAND]
    } else if on(p, COMP_ON) && p[RATIO] > 1.0 {
        let (t, r, w) = (p[COMP], p[RATIO], p[KNEE]);
        let d = x - t;
        if 2.0 * d < -w {
            x
        } else if w > 0.0 && 2.0 * d.abs() <= w {
            let k = d + w / 2.0;
            x + (1.0 / r - 1.0) * k * k / (2.0 * w)
        } else if d <= 0.0 {
            x
        } else {
            t + d / r
        }
    } else {
        x
    }
}

/// The output level in dB for an input level in dB under `params` (in the order of
/// [`Effect::parameters`]), makeup included. The limiter comes last, so the output never
/// exceeds `limit_db` whatever the makeup. A later curve editor draws this.
pub fn static_curve(params: &[f64], in_db: f64) -> f64 {
    let makeup = if on(params, COMP_ON) { params[MAKEUP] } else { 0.0 };
    let out = curve_core(params, in_db) + makeup;
    if on(params, LIMIT_ON) { out.min(params[LIMIT]) } else { out }
}

impl Effect for Dynamics {
    fn id(&self) -> &'static str {
        "dynamics"
    }
    fn name(&self) -> &'static str {
        "Dynamics"
    }
    fn parameters(&self) -> &'static [ParamDesc] {
        const P: &[ParamDesc] = &[
            ParamDesc::db("gate_db", "Expander threshold", -80.0, 0.0, -20.0),
            ParamDesc::number("expand_ratio", "Expander ratio", 1.0, 20.0, 1.0, ""),
            ParamDesc::db("comp_db", "Compressor threshold", -60.0, 0.0, -20.0),
            ParamDesc::number("comp_ratio", "Compressor ratio", 1.0, 20.0, 1.0, ""),
            ParamDesc::db("knee_db", "Knee", 0.0, 12.0, 0.0),
            ParamDesc::db("limit_db", "Limiter threshold", -60.0, 0.0, -1.0),
            ParamDesc::time("attack_ms", "Compressor attack", 0.1, 200.0, 1.0, "ms"),
            ParamDesc::time("release_ms", "Compressor release", 5.0, 2000.0, 50.0, "ms"),
            ParamDesc::time("lookahead_ms", "Lookahead", 0.0, 10.0, 0.0, "ms"),
            ParamDesc::db("makeup_db", "Makeup gain", -12.0, 24.0, 0.0),
            ParamDesc::choice("link", "Channels", &["linked", "per channel"], 0),
            ParamDesc::choice("gate_on", "AutoGate", &["off", "on"], 0),
            ParamDesc::db("autogate_db", "AutoGate threshold", -80.0, 0.0, -20.0),
            ParamDesc::time("gate_attack_ms", "AutoGate attack", 0.1, 200.0, 1.0, "ms"),
            ParamDesc::time("gate_release_ms", "AutoGate release", 1.0, 2000.0, 100.0, "ms"),
            ParamDesc::time("gate_hold_ms", "AutoGate hold", 0.1, 1000.0, 1.0, "ms"),
            ParamDesc::choice("comp_on", "Compressor", &["off", "on"], 0),
            ParamDesc::choice("expand_on", "Expander", &["off", "on"], 0),
            ParamDesc::choice("limit_on", "Limiter", &["off", "on"], 0),
            ParamDesc::time("limit_release_ms", "Limiter release", 5.0, 2000.0, 50.0, "ms"),
        ];
        P
    }
    fn begin(&self, params: &[f64], ctx: &RunContext) -> io::Result<Option<Box<dyn Run>>> {
        Ok(Some(Box::new(DynamicsRun::new(params, ctx.sample_rate, ctx.channels.len()))))
    }
    fn process(&self, _params: &[f64], _first_frame: u64, _input: &[&[f32]], _output: &mut [&mut [f32]]) -> io::Result<()> {
        Err(io::Error::other("Dynamics needs its run"))
    }
    fn stream(&self, params: &[f64], channels: usize, rate: u32) -> Result<Option<Box<dyn EffectStream>>, String> {
        Ok(Some(Box::new(DynamicsRun::new(params, rate, channels))))
    }
}

#[derive(Clone, Copy, Default)]
struct Detector {
    started: bool,
    /// The release-smoothed peak, dB.
    held: f64,
    /// That, smoothed again for the attack, dB.
    level: f64,
}

impl Detector {
    fn follow(&mut self, x_db: f64, attack: f64, release: f64) -> f64 {
        if !self.started {
            self.started = true;
            self.held = x_db;
            self.level = x_db;
        }
        self.held = x_db.max(release * self.held + (1.0 - release) * x_db);
        self.level = attack * self.level + (1.0 - attack) * self.held;
        self.level
    }
}

/// The AutoGate's state for one detector: its gain in dB and the hold left, in frames.
#[derive(Clone, Copy, Default)]
struct Gate {
    gain_db: f64,
    hold_left: usize,
}

struct DynamicsRun {
    p: Vec<f64>,
    attack: f64,
    release: f64,
    limit_release: f64,
    gate_attack: f64,
    gate_release: f64,
    gate_hold: usize,
    linked: bool,
    det: Vec<Detector>,
    /// The limiter's detectors (same attack, the limiter's release).
    lim: Vec<Detector>,
    gates: Vec<Gate>,
    /// Per channel, the last `lookahead` input frames (empty when there is no lookahead).
    ring: Vec<Vec<f32>>,
    pos: usize,
    gains: Vec<f64>,
    heard: Vec<f32>,
}

/// The detector's view of a sample: a NaN or infinite sample counts as full scale, so the
/// detector state always stays finite.
fn level_db(x: f32) -> f64 {
    if !x.is_finite() {
        return 0.0;
    }
    (20.0 * (x.abs() as f64).max(1e-12).log10()).max(FLOOR_DB)
}

impl DynamicsRun {
    /// A run for `channels` channels at `rate` Hz. All memory is made here.
    fn new(p: &[f64], rate: u32, channels: usize) -> DynamicsRun {
        let rate = rate as f64;
        let n = channels;
        let delay = (p[LOOKAHEAD] * rate / 1000.0).round() as usize;
        let linked = p[LINK] == 0.0;
        let get = |i: usize, d: f64| p.get(i).copied().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(d);
        let coef = |ms: f64| (-1.0 / (ms * rate / 1000.0)).exp();
        let dets = if linked { 1 } else { n };
        DynamicsRun {
            p: p.to_vec(),
            attack: coef(p[ATTACK]),
            release: coef(p[RELEASE]),
            limit_release: coef(get(LIMIT_RELEASE, p[RELEASE])),
            gate_attack: 1.0 - coef(get(GATE_ATTACK, 1.0)),
            gate_release: 1.0 - coef(get(GATE_RELEASE, 100.0)),
            gate_hold: (get(GATE_HOLD, 1.0) * rate / 1000.0).round() as usize,
            linked,
            det: vec![Detector::default(); dets],
            lim: vec![Detector::default(); dets],
            gates: vec![Gate::default(); dets],
            ring: vec![vec![0.0; delay]; n],
            pos: 0,
            gains: vec![0.0; n],
            heard: vec![0.0; n],
        }
    }

    /// The gain in dB for a detector level, with the ceiling for `delayed_peak` when there is a
    /// lookahead.
    /// `x_db` is the detectors' input for detector `k`.
    fn gain_db(&mut self, k: usize, x_db: f64, delayed_peak: Option<f32>) -> f64 {
        let level = self.det[k].follow(x_db, self.attack, self.release);
        let makeup = if on(&self.p, COMP_ON) { self.p[MAKEUP] } else { 0.0 };
        let mut g = curve_core(&self.p, level) + makeup - level;
        if on(&self.p, LIMIT_ON) {
            let lim = self.lim[k].follow(x_db, self.attack, self.limit_release);
            g = g.min(self.p[LIMIT] - lim);
            if let Some(d) = delayed_peak.filter(|d| *d > 0.0) {
                g = g.min(self.p[LIMIT] - level_db(d));
            }
        }
        if on(&self.p, GATE_ON) {
            let gate = &mut self.gates[k];
            let open = if level >= self.p[AUTOGATE_DB] {
                gate.hold_left = self.gate_hold;
                true
            } else if gate.hold_left > 0 {
                gate.hold_left -= 1;
                true
            } else {
                false
            };
            let (want, coef) = if open { (0.0, self.gate_attack) } else { (GATE_CLOSED_DB, self.gate_release) };
            gate.gain_db += coef * (want - gate.gain_db);
            g += gate.gain_db;
        }
        g
    }
}

impl Run for DynamicsRun {
    fn process(&mut self, _first_frame: u64, input: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()> {
        let n = input.len();
        if n != self.ring.len() {
            return Err(io::Error::other("the channel count changed during a run"));
        }
        let delay = self.ring.first().map_or(0, Vec::len);
        let frames = input.first().map_or(0, |c| c.len());
        for f in 0..frames {
            // what comes out this frame: the input, or the input from `delay` frames ago
            for (c, ch) in input.iter().enumerate() {
                self.heard[c] = if delay > 0 { self.ring[c][self.pos] } else { ch[f] };
            }
            if self.linked {
                let loudest = input.iter().map(|ch| if ch[f].is_finite() { ch[f].abs() } else { 1.0 }).fold(0.0f32, f32::max);
                let ceiling = (delay > 0).then(|| self.heard.iter().fold(0.0f32, |m, v| m.max(if v.is_finite() { v.abs() } else { 1.0 })));
                let g = self.gain_db(0, level_db(loudest), ceiling);
                self.gains.iter_mut().for_each(|x| *x = g);
            } else {
                for (c, ch) in input.iter().enumerate() {
                    let ceiling = (delay > 0).then(|| if self.heard[c].is_finite() { self.heard[c].abs() } else { 1.0 });
                    self.gains[c] = self.gain_db(c, level_db(ch[f]), ceiling);
                }
            }
            for c in 0..n {
                output[c][f] = (self.heard[c] as f64 * 10f64.powf(self.gains[c] / 20.0)) as f32;
                if delay > 0 {
                    self.ring[c][self.pos] = input[c][f];
                }
            }
            if delay > 0 {
                self.pos = (self.pos + 1) % delay;
            }
        }
        Ok(())
    }
}

impl EffectStream for DynamicsRun {
    fn process_block(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        // Check the channel count first: `Run::process` would build an error (an allocation) for it.
        if input.len() != self.ring.len() || output.len() != input.len() {
            for (i, o) in input.iter().zip(output.iter_mut()) {
                o.copy_from_slice(i);
            }
            return;
        }
        if Run::process(self, 0, input, output).is_err() {
            for (i, o) in input.iter().zip(output.iter_mut()) {
                o.copy_from_slice(i);
            }
        }
    }

    fn reset(&mut self) {
        self.det.iter_mut().for_each(|d| *d = Detector::default());
        self.lim.iter_mut().for_each(|d| *d = Detector::default());
        self.gates.iter_mut().for_each(|g| *g = Gate::default());
        self.ring.iter_mut().for_each(|r| r.fill(0.0));
        self.pos = 0;
        self.gains.fill(0.0);
        self.heard.fill(0.0);
    }
}
