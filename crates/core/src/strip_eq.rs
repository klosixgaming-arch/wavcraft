//! A mixer strip's quick EQ (C164): three knobs that map onto the existing Parametric EQ.
//!
//! `StripEq` holds a low shelf gain (shelf at 100 Hz), one bell (gain, frequency and Q) and a
//! high shelf gain (shelf at 8 kHz). [`StripEq::to_params`] gives the 10 settings of
//! [`ParametricEq`] in its own order, with its second bell left at 0 dB. Nothing is processed
//! here; the effect does that.

use crate::effects::{Effect, ParametricEq, peq};

/// The low shelf's frequency, in Hz.
const LOW_HZ: f64 = 100.0;
/// The high shelf's frequency, in Hz.
const HIGH_HZ: f64 = 8000.0;
/// Strip quick-EQ gain range in dB.
const STRIP_MIN_DB: f64 = -24.0;
const STRIP_MAX_DB: f64 = 24.0;
/// Strip quick-EQ Q range.
const STRIP_MIN_Q: f64 = 0.1;
const STRIP_MAX_Q: f64 = 20.0;
/// How many settings the Parametric EQ takes.
const PARAM_COUNT: usize = peq::COUNT;

/// The strip's EQ knobs. The fields are plain numbers; [`StripEq::clamped`] and
/// [`StripEq::to_params`] bring them into the effect's range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StripEq {
    pub low_db: f64,
    pub mid_db: f64,
    pub mid_hz: f64,
    pub mid_q: f64,
    pub high_db: f64,
}

impl Default for StripEq {
    /// Flat: every gain 0 dB, the bell at 500 Hz with Q 1.
    fn default() -> Self {
        StripEq { low_db: 0.0, mid_db: 0.0, mid_hz: 500.0, mid_q: 1.0, high_db: 0.0 }
    }
}

/// `v` clamped to `[lo, hi]`; NaN becomes `default`.
fn clamp_or(v: f64, lo: f64, hi: f64, default: f64) -> f64 {
    if v.is_nan() { default } else { v.clamp(lo, hi) }
}

impl StripEq {
    /// The same knobs with every value inside the strip's range (NaN becomes the default).
    pub fn clamped(&self) -> StripEq {
        let d = StripEq::default();
        StripEq {
            low_db: clamp_or(self.low_db, STRIP_MIN_DB, STRIP_MAX_DB, d.low_db),
            mid_db: clamp_or(self.mid_db, STRIP_MIN_DB, STRIP_MAX_DB, d.mid_db),
            mid_hz: clamp_or(self.mid_hz, 20.0, 20000.0, d.mid_hz),
            mid_q: clamp_or(self.mid_q, STRIP_MIN_Q, STRIP_MAX_Q, d.mid_q),
            high_db: clamp_or(self.high_db, STRIP_MIN_DB, STRIP_MAX_DB, d.high_db),
        }
    }

    /// The Parametric EQ settings, in the effect's order, with all other bands flat at defaults.
    /// The knobs are clamped first, so the result always passes `effects::validate`.
    pub fn to_params(&self) -> Vec<f64> {
        let s = self.clamped();
        let mut p: Vec<f64> = ParametricEq.parameters().iter().map(|d| d.default).collect();
        p[peq::LOW_FREQ] = LOW_HZ;
        p[peq::LOW_GAIN] = s.low_db;
        p[peq::B1_FREQ] = s.mid_hz;
        p[peq::B1_GAIN] = s.mid_db;
        p[peq::B1_Q] = s.mid_q;
        p[peq::HIGH_FREQ] = HIGH_HZ;
        p[peq::HIGH_GAIN] = s.high_db;
        p
    }

    /// The knobs behind a Parametric EQ setting list, or `None` when the list is not one this
    /// strip can write: wrong length, a value out of range or NaN, or another band altered.
    pub fn from_params(params: &[f64]) -> Option<StripEq> {
        if params.len() != PARAM_COUNT {
            return None;
        }
        let strip = StripEq {
            low_db: params[peq::LOW_GAIN],
            mid_db: params[peq::B1_GAIN],
            mid_hz: params[peq::B1_FREQ],
            mid_q: params[peq::B1_Q],
            high_db: params[peq::HIGH_GAIN],
        };
        (strip.to_params() == params).then_some(strip)
    }

    /// Whether all three gains are 0 dB (the bell's frequency and Q do not matter then).
    pub fn is_flat(&self) -> bool {
        let s = self.clamped();
        s.low_db == 0.0 && s.mid_db == 0.0 && s.high_db == 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::validate;

    fn knobs() -> StripEq {
        StripEq { low_db: 3.0, mid_db: -4.5, mid_hz: 1200.0, mid_q: 2.5, high_db: 6.0 }
    }

    #[test]
    fn default_is_flat_and_passes_validation() {
        let strip = StripEq::default();
        assert!(strip.is_flat());
        assert_eq!(validate(&ParametricEq, &strip.to_params()), Ok(()));
    }

    #[test]
    fn to_params_passes_the_effect_validation() {
        let p = knobs().to_params();
        assert_eq!(validate(&ParametricEq, &p), Ok(()));
        assert_eq!(
            (p[peq::LOW_FREQ], p[peq::LOW_GAIN], p[peq::B1_FREQ], p[peq::B1_GAIN], p[peq::B1_Q], p[peq::HIGH_FREQ], p[peq::HIGH_GAIN]),
            (100.0, 3.0, 1200.0, -4.5, 2.5, 8000.0, 6.0)
        );
    }

    #[test]
    fn params_round_trip_through_from_params() {
        assert_eq!(StripEq::from_params(&knobs().to_params()), Some(knobs()));
        assert_eq!(StripEq::from_params(&StripEq::default().to_params()), Some(StripEq::default()));
    }

    #[test]
    fn values_are_clamped_to_the_effect_ranges() {
        let wild = StripEq { low_db: 99.0, mid_db: -99.0, mid_hz: 5.0, mid_q: 100.0, high_db: f64::NAN };
        let wp = wild.to_params();
        assert_eq!((wp[peq::LOW_GAIN], wp[peq::B1_FREQ], wp[peq::B1_GAIN], wp[peq::B1_Q], wp[peq::HIGH_GAIN]), (24.0, 20.0, -24.0, 20.0, 0.0));
        let other = StripEq { low_db: -99.0, mid_db: 99.0, mid_hz: 99999.0, mid_q: 0.01, high_db: 30.0 };
        let op = other.to_params();
        assert_eq!((op[peq::LOW_GAIN], op[peq::B1_FREQ], op[peq::B1_GAIN], op[peq::B1_Q], op[peq::HIGH_GAIN]), (-24.0, 20000.0, 24.0, 0.1, 24.0));
        assert_eq!(validate(&ParametricEq, &wp), Ok(()));
        assert_eq!(wild.clamped().mid_q, 20.0);
    }

    #[test]
    fn from_params_of_the_wrong_length_is_none() {
        let params = knobs().to_params();
        assert_eq!(StripEq::from_params(&params[..9]), None);
        let mut longer = params.clone();
        longer.push(0.0);
        assert_eq!(StripEq::from_params(&longer), None);
        assert_eq!(StripEq::from_params(&[]), None);
    }

    #[test]
    fn from_params_refuses_settings_the_strip_cannot_write() {
        let mut bell2 = knobs().to_params();
        bell2[peq::B2_GAIN] = 3.0;
        assert_eq!(StripEq::from_params(&bell2), None);
        let mut shelf = knobs().to_params();
        shelf[peq::LOW_FREQ] = 200.0;
        assert_eq!(StripEq::from_params(&shelf), None);
        let mut out_of_range = knobs().to_params();
        out_of_range[peq::LOW_GAIN] = 40.0;
        assert_eq!(StripEq::from_params(&out_of_range), None);
    }

    #[test]
    fn is_flat_looks_at_the_three_gains_only() {
        let flat_moved = StripEq { mid_hz: 3000.0, mid_q: 5.0, ..StripEq::default() };
        assert!(flat_moved.is_flat());
        assert!(!StripEq { low_db: 1.0, ..StripEq::default() }.is_flat());
        assert!(!StripEq { mid_db: -1.0, ..StripEq::default() }.is_flat());
        assert!(!StripEq { high_db: 0.5, ..StripEq::default() }.is_flat());
    }
}
