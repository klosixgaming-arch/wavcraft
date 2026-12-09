//! The effect seam (f01): an [`Effect`] is a named, parameterised sample processor. [`apply`]
//! runs one over a range of a [`DocState`] through the streamed
//! [`replace_range`](crate::doc::edit::replace_range) path (64 K-frame chunks, so a file is never
//! held in RAM), labelled with the effect's name for the undo step. The registry ([`all`],
//! [`find`]) feeds the action table (`effect.<id>`, see [`crate::actions::all_actions`]) and the
//! app's Effects menu.
//!
//! To add an effect: write a type implementing [`Effect`] in its own file, and add it to
//! [`REGISTRY`]. Nothing else changes.

use std::io;
use std::ops::Range;
use std::sync::atomic::AtomicBool;

use crate::doc::DocState;
use crate::doc::edit::{self, ChannelMask, Crossfades, Edit, EditError};

mod amplify;
pub mod analog_delay;
#[cfg(test)]
mod card129_tests;
mod channel_mixer;
pub mod chorus_flanger;
mod compare;
mod deesser;
mod dehummer;
pub mod delay;
mod dereverb;
mod dsp_run;
pub mod dynamics;
pub mod dynamics_graph;
pub mod echo;
mod eq;
pub mod factory_presets;
pub mod fade;
mod fft_filter;
mod gain;
mod graphic_eq;
pub mod guitar_suite;
pub mod modulation;
mod noise_reduction;
mod normalize;
pub mod oneshot;
mod phase_correction;
pub mod pitch_presets;
mod pitch_saturate;
mod plate;
pub mod preview;
mod reverb;
mod reverse;
pub mod speech_leveler;
mod time_shift;
pub use channel_mixer::ChannelMixer;
pub use compare::{AbCompare, Side};
pub use oneshot::{EffectParams, FadeCurve, FadeDir, MAX_GAIN_DB, amplify, amplify_guarded, fade, fade_label, headroom_db, normalize, peak, reverse};
// E2 (issue #28). The amplify module's own MAX_GAIN_DB (+40 dB, f64) is aliased because
// oneshot::MAX_GAIN_DB (+96 dB, f32) already owns that name here.
pub use amplify::{Amplify, DEFAULT_GAIN_DB, MAX_GAIN_DB as AMPLIFY_MAX_GAIN_DB, MIN_GAIN_DB, amplify_gains, db_to_linear};
pub use deesser::DeEsser;
pub use dehummer::DeHummer;
pub use delay::Delay;
pub use dereverb::DeReverb;
pub use eq::{
    DcOffset, HighPass, LowPass, Notch, PEQ_PASS_SLOPES, ParametricEq, notch, notch_coeffs, notch_response_db, parametric_coeffs,
    parametric_eq_factory_presets, parametric_eq_response_db, peq,
};
pub use fade::{FadeIn, FadeOut};
pub use fft_filter::FftFilter;
pub use gain::Gain;
pub use graphic_eq::{CENTRES_10, CENTRES_20, CENTRES_30, GraphicEq, MASTER as GEQ_MASTER, RANGE as GEQ_RANGE};
pub use noise_reduction::{NoiseReduction, threshold_curve_db};
pub use normalize::{Normalize, normalize_gains, target_peak};
pub use phase_correction::{PhaseCorrection, measure_lag};
pub use pitch_saturate::{PitchShift, Saturator};
pub use plate::Plate;
pub use reverb::Reverb;
pub use reverse::{mirror_range, reverse_frames};
pub use speech_leveler::SpeechLeveler;
pub use time_shift::TimeShift;

/// Block size hint given to wrapped plugins (chunks are 64 K frames; plugins loop internally).
pub(crate) const CHUNK_HINT: usize = 4096;

/// What a setting means, so a dialog can pick the right control and units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    /// A level in decibels.
    Db,
    /// A share, 0 to 100 (`min`/`max` may narrow it).
    Percent,
    /// A duration in `unit` (`ms` or `s`).
    Time,
    /// A frequency in Hz (a dialog may draw it on a log scale).
    Frequency,
    /// One of [`ParamDesc::choices`]; the value is the index.
    Choice,
    /// A plain number in `unit` (`Hz`, or none); a dialog draws a logarithmic slider for `Hz`
    /// (f21).
    Number,
}

/// One adjustable setting, described for a dialog.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamDesc {
    /// Stable key (`gain_db`), also the `key` in `EFFECT <name> key=value`.
    pub id: &'static str,
    /// Text for the dialog.
    pub label: &'static str,
    pub kind: ParamKind,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// `dB`, `%`, `ms`, `s`, `Hz`, or empty.
    pub unit: &'static str,
    /// The names of a [`ParamKind::Choice`]'s options (empty for the others).
    pub choices: &'static [&'static str],
}

impl ParamDesc {
    pub const fn db(id: &'static str, label: &'static str, min: f64, max: f64, default: f64) -> ParamDesc {
        ParamDesc { id, label, kind: ParamKind::Db, min, max, default, unit: "dB", choices: &[] }
    }
    pub const fn percent(id: &'static str, label: &'static str, min: f64, max: f64, default: f64) -> ParamDesc {
        ParamDesc { id, label, kind: ParamKind::Percent, min, max, default, unit: "%", choices: &[] }
    }
    pub const fn time(id: &'static str, label: &'static str, min: f64, max: f64, default: f64, unit: &'static str) -> ParamDesc {
        ParamDesc { id, label, kind: ParamKind::Time, min, max, default, unit, choices: &[] }
    }
    pub const fn frequency(id: &'static str, label: &'static str, min: f64, max: f64, default: f64) -> ParamDesc {
        ParamDesc { id, label, kind: ParamKind::Frequency, min, max, default, unit: "Hz", choices: &[] }
    }
    pub const fn number(id: &'static str, label: &'static str, min: f64, max: f64, default: f64, unit: &'static str) -> ParamDesc {
        ParamDesc { id, label, kind: ParamKind::Number, min, max, default, unit, choices: &[] }
    }
    pub const fn choice(id: &'static str, label: &'static str, choices: &'static [&'static str], default: usize) -> ParamDesc {
        ParamDesc { id, label, kind: ParamKind::Choice, min: 0.0, max: (choices.len() - 1) as f64, default: default as f64, unit: "", choices }
    }
}

/// The settings for one run, in the order of [`Effect::parameters`].
pub struct Params;

impl Params {
    /// Default settings for `effect`.
    pub fn defaults(effect: &dyn Effect) -> Vec<f64> {
        effect.parameters().iter().map(|p| p.default).collect()
    }
}

fn range_text(p: &ParamDesc) -> String {
    match p.kind {
        ParamKind::Choice => format!("one of {}", p.choices.join(", ")),
        _ => format!("{} to {}{}", p.min, p.max, if p.unit.is_empty() { String::new() } else { format!(" {}", p.unit) }),
    }
}

/// Whether `params` suit `effect`: one finite value per parameter, each inside its range (a
/// choice a whole index).
pub fn validate(effect: &dyn Effect, params: &[f64]) -> Result<(), String> {
    validate_list(effect.name(), effect.parameters(), params)
}

/// [`validate`] for any named list of settings (generators use it too).
pub fn validate_list(name: &str, descs: &[ParamDesc], params: &[f64]) -> Result<(), String> {
    if params.len() != descs.len() {
        return Err(format!("{name} takes {} setting(s), got {}", descs.len(), params.len()));
    }
    for (p, v) in descs.iter().zip(params) {
        let whole = p.kind != ParamKind::Choice || v.fract() == 0.0;
        if !v.is_finite() || *v < p.min || *v > p.max || !whole {
            return Err(format!("{name}: {} = {v} is not {}", p.id, range_text(p)));
        }
    }
    Ok(())
}

/// Settings from text such as `gain_db=-6` (space-separated `key=value`), over the defaults:
/// a key left out keeps its default. A value may carry its unit (`-6dB`, `25%`, `100ms`); a
/// choice is a name (any case) or an index.
pub fn parse_params(effect: &dyn Effect, args: &str) -> Result<Vec<f64>, String> {
    parse_list(effect.name(), effect.parameters(), args)
}

/// [`parse_params`] for any named list of settings (generators use it too).
pub fn parse_list(name: &str, descs: &[ParamDesc], args: &str) -> Result<Vec<f64>, String> {
    let mut out: Vec<f64> = descs.iter().map(|p| p.default).collect();
    for word in args.split_whitespace() {
        let Some((key, text)) = word.split_once('=') else { return Err(format!("{word:?}: write key=value")) };
        let Some(i) = descs.iter().position(|p| p.id.eq_ignore_ascii_case(key)) else {
            let known: Vec<_> = descs.iter().map(|p| p.id).collect();
            return Err(format!("{name} has no setting {key:?} (it has: {})", if known.is_empty() { "none".to_string() } else { known.join(", ") }));
        };
        let p = &descs[i];
        let by_name = p.choices.iter().position(|c| c.eq_ignore_ascii_case(text));
        out[i] = if let (ParamKind::Choice, Some(n)) = (p.kind, by_name) {
            n as f64
        } else {
            let number = text.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
            number.parse::<f64>().map_err(|_| format!("{}: {text:?} is not a number", p.id))?
        };
    }
    validate_list(name, descs, &out)?;
    Ok(out)
}

/// One line describing the settings, for the control channel: `gain_db=0 [dB, -60 to 24]`.
pub fn describe(effect: &dyn Effect) -> String {
    describe_list(effect.parameters())
}

/// [`describe`] for any list of settings.
pub fn describe_list(descs: &[ParamDesc]) -> String {
    descs.iter().map(|p| format!("{}={} ({})", p.id, p.default, range_text(p))).collect::<Vec<_>>().join(" ")
}

/// A process over audio.
pub trait Effect: Sync {
    /// Stable lowercase key; the control channel calls the effect `effect.<id>`.
    fn id(&self) -> &'static str;
    /// The menu text and the undo step's name (`Invert`).
    fn name(&self) -> &'static str;
    /// The settings a dialog shows. Empty for an effect with none.
    fn parameters(&self) -> &'static [ParamDesc] {
        &[]
    }
    /// Start a run over `ctx`. An effect that needs memory between chunks (a filter), the sample
    /// rate or a measurement of the range (a mean) returns its [`Run`] here; then [`apply`]
    /// calls the run instead of [`Effect::process`]. The default is no run.
    fn begin(&self, _params: &[f64], _ctx: &RunContext) -> io::Result<Option<Box<dyn Run>>> {
        Ok(None)
    }
    /// Process one chunk on its own (the stateless path, used when [`Effect::begin`] gives no run).
    /// `first_frame` is the chunk's first frame within the document; `input`
    /// and `output` hold one slice per active channel, all the same length. The output has the
    /// same length as the input (the effect seam is length-preserving).
    fn process(&self, params: &[f64], first_frame: u64, input: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()>;
    /// A stateful block processor for live use and the rack (f31), or `Ok(None)` (the default) for
    /// an effect that needs no memory between blocks. `Err` says why this effect cannot stream
    /// with these settings, and the rack refuses it. Must allocate everything it needs here, not
    /// in `process_block`.
    fn stream(&self, _params: &[f64], _channels: usize, _rate: u32) -> Result<Option<Box<dyn EffectStream>>, String> {
        Ok(None)
    }
}

/// An effect running block by block over a live or streamed signal (f31): it keeps whatever
/// state it needs per channel (filter memory, delay lines), so successive blocks join up. Built
/// by [`open_stream`] with all its memory allocated, so [`EffectStream::process_block`] can run
/// on an audio thread.
pub trait EffectStream: Send {
    /// Process one block: `input` and `output` hold one slice per channel, all the same length.
    fn process_block(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]);
    /// Clear the state a play leaves behind (delay lines, filter memory, envelopes, counters), as
    /// a freshly made stream has it. Allocation-free, so it is safe on the audio thread.
    fn reset(&mut self);
}

/// The stream of an effect that keeps no state between blocks: each block goes through
/// [`Effect::process`]. Only an effect that can stream and has no [`Effect::stream`] of its own
/// reaches it (see [`can_stream`]): Invert, Gain and Channel Mixer. Its `process` must succeed for
/// every block, or the copy below would pass audio through silently.
struct Stateless {
    effect: &'static dyn Effect,
    params: Vec<f64>,
    frame: u64,
}

impl EffectStream for Stateless {
    fn process_block(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        if self.effect.process(&self.params, self.frame, input, output).is_err() {
            for (i, o) in input.iter().zip(output.iter_mut()) {
                o.copy_from_slice(i);
            }
        }
        self.frame += input.first().map_or(0, |c| c.len() as u64);
    }

    fn reset(&mut self) {
        self.frame = 0;
    }
}

/// Open `effect` for streaming over `channels` channels at `rate` Hz with these settings
/// (checked first). An effect with its own state supplies it through [`Effect::stream`]; the
/// stateless ones run block by block through [`Effect::process`]. An effect that cannot stream
/// (see [`NO_STREAM`]) gives an error, since block by block it could not match [`apply`].
pub fn open_stream(effect: &'static dyn Effect, params: &[f64], channels: usize, rate: u32) -> Result<Box<dyn EffectStream>, String> {
    validate(effect, params)?;
    if !can_stream(effect) {
        return Err(format!("{} cannot run in the Effects Rack", effect.name()));
    }
    Ok(match effect.stream(params, channels, rate)? {
        Some(stream) => stream,
        None => Box::new(Stateless { effect, params: params.to_vec(), frame: 0 }),
    })
}

/// Effects that cannot run block by block in the Effects Rack: each needs a measurement of the
/// whole range, the sample rate or a [`Run`] from [`Effect::begin`], so a block-by-block stream
/// cannot give the offline result.
pub const NO_STREAM: &[&str] = &[
    "dc_offset",
    "normalize",
    "fade_in",
    "fade_out",
    "noise_reduction",
    "graphic_eq",
    "speech_leveler",
    "reverb",
    "delay",
    "plate",
    "pitch_shift",
    "saturator",
    "fft_filter",
    "time_shift",
    "dehummer",
    "dereverb",
    "phase_correction",
];

/// Whether `effect` can run in the Effects Rack: it is not in [`NO_STREAM`].
pub fn can_stream(effect: &dyn Effect) -> bool {
    !NO_STREAM.contains(&effect.id())
}

/// What a stateful effect is told when a run starts (see [`Effect::begin`]).
pub struct RunContext<'a> {
    /// The document being processed (its state before the edit).
    pub doc: &'a DocState,
    /// The frames to process.
    pub range: Range<u64>,
    /// The document channels being processed, in the order the chunks present them.
    pub channels: Vec<usize>,
    pub sample_rate: u32,
}

/// One run of a stateful effect: it sees the chunks of a range in order, so a filter can carry
/// its memory from one 64 K-frame chunk into the next (no click at the join).
pub trait Run {
    /// Same contract as [`Effect::process`]; `first_frame` is within the document.
    fn process(&mut self, first_frame: u64, input: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()>;
}

/// Polarity inversion: every sample times -1. The reference effect.
pub struct Invert;

impl Effect for Invert {
    fn id(&self) -> &'static str {
        "invert"
    }
    fn name(&self) -> &'static str {
        "Invert"
    }
    fn process(&self, _params: &[f64], _first_frame: u64, input: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()> {
        for (i, o) in input.iter().zip(output.iter_mut()) {
            for (a, b) in i.iter().zip(o.iter_mut()) {
                *b = -*a;
            }
        }
        Ok(())
    }
}

/// Every effect, in Effects-menu order.
pub static REGISTRY: &[&dyn Effect] = &[
    &Invert,
    &Gain,
    &ParametricEq,
    &HighPass,
    &LowPass,
    &Notch,
    &DcOffset,
    &dynamics::Dynamics,
    &DeEsser,
    &Reverb,
    &Delay,
    &Plate,
    &PitchShift,
    &Saturator,
    &FadeIn,
    &FadeOut,
    &NoiseReduction,
    &FftFilter,
    &DeReverb,
    &PhaseCorrection,
    &DeHummer,
    &ChannelMixer,
    &GraphicEq,
    &SpeechLeveler,
    &TimeShift,
    &Normalize,
    &Amplify,
    &echo::Echo,
    &analog_delay::AnalogDelay,
    &modulation::Chorus,
    &modulation::Flanger,
    &modulation::Phaser,
    &guitar_suite::GuitarSuite,
    &chorus_flanger::ChorusFlanger,
];

/// Every registered effect.
pub fn all() -> &'static [&'static dyn Effect] {
    REGISTRY
}

/// Effects v1 rules out (docs/v1/v1.md, "Deliberately not in v1"). A release build does not
/// list them; their code and their registry places stay.
pub const OUT_OF_V1: &[&str] = &["dehummer", "dereverb"];

/// The effects a release build (`release`) or a debug build lists, with their [`all`] indexes
/// unchanged: a release build leaves out the ids in [`OUT_OF_V1`].
pub fn listed(release: bool) -> impl Iterator<Item = (usize, &'static dyn Effect)> {
    REGISTRY.iter().copied().enumerate().filter(move |(_, e)| !(release && OUT_OF_V1.contains(&e.id())))
}

/// The effect with this [`Effect::id`].
pub fn find(id: &str) -> Option<&'static dyn Effect> {
    REGISTRY.iter().copied().find(|e| e.id() == id)
}

/// Run `effect` over `range` of `doc` on `channels`, as one undoable edit named for the effect.
/// An empty `range` means the whole file. Streams through `replace_range`; `cancel` stops it
/// between chunks ([`EditError::Cancelled`], nothing changed).
pub fn apply(
    effect: &dyn Effect,
    params: &[f64],
    doc: &DocState,
    range: Range<u64>,
    channels: ChannelMask,
    xf: Crossfades,
    cancel: &AtomicBool,
) -> Result<Edit, EditError> {
    validate(effect, params).map_err(|why| EditError::Io(io::Error::new(io::ErrorKind::InvalidInput, why)))?;
    let range = if range.start < range.end { range } else { 0..doc.len_frames() };
    let ctx = RunContext { doc, range: range.clone(), channels: channels.active(doc.channel_count()), sample_rate: doc.sample_rate() };
    let mut run = effect.begin(params, &ctx).map_err(EditError::Io)?;
    edit::replace_range(doc, range.clone(), channels, effect.name(), xf, cancel, |at, input, output| match run.as_mut() {
        Some(run) => run.process(at, input, output),
        None => effect.process(params, at, input, output),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_stream_matches_the_list() {
        assert!(can_stream(&Invert));
        assert!(!can_stream(find("normalize").unwrap()));
        for id in NO_STREAM {
            assert!(find(id).is_some(), "{id} is not an effect");
        }
    }

    /// Writes the document frame into every sample, so the stream's frame counter shows.
    struct Frames;

    impl Effect for Frames {
        fn id(&self) -> &'static str {
            "test_frames"
        }
        fn name(&self) -> &'static str {
            "Test Frames"
        }
        fn process(&self, _: &[f64], first_frame: u64, _: &[&[f32]], output: &mut [&mut [f32]]) -> io::Result<()> {
            for o in output {
                for (i, b) in o.iter_mut().enumerate() {
                    *b = (first_frame + i as u64) as f32;
                }
            }
            Ok(())
        }
    }

    #[test]
    fn a_stateless_stream_counts_its_frames_from_zero_again_after_reset() {
        static FRAMES: Frames = Frames;
        let mut stream = open_stream(&FRAMES, &[], 1, 48_000).unwrap();
        let input = [0.0f32; 4];
        let mut out = [0.0f32; 4];
        stream.process_block(&[&input], &mut [&mut out]);
        assert_eq!(out, [0.0, 1.0, 2.0, 3.0]);
        stream.process_block(&[&input], &mut [&mut out]);
        assert_eq!(out, [4.0, 5.0, 6.0, 7.0]);
        stream.reset();
        stream.process_block(&[&input], &mut [&mut out]);
        assert_eq!(out, [0.0, 1.0, 2.0, 3.0], "reset starts the frame count over");
    }
}
