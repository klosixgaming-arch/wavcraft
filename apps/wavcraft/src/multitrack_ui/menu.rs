//! The Multitrack Editor's right-click menus, after Audition 2025's (recorded 2026-12-08): the
//! one on an empty stretch of a track lane, and the one on a clip. Each item names Audition's
//! command and shortcut; what WavCraft cannot do yet is shown greyed out, as Audition greys out
//! what does not apply. The menus only say what was chosen ([`MtCmd`]); [`MtView::run_cmd`] does
//! it, after the frame's drawing lets go of the session. Also here: the Multitrack undo stack
//! (a snapshot of the session before each edit), the clip clipboard, Bounce To New Track, and the
//! Session Properties and Add Tracks dialogs.

use egui::Ui;
use wavcraft_core::Document;
use wavcraft_core::mixdown::{MixdownOptions, render_to_buffer};
use wavcraft_core::multitrack::soundcraft_model::time::Range;
use wavcraft_core::multitrack::soundcraft_model::{ChannelFormat, Clip, ClipId, Session, TrackKind};
use wavcraft_core::multitrack::{AudioType, MAX_IMPORT_SAMPLES, ModelBuffer, track_info};

use super::{MtView, PropsForm};

/// The most edits the Multitrack undo stack keeps.
const UNDO_DEPTH: usize = 100;

/// Where Ripple Delete > Time Selection cuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RippleScope {
    SelectedClips,
    AllTracks,
    SelectedTrack,
}

/// What Mixdown Session to New File, Export Mixdown and Bounce To New Track take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MixScope {
    TimeSelection,
    EntireSession,
    SelectedClips,
    SelectedTrack,
    SelectedClipsInTimeSelection,
}

/// A command from a Multitrack right-click menu (or its shortcut).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MtCmd {
    EditSource,
    Cut,
    Copy,
    Paste,
    Delete,
    RippleClips,
    RippleTime(RippleScope),
    TrimToSelection,
    TrimInToPlayhead,
    TrimOutToPlayhead,
    Split,
    SplitAll,
    ClipProperties,
    ClipColor(Option<[u8; 3]>),
    LockInTime,
    Mute,
    SelectAll,
    DeselectAll,
    AllClipsInTrack,
    NextClipInTrack,
    ClipsToEndOfTrack,
    ClipsToStartOfSession,
    ClipsToEndOfSession,
    ClipsOfType(AudioType),
    SelectViewTime,
    SelectAllTime,
    SelectAroundClips,
    ClearTimeSelection,
    GroupClips,
    SuspendGroups,
    RemoveFromGroup,
    Ungroup,
    AddTrack(ChannelFormat),
    AddBus(ChannelFormat),
    AddVideoTrack,
    AddTracks,
    DeleteEmptyTracks,
    DeleteSelectedTrack,
    DuplicateSelectedTrack,
    InsertFiles,
    InsertDocument,
    AddCueMarker,
    Mixdown(MixScope),
    ExportMixdown(MixScope),
    Bounce(MixScope),
    SessionProperties,
}

impl MtCmd {
    /// Whether the command can change the session (so an undo step is kept for it).
    fn edits(&self) -> bool {
        !matches!(
            self,
            MtCmd::EditSource
                | MtCmd::Copy
                | MtCmd::ClipProperties
                | MtCmd::SelectAll
                | MtCmd::DeselectAll
                | MtCmd::AllClipsInTrack
                | MtCmd::NextClipInTrack
                | MtCmd::ClipsToEndOfTrack
                | MtCmd::ClipsToStartOfSession
                | MtCmd::ClipsToEndOfSession
                | MtCmd::ClipsOfType(_)
                | MtCmd::SuspendGroups
                | MtCmd::AddTracks
                | MtCmd::InsertFiles
                | MtCmd::Mixdown(_)
                | MtCmd::ExportMixdown(_)
                | MtCmd::SessionProperties
        )
    }
}

/// A Multitrack request only the app can carry out: a mixdown into a new file (then the Export
/// dialog, for Export Mixdown).
#[derive(Clone, Debug, PartialEq)]
pub enum MtRequest {
    Mixdown { selected_only: bool, range: Option<(i64, i64)>, export: bool },
}

/// What the menus need to know to grey out what does not apply.
#[derive(Clone, Debug, Default)]
pub(crate) struct MenuState {
    pub clipboard: bool,
    pub time_selection: bool,
    pub selected_clips: usize,
    pub selected_grouped: bool,
    pub any_groups: bool,
    pub groups_suspended: bool,
    pub track: bool,
    pub track_clips: bool,
    pub any_clips: bool,
    pub under_playhead: bool,
    pub doc_name: Option<String>,
}

/// The clip a clip menu is about.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClipFacts {
    pub audio: bool,
    pub muted: bool,
    pub locked: bool,
    pub grouped: bool,
    pub playhead_inside: bool,
    pub selection_overlaps: bool,
}

fn item(ui: &mut Ui, on: bool, label: &str, keys: &str, cmd: MtCmd, out: &mut Option<MtCmd>) {
    let mut b = egui::Button::new(label);
    if !keys.is_empty() {
        b = b.shortcut_text(keys);
    }
    if ui.add_enabled(on, b).clicked() {
        *out = Some(cmd);
        ui.close();
    }
}

fn check(ui: &mut Ui, on: bool, checked: bool, label: &str, keys: &str, cmd: MtCmd, out: &mut Option<MtCmd>) {
    let text = if checked { format!("\u{2714} {label}") } else { label.to_string() };
    item(ui, on, &text, keys, cmd, out);
}

/// An item WavCraft does not have yet: shown, greyed out.
fn later(ui: &mut Ui, label: &str, keys: &str) {
    let mut b = egui::Button::new(label);
    if !keys.is_empty() {
        b = b.shortcut_text(keys);
    }
    ui.add_enabled(false, b).on_disabled_hover_text("Not in WavCraft yet");
}

fn sub(ui: &mut Ui, on: bool, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.add_enabled_ui(on, |ui| {
        ui.menu_button(label, add);
    });
}

fn ripple_menu(ui: &mut Ui, st: &MenuState, out: &mut Option<MtCmd>) {
    sub(ui, true, "Ripple Delete", |ui| {
        item(ui, st.selected_clips > 0, "Selected Clips", "Shift+Backspace", MtCmd::RippleClips, out);
        item(
            ui,
            st.time_selection && st.selected_clips > 0,
            "Time Selection in Selected Clips",
            "Alt+Backspace",
            MtCmd::RippleTime(RippleScope::SelectedClips),
            out,
        );
        item(ui, st.time_selection, "Time Selection in All Tracks", "Ctrl+Shift+Backspace", MtCmd::RippleTime(RippleScope::AllTracks), out);
        item(ui, st.time_selection && st.track, "Time Selection in Selected Track", "", MtCmd::RippleTime(RippleScope::SelectedTrack), out);
    });
}

fn select_menu(ui: &mut Ui, st: &MenuState, out: &mut Option<MtCmd>) {
    sub(ui, true, "Select", |ui| {
        item(ui, st.any_clips, "Select All", "Ctrl+A", MtCmd::SelectAll, out);
        item(ui, st.selected_clips > 0, "Deselect All", "Ctrl+Shift+A", MtCmd::DeselectAll, out);
        ui.separator();
        item(ui, st.track_clips, "All Clips in Track", "", MtCmd::AllClipsInTrack, out);
        item(ui, st.track_clips, "Next Clip in Selected Track", ".", MtCmd::NextClipInTrack, out);
        item(ui, st.track_clips, "Clips to End of Track", "Ctrl+Alt+T", MtCmd::ClipsToEndOfTrack, out);
        ui.separator();
        item(ui, st.any_clips, "Clips to Start of Session", "", MtCmd::ClipsToStartOfSession, out);
        item(ui, st.any_clips, "Clips to End of Session", "", MtCmd::ClipsToEndOfSession, out);
        ui.separator();
        sub(ui, st.any_clips, "Clips of Audio Type", |ui| {
            for t in AudioType::ALL {
                item(ui, true, t.label(), "", MtCmd::ClipsOfType(t), out);
            }
        });
        ui.separator();
        item(ui, true, "Select Current View Time", "", MtCmd::SelectViewTime, out);
        item(ui, true, "Select All Time", "", MtCmd::SelectAllTime, out);
        item(ui, st.selected_clips > 0, "Select Time around Selected Clips", "", MtCmd::SelectAroundClips, out);
        item(ui, st.time_selection, "Clear Time Selection", "G", MtCmd::ClearTimeSelection, out);
    });
}

fn groups_menu(ui: &mut Ui, st: &MenuState, focus: Option<&ClipFacts>, out: &mut Option<MtCmd>) {
    sub(ui, true, "Groups", |ui| {
        item(ui, st.selected_clips >= 2, "Group Clips", "Ctrl+G", MtCmd::GroupClips, out);
        check(ui, st.any_groups || st.groups_suspended, st.groups_suspended, "Suspend Groups", "Ctrl+Shift+G", MtCmd::SuspendGroups, out);
        item(ui, focus.is_some_and(|f| f.grouped), "Remove Focus Clip from Group", "", MtCmd::RemoveFromGroup, out);
        item(ui, st.selected_grouped, "Ungroup Selected Clips", "", MtCmd::Ungroup, out);
    });
}

fn stretch_and_remix(ui: &mut Ui) {
    sub(ui, true, "Stretch", |ui| {
        sub(ui, false, "Stretch Mode", |_| {});
        later(ui, "Stretch Properties...", "");
    });
    sub(ui, true, "Remix", |ui| {
        later(ui, "Enable Remix", "");
        later(ui, "Split Remixed Clip into Segments", "");
        later(ui, "Revert Remix", "");
    });
}

fn track_menu(ui: &mut Ui, st: &MenuState, out: &mut Option<MtCmd>) {
    sub(ui, true, "Track", |ui| {
        item(ui, true, "Add Mono Audio Track", "", MtCmd::AddTrack(ChannelFormat::Mono), out);
        item(ui, true, "Add Stereo Audio Track", "Alt+A", MtCmd::AddTrack(ChannelFormat::Stereo), out);
        item(ui, true, "Add 5.1 Audio Track", "", MtCmd::AddTrack(ChannelFormat::Surround51), out);
        ui.separator();
        item(ui, true, "Add Mono Bus Track", "", MtCmd::AddBus(ChannelFormat::Mono), out);
        item(ui, true, "Add Stereo Bus Track", "Alt+B", MtCmd::AddBus(ChannelFormat::Stereo), out);
        item(ui, true, "Add 5.1 Bus Track", "", MtCmd::AddBus(ChannelFormat::Surround51), out);
        ui.separator();
        item(ui, true, "Add Video Track", "", MtCmd::AddVideoTrack, out);
        ui.separator();
        item(ui, true, "Add Tracks...", "Shift+A", MtCmd::AddTracks, out);
        item(ui, true, "Delete Empty Tracks", "Shift+E", MtCmd::DeleteEmptyTracks, out);
        ui.separator();
        item(ui, st.track, "Delete Selected Track", "Ctrl+Backspace", MtCmd::DeleteSelectedTrack, out);
        item(ui, st.track, "Duplicate Selected Track", "Alt+D", MtCmd::DuplicateSelectedTrack, out);
    });
}

fn insert_menu(ui: &mut Ui, st: &MenuState, out: &mut Option<MtCmd>) {
    sub(ui, true, "Insert", |ui| {
        later(ui, "Silence...", "");
        item(ui, true, "Files...", "", MtCmd::InsertFiles, out);
        if let Some(name) = &st.doc_name {
            ui.separator();
            item(ui, true, name, "", MtCmd::InsertDocument, out);
        }
    });
}

fn marker_menu(ui: &mut Ui, out: &mut Option<MtCmd>) {
    sub(ui, true, "Marker", |ui| {
        item(ui, true, "Add Cue Marker", "M", MtCmd::AddCueMarker, out);
        later(ui, "Add Subclip Marker", "");
        later(ui, "Add CD Track Marker", "Shift+M");
        later(ui, "Add Cart Timer Marker", "");
    });
}

fn mixdown_menus(ui: &mut Ui, st: &MenuState, out: &mut Option<MtCmd>) {
    sub(ui, true, "Mixdown Session to New File", |ui| {
        item(ui, st.time_selection && st.any_clips, "Time Selection", "", MtCmd::Mixdown(MixScope::TimeSelection), out);
        item(ui, st.any_clips, "Entire Session", "", MtCmd::Mixdown(MixScope::EntireSession), out);
        item(ui, st.selected_clips > 0, "Selected Clips", "", MtCmd::Mixdown(MixScope::SelectedClips), out);
    });
    sub(ui, true, "Export Mixdown", |ui| {
        item(ui, st.time_selection && st.any_clips, "Time Selection...", "", MtCmd::ExportMixdown(MixScope::TimeSelection), out);
        item(ui, st.any_clips, "Entire Session...", "", MtCmd::ExportMixdown(MixScope::EntireSession), out);
        item(ui, st.selected_clips > 0, "Selected Clips...", "Ctrl+M", MtCmd::ExportMixdown(MixScope::SelectedClips), out);
    });
}

fn bounce_menu(ui: &mut Ui, st: &MenuState, out: &mut Option<MtCmd>) {
    sub(ui, true, "Bounce To New Track", |ui| {
        item(ui, st.track_clips, "Selected Track", "", MtCmd::Bounce(MixScope::SelectedTrack), out);
        item(ui, st.time_selection && st.any_clips, "Time Selection", "", MtCmd::Bounce(MixScope::TimeSelection), out);
        item(
            ui,
            st.time_selection && st.selected_clips > 0,
            "Selected Clips in Time Selection",
            "",
            MtCmd::Bounce(MixScope::SelectedClipsInTimeSelection),
            out,
        );
        item(ui, st.selected_clips > 0, "Selected Clips Only", "", MtCmd::Bounce(MixScope::SelectedClips), out);
    });
}

/// The menu of an empty stretch of a track lane (Audition's, with Stretch, Remix and Clip
/// Properties while clips are selected).
pub(crate) fn lane_menu(ui: &mut Ui, st: &MenuState) -> Option<MtCmd> {
    let mut out = None;
    let o = &mut out;
    item(ui, st.clipboard, "Paste", "Ctrl+V", MtCmd::Paste, o);
    ripple_menu(ui, st, o);
    ui.separator();
    select_menu(ui, st, o);
    ui.separator();
    groups_menu(ui, st, None, o);
    if st.selected_clips > 0 {
        stretch_and_remix(ui);
    }
    ui.separator();
    track_menu(ui, st, o);
    ui.separator();
    insert_menu(ui, st, o);
    ui.separator();
    marker_menu(ui, o);
    ui.separator();
    mixdown_menus(ui, st, o);
    ui.separator();
    bounce_menu(ui, st, o);
    ui.separator();
    if st.selected_clips > 0 {
        item(ui, true, "Clip Properties...", "", MtCmd::ClipProperties, o);
    }
    item(ui, true, "Session Properties...", "", MtCmd::SessionProperties, o);
    out
}

/// The menu of a clip (Audition's clip menu; the clip is selected first).
pub(crate) fn clip_menu(ui: &mut Ui, st: &MenuState, c: &ClipFacts) -> Option<MtCmd> {
    let mut out = None;
    let o = &mut out;
    item(ui, c.audio, "Edit Source File", "", MtCmd::EditSource, o);
    ui.separator();
    item(ui, true, "Cut", "Ctrl+X", MtCmd::Cut, o);
    item(ui, true, "Copy", "Ctrl+C", MtCmd::Copy, o);
    item(ui, st.clipboard, "Paste", "Ctrl+V", MtCmd::Paste, o);
    item(ui, true, "Delete", "Delete", MtCmd::Delete, o);
    ripple_menu(ui, st, o);
    sub(ui, true, "Trim", |ui| {
        item(ui, c.selection_overlaps && !c.locked, "Trim to Time Selection", "Alt+T", MtCmd::TrimToSelection, o);
        item(ui, c.playhead_inside && !c.locked, "Trim In Point to Playhead", "", MtCmd::TrimInToPlayhead, o);
        item(ui, c.playhead_inside && !c.locked, "Trim Out Point to Playhead", "", MtCmd::TrimOutToPlayhead, o);
    });
    later(ui, "Bring Clip to Front", "");
    later(ui, "Send Clip to Back", "");
    ui.separator();
    item(ui, c.playhead_inside, "Split", "Ctrl+K", MtCmd::Split, o);
    item(ui, st.under_playhead, "Split All Clips under Playhead", "Ctrl+Alt+Shift+K", MtCmd::SplitAll, o);
    later(ui, "Merge Clips", "");
    later(ui, "Convert To Unique Copy", "");
    later(ui, "Silence Time Selection in Selected Clips", "");
    later(ui, "Match Clip Loudness...", "");
    later(ui, "Automatic Speech Alignment...", "");
    ui.separator();
    item(ui, true, "Rename", "", MtCmd::ClipProperties, o);
    item(ui, true, "Clip Gain", "Shift+G", MtCmd::ClipProperties, o);
    sub(ui, true, "Clip/Group Color...", |ui| {
        item(ui, true, "Track Color", "", MtCmd::ClipColor(None), o);
        ui.separator();
        for (name, rgb) in track_info::palette() {
            item(ui, true, name, "", MtCmd::ClipColor(Some(*rgb)), o);
        }
    });
    check(ui, true, c.locked, "Lock in Time", "", MtCmd::LockInTime, o);
    later(ui, "Loop", "");
    check(ui, true, c.muted, "Mute", "", MtCmd::Mute, o);
    ui.separator();
    later(ui, "Reveal Clips In Files Panel", "");
    later(ui, "Link Media...", "");
    ui.separator();
    select_menu(ui, st, o);
    ui.separator();
    groups_menu(ui, st, Some(c), o);
    stretch_and_remix(ui);
    ui.separator();
    track_menu(ui, st, o);
    ui.separator();
    insert_menu(ui, st, o);
    ui.separator();
    marker_menu(ui, o);
    ui.separator();
    mixdown_menus(ui, st, o);
    ui.separator();
    bounce_menu(ui, st, o);
    ui.separator();
    item(ui, true, "Clip Properties...", "", MtCmd::ClipProperties, o);
    item(ui, true, "Session Properties...", "", MtCmd::SessionProperties, o);
    out
}

/// The Session Properties dialog's fields while it is open.
pub(crate) struct SessionPropsForm {
    name: String,
    tempo: f64,
    beats: u32,
    beat_unit: u32,
}

/// The Add Tracks dialog's fields while it is open.
pub(crate) struct AddTracksForm {
    count: u32,
    format: ChannelFormat,
    bus: bool,
}

impl MtView {
    /// An Edit command or shortcut while the Multitrack Editor is up; returns whether it was the
    /// session's (otherwise the Waveform Editor's file takes it).
    pub fn run_action(&mut self, id: wavcraft_core::actions::ActionId, doc: Option<&Document>) -> bool {
        use wavcraft_core::actions::ActionId as A;
        let cmd = match id {
            A::Undo => {
                self.undo();
                return true;
            }
            A::Redo => {
                self.redo();
                return true;
            }
            A::ToolSelect => {
                self.tool = super::MtTool::TimeSelection;
                return true;
            }
            A::Cut => MtCmd::Cut,
            A::Copy => MtCmd::Copy,
            A::Paste => MtCmd::Paste,
            A::Delete => MtCmd::Delete,
            A::SelectAll => MtCmd::SelectAll,
            A::DeselectAll => MtCmd::DeselectAll,
            A::ClearTimeSelection => MtCmd::ClearTimeSelection,
            A::MarkerAdd => MtCmd::AddCueMarker,
            _ => return false,
        };
        self.run_cmd(cmd, doc);
        true
    }

    /// What the menus grey out, from the session and the selection now.
    pub(crate) fn menu_state(&self, doc: Option<&Document>) -> MenuState {
        let Some(mt) = &self.mt else { return MenuState::default() };
        let ph = mt.session.edit.playhead;
        let track = self.selected.and_then(|t| mt.session.track(t)).filter(|t| t.kind == TrackKind::Audio);
        let sel: Vec<ClipId> = self.sel_clips.iter().copied().filter(|c| mt.clip(*c).is_some()).collect();
        MenuState {
            clipboard: !self.clipboard.is_empty(),
            time_selection: mt.selection_seconds().is_some(),
            selected_clips: sel.len(),
            selected_grouped: sel.iter().any(|c| mt.clip(*c).is_some_and(|c| c.group.is_some())),
            any_groups: mt.session.all_clips().any(|c| c.group.is_some()),
            groups_suspended: self.suspend_groups,
            track: track.is_some(),
            track_clips: track.is_some_and(|t| !t.clips().is_empty()),
            any_clips: mt.clip_count() > 0,
            under_playhead: mt.session.all_clips().any(|c| c.start < ph && c.end() > ph),
            doc_name: doc.map(|d| d.path.file_stem().map_or_else(|| "Untitled".to_string(), |s| s.to_string_lossy().into_owned())),
        }
    }

    /// The facts a clip menu needs about `clip`.
    #[cfg(test)]
    pub(crate) fn clip_facts(&self, clip: ClipId) -> ClipFacts {
        let Some(mt) = &self.mt else { return ClipFacts::default() };
        let Some(c) = mt.clip(clip) else { return ClipFacts::default() };
        facts(c, mt.session.edit.playhead, mt.session.edit.selection)
    }

    /// Keep an undo step: the session as it is before an edit. Steps from another session go.
    pub(crate) fn checkpoint(&mut self) {
        let Some(mt) = &self.mt else { return };
        push_undo(&mut self.undo, &mut self.redo, &mut self.undo_gen, self.session_gen, &mt.session);
    }

    /// Drop the last undo step when the edit it was kept for changed nothing.
    pub(crate) fn drop_checkpoint_if_unchanged(&mut self) {
        if let (Some(mt), Some(last)) = (&self.mt, self.undo.last())
            && mt.session == *last
        {
            self.undo.pop();
        }
    }

    fn swap_session(&mut self, from_undo: bool) -> bool {
        if self.undo_gen != self.session_gen {
            self.undo.clear();
            self.redo.clear();
            self.undo_gen = self.session_gen;
            return false;
        }
        let Some(mt) = self.mt.as_mut() else { return false };
        let (take, keep) = if from_undo { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let Some(state) = take.pop() else { return false };
        let now: Session = std::mem::replace(&mut mt.session, state);
        keep.push(now);
        self.sel_clips.retain(|c| mt.clip(*c).is_some());
        if self.sel_clip.is_some_and(|(_, c)| mt.clip(c).is_none()) {
            self.sel_clip = None;
        }
        self.clip_drag = None;
        self.clip_trim = None;
        true
    }

    /// Edit > Undo in the Multitrack Editor. Returns whether there was a step to undo.
    pub fn undo(&mut self) -> bool {
        self.swap_session(true)
    }

    /// Edit > Redo in the Multitrack Editor.
    pub fn redo(&mut self) -> bool {
        self.swap_session(false)
    }

    /// The time selection in samples, when it is a range.
    fn selection_samples(&self) -> Option<(i64, i64)> {
        let r = self.mt.as_ref()?.session.edit.selection;
        (r.end > r.start).then_some((r.start, r.end))
    }

    /// Select these clips (the first gets the focus).
    fn select_clips(&mut self, clips: Vec<ClipId>) {
        let Some(mt) = &self.mt else { return };
        self.sel_clip = clips.first().and_then(|c| Some((mt.clip_track(*c)?, *c)));
        self.sel_clips = clips;
    }

    /// The audio track a paste or an insert goes on: the selected one, or the first.
    fn target_track(&self) -> Option<wavcraft_core::multitrack::soundcraft_model::TrackId> {
        let mt = self.mt.as_ref()?;
        self.selected
            .filter(|t| mt.session.track(*t).is_some_and(|t| t.kind == TrackKind::Audio))
            .or_else(|| mt.clip_tracks(TrackKind::Audio).first().copied())
    }

    /// Carry out a menu command; a refusal shows on the Multitrack bar.
    pub(crate) fn run_cmd(&mut self, cmd: MtCmd, doc: Option<&Document>) {
        let edits = cmd.edits();
        if edits {
            self.checkpoint();
        }
        let result = self.run_cmd_inner(cmd, doc);
        if edits {
            self.drop_checkpoint_if_unchanged();
        }
        match result {
            Ok(()) => self.message = None,
            Err(e) => self.message = Some(e),
        }
    }

    fn run_cmd_inner(&mut self, cmd: MtCmd, doc: Option<&Document>) -> Result<(), String> {
        let sel_range = self.selection_samples();
        let sel: Vec<ClipId> = self.sel_clips.clone();
        let focus = self.sel_clip.map(|(_, c)| c).or_else(|| sel.first().copied());
        let track = self.selected;
        let view = (self.scroll_x / self.px_per_sec.max(1.0), (self.scroll_x + self.last_lane_width) / self.px_per_sec.max(1.0));
        let Some(mt) = self.mt.as_mut() else { return Err("no session is open".into()) };
        let ph = mt.session.edit.playhead;
        let rate = mt.session.sample_rate;
        let e = |e: wavcraft_core::multitrack::MtError| e.to_string();
        match cmd {
            MtCmd::EditSource => {
                if let Some(c) = focus
                    && let Some(t) = mt.clip_track(c)
                    && let Some(i) = mt.session.track(t).and_then(|tr| tr.clips().iter().position(|x| x.id == c))
                {
                    self.edit_request = Some((t, i + 1));
                }
            }
            MtCmd::Copy => self.clipboard = mt.copy_clips(&sel),
            MtCmd::Cut => {
                self.clipboard = mt.copy_clips(&sel);
                for c in &sel {
                    mt.delete_clip(*c).map_err(e)?;
                }
                self.select_clips(Vec::new());
            }
            MtCmd::Delete => {
                for c in &sel {
                    mt.delete_clip(*c).map_err(e)?;
                }
                self.select_clips(Vec::new());
            }
            MtCmd::Paste => {
                let Some(to) = self.target_track() else { return Err("add an audio track to paste onto".into()) };
                let Some(mt) = self.mt.as_mut() else { return Ok(()) };
                let made = mt.paste_clips(&self.clipboard, to, ph).map_err(e)?;
                self.select_clips(made);
            }
            MtCmd::RippleClips => {
                mt.ripple_delete_clips(&sel);
                self.select_clips(Vec::new());
            }
            MtCmd::RippleTime(scope) => {
                let Some((a, b)) = sel_range else { return Err("make a time selection first".into()) };
                let (tracks, only): (Vec<_>, Option<&[ClipId]>) = match scope {
                    RippleScope::SelectedClips => (sel.iter().filter_map(|c| mt.clip_track(*c)).collect(), Some(sel.as_slice())),
                    RippleScope::AllTracks => (mt.session.tracks.iter().map(|t| t.id).collect(), None),
                    RippleScope::SelectedTrack => (track.into_iter().collect(), None),
                };
                mt.ripple_delete_time(&tracks, a, b, only).map_err(e)?;
                mt.session.edit.selection = soundcraft_range(a, a);
                self.select_clips(Vec::new());
            }
            MtCmd::TrimToSelection | MtCmd::TrimInToPlayhead | MtCmd::TrimOutToPlayhead => {
                let Some(c) = focus else { return Ok(()) };
                let Some(clip) = mt.session.find_clip_mut(c) else { return Ok(()) };
                match cmd {
                    MtCmd::TrimToSelection => {
                        if let Some((a, b)) = sel_range {
                            if a > clip.start && a < clip.end() {
                                clip.trim_start_to(a);
                            }
                            if b > clip.start && b < clip.end() {
                                clip.trim_end_to(b);
                            }
                        }
                    }
                    MtCmd::TrimInToPlayhead => clip.trim_start_to(ph),
                    _ => clip.trim_end_to(ph),
                }
            }
            MtCmd::Split => {
                if let Some(c) = focus
                    && let Some(t) = mt.clip_track(c)
                {
                    mt.split_clip(t, c, ph).map_err(e)?;
                }
            }
            MtCmd::SplitAll => {
                mt.split_all_at(ph);
            }
            MtCmd::ClipProperties => {
                if let Some(c) = focus
                    && let (Some(t), Some(cl)) = (mt.clip_track(c), mt.clip(c).cloned())
                {
                    let m = mt.clip_tempo(c);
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
            MtCmd::ClipColor(color) => {
                let all: Vec<ClipId> = sel.iter().flat_map(|c| mt.group_members(*c)).collect();
                for c in all {
                    if let Some(clip) = mt.session.find_clip_mut(c) {
                        clip.color = color;
                    }
                }
            }
            MtCmd::LockInTime | MtCmd::Mute => {
                let on = focus.and_then(|c| mt.clip(c)).is_some_and(|c| if cmd == MtCmd::Mute { c.muted } else { c.time_locked });
                for c in &sel {
                    if let Some(clip) = mt.session.find_clip_mut(*c) {
                        if cmd == MtCmd::Mute {
                            clip.muted = !on;
                        } else {
                            clip.time_locked = !on;
                        }
                    }
                }
            }
            MtCmd::SelectAll => {
                let all = mt.session.all_clips().filter(|c| mt.clip_visible(c.id)).map(|c| c.id).collect();
                self.select_clips(all);
            }
            MtCmd::DeselectAll => self.select_clips(Vec::new()),
            MtCmd::AllClipsInTrack | MtCmd::NextClipInTrack | MtCmd::ClipsToEndOfTrack => {
                let Some(t) = track.and_then(|t| mt.session.track(t)) else { return Ok(()) };
                let clips = t.clips();
                let picked: Vec<ClipId> = match cmd {
                    MtCmd::AllClipsInTrack => clips.iter().map(|c| c.id).collect(),
                    MtCmd::NextClipInTrack => {
                        let after = focus.and_then(|f| clips.iter().find(|c| c.id == f)).map_or(ph - 1, |c| c.start);
                        clips.iter().find(|c| c.start > after).or(clips.first()).map(|c| c.id).into_iter().collect()
                    }
                    _ => clips.iter().filter(|c| c.end() > ph).map(|c| c.id).collect(),
                };
                self.select_clips(picked);
            }
            MtCmd::ClipsToStartOfSession => {
                let picked = mt.session.all_clips().filter(|c| c.start < ph).map(|c| c.id).collect();
                self.select_clips(picked);
            }
            MtCmd::ClipsToEndOfSession => {
                let picked = mt.session.all_clips().filter(|c| c.end() > ph).map(|c| c.id).collect();
                self.select_clips(picked);
            }
            MtCmd::ClipsOfType(t) => {
                let picked = mt.clips_of_type(t).into_iter().map(|(_, c)| c).collect();
                self.select_clips(picked);
            }
            MtCmd::SelectViewTime => mt.set_selection(f64::from(view.0), f64::from(view.1)).map_err(e)?,
            MtCmd::SelectAllTime => mt.set_selection(0.0, mt.end_seconds()).map_err(e)?,
            MtCmd::SelectAroundClips => {
                let spans: Vec<(i64, i64)> = sel.iter().filter_map(|c| mt.clip(*c)).map(|c| (c.start, c.end())).collect();
                if let (Some(a), Some(b)) = (spans.iter().map(|s| s.0).min(), spans.iter().map(|s| s.1).max()) {
                    mt.session.edit.selection = soundcraft_range(a, b);
                }
            }
            MtCmd::ClearTimeSelection => mt.session.edit.selection = soundcraft_range(ph, ph),
            MtCmd::GroupClips => {
                mt.group_clips(&sel).map_err(e)?;
            }
            MtCmd::SuspendGroups => self.suspend_groups = !self.suspend_groups,
            MtCmd::RemoveFromGroup => {
                if let Some(c) = focus {
                    mt.remove_from_group(c);
                }
            }
            MtCmd::Ungroup => mt.ungroup_clips(&sel),
            MtCmd::AddTrack(format) => {
                mt.add_track_format(None, format).map_err(e)?;
            }
            MtCmd::AddBus(format) => {
                mt.add_bus_track(None, format).map_err(e)?;
            }
            MtCmd::AddVideoTrack => {
                mt.add_video_track(None).map_err(e)?;
            }
            MtCmd::AddTracks => self.add_tracks = Some(AddTracksForm { count: 1, format: ChannelFormat::Stereo, bus: false }),
            MtCmd::DeleteEmptyTracks => {
                mt.delete_empty_tracks();
            }
            MtCmd::DeleteSelectedTrack => {
                if let Some(t) = track {
                    mt.remove_track(t).map_err(e)?;
                    self.selected = None;
                    self.sel_clips.retain(|c| mt.clip(*c).is_some());
                }
            }
            MtCmd::DuplicateSelectedTrack => {
                if let Some(t) = track {
                    let new = mt.duplicate_track(t).map_err(e)?;
                    if let Some(h) = self.track_heights.get(&t).copied() {
                        self.track_heights.insert(new, h);
                    }
                }
            }
            MtCmd::InsertFiles => {
                let Some(to) = self.target_track() else { return Err("add an audio track first".into()) };
                let at = self.mt.as_ref().map_or(0.0, |m| m.playhead_seconds());
                if let Some(paths) = rfd::FileDialog::new()
                    .add_filter("Audio", &["wav", "wave", "bwf", "aif", "aiff", "flac", "mp3", "ogg", "m4a", "caf"])
                    .pick_files()
                {
                    self.checkpoint();
                    let r = self.insert_files_on_tracks_at(&paths, Some((to, at)));
                    self.drop_checkpoint_if_unchanged();
                    r?;
                }
            }
            MtCmd::InsertDocument => {
                let Some(d) = doc else { return Ok(()) };
                let Some(to) = self.target_track() else { return Err("add an audio track first".into()) };
                let Some(mt) = self.mt.as_mut() else { return Ok(()) };
                let at = mt.playhead_seconds();
                mt.add_clip_document(to, d, at).map_err(e)?;
            }
            MtCmd::AddCueMarker => {
                mt.add_marker_at_playhead().map_err(e)?;
            }
            MtCmd::Mixdown(scope) | MtCmd::ExportMixdown(scope) => {
                let export = matches!(cmd, MtCmd::ExportMixdown(_));
                let (selected_only, range) = match scope {
                    MixScope::TimeSelection => (false, sel_range),
                    MixScope::SelectedClips => (true, None),
                    _ => (false, None),
                };
                self.request = Some(MtRequest::Mixdown { selected_only, range, export });
            }
            MtCmd::Bounce(scope) => {
                let (only_clips, range) = match scope {
                    MixScope::SelectedTrack => (track.and_then(|t| mt.session.track(t)).map(|t| t.clips().iter().map(|c| c.id).collect()), None),
                    MixScope::TimeSelection => (None, sel_range),
                    MixScope::SelectedClipsInTimeSelection => (Some(sel.clone()), sel_range),
                    MixScope::SelectedClips | MixScope::EntireSession => (Some(sel.clone()), None),
                };
                let opts = MixdownOptions { only_clips, normalize_db: None, range };
                let (planes, at) = render_to_buffer(&mt.session, &opts, MAX_IMPORT_SAMPLES).map_err(e)?;
                let format = match planes.len() {
                    1 => ChannelFormat::Mono,
                    6 => ChannelFormat::Surround51,
                    _ => ChannelFormat::Stereo,
                };
                let name = match scope {
                    MixScope::SelectedTrack => track.and_then(|t| mt.session.track(t)).map_or("Bounce".to_string(), |t| format!("{} Bounce", t.name)),
                    _ => "Bounce".to_string(),
                };
                let new_track = mt.add_track_format(None, format).map_err(e)?;
                let audio = ModelBuffer { sample_rate: rate.hz(), channels: planes };
                let clip = mt.add_clip_buffer(new_track, &name, &format!("{name}.wav"), audio, rate.seconds(at)).map_err(e)?;
                self.selected = Some(new_track);
                self.select_clips(vec![clip]);
            }
            MtCmd::SessionProperties => {
                let (beats, beat_unit) = mt.time_signature();
                self.session_props = Some(SessionPropsForm { name: mt.name().to_string(), tempo: mt.tempo_bpm(), beats, beat_unit });
            }
        }
        Ok(())
    }

    /// The Session Properties and Add Tracks dialogs, while open.
    pub(crate) fn menu_dialogs(&mut self, ctx: &egui::Context) {
        if let Some(mut f) = self.session_props.take() {
            let (rate, bits) = self.mt.as_ref().map_or((0, 0), |m| (m.rate(), wavcraft_core::multitrack::bits_of(m.session.bit_depth)));
            let (mut keep, mut ok, mut cancel) = (true, false, false);
            egui::Window::new("Session Properties").collapsible(false).resizable(false).open(&mut keep).show(ctx, |ui| {
                egui::Grid::new("session-props").num_columns(2).show(ui, |ui| {
                    ui.label("Name:");
                    ui.text_edit_singleline(&mut f.name);
                    ui.end_row();
                    ui.label("Sample Rate:");
                    ui.label(format!("{rate} Hz"));
                    ui.end_row();
                    ui.label("Bit Depth:");
                    ui.label(if bits == 32 { "32 (float)".to_string() } else { bits.to_string() });
                    ui.end_row();
                    ui.label("Tempo:");
                    ui.add(egui::DragValue::new(&mut f.tempo).range(5.0..=1000.0).speed(0.5).suffix(" beats/minute"));
                    ui.end_row();
                    ui.label("Time Signature:");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut f.beats).range(1..=32));
                        ui.label("/");
                        egui::ComboBox::from_id_salt("beat-unit").selected_text(f.beat_unit.to_string()).show_ui(ui, |ui| {
                            for u in [2, 4, 8, 16] {
                                ui.selectable_value(&mut f.beat_unit, u, u.to_string());
                            }
                        });
                    });
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    ok = ui.button("OK").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
            if ok {
                self.checkpoint();
                let r = self.mt.as_mut().map(|m| {
                    m.set_name(&f.name).map(|_| ())?;
                    m.set_tempo_bpm(f.tempo).map(|_| ())?;
                    m.set_time_signature(f.beats, f.beat_unit).map(|_| ())
                });
                self.drop_checkpoint_if_unchanged();
                match r {
                    Some(Err(e)) => {
                        self.message = Some(e.to_string());
                        self.session_props = Some(f);
                    }
                    _ => self.message = None,
                }
            } else if keep && !cancel && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.session_props = Some(f);
            }
        }
        if let Some(mut f) = self.add_tracks.take() {
            let (mut keep, mut ok, mut cancel) = (true, false, false);
            egui::Window::new("Add Tracks").collapsible(false).resizable(false).open(&mut keep).show(ctx, |ui| {
                egui::Grid::new("add-tracks").num_columns(2).show(ui, |ui| {
                    ui.label("Add:");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut f.count).range(1..=64));
                        ui.radio_value(&mut f.bus, false, "Audio Tracks");
                        ui.radio_value(&mut f.bus, true, "Bus Tracks");
                    });
                    ui.end_row();
                    ui.label("Channels:");
                    egui::ComboBox::from_id_salt("add-tracks-format").selected_text(f.format.label()).show_ui(ui, |ui| {
                        for fmt in [ChannelFormat::Mono, ChannelFormat::Stereo, ChannelFormat::Surround51] {
                            ui.selectable_value(&mut f.format, fmt, fmt.label());
                        }
                    });
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    ok = ui.button("OK").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
            if ok {
                self.checkpoint();
                let mut failure = None;
                if let Some(m) = self.mt.as_mut() {
                    for _ in 0..f.count {
                        let r = if f.bus { m.add_bus_track(None, f.format).map(|_| ()) } else { m.add_track_format(None, f.format).map(|_| ()) };
                        if let Err(e) = r {
                            failure = Some(e.to_string());
                            break;
                        }
                    }
                }
                self.drop_checkpoint_if_unchanged();
                self.message = failure;
            } else if keep && !cancel && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.add_tracks = Some(f);
            }
        }
    }
}

/// The facts a clip menu needs about a clip, with the playhead and the time selection.
pub(crate) fn facts(c: &Clip, playhead: i64, sel: Range) -> ClipFacts {
    ClipFacts {
        audio: c.is_audio(),
        muted: c.muted,
        locked: c.time_locked,
        grouped: c.group.is_some(),
        playhead_inside: c.start < playhead && c.end() > playhead,
        selection_overlaps: sel.end > sel.start && c.start < sel.end && c.end() > sel.start,
    }
}

/// Keep `session` as an undo step (`undo_gen` names the session the steps belong to: the steps of
/// another session are dropped first). A new step clears redo.
pub(crate) fn push_undo(undo: &mut Vec<Session>, redo: &mut Vec<Session>, undo_gen: &mut u64, session_gen: u64, session: &Session) {
    if *undo_gen != session_gen {
        undo.clear();
        redo.clear();
        *undo_gen = session_gen;
    }
    undo.push(session.clone());
    if undo.len() > UNDO_DEPTH {
        undo.remove(0);
    }
    redo.clear();
}

fn soundcraft_range(a: i64, b: i64) -> Range {
    Range::new(a.min(b), a.max(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wavcraft_core::multitrack::Multitrack;
    use wavcraft_core::multitrack::soundcraft_model::BitDepthSetting;

    fn view_with_clips() -> (MtView, [ClipId; 2]) {
        let mut v = MtView::default();
        let mut m = Multitrack::new("Menu", 48_000, BitDepthSetting::Float32).unwrap_or_else(|e| panic!("{e}"));
        let a = m.add_track(None, 2).unwrap_or_else(|e| panic!("{e}"));
        let tone = || ModelBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 48_000]; 2] };
        let x = m.add_clip_buffer(a, "X", "x.wav", tone(), 0.0).unwrap_or_else(|e| panic!("{e}"));
        let y = m.add_clip_buffer(a, "Y", "y.wav", tone(), 2.0).unwrap_or_else(|e| panic!("{e}"));
        v.mt = Some(m);
        v.selected = Some(a);
        (v, [x, y])
    }

    #[test]
    fn cut_paste_and_undo_redo_walk_the_session_back_and_forth() {
        let (mut v, [x, _]) = view_with_clips();
        v.sel_clips = vec![x];
        v.run_cmd(MtCmd::Cut, None);
        assert_eq!(v.mt.as_ref().map(Multitrack::clip_count), Some(1));
        assert!(v.undo(), "the cut can be undone");
        assert_eq!(v.mt.as_ref().map(Multitrack::clip_count), Some(2));
        assert!(v.redo());
        assert_eq!(v.mt.as_ref().map(Multitrack::clip_count), Some(1));
        v.run_cmd(MtCmd::Paste, None);
        assert_eq!(v.mt.as_ref().map(Multitrack::clip_count), Some(2));
        assert_eq!(v.sel_clips.len(), 1, "the pasted clip is selected");
        assert!(!v.sel_clips.contains(&x), "a paste makes a new clip");
    }

    #[test]
    fn a_command_that_changes_nothing_keeps_no_undo_step() {
        let (mut v, _) = view_with_clips();
        v.run_cmd(MtCmd::SplitAll, None);
        assert!(!v.undo(), "nothing was under the playhead");
        v.run_cmd(MtCmd::SelectAll, None);
        assert_eq!(v.sel_clips.len(), 2);
        assert!(!v.undo(), "selecting is not an edit");
    }

    #[test]
    fn bounce_puts_the_track_on_a_new_track_and_mixdown_asks_the_app() {
        let (mut v, _) = view_with_clips();
        v.run_cmd(MtCmd::Bounce(MixScope::SelectedTrack), None);
        assert_eq!(v.message, None);
        let m = v.mt.as_ref().unwrap_or_else(|| panic!("a session"));
        assert_eq!(m.clip_count(), 3, "the bounce is one more clip");
        assert_eq!(v.sel_clips.len(), 1);
        v.run_cmd(MtCmd::ExportMixdown(MixScope::EntireSession), None);
        assert_eq!(v.request, Some(MtRequest::Mixdown { selected_only: false, range: None, export: true }));
    }

    #[test]
    fn the_menus_grey_out_what_does_not_apply() {
        let (mut v, [x, _]) = view_with_clips();
        let st = v.menu_state(None);
        assert!(!st.clipboard && !st.time_selection && st.track_clips && st.any_clips && !st.under_playhead);
        v.sel_clips = vec![x];
        v.run_cmd(MtCmd::Copy, None);
        assert!(v.menu_state(None).clipboard);
        let f = v.clip_facts(x);
        assert!(f.audio && !f.playhead_inside && !f.selection_overlaps);
    }
}
