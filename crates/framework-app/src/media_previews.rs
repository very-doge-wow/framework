//! Thumbnails and waveforms of media items, made in the background.

use framework_core::{MediaAsset, MediaId, MediaKind};
use framework_media::{MediaError, RgbaImage};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

/// Pixel size of the thumbnails, twice the size they are shown at.
const THUMBNAIL_SIZE: (u32, u32) = (160, 90);
/// Peaks per second of a waveform, enough for the timeline zoomed in.
const WAVEFORM_RATE: f64 = 100.0;
/// Longer items get coarser peaks. The length comes from the project file, so
/// it must not decide alone how much memory is used.
const MAX_WAVEFORM_BINS: f64 = 2_000_000.0;

/// The picture or waveform of a media item.
pub enum MediaPreview {
    Loading,
    Picture(egui::TextureHandle),
    Waveform(Vec<f32>),
    Failed(String),
}

enum Request {
    Make(Box<MediaAsset>),
    /// Every earlier request is done or cancelled; acknowledge that.
    Release(Sender<()>),
}

enum Made {
    Picture(RgbaImage),
    Waveform(Vec<f32>),
}

type Outcome = (MediaId, Result<Made, MediaError>);

type Make = fn(&MediaAsset, &AtomicBool) -> Result<Made, MediaError>;

struct Worker {
    requests: Option<Sender<Request>>,
    results: Receiver<Outcome>,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Worker {
    fn spawn(make: Make, wake: impl Fn() + Send + 'static) -> Self {
        let (req_tx, req_rx) = mpsc::channel();
        let (res_tx, results) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let handle = std::thread::spawn(move || {
            while let Ok(request) = req_rx.recv() {
                let asset = match request {
                    Request::Make(asset) => asset,
                    Request::Release(ack) => {
                        cancelled.store(false, Ordering::Relaxed);
                        let _ = ack.send(());
                        continue;
                    }
                };
                if cancelled.load(Ordering::Relaxed) {
                    continue;
                }
                let made = make(&asset, &cancelled);
                if matches!(made, Err(MediaError::Cancelled)) {
                    continue;
                }
                if res_tx.send((asset.id, made)).is_err() {
                    break;
                }
                wake();
            }
        });
        Self {
            requests: Some(req_tx),
            results,
            cancel,
            handle: Some(handle),
        }
    }

    fn send(&self, request: Request) -> bool {
        self.requests
            .as_ref()
            .is_some_and(|tx| tx.send(request).is_ok())
    }

    fn release(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.send(Request::Release(ack_tx)) {
            let _ = ack_rx.recv();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.requests.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// FFmpeg also opens URLs. A project from someone else must not make the app
/// contact a server just because an item is shown.
fn check_file(asset: &MediaAsset) -> Result<(), MediaError> {
    if asset.location.is_none() {
        std::fs::metadata(&asset.path)?;
    }
    Ok(())
}

fn make_picture(asset: &MediaAsset, _cancel: &AtomicBool) -> Result<Made, MediaError> {
    check_file(asset)?;
    let (w, h) = THUMBNAIL_SIZE;
    framework_media::thumbnail(asset, w, h).map(Made::Picture)
}

fn waveform_bins(asset: &MediaAsset) -> usize {
    let secs = asset.info.duration.map_or(0.0, |d| d.as_seconds());
    (secs * WAVEFORM_RATE).ceil().clamp(1.0, MAX_WAVEFORM_BINS) as usize
}

fn make_waveform(asset: &MediaAsset, cancel: &AtomicBool) -> Result<Made, MediaError> {
    check_file(asset)?;
    framework_media::waveform(asset, waveform_bins(asset), cancel).map(Made::Waveform)
}

struct Previews {
    made: HashMap<MediaId, MediaPreview>,
    worker: Worker,
}

impl Previews {
    fn get(&mut self, asset: &MediaAsset) -> &MediaPreview {
        self.made.entry(asset.id).or_insert_with(|| {
            self.worker.send(Request::Make(Box::new(asset.clone())));
            MediaPreview::Loading
        })
    }
}

/// Previews by media item. An item is only read once it is asked for, that
/// is, when its row or a clip of it comes into view.
pub struct MediaPreviews {
    ctx: egui::Context,
    pictures: Previews,
    /// Separate, so that long recordings do not hold up the thumbnails.
    waveforms: Previews,
}

impl MediaPreviews {
    pub fn new(ctx: &egui::Context) -> Self {
        let previews = |make| {
            let wake = ctx.clone();
            Previews {
                made: HashMap::new(),
                worker: Worker::spawn(make, move || wake.request_repaint()),
            }
        };
        Self {
            ctx: ctx.clone(),
            pictures: previews(make_picture),
            waveforms: previews(make_waveform),
        }
    }

    /// Takes over the previews that were finished since the last call.
    pub fn poll(&mut self) {
        for previews in [&mut self.pictures, &mut self.waveforms] {
            for (id, made) in previews.worker.results.try_iter() {
                // Items of a project that was closed meanwhile are gone.
                let Some(entry) = previews.made.get_mut(&id) else {
                    continue;
                };
                *entry = match made {
                    Ok(Made::Picture(image)) => {
                        let size = [image.width as usize, image.height as usize];
                        let image = egui::ColorImage::from_rgba_unmultiplied(size, &image.pixels);
                        let options = egui::TextureOptions::LINEAR;
                        MediaPreview::Picture(self.ctx.load_texture("thumbnail", image, options))
                    }
                    Ok(Made::Waveform(peaks)) => MediaPreview::Waveform(peaks),
                    Err(e) => MediaPreview::Failed(e.to_string()),
                };
            }
        }
    }

    /// The preview of `asset`, which is requested the first time.
    pub fn get(&mut self, asset: &MediaAsset) -> &MediaPreview {
        match asset.kind() {
            MediaKind::Audio => self.waveforms.get(asset),
            MediaKind::Video | MediaKind::Image => self.pictures.get(asset),
        }
    }

    /// Requests the waveform of `asset`, also of the sound of a video.
    pub fn request_waveform(&mut self, asset: &MediaAsset) {
        self.waveforms.get(asset);
    }

    /// The waveform of a media item once it is made: peaks (0 to 1) of equally
    /// long parts of the whole item.
    pub fn waveform(&self, id: MediaId) -> Option<&[f32]> {
        match self.waveforms.made.get(&id)? {
            MediaPreview::Waveform(peaks) => Some(peaks),
            _ => None,
        }
    }

    /// Closes all media files, so the project file can be replaced. Previews
    /// that were not finished are requested again when they are next shown.
    pub fn release_media(&mut self) {
        self.pictures.worker.release();
        self.waveforms.worker.release();
        self.poll();
        for previews in [&mut self.pictures, &mut self.waveforms] {
            previews
                .made
                .retain(|_, p| !matches!(p, MediaPreview::Loading));
        }
    }

    /// Forgets all previews, for a different project.
    pub fn clear(&mut self) {
        self.release_media();
        self.pictures.made.clear();
        self.waveforms.made.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn wait(previews: &mut MediaPreviews, asset: &MediaAsset) {
        for _ in 0..2000 {
            previews.poll();
            if !matches!(previews.get(asset), MediaPreview::Loading) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("no preview of {}", asset.display_name());
    }

    fn assets() -> (MediaAsset, MediaAsset) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("framework-app-previews-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (image, audio) = (dir.join("a.png"), dir.join("a.wav"));
        framework_media::synthetic::write_test_png(&image, (16, 16), [9, 9, 9]).unwrap();
        framework_media::synthetic::write_test_wav(&audio, 8000, 1, 0.5, 9000).unwrap();
        let asset = |path: PathBuf| {
            let info = framework_media::probe(&path).unwrap();
            MediaAsset::new(path, info)
        };
        (asset(image), asset(audio))
    }

    #[test]
    fn pictures_waveforms_and_errors() {
        let (image, audio) = assets();
        let mut gone = image.clone();
        gone.id = MediaId::new();
        gone.path = PathBuf::from("does-not-exist.png");
        let mut previews = MediaPreviews::new(&egui::Context::default());
        for asset in [&image, &audio, &gone] {
            wait(&mut previews, asset);
        }
        assert!(matches!(previews.get(&image), MediaPreview::Picture(_)));
        let MediaPreview::Waveform(peaks) = previews.get(&audio) else {
            panic!("no waveform");
        };
        assert_eq!(peaks.len(), 50);
        assert!(peaks.iter().any(|p| *p > 0.2));
        assert!(matches!(previews.get(&gone), MediaPreview::Failed(_)));
        assert!(previews.waveform(audio.id).is_some());
        assert!(previews.waveform(image.id).is_none());
    }

    #[test]
    fn a_wrong_length_does_not_exhaust_memory() {
        let (_, mut audio) = assets();
        assert_eq!(waveform_bins(&audio), 50);
        audio.info.duration = Some(framework_core::Time::from_flicks(i64::MAX));
        assert_eq!(waveform_bins(&audio), MAX_WAVEFORM_BINS as usize);
    }

    #[test]
    fn urls_are_not_opened() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let (mut image, _) = assets();
        image.path = format!("http://{}/a.png", server.local_addr().unwrap()).into();
        for make in [make_picture, make_waveform] {
            let result = make(&image, &AtomicBool::new(false));
            assert!(matches!(result, Err(MediaError::Io(_))));
        }
        assert!(server.accept().is_err(), "the server was contacted");
    }

    #[test]
    fn unfinished_previews_are_made_after_a_release() {
        let (image, audio) = assets();
        let mut previews = MediaPreviews::new(&egui::Context::default());
        previews.get(&image);
        previews.get(&audio);
        previews.release_media();
        let loading = |p: &MediaPreview| matches!(p, MediaPreview::Loading);
        assert!(!previews.pictures.made.values().any(loading));
        assert!(!previews.waveforms.made.values().any(loading));
        wait(&mut previews, &image);
        wait(&mut previews, &audio);
        previews.clear();
        assert!(previews.pictures.made.is_empty() && previews.waveforms.made.is_empty());
    }
}
