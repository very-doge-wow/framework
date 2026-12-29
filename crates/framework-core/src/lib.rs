//! Core data model for Framework: time, projects, timelines and export profiles.
//!
//! This crate is deliberately free of FFmpeg and GUI dependencies so it can be
//! unit-tested quickly and shared by every frontend.

pub mod clipboard;
pub mod edit;
pub mod effect;
pub mod generator;
pub mod keyframe;
pub mod package;
pub mod profile;
pub mod project;
pub mod settings;
pub mod time;
pub mod transition;
pub mod volume;

pub use clipboard::{Clipboard, CopiedClip, PasteTarget};
pub use effect::{Effect, EffectId, EffectKind, EffectParam, ParamSpec, Unit};
pub use generator::{Generator, GeneratorCategory, GeneratorType, GradientKind, Point, Rgba};
pub use keyframe::{Animated, Interpolation, Keyframe, Keyframes, Param};
pub use package::{PROJECT_EXTENSION, PROJECT_MIME, SaveMode};
pub use profile::{AudioCodec, AudioSettings, Container, ExportProfile, VideoCodec, VideoSettings};
pub use project::{
    AudioStreamInfo, Clip, ClipId, Crop, EmbeddedLocation, GroupId, MediaAsset, MediaId, MediaInfo,
    MediaKind, Owner, Project, ProjectError, Track, TrackId, TrackKind, Transform, VideoStreamInfo,
};
pub use settings::{ASPECT_RATIOS, PreviewScale, PreviewSettings, ProjectSettings, SHORT_SIDES};
pub use time::{Rational, Time};
pub use transition::{Cut, Direction, Shape, Transition, TransitionKind, crossfade_gains};
pub use volume::{MAX_GAIN_DB, MIN_GAIN_DB, gain_factor};
