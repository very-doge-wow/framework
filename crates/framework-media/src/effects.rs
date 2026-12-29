//! Applies effects to the picture of a clip. Preview and export both use it.

use ffmpeg_next::{format, frame};
use framework_core::{Effect, EffectKind, EffectParam as P};

/// Straight-alpha colour, every channel from 0 to 1.
pub(crate) type Pixel = [f32; 4];

/// The part of a picture that effects work on.
pub(crate) struct Region {
    pub pixels: Vec<Pixel>,
    pub width: usize,
    /// Its top-left corner in the picture.
    pub origin: (u32, u32),
    /// Left, top, right and bottom edge of the picture after cropping.
    pub kept: [f64; 4],
    /// Height of the whole picture, which lengths are relative to.
    pub scale: f64,
    /// Number of the frame on the timeline.
    pub frame: i64,
}

/// How many pixels around a region its effects look at.
pub(crate) fn margin(effects: &[Effect], scale: f64) -> f64 {
    let of = |e: &Effect| match e.kind {
        EffectKind::Blur => 3.0 * e.get(P::BlurRadius) * scale + 3.0,
        EffectKind::Sharpen => 3.0 * e.get(P::SharpenRadius) * scale + 3.0,
        EffectKind::Pixelate => e.get(P::PixelSize) * scale + 1.0,
        _ => 0.0,
    };
    effects.iter().map(of).sum::<f64>().ceil()
}

/// Whether the picture is mirrored horizontally and vertically.
pub(crate) fn mirrored(effects: &[Effect]) -> (bool, bool) {
    let mirrors = effects.iter().filter(|e| e.kind == EffectKind::Mirror);
    mirrors.fold((false, false), |(h, v), e| {
        (
            h ^ e.is_on(P::MirrorHorizontal),
            v ^ e.is_on(P::MirrorVertical),
        )
    })
}

/// Whether the picture changes from frame to frame.
pub(crate) fn is_moving(effects: &[Effect]) -> bool {
    effects.iter().any(|e| e.kind == EffectKind::Grain)
}

impl Region {
    /// Reads what of `picture` is left after cropping, turned around as
    /// [`mirrored`] says. `false` when that is nothing.
    pub(crate) fn read(
        &mut self,
        picture: &frame::Video,
        origin: (u32, u32),
        mirrored: (bool, bool),
    ) -> bool {
        let [left, top, right, bottom] = self.kept;
        let part = |at: u32, length: u32, from: f64, to: f64| {
            let start = at.max(from.max(0.0) as u32);
            let end = (at + length).min(to.max(0.0) as u32);
            (start, end.saturating_sub(start) as usize)
        };
        let (x0, w) = part(origin.0, picture.width(), left, right);
        let (y0, h) = part(origin.1, picture.height(), top, bottom);
        if w == 0 || h == 0 {
            return false;
        }
        let stride = picture.stride(0);
        let skipped = (y0 - origin.1) as usize * stride + (x0 - origin.0) as usize * 4;
        let data = &picture.data(0)[skipped..];
        self.width = w;
        self.pixels.clear();
        for y in 0..h {
            let y = if mirrored.1 { h - 1 - y } else { y };
            let row = data[y * stride..][..w * 4].as_chunks::<4>().0;
            let pixels = row.iter().map(|px| px.map(|v| f32::from(v) / 255.0));
            self.pixels.extend(pixels);
            if mirrored.0 {
                let start = self.pixels.len() - w;
                self.pixels[start..].reverse();
            }
        }
        let turned = |on: bool, edges: f64, at: u32, length: usize| {
            if on {
                (edges - f64::from(at) - length as f64).max(0.0) as u32
            } else {
                at
            }
        };
        self.origin = (
            turned(mirrored.0, left + right, x0, w),
            turned(mirrored.1, top + bottom, y0, h),
        );
        true
    }

    pub(crate) fn write(&self) -> frame::Video {
        let (w, h) = (self.width, self.pixels.len() / self.width);
        let mut picture = frame::Video::new(format::Pixel::RGBA, w as u32, h as u32);
        let stride = picture.stride(0);
        let data = picture.data_mut(0);
        for (y, row) in self.pixels.chunks_exact(w).enumerate() {
            let out = data[y * stride..][..w * 4].as_chunks_mut::<4>().0;
            for (o, px) in out.iter_mut().zip(row) {
                *o = px.map(|v| (v * 255.0).round() as u8);
            }
        }
        picture
    }

    pub(crate) fn apply(&mut self, effects: &[Effect]) {
        for e in effects {
            match e.kind {
                EffectKind::Blur => self.blur(e.get(P::BlurRadius)),
                EffectKind::Sharpen => self.sharpen(e),
                EffectKind::Pixelate => self.pixelate(e.get(P::PixelSize)),
                EffectKind::Vignette => self.vignette(e),
                EffectKind::Grain => self.grain(e),
                // Done when reading: it does not matter to the others when.
                EffectKind::Mirror => {}
                EffectKind::ChromaKey => self.chroma_key(e),
            }
        }
    }

    /// Changes every pixel on its own. `f` gets its position in the picture.
    fn each(&mut self, f: impl Fn(&mut Pixel, f64, f64) + Sync) {
        let (x0, y0) = (f64::from(self.origin.0), f64::from(self.origin.1));
        rows(&mut self.pixels, self.width, |y, row| {
            for (x, px) in row.iter_mut().enumerate() {
                f(px, x0 + x as f64 + 0.5, y0 + y as f64 + 0.5);
            }
        });
    }

    fn blur(&mut self, radius: f64) {
        let sigma = radius * self.scale;
        if sigma < 0.05 {
            return;
        }
        premultiply(&mut self.pixels);
        self.gaussian(sigma);
        for px in &mut self.pixels {
            if px[3] > 0.0 {
                let a = px[3];
                *px = [px[0] / a, px[1] / a, px[2] / a, a];
            }
        }
    }

    /// Three box blurs in each direction come close to a Gaussian one.
    fn gaussian(&mut self, sigma: f64) {
        // Each has a third of the variance: with whole pixels up to `n` away
        // and a part of the next ones.
        let variance = sigma * sigma / 3.0;
        let n = (((12.0 * variance + 1.0).sqrt() - 1.0) / 2.0).floor();
        let missing = (2.0 * n + 1.0) * (variance - n * (n + 1.0) / 3.0);
        let radius = n + missing / (2.0 * ((n + 1.0) * (n + 1.0) - variance));
        let (w, h) = (self.width, self.pixels.len() / self.width);
        let mut turned = vec![[0.0; 4]; self.pixels.len()];
        rows(&mut self.pixels, w, |_, row| box_blurs(row, radius));
        transpose(&self.pixels, w, &mut turned);
        rows(&mut turned, h, |_, row| box_blurs(row, radius));
        transpose(&turned, h, &mut self.pixels);
    }

    fn sharpen(&mut self, e: &Effect) {
        let amount = e.get(P::SharpenAmount) as f32;
        let sigma = e.get(P::SharpenRadius) * self.scale;
        if amount == 0.0 || sigma < 0.05 {
            return;
        }
        let original = self.pixels.clone();
        premultiply(&mut self.pixels);
        self.gaussian(sigma);
        for (px, old) in self.pixels.iter_mut().zip(original) {
            let a = px[3].max(f32::EPSILON);
            for c in 0..3 {
                px[c] = (old[c] + amount * (old[c] - px[c] / a)).clamp(0.0, 1.0);
            }
            px[3] = old[3];
        }
    }

    /// Averages blocks that are laid out from the middle of the picture.
    fn pixelate(&mut self, size: f64) {
        let size = size * self.scale;
        if size <= 1.0 {
            return;
        }
        premultiply(&mut self.pixels);
        let [left, top, right, bottom] = self.kept;
        let height = self.pixels.len() / self.width;
        let blocks = |origin: u32, middle: f64, length: usize| {
            let index = move |i: usize| {
                ((f64::from(origin) + i as f64 + 0.5 - middle) / size).floor() as i64
            };
            let mut ends: Vec<usize> = (1..length).filter(|i| index(*i) != index(*i - 1)).collect();
            ends.push(length);
            ends
        };
        let columns = blocks(self.origin.0, (left + right) / 2.0, self.width);
        let lines = blocks(self.origin.1, (top + bottom) / 2.0, height);
        let mut y0 = 0;
        for y1 in lines {
            let mut x0 = 0;
            for &x1 in &columns {
                let mut sum = [0.0; 4];
                for y in y0..y1 {
                    for px in &self.pixels[y * self.width..][x0..x1] {
                        sum = add(sum, *px, 1.0);
                    }
                }
                let a = sum[3].max(f32::EPSILON);
                let alpha = sum[3] / ((x1 - x0) * (y1 - y0)) as f32;
                let mean = [sum[0] / a, sum[1] / a, sum[2] / a, alpha];
                for y in y0..y1 {
                    self.pixels[y * self.width..][x0..x1].fill(mean);
                }
                x0 = x1;
            }
            y0 = y1;
        }
    }

    fn vignette(&mut self, e: &Effect) {
        let [left, top, right, bottom] = self.kept;
        let (amount, size) = (e.get(P::VignetteAmount), e.get(P::VignetteSize));
        let soft = e.get(P::VignetteSoftness).max(1e-3);
        self.each(|px, x, y| {
            let dx = (2.0 * x - left - right) / (right - left);
            let dy = (2.0 * y - top - bottom) / (bottom - top);
            // 1 in the corners.
            let distance = dx.hypot(dy) / std::f64::consts::SQRT_2;
            let light = 1.0 - amount * smooth((distance - size) / soft);
            for c in &mut px[..3] {
                *c *= light as f32;
            }
        });
    }

    fn grain(&mut self, e: &Effect) {
        let amount = e.get(P::GrainAmount) as f32 * 0.5;
        let size = (e.get(P::GrainSize) * self.scale).max(1.0);
        let frame = self.frame as u64;
        self.each(|px, x, y| {
            let cell = ((x / size) as u64, (y / size) as u64);
            let n = noise(cell.0, cell.1, frame) * amount;
            for c in &mut px[..3] {
                *c = (*c + n).clamp(0.0, 1.0);
            }
        });
    }

    /// Makes a colour transparent, by its direction from grey.
    fn chroma_key(&mut self, e: &Effect) {
        let key = chroma(hue_colour(e.get(P::KeyHue)));
        let full = key[0].hypot(key[1]);
        let key = [key[0] / full, key[1] / full];
        let high = 1.0 - e.get(P::KeyTolerance) as f32;
        let low = high * (1.0 - e.get(P::KeySoftness) as f32);
        let spill = e.get(P::KeySpill) as f32;
        self.each(|px, _, _| {
            let rgb = [px[0], px[1], px[2]];
            let [b, r] = chroma(rgb);
            let along = b * key[0] + r * key[1];
            let beside = (b * key[1] - r * key[0]).abs();
            // How much of the key colour there is, 1 when it is pure.
            let part = (along - beside).max(0.0) / full;
            if part <= low {
                return;
            }
            let gone = f64::from((part - low) / (high - low).max(1e-4));
            px[3] *= 1.0 - smooth(gone) as f32;
            let less = spill * part * full;
            let rgb = from_chroma(luma(rgb), [b - less * key[0], r - less * key[1]]);
            px[..3].copy_from_slice(&rgb.map(|v| v.clamp(0.0, 1.0)));
        });
    }
}

/// Runs `f` for every row of `width` pixels, on all processor cores.
fn rows(pixels: &mut [Pixel], width: usize, f: impl Fn(usize, &mut [Pixel]) + Sync) {
    let height = pixels.len() / width;
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    // Small pictures are done before the threads would have started.
    let threads = cores.min(pixels.len() / 20_000).max(1);
    let run = |first: usize, part: &mut [Pixel]| {
        for (i, row) in part.chunks_exact_mut(width).enumerate() {
            f(first + i, row);
        }
    };
    if threads == 1 {
        run(0, pixels);
        return;
    }
    let each = height.div_ceil(threads);
    std::thread::scope(|s| {
        for (i, part) in pixels.chunks_mut(each * width).enumerate() {
            let run = &run;
            s.spawn(move || run(i * each, part));
        }
    });
}

fn transpose(from: &[Pixel], width: usize, to: &mut [Pixel]) {
    let height = from.len() / width;
    rows(to, height, |x, row| {
        for (y, px) in row.iter_mut().enumerate() {
            *px = from[y * width + x];
        }
    });
}

fn premultiply(pixels: &mut [Pixel]) {
    for px in pixels {
        let a = px[3];
        *px = [px[0] * a, px[1] * a, px[2] * a, a];
    }
}

fn add(sum: Pixel, px: Pixel, weight: f32) -> Pixel {
    std::array::from_fn(|c| sum[c] + px[c] * weight)
}

/// The edges go on beyond the row. Fractions of a pixel count, so that an
/// animated radius does not jump.
fn box_blurs(row: &mut [Pixel], radius: f64) {
    let whole = radius.floor() as usize;
    let part = (radius - radius.floor()) as f32;
    let norm = 1.0 / (2.0 * radius as f32 + 1.0);
    let last = row.len() - 1;
    let mut old = vec![[0.0; 4]; row.len()];
    for _ in 0..3 {
        old.copy_from_slice(row);
        let at = |i: usize, by: isize| old[i.saturating_add_signed(by).min(last)];
        let reach = whole as isize;
        let mut sum = [0.0; 4];
        for i in -reach..=reach {
            sum = add(sum, at(0, i), 1.0);
        }
        for (i, px) in row.iter_mut().enumerate() {
            let ends = add(at(i, -reach - 1), at(i, reach + 1), 1.0);
            *px = add(sum, ends, part).map(|v| v * norm);
            sum = add(add(sum, at(i, reach + 1), 1.0), at(i, -reach), -1.0);
        }
    }
}

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Always the same number from -1 to 1 for the same place and frame.
fn noise(x: u64, y: u64, frame: u64) -> f32 {
    let mut h = x
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(y.wrapping_mul(0xC2B2_AE3D_27D4_EB4F))
        .wrapping_add(frame.wrapping_mul(0x1656_67B1_9E37_79F9));
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 31;
    // The sum of two is more often close to 0, like film grain.
    let half = |v: u64| (v & 0xFFFF) as f32 / 65535.0;
    half(h) + half(h >> 16) - 1.0
}

/// Rec. 709, like most of the video that is edited.
const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

pub(crate) fn luma(rgb: [f32; 3]) -> f32 {
    rgb[0] * LUMA[0] + rgb[1] * LUMA[1] + rgb[2] * LUMA[2]
}

/// Blue and red difference to the luma, each from -0.5 to 0.5.
pub(crate) fn chroma(rgb: [f32; 3]) -> [f32; 2] {
    let y = luma(rgb);
    [
        (rgb[2] - y) / (2.0 * (1.0 - LUMA[2])),
        (rgb[0] - y) / (2.0 * (1.0 - LUMA[0])),
    ]
}

fn from_chroma(y: f32, [b, r]: [f32; 2]) -> [f32; 3] {
    let blue = y + b * 2.0 * (1.0 - LUMA[2]);
    let red = y + r * 2.0 * (1.0 - LUMA[0]);
    let green = (y - red * LUMA[0] - blue * LUMA[2]) / LUMA[1];
    [red, green, blue]
}

/// The pure colour at an angle of the colour wheel, red at 0.
fn hue_colour(degrees: f64) -> [f32; 3] {
    let h = (degrees / 60.0).rem_euclid(6.0) as f32;
    [
        ((h - 3.0).abs() - 1.0).clamp(0.0, 1.0),
        (2.0 - (h - 2.0).abs()).clamp(0.0, 1.0),
        (2.0 - (h - 4.0).abs()).clamp(0.0, 1.0),
    ]
}

/// Applies `effects` to a small RGBA picture, to show what they do.
pub fn preview_effects(effects: &[Effect], rgba: &mut [u8], width: usize) {
    let height = rgba.len() / 4 / width;
    let mut picture = frame::Video::new(format::Pixel::RGBA, width as u32, height as u32);
    let stride = picture.stride(0);
    for (y, row) in rgba.chunks_exact(width * 4).enumerate() {
        picture.data_mut(0)[y * stride..][..width * 4].copy_from_slice(row);
    }
    let mut region = Region {
        pixels: Vec::new(),
        width,
        origin: (0, 0),
        kept: [0.0, 0.0, width as f64, height as f64],
        scale: height as f64,
        frame: 0,
    };
    region.read(&picture, (0, 0), mirrored(effects));
    region.apply(effects);
    let picture = region.write();
    let stride = picture.stride(0);
    for (y, row) in rgba.chunks_exact_mut(width * 4).enumerate() {
        row.copy_from_slice(&picture.data(0)[y * stride..][..width * 4]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 40;
    const H: usize = 20;

    fn applied(
        kind: EffectKind,
        values: &[(P, f64)],
        pixel: impl Fn(usize, usize) -> [u8; 4],
    ) -> Vec<[u8; 4]> {
        let mut e = Effect::new(kind);
        for (param, value) in values {
            e.set(*param, *value);
        }
        let mut rgba: Vec<u8> = (0..W * H).flat_map(|i| pixel(i % W, i / W)).collect();
        preview_effects(&[e], &mut rgba, W);
        rgba.as_chunks::<4>().0.to_vec()
    }

    fn step(x: usize, _: usize) -> [u8; 4] {
        if x < W / 2 {
            [0, 0, 0, 255]
        } else {
            [200, 200, 200, 255]
        }
    }

    #[test]
    fn blur_softens_an_edge_and_keeps_flat_areas() {
        let out = applied(EffectKind::Blur, &[(P::BlurRadius, 0.1)], step);
        let row: Vec<u8> = out[..W].iter().map(|p| p[0]).collect();
        assert_eq!((row[0], row[W - 1]), (0, 200));
        assert!(row.is_sorted(), "{row:?}");
        assert!((95..=105).contains(&((u16::from(row[19]) + u16::from(row[20])) / 2)));
        // One standard deviation (2 px) away, 16 % of the step are left.
        let near = f32::from(row[17]) * 0.5 + f32::from(row[18]) * 0.5;
        assert!((near / 200.0 - 0.16).abs() < 0.03, "{near}");
        let same = applied(EffectKind::Blur, &[(P::BlurRadius, 0.0)], step);
        assert_eq!(same[W / 2][0], 200);
    }

    #[test]
    fn blur_does_not_mix_in_the_colour_of_transparent_pixels() {
        let half = |x, _| {
            if x < W / 2 {
                [0, 255, 0, 0]
            } else {
                [200, 0, 0, 255]
            }
        };
        let out = applied(EffectKind::Blur, &[(P::BlurRadius, 0.1)], half);
        let edge = out[W / 2 - 1];
        assert_eq!(edge[1], 0);
        assert!(edge[3] > 50 && edge[3] < 200, "{edge:?}");
    }

    #[test]
    fn sharpen_adds_contrast_at_edges_only() {
        let values = [(P::SharpenAmount, 1.0), (P::SharpenRadius, 0.05)];
        let grey = |x, y| step(x, y).map(|v| if v == 0 { 60 } else { v });
        let out = applied(EffectKind::Sharpen, &values, grey);
        assert_eq!((out[0][0], out[W - 1][0]), (60, 200));
        assert!(out[W / 2 - 1][0] < 50 && out[W / 2][0] > 210);
    }

    #[test]
    fn pixelate_averages_blocks() {
        let ramp = |x, _| [x as u8 * 4, 0, 0, 255];
        let out = applied(EffectKind::Pixelate, &[(P::PixelSize, 0.25)], ramp);
        assert_eq!(out[0], [8, 0, 0, 255]);
        assert_eq!(out[4], out[0]);
        assert_eq!(out[5], [28, 0, 0, 255]);
    }

    #[test]
    fn vignette_darkens_the_corners() {
        let values = [(P::VignetteAmount, 1.0), (P::VignetteSize, 0.3)];
        let out = applied(EffectKind::Vignette, &values, |_, _| [200; 4]);
        assert_eq!(out[H / 2 * W + W / 2], [200; 4]);
        assert!(out[0][0] < 20 && out[0] == [out[W * H - 1][0], out[0][1], out[0][2], 200]);
    }

    #[test]
    fn grain_is_the_same_for_the_same_frame() {
        let grey = |_, _| [128, 128, 128, 255];
        let first = applied(EffectKind::Grain, &[(P::GrainAmount, 0.5)], grey);
        assert_eq!(
            first,
            applied(EffectKind::Grain, &[(P::GrainAmount, 0.5)], grey)
        );
        let mean = first.iter().map(|p| f64::from(p[0])).sum::<f64>() / first.len() as f64;
        assert!((mean - 128.0).abs() < 6.0, "{mean}");
        assert!(first.iter().any(|p| p[0] > 150) && first.iter().any(|p| p[0] < 106));
        assert_ne!(noise(1, 2, 3), noise(1, 2, 4));
    }

    #[test]
    fn mirror_turns_the_picture_around() {
        let mark = |x, y| {
            if (x, y) == (0, 0) {
                [255; 4]
            } else {
                [0, 0, 0, 255]
            }
        };
        let out = applied(EffectKind::Mirror, &[], mark);
        assert_eq!(out[W - 1], [255; 4]);
        let both = applied(EffectKind::Mirror, &[(P::MirrorVertical, 1.0)], mark);
        assert_eq!(both[W * H - 1], [255; 4]);
        let mirror = Effect::new(EffectKind::Mirror);
        assert_eq!(mirrored(&[mirror.clone(), mirror]), (false, false));
    }

    #[test]
    fn chroma_key_removes_only_its_colour() {
        let colours = [
            [40, 180, 60, 255],
            [200, 150, 120, 255],
            [128, 128, 128, 255],
            [30, 60, 200, 255],
        ];
        let out = applied(EffectKind::ChromaKey, &[], |x, _| colours[x % 4]);
        assert_eq!(out[0][3], 0);
        assert_eq!(out[1..4], colours[1..4]);
        // The blue one instead.
        let out = applied(EffectKind::ChromaKey, &[(P::KeyHue, 230.0)], |x, _| {
            colours[x % 4]
        });
        assert_eq!(
            [out[0][3], out[1][3], out[2][3], out[3][3]],
            [255, 255, 255, 0]
        );
    }

    #[test]
    fn threads_see_every_row() {
        let mut pixels = vec![[0.0; 4]; 400 * 300];
        rows(&mut pixels, 400, |y, row| row.fill([y as f32; 4]));
        assert!((0..300).all(|y| pixels[y * 400 + 399][0] == y as f32));
    }
}
