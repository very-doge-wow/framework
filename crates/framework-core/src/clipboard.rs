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
    /// length, transform, fades and `audio_detached` flag.
    pub clip: Clip,
    /// The lane the clip was copied from, if that lane still exists.
    pub track: TrackId,
    /// The lane's kind, so a missing lane can be replaced by one of the right kind.
    pub kind: TrackKind,
    /// Offset from the start of the earliest clip in the clipboard.
    pub offset: Time,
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
    /// Every clip keeps what it was copied with and its position relative to
    /// the others. Clips go back onto the lane they came from; a lane that is
    /// gone, does not take the media, or is already occupied at the target is
    /// replaced by an empty lane of the right kind, as dropping media from the
    /// pool does, so a paste never lands on top of an existing clip. Copied
    /// groups stay linked to each other but get a new [`GroupId`], so the
    /// paste is independent of the original. Returns the new clips' ids.
    pub fn paste_clips(
        &mut self,
        clipboard: &Clipboard,
        at: Time,
    ) -> Result<Vec<ClipId>, ProjectError> {
        if clipboard.is_empty() {
            return Err(ProjectError::InvalidEdit("nothing to paste"));
        }
        let at = at.max(Time::ZERO);
        // Grouped clips keep their link to each other under a fresh id.
        let mut groups: HashMap<GroupId, GroupId> = HashMap::new();
        let mut ready: Vec<(usize, TrackId, Clip)> = Vec::new();
        for (i, copied) in clipboard.clips().iter().enumerate() {
            let mut clip = copied.clip.clone();
            clip.id = ClipId::new();
            clip.start = at + copied.offset;
            clip.group = clip.group.map(|g| *groups.entry(g).or_default());
            ready.push((i, copied.track, clip));
        }
        // Clips that shared a lane are placed together, so the lane is chosen
        // for all of them at once and they keep their relative positions. The
        // lanes are handled one after another: each one's clips are inserted
        // before the next lane looks for a free one, so two source lanes never
        // end up with the same substitute.
        let mut sources: Vec<TrackId> = Vec::new();
        for (_, track, _) in &ready {
            if !sources.contains(track) {
                sources.push(*track);
            }
        }
        let backup = self.tracks.clone();
        let mut pasted: Vec<(usize, ClipId)> = Vec::new();
        for source in sources {
            let clips: Vec<(usize, Clip)> = ready
                .iter()
                .filter(|(_, t, _)| *t == source)
                .map(|(i, _, c)| (*i, c.clone()))
                .collect();
            let kind = clipboard.clips()[clips[0].0].kind;
            let target = self.paste_lane(source, kind, &clips);
            for (i, clip) in clips {
                match self.add_clip(target, clip) {
                    Ok(id) => pasted.push((i, id)),
                    Err(e) => {
                        self.tracks = backup;
                        return Err(e);
                    }
                }
            }
        }
        // Back into the order the clips were copied in.
        pasted.sort_by_key(|(i, _)| *i);
        Ok(pasted.into_iter().map(|(_, id)| id).collect())
    }

    /// The lane a set of copied clips from one source lane is pasted onto: the
    /// lane they came from while it still exists, takes them and is free where
    /// all of them land, else an empty lane of the same kind.
    fn paste_lane(&mut self, source: TrackId, kind: TrackKind, clips: &[(usize, Clip)]) -> TrackId {
        let fits = self.track(source).is_some_and(|t| {
            clips.iter().all(|(_, clip)| {
                let accepts = match clip.media.and_then(|m| self.media(m)) {
                    Some(asset) => t.kind.accepts(asset.kind()),
                    // A generator clip has no media and only goes on video lanes.
                    None => t.kind == TrackKind::Video,
                };
                accepts
                    && !t
                        .clips
                        .iter()
                        .any(|c| c.overlaps(clip.start, clip.start + clip.duration))
            })
        });
        if fits {
            return source;
        }
        self.empty_lane(kind)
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

    /// V1 with a 10 s video, A1 with a 10 s sound, both lanes empty.
    fn project() -> (Project, crate::MediaId, crate::MediaId) {
        let mut p = Project::new("t");
        let video = p.add_media(asset(MediaKind::Video, Some(10.0), true));
        let audio = p.add_media(asset(MediaKind::Audio, Some(10.0), false));
        (p, video, audio)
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
            p.paste_clips(&empty, s(1.0)),
            Err(ProjectError::InvalidEdit("nothing to paste"))
        ));
        assert_eq!(p, before, "a refused paste changes nothing");
    }

    #[test]
    fn paste_keeps_relative_positions_lanes_and_every_clip_property() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let v2 = p.add_track(TrackKind::Video);
        // a at [1,3) on V1 with a transform and fades, b at [5,6) on V2:
        // a gap of 2 s between them and a lane apart.
        let mut first = Clip::new(video, s(1.0), s(2.0), s(2.0));
        first.transform = Transform {
            x: 0.25,
            rotation: 30.0,
            ..Transform::IDENTITY
        };
        first.fade_in = s(0.5);
        first.fade_out = s(0.25);
        first.audio_detached = true;
        let a = p.add_clip(v1, first).unwrap();
        let b = p
            .add_clip(v2, Clip::new(video, s(5.0), s(1.0), s(1.0)))
            .unwrap();

        let clipboard = Clipboard::copy_from(&p, &[a, b]);
        assert_eq!(clipboard.clips().len(), 2);
        // Pasting far from the original, where both lanes are free.
        let pasted = p.paste_clips(&clipboard, s(20.0)).unwrap();
        assert_eq!(pasted.len(), 2);

        // The earliest clip starts at the playhead, the other keeps its
        // distance (4 s) and its own lane.
        let (ta, ca) = p.locate(pasted[0]).unwrap();
        let (tb, cb) = p.locate(pasted[1]).unwrap();
        let new_a = &p.tracks[ta].clips[ca];
        let new_b = &p.tracks[tb].clips[cb];
        assert_eq!(new_a.start, s(20.0));
        assert_eq!(new_b.start, s(24.0));
        assert_eq!(p.tracks[ta].id, v1);
        assert_eq!(p.tracks[tb].id, v2);
        // Everything of the original comes along, with a new id.
        let old_a = p.clip(a).unwrap();
        assert_ne!(new_a.id, old_a.id);
        assert_eq!(new_a.media, old_a.media);
        assert_eq!(new_a.source_in, s(2.0));
        assert_eq!(new_a.duration, s(2.0));
        assert_eq!(new_a.transform, old_a.transform);
        assert_eq!((new_a.fade_in, new_a.fade_out), (s(0.5), s(0.25)));
        assert!(new_a.audio_detached);
    }

    #[test]
    fn groups_are_pasted_together_but_get_a_new_group() {
        let (mut p, video, _) = project();
        // A video with its audio on their own lanes, grouped.
        let clips = p.place_media_at(video, s(0.0)).unwrap();
        assert_eq!(clips.len(), 2);
        let group = p.clip(clips[0]).unwrap().group.unwrap();

        // Copying just the picture takes the linked sound along.
        let clipboard = Clipboard::copy_from(&p, &[clips[0]]);
        assert_eq!(clipboard.clips().len(), 2);
        let pasted = p.paste_clips(&clipboard, s(30.0)).unwrap();
        assert_eq!(pasted.len(), 2);

        let groups: Vec<GroupId> = pasted
            .iter()
            .map(|id| p.clip(*id).unwrap().group.expect("still grouped"))
            .collect();
        assert_eq!(groups[0], groups[1], "the paste stays linked to itself");
        assert_ne!(groups[0], group, "but not to the original");
    }

    #[test]
    fn a_transition_survives_only_when_both_clips_of_its_cut_are_copied() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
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
        let pasted = p.paste_clips(&both, s(20.0)).unwrap();
        let moved = pasted
            .iter()
            .filter_map(|id| p.clip(*id).unwrap().transition_in)
            .count();
        assert_eq!(moved, 1);
    }

    #[test]
    fn pasting_onto_a_taken_spot_uses_an_empty_lane_instead_of_overlapping() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let a = p
            .add_clip(v1, Clip::new(video, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[a]);
        let lanes_before = p.tracks.len();

        // Pasting over the original: the spot on V1 is taken, so it goes to
        // another video lane and nothing is pushed or overwritten.
        let pasted = p.paste_clips(&clipboard, s(1.0)).unwrap();
        let (t, _) = p.locate(pasted[0]).unwrap();
        assert_ne!(p.tracks[t].id, v1, "not on top of the original");
        assert_eq!(p.tracks[t].kind, TrackKind::Video);
        assert!(p.tracks.len() > lanes_before, "an empty lane was added");
        assert_eq!(p.clip(a).unwrap().start, s(0.0), "the original stayed put");
        assert_eq!(p.clip(pasted[0]).unwrap().start, s(1.0));
        // Every lane still holds non-overlapping clips.
        for track in &p.tracks {
            for w in track.clips.windows(2) {
                assert!(w[0].end() <= w[1].start, "{:?}", track.id);
            }
        }
    }

    #[test]
    fn a_lane_that_is_gone_or_wrong_is_replaced_by_one_of_the_right_kind() {
        let (mut p, _, audio) = project();
        let extra = p.add_track(TrackKind::Audio);
        let sound = p
            .add_clip(extra, Clip::new(audio, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[sound]);
        // The lane it came from disappears before the paste.
        p.remove_track(extra).unwrap();
        let pasted = p.paste_clips(&clipboard, s(5.0)).unwrap();
        let (t, _) = p.locate(pasted[0]).unwrap();
        assert_eq!(p.tracks[t].kind, TrackKind::Audio, "sound stays on audio");

        // A generator only goes on a video lane, so an audio source lane is
        // replaced even when it still exists.
        let generator = p.place_generator_at(Generator::SOLID, s(0.0)).unwrap();
        let generators = Clipboard::copy_from(&p, &[generator]);
        let pasted = p.paste_clips(&generators, s(40.0)).unwrap();
        let (t, _) = p.locate(pasted[0]).unwrap();
        assert_eq!(p.tracks[t].kind, TrackKind::Video);
        assert!(p.clip(pasted[0]).unwrap().generator.is_some());
    }

    #[test]
    fn clips_from_one_lane_move_together_when_any_of_them_is_in_the_way() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        // Two clips copied from V1, 8 s apart.
        let a = p
            .add_clip(v1, Clip::new(video, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let b = p
            .add_clip(v1, Clip::new(video, s(8.0), s(0.0), s(2.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[a, b]);
        // Something sits where only the *second* pasted clip would land.
        let blocker = p
            .add_clip(v1, Clip::new(video, s(22.0), s(0.0), s(2.0)))
            .unwrap();

        // Pasting at 14 must not fail: the first clip alone would fit on V1,
        // but its partner would hit the blocker, so both go to another lane
        // and keep their 8 s distance.
        let pasted = p.paste_clips(&clipboard, s(14.0)).unwrap();
        assert_eq!(pasted.len(), 2);
        let (ta, _) = p.locate(pasted[0]).unwrap();
        let (tb, _) = p.locate(pasted[1]).unwrap();
        assert_eq!(ta, tb, "clips that shared a lane still share one");
        assert_ne!(p.tracks[ta].id, v1);
        assert_eq!(p.clip(pasted[0]).unwrap().start, s(14.0));
        assert_eq!(p.clip(pasted[1]).unwrap().start, s(22.0));
        assert_eq!(p.clip(blocker).unwrap().start, s(22.0), "untouched");
        for track in &p.tracks {
            for w in track.clips.windows(2) {
                assert!(w[0].end() <= w[1].start);
            }
        }
    }

    #[test]
    fn two_blocked_source_lanes_get_different_substitutes() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let v2 = p.add_track(TrackKind::Video);
        let a = p
            .add_clip(v1, Clip::new(video, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let b = p
            .add_clip(v2, Clip::new(video, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[a, b]);
        // Pasting over both originals: each source lane is taken, so each
        // needs its own empty lane rather than both taking the same one.
        let pasted = p.paste_clips(&clipboard, s(1.0)).unwrap();
        let (ta, _) = p.locate(pasted[0]).unwrap();
        let (tb, _) = p.locate(pasted[1]).unwrap();
        assert_ne!(ta, tb, "the two lanes did not collapse into one");
        for track in &p.tracks {
            for w in track.clips.windows(2) {
                assert!(w[0].end() <= w[1].start);
            }
        }
    }

    #[test]
    fn paste_clamps_a_negative_playhead_to_zero() {
        let (mut p, video, _) = project();
        let v1 = p.tracks[0].id;
        let a = p
            .add_clip(v1, Clip::new(video, s(4.0), s(0.0), s(1.0)))
            .unwrap();
        let clipboard = Clipboard::copy_from(&p, &[a]);
        let pasted = p.paste_clips(&clipboard, Time::from_flicks(-10)).unwrap();
        assert_eq!(p.clip(pasted[0]).unwrap().start, Time::ZERO);
    }
}
