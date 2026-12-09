//! Chorus/Flanger, with Audition's simplified controls: Mode (Chorus or Flanger), Speed, Width,
//! Intensity and Transience. Built from the published descriptions of the controls, not measured:
//! Speed is the sweep rate; Width how far the delay sweeps (Chorus: three voices around 20 ms,
//! up to 8 ms either way, spread across the stereo field; Flanger: one copy from 0.5 ms up to
//! 5.5 ms with 50 % feedback); Intensity how much of the copies is mixed in; Transience adds the
//! copies' sharp onsets (their difference from a 5 ms average) for a crisper sound.

use std::f64::consts::TAU;
use std::io;

use super::{Effect, EffectStream, ParamDesc, Run, RunContext};

pub const MODE: usize = 0;
pub const SPEED: usize = 1;
pub const WIDTH: usize = 2;
pub const INTENSITY: usize = 3;
pub const TRANSIENCE: usize = 4;

pub struct ChorusFlanger;

const PARAMS: [ParamDesc; 5] = [
    ParamDesc::choice("mode", "Mode", &["Chorus", "Flanger"], 0),
    ParamDesc::number("speed", "Speed", 0.0, 10.0, 2.0, "Hz"),
    ParamDesc::percent("width", "Width", 0.0, 100.0, 65.0),
    ParamDesc::percent("intensity", "Intensity", 0.0, 100.0, 50.0),
    ParamDesc::percent("transience", "Transience", 0.0, 100.0, 20.0),
];

impl Effect for ChorusFlanger {
    fn id(&self) -> &'static str {
        "chorus_flanger"
    }
    fn name(&self) -> &'static str {
        "Chorus/Flanger"
    }
    fn parameters(&self) -> &'static [ParamDesc] {
        &PARAMS
    }
    fn begin(&self, p: &[f64], ctx: &RunContext) -> io::Result<Option<Box<dyn Run>>> {
        Ok(Some(Box::new(CfRun::new(p, ctx.channels.len(), ctx.sample_rate))))
    }
    fn stream(&self, p: &[f64], channels: usize, rate: u32) -> Result<Option<Box<dyn EffectStream>>, String> {
        if p.len() != PARAMS.len() {
            return Ok(None);
        }
        Ok(Some(Box::new(CfRun::new(p, channels, rate))))
    }
    fn process(&self, _p: &[f64], _f: u64, _i: &[&[f32]], _o: &mut [&mut [f32]]) -> io::Result<()> {
        Err(io::Error::other("Chorus/Flanger runs through Effect::begin"))
    }
}

struct Chan {
    line: Vec<f32>,
    at: usize,
    last: f32,
    avg: f32,
}

struct CfRun {
    chans: Vec<Chan>,
    flanger: bool,
    phase: f64,
    inc: f64,
    /// Base delay and sweep half-width in frames.
    base: f64,
    swing: f64,
    feedback: f32,
    dry: f32,
    wet: f32,
    transience: f32,
    avg_coef: f32,
}

impl CfRun {
    fn new(p: &[f64], channels: usize, rate: u32) -> CfRun {
        let get = |i: usize, d: f64| p.get(i).copied().filter(|v| v.is_finite()).unwrap_or(d);
        let sr = f64::from(rate);
        let flanger = get(MODE, 0.0) >= 0.5;
        let width = get(WIDTH, 65.0).clamp(0.0, 100.0) / 100.0;
        let (base, swing) = if flanger { (0.0005 * sr + 0.0025 * sr * width, 0.0025 * sr * width) } else { (0.020 * sr, 0.008 * sr * width) };
        let intensity = (get(INTENSITY, 50.0).clamp(0.0, 100.0) / 100.0) as f32;
        let frames = (base + swing).ceil() as usize + 8;
        CfRun {
            chans: (0..channels).map(|_| Chan { line: vec![0.0; frames], at: 0, last: 0.0, avg: 0.0 }).collect(),
            flanger,
            phase: 0.0,
            inc: get(SPEED, 2.0).max(0.0) / sr,
            base,
            swing,
            feedback: if flanger { 0.5 } else { 0.0 },
            dry: 1.0 - 0.5 * intensity,
            wet: 0.5 * intensity,
            transience: (get(TRANSIENCE, 20.0).clamp(0.0, 100.0) / 100.0) as f32,
            avg_coef: (1.0 - (-1.0 / (0.005 * sr)).exp()) as f32,
        }
    }

    fn read(line: &[f32], at: usize, d: f64) -> f32 {
        let n = line.len();
        let d = d.clamp(1.0, (n - 2) as f64);
        let whole = d.floor() as usize;
        let frac = (d - whole as f64) as f32;
        let a = line[(at + n - whole) % n];
        let b = line[(at + n - whole - 1) % n];
        a + (b - a) * frac
    }

    fn run_into(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        let frames = input.first().map_or(0, |c| c.len());
        let voices: &[f64] = if self.flanger { &[0.0] } else { &[0.0, 1.0 / 3.0, 2.0 / 3.0] };
        let count = voices.len() as f32;
        for f in 0..frames {
            let phase = self.phase;
            self.phase = (self.phase + self.inc).fract();
            for (c, (ch, (i, o))) in self.chans.iter_mut().zip(input.iter().zip(output.iter_mut())).enumerate() {
                let x = i[f];
                ch.line[ch.at] = x + self.feedback * ch.last;
                let mut copy = 0.0f32;
                for (k, offset) in voices.iter().enumerate() {
                    // Voices sit on alternate sides: the right channel reads them a quarter turn later.
                    let side = if c % 2 == 1 { 0.25 * (k % 2) as f64 } else { 0.0 };
                    let lfo = (TAU * (phase + offset + side)).sin();
                    copy += Self::read(&ch.line, ch.at, self.base + self.swing * lfo);
                }
                copy /= count;
                ch.last = copy;
                ch.at = (ch.at + 1) % ch.line.len();
                ch.avg += self.avg_coef * (copy - ch.avg);
                let sharp = copy + self.transience * (copy - ch.avg);
                o[f] = self.dry * x + self.wet * sharp;
            }
        }
    }
}

impl Run for CfRun {
    fn process(&mut self, _first_frame: u64, input: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()> {
        self.run_into(input, output);
        Ok(())
    }
}

impl EffectStream for CfRun {
    fn process_block(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        self.run_into(input, output);
    }
    fn reset(&mut self) {
        for ch in &mut self.chans {
            ch.line.iter_mut().for_each(|v| *v = 0.0);
            ch.at = 0;
            ch.last = 0.0;
            ch.avg = 0.0;
        }
        self.phase = 0.0;
    }
}
