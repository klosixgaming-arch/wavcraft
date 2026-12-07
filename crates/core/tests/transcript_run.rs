//! L1.6 (#1057): the transcription runner over a speech engine, with the fake engine.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use wavcraft_core::doc::{Channel, DocState, Piece, SourceFormat};
use wavcraft_core::store::{Store, StoreOptions};
use wavcraft_core::transcript::{FakeEngine, SpeechEngine, Word, transcribe};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("wavcraft-transcript-run-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const RATE: u32 = 48_000;

/// `secs` of stereo silence at 48 kHz (zero-block pieces: nothing is written to disk).
fn silent_doc(dir: &TempDir, secs: u64) -> DocState {
    let s = Store::create_with(&dir.0, StoreOptions::default()).unwrap();
    let chans = (0..2)
        .map(|_| {
            let mut c = Channel::new();
            c.push_zeros(secs * RATE as u64);
            c
        })
        .collect();
    DocState::new(s, chans, RATE, SourceFormat::synthetic(RATE, 2)).unwrap()
}

/// Build a 48 kHz stereo document from a predicate returning sample amplitude at frame `i`.
fn doc_with(dir: &TempDir, secs: u64, active: impl Fn(u64) -> bool) -> DocState {
    let s = Store::create_with(&dir.0, StoreOptions::default()).unwrap();
    let one_sec_tone: Vec<f32> = (0..RATE as usize)
        .map(|i| (0.25 * (2.0 * std::f64::consts::PI * 220.0 * i as f64 / f64::from(RATE)).sin()) as f32)
        .collect();
    let tone_block = s.append(&one_sec_tone).unwrap();
    let mut chans = Vec::with_capacity(2);
    for _ in 0..2 {
        let mut c = Channel::new();
        for sec in 0..secs {
            if active(sec) {
                c.push(Piece::whole(tone_block.clone()).unwrap());
            } else {
                c.push_zeros(RATE as u64);
            }
        }
        chans.push(c);
    }
    DocState::new(s, chans, RATE, SourceFormat::synthetic(RATE, 2)).unwrap()
}

fn tone_doc(dir: &TempDir, secs: u64) -> DocState {
    doc_with(dir, secs, |_| true)
}

#[test]
fn fake_words_land_at_window_offsets() {
    let dir = TempDir::new("offsets");
    let doc = tone_doc(&dir, 65);
    let t = transcribe(&doc, &mut FakeEngine, &AtomicBool::new(false), &mut |_| {}).unwrap().unwrap();
    assert_eq!(t.sample_rate, 48_000);
    let got: Vec<(&str, u64, u64)> = t.words.iter().map(|w| (w.text.as_str(), w.start, w.end)).collect();
    // Continuous tone hits no pause between 24..30 s, so windows overlap 1 s: 0..30s, 29..59s, 58..65s.
    assert_eq!(got, vec![("w0", 48_000, 72_000), ("w1", 1_440_000, 1_464_000), ("w2", 2_832_000, 2_856_000)]);
    assert!(t.check().is_ok());
}

/// Sets `cancel` while it handles the first window, as the Cancel button would mid-run.
struct CancelsAfterOne<'a> {
    cancel: &'a AtomicBool,
    calls: &'a AtomicUsize,
}

impl SpeechEngine for CancelsAfterOne<'_> {
    fn window(&mut self, index: usize, samples: &[f32]) -> io::Result<Vec<Word>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.cancel.store(true, Ordering::SeqCst);
        FakeEngine.window(index, samples)
    }
}

#[test]
fn cancel_stops_before_the_next_window() {
    let dir = TempDir::new("cancel");
    let doc = tone_doc(&dir, 65);
    let (cancel, calls) = (AtomicBool::new(false), AtomicUsize::new(0));
    let mut engine = CancelsAfterOne { cancel: &cancel, calls: &calls };
    let got = transcribe(&doc, &mut engine, &cancel, &mut |_| {}).unwrap();
    assert_eq!(got, None);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no window after the cancel");

    // Cancelled before it starts: no window at all.
    let calls = AtomicUsize::new(0);
    let cancel = AtomicBool::new(true);
    let mut engine = CancelsAfterOne { cancel: &cancel, calls: &calls };
    assert_eq!(transcribe(&doc, &mut engine, &cancel, &mut |_| {}).unwrap(), None);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn progress_reaches_one() {
    let dir = TempDir::new("progress");
    let doc = tone_doc(&dir, 65);
    let mut seen = Vec::new();
    transcribe(&doc, &mut FakeEngine, &AtomicBool::new(false), &mut |p| seen.push(p)).unwrap().unwrap();
    assert_eq!(seen.last().copied(), Some(1.0));
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "never goes back: {seen:?}");
    assert!(seen.iter().all(|p| (0.0..=1.0).contains(p)));
}

/// Returns words out of order, overlapping, empty and past the window, as a real model can.
struct Messy;

impl SpeechEngine for Messy {
    fn window(&mut self, _index: usize, _samples: &[f32]) -> io::Result<Vec<Word>> {
        let w = |t: &str, s, e| Word { text: t.to_string(), start: s, end: e };
        Ok(vec![w(" b ", 20_000, 30_000), w("a", 10_000, 21_000), w("", 40_000, 41_000), w("c", 25_000, 26_000), w("late", 470_000, 9_000_000)])
    }
}

#[test]
fn engine_words_are_cleaned_into_a_valid_transcript() {
    let dir = TempDir::new("messy");
    let doc = tone_doc(&dir, 10);
    let t = transcribe(&doc, &mut Messy, &AtomicBool::new(false), &mut |_| {}).unwrap().unwrap();
    assert!(t.check().is_ok());
    let got: Vec<(&str, u64, u64)> = t.words.iter().map(|w| (w.text.as_str(), w.start, w.end)).collect();
    // Sorted by start, trimmed, empty text dropped, an overlap starts at the previous end, and a
    // word past the end of the 10 s document is dropped.
    assert_eq!(got, vec![("a", 30_000, 63_000), ("b", 63_000, 90_000)]);
}

struct Fails;

impl SpeechEngine for Fails {
    fn window(&mut self, _index: usize, _samples: &[f32]) -> io::Result<Vec<Word>> {
        Err(io::Error::other("model broke"))
    }
}

#[test]
fn an_engine_error_is_returned() {
    let dir = TempDir::new("fails");
    let doc = tone_doc(&dir, 5);
    let err = transcribe(&doc, &mut Fails, &AtomicBool::new(false), &mut |_| {}).unwrap_err();
    assert!(err.to_string().contains("model broke"));
}

/// Emits words in the overlap zone, including a straddling word `"bridge"` at 29.8..30.3 s that is
/// clipped at 30.0 s in window 0 and whole in overlapped window 1 (29..59 s).
struct OverlapEngine;

impl SpeechEngine for OverlapEngine {
    fn window(&mut self, index: usize, _samples: &[f32]) -> io::Result<Vec<Word>> {
        let s = 16_000u64;
        if index == 0 {
            // Window 0 covers 0..30 s
            Ok(vec![
                Word { text: "before".into(), start: 29 * s + 1_600, end: 29 * s + 8_000 }, // 29.1..29.5 s
                Word { text: "bridge".into(), start: 29 * s + 12_800, end: 30 * s },         // 29.8..30.0 s (clipped)
            ])
        } else {
            // Window 1 covers 29..59 s -> offset by -29 s
            Ok(vec![
                Word { text: "before".into(), start: 1_600, end: 8_000 },          // duplicate 29.1..29.5 s
                Word { text: "bridge".into(), start: 12_800, end: s + 4_800 },     // whole 29.8..30.3 s
                Word { text: "after".into(), start: 2 * s, end: 2 * s + 8_000 },   // 31.0..31.5 s
            ])
        }
    }
}

#[test]
fn word_straddling_30s_is_emitted_once_whole() {
    let dir = TempDir::new("straddle-30s");
    let doc = tone_doc(&dir, 40);
    let t = transcribe(&doc, &mut OverlapEngine, &AtomicBool::new(false), &mut |_| {}).unwrap().unwrap();
    assert!(t.check().is_ok());
    let got: Vec<(&str, u64, u64)> = t.words.iter().map(|w| (w.text.as_str(), w.start, w.end)).collect();
    // 29.1..29.5 s = 1_396_800..1_416_000; 29.8..30.3 s = 1_430_400..1_454_400; 31.0..31.5 s = 1_488_000..1_512_000
    assert_eq!(got, vec![("before", 1_396_800, 1_416_000), ("bridge", 1_430_400, 1_454_400), ("after", 1_488_000, 1_512_000)]);
}

#[test]
fn pause_between_24_and_30s_cuts_at_pause() {
    let dir = TempDir::new("pause-cut");
    // 40 s continuous tone EXCEPT a silent pause at second 26 (26.0..27.0 s).
    let doc = doc_with(&dir, 40, |sec| sec != 26);
    let t = transcribe(&doc, &mut FakeEngine, &AtomicBool::new(false), &mut |_| {}).unwrap().unwrap();
    assert!(t.check().is_ok());
    // Window 0 cuts inside 26.0..27.0 s (around 26.5 s), so Window 1 starts inside 26.0..27.0 s
    // and its word "w1" (1.0..1.5 s into Window 1) lands inside 27.0..28.5 s (well before 29 s!).
    assert_eq!(t.words.len(), 2);
    assert_eq!(t.words[1].text, "w1");
    assert!(
        t.words[1].start >= 27 * u64::from(RATE) && t.words[1].start <= 28 * u64::from(RATE),
        "expected pause-aligned window 1 start (around 27.5 s), got {} frames ({:.2} s)",
        t.words[1].start,
        t.words[1].start as f64 / f64::from(RATE)
    );
}

struct CountingEngine<'a> {
    calls: &'a AtomicUsize,
}

impl SpeechEngine for CountingEngine<'_> {
    fn window(&mut self, _index: usize, _samples: &[f32]) -> io::Result<Vec<Word>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
}

#[test]
fn sixty_second_silent_span_invokes_engine_zero_times() {
    let dir = TempDir::new("silent-skip");
    let doc = silent_doc(&dir, 60);
    let calls = AtomicUsize::new(0);
    let mut progress = Vec::new();
    let t = transcribe(&doc, &mut CountingEngine { calls: &calls }, &AtomicBool::new(false), &mut |p| progress.push(p))
        .unwrap()
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0, "silent audio should skip engine calls");
    assert!(t.words.is_empty());
    assert_eq!(progress.last().copied(), Some(1.0));
}
