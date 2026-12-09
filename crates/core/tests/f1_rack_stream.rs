//! F1: the Effects Rack runs real effects (F1.1 filters, F1.2 Dynamics, F1.3 refuses what cannot stream).

use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use wavcraft_core::doc::edit::{ChannelMask, Crossfades};
use wavcraft_core::doc::{Channel, DocState, Piece, SourceFormat};
use wavcraft_core::effects;
use wavcraft_core::rack::{RackConfig, RackProcessor};
use wavcraft_core::store::{BLOCK_FRAMES, Store, StoreOptions};

const RATE: u32 = 48_000;
/// 2 s: longer than one 65,536-frame chunk, so the offline run crosses a chunk join.
const FRAMES: usize = 96_000;

const CASES: [(&str, &str); 4] = [
    ("parametric_eq", "low_gain_db=6 mid1_gain_db=-9 mid2_gain_db=5 high_gain_db=-4"),
    ("high_pass", "cutoff=200 slope=24"),
    ("low_pass", "cutoff=4000 slope=24"),
    ("notch", "freq1=200 gain1=-30"),
];

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("wavcraft-f1-rack-test-{}-{name}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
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

fn doc(dir: &Path, data: &[Vec<f32>]) -> DocState {
    let s = Store::create_with(dir, StoreOptions { cache_bytes: 64 << 20, ..StoreOptions::default() }).unwrap();
    let chans = data.iter().map(|c| Channel::from_pieces(c.chunks(BLOCK_FRAMES).map(|b| Piece::whole(s.append(b).unwrap()).unwrap()))).collect();
    DocState::new(s, chans, RATE, SourceFormat::synthetic(RATE, data.len() as u16)).unwrap()
}

/// Pink noise: xorshift64 white noise through Paul Kellet's filter.
fn pink(frames: usize, seed: u64) -> Vec<f32> {
    let mut x = seed.max(1);
    let (mut b0, mut b1, mut b2) = (0.0f64, 0.0f64, 0.0f64);
    (0..frames)
        .map(|_| {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
            let w = (v >> 11) as f64 / (1u64 << 52) as f64 - 1.0;
            b0 = 0.99765 * b0 + w * 0.0990460;
            b1 = 0.96300 * b1 + w * 0.2965164;
            b2 = 0.57000 * b2 + w * 1.0526913;
            ((b0 + b1 + b2 + w * 0.1848) * 0.25) as f32
        })
        .collect()
}

fn offline(id: &str, args: &str, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
    let e = effects::find(id).unwrap();
    let params = effects::parse_params(e, args).unwrap();
    let tmp = TempDir::new(id);
    let d = doc(&tmp.0, input);
    let edit = effects::apply(e, &params, &d, 0..0, ChannelMask::ALL, Crossfades::NONE, &AtomicBool::new(false)).unwrap();
    (0..input.len())
        .map(|c| {
            let mut v = vec![0.0f32; input[c].len()];
            assert_eq!(edit.state.read(c, 0, &mut v).unwrap(), v.len());
            v
        })
        .collect()
}

fn rack_for(id: &str, args: &str) -> RackConfig {
    let e = effects::find(id).unwrap();
    let mut cfg = RackConfig::new();
    cfg.set_slot(0, id, Some(effects::parse_params(e, args).unwrap())).unwrap();
    cfg
}

fn run_blocks(rack: &mut RackProcessor, data: &mut [Vec<f32>], block: usize) {
    let frames = data[0].len();
    let mut start = 0;
    while start < frames {
        let end = (start + block).min(frames);
        let mut io: Vec<&mut [f32]> = data.iter_mut().map(|c| &mut c[start..end]).collect();
        rack.process_block(&mut io);
        start = end;
    }
}

fn through_rack(id: &str, args: &str, input: &[Vec<f32>], block: usize) -> Vec<Vec<f32>> {
    let mut rack = RackProcessor::new(&rack_for(id, args), input.len(), RATE).unwrap();
    let mut data = input.to_vec();
    run_blocks(&mut rack, &mut data, block);
    data
}

fn max_diff(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
}

#[test]
fn f1_rack_filters_match_offline_apply() {
    let input = vec![pink(FRAMES, 1)];
    for (id, args) in CASES {
        let want = offline(id, args, &input);
        for block in [64, 1024] {
            let got = through_rack(id, args, &input, block);
            assert_eq!(got[0].len(), want[0].len(), "{id} at block {block}");
            let d = max_diff(&got[0], &want[0]);
            assert!(d <= 1e-6, "{id} at block {block}: differs from effects::apply by {d}");
            let moved = max_diff(&got[0], &input[0]);
            assert!(moved > 1e-3, "{id} at block {block}: passes audio through (max change {moved})");
        }
    }
}

#[test]
fn f1_rack_filters_reset_matches_a_new_rack() {
    let warm = vec![pink(4096, 2)];
    let probe = vec![pink(FRAMES, 1)[..512].to_vec()];
    for (id, args) in CASES {
        let cfg = rack_for(id, args);
        let mut used = RackProcessor::new(&cfg, 1, RATE).unwrap();
        let mut w = warm.clone();
        run_blocks(&mut used, &mut w, 1024);
        used.reset();
        let mut after = probe.clone();
        run_blocks(&mut used, &mut after, 512);

        let mut fresh = RackProcessor::new(&cfg, 1, RATE).unwrap();
        let mut expected = probe.clone();
        run_blocks(&mut fresh, &mut expected, 512);
        assert_eq!(after, expected, "{id}: reset state differs from a new rack");
    }
}

#[test]
fn f1_rack_filters_keep_channels_apart() {
    let left = pink(FRAMES, 1);
    let stereo = vec![left.clone(), vec![0.0f32; FRAMES]];
    for (id, args) in CASES {
        let got = through_rack(id, args, &stereo, 1024);
        assert!(got[1].iter().all(|&v| v == 0.0), "{id}: the silent channel picked up signal");
        let want = offline(id, args, std::slice::from_ref(&left));
        let d = max_diff(&got[0], &want[0]);
        assert!(d <= 1e-6, "{id}: left channel differs from the mono result by {d}");
    }
}

/// A 440 Hz sine of amplitude `amp`.
fn sine(amp: f64, frames: usize) -> Vec<f32> {
    (0..frames).map(|n| (amp * (TAU * 440.0 * n as f64 / f64::from(RATE)).sin()) as f32).collect()
}

/// 1 s at -6 dBFS, then 1 s at -40 dBFS.
fn burst() -> Vec<f32> {
    let mut x = sine(10f64.powf(-6.0 / 20.0), 48_000);
    x.extend(sine(10f64.powf(-40.0 / 20.0), 48_000));
    x
}

#[test]
fn f1_rack_dynamics_matches_offline_apply() {
    let input = vec![burst()];
    // The expander, compressor and limiter on (Audition's sections are off by default).
    const ON: &str =
        "comp_on=on expand_on=on limit_on=on gate_db=-60 expand_ratio=2 comp_ratio=3 knee_db=6 attack_ms=5 release_ms=100 limit_release_ms=100";
    for extra in ["lookahead_ms=0", "lookahead_ms=3 attack_ms=2 release_ms=30 makeup_db=3"] {
        let args = &format!("{ON} {extra}");
        let want = offline("dynamics", args, &input);
        for block in [64, 1024] {
            let got = through_rack("dynamics", args, &input, block);
            assert!(got[0].iter().all(|v| v.is_finite()), "{args}, block {block}: the rack gave a non-finite sample");
            let d = max_diff(&got[0], &want[0]);
            assert!(d <= 1e-6, "{args}, block {block}: worst difference from effects::apply {d}");
            let peak = got[0][24_000..48_000].iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak < 0.45, "{args}, block {block}: the rack passed the audio through (peak {peak})");
        }
    }
}

#[test]
fn f1_rack_dynamics_reset_matches_a_new_rack() {
    let cfg = rack_for("dynamics", "lookahead_ms=3");
    let quiet = vec![sine(10f64.powf(-40.0 / 20.0), 2_048)];
    let mut used = RackProcessor::new(&cfg, 1, RATE).unwrap();
    let mut loud = vec![sine(10f64.powf(-6.0 / 20.0), 48_000)];
    run_blocks(&mut used, &mut loud, 1024);
    used.reset();
    let mut after = quiet.clone();
    run_blocks(&mut used, &mut after, 1024);
    assert_ne!(after, quiet, "the rack passed the audio through");
    // 3 ms at 48 kHz is 144 frames of delay line, which reset must have cleared.
    assert!(after[0][..144].iter().all(|v| *v == 0.0), "the delay line was not cleared");

    let mut fresh = RackProcessor::new(&cfg, 1, RATE).unwrap();
    let mut expected = quiet.clone();
    run_blocks(&mut fresh, &mut expected, 1024);
    assert_eq!(after, expected, "reset state differs from a new rack");
}

#[test]
fn f1_open_stream_refuses_effects_that_cannot_stream() {
    for id in effects::NO_STREAM {
        let e = effects::find(id).unwrap();
        match effects::open_stream(e, &effects::parse_params(e, "").unwrap(), 1, RATE) {
            Ok(_) => panic!("{id} opened a stream"),
            Err(m) => assert!(m.contains("cannot run in the Effects Rack"), "{id}: {m}"),
        }
    }
    let n = effects::find("normalize").unwrap();
    assert!(effects::open_stream(n, &effects::parse_params(n, "").unwrap(), 1, RATE).is_err());
    for id in ["invert", "gain", "dynamics", "parametric_eq"] {
        let e = effects::find(id).unwrap();
        assert!(effects::open_stream(e, &effects::parse_params(e, "").unwrap(), 1, RATE).is_ok(), "{id}");
    }
    assert!(RackProcessor::new(&rack_for("normalize", ""), 1, RATE).is_err());
}

/// Settings that make each slot effect change the audio. Six of them pass audio through at
/// their defaults (Gain, Parametric EQ, Amplify, Channel Mixer, and Dynamics and Guitar Suite,
/// whose sections are all off or bypassed), so they get a setting that changes it. Channel Mixer needs two channels: with one it passes audio through by design.
fn slot_args(id: &str) -> &'static str {
    match id {
        "gain" => "gain_db=-6",
        "parametric_eq" => "mid1_gain_db=6",
        "amplify" => "left_db=3",
        "channel_mixer" => "l_from_r=50",
        "dynamics" => "comp_on=on comp_ratio=3",
        "guitar_suite" => "dist_bypass=off dist_amount=50",
        _ => "",
    }
}

#[test]
fn f1_every_slot_menu_effect_changes_audio_like_offline() {
    let list: Vec<_> = effects::listed(false).map(|(_, e)| e).filter(|e| effects::can_stream(*e)).collect();
    assert!(list.len() >= 10, "{}", list.len());
    let mono = vec![pink(48_000, 1)];
    let stereo = vec![pink(48_000, 1), pink(48_000, 2)];
    for e in list {
        let id = e.id();
        let args = slot_args(id);
        let input = if id == "channel_mixer" { &stereo } else { &mono };
        let want = offline(id, args, input);
        let got = through_rack(id, args, input, 1024);
        for (c, ch) in got.iter().enumerate() {
            assert!(ch.iter().all(|v| v.is_finite()), "{id}: channel {c} has a non-finite sample");
        }
        for c in 0..got.len() {
            let d = max_diff(&got[c], &want[c]);
            assert!(d <= 1e-6, "{id} {args:?}: channel {c} differs from effects::apply by {d}");
        }
        let moved = max_diff(&got[0], &input[0]);
        assert!(moved > 1e-3, "{id} {args:?}: passes audio through (max change {moved})");
        if id == "invert" {
            assert!((0..100).all(|i| got[0][i] == -input[0][i]), "invert does not negate");
        }
    }
}

#[test]
fn f1_rack_dynamics_does_not_allocate_on_wrong_channel_count() {
    // A test cannot count allocations; the check is the behaviour: a wrong channel count is
    // copied through, and the stream never builds an error for it.
    let e = effects::find("dynamics").unwrap();
    let mut s = effects::open_stream(e, &effects::parse_params(e, "").unwrap(), 1, RATE).unwrap();
    let a = vec![0.25f32; 256];
    let mut o1 = vec![0.0f32; 256];
    let mut o2 = vec![0.0f32; 256];
    s.process_block(&[&a, &a], &mut [&mut o1, &mut o2]);
    assert_eq!(o1, a);
    assert_eq!(o2, a);
    // One input, two outputs: the output count is wrong too, and o1 must still be the input.
    let mut p1 = vec![0.0f32; 256];
    let mut p2 = vec![0.0f32; 256];
    s.process_block(&[&a], &mut [&mut p1, &mut p2]);
    assert_eq!(p1, a);
}
