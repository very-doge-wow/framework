use crate::MediaError;
use crate::video::{Fitter, VideoReader};
use ffmpeg_next::{format, frame};
use framework_core::{Clip, ClipId, MediaKind, Project, Time, TrackKind, Transform};
use std::collections::HashMap;
use std::path::PathBuf;

/// Where a composited clip's picture sits, so the editor can draw handles around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerBox {
    pub clip: ClipId,
    /// Picture size at scale 1, as a fraction of the frame width and height.
    pub width: f64,
    pub height: f64,
}

/// Layers every visible video/image clip at a time into one opaque RGBA frame,
/// lowest lane first, honouring each clip's transform and alpha.
/// Shared by preview and export so both show the same picture.
pub(crate) struct Compositor {
    width: u32,
    height: u32,
    /// Open decoder and scaler per clip, with the media source they were opened for.
    layers: HashMap<ClipId, (PathBuf, VideoReader, Fitter)>,
    /// Tightly packed RGBA, `width * height * 4` bytes.
    canvas: Vec<u8>,
    boxes: Vec<LayerBox>,
    /// Whether invisible clips are still decoded for their [`LayerBox`].
    handles: bool,
}

impl Compositor {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            layers: HashMap::new(),
            canvas: vec![0; width as usize * height as usize * 4],
            boxes: Vec::new(),
            handles: true,
        }
    }

    /// Skips invisible clips entirely, for callers that only need the pixels.
    pub(crate) fn pixels_only(mut self) -> Self {
        self.handles = false;
        self
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The clips drawn by the last [`Self::render`], bottom first.
    pub(crate) fn boxes(&self) -> &[LayerBox] {
        &self.boxes
    }

    /// Renders the frame at `t`. Decoders of clips for which `keep` is false
    /// afterwards are closed; clips not drawn release their scaled buffers.
    pub(crate) fn render(
        &mut self,
        project: &Project,
        t: Time,
        keep: impl Fn(&Clip) -> bool,
    ) -> Result<&[u8], MediaError> {
        for px in self.canvas.as_chunks_mut::<4>().0 {
            *px = [0, 0, 0, 255];
        }
        self.boxes.clear();
        let (width, height) = (self.width, self.height);
        let clips = project
            .tracks
            .iter()
            .filter(|tr| tr.kind == TrackKind::Video && !tr.hidden && project.lane_active(tr))
            .filter_map(|tr| tr.clip_at(t));
        for clip in clips {
            let transform = clip.transform.clamped();
            // Invisible clips still get a box for the preview handles, but their
            // media may be missing without failing the frame.
            let opacity = transform.opacity * clip.fade_gain(t);
            let invisible = opacity <= 0.0;
            if invisible && !self.handles {
                continue;
            }
            let Some(asset) = project.media(clip.media) else {
                continue;
            };
            let source = asset.source();
            let (_, reader, fitter) = match self.layers.entry(clip.id) {
                std::collections::hash_map::Entry::Occupied(e) if e.get().0 == source => {
                    e.into_mut()
                }
                e => {
                    let reader = match VideoReader::open(&source, asset.kind() == MediaKind::Image)
                    {
                        Ok(reader) => reader,
                        Err(_) if invisible => continue,
                        Err(e) => return Err(e),
                    };
                    let fitter = Fitter::new(format::Pixel::RGBA, width, height);
                    e.insert_entry((source, reader, fitter)).into_mut()
                }
            };
            let orientation = reader.orientation();
            let pixel_aspect = reader.pixel_aspect();
            let (frame, src) = match reader.frame_with_id(clip.source_time(t)) {
                Ok(Some(found)) => found,
                Ok(None) => continue,
                Err(_) if invisible => continue,
                Err(e) => return Err(e),
            };
            let unit = fitter.picture_size(src, orientation, pixel_aspect, 1.0);
            self.boxes.push(LayerBox {
                clip: clip.id,
                width: f64::from(unit.0) / f64::from(width),
                height: f64::from(unit.1) / f64::from(height),
            });
            if invisible {
                continue;
            }
            let size = fitter.picture_size(src, orientation, pixel_aspect, transform.scale);
            let placement = Placement::new((width, height), size, &transform);
            if let Some(region) = placement.region() {
                let (picture, px, py) =
                    fitter.picture_region((frame, src), orientation, size, region)?;
                placement.draw(&mut self.canvas, picture, (px, py), opacity);
            }
        }
        let drawn: Vec<ClipId> = self.boxes.iter().map(|b| b.clip).collect();
        self.layers.retain(|id, (_, _, fitter)| {
            let exists = project
                .tracks
                .iter()
                .flat_map(|tr| &tr.clips)
                .any(|c| c.id == *id && keep(c));
            if exists && !drawn.contains(id) {
                *fitter = Fitter::new(format::Pixel::RGBA, width, height);
            }
            exists
        });
        Ok(&self.canvas)
    }
}

/// A picture of `size` placed on the canvas by a transform.
struct Placement {
    canvas: (u32, u32),
    size: (f64, f64),
    centre: (f64, f64),
    cos: f64,
    sin: f64,
    straight: bool,
}

impl Placement {
    fn new((cw, ch): (u32, u32), (w, h): (u32, u32), t: &Transform) -> Self {
        let angle = t.rotation.to_radians();
        Self {
            canvas: (cw, ch),
            size: (f64::from(w), f64::from(h)),
            centre: (f64::from(cw) * (0.5 + t.x), f64::from(ch) * (0.5 + t.y)),
            cos: angle.cos(),
            sin: angle.sin(),
            straight: t.rotation.rem_euclid(360.0) == 0.0,
        }
    }

    /// Canvas pixels `[x0, y0, x1, y1]` the picture may cover, clipped to the canvas.
    fn canvas_bounds(&self) -> Option<[i64; 4]> {
        let (hw, hh) = (self.size.0 / 2.0, self.size.1 / 2.0);
        let ex = (hw * self.cos).abs() + (hh * self.sin).abs();
        let ey = (hw * self.sin).abs() + (hh * self.cos).abs();
        let (cx, cy) = self.centre;
        let x0 = ((cx - ex).floor() as i64).max(0);
        let y0 = ((cy - ey).floor() as i64).max(0);
        let x1 = ((cx + ex).ceil() as i64).min(i64::from(self.canvas.0));
        let y1 = ((cy + ey).ceil() as i64).min(i64::from(self.canvas.1));
        (x0 < x1 && y0 < y1).then_some([x0, y0, x1, y1])
    }

    /// Maps a canvas point to picture coordinates.
    fn to_picture(&self, x: f64, y: f64) -> (f64, f64) {
        let (dx, dy) = (x - self.centre.0, y - self.centre.1);
        (
            dx * self.cos + dy * self.sin + self.size.0 / 2.0,
            -dx * self.sin + dy * self.cos + self.size.1 / 2.0,
        )
    }

    /// The part of the picture that lands on the canvas, in picture pixels,
    /// with a pixel of margin for filtering.
    fn region(&self) -> Option<[u32; 4]> {
        let [x0, y0, x1, y1] = self.canvas_bounds()?.map(|v| v as f64);
        let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| self.to_picture(x, y));
        let (mut u0, mut v0, mut u1, mut v1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (u, v) in corners {
            (u0, v0, u1, v1) = (u0.min(u), v0.min(v), u1.max(u), v1.max(v));
        }
        let (w, h) = self.size;
        let clamp = |v: f64, max: f64| v.clamp(0.0, max) as u32;
        let r = [
            clamp(u0.floor() - 1.0, w),
            clamp(v0.floor() - 1.0, h),
            clamp(u1.ceil() + 1.0, w),
            clamp(v1.ceil() + 1.0, h),
        ];
        (r[0] < r[2] && r[1] < r[3]).then_some(r)
    }

    /// Draws `picture`, whose top-left corner is at `offset` in the picture, onto `canvas`.
    fn draw(&self, canvas: &mut [u8], picture: &frame::Video, offset: (u32, u32), opacity: f64) {
        let src = Image {
            data: picture.data(0),
            stride: picture.stride(0),
            size: (picture.width(), picture.height()),
        };
        if self.straight {
            let left = (self.centre.0 - self.size.0 / 2.0).round() as i64 + i64::from(offset.0);
            let top = (self.centre.1 - self.size.1 / 2.0).round() as i64 + i64::from(offset.1);
            blend(canvas, self.canvas, &src, (left, top), opacity);
        } else {
            self.blend_rotated(canvas, &src, offset, opacity);
        }
    }

    /// Bilinear inverse mapping for rotated pictures; edges are antialiased.
    fn blend_rotated(&self, canvas: &mut [u8], src: &Image, offset: (u32, u32), opacity: f64) {
        let Some([x0, y0, x1, y1]) = self.canvas_bounds() else {
            return;
        };
        let (pw, ph) = (i64::from(src.size.0), i64::from(src.size.1));
        let cw = self.canvas.0 as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let (u, v) = self.to_picture(x as f64 + 0.5, y as f64 + 0.5);
                let fx = u - f64::from(offset.0) - 0.5;
                let fy = v - f64::from(offset.1) - 0.5;
                let (ix, iy) = (fx.floor(), fy.floor());
                let (tx, ty) = (fx - ix, fy - iy);
                let mut acc = [0.0f64; 4];
                for (dx, dy, weight) in [
                    (0, 0, (1.0 - tx) * (1.0 - ty)),
                    (1, 0, tx * (1.0 - ty)),
                    (0, 1, (1.0 - tx) * ty),
                    (1, 1, tx * ty),
                ] {
                    let (sx, sy) = (ix as i64 + dx, iy as i64 + dy);
                    if sx < 0 || sy < 0 || sx >= pw || sy >= ph {
                        continue;
                    }
                    let i = sy as usize * src.stride + sx as usize * 4;
                    let a = f64::from(src.data[i + 3]) / 255.0 * weight;
                    for (sum, &value) in acc.iter_mut().zip(&src.data[i..i + 3]) {
                        *sum += f64::from(value) * a;
                    }
                    acc[3] += a;
                }
                if acc[3] <= 0.0 {
                    continue;
                }
                let alpha = acc[3] * opacity;
                let d = (y as usize * cw + x as usize) * 4;
                for c in 0..3 {
                    let s = acc[c] / acc[3];
                    canvas[d + c] =
                        (s * alpha + f64::from(canvas[d + c]) * (1.0 - alpha)).round() as u8;
                }
            }
        }
    }
}

/// Straight-alpha RGBA pixels.
struct Image<'a> {
    data: &'a [u8],
    stride: usize,
    size: (u32, u32),
}

/// Draws `src` over the opaque `canvas` with its top-left corner at `(left, top)`.
/// Parts outside the canvas are clipped.
fn blend(
    canvas: &mut [u8],
    (cw, ch): (u32, u32),
    src: &Image,
    (left, top): (i64, i64),
    opacity: f64,
) {
    let (sw, sh) = src.size;
    let x0 = left.max(0);
    let x1 = (left + i64::from(sw)).min(i64::from(cw));
    let y0 = top.max(0);
    let y1 = (top + i64::from(sh)).min(i64::from(ch));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let opacity = (opacity * 255.0).round() as u32;
    let row_len = (x1 - x0) as usize * 4;
    for y in y0..y1 {
        let d = (y as usize * cw as usize + x0 as usize) * 4;
        let s = (y - top) as usize * src.stride + (x0 - left) as usize * 4;
        let dst = canvas[d..d + row_len].as_chunks_mut::<4>().0;
        let from = src.data[s..s + row_len].as_chunks::<4>().0;
        for (o, i) in dst.iter_mut().zip(from) {
            let a = (u32::from(i[3]) * opacity + 127) / 255;
            if a == 255 {
                o[..3].copy_from_slice(&i[..3]);
            } else if a > 0 {
                for c in 0..3 {
                    o[c] = ((u32::from(i[c]) * a + u32::from(o[c]) * (255 - a) + 127) / 255) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(w: u32, h: u32) -> Vec<u8> {
        [0u8, 0, 0, 255].repeat((w * h) as usize)
    }

    fn at(c: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [c[i], c[i + 1], c[i + 2], c[i + 3]]
    }

    fn image(data: &[u8], size: (u32, u32)) -> Image<'_> {
        Image {
            data,
            stride: size.0 as usize * 4,
            size,
        }
    }

    #[test]
    fn blend_positions_clips_and_mixes() {
        let src = [200u8, 100, 50, 255].repeat(4);
        let mut c = canvas(4, 4);
        blend(&mut c, (4, 4), &image(&src, (2, 2)), (1, 1), 1.0);
        assert_eq!(at(&c, 4, 1, 1), [200, 100, 50, 255]);
        assert_eq!(at(&c, 4, 0, 0), [0, 0, 0, 255]);

        // Half opacity mixes with black; a negative offset clips at the corner.
        let mut c = canvas(4, 4);
        blend(&mut c, (4, 4), &image(&src, (2, 2)), (-1, -1), 0.5);
        assert_eq!(at(&c, 4, 0, 0), [100, 50, 25, 255]);
        assert_eq!(at(&c, 4, 1, 1), [0, 0, 0, 255]);

        // Transparent pixels leave the canvas alone; fully outside is a no-op.
        let clear = [255u8, 255, 255, 0].repeat(4);
        let mut c = canvas(4, 4);
        blend(&mut c, (4, 4), &image(&clear, (2, 2)), (1, 1), 1.0);
        assert_eq!(c, canvas(4, 4));
        blend(&mut c, (4, 4), &image(&src, (2, 2)), (9, 0), 1.0);
        assert_eq!(c, canvas(4, 4));
    }

    #[test]
    fn placement_regions_follow_position_and_rotation() {
        let t = Transform::IDENTITY;
        let p = Placement::new((8, 8), (4, 4), &t);
        assert_eq!(p.canvas_bounds(), Some([2, 2, 6, 6]));
        assert_eq!(p.region(), Some([0, 0, 4, 4]));
        // Mostly off the left edge: only the right part is needed.
        let left = Transform { x: -0.6, ..t };
        let p = Placement::new((8, 8), (4, 4), &left);
        assert_eq!(p.canvas_bounds(), Some([0, 2, 2, 6]));
        assert_eq!(p.region(), Some([1, 0, 4, 4]));
        let gone = Transform { x: 2.0, ..t };
        assert_eq!(Placement::new((8, 8), (4, 4), &gone).region(), None);
        // A quarter turn swaps the extents of a wide picture.
        let turned = Transform {
            rotation: 90.0,
            ..t
        };
        let p = Placement::new((8, 8), (6, 2), &turned);
        assert!(!p.straight);
        assert_eq!(p.canvas_bounds(), Some([3, 1, 5, 7]));
        let (u, v) = p.to_picture(4.0, 1.0);
        assert!((u - 0.0).abs() < 1e-9 && (v - 1.0).abs() < 1e-9, "{u} {v}");
    }

    #[test]
    fn rotated_pictures_cover_their_turned_area() {
        let src = [250u8, 0, 0, 255].repeat(12);
        let mut c = canvas(8, 8);
        let t = Transform {
            rotation: 90.0,
            ..Transform::IDENTITY
        };
        let p = Placement::new((8, 8), (6, 2), &t);
        p.blend_rotated(&mut c, &image(&src, (6, 2)), (0, 0), 1.0);
        // Now a 2×6 bar in the middle column.
        assert_eq!(at(&c, 8, 4, 2)[0], 250);
        assert_eq!(at(&c, 8, 1, 4), [0, 0, 0, 255]);
        // Through `draw`, half opacity halves the colour.
        let mut c = canvas(8, 8);
        let mut f = frame::Video::new(format::Pixel::RGBA, 6, 2);
        let stride = f.stride(0);
        for row in f.data_mut(0).chunks_mut(stride) {
            row[..24].copy_from_slice(&src[..24]);
        }
        p.draw(&mut c, &f, (0, 0), 0.5);
        assert_eq!(at(&c, 8, 4, 4)[0], 125);
    }
}
