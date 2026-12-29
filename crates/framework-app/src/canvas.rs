//! On-canvas transform handles drawn over the preview: a frame around the
//! selected clip, corner handles to scale, a handle to rotate, drag to move.

use crate::theme;
use egui::{Color32, Pos2, Rect, Stroke, Vec2, vec2};
use framework_core::{Crop, Point, Transform};

/// Distance of the rotation handle above the top edge, in points.
pub const ROTATE_DISTANCE: f32 = 24.0;
/// How close the pointer must be to a handle to grab it, in points.
pub const GRAB: f32 = 8.0;

/// What a drag on the preview changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    Move,
    Corner(usize),
    Rotate,
}

/// The on-screen outline of a clip's picture in the preview.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outline {
    pub centre: Pos2,
    pub half: Vec2,
    /// Clockwise, in radians.
    pub angle: f32,
    /// Offset of the rotation handle from the centre, along the rotated y axis.
    handle: f32,
    /// The parts of the picture that are not shown and do not react.
    crop: Crop,
}

impl Outline {
    /// `view` is the preview's rectangle on screen and `base` the picture size
    /// at scale 1 as a fraction of the frame.
    pub fn new(view: Rect, base: (f64, f64), t: &Transform) -> Self {
        let size = view.size();
        let half_y = (base.1 * t.height_scale()) as f32 * size.y / 2.0;
        Self {
            centre: view.min + vec2((0.5 + t.x) as f32 * size.x, (0.5 + t.y) as f32 * size.y),
            half: vec2(
                (base.0 * t.scale) as f32 * size.x / 2.0,
                (base.1 * t.height_scale()) as f32 * size.y / 2.0,
            ),
            angle: t.rotation.to_radians() as f32,
            handle: -half_y - ROTATE_DISTANCE,
            crop: Crop::default(),
        }
    }

    pub fn cropped(mut self, crop: Crop) -> Self {
        self.crop = crop;
        self
    }

    /// Puts the rotation handle above the picture, or below it when that would
    /// leave `area`. Otherwise it goes inside, where it competes with moving
    /// the picture: just below the top edge, or for pictures larger than the
    /// preview where the upward centreline leaves `area`.
    pub fn keep_handle_in(mut self, area: Rect) -> Self {
        for handle in [
            -self.half.y - ROTATE_DISTANCE,
            self.half.y + ROTATE_DISTANCE,
            -self.half.y + ROTATE_DISTANCE,
        ] {
            self.handle = handle;
            if area.contains(self.rotate_handle()) {
                return self;
            }
        }
        let inset = area.shrink(ROTATE_DISTANCE);
        let up = self.rotate(vec2(0.0, -1.0));
        let reach = |c: f32, d: f32, lo: f32, hi: f32| {
            if d > 0.0 {
                (hi - c) / d
            } else if d < 0.0 {
                (lo - c) / d
            } else {
                f32::INFINITY
            }
        };
        let c = self.centre;
        let s = reach(c.x, up.x, inset.min.x, inset.max.x).min(reach(
            c.y,
            up.y,
            inset.min.y,
            inset.max.y,
        ));
        if inset.contains(c) && s >= 2.0 * GRAB {
            self.handle = -s;
        }
        self
    }

    fn rotate(&self, v: Vec2) -> Vec2 {
        let (s, c) = self.angle.sin_cos();
        vec2(v.x * c - v.y * s, v.x * s + v.y * c)
    }

    fn unrotate(&self, v: Vec2) -> Vec2 {
        let (s, c) = self.angle.sin_cos();
        vec2(v.x * c + v.y * s, -v.x * s + v.y * c)
    }

    /// Where a point of the picture is on screen: `[0, 0]` is its top-left
    /// corner and `[1, 1]` the bottom-right one.
    pub fn to_screen(&self, p: Point) -> Pos2 {
        let local = vec2(
            (p[0] as f32 - 0.5) * 2.0 * self.half.x,
            (p[1] as f32 - 0.5) * 2.0 * self.half.y,
        );
        self.centre + self.rotate(local)
    }

    /// The point of the picture under a position on screen.
    pub fn to_picture(&self, pos: Pos2) -> Point {
        let local = self.unrotate(pos - self.centre);
        let side = |v: f32, half: f32| f64::from(v / (2.0 * half.max(f32::EPSILON))) + 0.5;
        [side(local.x, self.half.x), side(local.y, self.half.y)]
    }

    /// Top-left, top-right, bottom-right, bottom-left.
    pub fn corners(&self) -> [Pos2; 4] {
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .map(|(sx, sy)| self.centre + self.rotate(vec2(sx * self.half.x, sy * self.half.y)))
    }

    /// Where the line to the rotation handle starts: the middle of the edge
    /// facing the handle, so the line never crosses the picture.
    pub fn handle_base(&self) -> Pos2 {
        let edge = if self.handle > 0.0 {
            self.half.y
        } else {
            -self.half.y
        };
        self.centre + self.rotate(vec2(0.0, edge))
    }

    pub fn rotate_handle(&self) -> Pos2 {
        self.centre + self.rotate(vec2(0.0, self.handle))
    }

    /// Whether the part of the picture left after cropping is under `p`.
    pub fn contains(&self, p: Pos2) -> bool {
        let [x, y] = self.to_picture(p);
        let c = self.crop;
        x >= c.left && x <= 1.0 - c.right && y >= c.top && y <= 1.0 - c.bottom
    }

    /// The handle under `p`, preferring the small handles over the body.
    pub fn hit(&self, p: Pos2) -> Option<Handle> {
        if p.distance(self.rotate_handle()) <= GRAB {
            return Some(Handle::Rotate);
        }
        // The nearest one: those of a thin picture are all within reach.
        let corners = self.corners().map(|c| p.distance(c));
        let nearest = (0..4).min_by(|&a, &b| corners[a].total_cmp(&corners[b]));
        if let Some(i) = nearest.filter(|&i| corners[i] <= GRAB) {
            return Some(Handle::Corner(i));
        }
        self.contains(p).then_some(Handle::Move)
    }

    pub fn paint(&self, painter: &egui::Painter) {
        let accent = Stroke::new(1.5, theme::ACCENT);
        let corners = self.corners();
        painter.add(egui::Shape::closed_line(corners.to_vec(), accent));
        painter.line_segment([self.handle_base(), self.rotate_handle()], accent);
        painter.circle(self.rotate_handle(), 5.0, Color32::WHITE, accent);
        for c in corners {
            let r = Rect::from_center_size(c, vec2(8.0, 8.0));
            painter.rect(r, 1.0, Color32::WHITE, accent, egui::StrokeKind::Middle);
        }
    }
}

/// The start and end point of a gradient's line.
pub type Line = (Point, Point);

/// What a drag on a gradient's line changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineGrab {
    Start,
    End,
    /// Draws a new line from where the drag started.
    Draw,
}

/// Radius of the end points of the line, in points.
const LINE_HANDLE: f32 = 6.0;

/// The end point of `line` under `p`, preferring the one drawn on top.
pub fn line_hit(outline: &Outline, line: Line, p: Pos2) -> Option<LineGrab> {
    [(LineGrab::End, line.1), (LineGrab::Start, line.0)]
        .into_iter()
        .find(|(_, point)| p.distance(outline.to_screen(*point)) <= GRAB)
        .map(|(grab, _)| grab)
}

/// The line after dragging `grab` from `start` to `now`. `snap` turns it to
/// steps of 15° as seen on the picture, around the point that stays.
pub fn drag_line(
    grab: LineGrab,
    outline: &Outline,
    orig: Line,
    (start, now): (Pos2, Pos2),
    snap: bool,
) -> Line {
    let (fixed, moving) = match grab {
        LineGrab::Start => (
            outline.to_screen(orig.1),
            outline.to_screen(orig.0) + (now - start),
        ),
        LineGrab::End => (
            outline.to_screen(orig.0),
            outline.to_screen(orig.1) + (now - start),
        ),
        LineGrab::Draw => (start, now),
    };
    let moving = if snap {
        let v = outline.unrotate(moving - fixed);
        let step = 15f32.to_radians();
        let turned = Vec2::angled((v.angle() / step).round() * step) * v.length();
        fixed + outline.rotate(turned)
    } else {
        moving
    };
    let (fixed, moving) = (outline.to_picture(fixed), outline.to_picture(moving));
    match grab {
        LineGrab::Start => (moving, fixed),
        LineGrab::End | LineGrab::Draw => (fixed, moving),
    }
}

/// Draws a gradient's line with its end points in the colours they stand for.
pub fn paint_line(
    painter: &egui::Painter,
    outline: &Outline,
    line: Line,
    colours: (Color32, Color32),
) {
    let (a, b) = (outline.to_screen(line.0), outline.to_screen(line.1));
    painter.line_segment([a, b], Stroke::new(3.0, Color32::BLACK.gamma_multiply(0.6)));
    painter.line_segment([a, b], Stroke::new(1.5, Color32::WHITE));
    for (at, colour) in [(a, colours.0), (b, colours.1)] {
        painter.circle(at, LINE_HANDLE, colour, Stroke::new(2.0, Color32::WHITE));
    }
}

/// The transform after dragging `handle` of `outline` from `start` to `now`,
/// starting from `orig`. Scaling and rotation use the outline's centre;
/// `snap` rounds rotations to 15°. Corners scale the width and height by the
/// same factor with `keep_proportions`, otherwise each follows the pointer.
pub fn drag(
    handle: Handle,
    outline: &Outline,
    view: Rect,
    orig: Transform,
    (start, now): (Pos2, Pos2),
    snap: bool,
    keep_proportions: bool,
) -> Transform {
    let c = outline.centre;
    let next = match handle {
        Handle::Move => {
            let d = now - start;
            Transform {
                x: orig.x + f64::from(d.x / view.width().max(1.0)),
                y: orig.y + f64::from(d.y / view.height().max(1.0)),
                ..orig
            }
        }
        Handle::Corner(corner) => {
            let mut next = orig;
            if keep_proportions {
                let ratio = (now - c).length() / (start - c).length().max(1.0);
                next.set_width_scale(orig.scale * f64::from(ratio), true);
            } else {
                let moved = outline.unrotate(now - start);
                let right = if matches!(corner, 1 | 2) { 1.0 } else { -1.0 };
                let down = if corner >= 2 { 1.0 } else { -1.0 };
                let ratio = |half: f32, moved: f32| {
                    let half = half.max(f32::EPSILON);
                    f64::from(((half + moved) / half).max(0.0))
                };
                let (w, h) = (
                    ratio(outline.half.x, moved.x * right),
                    ratio(outline.half.y, moved.y * down),
                );
                next.set_width_scale(orig.scale * w, false);
                next.set_height_scale(orig.height_scale() * h, false);
            }
            next
        }
        Handle::Rotate => {
            let turn = ((now - c).angle() - (start - c).angle()).to_degrees();
            let turn = (f64::from(turn) + 180.0).rem_euclid(360.0) - 180.0;
            let mut rotation = orig.rotation + turn;
            if snap {
                rotation = (rotation / 15.0).round() * 15.0;
            }
            Transform { rotation, ..orig }
        }
    };
    next.clamped()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    fn view() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0))
    }

    #[test]
    fn outline_geometry_and_hits() {
        let o = Outline::new(view(), (0.5, 0.5), &Transform::IDENTITY);
        assert_eq!(o.centre, pos2(100.0, 50.0));
        assert_eq!(o.corners()[0], pos2(50.0, 25.0));
        assert_eq!(o.rotate_handle(), pos2(100.0, 25.0 - ROTATE_DISTANCE));
        assert_eq!(o.hit(o.rotate_handle()), Some(Handle::Rotate));
        assert_eq!(o.hit(pos2(151.0, 76.0)), Some(Handle::Corner(2)));
        assert_eq!(o.hit(pos2(100.0, 50.0)), Some(Handle::Move));
        assert_eq!(o.hit(pos2(10.0, 10.0)), None);
        // Cropped parts do not react, the corners still do.
        let crop = Crop {
            left: 0.5,
            ..Crop::default()
        };
        let cropped = o.cropped(crop);
        assert_eq!(cropped.hit(pos2(80.0, 50.0)), None);
        assert_eq!(cropped.hit(pos2(120.0, 50.0)), Some(Handle::Move));
        assert_eq!(cropped.hit(pos2(50.0, 25.0)), Some(Handle::Corner(0)));
        // A quarter turn swaps the extents.
        let t = Transform {
            rotation: 90.0,
            ..Transform::IDENTITY
        };
        let o = Outline::new(view(), (0.5, 0.5), &t);
        assert!(o.contains(pos2(100.0, 99.0)) && !o.contains(pos2(140.0, 50.0)));
        let tc = o.handle_base();
        assert!(
            (tc.x - 125.0).abs() < 1e-3 && (tc.y - 50.0).abs() < 1e-3,
            "{tc:?}"
        );
        // Near the top edge the handle goes below the picture instead.
        let high = Transform {
            y: -0.25,
            ..Transform::IDENTITY
        };
        let below = Outline::new(view(), (0.5, 0.5), &high).keep_handle_in(view());
        assert_eq!(below.rotate_handle(), pos2(100.0, 50.0 + ROTATE_DISTANCE));
        assert_eq!(below.handle_base(), pos2(100.0, 50.0));
        // Only when neither fits does it move inside the picture.
        let full = Outline::new(view(), (1.0, 1.0), &Transform::IDENTITY);
        let inside = full.keep_handle_in(view());
        assert_eq!(inside.rotate_handle(), pos2(100.0, ROTATE_DISTANCE));
        assert_eq!(o.keep_handle_in(Rect::EVERYTHING), o);
        // A picture zoomed beyond the preview keeps a reachable handle on its
        // centreline, also when turned.
        for rotation in [0.0, 90.0, 30.0] {
            let zoomed = Transform {
                scale: 2.0,
                rotation,
                ..Transform::IDENTITY
            };
            let h = Outline::new(view(), (1.0, 1.0), &zoomed)
                .keep_handle_in(view())
                .rotate_handle();
            assert!(view().contains(h), "{rotation}: {h:?}");
            assert!(h.distance(view().center()) >= 2.0 * GRAB, "{h:?}");
        }
    }

    #[test]
    fn picture_points_map_to_the_screen_and_back() {
        for (rotation, scale) in [(0.0, 1.0), (90.0, 0.5), (30.0, 1.5)] {
            let t = Transform {
                x: 0.1,
                y: -0.2,
                scale,
                rotation,
                ..Transform::IDENTITY
            };
            let o = Outline::new(view(), (1.0, 1.0), &t);
            for p in [[0.0, 0.0], [1.0, 1.0], [0.25, 0.8], [-0.5, 1.7]] {
                let back = o.to_picture(o.to_screen(p));
                assert!(
                    (back[0] - p[0]).abs() < 1e-4 && (back[1] - p[1]).abs() < 1e-4,
                    "{rotation}: {p:?} -> {back:?}"
                );
            }
            assert!((o.to_screen([0.0, 0.0]) - o.corners()[0]).length() < 1e-3);
            assert!((o.to_screen([1.0, 1.0]) - o.corners()[2]).length() < 1e-3);
        }
        let o = Outline::new(view(), (1.0, 1.0), &Transform::IDENTITY);
        assert_eq!(o.to_screen([0.5, 0.5]), o.centre);
        assert_eq!(o.to_screen([0.0, 0.0]), pos2(0.0, 0.0));
        // A picture without size does not divide by zero.
        let flat = Outline::new(view(), (0.0, 0.0), &Transform::IDENTITY);
        assert!(
            flat.to_picture(pos2(5.0, 5.0))
                .iter()
                .all(|v| v.is_finite())
        );
    }

    fn near(a: Point, b: Point) -> bool {
        (a[0] - b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5
    }

    #[test]
    fn the_gradient_line_is_grabbed_dragged_and_drawn() {
        let o = Outline::new(view(), (1.0, 1.0), &Transform::IDENTITY);
        let line = ([0.25, 0.5], [0.75, 0.5]);
        assert_eq!(line_hit(&o, line, pos2(50.0, 50.0)), Some(LineGrab::Start));
        assert_eq!(line_hit(&o, line, pos2(155.0, 52.0)), Some(LineGrab::End));
        assert_eq!(line_hit(&o, line, pos2(100.0, 50.0)), None);
        // On top of each other the end point wins, which is the one drawn last.
        assert_eq!(
            line_hit(&o, ([0.5, 0.5], [0.5, 0.5]), o.centre),
            Some(LineGrab::End)
        );

        let (s, e) = drag_line(
            LineGrab::End,
            &o,
            line,
            (pos2(150.0, 50.0), pos2(180.0, 80.0)),
            false,
        );
        assert_eq!(s, line.0);
        assert!(
            (e[0] - 0.9).abs() < 1e-6 && (e[1] - 0.8).abs() < 1e-6,
            "{e:?}"
        );
        let (s, e) = drag_line(
            LineGrab::Start,
            &o,
            line,
            (pos2(50.0, 50.0), pos2(20.0, 10.0)),
            false,
        );
        assert_eq!(e, line.1);
        assert!(
            (s[0] - 0.1).abs() < 1e-6 && (s[1] - 0.1).abs() < 1e-6,
            "{s:?}"
        );
        // Drawing runs from where the drag started to where it is.
        let (s, e) = drag_line(
            LineGrab::Draw,
            &o,
            line,
            (pos2(20.0, 25.0), pos2(180.0, 75.0)),
            false,
        );
        assert!(near(s, [0.1, 0.25]) && near(e, [0.9, 0.75]), "{s:?} {e:?}");
        // A line can be drawn beyond the picture.
        let (_, e) = drag_line(
            LineGrab::Draw,
            &o,
            line,
            (pos2(20.0, 25.0), pos2(300.0, 25.0)),
            false,
        );
        assert!(e[0] > 1.0);
    }

    #[test]
    fn the_gradient_line_snaps_to_15_degrees_on_the_picture() {
        let angle = |l: Line, o: &Outline| {
            let (a, b) = (o.to_screen(l.0), o.to_screen(l.1));
            o.unrotate(b - a).angle().to_degrees()
        };
        for rotation in [0.0, 40.0] {
            let t = Transform {
                rotation,
                ..Transform::IDENTITY
            };
            let o = Outline::new(view(), (1.0, 1.0), &t);
            let start = o.to_screen([0.5, 0.5]);
            // A drag at about 20 degrees on the picture snaps to 15.
            let local = Vec2::angled(20f32.to_radians()) * 60.0;
            let now = start + o.rotate(local);
            let free = drag_line(
                LineGrab::Draw,
                &o,
                ([0.0; 2], [1.0; 2]),
                (start, now),
                false,
            );
            assert!((angle(free, &o) - 20.0).abs() < 1e-2, "{rotation}");
            let snapped = drag_line(LineGrab::Draw, &o, ([0.0; 2], [1.0; 2]), (start, now), true);
            assert!((angle(snapped, &o) - 15.0).abs() < 1e-2, "{rotation}");
            let length = |l: Line| (o.to_screen(l.1) - o.to_screen(l.0)).length();
            assert!((length(snapped) - 60.0).abs() < 1e-2);
            // Moving an end point snaps around the other one.
            let fixed = ([0.2, 0.5], [0.6, 0.5]);
            let end = o.to_screen(fixed.1);
            let (a, b) = drag_line(
                LineGrab::End,
                &o,
                fixed,
                (end, end + o.rotate(vec2(2.0, 20.0))),
                true,
            );
            assert!(near(a, fixed.0), "{a:?}");
            let turned = angle((a, b), &o).rem_euclid(15.0);
            assert!(turned.min(15.0 - turned) < 1e-2, "{turned}");
        }
    }

    #[test]
    fn the_gradient_line_paints() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let o = Outline::new(view(), (1.0, 1.0), &Transform::IDENTITY);
            paint_line(
                ui.painter(),
                &o,
                ([0.0, 0.5], [1.0, 0.5]),
                (Color32::RED, Color32::BLUE),
            );
        });
        out.textures_delta.clear();
        // Two strokes for the line and a circle at each end.
        assert_eq!(out.shapes.len(), 4);
    }

    #[test]
    fn drags_move_scale_and_rotate() {
        let t = Transform::IDENTITY;
        let o = Outline::new(view(), (0.5, 0.5), &t);
        let moved = drag(
            Handle::Move,
            &o,
            view(),
            t,
            (pos2(100.0, 50.0), pos2(120.0, 40.0)),
            false,
            true,
        );
        assert!((moved.x - 0.1).abs() < 1e-6 && (moved.y + 0.1).abs() < 1e-6);
        let corner = o.corners()[2];
        let far = o.centre + (corner - o.centre) * 2.0;
        let scaled = drag(Handle::Corner(2), &o, view(), t, (corner, far), false, true);
        assert!((scaled.scale - 2.0).abs() < 1e-5, "{scaled:?}");
        assert_eq!(scaled.aspect, 1.0);
        // Without keeping the proportions, only the side that moves changes,
        // also when the picture is turned.
        let turned = Transform {
            rotation: 90.0,
            ..t
        };
        for (t, right) in [(t, vec2(1.0, 0.0)), (turned, vec2(0.0, 1.0))] {
            let o = Outline::new(view(), (0.5, 0.5), &t);
            let corner = o.corners()[2];
            let to = corner + right * o.half.x;
            let wide = drag(Handle::Corner(2), &o, view(), t, (corner, to), false, false);
            assert!((wide.scale - 2.0).abs() < 1e-5, "{wide:?}");
            assert!((wide.height_scale() - 1.0).abs() < 1e-5, "{wide:?}");
        }
        // A thin picture keeps its height wherever its corner is grabbed.
        let mut thin = t;
        thin.set_height_scale(0.1, false);
        let o = Outline::new(view(), (0.5, 0.5), &thin);
        assert_eq!(o.hit(o.corners()[3]), Some(Handle::Corner(3)));
        let start = pos2(o.corners()[0].x, o.centre.y);
        let to = start - vec2(o.half.x, 0.0);
        let wide = drag(
            Handle::Corner(0),
            &o,
            view(),
            thin,
            (start, to),
            false,
            false,
        );
        assert!((wide.scale - 2.0).abs() < 1e-5, "{wide:?}");
        assert!((wide.height_scale() - 0.1).abs() < 1e-5, "{wide:?}");
        let top = pos2(100.0, 0.0);
        let rotated = drag(
            Handle::Rotate,
            &o,
            view(),
            t,
            (top, pos2(200.0, 50.0)),
            false,
            true,
        );
        assert!((rotated.rotation - 90.0).abs() < 1e-3, "{rotated:?}");
        let snapped = drag(
            Handle::Rotate,
            &o,
            view(),
            t,
            (top, pos2(150.0, 4.0)),
            true,
            true,
        );
        assert_eq!(snapped.rotation.rem_euclid(15.0), 0.0);
    }
}
