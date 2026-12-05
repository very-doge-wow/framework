//! The picture format of a project and how its preview is rendered.
use crate::time::{Rational, Time};
use serde::{Deserialize, Serialize};

/// Smallest and largest width or height the editor accepts.
pub const MIN_DIMENSION: u32 = 16;
pub const MAX_DIMENSION: u32 = 8192;

/// Preview resolution relative to the project's target resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewScale {
    Full,
    #[default]
    Half,
    Quarter,
}

impl PreviewScale {
    pub const ALL: [PreviewScale; 3] = [Self::Full, Self::Half, Self::Quarter];

    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "Full",
            Self::Half => "1/2",
            Self::Quarter => "1/4",
        }
    }

    fn divisor(self) -> u32 {
        match self {
            Self::Full => 1,
            Self::Half => 2,
            Self::Quarter => 4,
        }
    }
}

/// How the preview is rendered. Lower settings keep playback smooth on slow
/// machines; the picture always has the project's aspect ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PreviewSettings {
    pub scale: PreviewScale,
    /// Most preview frames per second during playback; `None` follows the
    /// project's frame rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fps: Option<u32>,
}

impl PreviewSettings {
    /// Frame-rate limits offered for the preview.
    pub const FPS_LIMITS: [Option<u32>; 5] = [None, Some(30), Some(24), Some(15), Some(10)];

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn fps_label(fps: Option<u32>) -> String {
        fps.map_or_else(|| "Project fps".into(), |f| format!("{f} fps"))
    }
}

/// Aspect ratios offered for the picture, as width : height.
pub const ASPECT_RATIOS: [(&str, u32, u32); 7] = [
    ("16:9", 16, 9),
    ("9:16", 9, 16),
    ("4:3", 4, 3),
    ("1:1", 1, 1),
    ("4:5", 4, 5),
    ("5:4", 5, 4),
    ("21:9", 21, 9),
];

/// Resolutions offered for the picture, by the length of the shorter side.
pub const SHORT_SIDES: [(&str, u32); 5] = [
    ("480p", 480),
    ("720p", 720),
    ("1080p", 1080),
    ("1440p", 1440),
    ("4K", 2160),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectSettings {
    /// Target resolution: the size of the exported picture and the shape of
    /// the preview.
    pub width: u32,
    pub height: u32,
    /// Target frame rate.
    pub frame_rate: Rational,
    pub sample_rate: u32,
    #[serde(default, skip_serializing_if = "PreviewSettings::is_default")]
    pub preview: PreviewSettings,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            frame_rate: Rational::new(30, 1),
            sample_rate: 48_000,
            preview: PreviewSettings::default(),
        }
    }
}

/// The nearest even number to `v`, within the accepted dimensions. H.264 with
/// 4:2:0 chroma needs even sizes.
fn even(v: f64) -> u32 {
    let n = (v / 2.0).round().max(0.0) as u32 * 2;
    n.clamp(MIN_DIMENSION, MAX_DIMENSION)
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl ProjectSettings {
    /// Width : height. A standard ratio from [`ASPECT_RATIOS`] that the size
    /// matches to within a pixel (even sizes cannot be exactly 16 : 9 at 480p)
    /// is returned as that ratio, any other size in lowest terms.
    pub fn aspect(&self) -> (u32, u32) {
        let (w, h) = (f64::from(self.width), f64::from(self.height));
        let standard = ASPECT_RATIOS.iter().find(|(_, aw, ah)| {
            let (aw, ah) = (f64::from(*aw), f64::from(*ah));
            (w - h * aw / ah).abs() <= 1.0 && (h - w * ah / aw).abs() <= 1.0
        });
        match standard {
            Some((_, aw, ah)) => (*aw, *ah),
            None => {
                let g = gcd(self.width, self.height).max(1);
                (self.width / g, self.height / g)
            }
        }
    }

    /// The name of the aspect ratio, such as "16:9" or "1001:540".
    pub fn aspect_label(&self) -> String {
        let (w, h) = self.aspect();
        format!("{w}:{h}")
    }

    /// Changes the shape of the picture to `width : height`, keeping the
    /// shorter side. Sizes are rounded to even numbers.
    pub fn set_aspect(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        let short = f64::from(self.width.min(self.height));
        let (w, h) = (f64::from(width), f64::from(height));
        if width >= height {
            self.height = even(short);
            self.width = even(short * w / h);
        } else {
            self.width = even(short);
            self.height = even(short * h / w);
        }
    }

    /// Scales the picture so that its shorter side is `short` pixels, keeping
    /// its aspect ratio (see [`Self::aspect`]), so that 480p and then 720p
    /// give 1280 × 720 again and not 1282 × 720.
    pub fn set_short_side(&mut self, short: u32) {
        let (aw, ah) = self.aspect();
        if aw == 0 || ah == 0 {
            return;
        }
        let (aw, ah) = (f64::from(aw), f64::from(ah));
        let short = f64::from(short);
        if aw >= ah {
            self.height = even(short);
            self.width = even(short * aw / ah);
        } else {
            self.width = even(short);
            self.height = even(short * ah / aw);
        }
    }

    /// Turns the picture on its side: width and height trade places.
    pub fn swap_orientation(&mut self) {
        std::mem::swap(&mut self.width, &mut self.height);
    }

    /// Size of the preview picture in pixels (even, at least 2 × 2), the
    /// target resolution scaled down.
    pub fn preview_size(&self) -> (u32, u32) {
        let d = self.preview.scale.divisor();
        ((self.width / d).max(2) & !1, (self.height / d).max(2) & !1)
    }

    /// Minimum timeline distance between two preview frames during playback.
    pub fn preview_interval(&self) -> Time {
        let project = self.frame_rate.frame_duration();
        match self.preview.max_fps {
            Some(fps) => project.max(Time::from_seconds(1.0 / f64::from(fps.max(1)))),
            None => project,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_ratio_is_reduced_and_named() {
        let mut s = ProjectSettings::default();
        assert_eq!(s.aspect(), (16, 9));
        assert_eq!(s.aspect_label(), "16:9");
        s.width = 1001;
        s.height = 540;
        assert_eq!(s.aspect_label(), "1001:540");
        // A standard ratio is recognised despite rounding to even sizes.
        s.width = 854;
        s.height = 480;
        assert_eq!(s.aspect_label(), "16:9");
        s.width = 480;
        s.height = 854;
        assert_eq!(s.aspect_label(), "9:16");
        s.height = 0;
        assert_eq!(s.aspect(), (1, 0));
    }

    #[test]
    fn changing_the_aspect_keeps_the_shorter_side() {
        let mut s = ProjectSettings::default();
        for ((_, w, h), want) in ASPECT_RATIOS.into_iter().zip([
            (1920, 1080),
            (1080, 1920),
            (1440, 1080),
            (1080, 1080),
            (1080, 1350),
            (1350, 1080),
            (2520, 1080),
        ]) {
            s.set_aspect(w, h);
            assert_eq!((s.width, s.height), want, "{w}:{h}");
        }
        // Going back and forth does not drift.
        s.set_aspect(9, 16);
        s.set_aspect(16, 9);
        assert_eq!((s.width, s.height), (1920, 1080));
        // A ratio of zero is ignored.
        s.set_aspect(0, 9);
        s.set_aspect(16, 0);
        assert_eq!((s.width, s.height), (1920, 1080));
        // The result is even and within the accepted range.
        s.set_aspect(1000, 1);
        assert_eq!((s.width, s.height), (MAX_DIMENSION, 1080));
        s.set_short_side(16);
        s.set_aspect(1, 1000);
        assert_eq!((s.width, s.height), (16, MAX_DIMENSION));
    }

    #[test]
    fn swapping_turns_the_picture_on_its_side() {
        let mut s = ProjectSettings::default();
        s.swap_orientation();
        assert_eq!((s.width, s.height), (1080, 1920));
        assert_eq!(s.aspect(), (9, 16));
        s.width = 1000;
        s.swap_orientation();
        assert_eq!((s.width, s.height), (1920, 1000));
        s.swap_orientation();
        s.swap_orientation();
        assert_eq!((s.width, s.height), (1920, 1000));
    }

    #[test]
    fn changing_the_resolution_keeps_the_aspect_ratio() {
        let mut s = ProjectSettings::default();
        for (_, short) in SHORT_SIDES {
            s.set_short_side(short);
            assert_eq!(s.height, short);
            assert_eq!(s.width, even(f64::from(short) * 16.0 / 9.0));
        }
        assert_eq!((s.width, s.height), (3840, 2160));
        // Going through sizes that cannot be exactly 16:9 does not drift.
        s.set_short_side(480);
        assert_eq!((s.width, s.height), (854, 480));
        s.set_short_side(720);
        assert_eq!((s.width, s.height), (1280, 720));
        s.set_aspect(9, 16);
        s.set_short_side(480);
        s.set_short_side(720);
        assert_eq!((s.width, s.height), (720, 1280));
        // A picture of an odd shape keeps it too.
        s.width = 1002;
        s.height = 540;
        s.set_short_side(1080);
        assert_eq!((s.width, s.height), (2004, 1080));
        // Without a width there is no ratio to keep.
        s.width = 0;
        s.set_short_side(1080);
        assert_eq!((s.width, s.height), (0, 1080));
    }

    #[test]
    fn the_preview_has_the_project_aspect_ratio() {
        let mut s = ProjectSettings::default();
        assert_eq!(s.preview_size(), (960, 540));
        s.preview.scale = PreviewScale::Quarter;
        assert_eq!(s.preview_size(), (480, 270));
        s.preview.scale = PreviewScale::Full;
        assert_eq!(s.preview_size(), (1920, 1080));
        // A vertical project previews vertically, which was the bug.
        s.set_aspect(9, 16);
        s.preview.scale = PreviewScale::Half;
        assert_eq!(s.preview_size(), (540, 960));
        s.width = 3;
        s.height = 3;
        assert_eq!(s.preview_size(), (2, 2));
    }

    #[test]
    fn the_preview_frame_rate_never_exceeds_the_project_rate() {
        let mut s = ProjectSettings {
            frame_rate: Rational::new(60, 1),
            ..ProjectSettings::default()
        };
        assert_eq!(s.preview_interval(), s.frame_rate.frame_duration());
        s.preview.max_fps = Some(15);
        assert_eq!(s.preview_interval(), Time::from_seconds(1.0 / 15.0));
        s.preview.max_fps = Some(120);
        assert_eq!(s.preview_interval(), s.frame_rate.frame_duration());
        s.preview.max_fps = Some(0);
        assert_eq!(s.preview_interval(), Time::from_seconds(1.0));
        assert_eq!(
            PreviewScale::ALL.map(PreviewScale::label),
            ["Full", "1/2", "1/4"]
        );
        assert_eq!(PreviewSettings::fps_label(None), "Project fps");
        assert_eq!(PreviewSettings::fps_label(Some(24)), "24 fps");
        assert_eq!(PreviewSettings::FPS_LIMITS.len(), 5);
    }

    #[test]
    fn default_preview_settings_are_not_written() {
        let mut s = ProjectSettings::default();
        assert!(s.preview.is_default());
        assert!(!serde_json::to_string(&s).unwrap().contains("preview"));
        s.preview.max_fps = Some(24);
        s.preview.scale = PreviewScale::Quarter;
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""scale":"quarter""#) && json.contains(r#""max_fps":24"#));
        assert_eq!(serde_json::from_str::<ProjectSettings>(&json).unwrap(), s);
        // Files written before the preview settings existed still load.
        let old =
            r#"{"width":1280,"height":720,"frame_rate":{"num":25,"den":1},"sample_rate":44100}"#;
        let loaded: ProjectSettings = serde_json::from_str(old).unwrap();
        assert_eq!((loaded.width, loaded.height), (1280, 720));
        assert!(loaded.preview.is_default());
    }
}
