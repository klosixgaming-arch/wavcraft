//! The suggested and applied fix for a finding (K4): one [`Fix`] that an existing tool can run on
//! the finding's range and channels as a single undoable History step.
//!
//! - Loudness drift: Amplify by the opposite of the finding's value, so a stretch 8 LU louder than
//!   the file goes down 8 dB and one 8 LU quieter goes up 8 dB.
//! - Dead air: Delete the range.
//! - Mains hum: capture a noise print from the quietest 0.5 s in the finding, then run Noise Reduction.
//! - Plosive: High-Pass Filter at [`PLOSIVE_CUTOFF_HZ`] and 24 dB per octave.
//! - DC offset: Remove DC Offset.
//! - Clipping: DeClipper with default settings (`threshold_db = -0.1`, `min_run = 3`).
//! - True peak: Dynamics limiter only (`comp_ratio = 1`, `expand_ratio = 1`, `limit_db = -1.0`,
//!   `lookahead_ms = 5`), padded by lookahead at both edges so no frames are silenced or lost.

use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{CHUNK_FRAMES, Finding, Kind};
use crate::diagnostics::declip;
use crate::doc::DocState;
use crate::doc::edit::{self, Crossfades, Edit, EditError};
use crate::effects::{self, AMPLIFY_MAX_GAIN_DB, Effect, MIN_GAIN_DB, Params, RunContext};
use crate::noise::{self, PRINT_FFT};

/// Every channel: the mask of a finding that covers all of them.
pub const ALL_CHANNELS: ChannelMask = u64::MAX;

/// The channels a fix covers, one bit per channel (bit 0 is channel 0). See [`ALL_CHANNELS`].
pub type ChannelMask = u64;

/// Cutoff of the plosive fix, Hz: the band the plosive detector measures ([`super::Config`]'s
/// `plosive_band_hz`).
pub const PLOSIVE_CUTOFF_HZ: f64 = 120.0;

/// The plosive fix's `slope` setting: the index of High-Pass Filter's slope choice, which is 1 for
/// 24 dB per octave (choices `12`, `24`).
pub const PLOSIVE_SLOPE_CHOICE: f64 = 1.0;

/// Default clipping threshold for the DeClipper fix (dB below full scale).
pub const CLIP_THRESHOLD_DB: f64 = -0.1;

/// Default minimum clipped run length for the DeClipper fix (samples).
pub const CLIP_MIN_RUN: u32 = 3;

/// Default limiter ceiling for the True Peak Dynamics fix (dB).
pub const TRUE_PEAK_LIMIT_DB: f64 = -1.0;

/// Lookahead for the True Peak Dynamics fix (ms, Q10).
pub const TRUE_PEAK_LOOKAHEAD_MS: f64 = 5.0;

/// Length of the quiet sub-window captured as the noise print for mains hum removal (seconds).
const HUM_PRINT_SECONDS: f64 = 0.5;

/// Step size while scanning a hum finding for its quietest sub-window (50 ms at 48 kHz scale).
const HUM_SCAN_STEP_S: f64 = 0.05;

/// A fix a finding suggests.
#[derive(Debug, Clone, PartialEq)]
pub struct Fix {
    /// The fix's name, in Audition's words.
    pub label: &'static str,
    /// The frames it covers: the finding's start up to, not including, its end.
    pub range: Range<u64>,
    /// The channels it covers.
    pub channels: ChannelMask,
    /// What it does to them.
    pub operation: Operation,
}

/// What a fix does.
#[derive(Debug, Clone, PartialEq)]
pub enum Operation {
    /// Run the effect with this id (its `Effect::id`). Each setting is keyed by its
    /// `ParamDesc::id` and given in the effect's own units (a choice is its index). A setting left
    /// out takes the effect's default.
    Effect { id: &'static str, settings: Vec<(&'static str, f64)> },
    /// Run DeClipper across the range and channels.
    DeClip { threshold_db: f64, min_run: u32 },
    /// Delete the range.
    Delete,
}

/// The fix for `finding`, or `None` when its range is empty or its level/channel is outside what
/// the tool accepts.
pub fn suggest(finding: &Finding) -> Option<Fix> {
    suggest_with_ceiling(finding, TRUE_PEAK_LIMIT_DB)
}

/// Same as [`suggest`], using `true_peak_ceiling_dbtp` as the Dynamics limiter ceiling for
/// [`Kind::TruePeak`].
pub fn suggest_with_ceiling(finding: &Finding, true_peak_ceiling_dbtp: f64) -> Option<Fix> {
    if finding.start >= finding.end {
        return None;
    }
    let channels = match finding.channel {
        None => ALL_CHANNELS,
        Some(channel) => channel_bit(channel)?,
    };
    let (label, operation) = match finding.kind {
        Kind::LoudnessDrift => {
            let gain = -finding.value;
            if !(MIN_GAIN_DB..=AMPLIFY_MAX_GAIN_DB).contains(&gain) {
                return None;
            }
            ("Amplify", Operation::Effect { id: "amplify", settings: vec![("left_db", gain), ("right_db", gain)] })
        }
        Kind::DeadAir => ("Delete", Operation::Delete),
        Kind::MainsHum => ("Noise Reduction", Operation::Effect { id: "noise_reduction", settings: Vec::new() }),
        Kind::Plosive => (
            "High-Pass Filter",
            Operation::Effect { id: "high_pass", settings: vec![("cutoff", PLOSIVE_CUTOFF_HZ), ("slope", PLOSIVE_SLOPE_CHOICE)] },
        ),
        Kind::DcOffset => ("Remove DC Offset", Operation::Effect { id: "dc_offset", settings: Vec::new() }),
        Kind::Clipping => ("DeClipper", Operation::DeClip { threshold_db: CLIP_THRESHOLD_DB, min_run: CLIP_MIN_RUN }),
        Kind::TruePeak => {
            if !true_peak_ceiling_dbtp.is_finite() || !(-24.0..=0.0).contains(&true_peak_ceiling_dbtp) {
                return None;
            }
            (
                "Dynamics",
                Operation::Effect {
                    id: "dynamics",
                    settings: vec![
                        ("comp_ratio", 1.0),
                        ("expand_ratio", 1.0),
                        ("limit_db", true_peak_ceiling_dbtp),
                        ("lookahead_ms", TRUE_PEAK_LOOKAHEAD_MS),
                    ],
                },
            )
        }
    };
    Some(Fix { label, range: finding.start..finding.end, channels, operation })
}

/// Apply `fix` to `doc`, returning one undoable History [`Edit`].
pub fn apply(doc: &DocState, fix: &Fix, crossfades: Crossfades, cancel: &AtomicBool) -> Result<Edit, EditError> {
    let channels = edit::ChannelMask::from_bits(fix.channels).within(doc.channel_count());
    let range = fix.range.clone();
    match &fix.operation {
        Operation::Delete => edit::delete(doc, range, channels, crossfades),
        Operation::DeClip { threshold_db, min_run } => {
            let params = declip::Params { threshold_db: *threshold_db, min_run: *min_run };
            declip::declip(doc, range, channels, &params, crossfades, cancel).map(|repair| repair.edit)
        }
        Operation::Effect { id, settings } => {
            let effect = effects::find(id).ok_or_else(|| EditError::Unsupported(format!("unknown effect {id:?}")))?;
            let params = build_params(effect, settings)?;
            if *id == "noise_reduction" {
                let mut params = params;
                // Default Episode Check hum fix uses full attenuation on the captured hum print so
                // narrow 50/60 Hz harmonics drop below the detector's +15 dB margin.
                if settings.is_empty() {
                    for (key, value) in [("reduce_db", 60.0), ("reduction", 100.0), ("smoothing_freq", 0.0)] {
                        if let Some(i) = effect.parameters().iter().position(|p| p.id == key) {
                            params[i] = value;
                        }
                    }
                    effects::validate(effect, &params).map_err(EditError::Unsupported)?;
                }
                let quiet = find_quietest_window(doc, &range, channels, cancel)?;
                let print = noise::capture(doc, quiet).map_err(|why| EditError::Io(io::Error::new(io::ErrorKind::InvalidInput, why)))?;
                noise::set_current(print);
                return effects::apply(effect, &params, doc, range, channels, crossfades, cancel);
            }
            if *id == "dynamics"
                && let Some(delay) = dynamics_lookahead_frames(effect, &params, doc.sample_rate())
                && delay > 0
            {
                return apply_with_lookahead(doc, &range, channels, effect, &params, delay, crossfades, cancel);
            }
            effects::apply(effect, &params, doc, range, channels, crossfades, cancel)
        }
    }
}

fn build_params(effect: &'static dyn Effect, settings: &[(&'static str, f64)]) -> Result<Vec<f64>, EditError> {
    let descs = effect.parameters();
    let mut params = Params::defaults(effect);
    for &(key, value) in settings {
        let idx = descs
            .iter()
            .position(|p| p.id == key)
            .ok_or_else(|| EditError::Unsupported(format!("{} has no setting {key:?}", effect.name())))?;
        params[idx] = value;
    }
    effects::validate(effect, &params).map_err(EditError::Unsupported)?;
    Ok(params)
}

fn dynamics_lookahead_frames(effect: &'static dyn Effect, params: &[f64], rate: u32) -> Option<usize> {
    let idx = effect.parameters().iter().position(|p| p.id == "lookahead_ms")?;
    let ms = *params.get(idx)?;
    if ms <= 0.0 || !ms.is_finite() {
        return None;
    }
    let frames = ((ms / 1000.0) * f64::from(rate.max(1))).round();
    usize::try_from(frames as u64).ok().filter(|&n| n > 0)
}

/// Stream `range` (expanded up to `PRINT_FFT` frames if shorter) in bounded chunks to find the
/// quietest sub-window of ~0.5 s for [`noise::capture`].
fn find_quietest_window(
    doc: &DocState,
    range: &Range<u64>,
    channels: edit::ChannelMask,
    cancel: &AtomicBool,
) -> Result<Range<u64>, EditError> {
    let doc_len = doc.len_frames();
    if range.start >= range.end || range.end > doc_len {
        return Err(EditError::OutOfRange { range: range.clone(), len: doc_len });
    }
    let min_print = PRINT_FFT as u64;
    let rate = f64::from(doc.sample_rate().max(1));
    let target = ((HUM_PRINT_SECONDS * rate).round() as u64).max(min_print);
    if doc_len <= min_print {
        return Ok(0..doc_len);
    }
    let mut scan_start = range.start;
    let mut scan_end = range.end;
    if scan_end - scan_start < min_print {
        let half = (min_print - (scan_end - scan_start)).div_ceil(2);
        scan_start = scan_start.saturating_sub(half);
        scan_end = (scan_start + min_print).min(doc_len);
        scan_start = scan_end.saturating_sub(min_print);
        return Ok(scan_start..scan_end);
    }
    let win = target.min(scan_end - scan_start).max(min_print);
    let step = ((HUM_SCAN_STEP_S * rate).round() as u64).max(1).min(CHUNK_FRAMES as u64);
    let active = channels.active(doc.channel_count());
    let mut block_energies: Vec<(u64, u64, f64)> = Vec::new();
    let mut buf = vec![0.0f32; step as usize];
    let mut at = scan_start;
    while at < scan_end {
        if cancel.load(Ordering::Relaxed) {
            return Err(EditError::Cancelled);
        }
        let m = (scan_end - at).min(step) as usize;
        let mut energy = 0.0f64;
        for &c in &active {
            let got = doc.read(c, at, &mut buf[..m])?;
            energy += buf[..got].iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>();
        }
        block_energies.push((at, m as u64, energy));
        at += m as u64;
    }

    // Sliding sum over contiguous blocks covering at least `win` frames.
    let mut best: Option<(f64, Range<u64>)> = None;
    let (mut right, mut acc_energy, mut acc_frames) = (0usize, 0.0f64, 0u64);
    for left in 0..block_energies.len() {
        while right < block_energies.len() && acc_frames < win {
            acc_energy += block_energies[right].2;
            acc_frames += block_energies[right].1;
            right += 1;
        }
        if acc_frames >= min_print && (acc_frames >= win || left == 0) {
            let mean = acc_energy / (acc_frames.max(1) as f64);
            let start = block_energies[left].0;
            let end = (start + win).min(scan_end);
            if best.as_ref().is_none_or(|&(b, _)| mean < b) {
                best = Some((mean, start..end));
            }
        }
        acc_energy -= block_energies[left].2;
        acc_frames = acc_frames.saturating_sub(block_energies[left].1);
    }
    Ok(best.map_or(scan_start..(scan_start + win).min(scan_end), |(_, r)| r))
}

/// Run a lookahead effect over `range` while padding `delay` frames before and after so neither
/// leading silence nor lost trailing frames occur inside `range` (Q10).
#[allow(clippy::too_many_arguments)]
fn apply_with_lookahead(
    doc: &DocState,
    range: &Range<u64>,
    channels: edit::ChannelMask,
    effect: &'static dyn Effect,
    params: &[f64],
    delay: usize,
    crossfades: Crossfades,
    cancel: &AtomicBool,
) -> Result<Edit, EditError> {
    let doc_len = doc.len_frames();
    if range.start >= range.end || range.end > doc_len {
        return Err(EditError::OutOfRange { range: range.clone(), len: doc_len });
    }
    let active = channels.active(doc.channel_count());
    if active.is_empty() {
        return Ok(Edit::noop(doc, effect.name()));
    }
    let pad_start = range.start.saturating_sub(delay as u64);
    let ctx = RunContext { doc, range: pad_start..range.end, channels: active.clone(), sample_rate: doc.sample_rate() };
    let mut run = effect.begin(params, &ctx).map_err(EditError::Io)?;
    let k = active.len();
    let mut scratch_in = vec![vec![0.0f32; delay]; k];
    let mut scratch_out = vec![vec![0.0f32; delay]; k];
    let mut primed = false;

    let read_padded = |from: u64, dst: &mut [Vec<f32>], len: usize| -> io::Result<()> {
        for (buf, &ch) in dst.iter_mut().zip(&active) {
            buf[..len].fill(0.0);
            if from < doc_len {
                let avail = (doc_len - from).min(len as u64) as usize;
                let got = doc.read(ch, from, &mut buf[..avail])?;
                if got != avail {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "document shorter than its length"));
                }
            }
        }
        Ok(())
    };

    edit::replace_range(doc, range.clone(), channels, effect.name(), crossfades, cancel, |at, input, output| {
        let Some(run) = run.as_mut() else {
            return effect.process(params, at, input, output);
        };
        let m = input.first().map_or(0, |c| c.len());
        if !primed {
            primed = true;
            // Feed `pad_start..range.start` so the detector starts warm at `range.start`.
            let pre_len = (range.start - pad_start) as usize;
            if pre_len > 0 {
                read_padded(pad_start, &mut scratch_in, pre_len)?;
                let pre_in: Vec<&[f32]> = scratch_in.iter().map(|b| &b[..pre_len]).collect();
                let mut pre_out: Vec<&mut [f32]> = scratch_out.iter_mut().map(|b| &mut b[..pre_len]).collect();
                run.process(pad_start, &pre_in, &mut pre_out)?;
            }
            // Feed `delay` frames from `range.start..range.start+delay` so `run`'s ring is primed.
            let from_in = m.min(delay);
            if from_in > 0 {
                let head_in: Vec<&[f32]> = input.iter().map(|c| &c[..from_in]).collect();
                let mut head_out: Vec<&mut [f32]> = scratch_out.iter_mut().map(|b| &mut b[..from_in]).collect();
                run.process(range.start, &head_in, &mut head_out)?;
            }
            let tail_pre = delay - from_in;
            if tail_pre > 0 {
                read_padded(range.start + from_in as u64, &mut scratch_in, tail_pre)?;
                let head_in: Vec<&[f32]> = scratch_in.iter().map(|b| &b[..tail_pre]).collect();
                let mut head_out: Vec<&mut [f32]> = scratch_out.iter_mut().map(|b| &mut b[..tail_pre]).collect();
                run.process(range.start + from_in as u64, &head_in, &mut head_out)?;
            }
        }

        // Now `run` holds `at..at+delay` in its delay line. Feed `at+delay..at+m+delay` in two parts:
        // first any overlap already in `input[delay..m]`, then `m.min(delay)` tail frames from doc/zeros.
        let body_len = m.saturating_sub(delay);
        if body_len > 0 {
            let body_in: Vec<&[f32]> = input.iter().map(|c| &c[delay..m]).collect();
            let mut body_out: Vec<&mut [f32]> = output.iter_mut().map(|c| &mut c[..body_len]).collect();
            run.process(at + delay as u64, &body_in, &mut body_out)?;
        }
        let tail_len = m.min(delay);
        if tail_len > 0 {
            let tail_at = at + delay.max(m) as u64;
            read_padded(tail_at, &mut scratch_in, tail_len)?;
            let tail_in: Vec<&[f32]> = scratch_in.iter().map(|b| &b[..tail_len]).collect();
            let mut tail_out: Vec<&mut [f32]> = output.iter_mut().map(|c| &mut c[body_len..m]).collect();
            run.process(tail_at, &tail_in, &mut tail_out)?;
        }
        Ok(())
    })
}

/// The mask with only `channel`'s bit set; `None` past the 64 channels a mask holds.
fn channel_bit(channel: usize) -> Option<ChannelMask> {
    u32::try_from(channel).ok().and_then(|shift| 1u64.checked_shl(shift))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::Severity;
    use crate::effects::{Effect, HighPass};

    fn finding(kind: Kind, channel: Option<usize>, start: u64, end: u64, value: f64) -> Finding {
        Finding { kind, severity: Severity::Warning, channel, start, end, value }
    }

    fn operation_of(finding: &Finding) -> Option<Operation> {
        suggest(finding).map(|fix| fix.operation)
    }

    fn effect(id: &'static str, settings: Vec<(&'static str, f64)>) -> Option<Operation> {
        Some(Operation::Effect { id, settings })
    }

    #[test]
    fn every_named_kind_has_one_fix() {
        let drift_up = finding(Kind::LoudnessDrift, None, 0, 480_000, 8.0);
        assert_eq!(operation_of(&drift_up), effect("amplify", vec![("left_db", -8.0), ("right_db", -8.0)]));
        assert_eq!(suggest(&drift_up).map(|f| (f.label, f.channels)), Some(("Amplify", ALL_CHANNELS)));

        let drift_down = finding(Kind::LoudnessDrift, None, 0, 480_000, -8.0);
        assert_eq!(operation_of(&drift_down), effect("amplify", vec![("left_db", 8.0), ("right_db", 8.0)]));

        let dead_air = finding(Kind::DeadAir, None, 768_000, 936_000, -70.0);
        let fix = suggest(&dead_air);
        assert_eq!(fix.as_ref().map(|f| f.range.clone()), Some(768_000..936_000));
        assert_eq!(fix.map(|f| f.operation), Some(Operation::Delete));

        let hum = finding(Kind::MainsHum, Some(1), 0, 480_000, 60.0);
        assert_eq!(operation_of(&hum), effect("noise_reduction", Vec::new()));
        assert_eq!(suggest(&hum).map(|f| f.channels), Some(0b10));

        let plosive = finding(Kind::Plosive, Some(0), 48_000, 96_000, -20.0);
        assert_eq!(operation_of(&plosive), effect("high_pass", vec![("cutoff", 120.0), ("slope", 1.0)]));
        // Slope choice 1 is the second of High-Pass Filter's choices: 24 dB per octave.
        let slope_desc = HighPass.parameters().iter().find(|p| p.id == "slope");
        assert_eq!(slope_desc.and_then(|p| p.choices.get(1).copied()), Some("24"));
        assert_eq!(suggest(&plosive).map(|f| f.channels), Some(0b1));

        let dc = finding(Kind::DcOffset, Some(0), 0, 480_000, 0.03);
        assert_eq!(operation_of(&dc), effect("dc_offset", Vec::new()));

        let clipping = finding(Kind::Clipping, Some(0), 0, 480_000, 1.0);
        assert_eq!(suggest(&clipping).map(|f| (f.label, f.channels)), Some(("DeClipper", 0b1)));
        assert_eq!(operation_of(&clipping), Some(Operation::DeClip { threshold_db: -0.1, min_run: 3 }));

        let true_peak = finding(Kind::TruePeak, Some(1), 0, 480_000, 0.5);
        assert_eq!(suggest(&true_peak).map(|f| (f.label, f.channels)), Some(("Dynamics", 0b10)));
        assert_eq!(
            operation_of(&true_peak),
            effect("dynamics", vec![("comp_ratio", 1.0), ("expand_ratio", 1.0), ("limit_db", -1.0), ("lookahead_ms", 5.0)])
        );
    }

    #[test]
    fn no_fix_for_an_empty_range_a_gain_out_of_reach_or_a_channel_past_the_mask() {
        assert_eq!(suggest(&finding(Kind::DeadAir, None, 100, 100, -70.0)), None);
        assert_eq!(suggest(&finding(Kind::LoudnessDrift, None, 0, 480_000, -45.0)), None);
        assert_eq!(suggest(&finding(Kind::LoudnessDrift, None, 0, 480_000, f64::NAN)), None);
        assert_eq!(suggest(&finding(Kind::DcOffset, Some(64), 0, 480_000, 0.03)), None);
        assert_eq!(suggest(&finding(Kind::DcOffset, Some(63), 0, 480_000, 0.03)).map(|f| f.channels), Some(1u64 << 63));
        assert_eq!(suggest_with_ceiling(&finding(Kind::TruePeak, None, 0, 480_000, 0.2), -30.0), None);
    }
}
