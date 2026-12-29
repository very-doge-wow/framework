//! Effects that change the picture of a clip or of every clip on a lane.
//!
//! An effect is a kind with a value for each of its settings. All of them are
//! described by a table, so the editor shows every effect in the same way, and
//! all can have keyframes through [`Param::Effect`].

use crate::keyframe::{Animated, Param};
use crate::time::Time;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EffectId(pub Uuid);

impl EffectId {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    Blur,
    Sharpen,
    Pixelate,
    Vignette,
    Grain,
    Mirror,
    ChromaKey,
}

/// A setting of an effect. Each belongs to one kind, except [`Self::Enabled`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectParam {
    Enabled,
    BlurRadius,
    SharpenAmount,
    SharpenRadius,
    PixelSize,
    VignetteAmount,
    VignetteSize,
    VignetteSoftness,
    GrainAmount,
    GrainSize,
    MirrorHorizontal,
    MirrorVertical,
    KeyHue,
    KeyTolerance,
    KeySoftness,
    KeySpill,
}

/// How the value of a setting is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    /// A fraction, 1 is 100 %.
    Percent,
    Degrees,
    /// 0 is off and 1 on.
    Toggle,
}

/// What there is to know about a setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamSpec {
    pub label: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub unit: Unit,
}

impl EffectParam {
    pub fn spec(self) -> ParamSpec {
        let spec = |label, min, max, default, unit| ParamSpec {
            label,
            min,
            max,
            default,
            unit,
        };
        let percent = |label, max, default| spec(label, 0.0, max, default, Unit::Percent);
        let toggle = |label, on| spec(label, 0.0, 1.0, f64::from(u8::from(on)), Unit::Toggle);
        match self {
            Self::Enabled => toggle("On", true),
            // Lengths are relative to the height of the picture.
            Self::BlurRadius => percent("Radius", 0.2, 0.01),
            Self::SharpenAmount => percent("Amount", 5.0, 1.0),
            Self::SharpenRadius => percent("Radius", 0.05, 0.002),
            Self::PixelSize => percent("Block size", 0.5, 0.03),
            Self::VignetteAmount => percent("Amount", 1.0, 0.6),
            Self::VignetteSize => percent("Size", 1.0, 0.4),
            Self::VignetteSoftness => percent("Softness", 1.0, 0.6),
            Self::GrainAmount => percent("Amount", 1.0, 0.2),
            Self::GrainSize => percent("Grain size", 0.02, 0.002),
            Self::MirrorHorizontal => toggle("Horizontal", true),
            Self::MirrorVertical => toggle("Vertical", false),
            Self::KeyHue => spec("Colour", 0.0, 360.0, 120.0, Unit::Degrees),
            Self::KeyTolerance => percent("Tolerance", 1.0, 0.7),
            Self::KeySoftness => percent("Softness", 1.0, 0.4),
            Self::KeySpill => percent("Remove spill", 1.0, 0.8),
        }
    }

    /// The name used in project files.
    fn name(self) -> String {
        let value = serde_json::to_value(self).unwrap_or_default();
        value.as_str().unwrap_or_default().to_owned()
    }
}

impl EffectKind {
    pub const ALL: [Self; 7] = [
        Self::Blur,
        Self::Sharpen,
        Self::Pixelate,
        Self::Vignette,
        Self::Grain,
        Self::Mirror,
        Self::ChromaKey,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Blur => "Blur",
            Self::Sharpen => "Sharpen",
            Self::Pixelate => "Pixelate",
            Self::Vignette => "Vignette",
            Self::Grain => "Film grain",
            Self::Mirror => "Mirror",
            Self::ChromaKey => "Chroma key",
        }
    }

    /// The settings of its own, without [`EffectParam::Enabled`].
    pub fn params(self) -> &'static [EffectParam] {
        use EffectParam as P;
        match self {
            Self::Blur => &[P::BlurRadius],
            Self::Sharpen => &[P::SharpenAmount, P::SharpenRadius],
            Self::Pixelate => &[P::PixelSize],
            Self::Vignette => &[P::VignetteAmount, P::VignetteSize, P::VignetteSoftness],
            Self::Grain => &[P::GrainAmount, P::GrainSize],
            Self::Mirror => &[P::MirrorHorizontal, P::MirrorVertical],
            Self::ChromaKey => &[P::KeyHue, P::KeyTolerance, P::KeySoftness, P::KeySpill],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    pub id: EffectId,
    pub kind: EffectKind,
    /// The settings that differ from their defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    values: BTreeMap<EffectParam, f64>,
}

impl Effect {
    pub fn new(kind: EffectKind) -> Self {
        Self {
            id: EffectId::new(),
            kind,
            values: BTreeMap::new(),
        }
    }

    pub fn has(&self, param: EffectParam) -> bool {
        param == EffectParam::Enabled || self.kind.params().contains(&param)
    }

    pub fn get(&self, param: EffectParam) -> f64 {
        let value = self.values.get(&param).copied();
        value.unwrap_or_else(|| param.spec().default)
    }

    pub fn is_on(&self, param: EffectParam) -> bool {
        self.get(param) >= 0.5
    }

    pub fn set(&mut self, param: EffectParam, value: f64) {
        if !self.has(param) {
            return;
        }
        let value = Param::Effect(self.id, param).limit(value);
        if value == param.spec().default {
            self.values.remove(&param);
        } else {
            self.values.insert(param, value);
        }
    }

    /// All settings as keyframeable ones, [`EffectParam::Enabled`] first.
    pub fn params(&self) -> impl Iterator<Item = Param> + '_ {
        let own = self.kind.params().iter().copied();
        [EffectParam::Enabled]
            .into_iter()
            .chain(own)
            .map(|p| Param::Effect(self.id, p))
    }

    pub(crate) fn normalize(&mut self) {
        for (param, value) in std::mem::take(&mut self.values) {
            self.set(param, value);
        }
    }
}

/// The effects of `owner` that are on at timeline time `t`, as they are then.
pub fn effects_at(owner: &dyn Animated, t: Time) -> Vec<Effect> {
    let now = owner.effects().iter().map(|e| {
        let mut now = e.clone();
        for param in e.params() {
            if let Param::Effect(_, own) = param {
                now.set(own, owner.value_at(param, t));
            }
        }
        now
    });
    now.filter(|e| e.is_on(EffectParam::Enabled)).collect()
}

/// The name of an effect's setting in project files, where [`Param`] is a key.
pub(crate) fn param_key(id: EffectId, param: EffectParam) -> String {
    format!("effect:{}:{}", id.0, param.name())
}

pub(crate) fn parse_param_key(key: &str) -> Option<(EffectId, EffectParam)> {
    let (id, param) = key.strip_prefix("effect:")?.split_once(':')?;
    let param = serde_json::from_value(param.into()).ok()?;
    Some((EffectId(id.parse().ok()?), param))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Clip, MediaId, Owner, Project};

    fn s(x: f64) -> Time {
        Time::from_seconds(x)
    }

    const NEAR: Time = Time::from_flicks(1000);

    fn clip_with(kinds: &[EffectKind]) -> Clip {
        let mut clip = Clip::new(MediaId::new(), s(2.0), Time::ZERO, s(10.0));
        clip.effects = kinds.iter().map(|k| Effect::new(*k)).collect();
        clip
    }

    #[test]
    fn every_setting_belongs_to_a_kind_and_has_a_valid_default() {
        for kind in EffectKind::ALL {
            assert!(!kind.label().is_empty());
            let effect = Effect::new(kind);
            for param in effect.params() {
                let Param::Effect(id, own) = param else {
                    panic!("{param:?}")
                };
                let spec = own.spec();
                assert_eq!(param.limit(spec.default), spec.default, "{own:?}");
                assert_eq!(parse_param_key(&param_key(id, own)), Some((id, own)));
            }
        }
        assert_eq!(parse_param_key("effect:nonsense"), None);
    }

    #[test]
    fn values_are_limited_and_defaults_not_saved() {
        let mut e = Effect::new(EffectKind::Blur);
        e.set(EffectParam::BlurRadius, 9.0);
        assert_eq!(e.get(EffectParam::BlurRadius), 0.2);
        e.set(EffectParam::GrainAmount, 1.0);
        assert!(!e.has(EffectParam::GrainAmount));
        e.set(EffectParam::BlurRadius, 0.01);
        assert!(!serde_json::to_string(&e).unwrap().contains("values"));
    }

    #[test]
    fn settings_and_toggles_are_animated() {
        let mut c = clip_with(&[EffectKind::Blur, EffectKind::Vignette]);
        let radius = Param::Effect(c.effects[0].id, EffectParam::BlurRadius);
        let on = Param::Effect(c.effects[0].id, EffectParam::Enabled);
        c.set_value_at(radius, s(2.0), 0.0, NEAR);
        c.add_keyframe(radius, s(2.0), NEAR);
        c.set_value_at(radius, s(4.0), 0.1, NEAR);
        c.add_keyframe(on, s(2.0), NEAR);
        c.set_value_at(on, s(6.0), 0.2, NEAR);
        assert_eq!(c.effects_at(s(3.0))[0].get(EffectParam::BlurRadius), 0.05);
        assert_eq!(c.effects_at(s(5.9)).len(), 2, "a toggle does not fade");
        assert_eq!(c.effects_at(s(6.0)).len(), 1);
        // Moved and removed together with their keyframes.
        let id = c.effects[0].id;
        c.move_effect(id, true);
        assert_eq!(c.effects[0].id, id, "already first");
        c.move_effect(id, false);
        assert_eq!(c.effects[1].id, id);
        c.remove_effect(id);
        assert!(c.keyframes.is_empty() && !c.has_setting(radius));
    }

    #[test]
    fn effects_of_clips_and_lanes_are_saved() {
        let mut p = Project::new("t");
        let lane = p.tracks[0].id;
        let mut c = clip_with(&[EffectKind::Grain]);
        let amount = Param::Effect(c.effects[0].id, EffectParam::GrainAmount);
        c.add_keyframe(amount, s(3.0), NEAR);
        // Keyframes of an effect that is gone are dropped.
        let gone = Param::Effect(EffectId::new(), EffectParam::BlurRadius);
        c.keyframes.set(gone, s(1.0), 0.1, NEAR);
        let clip = c.id;
        p.tracks[0].clips = vec![c];
        let owner = Owner::Lane(lane);
        let mirror = Effect::new(EffectKind::Mirror);
        let on = Param::Effect(mirror.id, EffectParam::Enabled);
        let track = p.animated_mut(owner).unwrap();
        track.effects_mut().push(mirror);
        track.add_keyframe(on, s(5.0), NEAR);
        track.set_value_at(on, s(9.0), 0.0, NEAR);
        let json = p.to_json().unwrap();
        assert!(json.contains("\"format_version\": 12"));
        let back = Project::from_json(&json).unwrap();
        let keys = &back.clip(clip).unwrap().keyframes;
        assert_eq!(keys.params().collect::<Vec<_>>(), [amount]);
        let at = |t: f64| {
            let clip = back.clip(clip).unwrap();
            let effects = back.effects_at(clip, s(t));
            effects.iter().map(|e| e.kind).collect::<Vec<_>>()
        };
        assert_eq!(at(8.0), [EffectKind::Grain, EffectKind::Mirror]);
        assert_eq!(at(9.0), [EffectKind::Grain]);
        assert!(back.animated(Owner::Clip(clip)).is_some());
    }
}
