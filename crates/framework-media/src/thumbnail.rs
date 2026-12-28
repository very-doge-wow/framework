use crate::{AudioReader, MediaError, OUTPUT_CHANNELS, PreviewRenderer, RgbaImage};
use framework_core::{MediaAsset, Project, Time};
use std::sync::atomic::{AtomicBool, Ordering};

/// Sample rate at which waveforms are read, high enough to keep the peaks.
const WAVEFORM_RATE: u32 = 48_000;
/// Stereo frames read at a time.
const WAVEFORM_CHUNK: usize = 16_384;

/// A picture of a video or image, fitted into the given size. Videos show a
/// frame from shortly after the start, as many begin with black.
pub fn thumbnail(asset: &MediaAsset, width: u32, height: u32) -> Result<RgbaImage, MediaError> {
    let mut project = Project::new("thumbnail");
    let id = project.add_media(asset.clone());
    let track = project.default_track_for(asset.kind());
    project
        .append_media(track, id)
        .map_err(|_| MediaError::NoVideo(asset.path.clone()))?;
    let duration = asset.info.duration.unwrap_or(Time::ZERO);
    let at = Time::from_flicks(duration.flicks() / 10).min(Time::from_seconds(5.0));
    PreviewRenderer::new(width, height).render(&project, at)
}

/// The loudest sample (0 to 1) in each of `bins` equal parts of an audio
/// source. Stops with [`MediaError::Cancelled`] once `cancel` is set.
pub fn waveform(
    asset: &MediaAsset,
    bins: usize,
    cancel: &AtomicBool,
) -> Result<Vec<f32>, MediaError> {
    let mut reader = AudioReader::open(&asset.source(), WAVEFORM_RATE)?;
    let total = asset
        .info
        .duration
        .unwrap_or(Time::ZERO)
        .to_samples(WAVEFORM_RATE)
        .max(0) as usize;
    if total == 0 {
        return Err(MediaError::UnknownLength(asset.path.clone()));
    }
    let mut peaks = vec![0.0f32; bins];
    let mut chunk = vec![0.0f32; WAVEFORM_CHUNK * OUTPUT_CHANNELS];
    for start in (0..total).step_by(WAVEFORM_CHUNK) {
        if cancel.load(Ordering::Relaxed) {
            return Err(MediaError::Cancelled);
        }
        let frames = WAVEFORM_CHUNK.min(total - start);
        let chunk = &mut chunk[..frames * OUTPUT_CHANNELS];
        chunk.fill(0.0);
        reader.mix_into(start as i64, chunk, |_| 1.0)?;
        for (i, frame) in chunk.as_chunks::<OUTPUT_CHANNELS>().0.iter().enumerate() {
            let bin = (start + i) * bins / total;
            let peak = frame.iter().fold(0.0f32, |a, s| a.max(s.abs()));
            peaks[bin] = peaks[bin].max(peak.min(1.0));
        }
    }
    Ok(peaks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{probe, synthetic};
    use std::path::PathBuf;

    fn file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("framework-thumbnail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    fn asset(path: PathBuf) -> MediaAsset {
        let info = probe(&path).unwrap();
        MediaAsset::new(path, info)
    }

    #[test]
    fn thumbnails_fit_the_picture() {
        let image = file("square.png");
        synthetic::write_test_png(&image, (32, 32), [200, 40, 40]).unwrap();
        let thumb = thumbnail(&asset(image), 64, 36).unwrap();
        assert_eq!((thumb.width, thumb.height), (64, 36));
        let red = |x: usize| thumb.pixels[(18 * 64 + x) * 4];
        assert!(red(32) > 180, "{}", red(32));
        assert_eq!(red(2), 0, "black beside a square picture");

        let video = file("video.mp4");
        synthetic::write_test_video(&video, (64, 36), 10, 20, false).unwrap();
        // A tenth into the video is frame 2.
        let thumb = thumbnail(&asset(video), 64, 36).unwrap();
        let luma = f32::from(synthetic::frame_luma(2));
        let expected = (luma - 16.0) * 255.0 / 219.0;
        assert!((f32::from(thumb.pixels[0]) - expected).abs() < 6.0);
    }

    #[test]
    fn waveforms_follow_the_loudness() {
        let path = file("tone.wav");
        synthetic::write_test_wav(&path, 48_000, 1, 1.0, 16_384).unwrap();
        // Silence the second half.
        let mut bytes = std::fs::read(&path).unwrap();
        let half = 44 + (bytes.len() - 44) / 2;
        bytes[half..].fill(0);
        std::fs::write(&path, bytes).unwrap();
        let audio = asset(path);
        let peaks = waveform(&audio, 10, &AtomicBool::new(false)).unwrap();
        assert!(peaks[..5].iter().all(|p| *p > 0.3), "{peaks:?}");
        assert!(peaks[6..].iter().all(|p| *p < 0.01), "{peaks:?}");

        let cancelled = waveform(&audio, 10, &AtomicBool::new(true));
        assert!(matches!(cancelled, Err(MediaError::Cancelled)));
    }

    #[test]
    fn upsampled_waveforms_reach_the_end() {
        let path = file("44100.wav");
        synthetic::write_test_wav(&path, 44_100, 1, 10.0, 16_384).unwrap();
        let peaks = waveform(&asset(path), 100, &AtomicBool::new(false)).unwrap();
        assert!(peaks.iter().all(|p| *p > 0.3), "{peaks:?}");
    }

    #[test]
    fn missing_files_and_wrong_kinds_are_errors() {
        let path = file("gone.png");
        synthetic::write_test_png(&path, (8, 8), [1, 2, 3]).unwrap();
        let gone = asset(path.clone());
        assert!(waveform(&gone, 4, &AtomicBool::new(false)).is_err());
        let wav = file("endless.wav");
        synthetic::write_test_wav(&wav, 8_000, 1, 0.5, 9_000).unwrap();
        let mut endless = asset(wav);
        endless.info.duration = None;
        let result = waveform(&endless, 4, &AtomicBool::new(false));
        assert!(matches!(result, Err(MediaError::UnknownLength(_))));
        std::fs::remove_file(path).unwrap();
        assert!(thumbnail(&gone, 16, 10).is_err());
    }
}
