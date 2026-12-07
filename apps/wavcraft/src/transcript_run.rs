//! Background transcription worker (L1.11): runs `wavcraft_core::transcript::transcribe` on a
//! worker thread with progress and Cancel, streamed from the document (statspanel.rs pattern).
//! `WAVCRAFT_FAKE_SPEECH=1` selects the fake speech engine.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use wavcraft_core::DocState;
use wavcraft_core::markers::Shift;
use wavcraft_core::transcript::{FakeEngine, SpeechEngine, Transcript, transcribe};

/// Progress is kept in thousandths.
const STEPS: u32 = 1000;

struct Job {
    result: Receiver<Result<Option<Transcript>, String>>,
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    state: Arc<DocState>,
}

/// The transcription run: at most one scan at a time.
#[derive(Default)]
pub struct TranscriptRun {
    job: Option<Job>,
    error: Option<String>,
    pending_shifts: Vec<Shift>,
}

impl TranscriptRun {
    /// Start transcribing `state` on a worker thread. A running scan is cancelled.
    pub fn start(&mut self, state: Arc<DocState>, ctx: &egui::Context) {
        let fake = std::env::var("WAVCRAFT_FAKE_SPEECH").as_deref() == Ok("1");
        self.start_with(state, ctx, fake);
    }

    /// [`TranscriptRun::start`] with the engine chosen by the caller (`fake` selects the fake engine).
    pub fn start_with(&mut self, state: Arc<DocState>, ctx: &egui::Context, fake: bool) {
        let engine: Option<Box<dyn SpeechEngine + Send>> = if fake { Some(Box::new(FakeEngine)) } else { None };
        self.start_with_engine(state, ctx, engine);
    }

    /// Start transcribing `state` with an explicit [`SpeechEngine`], or `None` when none is available.
    pub fn start_with_engine(&mut self, state: Arc<DocState>, ctx: &egui::Context, engine: Option<Box<dyn SpeechEngine + Send>>) {
        self.cancel();
        let (tx, rx) = channel();
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (s, p, c, ctx) = (state.clone(), progress.clone(), cancel.clone(), ctx.clone());
        let spawned = std::thread::Builder::new().name("transcribe".into()).spawn(move || {
            let mut report = |f: f64| {
                let step = (f.clamp(0.0, 1.0) * f64::from(STEPS)) as u32;
                if p.swap(step, Ordering::Relaxed) != step {
                    ctx.request_repaint();
                }
            };
            let out = match engine {
                Some(engine) => {
                    // Moving `engine` into the unwind boundary guarantees model weights drop
                    // before the result is sent, on normal completion, cancellation, error, or panic.
                    let outcome = catch_unwind(AssertUnwindSafe(move || {
                        let mut engine = engine;
                        transcribe(&s, &mut *engine, &c, &mut report).map_err(|e| e.to_string())
                    }));
                    match outcome {
                        Ok(res) => res,
                        Err(payload) => Err(panic_message(payload)),
                    }
                }
                None => Err(unavailable_engine_message().to_string()),
            };
            let _ = tx.send(out);
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => {
                self.error = None;
                self.job = Some(Job { result: rx, progress, cancel, state });
            }
            Err(e) => self.error = Some(format!("could not start transcription: {e}")),
        }
    }

    /// Record an edit made to the open document while a transcription run is in flight so its
    /// word positions are shifted onto the current timeline when the worker delivers them.
    #[allow(dead_code)] // Called by the app edit path once wired in Lane A.
    pub fn record_shift(&mut self, shift: Shift) {
        if self.running() && !matches!(shift, Shift::None) {
            self.pending_shifts.push(shift);
        }
    }

    /// Shift `transcript` sequentially through every edit recorded during a run.
    pub fn apply_shifts(mut transcript: Transcript, shifts: &[Shift]) -> Transcript {
        for shift in shifts {
            transcript = transcript.moved_by(shift);
        }
        transcript
    }

    /// Stop the running transcription, if any.
    pub fn cancel(&mut self) {
        self.pending_shifts.clear();
        if let Some(j) = self.job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn running(&self) -> bool {
        self.job.is_some()
    }

    /// How far the running scan is, 0 to 1.
    pub fn progress(&self) -> f32 {
        self.job.as_ref().map_or(0.0, |j| j.progress.load(Ordering::Relaxed).min(STEPS) as f32 / STEPS as f32)
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Take a finished scan's result. Returns `Some((scanned_state, transcript))` when a run ended successfully with a transcript.
    pub fn poll(&mut self) -> Option<(Arc<DocState>, Transcript)> {
        let job = self.job.as_ref()?;
        match job.result.try_recv() {
            Ok(Ok(Some(transcript))) => {
                if let Some(j) = self.job.take() {
                    let shifts = std::mem::take(&mut self.pending_shifts);
                    let transcript = Self::apply_shifts(transcript, &shifts);
                    log::info!(target: "wavcraft", "transcription finished: {} words", transcript.words.len());
                    return Some((j.state, transcript));
                }
                None
            }
            Ok(Ok(None)) => {
                self.job = None;
                self.pending_shifts.clear();
                None
            }
            Ok(Err(e)) => {
                self.job = None;
                self.pending_shifts.clear();
                self.error = Some(format!("Transcription: {e}"));
                None
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.job = None;
                self.pending_shifts.clear();
                self.error = Some("Transcription: the worker stopped unexpectedly".to_string());
                None
            }
        }
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        format!("worker panicked: {msg}")
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        format!("worker panicked: {msg}")
    } else {
        "worker panicked".to_string()
    }
}

fn unavailable_engine_message() -> &'static str {
    if cfg!(feature = "whisper") {
        "no speech model installed; download a Whisper model to transcribe"
    } else {
        "speech transcription is not enabled in this build (rebuild with --features whisper)"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use wavcraft_core::doc::{Channel, Piece, SourceFormat};
    use wavcraft_core::store::{BLOCK_FRAMES, Store, StoreOptions};

    const RATE: u32 = 48_000;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> TempDir {
            let path = std::env::temp_dir().join(format!("wavcraft-transcript-run-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_doc(dir: &TempDir, seconds: usize) -> Arc<DocState> {
        let n = seconds * RATE as usize;
        let tone: Vec<f32> = (0..n).map(|i| (0.25 * (2.0 * std::f64::consts::PI * 220.0 * i as f64 / f64::from(RATE)).sin()) as f32).collect();
        let store = Store::create_with(&dir.0, StoreOptions::default()).unwrap();
        let channels = [tone.clone(), tone]
            .iter()
            .map(|c| Channel::from_pieces(c.chunks(BLOCK_FRAMES).map(|b| Piece::whole(store.append(b).unwrap()).unwrap())))
            .collect();
        Arc::new(DocState::new(store, channels, RATE, SourceFormat::synthetic(RATE, 2)).unwrap())
    }

    #[test]
    fn a_run_with_fake_engine_ends_with_transcript() {
        let dir = TempDir::new("fake");
        let state = test_doc(&dir, 65);
        let mut run = TranscriptRun::default();
        run.start_with(state.clone(), &egui::Context::default(), true);
        assert!(run.running());
        let until = Instant::now() + Duration::from_secs(60);
        let mut result = None;
        while result.is_none() {
            assert!(Instant::now() < until, "the transcription did not finish");
            result = run.poll();
            if result.is_none() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(!run.running());
        assert_eq!(run.error(), None);
        let (done_state, transcript) = result.unwrap();
        assert!(Arc::ptr_eq(&done_state, &state));
        assert_eq!(transcript.words.len(), 3);
        assert_eq!(transcript.words[0].start, 48_000);
        assert_eq!(transcript.words[0].end, 72_000);
    }

    #[test]
    fn a_cancelled_run_returns_none() {
        let dir = TempDir::new("cancel");
        let state = test_doc(&dir, 65);
        let mut run = TranscriptRun::default();
        run.start_with(state, &egui::Context::default(), true);
        run.cancel();
        assert!(!run.running());
        assert_eq!(run.progress(), 0.0);
        std::thread::sleep(Duration::from_millis(100));
        assert!(run.poll().is_none());
        assert_eq!(run.error(), None);
    }

    #[test]
    fn unavailable_message_is_user_facing_and_tracks_whisper_feature() {
        let dir = TempDir::new("unavail");
        let state = test_doc(&dir, 5);
        let mut run = TranscriptRun::default();
        run.start_with(state, &egui::Context::default(), false);
        let until = Instant::now() + Duration::from_secs(10);
        while run.running() {
            assert!(Instant::now() < until, "run did not settle");
            let _ = run.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        let err = run.error().expect("expected unavailable engine error");
        assert!(!err.contains("WAVCRAFT_FAKE_SPEECH"), "dev env var leaked into user error: {err}");
        if cfg!(feature = "whisper") {
            assert!(err.contains("no speech model"), "unexpected whisper error: {err}");
        } else {
            assert!(err.contains("not enabled"), "unexpected non-whisper error: {err}");
        }
    }

    struct PanickingEngine;

    impl SpeechEngine for PanickingEngine {
        fn window(&mut self, _index: usize, _samples: &[f32]) -> std::io::Result<Vec<wavcraft_core::transcript::Word>> {
            panic!("boom inside model")
        }
    }

    #[test]
    fn panicking_engine_is_caught_and_reported() {
        let dir = TempDir::new("panic");
        let state = test_doc(&dir, 5);
        let mut run = TranscriptRun::default();
        run.start_with_engine(state, &egui::Context::default(), Some(Box::new(PanickingEngine)));
        let until = Instant::now() + Duration::from_secs(10);
        while run.running() {
            assert!(Instant::now() < until, "run did not settle");
            let _ = run.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(run.error().is_some_and(|e| e.contains("boom inside model")), "got {:?}", run.error());
    }

    struct ControlledEngine {
        _weights: Arc<()>,
        entered: std::sync::mpsc::Sender<()>,
        gate: Receiver<()>,
    }

    impl SpeechEngine for ControlledEngine {
        fn window(&mut self, _index: usize, _samples: &[f32]) -> std::io::Result<Vec<wavcraft_core::transcript::Word>> {
            let _ = self.entered.send(());
            let _ = self.gate.recv();
            Ok(vec![
                wavcraft_core::transcript::Word { text: "cutme".into(), start: 4_000, end: 8_000 },
                wavcraft_core::transcript::Word { text: "kept".into(), start: 32_000, end: 40_000 },
            ])
        }
    }

    #[test]
    fn edits_during_run_shift_transcript_and_weights_drop_on_finish() {
        let dir = TempDir::new("edits-drop");
        let state = test_doc(&dir, 5);
        let weights = Arc::new(());
        let (entered_tx, entered_rx) = channel();
        let (gate_tx, gate_rx) = channel();
        let mut run = TranscriptRun::default();
        run.start_with_engine(
            state,
            &egui::Context::default(),
            Some(Box::new(ControlledEngine { _weights: weights.clone(), entered: entered_tx, gate: gate_rx })),
        );
        entered_rx.recv_timeout(Duration::from_secs(10)).expect("worker entered engine");
        assert_eq!(Arc::strong_count(&weights), 2);
        // Delete 0..30_000 frames at 48 kHz while worker is running:
        // "cutme" is 12_000..24_000 (inside deleted range -> removed),
        // "kept" is 96_000..120_000 -> shifts to 66_000..90_000.
        run.record_shift(Shift::Delete(0..30_000));
        run.record_shift(Shift::Insert { at: 66_000, len: 1_000 });
        gate_tx.send(()).unwrap();

        let until = Instant::now() + Duration::from_secs(10);
        let mut delivered = None;
        while delivered.is_none() {
            assert!(Instant::now() < until, "run did not finish");
            delivered = run.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(Arc::strong_count(&weights), 1, "weights should drop as soon as worker finishes");
        let (_, transcript) = delivered.unwrap();
        assert_eq!(transcript.words.len(), 1);
        assert_eq!(transcript.words[0].text, "kept");
        assert_eq!((transcript.words[0].start, transcript.words[0].end), (67_000, 91_000));
    }

    #[test]
    fn weights_drop_when_cancelled() {
        let dir = TempDir::new("cancel-drop");
        let state = test_doc(&dir, 65);
        let weights = Arc::new(());
        let (entered_tx, entered_rx) = channel();
        let (gate_tx, gate_rx) = channel();
        let mut run = TranscriptRun::default();
        run.start_with_engine(
            state,
            &egui::Context::default(),
            Some(Box::new(ControlledEngine { _weights: weights.clone(), entered: entered_tx, gate: gate_rx })),
        );
        entered_rx.recv_timeout(Duration::from_secs(10)).expect("worker entered engine");
        run.cancel();
        gate_tx.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while Arc::strong_count(&weights) > 1 {
            assert!(Instant::now() < until, "weights did not drop after cancel");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(run.poll().is_none());
    }
}
