//! The factory presets of each effect dialog's Presets menu: Audition 2025's preset names, with
//! the values its dialog shows after loading each one (read off the dialogs on 2026-12-09), set
//! on this effect's own settings. `(Default)` is always first and is the effect's defaults.
//!
//! A preset names only the settings it changes ([`preset`] starts from the defaults), so adding
//! a setting to an effect leaves its presets as they were. Controls WavCraft does not have
//! (Audition's Graphic Equalizer Accuracy, the Pitch Shifter's splicing settings) are left out.

use super::{Effect, ParametricEq, find, notch, parametric_eq_factory_presets};

/// The name of the defaults entry, as Audition writes it.
pub const DEFAULT: &str = "(Default)";

/// One preset: `name` and the values of `effect` with `set` (setting id, value) changed from the
/// defaults. An unknown setting id is a programming error caught by the tests.
fn preset(effect: &dyn Effect, name: &'static str, set: &[(&str, f64)]) -> (&'static str, Vec<f64>) {
    let descs = effect.parameters();
    let mut values: Vec<f64> = descs.iter().map(|d| d.default).collect();
    for (id, v) in set {
        if let Some(i) = descs.iter().position(|d| d.id == *id) {
            values[i] = *v;
        }
    }
    (name, values)
}

/// Graphic Equalizer (10 Bands): the ten band gains, Range and Gain.
fn geq(effect: &dyn Effect, name: &'static str, bands: [f64; 10], range: f64, gain: f64) -> (&'static str, Vec<f64>) {
    const IDS: [&str; 10] = ["g01_db", "g02_db", "g03_db", "g04_db", "g05_db", "g06_db", "g07_db", "g08_db", "g09_db", "g10_db"];
    let mut set: Vec<(&str, f64)> = IDS.iter().copied().zip(bands).collect();
    set.extend([("bands", 0.0), ("range_db", range), ("master_db", gain)]);
    preset(effect, name, &set)
}

/// Notch Filter: six notches (frequency, gain, enabled), Notch Width, Ultra Quiet and the fixed
/// gain when "Fix Gain to" is on.
#[allow(clippy::too_many_arguments)]
fn notch_preset(
    effect: &dyn Effect,
    name: &'static str,
    freqs: [f64; 6],
    gains: [f64; 6],
    on: [bool; 6],
    width: f64,
    quiet: bool,
    fix: Option<f64>,
) -> (&'static str, Vec<f64>) {
    let (_, mut v) = preset(effect, name, &[]);
    for n in 0..6 {
        let at = n * notch::STRIDE;
        v[at] = freqs[n];
        v[at + 1] = gains[n];
        v[at + 2] = if on[n] { 1.0 } else { 0.0 };
    }
    v[notch::WIDTH] = width;
    v[notch::ULTRA_QUIET] = if quiet { 1.0 } else { 0.0 };
    v[notch::FIX_GAIN] = if fix.is_some() { 1.0 } else { 0.0 };
    v[notch::FIX_GAIN_DB] = fix.unwrap_or(30.0);
    (name, v)
}

/// The factory presets for the effect `id`, `(Default)` first. An effect without any lists only
/// `(Default)`; an unknown id lists nothing.
pub fn factory_presets(id: &str) -> Vec<(&'static str, Vec<f64>)> {
    let Some(e) = find(id) else { return Vec::new() };
    let mut out = vec![preset(e, DEFAULT, &[])];
    match id {
        "amplify" => {
            for (name, db) in [
                ("+10dB Boost", 10.0),
                ("+1dB Boost", 1.0),
                ("+3dB Boost", 3.0),
                ("+6dB Boost", 6.0),
                ("-10dB Cut", -10.0),
                ("-1dB Cut", -1.0),
                ("-3dB Cut", -3.0),
                ("-6dB Cut", -6.0),
            ] {
                out.push(preset(e, name, &[("left_db", db), ("right_db", db), ("link", 1.0)]));
            }
        }
        "channel_mixer" => {
            const H: f64 = 70.71;
            for (name, ll, lr, rl, rr) in [
                ("All Channels 50%", 50.0, 50.0, 50.0, 50.0),
                ("Downmix to 1/0 (Mono)", H, H, 0.0, 0.0),
                ("Fill Left with Right", 0.0, 100.0, 0.0, 100.0),
                ("Fill Right with Left", 100.0, 0.0, 100.0, 0.0),
                ("Mid/Side to Stereo", H, H, H, -H),
                ("Stereo to Mid/Side", H, H, H, -H),
                ("Swap Left & Right", 0.0, 100.0, 100.0, 0.0),
            ] {
                out.push(preset(e, name, &[("l_from_l", ll), ("l_from_r", lr), ("r_from_l", rl), ("r_from_r", rr)]));
            }
        }
        "deesser" => {
            // Mode: 0 Multiband, 1 Broadband.
            for (name, mode, thr, center, bw) in [
                ("4410 - 6100 Hz Ducking", 1.0, -30.0, 5400.0, 1400.0),
                ("4410 - 7000 Hz DeEsser", 0.0, -30.0, 5500.0, 2900.0),
                ("High Voice DeEsser", 0.0, -20.0, 2300.0, 2000.0),
                ("High Voice DeSher", 0.0, -24.0, 5000.0, 5000.0),
                ("Low Voice DeEsser", 0.0, -24.0, 4700.0, 3000.0),
                ("Low Voice DeSher", 0.0, -20.0, 3400.0, 4000.0),
                ("Reduce High-hat bleed", 0.0, -30.0, 7700.0, 7500.0),
            ] {
                out.push(preset(e, name, &[("mode", mode), ("threshold_db", thr), ("frequency_hz", center), ("bandwidth_hz", bw)]));
            }
        }
        "graphic_eq" => {
            out = vec![geq(e, DEFAULT, [0.0; 10], 48.0, 0.0)];
            for (name, bands, range, gain) in [
                ("1965", [-6.0, -17.2, -6.0, 0.0, -3.6, 9.2, 1.2, 9.2, 3.6, -5.2], 36.0, -5.0),
                ("1965 - Part 2", [-18.0, -14.4, 0.0, 0.0, -3.6, 9.2, 1.2, 9.2, 3.6, -5.2], 36.0, -5.0),
                ("Lo-Fidelity", [-15.1, -9.4, 0.0, 2.3, -2.0, 4.3, 4.3, -2.3, -4.6, -8.9], 48.0, 0.0),
                ("Musical Presence", [0.0, 0.0, 0.0, 0.0, 0.0, 2.5, 5.0, 2.5, 0.0, 0.0], 36.0, 0.0),
                ("Notch Every Two Octaves", [-18.0, 18.0, 18.0, 18.0, -18.0, 18.0, -18.0, 18.0, -18.0, 18.0], 36.0, -18.0),
                ("Quick Hi-Pass Filter", [-60.0, -60.0, -60.0, -60.0, -60.0, 0.0, 0.0, 0.0, 0.0, 0.0], 120.0, 0.0),
                ("Quick Low-Pass Filter", [0.0, 0.0, 0.0, 0.0, 0.0, -60.0, -60.0, -60.0, -60.0, -60.0], 120.0, 0.0),
                ("Rattle The Trunk (Be Careful)", [18.0, 18.0, 9.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 36.0, 0.0),
                ("Simple Bass Cut", [-4.0, -3.0, -2.0, -2.0, -2.0, 0.0, 0.0, 0.0, 0.0, 0.0], 36.0, 0.0),
                ("Simple Bass Lift", [6.0, 6.0, 3.0, 3.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0], 36.0, 0.0),
                ("Simple High Cut", [0.0, 0.0, 0.0, 0.0, 0.0, -2.0, -2.0, -3.0, -3.0, -3.0], 36.0, 0.0),
                ("Simple High Lift", [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 2.0, 3.0, 4.0], 36.0, 0.0),
                ("Vocal Presence - Boost", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 6.5, 0.0, 0.0, 0.0], 36.0, 0.0),
                ("Vocal Presence - Cut", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -6.5, 0.0, 0.0, 0.0], 36.0, 0.0),
            ] {
                out.push(geq(e, name, bands, range, gain));
            }
        }
        "pitch_shift" => {
            for (name, st, cents) in [("Angry Gerbil", 12.0, 0.0), ("Deathly Ill", -1.0, 0.0), ("Stretch", -9.0, 40.0), ("The Dark Lord", -12.0, 0.0)]
            {
                out.push(preset(e, name, &[("semitones", st), ("cents", cents)]));
            }
        }
        "notch" => {
            // Frequencies, gains, enabled, Notch Width (0 Narrow, 1 Very Narrow, 2 Super Narrow),
            // Ultra Quiet and "Fix Gain to". A fixed-gain preset's own gains are its fixed gain.
            #[allow(clippy::type_complexity)]
            let list: [(&'static str, [f64; 6], [f64; 6], [bool; 6], f64, bool, Option<f64>); 27] = [
                (
                    "100 Hz Elimination",
                    [100.0, 180.0, 300.0, 420.0, 540.0, 660.0],
                    [-96.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                    [true, false, false, false, false, false],
                    2.0,
                    true,
                    None,
                ),
                (
                    "200 Hz and Harmonics (Heavy)",
                    [200.0, 400.0, 600.0, 800.0, 1000.0, 1200.0],
                    [-40.0, -32.0, -24.0, -16.0, -8.0, -4.0],
                    [true; 6],
                    1.0,
                    true,
                    None,
                ),
                (
                    "200 Hz and Octaves",
                    [200.0, 400.0, 800.0, 1600.0, 3200.0, 6400.0],
                    [-40.0, -32.0, -24.0, -20.0, -16.0, -12.0],
                    [true; 6],
                    0.0,
                    true,
                    None,
                ),
                (
                    "400 Hz and Harmonics (Heavy)",
                    [400.0, 800.0, 1200.0, 1600.0, 2000.0, 2400.0],
                    [-40.0, -32.0, -24.0, -16.0, -8.0, -4.0],
                    [true; 6],
                    1.0,
                    true,
                    None,
                ),
                (
                    "400 Hz and Octaves",
                    [400.0, 800.0, 1600.0, 3200.0, 6400.0, 12800.0],
                    [-40.0, -32.0, -24.0, -20.0, -16.0, -12.0],
                    [true; 6],
                    0.0,
                    true,
                    None,
                ),
                (
                    "50 Hz and Harmonics (Heavy)",
                    [50.0, 150.0, 250.0, 350.0, 450.0, 550.0],
                    [-40.0, -32.0, -24.0, -16.0, -8.0, -4.0],
                    [true; 6],
                    2.0,
                    true,
                    None,
                ),
                (
                    "50 Hz and Harmonics Removal",
                    [50.0, 150.0, 250.0, 350.0, 450.0, 550.0],
                    [-25.0, -18.0, -12.0, -8.0, -3.0, -2.0],
                    [true; 6],
                    1.0,
                    true,
                    None,
                ),
                (
                    "50 Hz and Lower Harmonics",
                    [50.0, 100.0, 150.0, 200.0, 250.0, 300.0],
                    [-40.0, -32.0, -24.0, -20.0, -16.0, -12.0],
                    [true; 6],
                    1.0,
                    true,
                    None,
                ),
                (
                    "50 Hz and Octaves",
                    [50.0, 100.0, 200.0, 400.0, 800.0, 1600.0],
                    [-40.0, -32.0, -24.0, -20.0, -16.0, -12.0],
                    [true; 6],
                    0.0,
                    true,
                    None,
                ),
                (
                    "60 Hz and Harmonics (Heavy)",
                    [60.0, 180.0, 300.0, 420.0, 540.0, 660.0],
                    [-40.0, -32.0, -24.0, -16.0, -8.0, -4.0],
                    [true; 6],
                    2.0,
                    true,
                    None,
                ),
                (
                    "60 Hz and Harmonics Removal",
                    [60.0, 180.0, 300.0, 420.0, 540.0, 660.0],
                    [-25.0, -18.0, -12.0, -8.0, -3.0, -2.0],
                    [true; 6],
                    1.0,
                    false,
                    None,
                ),
                (
                    "60 Hz and Lower Harmonics",
                    [60.0, 120.0, 180.0, 240.0, 300.0, 360.0],
                    [-40.0, -32.0, -24.0, -20.0, -16.0, -12.0],
                    [true; 6],
                    1.0,
                    true,
                    None,
                ),
                (
                    "60 Hz and Octaves",
                    [60.0, 120.0, 240.0, 480.0, 960.0, 1920.0],
                    [-40.0, -32.0, -24.0, -20.0, -16.0, -12.0],
                    [true; 6],
                    0.0,
                    true,
                    None,
                ),
                ("A's and E's", [220.0, 329.6, 440.0, 659.2, 880.0, 1318.4], [24.0; 6], [true; 6], 0.0, true, Some(24.0)),
                ("C Major Chord", [130.8, 329.6, 392.0, 523.3, 659.3, 784.0], [24.0; 6], [true; 6], 0.0, true, Some(24.0)),
                (
                    "DTMF Lower Tones Removal",
                    [697.0, 770.0, 852.0, 941.0, 1209.0, 1336.0],
                    [-24.0; 6],
                    [true, true, true, true, false, false],
                    1.0,
                    true,
                    Some(-24.0),
                ),
                (
                    "DTMF Upper Tones Removal",
                    [852.0, 941.0, 1209.0, 1336.0, 1477.0, 1633.0],
                    [-24.0; 6],
                    [false, false, true, true, true, true],
                    1.0,
                    true,
                    Some(-24.0),
                ),
                ("Dreamy", [261.6, 293.7, 329.6, 370.0, 415.3, 466.2], [24.0; 6], [true; 6], 0.0, true, Some(24.0)),
                ("E Minor Chord", [164.8, 392.0, 493.9, 659.3, 784.0, 987.8], [24.0; 6], [true; 6], 0.0, true, Some(24.0)),
                ("Ice Cream Truck", [1000.0, 1333.0, 1500.0, 2000.0, 2666.0, 3000.0], [25.0; 6], [true; 6], 2.0, false, Some(25.0)),
                ("Minor Thirds from C", [261.6, 311.1, 370.0, 440.0, 523.3, 622.3], [24.0; 6], [true; 6], 0.0, true, Some(24.0)),
                (
                    "Reduce High Freq Timecode Bleed",
                    [11000.0, 12000.0, 13000.0, 15800.0, 16800.0, 17800.0],
                    [-40.0; 6],
                    [true; 6],
                    0.0,
                    true,
                    Some(-40.0),
                ),
                ("Reduce Low Freq Timecode Bleed", [1400.0, 2400.0, 3400.0, 6200.0, 7200.0, 8200.0], [-40.0; 6], [true; 6], 0.0, true, Some(-40.0)),
                (
                    "Sibilance Softener (DeEsser)",
                    [5800.0, 6000.0, 6300.0, 6500.0, 7000.0, 8000.0],
                    [-30.0, -30.0, -30.0, -15.0, -15.0, -15.0],
                    [true, true, true, true, false, false],
                    0.0,
                    true,
                    None,
                ),
                ("Weaponized Dissonance", [80.0, 300.0, 500.0, 1000.0, 3000.0, 6000.0], [40.0; 6], [true; 6], 0.0, true, Some(40.0)),
                ("Whole Tone Scale from C", [261.6, 293.7, 329.6, 370.0, 415.3, 466.2], [24.0; 6], [true; 6], 0.0, true, Some(24.0)),
                ("Whole Tone Scale from C Sharp", [277.2, 311.1, 349.2, 392.0, 440.0, 493.9], [24.0; 6], [true; 6], 0.0, true, Some(24.0)),
            ];
            for (name, f, g, on, width, quiet, fix) in list {
                out.push(notch_preset(e, name, f, g, on, width, quiet, fix));
            }
        }
        "delay" => {
            // Left time, mix, invert; right time, mix, invert. "Bounce" and "Slap Back" load the
            // defaults in Audition too.
            for (name, l, lm, li, r, rm, ri) in [
                ("100ms Delay on Left", 100.0, 50.0, 0.0, 0.0, 50.0, 0.0),
                ("Bounce", 120.0, 75.0, 0.0, 180.0, 65.0, 0.0),
                ("Dueling Drunk Drummers", -482.0, 43.0, 1.0, 284.0, 57.0, 0.0),
                ("Mono Repeater", 120.0, 65.0, 0.0, 0.0, 100.0, 0.0),
                ("Out of Time", -500.0, 75.0, 0.0, 333.0, 65.0, 0.0),
                ("Rich Double", 60.0, 75.0, 0.0, 65.0, 65.0, 0.0),
                ("Rockabilly", 150.0, 50.0, 0.0, 150.0, 50.0, 0.0),
                ("Room Ambience", 110.0, 24.0, 0.0, 126.7, 23.0, 0.0),
                ("Slap Back", 120.0, 75.0, 0.0, 180.0, 65.0, 0.0),
                ("Spatial Echo", -200.0, 60.0, 0.0, 200.0, 60.0, 0.0),
                ("Stutter", 75.0, 75.0, 0.0, 75.0, 65.0, 0.0),
                ("Tape Slap", -200.0, 80.0, 0.0, 200.0, 80.0, 0.0),
                ("Wide Max Delay", -500.0, 50.0, 1.0, 500.0, 50.0, 0.0),
            ] {
                let set = [("left_ms", l), ("left_mix", lm), ("left_invert", li), ("right_ms", r), ("right_mix", rm), ("right_invert", ri)];
                out.push(preset(e, name, &set));
            }
        }
        "speech_leveler" => {
            // Target, Leveling Amount, Target Dynamic Range, Boost Low Signals, Compressor and its
            // threshold, Noise Gate and its offset.
            for (name, target, amount, range, comp, thr, gate) in [
                ("Careful", -18.0, 50.0, 60.0, 1.0, -1.0, 0.0),
                ("Medium", -18.0, 80.0, 45.0, 1.0, -3.0, 1.0),
                ("Soft", -18.0, 50.0, 45.0, 1.0, -1.0, 1.0),
                ("Strong", -18.0, 100.0, 45.0, 1.0, -9.0, 1.0),
            ] {
                let set = [
                    ("target_db", target),
                    ("amount", amount),
                    ("dynamic_range_db", range),
                    ("boost_low", 0.0),
                    ("compressor", comp),
                    ("comp_threshold_db", thr),
                    ("noise_gate", gate),
                    ("gate_offset_db", 15.0),
                ];
                out.push(preset(e, name, &set));
            }
        }
        "dynamics" => {
            // AutoGate (on, threshold, attack, release, hold), Compressor (on, threshold, ratio,
            // attack, release, makeup), Expander (on, threshold, ratio), Limiter (on, threshold,
            // release). "Soft Clip" loads the defaults in Audition too.
            #[allow(clippy::type_complexity)]
            let list: [(&'static str, [f64; 5], [f64; 6], [f64; 3], [f64; 3]); 10] = [
                ("All Dynamics Active", [1.0, -27.5, 1.0, 125.0, 11.1], [1.0, -20.0, 1.0, 1.0, 50.0, 5.8], [1.0, -20.0, 2.8], [1.0, -20.0, 71.1]),
                ("AutoGate", [1.0, -11.2, 1.0, 86.7, 1.0], [0.0, -20.0, 1.0, 1.0, 50.0, 0.0], [0.0, -20.0, 1.0], [0.0, -1.0, 50.0]),
                ("Expand", [0.0, -20.0, 1.0, 100.0, 1.0], [0.0, -20.0, 1.0, 1.0, 50.0, 0.0], [1.0, -20.0, 2.5], [0.0, -1.0, 50.0]),
                ("Hard Compression", [0.0, -20.0, 1.0, 86.7, 1.0], [1.0, -48.7, 3.0, 0.7, 50.0, 19.1], [0.0, -20.0, 2.5], [0.0, -1.0, 50.0]),
                ("Hard Limiting", [0.0, -20.0, 1.0, 100.0, 1.0], [0.0, -20.0, 1.0, 1.0, 50.0, 0.0], [0.0, -20.0, 1.0], [1.0, -30.9, 173.3]),
                ("Limiting", [0.0, -20.0, 1.0, 100.0, 1.0], [0.0, -20.0, 1.0, 1.0, 50.0, 0.0], [0.0, -20.0, 1.0], [1.0, -11.6, 73.5]),
                ("Medium Compression", [0.0, -20.0, 1.0, 100.0, 1.0], [1.0, -48.2, 2.2, 1.0, 50.0, 11.7], [0.0, -20.0, 1.0], [0.0, -1.0, 50.0]),
                ("Noise Gate", [1.0, -23.1, 4.3, 86.7, 1.0], [0.0, -20.0, 1.0, 1.0, 50.0, 0.0], [0.0, -20.0, 2.5], [0.0, -1.0, 50.0]),
                ("Soft Clip", [0.0, -20.0, 1.0, 100.0, 1.0], [0.0, -20.0, 1.0, 1.0, 50.0, 0.0], [0.0, -20.0, 1.0], [0.0, -1.0, 50.0]),
                ("Soft Compression", [0.0, -60.0, 0.1, 50.0, 0.1], [1.0, -12.3, 1.9, 1.0, 50.0, 3.3], [0.0, -20.0, 1.0], [0.0, -1.0, 50.0]),
            ];
            for (name, g, c, x, l) in list {
                let set = [
                    ("gate_on", g[0]),
                    ("autogate_db", g[1]),
                    ("gate_attack_ms", g[2]),
                    ("gate_release_ms", g[3]),
                    ("gate_hold_ms", g[4]),
                    ("comp_on", c[0]),
                    ("comp_db", c[1]),
                    ("comp_ratio", c[2]),
                    ("attack_ms", c[3]),
                    ("release_ms", c[4]),
                    ("makeup_db", c[5]),
                    ("expand_on", x[0]),
                    ("gate_db", x[1]),
                    ("expand_ratio", x[2]),
                    ("limit_on", l[0]),
                    ("limit_db", l[1]),
                    ("limit_release_ms", l[2]),
                ];
                out.push(preset(e, name, &set));
            }
        }
        "echo" => {
            // Left time, feedback, level; right time, feedback, level; the eight band gains;
            // Echo Bounce.
            #[allow(clippy::type_complexity)]
            let list: [(&'static str, [f64; 6], [f64; 8], bool); 13] = [
                ("Analog Delay", [800.0, 50.0, 85.01, 800.0, 50.0, 85.01], [-9.8, -9.9, -4.1, 4.5, 2.0, 1.0, 0.5, 0.0], false),
                ("Danger - Sci Fi Cliche Approaching", [2000.0, 75.0, 100.0, 200.0, 75.0, 100.0], [-9.8, 0.0, 1.0, -9.5, 1.0, -2.0, 1.0, 0.0], false),
                ("Delicate Whispers", [1800.0, 60.0, 75.0, 277.0, 60.0, 75.0], [-15.0, -15.0, -15.0, -15.0, -15.0, 1.0, 1.5, 2.0], false),
                ("Echo Weighted Left", [200.0, 40.0, 75.0, 100.0, 40.0, 75.0], [-4.4, -4.7, -4.1, -1.6, 6.9, -2.4, -5.5, -9.1], false),
                ("Echo Weighted Right", [100.0, 40.0, 75.0, 200.0, 40.0, 75.0], [-4.5, -4.7, -4.1, -1.6, 6.9, -2.4, -5.5, -9.1], false),
                ("Formant Delay", [1000.0, 70.0, 85.01, 1000.0, 70.0, 85.01], [-9.8, -9.9, -6.7, -4.0, -2.4, -1.0, -1.2, -4.0], false),
                ("Hi-Pass Delay", [400.0, 50.0, 85.01, 800.0, 50.0, 85.01], [-15.0, -15.0, -15.0, -15.0, 1.0, 2.0, 3.0, 4.0], false),
                ("Infinite Loop", [600.0, 80.0, 75.0, 600.0, 80.0, 75.0], [9.8, 9.8, 9.6, 0.5, -2.4, 0.5, -1.1, 0.0], false),
                ("Low-Pass Delay", [348.8, 64.04, 85.01, 232.6, 64.04, 85.01], [-5.0, -3.0, -2.0, 1.0, -2.4, -7.0, -3.0, -3.0], false),
                ("Spooky", [200.0, 70.0, 100.0, 200.0, 70.0, 100.0], [-9.8, -9.9, -9.6, 1.0, -2.2, -4.7, -9.5, -15.0], true),
                ("Springy Telephone", [160.0, 64.04, 85.01, 160.0, 64.04, 85.01], [-9.8, -9.9, -9.6, -9.5, 4.0, -7.0, -1.1, 0.0], false),
                ("Stereo Vocals", [250.0, 64.04, 30.0, 200.0, 64.04, 30.0], [-9.8, -9.9, -9.6, 0.0, 2.0, 0.0, -1.1, 0.0], false),
                ("Synthesizing SMPTE", [80.0, 45.0, 75.0, 80.0, 45.0, 75.0], [-4.5, -4.7, -4.1, -1.6, 6.9, -2.4, -5.5, -9.1], true),
            ];
            for (name, lr, eq, bounce) in list {
                let (_, mut v) = preset(e, name, &[]);
                v[..6].copy_from_slice(&lr);
                v[super::echo::EQ..super::echo::EQ + 8].copy_from_slice(&eq);
                v[super::echo::BOUNCE] = if bounce { 1.0 } else { 0.0 };
                out.push((name, v));
            }
        }
        "analog_delay" => {
            // Mode (0 Tape, 1 Tape/Tube, 2 Analog), Dry Out, Wet Out, Delay, Feedback, Trash, Spread.
            for (name, mode, dry, wet, ms, fb, trash, spread) in [
                ("50's Slapback", 2.0, 100.0, 37.0, 160.0, 0.0, 92.0, 0.0),
                ("Call of Kaifu", 2.0, 100.0, 100.0, 427.0, 82.0, 40.0, 168.0),
                ("Canyon Echoes", 0.0, 100.0, 55.0, 749.0, 25.0, 58.0, 72.0),
                ("Crazy Train", 2.0, 100.0, 55.0, 333.0, 22.0, 67.0, 87.0),
                ("Dagon Lives!", 1.0, 100.0, 66.0, 1999.0, 160.0, 60.0, 0.0),
                ("Delay to Wash", 1.0, 34.0, 62.0, 1751.0, 132.0, 100.0, 0.0),
                ("Drain Pipe", 0.0, 100.0, 72.0, 56.0, 35.0, 71.0, 173.0),
                ("Dub Delay", 2.0, 100.0, 70.0, 215.0, 73.0, 85.0, 0.0),
                ("Guitar Pedal", 1.0, 64.0, 62.0, 550.0, 79.0, 66.0, 92.0),
                ("Hot Fusion", 1.0, 0.0, 81.0, 875.0, 170.0, 80.0, 164.0),
                ("Idling Semi", 1.0, 100.0, 12.0, 125.0, 142.0, 89.0, 79.0),
                ("Jellyphone", 0.0, 80.0, 65.0, 250.0, 12.0, 93.0, 50.0),
                ("Monster Truck Rally", 2.0, 100.0, 50.0, 125.0, 30.0, 59.0, 150.0),
                ("Nightmare Steps", 2.0, 19.0, 76.0, 500.0, 85.0, 59.0, 160.0),
                ("Plastic 1968s", 2.0, 100.0, 71.0, 795.0, 9.0, 16.0, 161.0),
                ("Public Address", 1.0, 100.0, 55.0, 149.0, 20.0, 85.0, 87.0),
                ("Quagmire 120", 0.0, 0.0, 100.0, 8000.0, 89.0, 90.0, 0.0),
                ("Robot Voice", 0.0, 100.0, 62.0, 50.0, 33.0, 100.0, 0.0),
                ("Round-robin Delay", 0.0, 100.0, 80.0, 1800.0, 50.0, 50.0, 100.0),
                ("Triplet Refrain", 2.0, 50.0, 53.0, 333.0, 50.0, 20.0, 140.0),
            ] {
                let set = [("mode", mode), ("dry", dry), ("wet", wet), ("delay_ms", ms), ("feedback", fb), ("trash", trash), ("spread", spread)];
                out.push(preset(e, name, &set));
            }
        }
        "chorus" => {
            // Voices, Delay Time, Delay Rate, Feedback, Spread, Modulation Depth, Modulation Rate,
            // Highest Quality, Average Left & Right, Add Binaural Cues, Stereo Field, Dry, Wet.
            let list: [(&'static str, [f64; 13]); 14] = [
                ("10 Voices", [10.0, 25.0, 0.1, 2.0, 80.0, 2.0, 0.1, 0.0, 0.0, 0.0, 100.0, 20.0, 80.0]),
                ("5 Voices", [5.0, 20.0, 0.5, 10.0, 25.0, 1.0, 19.9, 0.0, 0.0, 0.0, 80.0, 40.0, 60.0]),
                ("Acoustic Duet", [2.0, 10.0, 0.1, 0.0, 10.0, 0.0, 0.1, 1.0, 0.0, 0.0, 40.0, 50.0, 50.0]),
                ("Bass Chorus", [4.0, 20.0, 0.1, 0.0, 10.0, 4.0, 9.7, 0.0, 0.0, 0.0, 75.0, 60.0, 40.0]),
                ("Broken Stereo", [1.0, 0.1, 12.0, 22.2, 79.0, 15.0, 30.0, 0.0, 0.0, 1.0, 100.0, 0.0, 30.0]),
                ("Chaos Pits", [4.0, 41.6, 12.0, 10.0, 177.0, 6.2, 12.9, 0.0, 0.0, 0.0, 20.0, 0.0, 100.0]),
                ("Fluttery", [3.0, 0.1, 0.5, 0.0, 10.0, 15.0, 14.8, 0.0, 0.0, 0.0, 80.0, 30.0, 50.0]),
                ("Project Nightmare", [12.0, 20.0, 0.1, 10.0, 200.0, 5.0, 1.5, 0.0, 0.0, 0.0, 100.0, 70.0, 30.0]),
                ("Quartet", [4.0, 31.4, 0.1, 0.0, 30.0, 5.0, 0.1, 0.0, 0.0, 0.0, 100.0, 50.0, 50.0]),
                ("Rich Chorus", [4.0, 5.0, 0.1, 0.0, 100.0, 5.0, 9.7, 1.0, 0.0, 0.0, 100.0, 50.0, 50.0]),
                ("Robotic Bee Attack", [6.0, 5.0, 4.7, 22.0, 120.0, 12.0, 3.6, 1.0, 0.0, 1.0, 100.0, 0.0, 1.0]),
                ("Subtle Vocal Chorus", [2.0, 5.0, 1.0, 0.0, 120.0, 0.0, 0.1, 0.0, 0.0, 0.0, 100.0, 80.0, 20.0]),
                ("Tiny Pebble", [2.0, 5.0, 1.0, 20.0, 80.0, 6.0, 9.7, 0.0, 0.0, 0.0, 100.0, 70.0, 30.0]),
                ("Wavery Sing-Along", [4.0, 10.0, 6.0, 20.0, 80.0, 3.0, 20.0, 0.0, 0.0, 0.0, 100.0, 70.0, 30.0]),
            ];
            for (name, v) in list {
                out.push((name, v.to_vec()));
            }
        }
        "flanger" => {
            // Initial and Final Delay Time, Stereo Phasing, Feedback, Modulation Rate, Inverted,
            // Special Effects, Sinusoidal, Mix.
            let list: [(&'static str, [f64; 9]); 17] = [
                ("Aural", [0.0, 4.16, 28.0, 60.0, 0.232, 0.0, 1.0, 1.0, 40.0]),
                ("Buzzed", [12.0, 15.0, 180.0, 100.0, 3.0, 0.0, 1.0, 1.0, 45.0]),
                ("Crazy Clock of Doom", [20.0, 19.0, 30.0, 100.0, 1.0, 0.0, 1.0, 1.0, 100.0]),
                ("Dan's Guitar", [15.59, 18.96, 339.05, 94.0, 9.564, 0.0, 1.0, 1.0, 40.0]),
                ("FlangeVerb", [7.9, 3.0, 0.0, 80.0, 10.8, 0.0, 0.0, 0.0, 40.0]),
                ("Guitar Flange", [0.0, 4.16, 90.0, 80.0, 1.5, 0.0, 0.0, 0.0, 50.0]),
                ("Haight-Ashbury", [0.0, 4.0, 26.0, 35.0, 0.1, 0.0, 0.0, 0.0, 80.0]),
                ("Heavy Flange", [0.0, 4.16, 26.0, 60.0, 0.23, 0.0, 1.0, 1.0, 40.0]),
                ("Hell's Chorus", [0.0, 6.22, 180.0, 0.0, 7.0, 0.0, 1.0, 1.0, 45.0]),
                ("Jimmy", [0.2, 3.0, 155.0, 80.0, 0.8, 0.0, 1.0, 1.0, 40.0]),
                ("Light Flange", [0.0, 4.16, 26.0, 60.0, 0.232, 0.0, 1.0, 1.0, 25.0]),
                ("Robotic", [20.0, 20.0, 360.0, 50.0, 20.0, 0.0, 1.0, 1.0, 100.0]),
                ("Synthetic YO-YO", [0.0, 0.5, 97.0, 100.0, 1.0, 0.0, 1.0, 1.0, 65.0]),
                ("Teleport", [4.0, 1.0, 30.0, 100.0, 8.0, 0.0, 1.0, 1.0, 100.0]),
                ("Tonal Sadness", [6.0, 6.0, 97.0, 80.0, 2.0, 0.0, 1.0, 1.0, 65.0]),
                ("Too Many Pills", [3.7, 2.0, 84.0, 68.0, 29.85, 0.0, 1.0, 1.0, 100.0]),
                ("Vocal Flange", [0.0, 4.16, 26.0, 60.0, 0.232, 0.0, 1.0, 1.0, 20.0]),
            ];
            for (name, v) in list {
                out.push((name, v.to_vec()));
            }
        }
        "phaser" => {
            // Stages, Intensity, Depth, Mod Rate, Phase Diff, Upper Freq, Feedback, Mix, Output Gain.
            let list: [(&'static str, [f64; 9]); 17] = [
                ("A Cup of Water", [4.0, 100.0, 22.5, 2.88, -180.0, 2265.0, 90.0, 100.0, 3.0]),
                ("Brainball", [5.0, 94.6, 100.0, 3.15, -28.0, 18793.0, 87.0, 78.0, -4.8]),
                ("Bubble Popper", [2.0, 100.0, 83.8, 0.86, -60.0, 1216.0, -61.0, 100.0, -1.0]),
                ("Cartoon Effect", [5.0, 94.6, 100.0, 0.5, -180.0, 18793.0, 90.0, 78.0, -4.8]),
                ("Crystalline Enmity", [6.0, 66.6, 86.5, 1.5, -60.0, 2250.0, 83.0, 50.0, 0.0]),
                ("Landing Lights", [3.0, 82.9, 31.5, 3.82, 135.0, 4700.0, -70.0, 50.0, 1.0]),
                ("Lo-Fi Phasing", [2.0, 100.0, 72.0, 2.43, 41.0, 54.0, 64.0, 100.0, -3.3]),
                ("Log Drummer", [6.0, 100.0, 0.9, 0.0, 180.0, 101.0, 88.0, 83.0, -2.0]),
                ("Magic Feather", [5.0, 25.1, 72.4, 0.77, 60.0, 13000.0, 33.0, 50.0, 0.0]),
                ("MegaPlexzor", [5.0, 100.0, 86.5, 1.44, -128.0, 2265.0, 90.0, 100.0, -12.6]),
                ("Over and Under", [6.0, 95.0, 96.6, 0.51, 45.0, 16314.0, 45.0, 86.0, 0.9]),
                ("Phase80", [6.0, 64.0, 97.6, 0.75, 94.0, 4967.0, 64.0, 93.0, 0.6]),
                ("Rubber Monster", [4.0, 100.0, 75.0, 4.91, -138.0, 129.0, -56.0, 100.0, 0.2]),
                ("Shimmer Phase", [6.0, 94.0, 87.4, 0.17, 110.0, 14000.0, 31.0, 84.0, 1.0]),
                ("Underwater", [6.0, 86.0, 76.2, 4.47, -31.0, 2251.0, 53.0, 87.0, 0.6]),
                ("Whistler's Brother", [2.0, 100.0, 37.8, 0.6, 92.0, 2180.0, -90.0, 50.0, 0.0]),
                ("Zed Lepplin", [6.0, 71.0, 89.8, 0.24, 94.0, 9913.0, -83.0, 83.0, 0.6]),
            ];
            for (name, v) in list {
                out.push((name, v.to_vec()));
            }
        }
        "guitar_suite" => {
            // Compressor Amount and Bypass; Filter, Type, Frequency, Resonance and Bypass; Distortion
            // Type, Amount and Bypass; Amplifier Box and Bypass; Mix.
            let list: [(&'static str, [f64; 13]); 18] = [
                ("Big And Dumb", [70.0, 0.0, 0.0, 0.0, 1000.0, 20.0, 1.0, 1.0, 72.0, 0.0, 4.0, 0.0, 100.0]),
                ("Breakfast of Radiation", [61.0, 0.0, 0.0, 2.0, 674.0, 100.0, 0.0, 0.0, 59.0, 0.0, 3.0, 0.0, 50.0]),
                ("Driven Box", [51.0, 0.0, 0.0, 0.0, 20000.0, 0.0, 1.0, 0.0, 50.0, 1.0, 6.0, 0.0, 100.0]),
                ("Drum Suite", [100.0, 0.0, 0.0, 0.0, 1000.0, 0.0, 1.0, 0.0, 44.0, 0.0, 13.0, 0.0, 50.0]),
                ("Drunken Filter", [29.0, 0.0, 5.0, 0.0, 522.0, 34.0, 0.0, 0.0, 56.0, 0.0, 6.0, 0.0, 100.0]),
                ("Fundamental Frequency", [0.0, 1.0, 5.0, 2.0, 420.0, 95.0, 0.0, 0.0, 0.0, 1.0, 9.0, 0.0, 50.0]),
                ("Gadget Kick", [50.0, 1.0, 0.0, 0.0, 180.0, 30.0, 0.0, 0.0, 30.0, 0.0, 0.0, 1.0, 50.0]),
                ("Grade A", [50.0, 1.0, 3.0, 1.0, 880.0, 50.0, 0.0, 2.0, 50.0, 0.0, 0.0, 1.0, 50.0]),
                ("Lowest Fidelity", [70.0, 0.0, 3.0, 2.0, 1549.0, 54.0, 0.0, 0.0, 55.0, 0.0, 6.0, 1.0, 100.0]),
                ("Metal Screamer", [0.0, 1.0, 2.0, 0.0, 20000.0, 0.0, 0.0, 2.0, 100.0, 0.0, 4.0, 0.0, 100.0]),
                ("Mix-n-Mojo", [100.0, 0.0, 1.0, 0.0, 6000.0, 30.0, 0.0, 0.0, 33.0, 0.0, 7.0, 0.0, 50.0]),
                ("Rez Box", [63.0, 0.0, 0.0, 0.0, 4593.0, 78.0, 0.0, 0.0, 46.0, 0.0, 1.0, 0.0, 100.0]),
                ("Ridiculous Resonance", [100.0, 0.0, 0.0, 0.0, 1876.0, 100.0, 0.0, 0.0, 69.0, 0.0, 9.0, 0.0, 100.0]),
                ("Slightly Burned", [0.0, 1.0, 1.0, 0.0, 20000.0, 48.0, 0.0, 1.0, 100.0, 0.0, 6.0, 1.0, 100.0]),
                ("Spasm", [50.0, 1.0, 6.0, 1.0, 1870.0, 100.0, 0.0, 2.0, 10.0, 0.0, 2.0, 0.0, 50.0]),
                ("Supermarket Speakers", [100.0, 0.0, 1.0, 1.0, 1876.0, 47.0, 0.0, 0.0, 44.0, 0.0, 9.0, 0.0, 89.0]),
                ("The Old School", [100.0, 0.0, 1.0, 2.0, 766.0, 0.0, 0.0, 2.0, 100.0, 0.0, 6.0, 1.0, 100.0]),
                ("Tin Can Telephony", [61.0, 0.0, 1.0, 2.0, 2800.0, 85.0, 0.0, 1.0, 0.0, 1.0, 2.0, 0.0, 50.0]),
            ];
            for (name, v) in list {
                out.push((name, v.to_vec()));
            }
        }
        "chorus_flanger" => {
            // Mode (0 Chorus, 1 Flanger), Speed, Width, Intensity, Transience.
            for (name, mode, speed, width, intensity, transience) in [
                ("Aggressive Flange", 1.0, 2.7, 86.0, 87.0, 52.0),
                ("Heavy Chorus", 0.0, 3.9, 16.0, 100.0, 81.0),
                ("High Voice", 0.0, 2.2, 33.0, 59.0, 0.0),
                ("Metallic Vibrato", 1.0, 10.0, 17.0, 100.0, 0.0),
                ("Mild Tension", 0.0, 1.4, 76.0, 69.0, 66.0),
                ("Smooth Chorus", 0.0, 0.1, 100.0, 83.0, 30.0),
                ("Springy Flanger", 1.0, 5.1, 83.0, 33.0, 20.0),
                ("Subtle Flanger", 1.0, 2.1, 17.0, 33.0, 0.0),
                ("Swirl Pool", 0.0, 0.1, 100.0, 89.0, 70.0),
                ("Thick Chorus", 0.0, 6.0, 47.0, 100.0, 0.0),
                ("Vocal Thickening", 0.0, 2.0, 100.0, 37.0, 0.0),
                ("Water Flange", 1.0, 0.9, 58.0, 73.0, 86.0),
            ] {
                out.push(preset(
                    e,
                    name,
                    &[("mode", mode), ("speed", speed), ("width", width), ("intensity", intensity), ("transience", transience)],
                ));
            }
        }
        "parametric_eq" => {
            out = parametric_eq_factory_presets();
            if out.first().is_none_or(|(n, _)| *n != DEFAULT) {
                out.insert(0, preset(&ParametricEq, DEFAULT, &[]));
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{all, validate};
    use super::*;

    #[test]
    fn every_preset_checks_out_and_default_comes_first() {
        for e in all() {
            let list = factory_presets(e.id());
            assert_eq!(list.first().map(|(n, _)| *n), Some(DEFAULT), "{}", e.id());
            for (name, values) in &list {
                assert_eq!(validate(*e, values), Ok(()), "{} preset {name}", e.id());
            }
            let mut names: Vec<_> = list.iter().map(|(n, _)| *n).collect();
            names.dedup();
            assert_eq!(names.len(), list.len(), "{}: names are unique", e.id());
        }
        assert!(factory_presets("no_such_effect").is_empty());
    }

    #[test]
    fn presets_change_what_they_name() {
        let amp = factory_presets("amplify");
        assert_eq!(amp.len(), 9);
        assert_eq!(amp.iter().find(|(n, _)| *n == "-6dB Cut").map(|(_, v)| v.clone()), Some(vec![-6.0, -6.0, 1.0]));
        let geq = factory_presets("graphic_eq");
        let hi = geq.iter().find(|(n, _)| *n == "Quick Hi-Pass Filter").map(|(_, v)| v.clone()).unwrap_or_default();
        assert_eq!((&hi[1..6], hi[6], hi[super::super::GEQ_RANGE]), (&[-60.0; 5][..], 0.0, 120.0));
        let notch = factory_presets("notch");
        assert_eq!(notch.len(), 28);
        let dtmf = notch.iter().find(|(n, _)| *n == "DTMF Upper Tones Removal").map(|(_, v)| v.clone()).unwrap_or_default();
        assert_eq!((dtmf[6], dtmf[2], dtmf[8], dtmf[notch::FIX_GAIN_DB]), (1209.0, 0.0, 1.0, -24.0));
        assert_eq!(factory_presets("delay").len(), 14);
        assert_eq!(factory_presets("dynamics").len(), 11);
        assert_eq!(factory_presets("echo").len(), 14);
        assert_eq!(factory_presets("analog_delay").len(), 21);
        assert_eq!(factory_presets("chorus").len(), 15);
        assert_eq!(factory_presets("flanger").len(), 18);
        assert_eq!(factory_presets("phaser").len(), 18);
        assert_eq!(factory_presets("guitar_suite").len(), 19);
        assert_eq!(factory_presets("chorus_flanger").len(), 13);
        assert_eq!(factory_presets("speech_leveler").len(), 5);
        let swap = factory_presets("channel_mixer");
        assert_eq!(swap.iter().find(|(n, _)| *n == "Swap Left & Right").map(|(_, v)| v[..4].to_vec()), Some(vec![0.0, 100.0, 100.0, 0.0]));
    }
}
