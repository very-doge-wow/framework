//! Effects in the editor: their list in the Effects browser tab, dropping
//! them onto clips and lanes, and the stack of effects in the inspector.

use super::{
    FrameworkApp, HEADER_WIDTH, INSPECTOR_WIDTH, SCROLL_BAR, clips_selected, parse_number, theme,
};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, vec2};
use framework_core::{
    Effect, EffectId, EffectKind, EffectParam, Owner, Param, TrackId, TrackKind, Unit,
};
use std::collections::HashMap;

/// Drag-and-drop payload of an effect from the Effects browser.
pub(super) struct EffectPayload(pub EffectKind);

#[derive(Default)]
pub(super) struct EffectUi {
    /// The lane whose effects are shown while no clip is selected.
    pub lane: Option<TrackId>,
    /// What each effect does to a sample picture.
    samples: HashMap<Option<EffectKind>, egui::TextureHandle>,
    /// Where the effects of the browser were drawn in the last frame.
    pub cards: Vec<(EffectKind, Rect)>,
    /// The controls of the inspector in the last frame.
    pub controls: Vec<(Param, Rect)>,
    buttons: Vec<(StackEdit, Rect)>,
    /// Scroll the inspector to the effect that was just added.
    reveal: bool,
}

/// A change of which effects there are.
#[derive(Debug, Clone, Copy, PartialEq)]
enum StackEdit {
    Add(EffectKind),
    Remove(EffectId),
    Move(EffectId, bool),
}

const SAMPLE: (usize, usize) = (112, 63);

/// A small landscape in front of a green screen.
fn sample_picture() -> Vec<u8> {
    let (w, h) = (SAMPLE.0 as f32, SAMPLE.1 as f32);
    let pixel = |i: usize| {
        let x = (i % SAMPLE.0) as f32 / w;
        let y = (i / SAMPLE.0) as f32 / h;
        let sun = (x - 0.72).hypot((y - 0.3) * h / w) < 0.09;
        let hill = 0.62 + 0.14 * (x * 7.0).sin() + 0.03 * (x * 31.0).sin();
        let near = 0.84 + 0.06 * (x * 5.0 + 2.0).cos();
        match (y > near, y > hill, sun) {
            (true, ..) => [38, 70, 58, 255],
            (_, true, _) => [196, 98, 66, 255],
            (.., true) => [255, 244, 200, 255],
            _ => [54, (150.0 + 60.0 * y) as u8, 92, 255],
        }
    };
    (0..SAMPLE.0 * SAMPLE.1).flat_map(pixel).collect()
}

/// An effect that is easy to see in a small picture.
fn sample_effect(kind: EffectKind) -> Effect {
    let mut effect = Effect::new(kind);
    for (param, value) in [
        (EffectParam::BlurRadius, 0.04),
        (EffectParam::SharpenAmount, 2.5),
        (EffectParam::SharpenRadius, 0.02),
        (EffectParam::PixelSize, 0.1),
        (EffectParam::VignetteAmount, 1.0),
        (EffectParam::VignetteSize, 0.3),
        (EffectParam::GrainAmount, 0.6),
        (EffectParam::KeyHue, 140.0),
    ] {
        effect.set(param, value);
    }
    effect
}

impl FrameworkApp {
    fn effect_sample(&mut self, ctx: &egui::Context, kind: Option<EffectKind>) -> egui::TextureId {
        let sample = self.effects.samples.entry(kind).or_insert_with(|| {
            let mut rgba = sample_picture();
            if let Some(kind) = kind {
                framework_media::preview_effects(&[sample_effect(kind)], &mut rgba, SAMPLE.0);
            }
            let image = egui::ColorImage::from_rgba_unmultiplied(SAMPLE.into(), &rgba);
            ctx.load_texture("effect", image, egui::TextureOptions::LINEAR)
        });
        sample.id()
    }

    /// Effects to drag onto a clip or a lane, or double-click to add to the
    /// selected clips.
    pub(super) fn effects_browser(&mut self, ui: &mut egui::Ui) {
        self.effects.cards.clear();
        let mut add = None;
        egui::CollapsingHeader::new(egui::RichText::new("Effects").strong())
            .id_salt("effects-section")
            .default_open(true)
            .show(ui, |ui| {
                let hint = "Drag onto a clip, or onto the header of a lane for all its clips. \
                            Double-click to add to the selected clips.";
                let hint = egui::RichText::new(hint).small().color(theme::TEXT_DIM);
                ui.label(hint);
                ui.add_space(4.0);
                let gap = ui.spacing().item_spacing.x;
                let width = ((ui.available_width() - gap) / 2.0).floor().max(60.0);
                let thumb = Vec2::new(width, (width * 9.0 / 16.0).round());
                ui.horizontal_wrapped(|ui| {
                    for kind in EffectKind::ALL {
                        if self.effect_card(ui, kind, thumb) {
                            add = Some(kind);
                        }
                    }
                });
            });
        if let Some(kind) = add {
            let owners = self.effect_owners();
            if owners.is_empty() {
                self.state.status = "Select a clip to add an effect to".into();
            } else {
                self.edit_effects(&owners, StackEdit::Add(kind));
            }
        }
    }

    /// Returns whether it was double-clicked.
    fn effect_card(&mut self, ui: &mut egui::Ui, kind: EffectKind, thumb: Vec2) -> bool {
        let (rect, response) =
            ui.allocate_exact_size(thumb + vec2(0.0, 16.0), Sense::click_and_drag());
        self.effects.cards.push((kind, rect));
        if !ui.is_rect_visible(rect) {
            return false;
        }
        let response = response.on_hover_text(kind.label());
        // The picture without the effect while the pointer is on it.
        let shown = (!response.hovered()).then_some(kind);
        let sample = self.effect_sample(ui.ctx(), shown);
        let preview = Rect::from_min_size(rect.min, thumb);
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        ui.painter().rect_filled(preview, 3.0, theme::BG);
        ui.painter().image(sample, preview, uv, Color32::WHITE);
        let stroke = if response.hovered() {
            Stroke::new(1.5, theme::ACCENT)
        } else {
            Stroke::new(1.0, Color32::from_gray(70))
        };
        let painter = ui.painter();
        painter.rect_stroke(preview, 3.0, stroke, StrokeKind::Inside);
        painter.text(
            Pos2::new(rect.center().x, rect.bottom() - 7.0),
            Align2::CENTER_CENTER,
            kind.label(),
            FontId::proportional(11.0),
            ui.visuals().text_color(),
        );
        response.dnd_set_drag_payload(EffectPayload(kind));
        if response.dragged()
            && let Some(pos) = ui.ctx().pointer_latest_pos()
        {
            let sample = self.effect_sample(ui.ctx(), Some(kind));
            let id = ui.scope_id().with("effect-drag");
            let layer = egui::LayerId::new(egui::Order::Tooltip, id);
            let ghost = Rect::from_min_size(pos + vec2(12.0, 8.0), thumb * 0.6);
            ui.ctx()
                .layer_painter(layer)
                .image(sample, ghost, uv, Color32::WHITE);
        }
        response.double_clicked()
    }

    /// Adds an effect that is dropped on a clip or the header of a lane.
    pub(super) fn effect_drop(&mut self, ui: &egui::Ui, rect: Rect, lanes: &[(TrackId, Rect)]) {
        let Some(payload) = egui::DragAndDrop::payload::<EffectPayload>(ui.ctx()) else {
            return;
        };
        let pos = ui.ctx().pointer_latest_pos();
        let Some(pos) = pos.filter(|p| rect.contains(*p)) else {
            return;
        };
        let project = &self.state.project;
        let video = |id: TrackId| {
            project
                .track(id)
                .is_some_and(|t| t.kind == TrackKind::Video)
        };
        let mut lanes = lanes.iter().filter(|(id, _)| video(*id));
        let Some((track, lane)) = lanes.find(|(_, l)| l.y_range().contains(pos.y)) else {
            return;
        };
        let target = if pos.x < rect.left() + HEADER_WIDTH {
            Some((Owner::Lane(*track), *lane))
        } else {
            let mut clips = self.clip_rects.iter();
            let clip = clips.find(|(_, r)| r.contains(pos));
            clip.map(|(id, r)| (Owner::Clip(*id), *r))
        };
        let Some((owner, area)) = target else {
            return;
        };
        let layer = egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("effect-drop"));
        ui.ctx()
            .layer_painter(layer)
            .with_clip_rect(rect)
            .rect_stroke(
                area,
                4.0,
                Stroke::new(2.0, theme::ACCENT),
                StrokeKind::Inside,
            );
        if ui.input(|i| i.pointer.any_released()) {
            egui::DragAndDrop::clear_payload(ui.ctx());
            self.end_inspector_gesture();
            match owner {
                Owner::Clip(id) => self.state.select_clip(id, false),
                Owner::Lane(id) => self.show_lane_effects(id),
            }
            self.edit_effects(&[owner], StackEdit::Add(payload.0));
        }
    }

    pub(super) fn show_lane_effects(&mut self, lane: TrackId) {
        self.end_inspector_gesture();
        self.state.selected_clips.clear();
        self.state.selected_transition = None;
        self.effects.lane = Some(lane);
    }

    /// What the effects in the inspector belong to.
    fn effect_owners(&self) -> Vec<Owner> {
        let clips = self.state.selected_visuals();
        match self.effects.lane {
            Some(lane) if self.state.selected_clips.is_empty() => vec![Owner::Lane(lane)],
            _ => clips.into_iter().map(Owner::Clip).collect(),
        }
    }

    fn edit_effects(&mut self, owners: &[Owner], edit: StackEdit) {
        self.end_inspector_gesture();
        match edit {
            StackEdit::Add(kind) => {
                self.state.add_effect(owners, kind);
                self.effects.reveal = true;
            }
            StackEdit::Remove(id) => self.state.remove_effect(owners, id),
            StackEdit::Move(id, up) => self.state.move_effect(owners, id, up),
        }
        self.touch();
    }

    /// The inspector for the effects of a lane. `false` when none is shown.
    pub(super) fn lane_inspector(&mut self, ui: &mut egui::Ui) -> bool {
        if !self.state.selected_clips.is_empty() {
            self.effects.lane = None;
        }
        let lane = self
            .effects
            .lane
            .and_then(|id| self.state.project.track(id));
        let Some(name) = lane.map(|t| t.name.clone()) else {
            self.effects.lane = None;
            return false;
        };
        let mut active = false;
        egui::Panel::right("inspector")
            .resizable(false)
            .exact_size(INSPECTOR_WIDTH)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width() - SCROLL_BAR);
                        ui.add_space(6.0);
                        clips_selected(ui, &format!("Lane {name}"), 1);
                        ui.label(
                            egui::RichText::new("Applied to every clip on this lane.")
                                .small()
                                .color(theme::TEXT_DIM),
                        );
                        active = self.effect_controls(ui);
                    });
            });
        if !active {
            self.end_inspector_gesture();
        }
        true
    }

    /// The stack of effects of the selected clips or the shown lane. Returns
    /// whether a control is still being worked with.
    pub(super) fn effect_controls(&mut self, ui: &mut egui::Ui) -> bool {
        self.effects.controls.clear();
        self.effects.buttons.clear();
        let owners = self.effect_owners();
        let first = owners.first().and_then(|o| self.state.project.animated(*o));
        let Some(first) = first.map(|o| o.snapshot()) else {
            return false;
        };
        let at = self.state.edit_time(&*first);
        let mut edit = None;
        let mut values = Vec::new();
        let mut active = false;
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Effects").strong().size(15.0));
            ui.menu_button("+ Add", |ui| {
                for kind in EffectKind::ALL {
                    if ui.button(kind.label()).clicked() {
                        edit = Some(StackEdit::Add(kind));
                        ui.close();
                    }
                }
            });
        });
        ui.add_space(4.0);
        let count = first.effects().len();
        for (i, effect) in first.effects().iter().enumerate() {
            let value = |param| first.value_at(param, at);
            egui::Frame::new()
                .fill(theme::LANE)
                .corner_radius(4.0)
                .inner_margin(6.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    self.effect_header(
                        ui,
                        &owners,
                        effect,
                        (i, count),
                        &value,
                        &mut edit,
                        &mut values,
                    );
                    egui::Grid::new(("effect", effect.id))
                        .num_columns(2)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            for param in effect.params().skip(1) {
                                ui.horizontal(|ui| {
                                    self.keyframe_icon(ui, &owners, param);
                                    ui.label(super::keyframes::label(param));
                                });
                                let (r, new) = effect_control(ui, param, value(param));
                                active |= r.dragged() || r.has_focus();
                                self.effects.controls.push((param, r.rect));
                                values.extend(new.map(|v| (param, v)));
                                ui.end_row();
                            }
                        });
                });
            ui.add_space(4.0);
        }
        if std::mem::take(&mut self.effects.reveal) {
            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
        }
        if let Some(edit) = edit {
            self.edit_effects(&owners, edit);
        } else if !values.is_empty() && self.canvas_drag.is_none() && self.line_drag.is_none() {
            self.state.begin_gesture();
            self.inspector_gesture = true;
            self.effect_gesture = true;
            for (param, value) in values {
                if self.state.set_value(&owners, param, value) {
                    self.touch();
                }
            }
        }
        active
    }

    #[allow(clippy::too_many_arguments)]
    fn effect_header(
        &mut self,
        ui: &mut egui::Ui,
        owners: &[Owner],
        effect: &Effect,
        (index, count): (usize, usize),
        value: &dyn Fn(Param) -> f64,
        edit: &mut Option<StackEdit>,
        values: &mut Vec<(Param, f64)>,
    ) {
        let enabled = Param::Effect(effect.id, EffectParam::Enabled);
        ui.horizontal(|ui| {
            self.keyframe_icon(ui, owners, enabled);
            let mut on = value(enabled) >= 0.5;
            let name = egui::RichText::new(effect.kind.label()).strong();
            let r = ui
                .checkbox(&mut on, name)
                .on_hover_text("Switch this effect on or off");
            self.effects.controls.push((enabled, r.rect));
            if r.changed() {
                values.push((enabled, f64::from(u8::from(on))));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let id = effect.id;
                for (tip, possible, change) in [
                    ("Remove this effect", true, StackEdit::Remove(id)),
                    ("Apply later", index + 1 < count, StackEdit::Move(id, false)),
                    ("Apply earlier", index > 0, StackEdit::Move(id, true)),
                ] {
                    let r = stack_button(ui, change, possible).on_hover_text(tip);
                    self.effects.buttons.push((change, r.rect));
                    if r.clicked() {
                        *edit = Some(change);
                    }
                }
            });
        });
    }
}

fn stack_button(ui: &mut egui::Ui, change: StackEdit, possible: bool) -> egui::Response {
    let sense = if possible {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(16.0, 18.0), sense);
    let color = match possible {
        true if response.hovered() => Color32::WHITE,
        true => theme::TEXT_DIM,
        false => theme::TEXT_DIM.gamma_multiply(0.3),
    };
    let lines: &[&[(f32, f32)]] = match change {
        StackEdit::Move(_, true) => &[&[(-4.0, 2.5), (0.0, -2.5), (4.0, 2.5)]],
        StackEdit::Move(_, false) => &[&[(-4.0, -2.5), (0.0, 2.5), (4.0, -2.5)]],
        _ => &[&[(-3.5, -3.5), (3.5, 3.5)], &[(-3.5, 3.5), (3.5, -3.5)]],
    };
    for line in lines {
        let points = line.iter().map(|(x, y)| rect.center() + vec2(*x, *y));
        ui.painter().line(points.collect(), Stroke::new(1.5, color));
    }
    response
}

/// The control for a setting and its new value when it was changed.
fn effect_control(ui: &mut egui::Ui, param: Param, value: f64) -> (egui::Response, Option<f64>) {
    let Param::Effect(_, own) = param else {
        return (ui.label(""), None);
    };
    let spec = own.spec();
    if spec.unit == Unit::Toggle {
        let mut on = value >= 0.5;
        let r = ui.checkbox(&mut on, "");
        let new = r.changed().then_some(f64::from(u8::from(on)));
        return (r, new);
    }
    let (scale, suffix) = match spec.unit {
        Unit::Degrees => (1.0, "°"),
        _ => (100.0, " %"),
    };
    let decimals = if (spec.max - spec.min) * scale <= 20.0 {
        2
    } else {
        1
    };
    // Rounded like the slider does, which must not count as an edit.
    let digits = 10_f64.powi(decimals as i32);
    let shown = (value * scale * digits).round() / digits;
    let mut new = shown;
    ui.spacing_mut().slider_width = 70.0;
    let r = ui.add(
        egui::Slider::new(&mut new, spec.min * scale..=spec.max * scale)
            .fixed_decimals(decimals)
            .custom_parser(move |text| parse_number(text, shown, decimals))
            .suffix(suffix),
    );
    let new = (new != shown).then_some(new / scale);
    (r, new)
}

/// Marks a clip with effects on the timeline.
pub(super) fn paint_clip_badge(painter: &egui::Painter, clip: Rect) {
    if clip.width() > 40.0 {
        painter.text(
            // Beside the marker for keyframes.
            clip.right_bottom() + vec2(-19.0, -2.0),
            Align2::RIGHT_BOTTOM,
            "fx",
            FontId::proportional(10.0),
            Color32::WHITE,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::BrowserTab;
    use super::super::tests::*;
    use super::*;
    use framework_core::{ClipId, Time};

    /// The app with its first video clip selected.
    fn app_with_clip() -> (egui::Context, FrameworkApp, ClipId) {
        let (ctx, mut app) = app_with_project();
        let id = app.state.project.tracks[0].clips[0].id;
        app.state.selected_clips = vec![id];
        app.browser_tab = BrowserTab::Effects;
        frame(&mut app, &ctx, vec![]);
        (ctx, app, id)
    }

    fn kinds(app: &FrameworkApp, owner: Owner) -> Vec<EffectKind> {
        let of = app.state.project.animated(owner).unwrap();
        of.effects().iter().map(|e| e.kind).collect()
    }

    /// Until scrolling has ended and the next click is not a double-click.
    fn settle(app: &mut FrameworkApp, ctx: &egui::Context) {
        for _ in 0..40 {
            frame(app, ctx, vec![]);
        }
    }

    fn click_at(app: &mut FrameworkApp, ctx: &egui::Context, pos: Pos2) {
        frame(app, ctx, click(pos));
        settle(app, ctx);
    }

    fn button(app: &FrameworkApp, edit: StackEdit) -> Pos2 {
        let mut buttons = app.effects.buttons.iter();
        buttons.find(|b| b.0 == edit).unwrap().1.center()
    }

    fn control(app: &FrameworkApp, param: Param) -> Rect {
        let mut controls = app.effects.controls.iter();
        controls.find(|c| c.0 == param).unwrap().1
    }

    #[test]
    fn effects_are_added_ordered_edited_and_removed_in_the_inspector() {
        let (ctx, mut app, id) = app_with_clip();
        let owner = Owner::Clip(id);
        let card = app.effects.cards[0].1.center();
        frame(&mut app, &ctx, [click(card), click(card)].concat());
        assert_eq!(kinds(&app, owner), [EffectKind::Blur]);
        assert_eq!(app.state.status, "Added Blur");
        app.edit_effects(&[owner], StackEdit::Add(EffectKind::Mirror));
        settle(&mut app, &ctx);
        let blur = app.state.project.clip(id).unwrap().effects[0].id;
        let later = button(&app, StackEdit::Move(blur, false));
        click_at(&mut app, &ctx, later);
        assert_eq!(kinds(&app, owner), [EffectKind::Mirror, EffectKind::Blur]);
        // Dragging the slider is one undo step.
        let steps = app.state.undo_depth();
        let radius = Param::Effect(blur, EffectParam::BlurRadius);
        let slider = control(&app, radius).left_center() + vec2(8.0, 0.0);
        drag(&mut app, &ctx, slider, slider + vec2(30.0, 0.0));
        frame(&mut app, &ctx, vec![]);
        let get = |app: &FrameworkApp, param| {
            let clip = app.state.project.clip(id).unwrap();
            framework_core::Animated::value_at(clip, param, Time::ZERO)
        };
        assert!(get(&app, radius) > 0.05, "{}", get(&app, radius));
        assert_eq!(app.state.undo_depth(), steps + 1);
        assert_eq!(app.state.status, "Changed effect");
        // Switched off, then removed.
        let on = Param::Effect(blur, EffectParam::Enabled);
        let checkbox = control(&app, on).left_center() + vec2(8.0, 0.0);
        click_at(&mut app, &ctx, checkbox);
        assert_eq!(get(&app, on), 0.0);
        let remove = button(&app, StackEdit::Remove(blur));
        click_at(&mut app, &ctx, remove);
        assert_eq!(kinds(&app, owner), [EffectKind::Mirror]);
        let mirror = app.state.project.clip(id).unwrap().effects[0].id;
        let vertical = Param::Effect(mirror, EffectParam::MirrorVertical);
        let checkbox = control(&app, vertical).center();
        click_at(&mut app, &ctx, checkbox);
        assert_eq!(get(&app, vertical), 1.0);
    }

    #[test]
    fn selected_clips_share_the_settings_of_an_effect() {
        let (ctx, mut app, id) = app_with_clip();
        let mut clips = app.state.project.tracks.iter().flat_map(|t| &t.clips);
        let other =
            clips.find(|c| c.id != id && c.media != app.state.project.clip(id).unwrap().media);
        let other = other.unwrap().id;
        let owners = [Owner::Clip(id), Owner::Clip(other)];
        app.edit_effects(&owners[..1], StackEdit::Add(EffectKind::Grain));
        app.edit_effects(&owners, StackEdit::Add(EffectKind::Blur));
        let own = app.state.project.clip(id).unwrap().effects[0].id;
        let amount = Param::Effect(own, EffectParam::GrainAmount);
        assert!(app.state.set_value(&owners, amount, 1.0));
        assert!(!app.state.set_value(&owners[1..], amount, 0.5));
        frame(&mut app, &ctx, vec![]);
        app.state.add_keyframes(&owners, &[amount]);
        assert!(app.state.project.clip(other).unwrap().keyframes.is_empty());
    }

    #[test]
    fn effects_are_dropped_on_clips_and_lanes() {
        let (ctx, mut app, id) = app_with_clip();
        let release = |app: &mut FrameworkApp, ctx: &egui::Context, pos: Pos2| {
            frame(app, ctx, vec![egui::Event::PointerMoved(pos)]);
            egui::DragAndDrop::set_payload(ctx, EffectPayload(EffectKind::Vignette));
            let pressed = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, ctx, vec![pressed(true)]);
            egui::DragAndDrop::set_payload(ctx, EffectPayload(EffectKind::Vignette));
            frame(app, ctx, vec![pressed(false)]);
            egui::DragAndDrop::clear_payload(ctx);
            frame(app, ctx, vec![]);
        };
        let clip = app.clip_rects.iter().find(|c| c.0 == id).unwrap().1;
        release(&mut app, &ctx, clip.center());
        assert_eq!(kinds(&app, Owner::Clip(id)), [EffectKind::Vignette]);
        let lane = app.state.project.tracks[0].id;
        let header = app.lane_rects.iter().find(|l| l.0 == lane).unwrap().1;
        release(&mut app, &ctx, header.center() + vec2(20.0, -8.0));
        assert_eq!(kinds(&app, Owner::Lane(lane)), [EffectKind::Vignette]);
        assert_eq!(app.effects.lane, Some(lane));
        assert!(app.state.selected_clips.is_empty());
        // Only showing a value that is not round changes nothing.
        let steps = app.state.undo_depth();
        let size = app.state.project.tracks[0].effects[0].id;
        let size = Param::Effect(size, EffectParam::VignetteSize);
        let third = 1.0 / 3.0;
        app.state.set_value(&[Owner::Lane(lane)], size, third);
        settle(&mut app, &ctx);
        let effect = &app.state.project.tracks[0].effects[0];
        assert_eq!(effect.get(EffectParam::VignetteSize), third);
        assert_eq!(app.state.undo_depth(), steps);
        // Its settings have keyframes, too.
        let effect = app.state.project.tracks[0].effects[0].id;
        let amount = Param::Effect(effect, EffectParam::VignetteAmount);
        assert!(app.effects.controls.iter().any(|c| c.0 == amount));
        app.state.add_keyframes(&[Owner::Lane(lane)], &[amount]);
        assert_eq!(app.state.project.tracks[0].keyframes.of(amount).len(), 1);
        app.state.remove_all_keyframes(true);
        assert!(app.state.project.tracks[0].keyframes.is_empty());
        // Selecting a clip shows that one again.
        app.state.selected_clips = vec![id];
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.effects.lane, None);
        // The button in the header goes back to the lane.
        let fx = FrameworkApp::lane_effects(header).center();
        click_at(&mut app, &ctx, fx);
        assert_eq!(app.effects.lane, Some(lane));
    }

    #[test]
    fn effect_lanes_open_for_clips_and_lanes() {
        let (ctx, mut app, id) = app_with_clip();
        let lane = app.state.project.tracks[0].id;
        for owner in [Owner::Clip(id), Owner::Lane(lane)] {
            app.edit_effects(&[owner], StackEdit::Add(EffectKind::ChromaKey));
            if owner == Owner::Lane(lane) {
                app.show_lane_effects(lane);
            }
            settle(&mut app, &ctx);
            let effect = app.state.project.animated(owner).unwrap().effects()[0].id;
            for own in [EffectParam::Enabled, EffectParam::KeyHue] {
                let param = Param::Effect(effect, own);
                let icon = app.keyframes.icons.iter().find(|i| i.0 == param);
                let icon = icon.unwrap().1.center();
                click_at(&mut app, &ctx, icon);
            }
        }
        assert_eq!(app.keyframes.open_lanes(), 4);
        // Removing the effect closes its lanes.
        let effect = app.state.project.tracks[0].effects[0].id;
        app.edit_effects(&[Owner::Lane(lane)], StackEdit::Remove(effect));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.keyframes.open_lanes(), 2);
    }
}
