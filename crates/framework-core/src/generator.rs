//! Generators: clips whose picture is computed from a few parameters instead
//! of being read from a media file.

use serde::{Deserialize, Serialize};

/// Straight (non-premultiplied) sRGB colour with alpha.
pub type Rgba = [u8; 4];

/// A point of a generator's picture: `[0, 0]` is the top-left corner and
/// `[1, 1]` the bottom-right one. Points may lie outside the picture.
pub type Point = [f64; 2];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GradientKind {
    /// Runs along a line: the first colour up to its start, the second one
    /// from its end.
    Linear,
    /// Runs from the centre to the corners of the frame.
    Radial,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Generator {
    Solid {
        colour: Rgba,
    },
    Gradient {
        kind: GradientKind,
        from: Rgba,
        to: Rgba,
        /// Where a linear gradient is still `from`; unused by radial ones.
        start: Point,
        /// Where a linear gradient has become `to`; unused by radial ones.
        end: Point,
    },
}

/// The kinds of generator offered in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeneratorType {
    Solid,
    Linear,
    Radial,
}

/// How the Generators browser groups generator types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GeneratorCategory {
    Colours,
    Gradients,
}

impl GeneratorCategory {
    pub const ALL: [Self; 2] = [Self::Colours, Self::Gradients];

    pub fn label(self) -> &'static str {
        match self {
            Self::Colours => "Colours",
            Self::Gradients => "Gradients",
        }
    }
}

impl GeneratorType {
    pub const ALL: [Self; 3] = [Self::Solid, Self::Linear, Self::Radial];

    pub fn category(self) -> GeneratorCategory {
        match self {
            Self::Solid => GeneratorCategory::Colours,
            Self::Linear | Self::Radial => GeneratorCategory::Gradients,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Solid => "Solid colour",
            Self::Linear => "Linear gradient",
            Self::Radial => "Radial gradient",
        }
    }

    /// A generator of this type with default colours.
    pub fn default_generator(self) -> Generator {
        match self {
            Self::Solid => Generator::SOLID,
            Self::Linear => Generator::LINEAR_GRADIENT,
            Self::Radial => Generator::RADIAL_GRADIENT,
        }
    }
}

impl Generator {
    /// Length of a clip created from a generator.
    pub const DEFAULT_DURATION_SECONDS: f64 = 5.0;

    pub const SOLID: Self = Self::Solid {
        colour: [0x3a, 0x6f, 0xd8, 0xff],
    };
    pub const LINEAR_GRADIENT: Self = Self::Gradient {
        kind: GradientKind::Linear,
        from: [0xff, 0x7a, 0x45, 0xff],
        to: [0x7a, 0x3a, 0xff, 0xff],
        start: Self::TOP_TO_BOTTOM.0,
        end: Self::TOP_TO_BOTTOM.1,
    };
    pub const RADIAL_GRADIENT: Self = Self::Gradient {
        kind: GradientKind::Radial,
        from: [0xff, 0xd8, 0x6b, 0xff],
        to: [0x7a, 0x3a, 0xff, 0xff],
        start: Self::TOP_TO_BOTTOM.0,
        end: Self::TOP_TO_BOTTOM.1,
    };

    const TOP_TO_BOTTOM: (Point, Point) = ([0.5, 0.0], [0.5, 1.0]);

    /// The furthest a line point may lie from the picture, in picture sizes.
    pub const LINE_REACH: f64 = 10.0;
    /// The shortest distance between the two points of a line.
    const MIN_LINE: f64 = 1e-3;

    pub fn generator_type(&self) -> GeneratorType {
        match self {
            Self::Solid { .. } => GeneratorType::Solid,
            Self::Gradient {
                kind: GradientKind::Linear,
                ..
            } => GeneratorType::Linear,
            Self::Gradient {
                kind: GradientKind::Radial,
                ..
            } => GeneratorType::Radial,
        }
    }

    pub fn label(&self) -> &'static str {
        self.generator_type().label()
    }

    /// The same colours as another type: a solid colour becomes the start of a
    /// gradient and vice versa.
    pub fn converted(self, to: GeneratorType) -> Self {
        let (from, end, line) = match self {
            Self::Solid { colour } => match to.default_generator() {
                Self::Gradient { to, start, end, .. } => (colour, to, (start, end)),
                Self::Solid { .. } => (colour, colour, Self::TOP_TO_BOTTOM),
            },
            Self::Gradient {
                from,
                to,
                start,
                end,
                ..
            } => (from, to, (start, end)),
        };
        match to {
            GeneratorType::Solid => Self::Solid { colour: from },
            GeneratorType::Linear | GeneratorType::Radial => Self::Gradient {
                kind: if to == GeneratorType::Linear {
                    GradientKind::Linear
                } else {
                    GradientKind::Radial
                },
                from,
                to: end,
                start: line.0,
                end: line.1,
            },
        }
    }

    /// The end colour of a gradient; solid colours have none.
    pub fn end_colour(&self) -> Option<Rgba> {
        match self {
            Self::Solid { .. } => None,
            Self::Gradient { to, .. } => Some(*to),
        }
    }

    /// The start and end point of a gradient's line; solid colours have none.
    pub fn line(&self) -> Option<(Point, Point)> {
        match self {
            Self::Solid { .. } => None,
            Self::Gradient { start, end, .. } => Some((*start, *end)),
        }
    }

    /// The direction of the line in degrees, clockwise from "left to right"
    /// as seen on a `size` picture (0 for solid colours).
    pub fn angle(&self, size: (u32, u32)) -> f64 {
        let Some((start, end)) = self.line() else {
            return 0.0;
        };
        let (dx, dy) = pixel_vector(start, end, size);
        dy.atan2(dx).to_degrees()
    }

    /// Sets the (first) colour.
    pub fn set_from(&mut self, value: Rgba) {
        match self {
            Self::Solid { colour } => *colour = value,
            Self::Gradient { from, .. } => *from = value,
        }
    }

    /// Sets the end colour; solid colours have none.
    pub fn set_to(&mut self, value: Rgba) {
        if let Self::Gradient { to, .. } = self {
            *to = value;
        }
    }

    /// Moves the points of a gradient's line; solid colours ignore it.
    pub fn set_line(&mut self, new_start: Point, new_end: Point) {
        if let Self::Gradient { start, end, .. } = self {
            *start = new_start;
            *end = new_end;
        }
    }

    /// Turns the line of a gradient around its middle, keeping its length on
    /// a `size` picture; solid colours ignore it.
    pub fn set_angle(&mut self, degrees: f64, size: (u32, u32)) {
        let Some((start, end)) = self.line() else {
            return;
        };
        let (w, h) = picture_extent(size);
        let (dx, dy) = pixel_vector(start, end, size);
        let length = dx.hypot(dy);
        let (sin, cos) = degrees.to_radians().sin_cos();
        let half = (cos * length / 2.0 / w, sin * length / 2.0 / h);
        let middle = [(start[0] + end[0]) / 2.0, (start[1] + end[1]) / 2.0];
        self.set_line(
            [middle[0] - half.0, middle[1] - half.1],
            [middle[0] + half.0, middle[1] + half.1],
        );
    }

    /// The line along `degrees` through the middle of a `size` picture that
    /// is just long enough for the first colour to appear in one corner (or
    /// along one edge) and the second one in the opposite corner (or edge).
    pub fn fitted_line(degrees: f64, size: (u32, u32)) -> (Point, Point) {
        let (w, h) = picture_extent(size);
        let (sin, cos) = degrees.to_radians().sin_cos();
        let length = cos.abs() * w + sin.abs() * h;
        let half = (cos * length / 2.0 / w, sin * length / 2.0 / h);
        ([0.5 - half.0, 0.5 - half.1], [0.5 + half.0, 0.5 + half.1])
    }

    /// Stretches the line of a gradient over the whole `size` picture,
    /// keeping its direction.
    pub fn fit_line(&mut self, size: (u32, u32)) {
        let (start, end) = Self::fitted_line(self.angle(size), size);
        self.set_line(start, end);
    }

    /// The colour a viewer sees first, for swatches in the timeline.
    pub fn primary_colour(&self) -> Rgba {
        match self {
            Self::Solid { colour } => *colour,
            Self::Gradient { from, .. } => *from,
        }
    }

    /// The same generator with every value in its valid range.
    pub fn clamped(self) -> Self {
        match self {
            Self::Gradient {
                kind,
                from,
                to,
                start,
                end,
            } => {
                let (mut start, mut end) = if start.iter().chain(&end).all(|v| v.is_finite()) {
                    (start, end)
                } else {
                    Self::TOP_TO_BOTTOM
                };
                for v in start.iter_mut().chain(&mut end) {
                    *v = v.clamp(-Self::LINE_REACH, Self::LINE_REACH);
                }
                if (end[0] - start[0]).hypot(end[1] - start[1]) < Self::MIN_LINE {
                    end[0] = start[0] + Self::MIN_LINE;
                }
                Self::Gradient {
                    kind,
                    from,
                    to,
                    start,
                    end,
                }
            }
            solid => solid,
        }
    }

    /// Fills `buf` (rows of `stride` bytes) with the part of a `size` picture
    /// that starts at `offset` and is `region` pixels large.
    pub fn fill(
        &self,
        buf: &mut [u8],
        stride: usize,
        size: (u32, u32),
        offset: (u32, u32),
        region: (u32, u32),
    ) {
        if size.0 == 0 || size.1 == 0 {
            return;
        }
        let gradient = Gradient::new(self, size.0, size.1);
        let rows = buf.chunks_mut(stride).take(region.1 as usize);
        for (y, row) in rows.enumerate() {
            let py = f64::from(offset.1) + y as f64 + 0.5;
            let pixels = row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .take(region.0 as usize);
            for (x, px) in pixels.enumerate() {
                *px = gradient.colour_at(f64::from(offset.0) + x as f64 + 0.5, py);
            }
        }
    }

    /// The colour of the pixel at `(x, y)` of a `width`×`height` picture.
    pub fn pixel(&self, x: u32, y: u32, width: u32, height: u32) -> Rgba {
        Gradient::new(self, width, height).colour_at(f64::from(x) + 0.5, f64::from(y) + 0.5)
    }
}

/// The size of a picture in pixels, never zero.
fn picture_extent((width, height): (u32, u32)) -> (f64, f64) {
    (f64::from(width.max(1)), f64::from(height.max(1)))
}

/// The vector from `start` to `end` in pixels of a `size` picture.
fn pixel_vector(start: Point, end: Point, size: (u32, u32)) -> (f64, f64) {
    let (w, h) = picture_extent(size);
    ((end[0] - start[0]) * w, (end[1] - start[1]) * h)
}

/// Precomputed geometry for evaluating a generator on a pixel grid.
struct Gradient {
    from: Rgba,
    to: Rgba,
    shape: Shape,
}

enum Shape {
    Flat,
    /// `origin` in pixels; `step` is the vector from the start to the end
    /// divided by its squared length, so a dot product gives the position.
    Linear {
        origin: (f64, f64),
        step: (f64, f64),
    },
    Radial {
        centre: (f64, f64),
        radius: f64,
    },
}

impl Gradient {
    fn new(generator: &Generator, width: u32, height: u32) -> Self {
        let (w, h) = (f64::from(width), f64::from(height));
        match generator.clamped() {
            Generator::Solid { colour } => Self {
                from: colour,
                to: colour,
                shape: Shape::Flat,
            },
            Generator::Gradient {
                kind,
                from,
                to,
                start,
                end,
            } => {
                let shape = if kind == GradientKind::Radial {
                    Shape::Radial {
                        centre: (w / 2.0, h / 2.0),
                        radius: (w.hypot(h) / 2.0).max(f64::EPSILON),
                    }
                } else {
                    let (dx, dy) = pixel_vector(start, end, (width, height));
                    let squared = (dx * dx + dy * dy).max(f64::EPSILON);
                    Shape::Linear {
                        origin: (start[0] * w, start[1] * h),
                        step: (dx / squared, dy / squared),
                    }
                };
                Self { from, to, shape }
            }
        }
    }

    fn colour_at(&self, x: f64, y: f64) -> Rgba {
        let t = match self.shape {
            Shape::Flat => return self.from,
            Shape::Linear { origin, step } => (x - origin.0) * step.0 + (y - origin.1) * step.1,
            Shape::Radial { centre, radius } => (x - centre.0).hypot(y - centre.1) / radius,
        }
        .clamp(0.0, 1.0);
        // Premultiplied, so fading to a transparent colour fades out instead of shifting hue.
        let alpha = |c: Rgba| f64::from(c[3]) / 255.0;
        let (a0, a1) = (alpha(self.from) * (1.0 - t), alpha(self.to) * t);
        let out = a0 + a1;
        if out <= 0.0 {
            return [0; 4];
        }
        let mut px = [0u8; 4];
        for c in 0..3 {
            let sum = f64::from(self.from[c]) * a0 + f64::from(self.to[c]) * a1;
            px[c] = (sum / out).round() as u8;
        }
        px[3] = (out * 255.0).round() as u8;
        px
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgba = [255, 0, 0, 255];
    const BLUE: Rgba = [0, 0, 255, 128];

    const SOLID_BLUE: Rgba = [0, 0, 255, 255];
    const RED_OF_DEFAULT: Rgba = [0xff, 0x7a, 0x45, 0xff];
    const BLUE_OF_DEFAULT: Rgba = [0x7a, 0x3a, 0xff, 0xff];

    /// A gradient from edge to edge of a `size` picture along `angle`.
    fn fitted(kind: GradientKind, to: Rgba, angle: f64, size: (u32, u32)) -> Generator {
        let (start, end) = Generator::fitted_line(angle, size);
        Generator::Gradient {
            kind,
            from: RED,
            to,
            start,
            end,
        }
    }

    fn opaque(kind: GradientKind, angle: f64, size: (u32, u32)) -> Generator {
        fitted(kind, SOLID_BLUE, angle, size)
    }

    fn gradient(kind: GradientKind, angle: f64, size: (u32, u32)) -> Generator {
        fitted(kind, BLUE, angle, size)
    }

    #[test]
    fn every_type_is_in_a_category() {
        for t in GeneratorType::ALL {
            assert!(GeneratorCategory::ALL.contains(&t.category()), "{t:?}");
        }
        for c in GeneratorCategory::ALL {
            assert!(
                GeneratorType::ALL.iter().any(|t| t.category() == c),
                "{c:?}"
            );
            assert!(!c.label().is_empty());
        }
        assert_eq!(GeneratorType::Solid.category().label(), "Colours");
        assert_eq!(
            GeneratorType::Radial.category(),
            GeneratorType::Linear.category()
        );
    }

    #[test]
    fn solid_is_the_same_everywhere() {
        let g = Generator::Solid { colour: RED };
        assert_eq!(g.pixel(0, 0, 8, 4), RED);
        assert_eq!(g.pixel(7, 3, 8, 4), RED);
        assert_eq!(g.primary_colour(), RED);
        assert_eq!(g.label(), "Solid colour");
        let mut g = g;
        g.set_to(BLUE);
        g.set_angle(45.0, (8, 4));
        g.set_line([0.0, 0.0], [1.0, 1.0]);
        g.fit_line((8, 4));
        assert_eq!(g, Generator::Solid { colour: RED });
        g.set_from(BLUE);
        assert_eq!(g.primary_colour(), BLUE);
        assert_eq!(
            (g.end_colour(), g.line(), g.angle((8, 4))),
            (None, None, 0.0)
        );
        let g = gradient(GradientKind::Linear, 30.0, (100, 100));
        assert_eq!(g.end_colour(), Some(BLUE));
        assert!((g.angle((100, 100)) - 30.0).abs() < 1e-9);
    }

    #[test]
    fn conversions_keep_the_colours_and_the_line() {
        use GeneratorType as T;
        let solid = Generator::Solid { colour: RED };
        let linear = solid.converted(T::Linear);
        assert_eq!(linear.generator_type(), T::Linear);
        assert_eq!(linear.primary_colour(), RED);
        let Generator::Gradient { to, .. } = linear else {
            panic!("a gradient")
        };
        let Generator::Gradient { to: default_to, .. } = Generator::LINEAR_GRADIENT else {
            panic!("a gradient")
        };
        assert_eq!(to, default_to);
        assert_eq!(linear.line(), Generator::LINEAR_GRADIENT.line());
        let mut moved = linear;
        moved.set_line([0.1, 0.2], [0.9, 0.8]);
        let mut radial = moved.converted(T::Radial);
        assert_eq!(radial.generator_type(), T::Radial);
        assert_eq!(
            radial.line(),
            Some(([0.1, 0.2], [0.9, 0.8])),
            "kept for the way back"
        );
        assert_eq!(radial.converted(T::Linear), moved);
        radial.set_to(BLUE);
        radial.set_from(BLUE);
        assert_eq!(
            radial.converted(T::Solid),
            Generator::Solid { colour: BLUE }
        );
        assert_eq!(solid.converted(T::Solid), solid);
        for t in T::ALL {
            assert_eq!(t.default_generator().generator_type(), t);
            assert_eq!(t.default_generator().label(), t.label());
        }
    }

    fn close(a: Rgba, b: Rgba) -> bool {
        a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 3)
    }

    #[test]
    fn fitted_lines_run_from_edge_to_edge() {
        let across = opaque(GradientKind::Linear, 0.0, (100, 4));
        assert!(close(across.pixel(0, 2, 100, 4), RED));
        assert!(close(across.pixel(99, 2, 100, 4), SOLID_BLUE));
        assert!(close(across.pixel(50, 2, 100, 4), [128, 0, 128, 255]));
        assert_eq!(across.pixel(10, 0, 100, 4), across.pixel(10, 3, 100, 4));
        let down = opaque(GradientKind::Linear, 90.0, (4, 100));
        assert!(close(down.pixel(0, 0, 4, 100), RED));
        assert!(close(down.pixel(3, 99, 4, 100), SOLID_BLUE));
        assert_eq!(down.pixel(0, 50, 4, 100), down.pixel(3, 50, 4, 100));
        let back = opaque(GradientKind::Linear, 180.0, (100, 4));
        assert_eq!(back.pixel(0, 2, 100, 4), across.pixel(99, 2, 100, 4));
        let diagonal = opaque(GradientKind::Linear, 45.0, (64, 64));
        assert!(close(diagonal.pixel(0, 0, 64, 64), RED));
        assert!(close(diagonal.pixel(63, 63, 64, 64), SOLID_BLUE));
    }

    #[test]
    fn the_line_decides_where_the_colours_start_and_end() {
        let mut g = opaque(GradientKind::Linear, 0.0, (100, 10));
        g.set_line([0.25, 0.5], [0.75, 0.5]);
        assert!(close(g.pixel(0, 5, 100, 10), RED), "before the start");
        assert!(close(g.pixel(20, 5, 100, 10), RED));
        assert!(close(g.pixel(50, 5, 100, 10), [128, 0, 128, 255]));
        assert!(close(g.pixel(80, 5, 100, 10), SOLID_BLUE));
        assert!(close(g.pixel(99, 5, 100, 10), SOLID_BLUE), "after the end");
        // Points beyond the picture work too: only part of the run is visible.
        g.set_line([-1.0, 0.5], [2.0, 0.5]);
        assert!(close(g.pixel(50, 5, 100, 10), [128, 0, 128, 255]));
        assert!(g.pixel(0, 5, 100, 10)[2] > 50 && g.pixel(99, 5, 100, 10)[0] > 50);
        // The line is in picture proportions: the same gradient on a bigger picture
        // has the same colour at the same relative position.
        g.set_line([0.0, 0.5], [1.0, 0.5]);
        assert!(close(g.pixel(25, 5, 100, 10), g.pixel(250, 50, 1000, 100)));
        // A reversed line swaps the colours.
        let mut back = opaque(GradientKind::Linear, 0.0, (100, 10));
        back.set_line([1.0, 0.5], [0.0, 0.5]);
        assert!(close(back.pixel(0, 5, 100, 10), SOLID_BLUE));
        assert!(close(back.pixel(99, 5, 100, 10), RED));
    }

    #[test]
    fn angle_and_fitting_follow_the_line() {
        let size = (160, 90);
        let mut g = opaque(GradientKind::Linear, 0.0, size);
        assert!((g.angle(size)).abs() < 1e-9);
        for degrees in [0.0, 30.0, 90.0, -45.0, 135.0, 180.0] {
            let mut h = g;
            h.set_angle(degrees, size);
            let turned = h.angle(size);
            let diff = (turned - degrees).rem_euclid(360.0);
            assert!(diff < 1e-6 || diff > 360.0 - 1e-6, "{degrees}: {turned}");
        }
        // Turning keeps the middle and the length in pixels.
        g.set_line([0.2, 0.3], [0.6, 0.3]);
        let before = g.line().unwrap();
        let length =
            |l: (Point, Point)| ((l.1[0] - l.0[0]) * 160.0).hypot((l.1[1] - l.0[1]) * 90.0);
        let middle = |l: (Point, Point)| [(l.0[0] + l.1[0]) / 2.0, (l.0[1] + l.1[1]) / 2.0];
        g.set_angle(90.0, size);
        let after = g.line().unwrap();
        assert!((length(before) - length(after)).abs() < 1e-9);
        assert!((middle(before)[0] - middle(after)[0]).abs() < 1e-12);
        assert!((middle(before)[1] - middle(after)[1]).abs() < 1e-12);
        // Fitting stretches the line over the picture and keeps the direction.
        g.set_angle(30.0, size);
        g.fit_line(size);
        assert!((g.angle(size) - 30.0).abs() < 1e-6);
        // The corners get the pure colours: the line is as short as it can be.
        assert!(close(g.pixel(0, 0, 160, 90), RED));
        assert!(close(g.pixel(159, 89, 160, 90), SOLID_BLUE));
        let (start, end) = g.line().unwrap();
        assert!(start[0] < 0.5 && end[0] > 0.5 && start[1] < 0.5 && end[1] > 0.5);
        assert_eq!(Generator::fitted_line(0.0, size), ([0.0, 0.5], [1.0, 0.5]));
        assert_eq!(Generator::fitted_line(90.0, size).1[1], 1.0);
        // A degenerate picture has no direction to speak of and does not panic.
        assert!(g.angle((0, 0)).is_finite());
        g.set_angle(10.0, (0, 0));
        assert!(g.line().is_some());
    }

    #[test]
    fn fading_to_transparent_keeps_the_hue() {
        let g = fitted(GradientKind::Linear, [0, 0, 255, 0], 0.0, (100, 1));
        for x in [0, 25, 50, 75, 99] {
            let [r, gr, b, _] = g.pixel(x, 0, 100, 1);
            assert!(r > 250 && gr == 0 && b < 5, "x={x}: {r} {gr} {b}");
        }
        assert!(close(g.pixel(50, 0, 100, 1), [255, 0, 0, 128]));
        // Half-transparent blue: the colour weights follow the alpha, 2:1 at the middle.
        let mixed = gradient(GradientKind::Linear, 0.0, (100, 1)).pixel(50, 0, 100, 1);
        assert!(close(mixed, [170, 0, 85, 191]), "{mixed:?}");
        let clear = Generator::Gradient {
            kind: GradientKind::Radial,
            from: [1, 2, 3, 0],
            to: [4, 5, 6, 0],
            start: [0.5, 0.0],
            end: [0.5, 1.0],
        };
        assert_eq!(clear.pixel(5, 5, 10, 10), [0; 4]);
    }

    #[test]
    fn radial_gradients_run_from_the_centre_to_the_corners() {
        let g = opaque(GradientKind::Radial, 0.0, (100, 100));
        assert!(close(g.pixel(50, 50, 100, 100), RED));
        assert!(close(g.pixel(0, 0, 100, 100), SOLID_BLUE));
        assert_eq!(g.pixel(0, 0, 100, 100), g.pixel(99, 99, 100, 100));
        assert_eq!(g.pixel(0, 99, 100, 100), g.pixel(99, 0, 100, 100));
        assert_eq!(g.label(), "Radial gradient");
        // The line is not used by radial gradients.
        let mut moved = g;
        moved.set_line([0.0, 0.0], [0.2, 0.2]);
        assert_eq!(moved.pixel(3, 40, 100, 100), g.pixel(3, 40, 100, 100));
    }

    #[test]
    fn fill_respects_stride_offset_and_size() {
        let g = Generator::Solid { colour: RED };
        let mut buf = vec![7u8; 12 * 2];
        g.fill(&mut buf, 12, (2, 2), (0, 0), (2, 2));
        assert_eq!(&buf[..8], &RED.repeat(2));
        assert_eq!(&buf[8..12], &[7; 4], "padding is left alone");
        assert_eq!(&buf[12..20], &RED.repeat(2));
        let mut untouched = vec![7u8; 4];
        g.fill(&mut untouched, 4, (0, 1), (0, 0), (1, 1));
        assert_eq!(untouched, vec![7; 4]);
        // A region of a bigger picture matches the same pixels of the whole.
        let lin = gradient(GradientKind::Linear, 30.0, (8, 6));
        let mut whole = vec![0u8; 8 * 6 * 4];
        lin.fill(&mut whole, 32, (8, 6), (0, 0), (8, 6));
        let mut part = vec![0u8; 3 * 2 * 4];
        lin.fill(&mut part, 12, (8, 6), (4, 3), (3, 2));
        for y in 0..2 {
            for x in 0..3 {
                let w = (y + 3) * 32 + (x + 4) * 4;
                assert_eq!(&part[y * 12 + x * 4..][..4], &whole[w..w + 4]);
            }
        }
    }

    #[test]
    fn invalid_lines_are_clamped_and_values_round_trip() {
        let with_line = |start: Point, end: Point| {
            let mut g = Generator::LINEAR_GRADIENT;
            g.set_line(start, end);
            g
        };
        let wild = with_line([f64::NAN, 0.0], [0.5, 1.0]).clamped();
        assert_eq!(wild, Generator::LINEAR_GRADIENT);
        let far = with_line([-1e9, 0.0], [1e9, f64::INFINITY]).clamped();
        assert_eq!(far, Generator::LINEAR_GRADIENT);
        let far = with_line([-1e9, 0.0], [1e9, 1.0]).clamped();
        let reach = Generator::LINE_REACH;
        assert_eq!(far.line(), Some(([-reach, 0.0], [reach, 1.0])));
        let point = with_line([0.3, 0.3], [0.3, 0.3]).clamped();
        let (start, end) = point.line().unwrap();
        assert!(
            end[0] > start[0] && end[1] == start[1],
            "never a zero-length line"
        );
        // It still renders: a very short line is a hard edge, not a division by zero.
        assert_eq!(point.pixel(0, 10, 20, 20), RED_OF_DEFAULT);
        assert_eq!(point.pixel(19, 10, 20, 20), BLUE_OF_DEFAULT);
        assert_eq!(Generator::SOLID.clamped(), Generator::SOLID);
        for g in [
            Generator::SOLID,
            Generator::LINEAR_GRADIENT,
            Generator::RADIAL_GRADIENT,
            with_line([0.1, 0.2], [0.9, 0.7]),
        ] {
            let json = serde_json::to_string(&g).unwrap();
            assert_eq!(serde_json::from_str::<Generator>(&json).unwrap(), g);
        }
        assert!(
            serde_json::to_string(&Generator::SOLID)
                .unwrap()
                .contains(r#""type":"solid""#)
        );
        assert_eq!(Generator::LINEAR_GRADIENT.label(), "Linear gradient");
        assert_eq!(
            Generator::LINEAR_GRADIENT.primary_colour(),
            [0xff, 0x7a, 0x45, 0xff]
        );
    }
}
