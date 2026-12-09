//! Clip edits of the Multitrack Editor, after Audition's Move tool and its right-click menus:
//! moving a clip in time and to another track, Ripple Delete, Paste, Duplicate Selected Track,
//! Delete Empty Tracks, Split All Clips under Playhead, and clip groups.
//!
//! Times are timeline samples. A clip keeps its id when it moves; the clips a paste or a
//! duplicate makes get new ids. A clip that is Locked in Time keeps its start (it can still change
//! track, as in Audition).

use std::path::Path;
use std::sync::Arc;

use super::{MAX_IMPORT_SAMPLES, ModelBuffer, MtError, Multitrack, err, fit_channels, read_audio_file, resample_model_buffer};
use crate::mixdown::{MixdownOptions, render_to_buffer};
use crate::rack::{RackConfig, RackProcessor};
use soundcraft_dsp::meter::LoudnessMeter;
use soundcraft_model::{Clip, ClipContent, ClipId, Fade, MarkerKind, Session, Source, SourceAudio, SourceId, TrackId, TrackKind};

/// Clips copied to the Multitrack clipboard: each with how many clip-holding tracks below the
/// top copied one it sat, and its start made relative to the earliest copied clip.
pub type ClipboardClips = Vec<(usize, Clip)>;

fn z_key(id: ClipId) -> String {
    format!("clip_z.{}", id.0)
}

fn loop_len_key(id: ClipId) -> String {
    format!("clip_loop_len.{}", id.0)
}

/// Z-order of `clip` within its track (higher renders and plays in front).
pub fn clip_z_in(session: &Session, clip: ClipId) -> i64 {
    session.edit.values.get(&z_key(clip)).copied().map_or(clip.0 as i64, |v| v.round() as i64)
}

/// Loop cycle length in samples for a looped clip (`None` when the clip is not looped).
pub fn clip_loop_len_in(session: &Session, clip: &Clip) -> Option<i64> {
    clip.loop_id?;
    let v = session.edit.values.get(&loop_len_key(clip.id)).copied().map(|x| x.round() as i64).unwrap_or(clip.length);
    (v > 0).then_some(v)
}

/// Returns `true` when [`prepare_render_session`] needs to rewrite any clip in `session`
/// (an unmuted audio clip needs loop expansion or two unmuted audio clips overlap on a track).
/// Callers such as [`crate::mtplay::render`] can borrow the session directly when this is `false`.
pub fn needs_render_prep(session: &Session) -> bool {
    for track in &session.tracks {
        if track.kind != TrackKind::Audio {
            continue;
        }
        let Some(pl) = track.playlist() else { continue };
        let mut prev_start = i64::MIN;
        let mut max_end = i64::MIN;
        let mut seen = false;
        for clip in &pl.clips {
            if clip.muted || !clip.is_audio() {
                continue;
            }
            if clip.loop_id.is_some() {
                let cycle = session.edit.values.get(&loop_len_key(clip.id)).copied().map(|x| x.round() as i64).unwrap_or(clip.length);
                if cycle > 0 && clip.length > cycle {
                    return true;
                }
            }
            let start = clip.start;
            let end = clip.end();
            if seen && (start < prev_start || start < max_end) {
                return true;
            }
            prev_start = start;
            max_end = max_end.max(end);
            seen = true;
        }
    }
    false
}

/// Expand looped audio clips whose length exceeds their loop cycle into contiguous cycle clips,
/// and apply Audition's "top clip wins" overlap rule on every audio track so only the frontmost
/// clip plays in any overlapped span. Runs on cloned render/playback snapshots only, leaving the
/// user's non-destructive session clips intact.
pub fn prepare_render_session(session: &mut Session) {
    expand_looped_clips(session);
    resolve_track_overlaps(session);
}

fn expand_looped_clips(session: &mut Session) {
    let mut next_id = session.all_clips().map(|c| c.id.0).max().unwrap_or(0).saturating_add(1);
    let values = session.edit.values.clone();
    let mut new_z: Vec<(ClipId, f64)> = Vec::new();
    for track in &mut session.tracks {
        if track.kind != TrackKind::Audio {
            continue;
        }
        let Some(pl) = track.playlist_mut() else { continue };
        let mut expanded = Vec::with_capacity(pl.clips.len());
        for clip in pl.clips.drain(..) {
            if clip.muted || !clip.is_audio() || clip.loop_id.is_none() {
                expanded.push(clip);
                continue;
            }
            let cycle = values.get(&loop_len_key(clip.id)).copied().map(|x| x.round() as i64).unwrap_or(clip.length);
            if cycle <= 0 || clip.length <= cycle {
                expanded.push(clip);
                continue;
            }
            let base_z = values.get(&z_key(clip.id)).copied().unwrap_or(clip.id.0 as f64);
            let total_end = clip.end();
            let mut pos = clip.start;
            let mut first = true;
            while pos < total_end {
                let seg_len = (total_end - pos).min(cycle);
                let mut seg = clip.clone();
                if !first {
                    seg.id = ClipId(next_id);
                    next_id = next_id.saturating_add(1);
                    new_z.push((seg.id, base_z));
                }
                seg.start = pos;
                seg.length = seg_len;
                seg.loop_id = None;
                if !first {
                    seg.fade_in = Fade::default();
                }
                if pos + seg_len < total_end {
                    seg.fade_out = Fade::default();
                }
                expanded.push(seg);
                pos = pos.saturating_add(seg_len);
                first = false;
            }
        }
        pl.clips = expanded;
        pl.sort();
    }
    for (id, z) in new_z {
        session.edit.values.insert(z_key(id), z);
    }
}

/// Non-destructive "top clip wins": higher-z non-muted audio clips on the same track occlude
/// lower-z clips wherever they overlap in time.
fn resolve_track_overlaps(session: &mut Session) {
    let mut next_id = session.all_clips().map(|c| c.id.0).max().unwrap_or(0).saturating_add(1);
    let z_map: Vec<(ClipId, i64)> = session.all_clips().map(|c| (c.id, clip_z_in(session, c.id))).collect();
    let z_of = |id: ClipId| z_map.iter().find(|(k, _)| *k == id).map_or(id.0 as i64, |(_, z)| *z);

    for track in &mut session.tracks {
        if track.kind != TrackKind::Audio {
            continue;
        }
        let Some(pl) = track.playlist_mut() else { continue };
        if pl.clips.len() < 2 {
            continue;
        }
        let mut active: Vec<Clip> = Vec::new();
        let mut passthrough: Vec<Clip> = Vec::new();
        for c in pl.clips.drain(..) {
            if c.muted || !c.is_audio() {
                passthrough.push(c);
            } else {
                active.push(c);
            }
        }
        // Frontmost clip first (highest z, then later start, then higher id).
        active.sort_by_key(|a| std::cmp::Reverse((z_of(a.id), a.start, a.id.0)));
        let mut covered: Vec<(i64, i64)> = Vec::new();
        let mut out: Vec<Clip> = Vec::with_capacity(active.len() + passthrough.len());
        for clip in active {
            let mut spans = vec![(clip.start, clip.end())];
            for &(c0, c1) in &covered {
                let mut next_spans = Vec::with_capacity(spans.len());
                for (s0, s1) in spans {
                    if c1 <= s0 || c0 >= s1 {
                        next_spans.push((s0, s1));
                    } else {
                        if s0 < c0 {
                            next_spans.push((s0, c0));
                        }
                        if c1 < s1 {
                            next_spans.push((c1, s1));
                        }
                    }
                }
                spans = next_spans;
                if spans.is_empty() {
                    break;
                }
            }
            covered.push((clip.start, clip.end()));
            let stretch = if clip.stretch.is_finite() && clip.stretch > 0.0 { clip.stretch } else { 1.0 };
            for (idx, (s0, s1)) in spans.into_iter().enumerate() {
                let len = s1 - s0;
                if len <= 0 {
                    continue;
                }
                let mut piece = clip.clone();
                if idx > 0 {
                    piece.id = ClipId(next_id);
                    next_id = next_id.saturating_add(1);
                }
                let delta_start = s0 - clip.start;
                if delta_start > 0 {
                    if let ClipContent::Audio { offset, .. } = &mut piece.content {
                        *offset = offset.saturating_add((delta_start as f64 / stretch).round() as i64);
                    }
                    piece.fade_in = Fade::default();
                }
                if s1 < clip.end() {
                    piece.fade_out = Fade::default();
                }
                piece.start = s0;
                piece.length = len;
                out.push(piece);
            }
        }
        out.extend(passthrough);
        pl.clips = out;
        pl.sort();
    }
}

impl Multitrack {
    /// The track a clip is on.
    pub fn clip_track(&self, clip: ClipId) -> Option<TrackId> {
        self.session.find_clip(clip).map(|(t, _)| t)
    }

    /// A clip by id.
    pub fn clip(&self, clip: ClipId) -> Option<&Clip> {
        self.session.find_clip(clip).map(|(_, c)| c)
    }

    /// The tracks that hold clips of `kind` (audio or video), top to bottom.
    pub fn clip_tracks(&self, kind: TrackKind) -> Vec<TrackId> {
        self.session.tracks.iter().filter(|t| t.kind == kind && t.playlist().is_some()).map(|t| t.id).collect()
    }

    /// Whether `clip` may sit on `track`: an audio clip on an audio track, a video clip on a
    /// video track.
    pub fn can_hold(&self, clip: ClipId, track: TrackId) -> bool {
        let (Some(from), Some(to)) = (self.clip_track(clip).and_then(|t| self.session.track(t)), self.session.track(track)) else { return false };
        from.kind == to.kind && matches!(to.kind, TrackKind::Audio | TrackKind::Video) && to.playlist().is_some()
    }

    /// Move `clip` to start at `start` on `track` (the Move tool's drag). A clip Locked in Time
    /// keeps its start; a start before the session's is taken as 0.
    pub fn move_clip(&mut self, clip: ClipId, track: TrackId, start: i64) -> Result<(), MtError> {
        let Some(from) = self.clip_track(clip) else { return err("no such clip") };
        if !self.can_hold(clip, track) {
            return err("that track cannot hold this clip");
        }
        let Some(mut c) = self.take_clip(from, clip) else { return err("no such clip") };
        if !c.time_locked {
            c.start = start.max(0);
        }
        let Some(pl) = self.session.track_mut(track).and_then(|t| t.playlist_mut()) else { return err("that track cannot hold this clip") };
        pl.clips.push(c);
        pl.sort();
        self.bring_clips_to_front(&[clip]);
        Ok(())
    }

    /// Remove a clip from whichever playlist of `track` holds it, and return it.
    fn take_clip(&mut self, track: TrackId, clip: ClipId) -> Option<Clip> {
        let t = self.session.track_mut(track)?;
        for pl in &mut t.playlists {
            if let Some(i) = pl.clips.iter().position(|c| c.id == clip) {
                return Some(pl.clips.remove(i));
            }
        }
        None
    }

    /// Delete a clip and forget what is kept beside it (its type and tempo).
    pub fn delete_clip(&mut self, clip: ClipId) -> Result<(), MtError> {
        let Some(track) = self.clip_track(clip) else { return err("no such clip") };
        self.take_clip(track, clip);
        self.clip_types.remove(&clip);
        self.tempo_meta.remove(&clip);
        Ok(())
    }

    /// Ripple Delete > Selected Clips: delete the clips and pull every later clip on their tracks
    /// left by each deleted clip's length. Returns how many clips were deleted.
    pub fn ripple_delete_clips(&mut self, clips: &[ClipId]) -> usize {
        let mut gone: Vec<(TrackId, i64, i64)> =
            clips.iter().filter_map(|id| Some((self.clip_track(*id)?, self.clip(*id)?.end(), self.clip(*id)?.length))).collect();
        // Last first, so each shift leaves the earlier deletions' positions alone.
        gone.sort_by_key(|(_, end, _)| std::cmp::Reverse(*end));
        let mut n = 0;
        for id in clips {
            if self.delete_clip(*id).is_ok() {
                n += 1;
            }
        }
        for (track, end, len) in gone {
            self.shift_after(track, end, -len);
        }
        n
    }

    /// Move every clip on `track` that starts at or after `at` by `by` samples.
    fn shift_after(&mut self, track: TrackId, at: i64, by: i64) {
        if let Some(t) = self.session.track_mut(track) {
            for pl in &mut t.playlists {
                for c in pl.clips.iter_mut().filter(|c| c.start >= at) {
                    c.start = (c.start + by).max(0);
                }
                pl.sort();
            }
        }
    }

    /// Ripple Delete > Time Selection: cut `a..b` out of the clips on `tracks` (only the clips in
    /// `only`, when given) and pull everything after `b` on those tracks left to `a`. Clips that
    /// cross an edge are split there first. Returns how many clips (or parts) were deleted.
    pub fn ripple_delete_time(&mut self, tracks: &[TrackId], a: i64, b: i64, only: Option<&[ClipId]>) -> Result<usize, MtError> {
        if a < 0 || b <= a {
            return err("make a time selection first");
        }
        let mut n = 0;
        for &track in tracks {
            let Some(t) = self.session.track(track) else { continue };
            if !matches!(t.kind, TrackKind::Audio | TrackKind::Video) {
                continue;
            }
            let hit: Vec<(ClipId, i64, i64)> = t
                .clips()
                .iter()
                .filter(|c| c.start < b && c.end() > a && only.is_none_or(|o| o.contains(&c.id)))
                .map(|c| (c.id, c.start, c.end()))
                .collect();
            for (id, start, end) in hit {
                let mid = if start < a { self.split_clip(track, id, a)? } else { id };
                if end > b {
                    self.split_clip(track, mid, b)?;
                }
                self.delete_clip(mid)?;
                n += 1;
            }
            self.shift_after(track, b, a - b);
        }
        Ok(n)
    }

    /// Copy clips for the clipboard (see [`ClipboardClips`]), top track and earliest start first.
    pub fn copy_clips(&self, clips: &[ClipId]) -> ClipboardClips {
        let order: Vec<TrackId> = self.session.tracks.iter().filter(|t| t.playlist().is_some()).map(|t| t.id).collect();
        let mut picked: Vec<(usize, Clip)> = clips
            .iter()
            .filter_map(|id| {
                let (t, c) = self.session.find_clip(*id)?;
                Some((order.iter().position(|x| *x == t)?, c.clone()))
            })
            .collect();
        let (Some(top), Some(first)) = (picked.iter().map(|(i, _)| *i).min(), picked.iter().map(|(_, c)| c.start).min()) else { return Vec::new() };
        for (i, c) in &mut picked {
            *i -= top;
            c.start -= first;
        }
        picked.sort_by_key(|(i, c)| (*i, c.start));
        picked
    }

    /// Paste clipboard clips with the earliest at `at` and the top one on `track`; the others go on
    /// the tracks below it that can hold them (the last such track when they run out). The clips get
    /// new ids. Clips whose audio is not in this session are skipped. Returns the new clips.
    pub fn paste_clips(&mut self, clips: &[(usize, Clip)], track: TrackId, at: i64) -> Result<Vec<ClipId>, MtError> {
        let Some(kind) = self.session.track(track).map(|t| t.kind) else { return err("no such track") };
        let targets: Vec<TrackId> = self.clip_tracks(kind);
        let Some(first) = targets.iter().position(|t| *t == track) else { return err("that track cannot hold clips") };
        let mut made = Vec::new();
        for (offset, c) in clips {
            let present = c.source().is_none_or(|s| self.session.sources.iter().any(|x| x.id == s));
            if !present || (kind == TrackKind::Video) != c.is_video() {
                continue;
            }
            let Some(&to) = targets.get(first + offset).or(targets.last()) else { continue };
            let mut copy = c.clone();
            copy.id = self.session.new_clip_id();
            copy.start = at.max(0) + c.start;
            copy.group = None;
            if let Some(pl) = self.session.track_mut(to).and_then(|t| t.playlist_mut()) {
                pl.clips.push(copy.clone());
                pl.sort();
                if let Some(ty) = self.clip_types.get(&c.id).copied() {
                    self.clip_types.insert(copy.id, ty);
                }
                made.push(copy.id);
            }
        }
        if made.is_empty() {
            return err("there is nothing on the clipboard to paste here");
        }
        Ok(made)
    }

    /// Track > Duplicate Selected Track: a copy of an audio track (its mixer and its clips, the
    /// clips with new ids) right below it, named "<name> Copy".
    pub fn duplicate_track(&mut self, id: TrackId) -> Result<TrackId, MtError> {
        let Some(t) = self.session.track(id).cloned() else { return err("no such track") };
        if t.kind != TrackKind::Audio {
            return err("only an audio track can be duplicated");
        }
        let name = self.session.unique_track_name(&format!("{} Copy", t.name));
        let new_id = self.session.add_track(TrackKind::Audio, t.format, Some(&name));
        let mut clips = Vec::new();
        for c in t.clips() {
            let mut copy = c.clone();
            copy.id = self.session.new_clip_id();
            copy.group = None;
            clips.push(copy);
        }
        let Some(i) = self.session.track_index(new_id) else { return err("no such track") };
        let mut new_track = self.session.tracks.remove(i);
        new_track.mixer = t.mixer.clone();
        new_track.mixer.record_arm = false;
        new_track.height = t.height;
        if let Some(pl) = new_track.playlist_mut() {
            pl.clips = clips;
            pl.sort();
        }
        let at = self.session.track_index(id).map_or(self.session.tracks.len(), |k| k + 1);
        self.session.tracks.insert(at.min(self.session.tracks.len()), new_track);
        Ok(new_id)
    }

    /// Track > Delete Empty Tracks: remove every audio track with no clips. Returns how many.
    pub fn delete_empty_tracks(&mut self) -> usize {
        let empty: Vec<TrackId> = self
            .session
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio && t.playlists.iter().all(|p| p.clips.is_empty()))
            .map(|t| t.id)
            .collect();
        empty.into_iter().filter(|id| self.remove_track(*id).is_ok()).count()
    }

    /// Split All Clips under Playhead: split every clip that `at` falls strictly inside.
    /// Returns how many were split.
    pub fn split_all_at(&mut self, at: i64) -> usize {
        let hit: Vec<(TrackId, ClipId)> =
            self.session.tracks.iter().flat_map(|t| t.clips().iter().filter(|c| c.start < at && c.end() > at).map(move |c| (t.id, c.id))).collect();
        hit.into_iter().filter(|(t, c)| self.split_clip(*t, *c, at).is_ok()).count()
    }

    /// The clips in `clip`'s group (just `clip` when it has none).
    pub fn group_members(&self, clip: ClipId) -> Vec<ClipId> {
        match self.clip(clip).and_then(|c| c.group) {
            Some(g) => self.session.all_clips().filter(|c| c.group == Some(g)).map(|c| c.id).collect(),
            None => vec![clip],
        }
    }

    fn set_group(&mut self, clips: &[ClipId], group: Option<u64>) {
        for id in clips {
            if let Some(c) = self.session.find_clip_mut(*id) {
                c.group = group;
            }
        }
    }

    /// Groups > Group Clips: two or more clips become one group. Returns the group's id.
    pub fn group_clips(&mut self, clips: &[ClipId]) -> Result<u64, MtError> {
        let found: Vec<ClipId> = clips.iter().copied().filter(|c| self.clip(*c).is_some()).collect();
        if found.len() < 2 {
            return err("select two or more clips to group them");
        }
        let g = self.session.alloc();
        self.set_group(&found, Some(g));
        Ok(g)
    }

    /// Groups > Ungroup Selected Clips: the groups of these clips are dissolved.
    pub fn ungroup_clips(&mut self, clips: &[ClipId]) {
        let all: Vec<ClipId> = clips.iter().flat_map(|c| self.group_members(*c)).collect();
        self.set_group(&all, None);
    }

    /// Groups > Remove Focus Clip from Group; a group left with one clip is dissolved.
    pub fn remove_from_group(&mut self, clip: ClipId) {
        let members = self.group_members(clip);
        self.set_group(&[clip], None);
        let rest: Vec<ClipId> = members.into_iter().filter(|c| *c != clip).collect();
        if rest.len() == 1 {
            self.set_group(&rest, None);
        }
    }

    /// Z-order of `clip` on its track (higher sits in front).
    pub fn clip_z(&self, clip: ClipId) -> i64 {
        clip_z_in(&self.session, clip)
    }

    /// Clip > Bring Clip to Front: place `clips` in front of every other clip on their tracks.
    pub fn bring_clips_to_front(&mut self, clips: &[ClipId]) -> usize {
        let mut changed = 0;
        for &cid in clips {
            let Some(tid) = self.clip_track(cid) else { continue };
            let max_z = self.session.track(tid).map(|t| t.clips().iter().map(|c| self.clip_z(c.id)).max().unwrap_or(0)).unwrap_or(0);
            let cur = self.clip_z(cid);
            if cur <= max_z {
                self.session.edit.values.insert(z_key(cid), (max_z + 1) as f64);
                changed += 1;
            }
        }
        changed
    }

    /// Clip > Send Clip to Back: place `clips` behind every other clip on their tracks.
    pub fn send_clips_to_back(&mut self, clips: &[ClipId]) -> usize {
        let mut changed = 0;
        for &cid in clips {
            let Some(tid) = self.clip_track(cid) else { continue };
            let min_z = self.session.track(tid).map(|t| t.clips().iter().map(|c| self.clip_z(c.id)).min().unwrap_or(0)).unwrap_or(0);
            let cur = self.clip_z(cid);
            if cur >= min_z {
                self.session.edit.values.insert(z_key(cid), (min_z - 1) as f64);
                changed += 1;
            }
        }
        changed
    }

    /// Clip > Nudge Left / Nudge Right: shift `clips` (skipping time-locked clips) by `delta_samples`.
    pub fn nudge_clips(&mut self, clips: &[ClipId], delta_samples: i64) -> usize {
        if delta_samples == 0 {
            return 0;
        }
        let mut touched_tracks: Vec<TrackId> = Vec::new();
        let mut moved = 0;
        for &cid in clips {
            let Some(tid) = self.clip_track(cid) else { continue };
            if let Some(c) = self.session.find_clip_mut(cid)
                && !c.time_locked
            {
                let next = (c.start.saturating_add(delta_samples)).max(0);
                if next != c.start {
                    c.start = next;
                    moved += 1;
                    if !touched_tracks.contains(&tid) {
                        touched_tracks.push(tid);
                    }
                }
            }
        }
        for tid in touched_tracks {
            if let Some(pl) = self.session.track_mut(tid).and_then(|t| t.playlist_mut()) {
                pl.sort();
            }
        }
        moved
    }

    /// Clip > Convert To Unique Copy: clone `clip`'s underlying audio buffer into a new independent
    /// `SourceId` so future edits to this clip do not affect sibling clips sharing the original file.
    pub fn convert_clip_to_unique(&mut self, clip: ClipId) -> Result<SourceId, MtError> {
        let Some(c) = self.clip(clip).cloned() else { return err("no such clip") };
        let ClipContent::Audio { source, offset } = c.content else { return err("only audio clips can be converted to a unique copy") };
        let audio = self.source_buffer(source)?;
        let base_name = self.source_name(source);
        let new_name = format!("{base_name} (Unique)");
        let frames = audio.frames();
        let channels = u16::try_from(audio.num_channels()).unwrap_or(2);
        let rate = audio.sample_rate;
        let new_src = SourceId(self.session.alloc());
        self.session.sources.push(Source {
            id: new_src,
            name: new_name.clone(),
            path: new_name.clone(),
            channels,
            frames: frames as u64,
            sample_rate: rate,
            format: soundcraft_audio_io::FileFormat::Wav,
            time_reference: 0,
            unsaved: true,
        });
        self.session.pool.insert(new_src, Arc::new(SourceAudio::new(audio)));
        if let Some(cm) = self.session.find_clip_mut(clip) {
            cm.content = ClipContent::Audio { source: new_src, offset };
            if !cm.name.ends_with(" (Unique)") {
                cm.name = format!("{} (Unique)", cm.name);
            }
        }
        Ok(new_src)
    }

    /// Clip > Merge Clips: render selected audio clips per track into a single merged audio clip,
    /// replacing the originals. Requires at least two audio clips on at least one track.
    pub fn merge_clips(&mut self, clips: &[ClipId]) -> Result<Vec<ClipId>, MtError> {
        let mut by_track: Vec<(TrackId, Vec<ClipId>)> = Vec::new();
        for &cid in clips {
            let Some((tid, c)) = self.session.find_clip(cid) else { continue };
            if !c.is_audio() {
                continue;
            }
            if let Some((_, list)) = by_track.iter_mut().find(|(t, _)| *t == tid) {
                if !list.contains(&cid) {
                    list.push(cid);
                }
            } else {
                by_track.push((tid, vec![cid]));
            }
        }
        by_track.retain(|(_, list)| list.len() >= 2);
        if by_track.is_empty() {
            return err("select two or more audio clips on the same track to merge");
        }
        let rate = self.session.sample_rate;
        let mut merged_ids = Vec::new();
        for (tid, list) in by_track {
            let Some(track_fmt) = self.session.track(tid).map(|t| t.format) else { continue };
            let (Some(lo), Some(hi)) = (
                list.iter().filter_map(|id| self.clip(*id)).map(|c| c.start).min(),
                list.iter().filter_map(|id| self.clip(*id)).map(Clip::end).max(),
            ) else {
                continue;
            };
            let first_name = list
                .iter()
                .filter_map(|id| self.clip(*id))
                .min_by_key(|c| c.start)
                .map_or_else(|| "Merged".to_string(), |c| format!("{} (Merged)", c.name));
            // Isolate only these clips on a neutral copy of the track so track volume/pan are not baked in.
            let mut render_s = self.session.clone();
            for t in &mut render_s.tracks {
                if t.id == tid {
                    t.mixer.volume_db = 0.0;
                    t.mixer.mute = false;
                    t.mixer.solo = false;
                    t.mixer.inserts.iter_mut().for_each(|i| *i = None);
                    t.mixer.sends.iter_mut().for_each(|s| *s = None);
                    t.mixer.output = soundcraft_model::Route::Main;
                    if t.format == ChannelFormat::Stereo {
                        t.mixer.pan = vec![-1.0, 1.0];
                    }
                } else if t.kind == TrackKind::Master {
                    t.mixer.volume_db = 0.0;
                    t.mixer.mute = false;
                    t.mixer.inserts.iter_mut().for_each(|i| *i = None);
                } else {
                    t.mixer.mute = true;
                }
            }
            let opts = MixdownOptions { only_clips: Some(list.clone()), normalize_db: None, range: Some((lo, hi)) };
            let (planes, _) = render_to_buffer(&render_s, &opts, MAX_IMPORT_SAMPLES)?;
            let buf = fit_channels(ModelBuffer { sample_rate: rate.hz(), channels: planes }, track_fmt)?;
            for cid in &list {
                let _ = self.delete_clip(*cid);
            }
            let new_clip = self.add_clip_buffer(tid, &first_name, &format!("{first_name}.wav"), buf, rate.seconds(lo))?;
            self.bring_clips_to_front(&[new_clip]);
            merged_ids.push(new_clip);
        }
        Ok(merged_ids)
    }

    /// Clip > Silence Time Selection in Selected Clips: split overlapping selected clips at `[a, b)`
    /// and remove the inner slice without rippling surrounding clips.
    pub fn silence_selection_in_clips(&mut self, clips: &[ClipId], a: i64, b: i64) -> Result<usize, MtError> {
        if a < 0 || b <= a {
            return err("make a time selection first");
        }
        let targets: Vec<(TrackId, ClipId, i64, i64)> = clips
            .iter()
            .filter_map(|id| {
                let (t, c) = self.session.find_clip(*id)?;
                (c.start < b && c.end() > a).then_some((t, c.id, c.start, c.end()))
            })
            .collect();
        let mut count = 0;
        for (track, id, start, end) in targets {
            let mid = if start < a { self.split_clip(track, id, a)? } else { id };
            if end > b {
                self.split_clip(track, mid, b)?;
            }
            self.delete_clip(mid)?;
            count += 1;
        }
        Ok(count)
    }

    /// Integrated loudness (ITU-R BS.1770 LUFS) of a clip over its trimmed audio window, accounting
    /// for its current `gain_db`. Returns `None` for silent or non-audio clips.
    pub fn measure_clip_lufs(&self, clip: ClipId) -> Option<f64> {
        let c = self.clip(clip)?;
        let ClipContent::Audio { source, offset } = c.content else { return None };
        let audio = self.session.pool.get(source)?;
        let chs = audio.buffer.channels.len();
        if chs == 0 || c.length <= 0 {
            return None;
        }
        let start = usize::try_from(offset.max(0)).ok()?;
        let frames = audio.frames();
        if start >= frames {
            return None;
        }
        let len = usize::try_from(c.length).unwrap_or(0).min(frames - start);
        if len == 0 {
            return None;
        }
        let gain = 10f32.powf(c.gain_db / 20.0);
        let mut meter = LoudnessMeter::new(audio.buffer.sample_rate as f32, chs);
        const CHUNK: usize = 4096;
        let mut block: Vec<Vec<f32>> = vec![vec![0.0; CHUNK]; chs];
        let mut at = 0;
        while at < len {
            let n = (len - at).min(CHUNK);
            for (ci, dst) in block.iter_mut().enumerate() {
                let src = &audio.buffer.channels[ci][start + at..start + at + n];
                for (d, &s) in dst.iter_mut().zip(src) {
                    *d = s * gain;
                }
            }
            meter.process(&block, n);
            at += n;
        }
        let lufs = f64::from(meter.integrated_lufs());
        (lufs.is_finite() && lufs > -120.0).then_some(lufs)
    }

    /// Clip > Match Clip Loudness: adjust each selected audio clip's `gain_db` so its integrated
    /// loudness matches `target_lufs`. Returns how many clips were adjusted.
    pub fn match_clips_loudness(&mut self, clips: &[ClipId], target_lufs: f64) -> Result<usize, MtError> {
        if !target_lufs.is_finite() || !(-60.0..=-1.0).contains(&target_lufs) {
            return err("target loudness must be between -60 and -1 LUFS");
        }
        let mut adjusted = 0;
        for &cid in clips {
            let Some(lufs) = self.measure_clip_lufs(cid) else { continue };
            let delta = (target_lufs - lufs) as f32;
            if let Some(c) = self.session.find_clip_mut(cid) {
                c.gain_db = (c.gain_db + delta).clamp(-60.0, 24.0);
                adjusted += 1;
            }
        }
        if adjusted == 0 {
            return err("no audible selected clips to match");
        }
        Ok(adjusted)
    }

    /// Whether `clip` has Loop enabled.
    pub fn is_clip_looped(&self, clip: ClipId) -> bool {
        self.clip(clip).is_some_and(|c| c.loop_id.is_some())
    }

    /// Loop cycle length in samples for `clip` when looped.
    pub fn clip_loop_len(&self, clip: ClipId) -> Option<i64> {
        let c = self.clip(clip)?;
        clip_loop_len_in(&self.session, c)
    }

    /// Clip > Loop: toggle loop repeat on `clip`. When enabled, extending the clip's right edge
    /// repeats the cycle; when disabled, the clip clamps back to its cycle/source length.
    pub fn toggle_clip_loop(&mut self, clip: ClipId) -> Result<bool, MtError> {
        let Some(c) = self.clip(clip).cloned() else { return err("no such clip") };
        if !c.is_audio() {
            return err("only audio clips can loop");
        }
        if c.loop_id.is_some() {
            let cycle = clip_loop_len_in(&self.session, &c).unwrap_or(c.length);
            if let Some(cm) = self.session.find_clip_mut(clip) {
                cm.loop_id = None;
                cm.length = cm.length.min(cycle).max(1);
            }
            self.session.edit.values.remove(&loop_len_key(clip));
            Ok(false)
        } else {
            let cycle = c.length.max(1);
            self.session.edit.values.insert(loop_len_key(clip), cycle as f64);
            if let Some(cm) = self.session.find_clip_mut(clip) {
                cm.loop_id = Some(clip.0);
            }
            Ok(true)
        }
    }

    /// Stretch > Stretch Mode / Stretch Properties: set `clip`'s real-time vari-speed stretch
    /// ratio (1.0 = normal, 2.0 = twice as long / half speed, 0.5 = half as long / double speed),
    /// scaling `clip.length` proportionally.
    pub fn set_clip_stretch(&mut self, clip: ClipId, ratio: f64) -> Result<(), MtError> {
        if !ratio.is_finite() || !(0.25..=4.0).contains(&ratio) {
            return err("stretch ratio must be between 25% and 400%");
        }
        let Some(cm) = self.session.find_clip_mut(clip) else { return err("no such clip") };
        if !cm.is_audio() {
            return err("only audio clips can be stretched");
        }
        let old = if cm.stretch.is_finite() && cm.stretch > 0.0 { cm.stretch } else { 1.0 };
        let base_len = (cm.length as f64 / old).max(1.0);
        cm.stretch = ratio;
        cm.length = (base_len * ratio).round().max(1.0) as i64;
        Ok(())
    }

    /// Clip > Link Media: replace `clip`'s underlying audio source with `path`, resampling and
    /// fitting channels to the track cleanly.
    pub fn relink_clip_media(&mut self, clip: ClipId, path: &Path) -> Result<SourceId, MtError> {
        let Some((tid, c)) = self.session.find_clip(clip).map(|(t, c)| (t, c.clone())) else { return err("no such clip") };
        let ClipContent::Audio { source, .. } = c.content else { return err("only audio clips can link media") };
        let format = self.session.track(tid).map_or(ChannelFormat::Stereo, |t| t.format);
        let decoded = read_audio_file(path)?;
        let resampled = resample_model_buffer(decoded, self.rate())?;
        let fitted = fit_channels(resampled, format)?;
        let new_frames = fitted.frames() as i64;
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Clip").to_string();
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let _ = self.replace_source_audio(source, fitted)?;
        if let Some(src) = self.session.sources.iter_mut().find(|s| s.id == source) {
            src.name = name.clone();
            src.path = abs.to_string_lossy().into_owned();
        }
        if let Some(cm) = self.session.find_clip_mut(clip) {
            cm.name = name;
            if cm.length > new_frames && new_frames > 0 {
                cm.length = new_frames;
            }
        }
        Ok(source)
    }

    /// Insert > Silence: place a silent clip of `duration_secs` on `track` at `at_seconds`.
    pub fn add_silence_clip(&mut self, track: TrackId, at_seconds: f64, duration_secs: f64) -> Result<ClipId, MtError> {
        if !duration_secs.is_finite() || duration_secs <= 0.0 || duration_secs > 3600.0 {
            return err("silence duration must be between 0.01 and 3600 seconds");
        }
        let ch = self.session.track(track).map_or(2, |t| t.channels().max(1));
        let frames = (duration_secs * f64::from(self.rate())).round().max(1.0) as usize;
        if (frames as u64).saturating_mul(ch as u64) > MAX_IMPORT_SAMPLES {
            return err("requested silence exceeds clip memory limit");
        }
        let audio = ModelBuffer { sample_rate: self.rate(), channels: vec![vec![0.0; frames]; ch] };
        self.add_clip_buffer(track, "Silence", "Silence.wav", audio, at_seconds.max(0.0))
    }

    /// Marker > Add Subclip / CD Track / Cart Timer / Cue Marker: add a marker tagged with `kind`.
    pub fn add_typed_marker(&mut self, kind_tag: &str, prefix: &str, start: i64, end: i64) -> Result<usize, MtError> {
        let s0 = start.max(0);
        let s1 = end.max(s0);
        let mk = if s1 > s0 { MarkerKind::Selection } else { MarkerKind::Marker };
        let n = self.session.markers.iter().map(|m| m.number).max().unwrap_or(0) + 1;
        let name = format!("{prefix} {n}");
        let id = self.session.add_marker(&name, mk, s0, s1);
        if let Some(m) = self.session.markers.iter_mut().find(|m| m.id == id) {
            m.comments = format!("type={kind_tag}");
        }
        Ok(self.session.markers.iter().position(|m| m.id == id).map_or(0, |i| i + 1))
    }

    /// Apply a WavCraft [`RackConfig`] destructively to one audio clip. If other clips share the
    /// same source, this clip is automatically converted to a unique copy first so sibling clips
    /// stay untouched.
    pub fn apply_rack_to_clip(&mut self, clip: ClipId, config: &RackConfig) -> Result<SourceId, MtError> {
        if !config.is_active() {
            return err("the Effects Rack has nothing switched on");
        }
        let Some(c) = self.clip(clip).cloned() else { return err("no such clip") };
        let ClipContent::Audio { source: orig_src, .. } = c.content else { return err("only audio clips can take Clip Effects") };
        let shared = self.session.all_clips().filter(|x| x.source() == Some(orig_src)).count() > 1;
        let src_id = if shared { self.convert_clip_to_unique(clip)? } else { orig_src };
        let mut buf = self.source_buffer(src_id)?;
        let chs = buf.num_channels();
        let frames = buf.frames();
        if chs == 0 || frames == 0 {
            return Ok(src_id);
        }
        let mut proc = RackProcessor::new(config, chs, buf.sample_rate).map_err(MtError)?;
        const CHUNK: usize = 4096;
        let mut pos = 0;
        while pos < frames {
            let n = (frames - pos).min(CHUNK);
            let mut slices: Vec<&mut [f32]> = buf.channels.iter_mut().map(|ch| &mut ch[pos..pos + n]).collect();
            proc.process_block(&mut slices);
            pos += n;
        }
        self.replace_source_audio(src_id, buf)?;
        Ok(src_id)
    }

    /// Duplicate `clips` onto `track` at `at`, making each audio copy a unique source when `unique`
    /// is true (used by Alt+drag and right-drag Copy Here / Copy Unique Here).
    pub fn duplicate_clips_to(&mut self, clips: &[ClipId], track: TrackId, at: i64, unique: bool) -> Result<Vec<ClipId>, MtError> {
        let copied = self.copy_clips(clips);
        let made = self.paste_clips(&copied, track, at)?;
        if unique {
            for &cid in &made {
                let _ = self.convert_clip_to_unique(cid);
            }
        }
        self.bring_clips_to_front(&made);
        Ok(made)
    }
}

use soundcraft_model::ChannelFormat;

#[cfg(test)]
mod tests {
    use super::super::ModelBuffer;
    use super::*;
    use soundcraft_model::BitDepthSetting;

    const RATE: u32 = 48_000;

    fn tone(secs: f32, ch: usize) -> ModelBuffer {
        let n = (RATE as f32 * secs) as usize;
        ModelBuffer { sample_rate: RATE, channels: vec![(0..n).map(|i| (i as f32 * 0.05).sin() * 0.5).collect(); ch] }
    }

    /// Two stereo tracks and a mono one; a 1 s clip at 0 s and a 1 s clip at 2 s on the first.
    fn session() -> (Multitrack, [TrackId; 3], [ClipId; 2]) {
        let mut m = Multitrack::new("Ops", RATE, BitDepthSetting::Float32).unwrap_or_else(|e| panic!("{e}"));
        let a = m.add_track(None, 2).unwrap_or_else(|e| panic!("{e}"));
        let b = m.add_track(None, 2).unwrap_or_else(|e| panic!("{e}"));
        let c = m.add_track(None, 1).unwrap_or_else(|e| panic!("{e}"));
        let x = m.add_clip_buffer(a, "X", "x.wav", tone(1.0, 2), 0.0).unwrap_or_else(|e| panic!("{e}"));
        let y = m.add_clip_buffer(a, "Y", "y.wav", tone(1.0, 2), 2.0).unwrap_or_else(|e| panic!("{e}"));
        (m, [a, b, c], [x, y])
    }

    fn start(m: &Multitrack, c: ClipId) -> i64 {
        m.clip(c).map_or(-1, |c| c.start)
    }

    #[test]
    fn a_clip_moves_in_time_and_to_another_track_and_keeps_its_id() {
        let (mut m, [a, b, c], [x, _]) = session();
        m.move_clip(x, a, 24_000).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((m.clip_track(x), start(&m, x)), (Some(a), 24_000));
        m.move_clip(x, b, -5).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((m.clip_track(x), start(&m, x)), (Some(b), 0), "a start before 0 is taken as 0");
        m.move_clip(x, c, 48_000).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(m.clip_track(x), Some(c), "a stereo clip may sit on a mono track, as in Audition");
        let v = m.add_video_track(None).unwrap_or_else(|e| panic!("{e}"));
        assert!(m.move_clip(x, v, 0).is_err(), "audio does not go on a video track");
        if let Some(clip) = m.session.find_clip_mut(x) {
            clip.time_locked = true;
        }
        m.move_clip(x, a, 96_000).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((m.clip_track(x), start(&m, x)), (Some(a), 48_000), "locked in time: the track changes, the start does not");
    }

    #[test]
    fn ripple_delete_of_a_clip_pulls_the_later_clips_left() {
        let (mut m, _, [x, y]) = session();
        assert_eq!(m.ripple_delete_clips(&[x]), 1);
        assert!(m.clip(x).is_none());
        assert_eq!(start(&m, y), 48_000, "2 s less the 1 s clip");
    }

    #[test]
    fn ripple_delete_of_a_time_selection_splits_cuts_and_closes_the_gap() {
        let (mut m, [a, ..], [x, y]) = session();
        // 0.5 s to 2.5 s: the second half of X, the gap and the first half of Y.
        let n = m.ripple_delete_time(&[a], 24_000, 120_000, None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(n, 2);
        let clips: Vec<(i64, i64)> = m.session.track(a).map(|t| t.clips().iter().map(|c| (c.start, c.length)).collect()).unwrap_or_default();
        assert_eq!(clips, vec![(0, 24_000), (24_000, 24_000)], "half of X, then the rest of Y right after it");
        assert_eq!(start(&m, x), 0);
        assert!(m.clip(y).is_none() || m.clip(y).is_some_and(|c| c.length == 24_000));
        assert!(m.ripple_delete_time(&[a], 10, 10, None).is_err(), "no selection");
    }

    #[test]
    fn copy_and_paste_keep_the_layout_with_new_ids() {
        let (mut m, [a, b, _], [x, y]) = session();
        let clip = m.copy_clips(&[y, x]);
        assert_eq!(clip.iter().map(|(t, c)| (*t, c.start)).collect::<Vec<_>>(), vec![(0, 0), (0, 96_000)]);
        let made = m.paste_clips(&clip, b, 48_000).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(made.len(), 2);
        assert!(!made.contains(&x) && !made.contains(&y));
        let on_b: Vec<i64> = m.session.track(b).map(|t| t.clips().iter().map(|c| c.start).collect()).unwrap_or_default();
        assert_eq!(on_b, vec![48_000, 144_000]);
        assert!(m.paste_clips(&[], a, 0).is_err(), "an empty clipboard");
    }

    #[test]
    fn a_duplicated_track_sits_below_with_copies_and_empty_tracks_go() {
        let (mut m, [a, b, c], _) = session();
        m.set_volume_db(a, -6.0).unwrap_or_else(|e| panic!("{e}"));
        let d = m.duplicate_track(a).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(m.session.track_index(d), m.session.track_index(a).map(|i| i + 1));
        let t = m.session.track(d).unwrap_or_else(|| panic!("the copy"));
        assert_eq!((t.clips().len(), t.mixer.volume_db), (2, -6.0));
        assert!(t.name.ends_with("Copy"), "{}", t.name);
        assert_eq!(m.delete_empty_tracks(), 2);
        assert!(m.session.track(b).is_none() && m.session.track(c).is_none());
        assert!(m.session.track(a).is_some() && m.session.track(d).is_some());
    }

    #[test]
    fn split_all_cuts_every_clip_under_the_playhead() {
        let (mut m, [_, b, _], [x, _]) = session();
        let copied = m.copy_clips(&[x]);
        m.paste_clips(&copied, b, 0).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(m.split_all_at(24_000), 2);
        assert_eq!(m.split_all_at(0), 0, "an edge is not inside a clip");
        assert_eq!(m.clip_count(), 5);
    }

    #[test]
    fn groups_form_dissolve_and_lose_a_member() {
        let (mut m, [_, b, _], [x, y]) = session();
        assert!(m.group_clips(&[x]).is_err(), "one clip is not a group");
        m.group_clips(&[x, y]).unwrap_or_else(|e| panic!("{e}"));
        let mut g = m.group_members(x);
        g.sort();
        let mut want = vec![x, y];
        want.sort();
        assert_eq!(g, want);
        m.remove_from_group(x);
        assert_eq!((m.group_members(x), m.group_members(y)), (vec![x], vec![y]), "a group of one is no group");
        let z = m.add_clip_buffer(b, "Z", "z.wav", tone(0.5, 2), 0.0).unwrap_or_else(|e| panic!("{e}"));
        m.group_clips(&[x, y, z]).unwrap_or_else(|e| panic!("{e}"));
        m.ungroup_clips(&[z]);
        assert_eq!(m.group_members(x), vec![x]);
    }

    #[test]
    fn overlapping_clips_follow_top_clip_wins_and_z_order_front_back() {
        let mut m = Multitrack::new("Overlap", RATE, BitDepthSetting::Float32).unwrap_or_else(|e| panic!("{e}"));
        let t = m.add_track(None, 2).unwrap_or_else(|e| panic!("{e}"));
        let n = (RATE / 2) as usize;
        let low = ModelBuffer { sample_rate: RATE, channels: vec![vec![0.25; n]; 2] };
        let high = ModelBuffer { sample_rate: RATE, channels: vec![vec![-0.75; n]; 2] };
        let _a = m.add_clip_buffer(t, "A", "a.wav", low, 0.0).unwrap_or_else(|e| panic!("{e}"));
        let b = m.add_clip_buffer(t, "B", "b.wav", high, 0.25).unwrap_or_else(|e| panic!("{e}"));
        // Clip B was added after A so B is on top in the overlap region [0.25s..0.50s].
        let rendered = crate::mtplay::render(&m, 0, RATE as usize);
        let mid_a = rendered[0][(RATE / 8) as usize];
        let mid_overlap = rendered[0][(RATE * 3 / 8) as usize];
        let mid_b = rendered[0][(RATE * 5 / 8) as usize];
        assert!((mid_a - 0.25).abs() < 0.02, "first half should play clip A, got {mid_a}");
        assert!((mid_overlap - (-0.75)).abs() < 0.02, "overlap should play top clip B only (no sum), got {mid_overlap}");
        assert!((mid_b - (-0.75)).abs() < 0.02, "tail should play clip B, got {mid_b}");

        // Send B to back: now A wins in the overlap region.
        m.send_clips_to_back(&[b]);
        let rendered_back = crate::mtplay::render(&m, 0, RATE as usize);
        let mid_overlap2 = rendered_back[0][(RATE * 3 / 8) as usize];
        assert!((mid_overlap2 - 0.25).abs() < 0.02, "after send_to_back, A must win overlap, got {mid_overlap2}");

        // Bring B back to front: B wins again.
        m.bring_clips_to_front(&[b]);
        let rendered_front = crate::mtplay::render(&m, 0, RATE as usize);
        let mid_overlap3 = rendered_front[0][(RATE * 3 / 8) as usize];
        assert!((mid_overlap3 - (-0.75)).abs() < 0.02, "after bring_to_front, B must win overlap, got {mid_overlap3}");
    }

    #[test]
    fn looped_clip_expands_audio_cycles_when_extended() {
        let mut m = Multitrack::new("Loop", RATE, BitDepthSetting::Float32).unwrap_or_else(|e| panic!("{e}"));
        let t = m.add_track(None, 2).unwrap_or_else(|e| panic!("{e}"));
        let n = (RATE / 4) as usize;
        let buf = ModelBuffer { sample_rate: RATE, channels: vec![vec![0.4; n]; 2] };
        let c = m.add_clip_buffer(t, "Beat", "beat.wav", buf, 0.0).unwrap_or_else(|e| panic!("{e}"));
        assert!(m.toggle_clip_loop(c).unwrap_or_else(|e| panic!("{e}")));
        assert!(m.is_clip_looped(c));
        if let Some(cm) = m.session.find_clip_mut(c) {
            cm.length = (n * 3) as i64;
        }
        let rendered = crate::mtplay::render(&m, 0, n * 3);
        let sample_cycle3 = rendered[0][n * 2 + n / 2];
        assert!((sample_cycle3 - 0.4).abs() < 0.02, "third loop cycle must repeat source audio, got {sample_cycle3}");
    }

    #[test]
    fn merge_unique_silence_loudness_stretch_markers_and_clip_rack() {
        let (mut m, [a, ..], [x, y]) = session();
        // Convert to unique copy allocates a fresh source ID without touching sibling clips.
        let orig_src = m.clip(x).and_then(|c| c.source()).unwrap_or_else(|| panic!("src"));
        let copied = m.duplicate_clips_to(&[x], a, 4 * i64::from(RATE), false).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(m.clip(copied[0]).and_then(|c| c.source()), Some(orig_src));
        let uniq_src = m.convert_clip_to_unique(copied[0]).unwrap_or_else(|e| panic!("{e}"));
        assert_ne!(uniq_src, orig_src);

        // Silence selection inside clip x [0.25s..0.5s].
        let changed = m.silence_selection_in_clips(&[x], i64::from(RATE / 4), i64::from(RATE / 2)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(changed, 1);
        let rendered = crate::mtplay::render(&m, i64::from(RATE / 4) + 100, 1000);
        assert!(rendered[0].iter().all(|v| v.abs() < 1e-5), "silenced slice must be zero");

        // Match clip loudness shifts gain_db toward target.
        let before_lufs = m.measure_clip_lufs(y).unwrap_or_else(|| panic!("lufs"));
        assert!(before_lufs.is_finite());
        let matched = m.match_clips_loudness(&[y], -16.0).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(matched, 1);
        let after_lufs = m.measure_clip_lufs(y).unwrap_or_else(|| panic!("lufs"));
        assert!((after_lufs - (-16.0)).abs() < 0.25, "expected ~-16 LUFS, got {after_lufs}");

        // Stretch ratio scales length proportionally.
        let old_len = m.clip(y).map_or(0, |c| c.length);
        m.set_clip_stretch(y, 1.5).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(m.clip(y).map_or(0, |c| c.length), ((old_len as f64) * 1.5).round() as i64);

        // Apply Clip Effects rack (Invert) flips clip polarity without mutating sibling clips.
        let mut cfg = RackConfig::new();
        cfg.slots[0].effect = Some("invert".to_string());
        cfg.slots[0].enabled = true;
        let pre = m.source_buffer(uniq_src).unwrap_or_else(|e| panic!("{e}")).channels[0][10];
        let _ = m.apply_rack_to_clip(copied[0], &cfg).unwrap_or_else(|e| panic!("{e}"));
        let post_src = m.clip(copied[0]).and_then(|c| c.source()).unwrap_or_else(|| panic!("src"));
        let post = m.source_buffer(post_src).unwrap_or_else(|e| panic!("{e}")).channels[0][10];
        assert!((post + pre).abs() < 1e-4, "invert clip rack should negate sample: pre={pre}, post={post}");

        // Merge clips replaces x + y with one bounced clip on track a.
        let merged = m.merge_clips(&[x, y]).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(merged.len(), 1);
        assert!(m.clip(merged[0]).is_some());
        assert!(m.clip(x).is_none() && m.clip(y).is_none());

        // Insert silence clip + typed markers.
        let sil = m.add_silence_clip(a, 10.0, 0.5).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(m.clip(sil).map_or(0, |c| c.length), i64::from(RATE / 2));
        let idx = m.add_typed_marker("subclip", "Subclip", 0, i64::from(RATE)).unwrap_or_else(|e| panic!("{e}"));
        assert!(idx >= 1);
        assert!(m.session.markers.iter().any(|mk| mk.comments == "type=subclip"));
    }
}
