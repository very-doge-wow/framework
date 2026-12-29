//! The clips copied from the timeline, and pasting them back.
//!
//! The clipboard lives inside the app: its clips reference the project's media,
//! so it is not the system clipboard and does not survive a restart.
use crate::{Clip, ClipId, GroupId, Project, ProjectError, Time, TrackId, TrackKind};
use std::collections::HashMap;

/// One copied clip: the clip itself, which lane it came from, and where it
/// started relative to the earliest clip of the copy.
#[derive(Debug, Clone, PartialEq)]
pub struct CopiedClip {
    /// The clip as it was, with its media or generator, source offset,
    /// length, transform, fades, volume and `audio_detached` flag.
    pub clip: Clip,
    /// The lane the clip was copied from, if that lane still exists.
    pub track: TrackId,
    /// The lane's kind, so a missing lane can be replaced by one of the right kind.
    pub kind: TrackKind,
    /// Offset from the start of the earliest clip in the clipboard.
    pub offset: Time,
}

/// The lanes a paste is laid onto: one per kind, because a copied video and
/// its linked audio land on both at once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PasteTarget {
    pub video: Option<TrackId>,
    pub audio: Option<TrackId>,
}

impl PasteTarget {
    pub fn lane(&self, kind: TrackKind) -> Option<TrackId> {
        match kind {
            TrackKind::Video => self.video,
            TrackKind::Audio => self.audio,
        }
    }
}

/// The clips copied or cut from the timeline, ready to be pasted.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Clipboard {
    clips: Vec<CopiedClip>,
}

impl Clipboard {
    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    pub fn clips(&self) -> &[CopiedClip] {
        &self.clips
    }

    /// Where the earliest copied clip sat when it was copied.
    pub fn start(&self) -> Time {
        self.clips
            .iter()
            .map(|c| c.clip.start)
            .min()
            .unwrap_or(Time::ZERO)
    }

    /// How far the copied clips reach, from the earliest start to the latest
    /// end. A duplicate is placed this far along to sit right behind them.
    pub fn span(&self) -> Time {
        self.clips
            .iter()
            .map(|c| c.offset + c.clip.duration)
            .max()
            .unwrap_or(Time::ZERO)
    }

    /// The lane of the earliest copied clip of `kind`, which the paste is
    /// anchored on: it is the one that lands on the active lane.
    fn base_track(&self, kind: TrackKind) -> Option<TrackId> {
        self.clips
            .iter()
            .filter(|c| c.kind == kind)
            .min_by_key(|c| (c.offset, c.track))
            .map(|c| c.track)
    }

    /// Copies `ids` and everything grouped with them out of `project`.
    ///
    /// Positions are stored relative to the earliest clip, so pasting puts
    /// that one at the playhead and keeps the rest where they were in
    /// relation to it, across lanes and with gaps. A transition belongs to the
    /// cut between two clips, so it is only kept when the clip before the cut
    /// is copied too.
    pub fn copy_from(project: &Project, ids: &[ClipId]) -> Self {
        let all = project.with_groups(ids);
        let mut clips: Vec<CopiedClip> = Vec::new();
        for id in &all {
            let Some((t, c)) = project.locate(*id) else {
                continue;
            };
            let track = &project.tracks[t];
            let clip = &track.clips[c];
            // The transition at this clip's start plays over the cut with the
            // previous clip, so it only makes sense when that one comes along.
            let keep_transition = c
                .checked_sub(1)
                .map(|p| &track.clips[p])
                .is_some_and(|prev| prev.end() == clip.start && all.contains(&prev.id));
            let mut copy = clip.clone();
            if !keep_transition {
                copy.transition_in = None;
            }
            clips.push(CopiedClip {
                clip: copy,
                track: track.id,
                kind: track.kind,
                offset: Time::ZERO,
            });
        }
        let earliest = clips
            .iter()
            .map(|c| c.clip.start)
            .min()
            .unwrap_or(Time::ZERO);
        for c in &mut clips {
            c.offset = c.clip.start - earliest;
        }
        Self { clips }
    }
}

impl Project {
    /// Pastes the clipboard so that its earliest clip starts at `at`.
    ///
    /// `lane` is the active lane: the clips copied from one lane are laid onto
    /// it, and clips from other lanes of the same kind keep their distance
    /// from it in lane order. Clips of the other kind (the linked audio of a
    /// video, say) stay on their own lane. Anything already in the way is
    /// overwritten: clips under the paste are removed, clips reaching into it
    /// are trimmed, and one that spans it is split around it. Without a lane
    /// the clips go back where they came from.
    ///
    /// Every clip keeps what it was copied with and its position relative to
    /// the others. Copied groups stay linked to each other but get a new
    /// [`GroupId`], so the paste is independent of the original. Returns the
    /// new clips' ids, in the order they were copied.
    pub fn paste_clips(
        &mut self,
        clipboard: &Clipboard,
        at: Time,
        target: PasteTarget,
    ) -> Result<Vec<ClipId>, ProjectError> {
        if clipboard.is_empty() {
            return Err(ProjectError::InvalidEdit("nothing to paste"));
        }
        let at = at.max(Time::ZERO);
        let backup = self.tracks.clone();
        // Grouped clips keep their link to each other under a fresh id.
        let mut groups: HashMap<GroupId, GroupId> = HashMap::new();
        // Where each source lane ends up, so clips that shared a lane still do.
        let mut lanes: HashMap<TrackId, TrackId> = HashMap::new();
        let mut placed: Vec<(TrackId, Clip)> = Vec::new();
        for copied in clipboard.clips() {
            let mut clip = copied.clip.clone();
            clip.id = ClipId::new();
            clip.start = at + copied.offset;
            clip.group = clip.group.map(|g| *groups.entry(g).or_default());
            let target = match lanes.get(&copied.track) {
                Some(t) => *t,
                None => {
                    let t = self.target_lane(clipboard, copied, target);
                    lanes.insert(copied.track, t);
                    t
                }
            };
            placed.push((target, clip));
        }
        // Everything under the paste gives way first, so clips pasted next to
        // each other do not clear one another.
        for (target, clip) in &placed {
            self.clear_region(*target, clip.start, clip.end());
        }
        let mut pasted = Vec::new();
        for (target, clip) in placed {
            match self.add_clip(target, clip) {
                Ok(id) => pasted.push(id),
                Err(e) => {
                    self.tracks = backup;
                    return Err(e);
                }
            }
        }
        Ok(pasted)
    }

    /// The lane a copied clip is pasted onto. Clips of the active lane's kind
    /// are placed relative to it, keeping the distance they had from the
    /// anchor lane; everything else stays on the lane it came from.
    fn target_lane(
        &mut self,
        clipboard: &Clipboard,
        copied: &CopiedClip,
        target: PasteTarget,
    ) -> TrackId {
        let kind = copied.kind;
        if let Some(active) = target.lane(kind).filter(|id| self.track(*id).is_some())
            && let Some(base) = clipboard.base_track(kind)
        {
            let lanes = self.lanes_of(kind);
            let position = |id: TrackId| {
                self.tracks
                    .iter()
                    .position(|t| t.id == id)
                    .and_then(|i| lanes.iter().position(|&l| l == i))
            };
            // The anchor lane may be gone; then every clip of its kind goes
            // onto the active lane.
            let offset = match (position(base), position(copied.track)) {
                (Some(base), Some(from)) => from as isize - base as isize,
                _ => 0,
            };
            let wanted = position(active).map(|p| p as isize + offset);
            if let Some(i) = wanted
                && let Ok(i) = usize::try_from(i)
                && let Some(&track) = lanes.get(i)
            {
                return self.tracks[track].id;
            }
            // Off the end of the lanes: a new one of the right kind.
            return self.empty_lane(kind);
        }
        match self.track(copied.track) {
            Some(t) => t.id,
            None => self.empty_lane(copied.kind),
        }
    }

    /// Clears `start..end` on a lane so a clip can be laid over it: clips
    /// inside it go, clips reaching into it are trimmed (keeping the rest of
    /// their media where it plays), and one that spans it is split around it.
    fn clear_region(&mut self, track: TrackId, start: Time, end: Time) {
        let Some(i) = self.tracks.iter().position(|t| t.id == track) else {
            return;
        };
        let mut split = Vec::new();
        for clip in &mut self.tracks[i].clips {
            if !clip.overlaps(start, end) {
                continue;
            }
            let (inside_start, inside_end) = (clip.start >= start, clip.end() <= end);
            match (inside_start, inside_end) {
                // Covered: dropped below.
                (true, true) => {}
                // Spans the region: the tail becomes a second clip.
                (false, false) => {
                    let mut tail = clip.clone();
                    tail.id = ClipId::new();
                    tail.skip_start(end - clip.start);
                    tail.cut_keyframes_before_start();
                    tail.duration = clip.end() - end;
                    tail.fade_in = Time::ZERO;
                    // The cut it used to start on is now the paste's edge.
                    tail.transition_in = None;
                    clip.cut_keyframes_after(start);
                    clip.duration = start - clip.start;
                    clip.fade_out = Time::ZERO;
                    split.push(tail);
                }
                // Reaches in from the left: shortened to the paste's start.
                (false, true) => {
                    clip.cut_keyframes_after(start);
                    clip.duration = start - clip.start;
                    clip.fade_out = Time::ZERO;
                }
                // Reaches in from the right: starts at the paste's end.
                (true, false) => {
                    let keep = clip.end() - end;
                    clip.skip_start(end - clip.start);
                    clip.cut_keyframes_before_start();
                    clip.duration = keep;
                    clip.fade_in = Time::ZERO;
                    clip.transition_in = None;
                }
            }
        }
        self.tracks[i]
            .clips
            .retain(|c| !(c.start >= start && c.end() <= end));
        for tail in split {
            // The region was just cleared, so this cannot overlap.
            let _ = self.tracks[i].insert_sorted(tail);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AudioStreamInfo, Clip, Generator, MediaAsset, MediaInfo, MediaKind, Rational, Transform,
        TransitionKind, VideoStreamInfo,
    };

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
                    frame_rate: Rational::new(30, 1),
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

    /// V1 and A1, both empty, with a 10 s video and a 10 s sound to hand.
    fn project() -> (Project, crate::MediaId, crate::MediaId) {
        let mut p = Project::new("t");
        let video = p.add_media(asset(MediaKind::Video, Some(10.0), true));
        let audio = p.add_media(asset(MediaKind::Audio, Some(10.0), false));
        (p, video, audio)
    }

    fn onto(id: TrackId) -> PasteTarget {
        PasteTarget {
            video: Some(id),
            audio: Some(id),
        }
    }

    #[test]
    fn copying_nothing_leaves_the_clipboard_empty_and_paste_fails() {
        let (mut p, _, _) = project();
        let empty = Clipboard::copy_from(&p, &[]);
        assert!(empty.is_empty());
        // A selection of clips that no longer exist copies nothing, too.
        let gone = Clipboard::copy_from(&p, &[ClipId::new()]);
        assert!(gone.is_empty());
        let before = p.clone();
        assert!(matches!(
            p.paste_clips(&empty, s(1.0), PasteTarget::default()),
            Err(ProjectError::InvalidEdit("nothing to paste"))
        ));
        assert_eq!(p, before, "a refused paste changes nothing");
    }

    #[test]
    fn paste_lands_on_the_active_lane_at_the_playhead() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let v2 = p.add_track(TrackKind::Video);
        let mut clip = Clip::new(video, s(1.0), s(2.0), s(2.0));
        clip.transform = Transform {
            x: 0.25,
            rotation: 30.0,
            ..Transform::IDENTITY
        };
        clip.fade_in = s(0.5);
        clip.fade_out = s(0.25);
        clip.audio_detached = true;
        let a = p.add_clip(v1, clip).unwrap();

        // Copied from V1, pasted onto V2: it goes where it was aimed.
        let clipboard = Clipboard::copy_from(&p, &[a]);
        let pasted = p.paste_clips(&clipboard, s(6.0), onto(v2)).unwrap();
        assert_eq!(pasted.len(), 1);
        let (t, c) = p.locate(pasted[0]).unwrap();
        assert_eq!(p.tracks[t].id, v2, "the active lane, not the source lane");
        let new = &p.tracks[t].clips[c];
        let old = p.clip(a).unwrap();
        assert_eq!(new.start, s(6.0), "at the playhead");
        assert_ne!(new.id, old.id);
        assert_eq!(new.media, old.media);
        assert_eq!(new.source_in, s(2.0));
        assert_eq!(new.duration, s(2.0));
        assert_eq!(new.transform, old.transform);
        assert_eq!((new.fade_in, new.fade_out), (s(0.5), s(0.25)));
        assert!(new.audio_detached);
    }

    #[test]
    fn clips_keep_their_spread_across_lanes_relative_to_the_active_one() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let v2 = p.add_track(TrackKind::Video);
        let v3 = p.add_track(TrackKind::Video);
        // a on V1 at 1 s, b on V2 at 5 s: one lane up and 4 s later.
        let a = p
            .add_clip(v1, Clip::new(video, s(1.0), s(0.0), s(2.0)))
            .unwrap();
        let b = p
            .add_clip(v2, Clip::new(video, s(5.0), s(0.0), s(1.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[a, b]);

        // Aimed at V2: a lands there, b keeps its one-lane offset onto V3.
        let pasted = p.paste_clips(&clipboard, s(20.0), onto(v2)).unwrap();
        let (ta, _) = p.locate(pasted[0]).unwrap();
        let (tb, _) = p.locate(pasted[1]).unwrap();
        assert_eq!(p.tracks[ta].id, v2);
        assert_eq!(p.tracks[tb].id, v3);
        assert_eq!(p.clip(pasted[0]).unwrap().start, s(20.0));
        assert_eq!(p.clip(pasted[1]).unwrap().start, s(24.0), "4 s apart");
    }

    #[test]
    fn a_video_and_its_linked_audio_land_on_the_active_lane_of_each_kind() {
        let (mut p, video, _) = project();
        let v2 = p.add_track(TrackKind::Video);
        let a2 = p.add_track(TrackKind::Audio);
        let clips = p.place_media_at(video, s(0.0)).unwrap();
        assert_eq!(clips.len(), 2, "video with sound uses two lanes");
        let group = p.clip(clips[0]).unwrap().group.unwrap();

        // Copying the picture takes the sound along; each goes to the active
        // lane of its own kind.
        let clipboard = Clipboard::copy_from(&p, &[clips[0]]);
        let target = PasteTarget {
            video: Some(v2),
            audio: Some(a2),
        };
        let pasted = p.paste_clips(&clipboard, s(30.0), target).unwrap();
        assert_eq!(pasted.len(), 2);
        let lanes: Vec<TrackId> = pasted
            .iter()
            .map(|id| p.tracks[p.locate(*id).unwrap().0].id)
            .collect();
        assert!(lanes.contains(&v2) && lanes.contains(&a2));
        for id in &pasted {
            assert_eq!(p.clip(*id).unwrap().start, s(30.0));
        }
        // Still linked to each other, but not to the original.
        let groups: Vec<GroupId> = pasted
            .iter()
            .map(|id| p.clip(*id).unwrap().group.expect("still grouped"))
            .collect();
        assert_eq!(groups[0], groups[1]);
        assert_ne!(groups[0], group);
    }

    #[test]
    fn a_paste_overwrites_what_is_already_there() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let v2 = p.add_track(TrackKind::Video);
        let source = p
            .add_clip(v2, Clip::new(video, s(0.0), s(0.0), s(4.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[source]);
        // V1: a clip fully under the paste, one reaching in from each side.
        let left = p
            .add_clip(v1, Clip::new(video, s(8.0), s(0.0), s(3.0)))
            .unwrap();
        let covered = p
            .add_clip(v1, Clip::new(video, s(11.0), s(0.0), s(2.0)))
            .unwrap();
        let right = p
            .add_clip(v1, Clip::new(video, s(13.0), s(1.0), s(3.0)))
            .unwrap();

        // Paste [10,14) over them.
        let pasted = p.paste_clips(&clipboard, s(10.0), onto(v1)).unwrap();
        assert_eq!(p.clip(pasted[0]).unwrap().start, s(10.0));
        assert!(p.clip(covered).is_none(), "the covered clip is gone");
        // The left clip is trimmed back to the paste's start.
        let l = p.clip(left).unwrap();
        assert_eq!((l.start, l.end()), (s(8.0), s(10.0)));
        // The right one starts at the paste's end, and skips the part that
        // was overwritten so the rest of it still plays in place.
        let r = p.clip(right).unwrap();
        assert_eq!((r.start, r.end()), (s(14.0), s(16.0)));
        assert_eq!(r.source_in, s(2.0));
        for track in &p.tracks {
            for w in track.clips.windows(2) {
                assert!(w[0].end() <= w[1].start, "no overlap left");
            }
        }
    }

    #[test]
    fn a_paste_inside_one_long_clip_splits_it_in_two() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let v2 = p.add_track(TrackKind::Video);
        let short = p
            .add_clip(v2, Clip::new(video, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[short]);
        let long = p
            .add_clip(v1, Clip::new(video, s(0.0), s(0.0), s(9.0)))
            .unwrap();

        // Paste [3,5) into the middle of it.
        let pasted = p.paste_clips(&clipboard, s(3.0), onto(v1)).unwrap();
        let i = p.tracks.iter().position(|t| t.id == v1).unwrap();
        assert_eq!(p.tracks[i].clips.len(), 3, "head, paste, tail");
        let head = p.clip(long).unwrap();
        assert_eq!((head.start, head.end()), (s(0.0), s(3.0)));
        assert_eq!(p.clip(pasted[0]).unwrap().start, s(3.0));
        let tail = &p.tracks[i].clips[2];
        assert_eq!((tail.start, tail.end()), (s(5.0), s(9.0)));
        // The tail picks the source up where the paste ends, so the picture
        // continues where it left off.
        assert_eq!(tail.source_in, s(5.0));
    }

    #[test]
    fn clips_pasted_next_to_each_other_do_not_clear_one_another() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let v2 = p.add_track(TrackKind::Video);
        // Two clips that touch: [0,2) and [2,4).
        let a = p
            .add_clip(v2, Clip::new(video, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let b = p
            .add_clip(v2, Clip::new(video, s(2.0), s(2.0), s(2.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[a, b]);
        let pasted = p.paste_clips(&clipboard, s(10.0), onto(v1)).unwrap();
        assert_eq!(pasted.len(), 2, "both survive");
        assert_eq!(p.clip(pasted[0]).unwrap().start, s(10.0));
        assert_eq!(p.clip(pasted[1]).unwrap().start, s(12.0));
    }

    #[test]
    fn a_transition_survives_only_when_both_clips_of_its_cut_are_copied() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let v2 = p.add_track(TrackKind::Video);
        let a = p
            .add_clip(v1, Clip::new(video, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let b = p
            .add_clip(v1, Clip::new(video, s(2.0), s(2.0), s(2.0)))
            .unwrap();
        let mut transition = crate::Transition::new(TransitionKind::Dissolve);
        transition.duration = s(0.5);
        p.set_transitions(&[b], Some(transition)).unwrap();

        // Only the incoming clip: there is no cut to play over, so it is dropped.
        let incoming = Clipboard::copy_from(&p, &[b]);
        assert_eq!(incoming.clips().len(), 1);
        assert!(incoming.clips()[0].clip.transition_in.is_none());

        // Both clips of the cut: the transition comes along.
        let both = Clipboard::copy_from(&p, &[a, b]);
        let kept = both
            .clips()
            .iter()
            .find(|c| c.clip.transition_in.is_some())
            .expect("the transition is kept");
        assert_eq!(kept.clip.transition_in.unwrap().duration, s(0.5));
        let pasted = p.paste_clips(&both, s(20.0), onto(v2)).unwrap();
        let moved = pasted
            .iter()
            .filter_map(|id| p.clip(*id).unwrap().transition_in)
            .count();
        assert_eq!(moved, 1);
    }

    #[test]
    fn without_an_active_lane_clips_go_back_where_they_came_from() {
        let (mut p, _, audio) = project();
        let extra = p.add_track(TrackKind::Audio);
        let sound = p
            .add_clip(extra, Clip::new(audio, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[sound]);
        let pasted = p
            .paste_clips(&clipboard, s(5.0), PasteTarget::default())
            .unwrap();
        let (t, _) = p.locate(pasted[0]).unwrap();
        assert_eq!(p.tracks[t].id, extra, "back onto its own lane");
    }

    #[test]
    fn a_lane_that_is_gone_is_replaced_by_one_of_the_right_kind() {
        let (mut p, _, audio) = project();
        let extra = p.add_track(TrackKind::Audio);
        let sound = p
            .add_clip(extra, Clip::new(audio, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[sound]);
        // Both the source lane and the active lane disappear before the paste.
        p.remove_track(extra).unwrap();
        let pasted = p.paste_clips(&clipboard, s(5.0), onto(extra)).unwrap();
        let (t, _) = p.locate(pasted[0]).unwrap();
        assert_eq!(p.tracks[t].kind, TrackKind::Audio, "sound stays on audio");

        // A generator has no media and belongs on a video lane; aiming it at
        // an audio lane still puts it on video.
        let generator = p.place_generator_at(Generator::SOLID, s(0.0)).unwrap();
        let audio_lane = p
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio)
            .unwrap()
            .id;
        let generators = Clipboard::copy_from(&p, &[generator]);
        let pasted = p
            .paste_clips(&generators, s(40.0), onto(audio_lane))
            .unwrap();
        let (t, _) = p.locate(pasted[0]).unwrap();
        assert_eq!(p.tracks[t].kind, TrackKind::Video);
        assert!(p.clip(pasted[0]).unwrap().generator.is_some());
    }

    #[test]
    fn start_and_span_describe_where_the_copied_clips_sat() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let v2 = p.add_track(TrackKind::Video);
        // [2,4) on V1 and [5,9) on V2: starts at 2 s and reaches 7 s along.
        let a = p
            .add_clip(v1, Clip::new(video, s(2.0), s(0.0), s(2.0)))
            .unwrap();
        let b = p
            .add_clip(v2, Clip::new(video, s(5.0), s(0.0), s(4.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[a, b]);
        assert_eq!(clipboard.start(), s(2.0));
        assert_eq!(clipboard.span(), s(7.0));
        // Pasting a span along from the start puts the copy right behind the
        // original, which is what Duplicate does.
        let behind = clipboard.start() + clipboard.span();
        assert_eq!(behind, s(9.0));

        let empty = Clipboard::default();
        assert_eq!(empty.start(), Time::ZERO);
        assert_eq!(empty.span(), Time::ZERO);
    }

    #[test]
    fn paste_clamps_a_negative_playhead_to_zero() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let a = p
            .add_clip(v1, Clip::new(video, s(4.0), s(0.0), s(1.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[a]);
        let pasted = p
            .paste_clips(&clipboard, Time::from_flicks(-10), onto(v1))
            .unwrap();
        assert_eq!(p.clip(pasted[0]).unwrap().start, Time::ZERO);
    }
}
