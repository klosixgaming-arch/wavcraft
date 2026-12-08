//! Issue #1676 (M2.6): 3-hour Episode Map build and incremental rebuild benchmark.
//!
//! Run manually in release mode:
//!   cargo test -p wavcraft-testkit --release --test m2_episode_map_bench -- --ignored --nocapture

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use wavcraft_core::Document;
use wavcraft_core::doc::edit::{self, ChannelMask, Crossfades};
use wavcraft_core::episode_map::{self, Class};
use wavcraft_core::io::OpenOptions;
use wavcraft_testkit::{KitOptions, LONG, write_kit};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("wavcraft-m2-bench-{}-{name}", std::process::id()));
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

fn build_episode_map(doc: &Document, cols: usize) -> Vec<Class> {
    let frames = doc.frames();
    let channels = doc.channels();
    let mut merged = vec![(0.0f32, 0.0f32); cols];
    for ch in 0..channels {
        for (dst, (lo, hi)) in merged.iter_mut().zip(doc.waveform_columns(ch, 0.0, frames as f64, cols)) {
            dst.0 = dst.0.min(lo);
            dst.1 = dst.1.max(hi);
        }
    }
    episode_map::columns(&merged)
}

#[test]
#[ignore]
fn episode_map_3h_build_and_rebuild_times() {
    const COLS: usize = 1920;
    const DELETE_FRAMES: u64 = 10 * 48_000;

    let kit_dir = TempDir::new("kit");
    let sessions_dir = TempDir::new("sessions");
    write_kit(&kit_dir.0, &KitOptions { long: true, ..KitOptions::default() }).expect("write 3h kit");
    let wav = kit_dir.0.join(LONG);

    let open_t0 = Instant::now();
    let opts = OpenOptions { sessions_root: Some(sessions_dir.0.clone()), ..OpenOptions::default() };
    let opened = Document::open_in(&wav, &opts, &mut |_| {}, &AtomicBool::new(false)).expect("open 3h kit wav");
    let open_ms = open_t0.elapsed().as_secs_f64() * 1000.0;
    let frames_before = opened.state.len_frames();
    assert_eq!(frames_before, 3 * 3600 * 48_000);

    // Measure full peak overview + 1920-column Episode Map build from the opened store.
    let build_t0 = Instant::now();
    let doc = Document::from_state(wav.clone(), opened.state.clone()).expect("build peaks from state");
    let classes_before = build_episode_map(&doc, COLS);
    let build_ms = build_t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(classes_before.len(), COLS);

    // Delete 10 seconds in the middle, then measure incremental peak + Episode Map rebuild.
    let mid = frames_before / 2;
    let edited = edit::delete(&doc.state, mid..mid + DELETE_FRAMES, ChannelMask::ALL, Crossfades::NONE).expect("delete 10s");
    let rebuild_t0 = Instant::now();
    let updated = doc.after_step(edited.state).expect("incremental peaks after delete");
    let classes_after = build_episode_map(&updated, COLS);
    let rebuild_ms = rebuild_t0.elapsed().as_secs_f64() * 1000.0;
    let frames_after = updated.state.len_frames();
    assert_eq!(classes_after.len(), COLS);
    assert_eq!(frames_after, frames_before - DELETE_FRAMES);

    println!(
        "episode_map_3h: open_ms={open_ms:.2} build_ms={build_ms:.2} rebuild_ms={rebuild_ms:.2} cols={COLS} frames_before={frames_before} frames_after={frames_after}"
    );
    assert!(build_ms < 2000.0, "Episode Map build {build_ms:.2} ms exceeded 2000 ms budget");
    assert!(rebuild_ms < 500.0, "Episode Map rebuild {rebuild_ms:.2} ms exceeded 500 ms budget");
}
