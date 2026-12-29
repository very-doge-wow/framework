use framework_core::{
    Animated, Clip, ClipId, Clipboard, Effect, EffectId, EffectKind, ExportProfile, Generator,
    MAX_GAIN_DB, MIN_GAIN_DB, MediaAsset, MediaId, Owner, Param, PasteTarget, Project,
    ProjectError, ProjectSettings, SaveMode, Time, TrackId, TrackKind, Transform, Transition,
    TransitionKind, edit::DurationLimit,
};
use std::path::{Path, PathBuf};

pub const MIN_ZOOM: f32 = 0.01;
pub const MAX_ZOOM: f32 = 2000.0;
/// Zoom factor of one zoom-in/zoom-out step (buttons and shortcuts).
pub const ZOOM_STEP: f32 = 1.25;
/// Number of undo steps kept.
pub const HISTORY: usize = 200;

/// Compact ruler label: `m:ss`, with tenths when the step is below a second.
pub fn ruler_label(t: Time, step: f64) -> String {
    let secs = t.as_seconds().max(0.0);
    let whole = secs.floor() as u64;
    let (h, m, s) = (whole / 3600, (whole / 60) % 60, whole % 60);
    let base = if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    };
    if step < 1.0 {
        format!(
            "{base}.{}",
            ((secs - secs.floor()) * 10.0).round() as u64 % 10
        )
    } else {
        base
    }
}

/// All editor state that is independent of the GUI toolkit.
pub struct EditorState {
    pub project: Project,
    pub project_path: Option<PathBuf>,
    pub playhead: Time,
    /// Timeline zoom in pixels per second.
    pub zoom: f32,
    /// Timeline horizontal scroll offset in seconds.
    pub scroll: f64,
    pub selected_media: Option<MediaId>,
    /// Selected clips (clips grouped with them are edited along).
    pub selected_clips: Vec<ClipId>,
    /// The transition selected on the timeline, by its incoming clip.
    pub selected_transition: Option<ClipId>,
    /// The lanes a paste is laid onto: the video and the audio lane clicked
    /// last, so a copied video and its linked audio both have a target.
    pub active_lanes: PasteTarget,
    /// The lane of either kind that became active last.
    last_active_lane: Option<TrackId>,
    /// The type "Add default transition" adds, and the length of every new
    /// transition. Belongs to the user, not to the project.
    pub default_transition: Transition,
    pub status: String,
    pub dirty: bool,
    pub profiles: Vec<ExportProfile>,
    /// Index into `profiles` of the chosen preset; `None` once settings were edited.
    pub export_profile: Option<usize>,
    /// Settings used for the next export (a copy of the preset, possibly edited).
    pub export_settings: ExportProfile,
    pub export_path: String,
    /// Clips copied or cut from the timeline, pasted at the playhead.
    clipboard: Clipboard,
    undo_stack: Vec<Project>,
    redo_stack: Vec<Project>,
    /// Project before an ongoing drag, committed as one undo step when it ends.
    gesture: Option<Project>,
    /// The playhead when the ongoing drag started.
    gesture_playhead: Time,
}

impl Default for EditorState {
    fn default() -> Self {
        Self::new(Project::default())
    }
}

impl EditorState {
    pub fn new(project: Project) -> Self {
        let mut state = Self {
            project,
            project_path: None,
            playhead: Time::ZERO,
            zoom: 80.0,
            scroll: 0.0,
            selected_media: None,
            selected_clips: Vec::new(),
            selected_transition: None,
            active_lanes: PasteTarget::default(),
            last_active_lane: None,
            default_transition: Transition::new(TransitionKind::Dissolve),
            status: "Ready".into(),
            dirty: false,
            export_settings: ExportProfile::builtin()[0].clone(),
            profiles: ExportProfile::builtin(),
            export_profile: Some(0),
            export_path: "export.mp4".into(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            clipboard: Clipboard::default(),
            gesture: None,
            gesture_playhead: Time::ZERO,
        };
        state.follow_project_picture();
        state
    }

    pub fn title(&self) -> String {
        let name = self
            .project_path
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.project.name.clone());
        format!("{}{} — Framework", name, if self.dirty { " •" } else { "" })
    }

    /// Probes and adds media files to the bin. Returns the number imported.
    pub fn import(&mut self, paths: &[PathBuf]) -> usize {
        let mut imported = 0;
        let mut errors = Vec::new();
        for path in paths {
            match framework_media::probe(path) {
                Ok(info) => {
                    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
                    let id = self.project.add_media(MediaAsset::new(path, info));
                    self.selected_media = Some(id);
                    imported += 1;
                }
                Err(e) => errors.push(e.to_string()),
            }
        }
        if imported > 0 {
            self.dirty = true;
        }
        self.status = match errors.first() {
            Some(e) => format!("Imported {imported} file(s); error: {e}"),
            None => format!("Imported {imported} file(s)"),
        };
        imported
    }

    /// Places the selected media at the playhead on the first empty lane of
    /// its kind; video with audio also gets an empty audio lane, grouped.
    pub fn append_selected_media(&mut self) -> Option<ClipId> {
        let id = self.selected_media?;
        let at = self.playhead;
        let clips = self.edit("Added clip to timeline", |p| p.place_media_at(id, at))?;
        self.selected_clips = clips.clone();
        clips.first().copied()
    }

    /// Adds a generator clip at the playhead on the first empty video lane.
    pub fn add_generator(&mut self, generator: Generator) -> Option<ClipId> {
        let at = self.playhead;
        let id = self.edit("Added generator", |p| p.place_generator_at(generator, at))?;
        self.selected_clips = vec![id];
        self.selected_transition = None;
        Some(id)
    }

    /// Adds a generator clip at `start` on `lane` (a drop onto the timeline).
    /// Where the lane is not a free video lane the clip goes on an empty one.
    pub fn add_generator_at(
        &mut self,
        generator: Generator,
        lane: Option<TrackId>,
        start: Time,
    ) -> Option<ClipId> {
        let start = start.max(Time::ZERO);
        let id = self.edit("Added generator", |p| {
            let duration = Time::from_seconds(Generator::DEFAULT_DURATION_SECONDS);
            let clip = Clip::generated(generator.clamped(), start, duration);
            // A failed `add_clip` leaves the project untouched.
            match lane.and_then(|lane| p.add_clip(lane, clip).ok()) {
                Some(id) => Ok(id),
                None => p.place_generator_at(generator, start),
            }
        })?;
        self.selected_clips = vec![id];
        self.selected_transition = None;
        Some(id)
    }

    /// The selected clips that are generators.
    pub fn selected_generators(&self) -> Vec<ClipId> {
        self.selected_clips
            .iter()
            .copied()
            .filter(|id| {
                self.project
                    .clip(*id)
                    .is_some_and(|c| c.generator.is_some())
            })
            .collect()
    }

    /// Applies `f` to the generator of every clip in `ids`, without an undo
    /// step: callers wrap it in a gesture. Returns whether anything changed.
    pub fn update_generators(&mut self, ids: &[ClipId], f: impl Fn(&mut Generator)) -> bool {
        let near = self.keyframe_tolerance();
        let mut changed = false;
        for &id in ids {
            let Some(at) = self.project.clip(id).map(|c| self.edit_time(c)) else {
                continue;
            };
            if let Ok(clip) = self.project.clip_mut(id) {
                let before = clip.clone();
                clip.update_generator_at(at, near, &f);
                changed |= *clip != before;
            }
        }
        self.dirty |= changed;
        changed
    }

    /// Applies `f` as one undoable step. On error the project is left
    /// unchanged and the error is shown in the status bar.
    pub fn edit<R>(
        &mut self,
        label: &str,
        f: impl FnOnce(&mut Project) -> Result<R, ProjectError>,
    ) -> Option<R> {
        let before = self.project.clone();
        match f(&mut self.project) {
            Ok(r) => {
                if self.project != before {
                    self.push_undo(before);
                    self.status = label.into();
                    self.prune_selection();
                }
                Some(r)
            }
            Err(e) => {
                self.project = before;
                self.status = e.to_string();
                None
            }
        }
    }

    fn push_undo(&mut self, before: Project) {
        self.undo_stack.push(before);
        if self.undo_stack.len() > HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.dirty = true;
    }

    /// Starts a drag; the changes until [`Self::end_gesture`] form one undo step.
    pub fn begin_gesture(&mut self) {
        if self.gesture.is_none() {
            self.gesture = Some(self.project.clone());
            self.gesture_playhead = self.playhead;
        }
    }

    /// The project as it was when the ongoing drag started.
    pub fn gesture_start(&self) -> Option<&Project> {
        self.gesture.as_ref()
    }

    pub fn end_gesture(&mut self, label: &str) {
        if let Some(before) = self.gesture.take()
            && before != self.project
        {
            self.push_undo(before);
            self.status = label.into();
        }
    }

    // Undo and redo restore the timeline (tracks) only: the media bin and
    // where media is stored (e.g. embedded by Collect and save) stay current.

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Number of undo steps on the stack, to check that an edit recorded one.
    #[cfg(test)]
    pub(crate) fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn undo(&mut self) -> bool {
        let Some(mut previous) = self.undo_stack.pop() else {
            return false;
        };
        std::mem::swap(&mut self.project.tracks, &mut previous.tracks);
        self.redo_stack.push(previous);
        self.after_history_step("Undo");
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(mut next) = self.redo_stack.pop() else {
            return false;
        };
        std::mem::swap(&mut self.project.tracks, &mut next.tracks);
        self.undo_stack.push(next);
        self.after_history_step("Redo");
        true
    }

    /// Selected clips on video lanes, which have a picture to transform.
    pub fn selected_visuals(&self) -> Vec<ClipId> {
        let project = &self.project;
        self.selected_clips
            .iter()
            .copied()
            .filter(|&id| {
                project
                    .locate(id)
                    .is_some_and(|(t, _)| project.tracks[t].kind == TrackKind::Video)
            })
            .collect()
    }

    /// Applies `f` to the transform of every clip in `ids`, without an undo
    /// step: callers wrap it in a gesture. Returns whether anything changed.
    pub fn update_transforms(&mut self, ids: &[ClipId], f: impl Fn(&mut Transform)) -> bool {
        let mut changed = false;
        let near = self.keyframe_tolerance();
        for &id in ids {
            if let Some((t, c)) = self.project.locate(id) {
                let at = self.edit_time(&self.project.tracks[t].clips[c]);
                let clip = &mut self.project.tracks[t].clips[c];
                let current = clip.transform_at(at);
                let mut next = current;
                f(&mut next);
                let next = next.clamped();
                changed |= next != current;
                if !Param::TRANSFORM.iter().any(|p| clip.is_animated(*p)) {
                    clip.transform = next;
                    continue;
                }
                for param in Param::TRANSFORM {
                    if let (Some(from), Some(to)) = (param.of(&current), param.of(&next))
                        // The height is a product, so its last bits may differ.
                        && (from - to).abs() > 1e-9
                    {
                        clip.set_value_at(param, at, to, near);
                    }
                }
            }
        }
        if changed {
            self.dirty = true;
        }
        changed
    }

    /// Sets the transform back and removes its keyframes, without an undo step
    /// like [`Self::update_transforms`].
    pub fn reset_transform(&mut self, id: ClipId) -> bool {
        let Ok(clip) = self.project.clip_mut(id) else {
            return false;
        };
        let before = clip.clone();
        for param in Param::TRANSFORM {
            clip.remove_keyframes(param, clip.start);
        }
        clip.transform = Transform::IDENTITY;
        let changed = *clip != before;
        self.dirty |= changed;
        changed
    }

    /// The time at which the settings of `clip` are shown and changed: the
    /// playhead, or the first or last frame of the clip beside it. It stays the same
    /// during a drag, also when the project is playing.
    pub fn edit_time(&self, clip: &dyn Animated) -> Time {
        let playhead = match self.gesture {
            Some(_) => self.gesture_playhead,
            None => self.playhead,
        };
        if playhead < clip.end_time() {
            return playhead.max(clip.start_time());
        }
        // The clip may end between two frames.
        let rate = self.project.settings.frame_rate;
        let before_end = clip.end_time() - Time::from_flicks(1);
        Time::from_frames(before_end.to_frames_floor(rate), rate).max(clip.start_time())
    }

    /// Keyframes closer than this are on the same frame.
    pub fn keyframe_tolerance(&self) -> Time {
        Time::from_flicks(self.min_clip_length().flicks() / 2)
    }

    /// Changes a clip or the effects of a lane as an undo step.
    pub fn edit_owner(&mut self, label: &str, owner: Owner, f: impl FnOnce(&mut dyn Animated)) {
        self.edit(label, |p| {
            p.animated_mut(owner).map(f);
            Ok(())
        });
    }

    /// Changes several as an undo step; `f` also gets the time shown of each.
    fn edit_owners_at(
        &mut self,
        label: &str,
        owners: &[impl Into<Owner> + Copy],
        f: impl Fn(&mut dyn Animated, Time),
    ) {
        let owners = owners.iter().map(|o| (*o).into());
        let times: Vec<_> = owners
            .filter_map(|o| Some((o, self.edit_time(self.project.animated(o)?))))
            .collect();
        self.edit(label, |p| {
            for (owner, t) in times {
                if let Some(of) = p.animated_mut(owner) {
                    f(of, t);
                }
            }
            Ok(())
        });
    }

    /// Adds keyframes at the playhead with the values shown there.
    pub fn add_keyframes(&mut self, ids: &[impl Into<Owner> + Copy], params: &[Param]) {
        let near = self.keyframe_tolerance();
        self.edit_owners_at("Added keyframe", ids, |clip, t| {
            for param in params {
                clip.add_keyframe(*param, t, near);
            }
        });
    }

    pub fn remove_keyframes_at_playhead(
        &mut self,
        ids: &[impl Into<Owner> + Copy],
        params: &[Param],
    ) {
        let near = self.keyframe_tolerance();
        self.edit_owners_at("Removed keyframe", ids, |clip, t| {
            for param in params {
                let key = clip
                    .keyframes()
                    .index_near(*param, t - clip.start_time(), near);
                if let Some(index) = key {
                    clip.remove_keyframe(*param, index);
                }
            }
        });
    }

    /// Removes all keyframes of some settings, which keep the values shown.
    pub fn remove_keyframes_of(&mut self, ids: &[impl Into<Owner> + Copy], params: &[Param]) {
        self.edit_owners_at("Removed keyframes", ids, |clip, t| {
            for param in params {
                clip.remove_keyframes(*param, t);
            }
        });
    }

    /// Removes the keyframes of all settings, of the selected clips or of the
    /// whole project.
    pub fn remove_all_keyframes(&mut self, everywhere: bool) {
        let clips = self.project.tracks.iter().flat_map(|t| &t.clips);
        let clips = clips
            .filter(|c| everywhere || self.selected_clips.contains(&c.id))
            .filter(|c| !c.keyframes.is_empty())
            .map(|c| Owner::Clip(c.id));
        let lanes = self.project.tracks.iter();
        let lanes = lanes.filter(|t| everywhere && !t.keyframes.is_empty());
        let ids: Vec<Owner> = clips.chain(lanes.map(|t| Owner::Lane(t.id))).collect();
        if ids.is_empty() {
            self.status = "There are no keyframes to remove".into();
            return;
        }
        self.edit_owners_at("Removed all keyframes", &ids, |of, t| {
            of.remove_all_keyframes(t)
        });
    }

    /// The clips that play the sound of the selected ones: a video whose audio
    /// is on its own lane stands for the audio clip it is grouped with.
    pub fn selected_audible(&self) -> Vec<ClipId> {
        let project = &self.project;
        let mut audible: Vec<ClipId> = Vec::new();
        for clip in self
            .selected_clips
            .iter()
            .filter_map(|id| project.clip(*id))
        {
            // The same media may be in the group more than once. The sound that
            // is in sync belongs to the picture; one that was shifted is only
            // meant when there is no such clip.
            let mut linked: Vec<_> = project
                .tracks
                .iter()
                .flat_map(|t| &t.clips)
                .filter(|c| {
                    clip.audio_detached
                        && clip.group.is_some()
                        && c.group == clip.group
                        && c.media == clip.media
                        && c.overlaps(clip.start, clip.end())
                        && project.sound_of(c).is_some()
                })
                .collect();
            let in_sync = |c: &&Clip| clip.source_time(c.start) == c.source_in;
            if linked.iter().any(in_sync) {
                linked.retain(in_sync);
            }
            for c in std::iter::once(clip).chain(linked) {
                if project.sound_of(c).is_some() && !audible.contains(&c.id) {
                    audible.push(c.id);
                }
            }
        }
        audible
    }

    /// Sets the volume of clips, without an undo step like [`Self::update_transforms`].
    pub fn set_clip_volume(&mut self, ids: &[ClipId], db: f64) -> bool {
        self.set_value(ids, Param::Volume, db)
    }

    /// Sets a setting at the playhead, without an undo step like
    /// [`Self::update_transforms`]. Those that do not have it stay the same.
    pub fn set_value(
        &mut self,
        owners: &[impl Into<Owner> + Copy],
        param: Param,
        value: f64,
    ) -> bool {
        let value = param.limit(value);
        let mut changed = false;
        let near = self.keyframe_tolerance();
        for &owner in owners {
            let owner = owner.into();
            let of = self.project.animated(owner);
            let Some(of) = of.filter(|o| o.has_setting(param)) else {
                continue;
            };
            let at = self.edit_time(of);
            changed |= of.value_at(param, at) != value;
            if let Some(of) = self.project.animated_mut(owner) {
                of.set_value_at(param, at, value, near);
            }
        }
        self.dirty |= changed;
        changed
    }

    /// Adds an effect to each of `owners`, with settings that are changed together.
    pub fn add_effect(&mut self, owners: &[Owner], kind: EffectKind) {
        let effect = Effect::new(kind);
        let label = format!("Added {}", kind.label());
        self.edit_owners_at(&label, owners, |of, _| {
            of.effects_mut().push(effect.clone())
        });
    }

    pub fn remove_effect(&mut self, owners: &[Owner], id: EffectId) {
        self.edit_owners_at("Removed effect", owners, |of, _| of.remove_effect(id));
    }

    /// Moves an effect one place, `up` to be applied earlier.
    pub fn move_effect(&mut self, owners: &[Owner], id: EffectId, up: bool) {
        self.edit_owners_at("Moved effect", owners, |of, _| of.move_effect(id, up));
    }

    /// Sets the volume of a lane, without an undo step like [`Self::update_transforms`].
    pub fn set_lane_volume(&mut self, id: TrackId, db: f64) -> bool {
        let db = db.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
        let Some(track) = self.project.tracks.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        let changed = track.gain_db != db;
        track.gain_db = db;
        self.dirty |= changed;
        changed
    }

    /// Drops selected clips that no longer exist.
    fn prune_selection(&mut self) {
        let project = &self.project;
        self.selected_clips.retain(|c| project.clip(*c).is_some());
        if let Some(id) = self.selected_transition
            && project.clip(id).and_then(|c| c.transition_in).is_none()
        {
            self.selected_transition = None;
        }
    }

    fn after_history_step(&mut self, label: &str) {
        self.prune_selection();
        self.dirty = true;
        self.status = label.into();
    }

    /// Makes a lane the active one of its kind (the target of a paste).
    pub fn set_active_lane(&mut self, id: TrackId) {
        match self.project.track(id).map(|t| t.kind) {
            Some(TrackKind::Video) => self.active_lanes.video = Some(id),
            Some(TrackKind::Audio) => self.active_lanes.audio = Some(id),
            None => return,
        }
        self.last_active_lane = Some(id);
    }

    /// The lane that became active last, if it still exists.
    pub fn last_active_lane(&self) -> Option<TrackId> {
        self.last_active_lane
            .filter(|&id| self.project.track(id).is_some())
    }

    /// Names a lane; an empty name leaves the lane as it is.
    pub fn rename_lane(&mut self, id: TrackId, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.edit("Renamed lane", |p| {
            if let Some(t) = p.tracks.iter_mut().find(|t| t.id == id) {
                t.name = name.to_owned();
            }
            Ok(())
        });
    }

    /// Selects a clip; `additive` toggles it in the current selection.
    /// The clip's lane becomes the active one.
    pub fn select_clip(&mut self, id: ClipId, additive: bool) {
        self.selected_transition = None;
        if let Some((t, _)) = self.project.locate(id) {
            self.set_active_lane(self.project.tracks[t].id);
        }
        if !additive {
            self.selected_clips = vec![id];
        } else if let Some(i) = self.selected_clips.iter().position(|c| *c == id) {
            self.selected_clips.remove(i);
        } else {
            self.selected_clips.push(id);
        }
    }

    /// Adds every clip grouped with a selected one to the selection.
    pub fn select_groups(&mut self) {
        self.selected_clips = self.project.with_groups(&self.selected_clips);
    }

    pub fn select_all(&mut self) {
        self.selected_transition = None;
        self.selected_clips = self
            .project
            .tracks
            .iter()
            .flat_map(|t| &t.clips)
            .map(|c| c.id)
            .collect();
    }

    /// Selected clips (with their groups) under the playhead; without a
    /// selection, all clips under the playhead.
    fn clips_at_playhead(&self) -> Vec<ClipId> {
        let t = self.playhead;
        let under = |id: &ClipId| self.project.clip(*id).is_some_and(|c| c.contains(t));
        let selected: Vec<ClipId> = self
            .project
            .with_groups(&self.selected_clips)
            .into_iter()
            .filter(under)
            .collect();
        if !self.selected_clips.is_empty() {
            return selected;
        }
        let all: Vec<ClipId> = self
            .project
            .tracks
            .iter()
            .flat_map(|tr| &tr.clips)
            .map(|c| c.id)
            .filter(under)
            .collect();
        self.project
            .with_groups(&all)
            .into_iter()
            .filter(under)
            .collect()
    }

    /// Cuts the clips under the playhead (see [`Self::clips_at_playhead`]).
    pub fn split_at_playhead(&mut self) -> bool {
        let ids = self.clips_at_playhead();
        let t = self.playhead;
        self.edit("Split", |p| {
            let created = p.split_clips(&ids, t);
            if created.is_empty() {
                Err(ProjectError::InvalidEdit("no clip under the playhead"))
            } else {
                Ok(())
            }
        })
        .is_some()
    }

    /// Trims the start (`start`) or end of the clips under the playhead to it.
    /// Fades the selected clips under the playhead in (`true`) up to the
    /// playhead, or out from it, as one undo step. Without a selection, every
    /// clip under the playhead. Grouped clips are not faded along.
    pub fn fade_to_playhead(&mut self, fade_in: bool) -> bool {
        let t = self.playhead;
        let ids: Vec<ClipId> = if self.selected_clips.is_empty() {
            let all = self.project.tracks.iter().flat_map(|tr| &tr.clips);
            all.map(|c| c.id).collect()
        } else {
            self.selected_clips.clone()
        };
        let ids: Vec<ClipId> = ids
            .into_iter()
            .filter(|id| self.project.clip(*id).is_some_and(|c| c.contains(t)))
            .collect();
        let label = if fade_in { "Faded in" } else { "Faded out" };
        self.edit(label, |p| {
            if ids.is_empty() {
                return Err(ProjectError::InvalidEdit("no clip under the playhead"));
            }
            for id in &ids {
                let clip = p.clip(*id).ok_or(ProjectError::UnknownClip(*id))?;
                let (to_start, to_end) = (t - clip.start, clip.end() - t);
                p.set_fades(
                    &[*id],
                    fade_in.then_some(to_start),
                    (!fade_in).then_some(to_end),
                )?;
            }
            Ok(())
        })
        .is_some()
    }

    /// Cuts a transition command applies to, by incoming clip: the selected
    /// transition; otherwise per lane the cut nearest the playhead that
    /// touches a selected clip; with nothing selected, the cuts nearest the
    /// playhead.
    fn transition_targets(&self) -> Vec<ClipId> {
        if let Some(id) = self.selected_transition {
            return vec![id];
        }
        let selected = &self.selected_clips;
        let mut best: Vec<(f64, ClipId)> = self
            .project
            .tracks
            .iter()
            .filter_map(|track| {
                track
                    .clips
                    .windows(2)
                    .filter(|w| w[0].end() == w[1].start)
                    .filter(|w| {
                        selected.is_empty()
                            || selected.contains(&w[0].id)
                            || selected.contains(&w[1].id)
                    })
                    .map(|w| ((w[1].start - self.playhead).as_seconds().abs(), w[1].id))
                    .min_by(|a, b| a.0.total_cmp(&b.0))
            })
            .collect();
        if selected.is_empty() {
            let nearest = best.iter().map(|b| b.0).fold(f64::INFINITY, f64::min);
            best.retain(|b| b.0 <= nearest + 1e-9);
        }
        best.into_iter().map(|b| b.1).collect()
    }

    /// Adds a transition of `kind` (see [`Self::transition_targets`]); an
    /// existing transition there changes type and keeps its duration.
    pub fn add_transition(&mut self, kind: TransitionKind) -> bool {
        let ids = self.transition_targets();
        self.put_transition(ids, kind)
    }

    /// Adds the default transition (see [`Self::transition_targets`]).
    pub fn add_default_transition(&mut self) -> bool {
        self.add_transition(self.default_transition.kind)
    }

    /// Sets the default transition; its duration is kept within what the
    /// inspector offers.
    pub fn set_default_transition(&mut self, mut transition: Transition) {
        transition.duration = transition
            .duration
            .max(Time::ZERO)
            .min(Transition::MAX_DURATION);
        self.default_transition = transition;
    }

    /// Adds a transition of `kind` at the start of clip `id` (a drop onto its cut).
    pub fn add_transition_at(&mut self, id: ClipId, kind: TransitionKind) -> bool {
        self.put_transition(vec![id], kind)
    }

    fn put_transition(&mut self, ids: Vec<ClipId>, kind: TransitionKind) -> bool {
        let default_duration = self.default_transition.duration;
        let added = self
            .edit("Added transition", |p| {
                if ids.is_empty() {
                    return Err(ProjectError::InvalidEdit("no cut between touching clips"));
                }
                for id in &ids {
                    let mut transition = Transition::new(kind);
                    transition.duration = default_duration;
                    if let Some(old) = p.clip(*id).and_then(|c| c.transition_in) {
                        transition.duration = old.duration;
                    }
                    p.set_transitions(&[*id], Some(transition))?;
                }
                Ok(())
            })
            .is_some();
        if added {
            self.selected_transition = ids.first().copied();
        }
        added
    }

    /// Removes the selected transition, or those at either end of the selected clips.
    pub fn remove_transitions(&mut self) -> bool {
        let ids: Vec<ClipId> = match self.selected_transition {
            Some(id) => vec![id],
            None => self
                .project
                .tracks
                .iter()
                .flat_map(|t| t.clips.windows(2))
                .filter(|w| w[1].transition_in.is_some())
                .filter(|w| {
                    self.selected_clips.contains(&w[0].id) || self.selected_clips.contains(&w[1].id)
                })
                .map(|w| w[1].id)
                .collect(),
        };
        let removed = self
            .edit("Removed transitions", |p| {
                if ids.is_empty() {
                    return Err(ProjectError::InvalidEdit("no transition selected"));
                }
                p.set_transitions(&ids, None)
            })
            .is_some();
        if removed {
            self.selected_transition = None;
        }
        removed
    }

    /// Changes the transition at the start of clip `id` in place; undo is up
    /// to the caller's gesture. Returns whether anything changed.
    pub fn update_transition(&mut self, id: ClipId, f: impl FnOnce(&mut Transition)) -> bool {
        let Some((t, c)) = self.project.locate(id) else {
            return false;
        };
        let clip = &mut self.project.tracks[t].clips[c];
        let Some(mut next) = clip.transition_in else {
            return false;
        };
        f(&mut next);
        next.duration = next.duration.max(Time::ZERO);
        let changed = clip.transition_in != Some(next);
        clip.transition_in = Some(next);
        if changed {
            self.dirty = true;
        }
        changed
    }

    /// Removes the fades of the selected clips.
    pub fn remove_fades(&mut self) -> bool {
        let ids = self.selected_clips.clone();
        self.edit("Removed fades", |p| {
            p.set_fades(&ids, Some(Time::ZERO), Some(Time::ZERO))
        })
        .is_some()
    }

    pub fn trim_to_playhead(&mut self, start: bool) -> bool {
        let ids = self.clips_at_playhead();
        let (t, min) = (self.playhead, self.min_clip_length());
        let label = if start {
            "Trimmed start"
        } else {
            "Trimmed end"
        };
        self.edit(label, |p| {
            if ids.is_empty() {
                return Err(ProjectError::InvalidEdit("no clip under the playhead"));
            }
            // Group members follow the first trimmed clip of their group.
            let mut groups = std::collections::HashSet::new();
            for id in &ids {
                if let Some(group) = p.clip(*id).and_then(|c| c.group)
                    && !groups.insert(group)
                {
                    continue;
                }
                if start {
                    p.trim_start(*id, t, min)?;
                } else {
                    p.trim_end(*id, t, min)?;
                }
            }
            Ok(())
        })
        .is_some()
    }

    /// Gives these clips and those grouped with them the same duration, as far
    /// as their source media and the next clip allow.
    pub fn set_clip_durations(&mut self, ids: &[ClipId], duration: Time) -> bool {
        let min = self.min_clip_length();
        let Some(sets) = self.edit("Set clip duration", |p| {
            p.set_clip_durations(ids, duration, min)
        }) else {
            return false;
        };
        let limited: Vec<_> = sets.iter().filter(|s| s.limit.is_some()).collect();
        let reasons: Vec<&str> = [
            (DurationLimit::SourceEnd, "the source media ends there"),
            (DurationLimit::NextClip, "the next clip starts there"),
        ]
        .into_iter()
        .filter(|(limit, _)| limited.iter().any(|s| s.limit == Some(*limit)))
        .map(|(_, reason)| reason)
        .collect();
        let reasons = reasons.join(" or ");
        match (&limited[..], sets.len()) {
            ([], _) => {}
            ([only], 1) => {
                let rate = self.project.settings.frame_rate;
                let length = crate::playback::timecode(only.duration, rate);
                self.status = format!("Longest possible duration is {length}: {reasons}");
            }
            (_, total) => {
                self.status = format!(
                    "{} of {total} got their longest possible duration: {reasons}",
                    limited.len()
                );
            }
        }
        true
    }

    /// Shortest clip a trim can leave: one frame.
    pub fn min_clip_length(&self) -> Time {
        self.project.settings.frame_rate.frame_duration()
    }

    /// Deletes the selected clips; `ripple` closes the gaps.
    pub fn delete_selection(&mut self, ripple: bool) -> bool {
        let ids = self.selected_clips.clone();
        let label = if ripple { "Ripple delete" } else { "Deleted" };
        self.edit(label, |p| match p.remove_clips(&ids, ripple)? {
            0 => Err(ProjectError::InvalidEdit("nothing selected")),
            _ => Ok(()),
        })
        .is_some()
    }

    /// Copies the selected clips (with their groups) to the clipboard.
    /// Returns how many clips were copied.
    pub fn copy_selection(&mut self) -> usize {
        let clipboard = Clipboard::copy_from(&self.project, &self.selected_clips);
        let n = clipboard.clips().len();
        if n == 0 {
            self.status = "Nothing selected to copy".into();
            return 0;
        }
        self.clipboard = clipboard;
        self.status = format!("Copied {n} clip(s)");
        n
    }

    /// Copies the selected clips and deletes them, as one undo step.
    pub fn cut_selection(&mut self) -> bool {
        if self.copy_selection() == 0 {
            self.status = "Nothing selected to cut".into();
            return false;
        }
        let ids = self.selected_clips.clone();
        self.edit("Cut", |p| match p.remove_clips(&ids, false)? {
            0 => Err(ProjectError::InvalidEdit("nothing selected")),
            _ => Ok(()),
        })
        .is_some()
    }

    /// Pastes the clipboard at the playhead as one undo step; the pasted
    /// clips become the selection.
    pub fn paste(&mut self) -> bool {
        if self.clipboard.is_empty() {
            self.status = "Nothing to paste".into();
            return false;
        }
        let clipboard = std::mem::take(&mut self.clipboard);
        let at = self.playhead;
        let lanes = self.active_lanes;
        let pasted = self.edit("Pasted", |p| p.paste_clips(&clipboard, at, lanes));
        self.clipboard = clipboard;
        match pasted {
            Some(ids) => {
                self.selected_clips = ids;
                self.selected_transition = None;
                true
            }
            None => false,
        }
    }

    /// Duplicates the selected clips, placing the copies directly behind the
    /// originals on their own lanes, as one undo step. The copies become the
    /// selection. The clipboard is left alone, so a duplicate does not throw
    /// away what was copied earlier.
    pub fn duplicate_selection(&mut self) -> bool {
        let clipboard = Clipboard::copy_from(&self.project, &self.selected_clips);
        if clipboard.is_empty() {
            self.status = "Nothing selected to duplicate".into();
            return false;
        }
        // The copies start where the originals end, so they sit right behind
        // them without a gap.
        let at = clipboard.start() + clipboard.span();
        // Onto the lanes they came from, not the active one.
        let pasted = self.edit("Duplicated", |p| {
            p.paste_clips(&clipboard, at, PasteTarget::default())
        });
        match pasted {
            Some(ids) => {
                self.selected_clips = ids;
                self.selected_transition = None;
                true
            }
            None => false,
        }
    }

    /// Whether there is anything on the clipboard to paste.
    pub fn can_paste(&self) -> bool {
        !self.clipboard.is_empty()
    }

    /// Deletes only the selected clips, keeping the rest of their groups.
    pub fn delete_selected_only(&mut self) -> bool {
        let ids = self.selected_clips.clone();
        self.edit("Deleted clip", |p| {
            match p.remove_single_clips(&ids, false)? {
                0 => Err(ProjectError::InvalidEdit("nothing selected")),
                _ => Ok(()),
            }
        })
        .is_some()
    }

    /// Takes the selected clips out of their groups.
    pub fn remove_selection_from_group(&mut self) -> bool {
        let ids = self.selected_clips.clone();
        self.edit("Removed from group", |p| match p.remove_from_group(&ids) {
            0 => Err(ProjectError::InvalidEdit("the selection is not grouped")),
            _ => Ok(()),
        })
        .is_some()
    }

    pub fn group_selection(&mut self) -> bool {
        let ids = self.selected_clips.clone();
        self.edit("Grouped", |p| p.group_clips(&ids)).is_some()
    }

    pub fn ungroup_selection(&mut self) -> bool {
        let ids = self.selected_clips.clone();
        self.edit("Ungrouped", |p| match p.ungroup_clips(&ids) {
            0 => Err(ProjectError::InvalidEdit("the selection is not grouped")),
            _ => Ok(()),
        })
        .is_some()
    }

    /// Adds an empty lane on top of the lanes of its kind.
    pub fn add_lane(&mut self, kind: TrackKind) -> Option<TrackId> {
        self.edit("Added lane", |p| {
            let index = match kind {
                TrackKind::Video => p.lanes_of(TrackKind::Video).last().map_or(0, |i| i + 1),
                TrackKind::Audio => p.tracks.len(),
            };
            Ok(p.insert_track(kind, index))
        })
    }

    pub fn remove_lane(&mut self, id: TrackId) -> bool {
        let removed = self
            .edit("Deleted lane", |p| p.remove_track(id).map(|_| ()))
            .is_some();
        if removed {
            if self.active_lanes.video == Some(id) {
                self.active_lanes.video = None;
            }
            if self.active_lanes.audio == Some(id) {
                self.active_lanes.audio = None;
            }
        }
        removed
    }

    /// Moves a lane one step up (`up`) or down on screen.
    pub fn move_lane(&mut self, id: TrackId, up: bool) -> bool {
        self.move_lane_by(id, up, 1)
    }

    /// Moves a lane `rows` rows up or down as one undo step, stopping at the
    /// last lane of its kind.
    pub fn move_lane_by(&mut self, id: TrackId, up: bool, rows: usize) -> bool {
        self.edit("Moved lane", |p| {
            let moved = (0..rows).take_while(|_| shift_lane(p, id, up)).count();
            if moved > 0 {
                Ok(())
            } else {
                Err(ProjectError::InvalidEdit("the lane cannot move further"))
            }
        })
        .is_some()
    }

    /// Whether there is another lane of the same kind above (`up`) or below.
    pub fn can_move_lane(&self, id: TrackId, up: bool) -> bool {
        let Some(kind) = self.project.track(id).map(|t| t.kind) else {
            return false;
        };
        let lanes = self.project.lanes_of(kind);
        let end = if up == (kind == TrackKind::Video) {
            lanes.last()
        } else {
            lanes.first()
        };
        end.is_some_and(|&i| self.project.tracks[i].id != id)
    }

    /// Mute and solo exclude each other: muting a lane ends its solo.
    pub fn toggle_mute(&mut self, id: TrackId) {
        self.edit("Toggled mute", |p| {
            let t = p
                .tracks
                .iter_mut()
                .find(|t| t.id == id)
                .ok_or(ProjectError::UnknownTrack(id))?;
            t.muted = !t.muted;
            if t.muted {
                t.solo = false;
            }
            Ok(())
        });
    }

    /// Solo is exclusive: soloing a lane un-solos the other lanes of its kind
    /// and unmutes it.
    pub fn toggle_solo(&mut self, id: TrackId) {
        self.edit("Toggled solo", |p| {
            let t = p.track(id).ok_or(ProjectError::UnknownTrack(id))?;
            let (kind, solo) = (t.kind, !t.solo);
            for t in p.tracks.iter_mut().filter(|t| t.kind == kind) {
                t.solo = solo && t.id == id;
                if t.solo {
                    t.muted = false;
                }
            }
            Ok(())
        });
    }

    pub fn set_playhead(&mut self, t: Time) {
        self.playhead = t.max(Time::ZERO);
    }

    pub fn zoom_by(&mut self, factor: f32) {
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// Zooms while keeping the time under timeline offset `x` in place.
    pub fn zoom_around(&mut self, factor: f32, x: f32) {
        let anchor = f64::from(x) / f64::from(self.zoom) + self.scroll;
        self.zoom_by(factor);
        self.scroll = (anchor - f64::from(x) / f64::from(self.zoom)).max(0.0);
    }

    /// Zooms around the playhead if it is visible in `width`, else around the left edge.
    pub fn zoom_step(&mut self, zoom_in: bool, width: f32) {
        let x = self.time_to_x(self.playhead);
        let x = if (0.0..=width).contains(&x) { x } else { 0.0 };
        self.zoom_around(if zoom_in { ZOOM_STEP } else { 1.0 / ZOOM_STEP }, x);
    }

    /// Fits the whole project into `width` pixels.
    pub fn zoom_to_fit(&mut self, width: f32) {
        let secs = self.project.duration().as_seconds();
        if secs > 0.0 && width > 0.0 {
            self.zoom = (width / secs as f32).clamp(MIN_ZOOM, MAX_ZOOM);
            self.scroll = 0.0;
        }
    }

    /// Loads preset `index` into the export settings. The preset's picture
    /// format becomes the project's, so the preview shows what will be exported.
    pub fn choose_profile(&mut self, index: usize) {
        if let Some(p) = self.profiles.get(index) {
            self.export_settings = p.clone();
            self.export_profile = Some(index);
            let v = p.video.clone();
            self.change_settings(|s| {
                (s.width, s.height, s.frame_rate) = (v.width, v.height, v.frame_rate);
            });
        }
    }

    /// Changes the project's picture format or preview settings. Like the
    /// media bin this is not an undo step, but it marks the project as
    /// changed. The export follows the picture format: its resolution and
    /// frame rate are always the project's.
    pub fn change_settings(&mut self, f: impl FnOnce(&mut ProjectSettings)) -> bool {
        let before = self.project.settings.clone();
        f(&mut self.project.settings);
        if self.project.settings == before {
            return false;
        }
        self.dirty = true;
        self.status = "Changed project settings".into();
        self.follow_project_picture();
        true
    }

    /// Makes the export's resolution and frame rate those of the project. An
    /// unmodified preset moves on to the preset with the new picture format
    /// (with its bitrate) if there is one; settings the user changed stay
    /// custom, keeping their bitrate, unless a preset matches them exactly.
    fn follow_project_picture(&mut self) {
        let unmodified = self.export_profile.is_some();
        let s = &self.project.settings;
        let picture = (s.width, s.height, s.frame_rate);
        let v = &mut self.export_settings.video;
        (v.width, v.height, v.frame_rate) = picture;
        self.sync_custom_profile();
        if self.export_profile.is_some() {
            return;
        }
        let export = &self.export_settings.video;
        let found = self.profiles.iter().position(|p| {
            let v = &p.video;
            (v.width, v.height, v.frame_rate) == picture && (unmodified || v == export)
        });
        if let Some(i) = found {
            self.export_settings = self.profiles[i].clone();
            self.export_profile = Some(i);
        }
    }

    /// Number of built-in presets at the start of `profiles`; user presets follow.
    pub fn builtin_presets(&self) -> usize {
        ExportProfile::builtin().len()
    }

    pub fn user_presets(&self) -> &[ExportProfile] {
        &self.profiles[self.builtin_presets().min(self.profiles.len())..]
    }

    /// Switches to `other` (a new or opened project), keeping the user presets
    /// and the default transition.
    pub fn replace(&mut self, other: Self) {
        let presets = self.user_presets().to_vec();
        let default_transition = self.default_transition;
        *self = other;
        self.set_user_presets(presets);
        self.default_transition = default_transition;
        self.follow_project_picture();
    }

    pub fn set_user_presets(&mut self, presets: Vec<ExportProfile>) {
        self.profiles.truncate(self.builtin_presets());
        self.profiles.extend(presets);
    }

    /// Saves the current export settings as a user preset (replacing one with
    /// the same name) and selects it. Returns its index, or `None` for an empty name.
    pub fn save_preset(&mut self, name: &str) -> Option<usize> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let mut preset = self.export_settings.clone();
        preset.name = name.to_owned();
        preset.id = format!("user:{name}");
        let builtin = self.builtin_presets();
        let index = match self.profiles[builtin..].iter().position(|p| p.name == name) {
            Some(i) => {
                self.profiles[builtin + i] = preset;
                builtin + i
            }
            None => {
                self.profiles.push(preset);
                self.profiles.len() - 1
            }
        };
        self.choose_profile(index);
        Some(index)
    }

    /// Deletes user preset `index`; built-in presets cannot be deleted.
    pub fn delete_preset(&mut self, index: usize) -> bool {
        if index < self.builtin_presets() || index >= self.profiles.len() {
            return false;
        }
        self.profiles.remove(index);
        self.export_profile = match self.export_profile {
            Some(i) if i == index => {
                self.export_settings.id = "custom".into();
                self.export_settings.name = "Custom".into();
                None
            }
            Some(i) if i > index => Some(i - 1),
            other => other,
        };
        true
    }

    /// Switches to "Custom" once the export settings no longer match the chosen preset.
    pub fn sync_custom_profile(&mut self) {
        let preset = self.export_profile.and_then(|i| self.profiles.get(i));
        if preset.is_some_and(|p| p.video != self.export_settings.video) {
            self.export_profile = None;
            self.export_settings.id = "custom".into();
            self.export_settings.name = "Custom".into();
        }
    }

    /// X offset (relative to the timeline origin) of a timeline time.
    pub fn time_to_x(&self, t: Time) -> f32 {
        ((t.as_seconds() - self.scroll) * f64::from(self.zoom)) as f32
    }

    pub fn x_to_time(&self, x: f32) -> Time {
        Time::from_seconds(f64::from(x) / f64::from(self.zoom) + self.scroll).max(Time::ZERO)
    }

    /// Spacing in seconds between ruler labels that keeps them at least `min_px` apart.
    pub fn ruler_step(&self, min_px: f32) -> f64 {
        const STEPS: [f64; 16] = [
            0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 300.0, 600.0, 1800.0, 3600.0,
            7200.0, 14400.0,
        ];
        STEPS
            .into_iter()
            .find(|s| *s * f64::from(self.zoom) >= f64::from(min_px))
            .unwrap_or(28800.0)
    }

    /// Saves to `path`; [`SaveMode::Collect`] embeds all media into the file.
    pub fn save_to(&mut self, path: &Path, mode: SaveMode) -> bool {
        if mode == SaveMode::Collect
            && let Err(e) = framework_media::check_collectable(&self.project)
        {
            self.status = format!("Collect failed: {e}");
            return false;
        }
        match self.project.save_as(path, mode) {
            Ok(()) => {
                self.project_path = Some(path.to_owned());
                self.dirty = false;
                self.status = match mode {
                    SaveMode::Reference => format!("Saved {}", path.display()),
                    SaveMode::Collect => {
                        format!("Saved {} with embedded media", path.display())
                    }
                };
                true
            }
            Err(e) => {
                self.status = format!("Save failed: {e}");
                false
            }
        }
    }

    pub fn open(&mut self, path: &Path) -> bool {
        match Project::load(path) {
            Ok(project) => {
                self.replace(Self::new(project));
                let ext_ok = path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case(framework_core::PROJECT_EXTENSION));
                if ext_ok && Project::is_container(path) {
                    self.project_path = Some(path.to_owned());
                    self.status = format!("Opened {}", path.display());
                } else {
                    // Never overwrite a legacy JSON project with a `.fwk` container.
                    self.status = format!(
                        "Opened legacy project {}; saving creates a new .fwk file",
                        path.display()
                    );
                }
                true
            }
            Err(e) => {
                self.status = format!("Open failed: {e}");
                false
            }
        }
    }

    pub fn selected_profile(&self) -> &ExportProfile {
        &self.export_settings
    }
}

/// Video lanes are drawn top-down from the highest track index, audio lanes
/// from the lowest.
fn shift_lane(project: &mut Project, id: TrackId, up: bool) -> bool {
    let video = project
        .track(id)
        .is_some_and(|t| t.kind == TrackKind::Video);
    project.move_track(id, up == video)
}

#[cfg(test)]
mod tests {
    use super::*;
    use framework_core::MediaKind;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("framework-app-state-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn import_append_save_open() {
        let video = tmp("v.mp4");
        framework_media::synthetic::write_test_video(&video, (64, 36), 10, 10, true).unwrap();
        let mut s = EditorState::default();
        assert_eq!(s.import(&[video.clone(), tmp("missing.mp4")]), 1);
        assert!(s.status.contains("error"));
        assert!(s.dirty);
        assert!(s.title().ends_with("• — Framework"));
        let clip = s.append_selected_media().unwrap();
        assert_eq!(s.selected_clips[0], clip);
        // Video with audio lands on a video and an audio lane, grouped.
        assert_eq!(s.selected_clips.len(), 2);
        assert!(s.project.clip(clip).unwrap().group.is_some());
        assert_eq!(s.project.media[0].kind(), MediaKind::Video);

        let path = tmp("p.fwk");
        assert!(s.save_to(&path, SaveMode::Reference));
        assert!(!s.dirty);
        let mut other = EditorState::default();
        assert!(other.open(&path));
        assert_eq!(other.project, s.project);
        assert!(other.title().starts_with("p.fwk"));
        let upper = tmp("UPPER.FWK");
        std::fs::copy(&path, &upper).unwrap();
        assert!(other.open(&upper));
        assert_eq!(other.project_path.as_deref(), Some(upper.as_path()));
        let disguised = tmp("disguised.fwk");
        std::fs::write(&disguised, other.project.to_json().unwrap()).unwrap();
        assert!(other.open(&disguised));
        assert_eq!(other.project_path, None);
        let legacy = tmp("legacy.json");
        std::fs::write(&legacy, s.project.to_json().unwrap()).unwrap();
        assert!(other.open(&legacy));
        assert_eq!(other.project_path, None);
        assert!(other.status.contains("legacy"));
        assert!(!other.open(&tmp("nope.json")));
        assert!(other.status.starts_with("Open failed"));
        assert!(!other.save_to(&tmp("no/such/dir/x.fwk"), SaveMode::Reference));

        // Collecting refuses files that are not the recorded kind of media.
        let mut bad = EditorState::new(s.project.clone());
        bad.project.media[0].info.kind = MediaKind::Audio;
        assert!(!bad.save_to(&tmp("bad.fwk"), SaveMode::Collect));
        assert!(bad.status.contains("not the kind"), "{}", bad.status);
        let secret = tmp("secret.txt");
        std::fs::write(&secret, "private key").unwrap();
        bad.project.media[0].path = secret;
        assert!(!bad.save_to(&tmp("bad.fwk"), SaveMode::Collect));
        assert!(bad.status.starts_with("Collect failed"));
        assert!(!tmp("bad.fwk").exists());
        bad.project.media[0].path = PathBuf::from("http://127.0.0.1:9/clip.mp4");
        assert!(!bad.save_to(&tmp("bad.fwk"), SaveMode::Collect));
        assert!(bad.status.contains("not the kind"), "{}", bad.status);
    }

    #[test]
    fn import_without_errors_and_append_failures() {
        let mut s = EditorState::default();
        assert_eq!(s.import(&[]), 0);
        assert_eq!(s.status, "Imported 0 file(s)");
        assert!(s.append_selected_media().is_none());
        // A selected id that is not in the project.
        s.selected_media = Some(MediaId::new());
        assert!(s.append_selected_media().is_none());
    }

    #[test]
    fn ruler_labels() {
        assert_eq!(ruler_label(Time::from_seconds(65.0), 5.0), "1:05");
        assert_eq!(ruler_label(Time::from_seconds(3725.0), 60.0), "1:02:05");
        assert_eq!(ruler_label(Time::from_seconds(1.5), 0.5), "0:01.5");
    }

    #[test]
    fn coordinates_zoom_and_ruler() {
        let mut s = EditorState {
            zoom: 100.0,
            scroll: 1.0,
            ..Default::default()
        };
        assert_eq!(s.time_to_x(Time::from_seconds(2.0)), 100.0);
        assert_eq!(s.x_to_time(100.0), Time::from_seconds(2.0));
        assert_eq!(s.x_to_time(-500.0), Time::ZERO);
        s.zoom_by(1000.0);
        assert_eq!(s.zoom, MAX_ZOOM);
        s.zoom_by(0.0);
        assert_eq!(s.zoom, MIN_ZOOM);
        s.zoom = 100.0;
        assert_eq!(s.ruler_step(80.0), 1.0);
        s.zoom = 0.001;
        assert_eq!(s.ruler_step(80.0), 28800.0);
        s.set_playhead(Time::from_seconds(-1.0));
        assert_eq!(s.playhead, Time::ZERO);

        // Zooming around x = 100 keeps the time under it in place.
        s.zoom = 100.0;
        s.scroll = 1.0;
        s.zoom_around(2.0, 100.0);
        assert_eq!(
            (s.zoom, s.x_to_time(100.0)),
            (200.0, Time::from_seconds(2.0))
        );
        s.zoom_around(0.01, 100.0);
        assert_eq!(s.scroll, 0.0);
        // Steps zoom around the visible playhead, else the left edge.
        s.zoom = 100.0;
        s.set_playhead(Time::from_seconds(3.0));
        s.zoom_step(true, 1000.0);
        assert_eq!(s.time_to_x(s.playhead), 300.0);
        // Playhead outside a 10 px wide view: the left edge (0.6 s) stays put.
        s.zoom_step(false, 10.0);
        assert_eq!(s.zoom, 100.0);
        assert!((s.scroll - 0.6).abs() < 1e-9);
        // Fitting needs a non-empty project.
        s.zoom_to_fit(1000.0);
        assert_eq!(s.zoom, 100.0);
    }

    #[test]
    fn user_presets_are_saved_replaced_and_deleted() {
        let mut s = EditorState::default();
        let builtin = s.builtin_presets();
        assert_eq!(s.save_preset("  "), None);
        s.export_settings.video.bitrate_kbps = 4321;
        assert_eq!(s.save_preset(" Mine "), Some(builtin));
        assert_eq!(s.export_profile, Some(builtin));
        assert_eq!(s.selected_profile().name, "Mine");
        s.export_settings.video.bitrate_kbps = 1234;
        assert_eq!(s.save_preset("Mine"), Some(builtin));
        assert_eq!(s.user_presets().len(), 1);
        assert_eq!(s.user_presets()[0].video.bitrate_kbps, 1234);
        assert_eq!(s.save_preset("Other"), Some(builtin + 1));
        assert!(!s.delete_preset(0));
        assert!(!s.delete_preset(99));
        assert!(s.delete_preset(builtin));
        assert_eq!(s.export_profile, Some(builtin));
        assert!(s.delete_preset(builtin));
        assert_eq!(s.export_profile, None);
        assert_eq!(s.selected_profile().name, "Custom");
        s.set_user_presets(vec![s.profiles[0].clone()]);
        assert_eq!(s.profiles.len(), builtin + 1);
        s.replace(EditorState::default());
        assert_eq!(s.user_presets().len(), 1);
    }

    #[test]
    fn the_export_follows_the_project_picture() {
        let mut s = EditorState::default();
        let preset =
            |s: &EditorState, id: &str| s.profiles.iter().position(|p| p.id == id).unwrap();
        assert_eq!(s.selected_profile().id, "1080p30");
        // No change, no unsaved changes.
        assert!(!s.change_settings(|_| {}));
        assert!(!s.dirty);
        // A preset follows the picture to the preset with that format.
        assert!(s.change_settings(|p| p.set_aspect(9, 16)));
        assert!(s.dirty);
        assert_eq!(s.export_profile, Some(preset(&s, "vertical-1080p30")));
        assert_eq!(s.selected_profile().video.bitrate_kbps, 12_000);
        s.change_settings(|p| p.set_short_side(720));
        assert_eq!(s.selected_profile().id, "vertical-720p30");
        // Preview settings are part of the project but do not touch the export.
        let before = s.export_settings.clone();
        assert!(s.change_settings(|p| p.preview.max_fps = Some(15)));
        assert_eq!(s.export_settings, before);
        // A size without a preset is custom and keeps the bitrate of the
        // preset it came from.
        s.change_settings(|p| p.width = 700);
        assert_eq!(s.export_profile, None);
        assert_eq!(s.selected_profile().name, "Custom");
        assert_eq!(s.selected_profile().video.width, 700);
        assert_eq!(s.selected_profile().video.bitrate_kbps, 6_000);
        // A custom bitrate stays when the picture changes again, even to the
        // size of a preset, because the settings were changed by hand.
        s.export_settings.video.bitrate_kbps = 1234;
        s.change_settings(|p| p.width = 720);
        assert_eq!(s.export_profile, None);
        assert_eq!(s.selected_profile().video.bitrate_kbps, 1234);
        assert_eq!(s.selected_profile().video.width, 720);
        // Settings that match a preset exactly select it.
        s.export_settings.video.bitrate_kbps = 6_000;
        s.change_settings(|p| p.frame_rate = framework_core::Rational::new(25, 1));
        s.change_settings(|p| p.frame_rate = framework_core::Rational::new(30, 1));
        assert_eq!(s.selected_profile().id, "vertical-720p30");
        // Choosing a preset sets the project's picture; the preview settings stay.
        s.choose_profile(preset(&s, "square-1080p30"));
        let p = &s.project.settings;
        assert_eq!((p.width, p.height), (1080, 1080));
        assert_eq!(p.preview.max_fps, Some(15));
        s.choose_profile(preset(&s, "1080p60"));
        assert_eq!(
            s.project.settings.frame_rate,
            framework_core::Rational::new(60, 1)
        );
    }

    #[test]
    fn opening_a_project_selects_the_export_for_its_picture() {
        let mut s = EditorState::default();
        s.save_preset("Mine");
        let mut vertical = Project::new("v");
        vertical.settings.set_aspect(9, 16);
        s.replace(EditorState::new(vertical));
        assert_eq!(s.selected_profile().id, "vertical-1080p30");
        assert_eq!(s.user_presets().len(), 1, "user presets are kept");
        // A project in a format without a preset gets custom settings.
        let mut odd = Project::new("o");
        odd.settings.width = 1000;
        odd.settings.height = 600;
        s.replace(EditorState::new(odd));
        assert_eq!(s.selected_profile().name, "Custom");
        assert_eq!(s.selected_profile().video.width, 1000);
        s.replace(EditorState::default());
        assert_eq!(s.selected_profile().id, "1080p30");
    }

    #[test]
    fn export_presets_and_custom_settings() {
        let mut s = EditorState::default();
        s.choose_profile(1);
        assert_eq!(s.export_profile, Some(1));
        assert_eq!(s.selected_profile(), &s.profiles[1]);
        s.choose_profile(999);
        assert_eq!(s.export_profile, Some(1));
        s.sync_custom_profile();
        assert_eq!(s.export_profile, Some(1));
        s.export_settings.video.bitrate_kbps += 1;
        s.sync_custom_profile();
        assert_eq!(s.export_profile, None);
        assert_eq!(s.selected_profile().name, "Custom");
        s.sync_custom_profile();
        assert_eq!(s.selected_profile().id, "custom");
    }

    fn editable() -> (EditorState, ClipId, ClipId) {
        use framework_core::{Clip, MediaInfo};
        let mut p = Project::new("e");
        let m = p.add_media(MediaAsset::new(
            "still.png",
            MediaInfo {
                kind: MediaKind::Image,
                duration: None,
                video: None,
                audio: None,
            },
        ));
        let v1 = p.tracks[0].id;
        let s = Time::from_seconds;
        let a = p
            .add_clip(v1, Clip::new(m, s(0.0), s(0.0), s(2.0)))
            .unwrap();
        let b = p
            .add_clip(v1, Clip::new(m, s(3.0), s(0.0), s(2.0)))
            .unwrap();
        (EditorState::new(p), a, b)
    }

    #[test]
    fn selecting_a_clip_makes_its_lane_the_active_one() {
        let (mut st, a, _) = editable();
        assert_eq!(st.active_lanes, PasteTarget::default(), "none at first");
        let v1 = st.project.tracks[0].id;
        st.select_clip(a, false);
        assert_eq!(st.active_lanes.video, Some(v1), "the clip's own lane");
        assert_eq!(st.active_lanes.audio, None, "the audio lane is untouched");

        // Clicking an audio lane sets the audio target, keeping the video one.
        let a1 = st
            .project
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio)
            .unwrap()
            .id;
        st.set_active_lane(a1);
        assert_eq!(st.active_lanes.video, Some(v1), "still the video lane");
        assert_eq!(st.active_lanes.audio, Some(a1));

        // A lane that is not in the project is ignored.
        st.set_active_lane(TrackId::new());
        assert_eq!(st.active_lanes.video, Some(v1));
        assert_eq!(st.active_lanes.audio, Some(a1));
    }

    #[test]
    fn deleting_the_active_lane_clears_it() {
        let (mut st, _, _) = editable();
        let v2 = st.add_lane(TrackKind::Video).unwrap();
        st.set_active_lane(v2);
        assert_eq!(st.active_lanes.video, Some(v2));
        assert!(st.remove_lane(v2));
        assert_eq!(st.active_lanes.video, None, "gone with the lane");
    }

    #[test]
    fn a_paste_lands_on_the_active_lane_and_overwrites() {
        let (mut st, a, b) = editable();
        let t = Time::from_seconds;
        let v1 = st.project.tracks[0].id;
        let v2 = st.add_lane(TrackKind::Video).unwrap();
        // Copy the clip at [0,2) from V1, then aim at V2.
        st.selected_clips = vec![a];
        assert_eq!(st.copy_selection(), 1);
        st.set_active_lane(v2);
        st.set_playhead(t(10.0));
        assert!(st.paste());
        let pasted = st.selected_clips[0];
        let (track, _) = st.project.locate(pasted).unwrap();
        assert_eq!(st.project.tracks[track].id, v2, "the active lane");
        assert_eq!(st.project.clip(pasted).unwrap().start, t(10.0));

        // Pasting over the clip at [3,5) on V1 replaces it.
        st.set_active_lane(v1);
        st.set_playhead(t(3.0));
        assert!(st.paste());
        assert!(st.project.clip(b).is_none(), "overwritten");
        let over = st.selected_clips[0];
        assert_eq!(st.project.clip(over).unwrap().start, t(3.0));
        let (track, _) = st.project.locate(over).unwrap();
        assert_eq!(st.project.tracks[track].id, v1);
    }

    #[test]
    fn copy_and_paste_is_one_undo_step_and_selects_the_paste() {
        let (mut st, a, _) = editable();
        let t = Time::from_seconds;
        st.selected_clips = vec![a];
        assert_eq!(st.copy_selection(), 1);
        assert!(st.status.starts_with("Copied 1"));
        assert!(st.can_paste());

        // Pasting at the playhead, on a free spot of the same lane.
        st.set_playhead(t(6.0));
        let before = st.project.tracks.clone();
        let steps = st.undo_depth();
        assert!(st.paste());
        assert_eq!(st.status, "Pasted");
        assert_eq!(st.undo_depth(), steps + 1, "exactly one undo step");
        // The pasted clip is the selection, and it is not the original.
        assert_eq!(st.selected_clips.len(), 1);
        let pasted = st.selected_clips[0];
        assert_ne!(pasted, a);
        assert_eq!(st.project.clip(pasted).unwrap().start, t(6.0));
        // One undo takes the whole paste back; redo brings it back as it was.
        // (Undo prunes the selection, as it does for every edit.)
        assert!(st.undo());
        assert_eq!(st.project.tracks, before);
        assert!(st.project.clip(pasted).is_none());
        assert!(st.redo());
        assert_eq!(st.project.clip(pasted).unwrap().start, t(6.0));

        // The clipboard survives a paste, so it can be pasted again.
        assert!(st.can_paste());
        st.set_playhead(t(10.0));
        assert!(st.paste());
    }

    #[test]
    fn cut_removes_the_originals_and_paste_still_works() {
        let (mut st, a, _) = editable();
        let t = Time::from_seconds;
        st.selected_clips = vec![a];
        assert!(st.cut_selection());
        assert_eq!(st.status, "Cut");
        assert!(st.project.clip(a).is_none(), "the original is gone");
        assert!(st.can_paste());
        // The cut clips are still on the clipboard afterwards.
        st.set_playhead(t(8.0));
        assert!(st.paste());
        let pasted = st.selected_clips[0];
        assert_eq!(st.project.clip(pasted).unwrap().start, t(8.0));
    }

    #[test]
    fn duplicate_puts_the_copy_right_behind_the_original() {
        let (mut st, a, b) = editable();
        let t = Time::from_seconds;
        let v1 = st.project.tracks[0].id;
        // The clip at [0,2); its copy must start at 2 s, on the same lane.
        st.selected_clips = vec![a];
        let steps = st.undo_depth();
        assert!(st.duplicate_selection());
        assert_eq!(st.status, "Duplicated");
        assert_eq!(st.undo_depth(), steps + 1, "one undo step");
        assert_eq!(st.selected_clips.len(), 1, "the copy is selected");
        let copy = st.selected_clips[0];
        assert_ne!(copy, a);
        let made = st.project.clip(copy).unwrap();
        assert_eq!(made.start, t(2.0), "directly behind the original");
        assert_eq!(made.duration, t(2.0));
        let (track, _) = st.project.locate(copy).unwrap();
        assert_eq!(st.project.tracks[track].id, v1, "its own lane");
        // The original is untouched; the clip at [3,5) is trimmed where the
        // copy covers it, keeping the part that is still free.
        assert_eq!(st.project.clip(a).unwrap().start, t(0.0));
        let trimmed = st.project.clip(b).unwrap();
        assert_eq!((trimmed.start, trimmed.end()), (t(4.0), t(5.0)));
        assert!(st.undo());
        assert!(st.project.clip(copy).is_none());
    }

    #[test]
    fn duplicate_keeps_the_clipboard_and_needs_a_selection() {
        let (mut st, a, _) = editable();
        // Something copied earlier must survive a duplicate.
        st.selected_clips = vec![a];
        assert_eq!(st.copy_selection(), 1);
        assert!(st.duplicate_selection());
        assert!(st.can_paste(), "the clipboard still holds the earlier copy");

        st.selected_clips.clear();
        let before = st.project.tracks.clone();
        assert!(!st.duplicate_selection());
        assert_eq!(st.status, "Nothing selected to duplicate");
        assert_eq!(st.project.tracks, before);
    }

    #[test]
    fn duplicating_a_group_keeps_it_together_behind_the_originals() {
        use framework_core::MediaInfo;
        let mut p = Project::new("d");
        let m = p.add_media(MediaAsset::new(
            "clip.mp4",
            MediaInfo {
                kind: MediaKind::Video,
                duration: Some(Time::from_seconds(10.0)),
                video: None,
                audio: None,
            },
        ));
        let t = Time::from_seconds;
        let mut st = EditorState::new(p);
        let clips = st.project.place_media_at(m, t(0.0)).unwrap();
        st.selected_clips = clips.clone();
        // Where the originals end is where the copies must start.
        let behind = clips
            .iter()
            .map(|id| st.project.clip(*id).unwrap().end())
            .max()
            .unwrap();
        let groups_before: Vec<_> = clips
            .iter()
            .filter_map(|id| st.project.clip(*id).unwrap().group)
            .collect();
        assert!(st.duplicate_selection());
        assert_eq!(st.selected_clips.len(), clips.len(), "all of them copied");
        for id in &st.selected_clips {
            assert_eq!(st.project.clip(*id).unwrap().start, behind);
        }
        // A copied group stays linked to itself, but not to the original.
        let groups: Vec<_> = st
            .selected_clips
            .iter()
            .filter_map(|id| st.project.clip(*id).unwrap().group)
            .collect();
        assert_eq!(groups.len(), groups_before.len());
        if let [first, rest @ ..] = groups.as_slice() {
            assert!(rest.iter().all(|g| g == first), "linked to each other");
            assert!(!groups_before.contains(first), "a new group");
        }
    }

    #[test]
    fn copy_cut_and_paste_report_when_there_is_nothing_to_do() {
        let (mut st, _, _) = editable();
        let before = st.project.tracks.clone();
        // Nothing selected.
        st.selected_clips.clear();
        assert_eq!(st.copy_selection(), 0);
        assert_eq!(st.status, "Nothing selected to copy");
        assert!(!st.can_paste());
        assert!(!st.cut_selection());
        assert_eq!(st.status, "Nothing selected to cut");
        // Nothing copied.
        assert!(!st.paste());
        assert_eq!(st.status, "Nothing to paste");
        assert_eq!(st.project.tracks, before, "none of this changed anything");
        assert!(!st.can_undo(), "and none of it is an undo step");
    }

    #[test]
    fn a_video_stands_for_its_linked_audio() {
        let info = framework_core::MediaInfo {
            kind: MediaKind::Video,
            duration: Some(Time::from_seconds(2.0)),
            video: None,
            audio: Some(framework_core::AudioStreamInfo {
                sample_rate: 48_000,
                channels: 2,
                codec: "aac".into(),
            }),
        };
        let mut st = EditorState::default();
        let media = st.project.add_media(MediaAsset::new("v.mp4", info));
        let clips = st.project.place_media(media).unwrap();
        st.selected_clips = vec![clips[0]];
        assert_eq!(st.selected_audible(), [clips[1]]);
        st.selected_clips = clips.clone();
        assert_eq!(st.selected_audible(), [clips[1]]);
        assert!(st.set_clip_volume(&clips[1..], -100.0));
        assert_eq!(st.project.clip(clips[1]).unwrap().gain_db, MIN_GAIN_DB);
        assert!(!st.set_clip_volume(&clips[1..], MIN_GAIN_DB));
        assert!(!st.set_lane_volume(TrackId::new(), 0.0));
        let again = st.project.place_media(media).unwrap();
        let all = [clips.clone(), again.clone()].concat();
        st.project.group_clips(&all).unwrap();
        st.selected_clips = vec![again[0]];
        assert_eq!(st.selected_audible(), [again[1]]);
        let (t, c) = st.project.locate(again[1]).unwrap();
        st.project.tracks[t].clips[c].start += Time::from_seconds(0.1);
        assert_eq!(st.selected_audible(), [again[1]]);
        st.project.ungroup_clips(&clips);
        st.selected_clips = vec![clips[0]];
        assert!(st.selected_audible().is_empty());
    }

    #[test]
    fn transforms_of_selected_visual_clips() {
        let (mut st, a, b) = editable();
        let audio = st
            .project
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Audio);
        assert!(audio.is_some());
        st.selected_clips = vec![a, ClipId::new()];
        assert_eq!(st.selected_visuals(), vec![a]);
        st.begin_gesture();
        assert!(st.update_transforms(&[a, b], |t| t.scale = 9.0));
        assert!(!st.update_transforms(&[a], |t| t.scale = 5.0));
        st.end_gesture("Transform");
        assert_eq!(
            st.project.clip(a).unwrap().transform.scale,
            Transform::MAX_SCALE
        );
        assert!(st.dirty && st.undo());
        assert!(st.project.clip(b).unwrap().transform.is_identity());
    }

    #[test]
    fn edits_undo_and_redo() {
        let (mut st, a, b) = editable();
        let s = Time::from_seconds;
        assert!(!st.can_undo() && !st.can_redo());
        assert!(!st.undo() && !st.redo());
        // Split under the playhead without a selection.
        st.set_playhead(s(1.0));
        assert!(st.split_at_playhead());
        assert_eq!(st.project.tracks[0].clips.len(), 3);
        assert!(st.dirty && st.can_undo());
        assert!(st.undo());
        assert_eq!(st.project.tracks[0].clips.len(), 2);
        assert!(st.redo());
        assert_eq!(st.project.tracks[0].clips.len(), 3);
        st.set_playhead(s(2.5));
        assert!(!st.split_at_playhead());
        assert!(st.status.contains("no clip"));
        // Trims at the playhead apply to the selected clip.
        st.select_clip(b, false);
        st.set_playhead(s(4.0));
        assert!(st.trim_to_playhead(true));
        assert_eq!(st.project.clip(b).unwrap().start, s(4.0));
        st.set_playhead(s(4.5));
        assert!(st.trim_to_playhead(false));
        assert_eq!(st.project.clip(b).unwrap().end(), s(4.5));
        st.set_playhead(s(10.0));
        assert!(!st.trim_to_playhead(false));
        // Selection, grouping, deleting.
        st.select_clip(a, true);
        assert_eq!(st.selected_clips, vec![b, a]);
        st.select_clip(b, true);
        assert_eq!(st.selected_clips, vec![a]);
        assert!(!st.group_selection());
        assert!(!st.ungroup_selection());
        st.select_all();
        assert_eq!(st.selected_clips.len(), 3);
        assert!(st.group_selection());
        assert!(st.ungroup_selection());
        st.selected_clips = vec![a];
        assert!(st.delete_selection(true));
        assert!(st.selected_clips.is_empty());
        assert!(!st.delete_selection(false));
        assert!(st.undo());
        assert!(st.project.clip(a).is_some());
        // Undo drops selected clips that no longer exist.
        st.selected_clips = vec![a];
        st.undo();
        st.undo();
        st.redo();
        st.redo();
        st.redo();
        assert!(
            st.selected_clips
                .iter()
                .all(|c| st.project.clip(*c).is_some())
        );
    }

    #[test]
    fn playhead_edits_use_the_selection() {
        let (mut st, a, b) = editable();
        // At the cut after the selected clip, nothing else is trimmed.
        st.selected_clips = vec![a];
        st.set_playhead(Time::from_seconds(3.0));
        assert!(!st.trim_to_playhead(false));
        assert!(!st.split_at_playhead());
        assert_eq!(
            st.project.clip(b).unwrap().duration,
            Time::from_seconds(2.0)
        );
        // Deleting the lane of the selection deselects, so edits apply again.
        let v1 = st.project.tracks[0].id;
        let v2 = st.add_lane(TrackKind::Video).unwrap();
        st.project.move_clips(&[b], Time::ZERO, 1).unwrap();
        assert!(st.remove_lane(v1));
        assert!(st.selected_clips.is_empty());
        st.set_playhead(Time::from_seconds(4.0));
        assert!(st.split_at_playhead());
        assert_eq!(st.project.track(v2).unwrap().clips.len(), 2);
    }

    #[test]
    fn refused_ripple_delete_keeps_the_selection() {
        use framework_core::Clip;
        let (mut st, a, b) = editable();
        let media = st.project.clip(b).unwrap().media.unwrap();
        let v2 = st.add_lane(TrackKind::Video).unwrap();
        let c = st
            .project
            .add_clip(
                v2,
                Clip::new(
                    media,
                    Time::from_seconds(3.0),
                    Time::ZERO,
                    Time::from_seconds(1.0),
                ),
            )
            .unwrap();
        st.project.group_clips(&[b, c]).unwrap();
        st.selected_clips = vec![a];
        assert!(!st.delete_selection(true));
        assert_eq!(st.selected_clips, vec![a]);
        assert!(st.delete_selection(false));
        assert!(st.selected_clips.is_empty());
    }

    #[test]
    fn fades_to_playhead_and_removal() {
        let (mut st, a, b) = editable();
        assert!(!st.remove_fades());
        st.set_playhead(Time::from_seconds(0.5));
        assert!(st.fade_to_playhead(true));
        assert_eq!(st.status, "Faded in");
        st.set_playhead(Time::from_seconds(1.5));
        assert!(st.fade_to_playhead(false));
        let clip = st.project.clip(a).unwrap();
        assert_eq!(clip.fade_in, Time::from_seconds(0.5));
        assert_eq!(clip.fade_out, Time::from_seconds(0.5));
        assert!(!st.project.clip(b).unwrap().has_fades());
        st.set_playhead(Time::from_seconds(100.0));
        assert!(!st.fade_to_playhead(true));
        // Only the selection fades, not the rest of its group.
        let media = st.project.clip(a).unwrap().media.unwrap();
        let v2 = st.add_lane(TrackKind::Video).unwrap();
        let c = st
            .project
            .add_clip(
                v2,
                framework_core::Clip::new(media, Time::ZERO, Time::ZERO, Time::from_seconds(2.0)),
            )
            .unwrap();
        st.project.group_clips(&[a, c]).unwrap();
        st.selected_clips = vec![a];
        st.set_playhead(Time::from_seconds(0.25));
        assert!(st.fade_to_playhead(true));
        assert_eq!(
            st.project.clip(a).unwrap().fade_in,
            Time::from_seconds(0.25)
        );
        assert!(!st.project.clip(c).unwrap().has_fades());
        st.select_groups();
        assert_eq!(st.selected_clips, vec![a, c]);
        assert!(st.remove_fades());
        assert!(!st.project.clip(a).unwrap().has_fades());
        assert!(st.undo());
        assert!(st.project.clip(a).unwrap().has_fades());
    }

    #[test]
    fn the_default_transition_sets_type_and_length_of_new_transitions() {
        use framework_core::{Clip, Direction, TransitionKind};
        let s = Time::from_seconds;
        let (mut st, a, _) = editable();
        // A fresh editor starts with a one second cross dissolve.
        assert_eq!(st.default_transition.kind, TransitionKind::Dissolve);
        assert_eq!(st.default_transition.duration, Transition::DEFAULT_DURATION);
        let media = st.project.clip(a).unwrap().media.unwrap();
        let v2 = st.add_lane(TrackKind::Video).unwrap();
        let ids: Vec<ClipId> = (0..3)
            .map(|i| {
                st.project
                    .add_clip(v2, Clip::new(media, s(f64::from(i)), Time::ZERO, s(1.0)))
                    .unwrap()
            })
            .collect();
        st.select_clip(ids[1], false);
        st.set_playhead(s(1.1));
        let push = Transition {
            kind: TransitionKind::Push {
                direction: Direction::Up,
            },
            duration: s(0.4),
        };
        st.set_default_transition(push);
        assert!(st.add_default_transition());
        assert_eq!(st.project.clip(ids[1]).unwrap().transition_in, Some(push));
        // Types picked by hand (drops, the browser) get the default length too.
        assert!(st.add_transition_at(ids[2], TransitionKind::Zoom));
        let t = st.project.clip(ids[2]).unwrap().transition_in.unwrap();
        assert_eq!((t.kind, t.duration), (TransitionKind::Zoom, s(0.4)));
        // A transition that is already there keeps its own length when its type changes.
        assert!(st.update_transition(ids[2], |t| t.duration = s(0.7)));
        assert!(st.add_transition_at(ids[2], TransitionKind::Dissolve));
        assert_eq!(
            st.project
                .clip(ids[2])
                .unwrap()
                .transition_in
                .unwrap()
                .duration,
            s(0.7)
        );
        // Lengths stay within what the inspector can show.
        st.set_default_transition(Transition::new(TransitionKind::Zoom));
        st.set_default_transition(Transition {
            kind: TransitionKind::Zoom,
            duration: s(-3.0),
        });
        assert_eq!(st.default_transition.duration, Time::ZERO);
        st.set_default_transition(Transition {
            kind: TransitionKind::Zoom,
            duration: s(500.0),
        });
        assert_eq!(st.default_transition.duration, Transition::MAX_DURATION);
        // It belongs to the user: a new or opened project keeps it.
        st.replace(EditorState::default());
        assert_eq!(st.default_transition.kind, TransitionKind::Zoom);
        assert_eq!(st.default_transition.duration, Transition::MAX_DURATION);
        assert!(!st.add_default_transition(), "no cut in an empty project");
    }

    #[test]
    fn transitions_are_added_changed_and_removed() {
        use framework_core::{Clip, TransitionKind};
        let s = Time::from_seconds;
        let (mut st, a, _) = editable();
        let media = st.project.clip(a).unwrap().media.unwrap();
        assert!(!st.add_transition(TransitionKind::Dissolve));
        let v2 = st.add_lane(TrackKind::Video).unwrap();
        let add = |st: &mut EditorState, start: f64| {
            st.project
                .add_clip(v2, Clip::new(media, s(start), Time::ZERO, s(1.0)))
                .unwrap()
        };
        let (x, y, z) = (add(&mut st, 0.0), add(&mut st, 1.0), add(&mut st, 2.0));
        // The cut of a selected clip nearest the playhead.
        st.selected_clips = vec![y];
        st.set_playhead(s(1.8));
        assert!(st.add_transition(TransitionKind::Dissolve));
        assert_eq!(st.status, "Added transition");
        assert_eq!(st.selected_transition, Some(z));
        assert!(st.project.clip(y).unwrap().transition_in.is_none());
        // Changing the selected one keeps its duration.
        assert!(st.update_transition(z, |t| t.duration = s(0.5)));
        assert!(!st.update_transition(z, |t| t.duration = s(0.5)));
        assert!(!st.update_transition(x, |t| t.duration = s(0.5)));
        assert!(st.add_transition(TransitionKind::Zoom));
        let t = st.project.clip(z).unwrap().transition_in.unwrap();
        assert_eq!((t.kind, t.duration), (TransitionKind::Zoom, s(0.5)));
        assert!(st.update_transition(z, |t| t.duration = s(-1.0)));
        assert_eq!(
            st.project.clip(z).unwrap().transition_in.unwrap().duration,
            Time::ZERO
        );
        // Selecting a clip deselects the transition; nothing selected uses
        // the cut nearest the playhead.
        st.select_clip(x, false);
        assert_eq!(st.selected_transition, None);
        st.selected_transition = Some(z);
        st.select_all();
        assert_eq!(st.selected_transition, None);
        assert!(st.add_transition_at(y, TransitionKind::Zoom));
        assert_eq!(st.selected_transition, Some(y));
        assert!(!st.add_transition_at(x, TransitionKind::Zoom));
        assert!(st.undo());
        st.selected_clips.clear();
        st.set_playhead(s(1.2));
        assert!(st.add_transition(TransitionKind::Dissolve));
        assert_eq!(st.selected_transition, Some(y));
        assert!(st.remove_transitions());
        assert_eq!(st.status, "Removed transitions");
        assert!(st.project.clip(y).unwrap().transition_in.is_none());
        assert!(!st.remove_transitions());
        // Selected clips lose the transitions at both their ends.
        st.selected_clips = vec![y];
        assert!(st.remove_transitions());
        assert!(st.project.clip(z).unwrap().transition_in.is_none());
        assert!(st.undo());
        assert!(st.project.clip(z).unwrap().transition_in.is_some());
        st.selected_transition = Some(z);
        st.selected_clips = vec![z];
        st.delete_selection(false);
        assert_eq!(st.selected_transition, None);
    }

    #[test]
    fn playhead_trims_keep_groups_in_sync() {
        use framework_core::Clip;
        let (mut st, a, _) = editable();
        let media = st.project.clip(a).unwrap().media.unwrap();
        let v2 = st.add_lane(TrackKind::Video).unwrap();
        let c = st
            .project
            .add_clip(
                v2,
                Clip::new(media, Time::ZERO, Time::ZERO, Time::from_seconds(2.0)),
            )
            .unwrap();
        st.project.group_clips(&[a, c]).unwrap();
        st.set_playhead(Time::from_seconds(1.0));
        assert!(st.trim_to_playhead(false));
        for id in [a, c] {
            assert_eq!(st.project.clip(id).unwrap().end(), Time::from_seconds(1.0));
        }
    }

    #[test]
    fn single_clip_group_edits() {
        let (mut st, a, b) = editable();
        st.selected_clips = vec![a];
        assert!(!st.remove_selection_from_group());
        st.select_all();
        assert!(st.group_selection());
        st.selected_clips = vec![a];
        assert!(st.delete_selected_only());
        assert!(st.project.clip(b).is_some());
        assert!(!st.delete_selected_only());
        st.select_all();
        assert!(st.group_selection() || st.project.clip(b).unwrap().group.is_none());
    }

    #[test]
    fn undo_keeps_the_media_bin() {
        let (mut st, a, _) = editable();
        st.selected_clips = vec![a];
        assert!(st.delete_selection(false));
        let mut asset = st.project.media[0].clone();
        asset.id = MediaId::new();
        st.project.add_media(asset);
        st.project.media[0].path = "collected.png".into();
        assert!(st.undo());
        assert!(st.project.clip(a).is_some());
        assert_eq!(st.project.media.len(), 2);
        assert!(st.redo());
        assert_eq!(st.project.media[0].path, PathBuf::from("collected.png"));
    }

    #[test]
    fn gestures_and_lanes() {
        let (mut st, a, _) = editable();
        let s = Time::from_seconds;
        st.begin_gesture();
        st.begin_gesture();
        assert!(st.gesture_start().is_some());
        st.project.move_clips(&[a], s(0.5), 0).unwrap();
        st.end_gesture("Moved");
        assert_eq!(st.status, "Moved");
        assert!(st.undo());
        assert_eq!(st.project.clip(a).unwrap().start, s(0.0));
        // A gesture without changes adds no undo step.
        st.begin_gesture();
        st.end_gesture("Nothing");
        assert!(!st.can_undo());

        let v2 = st.add_lane(TrackKind::Video).unwrap();
        let a2 = st.add_lane(TrackKind::Audio).unwrap();
        assert_eq!(st.project.tracks[1].id, v2);
        assert_eq!(st.project.tracks.last().unwrap().id, a2);
        // V2 is drawn above V1: moving it up is impossible, down works.
        assert!(!st.can_move_lane(v2, true) && st.can_move_lane(v2, false));
        assert!(!st.can_move_lane(TrackId::new(), true));
        assert!(!st.move_lane(v2, true));
        assert!(st.move_lane(v2, false));
        assert_eq!(st.project.tracks[0].id, v2);
        assert!(st.move_lane(a2, true));
        st.toggle_mute(a2);
        st.toggle_solo(a2);
        let track = st.project.track(a2).unwrap();
        assert!(!track.muted && track.solo, "solo ends mute");
        st.toggle_mute(a2);
        let track = st.project.track(a2).unwrap();
        assert!(track.muted && !track.solo, "mute ends solo");
        st.toggle_solo(a2);
        // Soloing another audio lane un-solos A2; video lanes are unaffected.
        let a1 = st
            .project
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio && t.id != a2)
            .unwrap()
            .id;
        st.toggle_solo(v2);
        st.toggle_solo(a1);
        assert!(!st.project.track(a2).unwrap().solo);
        assert!(st.project.track(a1).unwrap().solo && st.project.track(v2).unwrap().solo);
        st.toggle_solo(a1);
        assert!(!st.project.track(a1).unwrap().solo);
        st.toggle_mute(TrackId::new());
        st.toggle_solo(TrackId::new());
        assert!(st.remove_lane(a2));
        assert!(!st.remove_lane(a2));
        for _ in 0..HISTORY + 5 {
            st.toggle_mute(v2);
        }
        assert_eq!(st.undo_stack.len(), HISTORY);
    }

    #[test]
    fn generators_are_added_selected_and_edited_with_undo() {
        let s = Time::from_seconds;
        let mut st = EditorState::new(Project::new("gen"));
        st.set_playhead(s(2.0));
        let id = st.add_generator(Generator::SOLID).unwrap();
        assert_eq!(st.selected_clips, vec![id]);
        assert_eq!(st.project.clip(id).unwrap().start, s(2.0));
        assert_eq!(st.status, "Added generator");
        assert_eq!(st.selected_generators(), vec![id]);
        assert!(st.undo());
        assert!(st.project.clip(id).is_none() && st.selected_generators().is_empty());

        // Dropped onto a free lane at the pointer, or on an empty lane otherwise.
        let lane = st.project.tracks[0].id;
        let a = st
            .add_generator_at(Generator::SOLID, Some(lane), s(1.0))
            .unwrap();
        assert_eq!(st.project.locate(a).unwrap().0, 0);
        let busy = st
            .add_generator_at(Generator::SOLID, Some(lane), s(2.0))
            .unwrap();
        assert_ne!(
            st.project.locate(busy).unwrap().0,
            0,
            "overlap goes to a new lane"
        );
        let audio = st.project.tracks[1].id;
        let b = st
            .add_generator_at(Generator::SOLID, Some(audio), s(0.0))
            .unwrap();
        assert_eq!(
            st.project.tracks[st.project.locate(b).unwrap().0].kind,
            TrackKind::Video
        );
        let c = st
            .add_generator_at(Generator::SOLID, None, s(-3.0))
            .unwrap();
        assert_eq!(st.project.clip(c).unwrap().start, Time::ZERO);

        // Edits skip other clips, report no-ops and leave the project alone then.
        st.dirty = false;
        assert!(st.update_generators(&[a], |g| g.set_from([1, 2, 3, 255])));
        assert!(st.dirty);
        assert!(!st.update_generators(&[a], |g| g.set_from([1, 2, 3, 255])));
        assert!(!st.update_generators(&[ClipId::new()], |g| g.set_from([9, 9, 9, 255])));
        assert_eq!(
            st.project
                .clip(a)
                .unwrap()
                .generator
                .unwrap()
                .primary_colour(),
            [1, 2, 3, 255]
        );
    }
}
