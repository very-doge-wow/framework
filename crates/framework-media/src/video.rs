use crate::MediaError;
use ffmpeg_next::{codec, format, frame, media, software::scaling, threading};
use framework_core::Time;
use std::path::Path;

/// Seeking is cheaper than decoding forward beyond this distance.
const SEEK_THRESHOLD: Time = Time::from_flicks(2 * Time::FLICKS_PER_SECOND);

/// Before the first frame of a stream that starts later than the file (audio
/// lead-in), black is shown; small encoder offsets below this show the first frame.
const LEAD_IN_TOLERANCE: Time = Time::from_flicks(Time::FLICKS_PER_SECOND / 10);

/// How decoded frames must be turned and flipped to display upright.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Orientation {
    /// Clockwise quarter turns, applied before the flips.
    pub quarter_turns: u32,
    pub hflip: bool,
    pub vflip: bool,
}

impl Orientation {
    /// Interprets a 3×3 display matrix the same way FFmpeg's autorotate does.
    pub(crate) fn from_display_matrix(m: &[i32; 9]) -> Self {
        // SAFETY: `m` points to nine valid i32 values.
        let ccw = unsafe { ffmpeg_next::ffi::av_display_rotation_get(m.as_ptr()) };
        let mut o = Self {
            quarter_turns: quarter_turns_from_angle(ccw),
            ..Self::default()
        };
        match o.quarter_turns {
            1 if m[3] > 0 => {
                o.quarter_turns = 3;
                o.vflip = true;
            }
            2 => {
                o.quarter_turns = 0;
                o.hflip = m[0] < 0;
                o.vflip = m[4] < 0;
            }
            3 if m[3] < 0 => {
                o.quarter_turns = 1;
                o.vflip = true;
            }
            0 => o.vflip = m[4] < 0,
            _ => {}
        }
        o
    }
}

/// Decodes frames from the best video stream of a file, optimised for
/// monotonically increasing requests (playback/export) but able to seek.
pub struct VideoReader {
    input: format::context::Input,
    stream_index: usize,
    decoder: codec::decoder::Video,
    time_base: (i32, i32),
    start_pts: i64,
    still: bool,
    current: Option<(Time, frame::Video)>,
    /// Counts frames moved into `current`, identifying each decoded frame.
    generation: u64,
    pending: Option<(Time, frame::Video)>,
    eof: bool,
    started: bool,
    orientation: Orientation,
    pixel_aspect: f64,
}

impl VideoReader {
    /// Opens `path`. Set `still` for images: the single frame is then returned for any time.
    pub fn open(path: &Path, still: bool) -> Result<Self, MediaError> {
        crate::init();
        let input = format::input(path).map_err(|source| MediaError::Open {
            path: path.to_owned(),
            source,
        })?;
        let stream = input
            .streams()
            .best(media::Type::Video)
            .ok_or_else(|| MediaError::NoVideo(path.to_owned()))?;
        let stream_index = stream.index();
        let tb = stream.time_base();
        let start_pts = reference_start(&input, &stream);
        let orientation = display_orientation(&stream);
        let pixel_aspect = sample_aspect(&stream);
        let mut ctx = codec::context::Context::from_parameters(stream.parameters())?;
        ctx.set_threading(threading::Config::kind(threading::Type::Frame));
        let decoder = ctx.decoder().video()?;
        Ok(Self {
            input,
            stream_index,
            decoder,
            time_base: (tb.numerator(), tb.denominator()),
            start_pts,
            still,
            current: None,
            generation: 0,
            pending: None,
            eof: false,
            started: false,
            orientation,
            pixel_aspect,
        })
    }

    pub fn width(&self) -> u32 {
        self.decoder.width()
    }

    pub fn height(&self) -> u32 {
        self.decoder.height()
    }

    /// Turns/flips needed to show the frames upright (display matrix).
    pub fn orientation(&self) -> Orientation {
        self.orientation
    }

    /// Width of one stored pixel relative to its height (e.g. 4/3 for 1440×1080 HDV).
    pub fn pixel_aspect(&self) -> f64 {
        self.pixel_aspect
    }

    /// Size of the upright picture with square pixels.
    pub fn display_size(&self) -> (f64, f64) {
        upright_size(
            (self.width(), self.height()),
            self.orientation,
            self.pixel_aspect,
        )
    }

    fn pts_to_time(&self, pts: i64) -> Time {
        Time::from_timebase(pts - self.start_pts, self.time_base.0, self.time_base.1)
    }

    fn seek(&mut self, t: Time) -> Result<(), MediaError> {
        let start = Time::from_timebase(self.start_pts, self.time_base.0, self.time_base.1);
        let ts = (t + start).to_timebase(1, ffmpeg_next::ffi::AV_TIME_BASE);
        self.input.seek(ts, ..ts)?;
        self.decoder.flush();
        self.current = None;
        self.pending = None;
        self.eof = false;
        Ok(())
    }

    fn decode_next(&mut self) -> Result<Option<(Time, frame::Video)>, MediaError> {
        loop {
            let mut decoded = frame::Video::empty();
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                let pts = decoded.timestamp().unwrap_or(self.start_pts);
                return Ok(Some((self.pts_to_time(pts), decoded)));
            }
            if self.eof {
                return Ok(None);
            }
            match self.input.packets().next() {
                Some((stream, packet)) => {
                    if stream.index() == self.stream_index {
                        self.decoder.send_packet(&packet)?;
                    }
                }
                None => {
                    self.eof = true;
                    self.decoder.send_eof()?;
                }
            }
        }
    }

    /// Returns the frame that is visible at `t` (relative to the start of the media).
    pub fn frame_at(&mut self, t: Time) -> Result<Option<&frame::Video>, MediaError> {
        Ok(self.frame_with_id(t)?.map(|(_, f)| f))
    }

    /// Like [`Self::frame_at`], plus a number that changes with every decoded frame.
    pub(crate) fn frame_with_id(
        &mut self,
        t: Time,
    ) -> Result<Option<(u64, &frame::Video)>, MediaError> {
        if self.still {
            if self.current.is_none() {
                self.current = self.decode_next()?;
                self.generation += 1;
            }
            return Ok(self.current.as_ref().map(|(_, f)| (self.generation, f)));
        }

        let behind = self.current.as_ref().is_some_and(|(ct, _)| t < *ct);
        let far_ahead = self
            .pending
            .as_ref()
            .or(self.current.as_ref())
            .is_some_and(|(pt, _)| t > *pt + SEEK_THRESHOLD);
        if behind || far_ahead || (!self.started && t > SEEK_THRESHOLD) {
            self.seek(t)?;
        }
        self.started = true;

        loop {
            if self.pending.is_none() {
                self.pending = self.decode_next()?;
            }
            match &self.pending {
                Some((pt, _)) if *pt <= t || self.current.is_none() => {
                    let first = self.current.is_none() && *pt > t;
                    self.current = self.pending.take();
                    self.generation += 1;
                    if first {
                        break;
                    }
                }
                _ => break,
            }
        }
        Ok(self
            .current
            .as_ref()
            .filter(|(ct, _)| *ct <= t + LEAD_IN_TOLERANCE)
            .map(|(_, f)| (self.generation, f)))
    }
}

/// Start of the container in `stream`'s time base. Using one origin for all
/// streams keeps the offset between late-starting audio and video.
pub(crate) fn reference_start(
    input: &format::context::Input,
    stream: &format::stream::Stream,
) -> i64 {
    let own = stream.start_time();
    // SAFETY: `input` owns a valid, opened AVFormatContext.
    let container = unsafe { (*input.as_ptr()).start_time };
    let none = ffmpeg_next::ffi::AV_NOPTS_VALUE;
    if container == none {
        return if own == none { 0 } else { own };
    }
    let base = ffmpeg_next::ffi::AVRational {
        num: 1,
        den: ffmpeg_next::ffi::AV_TIME_BASE,
    };
    // SAFETY: pure arithmetic on plain values.
    let container =
        unsafe { ffmpeg_next::ffi::av_rescale_q(container, base, stream.time_base().into()) };
    if own == none {
        container
    } else {
        container.min(own)
    }
}

/// Orientation from the stream's display matrix (phone footage).
/// The stream's sample (pixel) aspect ratio; 1.0 when unknown or invalid.
/// Like FFmpeg's `av_guess_sample_aspect_ratio`, a container override wins over the coded value.
pub(crate) fn sample_aspect(stream: &format::stream::Stream) -> f64 {
    // SAFETY: the stream and its codec parameters are valid while `stream` is borrowed.
    let (codec, container) = unsafe {
        let st = stream.as_ptr();
        (
            (*(*st).codecpar).sample_aspect_ratio,
            (*st).sample_aspect_ratio,
        )
    };
    aspect_or_square(container.num, container.den)
        .or_else(|| aspect_or_square(codec.num, codec.den))
        .unwrap_or(1.0)
}

fn aspect_or_square(num: i32, den: i32) -> Option<f64> {
    (num > 0 && den > 0).then(|| f64::from(num) / f64::from(den))
}

pub(crate) fn display_orientation(stream: &format::stream::Stream) -> Orientation {
    use ffmpeg_next::ffi;
    // SAFETY: the stream and its codec parameters are valid while `stream` is borrowed;
    // the side data is only read when FFmpeg reports a full 3×3 matrix.
    unsafe {
        let par = (*stream.as_ptr()).codecpar;
        let sd = ffi::av_packet_side_data_get(
            (*par).coded_side_data,
            (*par).nb_coded_side_data,
            ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
        );
        if sd.is_null() || (*sd).size < 9 * std::mem::size_of::<i32>() {
            return Orientation::default();
        }
        let m = std::ptr::read_unaligned((*sd).data.cast::<[i32; 9]>());
        Orientation::from_display_matrix(&m)
    }
}

/// Size of a stored picture once it is turned upright and its pixels are square.
fn upright_size((w, h): (u32, u32), o: Orientation, pixel_aspect: f64) -> (f64, f64) {
    let (w, h) = (f64::from(w) * pixel_aspect, f64::from(h));
    if o.quarter_turns % 2 == 1 {
        (h, w)
    } else {
        (w, h)
    }
}

/// Size in pixels of a picture of the given display size (see
/// [`VideoReader::display_size`]) that fits into `frame`: what a clip at
/// scale 1 covers in the output.
pub fn fitted_size((w, h): (f64, f64), frame: (u32, u32)) -> (u32, u32) {
    if w <= 0.0 || h <= 0.0 || !w.is_finite() || !h.is_finite() {
        return frame;
    }
    let scale = f64::min(f64::from(frame.0) / w, f64::from(frame.1) / h);
    let even = |v: f64| ((v.round() as u32) & !1).max(2);
    (even(w * scale).min(frame.0), even(h * scale).min(frame.1))
}

/// Converts FFmpeg's counter-clockwise display rotation into clockwise quarter turns.
pub(crate) fn quarter_turns_from_angle(ccw_degrees: f64) -> u32 {
    if !ccw_degrees.is_finite() {
        return 0;
    }
    ((-ccw_degrees / 90.0).round() as i64).rem_euclid(4) as u32
}

/// Applies `o` to a picture (dimensions must be even for YUV).
fn orient(src: &frame::Video, o: Orientation) -> frame::Video {
    let turns = o.quarter_turns % 4;
    let (w, h) = (src.width(), src.height());
    let (dw, dh) = if turns % 2 == 1 { (h, w) } else { (w, h) };
    let format = src.format();
    let mut dst = frame::Video::new(format, dw, dh);
    let bpp = bytes_per_pixel(format);
    for plane in 0..src.planes() {
        let (sx, sy) = plane_scale(format, plane);
        let (pw, ph) = ((w / sx) as usize, (h / sy) as usize);
        let (dpw, dph) = if turns % 2 == 1 { (ph, pw) } else { (pw, ph) };
        let (ss, ds) = (src.stride(plane), dst.stride(plane));
        let s = src.data(plane);
        let d = dst.data_mut(plane);
        for y in 0..ph {
            for x in 0..pw {
                let (mut dx, mut dy) = match turns {
                    1 => (ph - 1 - y, x),
                    2 => (pw - 1 - x, ph - 1 - y),
                    3 => (y, pw - 1 - x),
                    _ => (x, y),
                };
                if o.hflip {
                    dx = dpw - 1 - dx;
                }
                if o.vflip {
                    dy = dph - 1 - dy;
                }
                let si = y * ss + x * bpp;
                let di = dy * ds + dx * bpp;
                d[di..di + bpp].copy_from_slice(&s[si..si + bpp]);
            }
        }
    }
    dst
}

/// Source format, width, height and scaled width/height a cached scaler was built for.
type ScalerKey = (format::Pixel, u32, u32, u32, u32);
/// Identifies a decoded frame and the region requested from it.
type RegionKey = (u64, Orientation, (u32, u32), [u32; 4]);

/// Fits frames of arbitrary size and format into a fixed-size canvas,
/// preserving aspect ratio (letterboxing / pillarboxing).
pub(crate) struct Fitter {
    format: format::Pixel,
    width: u32,
    height: u32,
    scaler: Option<(ScalerKey, scaling::Context, frame::Video)>,
    /// The last region produced, reused while frame, size and region stay the
    /// same (e.g. while another layer is being dragged).
    region: Option<(RegionKey, frame::Video, u32, u32)>,
}

impl Fitter {
    pub(crate) fn new(format: format::Pixel, width: u32, height: u32) -> Self {
        Self {
            format,
            width,
            height,
            scaler: None,
            region: None,
        }
    }

    /// Size and even-aligned offset of a `src_w`×`src_h` picture fitted into the canvas.
    pub(crate) fn fit_rect(&self, src_w: f64, src_h: f64) -> (u32, u32, u32, u32) {
        let (w, h) = fitted_size((src_w, src_h), (self.width, self.height));
        let x = ((self.width - w) / 2) & !1;
        let y = ((self.height - h) / 2) & !1;
        (w, h, x, y)
    }

    /// Size of `src` oriented by `o` at `scale` (width, height) times the size that fits the canvas.
    pub(crate) fn picture_size(
        &self,
        src: &frame::Video,
        o: Orientation,
        pixel_aspect: f64,
        scale: (f64, f64),
    ) -> (u32, u32) {
        let (sw, sh) = upright_size((src.width(), src.height()), o, pixel_aspect);
        let (fw, fh, _, _) = self.fit_rect(sw, sh);
        if scale == (1.0, 1.0) {
            return (fw, fh);
        }
        let even = |v: u32, s: f64| ((f64::from(v) * s).round().clamp(2.0, 1e9) as u32) & !1;
        (even(fw, scale.0), even(fh, scale.1))
    }

    /// Renders the part `[x0, y0, x1, y1]` of the `size` picture of `src` (see
    /// [`Self::picture_size`]). Only that part of the source is scaled, so large
    /// zooms stay cheap. Returns the image and its top-left corner in the picture.
    pub(crate) fn picture_region(
        &mut self,
        (frame, src): (u64, &frame::Video),
        o: Orientation,
        (w, h): (u32, u32),
        [x0, y0, x1, y1]: [u32; 4],
    ) -> Result<(&frame::Video, u32, u32), MediaError> {
        let id = (frame, o, (w, h), [x0, y0, x1, y1]);
        if self.region.as_ref().is_none_or(|(k, ..)| *k != id) {
            let (image, px, py) = self.scale_region(src, o, (w, h), [x0, y0, x1, y1])?;
            self.region = Some((id, image, px, py));
        }
        let (_, image, px, py) = self.region.as_ref().expect("region produced above");
        Ok((image, *px, *py))
    }

    fn scale_region(
        &mut self,
        src: &frame::Video,
        o: Orientation,
        (w, h): (u32, u32),
        [x0, y0, x1, y1]: [u32; 4],
    ) -> Result<(frame::Video, u32, u32), MediaError> {
        let (scale_w, scale_h) = if o.quarter_turns % 2 == 1 {
            (h, w)
        } else {
            (w, h)
        };
        let (fw, fh) = (f64::from(w), f64::from(h));
        let wanted = [
            f64::from(x0) / fw,
            f64::from(y0) / fh,
            f64::from(x1) / fw,
            f64::from(y1) / fh,
        ];
        let [a0, b0, a1, b1] = to_source(wanted, o);
        let (sw, sh) = (src.width(), src.height());
        // Even crop offsets keep chroma-subsampled planes aligned.
        let lo = |v: f64, n: u32| {
            ((v * f64::from(n)).floor().max(0.0) as u32 & !1).min(n.saturating_sub(1) & !1)
        };
        let hi = |v: f64, n: u32, from: u32| {
            ((((v * f64::from(n)).ceil().max(0.0) as u32) + 1) & !1).clamp(from + 1, n)
        };
        let (cx0, cy0) = (lo(a0, sw), lo(b0, sh));
        let (cx1, cy1) = (hi(a1, sw, cx0), hi(b1, sh, cy0));
        let out_w =
            ((f64::from(cx1 - cx0) * f64::from(scale_w) / f64::from(sw)).round() as u32).max(1);
        let out_h =
            ((f64::from(cy1 - cy0) * f64::from(scale_h) / f64::from(sh)).round() as u32).max(1);
        let cropped;
        let input = if (cx0, cy0, cx1, cy1) == (0, 0, sw, sh) {
            src
        } else {
            cropped = crop(src, [cx0, cy0, cx1, cy1])?;
            &cropped
        };
        let key = (input.format(), input.width(), input.height(), out_w, out_h);
        if self.scaler.as_ref().is_none_or(|(k, _, _)| *k != key) {
            let ctx = scaling::Context::get(
                input.format(),
                input.width(),
                input.height(),
                self.format,
                out_w,
                out_h,
                scaling::Flags::BICUBIC,
            )?;
            self.scaler = Some((key, ctx, frame::Video::empty()));
        }
        let (_, ctx, scaled) = self.scaler.as_mut().expect("scaler initialised above");
        ctx.run(input, scaled)?;
        let image = if o == Orientation::default() {
            scaled.clone()
        } else {
            orient(scaled, o)
        };
        let source = [
            f64::from(cx0) / f64::from(sw),
            f64::from(cy0) / f64::from(sh),
            f64::from(cx1) / f64::from(sw),
            f64::from(cy1) / f64::from(sh),
        ];
        let [u0, v0, _, _] = to_picture(source, o);
        Ok((image, (u0 * fw).round() as u32, (v0 * fh).round() as u32))
    }
}

/// A rectangle `[x0, y0, x1, y1]` in normalised picture coordinates (after
/// orientation) mapped to normalised source coordinates (before it).
fn to_source([u0, v0, u1, v1]: [f64; 4], o: Orientation) -> [f64; 4] {
    let (u0, u1) = if o.hflip {
        (1.0 - u1, 1.0 - u0)
    } else {
        (u0, u1)
    };
    let (v0, v1) = if o.vflip {
        (1.0 - v1, 1.0 - v0)
    } else {
        (v0, v1)
    };
    match o.quarter_turns % 4 {
        1 => [v0, 1.0 - u1, v1, 1.0 - u0],
        2 => [1.0 - u1, 1.0 - v1, 1.0 - u0, 1.0 - v0],
        3 => [1.0 - v1, u0, 1.0 - v0, u1],
        _ => [u0, v0, u1, v1],
    }
}

/// The inverse of [`to_source`].
fn to_picture([a0, b0, a1, b1]: [f64; 4], o: Orientation) -> [f64; 4] {
    let [u0, v0, u1, v1] = match o.quarter_turns % 4 {
        1 => [1.0 - b1, a0, 1.0 - b0, a1],
        2 => [1.0 - a1, 1.0 - b1, 1.0 - a0, 1.0 - b0],
        3 => [b0, 1.0 - a1, b1, 1.0 - a0],
        _ => [a0, b0, a1, b1],
    };
    let (u0, u1) = if o.hflip {
        (1.0 - u1, 1.0 - u0)
    } else {
        (u0, u1)
    };
    let (v0, v1) = if o.vflip {
        (1.0 - v1, 1.0 - v0)
    } else {
        (v0, v1)
    };
    [u0, v0, u1, v1]
}

/// A view of `src` limited to `[x0, y0, x1, y1]`, sharing its pixel data.
fn crop(src: &frame::Video, [x0, y0, x1, y1]: [u32; 4]) -> Result<frame::Video, MediaError> {
    use ffmpeg_next::ffi;
    let mut out = frame::Video::empty();
    // SAFETY: both frames are valid; `out` is empty and takes its own reference.
    let r = unsafe {
        let dst = out.as_mut_ptr();
        let r = ffi::av_frame_ref(dst, src.as_ptr());
        if r < 0 {
            r
        } else {
            (*dst).crop_left = x0 as usize;
            (*dst).crop_top = y0 as usize;
            (*dst).crop_right = (src.width() - x1) as usize;
            (*dst).crop_bottom = (src.height() - y1) as usize;
            ffi::av_frame_apply_cropping(dst, ffi::AV_FRAME_CROP_UNALIGNED as std::os::raw::c_int)
        }
    };
    if r < 0 {
        return Err(ffmpeg_next::Error::from(r).into());
    }
    Ok(out)
}

fn plane_scale(format: format::Pixel, plane: usize) -> (u32, u32) {
    match (format, plane) {
        (format::Pixel::YUV420P, 1 | 2) => (2, 2),
        _ => (1, 1),
    }
}

fn bytes_per_pixel(format: format::Pixel) -> usize {
    match format {
        format::Pixel::RGBA => 4,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(w: u32, h: u32) -> frame::Video {
        let mut f = frame::Video::new(format::Pixel::RGBA, w, h);
        let stride = f.stride(0);
        for y in 0..h as usize {
            for x in 0..w as usize {
                let i = y * stride + x * 4;
                f.data_mut(0)[i..i + 4].copy_from_slice(&[
                    (y * w as usize + x) as u8 + 1,
                    0,
                    0,
                    255,
                ]);
            }
        }
        f
    }

    fn turns(quarter_turns: u32) -> Orientation {
        Orientation {
            quarter_turns,
            ..Orientation::default()
        }
    }

    fn flips(hflip: bool, vflip: bool) -> Orientation {
        Orientation {
            hflip,
            vflip,
            ..Orientation::default()
        }
    }

    #[test]
    fn display_matrices_follow_ffmpeg_autorotate() {
        const ONE: i32 = 1 << 16;
        let m = |a: i32, b: i32, c: i32, d: i32| [a, b, 0, c, d, 0, 0, 0, 1 << 30];
        let o = |quarter_turns, hflip, vflip| Orientation {
            quarter_turns,
            hflip,
            vflip,
        };
        let cases = [
            (m(ONE, 0, 0, ONE), o(0, false, false)),
            (m(0, ONE, -ONE, 0), o(1, false, false)),
            (m(0, -ONE, ONE, 0), o(3, false, false)),
            (m(-ONE, 0, 0, -ONE), o(0, true, true)),
            (m(-ONE, 0, 0, ONE), o(0, true, false)),
            (m(ONE, 0, 0, -ONE), o(0, false, true)),
            (m(0, ONE, ONE, 0), o(3, false, true)),
            (m(0, -ONE, -ONE, 0), o(1, false, true)),
        ];
        for (matrix, expected) in cases {
            assert_eq!(
                Orientation::from_display_matrix(&matrix),
                expected,
                "{matrix:?}"
            );
        }
    }

    #[test]
    fn orient_flips_after_turning() {
        let src = rgba(3, 2);
        let h = orient(&src, flips(true, false));
        assert_eq!([red(&h, 0, 0), red(&h, 2, 1)], [3, 4]);
        let v = orient(&src, flips(false, true));
        assert_eq!([red(&v, 0, 0), red(&v, 2, 1)], [4, 3]);
    }

    fn red(f: &frame::Video, x: usize, y: usize) -> u8 {
        f.data(0)[y * f.stride(0) + x * 4]
    }

    #[test]
    fn display_angles_map_to_clockwise_turns() {
        assert_eq!(quarter_turns_from_angle(0.0), 0);
        assert_eq!(quarter_turns_from_angle(-90.0), 1);
        assert_eq!(quarter_turns_from_angle(90.0), 3);
        assert_eq!(quarter_turns_from_angle(180.0), 2);
        assert_eq!(quarter_turns_from_angle(-180.0), 2);
        assert_eq!(quarter_turns_from_angle(f64::NAN), 0);
    }

    #[test]
    fn rotate_moves_pixels_clockwise() {
        // 3×2 source:  1 2 3
        //              4 5 6
        let src = rgba(3, 2);
        let r1 = orient(&src, turns(1));
        assert_eq!((r1.width(), r1.height()), (2, 3));
        assert_eq!([red(&r1, 0, 0), red(&r1, 1, 0), red(&r1, 0, 2)], [4, 1, 6]);
        let r2 = orient(&src, turns(2));
        assert_eq!((r2.width(), r2.height()), (3, 2));
        assert_eq!([red(&r2, 0, 0), red(&r2, 2, 1)], [6, 1]);
        let r3 = orient(&src, turns(3));
        assert_eq!((r3.width(), r3.height()), (2, 3));
        assert_eq!([red(&r3, 0, 0), red(&r3, 1, 0), red(&r3, 0, 2)], [3, 6, 1]);

        let mut yuv = frame::Video::new(format::Pixel::YUV420P, 4, 2);
        yuv.data_mut(0).fill(50);
        yuv.data_mut(1).fill(60);
        yuv.data_mut(2).fill(70);
        let ry = orient(&yuv, turns(1));
        assert_eq!((ry.width(), ry.height()), (2, 4));
        assert_eq!((ry.data(0)[0], ry.data(1)[0], ry.data(2)[0]), (50, 60, 70));
    }

    #[test]
    fn picture_regions_follow_rotation_scale_and_pixel_aspect() {
        let mut fitter = Fitter::new(format::Pixel::RGBA, 8, 8);
        let src = rgba(4, 2);
        // A wide 4×2 picture turned sideways becomes tall.
        assert_eq!(fitter.picture_size(&src, turns(1), 1.0, (1.0, 1.0)), (4, 8));
        assert_eq!(fitter.picture_size(&src, turns(0), 1.0, (1.0, 1.0)), (8, 4));
        assert_eq!(fitter.picture_size(&src, turns(0), 1.0, (0.5, 0.5)), (4, 2));
        // Width and height scale on their own.
        assert_eq!(fitter.picture_size(&src, turns(0), 1.0, (0.5, 1.0)), (4, 4));
        assert_eq!(fitter.picture_size(&src, turns(1), 1.0, (1.0, 0.5)), (4, 4));
        let (out, x, y) = fitter
            .picture_region((0, &src), turns(1), (4, 8), [0, 0, 4, 8])
            .unwrap();
        assert_eq!((out.width(), out.height(), x, y), (4, 8, 0, 0));
        // Only the right half of an unscaled picture: its pixels, at its position.
        let mut same = Fitter::new(format::Pixel::RGBA, 4, 2);
        let (out, x, y) = same
            .picture_region((0, &src), turns(0), (4, 2), [2, 0, 4, 2])
            .unwrap();
        assert_eq!((out.width(), out.height(), x, y), (2, 2, 2, 0));
        assert_eq!(red(out, 0, 0), red(&src, 2, 0));
        // A 4× zoom only scales the visible part (crops snap to even source pixels).
        let (out, x, y) = same
            .picture_region((0, &src), turns(0), (16, 8), [8, 4, 12, 8])
            .unwrap();
        assert_eq!((out.width(), out.height(), x, y), (8, 8, 8, 0));
        // The same request again reuses the scaled picture.
        let first = out.data(0).as_ptr();
        let (again, ..) = same
            .picture_region((0, &src), turns(0), (16, 8), [8, 4, 12, 8])
            .unwrap();
        assert_eq!(again.data(0).as_ptr(), first);
        // 2×2 stored pixels: square fits 4×4 in an 8×4 canvas, 2:1 pixels fill it.
        let wide = Fitter::new(format::Pixel::RGBA, 8, 4);
        assert_eq!(
            wide.picture_size(&rgba(2, 2), turns(0), 1.0, (1.0, 1.0)),
            (4, 4)
        );
        assert_eq!(
            wide.picture_size(&rgba(2, 2), turns(0), 2.0, (1.0, 1.0)),
            (8, 4)
        );
    }

    #[test]
    fn region_mapping_round_trips_for_every_orientation() {
        let rect = [0.1, 0.2, 0.5, 0.9];
        for q in 0..4 {
            for (h, v) in [(false, false), (true, false), (false, true), (true, true)] {
                let o = Orientation {
                    quarter_turns: q,
                    hflip: h,
                    vflip: v,
                };
                let back = to_picture(to_source(rect, o), o);
                for (a, b) in back.iter().zip(rect) {
                    assert!((a - b).abs() < 1e-12, "{o:?}");
                }
            }
        }
        // Cropping a YUV frame shares its data and keeps the requested size.
        let mut yuv = frame::Video::new(format::Pixel::YUV420P, 8, 4);
        yuv.data_mut(0).fill(77);
        let c = crop(&yuv, [2, 0, 6, 4]).unwrap();
        assert_eq!((c.width(), c.height(), c.data(0)[0]), (4, 4, 77));
    }

    #[test]
    fn fit_rect_and_pixel_aspect() {
        // 720×480 with 32:27 pixels is exactly 16:9: no black columns at 1080p.
        let hd = Fitter::new(format::Pixel::RGBA, 1920, 1080);
        assert_eq!(hd.fit_rect(720.0 * 32.0 / 27.0, 480.0), (1920, 1080, 0, 0));
        assert_eq!(hd.fit_rect(0.0, 480.0), (1920, 1080, 0, 0));
        // A phone video stored sideways and one with wide pixels.
        assert_eq!(upright_size((1920, 1080), turns(1), 1.0), (1080.0, 1920.0));
        assert_eq!(
            upright_size((1440, 1080), turns(0), 4.0 / 3.0),
            (1920.0, 1080.0)
        );
        assert_eq!(fitted_size((1080.0, 1920.0), (1920, 1080)), (608, 1080));
        assert_eq!(aspect_or_square(4, 3), Some(4.0 / 3.0));
        assert_eq!(aspect_or_square(0, 1), None);
        assert_eq!(aspect_or_square(1, 0), None);
    }

    #[test]
    fn plain_files_need_no_rotation_or_offset() {
        let dir = std::env::temp_dir().join(format!("framework-video-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plain.mp4");
        crate::synthetic::write_test_video(&path, (32, 18), 10, 5, true).unwrap();
        let reader = VideoReader::open(&path, false).unwrap();
        assert_eq!(reader.orientation(), Orientation::default());
        assert_eq!(reader.pixel_aspect(), 1.0);
        assert_eq!(reader.display_size(), (32.0, 18.0));
        let input = format::input(&path).unwrap();
        for stream in input.streams() {
            assert!(reference_start(&input, &stream) <= stream.start_time().max(0));
        }
    }
}
