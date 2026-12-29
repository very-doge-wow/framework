use crate::effect::Effect;
use crate::generator::Generator;
use crate::keyframe::{Animated, Keyframes, Param};
use crate::settings::ProjectSettings;
use crate::time::{Rational, Time};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

/// Current on-disk project format version. Bump when the schema changes in a
/// way that older readers cannot handle and add a migration in [`Project::from_json`].
pub const PROJECT_FORMAT_VERSION: u32 = 12;
/// Version 3 added clip transforms; projects without them are still written as 2.
const TRANSFORM_FORMAT_VERSION: u32 = 3;
/// First format version with clip fades.
const FADE_FORMAT_VERSION: u32 = 4;
const TRANSITION_FORMAT_VERSION: u32 = 5;
/// First format version with generator clips.
const GENERATOR_FORMAT_VERSION: u32 = 6;
/// First format version with preview settings in the project settings.
const PREVIEW_FORMAT_VERSION: u32 = 7;
/// First format version with clips scaled to different widths and heights.
const STRETCH_FORMAT_VERSION: u32 = 8;
/// First format version with volumes of clips and lanes.
const VOLUME_FORMAT_VERSION: u32 = 9;
/// First format version with keyframes.
const KEYFRAME_FORMAT_VERSION: u32 = 10;
/// Oldest version that knows [`Clip::crop`].
const CROP_FORMAT_VERSION: u32 = 11;
/// First format version with effects.
const EFFECT_FORMAT_VERSION: u32 = 12;

#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid project file: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported project format version {found} (this build supports up to {supported})")]
    UnsupportedVersion { found: u32, supported: u32 },
    #[error("invalid project container: {0}")]
    Package(#[from] zip::result::ZipError),
    #[error("embedded media {0} is missing from the project container")]
    MissingEmbedded(String),
    #[error("unknown media id {0}")]
    UnknownMedia(MediaId),
    #[error("unknown track id {0}")]
    UnknownTrack(TrackId),
    #[error("media kind {media:?} cannot be placed on a {track:?} track")]
    IncompatibleTrack { media: MediaKind, track: TrackKind },
    #[error("clip overlaps an existing clip on the same track")]
    Overlap,
    #[error("unknown clip id {0}")]
    UnknownClip(ClipId),
    #[error("{0}")]
    InvalidEdit(&'static str),
}

macro_rules! id_type {
    ($name:ident) => {
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id_type!(MediaId);
id_type!(TrackId);
id_type!(ClipId);
id_type!(GroupId);

/// What effects and keyframes belong to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Owner {
    Clip(ClipId),
    Lane(TrackId),
}

impl From<ClipId> for Owner {
    fn from(id: ClipId) -> Self {
        Self::Clip(id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Video,
    Audio,
    Image,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoStreamInfo {
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rational,
    pub codec: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioStreamInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub codec: String,
}

/// Technical information about a media file, filled in by probing it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaInfo {
    pub kind: MediaKind,
    /// `None` for still images, which can be stretched to any length.
    pub duration: Option<Time>,
    pub video: Option<VideoStreamInfo>,
    pub audio: Option<AudioStreamInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaAsset {
    pub id: MediaId,
    /// Original location of the media; kept for embedded media as well.
    pub path: PathBuf,
    pub info: MediaInfo,
    /// Entry name inside the `.fwk` container when the media is embedded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedded: Option<String>,
    /// Byte range of the embedded media in the opened container (runtime only).
    #[serde(skip)]
    pub location: Option<EmbeddedLocation>,
}

/// Where the bytes of an embedded media file live on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedLocation {
    pub container: PathBuf,
    pub start: u64,
    pub len: u64,
}

impl MediaAsset {
    pub fn new(path: impl Into<PathBuf>, info: MediaInfo) -> Self {
        Self {
            id: MediaId::new(),
            path: path.into(),
            info,
            embedded: None,
            location: None,
        }
    }

    /// Path to hand to FFmpeg: the original file, or an FFmpeg `subfile:` URL
    /// reading the uncompressed entry straight out of the `.fwk` container.
    pub fn source(&self) -> PathBuf {
        match &self.location {
            Some(loc) => PathBuf::from(format!(
                "subfile,,start,{},end,{},,:{}",
                loc.start,
                loc.start + loc.len,
                loc.container.display()
            )),
            None => self.path.clone(),
        }
    }

    pub fn kind(&self) -> MediaKind {
        self.info.kind
    }

    pub fn display_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.to_string_lossy().into_owned())
    }

    /// Default length of a clip created from this asset.
    pub fn default_clip_duration(&self) -> Time {
        self.info.duration.unwrap_or(Time::from_seconds(5.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    /// Video tracks hold video and image clips. Their audio is mixed too.
    Video,
    Audio,
}

impl TrackKind {
    pub fn accepts(self, media: MediaKind) -> bool {
        match self {
            TrackKind::Video => matches!(media, MediaKind::Video | MediaKind::Image),
            TrackKind::Audio => matches!(media, MediaKind::Audio | MediaKind::Video),
        }
    }
}

/// The parts of a picture cut off at its edges, as fractions of its width or
/// height. The rest stays where it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Crop {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Crop {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }

    /// The same with every value from 0 to 1.
    pub fn clamped(self) -> Self {
        let part = |v: f64| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        Self {
            left: part(self.left),
            top: part(self.top),
            right: part(self.right),
            bottom: part(self.bottom),
        }
    }
}

/// Where and how a video or image clip is drawn on the output frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Transform {
    /// Horizontal offset of the picture centre, as a fraction of the output width.
    pub x: f64,
    /// Vertical offset of the picture centre, as a fraction of the output height (down is positive).
    pub y: f64,
    /// Width relative to fitting the whole picture into the frame.
    pub scale: f64,
    /// Height relative to the width: the picture is `scale` times the fitted
    /// size wide and `scale * aspect` times that tall. 1 keeps its proportions.
    pub aspect: f64,
    /// 0 is invisible, 1 is opaque.
    pub opacity: f64,
    /// Clockwise rotation around the picture centre, in degrees.
    pub rotation: f64,
}

impl Transform {
    pub const IDENTITY: Self = Self {
        x: 0.0,
        y: 0.0,
        scale: 1.0,
        aspect: 1.0,
        opacity: 1.0,
        rotation: 0.0,
    };
    pub const MIN_SCALE: f64 = 0.01;
    pub const MAX_SCALE: f64 = 4.0;

    /// Height relative to fitting the whole picture into the frame.
    pub fn height_scale(&self) -> f64 {
        self.scale * self.aspect
    }

    /// Sets the width to `factor` times the fitted size. With
    /// `keep_proportions` the height follows, otherwise it stays as it is.
    pub fn set_width_scale(&mut self, factor: f64, keep_proportions: bool) {
        if keep_proportions {
            // Stops where either side reaches its limit, so neither is cut short.
            let min = Self::MIN_SCALE.max(Self::MIN_SCALE / self.aspect);
            let max = Self::MAX_SCALE.min(Self::MAX_SCALE / self.aspect);
            self.scale = factor.max(min).min(max);
        } else {
            let factor = factor.clamp(Self::MIN_SCALE, Self::MAX_SCALE);
            self.aspect = self.height_scale() / factor;
            self.scale = factor;
        }
        *self = self.clamped();
    }

    /// Sets the height to `factor` times the fitted size. With
    /// `keep_proportions` the width follows, otherwise it stays as it is.
    pub fn set_height_scale(&mut self, factor: f64, keep_proportions: bool) {
        if keep_proportions {
            self.set_width_scale(factor / self.aspect, true);
        } else {
            self.aspect = factor / self.scale;
            *self = self.clamped();
        }
    }

    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    /// The same transform with every value in its valid range: both the
    /// width and the height scale are between [`Self::MIN_SCALE`] and
    /// [`Self::MAX_SCALE`].
    pub fn clamped(self) -> Self {
        let finite = |v: f64, d: f64| if v.is_finite() { v } else { d };
        let scale = finite(self.scale, 1.0).clamp(Self::MIN_SCALE, Self::MAX_SCALE);
        let height = (scale * finite(self.aspect, 1.0)).clamp(Self::MIN_SCALE, Self::MAX_SCALE);
        Self {
            x: finite(self.x, 0.0).clamp(-2.0, 2.0),
            y: finite(self.y, 0.0).clamp(-2.0, 2.0),
            scale,
            aspect: height / scale,
            opacity: finite(self.opacity, 1.0).clamp(0.0, 1.0),
            rotation: finite(self.rotation, 0.0).clamp(-3600.0, 3600.0),
        }
    }
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// A placement of (part of) a media asset on a track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: ClipId,
    /// The media file the clip plays; `None` for generator clips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaId>,
    /// The picture of a generator clip, which has no media.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<Generator>,
    /// Position of the clip's first frame on the timeline.
    pub start: Time,
    /// Offset into the source media where the clip begins.
    pub source_in: Time,
    pub duration: Time,
    /// Grouped clips are moved, split and deleted together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupId>,
    /// Set on a video clip whose audio was placed on its own audio lane, so
    /// it is not mixed twice.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub audio_detached: bool,
    #[serde(default, skip_serializing_if = "Transform::is_identity")]
    pub transform: Transform,
    /// Length of the fade up from transparent and silent at the clip's start.
    #[serde(default, skip_serializing_if = "Time::is_zero")]
    pub fade_in: Time,
    /// Length of the fade down to transparent and silent at the clip's end.
    #[serde(default, skip_serializing_if = "Time::is_zero")]
    pub fade_out: Time,
    /// Transition from the previous clip on the lane, centred on the cut where
    /// this clip starts. Ignored while the clips do not touch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_in: Option<crate::transition::Transition>,
    /// Volume in decibels; see [`crate::volume`] for the limits.
    #[serde(default, skip_serializing_if = "crate::volume::is_unity")]
    pub gain_db: f64,
    /// Settings that change over time instead of having the values above.
    #[serde(default, skip_serializing_if = "Keyframes::is_empty")]
    pub keyframes: Keyframes,
    #[serde(default, skip_serializing_if = "Crop::is_none")]
    pub crop: Crop,
    /// Applied to the cropped picture, first to last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

impl Clip {
    pub fn new(media: MediaId, start: Time, source_in: Time, duration: Time) -> Self {
        Self {
            id: ClipId::new(),
            media: Some(media),
            generator: None,
            start,
            source_in,
            duration,
            group: None,
            audio_detached: false,
            transform: Transform::IDENTITY,
            fade_in: Time::ZERO,
            fade_out: Time::ZERO,
            transition_in: None,
            gain_db: 0.0,
            crop: Crop::default(),
            effects: Vec::new(),
            keyframes: Keyframes::default(),
        }
    }

    /// A clip showing a generated picture instead of media.
    pub fn generated(generator: Generator, start: Time, duration: Time) -> Self {
        Self {
            media: None,
            generator: Some(generator),
            ..Self::new(MediaId::new(), start, Time::ZERO, duration)
        }
    }

    /// Fade in and out lengths that fit the clip: each at most its duration,
    /// and shortened proportionally when together they are longer.
    pub fn fades(&self) -> (Time, Time) {
        let d = self.duration.flicks().max(0);
        let fade_in = self.fade_in.flicks().clamp(0, d);
        let fade_out = self.fade_out.flicks().clamp(0, d);
        let sum = i128::from(fade_in) + i128::from(fade_out);
        if sum <= i128::from(d) {
            return (Time::from_flicks(fade_in), Time::from_flicks(fade_out));
        }
        let fit = |v: i64| Time::from_flicks((i128::from(v) * i128::from(d) / sum) as i64);
        (fit(fade_in), fit(fade_out))
    }

    /// Opacity and volume factor from the fades at timeline time `t`, 0 to 1.
    pub fn fade_gain(&self, t: Time) -> f64 {
        let (fade_in, fade_out) = self.fades();
        let mut gain: f64 = 1.0;
        if !fade_in.is_zero() {
            gain = gain.min((t - self.start).as_seconds() / fade_in.as_seconds());
        }
        if !fade_out.is_zero() {
            gain = gain.min((self.end() - t).as_seconds() / fade_out.as_seconds());
        }
        gain.clamp(0.0, 1.0)
    }

    pub fn has_fades(&self) -> bool {
        !self.fade_in.is_zero() || !self.fade_out.is_zero()
    }

    pub fn end(&self) -> Time {
        self.start + self.duration
    }

    pub fn contains(&self, t: Time) -> bool {
        t >= self.start && t < self.end()
    }

    /// Maps a timeline time to the corresponding time in the source media.
    pub fn source_time(&self, timeline: Time) -> Time {
        self.source_in + (timeline - self.start)
    }

    pub fn overlaps(&self, start: Time, end: Time) -> bool {
        self.start < end && start < self.end()
    }
}

/// A timeline lane. For video tracks, a higher index in [`Project::tracks`]
/// is composited on top of lower ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub kind: TrackKind,
    pub name: String,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub hidden: bool,
    /// While any lane of a kind is soloed, only soloed lanes of that kind play.
    #[serde(default)]
    pub solo: bool,
    /// Volume of the whole lane in decibels, on top of that of its clips.
    #[serde(default, skip_serializing_if = "crate::volume::is_unity")]
    pub gain_db: f64,
    /// Applied to every clip of the lane, after the effects of the clip.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
    /// The keyframes of the effects.
    #[serde(default, skip_serializing_if = "Keyframes::is_empty")]
    pub keyframes: Keyframes,
    /// Clips sorted by start time, never overlapping.
    pub clips: Vec<Clip>,
}

impl Track {
    pub fn new(kind: TrackKind, name: impl Into<String>) -> Self {
        Self {
            id: TrackId::new(),
            kind,
            name: name.into(),
            muted: false,
            hidden: false,
            solo: false,
            gain_db: 0.0,
            effects: Vec::new(),
            keyframes: Keyframes::default(),
            clips: Vec::new(),
        }
    }

    pub fn end(&self) -> Time {
        self.clips.iter().map(Clip::end).max().unwrap_or(Time::ZERO)
    }

    pub fn clip_at(&self, t: Time) -> Option<&Clip> {
        self.clips.iter().find(|c| c.contains(t))
    }

    pub(crate) fn insert_sorted(&mut self, clip: Clip) -> Result<(), ProjectError> {
        if self
            .clips
            .iter()
            .any(|c| c.overlaps(clip.start, clip.end()))
        {
            return Err(ProjectError::Overlap);
        }
        let idx = self.clips.partition_point(|c| c.start < clip.start);
        self.clips.insert(idx, clip);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub format_version: u32,
    pub name: String,
    pub settings: ProjectSettings,
    pub media: Vec<MediaAsset>,
    pub tracks: Vec<Track>,
}

impl Default for Project {
    fn default() -> Self {
        Self::new("Untitled")
    }
}

impl Project {
    /// Creates an empty project with one video and one audio track.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            format_version: PROJECT_FORMAT_VERSION,
            name: name.into(),
            settings: ProjectSettings::default(),
            media: Vec::new(),
            tracks: vec![
                Track::new(TrackKind::Video, "V1"),
                Track::new(TrackKind::Audio, "A1"),
            ],
        }
    }

    pub fn duration(&self) -> Time {
        self.tracks
            .iter()
            .map(Track::end)
            .max()
            .unwrap_or(Time::ZERO)
    }

    pub fn media(&self, id: MediaId) -> Option<&MediaAsset> {
        self.media.iter().find(|m| m.id == id)
    }

    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    /// The media whose sound `clip` plays; `None` for pictures and for videos
    /// whose audio is on its own lane.
    pub fn sound_of(&self, clip: &Clip) -> Option<&MediaAsset> {
        let asset = self.media(clip.media?)?;
        (asset.kind() != MediaKind::Image && asset.info.audio.is_some() && !clip.audio_detached)
            .then_some(asset)
    }

    pub fn add_media(&mut self, asset: MediaAsset) -> MediaId {
        let id = asset.id;
        self.media.push(asset);
        id
    }

    pub fn add_track(&mut self, kind: TrackKind) -> TrackId {
        let n = self.tracks.iter().filter(|t| t.kind == kind).count() + 1;
        let prefix = match kind {
            TrackKind::Video => "V",
            TrackKind::Audio => "A",
        };
        let track = Track::new(kind, format!("{prefix}{n}"));
        let id = track.id;
        self.tracks.push(track);
        id
    }

    /// Places a clip on a track after validating it.
    pub fn add_clip(&mut self, track: TrackId, clip: Clip) -> Result<ClipId, ProjectError> {
        let media_kind = match (clip.media, clip.generator) {
            (Some(id), None) => Some(self.media(id).ok_or(ProjectError::UnknownMedia(id))?.kind()),
            (None, Some(_)) => None,
            _ => {
                return Err(ProjectError::InvalidEdit(
                    "a clip needs either media or a generator",
                ));
            }
        };
        let track = self
            .tracks
            .iter_mut()
            .find(|t| t.id == track)
            .ok_or(ProjectError::UnknownTrack(track))?;
        match media_kind {
            Some(media) if !track.kind.accepts(media) => {
                return Err(ProjectError::IncompatibleTrack {
                    media,
                    track: track.kind,
                });
            }
            None if track.kind != TrackKind::Video => {
                return Err(ProjectError::InvalidEdit(
                    "generators only go on video lanes",
                ));
            }
            _ => {}
        }
        let id = clip.id;
        track.insert_sorted(clip)?;
        Ok(id)
    }

    /// Appends the whole asset to the end of a track.
    pub fn append_media(&mut self, track: TrackId, media: MediaId) -> Result<ClipId, ProjectError> {
        let asset = self.media(media).ok_or(ProjectError::UnknownMedia(media))?;
        let duration = asset.default_clip_duration();
        let start = self
            .track(track)
            .ok_or(ProjectError::UnknownTrack(track))?
            .end();
        self.add_clip(track, Clip::new(media, start, Time::ZERO, duration))
    }

    /// The first video or audio track that accepts this media kind, creating one if needed.
    pub fn default_track_for(&mut self, kind: MediaKind) -> TrackId {
        let wanted = match kind {
            MediaKind::Audio => TrackKind::Audio,
            MediaKind::Video | MediaKind::Image => TrackKind::Video,
        };
        match self.tracks.iter().find(|t| t.kind == wanted) {
            Some(t) => t.id,
            None => self.add_track(wanted),
        }
    }

    pub fn animated(&self, owner: Owner) -> Option<&dyn Animated> {
        match owner {
            Owner::Clip(id) => self.clip(id).map(|c| c as _),
            Owner::Lane(id) => self.track(id).map(|t| t as _),
        }
    }

    pub fn animated_mut(&mut self, owner: Owner) -> Option<&mut dyn Animated> {
        match owner {
            Owner::Clip(id) => self.clip_mut(id).ok().map(|c| c as _),
            Owner::Lane(id) => self.tracks.iter_mut().find(|t| t.id == id).map(|t| t as _),
        }
    }

    /// The effects that change the picture of `clip` at `t`: its own and then
    /// those of its lane.
    pub fn effects_at(&self, clip: &Clip, t: Time) -> Vec<Effect> {
        let mut effects = clip.effects_at(t);
        let has_effects = |tr: &&Track| !tr.effects.is_empty();
        let mut lanes = self.tracks.iter().filter(has_effects);
        if let Some(lane) = lanes.find(|tr| tr.clips.iter().any(|c| c.id == clip.id)) {
            effects.extend(lane.effects_at(t));
        }
        effects
    }

    /// Serialises the project with the oldest format version that can read it,
    /// so older editors refuse files whose features they would drop on save.
    pub fn to_json(&self) -> Result<String, ProjectError> {
        let clips = || self.tracks.iter().flat_map(|t| &t.clips);
        let mut value = serde_json::to_value(self)?;
        let has_volume =
            self.tracks.iter().any(|t| t.gain_db != 0.0) || clips().any(|c| c.gain_db != 0.0);
        let crops = |c: &Clip| !c.crop.is_none() || Param::CROP.iter().any(|p| c.is_animated(*p));
        let has_effects = self.tracks.iter().any(|t| !t.effects.is_empty())
            || clips().any(|c| !c.effects.is_empty());
        value["format_version"] = if has_effects {
            EFFECT_FORMAT_VERSION
        } else if clips().any(crops) {
            CROP_FORMAT_VERSION
        } else if clips().any(|c| !c.keyframes.is_empty()) {
            KEYFRAME_FORMAT_VERSION
        } else if has_volume {
            VOLUME_FORMAT_VERSION
        } else if clips().any(|c| c.transform.aspect != 1.0) {
            STRETCH_FORMAT_VERSION
        } else if !self.settings.preview.is_default() {
            PREVIEW_FORMAT_VERSION
        } else if clips().any(|c| c.generator.is_some()) {
            GENERATOR_FORMAT_VERSION
        } else if clips().any(|c| c.transition_in.is_some()) {
            TRANSITION_FORMAT_VERSION
        } else if clips().any(Clip::has_fades) {
            FADE_FORMAT_VERSION
        } else if clips().any(|c| !c.transform.is_identity()) {
            TRANSFORM_FORMAT_VERSION
        } else {
            2
        }
        .into();
        Ok(serde_json::to_string_pretty(&value)?)
    }

    pub fn from_json(json: &str) -> Result<Self, ProjectError> {
        #[derive(Deserialize)]
        struct VersionProbe {
            format_version: u32,
        }
        let probe: VersionProbe = serde_json::from_str(json)?;
        if probe.format_version > PROJECT_FORMAT_VERSION {
            return Err(ProjectError::UnsupportedVersion {
                found: probe.format_version,
                supported: PROJECT_FORMAT_VERSION,
            });
        }
        // Once loaded, the project is in the current model.
        let mut project: Self = serde_json::from_str(json)?;
        project.format_version = PROJECT_FORMAT_VERSION;
        for track in &mut project.tracks {
            crate::keyframe::normalize(track);
            for clip in &mut track.clips {
                crate::keyframe::normalize(clip);
            }
        }
        Ok(project)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generator::Generator;

    #[test]
    fn fades_fit_the_clip_and_ramp_linearly() {
        let s = Time::from_seconds;
        let mut clip = Clip::new(MediaId::new(), s(10.0), Time::ZERO, s(4.0));
        assert!(!clip.has_fades());
        assert_eq!(clip.fade_gain(s(10.0)), 1.0);
        assert!(!serde_json::to_string(&clip).unwrap().contains("fade_"));
        clip.fade_in = s(1.0);
        clip.fade_out = s(2.0);
        assert_eq!(clip.fades(), (s(1.0), s(2.0)));
        for (t, g) in [
            (9.0, 0.0),
            (10.0, 0.0),
            (10.5, 0.5),
            (11.0, 1.0),
            (13.0, 0.5),
            (14.0, 0.0),
        ] {
            assert!((clip.fade_gain(s(t)) - g).abs() < 1e-9, "{t}");
        }
        // Too long together: shortened in proportion.
        clip.fade_in = s(3.0);
        clip.fade_out = s(3.0);
        assert_eq!(clip.fades(), (s(2.0), s(2.0)));
        clip.fade_in = Time::from_flicks(-5);
        clip.fade_out = Time::ZERO;
        assert_eq!(clip.fades(), (Time::ZERO, Time::ZERO));
    }

    #[test]
    fn transform_defaults_clamps_and_serializes() {
        let mut clip = Clip::new(
            MediaId::new(),
            Time::ZERO,
            Time::ZERO,
            Time::from_seconds(1.0),
        );
        assert!(clip.transform.is_identity());
        let json = serde_json::to_string(&clip).unwrap();
        assert!(!json.contains("transform"));
        clip.transform.scale = 0.5;
        let json = serde_json::to_string(&clip).unwrap();
        let back: Clip = serde_json::from_str(&json).unwrap();
        assert_eq!(back.transform.scale, 0.5);
        assert_eq!(back.transform.opacity, 1.0);
        let wild = Transform {
            x: f64::NAN,
            y: -9.0,
            scale: 99.0,
            aspect: 0.0,
            opacity: -1.0,
            rotation: f64::INFINITY,
        }
        .clamped();
        assert_eq!(
            wild,
            Transform {
                x: 0.0,
                y: -2.0,
                scale: Transform::MAX_SCALE,
                aspect: Transform::MIN_SCALE / Transform::MAX_SCALE,
                opacity: 0.0,
                rotation: 0.0,
            }
        );
        assert_eq!(Transform::default(), Transform::IDENTITY);
    }

    fn video_asset(seconds: f64) -> MediaAsset {
        MediaAsset::new(
            "clip.mp4",
            MediaInfo {
                kind: MediaKind::Video,
                duration: Some(Time::from_seconds(seconds)),
                video: Some(VideoStreamInfo {
                    width: 1920,
                    height: 1080,
                    frame_rate: Rational::new(30, 1),
                    codec: "h264".into(),
                }),
                audio: None,
            },
        )
    }

    #[test]
    fn append_places_clips_back_to_back() {
        let mut p = Project::new("test");
        let m = p.add_media(video_asset(2.0));
        let v1 = p.default_track_for(MediaKind::Video);
        p.append_media(v1, m).unwrap();
        p.append_media(v1, m).unwrap();
        let track = p.track(v1).unwrap();
        assert_eq!(track.clips[1].start, Time::from_seconds(2.0));
        assert_eq!(p.duration(), Time::from_seconds(4.0));
    }

    #[test]
    fn overlapping_clips_are_rejected() {
        let mut p = Project::new("test");
        let m = p.add_media(video_asset(2.0));
        let v1 = p.default_track_for(MediaKind::Video);
        p.append_media(v1, m).unwrap();
        let clip = Clip::new(
            m,
            Time::from_seconds(1.0),
            Time::ZERO,
            Time::from_seconds(1.0),
        );
        assert!(matches!(p.add_clip(v1, clip), Err(ProjectError::Overlap)));
    }

    #[test]
    fn images_cannot_go_on_audio_tracks() {
        let mut p = Project::new("test");
        let mut asset = video_asset(0.0);
        asset.info.kind = MediaKind::Image;
        asset.info.duration = None;
        let m = p.add_media(asset);
        let a1 = p.default_track_for(MediaKind::Audio);
        assert!(matches!(
            p.append_media(a1, m),
            Err(ProjectError::IncompatibleTrack { .. })
        ));
    }

    #[test]
    fn json_round_trip() {
        let mut p = Project::new("test");
        let m = p.add_media(video_asset(2.0));
        let v1 = p.default_track_for(MediaKind::Video);
        p.append_media(v1, m).unwrap();
        let back = Project::from_json(&p.to_json().unwrap()).unwrap();
        assert_eq!(p, back);
    }

    #[test]
    fn width_and_height_scale_separately_or_together() {
        let size = |t: &Transform| (t.scale, t.height_scale());
        let mut t = Transform::IDENTITY;
        // Locked: the other side follows.
        t.set_width_scale(2.0, true);
        assert_eq!(size(&t), (2.0, 2.0));
        t.set_height_scale(1.0, true);
        assert_eq!(size(&t), (1.0, 1.0));
        // Unlocked: only the edited side changes.
        t.set_width_scale(2.0, false);
        assert_eq!(size(&t), (2.0, 1.0));
        t.set_height_scale(0.5, false);
        assert_eq!(size(&t), (2.0, 0.5));
        // A locked edit keeps the stretch that is there.
        t.set_width_scale(1.0, true);
        assert_eq!(size(&t), (1.0, 0.25));
        t.set_height_scale(0.5, true);
        assert_eq!(size(&t), (2.0, 0.5));
        // Both sides stay within the valid range, whichever is edited.
        t.set_width_scale(100.0, true);
        let (w, h) = size(&t);
        assert_eq!(w, Transform::MAX_SCALE);
        assert!((h - 1.0).abs() < 1e-9, "{h}");
        // The taller side reaches the limit first and keeps the proportions.
        let mut tall = Transform {
            scale: 0.5,
            aspect: 4.0,
            ..Transform::IDENTITY
        };
        tall.set_width_scale(3.0, true);
        assert_eq!(size(&tall), (1.0, Transform::MAX_SCALE));
        tall.set_height_scale(0.0, true);
        assert_eq!(size(&tall), (Transform::MIN_SCALE, 0.04));
        t.set_height_scale(100.0, false);
        assert_eq!(size(&t).1, Transform::MAX_SCALE);
        t.set_height_scale(0.0, false);
        assert_eq!(size(&t).1, Transform::MIN_SCALE);
        t.set_width_scale(0.0, false);
        assert_eq!(size(&t), (Transform::MIN_SCALE, Transform::MIN_SCALE));
        // Old files have no aspect: the picture keeps its proportions.
        let old: Transform = serde_json::from_str(r#"{"scale": 0.5}"#).unwrap();
        assert_eq!(old.aspect, 1.0);
    }

    #[test]
    fn volumes_raise_the_format_version_and_round_trip() {
        let version = |p: &Project| {
            let v: serde_json::Value = serde_json::from_str(&p.to_json().unwrap()).unwrap();
            v["format_version"].as_u64().unwrap()
        };
        let mut lane = Project::new("lane");
        assert_eq!(version(&lane), 2);
        lane.tracks[0].gain_db = -6.0;
        let mut clip = Project::new("clip");
        let solid = Clip::generated(Generator::SOLID, Time::ZERO, Time::from_seconds(1.0));
        clip.add_clip(clip.tracks[0].id, solid).unwrap();
        clip.tracks[0].clips[0].gain_db = 3.0;
        for p in [lane, clip] {
            assert_eq!(version(&p), 9);
            assert_eq!(Project::from_json(&p.to_json().unwrap()).unwrap(), p);
        }
    }

    #[test]
    fn stretched_clips_raise_the_format_version() {
        let mut p = Project::new("s");
        let v1 = p.tracks[0].id;
        let id = p
            .add_clip(
                v1,
                Clip::generated(Generator::SOLID, Time::ZERO, Time::from_seconds(1.0)),
            )
            .unwrap();
        let version = |p: &Project| {
            let v: serde_json::Value = serde_json::from_str(&p.to_json().unwrap()).unwrap();
            v["format_version"].as_u64().unwrap()
        };
        assert_eq!(version(&p), 6);
        let (t, c) = p.locate(id).unwrap();
        p.tracks[t].clips[c].transform.set_width_scale(2.0, false);
        assert_eq!(version(&p), 8);
        assert_eq!(Project::from_json(&p.to_json().unwrap()).unwrap(), p);
    }

    #[test]
    fn format_version_follows_the_features_used() {
        let mut p = Project::new("v");
        let m = p.add_media(MediaAsset::new(
            "a.png",
            MediaInfo {
                kind: MediaKind::Image,
                duration: None,
                video: None,
                audio: None,
            },
        ));
        let v1 = p.tracks[0].id;
        let id = p
            .add_clip(
                v1,
                Clip::new(m, Time::ZERO, Time::ZERO, Time::from_seconds(1.0)),
            )
            .unwrap();
        let version = |p: &Project| -> u64 {
            let v: serde_json::Value = serde_json::from_str(&p.to_json().unwrap()).unwrap();
            v["format_version"].as_u64().unwrap()
        };
        assert_eq!(version(&p), 2);
        let (t, c) = p.locate(id).unwrap();
        p.tracks[t].clips[c].transform.opacity = 0.5;
        assert_eq!(version(&p), 3);
        assert!(Project::from_json(&p.to_json().unwrap()).is_ok());
        p.tracks[t].clips[c].fade_out = Time::from_seconds(0.5);
        assert_eq!(version(&p), 4);
        let next = p
            .add_clip(
                v1,
                Clip::new(
                    m,
                    Time::from_seconds(1.0),
                    Time::ZERO,
                    Time::from_seconds(1.0),
                ),
            )
            .unwrap();
        p.set_transitions(
            &[next],
            Some(crate::Transition::new(crate::TransitionKind::Dissolve)),
        )
        .unwrap();
        assert_eq!(version(&p), 5);
        assert_eq!(
            Project::from_json(&p.to_json().unwrap())
                .unwrap()
                .clip(next)
                .unwrap()
                .transition_in,
            p.clip(next).unwrap().transition_in
        );
        p.set_transitions(&[next], None).unwrap();
        assert_eq!(version(&p), 4);
        assert_eq!(Project::from_json(&p.to_json().unwrap()).unwrap(), p);
        // The picture format was always part of the file: a vertical project
        // does not need a newer reader, preview settings do.
        p.settings.set_aspect(9, 16);
        assert_eq!(version(&p), 4);
        p.settings.preview.max_fps = Some(15);
        assert_eq!(version(&p), 7);
        assert_eq!(Project::from_json(&p.to_json().unwrap()).unwrap(), p);
        p.settings.preview.max_fps = None;
        assert_eq!(version(&p), 4);
    }

    #[test]
    fn generator_clips_have_no_media_and_need_a_video_lane() {
        let s = Time::from_seconds;
        let mut p = Project::new("gen");
        let (v1, a1) = (p.tracks[0].id, p.tracks[1].id);
        let clip = Clip::generated(Generator::SOLID, s(1.0), s(2.0));
        assert!(clip.media.is_none());
        let json = serde_json::to_string(&clip).unwrap();
        assert!(json.contains("generator") && !json.contains("\"media\""));
        let id = p.add_clip(v1, clip.clone()).unwrap();
        assert_eq!(p.clip(id).unwrap().generator, Some(Generator::SOLID));
        let on_audio = Clip::generated(Generator::SOLID, s(0.0), s(1.0));
        assert!(matches!(
            p.add_clip(a1, on_audio),
            Err(ProjectError::InvalidEdit(_))
        ));
        let overlapping = Clip::generated(Generator::SOLID, s(2.0), s(1.0));
        assert!(matches!(
            p.add_clip(v1, overlapping),
            Err(ProjectError::Overlap)
        ));
        let mut both = Clip::generated(Generator::SOLID, s(5.0), s(1.0));
        both.media = Some(MediaId::new());
        assert!(matches!(
            p.add_clip(v1, both),
            Err(ProjectError::InvalidEdit(_))
        ));
        let mut neither = Clip::generated(Generator::SOLID, s(5.0), s(1.0));
        neither.generator = None;
        assert!(matches!(
            p.add_clip(v1, neither),
            Err(ProjectError::InvalidEdit(_))
        ));
        let mut unknown = Clip::generated(Generator::SOLID, s(5.0), s(1.0));
        unknown.generator = None;
        unknown.media = Some(MediaId::new());
        assert!(matches!(
            p.add_clip(v1, unknown),
            Err(ProjectError::UnknownMedia(_))
        ));
    }

    #[test]
    fn media_clips_serialise_without_generator_fields() {
        let clip = Clip::new(
            MediaId::new(),
            Time::ZERO,
            Time::ZERO,
            Time::from_seconds(1.0),
        );
        let value = serde_json::to_value(&clip).unwrap();
        assert!(value.get("media").is_some_and(|m| m.is_string()));
        assert!(value.get("generator").is_none());
        // A clip as written by earlier versions still loads.
        let back: Clip = serde_json::from_value(value).unwrap();
        assert_eq!(back, clip);
    }

    #[test]
    fn generators_raise_the_format_version_and_round_trip() {
        let mut p = Project::new("gen");
        let v1 = p.tracks[0].id;
        p.add_clip(
            v1,
            Clip::generated(
                Generator::LINEAR_GRADIENT,
                Time::ZERO,
                Time::from_seconds(1.0),
            ),
        )
        .unwrap();
        let json = p.to_json().unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["format_version"], 6);
        assert_eq!(Project::from_json(&json).unwrap(), p);
    }

    #[test]
    fn newer_format_versions_are_rejected() {
        let mut p = Project::new("test");
        p.format_version = PROJECT_FORMAT_VERSION + 1;
        let json = serde_json::to_string(&p).unwrap();
        assert!(matches!(
            Project::from_json(&json),
            Err(ProjectError::UnsupportedVersion { .. })
        ));
    }
}
