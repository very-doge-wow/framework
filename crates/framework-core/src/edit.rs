//! Timeline editing operations. Each operation either succeeds completely or
//! leaves the project unchanged.
use crate::{
    Clip, ClipId, Generator, GroupId, MediaId, MediaKind, Project, ProjectError, Time, Track,
    TrackId, TrackKind, Transition,
};
use std::collections::{HashMap, HashSet};

/// `delta`, or zero when the bounds would push an edge against the drag
/// direction (e.g. a group member already shorter than the minimum).
fn towards(wanted: Time, delta: Time) -> Time {
    if delta.flicks().signum() == wanted.flicks().signum() {
        delta
    } else {
        Time::ZERO
    }
}

/// Far beyond any real timeline, used as "no limit".
const UNLIMITED: Time = Time::from_flicks(i64::MAX / 4);

/// What keeps a clip from getting longer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationLimit {
    SourceEnd,
    NextClip,
}

/// The outcome of [`Project::set_clip_durations`] for a clip or group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurationSet {
    pub duration: Time,
    /// Set when the clips could not get as long as asked for.
    pub limit: Option<DurationLimit>,
}

impl Project {
    /// Track and clip index of a clip.
    pub fn locate(&self, id: ClipId) -> Option<(usize, usize)> {
        self.tracks
            .iter()
            .enumerate()
            .find_map(|(t, track)| track.clips.iter().position(|c| c.id == id).map(|c| (t, c)))
    }

    pub fn clip(&self, id: ClipId) -> Option<&Clip> {
        self.locate(id).map(|(t, c)| &self.tracks[t].clips[c])
    }

    fn clip_mut(&mut self, id: ClipId) -> Result<&mut Clip, ProjectError> {
        let (t, c) = self.locate(id).ok_or(ProjectError::UnknownClip(id))?;
        Ok(&mut self.tracks[t].clips[c])
    }

    /// The existing clips of `ids` plus every clip grouped with one of them.
    pub fn with_groups(&self, ids: &[ClipId]) -> Vec<ClipId> {
        let mut out: Vec<ClipId> = Vec::new();
        for id in ids {
            if self.clip(*id).is_some() && !out.contains(id) {
                out.push(*id);
            }
        }
        let groups: HashSet<GroupId> = out.iter().filter_map(|id| self.clip(*id)?.group).collect();
        for clip in self.tracks.iter().flat_map(|t| &t.clips) {
            if clip.group.is_some_and(|g| groups.contains(&g)) && !out.contains(&clip.id) {
                out.push(clip.id);
            }
        }
        out
    }

    /// Groups the clips (merging existing groups they belong to).
    pub fn group_clips(&mut self, ids: &[ClipId]) -> Result<GroupId, ProjectError> {
        let ids = self.with_groups(ids);
        if ids.len() < 2 {
            return Err(ProjectError::InvalidEdit(
                "select at least two clips to group",
            ));
        }
        let group = GroupId::new();
        for id in ids {
            self.clip_mut(id)?.group = Some(group);
        }
        Ok(group)
    }

    /// Removes the groups of the clips; returns how many clips were ungrouped.
    pub fn ungroup_clips(&mut self, ids: &[ClipId]) -> usize {
        let ids = self.with_groups(ids);
        let mut n = 0;
        for id in ids {
            if let Ok(clip) = self.clip_mut(id)
                && clip.group.take().is_some()
            {
                n += 1;
            }
        }
        n
    }

    /// Takes exactly these clips out of their groups; a group left with a
    /// single clip is dissolved. Returns how many clips left a group.
    pub fn remove_from_group(&mut self, ids: &[ClipId]) -> usize {
        let mut n = 0;
        let mut touched = HashSet::new();
        for id in ids {
            if let Ok(clip) = self.clip_mut(*id)
                && let Some(group) = clip.group.take()
            {
                touched.insert(group);
                n += 1;
            }
        }
        for group in touched {
            let members: Vec<ClipId> = self
                .tracks
                .iter()
                .flat_map(|t| &t.clips)
                .filter(|c| c.group == Some(group))
                .map(|c| c.id)
                .collect();
            if let [single] = members[..] {
                self.clip_mut(single).map(|c| c.group = None).ok();
            }
        }
        n
    }

    /// Length of the clip's source media, `None` for stills (images), which
    /// can be extended indefinitely.
    fn source_length(&self, clip: &Clip) -> Option<Time> {
        let asset = self.media(clip.media?)?;
        match asset.kind() {
            MediaKind::Image => None,
            _ => asset.info.duration,
        }
    }

    /// Splits every clip of `ids` that spans `at`. The right-hand parts of a
    /// group form a new group. Returns the ids of the new right-hand clips.
    pub fn split_clips(&mut self, ids: &[ClipId], at: Time) -> Vec<ClipId> {
        let mut groups: HashMap<GroupId, GroupId> = HashMap::new();
        let mut created = Vec::new();
        for &id in ids {
            let Some((t, c)) = self.locate(id) else {
                continue;
            };
            let clip = &mut self.tracks[t].clips[c];
            if !(clip.start < at && at < clip.end()) {
                continue;
            }
            let mut right = clip.clone();
            right.id = ClipId::new();
            right.start = at;
            right.source_in = clip.source_time(at);
            right.duration = clip.end() - at;
            right.group = clip.group.map(|g| *groups.entry(g).or_default());
            right.fade_in = Time::ZERO;
            right.transition_in = None;
            clip.duration = at - clip.start;
            clip.fade_out = Time::ZERO;
            created.push(right.id);
            self.tracks[t].clips.insert(c + 1, right);
        }
        created
    }

    /// Range for a clip's left edge: the previous clip and the start of the
    /// source media, and `min` before its right edge.
    fn start_bounds(&self, id: ClipId, min: Time) -> Result<(Time, Time), ProjectError> {
        let (ti, ci) = self.locate(id).ok_or(ProjectError::UnknownClip(id))?;
        let track = &self.tracks[ti];
        let clip = &track.clips[ci];
        let mut lo = if ci > 0 {
            track.clips[ci - 1].end()
        } else {
            Time::ZERO
        };
        if self.source_length(clip).is_some() {
            lo = lo.max(clip.start - clip.source_in);
        }
        Ok((lo, clip.end() - min))
    }

    /// Range for a clip's right edge: `min` after its left edge, and the next
    /// clip and the end of the source media.
    fn end_bounds(&self, id: ClipId, min: Time) -> Result<(Time, Time), ProjectError> {
        let (ti, ci) = self.locate(id).ok_or(ProjectError::UnknownClip(id))?;
        let track = &self.tracks[ti];
        let clip = &track.clips[ci];
        let mut hi = track.clips.get(ci + 1).map_or(UNLIMITED, |n| n.start);
        if let Some(len) = self.source_length(clip) {
            hi = hi.min(clip.start + (len - clip.source_in));
        }
        Ok((clip.start + min, hi))
    }

    /// Moves the left edge of a clip towards `t`, keeping its right edge.
    /// Grouped clips are trimmed by the same amount so they stay in sync.
    /// Edges stop at neighbouring clips and the start of the source media
    /// (these win over the minimum length `min`). Returns the new start.
    pub fn trim_start(&mut self, id: ClipId, t: Time, min: Time) -> Result<Time, ProjectError> {
        let start = self.clip(id).ok_or(ProjectError::UnknownClip(id))?.start;
        let members = self.with_groups(&[id]);
        let (mut lower, mut upper) = (-UNLIMITED, UNLIMITED);
        for m in &members {
            let (lo, hi) = self.start_bounds(*m, min)?;
            let s = self.clip(*m).ok_or(ProjectError::UnknownClip(*m))?.start;
            lower = lower.max(lo - s);
            upper = upper.min(hi - s);
        }
        let delta = towards(t - start, (t - start).min(upper).max(lower));
        for m in members {
            let clip = self.clip_mut(m)?;
            clip.start += delta;
            clip.source_in += delta;
            clip.duration -= delta;
        }
        Ok(start + delta)
    }

    /// Sets or removes (`None`) the transition at the start of each clip.
    /// Clips that don't start where another clip on their lane ends are skipped;
    /// fails if none of them does.
    pub fn set_transitions(
        &mut self,
        ids: &[ClipId],
        transition: Option<crate::transition::Transition>,
    ) -> Result<(), ProjectError> {
        let mut changed = false;
        for track in &mut self.tracks {
            for i in 0..track.clips.len() {
                if !ids.contains(&track.clips[i].id) {
                    continue;
                }
                if transition.is_some() && !track.has_cut_before(&track.clips[i]) {
                    continue;
                }
                track.clips[i].transition_in = transition.map(|mut t| {
                    t.duration = t.duration.max(Time::ZERO);
                    t
                });
                changed = true;
            }
        }
        if changed {
            Ok(())
        } else {
            Err(ProjectError::InvalidEdit("no cut at the selected clips"))
        }
    }

    /// Sets the fade in and/or out of exactly these clips; grouped clips are
    /// left alone, so a video can fade without its audio. Lengths are clamped
    /// to zero and above; [`Clip::fades`] fits them to each clip.
    pub fn set_fades(
        &mut self,
        ids: &[ClipId],
        fade_in: Option<Time>,
        fade_out: Option<Time>,
    ) -> Result<(), ProjectError> {
        if ids.is_empty() {
            return Err(ProjectError::InvalidEdit("no clip selected"));
        }
        for id in ids {
            self.set_clip_fades(*id, fade_in, fade_out)?;
        }
        Ok(())
    }

    /// Like [`Project::set_fades`], for one clip. Setting
    /// only one fade stops it where the other begins. The other keeps its
    /// stored length unless the two would overlap, then its fitted one.
    pub fn set_clip_fades(
        &mut self,
        id: ClipId,
        fade_in: Option<Time>,
        fade_out: Option<Time>,
    ) -> Result<(), ProjectError> {
        let clip = self.clip_mut(id)?;
        let (fitted_in, fitted_out) = clip.fades();
        match (fade_in, fade_out) {
            (Some(t), None) => {
                clip.fade_in = t.max(Time::ZERO).min(clip.duration - fitted_out);
                if clip.fade_in + clip.fade_out > clip.duration {
                    clip.fade_out = fitted_out;
                }
            }
            (None, Some(t)) => {
                clip.fade_out = t.max(Time::ZERO).min(clip.duration - fitted_in);
                if clip.fade_in + clip.fade_out > clip.duration {
                    clip.fade_in = fitted_in;
                }
            }
            (fade_in, fade_out) => {
                if let Some(t) = fade_in {
                    clip.fade_in = t.max(Time::ZERO);
                }
                if let Some(t) = fade_out {
                    clip.fade_out = t.max(Time::ZERO);
                }
            }
        }
        Ok(())
    }

    /// Moves the right edge of a clip (and of its group, by the same amount)
    /// towards `t`. Edges stop at the next clip and the end of the source
    /// media, and keep at least `min` length. Returns the new end.
    pub fn trim_end(&mut self, id: ClipId, t: Time, min: Time) -> Result<Time, ProjectError> {
        let end = self.clip(id).ok_or(ProjectError::UnknownClip(id))?.end();
        let members = self.with_groups(&[id]);
        let (mut lower, mut upper) = (-UNLIMITED, UNLIMITED);
        for m in &members {
            let (lo, hi) = self.end_bounds(*m, min)?;
            let e = self.clip(*m).ok_or(ProjectError::UnknownClip(*m))?.end();
            lower = lower.max(lo - e);
            upper = upper.min(hi - e);
        }
        let delta = towards(t - end, (t - end).max(lower).min(upper));
        for m in members {
            self.clip_mut(m)?.duration += delta;
        }
        Ok(end + delta)
    }

    /// Longest duration a clip can have from its current start. A clip that
    /// already is longer than that may keep its length.
    fn longest_duration(&self, id: ClipId) -> Result<(Time, DurationLimit), ProjectError> {
        let (ti, ci) = self.locate(id).ok_or(ProjectError::UnknownClip(id))?;
        let clips = &self.tracks[ti].clips;
        let clip = &clips[ci];
        let next = clips
            .get(ci + 1)
            .map_or(UNLIMITED, |n| n.start - clip.start);
        let source = self
            .source_length(clip)
            .map_or(UNLIMITED, |len| len - clip.source_in);
        let (longest, limit) = if source <= next {
            (source, DurationLimit::SourceEnd)
        } else {
            (next, DurationLimit::NextClip)
        };
        Ok((longest.max(clip.duration), limit))
    }

    /// Gives the clips and everything grouped with them the same duration,
    /// at least `min`, by moving their right edges. Clips stop at the next
    /// clip and the end of their source media, and a group stops where its
    /// first member does. Returns one entry per group or ungrouped clip.
    pub fn set_clip_durations(
        &mut self,
        ids: &[ClipId],
        duration: Time,
        min: Time,
    ) -> Result<Vec<DurationSet>, ProjectError> {
        let wanted = duration.max(min);
        let mut done: HashSet<ClipId> = HashSet::new();
        let mut plan = Vec::new();
        for id in ids {
            if done.contains(id) {
                continue;
            }
            let (mut longest, mut limit) = self.longest_duration(*id)?;
            let members = self.with_groups(&[*id]);
            for m in &members {
                let (l, by) = self.longest_duration(*m)?;
                if l < longest {
                    (longest, limit) = (l, by);
                }
            }
            done.extend(&members);
            let set = DurationSet {
                duration: wanted.min(longest),
                limit: (longest < wanted).then_some(limit),
            };
            plan.push((members, set));
        }
        if plan.is_empty() {
            return Err(ProjectError::InvalidEdit("no clip selected"));
        }
        for (members, set) in &plan {
            for m in members {
                self.clip_mut(*m)?.duration = set.duration;
            }
        }
        Ok(plan.into_iter().map(|(_, set)| set).collect())
    }

    /// Indices into [`Project::tracks`] of all lanes of a kind, bottom to top
    /// for video and top to bottom for audio (i.e. in track order).
    pub fn lanes_of(&self, kind: TrackKind) -> Vec<usize> {
        (0..self.tracks.len())
            .filter(|&i| self.tracks[i].kind == kind)
            .collect()
    }

    /// Moves clips and everything grouped with them by `delta`. The clips in
    /// `ids` also move `lane_shift` lanes within lanes of their kind (in track
    /// order); grouped clips only move in time. Fails without changes on
    /// overlaps, negative start times or missing lanes.
    pub fn move_clips(
        &mut self,
        ids: &[ClipId],
        delta: Time,
        lane_shift: isize,
    ) -> Result<(), ProjectError> {
        let all = self.with_groups(ids);
        let mut moves = Vec::new();
        for id in &all {
            let (t, c) = self.locate(*id).ok_or(ProjectError::UnknownClip(*id))?;
            let mut clip = self.tracks[t].clips[c].clone();
            clip.start += delta;
            if clip.start < Time::ZERO {
                return Err(ProjectError::InvalidEdit("clips cannot start before zero"));
            }
            let mut target = t;
            if ids.contains(id) && lane_shift != 0 {
                let lanes = self.lanes_of(self.tracks[t].kind);
                let pos = lanes.iter().position(|&l| l == t).unwrap_or(0) as isize + lane_shift;
                target = *usize::try_from(pos)
                    .ok()
                    .and_then(|p| lanes.get(p))
                    .ok_or(ProjectError::InvalidEdit("no lane there"))?;
            }
            moves.push((target, clip));
        }
        let backup = self.tracks.clone();
        for track in &mut self.tracks {
            track.clips.retain(|c| !all.contains(&c.id));
        }
        for (target, clip) in moves {
            if let Err(e) = self.tracks[target].insert_sorted(clip) {
                self.tracks = backup;
                return Err(e);
            }
        }
        Ok(())
    }

    /// Moves clips in time like [`Self::move_clips`] on their own lanes, but a
    /// clip that lands partly on a neighbour of its lane is not refused: the
    /// two are trimmed to meet in the middle of the overlap, and `transition`
    /// is added at that cut, centred, with the length of the overlap, so that
    /// it plays over exactly the part that overlapped. A transition the clip
    /// already has keeps its type and parameters and only takes the new
    /// length. Everything grouped with the moved clips and with their
    /// neighbours is trimmed by the same amounts, so linked clips (a video and
    /// its audio) stay in sync. Overlaps must be on the same side and equally
    /// long; a clip that would cover a neighbour or lie on two fails like
    /// [`Self::move_clips`].
    pub fn move_clips_blending(
        &mut self,
        ids: &[ClipId],
        delta: Time,
        transition: Transition,
    ) -> Result<(), ProjectError> {
        let all = self.with_groups(ids);
        // (neighbour, clip that starts inside the other, whether the moved
        // clip is that one, length of the overlap)
        let mut overlaps = Vec::new();
        for id in &all {
            let (t, c) = self.locate(*id).ok_or(ProjectError::UnknownClip(*id))?;
            let clip = &self.tracks[t].clips[c];
            let (start, end) = (clip.start + delta, clip.end() + delta);
            let mut hit = self.tracks[t]
                .clips
                .iter()
                .filter(|o| !all.contains(&o.id) && o.overlaps(start, end));
            let Some(other) = hit.next() else {
                continue;
            };
            if hit.next().is_some() {
                return Err(ProjectError::Overlap);
            }
            if other.start < start && end > other.end() {
                overlaps.push((other.id, *id, true, other.end() - start));
            } else if start < other.start && end < other.end() {
                overlaps.push((other.id, other.id, false, end - other.start));
            } else {
                return Err(ProjectError::Overlap);
            }
        }
        let Some(&(_, _, moved_is_second, length)) = overlaps.first() else {
            return self.move_clips(ids, delta, 0);
        };
        if overlaps
            .iter()
            .any(|o| o.2 != moved_is_second || o.3 != length)
        {
            return Err(ProjectError::Overlap);
        }
        // The moved clips give up the first half of the overlap, their
        // neighbours the rest, so that both edges end up at the middle.
        let near = Time::from_flicks(length.flicks() / 2);
        let neighbours: Vec<ClipId> = overlaps.iter().map(|o| o.0).collect();
        let backup = self.tracks.clone();
        let trimmed = self
            .trim_facing(&all, moved_is_second, near)
            .and_then(|()| {
                let linked = self.with_groups(&neighbours);
                self.trim_facing(&linked, !moved_is_second, length - near)
            });
        if let Err(e) = trimmed.and_then(|()| self.move_clips(ids, delta, 0)) {
            self.tracks = backup;
            return Err(e);
        }
        for (_, second, _, _) in overlaps {
            let kept = self.clip(second).and_then(|c| c.transition_in);
            let blend = Transition {
                duration: length,
                ..kept.unwrap_or(transition)
            };
            if let Err(e) = self.set_transitions(&[second], Some(blend)) {
                self.tracks = backup;
                return Err(e);
            }
        }
        Ok(())
    }

    /// Cuts `by` off the start (`start`) or the end of each clip, keeping the
    /// rest of the media where it plays.
    fn trim_facing(&mut self, ids: &[ClipId], start: bool, by: Time) -> Result<(), ProjectError> {
        for id in ids {
            let (t, c) = self.locate(*id).ok_or(ProjectError::UnknownClip(*id))?;
            let clip = &mut self.tracks[t].clips[c];
            if by >= clip.duration {
                return Err(ProjectError::InvalidEdit(
                    "a clip is too short to be overlapped that much",
                ));
            }
            if start {
                clip.start += by;
                clip.source_in += by;
            }
            clip.duration -= by;
        }
        Ok(())
    }

    /// Deletes clips and everything grouped with them. With `ripple`, later
    /// clips on the same lanes move left to close the gaps; this fails without
    /// changes if it would move grouped clips by different amounts. Returns
    /// the number of removed clips.
    pub fn remove_clips(&mut self, ids: &[ClipId], ripple: bool) -> Result<usize, ProjectError> {
        let all = self.with_groups(ids);
        self.remove_exact(&all, ripple)
    }

    /// Deletes exactly these clips, leaving the rest of their groups in place.
    pub fn remove_single_clips(
        &mut self,
        ids: &[ClipId],
        ripple: bool,
    ) -> Result<usize, ProjectError> {
        let removed = self.remove_exact(ids, ripple)?;
        // Groups reduced to one clip are dissolved.
        let lone: Vec<ClipId> = {
            let mut count: HashMap<GroupId, Vec<ClipId>> = HashMap::new();
            for c in self.tracks.iter().flat_map(|t| &t.clips) {
                if let Some(g) = c.group {
                    count.entry(g).or_default().push(c.id);
                }
            }
            count
                .into_values()
                .filter(|v| v.len() == 1)
                .flatten()
                .collect()
        };
        self.remove_from_group(&lone);
        Ok(removed)
    }

    fn remove_exact(&mut self, all: &[ClipId], ripple: bool) -> Result<usize, ProjectError> {
        let backup = self.tracks.clone();
        let mut removed = 0;
        let mut shifts: HashMap<GroupId, Time> = HashMap::new();
        for track in &mut self.tracks {
            let gaps: Vec<(Time, Time)> = track
                .clips
                .iter()
                .filter(|c| all.contains(&c.id))
                .map(|c| (c.end(), c.duration))
                .collect();
            track.clips.retain(|c| !all.contains(&c.id));
            removed += gaps.len();
            if !ripple {
                continue;
            }
            for clip in &mut track.clips {
                let shift = gaps
                    .iter()
                    .filter(|(end, _)| *end <= clip.start)
                    .fold(Time::ZERO, |sum, (_, len)| sum + *len);
                clip.start -= shift;
                if let Some(group) = clip.group
                    && *shifts.entry(group).or_insert(shift) != shift
                {
                    self.tracks = backup;
                    return Err(ProjectError::InvalidEdit(
                        "ripple delete would move linked clips out of sync",
                    ));
                }
            }
        }
        Ok(removed)
    }

    /// Inserts an empty lane at `index` in [`Project::tracks`].
    pub fn insert_track(&mut self, kind: TrackKind, index: usize) -> TrackId {
        let prefix = match kind {
            TrackKind::Video => "V",
            TrackKind::Audio => "A",
        };
        let name = (1..)
            .map(|n| format!("{prefix}{n}"))
            .find(|n| !self.tracks.iter().any(|t| &t.name == n))
            .unwrap_or_default();
        let track = Track::new(kind, name);
        let id = track.id;
        self.tracks.insert(index.min(self.tracks.len()), track);
        id
    }

    pub fn remove_track(&mut self, id: TrackId) -> Result<Track, ProjectError> {
        let i = self
            .tracks
            .iter()
            .position(|t| t.id == id)
            .ok_or(ProjectError::UnknownTrack(id))?;
        Ok(self.tracks.remove(i))
    }

    /// Swaps a lane with the next lane of the same kind in track order
    /// (`forward`) or the previous one. Returns false at the end of the range.
    pub fn move_track(&mut self, id: TrackId, forward: bool) -> bool {
        let Some(i) = self.tracks.iter().position(|t| t.id == id) else {
            return false;
        };
        let lanes = self.lanes_of(self.tracks[i].kind);
        let pos = lanes.iter().position(|&l| l == i).unwrap_or(0);
        let other = if forward {
            lanes.get(pos + 1)
        } else {
            pos.checked_sub(1).and_then(|p| lanes.get(p))
        };
        match other {
            Some(&j) => {
                self.tracks.swap(i, j);
                true
            }
            None => false,
        }
    }

    /// Whether a lane contributes to the output, honouring mute and solo.
    pub fn lane_active(&self, track: &Track) -> bool {
        !track.muted && (track.solo || !self.tracks.iter().any(|t| t.kind == track.kind && t.solo))
    }

    /// First lane of `kind` without clips, adding one (on top of the video
    /// lanes, or below the audio lanes) when every lane is in use.
    pub fn empty_lane(&mut self, kind: TrackKind) -> TrackId {
        if let Some(t) = self
            .tracks
            .iter()
            .find(|t| t.kind == kind && t.clips.is_empty())
        {
            return t.id;
        }
        let index = match kind {
            TrackKind::Video => self.lanes_of(TrackKind::Video).last().map_or(0, |i| i + 1),
            TrackKind::Audio => self.tracks.len(),
        };
        self.insert_track(kind, index)
    }

    /// Places media at `start` on the first empty lane of its kind. Video
    /// with audio also gets an empty audio lane, grouped with the picture.
    pub fn place_media_at(
        &mut self,
        media: MediaId,
        start: Time,
    ) -> Result<Vec<ClipId>, ProjectError> {
        let asset = self.media(media).ok_or(ProjectError::UnknownMedia(media))?;
        let (kind, duration) = (asset.kind(), asset.default_clip_duration());
        let linked = kind == MediaKind::Video && asset.info.audio.is_some();
        let lane = self.empty_lane(match kind {
            MediaKind::Audio => TrackKind::Audio,
            _ => TrackKind::Video,
        });
        let mut clip = Clip::new(media, start, Time::ZERO, duration);
        if !linked {
            return Ok(vec![self.add_clip(lane, clip)?]);
        }
        let audio_lane = self.empty_lane(TrackKind::Audio);
        let group = Some(GroupId::new());
        clip.group = group;
        clip.audio_detached = true;
        let mut audio = Clip::new(media, start, Time::ZERO, duration);
        audio.group = group;
        Ok(vec![
            self.add_clip(lane, clip)?,
            self.add_clip(audio_lane, audio)?,
        ])
    }

    /// Places a generator clip of the default length at `start` on the first
    /// empty video lane.
    pub fn place_generator_at(
        &mut self,
        generator: Generator,
        start: Time,
    ) -> Result<ClipId, ProjectError> {
        let lane = self.empty_lane(TrackKind::Video);
        let duration = Time::from_seconds(Generator::DEFAULT_DURATION_SECONDS);
        self.add_clip(lane, Clip::generated(generator.clamped(), start, duration))
    }

    /// Replaces the generator of every clip in `ids` with `f` applied to it.
    /// Clips that are not generator clips are skipped; fails if none is one.
    pub fn update_generators(
        &mut self,
        ids: &[ClipId],
        f: impl Fn(&mut Generator),
    ) -> Result<(), ProjectError> {
        if let Some(missing) = ids.iter().find(|id| self.locate(**id).is_none()) {
            return Err(ProjectError::UnknownClip(*missing));
        }
        let mut changed = false;
        for id in ids {
            if let Some(generator) = self.clip_mut(*id)?.generator.as_mut() {
                f(generator);
                *generator = generator.clamped();
                changed = true;
            }
        }
        if changed {
            Ok(())
        } else {
            Err(ProjectError::InvalidEdit("no generator clip selected"))
        }
    }

    /// Appends media at the end of the timeline. Video with audio is placed on
    /// a video lane and an audio lane at the same time, grouped together.
    pub fn place_media(&mut self, media: MediaId) -> Result<Vec<ClipId>, ProjectError> {
        let asset = self.media(media).ok_or(ProjectError::UnknownMedia(media))?;
        if asset.kind() != MediaKind::Video || asset.info.audio.is_none() {
            let track = self.default_track_for(asset.kind());
            return Ok(vec![self.append_media(track, media)?]);
        }
        let duration = asset.default_clip_duration();
        let video = self.default_track_for(MediaKind::Video);
        let audio = self.default_track_for(MediaKind::Audio);
        let start = [video, audio]
            .iter()
            .filter_map(|t| self.track(*t))
            .map(Track::end)
            .max()
            .unwrap_or(Time::ZERO);
        let group = Some(GroupId::new());
        let mut v = Clip::new(media, start, Time::ZERO, duration);
        v.group = group;
        v.audio_detached = true;
        let mut a = Clip::new(media, start, Time::ZERO, duration);
        a.group = group;
        Ok(vec![self.add_clip(video, v)?, self.add_clip(audio, a)?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioStreamInfo, MediaAsset, MediaInfo, VideoStreamInfo};

    fn s(x: f64) -> Time {
        Time::from_seconds(x)
    }

    fn asset(kind: MediaKind, secs: Option<f64>, audio: bool) -> MediaAsset {
        MediaAsset::new(
            "m",
            MediaInfo {
                kind,
                duration: secs.map(s),
                video: (kind != MediaKind::Audio).then(|| VideoStreamInfo {
                    width: 64,
                    height: 64,
                    frame_rate: crate::Rational::new(30, 1),
                    codec: "h264".into(),
                }),
                audio: audio.then(|| AudioStreamInfo {
                    sample_rate: 48_000,
                    channels: 2,
                    codec: "aac".into(),
                }),
            },
        )
    }

    /// V1: clip a [0,4) of a 10 s video, clip b [6,8) of an image.
    fn project() -> (Project, ClipId, ClipId) {
        let mut p = Project::new("t");
        let video = p.add_media(asset(MediaKind::Video, Some(10.0), false));
        let image = p.add_media(asset(MediaKind::Image, None, false));
        let v1 = p.tracks[0].id;
        let a = p
            .add_clip(v1, Clip::new(video, s(0.0), s(2.0), s(4.0)))
            .unwrap();
        let b = p
            .add_clip(v1, Clip::new(image, s(6.0), s(0.0), s(2.0)))
            .unwrap();
        (p, a, b)
    }

    #[test]
    fn split_keeps_source_continuity_and_regroups() {
        let (mut p, a, b) = project();
        p.group_clips(&[a, b]).unwrap();
        let (t, c) = p.locate(a).unwrap();
        p.tracks[t].clips[c].transform.rotation = 30.0;
        assert!(p.split_clips(&[a, b], s(8.0)).is_empty());
        let new = p.split_clips(&[a, b], s(1.0));
        assert_eq!(new.len(), 1);
        let (left, right) = (p.clip(a).unwrap(), p.clip(new[0]).unwrap());
        assert_eq!((left.start, left.duration), (s(0.0), s(1.0)));
        assert_eq!(
            (right.start, right.source_in, right.duration),
            (s(1.0), s(3.0), s(3.0))
        );
        assert_ne!(left.group, right.group);
        assert!(right.group.is_some());
        // Both halves keep the transform, so the picture doesn't jump at the cut.
        assert_eq!(right.transform.rotation, 30.0);
        assert_eq!(left.transform, right.transform);
        assert!(p.split_clips(&[ClipId::new()], s(1.0)).is_empty());
    }

    #[test]
    fn fades_skip_groups_and_follow_splits() {
        let (mut p, a, b) = project();
        let video = p.clip(a).unwrap().media.unwrap();
        let a1 = p.tracks[1].id;
        let d = p
            .add_clip(a1, Clip::new(video, s(0.0), s(0.0), s(4.0)))
            .unwrap();
        p.group_clips(&[a, d]).unwrap();
        assert!(p.set_fades(&[], Some(s(1.0)), None).is_err());
        assert!(p.set_fades(&[ClipId::new()], None, None).is_err());
        // Grouped clips keep their own fades.
        p.set_fades(&[a], Some(s(1.0)), Some(s(-2.0))).unwrap();
        assert_eq!(
            (p.clip(a).unwrap().fade_in, p.clip(a).unwrap().fade_out),
            (s(1.0), s(0.0))
        );
        assert!(!p.clip(d).unwrap().has_fades());
        // A new fade stops at the other one, which otherwise keeps its stored length.
        p.set_fades(&[d], Some(s(3.0)), Some(s(3.0))).unwrap();
        p.set_fades(&[d], Some(s(1.0)), None).unwrap();
        assert_eq!(
            (p.clip(d).unwrap().fade_in, p.clip(d).unwrap().fade_out),
            (s(1.0), s(3.0))
        );
        p.set_fades(&[d], None, Some(s(9.0))).unwrap();
        assert_eq!(p.clip(d).unwrap().fade_out, s(3.0));
        p.set_fades(&[d], Some(s(2.0)), Some(s(1.0))).unwrap();
        let (t, c) = p.locate(d).unwrap();
        p.tracks[t].clips[c].duration = s(2.5);
        p.set_fades(&[d], None, Some(s(0.5))).unwrap();
        assert_eq!(p.clip(d).unwrap().fade_in, s(2.0));
        assert_eq!(p.clip(d).unwrap().fades(), (s(2.0), s(0.5)));
        p.set_fades(&[a], None, Some(s(0.5))).unwrap();
        assert_eq!(p.clip(b).unwrap().fade_in, Time::ZERO);
        // A split keeps the fade in on the left piece and the fade out on the right.
        let right = p.split_clips(&[a], s(2.0))[0];
        let left = p.clip(a).unwrap();
        assert_eq!((left.fade_in, left.fade_out), (s(1.0), Time::ZERO));
        let right = p.clip(right).unwrap();
        assert_eq!((right.fade_in, right.fade_out), (Time::ZERO, s(0.5)));
    }

    #[test]
    fn trims_are_clamped() {
        let (mut p, a, b) = project();
        let min = s(0.5);
        // Source starts 2 s before the clip's first frame.
        assert_eq!(p.trim_start(a, s(-5.0), min).unwrap(), s(0.0));
        assert_eq!(p.trim_start(a, s(1.0), min).unwrap(), s(1.0));
        assert_eq!(p.clip(a).unwrap().source_in, s(3.0));
        assert_eq!(p.trim_start(a, s(9.0), min).unwrap(), s(3.5));
        // End stops at the next clip, then at the end of the source.
        assert_eq!(p.trim_end(a, s(7.0), min).unwrap(), s(6.0));
        p.remove_clips(&[b], false).unwrap();
        assert_eq!(p.trim_end(a, s(20.0), min).unwrap(), s(8.0));
        assert_eq!(p.trim_end(a, s(0.0), min).unwrap(), s(4.0));
        // Images extend freely; the left edge stops at the previous clip.
        let (mut p, a, b) = project();
        assert_eq!(p.trim_end(b, s(100.0), min).unwrap(), s(100.0));
        assert_eq!(
            p.trim_start(b, s(-3.0), min).unwrap(),
            p.clip(a).unwrap().end()
        );
        assert!(matches!(
            p.trim_start(ClipId::new(), s(0.0), min),
            Err(ProjectError::UnknownClip(_))
        ));
        assert!(p.trim_end(ClipId::new(), s(0.0), min).is_err());
        // A fragment shorter than `min` between two clips cannot grow into them.
        let (mut p, a, b) = project();
        p.trim_end(a, s(6.0), min).unwrap();
        let tiny = Time::from_flicks(10);
        let piece = p.split_clips(&[a], s(6.0) - tiny)[0];
        assert_eq!(p.trim_end(piece, s(5.0), min).unwrap(), s(6.0));
        assert_eq!(p.trim_start(piece, s(7.0), min).unwrap(), s(6.0) - tiny);
        assert_eq!(p.clip(b).unwrap().start, s(6.0));
    }

    #[test]
    fn durations_are_set_from_the_start() {
        let min = s(0.1);
        let set = |secs, limit| DurationSet {
            duration: s(secs),
            limit,
        };
        let (mut p, a, b) = project();
        // Shorter and longer; the start and source position stay.
        for secs in [1.5, 5.0] {
            let done = p.set_clip_durations(&[a], s(secs), min).unwrap();
            assert_eq!(done, [set(secs, None)]);
            let clip = p.clip(a).unwrap();
            assert_eq!(
                (clip.start, clip.source_in, clip.duration),
                (s(0.0), s(2.0), s(secs))
            );
        }
        // The image starts at 6 s; without it the source ends after 8 s.
        let done = p.set_clip_durations(&[a], s(20.0), min).unwrap();
        assert_eq!(done, [set(6.0, Some(DurationLimit::NextClip))]);
        let mut q = p.clone();
        q.remove_clips(&[b], false).unwrap();
        let done = q.set_clip_durations(&[a], s(20.0), min).unwrap();
        assert_eq!(done, [set(8.0, Some(DurationLimit::SourceEnd))]);
        // Stills have no limit, and no clip gets shorter than the minimum.
        assert_eq!(
            p.set_clip_durations(&[b], s(900.0), min).unwrap(),
            [set(900.0, None)]
        );
        assert_eq!(
            p.set_clip_durations(&[b], s(0.0), min).unwrap(),
            [set(0.1, None)]
        );
        // Every clip of a selection gets the length it can have.
        assert_eq!(
            p.set_clip_durations(&[a, b], s(7.0), min).unwrap(),
            [set(6.0, Some(DurationLimit::NextClip)), set(7.0, None)]
        );
        let before = p.clone();
        assert!(p.set_clip_durations(&[], s(1.0), min).is_err());
        assert!(
            p.set_clip_durations(&[a, ClipId::new()], s(1.0), min)
                .is_err()
        );
        assert_eq!(p, before);
    }

    #[test]
    fn groups_stop_at_the_first_limit_of_a_member() {
        let (mut p, a, b) = project();
        let min = s(0.1);
        p.group_clips(&[a, b]).unwrap();
        let done = p.set_clip_durations(&[b, a], s(30.0), min).unwrap();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].limit, Some(DurationLimit::NextClip));
        for id in [a, b] {
            assert_eq!(p.clip(id).unwrap().duration, s(6.0));
        }
        p.set_clip_durations(&[a], s(1.0), min).unwrap();
        assert_eq!(p.clip(b).unwrap().duration, s(1.0));
        // A clip that is longer than its source keeps its length.
        p.ungroup_clips(&[a]);
        p.remove_clips(&[b], false).unwrap();
        p.tracks[0].clips[0].duration = s(9.0);
        p.set_clip_durations(&[a], s(20.0), min).unwrap();
        assert_eq!(p.clip(a).unwrap().duration, s(9.0));
    }

    #[test]
    fn trims_apply_to_the_whole_group() {
        let (mut p, a, b) = project();
        let video = p.clip(a).unwrap().media.unwrap();
        let a1 = p.tracks[1].id;
        let d = p
            .add_clip(a1, Clip::new(video, s(0.0), s(0.0), s(4.0)))
            .unwrap();
        p.group_clips(&[a, d]).unwrap();
        let min = s(0.5);
        assert_eq!(p.trim_end(a, s(3.0), min).unwrap(), s(3.0));
        assert_eq!(p.clip(d).unwrap().end(), s(3.0));
        assert_eq!(p.trim_start(d, s(1.0), min).unwrap(), s(1.0));
        assert_eq!(
            (p.clip(a).unwrap().start, p.clip(a).unwrap().source_in),
            (s(1.0), s(3.0))
        );
        assert_eq!(p.clip(d).unwrap().source_in, s(1.0));
        // The member with the least room limits the whole group.
        assert_eq!(p.trim_start(a, s(-5.0), min).unwrap(), s(0.0));
        assert_eq!(p.clip(d).unwrap().source_in, s(0.0));
        assert_eq!(p.trim_end(d, s(20.0), min).unwrap(), s(6.0));
        assert_eq!(p.clip(b).unwrap().start, s(6.0));
        // A sub-frame member never makes an inward drag extend the group.
        let tiny = Time::from_flicks(10);
        let pieces = p.split_clips(&[a, d], s(6.0) - tiny);
        let partner = pieces[0];
        assert!(p.clip(partner).unwrap().group.is_some());
        assert_eq!(
            p.clip(partner).unwrap().group,
            p.clip(pieces[1]).unwrap().group
        );
        let start = p.clip(partner).unwrap().start;
        assert_eq!(p.trim_start(partner, start + s(1.0), min).unwrap(), start);
        let end = p.clip(partner).unwrap().end();
        assert_eq!(p.trim_end(partner, end - s(1.0), min).unwrap(), end);
    }

    #[test]
    fn move_clips_with_groups_and_lanes() {
        let (mut p, a, b) = project();
        let v2 = p.insert_track(TrackKind::Video, 1);
        assert_eq!(p.track(v2).unwrap().name, "V2");
        // Overlap and negative start fail without changes.
        let before = p.clone();
        assert!(matches!(
            p.move_clips(&[a], s(3.0), 0),
            Err(ProjectError::Overlap)
        ));
        assert!(p.move_clips(&[a], s(-1.0), 0).is_err());
        assert!(p.move_clips(&[a], s(0.0), 5).is_err());
        assert!(p.move_clips(&[a], s(0.0), -1).is_err());
        assert_eq!(p, before);
        // To the lane above: the clip moves, its group partner only shifts in time.
        p.group_clips(&[a, b]).unwrap();
        p.move_clips(&[a], s(1.0), 1).unwrap();
        assert_eq!(p.tracks[1].clips[0].id, a);
        assert_eq!(p.clip(a).unwrap().start, s(1.0));
        assert_eq!(p.clip(b).unwrap().start, s(7.0));
        assert_eq!(p.locate(b).unwrap().0, 0);
        assert_eq!(p.ungroup_clips(&[a]), 2);
        assert!(p.group_clips(&[a]).is_err());
    }

    #[test]
    fn dragging_onto_a_neighbour_trims_both_to_meet_in_the_overlap() {
        use crate::TransitionKind;
        let dissolve = Transition::new(TransitionKind::Dissolve);
        // Lane 1: a covers [0, 4) s, b covers [6, 8) s.
        let (before, a, b) = project();
        // b dragged back to [3.5, 5.5) lands on the end of a by 0.5 s: both are
        // trimmed to meet at 3.75 s, the middle of the overlap, with a
        // transition as long as the overlap centred on that cut.
        let mut p = before.clone();
        p.move_clips_blending(&[b], s(-2.5), dissolve).unwrap();
        assert_eq!(p.clip(a).unwrap().end(), s(3.75));
        assert_eq!(p.clip(b).unwrap().start, s(3.75));
        assert_eq!(p.clip(b).unwrap().end(), s(5.5));
        assert_eq!(p.clip(b).unwrap().source_in, s(0.25));
        let t = p.clip(b).unwrap().transition_in.unwrap();
        assert_eq!((t.kind, t.duration), (TransitionKind::Dissolve, s(0.5)));
        let cut = p.tracks[0].cuts().next().unwrap();
        assert_eq!((cut.start, cut.at, cut.end), (s(3.5), s(3.75), s(4.0)));
        // a dragged forward to [2.5, 6.5) lands on the start of b: both are
        // trimmed to meet at 6.25 s, and b is the clip that carries the transition.
        let mut q = before.clone();
        q.move_clips_blending(&[a], s(2.5), dissolve).unwrap();
        assert_eq!(q.clip(a).unwrap().end(), s(6.25));
        assert_eq!(q.clip(b).unwrap().start, s(6.25));
        assert_eq!(q.clip(b).unwrap().source_in, s(0.25));
        assert_eq!(q.clip(b).unwrap().transition_in.unwrap().duration, s(0.5));
        assert!(q.clip(a).unwrap().transition_in.is_none());
        // The trimmed media is what the transition plays beyond each edge: no
        // clip is trimmed by more than half of the overlap.
        let cut = q.tracks[0].cuts().next().unwrap();
        assert_eq!((cut.start, cut.end), (s(6.0), s(6.5)));
        // A move that touches nothing is a plain move, with no transition.
        let mut r = before.clone();
        r.move_clips_blending(&[b], s(1.0), dissolve).unwrap();
        assert_eq!(r.clip(b).unwrap().start, s(7.0));
        assert!(r.clip(b).unwrap().transition_in.is_none());
        // The transition's own parameters are those that were passed.
        let zoom = Transition::new(TransitionKind::Zoom);
        let mut w = before.clone();
        w.move_clips_blending(&[b], s(-2.5), zoom).unwrap();
        assert_eq!(w.clip(b).unwrap().transition_in.unwrap().kind, zoom.kind);
        // A transition the clip already has keeps its type and only takes the
        // length of the overlap.
        let star = Transition {
            kind: TransitionKind::Shape {
                shape: crate::Shape::Star,
                softness: 0.3,
            },
            duration: s(2.0),
        };
        let mut k = before.clone();
        k.set_transitions(&[b], Some(star)).unwrap_err();
        k.tracks[0].clips[1].transition_in = Some(star);
        k.move_clips_blending(&[b], s(-2.5), dissolve).unwrap();
        let t = k.clip(b).unwrap().transition_in.unwrap();
        assert_eq!((t.kind, t.duration), (star.kind, s(0.5)));
        // Only an edge can be overlapped: a clip inside another, or one that
        // covers another, is refused without changes.
        let mut c = before.clone();
        for (id, delta) in [(b, s(-5.5)), (a, s(5.5)), (a, s(-1.0)), (b, s(-7.0))] {
            assert!(c.move_clips_blending(&[id], delta, dissolve).is_err());
            assert_eq!(c, before);
        }
        // A clip that would land on two neighbours fails as a whole.
        let v1 = c.tracks[0].id;
        let image = c.clip(b).unwrap().media.unwrap();
        c.add_clip(v1, Clip::new(image, s(4.5), s(0.0), s(1.0)))
            .unwrap();
        let busy = c.clone();
        assert!(c.move_clips_blending(&[a], s(2.2), dissolve).is_err());
        assert_eq!(c, busy);
        // A third clip touching where b ends does not matter: b dragged to
        // [3.5, 5.5) is trimmed to [3.75, 5.5) and still touches it.
        let (mut d, _, b) = project();
        let v1 = d.tracks[0].id;
        let image = d.clip(b).unwrap().media.unwrap();
        d.add_clip(v1, Clip::new(image, s(5.5), s(0.0), s(0.5)))
            .unwrap();
        d.move_clips_blending(&[b], s(-2.5), dissolve).unwrap();
        assert_eq!(d.clip(b).unwrap().end(), s(5.5));
        assert_eq!(d.tracks[0].cuts().count(), 1);
    }

    #[test]
    fn grouped_clips_blend_together_only_by_the_same_overlap() {
        use crate::TransitionKind;
        let dissolve = Transition::new(TransitionKind::Dissolve);
        let (mut p, a, b) = project();
        let media = p.clip(a).unwrap().media.unwrap();
        // Lane 2 has x [0, 3) s and y [5, 6) s, grouped with b on lane 1.
        let v2 = p.insert_track(TrackKind::Video, 1);
        let x = p
            .add_clip(v2, Clip::new(media, s(0.0), s(0.0), s(3.0)))
            .unwrap();
        let y = p
            .add_clip(v2, Clip::new(media, s(5.0), s(0.0), s(1.0)))
            .unwrap();
        p.group_clips(&[b, y]).unwrap();
        let before = p.clone();
        // Dragged back 2.5 s, b overlaps a by 0.5 s and y overlaps x by 0.5 s.
        p.move_clips_blending(&[b], s(-2.5), dissolve).unwrap();
        for id in [b, y] {
            let t = p.clip(id).unwrap().transition_in.unwrap();
            assert_eq!(t.duration, s(0.5));
        }
        // Each lane meets in the middle of its own overlap.
        assert_eq!(p.clip(b).unwrap().start, s(3.75));
        assert_eq!(p.clip(y).unwrap().start, s(2.75));
        assert_eq!(p.clip(x).unwrap().end(), s(2.75));
        // Overlaps that differ cannot be honoured together.
        let mut q = before.clone();
        q.tracks[1].clips[0].duration = s(3.25);
        let unequal = q.clone();
        assert!(q.move_clips_blending(&[b], s(-2.5), dissolve).is_err());
        assert_eq!(q, unequal);
    }

    #[test]
    fn linked_clips_without_a_neighbour_are_trimmed_along() {
        use crate::TransitionKind;
        let dissolve = Transition::new(TransitionKind::Dissolve);
        let (mut p, a, b) = project();
        let media = p.clip(a).unwrap().media.unwrap();
        // b is linked to y on lane 2, which has nothing next to it; a is linked
        // to x on lane 2, which is not where b lands either.
        let v2 = p.insert_track(TrackKind::Video, 1);
        let x = p
            .add_clip(v2, Clip::new(media, s(1.0), s(0.0), s(2.0)))
            .unwrap();
        let y = p
            .add_clip(v2, Clip::new(media, s(10.0), s(0.0), s(2.0)))
            .unwrap();
        p.group_clips(&[a, x]).unwrap();
        p.group_clips(&[b, y]).unwrap();
        // b dragged 2.5 s back overlaps a by 0.5 s; y moves with it.
        p.move_clips_blending(&[b], s(-2.5), dissolve).unwrap();
        // The pair b/y lost the first 0.25 s of both, a/x the last 0.25 s of both.
        assert_eq!(p.clip(b).unwrap().start, s(3.75));
        assert_eq!(p.clip(y).unwrap().start, s(7.75));
        assert_eq!(p.clip(y).unwrap().source_in, s(0.25));
        assert_eq!(p.clip(a).unwrap().end(), s(3.75));
        assert_eq!(p.clip(x).unwrap().end(), s(2.75));
        assert_eq!(p.clip(x).unwrap().duration, s(1.75));
        // Only the lane with a neighbour has a transition.
        assert!(p.clip(y).unwrap().transition_in.is_none());
        // A member too short to give up its share refuses the whole move.
        let (mut q, a, b) = project();
        let media = q.clip(a).unwrap().media.unwrap();
        let v2 = q.insert_track(TrackKind::Video, 1);
        let tiny = q
            .add_clip(v2, Clip::new(media, s(10.0), s(0.0), s(0.2)))
            .unwrap();
        q.group_clips(&[b, tiny]).unwrap();
        let before = q.clone();
        assert!(q.move_clips_blending(&[b], s(-2.5), dissolve).is_err());
        assert_eq!(q, before);
        assert!(q.clip(a).is_some());
    }

    #[test]
    fn a_video_and_its_audio_blend_together() {
        use crate::TransitionKind;
        let dissolve = Transition::new(TransitionKind::Dissolve);
        // Two video clips with sound, each linked to its audio on an audio lane.
        let mut p = Project::new("t");
        let video = p.add_media(asset(MediaKind::Video, Some(3.0), true));
        let first = p.place_media_at(video, s(0.0)).unwrap();
        assert_eq!(first.len(), 2, "video and its audio");
        let (va, audio_a) = (first[0], first[1]);
        // The second pair goes on the same two lanes, right after the first.
        let lane = |id: ClipId| p.tracks[p.locate(id).unwrap().0].id;
        let (video_lane, audio_lane) = (lane(va), lane(audio_a));
        let group = Some(GroupId::new());
        let mut vclip = Clip::new(video, s(3.0), s(0.0), s(3.0));
        vclip.group = group;
        vclip.audio_detached = true;
        let mut aclip = Clip::new(video, s(3.0), s(0.0), s(3.0));
        aclip.group = group;
        let vb = p.add_clip(video_lane, vclip).unwrap();
        let audio_b = p.add_clip(audio_lane, aclip).unwrap();
        // Dragging the second pair back by 1 s overlaps both lanes by the same amount.
        p.move_clips_blending(&[vb], s(-1.0), dissolve).unwrap();
        assert_eq!(p.clip(vb).unwrap().start, s(2.5));
        assert_eq!(p.clip(audio_b).unwrap().start, s(2.5));
        assert_eq!(p.clip(va).unwrap().end(), s(2.5));
        assert_eq!(p.clip(audio_a).unwrap().end(), s(2.5));
        for id in [vb, audio_b] {
            let t = p.clip(id).unwrap().transition_in.unwrap();
            assert_eq!(t.duration, s(1.0));
        }
        for id in [va, audio_a] {
            assert!(p.clip(id).unwrap().transition_in.is_none());
        }
        let audio = p.locate(audio_b).unwrap().0;
        assert_eq!(p.tracks[audio].kind, TrackKind::Audio);
        assert_eq!(p.tracks[audio].cuts().count(), 1);
    }

    #[test]
    fn remove_with_and_without_ripple() {
        let (mut p, a, b) = project();
        let mut q = p.clone();
        assert_eq!(p.remove_clips(&[a], false).unwrap(), 1);
        assert_eq!(p.clip(b).unwrap().start, s(6.0));
        assert_eq!(q.remove_clips(&[a], true).unwrap(), 1);
        assert_eq!(q.clip(b).unwrap().start, s(2.0));
        // Several gaps before a clip all close.
        let (mut r, a, b) = project();
        let image = r.clip(b).unwrap().media.unwrap();
        let v1 = r.tracks[0].id;
        let c = r
            .add_clip(v1, Clip::new(image, s(9.0), s(0.0), s(1.0)))
            .unwrap();
        assert_eq!(r.remove_clips(&[a, b], true).unwrap(), 2);
        assert_eq!(r.clip(c).unwrap().start, s(3.0));
        // Linked clips on a lane without the gap would drift: refused.
        let (mut r, a, b) = project();
        let video = r.clip(a).unwrap().media.unwrap();
        let a1 = r.tracks[1].id;
        let d = r
            .add_clip(a1, Clip::new(video, s(6.0), s(0.0), s(2.0)))
            .unwrap();
        r.group_clips(&[b, d]).unwrap();
        let before = r.clone();
        assert!(r.remove_clips(&[a], true).is_err());
        assert_eq!(r, before);
    }

    #[test]
    fn single_clips_leave_or_are_deleted_from_groups() {
        let (mut p, a, b) = project();
        let video = p.clip(a).unwrap().media.unwrap();
        let a1 = p.tracks[1].id;
        let d = p
            .add_clip(a1, Clip::new(video, s(0.0), s(0.0), s(4.0)))
            .unwrap();
        p.group_clips(&[a, b, d]).unwrap();
        assert_eq!(p.remove_from_group(&[b, ClipId::new()]), 1);
        assert!(p.clip(b).unwrap().group.is_none());
        assert!(p.clip(a).unwrap().group.is_some());
        // Deleting one of the remaining pair keeps the other, ungrouped.
        assert_eq!(p.remove_single_clips(&[d], false).unwrap(), 1);
        assert!(p.clip(d).is_none());
        assert!(p.clip(a).unwrap().group.is_none());
        // Removing one of two leaves a lone clip: its group is dissolved too.
        p.group_clips(&[a, b]).unwrap();
        assert_eq!(p.remove_from_group(&[a]), 1);
        assert!(p.clip(b).unwrap().group.is_none());
    }

    #[test]
    fn lanes_solo_mute_and_order() {
        let mut p = Project::new("t");
        let v1 = p.tracks[0].id;
        let v2 = p.insert_track(TrackKind::Video, 1);
        assert_eq!(p.lanes_of(TrackKind::Video), vec![0, 1]);
        assert!(p.move_track(v1, true));
        assert_eq!(p.tracks[1].id, v1);
        assert!(!p.move_track(v1, true));
        assert!(p.move_track(v1, false));
        assert!(!p.move_track(v1, false));
        assert!(!p.move_track(TrackId::new(), false));
        let all = |p: &Project| {
            p.tracks
                .iter()
                .map(|t| p.lane_active(t))
                .collect::<Vec<_>>()
        };
        assert_eq!(all(&p), vec![true, true, true]);
        p.tracks[1].solo = true;
        // Soloing a video lane leaves audio lanes alone.
        assert_eq!(all(&p), vec![false, true, true]);
        p.tracks[2].muted = true;
        assert_eq!(all(&p), vec![false, true, false]);
        assert_eq!(p.remove_track(v2).unwrap().id, v2);
        assert!(p.remove_track(v2).is_err());
    }

    #[test]
    fn place_media_at_uses_empty_lanes() {
        let mut p = Project::new("t");
        let av = p.add_media(asset(MediaKind::Video, Some(3.0), true));
        let still = p.add_media(asset(MediaKind::Image, None, false));
        let tone = p.add_media(asset(MediaKind::Audio, Some(2.0), true));
        let first = p.place_media_at(av, s(1.0)).unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(p.clip(first[0]).unwrap().start, s(1.0));
        assert_eq!(p.tracks.len(), 2);
        // Lanes in use: new lanes are created, video on top, audio at the bottom.
        let second = p.place_media_at(av, s(0.0)).unwrap();
        assert_eq!(p.tracks.len(), 4);
        assert_eq!(p.locate(second[0]).unwrap().0, 1);
        assert_eq!(p.locate(second[1]).unwrap().0, 3);
        assert_eq!(p.place_media_at(still, s(0.0)).unwrap().len(), 1);
        assert_eq!(p.lanes_of(TrackKind::Video).len(), 3);
        // An emptied lane is reused.
        let a1 = p.tracks[p.locate(first[1]).unwrap().0].id;
        p.remove_clips(&first, false).unwrap();
        let t = p.place_media_at(tone, s(0.0)).unwrap();
        assert_eq!(p.tracks[p.locate(t[0]).unwrap().0].id, a1);
        assert!(p.place_media_at(MediaId::new(), s(0.0)).is_err());
    }

    #[test]
    fn place_media_groups_video_with_its_audio() {
        let mut p = Project::new("t");
        let av = p.add_media(asset(MediaKind::Video, Some(3.0), true));
        let still = p.add_media(asset(MediaKind::Image, None, false));
        assert_eq!(p.place_media(still).unwrap().len(), 1);
        let ids = p.place_media(av).unwrap();
        let (v, a) = (p.clip(ids[0]).unwrap(), p.clip(ids[1]).unwrap());
        assert_eq!(v.start, a.start);
        assert!(v.audio_detached && !a.audio_detached);
        assert!(v.group.is_some() && v.group == a.group);
        assert_eq!(p.tracks[p.locate(ids[1]).unwrap().0].kind, TrackKind::Audio);
        assert!(p.place_media(MediaId::new()).is_err());
        // Groups survive a JSON round trip; old projects without the fields load.
        let back = Project::from_json(&p.to_json().unwrap()).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn generators_are_placed_trimmed_split_and_updated_like_clips() {
        let s = Time::from_seconds;
        let mut p = Project::new("gen");
        let a = p.place_generator_at(Generator::SOLID, s(1.0)).unwrap();
        let clip = p.clip(a).unwrap();
        assert_eq!((clip.start, clip.duration), (s(1.0), s(5.0)));
        // Generators have no source, so the clip can be stretched at both ends.
        assert_eq!(p.trim_end(a, s(60.0), s(0.1)).unwrap(), s(60.0));
        assert_eq!(p.trim_start(a, s(0.0), s(0.1)).unwrap(), s(0.0));
        let right = p.split_clips(&[a], s(10.0))[0];
        assert_eq!(p.clip(right).unwrap().generator, Some(Generator::SOLID));
        // A second generator goes on its own empty lane and moves in time.
        let b = p
            .place_generator_at(Generator::RADIAL_GRADIENT, s(0.0))
            .unwrap();
        assert_eq!(p.tracks.iter().filter(|t| !t.clips.is_empty()).count(), 2);
        p.move_clips(&[b], s(20.0), 0).unwrap();
        assert_eq!(p.clip(b).unwrap().start, s(20.0));
        p.update_generators(&[a, b], |g| g.set_from([1, 2, 3, 255]))
            .unwrap();
        for id in [a, b] {
            let g = p.clip(id).unwrap().generator.unwrap();
            assert_eq!(g.primary_colour(), [1, 2, 3, 255]);
        }
        let before = p.clone();
        assert!(matches!(
            p.update_generators(&[a, ClipId::new()], |g| g.set_from([9, 9, 9, 9])),
            Err(ProjectError::UnknownClip(_))
        ));
        assert_eq!(p, before, "a failed update changes nothing");
        // Media clips are skipped; with nothing to update it fails.
        let media = p.add_media(crate::MediaAsset::new(
            "a.png",
            crate::MediaInfo {
                kind: MediaKind::Image,
                duration: None,
                video: None,
                audio: None,
            },
        ));
        let lane = p.empty_lane(TrackKind::Video);
        let image = p
            .add_clip(lane, Clip::new(media, s(0.0), s(0.0), s(1.0)))
            .unwrap();
        assert!(p.update_generators(&[image], |_| {}).is_err());
        assert!(
            p.update_generators(&[image, a], |g| g.set_from([5, 5, 5, 255]))
                .is_ok()
        );
        assert_eq!(p.source_length(p.clip(image).unwrap()), None);
    }
}
