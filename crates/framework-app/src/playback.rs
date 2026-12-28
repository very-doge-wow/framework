//! Transport (play/pause/J-K-L shuttle) and preview-quality logic, independent of egui.
use framework_core::{Project, Rational, Time};

/// Fastest shuttle speed reached by repeatedly pressing J or L.
pub const MAX_SHUTTLE: f64 = 8.0;

/// Playback speed: 0 is paused, negative plays backwards.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Transport {
    pub speed: f64,
}

impl Transport {
    pub fn is_playing(&self) -> bool {
        self.speed != 0.0
    }

    /// Space: play at normal speed, or pause.
    pub fn toggle(&mut self) {
        self.speed = if self.is_playing() { 0.0 } else { 1.0 };
    }

    /// K.
    pub fn pause(&mut self) {
        self.speed = 0.0;
    }

    /// L: play forwards, doubling the speed on every further press.
    pub fn forward(&mut self) {
        self.speed = if self.speed <= 0.0 {
            1.0
        } else {
            (self.speed * 2.0).min(MAX_SHUTTLE)
        };
    }

    /// J: play backwards, doubling the speed on every further press.
    pub fn reverse(&mut self) {
        self.speed = if self.speed >= 0.0 {
            -1.0
        } else {
            (self.speed * 2.0).max(-MAX_SHUTTLE)
        };
    }

    /// Moves `playhead` by `dt` seconds of wall time; pauses at either end of the project.
    pub fn advance(&mut self, playhead: Time, dt: f64, end: Time) -> Time {
        let delta = (dt * self.speed * Time::FLICKS_PER_SECOND as f64) as i64;
        let t = Time::from_flicks(playhead.flicks() + delta);
        if self.speed > 0.0 && t >= end {
            self.pause();
            end
        } else if self.speed < 0.0 && t <= Time::ZERO {
            self.pause();
            Time::ZERO
        } else {
            t
        }
    }
}

/// Project start, end and every clip boundary, sorted and unique.
pub fn edit_points(project: &Project) -> Vec<Time> {
    let mut points = vec![Time::ZERO];
    for clip in project.tracks.iter().flat_map(|t| &t.clips) {
        points.extend([clip.start, clip.end()]);
    }
    points.sort();
    points.dedup();
    points
}

/// The nearest edit point after `t`.
pub fn next_edit(project: &Project, t: Time) -> Option<Time> {
    edit_points(project).into_iter().find(|&p| p > t)
}

/// The nearest edit point before `t`.
pub fn previous_edit(project: &Project, t: Time) -> Option<Time> {
    edit_points(project).into_iter().rev().find(|&p| p < t)
}

/// `HH:MM:SS:FF` timecode at `rate`.
pub fn timecode(t: Time, rate: Rational) -> String {
    let frames = t.max(Time::ZERO).to_frames_floor(rate);
    let fps = rate.as_f64().round().max(1.0) as i64;
    let secs = frames / fps;
    format!(
        "{:02}:{:02}:{:02}:{:02}",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60,
        frames % fps
    )
}

/// Reads a [`timecode`]; leading parts can be left out (`SS:FF`).
pub fn parse_timecode(text: &str, rate: Rational) -> Option<Time> {
    const MAX_SECONDS: i64 = 1000 * 3600;
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() > 4 {
        return None;
    }
    let mut numbers = [0i64; 4];
    for (n, part) in numbers.iter_mut().rev().zip(parts.iter().rev()) {
        if part.is_empty() || part.len() > 7 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *n = part.parse().ok()?;
    }
    let [h, m, s, f] = numbers;
    let fps = rate.as_f64().round().max(1.0) as i64;
    let frames = (h * 3600 + m * 60 + s) * fps + f;
    (frames <= MAX_SECONDS * fps).then(|| Time::from_frames(frames, rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use framework_core::{Clip, MediaAsset, MediaInfo, MediaKind};

    #[test]
    fn shuttle_speeds() {
        let mut t = Transport::default();
        assert!(!t.is_playing());
        t.toggle();
        assert_eq!(t.speed, 1.0);
        t.toggle();
        assert_eq!(t.speed, 0.0);
        for expected in [1.0, 2.0, 4.0, 8.0, 8.0] {
            t.forward();
            assert_eq!(t.speed, expected);
        }
        for expected in [-1.0, -2.0, -4.0, -8.0, -8.0] {
            t.reverse();
            assert_eq!(t.speed, expected);
        }
        t.pause();
        assert!(!t.is_playing());
    }

    #[test]
    fn advance_stops_at_the_ends() {
        let end = Time::from_seconds(2.0);
        let mut t = Transport { speed: 2.0 };
        assert_eq!(
            t.advance(Time::from_seconds(0.5), 0.25, end),
            Time::from_seconds(1.0)
        );
        assert_eq!(t.advance(Time::from_seconds(1.5), 1.0, end), end);
        assert!(!t.is_playing());
        let mut t = Transport { speed: -1.0 };
        assert_eq!(t.advance(Time::from_seconds(0.1), 0.5, end), Time::ZERO);
        assert!(!t.is_playing());
    }

    #[test]
    fn edit_points_and_timecode() {
        let mut p = Project::new("t");
        let m = p.add_media(MediaAsset::new(
            "a.png",
            MediaInfo {
                kind: MediaKind::Image,
                duration: None,
                video: None,
                audio: None,
            },
        ));
        let v = p.default_track_for(MediaKind::Image);
        let s = Time::from_seconds;
        p.add_clip(v, Clip::new(m, s(1.0), Time::ZERO, s(2.0)))
            .unwrap();
        p.add_clip(v, Clip::new(m, s(3.0), Time::ZERO, s(1.0)))
            .unwrap();
        assert_eq!(edit_points(&p), vec![s(0.0), s(1.0), s(3.0), s(4.0)]);
        assert_eq!(next_edit(&p, s(1.0)), Some(s(3.0)));
        assert_eq!(next_edit(&p, s(4.0)), None);
        assert_eq!(previous_edit(&p, s(1.0)), Some(s(0.0)));
        assert_eq!(previous_edit(&p, Time::ZERO), None);
        let rate = Rational::new(25, 1);
        assert_eq!(timecode(s(3725.5), rate), "01:02:05:12");
        assert_eq!(timecode(s(1.0), Rational::new(30000, 1001)), "00:00:00:29");
        for rate in [rate, Rational::new(30000, 1001)] {
            for frames in [0, 1, 29, 1799, 111_111] {
                let t = Time::from_frames(frames, rate);
                assert_eq!(parse_timecode(&timecode(t, rate), rate), Some(t));
            }
        }
        assert_eq!(parse_timecode(" 5:00 ", rate), Some(s(5.0)));
        assert_eq!(parse_timecode("1:00:00", rate), Some(s(60.0)));
        for bad in ["", "a", "1:", "-1:00", "1:2:3:4:5", "9999999:00:00:00"] {
            assert_eq!(parse_timecode(bad, rate), None, "{bad}");
        }
    }
}
