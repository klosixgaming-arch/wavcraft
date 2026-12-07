//! K5.6: `check::verify_export` stream-decodes exported MP3 files and checks integrated LUFS
//! against the target and decoded true peak against post-MP3 overshoot (-0.8 dBTP warning).

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use wavcraft_core::check;
use wavcraft_core::doc::{Channel, DocState, Piece, SourceFormat};
use wavcraft_core::match_loudness::{self, MatchTo, Target};
use wavcraft_core::mp3_options::Mp3Options;
use wavcraft_core::save::save_mp3;
use wavcraft_core::store::{BLOCK_FRAMES, Store, StoreOptions};

const RATE: u32 = 44_100;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("wavcraft-verify-export-test-{}-{name}", std::process::id()));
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

fn doc_from(dir: &Path, data: &[Vec<f32>]) -> DocState {
    let s = Store::create_with(dir, StoreOptions { cache_bytes: 64 << 20, ..StoreOptions::default() }).unwrap();
    let chans =
        data.iter().map(|c| Channel::from_pieces(c.chunks(BLOCK_FRAMES).map(|b| Piece::whole(s.append(b).unwrap()).unwrap()))).collect();
    DocState::new(s, chans, RATE, SourceFormat::synthetic(RATE, data.len() as u16)).unwrap()
}

/// Stereo speech-like signal (multi-harmonic cadence + transient crests) for 8 seconds.
fn speechlike_stereo(seconds: f64) -> Vec<Vec<f32>> {
    let total = (seconds * f64::from(RATE)).round() as usize;
    let build = |seed: u32, f0: f64| -> Vec<f32> {
        let mut lcg = seed;
        (0..total)
            .map(|n| {
                lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (f64::from(lcg >> 8) / f64::from(1u32 << 24) * 2.0 - 1.0) * 0.002;
                let t = n as f64 / f64::from(RATE);
                let env = 0.55 + 0.45 * (2.0 * PI * 1.4 * t).sin();
                let crest = if (n % 2205) < 40 { 2.2 } else { 1.0 };
                let phase = 2.0 * PI * f0 * t;
                let voice: f64 = (1..=6).map(|k| (f64::from(k) * phase).sin() / f64::from(k)).sum();
                (env * crest * 0.08 * voice + noise) as f32
            })
            .collect()
    };
    vec![build(11, 130.0), build(29, 130.0)]
}

fn matched_doc(dir: &Path, ceiling_dbtp: f64) -> DocState {
    let doc = doc_from(&dir.join("store"), &speechlike_stereo(8.0));
    let target = Target {
        match_to: MatchTo::Bs1770,
        lufs: -16.0,
        tolerance_lu: 0.05,
        max_true_peak_dbtp: ceiling_dbtp,
        limit: true,
        look_ahead_ms: 5.0,
        release_ms: 50.0,
    };
    match_loudness::run(&doc, &target, None, &AtomicBool::new(false), &mut |_| {}).unwrap().edit.state
}

#[test]
fn verify_export_accepts_headroom_mp3_at_128_and_192_kbps() {
    let tmp = TempDir::new("headroom");
    let doc = matched_doc(&tmp.0, -1.5);
    for (name, bitrate_kbps) in [("out-128.mp3", 128u32), ("out-192.mp3", 192u32)] {
        let mp3 = tmp.0.join(name);
        let opts = Mp3Options { bitrate_kbps, ..Mp3Options::default() };
        save_mp3(&doc, &mp3, opts, &mut |_| {}).unwrap();

        let v = check::verify_export(&mp3).unwrap();
        assert_eq!(v.channels, 2);
        assert_eq!(v.sample_rate, RATE);
        assert!(v.frames > 0);
        assert!(v.lufs_ok, "{name}: LUFS {} vs target {}", v.integrated_lufs, v.target_lufs);
        assert!(v.peak_ok, "{name}: peak {} dBTP exceeded -0.8 dBTP", v.true_peak_dbtp);
        assert!(v.pass, "{name}: expected pass, got {v:?}");
        assert!(v.warning.is_none());
        let line = v.control_line();
        assert!(line.starts_with("OK lufs=") && line.contains("peak=") && line.ends_with("pass=1"), "{line}");
    }
}

#[test]
fn verify_export_flags_post_mp3_true_peak_overshoot_and_suggests_headroom() {
    let tmp = TempDir::new("overshoot");
    // Construct a -16 LUFS stereo speech-like signal whose short crest transients hit ~-0.95 dBTP
    // in PCM so lossy 128 kbps MP3 quantization pushes the decoded true peak above -0.8 dBTP.
    let mut stereo = speechlike_stereo(8.0);
    for ch in &mut stereo {
        for (n, sample) in ch.iter_mut().enumerate() {
            let period = n % RATE as usize;
            if (20_000..20_400).contains(&period) {
                let phase = std::f64::consts::FRAC_PI_4 + (n as f64) * std::f64::consts::FRAC_PI_2;
                *sample = (0.91 * phase.sin()) as f32;
            }
        }
    }
    let doc = doc_from(&tmp.0.join("store-hot"), &stereo);
    let mp3 = tmp.0.join("hot-128.mp3");
    save_mp3(&doc, &mp3, Mp3Options { bitrate_kbps: 128, ..Mp3Options::default() }, &mut |_| {}).unwrap();

    let v = check::verify_export(&mp3).unwrap();
    assert!(!v.peak_ok, "expected overshoot above -0.8 dBTP, got {} dBTP", v.true_peak_dbtp);
    assert!(!v.pass);
    assert!(
        v.warning.as_deref().is_some_and(|w| w.contains("-1.5 dBTP")),
        "expected -1.5 dBTP suggestion, got {:?}",
        v.warning
    );
    let line = v.control_line();
    assert!(line.ends_with("pass=0"), "{line}");
}
