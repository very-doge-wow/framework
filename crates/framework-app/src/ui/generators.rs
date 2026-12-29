//! Generators in the editor: the Generators browser tab, dropping them onto
//! the timeline, and their controls in the inspector.

use super::{FrameworkApp, HEADER_WIDTH, PLANNED_GENERATORS, TimelineCommand, planned_list, theme};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use framework_core::{Generator, GeneratorCategory, GeneratorType, Param, Rgba, Time, TrackId};

/// Drag-and-drop payload of a generator from the Generators browser.
pub(super) struct GeneratorPayload(pub GeneratorType);

/// One change made in the inspector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum GeneratorEdit {
    Type(GeneratorType),
    From(Rgba),
    To(Rgba),
    /// Turns the gradient line to this many degrees.
    Angle(f64),
    /// Stretches the gradient line over the whole picture.
    FitLine,
}

impl GeneratorEdit {
    /// `size` is the project's picture size, which angles are measured on.
    pub(super) fn apply(self, generator: &mut Generator, size: (u32, u32)) {
        match self {
            Self::Type(t) => *generator = generator.converted(t),
            Self::From(c) => generator.set_from(c),
            Self::To(c) => generator.set_to(c),
            Self::Angle(a) => generator.set_angle(a, size),
            Self::FitLine => generator.fit_line(size),
        }
    }
}

fn colour32(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// Paints what a generator looks like into `rect`.
pub(super) fn paint_swatch(painter: &egui::Painter, rect: Rect, generator: &Generator) {
    const COLS: u32 = 24;
    const ROWS: u32 = 12;
    const PICTURE: (u32, u32) = (240, 120);
    let mut mesh = egui::Mesh::default();
    for j in 0..=ROWS {
        for i in 0..=COLS {
            let (u, v) = (i as f32 / COLS as f32, j as f32 / ROWS as f32);
            let x = (u * (PICTURE.0 - 1) as f32) as u32;
            let y = (v * (PICTURE.1 - 1) as f32) as u32;
            let pos = rect.min + rect.size() * Vec2::new(u, v);
            mesh.colored_vertex(pos, colour32(generator.pixel(x, y, PICTURE.0, PICTURE.1)));
        }
    }
    for j in 0..ROWS {
        for i in 0..COLS {
            let a = j * (COLS + 1) + i;
            let b = a + COLS + 1;
            mesh.add_triangle(a, a + 1, b + 1);
            mesh.add_triangle(a, b + 1, b);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// A strip along the bottom of a generator clip showing its colours.
pub(super) fn paint_clip_band(
    painter: &egui::Painter,
    clip: Rect,
    generator: &Generator,
    active: bool,
) {
    let band = Rect::from_min_max(
        Pos2::new(clip.left() + 2.0, clip.bottom() - 7.0),
        Pos2::new(clip.right() - 2.0, clip.bottom() - 2.0),
    );
    let colour = |c: Rgba| {
        let c = colour32(c);
        if active { c } else { c.gamma_multiply(0.4) }
    };
    let from = colour(generator.primary_colour());
    let to = generator.end_colour().map_or(from, colour);
    let mut mesh = egui::Mesh::default();
    for (pos, c) in [
        (band.left_top(), from),
        (band.right_top(), to),
        (band.right_bottom(), to),
        (band.left_bottom(), from),
    ] {
        mesh.colored_vertex(pos, c);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// The inspector section for one generator. Returns the edit made this
/// frame and whether a control is still being worked with (a drag, a focused
/// field or an open colour picker), so the caller can group the edits.
pub(super) fn controls(
    ui: &mut egui::Ui,
    current: &Generator,
    size: (u32, u32),
    line_editable: bool,
    drawing_line: &mut bool,
    rects: &mut Vec<Rect>,
    mut keyframe_icon: impl FnMut(&mut egui::Ui, Param),
) -> (Option<GeneratorEdit>, bool) {
    let mut label = |ui: &mut egui::Ui, param: Param, text: &str| {
        ui.horizontal(|ui| {
            keyframe_icon(ui, param);
            ui.label(text);
        });
    };
    let mut edit = None;
    let mut active = ui.ctx().any_popup_open();
    ui.add_space(10.0);
    ui.label(egui::RichText::new("Generator").strong().size(15.0));
    ui.add_space(4.0);
    egui::Grid::new("generator")
        .num_columns(2)
        .spacing([12.0, 8.0])
        .show(ui, |ui| {
            let kind = current.generator_type();
            let mut chosen = kind;
            ui.label("Type");
            let combo = egui::ComboBox::from_id_salt("generator-type")
                .selected_text(kind.label())
                .show_ui(ui, |ui| {
                    for t in GeneratorType::ALL {
                        ui.selectable_value(&mut chosen, t, t.label());
                    }
                });
            rects.push(combo.response.rect);
            if chosen != kind {
                edit = Some(GeneratorEdit::Type(chosen));
            }
            ui.end_row();

            let gradient = current.end_colour().is_some();
            let name = if gradient { "From" } else { "Colour" };
            label(ui, Param::FromRed, name);
            let mut from = current.primary_colour();
            let r = ui.color_edit_button_srgba_unmultiplied(&mut from);
            active |= r.dragged() || r.has_focus();
            rects.push(r.rect);
            // The picker rounds translucent colours without being used.
            if r.changed() {
                edit = Some(GeneratorEdit::From(from));
            }
            ui.end_row();

            if let Some(end) = current.end_colour() {
                label(ui, Param::ToRed, "To");
                let mut to = end;
                let r = ui.color_edit_button_srgba_unmultiplied(&mut to);
                active |= r.dragged() || r.has_focus();
                rects.push(r.rect);
                if r.changed() {
                    edit = Some(GeneratorEdit::To(to));
                }
                ui.end_row();
            }

            if kind == GeneratorType::Linear {
                ui.label("Angle");
                let shown = current.angle(size);
                let mut angle = shown;
                let r = ui.add(
                    egui::DragValue::new(&mut angle)
                        .custom_parser(|text| super::parse_number(text, shown, 1))
                        .range(-360.0..=360.0)
                        .speed(0.5)
                        .fixed_decimals(1)
                        .suffix("°"),
                );
                active |= r.dragged() || r.has_focus();
                rects.push(r.rect);
                if angle != shown {
                    edit = Some(GeneratorEdit::Angle(angle));
                }
                ui.end_row();

                label(ui, Param::StartX, "Line");
                ui.horizontal(|ui| {
                    let r = ui
                        .button("Fit")
                        .on_hover_text("Stretch the line over the whole picture");
                    rects.push(r.rect);
                    if r.clicked() {
                        edit = Some(GeneratorEdit::FitLine);
                    }
                    let r = ui
                        .add_enabled(
                            line_editable,
                            egui::Button::selectable(*drawing_line, "Draw"),
                        )
                        .on_hover_text("Drag in the preview to draw the line (Esc cancels)");
                    rects.push(r.rect);
                    if r.clicked() {
                        *drawing_line = !*drawing_line;
                    }
                });
                ui.end_row();
            }
        });
    (edit, active)
}

impl FrameworkApp {
    /// Generators to drag onto the timeline, or double-click to add at the
    /// playhead, in a collapsible section per category. Kinds that are still
    /// planned have a section of their own, so the list does not move when
    /// they arrive.
    pub(super) fn generators_browser(&mut self, ui: &mut egui::Ui) {
        let mut add = None;
        self.generator_sections.clear();
        self.generator_cards.clear();
        egui::ScrollArea::vertical()
            .id_salt("generators-scroll")
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(
                        "Drag onto the timeline, or double-click to add at the playhead.",
                    )
                    .small()
                    .color(theme::TEXT_DIM),
                );
                ui.add_space(4.0);
                for category in GeneratorCategory::ALL {
                    let section = egui::CollapsingHeader::new(category.label())
                        .id_salt(("generator-section", category.label()))
                        .default_open(true)
                        .show(ui, |ui| {
                            add = add.or(generator_thumbnails(
                                ui,
                                category,
                                &mut self.generator_cards,
                            ));
                        });
                    self.generator_sections
                        .push((category.label(), section.header_response.rect));
                }
                let planned = egui::CollapsingHeader::new("Titles")
                    .id_salt(("generator-section", "Titles"))
                    .default_open(false)
                    .show(ui, |ui| planned_list(ui, PLANNED_GENERATORS));
                self.generator_sections
                    .push(("Titles", planned.header_response.rect));
            });
        if let Some(i) = add {
            self.timeline_command(TimelineCommand::AddGenerator(i));
        }
    }

    /// Shows where a generator dragged over the timeline would land and
    /// places it when released: on the video lane under the pointer, or on an
    /// empty lane when dropped elsewhere.
    pub(super) fn generator_drop(&mut self, ui: &egui::Ui, rect: Rect, lanes: &[(TrackId, Rect)]) {
        let Some(payload) = egui::DragAndDrop::payload::<GeneratorPayload>(ui.ctx()) else {
            return;
        };
        let Some(pos) = ui
            .ctx()
            .pointer_latest_pos()
            .filter(|p| rect.contains(*p) && p.x >= rect.left() + HEADER_WIDTH)
        else {
            return;
        };
        let start = Time::from_seconds(self.x_to_secs(rect, pos.x).max(0.0));
        let lane = lanes.iter().find(|(_, l)| l.y_range().contains(pos.y));
        if let Some((_, lane)) = lane {
            let x = rect.left() + HEADER_WIDTH + self.state.time_to_x(start);
            let width = Generator::DEFAULT_DURATION_SECONDS as f32 * self.state.zoom;
            let painter = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                ui.scope_id().with("generator-drop"),
            ));
            painter.rect_stroke(
                Rect::from_min_size(Pos2::new(x, lane.top()), Vec2::new(width, lane.height()))
                    .intersect(rect),
                4.0,
                Stroke::new(2.0, theme::ACCENT),
                StrokeKind::Inside,
            );
        }
        if ui.input(|i| i.pointer.any_released()) {
            egui::DragAndDrop::clear_payload(ui.ctx());
            let generator = payload.0.default_generator();
            let lane = lane.map(|(track, _)| *track);
            if self
                .state
                .add_generator_at(generator, lane, start)
                .is_some()
            {
                self.touch();
            }
        }
    }
}

/// The thumbnails of one category. Returns the index in
/// [`GeneratorType::ALL`] of a generator that was double-clicked.
fn generator_thumbnails(
    ui: &mut egui::Ui,
    category: GeneratorCategory,
    cards: &mut Vec<(GeneratorType, Rect)>,
) -> Option<usize> {
    let mut add = None;
    let gap = ui.spacing().item_spacing.x;
    let width = ((ui.available_width() - gap) / 2.0).floor().max(60.0);
    let thumb = Vec2::new(width, (width * 9.0 / 16.0).round());
    ui.horizontal_wrapped(|ui| {
        for (i, kind) in GeneratorType::ALL.into_iter().enumerate() {
            if kind.category() != category {
                continue;
            }
            let (rect, response) =
                ui.allocate_exact_size(thumb + Vec2::new(0.0, 16.0), Sense::click_and_drag());
            cards.push((kind, rect));
            let response = response.on_hover_text(kind.label());
            let preview = Rect::from_min_size(rect.min, thumb);
            let generator = kind.default_generator();
            let painter = ui.painter_at(preview);
            paint_swatch(&painter, preview, &generator);
            let stroke = if response.hovered() {
                Stroke::new(1.5, theme::ACCENT)
            } else {
                Stroke::new(1.0, Color32::from_gray(70))
            };
            ui.painter()
                .rect_stroke(preview, 3.0, stroke, StrokeKind::Inside);
            ui.painter_at(rect).text(
                Pos2::new(rect.center().x, rect.bottom() - 7.0),
                Align2::CENTER_CENTER,
                kind.label(),
                FontId::proportional(11.0),
                ui.visuals().text_color(),
            );
            response.dnd_set_drag_payload(GeneratorPayload(kind));
            if response.dragged()
                && let Some(pos) = ui.ctx().pointer_latest_pos()
            {
                let layer =
                    egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("generator-drag"));
                let ghost = Rect::from_min_size(pos + Vec2::new(12.0, 8.0), thumb * 0.6);
                let painter = ui.ctx().layer_painter(layer).with_clip_rect(ghost);
                paint_swatch(&painter, ghost, &generator);
            }
            if response.double_clicked() {
                add = Some(i);
            }
        }
    });
    add
}
