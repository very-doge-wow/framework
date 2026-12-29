use crate::MediaError;
use crate::effects::{self, Region};
use crate::video::{Fitter, VideoReader};
use ffmpeg_next::{format, frame};
use framework_core::{
    Clip, ClipId, Crop, Cut, Effect, Generator, MediaKind, Project, Time, TrackKind, Transform,
    TransitionKind,
};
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
    /// Transparent scratch layers for the two clips of a transition.
    outgoing: Vec<u8>,
    incoming: Vec<u8>,
    /// Last picture region rendered per generator clip, reused while it is unchanged.
    generated: HashMap<ClipId, (GeneratedKey, frame::Video, u32, u32)>,
    /// Last picture with effects per clip, reused while nothing changes.
    affected: HashMap<ClipId, (AffectedKey, frame::Video, (u32, u32))>,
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
            outgoing: Vec::new(),
            incoming: Vec::new(),
            generated: HashMap::new(),
            affected: HashMap::new(),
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
        let tracks = project
            .tracks
            .iter()
            .filter(|tr| tr.kind == TrackKind::Video && !tr.hidden && project.lane_active(tr));
        for track in tracks {
            if let Some(cut) = track.cut_at(t) {
                self.draw_cut(project, &cut, t)?;
            } else if let Some(clip) = track.clip_at(t) {
                let transform = clip.transform_at(t).clamped();
                self.draw_clip(project, clip, t, Target::Canvas, transform)?;
            }
        }
        let (width, height) = (self.width, self.height);
        self.generated.retain(|id, _| {
            project
                .tracks
                .iter()
                .flat_map(|tr| &tr.clips)
                .any(|c| c.id == *id && keep(c))
        });
        let drawn: Vec<ClipId> = self.boxes.iter().map(|b| b.clip).collect();
        self.affected.retain(|id, _| drawn.contains(id));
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

    /// Draws both clips of a transition at `t`.
    fn draw_cut(&mut self, project: &Project, cut: &Cut, t: Time) -> Result<(), MediaError> {
        let p = cut.progress(t);
        let (from, to) = (cut.outgoing, cut.incoming);
        let (mut a, mut b) = (from.transform_at(t).clamped(), to.transform_at(t).clamped());
        let mix = |canvas: &mut [u8], outgoing: &[u8], incoming: &[u8], size| {
            mix_layers(canvas, outgoing, incoming, size, |_, _| p);
        };
        match cut.transition.kind {
            TransitionKind::Dissolve => {
                self.draw_pair(project, cut, t, a, b)?;
                let size = self.size();
                mix(&mut self.canvas, &self.outgoing, &self.incoming, size);
            }
            TransitionKind::Zoom => {
                a.scale *= 1.0 + p;
                b.scale *= 2.0 - p;
                self.draw_pair(project, cut, t, a, b)?;
                let size = self.size();
                mix(&mut self.canvas, &self.outgoing, &self.incoming, size);
            }
            TransitionKind::Wipe {
                direction,
                softness,
            } => {
                self.draw_pair(project, cut, t, a, b)?;
                let (w, h) = (f64::from(self.width), f64::from(self.height));
                let soft = softness.clamp(0.0, 1.0);
                let reveal = move |x: f64, y: f64| {
                    let (vx, vy) = direction.vector();
                    // 0 on the side the incoming picture enters from, 1 opposite.
                    let u = if vx != 0.0 {
                        if vx < 0.0 { 1.0 - x / w } else { x / w }
                    } else if vy < 0.0 {
                        1.0 - y / h
                    } else {
                        y / h
                    };
                    if soft > 0.0 {
                        ((p * (1.0 + soft) - u) / soft).clamp(0.0, 1.0)
                    } else {
                        f64::from(u8::from(u < p))
                    }
                };
                let size = self.size();
                mix_layers(
                    &mut self.canvas,
                    &self.outgoing,
                    &self.incoming,
                    size,
                    reveal,
                );
            }
            TransitionKind::Shape { shape, softness } => {
                self.draw_pair(project, cut, t, a, b)?;
                let (w, h) = (f64::from(self.width), f64::from(self.height));
                let aspect = w / h;
                let reach = |x: f64, y: f64| {
                    shape.reach((x - w / 2.0) / (h / 2.0), (y - h / 2.0) / (h / 2.0), aspect)
                };
                // The size at which the shape covers the whole frame.
                let full = (0..=64)
                    .flat_map(|i| {
                        let f = f64::from(i) / 64.0;
                        [(f * w, 0.0), (f * w, h), (0.0, f * h), (w, f * h)]
                    })
                    .map(|(x, y)| reach(x, y))
                    .fold(0.0, f64::max);
                let soft = softness.clamp(0.0, 1.0) * full;
                let size = p * (full + soft);
                let reveal = |x: f64, y: f64| {
                    let r = reach(x, y);
                    if soft > 0.0 {
                        ((size - r) / soft).clamp(0.0, 1.0)
                    } else {
                        f64::from(u8::from(r < size))
                    }
                };
                let dims = self.size();
                mix_layers(
                    &mut self.canvas,
                    &self.outgoing,
                    &self.incoming,
                    dims,
                    reveal,
                );
            }
            TransitionKind::Dip { colour } => {
                let (clip, transform, amount) = if p < 0.5 {
                    (from, a, p * 2.0)
                } else {
                    (to, b, (1.0 - p) * 2.0)
                };
                self.draw_clip(project, clip, t, Target::Canvas, transform)?;
                fill(&mut self.canvas, colour, amount);
            }
            TransitionKind::Push { direction }
            | TransitionKind::Slide { direction }
            | TransitionKind::SlideOut { direction } => {
                let (vx, vy) = direction.vector();
                let kind = cut.transition.kind;
                let slide_out = matches!(kind, TransitionKind::SlideOut { .. });
                if !matches!(kind, TransitionKind::Slide { .. }) {
                    a.x += vx * p;
                    a.y += vy * p;
                }
                if !slide_out {
                    b.x -= vx * (1.0 - p);
                    b.y -= vy * (1.0 - p);
                }
                // The moving picture is drawn on top.
                if slide_out {
                    self.draw_clip(project, to, t, Target::Canvas, b)?;
                    self.draw_clip(project, from, t, Target::Canvas, a)?;
                } else {
                    self.draw_clip(project, from, t, Target::Canvas, a)?;
                    self.draw_clip(project, to, t, Target::Canvas, b)?;
                }
            }
        }
        Ok(())
    }

    /// Draws the outgoing and incoming clips into their cleared scratch layers.
    fn draw_pair(
        &mut self,
        project: &Project,
        cut: &Cut,
        t: Time,
        a: Transform,
        b: Transform,
    ) -> Result<(), MediaError> {
        let len = self.canvas.len();
        for layer in [&mut self.outgoing, &mut self.incoming] {
            layer.clear();
            layer.resize(len, 0);
        }
        self.draw_clip(project, cut.outgoing, t, Target::Outgoing, a)?;
        self.draw_clip(project, cut.incoming, t, Target::Incoming, b)
    }

    /// Draws `clip` at `t` with `transform` onto `target`. During a transition
    /// `t` may lie just outside the clip; its media then plays on.
    fn draw_clip(
        &mut self,
        project: &Project,
        clip: &Clip,
        t: Time,
        target: Target,
        transform: Transform,
    ) -> Result<(), MediaError> {
        let (width, height) = (self.width, self.height);
        let inside = t.max(clip.start).min(clip.end());
        // Invisible clips still get a box for the preview handles, but their
        // media may be missing without failing the frame.
        let opacity = transform.opacity * clip.fade_gain(inside);
        let invisible = opacity <= 0.0;
        let crop = clip.crop_at(t);
        if invisible && !self.handles {
            return Ok(());
        }
        let effects = Effects {
            list: project.effects_at(clip, t),
            frame: t.to_frames_floor(project.settings.frame_rate),
        };
        if let Some(generator) = clip.generator_at(t) {
            let layer = Layer {
                clip: clip.id,
                target,
                opacity,
                effects,
            };
            self.draw_generated(layer, generator, transform, crop);
            return Ok(());
        }
        let Some(asset) = clip.media.and_then(|id| project.media(id)) else {
            return Ok(());
        };
        let source = asset.source();
        let (_, reader, fitter) = match self.layers.entry(clip.id) {
            std::collections::hash_map::Entry::Occupied(e) if e.get().0 == source => e.into_mut(),
            e => {
                let reader = match VideoReader::open(&source, asset.kind() == MediaKind::Image) {
                    Ok(reader) => reader,
                    Err(_) if invisible => return Ok(()),
                    Err(e) => return Err(e),
                };
                let fitter = Fitter::new(format::Pixel::RGBA, width, height);
                e.insert_entry((source, reader, fitter)).into_mut()
            }
        };
        let orientation = reader.orientation();
        let pixel_aspect = reader.pixel_aspect();
        let (frame, src) = match reader.frame_with_id(clip.source_time(t).max(Time::ZERO)) {
            Ok(Some(found)) => found,
            Ok(None) => return Ok(()),
            Err(_) if invisible => return Ok(()),
            Err(e) => return Err(e),
        };
        let unit = fitter.picture_size(src, orientation, pixel_aspect, (1.0, 1.0));
        self.boxes.push(LayerBox {
            clip: clip.id,
            width: f64::from(unit.0) / f64::from(width),
            height: f64::from(unit.1) / f64::from(height),
        });
        if invisible {
            return Ok(());
        }
        let size = fitter.picture_size(
            src,
            orientation,
            pixel_aspect,
            (transform.scale, transform.height_scale()),
        );
        let placement = Placement::new((width, height), size, &transform).cropped(crop);
        if let Some(region) = placement.region(&effects.list) {
            let (picture, px, py) =
                fitter.picture_region((frame, src), orientation, size, region)?;
            let source = PictureId::Frame(frame, region);
            let affected = &mut self.affected;
            let (picture, (px, py)) =
                effects.apply(affected, clip.id, (source, picture), (px, py), &placement);
            let canvas = match target {
                Target::Canvas => &mut self.canvas,
                Target::Outgoing => &mut self.outgoing,
                Target::Incoming => &mut self.incoming,
            };
            placement.draw(canvas, picture, (px, py), opacity);
        }
        Ok(())
    }
}

impl Compositor {
    /// Draws a generator picture, which fills the frame at scale 1, like media.
    fn draw_generated(
        &mut self,
        layer: Layer,
        generator: Generator,
        transform: Transform,
        crop: Crop,
    ) {
        let id = layer.clip;
        let generator = generator.clamped();
        let scale = (transform.scale, transform.height_scale());
        let size = if scale == (1.0, 1.0) {
            (self.width, self.height)
        } else {
            let even = |v: u32, s: f64| ((f64::from(v) * s).round().max(2.0) as u32) & !1;
            (even(self.width, scale.0), even(self.height, scale.1))
        };
        self.boxes.push(LayerBox {
            clip: id,
            width: 1.0,
            height: 1.0,
        });
        if layer.opacity <= 0.0 {
            return;
        }
        let placement = Placement::new((self.width, self.height), size, &transform).cropped(crop);
        let Some(region) = placement.region(&layer.effects.list) else {
            return;
        };
        let key = (generator, size, region);
        if self.generated.get(&id).is_none_or(|(k, ..)| *k != key) {
            let [x0, y0, x1, y1] = region;
            let (w, h) = (x1 - x0, y1 - y0);
            let mut picture = frame::Video::new(format::Pixel::RGBA, w, h);
            let stride = picture.stride(0);
            generator.fill(picture.data_mut(0), stride, size, (x0, y0), (w, h));
            self.generated.insert(id, (key, picture, x0, y0));
        }
        let (_, picture, px, py) = &self.generated[&id];
        let (affected, source) = (&mut self.affected, PictureId::Generated(generator, region));
        let effects = &layer.effects;
        let (picture, at) = effects.apply(affected, id, (source, picture), (*px, *py), &placement);
        let canvas = match layer.target {
            Target::Canvas => &mut self.canvas,
            Target::Outgoing => &mut self.outgoing,
            Target::Incoming => &mut self.incoming,
        };
        placement.draw(canvas, picture, at, layer.opacity);
    }
}

/// How a clip's picture is drawn.
struct Layer {
    clip: ClipId,
    target: Target,
    opacity: f64,
    effects: Effects,
}

/// The effects on a clip's picture in one frame.
struct Effects {
    list: Vec<Effect>,
    frame: i64,
}

/// What a picture without effects shows, and which part of it.
#[derive(PartialEq)]
enum PictureId {
    Frame(u64, [u32; 4]),
    Generated(Generator, [u32; 4]),
}

#[derive(PartialEq)]
struct AffectedKey {
    source: PictureId,
    size: (f64, f64),
    kept: [f64; 4],
    effects: Vec<Effect>,
    /// Only for effects that change from frame to frame.
    frame: Option<i64>,
}

impl Effects {
    /// Returns `picture`, whose top-left corner is at `at`, with the effects.
    fn apply<'a>(
        &self,
        affected: &'a mut HashMap<ClipId, (AffectedKey, frame::Video, (u32, u32))>,
        clip: ClipId,
        (source, picture): (PictureId, &'a frame::Video),
        at: (u32, u32),
        placement: &Placement,
    ) -> (&'a frame::Video, (u32, u32)) {
        if self.list.is_empty() {
            return (picture, at);
        }
        let key = AffectedKey {
            source,
            size: placement.size,
            kept: placement.kept,
            effects: self.list.clone(),
            frame: effects::is_moving(&self.list).then_some(self.frame),
        };
        if affected.get(&clip).is_none_or(|(k, ..)| *k != key) {
            let mut region = Region {
                pixels: Vec::new(),
                width: 0,
                origin: at,
                kept: placement.kept,
                scale: placement.size.1,
                frame: self.frame,
            };
            if !region.read(picture, at, effects::mirrored(&self.list)) {
                return (picture, at);
            }
            region.apply(&self.list);
            affected.insert(clip, (key, region.write(), region.origin));
        }
        let (_, picture, at) = &affected[&clip];
        (picture, *at)
    }
}

type GeneratedKey = (Generator, (u32, u32), [u32; 4]);

#[derive(Clone, Copy)]
enum Target {
    Canvas,
    Outgoing,
    Incoming,
}

/// Mixes two transparent layers, `reveal(x, y)` of the incoming one, and
/// draws the result over the opaque `canvas`.
fn mix_layers(
    canvas: &mut [u8],
    outgoing: &[u8],
    incoming: &[u8],
    (w, _): (u32, u32),
    reveal: impl Fn(f64, f64) -> f64,
) {
    let w = w as usize;
    let pixels = canvas.as_chunks_mut::<4>().0.iter_mut();
    let layers = outgoing
        .as_chunks::<4>()
        .0
        .iter()
        .zip(incoming.as_chunks::<4>().0);
    for (i, (dst, (a, b))) in pixels.zip(layers).enumerate() {
        if a[3] == 0 && b[3] == 0 {
            continue;
        }
        let m = reveal((i % w) as f64 + 0.5, (i / w) as f64 + 0.5);
        let pa = f64::from(a[3]) / 255.0 * (1.0 - m);
        let pb = f64::from(b[3]) / 255.0 * m;
        let alpha = pa + pb;
        if alpha <= 0.0 {
            continue;
        }
        for c in 0..3 {
            let s = (f64::from(a[c]) * pa + f64::from(b[c]) * pb) / alpha;
            dst[c] = (s * alpha + f64::from(dst[c]) * (1.0 - alpha)).round() as u8;
        }
    }
}

/// Covers the opaque `canvas` with `colour` at `amount` opacity.
fn fill(canvas: &mut [u8], colour: [u8; 3], amount: f64) {
    let a = amount.clamp(0.0, 1.0);
    for px in canvas.as_chunks_mut::<4>().0 {
        for c in 0..3 {
            px[c] = (f64::from(colour[c]) * a + f64::from(px[c]) * (1.0 - a)).round() as u8;
        }
    }
}

/// Draws a straight-alpha colour at `alpha` over a pixel; the pixel may be transparent.
fn over(dst: &mut [u8; 4], src: [f64; 3], alpha: f64) {
    if dst[3] == 255 {
        for c in 0..3 {
            dst[c] = (src[c] * alpha + f64::from(dst[c]) * (1.0 - alpha)).round() as u8;
        }
        return;
    }
    let da = f64::from(dst[3]) / 255.0;
    let out = alpha + da * (1.0 - alpha);
    if out <= 0.0 {
        return;
    }
    for c in 0..3 {
        dst[c] = ((src[c] * alpha + f64::from(dst[c]) * da * (1.0 - alpha)) / out).round() as u8;
    }
    dst[3] = (out * 255.0).round() as u8;
}

/// A picture of `size` placed on the canvas by a transform.
struct Placement {
    canvas: (u32, u32),
    size: (f64, f64),
    /// The picture pixels left after cropping: left, top, right and bottom edge.
    kept: [f64; 4],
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
            kept: [0.0, 0.0, f64::from(w), f64::from(h)],
            centre: (f64::from(cw) * (0.5 + t.x), f64::from(ch) * (0.5 + t.y)),
            cos: angle.cos(),
            sin: angle.sin(),
            straight: t.rotation.rem_euclid(360.0) == 0.0,
        }
    }

    /// Leaves out what `crop` cuts off, to whole picture pixels.
    fn cropped(mut self, crop: Crop) -> Self {
        let (w, h) = self.size;
        self.kept = [
            (crop.left * w).round(),
            (crop.top * h).round(),
            w - (crop.right * w).round(),
            h - (crop.bottom * h).round(),
        ];
        self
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
    /// with a pixel of margin for filtering and what `list` looks at around it.
    fn region(&self, list: &[Effect]) -> Option<[u32; 4]> {
        let [x0, y0, x1, y1] = self.canvas_bounds()?.map(|v| v as f64);
        let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| self.to_picture(x, y));
        let (mut u0, mut v0, mut u1, mut v1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (u, v) in corners {
            (u0, v0, u1, v1) = (u0.min(u), v0.min(v), u1.max(u), v1.max(v));
        }
        let [left, top, right, bottom] = self.kept;
        if left >= right || top >= bottom {
            return None;
        }
        let (across, down) = effects::mirrored(list);
        if across {
            (u0, u1) = (left + right - u1, left + right - u0);
        }
        if down {
            (v0, v1) = (top + bottom - v1, top + bottom - v0);
        }
        let margin = 1.0 + effects::margin(list, self.size.1);
        let r = [
            (u0.floor() - margin).clamp(left, right) as u32,
            (v0.floor() - margin).clamp(top, bottom) as u32,
            (u1.ceil() + margin).clamp(left, right) as u32,
            (v1.ceil() + margin).clamp(top, bottom) as u32,
        ];
        (r[0] < r[2] && r[1] < r[3]).then_some(r)
    }

    /// Draws `picture`, whose top-left corner is at `offset` in the picture, onto `canvas`.
    fn draw(&self, canvas: &mut [u8], picture: &frame::Video, offset: (u32, u32), opacity: f64) {
        // The picture may reach further than asked for, over cropped edges.
        let [left, top, right, bottom] = self.kept.map(|v| v.max(0.0) as u32);
        let from = (offset.0.max(left), offset.1.max(top));
        let to = (
            (offset.0 + picture.width()).min(right),
            (offset.1 + picture.height()).min(bottom),
        );
        if from.0 >= to.0 || from.1 >= to.1 {
            return;
        }
        let stride = picture.stride(0);
        let (x, y) = (from.0 - offset.0, from.1 - offset.1);
        let src = Image {
            data: &picture.data(0)[y as usize * stride + x as usize * 4..],
            stride,
            size: (to.0 - from.0, to.1 - from.1),
        };
        let offset = from;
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
                let d = (y as usize * cw + x as usize) * 4;
                let px = (&mut canvas[d..d + 4]).try_into().expect("4 bytes");
                over(px, [0, 1, 2].map(|c| acc[c] / acc[3]), acc[3] * opacity);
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

/// Draws `src` over `canvas` with its top-left corner at `(left, top)`.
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
                o.copy_from_slice(&[i[0], i[1], i[2], 255]);
            } else if a > 0 && o[3] != 255 {
                over(o, [0, 1, 2].map(|c| f64::from(i[c])), f64::from(a) / 255.0);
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
    fn transparent_layers_accumulate_alpha() {
        let src = [200u8, 100, 50, 255].repeat(4);
        let mut layer = vec![0u8; 4 * 4 * 4];
        blend(&mut layer, (4, 4), &image(&src, (2, 2)), (0, 0), 0.5);
        assert_eq!(at(&layer, 4, 0, 0), [200, 100, 50, 128]);
        assert_eq!(at(&layer, 4, 3, 3), [0, 0, 0, 0]);
        let mut px = [0, 0, 200, 128];
        over(&mut px, [200.0, 0.0, 0.0], 0.5);
        assert_eq!(px, [133, 0, 67, 192]);
        let mut empty = [0, 0, 0, 0];
        over(&mut empty, [9.0, 9.0, 9.0], 0.0);
        assert_eq!(empty, [0, 0, 0, 0]);
        let mut c = canvas(1, 1);
        fill(&mut c, [255, 255, 255], 0.5);
        assert_eq!(at(&c, 1, 0, 0), [128, 128, 128, 255]);
    }

    #[test]
    fn placement_regions_follow_position_and_rotation() {
        let t = Transform::IDENTITY;
        let p = Placement::new((8, 8), (4, 4), &t);
        assert_eq!(p.canvas_bounds(), Some([2, 2, 6, 6]));
        assert_eq!(p.region(&[]), Some([0, 0, 4, 4]));
        // Mostly off the left edge: only the right part is needed.
        let left = Transform { x: -0.6, ..t };
        let p = Placement::new((8, 8), (4, 4), &left);
        assert_eq!(p.canvas_bounds(), Some([0, 2, 2, 6]));
        assert_eq!(p.region(&[]), Some([1, 0, 4, 4]));
        let gone = Transform { x: 2.0, ..t };
        assert_eq!(Placement::new((8, 8), (4, 4), &gone).region(&[]), None);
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
