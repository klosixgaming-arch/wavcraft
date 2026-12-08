//! What one mouse-wheel notch does, by where the pointer is and which modifier keys are held,
//! after Audition's Editor panel (its published behaviour, and the zoom steps measured in
//! Audition 2025 on Windows, 2026-12-07).
//!
//! Waveform Editor:
//!
//! | Pointer over                 | Wheel             | Shift+wheel  | Ctrl+wheel   | Alt+wheel          |
//! |------------------------------|-------------------|--------------|--------------|--------------------|
//! | waveform or spectral display | zoom time         | scroll time  | zoom time    | zoom that display vertically |
//! | time ruler, zoom navigator   | zoom time         | scroll time  | zoom time    | zoom time          |
//! | amplitude ruler              | zoom amplitude    | zoom amplitude | zoom amplitude | zoom amplitude |
//! | frequency ruler              | zoom frequency    | more log / linear | zoom frequency | zoom frequency |
//!
//! Multitrack Editor:
//!
//! | Pointer over   | Wheel          | Shift+wheel | Ctrl+wheel                | Alt+wheel          |
//! |----------------|----------------|-------------|---------------------------|--------------------|
//! | track lanes    | scroll tracks  | scroll time | zoom time                 | zoom track heights |
//! | track headers  | zoom track heights | scroll time | zoom time             | zoom track heights |
//! | time ruler, zoom navigator | zoom time | scroll time | zoom time         | zoom time          |
//!
//! Time zoom is around the pointer (the navigator: around the middle of the view); so is the
//! track-height zoom, which makes every track taller or shorter by the same 4/3 a notch (measured
//! over Audition's track headers, 2026-12-08). Wheel up (away from you) zooms in, scrolls up, or
//! makes the scale more logarithmic. Sideways scrolling (a tilt wheel or a trackpad) always
//! scrolls time.

/// Where the pointer is when the wheel turns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelZone {
    Waveform,
    Spectral,
    TimeRuler,
    Navigator,
    AmpRuler,
    FreqRuler,
    TrackLanes,
    TrackHeaders,
}

/// The modifier keys held with the wheel. `ctrl` is Cmd on a Mac.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WheelMods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// What the wheel does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WheelAction {
    /// Multiply the zoom by this (above 1 zooms in: fewer seconds across the view).
    ZoomTime(f64),
    /// Scroll through time by this fraction of the visible width (positive: later).
    ScrollTime(f32),
    /// Multiply the amplitude zoom by this (above 1: taller).
    ZoomAmplitude(f32),
    /// Multiply the frequency zoom by this (above 1: a narrower band, taller).
    ZoomFrequency(f32),
    /// Make the frequency scale more logarithmic (positive notches) or more linear (negative).
    FreqScale(f32),
    /// Scroll the track list by this many pixels (positive: down, later tracks).
    ScrollTracks(f32),
    /// Multiply every track's height by this (above 1: taller).
    AllTrackHeights(f32),
    None,
}

/// The step of one notch, measured in Audition 2025: each notch zooms time by 1.33x. The
/// Zoom In / Out factor preference (2 by default, the step of the = and - keys) scales it, so a
/// notch is `factor ^ NOTCH_SHARE` and the default gives 4/3.
pub const NOTCH_SHARE: f64 = 0.415_037_499_278_843_8; // ln(4/3) / ln(2)
/// One notch of amplitude or frequency zoom.
pub const NOTCH_VERTICAL_ZOOM: f32 = 1.25;
/// One notch of time scrolling, as a share of the visible width.
pub const NOTCH_SCROLL_SHARE: f32 = 0.1;
/// One notch of track-list scrolling, in pixels.
pub const NOTCH_TRACK_SCROLL_PX: f32 = 48.0;
/// One notch of track-height zoom.
pub const NOTCH_TRACK_ZOOM: f32 = 4.0 / 3.0;

/// The time zoom of one notch for a Zoom In / Out factor preference (non-numbers and values at or
/// below 1 are taken as the default 2).
pub fn notch_zoom(zoom_factor: f32) -> f64 {
    let f = if zoom_factor.is_finite() && zoom_factor > 1.0 { f64::from(zoom_factor) } else { 2.0 };
    f.powf(NOTCH_SHARE)
}

/// What `notches` of the wheel do over `zone` with `mods` held. `notches` is positive for wheel up
/// (away from you), and may be fractional (a high-resolution wheel or a trackpad); `sideways` is
/// a tilt wheel or a sideways trackpad swipe, positive to the right. `zoom_factor` is the
/// Zoom In / Out factor preference.
pub fn action(zone: WheelZone, mods: WheelMods, notches: f32, sideways: f32, zoom_factor: f32) -> WheelAction {
    if !notches.is_finite() || !sideways.is_finite() {
        return WheelAction::None;
    }
    if notches == 0.0 {
        return if sideways == 0.0 { WheelAction::None } else { WheelAction::ScrollTime(sideways * NOTCH_SCROLL_SHARE) };
    }
    let n = notches;
    let zoom_time = WheelAction::ZoomTime(notch_zoom(zoom_factor).powf(f64::from(n)));
    let scroll_time = WheelAction::ScrollTime(-n * NOTCH_SCROLL_SHARE);
    let vertical = NOTCH_VERTICAL_ZOOM.powf(n);
    let heights = WheelAction::AllTrackHeights(NOTCH_TRACK_ZOOM.powf(n));
    match zone {
        WheelZone::Waveform | WheelZone::Spectral | WheelZone::TimeRuler | WheelZone::Navigator if mods.shift => scroll_time,
        WheelZone::Waveform if mods.alt && !mods.ctrl => WheelAction::ZoomAmplitude(vertical),
        WheelZone::Spectral if mods.alt && !mods.ctrl => WheelAction::ZoomFrequency(vertical),
        WheelZone::Waveform | WheelZone::Spectral | WheelZone::TimeRuler | WheelZone::Navigator => zoom_time,
        WheelZone::AmpRuler => WheelAction::ZoomAmplitude(vertical),
        WheelZone::FreqRuler if mods.shift => WheelAction::FreqScale(n),
        WheelZone::FreqRuler => WheelAction::ZoomFrequency(vertical),
        WheelZone::TrackLanes | WheelZone::TrackHeaders if mods.shift => scroll_time,
        WheelZone::TrackLanes | WheelZone::TrackHeaders if mods.ctrl => zoom_time,
        WheelZone::TrackLanes | WheelZone::TrackHeaders if mods.alt => heights,
        WheelZone::TrackHeaders => heights,
        WheelZone::TrackLanes => WheelAction::ScrollTracks(-n * NOTCH_TRACK_SCROLL_PX),
    }
}

/// Wheel input gathered from one frame's raw events: notches up (positive) and to the right, with
/// the modifiers held. `line` deltas count one notch each; `point` deltas (trackpads and smooth
/// wheels) count `points_per_notch` points as a notch.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelInput {
    pub notches: f32,
    pub sideways: f32,
    pub mods: WheelMods,
}

impl WheelInput {
    /// Add one wheel event. A Shift wheel that the platform already turned sideways (macOS does)
    /// is turned back, so Shift+wheel means the same everywhere.
    pub fn add(&mut self, dx: f32, dy: f32, mods: WheelMods) {
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        let (dx, dy) = if mods.shift && dy == 0.0 { (0.0, dx) } else { (dx, dy) };
        self.notches += dy;
        self.sideways -= dx;
        self.mods = mods;
    }

    pub fn is_empty(&self) -> bool {
        self.notches == 0.0 && self.sideways == 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: WheelMods = WheelMods { shift: false, ctrl: false, alt: false };
    const SHIFT: WheelMods = WheelMods { shift: true, ctrl: false, alt: false };
    const CTRL: WheelMods = WheelMods { shift: false, ctrl: true, alt: false };
    const ALT: WheelMods = WheelMods { shift: false, ctrl: false, alt: true };

    fn zoom(a: WheelAction) -> f64 {
        match a {
            WheelAction::ZoomTime(f) => f,
            other => panic!("expected a time zoom, got {other:?}"),
        }
    }

    #[test]
    fn a_notch_zooms_time_by_a_third_at_the_default_factor() {
        let f = zoom(action(WheelZone::Waveform, NONE, 1.0, 0.0, 2.0));
        assert!((f - 4.0 / 3.0).abs() < 1e-9, "{f}");
        let back = zoom(action(WheelZone::Waveform, NONE, -1.0, 0.0, 2.0));
        assert!((f * back - 1.0).abs() < 1e-9, "a notch down undoes a notch up");
        assert!((zoom(action(WheelZone::Waveform, NONE, 1.0, 0.0, f32::NAN)) - 4.0 / 3.0).abs() < 1e-9);
        assert!(zoom(action(WheelZone::Waveform, NONE, 1.0, 0.0, 8.0)) > 2.0, "a bigger factor makes bigger steps");
    }

    #[test]
    fn the_waveform_editor_follows_the_table() {
        for zone in [WheelZone::Waveform, WheelZone::Spectral, WheelZone::TimeRuler, WheelZone::Navigator] {
            assert!(zoom(action(zone, NONE, 1.0, 0.0, 2.0)) > 1.0, "{zone:?}");
            assert!(zoom(action(zone, CTRL, 1.0, 0.0, 2.0)) > 1.0, "{zone:?}");
            assert_eq!(action(zone, SHIFT, 1.0, 0.0, 2.0), WheelAction::ScrollTime(-NOTCH_SCROLL_SHARE), "{zone:?}");
        }
        assert_eq!(action(WheelZone::Waveform, ALT, 1.0, 0.0, 2.0), WheelAction::ZoomAmplitude(NOTCH_VERTICAL_ZOOM));
        assert_eq!(action(WheelZone::Spectral, ALT, 1.0, 0.0, 2.0), WheelAction::ZoomFrequency(NOTCH_VERTICAL_ZOOM));
        assert!(zoom(action(WheelZone::TimeRuler, ALT, 1.0, 0.0, 2.0)) > 1.0);
        for mods in [NONE, SHIFT, CTRL, ALT] {
            assert_eq!(action(WheelZone::AmpRuler, mods, 1.0, 0.0, 2.0), WheelAction::ZoomAmplitude(NOTCH_VERTICAL_ZOOM));
        }
        assert_eq!(action(WheelZone::FreqRuler, NONE, -1.0, 0.0, 2.0), WheelAction::ZoomFrequency(1.0 / NOTCH_VERTICAL_ZOOM));
        assert_eq!(action(WheelZone::FreqRuler, SHIFT, 2.0, 0.0, 2.0), WheelAction::FreqScale(2.0));
    }

    #[test]
    fn the_multitrack_editor_follows_the_table() {
        assert_eq!(action(WheelZone::TrackLanes, NONE, -1.0, 0.0, 2.0), WheelAction::ScrollTracks(NOTCH_TRACK_SCROLL_PX));
        // Over the headers the plain wheel zooms every track's height (down: shorter).
        assert_eq!(action(WheelZone::TrackHeaders, NONE, 1.0, 0.0, 2.0), WheelAction::AllTrackHeights(NOTCH_TRACK_ZOOM));
        assert_eq!(action(WheelZone::TrackHeaders, NONE, -1.0, 0.0, 2.0), WheelAction::AllTrackHeights(1.0 / NOTCH_TRACK_ZOOM));
        for zone in [WheelZone::TrackLanes, WheelZone::TrackHeaders] {
            assert!(zoom(action(zone, CTRL, 1.0, 0.0, 2.0)) > 1.0, "{zone:?}");
            assert_eq!(action(zone, ALT, 1.0, 0.0, 2.0), WheelAction::AllTrackHeights(NOTCH_TRACK_ZOOM), "{zone:?}");
            assert_eq!(action(zone, SHIFT, -1.0, 0.0, 2.0), WheelAction::ScrollTime(NOTCH_SCROLL_SHARE), "{zone:?}");
        }
    }

    #[test]
    fn sideways_scrolls_time_and_nothing_does_nothing() {
        assert_eq!(action(WheelZone::Waveform, NONE, 0.0, 1.0, 2.0), WheelAction::ScrollTime(NOTCH_SCROLL_SHARE));
        assert_eq!(action(WheelZone::TrackLanes, ALT, 0.0, -2.0, 2.0), WheelAction::ScrollTime(-2.0 * NOTCH_SCROLL_SHARE));
        assert_eq!(action(WheelZone::Waveform, NONE, 0.0, 0.0, 2.0), WheelAction::None);
        assert_eq!(action(WheelZone::Waveform, NONE, f32::NAN, 0.0, 2.0), WheelAction::None);
    }

    #[test]
    fn input_gathers_notches_and_unswaps_a_platform_shift_wheel() {
        let mut w = WheelInput::default();
        assert!(w.is_empty());
        w.add(0.0, 1.0, NONE);
        w.add(0.0, 1.0, NONE);
        assert_eq!((w.notches, w.sideways), (2.0, 0.0));
        let mut s = WheelInput::default();
        s.add(1.0, 0.0, SHIFT);
        assert_eq!((s.notches, s.sideways, s.mods), (1.0, 0.0, SHIFT), "macOS sends Shift+wheel sideways");
        let mut t = WheelInput::default();
        t.add(-1.0, 0.0, NONE);
        assert_eq!((t.notches, t.sideways), (0.0, 1.0), "a swipe to the left moves the view right in egui's sign");
        t.add(f32::NAN, 1.0, NONE);
        assert_eq!(t.notches, 0.0);
    }
}
