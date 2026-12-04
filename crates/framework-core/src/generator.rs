//! Generators: clips whose picture is computed from a few parameters instead
//! of being read from a media file.

use serde::{Deserialize, Serialize};

/// Straight (non-premultiplied) sRGB colour with alpha.
pub type Rgba = [u8; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GradientKind {
    /// Runs along an angle; the end colours are reached at the frame's edges
    /// (at 0°) or corners (at 45°).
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
        /// Clockwise degrees from "left to right"; only used by linear gradients.
        angle: f64,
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
        angle: 90.0,
    };
    pub const RADIAL_GRADIENT: Self = Self::Gradient {
        kind: GradientKind::Radial,
        from: [0xff, 0xd8, 0x6b, 0xff],
        to: [0x7a, 0x3a, 0xff, 0xff],
        angle: 0.0,
    };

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
        let (from, end, angle) = match self {
            Self::Solid { colour } => match to.default_generator() {
                Self::Gradient { to, angle, .. } => (colour, to, angle),
                Self::Solid { .. } => (colour, colour, 0.0),
            },
            Self::Gradient {
                from, to, angle, ..
            } => (from, to, angle),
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
                angle,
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

    /// The angle of a gradient in degrees (0 for solid colours).
    pub fn angle(&self) -> f64 {
        match self {
            Self::Solid { .. } => 0.0,
            Self::Gradient { angle, .. } => *angle,
        }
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

    /// Sets the angle of a linear gradient; other generators ignore it.
    pub fn set_angle(&mut self, value: f64) {
        if let Self::Gradient { angle, .. } = self {
            *angle = value;
        }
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
                angle,
            } => Self::Gradient {
                kind,
                from,
                to,
                angle: if angle.is_finite() {
                    angle.clamp(-3600.0, 3600.0)
                } else {
                    0.0
                },
            },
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

/// Precomputed geometry for evaluating a generator on a pixel grid.
struct Gradient {
    from: Rgba,
    to: Rgba,
    centre: (f64, f64),
    /// Unit step per pixel along the gradient and the length of the full run.
    direction: (f64, f64),
    length: f64,
    radial: bool,
    flat: bool,
}

impl Gradient {
    fn new(generator: &Generator, width: u32, height: u32) -> Self {
        let (w, h) = (f64::from(width), f64::from(height));
        let centre = (w / 2.0, h / 2.0);
        match generator.clamped() {
            Generator::Solid { colour } => Self {
                from: colour,
                to: colour,
                centre,
                direction: (1.0, 0.0),
                length: 1.0,
                radial: false,
                flat: true,
            },
            Generator::Gradient {
                kind,
                from,
                to,
                angle,
            } => {
                let a = angle.to_radians();
                let direction = (a.cos(), a.sin());
                let radial = kind == GradientKind::Radial;
                let length = if radial {
                    w.hypot(h) / 2.0
                } else {
                    direction.0.abs() * w + direction.1.abs() * h
                };
                Self {
                    from,
                    to,
                    centre,
                    direction,
                    length: length.max(f64::EPSILON),
                    radial,
                    flat: false,
                }
            }
        }
    }

    fn colour_at(&self, x: f64, y: f64) -> Rgba {
        if self.flat {
            return self.from;
        }
        let (dx, dy) = (x - self.centre.0, y - self.centre.1);
        let t = if self.radial {
            dx.hypot(dy) / self.length
        } else {
            0.5 + (dx * self.direction.0 + dy * self.direction.1) / self.length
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

    fn opaque(kind: GradientKind, angle: f64) -> Generator {
        Generator::Gradient {
            kind,
            from: RED,
            to: SOLID_BLUE,
            angle,
        }
    }

    fn gradient(kind: GradientKind, angle: f64) -> Generator {
        Generator::Gradient {
            kind,
            from: RED,
            to: BLUE,
            angle,
        }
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
        g.set_angle(45.0);
        assert_eq!(g, Generator::Solid { colour: RED });
        g.set_from(BLUE);
        assert_eq!(g.primary_colour(), BLUE);
        assert_eq!((g.end_colour(), g.angle()), (None, 0.0));
        let g = gradient(GradientKind::Linear, 30.0);
        assert_eq!((g.end_colour(), g.angle()), (Some(BLUE), 30.0));
    }

    #[test]
    fn conversions_keep_the_colours() {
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
        let mut radial = linear.converted(T::Radial);
        assert_eq!(radial.generator_type(), T::Radial);
        radial.set_to(BLUE);
        radial.set_angle(10.0);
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
    fn linear_gradients_follow_their_angle() {
        let across = opaque(GradientKind::Linear, 0.0);
        assert!(close(across.pixel(0, 2, 100, 4), RED));
        assert!(close(across.pixel(99, 2, 100, 4), SOLID_BLUE));
        assert!(close(across.pixel(50, 2, 100, 4), [128, 0, 128, 255]));
        assert_eq!(across.pixel(10, 0, 100, 4), across.pixel(10, 3, 100, 4));
        let down = opaque(GradientKind::Linear, 90.0);
        assert!(close(down.pixel(0, 0, 4, 100), RED));
        assert!(close(down.pixel(3, 99, 4, 100), SOLID_BLUE));
        assert_eq!(down.pixel(0, 50, 4, 100), down.pixel(3, 50, 4, 100));
        let back = opaque(GradientKind::Linear, 180.0);
        assert_eq!(back.pixel(0, 2, 100, 4), across.pixel(99, 2, 100, 4));
        let diagonal = opaque(GradientKind::Linear, 45.0);
        assert!(close(diagonal.pixel(0, 0, 64, 64), RED));
        assert!(close(diagonal.pixel(63, 63, 64, 64), SOLID_BLUE));
    }

    #[test]
    fn fading_to_transparent_keeps_the_hue() {
        let g = Generator::Gradient {
            kind: GradientKind::Linear,
            from: RED,
            to: [0, 0, 255, 0],
            angle: 0.0,
        };
        for x in [0, 25, 50, 75, 99] {
            let [r, gr, b, _] = g.pixel(x, 0, 100, 1);
            assert!(r > 250 && gr == 0 && b < 5, "x={x}: {r} {gr} {b}");
        }
        assert!(close(g.pixel(50, 0, 100, 1), [255, 0, 0, 128]));
        // Half-transparent blue: the colour weights follow the alpha, 2:1 at the middle.
        let mixed = gradient(GradientKind::Linear, 0.0).pixel(50, 0, 100, 1);
        assert!(close(mixed, [170, 0, 85, 191]), "{mixed:?}");
        let clear = Generator::Gradient {
            kind: GradientKind::Radial,
            from: [1, 2, 3, 0],
            to: [4, 5, 6, 0],
            angle: 0.0,
        };
        assert_eq!(clear.pixel(5, 5, 10, 10), [0; 4]);
    }

    #[test]
    fn radial_gradients_run_from_the_centre_to_the_corners() {
        let g = opaque(GradientKind::Radial, 0.0);
        assert!(close(g.pixel(50, 50, 100, 100), RED));
        assert!(close(g.pixel(0, 0, 100, 100), SOLID_BLUE));
        assert_eq!(g.pixel(0, 0, 100, 100), g.pixel(99, 99, 100, 100));
        assert_eq!(g.pixel(0, 99, 100, 100), g.pixel(99, 0, 100, 100));
        assert_eq!(g.label(), "Radial gradient");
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
        let lin = gradient(GradientKind::Linear, 30.0);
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
    fn invalid_angles_are_clamped_and_values_round_trip() {
        let wild = gradient(GradientKind::Linear, f64::NAN).clamped();
        assert_eq!(wild, gradient(GradientKind::Linear, 0.0));
        assert_eq!(
            gradient(GradientKind::Linear, 1e9).clamped(),
            gradient(GradientKind::Linear, 3600.0)
        );
        assert_eq!(Generator::SOLID.clamped(), Generator::SOLID);
        for g in [
            Generator::SOLID,
            Generator::LINEAR_GRADIENT,
            Generator::RADIAL_GRADIENT,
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
