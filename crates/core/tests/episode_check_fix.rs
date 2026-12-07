//! K4.4, K4.5, K4.6: applying Episode Check fixes (drift, dead air, plosive, DC offset, mains hum
//! through Noise Reduction, clipping through DeClipper, true peak through lookahead-padded Dynamics
//! limiter) as single History steps with bit-identical undo.

use std::f64::consts::{FRAC_PI_4, PI};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use wavcraft_core::check::{self, Finding, Kind, fix};
use wavcraft_core::doc::edit::Crossfades;
use wavcraft_core::doc::history::History;
use wavcraft_core::doc::{Channel, DocState, Piece, SourceFormat};
use wavcraft_core::store::{BLOCK_FRAMES, Store, StoreOptions};

const RATE: u32 = 48_000;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("wavcraft-check-fix-test-{}-{name}", std::process::id()));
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

fn frame(seconds: f64) -> u64 {
    (seconds * f64::from(RATE)).round() as u64
}

fn doc_from(dir: &Path, data: &[Vec<f32>]) -> DocState {
    let s = Store::create_with(dir, StoreOptions { cache_bytes: 64 << 20, ..StoreOptions::default() }).unwrap();
    let chans =
        data.iter().map(|c| Channel::from_pieces(c.chunks(BLOCK_FRAMES).map(|b| Piece::whole(s.append(b).unwrap()).unwrap()))).collect();
    DocState::new(s, chans, RATE, SourceFormat::synthetic(RATE, data.len() as u16)).unwrap()
}

fn content(doc: &DocState) -> Vec<Vec<f32>> {
    (0..doc.channel_count())
        .map(|c| {
            let mut v = vec![0.0f32; doc.len_frames() as usize];
            assert_eq!(doc.read(c, 0, &mut v).unwrap(), v.len());
            v
        })
        .collect()
}

fn assert_bits_eq(got: &[Vec<f32>], want: &[Vec<f32>], context: &str) {
    assert_eq!(got.len(), want.len(), "{context}: channel count");
    for (c, (a, b)) in got.iter().zip(want).enumerate() {
        assert_eq!(a.len(), b.len(), "{context} ch {c}: length");
        if let Some(i) = a.iter().zip(b).position(|(x, y)| x.to_bits() != y.to_bits()) {
            panic!("{context} ch {c} differs at frame {i}: got {} ({:#x}), want {} ({:#x})", a[i], a[i].to_bits(), b[i], b[i].to_bits());
        }
    }
}

fn speechlike_for(seed: u32, f0: f64, seconds: f64, gap: f64) -> Vec<f32> {
    let mut lcg = seed;
    let total = frame(seconds) as usize;
    (0..total)
        .map(|n| {
            lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (f64::from(lcg >> 8) / f64::from(1u32 << 24) * 2.0 - 1.0) * 0.003;
            let t = n as f64 / f64::from(RATE);
            let phrase = t % 2.0;
            if gap > 0.0 && phrase >= 2.0 - gap {
                return noise as f32;
            }
            let swing = if gap == 0.0 { 0.2 } else { 0.5 };
            let denom = if gap == 0.0 { 2.0 } else { 2.0 - gap };
            let envelope = (1.0 - swing) - swing * (2.0 * PI * phrase / denom).cos();
            let phase = 2.0 * PI * f0 * t - 15.0 / 0.7 * (2.0 * PI * 0.7 * t).cos();
            let voice: f64 = (1..=8).map(|k| (f64::from(k) * phase).sin() / f64::from(k)).sum();
            (envelope * 0.12 * voice + noise) as f32
        })
        .collect()
}

fn set_noise_floor(ch: &mut [f32], seed: u32, from: f64, to: f64) {
    let mut lcg = seed;
    for x in &mut ch[frame(from) as usize..frame(to) as usize] {
        lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *x = ((f64::from(lcg >> 8) / f64::from(1u32 << 24) * 2.0 - 1.0) * 0.003) as f32;
    }
}

fn add_hum(ch: &mut [f32], hz: f64, from: f64, to: f64) {
    let first = frame(from) as usize;
    for (i, x) in ch[first..frame(to) as usize].iter_mut().enumerate() {
        let t = (first + i) as f64 / f64::from(RATE);
        let hum: f64 = (1..=5).map(|k| (if k == 1 { 0.02 } else { 0.01 }) * (2.0 * PI * hz * f64::from(k) * t).sin()).sum();
        *x += hum as f32;
    }
}

fn scan_doc(doc: &DocState) -> Vec<Finding> {
    check::scan_doc(doc, &AtomicBool::new(false), &mut |_| {}).unwrap().unwrap().findings
}

fn apply_one_no_rescan(history: &mut History, finding: &Finding, context: &str) {
    let before = content(history.current());
    let steps_before = history.steps().len();
    let suggested = fix::suggest(finding).unwrap_or_else(|| panic!("{context}: expected fix suggestion"));
    let edit = fix::apply(history.current(), &suggested, Crossfades::NONE, &AtomicBool::new(false))
        .unwrap_or_else(|e| panic!("{context}: apply failed: {e}"));
    let _ = history.push_edit(edit);
    assert_eq!(history.steps().len(), steps_before + 1, "{context}: expected 1 History step");

    let undone = history.undo().unwrap_or_else(|| panic!("{context}: undo returned None"));
    assert_bits_eq(&content(&undone), &before, context);
    history.redo().unwrap_or_else(|| panic!("{context}: redo returned None"));
}

fn apply_one_and_verify_undo(history: &mut History, finding: &Finding, context: &str) -> Vec<Finding> {
    apply_one_no_rescan(history, finding, context);
    scan_doc(history.current())
}

#[test]
fn each_fix_is_one_step_and_undo_is_bit_identical() {
    let tmp = TempDir::new("basic");
    let (mut ch0, mut ch1) = (speechlike_for(1, 120.0, 240.0, 0.0), speechlike_for(2, 150.0, 240.0, 0.0));

    // DC offset on channel 0 at 12..14 s
    for x in &mut ch0[frame(12.0) as usize..frame(14.0) as usize] {
        *x += 0.1;
    }
    // Dead air on both channels at 16..19.5 s
    ch0[frame(16.0) as usize..frame(19.5) as usize].fill(0.0);
    ch1[frame(16.0) as usize..frame(19.5) as usize].fill(0.0);
    // Plosive on channel 0 at 65.55..65.63 s
    set_noise_floor(&mut ch0, 3, 65.5, 66.0);
    for n in 0..frame(0.08) as usize {
        let t = n as f64 / f64::from(RATE);
        ch0[frame(65.55) as usize + n] += (0.3 * (-t / 0.025).exp() * (2.0 * PI * 40.0 * t).sin()) as f32;
    }
    // +9 LU drift on both channels at 101..113 s
    for ch in [&mut ch0, &mut ch1] {
        for x in &mut ch[frame(101.0) as usize..frame(113.0) as usize] {
            *x *= 2.818_383;
        }
    }

    let doc = doc_from(&tmp.0, &[ch0, ch1]);
    let mut history = History::new(doc, u64::MAX);
    let initial = scan_doc(history.current());

    // Apply same-length fixes first so DeadAir (Delete) does not shift later finding ranges.
    for kind in [Kind::DcOffset, Kind::Plosive, Kind::LoudnessDrift, Kind::DeadAir] {
        let f = initial
            .iter()
            .find(|x| x.kind == kind)
            .copied()
            .unwrap_or_else(|| panic!("expected initial {kind:?}"));
        apply_one_no_rescan(&mut history, &f, &format!("{kind:?}"));
    }
    let after = scan_doc(history.current());
    for kind in [Kind::DcOffset, Kind::Plosive, Kind::LoudnessDrift, Kind::DeadAir] {
        assert!(!after.iter().any(|x| x.kind == kind), "{kind:?} remained after fixes: {after:?}");
    }
}

#[test]
fn hum_fix_is_one_step_and_undo_is_bit_identical() {
    let tmp = TempDir::new("hum");
    let (mut ch0, ch1) = (speechlike_for(1, 120.0, 50.0, 0.5), speechlike_for(2, 150.0, 50.0, 0.5));
    add_hum(&mut ch0, 60.0, 30.0, 40.0);
    let doc = doc_from(&tmp.0, &[ch0, ch1]);
    let mut history = History::new(doc, u64::MAX);

    let hum = scan_doc(history.current())
        .into_iter()
        .find(|x| x.kind == Kind::MainsHum)
        .expect("expected 60 Hz MainsHum");
    assert_eq!(hum.value, 60.0);

    let after = apply_one_and_verify_undo(&mut history, &hum, "MainsHum");
    let remaining: Vec<_> = after.into_iter().filter(|x| x.kind == Kind::MainsHum).collect();
    assert!(remaining.is_empty(), "MainsHum remained after Noise Reduction fix: {remaining:?}");
}

#[test]
fn clipping_fix_is_one_step_and_undo_is_bit_identical() {
    let tmp = TempDir::new("clipping");
    let mut ch0 = speechlike_for(1, 120.0, 10.0, 0.5);
    let ch1 = speechlike_for(2, 150.0, 10.0, 0.5);
    // Replace 3.0..3.001 s on ch0 (one clipped positive peak of a 500 Hz sine at 1.25) so there
    // is a single Clipping finding while recording the clean unclipped reference.
    let peak_start = frame(3.0) as usize;
    let peak_len = 48usize; // one 500 Hz half-cycle at 48 kHz
    let mut unclipped = vec![0.0f32; peak_len];
    for i in 0..peak_len {
        let s = (1.25 * (PI * i as f64 / peak_len as f64).sin()) as f32;
        unclipped[i] = s;
        ch0[peak_start + i] = s.clamp(-1.0, 1.0);
    }
    // Keep surrounding 100 ms clean for least-squares fit context.
    set_noise_floor(&mut ch0, 9, 2.95, 3.0);
    set_noise_floor(&mut ch0, 10, 3.001, 3.05);
    let doc = doc_from(&tmp.0, &[ch0.clone(), ch1]);
    let mut history = History::new(doc, u64::MAX);

    let clip = scan_doc(history.current())
        .into_iter()
        .find(|x| x.kind == Kind::Clipping)
        .expect("expected Clipping finding");
    let _ = apply_one_and_verify_undo(&mut history, &clip, "Clipping");

    // Per declip.rs, DeClipper redraws the clipped flat-top smoothly (it may exceed full scale)
    // and cuts reconstruction error against the unclipped peak by > 70% while leaving outside
    // samples bit-identical.
    let fixed = content(history.current());
    let (s, e) = (clip.start as usize - peak_start, clip.end as usize - peak_start);
    let err_before: f64 = (s..e).map(|i| f64::from((ch0[peak_start + i] - unclipped[i]).abs())).sum();
    let err_after: f64 = (s..e).map(|i| f64::from((fixed[0][peak_start + i] - unclipped[i]).abs())).sum();
    assert!(err_after < err_before * 0.3, "expected >70% error drop: before={err_before}, after={err_after}");
    assert_eq!(fixed[0][peak_start - 10].to_bits(), ch0[peak_start - 10].to_bits());
}

#[test]
fn true_peak_fix_keeps_alignment_and_clears_overshoot() {
    let tmp = TempDir::new("true-peak");
    let (ch0, mut ch1) = (speechlike_for(1, 120.0, 10.0, 0.5), speechlike_for(2, 150.0, 10.0, 0.5));
    // Smoothly windowed 1 kHz sine reaching 0.98 peak on ch1 from 7.0 to 8.0 s so attack ramps gently.
    let start_f = frame(7.0) as usize;
    let len_f = frame(1.0) as usize;
    let fade = frame(0.05) as usize;
    for i in 0..len_f {
        let env = if i < fade {
            i as f64 / fade as f64
        } else if i >= len_f - fade {
            (len_f - i) as f64 / fade as f64
        } else {
            1.0
        };
        ch1[start_f + i] = (0.98 * env * (2.0 * PI * 1000.0 * i as f64 / f64::from(RATE)).sin()) as f32;
    }
    let doc = doc_from(&tmp.0, &[ch0, ch1]);
    let mut history = History::new(doc, u64::MAX);

    let tp = scan_doc(history.current())
        .into_iter()
        .find(|x| x.kind == Kind::TruePeak && x.channel == Some(1))
        .expect("expected TruePeak finding");
    let _ = apply_one_and_verify_undo(&mut history, &tp, "TruePeak");

    let fixed = content(history.current());
    let start = tp.start as usize;
    let end = tp.end as usize;
    let max_sample = fixed[1][start..end].iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    let ceil = 10f32.powf(-1.0 / 20.0);
    assert!(max_sample <= ceil + 1e-6, "sample peak {max_sample} exceeded -1.0 dBFS ceiling ({ceil})");

    // Verify lookahead padding left zero silenced frames at the start/end of the repaired range.
    assert!(fixed[1][start..start + 240].iter().any(|&v| v.abs() > 0.05), "leading 5 ms lookahead was silenced");
    assert!(fixed[1][end - 240..end].iter().any(|&v| v.abs() > 0.05), "trailing 5 ms lookahead was dropped");

    // Applying with the K5.6 headroom ceiling (-1.5 dBTP) clears every TruePeak finding inside
    // the fixed range (checking strictly inside tp.start..tp.end with Crossfades::NONE).
    history.undo().expect("undo back to original");
    let headroom_fix = fix::suggest_with_ceiling(&tp, -1.5).expect("expected headroom fix");
    let edit = fix::apply(history.current(), &headroom_fix, Crossfades::NONE, &AtomicBool::new(false)).unwrap();
    let _ = history.push_edit(edit);
    let remaining: Vec<_> = scan_doc(history.current())
        .into_iter()
        .filter(|x| x.kind == Kind::TruePeak && x.channel == Some(1) && x.start < tp.end && x.end > tp.start)
        .collect();
    assert!(remaining.is_empty(), "TruePeak remained inside fixed range after -1.5 dBTP Dynamics fix: {remaining:?}");
    let _ = FRAC_PI_4;
}
