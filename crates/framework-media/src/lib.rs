//! Media I/O for Framework, built on the FFmpeg libraries.
//!
//! FFmpeg is linked dynamically and built with `--enable-gpl --enable-libx264`
//! (see `vcpkg.json`), which is why the whole project is GPL-3.0-or-later.

mod audio;
mod compositor;
mod effects;
mod error;
mod export;
mod preview;
mod probe;
pub mod synthetic;
mod thumbnail;
mod video;

pub use audio::AudioReader;
pub use audio::OUTPUT_CHANNELS;
pub use compositor::LayerBox;
pub use effects::preview_effects;
pub use error::MediaError;
pub use export::{AudioMixer, ExportProgress, export};
pub use preview::{PreviewRenderer, RgbaImage};
pub use probe::{check_collectable, probe};
pub use thumbnail::{thumbnail, waveform};
pub use video::{VideoReader, fitted_size};

use std::sync::Once;

/// Initialises FFmpeg. Safe to call many times; every public entry point calls it.
pub fn init() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        ffmpeg_next::init().expect("failed to initialise FFmpeg");
        // Decoders log recoverable stream glitches (e.g. H.264 "mmco" messages
        // after seeking) as errors; real failures reach us as error codes.
        ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Fatal);
    });
}

/// Version and configuration of the FFmpeg libraries in use, for "About" dialogs.
pub fn ffmpeg_version_info() -> String {
    init();
    let v = unsafe { ffmpeg_next::ffi::avcodec_version() };
    let license = unsafe {
        std::ffi::CStr::from_ptr(ffmpeg_next::ffi::avcodec_license())
            .to_string_lossy()
            .into_owned()
    };
    format!(
        "libavcodec {}.{}.{} ({license})",
        v >> 16,
        (v >> 8) & 0xff,
        v & 0xff
    )
}
