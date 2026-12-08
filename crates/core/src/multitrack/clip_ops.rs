//! Clip edits of the Multitrack Editor, after Audition's Move tool and its right-click menus:
//! moving a clip in time and to another track, Ripple Delete, Paste, Duplicate Selected Track,
//! Delete Empty Tracks, Split All Clips under Playhead, and clip groups.
//!
//! Times are timeline samples. A clip keeps its id when it moves; the clips a paste or a
//! duplicate makes get new ids. A clip that is Locked in Time keeps its start (it can still change
//! track, as in Audition).

use super::{MtError, Multitrack, err};
use soundcraft_model::{Clip, ClipId, TrackId, TrackKind};

/// Clips copied to the Multitrack clipboard: each with how many clip-holding tracks below the
/// top copied one it sat, and its start made relative to the earliest copied clip.
pub type ClipboardClips = Vec<(usize, Clip)>;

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
}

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
}
