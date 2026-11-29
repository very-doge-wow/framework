//! On-canvas transform handles drawn over the preview: a frame around the
//! selected clip, corner handles to scale, a handle to rotate, drag to move.

use crate::theme;
use egui::{Color32, Pos2, Rect, Stroke, Vec2, vec2};
use framework_core::Transform;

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
}

impl Outline {
    /// `view` is the preview's rectangle on screen and `base` the picture size
    /// at scale 1 as a fraction of the frame.
    pub fn new(view: Rect, base: (f64, f64), t: &Transform) -> Self {
        let size = view.size();
        let half_y = (base.1 * t.scale) as f32 * size.y / 2.0;
        Self {
            centre: view.min + vec2((0.5 + t.x) as f32 * size.x, (0.5 + t.y) as f32 * size.y),
            half: vec2(
                (base.0 * t.scale) as f32 * size.x / 2.0,
                (base.1 * t.scale) as f32 * size.y / 2.0,
            ),
            angle: t.rotation.to_radians() as f32,
            handle: -half_y - ROTATE_DISTANCE,
        }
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

    pub fn contains(&self, p: Pos2) -> bool {
        let d = p - self.centre;
        let (s, c) = self.angle.sin_cos();
        let local = vec2(d.x * c + d.y * s, -d.x * s + d.y * c);
        local.x.abs() <= self.half.x && local.y.abs() <= self.half.y
    }

    /// The handle under `p`, preferring the small handles over the body.
    pub fn hit(&self, p: Pos2) -> Option<Handle> {
        if p.distance(self.rotate_handle()) <= GRAB {
            return Some(Handle::Rotate);
        }
        if let Some(i) = self.corners().iter().position(|c| p.distance(*c) <= GRAB) {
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

/// The transform after dragging `handle` of `outline` from `start` to `now`,
/// starting from `orig`. Scaling and rotation use the outline's centre;
/// `snap` rounds rotations to 15°.
pub fn drag(
    handle: Handle,
    outline: &Outline,
    view: Rect,
    orig: Transform,
    (start, now): (Pos2, Pos2),
    snap: bool,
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
        Handle::Corner(_) => {
            let ratio = (now - c).length() / (start - c).length().max(1.0);
            Transform {
                scale: orig.scale * f64::from(ratio),
                ..orig
            }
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
        );
        assert!((moved.x - 0.1).abs() < 1e-6 && (moved.y + 0.1).abs() < 1e-6);
        let corner = o.corners()[2];
        let far = o.centre + (corner - o.centre) * 2.0;
        let scaled = drag(Handle::Corner(2), &o, view(), t, (corner, far), false);
        assert!((scaled.scale - 2.0).abs() < 1e-5, "{scaled:?}");
        let top = pos2(100.0, 0.0);
        let rotated = drag(
            Handle::Rotate,
            &o,
            view(),
            t,
            (top, pos2(200.0, 50.0)),
            false,
        );
        assert!((rotated.rotation - 90.0).abs() < 1e-3, "{rotated:?}");
        let snapped = drag(Handle::Rotate, &o, view(), t, (top, pos2(150.0, 4.0)), true);
        assert_eq!(snapped.rotation.rem_euclid(15.0), 0.0);
    }
}
