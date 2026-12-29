use framework_core::{
    Animated, Clip, ExportProfile, MediaAsset, MediaKind, Project, Time, TrackKind,
};
use framework_media::{
    AudioMixer, AudioReader, ExportProgress, MediaError, PreviewRenderer, VideoReader, export,
    ffmpeg_version_info, probe, synthetic,
};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

struct Fixtures {
    dir: PathBuf,
    video: PathBuf,
    silent_video: PathBuf,
    long_video: PathBuf,
    image: PathBuf,
    wav: PathBuf,
}

fn fixtures() -> &'static Fixtures {
    static F: OnceLock<Fixtures> = OnceLock::new();
    F.get_or_init(|| {
        let dir =
            std::env::temp_dir().join(format!("framework-media-tests-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = Fixtures {
            video: dir.join("video.mp4"),
            silent_video: dir.join("silent.mp4"),
            long_video: dir.join("long.mp4"),
            image: dir.join("image.png"),
            wav: dir.join("tone.wav"),
            dir,
        };
        synthetic::write_test_video(&f.video, (64, 36), 10, 10, true).unwrap();
        synthetic::write_test_video(&f.silent_video, (48, 48), 10, 10, false).unwrap();
        synthetic::write_test_video(&f.long_video, (32, 18), 10, 60, true).unwrap();
        synthetic::write_test_png(&f.image, (40, 20), [10, 200, 30]).unwrap();
        synthetic::write_test_wav(&f.wav, 44_100, 1, 3.0, 16_000).unwrap();
        f
    })
}

fn tmp(name: &str) -> PathBuf {
    fixtures().dir.join(name)
}

fn luma(reader: &mut VideoReader, t: f64) -> u8 {
    let frame = reader.frame_at(Time::from_seconds(t)).unwrap().unwrap();
    let w = frame.width() as usize;
    let h = frame.height() as usize;
    frame.data(0)[(h / 2) * frame.stride(0) + w / 2]
}

fn close(a: u8, b: u8) -> bool {
    a.abs_diff(b) <= 4
}

#[test]
fn version_info_reports_gpl() {
    let info = ffmpeg_version_info();
    assert!(info.starts_with("libavcodec "), "{info}");
    assert!(info.contains("GPL"), "{info}");
}

#[test]
fn probe_classifies_media() {
    let f = fixtures();
    let v = probe(&f.video).unwrap();
    assert_eq!(v.kind, MediaKind::Video);
    let vi = v.video.as_ref().unwrap();
    assert_eq!((vi.width, vi.height), (64, 36));
    assert_eq!(vi.frame_rate.as_f64(), 10.0);
    assert_eq!(vi.codec, "h264");
    assert_eq!(v.audio.as_ref().unwrap().channels, 2);
    let d = v.duration.unwrap().as_seconds();
    assert!((0.9..1.2).contains(&d), "{d}");

    let s = probe(&f.silent_video).unwrap();
    assert_eq!(s.kind, MediaKind::Video);
    assert!(s.audio.is_none());

    let i = probe(&f.image).unwrap();
    assert_eq!(i.kind, MediaKind::Image);
    assert!(i.duration.is_none());
    assert_eq!(i.video.unwrap().width, 40);

    let a = probe(&f.wav).unwrap();
    assert_eq!(a.kind, MediaKind::Audio);
    assert_eq!(a.audio.as_ref().unwrap().sample_rate, 44_100);
    assert_eq!(a.audio.unwrap().channels, 1);
}

#[test]
fn probe_errors() {
    let missing = probe(Path::new("/definitely/not/here.mp4")).unwrap_err();
    assert!(matches!(missing, MediaError::Open { .. }));
    assert!(missing.to_string().contains("here.mp4"));
    let text = tmp("notes.txt");
    std::fs::write(&text, "not media at all").unwrap();
    assert!(probe(&text).is_err());
}

#[test]
fn video_reader_sequential_and_seeking() {
    let f = fixtures();
    let mut r = VideoReader::open(&f.long_video, false).unwrap();
    assert_eq!((r.width(), r.height()), (32, 18));
    for i in 0..5 {
        assert!(close(
            luma(&mut r, i as f64 * 0.1),
            synthetic::frame_luma(i)
        ));
    }
    // Jump far ahead (seek), then back (seek backwards).
    assert!(close(luma(&mut r, 4.5), synthetic::frame_luma(45)));
    assert!(close(luma(&mut r, 1.0), synthetic::frame_luma(10)));
    // Past the end returns the last frame.
    let end = luma(&mut r, 100.0);
    assert!(close(end, synthetic::frame_luma(59)), "end luma {end}");

    // First request far into the file seeks immediately.
    let mut r = VideoReader::open(&f.long_video, false).unwrap();
    assert!(close(luma(&mut r, 3.0), synthetic::frame_luma(30)));
}

#[test]
fn video_reader_still_and_errors() {
    let f = fixtures();
    let mut r = VideoReader::open(&f.image, true).unwrap();
    let a = r.frame_at(Time::ZERO).unwrap().unwrap().width();
    let b = r
        .frame_at(Time::from_seconds(99.0))
        .unwrap()
        .unwrap()
        .width();
    assert_eq!((a, b), (40, 40));
    assert!(matches!(
        VideoReader::open(&f.wav, false),
        Err(MediaError::NoVideo(_))
    ));
    assert!(matches!(
        VideoReader::open(Path::new("/nope.mp4"), false),
        Err(MediaError::Open { .. })
    ));
}

#[test]
fn audio_reader_mixes_and_seeks() {
    let f = fixtures();
    let mut r = AudioReader::open(&f.wav, 48_000).unwrap();
    let mut buf = vec![0.0f32; 2048];
    r.mix_into(0, &mut buf, |_| 1.0).unwrap();
    let peak = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!((0.4..0.6).contains(&peak), "{peak}");
    // Mono is duplicated to both channels.
    assert!((buf[1000] - buf[1001]).abs() < 1e-6);

    // Gain scales, and mixing adds on top of existing content.
    let mut half = vec![0.0f32; 2048];
    r.mix_into(1024, &mut half, |_| 0.5).unwrap();
    let peak_half = half.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!((0.2..0.3).contains(&peak_half), "{peak_half}");

    // Far ahead (seek), backwards (seek) and past the end (left untouched).
    let mut buf = vec![0.0f32; 512];
    r.mix_into(48_000 * 2, &mut buf, |_| 1.0).unwrap();
    assert!(buf.iter().any(|s| *s != 0.0));
    let mut buf = vec![0.0f32; 512];
    r.mix_into(100, &mut buf, |_| 1.0).unwrap();
    assert!(buf.iter().any(|s| *s != 0.0));
    let mut buf = vec![0.25f32; 512];
    r.mix_into(48_000 * 10, &mut buf, |_| 1.0).unwrap();
    assert!(buf.iter().all(|s| *s == 0.25));

    // First request far into the file.
    let mut r = AudioReader::open(&f.long_video, 48_000).unwrap();
    let mut buf = vec![0.0f32; 512];
    r.mix_into(48_000 * 4, &mut buf, |_| 1.0).unwrap();
    assert!(buf.iter().any(|s| *s != 0.0));

    assert!(matches!(
        AudioReader::open(&f.silent_video, 48_000),
        Err(MediaError::NoAudio(_))
    ));
    assert!(matches!(
        AudioReader::open(Path::new("/nope.wav"), 48_000),
        Err(MediaError::Open { .. })
    ));
}

fn asset(project: &mut Project, path: &Path) -> framework_core::MediaId {
    project.add_media(MediaAsset::new(path, probe(path).unwrap()))
}

fn tiny_profile() -> ExportProfile {
    let mut p = ExportProfile::builtin_by_id("draft-540p").unwrap();
    p.video.width = 64;
    p.video.height = 64;
    p.video.preset = "ultrafast".into();
    p
}

/// V1: video 0–1 s, V2: image 0.5–1.5 s (on top), A1: wav 0–3 s,
/// plus a hidden video track and a muted audio track that must be ignored.
fn layered_project() -> Project {
    let f = fixtures();
    let mut p = Project::new("layered");
    let video = asset(&mut p, &f.video);
    let image = asset(&mut p, &f.image);
    let wav = asset(&mut p, &f.wav);
    let silent = asset(&mut p, &f.silent_video);
    let v1 = p.default_track_for(MediaKind::Video);
    p.append_media(v1, video).unwrap();
    let v2 = p.add_track(TrackKind::Video);
    p.add_clip(
        v2,
        Clip::new(
            image,
            Time::from_seconds(0.5),
            Time::ZERO,
            Time::from_seconds(1.0),
        ),
    )
    .unwrap();
    let a1 = p.default_track_for(MediaKind::Audio);
    p.append_media(a1, wav).unwrap();
    let hidden = p.add_track(TrackKind::Video);
    p.append_media(hidden, silent).unwrap();
    p.tracks.iter_mut().find(|t| t.id == hidden).unwrap().hidden = true;
    let muted = p.add_track(TrackKind::Audio);
    p.append_media(muted, wav).unwrap();
    p.tracks.iter_mut().find(|t| t.id == muted).unwrap().muted = true;
    p
}

#[test]
fn fades_scale_mixed_audio() {
    let mut p = layered_project();
    let peak = |p: &Project| {
        let mut buf = vec![0.0f32; 960 * 2];
        AudioMixer::new(48_000).mix(p, 24_000, &mut buf).unwrap();
        buf.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    };
    let full = peak(&p);
    assert!(full > 0.1, "{full}");
    let ids: Vec<_> = p
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .map(|c| c.id)
        .collect();
    p.set_fades(&ids, Some(Time::from_seconds(1.0)), None)
        .unwrap();
    // 0.5 s into a 1 s fade in: about half as loud.
    let faded = peak(&p);
    assert!((0.4..0.6).contains(&(faded / full)), "{faded} / {full}");
}

#[test]
fn clip_and_lane_volume_scale_mixed_audio() {
    let mut p = layered_project();
    let peak = |p: &Project| {
        let mut buf = vec![0.0f32; 960 * 2];
        AudioMixer::new(48_000).mix(p, 24_000, &mut buf).unwrap();
        buf.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    };
    let full = peak(&p);
    for track in &mut p.tracks {
        track.gain_db = -12.0;
        track.clips.iter_mut().for_each(|c| c.gain_db = -8.0);
    }
    let ratio = peak(&p) / full;
    assert!((ratio - 0.1).abs() < 0.001, "{ratio}");
    p.tracks.iter_mut().for_each(|t| t.gain_db = -60.0);
    assert_eq!(peak(&p), 0.0);
}

#[test]
fn keyframes_change_picture_and_sound_over_time() {
    use framework_core::Param;
    let near = Time::from_flicks(1000);
    let mut p = Project::new("keyframes");
    let video = asset(&mut p, &fixtures().long_video);
    let v1 = p.default_track_for(MediaKind::Video);
    let id = p.append_media(v1, video).unwrap();
    let plain = p.clone();
    let clip = p.clip_mut(id).unwrap();
    for (t, opacity) in [(0.5, 0.0), (2.5, 1.0)] {
        let t = Time::from_seconds(t);
        clip.keyframes.set(Param::Opacity, t, opacity, near);
    }
    let (mut animated, mut full) = (PreviewRenderer::new(16, 16), PreviewRenderer::new(16, 16));
    let i = (8 * 16 + 8) * 4;
    for (t, opacity) in [(0.0, 0.0), (1.0, 0.25), (1.5, 0.5), (3.0, 1.0)] {
        let t = Time::from_seconds(t);
        let a = f64::from(animated.render(&p, t).unwrap().pixels[i]);
        let b = f64::from(full.render(&plain, t).unwrap().pixels[i]);
        assert!((a - b * opacity).abs() <= 2.0, "{a} vs {b} * {opacity}");
    }

    let mut p = layered_project();
    let peak = |p: &Project| {
        let mut buf = vec![0.0f32; 960 * 2];
        AudioMixer::new(48_000).mix(p, 24_000, &mut buf).unwrap();
        buf.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    };
    let full = peak(&p);
    for clip in p.tracks.iter_mut().flat_map(|t| &mut t.clips) {
        // -20 dB where the peak is measured, whatever the plain volume is.
        clip.gain_db = 6.0;
        let at = Time::from_seconds(0.4) - clip.start;
        clip.keyframes.set(Param::Volume, at, -20.0, near);
    }
    let ratio = peak(&p) / full;
    assert!((ratio - 0.1).abs() < 0.001, "{ratio}");
}

#[test]
fn exported_audio_is_as_loud_as_in_playback() {
    let mut p = layered_project();
    p.tracks.iter_mut().for_each(|t| t.gain_db = -6.0);
    let mut buf = vec![0.0f32; 48_000 * 2];
    AudioMixer::new(48_000).mix(&p, 0, &mut buf).unwrap();
    let played = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(played > 0.01, "{played}");

    let out = tmp("loudness.mp4");
    let stop = AtomicBool::new(false);
    export(&p, &tiny_profile(), &out, &stop, |_| {}).unwrap();
    let mut exported = AudioReader::open(&out, 48_000).unwrap();
    buf.fill(0.0);
    exported.mix_into(0, &mut buf, |_| 1.0).unwrap();
    let heard = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!((heard / played - 1.0).abs() < 0.15, "{heard} {played}");
}

#[test]
fn export_layered_project() {
    let project = layered_project();
    let out = tmp("layered.mp4");
    let mut last = ExportProgress {
        frame: 0,
        total_frames: 0,
    };
    export(
        &project,
        &tiny_profile(),
        &out,
        &AtomicBool::new(false),
        |p| last = p,
    )
    .unwrap();
    assert_eq!(last.frame, last.total_frames);
    assert_eq!(last.total_frames, 90);
    assert_eq!(last.fraction(), 1.0);

    let info = probe(&out).unwrap();
    let d = info.duration.unwrap().as_seconds();
    assert!((2.9..3.2).contains(&d), "{d}");
    assert_eq!(info.video.as_ref().unwrap().width, 64);
    assert_eq!(info.audio.as_ref().unwrap().sample_rate, 48_000);

    // 0.2 s: grey video; 1.2 s: green image on top (letterboxed, so the
    // centre is green and the top row black); 2.5 s: nothing -> black.
    let mut r = VideoReader::open(&out, false).unwrap();
    assert!(close(luma(&mut r, 0.2), synthetic::frame_luma(2)));
    let image_frame = r.frame_at(Time::from_seconds(1.2)).unwrap().unwrap();
    let centre = image_frame.data(0)[32 * image_frame.stride(0) + 32];
    let top = image_frame.data(0)[2];
    assert!(centre > 100, "green luma {centre}");
    assert!(top <= 20, "letterbox {top}");
    assert!(luma(&mut r, 2.5) <= 20);

    // Audio is present throughout (wav lasts 3 s).
    let mut a = AudioReader::open(&out, 48_000).unwrap();
    let mut buf = vec![0.0f32; 4096];
    a.mix_into(48_000 * 2, &mut buf, |_| 1.0).unwrap();
    assert!(buf.iter().any(|s| s.abs() > 0.1));
}

#[test]
fn export_errors_and_cancellation() {
    let profile = tiny_profile();
    let empty = Project::new("empty");
    let out = tmp("never.mp4");
    let err = export(&empty, &profile, &out, &AtomicBool::new(false), |_| {}).unwrap_err();
    assert!(matches!(err, MediaError::EmptyTimeline));

    let project = layered_project();
    let out = tmp("cancelled.mp4");
    let err = export(&project, &profile, &out, &AtomicBool::new(true), |_| {}).unwrap_err();
    assert!(matches!(err, MediaError::Cancelled));
    assert!(!out.exists());

    let bad = Path::new("/no/such/dir/out.mp4");
    let err = export(&project, &profile, bad, &AtomicBool::new(false), |_| {}).unwrap_err();
    assert!(
        matches!(err, MediaError::Open { .. } | MediaError::Ffmpeg(_)),
        "{err}"
    );

    // A clip whose media file disappeared fails cleanly.
    let gone = tmp("gone.mp4");
    std::fs::copy(&fixtures().video, &gone).unwrap();
    let mut p = Project::new("gone");
    let id = asset(&mut p, &gone);
    let v1 = p.default_track_for(MediaKind::Video);
    p.append_media(v1, id).unwrap();
    std::fs::remove_file(&gone).unwrap();
    let out = tmp("gone-out.mp4");
    assert!(export(&p, &profile, &out, &AtomicBool::new(false), |_| {}).is_err());
    assert!(!out.exists());
    // Invisible clips are not decoded for export, so their media may be gone.
    for track in &mut p.tracks {
        track
            .clips
            .retain(|c| c.media == Some(id) && track.kind == TrackKind::Video);
        for clip in &mut track.clips {
            clip.transform.opacity = 0.0;
            clip.audio_detached = true;
        }
    }
    export(&p, &profile, &out, &AtomicBool::new(false), |_| {}).unwrap();

    assert_eq!(
        ExportProgress {
            frame: 0,
            total_frames: 0
        }
        .fraction(),
        1.0
    );
}

#[test]
fn preview_renders_layers_and_gaps() {
    let project = layered_project();
    let mut r = PreviewRenderer::new(33, 21);
    assert_eq!(r.size(), (32, 20));
    let px = |img: &framework_media::RgbaImage, x: u32, y: u32| {
        let i = ((y * img.width + x) * 4) as usize;
        [
            img.pixels[i],
            img.pixels[i + 1],
            img.pixels[i + 2],
            img.pixels[i + 3],
        ]
    };
    let grey = r.render(&project, Time::from_seconds(0.2)).unwrap();
    assert_eq!(grey.pixels.len(), 32 * 20 * 4);
    // Frame 2 has luma 48 (limited range) -> roughly RGB 37.
    let [g, _, _, alpha] = px(&grey, 16, 10);
    assert!((25..50).contains(&g) && alpha == 255, "grey {g}");
    let green = r.render(&project, Time::from_seconds(1.2)).unwrap();
    let [rr, gg, bb, _] = px(&green, 16, 10);
    assert!(gg > 150 && rr < 60 && bb < 80, "{rr} {gg} {bb}");
    let black = r.render(&project, Time::from_seconds(2.5)).unwrap();
    assert_eq!(px(&black, 16, 10), [0, 0, 0, 255]);
    // Rendering an earlier time again exercises backwards access.
    assert!(r.render(&project, Time::ZERO).is_ok());
    // Missing media surfaces an error.
    let mut broken = project.clone();
    broken.media[0].path = PathBuf::from("/nope.mp4");
    let mut r2 = PreviewRenderer::new(16, 16);
    assert!(r2.render(&broken, Time::from_seconds(0.1)).is_err());
    // An invisible clip with missing media does not fail the frame.
    let id = broken.tracks[0].clips[0].id;
    let (ti, ci) = broken.locate(id).unwrap();
    broken.tracks[ti].clips[ci].transform.opacity = 0.0;
    assert!(r2.render(&broken, Time::from_seconds(0.1)).is_ok());
}

#[test]
fn synthetic_wav_error_path() {
    assert!(synthetic::write_test_wav(Path::new("/no/such/dir/x.wav"), 8000, 1, 0.1, 1).is_err());
    assert!(synthetic::write_test_png(Path::new("/no/such/dir/x.png"), (2, 2), [0, 0, 0]).is_err());
    assert!(
        synthetic::write_test_video(Path::new("/no/such/dir/x.mp4"), (16, 16), 10, 1, false)
            .is_err()
    );
}

#[test]
fn preview_composites_lower_lanes_under_transformed_clips() {
    let mut project = layered_project();
    // The image (V2) overlaps the video (V1) from 0.5 s to 1 s.
    let image = project
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .find(|c| c.start == Time::from_seconds(0.5))
        .unwrap()
        .id;
    let (ti, ci) = project.locate(image).unwrap();
    project.tracks[ti].clips[ci].transform = framework_core::Transform {
        x: 0.25,
        scale: 0.5,
        opacity: 0.5,
        ..Default::default()
    };
    let mut r = PreviewRenderer::new(32, 32);
    let img = r.render(&project, Time::from_seconds(0.8)).unwrap();
    let px = |x: u32, y: u32| {
        let i = ((y * 32 + x) * 4) as usize;
        [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]]
    };
    // Left half: only the grey video. Right of centre: half-transparent green over it.
    let [lr, lg, lb] = px(4, 16);
    let grey = lr.abs_diff(lg) < 8 && lb.abs_diff(lg) < 8 && lg > 10;
    assert!(grey, "video {lr} {lg} {lb}");
    let [rr, rg, _] = px(24, 16);
    assert!(rg > lg + 40 && rr < rg, "blend {rr} {rg}");

    // A 4× zoom (only the visible part is scaled) and a rotation render too.
    let (ti, ci) = project.locate(image).unwrap();
    project.tracks[ti].clips[ci].transform = framework_core::Transform {
        scale: 4.0,
        ..Default::default()
    };
    let img = r.render(&project, Time::from_seconds(0.8)).unwrap();
    assert!(
        img.pixels[(16 * 32 + 1) * 4 + 1] > 150,
        "zoomed image fills the frame"
    );
    assert_eq!(img.layers.len(), 2);
    // An invisible clip draws nothing but keeps its box for the preview handles.
    project.tracks[ti].clips[ci].transform.opacity = 0.0;
    let hidden = r.render(&project, Time::from_seconds(0.8)).unwrap();
    assert_eq!(hidden.layers.len(), 2);
    assert!(hidden.pixels[(16 * 32 + 1) * 4 + 1] < 150);
    project.tracks[ti].clips[ci].transform = framework_core::Transform {
        scale: 0.5,
        rotation: 45.0,
        ..Default::default()
    };
    let img = r.render(&project, Time::from_seconds(0.8)).unwrap();
    let centre = img.pixels[(16 * 32 + 16) * 4 + 1];
    let corner = img.pixels[(9 * 32 + 9) * 4 + 1];
    assert!(
        centre > 150 && corner < centre,
        "rotated diamond {centre} {corner}"
    );
}

#[test]
fn transparent_images_show_the_lanes_below() {
    let f = fixtures();
    let png = tmp("half-transparent.png");
    synthetic::write_test_png_rgba(&png, (16, 16), [255, 255, 255, 0]).unwrap();
    let mut p = Project::new("alpha");
    let video = asset(&mut p, &f.video);
    let image = asset(&mut p, &png);
    let v1 = p.default_track_for(MediaKind::Video);
    p.append_media(v1, video).unwrap();
    let v2 = p.add_track(TrackKind::Video);
    p.add_clip(
        v2,
        Clip::new(image, Time::ZERO, Time::ZERO, Time::from_seconds(1.0)),
    )
    .unwrap();
    let mut r = PreviewRenderer::new(16, 16);
    let img = r.render(&p, Time::from_seconds(0.5)).unwrap();
    let centre = &img.pixels[(8 * 16 + 8) * 4..(8 * 16 + 8) * 4 + 3];
    assert!(centre.iter().all(|&c| c < 200), "white shows: {centre:?}");
    assert!(centre[1] > 10, "video hidden: {centre:?}");
}

#[test]
fn fading_video_scales_its_opacity() {
    let f = fixtures();
    let mut p = Project::new("fade");
    let video = asset(&mut p, &f.long_video);
    let v1 = p.default_track_for(MediaKind::Video);
    let id = p.append_media(v1, video).unwrap();
    let plain = p.clone();
    p.set_fades(&[id], Some(Time::from_seconds(2.0)), None)
        .unwrap();
    let (mut faded, mut full) = (PreviewRenderer::new(16, 16), PreviewRenderer::new(16, 16));
    let i = (8 * 16 + 8) * 4;
    for (t, gain) in [(0.0, 0.0), (0.5, 0.25), (1.5, 0.75), (2.5, 1.0)] {
        let t = Time::from_seconds(t);
        let a = f64::from(faded.render(&p, t).unwrap().pixels[i]);
        let b = f64::from(full.render(&plain, t).unwrap().pixels[i]);
        assert!((a - b * gain).abs() <= 2.0, "{a} vs {b} * {gain}");
    }
}

/// Red then blue full-frame pictures on one lane, cut at the returned time.
fn two_colours(kind: framework_core::TransitionKind) -> (Project, Time) {
    // Tests run in parallel: each call writes pictures of its own.
    static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let f = fixtures();
    let (red, blue) = (
        f.dir.join(format!("red-{n}.png")),
        f.dir.join(format!("blue-{n}.png")),
    );
    synthetic::write_test_png(&red, (16, 8), [200, 0, 0]).unwrap();
    synthetic::write_test_png(&blue, (16, 8), [0, 0, 200]).unwrap();
    let mut p = Project::new("transition");
    let (red, blue) = (asset(&mut p, &red), asset(&mut p, &blue));
    let v1 = p.default_track_for(MediaKind::Video);
    p.append_media(v1, red).unwrap();
    let b = p.append_media(v1, blue).unwrap();
    p.set_transitions(&[b], Some(framework_core::Transition::new(kind)))
        .unwrap();
    let cut = p.clip(b).unwrap().start;
    (p, cut)
}

fn pixel(p: &Project, t: Time, x: usize) -> [u8; 3] {
    let frame = PreviewRenderer::new(16, 8).render(p, t).unwrap();
    let i = (4 * 16 + x) * 4;
    [frame.pixels[i], frame.pixels[i + 1], frame.pixels[i + 2]]
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 3)
}

#[test]
fn transitions_blend_the_two_clips() {
    use framework_core::{Direction, TransitionKind as K};
    let s = Time::from_seconds;
    let (p, cut) = two_colours(K::Dissolve);
    assert!(near(pixel(&p, cut - s(0.6), 8), [200, 0, 0]));
    assert!(
        near(pixel(&p, cut, 8), [100, 0, 100]),
        "{:?}",
        pixel(&p, cut, 8)
    );
    assert!(near(pixel(&p, cut + s(0.25), 8), [50, 0, 150]));
    assert!(near(pixel(&p, cut + s(0.6), 8), [0, 0, 200]));

    let (p, cut) = two_colours(K::Dip { colour: [0, 0, 0] });
    assert!(near(pixel(&p, cut - s(0.25), 8), [100, 0, 0]));
    assert!(near(pixel(&p, cut, 8), [0, 0, 0]));
    assert!(near(pixel(&p, cut + s(0.25), 8), [0, 0, 100]));

    let wipe = K::Wipe {
        direction: Direction::Left,
        softness: 0.0,
    };
    let push = K::Push {
        direction: Direction::Left,
    };
    let slide = K::Slide {
        direction: Direction::Left,
    };
    let slide_out = K::SlideOut {
        direction: Direction::Left,
    };
    // Halfway, the incoming picture covers the right half.
    for kind in [wipe, push, slide, slide_out] {
        let (p, cut) = two_colours(kind);
        assert!(near(pixel(&p, cut, 2), [200, 0, 0]), "{kind:?}");
        assert!(near(pixel(&p, cut, 13), [0, 0, 200]), "{kind:?}");
    }
    let (p, cut) = two_colours(K::Wipe {
        direction: Direction::Down,
        softness: 0.5,
    });
    assert!(near(pixel(&p, cut + s(0.49), 8), [0, 0, 200]));

    // Halfway, every shape covers the centre but not the corners.
    for shape in framework_core::Shape::ALL {
        let (p, cut) = two_colours(K::Shape {
            shape,
            softness: 0.0,
        });
        assert!(near(pixel(&p, cut, 8), [0, 0, 200]), "{shape:?}");
        let corner = PreviewRenderer::new(16, 8).render(&p, cut).unwrap().pixels[..3].to_vec();
        assert_eq!(corner, [200, 0, 0], "{shape:?}");
    }
    let (p, cut) = two_colours(K::Shape {
        shape: framework_core::Shape::Circle,
        softness: 0.3,
    });
    assert!(near(pixel(&p, cut + s(0.49), 0), [0, 0, 200]));
    let (p, cut) = two_colours(K::Zoom);
    assert!(near(pixel(&p, cut, 8), [100, 0, 100]));
}

#[test]
fn dropping_a_clip_on_its_neighbour_blends_exactly_the_overlap() {
    use framework_core::{Transition, TransitionKind as K};
    let s = Time::from_seconds;
    let (mut p, cut) = two_colours(K::Dissolve);
    let lane = p.tracks.iter().position(|t| t.clips.len() == 2).unwrap();
    let (red, blue) = (p.tracks[lane].clips[0].id, p.tracks[lane].clips[1].id);
    p.tracks[lane].clips[1].transition_in = None;
    // Blue dropped 1 s onto red: the clips are trimmed to meet 0.5 s earlier.
    p.move_clips_blending(&[blue], s(-1.0), Transition::new(K::Dissolve))
        .unwrap();
    let meet = cut - s(0.5);
    assert_eq!(p.clip(red).unwrap().end(), meet);
    assert_eq!(p.clip(blue).unwrap().start, meet);
    // Red until the overlap starts, blue from where it ends, and the two
    // blended evenly at the meeting point between them.
    assert!(near(pixel(&p, cut - s(1.2), 8), [200, 0, 0]));
    assert!(near(pixel(&p, cut - s(1.0), 8), [200, 0, 0]));
    assert!(near(pixel(&p, meet, 8), [100, 0, 100]));
    assert!(near(pixel(&p, cut - s(0.75), 8), [150, 0, 50]));
    assert!(near(pixel(&p, cut, 8), [0, 0, 200]));
    assert!(near(pixel(&p, cut + s(0.2), 8), [0, 0, 200]));
}

#[test]
fn audio_transitions_crossfade_with_equal_power() {
    let f = fixtures();
    let mut p = Project::new("crossfade");
    let wav = asset(&mut p, &f.wav);
    let a1 = p.default_track_for(MediaKind::Audio);
    let id = p.append_media(a1, wav).unwrap();
    let cut = Time::from_seconds(1.5);
    let b = p.split_clips(&[id], cut)[0];
    let rms = |p: &Project, t: Time| {
        let mut buf = vec![0.0f32; 480 * 2];
        AudioMixer::new(48_000)
            .mix(p, t.to_samples(48_000), &mut buf)
            .unwrap();
        (buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32).sqrt()
    };
    let plain = p.clone();
    p.set_transitions(
        &[b],
        Some(framework_core::Transition::new(
            framework_core::TransitionKind::Dissolve,
        )),
    )
    .unwrap();
    // Both halves play the same continuous signal, so at the cut the
    // equal-power gains add up to √2.
    let ratio = rms(&p, cut) / rms(&plain, cut);
    assert!((ratio - std::f32::consts::SQRT_2).abs() < 0.05, "{ratio}");
    let before = Time::from_seconds(0.8);
    assert!((rms(&p, before) / rms(&plain, before) - 1.0).abs() < 0.01);
}

fn rgb(img: &framework_media::RgbaImage, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * img.width + x) * 4) as usize;
    [img.pixels[i], img.pixels[i + 1], img.pixels[i + 2]]
}

fn generator_project(generator: framework_core::Generator) -> (Project, framework_core::ClipId) {
    let mut p = Project::new("generated");
    let clip = p
        .place_generator_at(generator, Time::ZERO)
        .expect("placed on a lane");
    (p, clip)
}

#[test]
fn generators_fill_the_frame_and_need_no_media() {
    use framework_core::{Generator, GradientKind};
    let (mut p, id) = generator_project(Generator::Solid {
        colour: [200, 100, 50, 255],
    });
    assert!(p.media.is_empty());
    let mut r = PreviewRenderer::new(32, 16);
    let img = r.render(&p, Time::from_seconds(1.0)).unwrap();
    assert_eq!(rgb(&img, 0, 0), [200, 100, 50]);
    assert_eq!(rgb(&img, 31, 15), [200, 100, 50]);
    assert_eq!(img.layers.len(), 1);
    assert_eq!((img.layers[0].width, img.layers[0].height), (1.0, 1.0));
    // Past the clip there is nothing.
    let after = r.render(&p, Time::from_seconds(6.0)).unwrap();
    assert_eq!(rgb(&after, 5, 5), [0, 0, 0]);
    assert!(after.layers.is_empty());

    p.update_generators(&[id], |g| {
        *g = Generator::Gradient {
            kind: GradientKind::Linear,
            from: [255, 0, 0, 255],
            to: [0, 0, 255, 255],
            start: [0.0, 0.5],
            end: [1.0, 0.5],
        }
    })
    .unwrap();
    let img = r.render(&p, Time::from_seconds(1.0)).unwrap();
    assert!(rgb(&img, 0, 8)[0] > 240 && rgb(&img, 0, 8)[2] < 15);
    assert!(rgb(&img, 31, 8)[2] > 240 && rgb(&img, 31, 8)[0] < 15);
    assert_eq!(rgb(&img, 10, 0), rgb(&img, 10, 15));
}

#[test]
fn crops_cut_off_the_edges_of_the_picture() {
    use framework_core::{Crop, Generator, Param};
    let (mut p, id) = generator_project(Generator::Solid {
        colour: [200, 100, 50, 255],
    });
    let clip = p.clip_mut(id).unwrap();
    clip.crop = Crop {
        left: 0.25,
        bottom: 0.5,
        ..Crop::default()
    };
    let mut r = PreviewRenderer::new(32, 16);
    let mut at = |p: &Project, x, y| rgb(&r.render(p, Time::from_seconds(1.0)).unwrap(), x, y);
    let (on, off) = ([200, 100, 50], [0, 0, 0]);
    assert_eq!([at(&p, 7, 0), at(&p, 8, 0)], [off, on]);
    assert_eq!([at(&p, 31, 7), at(&p, 31, 8)], [on, off]);
    // Turned upside down, the picture loses its right and top edge.
    p.clip_mut(id).unwrap().transform.rotation = 180.0;
    assert_eq!([at(&p, 26, 12), at(&p, 5, 12)], [off, on]);
    assert_eq!(at(&p, 5, 4), off);
    // Nothing is left once the edges meet.
    let clip = p.clip_mut(id).unwrap();
    clip.set_value_at(Param::CropRight, clip.start, 0.75, Time::ZERO);
    assert_eq!(at(&p, 5, 12), off);
}

#[test]
fn effects_change_clips_and_whole_lanes() {
    use framework_core::{Crop, Effect, EffectKind, EffectParam, Generator, GradientKind, Param};
    let (mut p, id) = generator_project(Generator::Gradient {
        kind: GradientKind::Linear,
        from: [0, 0, 0, 255],
        to: [255, 255, 255, 255],
        start: [0.0, 0.5],
        end: [1.0, 0.5],
    });
    let mut r = PreviewRenderer::new(64, 36);
    let mut row = |p: &Project, t: f64| {
        let frame = r.render(p, Time::from_seconds(t)).unwrap();
        (0..64).map(|x| rgb(&frame, x, 18)[0]).collect::<Vec<_>>()
    };
    let plain = row(&p, 1.0);
    assert!(plain[0] < 10 && plain[63] > 245);
    // The mirrored picture loses the edge on the side where it is cropped.
    let mirror = Effect::new(EffectKind::Mirror);
    p.clip_mut(id).unwrap().effects = vec![mirror.clone()];
    p.clip_mut(id).unwrap().crop = Crop {
        left: 0.25,
        ..Crop::default()
    };
    let cropped = row(&p, 1.0);
    let expected: Vec<u8> = [vec![0; 16], plain[16..].iter().rev().copied().collect()].concat();
    assert_eq!(cropped, expected);
    // The same on the lane, until it is switched off there.
    p.clip_mut(id).unwrap().effects.clear();
    let on = Param::Effect(mirror.id, EffectParam::Enabled);
    let lane = p
        .tracks
        .iter_mut()
        .find(|t| t.clips.iter().any(|c| c.id == id))
        .unwrap();
    lane.effects = vec![mirror];
    lane.add_keyframe(on, Time::ZERO, Time::ZERO);
    lane.set_value_at(on, Time::from_seconds(1.5), 0.0, Time::ZERO);
    assert_eq!(row(&p, 1.0), expected);
    assert_eq!(row(&p, 1.5)[16..], plain[16..]);
}

#[test]
fn effects_look_the_same_where_only_a_part_of_the_picture_is_rendered() {
    use framework_core::{Effect, EffectKind, EffectParam};
    let f = fixtures();
    let mut p = Project::new("part");
    let media = p.add_media(MediaAsset::new(f.video.clone(), probe(&f.video).unwrap()));
    let track = p.add_track(TrackKind::Video);
    let id = p.append_media(track, media).unwrap();
    let clip = p.clip_mut(id).unwrap();
    for kind in [
        EffectKind::Blur,
        EffectKind::Pixelate,
        EffectKind::Vignette,
        EffectKind::Mirror,
    ] {
        clip.effects.push(Effect::new(kind));
    }
    clip.effects[0].set(EffectParam::BlurRadius, 0.05);
    let whole = PreviewRenderer::new(64, 36).render(&p, Time::ZERO).unwrap();
    // Moved half out of the frame.
    p.clip_mut(id).unwrap().transform.x = 0.5;
    let part = PreviewRenderer::new(64, 36).render(&p, Time::ZERO).unwrap();
    for (x, y) in [(0, 0), (1, 20), (15, 9), (30, 35)] {
        let (a, b) = (rgb(&whole, x, y), rgb(&part, x + 32, y));
        assert!(a.iter().zip(b).all(|(a, b)| close(*a, b)), "{a:?} {b:?}");
    }
}

#[test]
fn crops_of_images_end_at_the_exact_pixel() {
    use framework_core::Crop;
    let f = fixtures();
    let mut p = Project::new("crop");
    let media = p.add_media(MediaAsset::new(f.image.clone(), probe(&f.image).unwrap()));
    let track = p.add_track(TrackKind::Video);
    let id = p.append_media(track, media).unwrap();
    let mut r = PreviewRenderer::new(32, 16);
    for i in 1..16u32 {
        p.clip_mut(id).unwrap().crop = Crop {
            left: f64::from(i) / 32.0,
            bottom: f64::from(i) / 16.0,
            ..Crop::default()
        };
        let frame = r.render(&p, Time::ZERO).unwrap();
        let shown = |x, y| rgb(&frame, x, y)[1] > 100;
        let (x, y) = (i, 16 - i);
        assert!(!shown(x - 1, 0) && shown(x + 1, 0), "left {i}");
        assert!(!shown(31, y) && shown(31, y - 1), "bottom {i}");
    }
}

#[test]
fn animated_generator_colours_are_rendered() {
    use framework_core::{Generator, Param};
    let (mut p, id) = generator_project(Generator::Solid {
        colour: [200, 100, 50, 255],
    });
    let near = Time::from_flicks(1);
    let clip = p.clip_mut(id).unwrap();
    for param in Param::FROM {
        clip.add_keyframe(param, clip.start, near);
    }
    let end = Time::from_seconds(2.0);
    clip.update_generator_at(end, near, |g| g.set_from([0, 200, 250, 255]));
    let mut r = PreviewRenderer::new(32, 16);
    let mut at = |t| rgb(&r.render(&p, Time::from_seconds(t)).unwrap(), 5, 5);
    assert_eq!(at(0.0), [200, 100, 50]);
    assert_eq!(at(1.0), [100, 150, 150]);
    assert_eq!(at(3.0), [0, 200, 250]);
}

#[test]
fn generators_honour_transform_opacity_and_stacking() {
    use framework_core::{Generator, Transform};
    let (mut p, base) = generator_project(Generator::Solid {
        colour: [0, 0, 200, 255],
    });
    let top = p
        .place_generator_at(
            Generator::Solid {
                colour: [200, 0, 0, 255],
            },
            Time::ZERO,
        )
        .unwrap();
    let mut r = PreviewRenderer::new(32, 32);
    // The higher lane covers the lower one.
    let img = r.render(&p, Time::from_seconds(1.0)).unwrap();
    assert_eq!(rgb(&img, 16, 16), [200, 0, 0]);
    assert_eq!(img.layers.len(), 2);
    assert_eq!(img.layers[0].clip, base);

    // Half size, moved right, half transparent: red over blue on the right, blue elsewhere.
    let (t, c) = p.locate(top).unwrap();
    p.tracks[t].clips[c].transform = Transform {
        x: 0.25,
        scale: 0.5,
        opacity: 0.5,
        ..Default::default()
    };
    let img = r.render(&p, Time::from_seconds(1.0)).unwrap();
    assert_eq!(rgb(&img, 4, 16), [0, 0, 200]);
    let [rr, _, bb] = rgb(&img, 24, 16);
    assert!(
        (95..=105).contains(&rr) && (95..=105).contains(&bb),
        "{rr} {bb}"
    );
    // Fully transparent: only the box remains for the handles.
    p.tracks[t].clips[c].transform.opacity = 0.0;
    let img = r.render(&p, Time::from_seconds(1.0)).unwrap();
    assert_eq!(rgb(&img, 24, 16), [0, 0, 200]);
    assert_eq!(img.layers.len(), 2);
    // Rotated and zoomed generators still render, and the same request twice agrees.
    p.tracks[t].clips[c].transform = Transform {
        rotation: 45.0,
        scale: 0.5,
        ..Default::default()
    };
    let a = r.render(&p, Time::from_seconds(1.0)).unwrap();
    assert_eq!(rgb(&a, 16, 16), [200, 0, 0]);
    assert_eq!(rgb(&a, 1, 1), [0, 0, 200]);
    p.tracks[t].clips[c].transform = Transform {
        scale: 4.0,
        ..Default::default()
    };
    let zoomed = r.render(&p, Time::from_seconds(1.0)).unwrap();
    assert_eq!(rgb(&zoomed, 2, 2), [200, 0, 0]);
    assert_eq!(zoomed, r.render(&p, Time::from_seconds(1.0)).unwrap());
    // Width and height scale on their own: half as wide, full height, is a
    // centred red column over the blue below.
    let mut stretched = Transform::IDENTITY;
    stretched.set_width_scale(0.5, false);
    p.tracks[t].clips[c].transform = stretched;
    let img = r.render(&p, Time::from_seconds(1.0)).unwrap();
    assert_eq!(rgb(&img, 16, 2), [200, 0, 0]);
    assert_eq!(rgb(&img, 16, 30), [200, 0, 0]);
    assert_eq!(rgb(&img, 4, 16), [0, 0, 200]);
    assert_eq!(rgb(&img, 28, 16), [0, 0, 200]);
    // Half as tall, full width: a band.
    let mut band = Transform::IDENTITY;
    band.set_height_scale(0.5, false);
    p.tracks[t].clips[c].transform = band;
    let img = r.render(&p, Time::from_seconds(1.0)).unwrap();
    assert_eq!(rgb(&img, 2, 16), [200, 0, 0]);
    assert_eq!(rgb(&img, 16, 2), [0, 0, 200]);
    assert_eq!(rgb(&img, 16, 30), [0, 0, 200]);
    // The handles' box is the fitted size at scale 1, whatever the stretch.
    assert_eq!(img.layers[1].clip, top);
    assert_eq!((img.layers[1].width, img.layers[1].height), (1.0, 1.0));
    // Removing the clip frees its cached picture.
    p.remove_clips(&[top], false).unwrap();
    let img = r.render(&p, Time::from_seconds(1.0)).unwrap();
    assert_eq!(rgb(&img, 16, 16), [0, 0, 200]);
}

#[test]
fn generators_fade_and_transition_like_media() {
    use framework_core::{Clip, Generator, Transition, TransitionKind};
    let s = Time::from_seconds;
    let mut p = Project::new("generated");
    let lane = p.tracks[0].id;
    let red = Generator::Solid {
        colour: [200, 0, 0, 255],
    };
    let blue = Generator::Solid {
        colour: [0, 0, 200, 255],
    };
    let a = p
        .add_clip(lane, Clip::generated(red, s(0.0), s(2.0)))
        .unwrap();
    let b = p
        .add_clip(lane, Clip::generated(blue, s(2.0), s(2.0)))
        .unwrap();
    p.set_fades(&[a], Some(s(1.0)), None).unwrap();
    let mut r = PreviewRenderer::new(16, 16);
    let half = rgb(&r.render(&p, s(0.5)).unwrap(), 8, 8);
    assert!((95..=105).contains(&half[0]), "{half:?}");
    assert_eq!(rgb(&r.render(&p, s(1.5)).unwrap(), 8, 8), [200, 0, 0]);
    p.set_transitions(&[b], Some(Transition::new(TransitionKind::Dissolve)))
        .unwrap();
    let mid = rgb(&r.render(&p, s(2.0)).unwrap(), 8, 8);
    assert!(
        (95..=105).contains(&mid[0]) && (95..=105).contains(&mid[2]),
        "{mid:?}"
    );
    assert_eq!(rgb(&r.render(&p, s(3.5)).unwrap(), 8, 8), [0, 0, 200]);
}

#[test]
fn generators_export_identically_to_the_preview() {
    use framework_core::{Generator, GradientKind};
    let (mut p, _) = generator_project(Generator::Gradient {
        kind: GradientKind::Linear,
        from: [230, 40, 40, 255],
        to: [40, 40, 230, 255],
        start: [0.0, 0.5],
        end: [1.0, 0.5],
    });
    let green = p
        .place_generator_at(
            Generator::Solid {
                colour: [20, 200, 20, 255],
            },
            Time::from_seconds(1.0),
        )
        .unwrap();
    let (t, c) = p.locate(green).unwrap();
    p.tracks[t].clips[c].duration = Time::from_seconds(1.0);
    p.tracks[t].clips[c].transform.scale = 0.5;
    let out = tmp("generated.mp4");
    let mut profile = tiny_profile();
    profile.video.width = 64;
    profile.video.height = 64;
    export(&p, &profile, &out, &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!(probe(&out).unwrap().video.as_ref().unwrap().width, 64);

    let mut preview = PreviewRenderer::new(64, 64);
    let mut reader = VideoReader::open(&out, false).unwrap();
    for secs in [0.2, 1.5, 3.0] {
        let t = Time::from_seconds(secs);
        let expected = preview.render(&p, t).unwrap();
        let frame = reader.frame_at(t).unwrap().unwrap();
        // The exported picture is YUV; compare its luma with the preview's
        // (swscale converts with its default BT.601 matrix).
        for (x, y) in [(4u32, 32u32), (32, 32), (60, 32)] {
            let [r, g, b] = rgb(&expected, x, y).map(f64::from);
            let want = 16.0 + 219.0 * (0.299 * r + 0.587 * g + 0.114 * b) / 255.0;
            let got = f64::from(frame.data(0)[y as usize * frame.stride(0) + x as usize]);
            assert!(
                (got - want).abs() < 14.0,
                "t={secs} ({x},{y}): {got} vs {want}"
            );
        }
    }
}
