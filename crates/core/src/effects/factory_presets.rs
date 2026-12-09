//! The factory presets of each effect dialog's Presets menu: Audition 2025's preset names, with
//! the values its dialog shows after loading each one (read off the dialogs on 2026-12-09), set
//! on this effect's own settings. `(Default)` is always first and is the effect's defaults.
//!
//! A preset names only the settings it changes ([`preset`] starts from the defaults), so adding
//! a setting to an effect leaves its presets as they were. Controls WavCraft does not have
//! (Audition's Graphic Equalizer Accuracy, the Pitch Shifter's splicing settings) are left out.

use super::{Effect, ParametricEq, find, parametric_eq_factory_presets};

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
        let swap = factory_presets("channel_mixer");
        assert_eq!(swap.iter().find(|(n, _)| *n == "Swap Left & Right").map(|(_, v)| v[..4].to_vec()), Some(vec![0.0, 100.0, 100.0, 0.0]));
    }
}
