//! Transitions between two adjacent clips on a lane.
//!
//! A transition is stored on the incoming clip and sits centred on the cut
//! where the previous clip ends and that clip begins. During it the outgoing
//! clip keeps playing past its end and the incoming clip starts early, so
//! both are visible (or audible) at once.

use crate::project::{Clip, Track};
use crate::time::Time;
use serde::{Deserialize, Serialize};

/// The direction a wipe edge or a sliding picture moves in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub const ALL: [Direction; 4] = [Self::Left, Self::Right, Self::Up, Self::Down];

    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Up => "Up",
            Self::Down => "Down",
        }
    }

    /// Unit offset in frame widths/heights (x right, y down).
    pub fn vector(self) -> (f64, f64) {
        match self {
            Self::Left => (-1.0, 0.0),
            Self::Right => (1.0, 0.0),
            Self::Up => (0.0, -1.0),
            Self::Down => (0.0, 1.0),
        }
    }
}

/// Outline of a shape wipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    Circle,
    Rectangle,
    Diamond,
    Triangle,
    Star,
    Heart,
}

impl Shape {
    pub const ALL: [Shape; 6] = [
        Self::Circle,
        Self::Rectangle,
        Self::Diamond,
        Self::Triangle,
        Self::Star,
        Self::Heart,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Circle => "Circle",
            Self::Rectangle => "Rectangle",
            Self::Diamond => "Diamond",
            Self::Triangle => "Triangle",
            Self::Star => "Star",
            Self::Heart => "Heart",
        }
    }

    /// Size of the smallest copy of the shape, centred on the origin, that
    /// covers `(dx, dy)` (y down). Scales linearly: doubling the offset
    /// doubles the result. `aspect` is the frame's width / height, so a
    /// rectangle keeps the frame's proportions.
    pub fn reach(self, dx: f64, dy: f64, aspect: f64) -> f64 {
        let polar = |table: &[f64; POLAR_STEPS]| {
            let dist = dx.hypot(dy);
            if dist == 0.0 {
                return 0.0;
            }
            // Clockwise from straight up.
            let turn = dx.atan2(-dy).rem_euclid(std::f64::consts::TAU) / std::f64::consts::TAU;
            dist / table[(turn * POLAR_STEPS as f64) as usize % POLAR_STEPS]
        };
        match self {
            Self::Circle => dx.hypot(dy),
            Self::Rectangle => (dx.abs() / aspect.max(1e-6)).max(dy.abs()),
            Self::Diamond => dx.abs() + dy.abs(),
            Self::Triangle => dy.max(dx.abs() * 3f64.sqrt() / 2.0 - dy / 2.0),
            Self::Star => {
                static STAR: std::sync::OnceLock<[f64; POLAR_STEPS]> = std::sync::OnceLock::new();
                polar(STAR.get_or_init(star_outline))
            }
            Self::Heart => {
                static HEART: std::sync::OnceLock<[f64; POLAR_STEPS]> = std::sync::OnceLock::new();
                polar(HEART.get_or_init(heart_outline))
            }
        }
    }
}

const POLAR_STEPS: usize = 720;

/// Radius of a five-pointed star (one point up) per direction.
fn star_outline() -> [f64; POLAR_STEPS] {
    let (outer, inner) = (1.0f64, 0.45f64);
    let step = std::f64::consts::TAU / 10.0;
    std::array::from_fn(|i| {
        let angle = i as f64 / POLAR_STEPS as f64 * std::f64::consts::TAU;
        // Each tenth of a turn is a straight edge between an outer and an inner corner.
        let k = (angle / step).floor();
        let (r0, r1) = if k as i64 % 2 == 0 {
            (outer, inner)
        } else {
            (inner, outer)
        };
        let a = angle - k * step;
        let (x1, y1) = (r1 * step.cos(), r1 * step.sin());
        let (dx, dy) = (x1 - r0, y1);
        // Where the ray at angle `a` meets the edge from (r0, 0) to (x1, y1).
        (r0 * dy) / (a.cos() * dy - a.sin() * dx)
    })
}

/// Radius of a heart (point down), centred on its bounding box, per direction.
fn heart_outline() -> [f64; POLAR_STEPS] {
    let mut table = [0.0f64; POLAR_STEPS];
    let samples = 20_000;
    for i in 0..samples {
        let t = i as f64 / samples as f64 * std::f64::consts::TAU;
        let x = 16.0 * t.sin().powi(3) / 17.0;
        let y = 13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
        let y = -(y + 2.5) / 17.0;
        let turn = x.atan2(-y).rem_euclid(std::f64::consts::TAU) / std::f64::consts::TAU;
        let bin = (turn * POLAR_STEPS as f64) as usize % POLAR_STEPS;
        table[bin] = table[bin].max(x.hypot(y));
    }
    table
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TransitionKind {
    /// Blends from one picture to the other; audio crossfades.
    Dissolve,
    /// Fades the outgoing picture to a colour, then the incoming one up from it.
    Dip { colour: [u8; 3] },
    /// A moving edge, feathered by `softness` (fraction of the frame), reveals the incoming picture.
    Wipe { direction: Direction, softness: f64 },
    /// The incoming picture appears inside a shape growing from the centre.
    Shape { shape: Shape, softness: f64 },
    /// The incoming picture pushes the outgoing one out of the frame.
    Push { direction: Direction },
    /// The incoming picture slides in over the outgoing one.
    Slide { direction: Direction },
    /// The outgoing picture slides out, revealing the incoming one.
    SlideOut { direction: Direction },
    /// The outgoing picture zooms in while the incoming one settles from a zoom.
    Zoom,
}

impl TransitionKind {
    /// Every type with its default parameters, in menu order.
    pub const PRESETS: [TransitionKind; 9] = [
        Self::Dissolve,
        Self::Dip { colour: [0, 0, 0] },
        Self::Dip {
            colour: [255, 255, 255],
        },
        Self::Wipe {
            direction: Direction::Left,
            softness: 0.1,
        },
        Self::Shape {
            shape: Shape::Circle,
            softness: 0.05,
        },
        Self::Push {
            direction: Direction::Left,
        },
        Self::Slide {
            direction: Direction::Left,
        },
        Self::SlideOut {
            direction: Direction::Left,
        },
        Self::Zoom,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::Dissolve => "Cross dissolve",
            Self::Dip {
                colour: [0, 0, 0], ..
            } => "Dip to black",
            Self::Dip {
                colour: [255, 255, 255],
            } => "Dip to white",
            Self::Dip { .. } => "Dip to colour",
            Self::Wipe { .. } => "Wipe",
            Self::Shape { shape, .. } => match shape {
                Shape::Circle => "Circle wipe",
                Shape::Rectangle => "Rectangle wipe",
                Shape::Diamond => "Diamond wipe",
                Shape::Triangle => "Triangle wipe",
                Shape::Star => "Star wipe",
                Shape::Heart => "Heart wipe",
            },
            Self::Push { .. } => "Push",
            Self::Slide { .. } => "Slide in",
            Self::SlideOut { .. } => "Slide out",
            Self::Zoom => "Zoom",
        }
    }

    pub fn direction(&self) -> Option<Direction> {
        match self {
            Self::Wipe { direction, .. }
            | Self::Push { direction }
            | Self::Slide { direction }
            | Self::SlideOut { direction } => Some(*direction),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub kind: TransitionKind,
    /// Requested length, centred on the cut; see [`Cut`] for the length used.
    pub duration: Time,
}

impl Transition {
    pub const DEFAULT_DURATION: Time = Time::from_flicks(Time::FLICKS_PER_SECOND);
    /// Longest duration the editor offers.
    pub const MAX_DURATION: Time = Time::from_flicks(30 * Time::FLICKS_PER_SECOND);

    pub fn new(kind: TransitionKind) -> Self {
        Self {
            kind,
            duration: Self::DEFAULT_DURATION,
        }
    }
}

/// An active transition at a cut on one lane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cut<'a> {
    pub outgoing: &'a Clip,
    pub incoming: &'a Clip,
    pub transition: Transition,
    /// Timeline range the transition covers; `at` is the cut itself.
    pub start: Time,
    pub at: Time,
    pub end: Time,
}

impl Cut<'_> {
    /// Progress from 0 (all outgoing) to 1 (all incoming) at `t`.
    pub fn progress(&self, t: Time) -> f64 {
        let len = (self.end - self.start).as_seconds();
        if len <= 0.0 {
            return 1.0;
        }
        ((t - self.start).as_seconds() / len).clamp(0.0, 1.0)
    }

    pub fn contains(&self, t: Time) -> bool {
        t >= self.start && t < self.end
    }
}

impl Track {
    /// The transitions that apply on this lane. Where a clip starts while the
    /// previous one still plays, the overlap is the transition (a cross
    /// dissolve unless the clip has another). Where a clip starts exactly where
    /// the previous one ends, its transition is centred on the cut, and
    /// shortened to at most half of either clip, so neighbouring transitions
    /// never overlap.
    pub fn cuts(&self) -> impl Iterator<Item = Cut<'_>> {
        // How much of clip `i`'s start the transition where it begins uses
        // (zero without one), and how much of the previous clip's end: the
        // overlap on both sides, or the requested half length of a centred
        // transition, which neither clip can give more of than it has.
        let requested = |i: usize| -> i64 {
            match (
                i.checked_sub(1).and_then(|p| self.clips.get(p)),
                self.clips.get(i),
            ) {
                (Some(prev), Some(clip)) if clip.start < prev.end() => {
                    self.overlap_before(i).flicks()
                }
                (Some(prev), Some(clip)) if prev.end() == clip.start => clip
                    .transition_in
                    .map_or(0, |t| t.duration.flicks().max(0) / 2)
                    .min(prev.duration.flicks().max(0))
                    .min(clip.duration.flicks().max(0)),
                _ => 0,
            }
        };
        let overlaps = |i: usize| i > 0 && self.overlap_before(i) > Time::ZERO;
        // A clip's length is shared between the transitions at its two ends:
        // each may use all of it that the other leaves. If both don't fit, the
        // shorter keeps its length (up to half the clip) and the longer gets the rest.
        // An overlap is fixed by where the clips are, so it keeps its length
        // and the transition on the other side gets what is left.
        let share = |clip: &Clip, this: i64, other: i64, other_overlaps: bool| -> i64 {
            let length = clip.duration.flicks().max(0);
            if this + other <= length {
                this
            } else if other_overlaps {
                (length - other).max(0)
            } else if this <= other {
                this.min(length / 2)
            } else {
                length - other.min(length / 2)
            }
        };
        self.clips
            .windows(2)
            .enumerate()
            .filter_map(move |(i, pair)| {
                let [outgoing, incoming] = pair else {
                    return None;
                };
                if incoming.start < outgoing.end() {
                    let transition = Transition {
                        duration: self.overlap_before(i + 1),
                        ..incoming
                            .transition_in
                            .unwrap_or_else(|| Transition::new(TransitionKind::Dissolve))
                    };
                    let (start, end) = (incoming.start, outgoing.end());
                    return Some(Cut {
                        outgoing,
                        incoming,
                        transition,
                        start,
                        at: Time::from_flicks((start.flicks() + end.flicks()) / 2),
                        end,
                    });
                }
                let transition = incoming.transition_in?;
                if outgoing.end() != incoming.start {
                    return None;
                }
                let this = requested(i + 1);
                let half = Time::from_flicks(
                    this.min(share(outgoing, this, requested(i), overlaps(i)))
                        .min(share(incoming, this, requested(i + 2), overlaps(i + 2))),
                );
                if half <= Time::ZERO {
                    return None;
                }
                let at = incoming.start;
                Some(Cut {
                    outgoing,
                    incoming,
                    transition,
                    start: at - half,
                    at,
                    end: at + half,
                })
            })
    }

    pub fn cut_at(&self, t: Time) -> Option<Cut<'_>> {
        self.cuts().find(|c| c.contains(t))
    }

    /// Whether `clip` starts while the previous clip still plays, so that
    /// the length of its transition is the overlap and not a setting.
    pub fn is_overlapped(&self, clip: &Clip) -> bool {
        self.clips
            .iter()
            .any(|c| c.id != clip.id && c.start < clip.start && c.end() > clip.start)
    }

    /// The cut where `clip` begins, if the previous clip ends exactly there
    /// or is still playing.
    pub fn has_cut_before(&self, clip: &Clip) -> bool {
        self.clips
            .iter()
            .any(|c| c.id != clip.id && c.start < clip.start && c.end() >= clip.start)
    }
}

/// Equal-power crossfade gains `(outgoing, incoming)` at `progress`.
pub fn crossfade_gains(progress: f64) -> (f64, f64) {
    let angle = progress.clamp(0.0, 1.0) * std::f64::consts::FRAC_PI_2;
    (angle.cos(), angle.sin())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{MediaAsset, MediaInfo, MediaKind, Project};

    fn s(v: f64) -> Time {
        Time::from_seconds(v)
    }

    fn lane() -> (Project, [crate::ClipId; 3]) {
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
        let v1 = p.tracks[0].id;
        let mut add = |start, len| {
            p.add_clip(v1, Clip::new(m, s(start), Time::ZERO, s(len)))
                .unwrap()
        };
        let ids = [add(0.0, 4.0), add(4.0, 1.0), add(6.0, 2.0)];
        (p, ids)
    }

    #[test]
    fn cuts_are_centred_and_limited_by_both_clips() {
        let (mut p, [a, b, c]) = lane();
        // `a` has no clip before it and `c` doesn't touch `b`.
        assert!(
            p.set_transitions(&[a, c], Some(Transition::new(TransitionKind::Zoom)))
                .is_err()
        );
        let mut long = Transition::new(TransitionKind::Dissolve);
        long.duration = s(3.0);
        p.set_transitions(&[a, b, c], Some(long)).unwrap();
        assert!(p.clip(a).unwrap().transition_in.is_none());
        let track = &p.tracks[0];
        let cuts: Vec<_> = track.cuts().collect();
        assert_eq!(cuts.len(), 1);
        let cut = cuts[0];
        assert_eq!((cut.outgoing.id, cut.incoming.id), (a, b));
        // The whole 1 s incoming clip on each side of the cut.
        assert_eq!((cut.start, cut.at, cut.end), (s(3.0), s(4.0), s(5.0)));
        assert_eq!(cut.progress(s(3.0)), 0.0);
        assert!((cut.progress(s(4.0)) - 0.5).abs() < 1e-9);
        assert_eq!(cut.progress(s(9.0)), 1.0);
        assert!(track.cut_at(s(3.1)).is_some() && track.cut_at(s(5.0)).is_none());

        // With a transition at both ends, the clip is split between them.
        p.tracks[0].clips[2].start = s(5.0);
        p.tracks[0].clips[2].transition_in = Some(long);
        let cuts: Vec<_> = p.tracks[0].cuts().collect();
        assert_eq!(cuts.len(), 2);
        assert_eq!((cuts[0].end, cuts[1].start), (s(4.5), s(4.5)));
        let mut short = long;
        short.duration = s(0.4);
        p.tracks[0].clips[2].transition_in = Some(short);
        let cuts: Vec<_> = p.tracks[0].cuts().collect();
        assert_eq!((cuts[0].end, cuts[1].start), (s(4.8), s(4.8)));

        // Moving the incoming clip away keeps but disables the transition.
        p.tracks[0].clips[2].start = s(6.0);
        p.tracks[0].clips[1].start = s(4.5);
        assert_eq!(p.tracks[0].cuts().count(), 0);
        assert!(p.clip(b).unwrap().transition_in.is_some());
        p.set_transitions(&[b], None).unwrap();
        assert!(p.clip(b).unwrap().transition_in.is_none());
    }

    #[test]
    fn an_overlap_is_a_transition_of_its_own_length() {
        let (mut p, [a, b, c]) = lane();
        // b starts 0.5 s before a ends; without a transition of its own the
        // overlap is a cross dissolve.
        p.tracks[0].clips[1].start = s(3.5);
        assert!(p.tracks[0].layout_is_valid());
        let cuts: Vec<_> = p.tracks[0].cuts().collect();
        assert_eq!(cuts.len(), 1);
        let cut = cuts[0];
        assert_eq!((cut.outgoing.id, cut.incoming.id), (a, b));
        assert_eq!((cut.start, cut.at, cut.end), (s(3.5), s(3.75), s(4.0)));
        assert_eq!(cut.transition.kind, TransitionKind::Dissolve);
        assert_eq!(cut.transition.duration, s(0.5));
        assert!((cut.progress(s(3.75)) - 0.5).abs() < 1e-9);
        // The clip's transition sets the type but never the length.
        let mut star = Transition::new(TransitionKind::Zoom);
        star.duration = s(3.0);
        p.tracks[0].clips[1].transition_in = Some(star);
        let cut = p.tracks[0].cuts().next().unwrap();
        assert_eq!(cut.transition.kind, TransitionKind::Zoom);
        assert_eq!((cut.start, cut.end), (s(3.5), s(4.0)));
        // A transition can be added where a clip overlaps the previous one.
        p.tracks[0].clips[1].transition_in = None;
        p.set_transitions(&[b], Some(star)).unwrap();
        // The next cut shares what is left of b: c touches b's end and asks
        // for more than b has left after the 0.5 s overlap.
        p.tracks[0].clips[2].start = p.clip(b).unwrap().end();
        p.tracks[0].clips[2].transition_in = Some(star);
        let cuts: Vec<_> = p.tracks[0].cuts().collect();
        assert_eq!(cuts.len(), 2);
        assert_eq!((cuts[0].start, cuts[0].end), (s(3.5), s(4.0)));
        assert!(cuts[1].start >= cuts[0].end, "{:?} {:?}", cuts[0], cuts[1]);
        assert_eq!(cuts[1].at, p.clip(c).unwrap().start);
    }

    #[test]
    fn zero_length_transitions_are_inactive() {
        let (mut p, [_, b, _]) = lane();
        let mut t = Transition::new(TransitionKind::Dissolve);
        t.duration = s(-1.0);
        p.set_transitions(&[b], Some(t)).unwrap();
        assert_eq!(
            p.clip(b).unwrap().transition_in.unwrap().duration,
            Time::ZERO
        );
        assert_eq!(p.tracks[0].cuts().count(), 0);
        let cut = Cut {
            outgoing: &p.tracks[0].clips[0],
            incoming: &p.tracks[0].clips[1],
            transition: t,
            start: s(1.0),
            at: s(1.0),
            end: s(1.0),
        };
        assert_eq!(cut.progress(s(0.0)), 1.0);
    }

    #[test]
    fn labels_directions_and_gains() {
        let labels: Vec<_> = TransitionKind::PRESETS.iter().map(|k| k.label()).collect();
        assert_eq!(
            labels,
            [
                "Cross dissolve",
                "Dip to black",
                "Dip to white",
                "Wipe",
                "Circle wipe",
                "Push",
                "Slide in",
                "Slide out",
                "Zoom"
            ]
        );
        assert_eq!(
            TransitionKind::Dip { colour: [1, 2, 3] }.label(),
            "Dip to colour"
        );
        assert_eq!(
            TransitionKind::PRESETS[3].direction(),
            Some(Direction::Left)
        );
        assert_eq!(TransitionKind::Zoom.direction(), None);
        assert_eq!(TransitionKind::PRESETS[4].direction(), None);
        let v: Vec<_> = Direction::ALL
            .iter()
            .map(|d| (d.label(), d.vector()))
            .collect();
        assert_eq!(v[0], ("Left", (-1.0, 0.0)));
        assert_eq!(v[3], ("Down", (0.0, 1.0)));
        assert_eq!(Direction::Right.vector(), (1.0, 0.0));
        assert_eq!(Direction::Up.label(), "Up");
        let (o, i) = crossfade_gains(0.5);
        assert!((o * o + i * i - 1.0).abs() < 1e-9 && (o - i).abs() < 1e-9);
        assert_eq!(crossfade_gains(0.0), (1.0, 0.0));
    }

    #[test]
    fn shapes_grow_linearly_from_the_centre() {
        for shape in Shape::ALL {
            let kind = TransitionKind::Shape {
                shape,
                softness: 0.0,
            };
            assert!(kind.label().ends_with(" wipe") && kind.label().starts_with(shape.label()));
            assert_eq!(shape.reach(0.0, 0.0, 1.0), 0.0, "{shape:?}");
            for (dx, dy) in [(0.3, 0.1), (-0.2, 0.4), (0.0, -0.5), (0.5, 0.5)] {
                let r = shape.reach(dx, dy, 16.0 / 9.0);
                assert!(r > 0.0 && r.is_finite(), "{shape:?} {r}");
                let twice = shape.reach(dx * 2.0, dy * 2.0, 16.0 / 9.0);
                assert!((twice - 2.0 * r).abs() < 1e-9, "{shape:?} {r} {twice}");
            }
        }
        assert!((Shape::Circle.reach(0.6, 0.8, 1.0) - 1.0).abs() < 1e-9);
        assert_eq!(Shape::Rectangle.reach(1.6, 0.5, 2.0), 0.8);
        assert_eq!(Shape::Diamond.reach(0.25, -0.5, 1.0), 0.75);
        assert_eq!(Shape::Triangle.reach(0.0, 0.5, 1.0), 0.5);
        // A star reaches further at its points than between them.
        let tip = Shape::Star.reach(0.0, -1.0, 1.0);
        let gap = std::f64::consts::TAU / 10.0;
        let valley = Shape::Star.reach(gap.sin(), -gap.cos(), 1.0);
        assert!((tip - 1.0).abs() < 0.01, "{tip}");
        assert!((valley - 1.0 / 0.45).abs() < 0.05, "{valley}");
        // The dip at the top of the heart is closer than its lobes.
        let dip = Shape::Heart.reach(0.0, -1.0, 1.0);
        let lobe = Shape::Heart.reach(0.5, -1.0, 1.0) / 1.25f64.sqrt();
        assert!(dip > lobe, "{dip} {lobe}");
    }

    #[test]
    fn transitions_round_trip_through_json() {
        for kind in TransitionKind::PRESETS {
            let t = Transition::new(kind);
            let json = serde_json::to_string(&t).unwrap();
            assert_eq!(serde_json::from_str::<Transition>(&json).unwrap(), t);
        }
    }
}
