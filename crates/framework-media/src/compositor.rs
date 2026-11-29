use crate::MediaError;
use crate::video::{Fitter, VideoReader};
use ffmpeg_next::format;
use framework_core::{ClipId, MediaKind, Project, Time, TrackKind, Transform};
use std::collections::HashMap;
use std::path::PathBuf;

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
}

impl Compositor {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            layers: HashMap::new(),
            canvas: vec![0; width as usize * height as usize * 4],
        }
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Renders the frame at `t`. Decoders of clips for which `keep` is false
    /// afterwards are closed.
    pub(crate) fn render(
        &mut self,
        project: &Project,
        t: Time,
        keep: impl Fn(&framework_core::Clip) -> bool,
    ) -> Result<&[u8], MediaError> {
        for px in self.canvas.as_chunks_mut::<4>().0 {
            *px = [0, 0, 0, 255];
        }
        let clips = project
            .tracks
            .iter()
            .filter(|tr| tr.kind == TrackKind::Video && !tr.hidden && project.lane_active(tr))
            .filter_map(|tr| tr.clip_at(t));
        for clip in clips {
            let transform = clip.transform.clamped();
            let Some(asset) = project.media(clip.media) else {
                continue;
            };
            if transform.opacity <= 0.0 {
                continue;
            }
            let source = asset.source();
            let (width, height) = (self.width, self.height);
            let (_, reader, fitter) = match self.layers.entry(clip.id) {
                std::collections::hash_map::Entry::Occupied(e) if e.get().0 == source => {
                    e.into_mut()
                }
                e => {
                    let reader = VideoReader::open(&source, asset.kind() == MediaKind::Image)?;
                    let fitter = Fitter::new(format::Pixel::RGBA, width, height);
                    e.insert_entry((source, reader, fitter)).into_mut()
                }
            };
            let orientation = reader.orientation();
            let pixel_aspect = reader.pixel_aspect();
            if let Some(src) = reader.frame_at(clip.source_time(t))? {
                let picture = fitter.picture(src, orientation, pixel_aspect, transform.scale)?;
                blend(
                    &mut self.canvas,
                    (width, height),
                    picture.data(0),
                    picture.stride(0),
                    (picture.width(), picture.height()),
                    &transform,
                );
            }
        }
        self.layers.retain(|id, _| {
            project
                .tracks
                .iter()
                .flat_map(|tr| &tr.clips)
                .any(|c| c.id == *id && keep(c))
        });
        Ok(&self.canvas)
    }
}

/// Draws the straight-alpha RGBA `src` over the opaque `canvas`, centred and
/// offset by `t`, with `t.opacity`. Parts outside the canvas are clipped.
fn blend(
    canvas: &mut [u8],
    (cw, ch): (u32, u32),
    src: &[u8],
    stride: usize,
    (sw, sh): (u32, u32),
    t: &Transform,
) {
    let left = (f64::from(cw) * (0.5 + t.x) - f64::from(sw) / 2.0).round() as i64;
    let top = (f64::from(ch) * (0.5 + t.y) - f64::from(sh) / 2.0).round() as i64;
    let x0 = left.max(0);
    let x1 = (left + i64::from(sw)).min(i64::from(cw));
    let y0 = top.max(0);
    let y1 = (top + i64::from(sh)).min(i64::from(ch));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let opacity = (t.opacity * 255.0).round() as u32;
    let row_len = (x1 - x0) as usize * 4;
    for y in y0..y1 {
        let d = (y as usize * cw as usize + x0 as usize) * 4;
        let s = (y - top) as usize * stride + (x0 - left) as usize * 4;
        let dst = canvas[d..d + row_len].as_chunks_mut::<4>().0;
        let from = src[s..s + row_len].as_chunks::<4>().0;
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

    #[test]
    fn blend_positions_clips_and_mixes() {
        let src = [200u8, 100, 50, 255].repeat(4);
        let mut c = canvas(4, 4);
        blend(&mut c, (4, 4), &src, 8, (2, 2), &Transform::IDENTITY);
        assert_eq!(at(&c, 4, 1, 1), [200, 100, 50, 255]);
        assert_eq!(at(&c, 4, 0, 0), [0, 0, 0, 255]);

        // Half opacity mixes with black; an offset moves it to the corner and clips.
        let mut c = canvas(4, 4);
        let t = Transform {
            x: -0.5,
            y: -0.5,
            opacity: 0.5,
            ..Transform::IDENTITY
        };
        blend(&mut c, (4, 4), &src, 8, (2, 2), &t);
        assert_eq!(at(&c, 4, 0, 0), [100, 50, 25, 255]);
        assert_eq!(at(&c, 4, 1, 1), [0, 0, 0, 255]);

        // Transparent pixels leave the canvas alone; fully outside is a no-op.
        let clear = [255u8, 255, 255, 0].repeat(4);
        let mut c = canvas(4, 4);
        blend(&mut c, (4, 4), &clear, 8, (2, 2), &Transform::IDENTITY);
        assert_eq!(c, canvas(4, 4));
        let away = Transform {
            x: 2.0,
            ..Transform::IDENTITY
        };
        blend(&mut c, (4, 4), &src, 8, (2, 2), &away);
        assert_eq!(c, canvas(4, 4));
    }
}
