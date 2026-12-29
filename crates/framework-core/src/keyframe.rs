//! Settings of clips that change over time.
//!
//! A clip keeps a plain value for every setting. A setting with keyframes
//! ignores it and follows them instead. The times of keyframes count from the
//! clip's start, so they move with the clip.

use crate::effect::{Effect, EffectId, EffectParam, Unit, param_key, parse_param_key};
use crate::generator::{Generator, GeneratorType};
use crate::project::{Clip, Crop, Track, Transform};
use crate::time::Time;
use crate::volume::{MAX_GAIN_DB, MIN_GAIN_DB};
use serde::de::IntoDeserializer;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A setting that can have keyframes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", remote = "Self")]
pub enum Param {
    X,
    Y,
    /// Width relative to fitting the picture into the frame.
    Width,
    /// Height relative to fitting the picture into the frame.
    Height,
    Rotation,
    Opacity,
    /// The parts cut off at the edges of the picture.
    CropLeft,
    CropTop,
    CropRight,
    CropBottom,
    /// In decibels.
    Volume,
    /// The (first) colour of a generator, each channel from 0 to 255.
    FromRed,
    FromGreen,
    FromBlue,
    FromAlpha,
    /// The end colour of a gradient.
    ToRed,
    ToGreen,
    ToBlue,
    ToAlpha,
    /// The line of a linear gradient.
    StartX,
    StartY,
    EndX,
    EndY,
    #[serde(skip)]
    Effect(EffectId, EffectParam),
}

/// Written as a string, also for effects, because it is a key in project files.
impl Serialize for Param {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Effect(id, param) => serializer.serialize_str(&param_key(id, param)),
            _ => Self::serialize(self, serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Param {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let key = String::deserialize(deserializer)?;
        match parse_param_key(&key) {
            Some((id, param)) => Ok(Self::Effect(id, param)),
            None => Self::deserialize(key.into_deserializer()),
        }
    }
}

impl Param {
    pub const TRANSFORM: [Self; 6] = [
        Self::X,
        Self::Y,
        Self::Width,
        Self::Height,
        Self::Rotation,
        Self::Opacity,
    ];

    pub const CROP: [Self; 4] = [
        Self::CropLeft,
        Self::CropTop,
        Self::CropRight,
        Self::CropBottom,
    ];
    pub const FROM: [Self; 4] = [
        Self::FromRed,
        Self::FromGreen,
        Self::FromBlue,
        Self::FromAlpha,
    ];
    pub const TO: [Self; 4] = [Self::ToRed, Self::ToGreen, Self::ToBlue, Self::ToAlpha];
    pub const LINE: [Self; 4] = [Self::StartX, Self::StartY, Self::EndX, Self::EndY];

    /// The settings that are one for the user and get their keyframes
    /// together, such as the channels of a colour.
    pub fn group(self) -> Vec<Self> {
        let groups = [Self::FROM, Self::TO, Self::LINE];
        let group = groups.iter().find(|g| g.contains(&self));
        group.map_or_else(|| vec![self], |g| g.to_vec())
    }

    /// The value in `generator`, `None` for settings it does not have.
    pub fn of_generator(self, generator: &Generator) -> Option<f64> {
        let at = |group: [Self; 4]| group.iter().position(|p| *p == self);
        if let Some(i) = at(Self::FROM) {
            return Some(generator.primary_colour()[i].into());
        }
        if let Some(i) = at(Self::TO) {
            return generator.end_colour().map(|c| c[i].into());
        }
        let i = at(Self::LINE)?;
        let linear = generator.generator_type() == GeneratorType::Linear;
        let (start, end) = generator.line().filter(|_| linear)?;
        Some([start[0], start[1], end[0], end[1]][i])
    }

    fn set_in_generator(self, generator: &mut Generator, value: f64) {
        let at = |group: [Self; 4]| group.iter().position(|p| *p == self);
        let channel = value.round().clamp(0.0, 255.0) as u8;
        if let Some(i) = at(Self::FROM) {
            let mut colour = generator.primary_colour();
            colour[i] = channel;
            generator.set_from(colour);
        } else if let (Some(i), Some(mut colour)) = (at(Self::TO), generator.end_colour()) {
            colour[i] = channel;
            generator.set_to(colour);
        } else if let (Some(i), Some((mut start, mut end))) = (at(Self::LINE), generator.line()) {
            if i < 2 {
                start[i] = value;
            } else {
                end[i - 2] = value;
            }
            generator.set_line(start, end);
        }
    }

    /// The lowest and highest value.
    pub fn limits(self) -> (f64, f64) {
        match self {
            Self::X | Self::Y => (-2.0, 2.0),
            Self::Width | Self::Height => (Transform::MIN_SCALE, Transform::MAX_SCALE),
            Self::Rotation => (-3600.0, 3600.0),
            Self::Opacity => (0.0, 1.0),
            Self::CropLeft | Self::CropTop | Self::CropRight | Self::CropBottom => (0.0, 1.0),
            Self::Volume => (MIN_GAIN_DB, MAX_GAIN_DB),
            Self::StartX | Self::StartY | Self::EndX | Self::EndY => {
                (-Generator::LINE_REACH, Generator::LINE_REACH)
            }
            Self::Effect(_, param) => {
                let spec = param.spec();
                (spec.min, spec.max)
            }
            _ => (0.0, 255.0),
        }
    }

    /// The closest to `wanted` that this can have.
    fn interpolation(self, wanted: Interpolation) -> Interpolation {
        if self.is_toggle() {
            Interpolation::Hold
        } else {
            wanted.clamped()
        }
    }

    /// Whether this is only on (1) or off (0) and changes at once.
    pub fn is_toggle(self) -> bool {
        matches!(self, Self::Effect(_, param) if param.spec().unit == Unit::Toggle)
    }

    pub fn limit(self, value: f64) -> f64 {
        let value = if self.is_toggle() {
            value.round()
        } else {
            value
        };
        let (min, max) = self.limits();
        value.clamp(min, max)
    }

    /// The value in `transform`, `None` for settings that are not part of it.
    pub fn of(self, transform: &Transform) -> Option<f64> {
        Some(match self {
            Self::X => transform.x,
            Self::Y => transform.y,
            Self::Width => transform.scale,
            Self::Height => transform.height_scale(),
            Self::Rotation => transform.rotation,
            Self::Opacity => transform.opacity,
            _ => return None,
        })
    }
}

/// How the value gets from one keyframe to the next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    #[default]
    Linear,
    /// Stays until the next keyframe.
    Hold,
    /// Starts slowly.
    EaseIn,
    /// Ends slowly.
    EaseOut,
    /// Starts and ends slowly.
    EaseInOut,
    /// A cubic Bézier curve from `[0, 0]` to `[1, 1]` with the control points
    /// `[x1, y1, x2, y2]`; x is the time and y the value, usually from 0 to 1.
    Bezier([f64; 4]),
}

impl Interpolation {
    /// The control points of its curve, `None` when it has none.
    pub fn curve(self) -> Option<[f64; 4]> {
        match self {
            Self::Linear | Self::Hold => None,
            Self::EaseIn => Some([0.42, 0.0, 1.0, 1.0]),
            Self::EaseOut => Some([0.0, 0.0, 0.58, 1.0]),
            Self::EaseInOut => Some([0.42, 0.0, 0.58, 1.0]),
            Self::Bezier(points) => Some(points),
        }
    }

    /// How much of the change has happened after the part `p` of the time.
    fn progress(self, p: f64) -> f64 {
        match (self, self.curve()) {
            (Self::Hold, _) => 0.0,
            (_, None) => p,
            (_, Some([x1, y1, x2, y2])) => bezier(y1, y2, curve_parameter(x1, x2, p)),
        }
    }

    /// The curves before and after the part `p` of the time, which together
    /// are the same as this one.
    fn split(self, p: f64) -> (Self, Self) {
        let Some([x1, y1, x2, y2]) = self.curve() else {
            return (self, self);
        };
        let s = curve_parameter(x1, x2, p);
        // De Casteljau: the control points of both parts, then the point between them.
        let parts = |a: f64, b: f64| {
            let middle = a + (b - a) * s;
            let left = (a * s, a * s + (middle - a * s) * s);
            let last = b + (1.0 - b) * s;
            let right = (middle + (last - middle) * s, last);
            (left, right, left.1 + (right.0 - left.1) * s)
        };
        let (xl, xr, x) = parts(x1, x2);
        let (yl, yr, y) = parts(y1, y2);
        let part = |v: f64, from: f64, to: f64| {
            if to - from > 1e-12 {
                (v - from) / (to - from)
            } else {
                0.0
            }
        };
        let left = [xl.0, yl.0, xl.1, yl.1];
        let right = [xr.0, yr.0, xr.1, yr.1];
        let scaled = |c: [f64; 4], from: (f64, f64), to: (f64, f64)| {
            Self::Bezier([
                part(c[0], from.0, to.0),
                part(c[1], from.1, to.1),
                part(c[2], from.0, to.0),
                part(c[3], from.1, to.1),
            ])
        };
        (
            scaled(left, (0.0, 0.0), (x, y)),
            scaled(right, (x, y), (1.0, 1.0)),
        )
    }

    /// The same with control points in their valid range.
    fn clamped(self) -> Self {
        match self {
            Self::Bezier(c) if !c.iter().all(|v| v.is_finite()) => Self::Linear,
            // Parts of a curve may have points outside, as long as neither
            // the time nor the value turns back.
            Self::Bezier([x1, y1, x2, y2]) if !(rises(x1, x2) && rises(y1, y2)) => {
                Self::Bezier([x1, y1, x2, y2].map(|v| v.clamp(0.0, 1.0)))
            }
            other => other,
        }
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// One coordinate of a cubic Bézier curve from 0 to 1 at its parameter `s`.
fn bezier(c1: f64, c2: f64, s: f64) -> f64 {
    let r = 1.0 - s;
    3.0 * r * r * s * c1 + 3.0 * r * s * s * c2 + s * s * s
}

/// Whether such a curve never runs backwards, from its derivative.
fn rises(c1: f64, c2: f64) -> bool {
    let (start, middle, end) = (c1, c2 - c1, 1.0 - c2);
    start >= -1e-9 && end >= -1e-9 && middle >= -(start * end).max(0.0).sqrt() - 1e-9
}

/// The parameter at which such a curve reaches `x`; it never runs backwards.
fn curve_parameter(x1: f64, x2: f64, x: f64) -> f64 {
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..50 {
        let middle = (lo + hi) / 2.0;
        if bezier(x1, x2, middle) < x {
            lo = middle;
        } else {
            hi = middle;
        }
    }
    (lo + hi) / 2.0
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    /// Counts from the clip's start. Outside the clip after it was trimmed.
    pub time: Time,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Interpolation::is_default")]
    pub interpolation: Interpolation,
}

/// The keyframes of a clip by setting, each in the order of their times.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Keyframes(BTreeMap<Param, Vec<Keyframe>>);

impl Keyframes {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The keyframes of `param`, empty when it is not animated.
    pub fn of(&self, param: Param) -> &[Keyframe] {
        self.0.get(&param).map_or(&[], Vec::as_slice)
    }

    /// The settings that are animated.
    pub fn params(&self) -> impl Iterator<Item = Param> + '_ {
        self.0.keys().copied()
    }

    /// The value of an animated setting at `t` after the clip's start.
    fn value_at(&self, param: Param, t: Time) -> Option<f64> {
        let keys = self.of(param);
        let next = keys.partition_point(|k| k.time <= t);
        let Some(from) = next.checked_sub(1).map(|i| keys[i]) else {
            return keys.first().map(|k| k.value);
        };
        Some(match keys.get(next) {
            Some(to) => {
                let p = (t - from.time).as_seconds() / (to.time - from.time).as_seconds();
                from.value + (to.value - from.value) * from.interpolation.progress(p)
            }
            None => from.value,
        })
    }

    /// The keyframe that sets the value at `t`: the closest one, at most
    /// `tolerance` away. A keyframe that ends a hold counts from its time on.
    pub fn index_near(&self, param: Param, t: Time, tolerance: Time) -> Option<usize> {
        let distance = |k: &Keyframe| (k.time - t).flicks().abs();
        let keys = self.of(param);
        let held = |i: usize| i > 0 && keys[i - 1].interpolation == Interpolation::Hold;
        keys.iter()
            .enumerate()
            .filter(|(_, k)| distance(k) <= tolerance.flicks())
            .filter(|(i, k)| k.time <= t || !held(*i))
            .min_by_key(|(_, k)| distance(k))
            .map(|(i, _)| i)
    }

    /// Sets the keyframe at `t`, or adds one when there is none within `tolerance`.
    pub fn set(&mut self, param: Param, t: Time, value: f64, tolerance: Time) {
        let near = self.index_near(param, t, tolerance);
        let keys = self.0.entry(param).or_default();
        let value = param.limit(value);
        if let Some(i) = near {
            keys[i].value = value;
            return;
        }
        let at = keys.partition_point(|k| k.time < t);
        let before = at.checked_sub(1).map(|i| keys[i]);
        // Between two keyframes, both parts keep their share of the curve.
        let interpolation = match (before, keys.get(at)) {
            (Some(from), Some(to)) => {
                let length = (to.time - from.time).as_seconds();
                let p = (t - from.time).as_seconds() / length;
                let (left, right) = from.interpolation.split(p);
                keys[at - 1].interpolation = left;
                right
            }
            (from, _) => from.map_or_else(Interpolation::default, |k| k.interpolation),
        };
        let key = Keyframe {
            time: t,
            value,
            interpolation: param.interpolation(interpolation),
        };
        keys.insert(at, key);
    }

    /// Moves a keyframe and changes its value. It stays `gap` away from the
    /// keyframes beside it.
    pub fn move_key(&mut self, param: Param, index: usize, t: Time, value: f64, gap: Time) {
        let Some(keys) = self.0.get_mut(&param) else {
            return;
        };
        let after = keys.get(index + 1).map(|k| k.time - gap);
        let before = index.checked_sub(1).and_then(|i| keys.get(i));
        let before = before.map(|k| k.time + gap);
        let Some(key) = keys.get_mut(index) else {
            return;
        };
        // A keyframe that is closer already does not have to move away.
        let wanted = after.map_or(t, |hi| t.min(hi.max(key.time)));
        key.time = before.map_or(wanted, |lo| wanted.max(lo.min(key.time)));
        key.value = param.limit(value);
    }

    pub fn set_interpolation(&mut self, param: Param, index: usize, to: Interpolation) {
        if let Some(key) = self.0.get_mut(&param).and_then(|k| k.get_mut(index)) {
            key.interpolation = param.interpolation(to);
        }
    }

    /// Sorts and drops what a project file may contain but an edit never makes.
    pub(crate) fn normalize(&mut self) {
        for (param, keys) in &mut self.0 {
            keys.sort_by_key(|k| k.time);
            keys.dedup_by_key(|k| k.time);
            for key in keys {
                key.value = param.limit(key.value);
                key.interpolation = param.interpolation(key.interpolation);
            }
        }
        self.0.retain(|_, keys| !keys.is_empty());
    }
}

/// Something on the timeline with settings that can have keyframes: a clip,
/// or a lane with its effects.
pub trait Animated {
    /// What the times of the keyframes count from.
    fn start_time(&self) -> Time;
    fn length(&self) -> Time;
    fn keyframes(&self) -> &Keyframes;
    fn keyframes_mut(&mut self) -> &mut Keyframes;
    fn effects(&self) -> &[Effect];
    fn effects_mut(&mut self) -> &mut Vec<Effect>;
    /// The value `param` has when it is not animated.
    fn plain_value(&self, param: Param) -> f64;
    fn set_plain_value(&mut self, param: Param, value: f64);
    /// Whether this has the setting; those of generators depend on their type.
    fn has_setting(&self, param: Param) -> bool;

    /// A copy of everything about its settings.
    fn snapshot(&self) -> Box<dyn Animated>;

    fn end_time(&self) -> Time {
        self.start_time() + self.length()
    }

    fn has_effect_setting(&self, param: Param) -> bool {
        let Param::Effect(id, own) = param else {
            return false;
        };
        self.effects().iter().any(|e| e.id == id && e.has(own))
    }

    /// The effects that are on at timeline time `t`, as they are then.
    fn effects_at(&self, t: Time) -> Vec<Effect>
    where
        Self: Sized,
    {
        crate::effect::effects_at(self, t)
    }

    /// Removes an effect together with its keyframes.
    fn remove_effect(&mut self, id: EffectId) {
        self.effects_mut().retain(|e| e.id != id);
        let of_it = |p: &Param| matches!(p, Param::Effect(of, _) if *of == id);
        self.keyframes_mut().0.retain(|p, _| !of_it(p));
    }

    /// Moves an effect one place, `up` to be applied earlier.
    fn move_effect(&mut self, id: EffectId, up: bool) {
        let effects = self.effects_mut();
        let Some(from) = effects.iter().position(|e| e.id == id) else {
            return;
        };
        let to = if up { from.wrapping_sub(1) } else { from + 1 };
        if to < effects.len() {
            effects.swap(from, to);
        }
    }

    fn is_animated(&self, param: Param) -> bool {
        !self.keyframes().of(param).is_empty()
    }

    /// The value of a setting at timeline time `t`.
    fn value_at(&self, param: Param, t: Time) -> f64 {
        self.keyframes()
            .value_at(param, t - self.start_time())
            .unwrap_or_else(|| self.plain_value(param))
    }

    /// Changes a setting at timeline time `t`: its keyframe there when it is
    /// animated, else the plain value.
    fn set_value_at(&mut self, param: Param, t: Time, value: f64, tolerance: Time) {
        if self.is_animated(param) {
            let at = t - self.start_time();
            self.keyframes_mut().set(param, at, value, tolerance);
        } else {
            self.set_plain_value(param, param.limit(value));
        }
    }

    /// Adds a keyframe with the value the setting has at timeline time `t`.
    /// Settings the clip does not have stay without.
    fn add_keyframe(&mut self, param: Param, t: Time, tolerance: Time) {
        if !self.has_setting(param) {
            return;
        }
        let value = self.value_at(param, t);
        let at = t - self.start_time();
        self.keyframes_mut().set(param, at, value, tolerance);
    }

    /// Removes a keyframe. Without its last one, the setting keeps that value.
    fn remove_keyframe(&mut self, param: Param, index: usize) {
        let Some(keys) = self.keyframes_mut().0.get_mut(&param) else {
            return;
        };
        if index < keys.len() {
            let key = keys.remove(index);
            if keys.is_empty() {
                self.keyframes_mut().0.remove(&param);
                self.set_plain_value(param, key.value);
            }
        }
    }

    /// Removes the keyframes of a setting, which keeps its value at timeline
    /// time `t`.
    fn remove_keyframes(&mut self, param: Param, t: Time) {
        let value = self.value_at(param, t);
        if self.keyframes_mut().0.remove(&param).is_some() {
            self.set_plain_value(param, value);
        }
    }

    /// Removes the keyframes of all settings like [`Self::remove_keyframes`].
    fn remove_all_keyframes(&mut self, t: Time) {
        let params: Vec<Param> = self.keyframes().params().collect();
        for param in params {
            self.remove_keyframes(param, t);
        }
    }
}

impl Animated for Clip {
    fn snapshot(&self) -> Box<dyn Animated> {
        Box::new(self.clone())
    }

    fn start_time(&self) -> Time {
        self.start
    }

    fn length(&self) -> Time {
        self.duration
    }

    fn keyframes(&self) -> &Keyframes {
        &self.keyframes
    }

    fn keyframes_mut(&mut self) -> &mut Keyframes {
        &mut self.keyframes
    }

    fn effects(&self) -> &[Effect] {
        &self.effects
    }

    fn effects_mut(&mut self) -> &mut Vec<Effect> {
        &mut self.effects
    }

    fn plain_value(&self, param: Param) -> f64 {
        let generator = self.generator.as_ref();
        param
            .of(&self.transform)
            .or_else(|| generator.and_then(|g| param.of_generator(g)))
            .unwrap_or(match param {
                Param::Volume => self.gain_db,
                Param::CropLeft => self.crop.left,
                Param::CropTop => self.crop.top,
                Param::CropRight => self.crop.right,
                Param::CropBottom => self.crop.bottom,
                Param::Effect(id, param) => {
                    let effect = self.effects.iter().find(|e| e.id == id);
                    effect.map_or(0.0, |e| e.get(param))
                }
                _ => 0.0,
            })
    }

    fn set_plain_value(&mut self, param: Param, value: f64) {
        let t = &mut self.transform;
        match param {
            Param::X => t.x = value,
            Param::Y => t.y = value,
            Param::Width => t.set_width_scale(value, false),
            Param::Height => t.set_height_scale(value, false),
            Param::Rotation => t.rotation = value,
            Param::Opacity => t.opacity = value,
            Param::CropLeft => self.crop.left = value,
            Param::CropTop => self.crop.top = value,
            Param::CropRight => self.crop.right = value,
            Param::CropBottom => self.crop.bottom = value,
            Param::Volume => self.gain_db = value,
            Param::Effect(id, param) => {
                if let Some(effect) = self.effects.iter_mut().find(|e| e.id == id) {
                    effect.set(param, value);
                }
            }
            _ => {
                if let Some(generator) = &mut self.generator {
                    param.set_in_generator(generator, value);
                }
            }
        }
    }

    fn has_setting(&self, param: Param) -> bool {
        let generator = self.generator.as_ref();
        param == Param::Volume
            || self.has_effect_setting(param)
            || Param::CROP.contains(&param)
            || param.of(&self.transform).is_some()
            || generator.is_some_and(|g| param.of_generator(g).is_some())
    }
}

/// The effects of a lane. Their keyframes count from the start of the timeline.
impl Animated for Track {
    fn snapshot(&self) -> Box<dyn Animated> {
        let mut copy = Self::new(self.kind, self.name.as_str());
        copy.effects.clone_from(&self.effects);
        copy.keyframes.clone_from(&self.keyframes);
        Box::new(copy)
    }

    fn start_time(&self) -> Time {
        Time::ZERO
    }

    fn length(&self) -> Time {
        // As long as any timeline, with room to add to it.
        Time::from_flicks(i64::MAX / 4)
    }

    fn keyframes(&self) -> &Keyframes {
        &self.keyframes
    }

    fn keyframes_mut(&mut self) -> &mut Keyframes {
        &mut self.keyframes
    }

    fn effects(&self) -> &[Effect] {
        &self.effects
    }

    fn effects_mut(&mut self) -> &mut Vec<Effect> {
        &mut self.effects
    }

    fn plain_value(&self, param: Param) -> f64 {
        let Param::Effect(id, param) = param else {
            return 0.0;
        };
        let effect = self.effects.iter().find(|e| e.id == id);
        effect.map_or(0.0, |e| e.get(param))
    }

    fn set_plain_value(&mut self, param: Param, value: f64) {
        if let Param::Effect(id, param) = param
            && let Some(effect) = self.effects.iter_mut().find(|e| e.id == id)
        {
            effect.set(param, value);
        }
    }

    fn has_setting(&self, param: Param) -> bool {
        self.has_effect_setting(param)
    }
}

/// Repairs what a project file may contain but an edit never makes.
pub(crate) fn normalize(of: &mut dyn Animated) {
    for effect in of.effects_mut() {
        effect.normalize();
    }
    let params: Vec<Param> = of.keyframes().params().collect();
    for param in params {
        if matches!(param, Param::Effect(..)) && !of.has_setting(param) {
            of.keyframes_mut().0.remove(&param);
        }
    }
    of.keyframes_mut().normalize();
}

impl Clip {
    /// The transform at timeline time `t`.
    pub fn transform_at(&self, t: Time) -> Transform {
        let mut now = self.transform;
        if self.keyframes.is_empty() {
            return now;
        }
        let at = |param| self.keyframes.value_at(param, t - self.start);
        now.x = at(Param::X).unwrap_or(now.x);
        now.y = at(Param::Y).unwrap_or(now.y);
        now.rotation = at(Param::Rotation).unwrap_or(now.rotation);
        now.opacity = at(Param::Opacity).unwrap_or(now.opacity);
        let (width, height) = (at(Param::Width), at(Param::Height));
        if width.is_some() || height.is_some() {
            let height = height.unwrap_or(now.height_scale());
            now.scale = width.unwrap_or(now.scale);
            now.aspect = height / now.scale;
        }
        now
    }

    /// The parts cut off at timeline time `t`.
    pub fn crop_at(&self, t: Time) -> Crop {
        let [left, top, right, bottom] = Param::CROP.map(|p| self.value_at(p, t));
        let crop = Crop {
            left,
            top,
            right,
            bottom,
        };
        crop.clamped()
    }

    /// The generator at timeline time `t`.
    pub fn generator_at(&self, t: Time) -> Option<Generator> {
        let mut now = self.generator?;
        for param in self.keyframes.params() {
            if param.of_generator(&now).is_some() {
                param.set_in_generator(&mut now, self.value_at(param, t));
            }
        }
        Some(now.clamped())
    }

    /// Changes the generator as it is at timeline time `t`: animated settings
    /// get a keyframe there, the others another plain value. Keyframes of
    /// settings that the new type does not have are dropped.
    pub fn update_generator_at(&mut self, t: Time, tolerance: Time, f: impl Fn(&mut Generator)) {
        let (Some(plain), Some(before)) = (self.generator, self.generator_at(t)) else {
            return;
        };
        let mut after = before;
        f(&mut after);
        let after = after.clamped();
        if after.generator_type() != before.generator_type() {
            self.generator = Some(plain.converted(after.generator_type()));
            let params: Vec<Param> = self.keyframes.params().collect();
            for param in params {
                if !self.has_setting(param) {
                    self.keyframes.0.remove(&param);
                }
            }
        }
        for group in [Param::FROM, Param::TO, Param::LINE] {
            let values = group.map(|p| p.of_generator(&after));
            let now = self.generator_at(t).unwrap_or(after);
            if values == group.map(|p| p.of_generator(&now)) {
                continue;
            }
            for (param, value) in group.into_iter().zip(values) {
                if let Some(value) = value {
                    self.set_value_at(param, t, value, tolerance);
                }
            }
        }
        // The unused line of a radial gradient has no settings of its own.
        if self.keyframes.is_empty() {
            self.generator = Some(after);
        }
    }

    /// The volume in decibels at timeline time `t`.
    pub fn gain_db_at(&self, t: Time) -> f64 {
        self.value_at(Param::Volume, t)
    }

    /// Moves the clip's start by `by` and leaves its source and keyframes
    /// where they play on the timeline. The end moves along.
    pub(crate) fn skip_start(&mut self, by: Time) {
        self.start += by;
        self.source_in += by;
        for key in self.keyframes.0.values_mut().flatten() {
            key.time -= by;
        }
    }

    /// Drops the keyframes from timeline time `at` on, for the left part of a
    /// split. A keyframe at `at` keeps the motion up to there as it was.
    pub(crate) fn cut_keyframes_after(&mut self, at: Time) {
        self.cut_keyframes(at, |k, at| k.time < at);
    }

    /// Drops the keyframes before the clip's start like [`Self::cut_keyframes_after`].
    pub(crate) fn cut_keyframes_before_start(&mut self) {
        self.cut_keyframes(self.start, |k, at| k.time >= at);
    }

    fn cut_keyframes(&mut self, at: Time, keep: impl Fn(&Keyframe, Time) -> bool) {
        let params: Vec<Param> = self.keyframes.params().collect();
        for param in params {
            let keys = self.keyframes.of(param);
            let relative = at - self.start;
            if keys.iter().all(|k| keep(k, relative)) {
                continue;
            }
            // Before the value jumps, when a held keyframe ends right there.
            let before = keys.iter().rfind(|k| k.time < relative).copied();
            let value = match before {
                Some(k) if k.interpolation == Interpolation::Hold => k.value,
                _ => self.value_at(param, at),
            };
            let after = keys.iter().find(|k| k.time >= relative);
            // The two halves of the curve that is cut in between.
            let halves = before.zip(after).map(|(from, to)| {
                let length = (to.time - from.time).as_seconds();
                let p = (relative - from.time).as_seconds() / length;
                from.interpolation.split(p)
            });
            let kept = keys.iter().copied().filter(|k| keep(k, relative));
            let mut kept: Vec<Keyframe> = kept.collect();
            if kept.is_empty() {
                self.keyframes.0.remove(&param);
                self.set_plain_value(param, value);
                continue;
            }
            if kept.iter().all(|k| k.time != relative) {
                let index = kept.partition_point(|k| k.time < relative);
                let last = index.checked_sub(1).and_then(|i| kept.get_mut(i));
                if let (Some(last), Some((left, _))) = (last, halves) {
                    last.interpolation = left;
                }
                let interpolation = halves.map_or(Interpolation::Linear, |(_, right)| right);
                let edge = Keyframe {
                    time: relative,
                    value,
                    interpolation,
                };
                kept.insert(index, edge);
            }
            self.keyframes.0.insert(param, kept);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{MediaId, Project, TrackKind};

    fn s(x: f64) -> Time {
        Time::from_seconds(x)
    }

    const NEAR: Time = Time::from_flicks(1000);

    /// From 2 s to 12 s, opacity 0 at 4 s to 1 at 8 s.
    fn clip() -> Clip {
        let mut clip = Clip::new(MediaId::new(), s(2.0), s(1.0), s(10.0));
        clip.keyframes.set(Param::Opacity, s(6.0), 1.0, NEAR);
        clip.keyframes.set(Param::Opacity, s(2.0), 0.0, NEAR);
        clip
    }

    fn opacities(clip: &Clip, times: &[f64]) -> Vec<f64> {
        let at = |t: &f64| (clip.value_at(Param::Opacity, s(*t)) * 1000.0).round() / 1000.0;
        times.iter().map(at).collect()
    }

    #[test]
    fn values_between_keyframes() {
        let mut c = clip();
        let times = [2.0, 4.0, 5.0, 6.0, 8.0, 11.0];
        assert_eq!(opacities(&c, &times), [0.0, 0.0, 0.25, 0.5, 1.0, 1.0]);
        assert_eq!(c.transform_at(s(6.0)).opacity, 0.5);
        assert_eq!(c.transform_at(s(6.0)).scale, 1.0);
        c.keyframes
            .set_interpolation(Param::Opacity, 0, Interpolation::Hold);
        assert_eq!(opacities(&c, &times), [0.0, 0.0, 0.0, 0.0, 1.0, 1.0]);
        // Moving the clip takes them along.
        c.start = s(3.0);
        assert_eq!(opacities(&c, &[8.9, 9.0]), [0.0, 1.0]);
    }

    #[test]
    fn generators_are_animated() {
        let mut c = clip();
        assert_eq!(c.generator_at(s(3.0)), None);
        c.add_keyframe(Param::ToRed, s(3.0), NEAR);
        assert!(!c.is_animated(Param::ToRed), "a clip without colours");
        c.update_generator_at(s(3.0), NEAR, |_| unreachable!());
        c.media = None;
        c.generator = Some(Generator::LINEAR_GRADIENT);
        for param in Param::FROM.into_iter().chain(Param::LINE) {
            assert_eq!(param.group().len(), 4);
            c.add_keyframe(param, s(4.0), NEAR);
        }
        assert_eq!(Param::X.group(), [Param::X]);
        c.update_generator_at(s(8.0), NEAR, |g| {
            g.set_from([0, 0, 0, 255]);
            g.set_to([1, 2, 3, 4]);
            g.set_line([0.0, 0.0], [1.0, 1.0]);
        });
        let g = c.generator_at(s(6.0)).unwrap();
        assert_eq!(g.primary_colour(), [128, 61, 35, 255]);
        assert_eq!(g.end_colour(), Some([1, 2, 3, 4]), "not animated");
        assert_eq!(g.line(), Some(([0.25, 0.0], [0.75, 1.0])));
        // A solid colour keeps the keyframes of its colour only.
        c.update_generator_at(s(6.0), NEAR, |g| *g = g.converted(GeneratorType::Solid));
        assert!(c.is_animated(Param::FromRed) && c.is_animated(Param::Opacity));
        assert!(!c.is_animated(Param::StartX));
        c.remove_all_keyframes(s(4.0));
        assert_eq!(c.generator_at(s(9.0)), c.generator);
        let first = Generator::LINEAR_GRADIENT.primary_colour();
        assert_eq!(c.generator.unwrap().primary_colour(), first);
        c.update_generator_at(s(4.0), NEAR, |g| g.set_from([9; 4]));
        assert_eq!(c.generator, Some(Generator::Solid { colour: [9; 4] }));
    }

    #[test]
    fn a_keyframe_added_on_a_curve_keeps_it() {
        for how in [Interpolation::EaseInOut, Interpolation::Hold] {
            let mut c = clip();
            c.keyframes.set_interpolation(Param::Opacity, 0, how);
            let whole = c.clone();
            c.add_keyframe(Param::Opacity, s(5.5), NEAR);
            assert_eq!(c.keyframes.of(Param::Opacity).len(), 3);
            for i in 0..20 {
                let t = s(2.0 + f64::from(i) * 0.5);
                let values = [&c, &whole].map(|c| c.value_at(Param::Opacity, t));
                assert!((values[0] - values[1]).abs() < 1e-6, "{how:?} {t}");
            }
        }
    }

    #[test]
    fn crops_are_animated_and_saved() {
        let mut p = Project::new("t");
        p.add_track(TrackKind::Video);
        let mut c = clip();
        c.keyframes = Keyframes::default();
        assert!(c.crop_at(s(4.0)).is_none());
        c.set_value_at(Param::CropTop, s(4.0), 2.0, NEAR);
        assert_eq!(c.crop.top, 1.0);
        p.tracks[0].clips = vec![c.clone()];
        let json = p.to_json().unwrap();
        assert!(json.contains("\"format_version\": 11"));
        assert_eq!(Project::from_json(&json).unwrap().tracks, p.tracks);
        c.crop = Crop::default();
        c.add_keyframe(Param::CropLeft, s(4.0), NEAR);
        c.set_value_at(Param::CropLeft, s(8.0), 0.5, NEAR);
        assert_eq!(c.crop_at(s(6.0)).left, 0.25);
        p.tracks[0].clips = vec![c];
        assert!(p.to_json().unwrap().contains("\"format_version\": 11"));
        let bad = Crop {
            left: f64::NAN,
            top: 3.0,
            ..Crop::default()
        };
        assert_eq!((bad.clamped().left, bad.clamped().top), (0.0, 1.0));
    }

    #[test]
    fn eased_keyframes() {
        let mut c = clip();
        let mut at = |to, times: &[f64]| {
            c.keyframes.set_interpolation(Param::Opacity, 0, to);
            opacities(&c, times)
        };
        let times = [4.0, 5.0, 6.0, 7.0, 8.0];
        let slow_start = at(Interpolation::EaseIn, &times);
        let slow_end = at(Interpolation::EaseOut, &times);
        let both = at(Interpolation::EaseInOut, &times);
        assert!(slow_start[1] < 0.15 && slow_end[1] > 0.35, "{slow_start:?}");
        assert!(both[1] < 0.2 && both[3] > 0.8 && both[2] == 0.5, "{both:?}");
        for values in [slow_start, slow_end, both] {
            assert_eq!((values[0], values[4]), (0.0, 1.0));
        }
        // Control points off the curve's range are brought back into it.
        at(Interpolation::Bezier([-1.0, 0.5, 9.0, 1.0]), &times);
        assert_eq!(
            c.keyframes.of(Param::Opacity)[0].interpolation,
            Interpolation::Bezier([0.0, 0.5, 1.0, 1.0])
        );
        let bad = Interpolation::Bezier([f64::NAN; 4]);
        c.keyframes.set_interpolation(Param::Opacity, 0, bad);
        let now = c.keyframes.of(Param::Opacity)[0].interpolation;
        assert_eq!(now, Interpolation::Linear);
    }

    #[test]
    fn plain_and_animated_settings_are_changed() {
        let mut c = clip();
        for param in Param::TRANSFORM.into_iter().chain([Param::Volume]) {
            c.set_value_at(param, s(6.0), 0.7, NEAR);
            assert!((c.value_at(param, s(6.0)) - 0.7).abs() < 1e-9, "{param:?}");
            assert_eq!(c.is_animated(param), param == Param::Opacity);
            c.set_value_at(param, s(6.0), 1e9, NEAR);
            assert!((c.value_at(param, s(6.0)) - param.limits().1).abs() < 1e-9);
        }
        assert_eq!(c.keyframes.of(Param::Opacity).len(), 3);
        // Height and width are animated apart from each other.
        let mut c = clip();
        c.set_value_at(Param::Height, s(3.0), 0.5, NEAR);
        c.add_keyframe(Param::Width, s(2.0), NEAR);
        c.set_value_at(Param::Width, s(4.0), 2.0, NEAR);
        let t = c.transform_at(s(3.0));
        assert_eq!((t.scale, t.height_scale()), (1.5, 0.5));
        assert_eq!(c.gain_db_at(s(3.0)), 0.0);
    }

    #[test]
    fn keyframes_move_between_their_neighbours() {
        let mut c = clip();
        c.add_keyframe(Param::Opacity, s(6.0), NEAR);
        let mut to = |index, t, value| {
            c.keyframes
                .move_key(Param::Opacity, index, s(t), value, s(0.1));
            let key = c.keyframes.of(Param::Opacity)[index.min(2)];
            (key.time, key.value)
        };
        assert_eq!(to(1, 5.0, 0.3), (s(5.0), 0.3));
        assert_eq!(to(1, 9.0, 7.0), (s(5.9), 1.0));
        assert_eq!(to(1, 0.0, 0.5), (s(2.1), 0.5));
        assert_eq!(to(0, 2.05, 0.0), (s(2.0), 0.0));
        assert_eq!(to(9, 0.0, 0.0), (s(6.0), 1.0));
        // Closer to its neighbours than the gap, it keeps its time.
        c.keyframes.move_key(Param::Opacity, 1, s(2.1), 0.2, s(5.0));
        let key = c.keyframes.of(Param::Opacity)[1];
        assert_eq!((key.time, key.value), (s(2.1), 0.2));
        c.keyframes.move_key(Param::X, 0, s(1.0), 0.0, NEAR);
        assert!(!c.is_animated(Param::X));
    }

    #[test]
    fn edits_before_the_end_of_a_hold_change_the_held_value() {
        let mut c = clip();
        let param = Param::Opacity;
        let end = c.keyframes.of(param)[1];
        let t = end.time - Time::from_flicks(1);
        assert_eq!(c.keyframes.index_near(param, t, NEAR), Some(1));
        c.keyframes.set_interpolation(param, 0, Interpolation::Hold);
        assert_eq!(c.keyframes.index_near(param, t, NEAR), None);
        assert_eq!(c.keyframes.index_near(param, end.time, NEAR), Some(1));
        c.set_value_at(param, c.start + t, 0.77, NEAR);
        assert_eq!(c.value_at(param, c.start + t), 0.77);
        assert_eq!(c.keyframes.of(param)[2], end);
    }

    #[test]
    fn removed_keyframes_leave_a_value() {
        let mut c = clip();
        c.remove_keyframe(Param::X, 0);
        c.remove_keyframe(Param::Opacity, 5);
        c.remove_keyframe(Param::Opacity, 1);
        c.transform.opacity = 0.9;
        c.remove_keyframe(Param::Opacity, 0);
        assert!(c.keyframes.is_empty());
        assert_eq!(c.transform.opacity, 0.0);
        let mut c = clip();
        c.add_keyframe(Param::Volume, s(3.0), NEAR);
        c.remove_all_keyframes(s(5.0));
        assert!(c.keyframes.is_empty());
        assert_eq!(c.transform.opacity, 0.25);
    }

    #[test]
    fn splits_and_trims_keep_the_motion() {
        let mut p = Project::new("t");
        p.add_track(TrackKind::Video);
        let (linear, hold) = (Interpolation::Linear, Interpolation::Hold);
        let steep = Interpolation::Bezier([1.0, 0.0, 1.0, 0.0]);
        for (at, how) in [
            (6.0, linear),
            (6.0, hold),
            (3.0, linear),
            (9.0, linear),
            (5.0, Interpolation::EaseIn),
            (6.5, Interpolation::EaseInOut),
            (7.5, steep),
            (5.0, Interpolation::Bezier([1.0, 1.0, 0.0, 0.0])),
            (6.5, Interpolation::Bezier([0.9, 1.0, 0.1, 0.0])),
        ] {
            let mut whole = clip();
            whole.keyframes.set_interpolation(Param::Opacity, 0, how);
            p.tracks[0].clips = vec![whole.clone()];
            let right = p.split_clips(&[whole.id], s(at))[0];
            for i in 0..20 {
                let t = s(2.0 + f64::from(i) * 0.5);
                let part = p.tracks[0].clip_at(t).unwrap();
                assert_eq!(part.id == right, t >= s(at));
                let values = [part, &whole].map(|c| c.value_at(Param::Opacity, t));
                assert!((values[0] - values[1]).abs() < 1e-6, "{at} {how:?} {t}");
            }
            let counts: Vec<_> = p.tracks[0]
                .clips
                .iter()
                .map(|c| c.keyframes.of(Param::Opacity).len())
                .collect();
            let expected = match at {
                3.0 => [0, 2],
                9.0 => [2, 0],
                _ => [2, 2],
            };
            assert_eq!(counts, expected);
        }
        // Trims only hide keyframes; making the clip longer brings them back.
        let whole = clip();
        p.tracks[0].clips = vec![whole.clone()];
        p.trim_start(whole.id, s(5.0), NEAR).unwrap();
        p.trim_end(whole.id, s(7.0), NEAR).unwrap();
        let cut = p.clip(whole.id).unwrap();
        assert_eq!(opacities(cut, &[5.0, 6.0]), [0.25, 0.5]);
        p.trim_start(whole.id, s(2.0), NEAR).unwrap();
        p.trim_end(whole.id, s(12.0), NEAR).unwrap();
        assert_eq!(p.clip(whole.id).unwrap(), &whole);
    }

    #[test]
    fn project_files_with_keyframes() {
        let mut p = Project::new("t");
        p.add_track(TrackKind::Video);
        let mut c = clip();
        c.keyframes
            .set_interpolation(Param::Opacity, 1, Interpolation::Hold);
        p.tracks[0].clips = vec![c.clone()];
        let json = p.to_json().unwrap();
        assert!(json.contains("\"format_version\": 10"));
        assert_eq!(Project::from_json(&json).unwrap().tracks, p.tracks);
        // Out of order, twice at the same time, out of range and without any.
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let keys = &mut value["tracks"][0]["clips"][0]["keyframes"];
        let first = keys["opacity"][0].clone();
        let list = keys["opacity"].as_array_mut().unwrap();
        list[1]["value"] = 5.0.into();
        list.extend([first.clone(), first]);
        keys["x"] = serde_json::json!([]);
        let read = Project::from_json(&value.to_string()).unwrap();
        assert_eq!(read.tracks, p.tracks);
        p.tracks[0].clips[0].remove_all_keyframes(s(2.0));
        assert!(!p.to_json().unwrap().contains("keyframes"));
    }
}
