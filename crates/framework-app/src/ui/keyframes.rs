//! The keyframe icons of the inspector and the keyframe lanes above the timeline.

use super::{FrameworkApp, HEADER_WIDTH, SNAP_PX, volume_text};
use crate::theme;
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, vec2};
use framework_core::{Animated, EffectParam, Interpolation, Keyframe, Owner, Param, Time, Unit};

pub(super) const LANE_HEIGHT: f32 = 64.0;
/// Lanes shown at once; more are reached by scrolling.
const MAX_LANES: usize = 3;
/// Distance from a keyframe or the value line that still counts as on it.
const HIT_PX: f32 = 7.0;
/// Space between the edges of a lane and the ends of its value range.
const PAD: f32 = 9.0;

const PRESETS: [(&str, Interpolation); 5] = [
    ("Linear", Interpolation::Linear),
    ("Hold value", Interpolation::Hold),
    ("Ease in", Interpolation::EaseIn),
    ("Ease out", Interpolation::EaseOut),
    ("Ease in and out", Interpolation::EaseInOut),
];

/// Where the playhead is in the animation of a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyState {
    Plain,
    Animated,
    AtKeyframe,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Key {
    clip: Owner,
    param: Param,
    /// Unlike an index, it still means the same one after others are added.
    time: Time,
}

impl Key {
    fn index(self, clip: &dyn Animated) -> Option<usize> {
        let keys = clip.keyframes().of(self.param);
        keys.iter().position(|k| k.time == self.time)
    }
}

struct KeyDrag {
    key: Key,
    index: usize,
    from: Pos2,
    time: Time,
    value: f64,
    /// Kept while dragging, so that the lane does not move under the pointer.
    range: Option<(f64, f64)>,
    /// The keyframes that follow it, see [`FrameworkApp::linked`].
    linked: Vec<LinkedKey>,
}

struct LinkedKey {
    param: Param,
    index: usize,
    value: LinkedValue,
}

/// The value of a setting whose keyframes follow those of another one.
#[derive(Debug, Clone, Copy)]
enum LinkedValue {
    /// Relative to the other one's, as width and height are.
    Ratio(f64),
    Own(f64),
}

impl LinkedValue {
    fn new(param: Param, of: f64, value: f64) -> Self {
        match param {
            Param::Width | Param::Height => Self::Ratio(value / of),
            _ => Self::Own(value),
        }
    }

    /// The closest value to `value` with which this one is within the limits as well.
    fn limit(self, param: Param, value: f64) -> f64 {
        let (min, max) = param.limits();
        match self {
            Self::Ratio(r) => value.min(max.min(max / r)).max(min.max(min / r)),
            Self::Own(_) => value,
        }
    }

    fn with(self, value: f64) -> f64 {
        match self {
            Self::Ratio(r) => value * r,
            Self::Own(own) => own,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum IconAction {
    ToggleLane,
    Add,
    Remove,
    RemoveAll,
}

#[derive(Default)]
pub(super) struct KeyframeUi {
    /// Open lanes, top first.
    lanes: Vec<(Owner, Param)>,
    selected: Option<Key>,
    drag: Option<KeyDrag>,
    /// The point of a custom curve that is dragged in the menu, 0 or 1.
    curve_drag: Option<usize>,
    /// The keyframe whose context menu is open.
    menu: Option<Key>,
    /// The drag in the menu's curve ended in this frame.
    curve_done: bool,
    /// Where the curve was drawn in the menu.
    curve: Option<Rect>,
    /// Where the lanes were drawn in the last frame: the setting and its time area.
    bodies: Vec<(Param, Rect)>,
    /// The icons of the inspector in the last frame.
    pub(super) icons: Vec<(Param, Rect)>,
}

/// Whether `t` is on the clip.
fn contains(clip: &dyn Animated, t: Time) -> bool {
    t >= clip.start_time() && t < clip.end_time()
}

/// The name of an effect's setting, with that of the effect.
fn effect_label(of: &dyn Animated, param: Param) -> Option<String> {
    let Param::Effect(id, own) = param else {
        return None;
    };
    let kind = of.effects().iter().find(|e| e.id == id)?.kind.label();
    Some(match own {
        EffectParam::Enabled => format!("{kind} on"),
        _ => format!("{kind}: {}", own.spec().label.to_lowercase()),
    })
}

impl KeyframeUi {
    #[cfg(test)]
    pub(super) fn open_lanes(&self) -> usize {
        self.lanes.len()
    }
}

pub(super) fn label(param: Param) -> &'static str {
    match param {
        Param::Effect(_, own) => own.spec().label,
        Param::X => "Position X",
        Param::Y => "Position Y",
        Param::Width => "Width",
        Param::Height => "Height",
        Param::Rotation => "Rotation",
        Param::Opacity => "Opacity",
        Param::CropLeft => "Crop left",
        Param::CropTop => "Crop top",
        Param::CropRight => "Crop right",
        Param::CropBottom => "Crop bottom",
        Param::Volume => "Volume",
        Param::FromRed | Param::FromGreen | Param::FromBlue | Param::FromAlpha => "Colour",
        Param::ToRed | Param::ToGreen | Param::ToBlue | Param::ToAlpha => "End colour",
        Param::StartX | Param::StartY | Param::EndX | Param::EndY => "Gradient line",
    }
}

fn colour_at(clip: &dyn Animated, group: [Param; 4], t: Time) -> [u8; 4] {
    group.map(|p| clip.value_at(p, t).round() as u8)
}

fn value_text(clip: &dyn Animated, param: Param, t: Time) -> String {
    let value = clip.value_at(param, t);
    if let Some(group) = colour_group(param) {
        let [r, g, b, a] = colour_at(clip, group, t);
        let alpha = (a < 255).then(|| format!(" {:.0} %", f64::from(a) / 2.55));
        return format!("#{r:02X}{g:02X}{b:02X}{}", alpha.unwrap_or_default());
    }
    if Param::LINE.contains(&param) {
        let [x1, y1, x2, y2] = Param::LINE.map(|p| clip.value_at(p, t) * 100.0);
        return format!("{x1:.0}, {y1:.0} – {x2:.0}, {y2:.0} %");
    }
    match param {
        Param::Effect(_, own) if own.spec().unit == Unit::Toggle => {
            if value >= 0.5 { "On" } else { "Off" }.into()
        }
        Param::Effect(_, own) if own.spec().unit == Unit::Degrees => format!("{value:.1}°"),
        Param::Rotation => format!("{value:.1}°"),
        Param::Volume => format!("{} dB", volume_text(value)),
        _ => format!("{:.1} %", value * 100.0),
    }
}

fn colour_group(param: Param) -> Option<[Param; 4]> {
    [Param::FROM, Param::TO]
        .into_iter()
        .find(|g| g.contains(&param))
}

/// The values a lane shows: all there are, or what the keyframes use with
/// some space. `None` for settings made of several values, which have no curve.
fn value_range(clip: &dyn Animated, param: Param) -> Option<(f64, f64)> {
    if param.group().len() > 1 {
        return None;
    }
    let limits = param.limits();
    let space = match param {
        Param::Opacity | Param::Volume | Param::Effect(..) => return Some(limits),
        _ if Param::CROP.contains(&param) => return Some(limits),
        Param::Rotation => 15.0,
        _ => 0.25,
    };
    let plain = clip.value_at(param, clip.start_time());
    let values = clip.keyframes().of(param).iter().map(|k| k.value);
    let (lo, hi) = values.fold((plain, plain), |(lo, hi), v| (lo.min(v), hi.max(v)));
    let space = ((hi - lo) * 0.25).max(space);
    Some(((lo - space).max(limits.0), (hi + space).min(limits.1)))
}

fn y_of(body: Rect, range: Option<(f64, f64)>, value: f64) -> f32 {
    let Some((lo, hi)) = range else {
        return body.center().y;
    };
    let part = ((value - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
    egui::lerp(body.bottom() - PAD..=body.top() + PAD, part)
}

/// The value one pixel further up adds.
fn value_per_px(body: Rect, range: Option<(f64, f64)>) -> f64 {
    range.map_or(0.0, |(lo, hi)| {
        (hi - lo) / f64::from(body.height() - 2.0 * PAD)
    })
}

fn diamond(c: Pos2, size: f32, fill: Color32, stroke: Stroke) -> Shape {
    let points = [(0.0, -size), (size, 0.0), (0.0, size), (-size, 0.0)];
    let points = points.map(|(x, y)| c + vec2(x, y)).to_vec();
    Shape::convex_polygon(points, fill, stroke)
}

/// Marks a clip with keyframes on the timeline.
pub(super) fn paint_clip_marker(painter: &egui::Painter, clip: Rect) {
    if clip.width() > 24.0 {
        let at = clip.right_bottom() - vec2(11.0, 8.0);
        let edge = Stroke::new(1.0, theme::BG);
        painter.add(diamond(at, 4.0, Color32::WHITE, edge));
    }
}

fn icon(ui: &mut Ui, state: KeyState) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::click());
    let color = match state {
        _ if response.hovered() => Color32::WHITE,
        KeyState::AtKeyframe => theme::ACCENT,
        _ => theme::TEXT_DIM,
    };
    let fill = match state {
        KeyState::Plain => Color32::TRANSPARENT,
        KeyState::Animated => theme::TEXT_DIM.gamma_multiply(0.6),
        KeyState::AtKeyframe => theme::ACCENT,
    };
    let stroke = Stroke::new(1.3, color);
    ui.painter().add(diamond(rect.center(), 5.0, fill, stroke));
    response
}

impl FrameworkApp {
    fn key_state(&self, clip: &dyn Animated, param: Param) -> KeyState {
        let t = self.state.edit_time(clip) - clip.start_time();
        let near = self.state.keyframe_tolerance();
        match clip.keyframes().index_near(param, t, near) {
            Some(_) => KeyState::AtKeyframe,
            None if clip.is_animated(param) => KeyState::Animated,
            None => KeyState::Plain,
        }
    }

    /// The icon that shows whether a setting of `ids` has keyframes. A click
    /// opens the lane of the first clip.
    pub(super) fn keyframe_icon(
        &mut self,
        ui: &mut Ui,
        ids: &[impl Into<Owner> + Copy],
        param: Param,
    ) {
        let ids: Vec<Owner> = ids.iter().map(|id| (*id).into()).collect();
        let Some(&first) = ids.first() else {
            return;
        };
        let Some(clip) = self.state.project.animated(first) else {
            return;
        };
        let state = self.key_state(clip, param);
        let lane = (first, param);
        let tip = match state {
            KeyState::Plain => "No keyframes",
            KeyState::Animated => "Has keyframes, but none at the playhead",
            KeyState::AtKeyframe => "Has a keyframe at the playhead",
        };
        let r = icon(ui, state).on_hover_text(format!(
            "{tip}. Click to open or close the keyframe lane, right-click for more."
        ));
        self.keyframes.icons.push((param, r.rect));
        let mut action = r.clicked().then_some(IconAction::ToggleLane);
        r.context_menu(|ui| {
            let toggle = if state == KeyState::AtKeyframe {
                ("Remove keyframe at playhead", true, IconAction::Remove)
            } else {
                ("Add keyframe at playhead", true, IconAction::Add)
            };
            let animated = state != KeyState::Plain;
            let all = ("Remove keyframes", animated, IconAction::RemoveAll);
            for (label, enabled, chosen) in [toggle, all] {
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                    action = Some(chosen);
                    ui.close();
                }
            }
        });
        if let Some(action) = action {
            self.keyframe_action(&ids, lane, action);
        }
    }

    /// The settings that get their keyframes together with `param`: the
    /// others of its group, or width and height while they are locked.
    fn linked(&self, param: Param) -> Vec<Param> {
        match param {
            Param::Width if self.keep_proportions => vec![Param::Height],
            Param::Height if self.keep_proportions => vec![Param::Width],
            _ => param.group().into_iter().filter(|p| *p != param).collect(),
        }
    }

    fn keyframe_action(&mut self, ids: &[Owner], lane: (Owner, Param), action: IconAction) {
        let param = lane.1;
        let params: Vec<Param> = [param].into_iter().chain(self.linked(param)).collect();
        let open = self.keyframes.lanes.contains(&lane);
        match action {
            IconAction::ToggleLane if open => self.keyframes.lanes.retain(|l| *l != lane),
            IconAction::ToggleLane => self.keyframes.lanes.push(lane),
            IconAction::Add => {
                self.state.add_keyframes(ids, &params);
                if !open {
                    self.keyframes.lanes.push(lane);
                }
            }
            IconAction::Remove => self.state.remove_keyframes_at_playhead(ids, &params),
            IconAction::RemoveAll => self.state.remove_keyframes_of(ids, &params),
        }
        self.keyframes.selected = None;
        self.keyframes_changed(param);
    }

    /// Shows and plays changed keyframes.
    fn keyframes_changed(&mut self, param: Param) {
        if param == Param::Volume {
            self.volume_changed();
        } else {
            self.touch();
        }
    }

    /// Removes the selected keyframe, `false` when there is none.
    pub(super) fn delete_selected_keyframe(&mut self) -> bool {
        let Some(key) = self.keyframes.selected.take() else {
            return false;
        };
        let clip = self.state.project.animated(key.clip);
        if clip.and_then(|c| key.index(c)).is_none() {
            return false;
        }
        self.remove_key(key);
        true
    }

    pub(super) fn deselect_keyframe(&mut self) {
        self.keyframes.selected = None;
    }

    fn remove_key(&mut self, key: Key) {
        self.keyframes.selected = None;
        let near = self.state.keyframe_tolerance();
        let linked = self.linked(key.param);
        self.state.edit_owner("Removed keyframe", key.clip, |c| {
            for param in [key.param].into_iter().chain(linked) {
                if let Some(index) = c.keyframes().index_near(param, key.time, near) {
                    c.remove_keyframe(param, index);
                }
            }
        });
        self.keyframes_changed(key.param);
    }

    /// The open keyframe lanes, between the preview and the timeline.
    pub(super) fn keyframe_lanes(&mut self, ui: &mut Ui) {
        let project = &self.state.project;
        self.keyframes.lanes.retain(|(clip, param)| {
            project
                .animated(*clip)
                .is_some_and(|c| c.has_setting(*param))
        });
        self.keyframes.bodies.clear();
        // A press elsewhere is about something else, and so is Delete after it.
        let pressed = ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()));
        if let Some(Some(p)) = pressed
            && (self.timeline_rect.contains(p)
                || self.preview_view.is_some_and(|(_, area)| area.contains(p)))
        {
            self.keyframes.selected = None;
        }
        let lanes = self.keyframes.lanes.clone();
        if lanes.is_empty() {
            self.end_key_drag();
            return;
        }
        let height = LANE_HEIGHT * lanes.len().min(MAX_LANES) as f32;
        egui::Panel::bottom("keyframes")
            .resizable(false)
            .exact_size(height + 6.0)
            .show(ui, |ui| {
                let area = ui.available_rect_before_wrap();
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (clip, param) in lanes {
                            let size = vec2(ui.available_width(), LANE_HEIGHT);
                            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                            self.keyframe_lane(ui, rect, clip, param);
                        }
                    });
                self.scroll_time(ui, area);
            });
        if !ui.input(|i| i.pointer.primary_down()) {
            self.end_key_drag();
        }
    }

    fn end_key_drag(&mut self) {
        if self.keyframes.drag.take().is_some() {
            self.state.end_gesture("Changed keyframe");
        }
    }

    /// Zooms and scrolls the time like the timeline does.
    fn scroll_time(&mut self, ui: &Ui, area: Rect) {
        if !ui.rect_contains_pointer(area) {
            return;
        }
        let (scroll, zoom, pointer) = ui.input(|i| {
            (
                i.smooth_scroll_delta.x,
                i.zoom_delta(),
                i.pointer.hover_pos(),
            )
        });
        if zoom != 1.0 {
            let origin = self.timeline_rect.left() + HEADER_WIDTH;
            self.zoom_at_pointer(zoom, pointer.map_or(0.0, |p| (p.x - origin).max(0.0)));
        }
        if scroll != 0.0 {
            let moved = f64::from(-scroll / self.state.zoom);
            self.state.scroll = (self.state.scroll + moved).max(0.0);
        }
    }

    fn keyframe_lane(&mut self, ui: &mut Ui, rect: Rect, id: Owner, param: Param) {
        let origin = self.timeline_rect.left() + HEADER_WIDTH;
        let body = Rect::from_min_max(
            Pos2::new(origin, rect.top() + 1.0),
            Pos2::new(rect.right(), rect.bottom() - 2.0),
        );
        self.keyframes.bodies.push((param, body));
        self.lane_header(ui, rect, id, param);
        let response = ui.interact(
            body,
            ui.scope_id().with(("keyframes", id, param)),
            Sense::click_and_drag(),
        );
        self.lane_input(ui, &response, body, id, param);
        self.paint_keyframe_lane(ui, body, id, param);
    }

    fn lane_header(&mut self, ui: &mut Ui, rect: Rect, id: Owner, param: Param) {
        let Some(clip) = self.state.project.animated(id) else {
            return;
        };
        let project = &self.state.project;
        let name = match id {
            Owner::Lane(id) => project.track(id).map(|t| format!("Lane {}", t.name)),
            Owner::Clip(id) => project
                .clip(id)
                .and_then(|c| match (c.media, &c.generator) {
                    (Some(media), _) => project.media(media).map(|m| m.display_name()),
                    (None, generator) => generator.as_ref().map(|g| g.label().to_owned()),
                }),
        };
        let title = effect_label(clip, param).unwrap_or_else(|| label(param).into());
        let state = self.key_state(clip, param);
        let value = value_text(clip, param, self.state.edit_time(clip));
        let header = Rect::from_min_size(rect.min, vec2(HEADER_WIDTH - 4.0, rect.height() - 1.0));
        ui.painter().rect_filled(header, 4.0, theme::LANE);
        let mut action = None;
        let inner = header.shrink2(vec2(8.0, 5.0));
        let builder = egui::UiBuilder::new()
            .id_salt(("keyframe-header", id, param))
            .max_rect(inner);
        ui.scope_builder(builder, |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 1.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let close = egui::Button::new("×").frame(false);
                    if ui.add(close).on_hover_text("Close this lane").clicked() {
                        action = Some(IconAction::ToggleLane);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate());
                    });
                });
            });
            let name = egui::RichText::new(name.unwrap_or_default())
                .small()
                .color(theme::TEXT_DIM);
            ui.add(egui::Label::new(name).truncate());
            ui.horizontal(|ui| {
                let (tip, toggle) = match state {
                    KeyState::AtKeyframe => ("Remove the keyframe here", IconAction::Remove),
                    _ => ("Add a keyframe at the playhead", IconAction::Add),
                };
                if icon(ui, state).on_hover_text(tip).clicked() {
                    action = Some(toggle);
                }
                ui.add(egui::Label::new(value).truncate());
            });
        });
        if let Some(action) = action {
            self.keyframe_action(&[id], (id, param), action);
        }
    }

    fn key_pos(
        &self,
        body: Rect,
        range: Option<(f64, f64)>,
        clip: &dyn Animated,
        k: &Keyframe,
    ) -> Option<Pos2> {
        let shown = k.time >= Time::ZERO && k.time <= clip.length();
        let x = body.left() + self.state.time_to_x(clip.start_time() + k.time);
        shown.then(|| Pos2::new(x, y_of(body, range, k.value)))
    }

    /// The keyframe at `p`, the closest one if several are.
    fn key_at(
        &self,
        body: Rect,
        range: Option<(f64, f64)>,
        (id, clip): (Owner, &dyn Animated),
        param: Param,
        p: Pos2,
    ) -> Option<Key> {
        let keys = clip.keyframes().of(param).iter();
        keys.filter_map(|k| Some((k.time, self.key_pos(body, range, clip, k)?.distance(p))))
            .filter(|(_, d)| *d <= HIT_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(time, _)| Key {
                clip: id,
                param,
                time,
            })
    }

    /// The frame closest to `t`.
    fn nearest_frame(&self, t: Time) -> Time {
        let rate = self.state.project.settings.frame_rate;
        let half = Time::from_flicks(rate.frame_duration().flicks() / 2);
        Time::from_frames((t + half).to_frames_floor(rate), rate)
    }

    fn lane_input(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        body: Rect,
        id: Owner,
        param: Param,
    ) {
        let Some(clip) = self.state.project.animated(id).map(|c| c.snapshot()) else {
            return;
        };
        let clip = &*clip;
        let range = value_range(clip, param);
        let at = |p: Pos2| self.key_at(body, range, (id, clip), param, p);
        let time = |p: Pos2| self.state.x_to_time(p.x - body.left());
        let on_line = |p: Pos2| {
            let t = time(p);
            let y = y_of(body, range, clip.value_at(param, t));
            contains(clip, t) && (p.y - y).abs() <= HIT_PX
        };
        if let Some(p) = response.hover_pos() {
            let icon = match at(p) {
                Some(_) => egui::CursorIcon::Grab,
                None if on_line(p) => egui::CursorIcon::Copy,
                None => egui::CursorIcon::Default,
            };
            ui.set_cursor_icon(icon);
        }
        let pressed = ui.input(|i| i.pointer.press_origin());
        let pressed = pressed.and_then(|p| Some((p, at(p)?)));
        let pointer = response.interact_pointer_pos();
        let key = pointer.and_then(at);
        let clicked = pointer.map(|p| (p, time(p), on_line(p)));
        if response.drag_started()
            && let Some((from, key)) = pressed
            && let Some(index) = key.index(clip)
        {
            let start = clip.keyframes().of(param)[index];
            let near = self.state.keyframe_tolerance();
            let linked = self.linked(param).into_iter().filter_map(|param| {
                let index = clip.keyframes().index_near(param, start.time, near)?;
                let value = clip.keyframes().of(param)[index].value;
                Some(LinkedKey {
                    param,
                    index,
                    value: LinkedValue::new(param, start.value, value),
                })
            });
            let linked = linked.collect();
            self.keyframes.selected = Some(key);
            self.keyframes.drag = Some(KeyDrag {
                key,
                index,
                from,
                time: start.time,
                value: start.value,
                range,
                linked,
            });
            self.state.begin_gesture();
        } else if (response.clicked() || response.double_clicked())
            && let Some((p, at, on_line)) = clicked
        {
            let t = self
                .nearest_frame(at)
                .max(clip.start_time())
                .min(clip.end_time());
            let value = if on_line {
                Some(clip.value_at(param, t))
            } else if response.double_clicked() && contains(clip, at) {
                let up = f64::from(body.bottom() - PAD - p.y);
                let lowest = range.map_or_else(|| clip.value_at(param, t), |r| r.0);
                Some(lowest + up * value_per_px(body, range))
            } else {
                None
            };
            match value {
                _ if key.is_some() => self.keyframes.selected = key,
                Some(value) => {
                    let near = self.state.keyframe_tolerance();
                    let relative = t - clip.start_time();
                    let linked = self.linked(param);
                    self.state.edit_owner("Added keyframe", id, |c| {
                        let mut value = value;
                        let now = c.value_at(param, t);
                        for linked in linked {
                            let other = LinkedValue::new(linked, now, c.value_at(linked, t));
                            value = other.limit(param, value);
                            c.keyframes_mut()
                                .set(linked, relative, other.with(value), near);
                        }
                        c.keyframes_mut().set(param, relative, value, near);
                    });
                    let clip = self.state.project.animated(id);
                    let index = clip.and_then(|c| c.keyframes().index_near(param, relative, near));
                    let keys = clip.map_or(&[][..], |c| c.keyframes().of(param));
                    self.keyframes.selected = index.map(|index| Key {
                        clip: id,
                        param,
                        time: keys[index].time,
                    });
                    self.keyframes_changed(param);
                }
                None => {
                    self.keyframes.selected = None;
                    self.state.set_playhead(at);
                }
            }
        }
        if response.secondary_clicked() {
            self.keyframes.menu = key;
            self.keyframes.selected = key;
        }
        // Stays open while a custom curve is edited in it.
        let menu = egui::Popup::context_menu(response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| self.keyframe_menu(ui, (id, clip), param));
        let own = |k: Key| k.clip == id && k.param == param;
        if menu.is_none() && self.keyframes.menu.is_some_and(own) {
            self.end_curve_drag();
        }
        self.drag_key(ui, response, body, (id, clip), param);
    }

    fn keyframe_menu(&mut self, ui: &mut Ui, (id, clip): (Owner, &dyn Animated), param: Param) {
        let keys = clip.keyframes().of(param);
        let key = self
            .keyframes
            .menu
            .filter(|k| k.clip == id && k.param == param);
        if let Some(key) = key
            && let Some(index) = key.index(clip)
        {
            if ui.button("Remove keyframe").clicked() {
                self.remove_key(key);
                ui.close();
            }
            ui.separator();
            if !param.is_toggle() {
                ui.label(egui::RichText::new("Until the next keyframe").small());
                let current = keys[index].interpolation;
                let mut chosen = None;
                for (label, to) in PRESETS {
                    if ui.radio(current == to, label).clicked() {
                        chosen = Some(to);
                    }
                }
                let custom = matches!(current, Interpolation::Bezier(_));
                if ui.radio(custom, "Custom curve").clicked() && !custom {
                    let curve = current.curve().unwrap_or([0.25, 0.25, 0.75, 0.75]);
                    chosen = Some(Interpolation::Bezier(curve));
                }
                if let Interpolation::Bezier(points) = current
                    && let Some(points) = self.curve_editor(ui, points)
                {
                    chosen = Some(Interpolation::Bezier(points));
                }
                if let Some(to) = chosen {
                    let close = !matches!(to, Interpolation::Bezier(_));
                    let near = self.state.keyframe_tolerance();
                    let linked = self.linked(param);
                    let change = |c: &mut dyn Animated| {
                        c.keyframes_mut().set_interpolation(param, index, to);
                        for linked in linked {
                            if let Some(index) = c.keyframes().index_near(linked, key.time, near) {
                                c.keyframes_mut().set_interpolation(linked, index, to);
                            }
                        }
                    };
                    if self.keyframes.curve_drag.is_some() {
                        if let Some(clip) = self.state.project.animated_mut(id) {
                            change(clip);
                        }
                    } else {
                        self.state.edit_owner("Changed keyframe", id, change);
                    }
                    self.keyframes_changed(param);
                    if self.keyframes.curve_done {
                        self.end_curve_drag();
                    }
                    if close {
                        ui.close();
                    }
                }
                ui.separator();
            }
        }
        let all = egui::Button::new("Remove keyframes");
        if ui.add_enabled(!keys.is_empty(), all).clicked() {
            self.keyframe_action(&[id], (id, param), IconAction::RemoveAll);
            ui.close();
        }
    }

    /// A small plot of a custom curve with its two control points. Returns
    /// where they are dragged to.
    fn curve_editor(&mut self, ui: &mut Ui, mut points: [f64; 4]) -> Option<[f64; 4]> {
        let (outer, r) = ui.allocate_exact_size(Vec2::splat(140.0), Sense::drag());
        let plot = outer.shrink(10.0);
        self.keyframes.curve = Some(plot);
        let at = |x: f64, y: f64| {
            let (w, h) = (plot.width(), plot.height());
            plot.left_bottom() + vec2(x as f32 * w, -y as f32 * h)
        };
        let ends = [at(0.0, 0.0), at(1.0, 1.0)];
        let handles = [at(points[0], points[1]), at(points[2], points[3])];
        let origin = ui.input(|i| i.pointer.press_origin());
        if r.drag_started()
            && let Some(p) = origin
        {
            let second = handles[1].distance(p) < handles[0].distance(p);
            self.keyframes.curve_drag = Some(usize::from(second));
            self.state.begin_gesture();
        }
        let mut moved = None;
        if let (Some(i), Some(p)) = (self.keyframes.curve_drag, r.interact_pointer_pos()) {
            let part = (p - plot.left_bottom()) / plot.size();
            points[2 * i] = f64::from(part.x.clamp(0.0, 1.0));
            points[2 * i + 1] = f64::from((-part.y).clamp(0.0, 1.0));
            moved = Some(points);
        }
        if r.drag_stopped() {
            // The last change is still part of the gesture.
            self.keyframes.curve_done = true;
        }
        let painter = ui.painter();
        painter.rect_filled(plot, 2.0, theme::LANE);
        let line = Stroke::new(1.0, theme::TEXT_DIM);
        for (end, handle) in ends.into_iter().zip(handles) {
            painter.line_segment([end, handle], line);
        }
        painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
            [ends[0], handles[0], handles[1], ends[1]],
            false,
            Color32::TRANSPARENT,
            Stroke::new(2.0, theme::ACCENT),
        ));
        for handle in handles {
            painter.circle(handle, 4.5, Color32::WHITE, line);
        }
        moved
    }

    fn end_curve_drag(&mut self) {
        self.keyframes.curve_done = false;
        if self.keyframes.curve_drag.take().is_some() {
            self.state.end_gesture("Changed keyframe");
        }
    }

    fn drag_key(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        body: Rect,
        (id, clip): (Owner, &dyn Animated),
        param: Param,
    ) {
        let Some(d) = &self.keyframes.drag else {
            return;
        };
        let Some(now) = response.interact_pointer_pos() else {
            return;
        };
        if d.key.clip != id || d.key.param != param {
            return;
        }
        ui.set_cursor_icon(egui::CursorIcon::Grabbing);
        let mut moved = now - d.from;
        // Shift changes only the time or only the value.
        if ui.input(|i| i.modifiers.shift) {
            if moved.x.abs() > moved.y.abs() {
                moved.y = 0.0;
            } else {
                moved.x = 0.0;
            }
        }
        let mut time = d.time;
        if moved.x != 0.0 {
            let by = Time::from_seconds(f64::from(moved.x / self.state.zoom));
            let t = clip.start_time() + d.time + by;
            let to_playhead = self.state.time_to_x(self.state.playhead) - self.state.time_to_x(t);
            let t = if self.snapping && to_playhead.abs() <= SNAP_PX {
                self.state.playhead
            } else {
                self.nearest_frame(t)
            };
            time = (t - clip.start_time()).max(Time::ZERO).min(clip.length());
        }
        let value = d.value - f64::from(moved.y) * value_per_px(body, d.range);
        let index = d.index;
        let gap = self.state.min_clip_length();
        let Some(clip) = self.state.project.animated_mut(id) else {
            return;
        };
        let before = clip.keyframes().of(param).get(index).copied();
        let linked = d.linked.iter();
        let value = linked.fold(value, |v, l| l.value.limit(param, v));
        clip.keyframes_mut()
            .move_key(param, index, time, value, gap);
        let after = clip.keyframes().of(param).get(index).copied();
        for (l, k) in d.linked.iter().zip(std::iter::repeat(after).flatten()) {
            clip.keyframes_mut()
                .move_key(l.param, l.index, k.time, l.value.with(k.value), gap);
            // Both stop where a neighbour of either is in the way.
            let linked = clip.keyframes().of(l.param).get(l.index).map(|k| k.time);
            if let Some(time) = linked.filter(|t| *t != k.time) {
                clip.keyframes_mut()
                    .move_key(param, index, time, k.value, gap);
            }
        }
        let after = clip.keyframes().of(param).get(index).copied();
        if let (Some(selected), Some(k)) = (&mut self.keyframes.selected, after) {
            selected.time = k.time;
        }
        if after != before {
            self.keyframes_changed(param);
        }
    }

    fn paint_keyframe_lane(&self, ui: &Ui, body: Rect, id: Owner, param: Param) {
        let Some(clip) = self.state.project.animated(id) else {
            return;
        };
        let painter = ui.painter_at(body.intersect(ui.clip_rect()));
        painter.rect_filled(body, 4.0, theme::LANE);
        let x_of = |t: Time| body.left() + self.state.time_to_x(t);
        let span = Rect::from_x_y_ranges(
            x_of(clip.start_time())..=x_of(clip.end_time()),
            body.y_range(),
        )
        .intersect(body);
        painter.rect_filled(span, 4.0, theme::ACTIVE_LANE);
        let dragged = self.keyframes.drag.as_ref();
        let range = dragged
            .filter(|d| d.key.clip == id && d.key.param == param)
            .map_or_else(|| value_range(clip, param), |d| d.range);
        let animated = clip.is_animated(param);
        let color = if animated {
            theme::ACCENT
        } else {
            theme::TEXT_DIM
        };
        let (from, to) = (span.left().max(body.left()), span.right().min(body.right()));
        if let Some(group) = colour_group(param) {
            let mut x = from;
            while x < to {
                let t = self.state.x_to_time(x - body.left());
                let [r, g, b, a] = colour_at(clip, group, t);
                let piece = egui::Rangef::new(x, (x + 2.0).min(to));
                let y = egui::Rangef::point(body.center().y).expand(8.0);
                let color = Color32::from_rgba_unmultiplied(r, g, b, a);
                painter.rect_filled(Rect::from_x_y_ranges(piece, y), 0.0, color);
                x += 2.0;
            }
        } else if from < to {
            let steps = ((to - from) / 2.0).ceil().max(1.0) as usize;
            let line = (0..=steps).map(|i| {
                let x = egui::lerp(from..=to, i as f32 / steps as f32);
                let t = self.state.x_to_time(x - body.left());
                Pos2::new(x, y_of(body, range, clip.value_at(param, t)))
            });
            painter.line(line.collect(), Stroke::new(1.5, color));
        }
        for k in clip.keyframes().of(param) {
            let key = Key {
                clip: id,
                param,
                time: k.time,
            };
            let Some(p) = self.key_pos(body, range, clip, k) else {
                continue;
            };
            let selected = self.keyframes.selected == Some(key);
            let fill = if selected {
                Color32::WHITE
            } else {
                theme::ACCENT
            };
            let edge = Stroke::new(1.0, theme::BG);
            if k.interpolation == Interpolation::Hold {
                let r = Rect::from_center_size(p, Vec2::splat(8.0));
                painter.rect(r, 0.0, fill, edge, StrokeKind::Outside);
            } else {
                painter.add(diamond(p, 5.5, fill, edge));
            }
        }
        if !animated {
            painter.text(
                Pos2::new(body.left() + 8.0, body.bottom() - 4.0),
                Align2::LEFT_BOTTOM,
                "Click the line to add a keyframe",
                FontId::proportional(10.0),
                theme::TEXT_DIM,
            );
        }
        let x = x_of(self.state.playhead);
        painter.vline(x, body.y_range(), Stroke::new(2.0, theme::PLAYHEAD));
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use egui::{Event, Modifiers, PointerButton, pos2};
    use framework_core::{Clip, ClipId};

    /// An image from 0 s on, selected, with the playhead at 1 s.
    fn app_with_image() -> (egui::Context, FrameworkApp, ClipId) {
        let (ctx, mut app) = app_with_project();
        let project = &mut app.state.project;
        let image = project.media[1].id;
        let mut tracks = project.tracks.iter_mut();
        let track = tracks.find(|t| t.clips.iter().any(|c| c.media == Some(image)));
        let track = track.unwrap();
        track.clips.retain(|c| c.media == Some(image));
        let clip = &mut track.clips[0];
        (clip.start, clip.duration) = (Time::ZERO, Time::from_seconds(4.0));
        let id = clip.id;
        app.state.selected_clips = vec![id];
        app.state.zoom = 100.0;
        app.state.playhead = Time::from_seconds(1.0);
        app.snapping = false;
        frame(&mut app, &ctx, vec![]);
        (ctx, app, id)
    }

    fn keys(app: &FrameworkApp, id: ClipId, param: Param) -> Vec<(f64, f64)> {
        let clip = app.state.project.clip(id).unwrap();
        let round = |v: f64| (v * 100.0).round() / 100.0;
        let keys = clip.keyframes.of(param).iter();
        keys.map(|k| (round(k.time.as_seconds()), round(k.value)))
            .collect()
    }

    fn icon_at(app: &FrameworkApp, param: Param) -> Pos2 {
        let mut icons = app.keyframes.icons.iter();
        icons.find(|i| i.0 == param).unwrap().1.center()
    }

    fn body(app: &FrameworkApp, param: Param) -> Rect {
        let mut bodies = app.keyframes.bodies.iter();
        bodies.find(|b| b.0 == param).unwrap().1
    }

    fn click_at(app: &mut FrameworkApp, ctx: &egui::Context, pos: Pos2) {
        frame(app, ctx, click(pos));
        // Long enough for the next click not to be a double-click.
        for _ in 0..30 {
            frame(app, ctx, vec![]);
        }
    }

    fn right_click(app: &mut FrameworkApp, ctx: &egui::Context, pos: Pos2) {
        let mut events = vec![Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        frame(app, ctx, events);
        frame(app, ctx, vec![]);
    }

    #[test]
    fn keyframes_are_added_moved_and_removed_in_a_lane() {
        let (ctx, mut app, id) = app_with_image();
        let param = Param::Opacity;
        let icon = icon_at(&app, param);
        click_at(&mut app, &ctx, icon);
        assert_eq!(app.keyframes.lanes, [(id.into(), param)]);
        assert_eq!(app.state.undo_depth(), 0, "opening a lane changes nothing");
        let body = body(&app, param);
        let line = body.top() + PAD;
        // On the line, then far below it, where a click only moves the playhead.
        click_at(&mut app, &ctx, pos2(body.left() + 100.0, line));
        assert_eq!(keys(&app, id, param), [(1.0, 1.0)]);
        click_at(
            &mut app,
            &ctx,
            pos2(body.left() + 300.0, body.bottom() - PAD),
        );
        assert_eq!(keys(&app, id, param).len(), 1);
        assert_eq!(app.state.playhead, Time::from_seconds(3.0));
        click_at(&mut app, &ctx, pos2(body.left() + 200.0, line));
        assert_eq!(app.state.undo_depth(), 2);
        // Dragged down to the bottom and to the right.
        let from = pos2(body.left() + 200.0, line);
        drag(
            &mut app,
            &ctx,
            from,
            pos2(body.left() + 300.0, body.bottom()),
        );
        frame(&mut app, &ctx, vec![]);
        assert_eq!(keys(&app, id, param), [(1.0, 1.0), (3.0, 0.0)]);
        assert_eq!(app.state.undo_depth(), 3);
        assert_eq!(app.state.status, "Changed keyframe");
        let clip = app.state.project.clip(id).unwrap();
        assert_eq!(clip.value_at(param, Time::from_seconds(2.0)), 0.5);
        assert_eq!(app.key_state(clip, param), KeyState::AtKeyframe);
        app.state.playhead = Time::from_seconds(2.0);
        let clip = app.state.project.clip(id).unwrap();
        assert_eq!(app.key_state(clip, param), KeyState::Animated);
        // The dragged keyframe is still selected: Delete removes it, not the clip.
        press(&mut app, &ctx, egui::Key::Delete);
        assert_eq!(keys(&app, id, param), [(1.0, 1.0)]);
        // Nothing is selected any more, so now it removes the clip and its lane.
        press(&mut app, &ctx, egui::Key::Delete);
        frame(&mut app, &ctx, vec![]);
        assert!(app.state.project.clip(id).is_none());
        assert!(app.keyframes.lanes.is_empty());
    }

    #[test]
    fn controls_change_the_keyframe_at_the_playhead() {
        let (ctx, mut app, id) = app_with_image();
        let act = |app: &mut FrameworkApp, param, action| {
            app.keyframe_action(&[id.into()], (id.into(), param), action);
        };
        act(&mut app, Param::X, IconAction::Add);
        app.state.playhead = Time::from_seconds(2.0);
        app.state.begin_gesture();
        // Playback goes on during a drag, which still changes one keyframe.
        for (playhead, x) in [(2.0, 0.1), (2.5, 0.2), (3.0, 0.5)] {
            app.state.playhead = Time::from_seconds(playhead);
            app.state.update_transforms(&[id], |t| t.x = x);
        }
        app.state.end_gesture("x");
        assert_eq!(keys(&app, id, Param::X), [(1.0, 0.0), (2.0, 0.5)]);
        assert!(!app.state.project.clip(id).unwrap().is_animated(Param::Y));
        // Width and height are locked together, then not.
        act(&mut app, Param::Width, IconAction::Add);
        assert_eq!(keys(&app, id, Param::Height), [(3.0, 1.0)]);
        act(&mut app, Param::Width, IconAction::Remove);
        assert_eq!(keys(&app, id, Param::Height), []);
        app.keep_proportions = false;
        act(&mut app, Param::Width, IconAction::Add);
        assert_eq!(keys(&app, id, Param::Height), []);
        act(&mut app, Param::Volume, IconAction::Add);
        app.state.set_clip_volume(&[id], -6.0);
        assert_eq!(keys(&app, id, Param::Volume), [(3.0, -6.0)]);
        for _ in 0..3 {
            frame(&mut app, &ctx, vec![]);
        }
        assert_eq!(app.keyframes.lanes.len(), 3);
        act(&mut app, Param::Volume, IconAction::ToggleLane);
        assert_eq!(app.keyframes.lanes.len(), 2);
        act(&mut app, Param::X, IconAction::RemoveAll);
        let clip = app.state.project.clip(id).unwrap();
        assert!(!clip.is_animated(Param::X));
        assert_eq!(clip.transform.x, 0.5);
        app.state.begin_gesture();
        assert!(app.state.reset_transform(id));
        app.state.end_gesture("reset");
        assert_eq!(keys(&app, id, Param::Width), []);
        assert!(!app.state.reset_transform(ClipId::new()));
        // Everything of the selected clips, then of all, as undo steps.
        for command in [
            crate::ui::TimelineCommand::RemoveKeyframes,
            crate::ui::TimelineCommand::RemoveKeyframesEverywhere,
        ] {
            app.timeline_command(command);
            assert!(app.state.project.clip(id).unwrap().keyframes.is_empty());
            app.timeline_command(command);
            assert_eq!(app.state.status, "There are no keyframes to remove");
            app.state.undo();
            assert!(
                app.state
                    .project
                    .clip(id)
                    .unwrap()
                    .is_animated(Param::Volume)
            );
        }
    }

    #[test]
    fn looking_at_values_between_keyframes_adds_none() {
        let (ctx, mut app, image) = app_with_image();
        let project = &app.state.project;
        let sound = project.media[2].id;
        let mut clips = project.tracks.iter().flat_map(|t| &t.clips);
        let sound = clips.find(|c| c.media == Some(sound)).unwrap().id;
        for id in [sound, image] {
            app.state.selected_clips = vec![id];
            let clip = app.state.project.clip_mut(id).unwrap();
            let end = clip.duration;
            for param in Param::TRANSFORM.into_iter().chain([Param::Volume]) {
                for (t, value) in [(Time::ZERO, 0.123_456), (end, 0.765_432)] {
                    clip.keyframes.set(param, t, value, Time::from_flicks(1));
                }
            }
            let before = app.state.project.clone();
            for part in [0.0, 0.3, 0.57, 1.0] {
                let clip = app.state.project.clip(id).unwrap();
                let by = clip.duration.as_seconds() * part;
                app.state.playhead = clip.start + Time::from_seconds(by);
                for pixels in [false, true] {
                    app.size_in_pixels = pixels;
                    frame(&mut app, &ctx, vec![]);
                    frame(&mut app, &ctx, vec![]);
                }
            }
            assert_eq!(app.state.project.tracks, before.tracks);
            assert_eq!(app.state.undo_depth(), 0);
        }
    }

    #[test]
    fn the_last_frame_of_a_clip_is_edited_where_it_is_shown() {
        let (_, mut app, id) = app_with_image();
        let rate = app.state.project.settings.frame_rate;
        let frame_at = |i| Time::from_frames(i, rate);
        let clip = app.state.project.clip_mut(id).unwrap();
        // Ends in the middle of frame 50.
        clip.duration = frame_at(50) + Time::from_flicks(rate.frame_duration().flicks() / 2);
        for (playhead, shown) in [(0, 0), (49, 49), (50, 50), (51, 50), (90, 50)] {
            app.state.playhead = frame_at(playhead);
            let clip = app.state.project.clip(id).unwrap();
            assert_eq!(app.state.edit_time(clip), frame_at(shown));
        }
        let clip = app.state.project.clip_mut(id).unwrap();
        clip.start = frame_at(95);
        let clip = app.state.project.clip(id).unwrap();
        assert_eq!(app.state.edit_time(clip), frame_at(95));
    }

    #[test]
    fn a_selected_keyframe_stays_selected_when_others_are_added() {
        let (ctx, mut app, id) = app_with_image();
        let param = Param::Opacity;
        app.keyframe_action(&[id.into()], (id.into(), param), IconAction::Add);
        frame(&mut app, &ctx, vec![]);
        let lane = body(&app, param);
        click_at(&mut app, &ctx, pos2(lane.left() + 100.0, lane.top() + PAD));
        app.state.playhead = Time::ZERO;
        app.state.begin_gesture();
        app.state.update_transforms(&[id], |t| t.opacity = 0.5);
        app.state.end_gesture("opacity");
        assert_eq!(keys(&app, id, param), [(0.0, 0.5), (1.0, 1.0)]);
        press(&mut app, &ctx, egui::Key::Delete);
        assert_eq!(keys(&app, id, param), [(0.0, 0.5)]);
    }

    #[test]
    fn width_and_height_locked_together_are_changed_together_in_a_lane() {
        let (ctx, mut app, id) = app_with_image();
        let (w, h) = (Param::Width, Param::Height);
        app.state.project.clip_mut(id).unwrap().transform.aspect = 0.5;
        app.keyframe_action(&[id.into()], (id.into(), w), IconAction::ToggleLane);
        frame(&mut app, &ctx, vec![]);
        let lane = body(&app, w);
        let range = value_range(app.state.project.clip(id).unwrap(), w);
        let on_line = pos2(lane.left() + 100.0, y_of(lane, range, 1.0));
        click_at(&mut app, &ctx, on_line);
        assert_eq!(keys(&app, id, w), [(1.0, 1.0)]);
        assert_eq!(keys(&app, id, h), [(1.0, 0.5)]);
        drag(&mut app, &ctx, on_line, on_line + vec2(100.0, -10.0));
        let clip = app.state.project.clip(id).unwrap();
        let (wide, high) = (clip.keyframes.of(w)[0], clip.keyframes.of(h)[0]);
        assert!(wide.value > 1.05);
        assert!((high.value / wide.value - 0.5).abs() < 1e-9);
        assert_eq!((wide.time, high.time), (Time::from_seconds(2.0), wide.time));
        assert_eq!(app.state.undo_depth(), 2);
        // Each can still be changed alone when they are not locked.
        app.keep_proportions = false;
        let range = value_range(clip, w);
        let key = pos2(lane.left() + 200.0, y_of(lane, range, wide.value));
        for _ in 0..30 {
            frame(&mut app, &ctx, vec![]);
        }
        drag(&mut app, &ctx, key, key + vec2(50.0, 0.0));
        let clip = app.state.project.clip(id).unwrap();
        assert_eq!(clip.keyframes.of(w)[0].time, Time::from_seconds(2.5));
        assert_eq!(clip.keyframes.of(h)[0], high);
        app.state.undo();
        app.keep_proportions = true;
        click_at(&mut app, &ctx, key);
        press(&mut app, &ctx, egui::Key::Delete);
        assert!(app.state.project.clip(id).unwrap().keyframes.is_empty());
    }

    #[test]
    fn width_and_height_locked_together_stop_together() {
        let (ctx, mut app, id) = app_with_image();
        let (w, h) = (Param::Width, Param::Height);
        let near = Time::from_flicks(1);
        let clip = app.state.project.clip_mut(id).unwrap();
        for (param, t, value) in [(w, 1.0, 1.0), (h, 1.0, 0.5), (h, 2.0, 0.5)] {
            let t = Time::from_seconds(t);
            clip.keyframes.set(param, t, value, near);
        }
        app.keyframe_action(&[id.into()], (id.into(), w), IconAction::ToggleLane);
        frame(&mut app, &ctx, vec![]);
        let lane = body(&app, w);
        let range = value_range(app.state.project.clip(id).unwrap(), w);
        let key = pos2(lane.left() + 100.0, y_of(lane, range, 1.0));
        // Past the second keyframe of the height, and far below its minimum.
        drag(&mut app, &ctx, key, key + vec2(200.0, 900.0));
        let clip = app.state.project.clip(id).unwrap();
        let (wide, high) = (clip.keyframes.of(w)[0], clip.keyframes.of(h)[0]);
        assert_eq!(wide.time, high.time);
        assert!(wide.time < Time::from_seconds(2.0) && wide.time > Time::from_seconds(1.9));
        assert!((high.value / wide.value - 0.5).abs() < 1e-9);
        assert_eq!(high.value, h.limits().0);
        assert_eq!(LinkedValue::Ratio(2.0).limit(w, 1e9), w.limits().1 / 2.0);
    }

    #[test]
    fn colours_and_gradient_lines_have_one_lane_each() {
        use framework_core::Generator;
        let (ctx, mut app, id) = app_with_image();
        let clip = app.state.project.clip_mut(id).unwrap();
        clip.media = None;
        clip.generator = Some(Generator::LINEAR_GRADIENT);
        frame(&mut app, &ctx, vec![]);
        for param in [Param::FromRed, Param::ToRed, Param::StartX] {
            let icon = icon_at(&app, param);
            click_at(&mut app, &ctx, icon);
        }
        let lane = body(&app, Param::FromRed);
        let line = lane.center().y;
        click_at(&mut app, &ctx, pos2(lane.left() + 100.0, line));
        for param in Param::FROM {
            assert_eq!(keys(&app, id, param).len(), 1, "{param:?}");
        }
        assert!(keys(&app, id, Param::ToRed).is_empty());
        // Edited at another time, the colour gets a second keyframe.
        app.state.playhead = Time::from_seconds(2.0);
        let black = |g: &mut Generator| g.set_from([0, 0, 0, 51]);
        assert!(app.state.update_generators(&[id], black));
        frame(&mut app, &ctx, vec![]);
        let clip = app.state.project.clip(id).unwrap();
        let text = |param, t| value_text(clip, param, Time::from_seconds(t));
        assert_eq!(text(Param::FromRed, 1.0), "#FF7A45");
        assert_eq!(text(Param::FromRed, 2.0), "#000000 20 %");
        assert_eq!(text(Param::StartX, 2.0), "50, 0 – 50, 100 %");
        // A drag changes the time of all channels and none of the values.
        let key = pos2(lane.left() + 200.0, line);
        drag(&mut app, &ctx, key, key + vec2(100.0, 20.0));
        assert_eq!(keys(&app, id, Param::FromRed), [(1.0, 255.0), (3.0, 0.0)]);
        assert_eq!(
            keys(&app, id, Param::FromAlpha),
            [(1.0, 255.0), (3.0, 51.0)]
        );
        assert!(app.delete_selected_keyframe());
        assert_eq!(keys(&app, id, Param::FromAlpha), [(1.0, 255.0)]);
        // A solid colour has no end colour and no line.
        let solid = |g: &mut Generator| *g = Generator::SOLID;
        app.state.update_generators(&[id], solid);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.keyframes.lanes, [(id.into(), Param::FromRed)]);
    }

    #[test]
    fn keyframe_menus() {
        let (ctx, mut app, id) = app_with_image();
        let param = Param::Rotation;
        // The entries of the icon's menu: add, then remove all.
        let icon = icon_at(&app, param);
        right_click(&mut app, &ctx, icon);
        click_at(&mut app, &ctx, icon + vec2(30.0, 20.0));
        assert_eq!(keys(&app, id, param), [(1.0, 0.0)]);
        assert_eq!(app.keyframes.lanes, [(id.into(), param)]);
        let lane = body(&app, param);
        let key = pos2(lane.left() + 100.0, lane.center().y);
        right_click(&mut app, &ctx, key);
        assert!(app.keyframes.menu.is_some());
        click_at(&mut app, &ctx, key + vec2(30.0, 90.0));
        let clip = app.state.project.clip(id).unwrap();
        let hold = clip.keyframes.of(param)[0].interpolation;
        assert_eq!(hold, Interpolation::Hold);
        right_click(&mut app, &ctx, key);
        click_at(&mut app, &ctx, key + vec2(30.0, 20.0));
        assert_eq!(keys(&app, id, param), []);
        assert!(!app.delete_selected_keyframe());
        // A double-click beside the line adds a keyframe with the value there.
        let beside = pos2(lane.left() + 200.0, lane.top() + PAD);
        frame(&mut app, &ctx, click(beside));
        frame(&mut app, &ctx, click(beside));
        assert_eq!(keys(&app, id, param), [(2.0, 15.0)]);
        // The wheel over a lane zooms and scrolls the timeline.
        let (zoom, scroll) = (app.state.zoom, app.state.scroll);
        let at = lane.center();
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerMoved(at), Event::Zoom(2.0)],
        );
        assert!(app.state.zoom > zoom);
        assert!(app.state.scroll > scroll);
    }

    #[test]
    fn custom_curves_are_edited_in_the_menu() {
        let (ctx, mut app, id) = app_with_image();
        let param = Param::Rotation;
        let near = Time::from_flicks(1);
        let clip = app.state.project.clip_mut(id).unwrap();
        clip.keyframes
            .set(param, Time::from_seconds(1.0), 0.0, near);
        let curve = Interpolation::Bezier([0.2, 0.2, 0.8, 0.8]);
        clip.keyframes.set_interpolation(param, 0, curve);
        app.keyframe_action(&[id.into()], (id.into(), param), IconAction::ToggleLane);
        // The lane of another setting must not end the drag.
        app.keyframe_action(
            &[id.into()],
            (id.into(), Param::Opacity),
            IconAction::ToggleLane,
        );
        frame(&mut app, &ctx, vec![]);
        let lane = body(&app, param);
        let key = pos2(lane.left() + 100.0, lane.center().y);
        right_click(&mut app, &ctx, key);
        let plot = app.keyframes.curve.unwrap();
        let at = |x: f32, y: f32| plot.left_bottom() + vec2(x, -y) * plot.size();
        let undo = app.state.undo_depth();
        drag(&mut app, &ctx, at(0.8, 0.8), at(0.5, 1.5));
        frame(&mut app, &ctx, vec![]);
        let clip = app.state.project.clip(id).unwrap();
        let Interpolation::Bezier(points) = clip.keyframes.of(param)[0].interpolation else {
            panic!("no custom curve any more");
        };
        assert_eq!(points[..2], [0.2, 0.2]);
        assert!((points[2] - 0.5).abs() < 0.01, "{points:?}");
        assert_eq!(points[3], 1.0);
        assert_eq!(app.state.undo_depth(), undo + 1);
        assert!(app.keyframes.curve_drag.is_none());
    }

    #[test]
    fn the_crop_is_edited_and_animated_in_the_inspector() {
        let (ctx, mut app, id) = app_with_image();
        let field = app.crop_rects[1].center();
        drag(&mut app, &ctx, field, field + vec2(80.0, 0.0));
        frame(&mut app, &ctx, vec![]);
        let top = |app: &FrameworkApp| app.state.project.clip(id).unwrap().crop.top;
        assert!(top(&app) > 0.05, "{}", top(&app));
        assert_eq!(app.state.status, "Changed crop");
        assert_eq!(app.state.undo_depth(), 1);
        let icon = icon_at(&app, Param::CropTop);
        click_at(&mut app, &ctx, icon);
        assert_eq!(app.keyframes.lanes, [(id.into(), Param::CropTop)]);
        assert_eq!(label(Param::CropTop), "Crop top");
        app.state.undo();
        assert_eq!(top(&app), 0.0);
    }

    #[test]
    fn values_and_ranges() {
        let mut clip = Clip::new(
            framework_core::MediaId::new(),
            Time::ZERO,
            Time::ZERO,
            Time::from_seconds(5.0),
        );
        assert_eq!(value_range(&clip, Param::Rotation), Some((-15.0, 15.0)));
        assert_eq!(value_range(&clip, Param::Opacity), Some((0.0, 1.0)));
        clip.keyframes
            .set(Param::X, Time::ZERO, -2.0, Time::from_flicks(1));
        clip.keyframes
            .set(Param::X, Time::from_seconds(1.0), 0.0, Time::from_flicks(1));
        assert_eq!(value_range(&clip, Param::X), Some((-2.0, 0.5)));
        assert_eq!(value_range(&clip, Param::FromRed), None);
        let text = |clip: &Clip, param| value_text(clip, param, Time::ZERO);
        assert_eq!(text(&clip, Param::X), "-200.0 %");
        clip.transform.rotation = 90.0;
        clip.gain_db = -6.0;
        assert_eq!(text(&clip, Param::Rotation), "90.0°");
        assert_eq!(text(&clip, Param::Volume), "-6.0 dB");
    }
}
