//! The transcription runner (L1.6, L1.20): streams 24–30 s pause-aligned windows through a
//! [`SpeechEngine`], overlapping 1 s when no pause falls in the last 6 s, skipping silent spans,
//! and deduplicating words across overlap seams before mapping back to source frames.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use super::mel::{self, SAMPLE_RATE, WINDOW_SAMPLES};
use super::{Transcript, Word};
use crate::doc::DocState;

/// Earliest point inside a full window where a pause cut is preferred: 24 s at 16 kHz.
const MIN_WINDOW_SAMPLES: usize = 24 * SAMPLE_RATE as usize;
/// Overlap stepped back when a continuous window hits the 30 s cap without a pause: 1 s at 16 kHz.
const OVERLAP_SAMPLES: u64 = SAMPLE_RATE as u64;
/// Analysis block size for silence and pause detection: 50 ms at 16 kHz.
const PAUSE_BLOCK: usize = SAMPLE_RATE as usize / 20;
/// RMS level below which audio counts as silent/pause (-50 dBFS).
const SILENCE_RMS: f32 = 0.003_162_277_7;
/// Tolerance when matching duplicate/straddling words across an overlap boundary (~250 ms).
const OVERLAP_TOL_S: f64 = 0.25;
/// Edge margin near the end of an overlapped window (~150 ms) that counts as boundary clipping.
const EDGE_MARGIN_S: f64 = 0.15;

/// A speech-to-text model, fed one window at a time.
pub trait SpeechEngine {
    /// The words of window `index`: `samples` is [`WINDOW_SAMPLES`] samples of 16 kHz mono
    /// ([`mel::log_mel`] turns it into the model's input). Word times are 16 kHz samples from the
    /// window's start. The runner sorts, trims and clips what comes back, so an engine may return
    /// words in any order.
    fn window(&mut self, index: usize, samples: &[f32]) -> io::Result<Vec<Word>>;
}

/// A stand-in engine for tests and the app's fake mode (`WAVCRAFT_FAKE_SPEECH=1`): one word
/// `w<k>` per window `k`, from 1.0 s to 1.5 s into it. It ignores the audio.
#[derive(Debug, Clone, Copy, Default)]
pub struct FakeEngine;

impl SpeechEngine for FakeEngine {
    fn window(&mut self, index: usize, _samples: &[f32]) -> io::Result<Vec<Word>> {
        let rate = u64::from(SAMPLE_RATE);
        Ok(vec![Word { text: format!("w{index}"), start: rate, end: rate * 3 / 2 }])
    }
}

fn block_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

fn window_has_audio(samples: &[f32]) -> bool {
    samples.chunks(PAUSE_BLOCK).any(|chunk| block_rms(chunk) >= SILENCE_RMS)
}

/// If a pause (`block_rms < SILENCE_RMS`) exists between 24 s and the end of `valid` samples,
/// return its midpoint sample offset so the cut lands cleanly in silence rather than mid-word.
fn find_pause_cut(samples: &[f32], valid: usize) -> Option<usize> {
    if valid <= MIN_WINDOW_SAMPLES {
        return None;
    }
    let search = &samples[MIN_WINDOW_SAMPLES..valid];
    let blocks = search.len() / PAUSE_BLOCK;
    if blocks == 0 {
        return None;
    }
    let quiet: Vec<bool> = (0..blocks).map(|b| block_rms(&search[b * PAUSE_BLOCK..(b + 1) * PAUSE_BLOCK]) < SILENCE_RMS).collect();
    let mut best: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < quiet.len() {
        if quiet[i] {
            let start = i;
            while i < quiet.len() && quiet[i] {
                i += 1;
            }
            let len = i - start;
            if best.is_none_or(|(_, best_len)| len >= best_len) {
                best = Some((start, len));
            }
        } else {
            i += 1;
        }
    }
    let (start_blk, len_blks) = best?;
    let mid_in_search = start_blk * PAUSE_BLOCK + (len_blks * PAUSE_BLOCK) / 2;
    Some(MIN_WINDOW_SAMPLES + mid_in_search)
}

fn same_or_prefix(a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let (al, bl) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    !al.is_empty() && bl.len() > al.len() && bl.starts_with(&al)
}

fn merge_overlapped_words(words: &mut Vec<Word>, incoming: Vec<Word>, rate: u32, overlap_start: u64, overlap_end: u64) {
    let tol = (OVERLAP_TOL_S * f64::from(rate)).round() as u64;
    let edge_tol = (EDGE_MARGIN_S * f64::from(rate)).round() as u64;
    for mut w in incoming {
        // Match against existing words inside or touching the overlap seam.
        if let Some(pos) = words.iter().rposition(|p| p.end.saturating_add(tol) >= overlap_start) {
            let mut matched = None;
            for j in (0..=pos).rev() {
                let p = &words[j];
                if p.end.saturating_add(tol) < overlap_start {
                    break;
                }
                let time_overlaps = w.start < p.end.saturating_add(tol) && w.end.saturating_add(tol) > p.start;
                let seam_clip = p.end >= overlap_end.saturating_sub(edge_tol) && w.end > p.end;
                let exact_match = p.text.trim().eq_ignore_ascii_case(w.text.trim());
                if time_overlaps && (exact_match || (seam_clip && same_or_prefix(&p.text, &w.text))) {
                    matched = Some((j, seam_clip));
                    break;
                }
            }
            if let Some((j, seam_clip)) = matched {
                if seam_clip {
                    // Replace the boundary-clipped fragment with the whole straddling word.
                    let prev_end = if j > 0 { words[j - 1].end } else { 0 };
                    w.start = w.start.max(prev_end);
                    if w.start < w.end {
                        words.truncate(j);
                        words.push(w);
                    }
                }
                continue;
            }
        }
        let prev_end = words.last().map_or(0, |p| p.end);
        w.start = w.start.max(prev_end);
        if w.start < w.end {
            words.push(w);
        }
    }
}

/// Transcribe `doc` with `engine`. `progress` gets 0..=1 (1 at the end); `Ok(None)` when `cancel`
/// was set before a window started. Uses 24–30 s pause-aligned windows (overlapping 1 s when no
/// pause is available), skips silent spans without invoking `engine`, and produces a valid
/// [`Transcript`] passing [`Transcript::check`].
pub fn transcribe(
    doc: &DocState,
    engine: &mut dyn SpeechEngine,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> io::Result<Option<Transcript>> {
    let rate = doc.sample_rate();
    let len = doc.len_frames();
    let resampled = mel::ResampledDoc::new(doc);
    let out_total = resampled.out_total();
    let mut words: Vec<Word> = Vec::new();
    progress(0.0);
    if out_total == 0 {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        progress(1.0);
        return Ok(Some(Transcript::new(rate, words)));
    }

    let mut samples = vec![0.0f32; WINDOW_SAMPLES];
    let mut cursor: u64 = 0;
    let mut window_index: usize = 0;
    let mut prev_window_end_16k: u64 = 0;

    while cursor < out_total {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let valid = resampled.read_window(cursor, &mut samples)?;
        if valid == 0 {
            break;
        }
        let has_more = cursor + (valid as u64) < out_total;
        if !window_has_audio(&samples[..valid]) {
            cursor += valid as u64;
            progress((cursor as f64 / out_total as f64).min(1.0));
            continue;
        }

        let (cut_len, overlapped_next) = if has_more {
            match find_pause_cut(&samples, valid) {
                Some(cut) => {
                    samples[cut..].fill(0.0);
                    (cut, false)
                }
                None => (valid, true),
            }
        } else {
            (valid, false)
        };

        let mut got = engine.window(window_index, &samples)?;
        window_index += 1;
        got.sort_by_key(|w| (w.start, w.end));

        let mut mapped: Vec<Word> = Vec::with_capacity(got.len());
        let window_end_16k = cursor + cut_len as u64;
        for w in got {
            let text = w.text.trim();
            if text.is_empty() || w.end <= w.start {
                continue;
            }
            let start = mel::source_frame(cursor.saturating_add(w.start), rate);
            let end = mel::source_frame(cursor.saturating_add(w.end), rate).min(len);
            if start < end {
                mapped.push(Word { text: text.to_string(), start, end });
            }
        }

        if cursor < prev_window_end_16k {
            let overlap_start = mel::source_frame(cursor, rate);
            let overlap_end = mel::source_frame(prev_window_end_16k, rate);
            merge_overlapped_words(&mut words, mapped, rate, overlap_start, overlap_end);
        } else {
            for mut w in mapped {
                let prev_end = words.last().map_or(0, |p| p.end);
                w.start = w.start.max(prev_end);
                if w.start < w.end {
                    words.push(w);
                }
            }
        }

        prev_window_end_16k = window_end_16k;
        cursor = if overlapped_next && cut_len as u64 > OVERLAP_SAMPLES {
            window_end_16k - OVERLAP_SAMPLES
        } else {
            window_end_16k
        };
        progress((cursor as f64 / out_total as f64).min(1.0));
    }

    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    progress(1.0);
    Ok(Some(Transcript::new(rate, words)))
}
