//! Preset browser: tiles for choosing, saving and deleting export presets. It is
//! drawn inside the Export and the Project settings windows, to their right.

use crate::theme;
use egui::{
    Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2,
};
use framework_core::{ExportProfile, VideoSettings};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    Landscape,
    Portrait,
    Square,
}

impl Orientation {
    pub const ALL: [Self; 3] = [Self::Landscape, Self::Portrait, Self::Square];

    pub fn of(v: &VideoSettings) -> Self {
        match v.width.cmp(&v.height) {
            std::cmp::Ordering::Greater => Self::Landscape,
            std::cmp::Ordering::Less => Self::Portrait,
            std::cmp::Ordering::Equal => Self::Square,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Landscape => "Landscape",
            Self::Portrait => "Portrait",
            Self::Square => "Square",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionClass {
    Sd,
    Hd,
    FullHd,
    Uhd,
}

impl ResolutionClass {
    pub const ALL: [Self; 4] = [Self::Sd, Self::Hd, Self::FullHd, Self::Uhd];

    /// Classified by the short side, so portrait presets land in the same class.
    pub fn of(v: &VideoSettings) -> Self {
        match v.width.min(v.height) {
            ..720 => Self::Sd,
            720..1080 => Self::Hd,
            1080..2160 => Self::FullHd,
            _ => Self::Uhd,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sd => "SD",
            Self::Hd => "HD",
            Self::FullHd => "Full HD",
            Self::Uhd => "4K",
        }
    }
}

/// Frame rate rounded to whole frames per second.
pub fn fps(v: &VideoSettings) -> u32 {
    v.frame_rate.as_f64().round() as u32
}

/// Aspect ratio as "16:9", or "2.39:1" when the reduced ratio is unwieldy.
pub fn aspect(width: u32, height: u32) -> String {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a.max(1) } else { gcd(b, a % b) }
    }
    let g = gcd(width, height);
    let (w, h) = (width / g, height / g);
    if w <= 32 && h <= 32 {
        format!("{w}:{h}")
    } else {
        format!("{:.2}:1", f64::from(width) / f64::from(height.max(1)))
    }
}

pub fn bitrate(kbps: u32) -> String {
    if kbps >= 1000 {
        let mbps = f64::from(kbps) / 1000.0;
        if kbps.is_multiple_of(1000) {
            format!("{mbps:.0} Mbit/s")
        } else {
            format!("{mbps:.1} Mbit/s")
        }
    } else {
        format!("{kbps} kbit/s")
    }
}

/// The detail lines shown on a tile under the preset name.
pub fn details(p: &ExportProfile) -> [String; 3] {
    let v = &p.video;
    [
        format!(
            "{} · {}×{} · {}",
            ResolutionClass::of(v).label(),
            v.width,
            v.height,
            aspect(v.width, v.height)
        ),
        format!("{} fps · {}", fps(v), bitrate(v.bitrate_kbps)),
        format!("H.264 / AAC · {}", p.container.extension().to_uppercase()),
    ]
}

/// Everything a search term can match, in lower case.
fn keywords(p: &ExportProfile) -> String {
    let v = &p.video;
    let orientation = Orientation::of(v);
    let vertical = if orientation == Orientation::Portrait {
        "vertical"
    } else {
        ""
    };
    let uhd = if ResolutionClass::of(v) == ResolutionClass::Uhd {
        "uhd 2160p"
    } else {
        ""
    };
    let [a, b, c] = details(p);
    format!(
        "{} {a} {b} {c} {w}x{h} {short}p {fps}fps {} {} {vertical} {uhd} h264 mp4",
        p.name,
        orientation.label(),
        ResolutionClass::of(v).label(),
        w = v.width,
        h = v.height,
        short = v.width.min(v.height),
        fps = fps(v),
    )
    .to_lowercase()
}

/// Alphanumeric words, so "60" matches "60fps" but not "2160p".
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct PresetFilter {
    pub query: String,
    pub orientation: Option<Orientation>,
    pub class: Option<ResolutionClass>,
    pub fps: Option<u32>,
}

impl PresetFilter {
    pub fn is_active(&self) -> bool {
        *self != Self::default()
    }

    /// Every search word must appear and every chosen filter must match.
    pub fn matches(&self, p: &ExportProfile) -> bool {
        let v = &p.video;
        if self.orientation.is_some_and(|o| o != Orientation::of(v))
            || self.class.is_some_and(|c| c != ResolutionClass::of(v))
            || self.fps.is_some_and(|f| f != fps(v))
        {
            return false;
        }
        let hay = keywords(p);
        let hay: Vec<&str> = words(&hay).collect();
        let query = self.query.to_lowercase();
        query.split_whitespace().all(|term| {
            // "9:16" or "2160×3840" must match in order, the last word as a prefix.
            let term: Vec<&str> = words(term).collect();
            let Some((last, init)) = term.split_last() else {
                return true;
            };
            hay.windows(term.len())
                .any(|w| w[..init.len()] == *init && w[init.len()].starts_with(last))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserAction {
    Apply(usize),
    Save(String),
    Delete(usize),
}

const TILE: Vec2 = vec2(156.0, 150.0);

/// Smallest size of the browser next to its window: four tiles per row. In a
/// window that is made larger it takes the room that is left.
pub const PANEL: Vec2 = vec2(700.0, 560.0);

#[derive(Debug, Default)]
pub struct PresetBrowser {
    /// Whether the browser is expanded next to its window.
    pub open: bool,
    pub filter: PresetFilter,
    /// Index into the profile list of the highlighted tile.
    pub selected: Option<usize>,
    pub new_name: String,
    /// Whether "Built-in" (0) and "My presets" (1) are collapsed.
    pub collapsed: [bool; 2],
    /// Tiles drawn in the last frame, by profile index.
    tiles: Vec<(usize, Rect)>,
    /// Section headers drawn in the last frame.
    headers: [Option<Rect>; 2],
    /// Part of the window's id: expanding or collapsing starts a new window,
    /// because egui never shrinks a window below the size it remembers, which
    /// would keep it as wide as the browser.
    generation: u64,
    /// Size of the settings next to the browser while it is collapsed.
    size: Vec2,
    /// Where the window was last drawn, so that the new one opens there.
    window_pos: Option<Pos2>,
    /// The Save, Apply and Delete buttons drawn in the last frame.
    buttons: [Option<Rect>; 3],
}

impl PresetBrowser {
    /// egui saves window sizes between sessions, so the generations start at a
    /// number no earlier session used.
    pub fn new() -> Self {
        let now = std::time::SystemTime::UNIX_EPOCH.elapsed();
        Self {
            generation: now.map_or(0, |t| t.as_micros() as u64),
            ..Self::default()
        }
    }

    /// Expands the browser with preset `selected` highlighted.
    pub fn open_at(&mut self, selected: Option<usize>) {
        self.open = true;
        self.selected = selected;
    }

    /// The button that expands and collapses the browser; returns its rectangle.
    pub fn toggle(&mut self, ui: &mut egui::Ui, selected: Option<usize>) -> Rect {
        let label = if self.open {
            "« Presets"
        } else {
            "Presets »"
        };
        let r = ui
            .button(label)
            .on_hover_text("Choose, save and delete presets");
        if r.clicked() {
            if self.open {
                self.close();
            } else {
                self.open_at(selected);
            }
        }
        r.rect
    }

    /// Collapses the browser.
    pub fn close(&mut self) {
        self.open = false;
        self.generation += 1;
    }

    /// The window `title` around the browser, as small as its contents while
    /// the browser is collapsed and resizable while it is expanded.
    pub fn window<'a>(&self, title: &'a str) -> egui::Window<'a> {
        let id = egui::Id::unique((title, self.generation));
        let window = egui::Window::new(title).id(id).resizable(self.open);
        match self.window_pos {
            Some(pos) => window.default_pos(pos),
            None => window,
        }
    }

    /// Gives the settings in a collapsed window the size they had before, so
    /// that a new window does not have to grow into it.
    pub fn hold_size(&self, ui: &mut egui::Ui) {
        if !self.open {
            ui.set_min_size(self.size);
        }
    }

    /// Only for frames that began collapsed: in the frame that collapses the
    /// browser, the settings are still laid out in the wide window.
    pub fn remember_size(&mut self, ui: &egui::Ui) {
        if !self.open {
            self.size = ui.min_rect().size();
        }
    }

    pub fn remember_window(&mut self, rect: Option<Rect>) {
        if let Some(rect) = rect {
            self.window_pos = Some(rect.min);
        }
    }

    /// The footer button `0` Save, `1` Apply or `2` Delete, if drawn.
    pub fn button_rect(&self, which: usize) -> Option<Rect> {
        self.buttons[which]
    }

    pub fn tile_rect(&self, index: usize) -> Option<Rect> {
        self.tiles
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, r)| *r)
    }

    /// Keeps the highlight on the same preset after preset `index` is deleted.
    pub fn deleted(&mut self, index: usize) {
        self.selected = match self.selected {
            Some(s) if s == index => None,
            Some(s) if s > index => Some(s - 1),
            other => other,
        };
    }

    /// Shows the browser in `ui`; `profiles[..builtin]` are the built-in
    /// presets. It is [`PANEL`] large, or as large as the room the window
    /// leaves, so that the list fills exactly that space and the window
    /// around it only grows when the user drags it larger.
    pub fn panel(
        &mut self,
        ui: &mut egui::Ui,
        profiles: &[ExportProfile],
        builtin: usize,
    ) -> Vec<BrowserAction> {
        let mut actions = Vec::new();
        self.tiles.clear();
        let room = ui.available_size_before_wrap();
        let rect = Rect::from_min_size(ui.cursor().min, room.max(PANEL));
        ui.allocate_rect(rect, Sense::hover());
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                self.filter_bar(ui, profiles);
                ui.separator();
                let selection = self.visible_selection(profiles, builtin);
                egui::Panel::bottom("preset_footer")
                    .resizable(false)
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 6)))
                    .show(ui, |ui| self.footer(ui, selection, builtin, &mut actions));
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.section(ui, false, profiles, 0..builtin, &mut actions);
                        self.section(ui, true, profiles, builtin..profiles.len(), &mut actions);
                    });
            },
        );
        actions
    }

    fn filter_bar(&mut self, ui: &mut egui::Ui, profiles: &[ExportProfile]) {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.filter.query)
                    .hint_text("Search presets, e.g. 4k 60")
                    .desired_width(240.0),
            );
            let active = self.filter.is_active();
            if ui
                .add_enabled(active, egui::Button::new("Clear filters"))
                .clicked()
            {
                self.filter = PresetFilter::default();
            }
        });
        let f = &mut self.filter;
        chips(
            ui,
            "Orientation",
            &mut f.orientation,
            Orientation::ALL.map(|o| (o, o.label().into())),
        );
        chips(
            ui,
            "Resolution",
            &mut f.class,
            ResolutionClass::ALL.map(|c| (c, c.label().into())),
        );
        let mut rates: Vec<u32> = profiles.iter().map(|p| fps(&p.video)).collect();
        rates.sort_unstable();
        rates.dedup();
        chips(
            ui,
            "Frame rate",
            &mut f.fps,
            rates.into_iter().map(|r| (r, format!("{r} fps"))),
        );
    }

    fn section(
        &mut self,
        ui: &mut egui::Ui,
        custom: bool,
        profiles: &[ExportProfile],
        range: Range<usize>,
        actions: &mut Vec<BrowserAction>,
    ) {
        let total = range.len();
        let shown: Vec<usize> = range
            .filter(|&i| self.filter.matches(&profiles[i]))
            .collect();
        let name = if custom { "My presets" } else { "Built-in" };
        let count = if shown.len() == total {
            format!("{total}")
        } else {
            format!("{} of {total}", shown.len())
        };
        let title = RichText::new(format!("{name} ({count})"))
            .strong()
            .size(15.0);
        let collapsed = &mut self.collapsed[usize::from(custom)];
        let header = egui::CollapsingHeader::new(title)
            .id_salt(name)
            .open(Some(!*collapsed))
            .show_unindented(ui, |ui| {
                if shown.is_empty() {
                    let hint = if total == 0 {
                        "No custom presets yet. Save the current settings below."
                    } else {
                        "No presets match the search and filters."
                    };
                    ui.label(RichText::new(hint).color(theme::TEXT_DIM));
                }
                ui.horizontal_wrapped(|ui| {
                    for &i in &shown {
                        self.tile(ui, i, &profiles[i], custom, actions);
                    }
                });
            });
        if header.header_response.clicked() {
            self.collapsed[usize::from(custom)] ^= true;
        }
        self.headers[usize::from(custom)] = Some(header.header_response.rect);
        ui.add_space(10.0);
    }

    fn tile(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        p: &ExportProfile,
        custom: bool,
        actions: &mut Vec<BrowserAction>,
    ) {
        let (rect, resp) = ui.allocate_exact_size(TILE, Sense::click());
        self.tiles.push((index, rect));
        let painter = ui.painter();
        let fill = if resp.hovered() {
            theme::LANE
        } else {
            theme::PANEL
        };
        painter.rect_filled(rect, 8.0, fill);
        let stroke = if self.selected == Some(index) {
            Stroke::new(2.0, theme::ACCENT)
        } else {
            Stroke::new(1.0, theme::LANE)
        };
        painter.rect_stroke(rect, 8.0, stroke, StrokeKind::Inside);

        // The output frame drawn to scale, so orientation is visible at a glance.
        let v = &p.video;
        let area =
            Rect::from_min_size(rect.min + vec2(12.0, 12.0), vec2(rect.width() - 24.0, 56.0));
        let ratio = v.width.max(1) as f32 / v.height.max(1) as f32;
        let size = if ratio > area.aspect_ratio() {
            vec2(area.width(), area.width() / ratio)
        } else {
            vec2(area.height() * ratio, area.height())
        };
        let frame = Rect::from_center_size(area.center(), size);
        painter.rect_filled(frame, 3.0, theme::BG);
        painter.rect_stroke(
            frame,
            3.0,
            Stroke::new(1.0, theme::TEXT_DIM),
            StrokeKind::Inside,
        );

        let x = rect.left() + 12.0;
        let mut y = area.bottom() + 8.0;
        let mut job = egui::text::LayoutJob::simple_singleline(
            p.name.clone(),
            FontId::proportional(13.0),
            Color32::WHITE,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 24.0);
        painter.galley(pos2(x, y), painter.layout_job(job), Color32::WHITE);
        y += 19.0;
        for line in details(p) {
            painter.text(
                pos2(x, y),
                Align2::LEFT_TOP,
                line,
                FontId::proportional(11.0),
                theme::TEXT_DIM,
            );
            y += 15.0;
        }

        if resp.clicked() {
            self.selected = Some(index);
        }
        if resp.double_clicked() {
            actions.push(BrowserAction::Apply(index));
        }
        if custom {
            resp.context_menu(|ui| {
                if ui.button("Delete preset").clicked() {
                    actions.push(BrowserAction::Delete(index));
                    ui.close();
                }
            });
        }
        resp.on_hover_text(&p.name);
    }

    /// The selected preset, if it is shown with the current search and filters.
    fn visible_selection(&self, profiles: &[ExportProfile], builtin: usize) -> Option<usize> {
        self.selected.filter(|&i| {
            !self.collapsed[usize::from(i >= builtin)]
                && profiles.get(i).is_some_and(|p| self.filter.matches(p))
        })
    }

    fn footer(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<usize>,
        builtin: usize,
        actions: &mut Vec<BrowserAction>,
    ) {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_name)
                    .hint_text("New preset name")
                    .desired_width(180.0),
            );
            let name = self.new_name.trim().to_owned();
            let save = ui.add_enabled(!name.is_empty(), egui::Button::new("Save current settings"));
            self.buttons[0] = Some(save.rect);
            if save.clicked() {
                actions.push(BrowserAction::Save(name));
                self.new_name.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let apply = egui::Button::new("Apply").fill(theme::ACCENT);
                let apply = ui.add_enabled(selection.is_some(), apply);
                self.buttons[1] = Some(apply.rect);
                if apply.clicked()
                    && let Some(i) = selection
                {
                    actions.push(BrowserAction::Apply(i));
                }
                let custom = selection.filter(|&i| i >= builtin);
                let delete = ui
                    .add_enabled(custom.is_some(), egui::Button::new("Delete"))
                    .on_hover_text("Delete the selected preset of yours");
                self.buttons[2] = Some(delete.rect);
                if delete.clicked()
                    && let Some(i) = custom
                {
                    actions.push(BrowserAction::Delete(i));
                }
            });
        });
    }
}

/// A row of toggle chips; "All" clears the filter.
fn chips<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<T>,
    options: impl IntoIterator<Item = (T, String)>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.add_sized(
            [80.0, 18.0],
            egui::Label::new(RichText::new(label).color(theme::TEXT_DIM)),
        );
        if ui.selectable_label(value.is_none(), "All").clicked() {
            *value = None;
        }
        for (option, text) in options {
            if ui.selectable_label(*value == Some(option), text).clicked() {
                *value = Some(option);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput};

    fn profile(name: &str, width: u32, height: u32, fps: u32, kbps: u32) -> ExportProfile {
        let mut p = ExportProfile::builtin()[0].clone();
        p.name = name.into();
        p.video.width = width;
        p.video.height = height;
        p.video.frame_rate = framework_core::Rational::new(fps, 1);
        p.video.bitrate_kbps = kbps;
        p
    }

    #[test]
    fn classifies_and_describes_presets() {
        let p = profile("Reel", 1080, 1920, 30, 8500);
        assert_eq!(Orientation::of(&p.video), Orientation::Portrait);
        assert_eq!(ResolutionClass::of(&p.video), ResolutionClass::FullHd);
        assert_eq!(
            details(&p),
            [
                "Full HD · 1080×1920 · 9:16",
                "30 fps · 8.5 Mbit/s",
                "H.264 / AAC · MP4"
            ]
            .map(String::from)
        );
        assert_eq!(
            Orientation::of(&profile("", 10, 10, 1, 1).video).label(),
            "Square"
        );
        assert_eq!(Orientation::Landscape.label(), "Landscape");
        let classes = [(640, 480), (1280, 720), (3840, 2160)]
            .map(|(w, h)| ResolutionClass::of(&profile("", w, h, 1, 1).video).label());
        assert_eq!(classes, ["SD", "HD", "4K"]);
        assert_eq!(aspect(2048, 858), "2.39:1");
        assert_eq!(aspect(0, 0), "0:0");
        assert_eq!(bitrate(12_000), "12 Mbit/s");
        assert_eq!(bitrate(192), "192 kbit/s");
    }

    #[test]
    fn search_and_filters_combine() {
        let uhd = profile("Master", 3840, 2160, 60, 68_000);
        let reel = profile("Reel", 1080, 1920, 30, 8000);
        let mut f = PresetFilter::default();
        assert!(!f.is_active() && f.matches(&uhd) && f.matches(&reel));
        f.query = "4K  60".into();
        assert!(f.is_active() && f.matches(&uhd) && !f.matches(&reel));
        let uhd30 = profile("4K 30 fps", 3840, 2160, 30, 45_000);
        assert!(!f.matches(&uhd30));
        f.query = "1080 h.264".into();
        assert!(f.matches(&reel) && !f.matches(&uhd));
        let wide = profile("Wide", 1920, 1080, 30, 8000);
        for q in ["9:16", "1080×1920", "1080x19"] {
            f.query = q.into();
            assert!(f.matches(&reel) && !f.matches(&wide), "{q}");
        }
        f.query = ":".into();
        assert!(f.matches(&reel));
        f.query = "vertical".into();
        assert!(f.matches(&reel) && !f.matches(&uhd));
        f.query.clear();
        f.orientation = Some(Orientation::Landscape);
        assert!(f.matches(&uhd) && !f.matches(&reel));
        f.orientation = None;
        f.class = Some(ResolutionClass::FullHd);
        assert!(!f.matches(&uhd) && f.matches(&reel));
        f.class = None;
        f.fps = Some(60);
        assert!(f.matches(&uhd) && !f.matches(&reel));
    }

    fn press(pos: egui::Pos2, button: PointerButton) -> Vec<Event> {
        let mut events = vec![Event::PointerMoved(pos)];
        events.extend([true, false].map(|pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }));
        events
    }

    fn run(
        ctx: &egui::Context,
        b: &mut PresetBrowser,
        profiles: &[ExportProfile],
        events: Vec<Event>,
    ) -> Vec<BrowserAction> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 900.0))),
            events,
            time: Some(ctx.input(|i| i.time) + 0.05),
            ..Default::default()
        };
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(input, |ui| actions = b.panel(ui, profiles, 2));
        out.textures_delta.clear();
        actions
    }

    #[test]
    fn tiles_select_apply_and_delete() {
        let ctx = egui::Context::default();
        let mut profiles = ExportProfile::builtin()[..2].to_vec();
        profiles.push(profile("Mine", 1080, 1080, 25, 5000));
        let mut b = PresetBrowser::default();
        b.open_at(None);
        assert!(run(&ctx, &mut b, &profiles, vec![]).is_empty());
        assert!(run(&ctx, &mut b, &profiles, vec![]).is_empty());
        let mine = b.tile_rect(2).expect("custom tile").center();
        run(&ctx, &mut b, &profiles, press(mine, PointerButton::Primary));
        assert_eq!(b.selected, Some(2));
        // Right-click opens the context menu; "Delete preset" sits just below the pointer.
        let mut deleted = Vec::new();
        for dy in (4..60).step_by(4) {
            run(
                &ctx,
                &mut b,
                &profiles,
                press(mine, PointerButton::Secondary),
            );
            run(&ctx, &mut b, &profiles, vec![]);
            let item = mine + vec2(30.0, dy as f32);
            deleted = run(&ctx, &mut b, &profiles, press(item, PointerButton::Primary));
            if !deleted.is_empty() {
                break;
            }
        }
        assert_eq!(deleted, vec![BrowserAction::Delete(2)]);
        b.deleted(0);
        assert_eq!(b.selected, Some(1));
        b.deleted(1);
        assert_eq!(b.selected, None);
        b.deleted(0);
        assert_eq!(b.selected, None);
        // Double-click applies and closes the window (after the earlier clicks expire).
        for _ in 0..8 {
            run(&ctx, &mut b, &profiles, vec![]);
        }
        let first = b.tile_rect(0).expect("tile").center();
        run(
            &ctx,
            &mut b,
            &profiles,
            press(first, PointerButton::Primary),
        );
        let second = run(
            &ctx,
            &mut b,
            &profiles,
            press(first, PointerButton::Primary),
        );
        assert_eq!(second, vec![BrowserAction::Apply(0)]);
        // The browser stays next to its window, so presets can be tried one after the other.
        assert!(b.open);
    }

    #[test]
    fn empty_sections_explain_themselves() {
        let ctx = egui::Context::default();
        let profiles = ExportProfile::builtin()[..2].to_vec();
        let mut b = PresetBrowser::default();
        b.open_at(Some(0));
        b.filter.query = "nothing-matches".into();
        b.new_name = "Name".into();
        assert!(run(&ctx, &mut b, &profiles, vec![]).is_empty());
        assert!(b.tile_rect(0).is_none());
        assert_eq!(b.visible_selection(&profiles, 2), None);
        b.filter.query.clear();
        assert_eq!(b.visible_selection(&profiles, 2), Some(0));
        b.collapsed[0] = true;
        assert_eq!(b.visible_selection(&profiles, 2), None);
    }

    #[test]
    fn sections_collapse() {
        let ctx = egui::Context::default();
        let mut profiles = ExportProfile::builtin()[..2].to_vec();
        profiles.push(profile("Mine", 1080, 1080, 25, 5000));
        let mut b = PresetBrowser::default();
        b.open_at(None);
        run(&ctx, &mut b, &profiles, vec![]);
        run(&ctx, &mut b, &profiles, vec![]);
        assert!(b.tile_rect(0).is_some());
        let header = b.headers[0].expect("header").left_center() + vec2(40.0, 0.0);
        run(
            &ctx,
            &mut b,
            &profiles,
            press(header, PointerButton::Primary),
        );
        assert_eq!(b.collapsed, [true, false]);
        for _ in 0..20 {
            run(&ctx, &mut b, &profiles, vec![]);
        }
        assert!(b.tile_rect(0).is_none() && b.tile_rect(2).is_some());
    }

    #[test]
    fn panel_is_stable_and_fills_the_room() {
        let ctx = egui::Context::default();
        let profiles = ExportProfile::builtin();
        let mut b = PresetBrowser::default();
        b.open_at(None);
        let mut sizes = Vec::new();
        for _ in 0..30 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 900.0))),
                time: Some(ctx.input(|i| i.time) + 0.05),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                // Like a window that was dragged a little larger than the panel.
                let area = Rect::from_min_size(pos2(10.0, 10.0), PANEL + vec2(60.0, 40.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                    let before = ui.min_rect();
                    b.panel(ui, &profiles, 2);
                    sizes.push(ui.min_rect().union(before).size());
                });
            });
            out.textures_delta.clear();
        }
        assert!(sizes.iter().all(|s| *s == sizes[0]), "{sizes:?}");
        assert_eq!(sizes[0], PANEL + vec2(60.0, 40.0), "fills the room it has");
    }

    #[test]
    fn the_toggle_expands_and_collapses() {
        let ctx = egui::Context::default();
        let mut b = PresetBrowser::default();
        let mut button = Rect::NOTHING;
        let mut frame = |b: &mut PresetBrowser, events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 900.0))),
                events,
                time: Some(ctx.input(|i| i.time) + 0.05),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| button = b.toggle(ui, Some(3)));
            out.textures_delta.clear();
            button
        };
        let at = frame(&mut b, vec![]).center();
        assert!(!b.open);
        frame(&mut b, press(at, PointerButton::Primary));
        assert!(b.open);
        assert_eq!(b.selected, Some(3));
        let at = frame(&mut b, vec![]).center();
        frame(&mut b, press(at, PointerButton::Primary));
        assert!(!b.open);
    }
}
