//! The Multitrack editor view (f103): track headers (name, mute, solo, volume) and a timeline
//! that draws each track's clips as plain boxes, over `wavcraft_core::multitrack`. Also the
//! control verbs `SESSION`, `TRACK`, `CLIP`, `CLIPPROP` and `VIEW`, so a script can drive it.

use crate::theme;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::wheel;
use egui::{Rect, Sense, Stroke, StrokeKind, pos2, vec2};

mod menu;
use menu::MtCmd;
pub use menu::MtRequest;
use soundcraft_playback::Player as DevicePlayer;
use wavcraft_core::Document;
use wavcraft_core::mtplay::{PlaybackSession, SilentPlayer};
use wavcraft_core::mtrecord::{FAKE_CHANNELS, Recorder};
use wavcraft_core::multitrack::automation::parse_param;
use wavcraft_core::multitrack::soundcraft_model::{
    AutoParam, BitDepthSetting, BusId, ChannelFormat, ClipId, Fade, Route, SourceId, TrackId, TrackKind,
};
use wavcraft_core::multitrack::{AudioType, ClipProps, MtError, Multitrack, VideoMeta, bit_depth_from_bits, bits_of, parse_track_format};
use wavcraft_core::{session_file, sesx};

const HEADER_W: f32 = 240.0;
const ROW_H: f32 = 96.0;
/// The shortest a track gets: one row of header (name, M, S, R), as Audition's smallest.
const MIN_ROW_H: f32 = 40.0;
const MAX_ROW_H: f32 = 480.0;
/// The height of one row of track-header controls, spacing included.
const HEADER_ROW_H: f32 = 22.0;
const RULER_H: f32 = 22.0;
const PEAK_BINS_PER_SEC: f32 = 250.0;

/// The Multitrack Editor's tool, as Audition's toolbar: the Move tool (V, the default) drags
/// clips anywhere on them; the Time Selection tool (T) drags out a time selection, and moves a
/// clip only by its title bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MtTool {
    #[default]
    Move,
    TimeSelection,
}

/// A clip being dragged with the Move tool.
#[derive(Clone, Debug)]
struct ClipDrag {
    /// The clip under the pointer when the drag began, and its track then.
    clip: ClipId,
    track: TrackId,
    /// Where the press was (the clips follow the pointer from there).
    press: egui::Pos2,
    /// Every clip that moves (its group too, unless groups are suspended), with its track and
    /// start when the drag began.
    moving: Vec<(ClipId, TrackId, i64)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum HeaderTab {
    #[default]
    Fx,
    Io,
}

fn clip_tint(r: u8, g: u8, b: u8, muted: bool, dark_mix: f32) -> egui::Color32 {
    let scale = if muted { dark_mix * 0.55 } else { dark_mix };
    let mix = |v: u8| ((f32::from(v) * scale + 14.0).clamp(0.0, 255.0)) as u8;
    theme::rgb(mix(r), mix(g), mix(b))
}

/// Cached min/max amplitude peaks per channel for one loaded clip source, for fast clip waveform drawing.
struct SourcePeaks {
    channels: usize,
    frames: usize,
    sample_rate: u32,
    bins_per_sec: f32,
    peaks: Vec<Vec<(f32, f32)>>,
}

impl SourcePeaks {
    fn build(buf: &wavcraft_core::multitrack::ModelBuffer) -> SourcePeaks {
        let channels = buf.channels.len();
        let frames = buf.frames();
        let rate = buf.sample_rate.max(1);
        let frames_per_bin = ((rate as f32 / PEAK_BINS_PER_SEC).round() as usize).max(1);
        let bin_count = frames.div_ceil(frames_per_bin);
        let mut peaks = Vec::with_capacity(channels);
        for ch in &buf.channels {
            let mut row = Vec::with_capacity(bin_count);
            for chunk in ch.chunks(frames_per_bin) {
                let (mut lo, mut hi) = (0.0f32, 0.0f32);
                for &s in chunk {
                    lo = lo.min(s);
                    hi = hi.max(s);
                }
                row.push((lo, hi));
            }
            peaks.push(row);
        }
        SourcePeaks { channels, frames, sample_rate: rate, bins_per_sec: rate as f32 / frames_per_bin as f32, peaks }
    }
}

fn format_mt_time(secs: f64) -> String {
    let s = secs.max(0.0);
    let mins = (s / 60.0).floor() as u64;
    let rem = s - (mins as f64) * 60.0;
    format!("{mins}:{rem:02.0}")
}

fn format_mt_timecode(secs: f64) -> String {
    let s = secs.max(0.0);
    let mins = (s / 60.0).floor() as u64;
    let rem = s - (mins as f64) * 60.0;
    format!("{mins}:{rem:06.3}")
}

fn brighten_wave(c: egui::Color32) -> egui::Color32 {
    let lift = |v: u8| ((f32::from(v) * 1.25 + 32.0).clamp(0.0, 255.0)) as u8;
    theme::rgb(lift(c.r()), lift(c.g()), lift(c.b()))
}

fn draw_clip_waveform(
    p: &egui::Painter,
    body: Rect,
    peaks: &SourcePeaks,
    offset_samples: i64,
    length_samples: i64,
    gain_db: f32,
    colour: egui::Color32,
) {
    if body.width() < 2.0 || body.height() < 6.0 || peaks.peaks.is_empty() || length_samples <= 0 {
        return;
    }
    let ch_count = peaks.peaks.len().min(2);
    let lane_h = body.height() / ch_count as f32;
    let gain = 10.0f32.powf(gain_db / 20.0).clamp(0.0, 8.0);
    let rate = f64::from(peaks.sample_rate.max(1));
    let start_sec = (offset_samples.max(0) as f64) / rate;
    let dur_sec = (length_samples as f64) / rate;
    let cols = (body.width().ceil() as usize).clamp(1, 2400);
    let col_w = body.width() / cols as f32;
    let wave_col = brighten_wave(colour);
    let mid_col = theme::with_alpha(colour, 90);
    for (ci, row) in peaks.peaks.iter().take(ch_count).enumerate() {
        if row.is_empty() {
            continue;
        }
        let top = body.top() + ci as f32 * lane_h;
        let mid = top + lane_h * 0.5;
        let half = (lane_h * 0.5 - 1.5).max(1.0);
        p.line_segment([pos2(body.left(), mid), pos2(body.right(), mid)], Stroke::new(1.0, mid_col));
        for col in 0..cols {
            let t0 = start_sec + dur_sec * (col as f64 / cols as f64);
            let t1 = start_sec + dur_sec * ((col + 1) as f64 / cols as f64);
            let b0 = ((t0 * f64::from(peaks.bins_per_sec)).floor() as usize).min(row.len() - 1);
            let b1 = ((t1 * f64::from(peaks.bins_per_sec)).ceil() as usize).clamp(b0 + 1, row.len());
            let (mut lo, mut hi) = (0.0f32, 0.0f32);
            for &(a, b) in &row[b0..b1] {
                lo = lo.min(a);
                hi = hi.max(b);
            }
            let y_top = mid - (hi * gain).clamp(-1.0, 1.0) * half;
            let y_bot = mid - (lo * gain).clamp(-1.0, 1.0) * half;
            let x = body.left() + (col as f32 + 0.5) * col_w;
            if (y_bot - y_top).abs() < 0.75 {
                p.line_segment([pos2(x, mid - 0.5), pos2(x, mid + 0.5)], Stroke::new(col_w.max(1.0), wave_col));
            } else {
                p.line_segment([pos2(x, y_top), pos2(x, y_bot)], Stroke::new(col_w.max(1.0), wave_col));
            }
        }
    }
}

/// The session's transport (f114): a device player, or the silent clock under `WAVCRAFT_NO_AUDIO=1`.
/// Only output is ever opened; no input device.
#[derive(Default)]
pub struct Transport {
    device: Option<DevicePlayer>,
    silent: Option<SilentPlayer>,
    snapshot: Option<Arc<PlaybackSession>>,
    playing: bool,
}

impl Transport {
    fn no_audio() -> bool {
        std::env::var_os("WAVCRAFT_NO_AUDIO").is_some_and(|v| v == "1")
    }

    /// Snapshot the session and play it from `from` (session frames).
    pub fn play(&mut self, mt: &Multitrack, from: i64) {
        self.stop();
        let ps = Arc::new(PlaybackSession::new(mt));
        if Self::no_audio() {
            match &self.silent {
                Some(p) => p.set_session(Arc::clone(&ps)),
                None => self.silent = Some(SilentPlayer::new(Arc::clone(&ps))),
            }
            if let Some(p) = &self.silent {
                p.play(from);
            }
        } else {
            let p = DevicePlayer::new(Arc::clone(&ps.session));
            p.play(from, None, None);
            self.device = Some(p);
        }
        self.snapshot = Some(ps);
        self.playing = true;
    }

    pub fn stop(&mut self) {
        if let Some(p) = &self.silent {
            p.stop();
        }
        if let Some(p) = self.device.take() {
            p.stop();
        }
        self.playing = false;
    }

    /// The playhead, in session frames.
    pub fn position(&self) -> i64 {
        match (&self.silent, &self.device) {
            (Some(p), _) if Self::no_audio() => p.position(),
            (_, Some(p)) => p.position(),
            _ => 0,
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn underruns(&self) -> u64 {
        self.snapshot.as_ref().map_or(0, |s| s.underruns())
    }

    /// Stops at the end of the content; call every frame.
    fn tick(&mut self, end: i64) {
        if self.playing && self.position() >= end {
            self.stop();
        }
    }
}

/// File › New › Multitrack Session…: the fields being typed.
pub struct NewDialog {
    name: String,
    /// Where the session file is made (as Audition does on OK); empty keeps it unsaved.
    folder: String,
    rate: u32,
    bits: u32,
    five_one: bool,
    /// The name field takes the keyboard on the dialog's first frame.
    focus_name: bool,
}

/// The sample rates the New Multitrack Session dialog lists, as Audition's does.
const DIALOG_RATES: [u32; 13] = [192_000, 176_400, 96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 22_050, 16_000, 11_025, 8_000, 6_000];

/// The Clip Properties panel's fields while it is open (f119); tempo fields are text so a
/// half-typed number is not lost, and empty means "not set".
struct PropsForm {
    track: TrackId,
    clip: ClipId,
    name: String,
    gain: f32,
    fade_in_ms: f32,
    fade_out_ms: f32,
    muted: bool,
    locked: bool,
    bpm: String,
    beats: String,
    key: String,
}

/// The Multitrack view's state: the session (if one was made), which view is up, and the small
/// bits of UI state around it.
pub struct MtView {
    pub mt: Option<Multitrack>,
    /// The Multitrack editor is the one shown (otherwise the Waveform editor).
    pub show: bool,
    dialog: Option<NewDialog>,
    selected: Option<TrackId>,
    /// The clip the Clip Properties panel is about (f119): its track and id.
    sel_clip: Option<(TrackId, ClipId)>,
    /// The clips picked for an audio type (f123): a click picks one; Shift or Ctrl adds or removes it.
    pub(crate) sel_clips: Vec<ClipId>,
    props: Option<PropsForm>,
    rename: Option<(TrackId, String)>,
    pub message: Option<String>,
    pub transport: Transport,
    /// Where take files are written (f120); the app sets it from the session folder.
    pub take_dir: PathBuf,
    recorder: Option<Recorder>,
    arm_input: usize,
    /// A clip the user asked to edit in the Waveform editor (track, 1-based position); the app
    /// takes it each frame (f116).
    pub edit_request: Option<(TrackId, usize)>,
    px_per_sec: f32,
    import_at: f64,
    sessions_made: u32,
    /// The New Multitrack Session dialog's last folder and (rate, bits, 5.1), offered next time.
    last_new_folder: Option<PathBuf>,
    last_new_format: (u32, u32, bool),
    /// The ruler drag in progress: the time it started at.
    ruler_drag: Option<f64>,
    /// Normalize a mixdown to this peak (menu check box).
    pub mix_normalize: bool,
    /// Tracks whose automation lane is showing, and which parameter (f109).
    lanes: HashMap<TrackId, AutoParam>,
    /// The point being dragged: track, parameter, index.
    dragging: Option<(TrackId, AutoParam, usize)>,
    /// Counts the sessions loaded in place of another (SESSION new or open, File menu); a clip
    /// edit remembers it, so Return refuses to write into a session other than the one it came from (f116, #979).
    session_gen: u64,
    /// Cached per-source amplitude peak envelopes for drawing waveforms inside multitrack clips.
    peak_cache: HashMap<SourceId, SourcePeaks>,
    /// The clip drag in progress (Move tool: left, right and onto other tracks).
    clip_drag: Option<ClipDrag>,
    /// Active clip edge trim: (track, clip, is_start_edge, original edge sample, press x).
    clip_trim: Option<(TrackId, ClipId, bool, i64, f32)>,
    /// Horizontal scroll offset of the timeline scroll area (pixels), synced with the overview navigator.
    scroll_x: f32,
    /// Last measured timeline lane width in points (for navigator and Selection/View readout).
    last_lane_width: f32,
    /// Toggle for showing inline punch in/out controls in the slim multitrack bar.
    show_punch: bool,
    /// Track row and lane rects from the most recent frame, for drag-and-drop targeting.
    last_rows: Vec<(TrackId, Rect, Rect)>,
    /// Outer rect of the multitrack timeline scroll area, as a forgiving fallback drop zone.
    last_canvas_rect: Option<Rect>,
    /// Pointer position when dragging a file (internal or OS) over the multitrack timeline.
    pub drop_hover_pos: Option<egui::Pos2>,
    /// Active track-header mode (`I/O` routing view or `fx` effects view).
    header_tab: HeaderTab,
    /// Per-track custom heights in points (resized by dragging the bottom edge of a track header).
    track_heights: HashMap<TrackId, f32>,
    /// Vertical scroll offset of the track list (pixels): the wheel scrolls it, as in Audition.
    scroll_y: f32,
    /// Last frame's time ruler and overview navigator rects, for the wheel zones.
    last_ruler_rect: Option<Rect>,
    last_nav_rect: Option<Rect>,
    /// A time selection being dragged in a track lane (Time Selection tool): the time it started at.
    lane_drag: Option<f64>,
    /// The Multitrack tool (Move or Time Selection).
    pub tool: MtTool,
    /// Undo and redo: the session before each edit, and which session they belong to.
    undo: Vec<wavcraft_core::multitrack::soundcraft_model::Session>,
    redo: Vec<wavcraft_core::multitrack::soundcraft_model::Session>,
    undo_gen: u64,
    /// Clips copied with Copy or Cut.
    clipboard: wavcraft_core::multitrack::clip_ops::ClipboardClips,
    /// Groups > Suspend Groups: grouped clips move one by one.
    suspend_groups: bool,
    /// The Session Properties and Add Tracks dialogs, while open.
    session_props: Option<menu::SessionPropsForm>,
    add_tracks: Option<menu::AddTracksForm>,
    /// What the app must do for a menu command (a mixdown); it takes it each frame.
    pub request: Option<MtRequest>,
}

impl Default for MtView {
    fn default() -> Self {
        MtView {
            mt: None,
            show: false,
            dialog: None,
            selected: None,
            sel_clip: None,
            sel_clips: Vec::new(),
            props: None,
            rename: None,
            message: None,
            transport: Transport::default(),
            take_dir: std::env::temp_dir().join("wavcraft-takes"),
            recorder: None,
            arm_input: 1,
            edit_request: None,
            px_per_sec: 32.0,
            import_at: 0.0,
            sessions_made: 0,
            last_new_folder: None,
            last_new_format: (48_000, 32, false),
            ruler_drag: None,
            mix_normalize: false,
            lanes: HashMap::new(),
            dragging: None,
            session_gen: 0,
            peak_cache: HashMap::new(),
            clip_drag: None,
            clip_trim: None,
            scroll_x: 0.0,
            last_lane_width: 800.0,
            show_punch: false,
            last_rows: Vec::new(),
            last_canvas_rect: None,
            drop_hover_pos: None,
            header_tab: HeaderTab::Fx,
            track_heights: HashMap::new(),
            scroll_y: 0.0,
            last_ruler_rect: None,
            last_nav_rect: None,
            lane_drag: None,
            tool: MtTool::Move,
            undo: Vec::new(),
            redo: Vec::new(),
            undo_gen: 0,
            clipboard: Vec::new(),
            suspend_groups: false,
            session_props: None,
            add_tracks: None,
            request: None,
        }
    }
}

impl MtView {
    /// The session generation: it changes each time a session is loaded in place of another (f116, #979).
    pub fn session_gen(&self) -> u64 {
        self.session_gen
    }

    /// What Mixdown needs: the session and the options (`selected_only`: just the picked clips).
    pub fn mixdown_input(
        &self,
        selected_only: bool,
        normalize_db: Option<f32>,
    ) -> Result<(wavcraft_core::multitrack::soundcraft_model::Session, wavcraft_core::mixdown::MixdownOptions), MtError> {
        let mt = self.mt.as_ref().ok_or_else(|| MtError("no session: File > New > Multitrack Session first".into()))?;
        let only_clips = selected_only.then(|| self.sel_clips.clone());
        if selected_only && self.sel_clips.is_empty() {
            return Err(MtError("no clips are selected: click clips in the Multitrack editor first".into()));
        }
        Ok((mt.session.clone(), wavcraft_core::mixdown::MixdownOptions { only_clips, normalize_db, range: None }))
    }

    /// Open the New Multitrack Session dialog (as Audition's: the name starts empty, OK waits for one,
    /// and the folder, rate, depth and mix start as last time).
    pub fn open_dialog(&mut self) {
        let folder = self
            .last_new_folder
            .clone()
            .or_else(|| dirs::document_dir().map(|d| d.join("WavCraft")))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (rate, bits, five_one) = self.last_new_format;
        self.dialog = Some(NewDialog { name: String::new(), folder, rate, bits, five_one, focus_name: true });
        self.message = None;
    }

    /// File › Save Session (`as_new` false: to the file it came from, asking only when it has none)
    /// or Save Session As…; supports both `.wcsession` and `.sesx`.
    pub fn save_session_dialog(&mut self, as_new: bool) {
        let Some(mt) = &mut self.mt else { return };
        let target = match (&mt.file, as_new) {
            (Some(f), false) => f.clone(),
            _ => {
                let is_sesx = mt.file.as_ref().is_some_and(|f| sesx::is_sesx_path(f));
                let default_ext = if is_sesx { sesx::SESX_EXTENSION } else { session_file::EXTENSION };
                let mut dlg = rfd::FileDialog::new();
                if is_sesx {
                    dlg = dlg.add_filter("SESX session", &[sesx::SESX_EXTENSION]).add_filter("WavCraft session", &[session_file::EXTENSION]);
                } else {
                    dlg = dlg.add_filter("WavCraft session", &[session_file::EXTENSION]).add_filter("SESX session", &[sesx::SESX_EXTENSION]);
                }
                dlg = dlg.set_file_name(format!("{}.{default_ext}", mt.name()));
                if let Some(dir) = mt.file.as_ref().and_then(|f| f.parent()) {
                    dlg = dlg.set_directory(dir);
                }
                match dlg.save_file() {
                    Some(p) => p,
                    None => return,
                }
            }
        };
        self.message = match mt.save_to(&target) {
            Ok(_) => None,
            Err(e) => Some(format!("Could not save the session: {e}")),
        };
    }

    /// File › Open Session… (supports `.sesx` and `.wcsession`).
    pub fn open_session_dialog(&mut self) -> Option<PathBuf> {
        let p = rfd::FileDialog::new()
            .add_filter("Multitrack sessions", &[sesx::SESX_EXTENSION, session_file::EXTENSION])
            .add_filter("SESX session", &[sesx::SESX_EXTENSION])
            .add_filter("WavCraft session", &[session_file::EXTENSION])
            .pick_file()?;
        self.open_session(&p).ok()?;
        Some(p)
    }

    /// Open a session file (`.wcsession` or `.sesx`); missing media opens offline and is reported in `message`.
    pub fn open_session(&mut self, path: &std::path::Path) -> Result<usize, MtError> {
        match Multitrack::open_from(path) {
            Ok((mt, offline)) => {
                self.track_heights.clear();
                for t in &mt.session.tracks {
                    if matches!(t.kind, TrackKind::Audio | TrackKind::Aux) {
                        self.track_heights.insert(t.id, t.height.points().clamp(MIN_ROW_H, MAX_ROW_H));
                    }
                }
                let end_s = mt.end_seconds();
                self.mt = Some(mt);
                self.session_gen = self.session_gen.wrapping_add(1);
                self.transport.stop();
                self.selected = None;
                self.sel_clip = None;
                self.sel_clips.clear();
                self.rename = None;
                self.peak_cache.clear();
                self.clip_drag = None;
                self.clip_trim = None;
                self.scroll_x = 0.0;
                if end_s > 1.0 && self.last_lane_width > 100.0 {
                    self.px_per_sec = ((self.last_lane_width - 24.0) / (end_s as f32 * 1.05)).clamp(4.0, 120.0);
                }
                self.show = true;
                self.message = (!offline.is_empty()).then(|| format!("Opened with {} file(s) offline: {}", offline.len(), offline.join("; ")));
                Ok(offline.len())
            }
            Err(e) => {
                self.message = Some(format!("Could not open the session: {e}"));
                Err(e)
            }
        }
    }

    fn create_with_master(&mut self, name: &str, rate: u32, depth: BitDepthSetting, master: ChannelFormat) -> Result<(), MtError> {
        if self.recorder.is_some() {
            return Err(MtError("recording: stop it first (SREC stop) so the takes are placed, then start a new session".into()));
        }
        self.mt = Some(Multitrack::new_with_master(name, rate, depth, master)?);
        self.session_gen = self.session_gen.wrapping_add(1);
        self.transport.stop();
        self.selected = None;
        self.sel_clips.clear();
        self.rename = None;
        self.peak_cache.clear();
        self.clip_drag = None;
        self.scroll_x = 0.0;
        self.show = true;
        Ok(())
    }

    /// Make sure a Multitrack session exists (creating a ready 48 kHz 32-bit float session with 6
    /// tracks when none is open) so clicking the Multitrack tab lands directly on a usable timeline.
    pub fn ensure_session(&mut self) {
        if self.mt.is_some() {
            return;
        }
        self.sessions_made += 1;
        let name = format!("Untitled Session {}", self.sessions_made);
        let depth = bit_depth_from_bits(32).unwrap_or_default();
        if self.create_with_master(&name, 48_000, depth, ChannelFormat::Stereo).is_ok()
            && let Some(mt) = &mut self.mt
        {
            for i in 1..=6 {
                let _ = mt.add_track(Some(&format!("Track {i}")), 2);
            }
            self.selected = mt.track_ids().first().copied();
        }
    }

    pub fn session_summary(&self) -> Option<(String, u32, u32)> {
        self.mt.as_ref().map(|mt| (mt.name().to_string(), mt.rate(), bits_of(mt.session.bit_depth)))
    }

    /// Resolve a screen position into `(TrackId, seconds)` when hovering over a multitrack track
    /// (or anywhere inside the multitrack canvas, falling back to the selected or first track).
    pub fn drop_target_at(&self, pos: egui::Pos2) -> Option<(TrackId, f64)> {
        for &(id, row, lane) in &self.last_rows {
            if row.contains(pos) {
                let at =
                    if pos.x >= lane.left() { f64::from(pos.x - lane.left()) / f64::from(self.px_per_sec.max(1.0)) } else { self.playhead_secs() };
                return Some((id, at.max(0.0)));
            }
        }
        if let Some(canvas) = self.last_canvas_rect
            && canvas.contains(pos)
            && let Some(&(fallback_id, _, first_lane)) =
                self.last_rows.iter().find(|&&(id, _, _)| self.selected == Some(id)).or_else(|| self.last_rows.first())
        {
            let at = if pos.x >= first_lane.left() {
                f64::from(pos.x - first_lane.left()) / f64::from(self.px_per_sec.max(1.0))
            } else {
                self.playhead_secs()
            };
            return Some((fallback_id, at.max(0.0)));
        }
        None
    }

    /// Insert one or more audio files onto consecutive tracks starting at the selected track
    /// (creating extra stereo tracks automatically if needed).
    pub fn insert_files_on_tracks(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        self.insert_files_on_tracks_at(paths, None)
    }

    /// Insert one or more audio files onto consecutive tracks starting at `target` (or the
    /// selected track at the playhead when `target` is `None`).
    pub fn insert_files_on_tracks_at(&mut self, paths: &[PathBuf], target: Option<(TrackId, f64)>) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        self.ensure_session();
        let Some(mt) = &mut self.mt else { return Err("no multitrack session".to_string()) };
        let ids = mt.track_ids();
        let (target_track, at) = match target {
            Some((tid, sec)) => (Some(tid), sec.max(0.0)),
            None => (self.selected, mt.playhead_seconds()),
        };
        let start_idx = target_track.and_then(|sel| ids.iter().position(|id| *id == sel)).unwrap_or(0);
        for (offset, path) in paths.iter().enumerate() {
            while mt.track_ids().len() <= start_idx + offset {
                if let Err(e) = mt.add_track(None, 2) {
                    let msg = e.to_string();
                    self.message = Some(msg.clone());
                    return Err(msg);
                }
            }
            let Some(tid) = mt.track_ids().get(start_idx + offset).copied() else {
                let msg = "no track available".to_string();
                self.message = Some(msg.clone());
                return Err(msg);
            };
            if let Err(e) = mt.add_clip_file(tid, path, at) {
                let msg = e.to_string();
                self.message = Some(msg.clone());
                return Err(msg);
            }
            self.selected = Some(tid);
        }
        self.message = None;
        Ok(())
    }

    /// Insert an open Waveform `Document` onto `target` (or the selected track at the playhead).
    pub fn insert_document_at(&mut self, doc: &Document, target: Option<(TrackId, f64)>) -> Result<(), String> {
        self.ensure_session();
        let Some(mt) = &mut self.mt else { return Err("no multitrack session".to_string()) };
        let (tid, at) = match target {
            Some((tid, sec)) if mt.session.track(tid).is_some() => (tid, sec.max(0.0)),
            _ => {
                let Some(tid) = self.selected.filter(|id| mt.session.track(*id).is_some()).or_else(|| mt.track_ids().first().copied()) else {
                    let msg = "no track available".to_string();
                    self.message = Some(msg.clone());
                    return Err(msg);
                };
                (tid, mt.playhead_seconds())
            }
        };
        if let Err(e) = mt.add_clip_document(tid, doc, at) {
            let msg = e.to_string();
            self.message = Some(msg.clone());
            return Err(msg);
        }
        self.selected = Some(tid);
        self.message = None;
        Ok(())
    }

    pub fn is_playing(&self) -> bool {
        self.transport.is_playing()
    }

    pub fn is_recording(&self) -> bool {
        self.recorder.is_some()
    }

    pub fn playhead_secs(&self) -> f64 {
        let Some(mt) = &self.mt else { return 0.0 };
        if self.transport.is_playing() { self.transport.position() as f64 / f64::from(mt.rate().max(1)) } else { mt.playhead_seconds() }
    }

    pub fn timecode_text(&self) -> String {
        format_mt_timecode(self.playhead_secs())
    }

    pub fn toggle_play(&mut self) {
        let Some(mt) = &mut self.mt else { return };
        if self.transport.is_playing() {
            let at = self.transport.position() as f64 / f64::from(mt.rate().max(1));
            self.transport.stop();
            let _ = mt.set_playhead(at);
        } else if mt.session.content_end() > 0 {
            let start = mt.session.edit.playhead.max(0);
            let end = mt.session.content_end();
            self.transport.play(mt, if start < end { start } else { 0 });
        }
    }

    pub fn stop(&mut self) {
        if self.recorder.is_some() {
            self.toggle_record();
            return;
        }
        self.transport.stop();
    }

    pub fn toggle_record(&mut self) {
        let Some(mt) = &mut self.mt else { return };
        let mut failure = None;
        if self.recorder.is_some() {
            note(&mut failure, stop_recording(&mut self.recorder, mt, &mut self.transport).and_then(|(n, f)| stop_result(n, &f)).map(|_| ()));
        } else {
            let at = mt.playhead_seconds();
            note(&mut failure, start_recording(&mut self.recorder, mt, &mut self.transport, &self.take_dir, at));
        }
        if failure.is_some() {
            self.message = failure;
        }
    }

    pub fn go_start(&mut self) {
        if let Some(mt) = &mut self.mt {
            let _ = mt.set_playhead(0.0);
        }
        self.scroll_x = 0.0;
    }

    pub fn go_end(&mut self) {
        if let Some(mt) = &mut self.mt {
            let end = mt.end_seconds();
            let _ = mt.set_playhead(end);
        }
    }

    pub fn zoom_in(&mut self) {
        self.px_per_sec = (self.px_per_sec * 1.4).clamp(4.0, 600.0);
    }

    pub fn zoom_out(&mut self) {
        self.px_per_sec = (self.px_per_sec / 1.4).clamp(4.0, 600.0);
    }

    pub fn zoom_fit(&mut self) {
        if let Some(mt) = &self.mt {
            let total = (mt.end_seconds() + 10.0).max(30.0) as f32;
            let lane_w = self.last_lane_width.max(200.0);
            self.px_per_sec = (lane_w / total).clamp(4.0, 600.0);
            self.scroll_x = 0.0;
        }
    }

    pub fn selection_and_view_secs(&self) -> (Option<(f64, f64)>, (f64, f64)) {
        let Some(mt) = &self.mt else { return (None, (0.0, 0.0)) };
        let v0 = f64::from((self.scroll_x / self.px_per_sec.max(1.0)).max(0.0));
        let v1 = v0 + f64::from(self.last_lane_width.max(1.0) / self.px_per_sec.max(1.0));
        (mt.selection_seconds(), (v0, v1))
    }

    fn ensure_peaks(&mut self, source: SourceId) {
        let Some(mt) = &self.mt else { return };
        let Some(loaded) = mt.session.pool.get(source) else { return };
        let stale = self.peak_cache.get(&source).is_none_or(|p| p.frames != loaded.buffer.frames() || p.channels != loaded.buffer.channels.len());
        if stale {
            self.peak_cache.insert(source, SourcePeaks::build(&loaded.buffer));
        }
    }

    /// One frame's wheel over the Multitrack Editor, by zone (core `wheel`): the zones are the
    /// rects drawn on the last frame.
    fn handle_wheel(&mut self, ui: &egui::Ui) {
        let input = crate::app::wheel_input(ui);
        let Some(pointer) = ui.input(|i| i.pointer.hover_pos()) else { return };
        if input.is_empty() || !ui.rect_contains_pointer(ui.max_rect()) {
            return;
        }
        let row = self.last_rows.iter().find(|(_, row, _)| row.contains(pointer)).copied();
        let zone = if self.last_nav_rect.is_some_and(|r| r.contains(pointer)) {
            wheel::WheelZone::Navigator
        } else if self.last_ruler_rect.is_some_and(|r| r.contains(pointer)) {
            wheel::WheelZone::TimeRuler
        } else if let Some((_, _, lane)) = row {
            if lane.contains(pointer) { wheel::WheelZone::TrackLanes } else { wheel::WheelZone::TrackHeaders }
        } else if let Some(canvas) = self.last_canvas_rect.filter(|r| r.contains(pointer)) {
            // A bus or the master row, or below the last track: the header column is the left one.
            let header_right = self.last_rows.first().map_or(canvas.left() + HEADER_W, |(_, r, _)| r.left() + HEADER_W);
            if pointer.x < header_right { wheel::WheelZone::TrackHeaders } else { wheel::WheelZone::TrackLanes }
        } else {
            return;
        };
        let zoom_factor = 2.0; // the Waveform editor's default Zoom In / Out factor: 4/3 a notch
        match wheel::action(zone, input.mods, input.notches, input.sideways, zoom_factor) {
            wheel::WheelAction::ZoomTime(f) => {
                let old = self.px_per_sec.max(1.0);
                let new = (old * f as f32).clamp(4.0, 600.0);
                // Keep the time under the pointer (the navigator: the middle of the view) where it is.
                let time0_x = self.last_ruler_rect.map_or(pointer.x, |r| r.left() + HEADER_W);
                let anchor_x = if zone == wheel::WheelZone::Navigator { time0_x + self.last_lane_width * 0.5 } else { pointer.x };
                let t = (anchor_x - time0_x) / old;
                let unscrolled = time0_x + self.scroll_x;
                self.px_per_sec = new;
                self.scroll_x = (unscrolled + t * new - anchor_x).max(0.0);
            }
            wheel::WheelAction::ScrollTime(share) => {
                self.scroll_x = (self.scroll_x + share * self.last_lane_width.max(1.0)).max(0.0);
            }
            wheel::WheelAction::ScrollTracks(px) => self.scroll_y = (self.scroll_y + px).max(0.0),
            wheel::WheelAction::AllTrackHeights(f) => {
                // Every track by the same factor, keeping the point under the pointer where it is.
                let mut ids = self.mt.as_ref().map(Multitrack::track_ids).unwrap_or_default();
                ids.extend(self.mt.as_ref().map(Multitrack::bus_track_ids).unwrap_or_default());
                let (mut before, mut after) = (0.0_f32, 0.0_f32);
                for id in ids {
                    let h = self.track_heights.get(&id).copied().unwrap_or(ROW_H).clamp(MIN_ROW_H, MAX_ROW_H);
                    let next = (h * f).clamp(MIN_ROW_H, MAX_ROW_H);
                    self.track_heights.insert(id, next);
                    (before, after) = (before + h, after + next);
                }
                if before > 0.0 {
                    let ratio = after / before;
                    let top = self.last_canvas_rect.map_or(pointer.y, |r| r.top());
                    let tracks_y = (pointer.y - top + self.scroll_y - RULER_H).max(0.0);
                    self.scroll_y = (RULER_H + tracks_y * ratio - (pointer.y - top)).max(0.0);
                }
            }
            _ => {}
        }
    }

    /// Full-width overview navigator bar above the Multitrack timeline: draws colored clip mini-bars
    /// for every track, the current visible viewport box, and the playhead; click or drag to pan.
    fn draw_navigator(&mut self, ui: &mut egui::Ui, total_secs: f64) {
        let Some(mt) = &self.mt else { return };
        let nav_h = theme::metrics().studio_mt_nav_height;
        let avail_w = ui.available_width().max(60.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(avail_w, nav_h), Sense::click_and_drag());
        self.last_nav_rect = Some(rect);
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, theme::pal().black);
        let total = total_secs.max(1.0);
        let ids = mt.track_ids();
        let track_n = ids.len().max(1);
        let band_h = ((rect.height() - 4.0) / track_n as f32).max(2.0);
        let rate = f64::from(mt.rate().max(1));
        for (ti, id) in ids.iter().enumerate() {
            let Some(t) = mt.session.track(*id) else { continue };
            let [r, g, b] = t.color;
            let col = theme::rgb(r, g, b);
            let y0 = rect.top() + 2.0 + ti as f32 * band_h;
            for c in t.clips() {
                let s0 = (c.start as f64 / rate) / total;
                let s1 = ((c.start + c.length) as f64 / rate) / total;
                let x0 = rect.left() + (s0.clamp(0.0, 1.0) as f32) * rect.width();
                let x1 = (rect.left() + (s1.clamp(0.0, 1.0) as f32) * rect.width()).max(x0 + 2.0);
                p.rect_filled(Rect::from_min_max(pos2(x0, y0), pos2(x1, (y0 + band_h - 1.0).max(y0 + 1.5))), 0.0, col);
            }
        }
        // Visible viewport handle: sleek translucent frame with subtle border.
        let view_secs = f64::from(self.last_lane_width.max(1.0) / self.px_per_sec.max(1.0));
        let v0_frac = (f64::from(self.scroll_x) / f64::from(self.px_per_sec.max(1.0)) / total).clamp(0.0, 1.0) as f32;
        let v1_frac = ((f64::from(self.scroll_x) / f64::from(self.px_per_sec.max(1.0)) + view_secs) / total).clamp(0.0, 1.0) as f32;
        let vx0 = rect.left() + v0_frac * rect.width();
        let vx1 = (rect.left() + v1_frac * rect.width()).max(vx0 + 14.0).min(rect.right());
        let handle = Rect::from_min_max(pos2(vx0, rect.top() + 2.0), pos2(vx1, rect.bottom() - 2.0));
        p.rect_filled(handle, 3.0, theme::with_alpha(theme::pal().white, 24));
        p.rect_stroke(handle, 3.0, Stroke::new(1.5, theme::pal().text_dim), StrokeKind::Inside);

        // Playhead line in navigator.
        let ph_frac = (self.playhead_secs() / total).clamp(0.0, 1.0) as f32;
        let ph_x = rect.left() + ph_frac * rect.width();
        p.line_segment([pos2(ph_x, rect.top()), pos2(ph_x, rect.bottom())], Stroke::new(1.5, theme::pal().alert));
        p.line_segment([pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())], Stroke::new(1.0, theme::pal().divider));

        if (resp.clicked() || resp.dragged())
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let center_frac = f64::from(((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0));
            let target_start = (center_frac * total - view_secs * 0.5).max(0.0);
            let max_scroll = ((total as f32 * self.px_per_sec) - self.last_lane_width).max(0.0);
            self.scroll_x = (target_start as f32 * self.px_per_sec).clamp(0.0, max_scroll);
        }
    }

    /// The New Multitrack Session dialog, when it is up: laid out as Audition's (Session Name,
    /// Folder Location with Browse, Template, Sample Rate, Bit Depth, Mix; OK and Cancel). OK makes the
    /// session with six tracks, saves it into the folder when one is given, and shows the Multitrack
    /// Editor; Cancel (or Escape) leaves everything as it was.
    pub fn dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.dialog else { return };
        let (mut create, mut cancel) = (false, false);
        let field_w = 230.0;
        let label = |ui: &mut egui::Ui, text: &str| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(text));
        };
        egui::Window::new("New Multitrack Session").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(
            ctx,
            |ui| {
                egui::Grid::new("new-session").num_columns(3).spacing([8.0, 8.0]).show(ui, |ui| {
                    label(ui, "Session Name:");
                    let name = ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(field_w));
                    if d.focus_name {
                        name.request_focus();
                        d.focus_name = false;
                    }
                    if name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !d.name.trim().is_empty() {
                        create = true;
                    }
                    ui.end_row();
                    label(ui, "Folder Location:");
                    ui.add(egui::TextEdit::singleline(&mut d.folder).desired_width(field_w));
                    if ui.button("Browse...").clicked() {
                        let mut pick = rfd::FileDialog::new().set_title("Folder Location");
                        if !d.folder.is_empty() {
                            pick = pick.set_directory(&d.folder);
                        }
                        if let Some(dir) = pick.pick_folder() {
                            d.folder = dir.to_string_lossy().into_owned();
                        }
                    }
                    ui.end_row();
                    label(ui, "Template:");
                    egui::ComboBox::from_id_salt("new-template").width(field_w).selected_text("None").show_ui(ui, |ui| {
                        let _ = ui.selectable_label(true, "None");
                    });
                    ui.end_row();
                    label(ui, "Sample Rate:");
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("new-rate").width(field_w * 0.5).selected_text(d.rate.to_string()).show_ui(ui, |ui| {
                            for r in DIALOG_RATES {
                                ui.selectable_value(&mut d.rate, r, r.to_string());
                            }
                        });
                        ui.label("Hz");
                    });
                    ui.end_row();
                    label(ui, "Bit Depth:");
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("new-bits")
                            .width(field_w * 0.5)
                            .selected_text(if d.bits == 32 { "32 (float)".to_string() } else { d.bits.to_string() })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut d.bits, 32, "32 (float)");
                                ui.selectable_value(&mut d.bits, 24, "24");
                                ui.selectable_value(&mut d.bits, 16, "16");
                            });
                        ui.label("bits");
                    });
                    ui.end_row();
                    label(ui, "Mix:");
                    egui::ComboBox::from_id_salt("new-master").width(field_w * 0.5).selected_text(if d.five_one { "5.1" } else { "Stereo" }).show_ui(
                        ui,
                        |ui| {
                            ui.selectable_value(&mut d.five_one, false, "Stereo");
                            ui.selectable_value(&mut d.five_one, true, "5.1");
                        },
                    );
                    ui.end_row();
                });
                if let Some(m) = &self.message {
                    ui.colored_label(theme::pal().alert, m);
                }
                ui.add_space(theme::metrics().space_s);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    cancel = ui.button("Cancel").clicked();
                    let named = !d.name.trim().is_empty();
                    create |= ui.add_enabled(named, egui::Button::new("OK").min_size(egui::vec2(64.0, 0.0))).clicked();
                });
            },
        );
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            cancel = true;
        }
        if create {
            let (name, rate, bits, five_one) = (d.name.trim().to_string(), d.rate, d.bits, d.five_one);
            let folder = PathBuf::from(d.folder.trim());
            let master = if five_one { ChannelFormat::Surround51 } else { ChannelFormat::Stereo };
            let depth = bit_depth_from_bits(bits).unwrap_or_default();
            // Audition makes the session file in the folder on OK; one already there is not overwritten.
            let target = (!folder.as_os_str().is_empty()).then(|| folder.join(format!("{name}.{}", session_file::EXTENSION)));
            if let Some(t) = target.as_ref().filter(|t| t.exists()) {
                self.message = Some(format!("{} already exists; choose another name or folder", t.display()));
                return;
            }
            self.message = match self.create_with_master(&name, rate, depth, master) {
                Ok(()) => {
                    self.dialog = None;
                    self.last_new_format = (rate, bits, five_one);
                    if let Some(mt) = &mut self.mt {
                        for i in 1..=6 {
                            let _ = mt.add_track(Some(&format!("Track {i}")), 2);
                        }
                        self.selected = mt.track_ids().first().copied();
                    }
                    match target {
                        Some(t) => {
                            self.last_new_folder = Some(folder.clone());
                            let saved = std::fs::create_dir_all(&folder)
                                .map_err(|e| format!("cannot make {}: {e}", folder.display()))
                                .and_then(|()| self.mt.as_mut().map_or(Ok(()), |mt| mt.save_to(&t).map(|_| ()).map_err(|e| e.0)));
                            saved.err().map(|e| format!("the session is open but not saved: {e}"))
                        }
                        None => None,
                    }
                }
                Err(e) => Some(e.to_string()),
            };
        } else if cancel {
            self.dialog = None;
            self.message = None;
        }
    }

    /// The Multitrack editor: overview navigator, slim action strip, sleek track headers, and dark
    /// timeline with real stereo/mono clip waveforms and horizontal clip dragging.
    pub fn ui(&mut self, ui: &mut egui::Ui, doc: Option<&Document>) {
        if self.mt.is_none() {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.heading("Multitrack Editor");
                    ui.add_space(theme::metrics().space_m);
                    ui.horizontal(|ui| {
                        if ui.button("Quick New Session (48 kHz, 6 Tracks)").clicked() {
                            self.ensure_session();
                        }
                        if ui.button("New Session with Options…").clicked() {
                            self.open_dialog();
                        }
                        if ui.button("Open Session…").clicked() {
                            self.open_session_dialog();
                        }
                    });
                });
            });
            return;
        }
        // Refresh waveform peak caches before taking a mutable borrow of `self.mt`.
        let needed_sources: Vec<SourceId> = self
            .mt
            .as_ref()
            .map(|mt| mt.session.tracks.iter().flat_map(|t| t.clips().iter().filter_map(|c| c.source())).collect())
            .unwrap_or_default();
        for src in needed_sources {
            self.ensure_peaks(src);
        }

        let total_secs = self.mt.as_ref().map_or(60.0, |mt| (mt.end_seconds() + 30.0).max(120.0));
        self.draw_navigator(ui, total_secs);
        // The wheel, after Audition (`wheel` has the table): over the lanes it scrolls the track list,
        // over the headers (or with Alt) it zooms every track's height, Shift+wheel scrolls time and
        // Ctrl+wheel zooms time; over the ruler or the navigator it zooms time.
        self.handle_wheel(ui);
        let ctx = ui.ctx().clone();
        self.menu_dialogs(&ctx);
        // A command from a right-click menu or a Multitrack shortcut, run once the frame lets go of
        // the session.
        let mut pending: Option<MtCmd> = None;
        if !ctx.egui_wants_keyboard_input() {
            let (move_tool, split, ripple) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::V) && i.modifiers.is_none(),
                    i.key_pressed(egui::Key::K) && i.modifiers.command_only(),
                    i.key_pressed(egui::Key::Backspace) && i.modifiers.shift_only(),
                )
            });
            if move_tool {
                self.tool = MtTool::Move;
            }
            if split {
                pending = Some(MtCmd::Split);
            }
            if ripple {
                pending = Some(MtCmd::RippleClips);
            }
        }
        let menu_state = self.menu_state(doc);

        let Some(mt) = &mut self.mt else { return };
        let mut failure: Option<String> = None;
        let end_frames = mt.session.content_end();
        self.transport.tick(end_frames);
        if self.transport.is_playing() || self.recorder.is_some() {
            ui.ctx().request_repaint();
        }

        // Slim 1-row Multitrack action strip with I/O and fx track-header mode toggles.
        egui::Frame::NONE.fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(6, 3)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let io_on = self.header_tab == HeaderTab::Io;
                let io_btn = egui::Button::new(egui::RichText::new("I/O").color(if io_on { theme::pal().accent } else { theme::pal().text_dim }))
                    .small()
                    .fill(if io_on { theme::pal().well } else { theme::pal().track_header });
                if ui.add(io_btn).on_hover_text("Show track Inputs & Outputs in track headers").clicked() {
                    self.header_tab = HeaderTab::Io;
                }
                let fx_on = self.header_tab == HeaderTab::Fx;
                let fx_btn = egui::Button::new(egui::RichText::new("fx").color(if fx_on { theme::pal().accent } else { theme::pal().text_dim }))
                    .small()
                    .fill(if fx_on { theme::pal().well } else { theme::pal().track_header });
                if ui.add(fx_btn).on_hover_text("Show track Effects summary in track headers").clicked() {
                    self.header_tab = HeaderTab::Fx;
                }
                ui.separator();
                if ui.small_button("+ Stereo").on_hover_text("Add stereo track").clicked() {
                    note(&mut failure, mt.add_track(None, 2).map(|_| ()));
                }
                if ui.small_button("+ Mono").on_hover_text("Add mono track").clicked() {
                    note(&mut failure, mt.add_track(None, 1).map(|_| ()));
                }
                if ui.small_button("+ 5.1").on_hover_text("Add 5.1 surround track").clicked() {
                    note(&mut failure, mt.add_track_format(None, ChannelFormat::Surround51).map(|_| ()));
                }
                if ui.small_button("+ Bus").on_hover_text("Add stereo bus track").clicked() {
                    note(&mut failure, mt.add_bus_track(None, ChannelFormat::Stereo).map(|_| ()));
                }
                ui.separator();
                let target = self.selected.filter(|id| mt.session.track(*id).is_some()).or_else(|| mt.track_ids().first().copied());
                if ui
                    .add_enabled(target.is_some(), egui::Button::new("Import Clip…").small())
                    .on_hover_text("Import audio file onto the selected track at the playhead")
                    .clicked()
                    && let Some(t) = target
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Audio", &["wav", "wave", "bwf", "aif", "aiff", "flac", "mp3", "ogg", "m4a", "caf"])
                        .pick_file()
                {
                    let at = if self.import_at > 0.0 { self.import_at } else { mt.playhead_seconds() };
                    note(&mut failure, mt.add_clip_file(t, &path, at).map(|_| ()));
                }
                if ui
                    .add_enabled(target.is_some() && doc.is_some(), egui::Button::new("+ Open File").small())
                    .on_hover_text("Place open Waveform document on selected track")
                    .clicked()
                    && let (Some(t), Some(d)) = (target, doc)
                {
                    let at = if self.import_at > 0.0 { self.import_at } else { mt.playhead_seconds() };
                    note(&mut failure, mt.add_clip_document(t, d, at).map(|_| ()));
                }
                let sel = self.sel_clip.filter(|(t, c)| mt.session.track(*t).is_some_and(|t| t.clips().iter().any(|x| x.id == *c)));
                if ui
                    .add_enabled(sel.is_some(), egui::Button::new("Clip Props…").small())
                    .on_hover_text("Edit selected clip gain, name, and tempo")
                    .clicked()
                    && let Some((t, c)) = sel
                {
                    let (cl, m) = (mt.session.track(t).and_then(|t| t.clips().iter().find(|x| x.id == c)).cloned(), mt.clip_tempo(c));
                    if let Some(cl) = cl {
                        let sr = f64::from(mt.rate().max(1));
                        self.props = Some(PropsForm {
                            track: t,
                            clip: c,
                            name: cl.name,
                            gain: cl.gain_db,
                            fade_in_ms: (cl.fade_in.len as f64 / sr * 1000.0) as f32,
                            fade_out_ms: (cl.fade_out.len as f64 / sr * 1000.0) as f32,
                            muted: cl.muted,
                            locked: cl.time_locked,
                            bpm: m.bpm.map(|b| b.to_string()).unwrap_or_default(),
                            beats: m.beats.map(|b| b.to_string()).unwrap_or_default(),
                            key: m.key.unwrap_or_default(),
                        });
                    }
                }
                ui.separator();
                ui.toggle_value(&mut self.show_punch, "Punch").on_hover_text("Toggle punch-in range controls");
                if self.show_punch {
                    let rate = mt.session.sample_rate;
                    let (mut pin, mut pout) = mt.punch.range.map_or((0.0, 0.0), |r| (rate.seconds(r.start), rate.seconds(r.end)));
                    let moved = ui.add(egui::DragValue::new(&mut pin).speed(0.1).range(0.0..=36_000.0).suffix(" s")).changed()
                        | ui.add(egui::DragValue::new(&mut pout).speed(0.1).range(0.0..=36_000.0).suffix(" s")).changed();
                    if moved {
                        note(&mut failure, mt.punch.set(rate.samples(pin), rate.samples(pout.max(pin + 0.01))));
                    }
                    let mut on = mt.punch.on;
                    if ui.toggle_value(&mut on, "Active").changed() {
                        if on && mt.punch.range.is_none() {
                            failure = Some("set a punch range first".into());
                        } else {
                            mt.punch.on = on;
                        }
                    }
                }
                if ui.small_button("+ Marker").on_hover_text("Add marker at playhead").clicked() {
                    note(&mut failure, mt.add_marker_at_playhead().map(|_| ()));
                }
                if ui.small_button("+ Range").on_hover_text("Add marker from selection").clicked() {
                    note(&mut failure, mt.add_marker_from_selection().map(|_| ()));
                }
                ui.separator();
                egui::ComboBox::from_id_salt("type-filter").selected_text(mt.type_filter.map_or("All clips", AudioType::label)).show_ui(ui, |ui| {
                    ui.selectable_value(&mut mt.type_filter, None, "All clips");
                    for t in AudioType::ALL {
                        ui.selectable_value(&mut mt.type_filter, Some(t), t.label());
                    }
                });
                if !self.sel_clips.is_empty() {
                    let sel_ids = self.sel_clips.clone();
                    let kinds = sel_ids.iter().map(|c| mt.clip_type(*c)).collect::<Vec<_>>();
                    let current = match kinds.first() {
                        Some(k) if kinds.iter().all(|x| x == k) => k.map_or("Type: None", AudioType::label),
                        Some(_) => "Type: Mixed",
                        None => "Type: -",
                    };
                    egui::ComboBox::from_id_salt("clip-type").selected_text(current).show_ui(ui, |ui| {
                        for t in AudioType::ALL {
                            if ui.selectable_label(false, t.label()).clicked() {
                                note(&mut failure, mt.set_clip_type(&sel_ids, Some(t)));
                            }
                        }
                        if ui.selectable_label(false, "None").clicked() {
                            note(&mut failure, mt.set_clip_type(&sel_ids, None));
                        }
                    });
                }
                if let Some(m) = &self.message {
                    ui.colored_label(theme::pal().alert, m);
                }
            });
        });

        ui.separator();
        let avail_lane_w = (ui.available_width() - HEADER_W).max(200.0);
        self.last_lane_width = avail_lane_w;

        let mut ids = mt.track_ids();
        ids.extend(mt.bus_track_ids());
        let buses: Vec<(BusId, String)> = mt.session.busses.iter().map(|b| (b.id, b.name.clone())).collect();
        let width = (total_secs as f32 * self.px_per_sec).max(avail_lane_w);
        let mut remove = None;
        // A Move-tool drag that began on a clip this frame: the clip, its track and the press.
        let mut drag_begin: Option<(ClipId, TrackId, egui::Pos2)> = None;
        let mut trim_ended = false;
        let mut route_track: Option<(TrackId, Option<BusId>)> = None;
        let mut trim_clip_to: Option<(TrackId, ClipId, bool, i64)> = None;
        self.last_rows.clear();
        self.last_canvas_rect = Some(ui.available_rect_before_wrap());
        let drop_hover = self.drop_hover_pos;
        // The wheel is handled above (Audition's zones), so the area takes only its scroll bars.
        let area = egui::ScrollArea::both()
            .auto_shrink([false, false])
            .horizontal_scroll_offset(self.scroll_x)
            .vertical_scroll_offset(self.scroll_y)
            .scroll_source(egui::scroll_area::ScrollSource { mouse_wheel: false, ..Default::default() });
        let scroll_out = area.show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 1.0);
            // The time ruler, offset by the header column.
            let (rr, ruler_resp) = ui.allocate_exact_size(vec2(HEADER_W + width, RULER_H), Sense::click_and_drag());
            self.last_ruler_rect = Some(rr);
            let painter = ui.painter_at(rr);
            painter.rect_filled(rr, 0.0, theme::pal().ruler);
            painter.line_segment([pos2(rr.left(), rr.bottom()), pos2(rr.right(), rr.bottom())], Stroke::new(1.0, theme::pal().divider));
            painter.text(
                pos2(rr.left() + 8.0, rr.center().y),
                egui::Align2::LEFT_CENTER,
                "Tracks",
                egui::FontId::proportional(11.0),
                theme::pal().text_dim,
            );
            // Click sets the playhead. A drag scrubs the playhead with the Move tool (as Audition's ruler
            // does) and makes the time selection with the Time Selection tool.
            let time_at = |x: f32| f64::from(((x - rr.left() - HEADER_W) / self.px_per_sec).max(0.0));
            if let Some(p) = ruler_resp.interact_pointer_pos().filter(|p| p.x >= rr.left() + HEADER_W) {
                if ruler_resp.drag_started() {
                    self.ruler_drag = Some(time_at(p.x));
                }
                if let (true, Some(a)) = (ruler_resp.dragged(), self.ruler_drag) {
                    if self.tool == MtTool::Move {
                        let t = time_at(p.x);
                        let _ = (mt.set_playhead(t), mt.set_selection(t, t));
                    } else {
                        let _ = mt.set_selection(a, time_at(p.x));
                    }
                }
                if ruler_resp.clicked() {
                    let t = time_at(p.x);
                    let _ = (mt.set_playhead(t), mt.set_selection(t, t));
                }
            }
            if ruler_resp.drag_stopped() {
                self.ruler_drag = None;
            }
            let step = ruler_step(80.0 / self.px_per_sec);
            let mut tick_xs: Vec<f32> = Vec::new();
            let mut s = 0.0_f64;
            while (s as f32) * self.px_per_sec < width {
                let x = rr.left() + HEADER_W + s as f32 * self.px_per_sec;
                tick_xs.push(x);
                painter.line_segment([pos2(x, rr.bottom() - 6.0), pos2(x, rr.bottom())], Stroke::new(1.0, theme::pal().divider));
                painter.text(
                    pos2(x + 4.0, rr.top() + 3.0),
                    egui::Align2::LEFT_TOP,
                    format_mt_time(s),
                    egui::FontId::monospace(10.0),
                    theme::pal().text_dim,
                );
                s += step;
            }
            let rate_hz = f64::from(mt.rate().max(1));
            let xs = |samples: i64| rr.left() + HEADER_W + (samples as f64 / rate_hz) as f32 * self.px_per_sec;
            for m in &mt.session.markers {
                let (x0, x1) = (xs(m.start), xs(m.end));
                if m.end > m.start {
                    painter.rect_filled(
                        Rect::from_min_max(pos2(x0, rr.bottom() - 8.0), pos2(x1.max(x0 + 2.0), rr.bottom())),
                        0.0,
                        theme::pal().marker.gamma_multiply(0.45),
                    );
                }
                painter.line_segment([pos2(x0, rr.top()), pos2(x0, rr.bottom())], Stroke::new(1.5, theme::pal().marker));
                painter.text(pos2(x0 + 3.0, rr.top() + 10.0), egui::Align2::LEFT_TOP, &m.name, egui::FontId::proportional(10.0), theme::pal().marker);
            }
            if let Some(r) = mt.punch.range {
                let rate = mt.session.sample_rate;
                let band = Rect::from_min_max(
                    pos2(rr.left() + HEADER_W + rate.seconds(r.start) as f32 * self.px_per_sec, rr.top() + 12.0),
                    pos2(rr.left() + HEADER_W + rate.seconds(r.end) as f32 * self.px_per_sec, rr.bottom()),
                );
                let c = if mt.punch.on { theme::pal().alert } else { theme::pal().text_faint };
                painter.rect_filled(band, 0.0, c.gamma_multiply(0.45));
            }
            if let Some((a, b)) = mt.selection_seconds() {
                let r = Rect::from_min_max(
                    pos2(rr.left() + HEADER_W + a as f32 * self.px_per_sec, rr.top()),
                    pos2(rr.left() + HEADER_W + b as f32 * self.px_per_sec, rr.bottom()),
                );
                painter.rect_filled(r, 0.0, theme::pal().selection);
            }
            let ph_samples = if self.transport.is_playing() { self.transport.position() } else { mt.session.edit.playhead };
            let ph_x = xs(ph_samples);
            // Playhead handle cap on the timeline ruler.
            let cap = Rect::from_center_size(pos2(ph_x, rr.bottom() - 5.0), vec2(9.0, 9.0));
            painter.rect_filled(cap, 2.0, theme::pal().accent);

            for id in ids {
                let Some(t) = mt.session.track(id) else { continue };
                let is_bus = t.kind == TrackKind::Aux;
                let cur_out = t.mixer.output.clone();
                let cur_in_bus = match t.mixer.input {
                    Route::Bus(b) => Some(b),
                    _ => None,
                };
                let (name, chans, clips, [r, g, b]) = (t.name.clone(), t.channels(), t.clips().to_vec(), t.color);
                let fmt_label = match t.format {
                    ChannelFormat::Mono => "M",
                    ChannelFormat::Stereo => "St",
                    ChannelFormat::Surround51 => "5.1",
                    _ => t.format.label(),
                };
                let (mut mute, mut solo, mut vol) = (t.mixer.mute, t.mixer.solo, t.mixer.volume_db);
                let mut pan =
                    if t.mixer.pan.len() >= 2 { (t.mixer.pan[0] + t.mixer.pan[1]) * 0.5 } else { t.mixer.pan.first().copied().unwrap_or(0.0) };
                let mut pan_changed = false;
                let mut arm = t.mixer.record_arm;
                let row_h = self.track_heights.get(&id).copied().unwrap_or(ROW_H).clamp(MIN_ROW_H, MAX_ROW_H);
                let (row, _) = ui.allocate_exact_size(vec2(HEADER_W + width, row_h), Sense::hover());
                let header = Rect::from_min_size(row.min, vec2(HEADER_W - 2.0, row_h));
                let lane = Rect::from_min_size(pos2(row.left() + HEADER_W, row.top()), vec2(width, row_h));
                if !is_bus {
                    self.last_rows.push((id, row, lane));
                }
                let selected = self.selected == Some(id);
                let p = ui.painter();
                p.rect_filled(header, 0.0, if selected { theme::pal().track_header_selected } else { theme::pal().track_header });
                p.rect_filled(lane, 0.0, theme::pal().track_lane);
                p.line_segment([pos2(row.left(), row.bottom()), pos2(row.right(), row.bottom())], Stroke::new(1.0, theme::pal().well));
                p.line_segment([pos2(header.right(), row.top()), pos2(header.right(), row.bottom())], Stroke::new(2.0, theme::pal().well));
                let colour = theme::rgb(r, g, b);
                p.rect_filled(Rect::from_min_size(header.min, vec2(4.0, row_h)), 0.0, colour);

                // Track Header:
                // Row 1: Track Name + square M (green) / S (amber) / R (red) buttons
                // Row 2: Compact accent-colored Vol (dB) + Pan + format badge + menu
                // Row 3: Mode-specific I/O routing bars or fx summary
                // Row 4: Read automation toggle
                let mut h =
                    ui.new_child(egui::UiBuilder::new().max_rect(header.shrink2(vec2(8.0, 4.0))).layout(egui::Layout::top_down(egui::Align::Min)));
                h.spacing_mut().item_spacing = vec2(4.0, 3.0);
                h.horizontal(|ui| {
                    if let Some((rid, text)) = self.rename.as_mut().filter(|(rid, _)| *rid == id) {
                        let resp = ui.add(egui::TextEdit::singleline(text).desired_width(115.0));
                        resp.request_focus();
                        let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
                        if enter {
                            let to = text.clone();
                            note(&mut failure, mt.rename_track(*rid, &to));
                            self.rename = None;
                        } else if esc {
                            self.rename = None;
                        }
                    } else {
                        let l = ui.add(egui::Label::new(egui::RichText::new(&name).strong()).truncate().sense(Sense::click()));
                        if l.clicked() {
                            self.selected = Some(id);
                        }
                        if l.double_clicked() {
                            self.rename = Some((id, name.clone()));
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !is_bus {
                            let r_btn = egui::Button::new(egui::RichText::new("R").small().color(if arm {
                                theme::pal().white
                            } else {
                                theme::pal().text_dim
                            }))
                            .fill(if arm { theme::pal().alert } else { theme::pal().button_off });
                            if ui.add_sized([20.0, 18.0], r_btn).on_hover_text("Arm track for recording").clicked() {
                                arm = !arm;
                            }
                        } else {
                            ui.label(egui::RichText::new("BUS").small().color(theme::pal().accent));
                        }
                        let s_btn =
                            egui::Button::new(egui::RichText::new("S").small().color(if solo { theme::pal().black } else { theme::pal().text_dim }))
                                .fill(if solo { theme::pal().caution } else { theme::pal().button_off });
                        if ui.add_sized([20.0, 18.0], s_btn).on_hover_text("Solo track").clicked() {
                            solo = !solo;
                        }
                        let m_btn =
                            egui::Button::new(egui::RichText::new("M").small().color(if mute { theme::pal().white } else { theme::pal().text_dim }))
                                .fill(if mute { theme::pal().ok } else { theme::pal().button_off });
                        if ui.add_sized([20.0, 18.0], m_btn).on_hover_text("Mute track").clicked() {
                            mute = !mute;
                        }
                    });
                });
                // As in Audition, a shorter track shows fewer rows of its header: at the smallest, only
                // the name and M, S, R.
                let header_rows = ((row_h - 8.0 + 3.0) / HEADER_ROW_H).floor() as usize;
                if header_rows >= 2 {
                    h.horizontal(|ui| {
                        ui.weak("Vol");
                        let vol_dv = ui
                            .add(egui::DragValue::new(&mut vol).speed(0.2).range(-60.0..=12.0).fixed_decimals(1).suffix(" dB"))
                            .on_hover_text("Track volume (drag to change; double-click to reset to 0 dB)");
                        if vol_dv.double_clicked() {
                            vol = 0.0;
                        }
                        let pan_text = if pan.abs() < 0.01 {
                            "C".to_string()
                        } else if pan < 0.0 {
                            format!("L{:.0}", -pan * 100.0)
                        } else {
                            format!("R{:.0}", pan * 100.0)
                        };
                        ui.weak("Pan");
                        let pan_dv = ui
                            .add(egui::DragValue::new(&mut pan).speed(0.02).range(-1.0..=1.0).custom_formatter(|_, _| pan_text.clone()))
                            .on_hover_text("Track pan (-100% L to +100% R; double-click to center)");
                        if pan_dv.changed() {
                            pan_changed = true;
                        }
                        if pan_dv.double_clicked() {
                            pan = 0.0;
                            pan_changed = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.menu_button("...", |ui| {
                                if ui.button("Rename Track").clicked() {
                                    self.rename = Some((id, name.clone()));
                                    ui.close();
                                }
                                if ui.button("Reset Track Height").clicked() {
                                    self.track_heights.remove(&id);
                                    ui.close();
                                }
                                if ui.button("Remove Track").clicked() {
                                    remove = Some(id);
                                    ui.close();
                                }
                            });
                            let short_fmt = match chans {
                                1 => "Mo",
                                2 => "St",
                                _ => fmt_label,
                            };
                            ui.weak(short_fmt).on_hover_text(format!("{fmt_label} ({chans} channel(s))"));
                        });
                    });
                }
                if header_rows >= 3 {
                    match self.header_tab {
                        HeaderTab::Io => {
                            h.horizontal(|ui| {
                                ui.weak("In:");
                                if is_bus {
                                    ui.label(egui::RichText::new("Bus").small().color(theme::pal().text_dim));
                                } else {
                                    let in_label = if arm { format!("Ch {}", self.arm_input) } else { "None".to_string() };
                                    ui.menu_button(in_label, |ui| {
                                        if ui.selectable_label(!arm, "None").clicked() {
                                            arm = false;
                                            ui.close();
                                        }
                                        for ch_i in 1..=FAKE_CHANNELS {
                                            if ui.selectable_label(arm && self.arm_input == ch_i, format!("Input Ch {ch_i}")).clicked() {
                                                self.arm_input = ch_i;
                                                arm = true;
                                                ui.close();
                                            }
                                        }
                                    });
                                }
                                ui.weak("Out:");
                                let out_label = match cur_out {
                                    Route::Bus(bid) => buses.iter().find(|(b, _)| *b == bid).map_or("Bus", |(_, n)| n.as_str()),
                                    _ => "Mix",
                                };
                                ui.menu_button(out_label, |ui| {
                                    if ui.selectable_label(cur_out == Route::Main, "Mix (Master)").clicked() {
                                        route_track = Some((id, None));
                                        ui.close();
                                    }
                                    for (bid, bname) in &buses {
                                        if cur_in_bus == Some(*bid) {
                                            continue;
                                        }
                                        if ui.selectable_label(cur_out == Route::Bus(*bid), format!("Bus: {bname}")).clicked() {
                                            route_track = Some((id, Some(*bid)));
                                            ui.close();
                                        }
                                    }
                                });
                            });
                        }
                        HeaderTab::Fx => {
                            h.horizontal(|ui| {
                                let fx_on = !mute;
                                let fx_badge = egui::Button::new(egui::RichText::new("fx").small().color(if fx_on {
                                    theme::pal().white
                                } else {
                                    theme::pal().text_dim
                                }))
                                .fill(if fx_on { theme::pal().ok } else { theme::pal().button_off });
                                let _ =
                                    ui.add_sized([22.0, 16.0], fx_badge).on_hover_text("Use Effects Rack in the left sidebar to configure effects");
                                if is_bus {
                                    ui.weak("Bus track");
                                } else {
                                    let clip_n = clips.len();
                                    ui.weak(if clip_n == 1 { "1 clip".to_string() } else { format!("{clip_n} clips") });
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let mut shown = self.lanes.contains_key(&id);
                                    if ui.toggle_value(&mut shown, "Read").on_hover_text("Show volume/pan automation lane").changed() {
                                        if shown {
                                            self.lanes.insert(id, AutoParam::Volume);
                                        } else {
                                            self.lanes.remove(&id);
                                        }
                                    }
                                });
                            });
                        }
                    }
                }
                if self.header_tab == HeaderTab::Io && header_rows >= 4 {
                    h.horizontal(|ui| {
                        let mut shown = self.lanes.contains_key(&id);
                        if ui.toggle_value(&mut shown, "Read").on_hover_text("Show volume/pan automation lane").changed() {
                            if shown {
                                self.lanes.insert(id, AutoParam::Volume);
                            } else {
                                self.lanes.remove(&id);
                            }
                        }
                    });
                }
                // Drag bottom edge of track header to resize track height.
                let resize_strip = Rect::from_min_max(pos2(header.left(), header.bottom() - 4.0), pos2(header.right(), header.bottom() + 2.0));
                let resize_resp =
                    ui.interact(resize_strip, ui.id().with(("track_resize", id.0)), Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeVertical);
                if resize_resp.dragged() {
                    let next_h = (row_h + resize_resp.drag_delta().y).clamp(MIN_ROW_H, MAX_ROW_H);
                    self.track_heights.insert(id, next_h);
                }
                let _ = (mt.set_mute(id, mute), mt.set_solo(id, solo), mt.set_volume_db(id, vol));
                if pan_changed && let Some(tr) = mt.session.track_mut(id) {
                    tr.mixer.pan = match tr.format {
                        ChannelFormat::Stereo => {
                            if pan < 0.0 {
                                vec![-1.0, (1.0 + 2.0 * pan).clamp(-1.0, 1.0)]
                            } else {
                                vec![(-1.0 + 2.0 * pan).clamp(-1.0, 1.0), 1.0]
                            }
                        }
                        _ => vec![pan.clamp(-1.0, 1.0); tr.mixer.pan.len().max(1)],
                    };
                }
                if !is_bus && arm != t_armed(mt, id) {
                    note(&mut failure, if arm { mt.arm_track(id, Some(self.arm_input)) } else { mt.disarm_track(id) });
                }

                // Timeline lane: subtle gridlines, selection tint, dark-tinted clips with waveforms, and playhead.
                // With the Move tool (Audition's default in Multitrack) a click or drag on an empty stretch of
                // a lane selects the track and lets go of the clips; with the Time Selection tool a click puts
                // the playhead there and a drag across the lane (or a clip's body) selects that time.
                let lane_resp = ui.interact(lane, ui.id().with(("lane", id.0)), Sense::click_and_drag());
                let sec_at = |x: f32, pps: f32| (f64::from(x - lane.left()) / f64::from(pps.max(1.0))).max(0.0);
                let time_tool = self.tool == MtTool::TimeSelection;
                if (lane_resp.clicked() || lane_resp.drag_started() || lane_resp.secondary_clicked()) && !time_tool {
                    self.selected = Some(id);
                    if !lane_resp.secondary_clicked() && !ui.input(|i| i.modifiers.shift || i.modifiers.command) {
                        self.sel_clip = None;
                        self.sel_clips.clear();
                    }
                }
                if lane_resp.clicked()
                    && time_tool
                    && let Some(pp) = lane_resp.interact_pointer_pos()
                {
                    let sec = sec_at(pp.x, self.px_per_sec);
                    self.selected = Some(id);
                    // Only a clip the view draws (the type filter) can be picked (#981).
                    self.sel_clip = mt.visible_clip_at(id, sec).map(|c| (id, c));
                    self.sel_clips = self.sel_clip.map(|(_, c)| c).into_iter().collect();
                    let _ = (mt.set_playhead(sec), mt.set_selection(sec, sec));
                }
                if lane_resp.drag_started()
                    && time_tool
                    && let Some(origin) = ui.input(|i| i.pointer.press_origin()).or_else(|| lane_resp.interact_pointer_pos())
                {
                    self.selected = Some(id);
                    self.lane_drag = Some(sec_at(origin.x, self.px_per_sec));
                }
                if lane_resp.dragged()
                    && let (Some(a), Some(pp)) = (self.lane_drag, lane_resp.interact_pointer_pos())
                {
                    let b = sec_at(pp.x, self.px_per_sec);
                    let _ = (mt.set_selection(a, b), mt.set_playhead(a.min(b)));
                }
                if lane_resp.drag_stopped() {
                    self.lane_drag = None;
                }
                lane_resp.context_menu(|ui| {
                    if let Some(c) = menu::lane_menu(ui, &menu_state) {
                        pending = Some(c);
                    }
                });
                let rate = f64::from(mt.rate().max(1));
                let p = ui.painter_at(lane);
                for &tx in &tick_xs {
                    p.line_segment([pos2(tx, lane.top()), pos2(tx, lane.bottom())], Stroke::new(1.0, theme::pal().hairline));
                }
                let shown: Vec<bool> = clips.iter().map(|c| mt.clip_visible(c.id)).collect();
                for (ci, c) in clips.iter().enumerate().filter(|(ci, _)| shown.get(*ci).copied().unwrap_or(false)) {
                    let x0 = lane.left() + (c.start as f64 / rate) as f32 * self.px_per_sec;
                    let w = ((c.length as f64 / rate) as f32 * self.px_per_sec).max(4.0);
                    let cr = Rect::from_min_size(pos2(x0, lane.top() + 1.0), vec2(w, row_h - 2.0));
                    let [cr_r, cr_g, cr_b] = c.color.unwrap_or([r, g, b]);
                    let clip_col = theme::rgb(cr_r, cr_g, cr_b);
                    let clip_dim = mute || c.muted;
                    // Deep dark-tinted clip fill with subtle translucent top title area.
                    let body_fill = clip_tint(cr_r, cr_g, cr_b, clip_dim, 0.24);
                    p.rect_filled(cr, 1.0, body_fill);
                    let title_h = 16.0_f32.min(cr.height() * 0.35);
                    let title_bar = Rect::from_min_size(cr.left_top(), vec2(cr.width(), title_h));
                    let title_fill = clip_tint(cr_r, cr_g, cr_b, clip_dim, 0.34);
                    p.rect_filled(title_bar, 1.0, title_fill);
                    let body_rect = Rect::from_min_max(pos2(cr.left() + 1.0, title_bar.bottom()), pos2(cr.right() - 1.0, cr.bottom() - 1.0));
                    if let wavcraft_core::multitrack::soundcraft_model::ClipContent::Audio { source, offset } = c.content
                        && let Some(peaks) = self.peak_cache.get(&source)
                    {
                        let wave_col = if clip_dim { clip_col.gamma_multiply(0.45) } else { clip_col };
                        draw_clip_waveform(&p.with_clip_rect(body_rect), body_rect, peaks, offset, c.length, c.gain_db, wave_col);
                    }
                    // Visual fade-in and fade-out curves on clip edges.
                    let body_p = p.with_clip_rect(body_rect);
                    if c.fade_in.len > 0 {
                        let fw = ((c.fade_in.len as f64 / rate) as f32 * self.px_per_sec).min(body_rect.width());
                        if fw >= 2.0 {
                            let pts = vec![
                                pos2(body_rect.left(), body_rect.top()),
                                pos2(body_rect.left() + fw, body_rect.top()),
                                pos2(body_rect.left(), body_rect.bottom()),
                            ];
                            body_p.add(egui::Shape::convex_polygon(pts, theme::with_alpha(theme::pal().black, 110), Stroke::NONE));
                            body_p.line_segment(
                                [pos2(body_rect.left(), body_rect.bottom()), pos2(body_rect.left() + fw, body_rect.top())],
                                Stroke::new(1.0, theme::with_alpha(theme::pal().white, 170)),
                            );
                        }
                    }
                    if c.fade_out.len > 0 {
                        let fw = ((c.fade_out.len as f64 / rate) as f32 * self.px_per_sec).min(body_rect.width());
                        if fw >= 2.0 {
                            let pts = vec![
                                pos2(body_rect.right() - fw, body_rect.top()),
                                pos2(body_rect.right(), body_rect.top()),
                                pos2(body_rect.right(), body_rect.bottom()),
                            ];
                            body_p.add(egui::Shape::convex_polygon(pts, theme::with_alpha(theme::pal().black, 110), Stroke::NONE));
                            body_p.line_segment(
                                [pos2(body_rect.right() - fw, body_rect.top()), pos2(body_rect.right(), body_rect.bottom())],
                                Stroke::new(1.0, theme::with_alpha(theme::pal().white, 170)),
                            );
                        }
                    }
                    // Thin yellow clip-volume envelope line across the clip body.
                    if body_rect.height() > 14.0 {
                        let vol_frac = (1.0 - ((c.gain_db.clamp(-36.0, 12.0) + 36.0) / 48.0)).clamp(0.08, 0.92);
                        let vol_y = body_rect.top() + body_rect.height() * vol_frac;
                        p.line_segment(
                            [pos2(body_rect.left(), vol_y), pos2(body_rect.right(), vol_y)],
                            Stroke::new(1.0, theme::with_alpha(theme::pal().caution, 175)),
                        );
                    }
                    let picked = self.sel_clip == Some((id, c.id)) || self.sel_clips.contains(&c.id);
                    p.rect_stroke(
                        cr,
                        1.0,
                        Stroke::new(
                            if picked { 1.5 } else { 1.0 },
                            if picked { theme::pal().white } else { clip_tint(cr_r, cr_g, cr_b, clip_dim, 0.5) },
                        ),
                        StrokeKind::Inside,
                    );
                    let mut header_text = match mt.clip_type(c.id) {
                        Some(ty) => format!("[{}] {}", ty.label(), c.name),
                        None => c.name.clone(),
                    };
                    if c.muted {
                        header_text = format!("[Muted] {header_text}");
                    } else if c.time_locked {
                        header_text = format!("[Locked] {header_text}");
                    }
                    p.with_clip_rect(title_bar).text(
                        title_bar.left_center() + vec2(4.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        header_text,
                        egui::FontId::proportional(10.0),
                        theme::pal().text_strong,
                    );
                    if cr.width() > 64.0 {
                        p.with_clip_rect(title_bar).text(
                            title_bar.right_center() - vec2(4.0, 0.0),
                            egui::Align2::RIGHT_CENTER,
                            "Pan",
                            egui::FontId::proportional(9.5),
                            theme::pal().text_dim,
                        );
                    }
                    if c.gain_db.abs() > 0.05 && cr.width() > 44.0 {
                        p.with_clip_rect(body_rect).text(
                            pos2(body_rect.left() + 4.0, body_rect.bottom() - 2.0),
                            egui::Align2::LEFT_BOTTOM,
                            format!("{:+.1} dB", c.gain_db),
                            egui::FontId::monospace(9.0),
                            theme::pal().white,
                        );
                    }
                    // Non-destructive clip edge trim handles (6 px on left & right edges).
                    let edge_w = 6.0_f32;
                    let mut trimming = false;
                    if !c.time_locked && cr.width() > 18.0 {
                        let left_edge = Rect::from_min_max(cr.left_top(), pos2(cr.left() + edge_w, cr.bottom()));
                        let right_edge = Rect::from_min_max(pos2(cr.right() - edge_w, cr.top()), cr.right_bottom());
                        let lresp = ui
                            .interact(left_edge, ui.id().with(("clip_trim_l", id.0, c.id.0)), Sense::drag())
                            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                        let rresp = ui
                            .interact(right_edge, ui.id().with(("clip_trim_r", id.0, c.id.0)), Sense::drag())
                            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                        if lresp.drag_started()
                            && let Some(pos) = lresp.interact_pointer_pos()
                        {
                            menu::push_undo(&mut self.undo, &mut self.redo, &mut self.undo_gen, self.session_gen, &mt.session);
                            self.clip_trim = Some((id, c.id, true, c.start, pos.x));
                        }
                        if rresp.drag_started()
                            && let Some(pos) = rresp.interact_pointer_pos()
                        {
                            menu::push_undo(&mut self.undo, &mut self.redo, &mut self.undo_gen, self.session_gen, &mt.session);
                            self.clip_trim = Some((id, c.id, false, c.end(), pos.x));
                        }
                        if (lresp.dragged() || rresp.dragged())
                            && let Some((tt, tc, is_start, orig_edge, start_x)) = self.clip_trim
                            && tt == id
                            && tc == c.id
                            && let Some(pos) = lresp.interact_pointer_pos().or_else(|| rresp.interact_pointer_pos())
                        {
                            let delta_secs = f64::from(pos.x - start_x) / f64::from(self.px_per_sec.max(1.0));
                            let delta_samples = (delta_secs * rate).round() as i64;
                            trim_clip_to = Some((id, c.id, is_start, (orig_edge + delta_samples).max(0)));
                            trimming = true;
                        }
                        if lresp.drag_stopped() || rresp.drag_stopped() {
                            self.clip_trim = None;
                            trim_ended = true;
                        }
                    }
                    // The Move tool drags a clip by any part of it: left and right in time, and up or down onto
                    // another track (Audition's default tool in Multitrack). The Time Selection tool moves a clip
                    // by its title bar only, and a drag on its body selects time (the lane takes that drag). The
                    // trim handles keep the outer few pixels of each edge.
                    let inner = if !c.time_locked && cr.width() > 18.0 { cr.shrink2(vec2(edge_w, 0.0)) } else { cr };
                    let title_move = Rect::from_min_max(pos2(inner.left(), title_bar.top()), pos2(inner.right(), title_bar.bottom()));
                    let body_area = Rect::from_min_max(pos2(inner.left(), title_bar.bottom()), pos2(inner.right(), cr.bottom()));
                    let hover = if time_tool {
                        "drag the title bar to move, drag the body to select time, drag edges to trim, double-click for Waveform"
                    } else {
                        "drag to move (left, right, or to another track), drag edges to trim, double-click for Waveform"
                    };
                    let move_rect = if time_tool { title_move } else { inner };
                    let move_resp = ui
                        .interact(move_rect, ui.id().with(("clip", c.id.0)), Sense::click_and_drag())
                        .on_hover_text(format!("{} ({hover})", c.name));
                    let cresp = if time_tool {
                        move_resp.union(ui.interact(body_area, ui.id().with(("clip-body", c.id.0)), Sense::click()))
                    } else {
                        move_resp
                    };
                    if cresp.clicked() {
                        self.selected = Some(id);
                        self.sel_clip = Some((id, c.id));
                        if time_tool && let Some(pp) = cresp.interact_pointer_pos() {
                            let sec = sec_at(pp.x, self.px_per_sec);
                            let _ = (mt.set_playhead(sec), mt.set_selection(sec, sec));
                        }
                        let add = ui.input(|i| i.modifiers.shift || i.modifiers.command);
                        match self.sel_clips.iter().position(|x| *x == c.id) {
                            Some(pos) if add => {
                                self.sel_clips.remove(pos);
                            }
                            None if add => self.sel_clips.push(c.id),
                            _ => self.sel_clips = vec![c.id],
                        }
                    }
                    // A right-click selects the clip first (keeping a selection it is part of).
                    if cresp.secondary_clicked() {
                        self.selected = Some(id);
                        self.sel_clip = Some((id, c.id));
                        if !self.sel_clips.contains(&c.id) {
                            self.sel_clips = vec![c.id];
                        }
                    }
                    if !trimming
                        && cresp.drag_started()
                        && let Some(press) = ui.input(|i| i.pointer.press_origin()).or_else(|| cresp.interact_pointer_pos())
                    {
                        self.selected = Some(id);
                        self.sel_clip = Some((id, c.id));
                        if !self.sel_clips.contains(&c.id) {
                            self.sel_clips = vec![c.id];
                        }
                        drag_begin = Some((c.id, id, press));
                    }
                    if cresp.double_clicked() {
                        self.edit_request = Some((id, ci + 1));
                    }
                    let facts = menu::facts(c, mt.session.edit.playhead, mt.session.edit.selection);
                    cresp.context_menu(|ui| {
                        if let Some(cmd) = menu::clip_menu(ui, &menu_state, &facts) {
                            pending = Some(cmd);
                        }
                    });
                }
                // The time selection: a light veil over the lane and its clips, as in Audition.
                if let Some((a, b)) = mt.selection_seconds() {
                    let sr = Rect::from_min_max(
                        pos2(lane.left() + a as f32 * self.px_per_sec, lane.top()),
                        pos2(lane.left() + b as f32 * self.px_per_sec, lane.bottom()),
                    );
                    p.rect_filled(sr, 0.0, theme::selection_veil());
                    p.rect_stroke(sr, 0.0, Stroke::new(1.0, theme::selection_edge()), StrokeKind::Inside);
                }
                // Playhead vertical red line across every track lane.
                p.line_segment([pos2(ph_x, lane.top()), pos2(ph_x, lane.bottom())], Stroke::new(1.5, theme::pal().alert));
                // Live drag-and-drop highlight on the hovered track lane and drop time cursor.
                if let Some(dpos) = drop_hover
                    && row.contains(dpos)
                {
                    p.rect_filled(lane, 0.0, theme::pal().accent_fill);
                    p.rect_stroke(lane, 0.0, Stroke::new(2.0, theme::pal().accent), StrokeKind::Inside);
                    let dx = if dpos.x >= lane.left() { dpos.x.min(lane.right()) } else { ph_x };
                    p.line_segment([pos2(dx, lane.top()), pos2(dx, lane.bottom())], Stroke::new(2.0, theme::pal().accent));
                }
                if self.lanes.contains_key(&id) {
                    automation_row(ui, mt, id, width, self.px_per_sec, &mut self.lanes, &mut self.dragging, &mut failure);
                }
            }
            // The master track, always at the bottom: its own fader and mute.
            if let Some(m) = mt.session.master() {
                let (label, mut mute, mut vol) = (m.format.label(), m.mixer.mute, m.mixer.volume_db);
                let master_h = 56.0;
                let (row, _) = ui.allocate_exact_size(vec2(HEADER_W + width, master_h), Sense::hover());
                let header = Rect::from_min_size(row.min, vec2(HEADER_W - 2.0, master_h));
                let lane = Rect::from_min_size(pos2(row.left() + HEADER_W, row.top()), vec2(width, master_h));
                let p = ui.painter();
                p.rect_filled(header, 0.0, theme::pal().track_header_idle);
                p.rect_filled(lane, 0.0, theme::pal().track_lane);
                p.rect_filled(Rect::from_min_size(header.min, vec2(4.0, master_h)), 0.0, theme::pal().accent);
                p.line_segment([pos2(ph_x, lane.top()), pos2(ph_x, lane.bottom())], Stroke::new(1.5, theme::pal().alert));
                let mut h =
                    ui.new_child(egui::UiBuilder::new().max_rect(header.shrink2(vec2(8.0, 4.0))).layout(egui::Layout::top_down(egui::Align::Min)));
                h.spacing_mut().item_spacing = vec2(6.0, 3.0);
                h.horizontal(|ui| {
                    ui.label(egui::RichText::new("Master").strong());
                    ui.weak(label);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let m_fill = if mute { theme::pal().ok } else { theme::pal().button_off };
                        let m_fg = if mute { theme::pal().white } else { theme::pal().text_dim };
                        if ui
                            .add_sized([20.0, 18.0], egui::Button::new(egui::RichText::new("M").small().color(m_fg)).fill(m_fill))
                            .on_hover_text("Mute master")
                            .clicked()
                        {
                            mute = !mute;
                        }
                    });
                });
                h.horizontal(|ui| {
                    ui.weak("Vol");
                    let dv = ui
                        .add(
                            egui::DragValue::new(&mut vol)
                                .speed(0.2)
                                .range(-60.0..=12.0)
                                .fixed_decimals(1)
                                .custom_formatter(|v, _| if v <= -59.9 { "-inf dB".to_string() } else { format!("{v:.1} dB") }),
                        )
                        .on_hover_text("Master volume in dB (double-click to reset to 0.0 dB)");
                    if dv.double_clicked() {
                        vol = 0.0;
                    }
                });
                let _ = (mt.set_master_mute(mute), mt.set_master_volume_db(vol));
            }
            if mt.track_count() == 0 {
                ui.label("No tracks yet: click + Stereo or + Mono above.");
            }
        });
        self.scroll_x = scroll_out.state.offset.x;
        self.scroll_y = scroll_out.state.offset.y;
        // A clip drag: the clips under way follow the pointer, in time and across tracks.
        if let Some((clip, track, press)) = drag_begin {
            let group = |c: ClipId| if self.suspend_groups { vec![c] } else { mt.group_members(c) };
            let mut ids: Vec<ClipId> = self.sel_clips.iter().flat_map(|c| group(*c)).collect();
            ids.extend(group(clip));
            ids.sort_by_key(|c| c.0);
            ids.dedup();
            let moving = ids.into_iter().filter_map(|c| Some((c, mt.clip_track(c)?, mt.clip(c)?.start))).collect();
            menu::push_undo(&mut self.undo, &mut self.redo, &mut self.undo_gen, self.session_gen, &mt.session);
            self.clip_drag = Some(ClipDrag { clip, track, press, moving });
        }
        if let Some(d) = self.clip_drag.clone() {
            let (down, pos) = ui.input(|i| (i.pointer.primary_down(), i.pointer.interact_pos()));
            if let Some(p) = pos {
                let rate = f64::from(mt.rate().max(1));
                let delta = (f64::from(p.x - d.press.x) / f64::from(self.px_per_sec.max(1.0)) * rate).round() as i64;
                let kind = mt.session.track(d.track).map_or(TrackKind::Audio, |t| t.kind);
                let order = mt.clip_tracks(kind);
                // The track under the pointer (above the first: the first; below the last: the last).
                let rows: Vec<&(TrackId, Rect, Rect)> = self.last_rows.iter().filter(|(t, _, _)| order.contains(t)).collect();
                let under = rows.iter().find(|(_, r, _)| p.y < r.bottom()).or(rows.last()).map(|(t, _, _)| *t);
                let at = |t: TrackId| order.iter().position(|x| *x == t);
                let shift = match (under.and_then(&at), at(d.track)) {
                    (Some(to), Some(from)) => to as isize - from as isize,
                    _ => 0,
                };
                // The whole set moves by one shift that keeps every clip on a track.
                let idx: Vec<isize> = d.moving.iter().filter_map(|(_, t, _)| at(*t)).map(|i| i as isize).collect();
                let (lo, hi) = (idx.iter().copied().min().unwrap_or(0), idx.iter().copied().max().unwrap_or(0));
                let shift = shift.max(-lo).min((order.len() as isize - 1 - hi).max(-lo));
                for (c, t, start) in &d.moving {
                    let to = at(*t).and_then(|i| order.get((i as isize + shift) as usize)).copied().unwrap_or(*t);
                    note(&mut failure, mt.move_clip(*c, to, (start + delta).max(0)));
                }
                if let Some(t) = mt.clip_track(d.clip) {
                    self.selected = Some(t);
                    self.sel_clip = Some((t, d.clip));
                }
            }
            if !down {
                self.clip_drag = None;
                if self.undo.last() == Some(&mt.session) {
                    self.undo.pop();
                }
            }
        }
        if let Some((tid, cid, is_start, new_edge)) = trim_clip_to
            && let Some(tr) = mt.session.track_mut(tid)
        {
            for pl in &mut tr.playlists {
                if let Some(clip) = pl.clips.iter_mut().find(|c| c.id == cid) {
                    if is_start {
                        clip.trim_start_to(new_edge);
                    } else {
                        clip.trim_end_to(new_edge);
                    }
                }
                pl.sort();
            }
        }
        if let Some((tid, bid)) = route_track {
            note(&mut failure, mt.route_track_to_bus(tid, bid));
        }
        if let Some(id) = remove {
            self.sel_clips.clear();
            if self.selected == Some(id) {
                self.selected = None;
            }
            note(&mut failure, mt.remove_track(id));
        }
        if trim_ended && self.undo.last() == Some(&mt.session) {
            self.undo.pop();
        }
        if failure.is_some() {
            self.message = failure;
        }
        if let Some(cmd) = pending {
            self.run_cmd(cmd, doc);
        }
    }

    /// The source of clip `i` (1-based) on the track `key` names, its name and its audio as a
    /// float WAV's bytes: what the app needs to open it in the Waveform editor (f116).
    pub fn clip_source_wav(&self, track: TrackId, i: usize) -> Result<(SourceId, String, Vec<u8>), MtError> {
        let mt = self.mt.as_ref().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
        let (_, src) = mt.clip_source(track, i)?;
        Ok((src, mt.source_name(src), mt.source_wav(src)?))
    }

    /// Put edited audio back as `source` (see `Multitrack::replace_source_audio`).
    pub fn replace_source(
        &mut self,
        source: SourceId,
        audio: wavcraft_core::multitrack::ModelBuffer,
    ) -> Result<wavcraft_core::multitrack::SourceChange, MtError> {
        let out = self.mt.as_mut().ok_or_else(|| MtError("no session".into()))?.replace_source_audio(source, audio)?;
        self.peak_cache.remove(&source);
        Ok(out)
    }

    /// The track a control word names (name or position).
    pub fn find_track(&self, key: &str) -> Result<TrackId, MtError> {
        self.mt.as_ref().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?.find_track(key)
    }

    /// The Clip Properties panel (f119): name, gain, tempo in BPM, beats and key. "Apply" writes
    /// them to the clip in the model. "Detect" (read the tempo from the audio) is not built yet.
    pub fn props_ui(&mut self, ctx: &egui::Context) {
        let (Some(mt), Some(f)) = (&mut self.mt, &mut self.props) else { return };
        let (mut open, mut apply, mut close) = (true, false, false);
        egui::Window::new("Clip Properties").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            egui::Grid::new("clip-props").num_columns(2).show(ui, |ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut f.name);
                ui.end_row();
                ui.label("Gain");
                ui.add(egui::Slider::new(&mut f.gain, -60.0..=24.0).suffix(" dB").fixed_decimals(1));
                ui.end_row();
                ui.label("Fade In");
                ui.add(egui::DragValue::new(&mut f.fade_in_ms).speed(10.0).range(0.0..=60_000.0).suffix(" ms"));
                ui.end_row();
                ui.label("Fade Out");
                ui.add(egui::DragValue::new(&mut f.fade_out_ms).speed(10.0).range(0.0..=60_000.0).suffix(" ms"));
                ui.end_row();
                ui.label("State");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut f.muted, "Muted");
                    ui.checkbox(&mut f.locked, "Lock in Time");
                });
                ui.end_row();
                ui.label("Original tempo");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut f.bpm).desired_width(70.0).hint_text("BPM"));
                    ui.add_enabled(false, egui::Button::new("Detect")).on_disabled_hover_text("Detecting the tempo from the audio comes later");
                });
                ui.end_row();
                ui.label("Beats");
                ui.add(egui::TextEdit::singleline(&mut f.beats).desired_width(70.0));
                ui.end_row();
                ui.label("Key");
                ui.add(egui::TextEdit::singleline(&mut f.key).desired_width(90.0).hint_text("optional, e.g. A minor"));
                ui.end_row();
            });
            ui.horizontal(|ui| {
                apply = ui.button("Apply").clicked();
                close = ui.button("Close").clicked();
            });
        });
        let mut failure = None;
        if apply {
            let num = |s: &str| -> Result<Option<f64>, MtError> {
                let s = s.trim();
                if s.is_empty() { Ok(None) } else { s.parse().map(Some).map_err(|_| MtError(format!("{s:?} is not a number"))) }
            };
            let r = num(&f.bpm).and_then(|bpm| {
                let beats = num(&f.beats)?;
                mt.set_clip_props(
                    f.track,
                    f.clip,
                    &ClipProps {
                        name: Some(f.name.clone()),
                        gain_db: Some(f.gain),
                        bpm: Some(bpm),
                        beats: Some(beats),
                        key: Some(Some(f.key.clone())),
                    },
                )
            });
            if r.is_ok() {
                let sr = f64::from(mt.rate().max(1));
                let fi = ((f64::from(f.fade_in_ms.max(0.0)) / 1000.0) * sr).round() as i64;
                let fo = ((f64::from(f.fade_out_ms.max(0.0)) / 1000.0) * sr).round() as i64;
                if let Some(clip) = mt.session.track_mut(f.track).and_then(|t| t.playlist_mut()).and_then(|p| p.clip_mut(f.clip)) {
                    clip.muted = f.muted;
                    clip.time_locked = f.locked;
                    clip.set_fade_in(Fade { len: fi, ..clip.fade_in });
                    clip.set_fade_out(Fade { len: fo, ..clip.fade_out });
                }
            }
            note(&mut failure, r);
        }
        self.message = failure;
        if !open || close {
            self.props = None;
        }
    }

    /// One control line for `AUTO`: add / move / delete / thin / show / state (f109).
    fn auto_control(&mut self, w: &[String]) -> Result<String, MtError> {
        let word = |i: usize| w.get(i).map(String::as_str).unwrap_or("");
        let usage = || {
            Err(MtError(
                "usage: AUTO add <track> <param> <t> <v> | move <track> <param> <i> <t> <v> | delete <track> <param> <i> | thin <track> <param> <tol> | show <track> <param>|off | state"
                    .into(),
            ))
        };
        let num = |i: usize, what: &str| word(i).parse::<f64>().map_err(|_| MtError(format!("{what} is a number")));
        let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
        let verb = word(0);
        if verb == "state" && w.len() == 1 {
            let shown: Vec<(TrackId, AutoParam)> = self.lanes.iter().map(|(i, p)| (*i, p.clone())).collect();
            return Ok(format!("OK {}", mt.automation_state(&shown)));
        }
        if w.len() < 3 {
            return usage();
        }
        let id = mt.find_track(word(1))?;
        if verb == "show" && w.len() == 3 {
            if word(2) == "off" {
                self.lanes.remove(&id);
            } else {
                self.lanes.insert(id, parse_param(word(2))?);
            }
            self.show = true;
            return Ok("OK".into());
        }
        let param = parse_param(word(2))?;
        let index = |i: usize| word(i).parse::<usize>().map_err(|_| MtError("<i> is a point number from 0".into()));
        let count = |mt: &Multitrack| mt.lane(id, &param).map_or(0, |l| l.points.len());
        match (verb, w.len()) {
            ("add", 5) => {
                let i = mt.automation_add(id, &param, num(3, "<t>")?, num(4, "<v>")? as f32)?;
                Ok(format!("OK index={i} points={}", count(mt)))
            }
            ("move", 6) => {
                let i = mt.automation_move(id, &param, index(3)?, num(4, "<t>")?, num(5, "<v>")? as f32)?;
                Ok(format!("OK index={i} points={}", count(mt)))
            }
            ("delete", 4) => {
                mt.automation_delete(id, &param, index(3)?)?;
                Ok(format!("OK points={}", count(mt)))
            }
            ("thin", 4) => {
                let n = mt.automation_thin(id, &param, num(3, "<tol>")? as f32)?;
                Ok(format!("OK removed={n} points={}", count(mt)))
            }
            _ => usage(),
        }
    }

    /// One control line for `SESSION`, `TRACK`, `CLIP` or `VIEW`; the answer starts `OK` or `ERR`.
    pub fn control(&mut self, cmd: &str, rest: &str, doc: Option<&Document>) -> String {
        let words = match tokens(rest) {
            Ok(w) => w,
            Err(e) => return format!("ERR {e}"),
        };
        match self.control_inner(cmd, &words, doc) {
            Ok(s) => s,
            Err(e) => format!("ERR {e}"),
        }
    }

    /// `SMARKER add <t> [end]` | `rename <i> <name>` | `delete <i>` | `next` | `prev` | `playhead <t>`
    /// | `select <a> <b>` | `addhere` | `addsel` | `state` (session markers, f110; `<i>` counts from 1).
    fn smarker(&mut self, w: &[String]) -> Result<String, MtError> {
        let word = |i: usize| w.get(i).map(String::as_str).unwrap_or("");
        let usage = || {
            Err(MtError("usage: SMARKER add <t> [end] | rename <i> <name> | delete <i> | next | prev | playhead <t> | select <a> <b> | addhere | addsel | state".into()))
        };
        let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
        let num = |i: usize| word(i).parse::<f64>().map_err(|_| MtError(format!("{:?} is not a number of seconds", word(i))));
        let pos = |i: usize| word(i).parse::<usize>().map_err(|_| MtError(format!("{:?} is not a marker number", word(i))));
        match (word(0), w.len()) {
            ("add", 2 | 3) => {
                let end = if w.len() == 3 { Some(num(2)?) } else { None };
                let i = mt.add_marker(None, num(1)?, end)?;
                Ok(format!("OK index={i} markers={}", mt.marker_count()))
            }
            ("addhere", 1) => Ok(format!("OK index={} markers={}", mt.add_marker_at_playhead()?, mt.marker_count())),
            ("addsel", 1) => Ok(format!("OK index={} markers={}", mt.add_marker_from_selection()?, mt.marker_count())),
            ("rename", 3) => mt.rename_marker(pos(1)?, word(2)).map(|()| "OK".into()),
            ("delete", 2) => mt.delete_marker(pos(1)?).map(|()| format!("OK markers={}", mt.marker_count())),
            ("next", 1) => Ok(format!("OK index={} playhead={}", mt.next_marker()?, mt.playhead_seconds())),
            ("prev", 1) => Ok(format!("OK index={} playhead={}", mt.prev_marker()?, mt.playhead_seconds())),
            ("playhead", 2) => mt.set_playhead(num(1)?).map(|()| "OK".into()),
            ("select", 3) => mt.set_selection(num(1)?, num(2)?).map(|()| "OK".into()),
            ("state", 1) => Ok(format!("OK {}", mt.markers_state_json())),
            _ => usage(),
        }
    }

    fn control_inner(&mut self, cmd: &str, w: &[String], doc: Option<&Document>) -> Result<String, MtError> {
        if cmd == "SMARKER" {
            return self.smarker(w);
        }
        let word = |i: usize| w.get(i).map(String::as_str).unwrap_or("");
        let usage = |u: &str| Err(MtError(format!("usage: {u}")));
        match (cmd, word(0)) {
            ("AUTO", _) => self.auto_control(w),
            ("VIEW", v @ ("waveform" | "multitrack")) => {
                self.show = v == "multitrack";
                Ok(format!("OK view={v}"))
            }
            ("VIEW", _) => usage("VIEW waveform|multitrack"),
            ("CLIPTYPE", _) => {
                let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                const U: &str = "CLIPTYPE <track> <i[,j...]|all> dialogue|music|sfx|ambience|none | CLIPTYPE filter dialogue|music|sfx|ambience|all";
                if word(0) == "filter" && w.len() == 2 {
                    mt.type_filter = if word(1).eq_ignore_ascii_case("all") { None } else { AudioType::parse(word(1))? };
                    return Ok(format!("OK filter={}", mt.type_filter.map_or("all", AudioType::key)));
                }
                if w.len() != 3 {
                    return usage(U);
                }
                let track = mt.find_track(word(0))?;
                let t = AudioType::parse(word(2))?;
                let n = mt.session.track(track).map_or(0, |tr| tr.clips().len());
                let positions: Vec<usize> = if word(1) == "all" {
                    (1..=n).collect()
                } else {
                    word(1)
                        .split(',')
                        .map(|x| x.parse().map_err(|_| MtError(format!("{x:?} is not a clip number (1-based)"))))
                        .collect::<Result<_, _>>()?
                };
                let ids = positions.iter().map(|p| mt.clip_at(track, *p)).collect::<Result<Vec<_>, _>>()?;
                mt.set_clip_type(&ids, t)?;
                Ok(format!("OK clips={}", ids.len()))
            }
            ("SESSION", "new") if w.len() >= 2 => {
                let (mut rate, mut bits, mut master) = (48_000_u32, 24_u32, ChannelFormat::Stereo);
                for kv in &w[2..] {
                    match kv.split_once('=') {
                        Some(("master", "stereo")) => master = ChannelFormat::Stereo,
                        Some(("master", "5.1")) => master = ChannelFormat::Surround51,
                        Some(("master", _)) => return usage("master=stereo|5.1"),
                        Some(("rate", v)) => rate = v.parse().map_err(|_| MtError("rate=<hz>".into()))?,
                        Some(("depth" | "bits", v)) => bits = v.parse().map_err(|_| MtError("depth=16|24|32".into()))?,
                        _ => return usage("SESSION new <name> [rate=48000] [depth=16|24|32] [master=stereo|5.1]"),
                    }
                }
                let depth = bit_depth_from_bits(bits).ok_or_else(|| MtError("depth must be 16, 24 or 32 (float)".into()))?;
                self.create_with_master(word(1), rate, depth, master)?;
                Ok("OK".into())
            }
            ("SESSION", "new") => usage("SESSION new <name> [rate=48000] [depth=16|24|32] [master=stereo|5.1]"),
            ("MASTER", _) => {
                let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                if w.is_empty() {
                    return usage("MASTER vol=<dB> mute=0|1");
                }
                for kv in w {
                    match kv.split_once('=') {
                        Some(("vol" | "volume", v)) => mt.set_master_volume_db(v.parse().map_err(|_| MtError("vol is a number of dB".into()))?)?,
                        Some(("mute", v)) => mt.set_master_mute(matches!(v, "1" | "on"))?,
                        _ => return usage("MASTER vol=<dB> mute=0|1"),
                    }
                }
                Ok("OK".into())
            }
            ("SPLAY", _) => {
                let mt = self.mt.as_ref().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                let at: f64 = if w.is_empty() { 0.0 } else { word(0).parse().map_err(|_| MtError("usage: SPLAY [seconds]".into()))? };
                if !at.is_finite() || at < 0.0 {
                    return usage("SPLAY [seconds], 0 or more");
                }
                if mt.session.content_end() <= 0 {
                    return Err(MtError("the session has no clips to play".into()));
                }
                self.transport.play(mt, mt.session.sample_rate.samples(at));
                Ok("OK".into())
            }
            ("PUNCH", verb) => {
                let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                let rate = mt.session.sample_rate;
                let secs = |i: usize| -> Result<f64, MtError> {
                    let v: f64 = word(i).parse().map_err(|_| MtError("seconds must be numbers".into()))?;
                    if v.is_finite() && v >= 0.0 { Ok(v) } else { Err(MtError("seconds must be 0 or more".into())) }
                };
                match verb {
                    "set" if w.len() == 3 => mt.punch.set(rate.samples(secs(1)?), rate.samples(secs(2)?))?,
                    "preroll" if w.len() == 2 => mt.punch.preroll = rate.samples(secs(1)?),
                    "on" | "off" if w.len() == 1 => {
                        if verb == "on" && mt.punch.range.is_none() {
                            return Err(MtError("no punch range: PUNCH set <in_s> <out_s> first".into()));
                        }
                        mt.punch.on = verb == "on";
                    }
                    _ => return usage("PUNCH set <in_s> <out_s> | PUNCH preroll <s> | PUNCH on|off"),
                }
                Ok("OK".into())
            }
            ("SREC", "start") => {
                let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                let at: f64 = if w.len() >= 2 {
                    word(1).parse().map_err(|_| MtError("usage: SREC start [seconds]".into()))?
                } else {
                    mt.punch.record_start().map_or(0.0, |s| mt.session.sample_rate.seconds(s))
                };
                if !at.is_finite() || at < 0.0 {
                    return usage("SREC start [seconds], 0 or more");
                }
                start_recording(&mut self.recorder, mt, &mut self.transport, &self.take_dir, at)?;
                Ok("OK".into())
            }
            ("SREC", "stop") => {
                let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                let (n, f) = stop_recording(&mut self.recorder, mt, &mut self.transport)?;
                let n = stop_result(n, &f)?;
                Ok(format!("OK takes={n}"))
            }
            ("SREC", _) => usage("SREC start [seconds] | SREC stop"),
            ("SSTOP", _) => {
                self.transport.stop();
                Ok("OK".into())
            }
            ("SESSION", "state") => match &self.mt {
                Some(mt) => {
                    let mut v = mt.state_value();
                    v["playing"] = self.transport.is_playing().into();
                    v["position"] = (self.transport.position() as f64 / f64::from(mt.rate())).into();
                    v["underruns"] = self.transport.underruns().into();
                    v["recording"] = self.recorder.is_some().into();
                    Ok(format!("OK view={} {v}", if self.show { "multitrack" } else { "waveform" }))
                }
                None => Ok(format!("OK view={} none", if self.show { "multitrack" } else { "waveform" })),
            },
            ("SESSION", "save") if w.len() == 2 => {
                let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                let r = mt.save_to(&PathBuf::from(word(1)))?;
                self.message = None;
                Ok(format!("OK exported={} offline={} path={}", r.exported, r.offline, r.path.display()))
            }
            ("SESSION", "open") if w.len() == 2 => {
                let offline = self.open_session(&PathBuf::from(word(1)))?;
                Ok(format!("OK offline={offline}"))
            }
            ("SESSION", _) => usage("SESSION new <name> [rate=] [depth=] | SESSION state | SESSION save <path> | SESSION open <path>"),
            ("TRACK", verb) => {
                let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                match verb {
                    "add" if word(1).eq_ignore_ascii_case("video") => {
                        mt.add_video_track(Some(word(2)).filter(|n| !n.is_empty()))?;
                        Ok(format!("OK tracks={}", mt.session.tracks.iter().filter(|t| t.kind != TrackKind::Master).count()))
                    }
                    "add" => {
                        // `TRACK add [name] [mono|stereo|5.1]` or `TRACK add [name] fmt=mono|stereo|5.1`.
                        let mut format = ChannelFormat::Stereo;
                        let mut name: Option<&str> = None;
                        for (i, a) in w.iter().enumerate().skip(1) {
                            if let Some(f) = a.strip_prefix("fmt=") {
                                format = parse_track_format(f)?;
                            } else if i == 1 {
                                name = Some(a.as_str()).filter(|n| !n.is_empty());
                            } else if i == 2 {
                                format = parse_track_format(a)?;
                            } else {
                                return usage("TRACK add [name] [fmt=mono|stereo|5.1]");
                            }
                        }
                        mt.add_track_format(name, format)?;
                        Ok(format!("OK tracks={}", mt.track_count()))
                    }
                    "format" if w.len() == 3 => {
                        let id = mt.find_track(word(1))?;
                        mt.set_track_format(id, parse_track_format(word(2))?)?;
                        Ok("OK".into())
                    }
                    "remove" if w.len() == 2 => {
                        let id = mt.find_track(word(1))?;
                        mt.remove_track(id)?;
                        Ok(format!("OK tracks={}", mt.track_count()))
                    }
                    "rename" if w.len() == 3 => {
                        let id = mt.find_track(word(1))?;
                        mt.rename_track(id, word(2))?;
                        Ok("OK".into())
                    }
                    "mute" | "solo" if w.len() == 3 => {
                        let id = mt.find_track(word(1))?;
                        let on = matches!(word(2), "1" | "on");
                        if verb == "mute" {
                            mt.set_mute(id, on)?
                        } else {
                            mt.set_solo(id, on)?
                        }
                        Ok("OK".into())
                    }
                    "arm" if w.len() == 2 || w.len() == 3 => {
                        let id = mt.find_track(word(1))?;
                        let input = match w.get(2) {
                            None => None,
                            Some(kv) => Some(
                                kv.strip_prefix("input=")
                                    .and_then(|v| v.parse::<usize>().ok())
                                    .ok_or_else(|| MtError("usage: TRACK arm <track> [input=<channel>]".into()))?,
                            ),
                        };
                        mt.arm_track(id, input)?;
                        Ok("OK".into())
                    }
                    "disarm" if w.len() == 2 => {
                        let id = mt.find_track(word(1))?;
                        mt.disarm_track(id)?;
                        Ok("OK".into())
                    }
                    "volume" if w.len() == 3 => {
                        let id = mt.find_track(word(1))?;
                        mt.set_volume_db(id, word(2).parse().map_err(|_| MtError("volume is a number of dB".into()))?)?;
                        Ok("OK".into())
                    }
                    _ => usage(
                        "TRACK add [name] [fmt=mono|stereo|5.1] | format <track> mono|stereo|5.1 | remove <track> | rename <track> <new> | mute|solo <track> 0|1 | volume <track> <dB> | arm <track> [input=<ch>] | disarm <track>",
                    ),
                }
            }
            ("CLIP", "add") if w.len() == 4 => {
                let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                let id = mt.find_track(word(1))?;
                let at: f64 = word(3).parse().map_err(|_| MtError("<at_seconds> is a number".into()))?;
                if mt.session.track(id).is_some_and(|t| t.kind == TrackKind::Video) {
                    let path = PathBuf::from(word(2));
                    let i = crate::video::probe(&path).map_err(MtError)?;
                    let meta = VideoMeta { width: i.width, height: i.height, fps: i.fps, duration: i.duration, codec: i.codec };
                    mt.add_clip_video(id, &path.to_string_lossy(), &meta, at)?;
                } else {
                    mt.add_clip_file(id, &PathBuf::from(word(2)), at)?;
                }
                Ok(format!("OK clips={}", mt.clip_count()))
            }
            ("CLIP", "adddoc") if w.len() == 3 => {
                let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                let id = mt.find_track(word(1))?;
                let at: f64 = word(2).parse().map_err(|_| MtError("<at_seconds> is a number".into()))?;
                let d = doc.ok_or_else(|| MtError("no document is open".into()))?;
                mt.add_clip_document(id, d, at)?;
                Ok(format!("OK clips={}", mt.clip_count()))
            }
            ("CLIPPROP", _) if w.len() >= 2 => {
                let mt = self.mt.as_mut().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                let t = mt.find_track(word(0))?;
                let i: usize = word(1).parse().map_err(|_| MtError("<i> is a 0-based clip number".into()))?;
                let clip = mt.clip_at_index(t, i)?;
                let mut p = ClipProps::default();
                let opt = |v: &str, what: &str| -> Result<Option<f64>, MtError> {
                    if v.is_empty() || v == "none" { Ok(None) } else { v.parse().map(Some).map_err(|_| MtError(format!("{what} is a number"))) }
                };
                for kv in &w[2..] {
                    match kv.split_once('=') {
                        Some(("name", v)) => p.name = Some(v.into()),
                        Some(("gain", v)) => p.gain_db = Some(v.parse().map_err(|_| MtError("gain is a number of dB".into()))?),
                        Some(("tempo" | "bpm", v)) => p.bpm = Some(opt(v, "tempo")?),
                        Some(("beats", v)) => p.beats = Some(opt(v, "beats")?),
                        Some(("key", v)) => p.key = Some((!v.is_empty() && v != "none").then(|| v.to_string())),
                        _ => return usage(CLIPPROP_USAGE),
                    }
                }
                mt.set_clip_props(t, clip, &p)?;
                Ok("OK".into())
            }
            ("CLIPPROP", _) => usage(CLIPPROP_USAGE),
            ("CLIP", "select") if w.len() == 2 && word(1) == "none" => {
                self.sel_clips.clear();
                Ok("OK selected=0".into())
            }
            ("CLIP", "select") if w.len() == 3 => {
                let mt = self.mt.as_ref().ok_or_else(|| MtError("no session: SESSION new <name> first".into()))?;
                let id = mt.find_track(word(1))?;
                let n: usize = word(2).parse().map_err(|_| MtError("<n> is the clip's 1-based position on the track".into()))?;
                let clip = mt
                    .session
                    .track(id)
                    .and_then(|t| t.clips().get(n.wrapping_sub(1)))
                    .map(|c| c.id)
                    .ok_or_else(|| MtError(format!("no clip {n} on that track")))?;
                toggle(&mut self.sel_clips, clip);
                Ok(format!("OK selected={}", self.sel_clips.len()))
            }
            _ => usage("CLIP add <track> <path> <at_seconds> | CLIP adddoc <track> <at_seconds> | CLIP select <track> <n> | CLIP select none"),
        }
    }
}

fn t_armed(mt: &Multitrack, id: TrackId) -> bool {
    mt.session.track(id).is_some_and(|t| t.mixer.record_arm)
}

/// Start recording the armed tracks at `at` seconds, with the session playing from there when
/// it has anything to play (overdub, C038).
fn start_recording(rec: &mut Option<Recorder>, mt: &Multitrack, transport: &mut Transport, dir: &std::path::Path, at: f64) -> Result<(), MtError> {
    if rec.is_some() {
        return Err(MtError("already recording".into()));
    }
    let start = mt.session.sample_rate.samples(at);
    let plans = mt.plan_takes(dir, FAKE_CHANNELS);
    let mut r = Recorder::start(plans, mt.rate(), start)?;
    r.punch = mt.punch.active();
    if mt.session.content_end() > start {
        transport.play(mt, start);
    }
    *rec = Some(r);
    Ok(())
}

/// Stop recording and place every take whose file holds audio. A track that failed does not
/// stop the others: returns how many were placed and one message per problem.
fn stop_recording(rec: &mut Option<Recorder>, mt: &mut Multitrack, transport: &mut Transport) -> Result<(usize, Vec<String>), MtError> {
    let r = rec.take().ok_or_else(|| MtError("not recording".into()))?;
    let (start, punch) = (r.start, r.punch);
    transport.stop();
    let report = r.stop()?;
    let mut failures = report.failures;
    let mut placed = 0;
    for w in report.written.into_iter().filter(|w| w.frames > 0) {
        match mt.place_take_in(w.track, start, &w.path, punch) {
            Ok(_) => placed += 1,
            Err(e) => failures.push(format!("{e} (the file is kept)")),
        }
    }
    Ok((placed, failures))
}

/// The message for a stop: `Ok` when nothing went wrong, else every problem and the count placed.
fn stop_result(placed: usize, failures: &[String]) -> Result<usize, MtError> {
    if failures.is_empty() { Ok(placed) } else { Err(MtError(format!("placed {placed} take(s); problems: {}", failures.join("; ")))) }
}

const CLIPPROP_USAGE: &str = "CLIPPROP <track> <i> [tempo=<bpm>|none] [beats=<n>|none] [key=<text>] [name=<s>] [gain=<db>]";

fn toggle(v: &mut Vec<wavcraft_core::multitrack::soundcraft_model::ClipId>, id: wavcraft_core::multitrack::soundcraft_model::ClipId) {
    if let Some(i) = v.iter().position(|x| *x == id) {
        v.remove(i);
    } else {
        v.push(id);
    }
}

/// The range a lane is drawn over (volume shows -60 to +12 dB; the model's floor is lower).
fn display_range(p: &AutoParam) -> (f32, f32) {
    match p {
        AutoParam::Volume => (-60.0, 12.0),
        _ => (-1.0, 1.0),
    }
}

/// The automation lane row under a track (f109): a header with the parameter choice and the
/// lane drawn as a polyline. Click empty lane to add a point, drag a point to move it
/// (time and value), right-click a point to delete it, Thin removes redundant points.
#[allow(clippy::too_many_arguments)]
fn automation_row(
    ui: &mut egui::Ui,
    mt: &mut Multitrack,
    id: TrackId,
    width: f32,
    px_per_sec: f32,
    lanes: &mut HashMap<TrackId, AutoParam>,
    dragging: &mut Option<(TrackId, AutoParam, usize)>,
    failure: &mut Option<String>,
) {
    let Some(param) = lanes.get(&id).cloned() else { return };
    let (row, _) = ui.allocate_exact_size(vec2(HEADER_W + width, ROW_H), Sense::hover());
    let header = Rect::from_min_size(row.min, vec2(HEADER_W - 4.0, ROW_H));
    let lane = Rect::from_min_size(pos2(row.left() + HEADER_W, row.top()), vec2(width, ROW_H));
    ui.painter().rect_filled(header, 3.0, theme::pal().track_header);
    ui.painter().rect_filled(lane, 0.0, theme::pal().track_lane);
    let mut h = ui.new_child(egui::UiBuilder::new().max_rect(header.shrink2(vec2(8.0, 3.0))).layout(egui::Layout::top_down(egui::Align::Min)));
    let mut choice = param.clone();
    h.horizontal(|ui| {
        ui.weak("Lane");
        egui::ComboBox::from_id_salt(("auto-param", id.0)).selected_text(param.label()).width(70.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut choice, AutoParam::Volume, "volume");
            ui.selectable_value(&mut choice, AutoParam::Pan(0), "pan");
        });
    });
    let n = mt.lane(id, &param).map_or(0, |l| l.points.len());
    h.horizontal(|ui| {
        ui.weak(format!("{n} points"));
        if ui
            .add_enabled(n > 2, egui::Button::new("Thin").small())
            .on_hover_text("Remove points that change the curve by under a tolerance")
            .clicked()
        {
            let tol = if param == AutoParam::Volume { 0.25 } else { 0.01 };
            note(failure, mt.automation_thin(id, &param, tol).map(|_| ()));
        }
    });
    h.weak("click: add · drag: move · right-click: delete");
    if choice != param {
        lanes.insert(id, choice);
        return;
    }
    let (lo, hi) = display_range(&param);
    let rate = f64::from(mt.rate());
    let to_pos =
        |t: f64, v: f32| pos2(lane.left() + t as f32 * px_per_sec, lane.bottom() - 4.0 - ((v.clamp(lo, hi) - lo) / (hi - lo)) * (ROW_H - 8.0));
    let from_pos = |p: egui::Pos2| {
        let t = f64::from(((p.x - lane.left()) / px_per_sec).max(0.0));
        let v = lo + ((lane.bottom() - 4.0 - p.y) / (ROW_H - 8.0)).clamp(0.0, 1.0) * (hi - lo);
        (t, v)
    };
    let pts: Vec<egui::Pos2> =
        mt.lane(id, &param).map(|l| l.points.iter().map(|p| to_pos(p.at as f64 / rate, p.value)).collect()).unwrap_or_default();
    let resp = ui.interact(lane, ui.id().with(("auto", id.0)), Sense::click_and_drag());
    let near = |at: egui::Pos2| pts.iter().position(|q| q.distance(at) <= 8.0);
    if let Some(at) = resp.interact_pointer_pos() {
        if resp.drag_started() {
            *dragging = near(at).map(|i| (id, param.clone(), i));
        }
        if resp.dragged()
            && let Some((tid, tp, i)) = dragging.clone().filter(|(t, p, _)| *t == id && *p == param)
        {
            let (t, v) = from_pos(at);
            match mt.automation_move(tid, &tp, i, t, v) {
                Ok(ni) => *dragging = Some((tid, tp, ni)),
                Err(e) => *failure = Some(e.to_string()),
            }
        }
        if resp.clicked() && near(at).is_none() {
            let (t, v) = from_pos(at);
            note(failure, mt.automation_add(id, &param, t, v).map(|_| ()));
        }
        if resp.secondary_clicked()
            && let Some(i) = near(at)
        {
            note(failure, mt.automation_delete(id, &param, i));
        }
    }
    if resp.drag_stopped() {
        *dragging = None;
    }
    let p = ui.painter_at(lane);
    let (zero_v, zero_label) = if param == AutoParam::Volume { (0.0, "0 dB") } else { (0.0, "centre") };
    let zy = to_pos(0.0, zero_v).y;
    p.line_segment([pos2(lane.left(), zy), pos2(lane.right(), zy)], Stroke::new(1.0, theme::pal().hairline));
    p.text(pos2(lane.left() + 3.0, zy - 1.0), egui::Align2::LEFT_BOTTOM, zero_label, egui::FontId::monospace(9.0), theme::pal().text_faint);
    let line = theme::pal().marker;
    if let (Some(first), Some(last)) = (pts.first(), pts.last()) {
        let mut path = vec![pos2(lane.left(), first.y)];
        path.extend(pts.iter().copied());
        path.push(pos2(lane.right(), last.y));
        p.add(egui::Shape::line(path, Stroke::new(1.5, line)));
    }
    for q in &pts {
        p.circle_filled(*q, 4.0, line);
        p.circle_stroke(*q, 4.0, Stroke::new(1.0, theme::pal().black));
    }
}

fn note(failure: &mut Option<String>, r: Result<(), MtError>) {
    if let Err(e) = r {
        *failure = Some(e.to_string());
    }
}

/// A round step in seconds, at least `min` long.
fn ruler_step(min: f32) -> f64 {
    [1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0].into_iter().find(|s| *s >= f64::from(min)).unwrap_or(3600.0)
}

/// Split a control line into words; double quotes keep spaces inside one word.
pub fn tokens(line: &str) -> Result<Vec<String>, String> {
    let (mut out, mut cur, mut quoted, mut has) = (Vec::new(), String::new(), false, false);
    for ch in line.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                has = true;
            }
            c if c.is_whitespace() && !quoted => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if quoted {
        return Err("an opening \" has no closing one".into());
    }
    if has {
        out.push(cur);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_keep_spaces_in_one_word() {
        assert_eq!(tokens(r#"add "Lead Vox" /tmp/a b.wav 1.5"#).unwrap(), ["add", "Lead Vox", "/tmp/a", "b.wav", "1.5"]);
        assert_eq!(tokens(r#"add "Lead Vox" "/tmp/a b.wav" 1.5"#).unwrap().len(), 4);
        assert!(tokens(r#"add "open"#).is_err());
        assert_eq!(tokens("").unwrap().len(), 0);
    }

    #[test]
    fn the_control_verbs_set_the_master() {
        let mut v = MtView::default();
        assert!(v.control("MASTER", "vol=-3", None).starts_with("ERR no session"));
        assert!(v.control("SESSION", "new X master=quad", None).starts_with("ERR"));
        assert_eq!(v.control("SESSION", "new X master=5.1", None), "OK");
        assert_eq!(v.control("TRACK", "add Surr 5.1", None), "OK tracks=1");
        assert_eq!(v.control("MASTER", "vol=-6 mute=1", None), "OK");
        let st = v.control("SESSION", "state", None);
        assert!(st.contains(r#""master":{"channels":6"#) && st.contains(r#""mute":true"#) && st.contains(r#""volume_db":-6.0"#), "{st}");
        assert!(v.control("MASTER", "vol=x", None).starts_with("ERR"));
        assert_eq!(v.control("SESSION", "new Y", None), "OK");
        assert_eq!(v.control("TRACK", "add Surr 5.1", None), "OK tracks=1", "a 5.1 track is allowed beside a stereo master too (#333)");
    }

    #[test]
    fn cliptype_assigns_one_or_many_and_sets_the_filter() {
        let mut v = MtView::default();
        assert!(v.control("CLIPTYPE", "1 1 music", None).starts_with("ERR no session"));
        v.control("SESSION", "new T", None);
        v.control("TRACK", "add A", None);
        assert!(v.control("CLIPTYPE", "A 1 music", None).starts_with("ERR no clip 1"));
        assert!(v.control("CLIPTYPE", "A all music", None).starts_with("ERR no clips"));
        assert!(v.control("CLIPTYPE", "A 1", None).starts_with("ERR usage"));
        assert!(v.control("CLIPTYPE", "filter foley", None).starts_with("ERR no audio type"));
        assert_eq!(v.control("CLIPTYPE", "filter sfx", None), "OK filter=sfx");
        assert!(v.control("SESSION", "state", None).contains(r#""filter":"sfx""#));
        assert_eq!(v.control("CLIPTYPE", "filter all", None), "OK filter=all");
    }

    #[test]
    fn the_control_verbs_make_a_session_with_tracks() {
        let mut v = MtView::default();
        assert!(v.control("TRACK", "add", None).starts_with("ERR no session"));
        assert_eq!(v.control("SESSION", "new Demo rate=44100 depth=16", None), "OK");
        assert!(v.show, "making a session shows it");
        assert_eq!(v.control("TRACK", "add Drums", None), "OK tracks=1");
        assert_eq!(v.control("TRACK", "add", None), "OK tracks=2");
        assert_eq!(v.control("TRACK", "add Sur fmt=5.1", None), "OK tracks=3");
        assert!(v.control("TRACK", "add Bad fmt=7.1", None).starts_with("ERR"));
        assert_eq!(v.control("TRACK", "format Sur mono", None), "OK");
        assert_eq!(v.control("TRACK", "remove Sur", None), "OK tracks=2");
        assert_eq!(v.control("TRACK", r#"rename 2 "Lead Vox""#, None), "OK");
        assert!(v.control("TRACK", "rename 2 drums", None).starts_with("ERR"));
        assert_eq!(v.control("TRACK", "remove drums", None), "OK tracks=1");
        assert!(v.control("SESSION", "state", None).contains(r#""name":"Lead Vox""#));
        assert!(v.control("SESSION", "new X rate=3", None).starts_with("ERR"));
        assert_eq!(v.control("VIEW", "waveform", None), "OK view=waveform");
        assert!(v.control("CLIP", "add 1 /nonexistent/x.wav 0", None).starts_with("ERR cannot read"));
    }

    #[test]
    fn smarker_verbs_add_rename_navigate_and_delete() {
        let mut v = MtView::default();
        assert!(v.control("SMARKER", "add 1", None).starts_with("ERR no session"));
        v.control("SESSION", "new Demo", None);
        assert_eq!(v.control("SMARKER", "add 4", None), "OK index=1 markers=1");
        assert_eq!(v.control("SMARKER", "add 1 2.5", None), "OK index=1 markers=2");
        assert_eq!(v.control("SMARKER", "rename 2 \"Last one\"", None), "OK");
        assert!(v.control("SMARKER", "state", None).contains(r#""name":"Last one""#));
        assert_eq!(v.control("SMARKER", "next", None), "OK index=1 playhead=1");
        assert_eq!(v.control("SMARKER", "next", None), "OK index=2 playhead=4");
        assert!(v.control("SMARKER", "next", None).starts_with("ERR"));
        assert_eq!(v.control("SMARKER", "prev", None), "OK index=1 playhead=1");
        assert_eq!(v.control("SMARKER", "delete 1", None), "OK markers=1");
        assert!(v.control("SMARKER", "delete 5", None).starts_with("ERR"));
        assert!(v.control("SMARKER", "add x", None).starts_with("ERR"));
        assert!(v.control("SMARKER", "bogus", None).starts_with("ERR usage"));
    }

    #[test]
    fn save_and_open_by_control_keep_the_state() {
        let dir = std::env::temp_dir().join(format!("wavcraft-ui-sf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.wcsession");
        let mut v = MtView::default();
        assert!(v.control("SESSION", &format!("save {}", file.display()), None).starts_with("ERR no session"));
        v.control("SESSION", "new Demo", None);
        v.control("TRACK", "add Drums", None);
        let before = v.control("SESSION", "state", None);
        assert!(v.control("SESSION", &format!("save {}", file.display()), None).starts_with("OK exported=0"));
        let mut w = MtView::default();
        assert_eq!(w.control("SESSION", &format!("open {}", file.display()), None), "OK offline=0");
        assert_eq!(w.control("SESSION", "state", None), before);
        assert!(w.control("SESSION", &format!("open {}", dir.join("nope").display()), None).starts_with("ERR"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_session_is_refused_while_recording() {
        let tmp = std::env::temp_dir().join(format!("wavcraft-mtui-{}", std::process::id()));
        let mut v = MtView::default();
        assert_eq!(v.control("SESSION", "new A", None), "OK");
        assert_eq!(v.control("TRACK", "add Vox", None), "OK tracks=1");
        let plans = {
            let mt = v.mt.as_mut().unwrap();
            let id = mt.session.tracks[0].id;
            mt.arm_track(id, Some(1)).unwrap();
            mt.plan_takes(&tmp, 8)
        };
        v.recorder = Some(Recorder::start_fake(plans, 48_000, 0).unwrap());
        let answer = v.control("SESSION", "new B", None);
        assert!(answer.starts_with("ERR") && answer.contains("stop it first"), "{answer}");
        assert!(v.control("SESSION", "state", None).contains(r#""name":"A""#), "the session is still the first one");
        assert!(v.recorder.is_some(), "and the recording goes on");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn clipprop_needs_a_session_and_a_clip_and_checks_its_values() {
        let mut v = MtView::default();
        assert!(v.control("CLIPPROP", "1 0 tempo=90", None).starts_with("ERR no session"));
        v.control("SESSION", "new Demo", None);
        v.control("TRACK", "add Drums", None);
        assert!(v.control("CLIPPROP", "1 0 tempo=90", None).starts_with("ERR the track has 0 clip"));
        assert!(v.control("CLIPPROP", "1", None).starts_with("ERR usage"));
        assert!(v.control("CLIPPROP", "1 x", None).starts_with("ERR <i>"));
        assert!(v.control("CLIPPROP", "nope 0", None).starts_with("ERR no track"));
    }

    #[test]
    fn the_auto_verbs_add_move_delete_and_thin_points() {
        let mut v = MtView::default();
        assert!(v.control("AUTO", "state", None).starts_with("ERR no session"));
        v.control("SESSION", "new Demo", None);
        v.control("TRACK", "add Drums", None);
        assert_eq!(v.control("AUTO", "add Drums volume 1 0", None), "OK index=0 points=1");
        assert_eq!(v.control("AUTO", "add 1 vol 2 -3", None), "OK index=1 points=2");
        assert_eq!(v.control("AUTO", "add 1 volume 3 -6", None), "OK index=2 points=3");
        assert_eq!(v.control("AUTO", "move Drums volume 0 4 -9", None), "OK index=2 points=3");
        assert_eq!(v.control("AUTO", "thin Drums volume 0.5", None), "OK removed=1 points=2");
        assert_eq!(v.control("AUTO", "delete Drums volume 0", None), "OK points=1");
        assert!(v.control("AUTO", "delete Drums volume 5", None).starts_with("ERR no point 5"));
        assert!(v.control("AUTO", "add Drums mute 1 1", None).starts_with("ERR automation lanes here"));
        assert!(v.control("AUTO", "add Drums pan x 1", None).starts_with("ERR"));
        assert_eq!(v.control("AUTO", "show Drums pan", None), "OK");
        let st = v.control("AUTO", "state", None);
        assert!(st.contains(r#""shown":{"Drums":"pan"}"#) && st.contains(r#""volume":[[4.0,-9.0]]"#), "{st}");
    }
}
