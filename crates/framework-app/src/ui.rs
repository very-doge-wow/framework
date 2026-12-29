use crate::audio_out::{AudioEngine, AudioOutput};
use crate::playback::{self, Transport};
mod effects;
mod generators;
mod keyframes;

use crate::media_previews::{MediaPreview, MediaPreviews};
use crate::meter::Meter;
use crate::presets::BrowserAction;
use crate::state::{EditorState, MAX_ZOOM, MIN_ZOOM};
use crate::theme;
use crate::worker::{ExportJob, ExportState, PreviewWorker};
use egui::{
    Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle, Vec2, vec2,
};
use framework_core::{
    ASPECT_RATIOS, Animated, ClipId, Generator, GeneratorType, MAX_GAIN_DB, MIN_GAIN_DB, MediaKind,
    PROJECT_EXTENSION, Param, PreviewScale, PreviewSettings, SHORT_SIDES, SaveMode, Time, TrackId,
    TrackKind, Transition, gain_factor,
    settings::{MAX_DIMENSION, MIN_DIMENSION},
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const TRACK_HEIGHT: f32 = 48.0;
const HEADER_WIDTH: f32 = 146.0;
const RULER_HEIGHT: f32 = 22.0;

/// The "Set clip duration" dialog.
struct DurationDialog {
    clips: Vec<ClipId>,
    /// `None` while the text that is being typed is not a duration.
    duration: Option<Time>,
    timecode: String,
    seconds: String,
    /// The timecode field gets the keyboard in the next frame.
    opening: bool,
}

impl DurationDialog {
    fn new(clips: Vec<ClipId>, duration: Time, rate: framework_core::Rational) -> Self {
        Self {
            clips,
            duration: Some(duration),
            timecode: playback::timecode(duration, rate),
            seconds: seconds_text(duration),
            opening: true,
        }
    }

    fn timecode_typed(&mut self, rate: framework_core::Rational) {
        self.duration = playback::parse_timecode(&self.timecode, rate).filter(|t| *t > Time::ZERO);
        if let Some(t) = self.duration {
            self.seconds = seconds_text(t);
        }
    }

    /// Rounds to whole frames, so that both fields show the same duration.
    fn seconds_typed(&mut self, rate: framework_core::Rational) {
        self.duration = self
            .seconds
            .trim()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|s| *s > 0.0 && *s <= 3_600_000.0)
            .map(|s| Time::from_frames(((s * rate.as_f64()).round() as i64).max(1), rate));
        if let Some(t) = self.duration {
            self.timecode = playback::timecode(t, rate);
        }
    }
}

fn seconds_text(t: Time) -> String {
    let text = format!("{:.3}", t.as_seconds());
    text.trim_end_matches('0').trim_end_matches('.').into()
}

/// A drag on a canvas handle in the preview.
#[derive(Debug, Clone, Copy)]
struct CanvasDrag {
    handle: crate::canvas::Handle,
    /// The grabbed clip's outline when the drag started.
    outline: crate::canvas::Outline,
    start: Pos2,
}

/// A drag on the line of a gradient in the preview.
#[derive(Debug, Clone, Copy)]
struct LineDrag {
    grab: crate::canvas::LineGrab,
    clip: ClipId,
    outline: crate::canvas::Outline,
    /// The line when the drag started.
    line: crate::canvas::Line,
    start: Pos2,
}

/// Tabs of the left-hand browser panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserTab {
    Media,
    Effects,
    Generators,
}

const INSPECTOR_WIDTH: f32 = 262.0;
/// Space for the scroll bar of the inspector beside its controls.
const SCROLL_BAR: f32 = 12.0;

/// Planned effects and generators shown (disabled) until their roadmap phase lands.
pub const PLANNED_EFFECTS: &[(&str, &str)] = &[
    ("Auto white balance", "Phase 4 · #9"),
    ("Colour correction", "Phase 4 · #9"),
    ("Blend modes", "Phase 2 · #4"),
    ("Emphasis zoom", "Phase 5 · #12"),
];
pub const PLANNED_GENERATORS: &[(&str, &str)] = &[
    ("Text / title", "Phase 3 · #8"),
    ("Lower third", "Phase 3 · #8"),
];

/// Actions requested by the UI that need platform services (file dialogs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiAction {
    New,
    Open,
    Save,
    SaveAs,
    /// Embeds all media into a new `.fwk` file.
    CollectAndSave,
    Import,
    ChooseExportPath,
    StartExport,
    CancelExport,
    /// Closes the window (after the unsaved-changes check).
    Quit,
    /// Unsaved-changes prompt: drop the edits and run the pending action.
    DiscardChanges,
    /// Unsaved-changes prompt: save, then run the pending action.
    SaveAndContinue,
    /// Unsaved-changes prompt: keep editing.
    CancelPending,
}

pub struct FrameworkApp {
    pub state: EditorState,
    preview: Option<PreviewWorker>,
    media_previews: MediaPreviews,
    meter: Meter,
    /// Rows of the media pool drawn in the last frame.
    media_rows: Vec<(framework_core::MediaId, Rect)>,
    preview_texture: Option<TextureHandle>,
    preview_requested: Option<(Time, u64)>,
    project_revision: u64,
    export_job: Option<ExportJob>,
    pub export_window: bool,
    /// Presets next to the Export window.
    pub preset_browser: crate::presets::PresetBrowser,
    /// The same browser next to the Project settings window.
    pub format_browser: crate::presets::PresetBrowser,
    /// An inspector edit is in progress (one undo step until the control is released).
    inspector_gesture: bool,
    /// The ongoing inspector edit changes the volume of clips.
    volume_gesture: bool,
    /// The lane volume that is being dragged or typed.
    lane_volume_edit: Option<TrackId>,
    /// The clip volume slider drawn in the last frame.
    volume_control: Option<Rect>,
    /// The ongoing inspector gesture changes a generator.
    generator_gesture: bool,
    /// The ongoing inspector gesture changes the crop.
    crop_gesture: bool,
    effect_gesture: bool,
    /// The crop fields of the inspector in the last frame.
    crop_rects: Vec<Rect>,
    /// Inspector controls drawn in the last frame: X, Y, Width, Rotation, Opacity, Reset.
    inspector_controls: Vec<Rect>,
    /// The other size controls of the inspector: percent, pixels, keep
    /// proportions, Height.
    size_controls: Vec<Rect>,
    /// Whether the inspector shows clip sizes in output pixels instead of percent.
    size_in_pixels: bool,
    /// Whether the focused size field holds a number that was typed.
    size_typed: bool,
    /// Whether scaling a clip changes its width and height together.
    keep_proportions: bool,
    /// Display size of the pictures measured so far, by media source.
    picture_sizes: std::collections::HashMap<PathBuf, (f64, f64)>,
    /// Type picker and length of the default transition, for tests.
    default_transition_controls: Vec<Rect>,
    /// The entries of the open type picker, for tests.
    default_transition_entries: Vec<Rect>,
    /// Clips drawn in the latest preview frame, for the canvas handles.
    preview_layers: Vec<framework_media::LayerBox>,
    /// Where the preview frame was drawn on screen, and the area around it.
    preview_view: Option<(Rect, Rect)>,
    canvas_drag: Option<CanvasDrag>,
    line_drag: Option<LineDrag>,
    /// Whether the next drag in the preview draws the line of a gradient.
    drawing_line: bool,
    /// Headers of the sections in the Generators tab drawn in the last frame.
    generator_sections: Vec<(&'static str, Rect)>,
    /// Generator thumbnails shown in the last frame.
    generator_cards: Vec<(GeneratorType, Rect)>,
    pub browser_tab: BrowserTab,
    pub actions: Vec<UiAction>,
    /// Width of the timeline's time area in the last frame, for zoom steps and fitting.
    timeline_width: f32,
    drag: Option<ClipDrag>,
    /// Transition being resized: incoming clip, pointer start (seconds), length at start.
    transition_drag: Option<(ClipId, f64, Time)>,
    /// Vertical lane scroll offset in pixels, for timelines with many lanes.
    lane_scroll: f32,
    /// Lane whose header is being dragged to reorder it.
    lane_drag: Option<LaneDrag>,
    /// The lane whose name is being edited.
    lane_rename: Option<LaneRename>,
    duration_dialog: Option<DurationDialog>,
    keyframes: keyframes::KeyframeUi,
    effects: effects::EffectUi,
    /// Fixed point of the ongoing wheel or pinch zoom.
    zoom_anchor: Option<ZoomAnchor>,
    marquee: Option<Marquee>,
    /// A drag that started in the ruler is moving the playhead.
    scrubbing: bool,
    pub snapping: bool,
    /// The playhead snaps to clip edges when clicked or scrubbed.
    pub playhead_snap: bool,
    /// On-screen clip and lane-header rectangles of the last frame.
    pub clip_rects: Vec<(ClipId, Rect)>,
    pub lane_rects: Vec<(TrackId, Rect)>,
    /// The ruler and the lanes, as last drawn.
    pub timeline_rect: Rect,
    /// Action waiting for the user to resolve unsaved changes.
    pub pending: Option<UiAction>,
    /// When false, file dialogs are skipped and no sound device is opened (tests).
    pub use_dialogs: bool,
    pub transport: Transport,
    last_tick: Option<Instant>,
    /// Playhead after the last playback tick, to notice seeks during playback.
    ticked_playhead: Time,
    /// Playback engine whose clock drives the playhead at normal speed.
    pub audio: Option<Arc<AudioEngine>>,
    audio_output: Option<AudioOutput>,
    audio_tried: bool,
    /// Last audio clock reading and when it last changed, to detect a stalled device.
    audio_clock: Option<(Time, Instant)>,
    /// Project revision the audio engine is playing.
    audio_revision: u64,
    /// Size the preview renderer was started with, which follows the project settings.
    preview_size: (u32, u32),
    pub project_settings_window: bool,
    /// The "Project settings…" button of the export dialog, for tests.
    export_picture_button: Option<Rect>,
    /// The "Presets" button of the export dialog, for tests.
    export_buttons: [Option<Rect>; 1],
    /// Controls of the project settings window, for tests.
    settings_controls: Vec<Rect>,
    /// The "Choose a format preset" and "Swap" buttons of that window, for tests.
    settings_buttons: [Option<Rect>; 2],
    /// The entries of the open picker, for tests.
    settings_entries: Vec<Rect>,
    wake: egui::Context,
    #[cfg(target_os = "macos")]
    native_menu: Option<crate::menu::NativeMenu>,
    /// Text-editing keys from the native menu, replayed in the next drawn frame.
    text_keys: Vec<egui::Event>,
}

impl FrameworkApp {
    pub fn new(ctx: &egui::Context) -> Self {
        theme::apply(ctx);
        // Cmd/Ctrl +/− zoom the timeline instead of the whole UI.
        ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
            // By default a field keeps the keyboard, and with it Space, when
            // something else is dragged instead of clicked.
            o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Presses;
        });
        let mut app = Self {
            state: EditorState::default(),
            preview: None,
            media_previews: MediaPreviews::new(ctx),
            meter: Meter::default(),
            media_rows: Vec::new(),
            preview_texture: None,
            preview_requested: None,
            project_revision: 0,
            export_job: None,
            export_window: false,
            preset_browser: crate::presets::PresetBrowser::new(),
            format_browser: crate::presets::PresetBrowser::new(),
            inspector_gesture: false,
            volume_gesture: false,
            lane_volume_edit: None,
            volume_control: None,
            generator_gesture: false,
            crop_gesture: false,
            effect_gesture: false,
            crop_rects: Vec::new(),
            inspector_controls: Vec::new(),
            size_controls: Vec::new(),
            size_in_pixels: false,
            size_typed: false,
            keep_proportions: true,
            picture_sizes: Default::default(),
            default_transition_controls: Vec::new(),
            default_transition_entries: Vec::new(),
            preview_layers: Vec::new(),
            preview_view: None,
            canvas_drag: None,
            line_drag: None,
            drawing_line: false,
            generator_sections: Vec::new(),
            generator_cards: Vec::new(),
            browser_tab: BrowserTab::Media,
            actions: Vec::new(),
            timeline_width: 0.0,
            drag: None,
            transition_drag: None,
            lane_scroll: 0.0,
            lane_drag: None,
            lane_rename: None,
            duration_dialog: None,
            keyframes: Default::default(),
            effects: Default::default(),
            zoom_anchor: None,
            marquee: None,
            scrubbing: false,
            snapping: true,
            playhead_snap: true,
            clip_rects: Vec::new(),
            lane_rects: Vec::new(),
            timeline_rect: Rect::NOTHING,
            pending: None,
            use_dialogs: true,
            transport: Transport::default(),
            last_tick: None,
            ticked_playhead: Time::ZERO,
            audio: None,
            audio_output: None,
            audio_tried: false,
            audio_clock: None,
            audio_revision: 0,
            preview_size: (0, 0),
            project_settings_window: false,
            export_picture_button: None,
            export_buttons: [None],
            settings_controls: Vec::new(),
            settings_buttons: [None; 2],
            settings_entries: Vec::new(),
            wake: ctx.clone(),
            #[cfg(target_os = "macos")]
            native_menu: None,
            text_keys: Vec::new(),
        };
        app.spawn_preview();
        app
    }

    fn spawn_preview(&mut self) {
        let (w, h) = self.state.project.settings.preview_size();
        let wake = self.wake.clone();
        self.preview = Some(PreviewWorker::spawn(w, h, move || wake.request_repaint()));
        self.preview_size = (w, h);
        self.preview_requested = None;
    }

    /// Restarts the renderer when the project's preview size changed, whether
    /// its settings were edited or another project was opened. Not while a
    /// button is held, so dragging a size field restarts it once, not for
    /// every pixel (a restart drops the decoders and the frame cache).
    fn sync_preview_size(&mut self) {
        let held = self.wake.input(|i| i.pointer.any_down());
        if !held && self.state.project.settings.preview_size() != self.preview_size {
            self.spawn_preview();
        }
    }

    /// Applies a transport command (play, pause, shuttle) and keeps audio in step.
    pub fn transport_action(&mut self, command: impl FnOnce(&mut Transport)) {
        let before = self.transport.speed;
        command(&mut self.transport);
        let end = self.state.project.duration();
        if self.transport.speed > 0.0 && before <= 0.0 && self.state.playhead >= end {
            self.state.set_playhead(Time::ZERO);
        }
        if self.transport.speed != before {
            self.sync_audio();
        }
    }

    /// Stops playback and moves the playhead.
    pub fn seek(&mut self, t: Time) {
        self.transport_action(Transport::pause);
        self.state.set_playhead(t);
    }

    /// False once the device has not consumed audio for a while (no working
    /// output); playback then continues on the wall clock without sound.
    fn audio_clock_running(&mut self, t: Time, now: Instant) -> bool {
        match self.audio_clock {
            Some((last, since)) if last == t => {
                if now.duration_since(since) < AUDIO_STALL {
                    return true;
                }
                self.audio = None;
                self.audio_output = None;
                self.audio_clock = None;
                self.state.status = "No working audio output; playing without sound".into();
                false
            }
            _ => {
                self.audio_clock = Some((t, now));
                true
            }
        }
    }

    fn sync_audio(&mut self) {
        self.audio_revision = self.project_revision;
        self.audio_clock = None;
        if self.transport.speed == 1.0 {
            if self.audio.is_none() && !self.audio_tried && self.use_dialogs {
                self.audio_tried = true;
                self.audio_output = AudioOutput::open();
                self.audio = self.audio_output.as_ref().map(|o| o.engine.clone());
            }
            if let Some(audio) = &self.audio {
                audio.play(&self.state.project, self.state.playhead);
            }
        } else if let Some(audio) = &self.audio {
            audio.stop();
        }
        self.ticked_playhead = self.state.playhead;
    }

    /// Advances the playhead while playing: follows the audio clock at normal
    /// speed, otherwise wall-clock time scaled by the shuttle speed.
    fn tick_playback(&mut self, ctx: &egui::Context) {
        if !self.transport.is_playing() {
            self.last_tick = None;
            return;
        }
        // Seeks and edits during playback restart audio from the playhead.
        let edited = self.transport.speed == 1.0 && self.audio_revision != self.project_revision;
        if self.state.playhead != self.ticked_playhead || edited {
            self.sync_audio();
        }
        let now = Instant::now();
        let dt = self
            .last_tick
            .map_or(0.0, |t| now.duration_since(t).as_secs_f64());
        self.last_tick = Some(now);
        let end = self.state.project.duration();
        let clock = (self.transport.speed == 1.0)
            .then(|| self.audio.as_ref().and_then(|a| a.position()))
            .flatten()
            .filter(|&t| self.audio_clock_running(t, now));
        self.state.playhead = match clock {
            Some(t) if t >= end => {
                self.transport.pause();
                end
            }
            Some(t) => t,
            None => self.transport.advance(self.state.playhead, dt, end),
        };
        if let Some(e) = self.audio.as_ref().and_then(|a| a.take_error()) {
            self.state.status = format!("Audio error: {e}");
        }
        if !self.transport.is_playing() {
            self.sync_audio();
        }
        self.ticked_playhead = self.state.playhead;
        ctx.request_repaint();
    }

    /// Opens a project file (e.g. passed on the command line).
    pub fn open_project(&mut self, path: &std::path::Path) -> bool {
        let ok = self.state.open(path);
        if ok {
            self.media_previews.clear();
        }
        self.touch();
        ok
    }

    /// Marks the project as changed so the preview is re-rendered.
    pub fn touch(&mut self) {
        self.project_revision += 1;
    }

    /// Lets running playback use a changed volume. The picture is the same, so
    /// unlike [`Self::touch`] this renders nothing and does not restart audio.
    fn volume_changed(&self) {
        if let Some(audio) = &self.audio {
            audio.replace_project(&self.state.project);
        }
    }

    pub fn export_job(&self) -> Option<&ExportJob> {
        self.export_job.as_ref()
    }

    /// Builds the whole UI for one frame.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.text_keys.is_empty() {
            let keys = std::mem::take(&mut self.text_keys);
            ctx.input_mut(|i| i.events.extend(keys));
        }
        self.poll_preview(&ctx);
        self.menu_bar(ui);
        self.status_bar(ui);
        self.media_bin(ui);
        self.timeline(ui);
        self.keyframe_lanes(ui);
        self.inspector(ui);
        self.preview_panel(ui);
        self.project_settings_dialog(&ctx);
        self.export_dialog(&ctx);
        self.duration_dialog(&ctx);
        self.unsaved_dialog(&ctx);
        self.handle_shortcuts(&ctx);
        let actions = std::mem::take(&mut self.actions);
        for action in actions {
            self.perform(action, &ctx);
        }
        self.tick_playback(&ctx);
        self.request_preview();
    }

    /// Turns a window close request with unsaved edits into the unsaved-changes prompt.
    pub fn handle_close_request(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && self.state.dirty {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending = Some(UiAction::Quit);
        }
    }

    fn request_preview(&mut self) {
        self.sync_preview_size();
        let key = (self.state.playhead, self.project_revision);
        if self.preview_requested == Some(key) {
            return;
        }
        // During playback, frames closer together than the preview frame rate are skipped.
        if self.transport.is_playing()
            && let Some((t, revision)) = self.preview_requested
            && revision == self.project_revision
        {
            let interval = self.state.project.settings.preview_interval();
            // At shuttle speeds the playhead covers `speed` timeline seconds per second.
            let interval = interval.flicks() as f64 * self.transport.speed.abs().max(1.0);
            if ((self.state.playhead.flicks() - t.flicks()).abs() as f64) < interval {
                return;
            }
        }
        if let Some(worker) = &self.preview {
            worker.request(&self.state.project, self.state.playhead);
            self.preview_requested = Some(key);
        }
    }

    fn poll_preview(&mut self, ctx: &egui::Context) {
        let Some(result) = self.preview.as_ref().and_then(PreviewWorker::poll) else {
            return;
        };
        match result {
            Ok(img) => {
                self.preview_layers = img.layers;
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [img.width as usize, img.height as usize],
                    &img.pixels,
                );
                match &mut self.preview_texture {
                    Some(tex) => tex.set(image, egui::TextureOptions::LINEAR),
                    None => {
                        self.preview_texture =
                            Some(ctx.load_texture("preview", image, egui::TextureOptions::LINEAR));
                    }
                }
            }
            Err(e) => self.state.status = format!("Preview error: {e}"),
        }
    }

    pub fn perform(&mut self, action: UiAction, ctx: &egui::Context) {
        if matches!(action, UiAction::New | UiAction::Open | UiAction::Quit) && self.state.dirty {
            self.pending = Some(action);
            return;
        }
        match action {
            UiAction::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            UiAction::DiscardChanges => {
                if let Some(next) = self.pending.take() {
                    self.state.dirty = false;
                    self.perform(next, ctx);
                }
            }
            UiAction::SaveAndContinue => {
                self.perform(UiAction::Save, ctx);
                if !self.state.dirty {
                    self.perform(UiAction::DiscardChanges, ctx);
                }
            }
            UiAction::CancelPending => self.pending = None,
            UiAction::New => {
                self.seek(Time::ZERO);
                self.state.replace(EditorState::default());
                self.media_previews.clear();
                self.touch();
            }
            UiAction::Open => {
                if let Some(path) = self.pick_file(&[PROJECT_EXTENSION, "json"]) {
                    self.seek(Time::ZERO);
                    if self.state.open(&path) {
                        self.media_previews.clear();
                    }
                    self.touch();
                }
            }
            UiAction::Save => match self.state.project_path.clone() {
                Some(path) => self.save_project(&path, SaveMode::Reference),
                None => self.perform(UiAction::SaveAs, ctx),
            },
            UiAction::SaveAs => {
                if let Some(path) = self.save_project_file("project") {
                    self.save_project(&path, SaveMode::Reference);
                }
            }
            UiAction::CollectAndSave => {
                if let Some(path) = self.save_project_file("project-collected") {
                    self.save_project(&path, SaveMode::Collect);
                }
            }
            UiAction::Import => {
                let files = if self.use_dialogs {
                    rfd::FileDialog::new()
                        .add_filter(
                            "Media",
                            &[
                                "mp4", "mov", "mkv", "webm", "png", "jpg", "jpeg", "wav", "mp3",
                                "m4a", "aac", "flac",
                            ],
                        )
                        .pick_files()
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                self.state.import(&files);
            }
            UiAction::ChooseExportPath => {
                if let Some(path) = self.save_file("MP4 video", "mp4", "export") {
                    self.state.export_path = path.to_string_lossy().into_owned();
                }
            }
            UiAction::StartExport => {
                if self.export_job.as_ref().is_some_and(ExportJob::is_running) {
                    return;
                }
                let wake = ctx.clone();
                self.export_job = Some(ExportJob::start(
                    self.state.project.clone(),
                    encodable(self.state.selected_profile()),
                    PathBuf::from(&self.state.export_path),
                    move || wake.request_repaint(),
                ));
            }
            UiAction::CancelExport => {
                if let Some(job) = &self.export_job {
                    job.cancel();
                }
            }
        }
    }

    fn pick_file(&self, ext: &[&str]) -> Option<PathBuf> {
        self.use_dialogs
            .then(|| {
                rfd::FileDialog::new()
                    .add_filter("Project", ext)
                    .pick_file()
            })
            .flatten()
    }

    fn save_file(&self, filter: &str, ext: &str, stem: &str) -> Option<PathBuf> {
        self.use_dialogs
            .then(|| {
                rfd::FileDialog::new()
                    .add_filter(filter, &[ext])
                    .set_file_name(format!("{stem}.{ext}"))
                    .save_file()
            })
            .flatten()
    }

    fn save_project_file(&mut self, stem: &str) -> Option<PathBuf> {
        let chosen = self.save_file("Framework project", PROJECT_EXTENSION, stem)?;
        project_save_target(&chosen)
            .map_err(|e| self.state.status = e)
            .ok()
    }

    /// Saves the project; the preview first closes its media files because
    /// embedded media may live in the file being replaced.
    pub fn save_project(&mut self, path: &std::path::Path, mode: SaveMode) {
        self.transport_action(Transport::pause);
        if let Some(worker) = &self.preview {
            worker.release_media();
        }
        self.media_previews.release_media();
        if let Some(audio) = &self.audio {
            audio.release();
        }
        self.state.save_to(path, mode);
        self.preview_requested = None;
        self.project_revision += 1;
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let fps = self.state.project.settings.frame_rate;
        let step = fps.frame_duration();
        let typing = ctx.egui_wants_keyboard_input() || self.duration_dialog.is_some();
        let (playhead, end) = (self.state.playhead, self.state.project.duration());
        let mut seek = None;
        let mut command: Option<fn(&mut Transport)> = None;
        let mut edits = Vec::new();
        ctx.input_mut(|i| {
            let plain =
                |i: &egui::InputState, key| !typing && i.modifiers.is_none() && i.key_pressed(key);
            if plain(i, egui::Key::ArrowRight) {
                seek = Some(playhead + step);
            }
            if plain(i, egui::Key::ArrowLeft) {
                seek = Some(playhead - step);
            }
            if plain(i, egui::Key::ArrowUp) {
                seek = playback::previous_edit(&self.state.project, playhead);
            }
            if plain(i, egui::Key::ArrowDown) {
                seek = playback::next_edit(&self.state.project, playhead);
            }
            if plain(i, egui::Key::Home) {
                seek = Some(Time::ZERO);
            }
            if plain(i, egui::Key::End) {
                seek = Some(end);
            }
            if plain(i, egui::Key::Space) {
                command = Some(Transport::toggle);
            }
            if plain(i, egui::Key::J) {
                command = Some(Transport::reverse);
            }
            if plain(i, egui::Key::K) {
                command = Some(Transport::pause);
            }
            if plain(i, egui::Key::L) {
                command = Some(Transport::forward);
            }
            if !typing {
                use TimelineCommand as C;
                let shift_cmd = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
                // Shifted variants first: consume_key ignores an unrequested Shift.
                let bindings = [
                    (shift_cmd, egui::Key::Z, C::Redo),
                    (
                        egui::Modifiers::COMMAND | egui::Modifiers::ALT,
                        egui::Key::G,
                        C::RemoveFromGroup,
                    ),
                    (egui::Modifiers::ALT, egui::Key::Delete, C::DeleteOnly),
                    (egui::Modifiers::ALT, egui::Key::Backspace, C::DeleteOnly),
                    (shift_cmd, egui::Key::G, C::Ungroup),
                    (egui::Modifiers::COMMAND, egui::Key::Z, C::Undo),
                    (egui::Modifiers::COMMAND, egui::Key::Y, C::Redo),
                    (egui::Modifiers::COMMAND, egui::Key::G, C::Group),
                    (egui::Modifiers::COMMAND, egui::Key::B, C::Split),
                    (egui::Modifiers::COMMAND, egui::Key::D, C::Duplicate),
                    (egui::Modifiers::COMMAND, egui::Key::A, C::SelectAll),
                    (egui::Modifiers::COMMAND, egui::Key::R, C::RenameLane(None)),
                    (egui::Modifiers::SHIFT, egui::Key::Delete, C::RippleDelete),
                    (
                        egui::Modifiers::SHIFT,
                        egui::Key::Backspace,
                        C::RippleDelete,
                    ),
                ];
                for (modifiers, key, c) in bindings {
                    if i.consume_key(modifiers, key) {
                        edits.push(c);
                    }
                }
                for (key, c) in [
                    (egui::Key::S, C::Split),
                    (egui::Key::Q, C::TrimStart),
                    (egui::Key::W, C::TrimEnd),
                    (egui::Key::Delete, C::Delete),
                    (egui::Key::Backspace, C::Delete),
                ] {
                    if plain(i, key) {
                        edits.push(c);
                    }
                }
                // egui-winit turns Cmd/Ctrl+C/X/V into these events instead of
                // key presses, so the clipboard shortcuts arrive here. They are
                // taken out of the queue so a selected label does not copy
                // along; text fields keep theirs, because `typing` is set then.
                i.events.retain(|e| match e {
                    egui::Event::Copy => {
                        edits.push(C::Copy);
                        false
                    }
                    egui::Event::Cut => {
                        edits.push(C::Cut);
                        false
                    }
                    // The pasted text is ignored: the clips come from the
                    // app's own clipboard, which references the project's media.
                    egui::Event::Paste(_) => {
                        edits.push(C::Paste);
                        false
                    }
                    _ => true,
                });
            }
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::S) {
                self.actions.push(UiAction::Save);
            }
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::I) {
                self.actions.push(UiAction::Import);
            }
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::O) {
                self.actions.push(UiAction::Open);
            }
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::T) {
                edits.push(TimelineCommand::AddDefaultTransition);
            }
            // Cmd/Ctrl + and Cmd/Ctrl − zoom the timeline (egui's UI zoom is disabled).
            for key in [egui::Key::Plus, egui::Key::Equals] {
                if i.consume_key(egui::Modifiers::COMMAND, key) {
                    self.state.zoom_step(true, self.timeline_width);
                }
            }
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::Minus) {
                self.state.zoom_step(false, self.timeline_width);
            }
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::Num0) {
                self.state.zoom_to_fit(self.timeline_width);
            }
        });
        if let Some(t) = seek {
            self.seek(t);
        }
        if let Some(command) = command {
            self.transport_action(command);
        }
        for edit in edits {
            self.timeline_command(edit);
        }
    }

    fn level_meter(&mut self, ui: &mut egui::Ui) {
        let peaks = self.audio.as_ref().map_or([0.0; 2], |a| a.take_peaks());
        self.meter.update(peaks, ui.input(|i| i.stable_dt));
        if self.meter.level().is_some() {
            ui.ctx().request_repaint();
        }
        self.meter.show(ui);
    }

    fn transport_bar(&mut self, ui: &mut egui::Ui) {
        let rate = self.state.project.settings.frame_rate;
        let end = self.state.project.duration();
        ui.horizontal(|ui| {
            if icon_button(ui, Icon::Start)
                .on_hover_text("Go to start (Home)")
                .clicked()
            {
                self.seek(Time::ZERO);
            }
            if icon_button(ui, Icon::Reverse)
                .on_hover_text("Play backwards, press again for faster (J)")
                .clicked()
            {
                self.transport_action(Transport::reverse);
            }
            let play = if self.transport.is_playing() {
                Icon::Pause
            } else {
                Icon::Play
            };
            if icon_button(ui, play)
                .on_hover_text("Play / pause (Space)")
                .clicked()
            {
                self.transport_action(Transport::toggle);
            }
            if icon_button(ui, Icon::Forward)
                .on_hover_text("Play forwards, press again for faster (L)")
                .clicked()
            {
                self.transport_action(Transport::forward);
            }
            if icon_button(ui, Icon::End)
                .on_hover_text("Go to end (End)")
                .clicked()
            {
                self.seek(end);
            }
            ui.monospace(format!(
                "{} / {}",
                playback::timecode(self.state.playhead, rate),
                playback::timecode(end, rate)
            ));
            if self.transport.is_playing() && self.transport.speed != 1.0 {
                ui.label(
                    egui::RichText::new(format!("{}×", self.transport.speed)).color(theme::ACCENT),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let settings = &self.state.project.settings;
                let mut preview = settings.preview;
                let (w, h) = settings.preview_size();
                egui::ComboBox::from_id_salt("preview_fps")
                    .selected_text(PreviewSettings::fps_label(preview.max_fps))
                    .show_ui(ui, |ui| {
                        for fps in PreviewSettings::FPS_LIMITS {
                            ui.selectable_value(
                                &mut preview.max_fps,
                                fps,
                                PreviewSettings::fps_label(fps),
                            );
                        }
                    });
                egui::ComboBox::from_id_salt("preview_scale")
                    .selected_text(preview.scale.label())
                    .show_ui(ui, |ui| {
                        for scale in PreviewScale::ALL {
                            ui.selectable_value(&mut preview.scale, scale, scale.label());
                        }
                    })
                    .response
                    .on_hover_text(format!("Preview resolution: {w} × {h} px"));
                ui.label(egui::RichText::new("Preview").color(theme::TEXT_DIM));
                if preview != self.state.project.settings.preview {
                    self.state.change_settings(|s| s.preview = preview);
                }
            });
        });
    }

    /// Runs a menu entry (in-window or native).
    pub fn menu_action(&mut self, action: crate::menu::MenuAction) {
        use crate::menu::MenuAction;
        match action {
            MenuAction::Ui(a) => self.actions.push(a),
            MenuAction::Timeline(c) => self.timeline_command(c),
            MenuAction::Export => self.export_window = true,
            MenuAction::ProjectSettings => self.project_settings_window = true,
        }
    }

    /// Installs the native macOS menu bar (call from the app's creation closure).
    #[cfg(target_os = "macos")]
    pub fn install_native_menu(&mut self) {
        self.native_menu = crate::menu::NativeMenu::install(self.wake.clone());
    }

    /// Runs an entry of the native menu bar. Its Cmd shortcuts reach the app
    /// only through the menu, so text fields get their own undo, redo and
    /// select-all back, and Quit closes like the window's close button.
    pub fn native_menu_action(&mut self, ctx: &egui::Context, action: crate::menu::MenuAction) {
        use crate::menu::MenuAction;
        let text_key = match action {
            MenuAction::Timeline(TimelineCommand::Undo) => Some((egui::Key::Z, false)),
            MenuAction::Timeline(TimelineCommand::Redo) => Some((egui::Key::Z, true)),
            MenuAction::Timeline(TimelineCommand::SelectAll) => Some((egui::Key::A, false)),
            MenuAction::Timeline(TimelineCommand::Cut) => Some((egui::Key::X, false)),
            MenuAction::Timeline(TimelineCommand::Copy) => Some((egui::Key::C, false)),
            MenuAction::Timeline(TimelineCommand::Paste) => Some((egui::Key::V, false)),
            _ => None,
        };
        match (action, text_key) {
            (_, Some((key, shift))) if ctx.text_edit_focused() => {
                let modifiers = egui::Modifiers {
                    shift,
                    mac_cmd: cfg!(target_os = "macos"),
                    ..egui::Modifiers::COMMAND
                };
                self.text_keys.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                });
            }
            // Would take the focus from the field being typed in.
            (MenuAction::Timeline(TimelineCommand::RenameLane(_)), _)
                if ctx.text_edit_focused() => {}
            (MenuAction::Ui(UiAction::Quit), _) => {
                // Works while minimised; the unsaved-changes prompt needs the window.
                if self.state.dirty {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => self.menu_action(action),
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let mut chosen = Vec::new();
        egui::Panel::top("menu").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                // macOS shows the same menus in the system menu bar.
                if !cfg!(target_os = "macos") {
                    for menu in crate::menu::menus() {
                        ui.menu_button(menu.title, |ui| {
                            for entry in menu.entries {
                                match entry {
                                    crate::menu::Entry::Separator => {
                                        ui.separator();
                                    }
                                    crate::menu::Entry::Item(item) => {
                                        let shortcut =
                                            item.shortcut.map(|s| s.label()).unwrap_or_default();
                                        if ui
                                            .add(
                                                egui::Button::new(item.label)
                                                    .shortcut_text(shortcut),
                                            )
                                            .clicked()
                                        {
                                            chosen.push(item.action);
                                            ui.close();
                                        }
                                    }
                                }
                            }
                        });
                    }
                }
                ui.separator();
                ui.label(egui::RichText::new(self.state.title()).color(theme::TEXT_DIM));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new("Export").fill(theme::ACCENT))
                        .clicked()
                    {
                        self.export_window = true;
                    }
                    self.level_meter(ui);
                });
            });
        });
        for action in chosen {
            self.menu_action(action);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&self.state.status).color(theme::TEXT_DIM));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} / {}",
                            self.state.playhead,
                            self.state.project.duration()
                        ))
                        .monospace(),
                    );
                });
            });
        });
    }

    fn media_bin(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("browser")
            .resizable(true)
            .default_size(260.0)
            .size_range(180.0..=640.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (tab, label) in [
                        (BrowserTab::Media, "Media"),
                        (BrowserTab::Effects, "Effects"),
                        (BrowserTab::Generators, "Generators"),
                    ] {
                        ui.selectable_value(&mut self.browser_tab, tab, label);
                    }
                });
                ui.separator();
                match self.browser_tab {
                    BrowserTab::Media => self.media_pool(ui),
                    BrowserTab::Effects => {
                        egui::ScrollArea::vertical()
                            .id_salt("effects-scroll")
                            .show(ui, |ui| {
                                self.effects_browser(ui);
                                ui.separator();
                                self.transitions_browser(ui);
                                ui.separator();
                                planned_list(ui, PLANNED_EFFECTS);
                            });
                    }
                    BrowserTab::Generators => self.generators_browser(ui),
                }
            });
    }

    /// Transitions to drag onto a cut, or double-click to add at the playhead.
    fn transitions_browser(&mut self, ui: &mut egui::Ui) {
        let mut add = None;
        egui::CollapsingHeader::new(egui::RichText::new("Transitions").strong())
            .id_salt("transitions-section")
            .default_open(true)
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("Drag onto a cut, or double-click to add at the playhead.")
                        .small()
                        .color(theme::TEXT_DIM),
                );
                ui.add_space(4.0);
                self.default_transition_row(ui);
                ui.add_space(4.0);
                let gap = ui.spacing().item_spacing.x;
                let width = ((ui.available_width() - gap) / 2.0).floor().max(60.0);
                let thumb = Vec2::new(width, (width * 9.0 / 16.0).round());
                let time = ui.input(|i| i.time) as f32;
                ui.horizontal_wrapped(|ui| {
                    for (i, kind) in BROWSER_TRANSITIONS.iter().enumerate() {
                        let (rect, response) = ui.allocate_exact_size(
                            thumb + Vec2::new(0.0, 16.0),
                            Sense::click_and_drag(),
                        );
                        let response = response.on_hover_text(kind.label());
                        let preview = Rect::from_min_size(rect.min, thumb);
                        // Static halfway frame; plays the transition on hover.
                        let progress = if response.hovered() {
                            ui.ctx().request_repaint();
                            ((time * 0.8) % 1.25).min(1.0)
                        } else {
                            0.5
                        };
                        let painter = ui.painter_at(preview);
                        paint_transition_preview(&painter, preview, kind, progress);
                        let stroke = if response.hovered() {
                            Stroke::new(1.5, theme::ACCENT)
                        } else {
                            Stroke::new(1.0, Color32::from_gray(70))
                        };
                        ui.painter()
                            .rect_stroke(preview, 3.0, stroke, StrokeKind::Inside);
                        ui.painter_at(rect).text(
                            Pos2::new(rect.center().x, rect.bottom() - 7.0),
                            Align2::CENTER_CENTER,
                            kind.label(),
                            FontId::proportional(11.0),
                            ui.visuals().text_color(),
                        );
                        response.dnd_set_drag_payload(TransitionPayload(i));
                        if response.dragged()
                            && let Some(pos) = ui.ctx().pointer_latest_pos()
                        {
                            let layer = egui::LayerId::new(
                                egui::Order::Tooltip,
                                ui.scope_id().with("transition-drag"),
                            );
                            let ghost =
                                Rect::from_min_size(pos + Vec2::new(12.0, 8.0), thumb * 0.6);
                            let painter = ui.ctx().layer_painter(layer).with_clip_rect(ghost);
                            paint_transition_preview(&painter, ghost, kind, 0.5);
                        }
                        if response.double_clicked() {
                            add = Some(i);
                        }
                    }
                });
            });
        if let Some(i) = add {
            self.timeline_command(TimelineCommand::AddTransition(i));
        }
    }

    /// The type and length that Cmd+T and every new transition start with.
    fn default_transition_row(&mut self, ui: &mut egui::Ui) {
        let mut next = self.state.default_transition;
        self.default_transition_controls.clear();
        self.default_transition_entries.clear();
        let (controls, entries) = (
            &mut self.default_transition_controls,
            &mut self.default_transition_entries,
        );
        ui.horizontal_wrapped(|ui| {
            ui.label("Default");
            let picker = egui::ComboBox::from_id_salt("default-transition")
                .selected_text(next.kind.label())
                .show_ui(ui, |ui| {
                    for kind in BROWSER_TRANSITIONS {
                        let r = ui.selectable_value(&mut next.kind, kind, kind.label());
                        entries.push(r.rect);
                    }
                });
            controls.push(picker.response.rect);
            let shown = next.duration.as_seconds();
            let mut secs = shown;
            let r = ui.add(
                egui::DragValue::new(&mut secs)
                    .custom_parser(|text| parse_number(text, shown, 2))
                    .range(0.0..=Transition::MAX_DURATION.as_seconds())
                    .speed(0.02)
                    .fixed_decimals(2)
                    .suffix(" s"),
            );
            controls.push(r.rect);
            if r.changed() {
                next.duration = Time::from_seconds(secs);
            }
        });
        if next != self.state.default_transition {
            self.state.set_default_transition(next);
        }
    }

    /// The cut on the lane under `pos` nearest to it, if close enough to drop
    /// a transition on: its incoming clip, x position and lane.
    fn cut_near(
        &self,
        rect: Rect,
        lanes: &[(TrackId, Rect)],
        pos: Pos2,
    ) -> Option<(ClipId, f32, Rect)> {
        let (track, lane) = lanes.iter().find(|(_, l)| l.y_range().contains(pos.y))?;
        let track = self.state.project.tracks.iter().find(|t| t.id == *track)?;
        let origin = rect.left() + HEADER_WIDTH;
        track
            .clips
            .windows(2)
            .filter(|w| w[0].end() == w[1].start)
            .map(|w| (w[1].id, origin + self.state.time_to_x(w[1].start)))
            .filter(|(_, x)| (x - pos.x).abs() <= CUT_DROP_DISTANCE && *x >= origin)
            .min_by(|a, b| (a.1 - pos.x).abs().total_cmp(&(b.1 - pos.x).abs()))
            .map(|(id, x)| (id, x, *lane))
    }

    fn media_pool(&mut self, ui: &mut egui::Ui) {
        if ui.button("Import…").clicked() {
            self.actions.push(UiAction::Import);
        }
        let mut add = false;
        self.media_previews.poll();
        self.media_rows.clear();
        egui::ScrollArea::vertical()
            .max_height(ui.available_height() - 40.0)
            .show(ui, |ui| {
                for asset in &self.state.project.media {
                    let selected = self.state.selected_media == Some(asset.id);
                    let size = Vec2::new(ui.available_width(), MEDIA_THUMB.y + 8.0);
                    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                    self.media_rows.push((asset.id, rect));
                    response.widget_info(|| {
                        let kind = egui::Role::Button;
                        egui::WidgetInfo::selected(kind, true, selected, asset.display_name())
                    });
                    if response.clicked() {
                        self.state.selected_media = Some(asset.id);
                    }
                    if response.double_clicked() {
                        self.state.selected_media = Some(asset.id);
                        add = true;
                    }
                    // Files are only read once their row comes into view.
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let preview = self.media_previews.get(asset);
                    paint_media_row(ui, rect, asset, preview, selected, response.hovered());
                    let mut tip = asset.path.display().to_string();
                    if let MediaPreview::Failed(e) = preview {
                        tip = format!("{tip}\nNo preview: {e}");
                    }
                    response.on_hover_text(tip);
                }
            });
        ui.separator();
        if ui
            .add_enabled(
                self.state.selected_media.is_some(),
                egui::Button::new("Add to timeline"),
            )
            .clicked()
        {
            add = true;
        }
        if add && self.state.append_selected_media().is_some() {
            self.touch();
        }
    }

    /// Size in output pixels of a clip's picture at scale 1.
    fn clip_size(&mut self, id: ClipId) -> (f64, f64) {
        let project = &self.state.project;
        let frame = (project.settings.width, project.settings.height);
        let asset = project
            .clip(id)
            .and_then(|c| c.media)
            .and_then(|m| project.media(m));
        let (w, h) = match asset {
            Some(asset) => {
                let source = asset.source();
                let size = *self
                    .picture_sizes
                    .entry(source)
                    .or_insert_with_key(|source| {
                        let still = asset.kind() == MediaKind::Image;
                        framework_media::VideoReader::open(source, still).map_or_else(
                            |_| {
                                let video = asset.info.video.as_ref();
                                video.map_or((0.0, 0.0), |v| (v.width.into(), v.height.into()))
                            },
                            |reader| reader.display_size(),
                        )
                    });
                framework_media::fitted_size(size, frame)
            }
            // Generators fill the frame.
            None => frame,
        };
        (f64::from(w), f64::from(h))
    }

    /// Transform controls for the selected video/image clips.
    fn inspector(&mut self, ui: &mut egui::Ui) {
        self.inspector_controls.clear();
        self.size_controls.clear();
        self.keyframes.icons.clear();
        self.volume_control = None;
        if let Some(id) = self.state.selected_transition {
            self.transition_inspector(ui, id);
            return;
        }
        if self.lane_inspector(ui) {
            return;
        }
        let audible = self.state.selected_audible();
        let volume = audible
            .first()
            .and_then(|&id| self.state.project.clip(id))
            .map(|c| c.gain_db_at(self.state.edit_time(c)));
        let mut volume_edit = None;
        let mut volume_active = false;
        let ids = self.state.selected_visuals();
        let Some(current) = ids
            .first()
            .and_then(|&id| self.state.project.clip(id))
            .map(|c| c.transform_at(self.state.edit_time(c)))
        else {
            if let Some(volume) = volume {
                egui::Panel::right("inspector")
                    .resizable(false)
                    .exact_size(INSPECTOR_WIDTH)
                    .show(ui, |ui| {
                        ui.add_space(6.0);
                        clips_selected(ui, "Audio", audible.len());
                        let r = self.volume_row(ui, &audible, volume, &mut volume_edit);
                        volume_active = r.dragged() || r.has_focus();
                        self.volume_control = Some(r.rect);
                    });
                self.edit_clip_volume(&audible, volume_edit);
            }
            if !volume_active {
                self.end_inspector_gesture();
            }
            return;
        };
        let generator_ids = self.state.selected_generators();
        let current_generator = generator_ids
            .first()
            .and_then(|&id| self.state.project.clip(id))
            .and_then(|c| c.generator_at(self.state.edit_time(c)));
        let picture = &self.state.project.settings;
        // Gradient angles are measured on the picture as it is shown.
        let (frame_width, frame_height) = (picture.width, f64::from(picture.height));
        let shown_size = |state: &EditorState, id: ClipId| {
            let aspect = state
                .project
                .clip(id)
                .map_or(1.0, |c| c.transform_at(state.edit_time(c)).aspect);
            (frame_width, ((frame_height * aspect).round() as u32).max(1))
        };
        let picture_size = generator_ids
            .first()
            .map_or((1, 1), |&id| shown_size(&self.state, id));
        // One unit of the size controls is this fraction of the size at scale 1.
        let sizes: Vec<(f64, f64)> = if self.size_in_pixels {
            ids.iter().map(|&id| self.clip_size(id)).collect()
        } else {
            vec![(100.0, 100.0); ids.len()]
        };
        let (width, height) = sizes[0];
        // What any of the clips can take; each one stops at its own limits.
        let limits = |unit: fn(&(f64, f64)) -> f64| {
            let (min, max) = sizes
                .iter()
                .map(unit)
                .fold((f64::MAX, 0.0), |(lo, hi), u| (u.min(lo), u.max(hi)));
            min * framework_core::Transform::MIN_SCALE..=max * framework_core::Transform::MAX_SCALE
        };
        let size_limits = [limits(|s| s.0), limits(|s| s.1)];
        let mut entered = [false; 2];
        let was_in_pixels = self.size_in_pixels;
        let mut generator_edit = None;
        let mut generator_active = false;
        let (mut crop_edit, mut crop_active) = (Vec::new(), false);
        let mut effects_active = false;
        // Values are edited in percent (sizes also in pixels), the rotation in degrees.
        let shown = [
            current.x * 100.0,
            current.y * 100.0,
            current.scale * width,
            current.height_scale() * height,
            current.rotation,
            // Rounded like the slider does, which must not count as an edit.
            (current.opacity * 100.0).round(),
        ];
        let mut pct = shown;
        let mut active = false;
        let mut reset = false;
        egui::Panel::right("inspector")
            .resizable(false)
            .exact_size(INSPECTOR_WIDTH)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width() - SCROLL_BAR);
                        ui.add_space(6.0);
                        clips_selected(ui, "Transform", ids.len());
                        egui::Grid::new("transform")
                            .num_columns(2)
                            .spacing([12.0, 8.0])
                            .show(ui, |ui| {
                                let size_unit = if was_in_pixels { " px" } else { " %" };
                                let fields = [
                                    ("Position X", -200.0..=200.0, " %"),
                                    ("Position Y", -200.0..=200.0, " %"),
                                    ("Width", size_limits[0].clone(), size_unit),
                                    ("Height", size_limits[1].clone(), size_unit),
                                    ("Rotation", -3600.0..=3600.0, "°"),
                                ];
                                for (i, (label, range, suffix)) in fields.into_iter().enumerate() {
                                    if i == 2 {
                                        ui.label("Size");
                                        ui.horizontal(|ui| {
                                            for (label, pixels, tip) in [
                                                (
                                                    "%",
                                                    false,
                                                    "Percent of the size that fits the frame",
                                                ),
                                                ("px", true, "Pixels of the exported picture"),
                                            ] {
                                                let r = ui
                                                    .selectable_value(
                                                        &mut self.size_in_pixels,
                                                        pixels,
                                                        label,
                                                    )
                                                    .on_hover_text(tip);
                                                self.size_controls.push(r.rect);
                                            }
                                            let r = lock_button(ui, &mut self.keep_proportions);
                                            self.size_controls.push(r.rect);
                                        });
                                        ui.end_row();
                                    }
                                    let pixels = was_in_pixels && matches!(i, 2 | 3);
                                    ui.horizontal(|ui| {
                                        self.keyframe_icon(ui, &ids, Param::TRANSFORM[i]);
                                        ui.label(label);
                                    });
                                    let typed_number = std::cell::Cell::new(None);
                                    let r = ui.add(
                                        egui::DragValue::new(&mut pct[i])
                                            .range(range)
                                            .custom_parser(|text| {
                                                let number = parse_number(
                                                    text,
                                                    shown[i],
                                                    if pixels { 0 } else { 1 },
                                                );
                                                typed_number.set(Some(number.is_some()));
                                                number
                                            })
                                            .speed(if pixels { 1.0 } else { 0.5 })
                                            .fixed_decimals(if pixels { 0 } else { 1 })
                                            .suffix(suffix),
                                    );
                                    active |= r.dragged() || r.has_focus();
                                    if matches!(i, 2 | 3) {
                                        if let Some(number) = typed_number.get() {
                                            self.size_typed = number;
                                        }
                                        if r.lost_focus() {
                                            entered[i - 2] = std::mem::take(&mut self.size_typed)
                                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                        }
                                    }
                                    if i == 3 {
                                        self.size_controls.push(r.rect);
                                    } else {
                                        self.inspector_controls.push(r.rect);
                                    }
                                    ui.end_row();
                                }
                                ui.horizontal(|ui| {
                                    self.keyframe_icon(ui, &ids, Param::Opacity);
                                    ui.label("Opacity");
                                });
                                ui.spacing_mut().slider_width = 80.0;
                                let r = ui.add(
                                    egui::Slider::new(&mut pct[5], 0.0..=100.0)
                                        .fixed_decimals(0)
                                        .suffix(" %"),
                                );
                                active |= r.dragged() || r.has_focus();
                                self.inspector_controls.push(r.rect);
                                ui.end_row();
                            });
                        ui.add_space(6.0);
                        let r = ui.button("Reset transform");
                        reset = r.clicked();
                        self.inspector_controls.push(r.rect);
                        if let Some(generator) = &current_generator {
                            let mut drawing_line = self.drawing_line;
                            let mut controls = std::mem::take(&mut self.inspector_controls);
                            (generator_edit, generator_active) = generators::controls(
                                ui,
                                generator,
                                picture_size,
                                generator_ids.len() == 1 && self.state.selected_clips.len() == 1,
                                &mut drawing_line,
                                &mut controls,
                                |ui, param| self.keyframe_icon(ui, &generator_ids, param),
                            );
                            self.drawing_line = drawing_line;
                            self.inspector_controls = controls;
                        }
                        if let Some(volume) = volume {
                            ui.add_space(12.0);
                            clips_selected(ui, "Audio", audible.len());
                            let r = self.volume_row(ui, &audible, volume, &mut volume_edit);
                            volume_active = r.dragged() || r.has_focus();
                            self.volume_control = Some(r.rect);
                        }
                        (crop_edit, crop_active) = self.crop_controls(ui, &ids);
                        effects_active = self.effect_controls(ui);
                    });
            });
        self.edit_clip_volume(&audible, volume_edit);
        let [x, y, rotation, opacity] = [pct[0] / 100.0, pct[1] / 100.0, pct[4], pct[5] / 100.0];
        // Compared in display units: converting to percent and back can differ in
        // the last bit, which must not count as an edit.
        let mut edited: [bool; 6] = std::array::from_fn(|i| pct[i] != shown[i]);
        // The size of the first clip may be entered for the others as well.
        // During a gesture they already got it.
        if ids.len() > 1 && !self.inspector_gesture {
            edited[2] |= entered[0];
            edited[3] |= entered[1];
        }
        if self.canvas_drag.is_none() && (reset || edited.contains(&true)) {
            self.state.begin_gesture();
            self.inspector_gesture = true;
            // Only the edited value is applied, so other differences between clips stay.
            let keep = self.keep_proportions;
            let mut changed = false;
            for (&id, &(width, height)) in ids.iter().zip(&sizes) {
                if reset {
                    changed |= self.state.reset_transform(id);
                    continue;
                }
                changed |= self.state.update_transforms(&[id], |t| {
                    for (field, value, on) in [
                        (&mut t.x, x, edited[0]),
                        (&mut t.y, y, edited[1]),
                        (&mut t.rotation, rotation, edited[4]),
                        (&mut t.opacity, opacity, edited[5]),
                    ] {
                        if on {
                            *field = value;
                        }
                    }
                    if edited[2] && pct[2] != t.scale * width {
                        t.set_width_scale(pct[2] / width, keep);
                    }
                    if edited[3] && pct[3] != t.height_scale() * height {
                        t.set_height_scale(pct[3] / height, keep);
                    }
                });
            }
            if changed {
                self.touch();
            }
        }
        if let Some(edit) = generator_edit
            && self.canvas_drag.is_none()
            && self.line_drag.is_none()
        {
            self.state.begin_gesture();
            self.inspector_gesture = true;
            self.generator_gesture = true;
            let mut changed = false;
            for &id in &generator_ids {
                let size = shown_size(&self.state, id);
                changed |= self.state.update_generators(&[id], |g| edit.apply(g, size));
            }
            if changed {
                self.touch();
            }
        }
        if !crop_edit.is_empty() && self.canvas_drag.is_none() && self.line_drag.is_none() {
            self.state.begin_gesture();
            self.inspector_gesture = true;
            self.crop_gesture = true;
            for (param, value) in crop_edit {
                if self.state.set_value(&ids, param, value) {
                    self.touch();
                }
            }
        }
        let others = generator_active || volume_active || crop_active || effects_active;
        if !active && !others {
            self.end_inspector_gesture();
        }
    }

    /// How much is cut off at each edge. Returns the edits made this frame
    /// and whether a control is still being worked with.
    fn crop_controls(&mut self, ui: &mut egui::Ui, ids: &[ClipId]) -> (Vec<(Param, f64)>, bool) {
        let mut edits = Vec::new();
        let mut active = false;
        let Some(clip) = ids.first().and_then(|id| self.state.project.clip(*id)) else {
            return (edits, active);
        };
        let at = self.state.edit_time(clip);
        let values = Param::CROP.map(|p| clip.value_at(p, at) * 100.0);
        self.crop_rects.clear();
        ui.add_space(10.0);
        ui.label(egui::RichText::new("Crop").strong().size(15.0));
        ui.add_space(4.0);
        egui::Grid::new("crop")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                let rows = ["Left", "Top", "Right", "Bottom"];
                for ((param, label), shown) in Param::CROP.into_iter().zip(rows).zip(values) {
                    ui.horizontal(|ui| {
                        self.keyframe_icon(ui, ids, param);
                        ui.label(label);
                    });
                    let mut value = shown;
                    let r = ui.add(
                        egui::DragValue::new(&mut value)
                            .range(0.0..=100.0)
                            .custom_parser(|text| parse_number(text, shown, 1))
                            .speed(0.25)
                            .fixed_decimals(1)
                            .suffix(" %"),
                    );
                    active |= r.dragged() || r.has_focus();
                    self.crop_rects.push(r.rect);
                    if value != shown {
                        edits.push((param, value / 100.0));
                    }
                    ui.end_row();
                }
            });
        (edits, active)
    }

    fn volume_row(
        &mut self,
        ui: &mut egui::Ui,
        ids: &[ClipId],
        volume: f64,
        edit: &mut Option<f64>,
    ) -> egui::Response {
        ui.horizontal(|ui| {
            self.keyframe_icon(ui, ids, Param::Volume);
            volume_slider(ui, volume, edit)
        })
        .inner
    }

    fn edit_clip_volume(&mut self, ids: &[ClipId], db: Option<f64>) {
        if let Some(db) = db
            && self.canvas_drag.is_none()
        {
            self.state.begin_gesture();
            self.inspector_gesture = true;
            self.volume_gesture = true;
            if self.state.set_clip_volume(ids, db) {
                self.volume_changed();
            }
        }
    }

    fn end_inspector_gesture(&mut self) {
        if std::mem::take(&mut self.inspector_gesture) {
            let volume = std::mem::take(&mut self.volume_gesture);
            let label = if self.state.selected_transition.is_some() {
                "Changed transition"
            } else if volume {
                "Changed volume"
            } else if std::mem::take(&mut self.effect_gesture) {
                "Changed effect"
            } else if std::mem::take(&mut self.crop_gesture) {
                "Changed crop"
            } else if std::mem::take(&mut self.generator_gesture) {
                "Changed generator"
            } else {
                "Changed transform"
            };
            self.state.end_gesture(label);
        }
    }

    /// Type, duration and parameters of the selected transition.
    fn transition_inspector(&mut self, ui: &mut egui::Ui, id: ClipId) {
        use framework_core::{Direction, Shape, TransitionKind as K};
        let Some(current) = self.state.project.clip(id).and_then(|c| c.transition_in) else {
            self.end_inspector_gesture();
            return;
        };
        let mut next = current;
        let mut active = false;
        let mut remove = false;
        let controls = &mut self.inspector_controls;
        egui::Panel::right("inspector")
            .resizable(false)
            .exact_size(INSPECTOR_WIDTH)
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.label(egui::RichText::new("Transition").strong().size(15.0));
                ui.add_space(4.0);
                egui::Grid::new("transition")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        let types = TRANSITION_TYPES;
                        let index = transition_type(&next.kind);
                        let mut chosen = index;
                        ui.label("Type");
                        egui::ComboBox::from_id_salt("transition-type")
                            .selected_text(types[index].0)
                            .show_ui(ui, |ui| {
                                for (i, (name, _)) in types.iter().enumerate() {
                                    ui.selectable_value(&mut chosen, i, *name);
                                }
                            });
                        if chosen != index {
                            let mut kind = types[chosen].1;
                            if let (
                                Some(d),
                                K::Wipe { direction, .. }
                                | K::Push { direction }
                                | K::Slide { direction }
                                | K::SlideOut { direction },
                            ) = (next.kind.direction(), &mut kind)
                            {
                                *direction = d;
                            }
                            next.kind = kind;
                        }
                        ui.end_row();
                        ui.label("Duration");
                        let shown = next.duration.as_seconds();
                        let mut secs = shown;
                        let r = ui.add(
                            egui::DragValue::new(&mut secs)
                                .custom_parser(|text| parse_number(text, shown, 2))
                                .range(0.0..=Transition::MAX_DURATION.as_seconds())
                                .speed(0.02)
                                .fixed_decimals(2)
                                .suffix(" s"),
                        );
                        active |= r.dragged() || r.has_focus();
                        controls.push(r.rect);
                        if r.changed() {
                            next.duration = Time::from_seconds(secs);
                        }
                        ui.end_row();
                        let direction_row = |ui: &mut egui::Ui, direction: &mut Direction| {
                            ui.label("Direction");
                            egui::ComboBox::from_id_salt("transition-direction")
                                .selected_text(direction.label())
                                .show_ui(ui, |ui| {
                                    for d in Direction::ALL {
                                        ui.selectable_value(direction, d, d.label());
                                    }
                                });
                            ui.end_row();
                        };
                        let softness_row =
                            |ui: &mut egui::Ui,
                             softness: &mut f64,
                             active: &mut bool,
                             controls: &mut Vec<Rect>| {
                                ui.label("Softness");
                                let mut pct = *softness * 100.0;
                                let r = ui.add(
                                    egui::Slider::new(&mut pct, 0.0..=100.0)
                                        .fixed_decimals(0)
                                        .suffix(" %"),
                                );
                                *active |= r.dragged() || r.has_focus();
                                controls.push(r.rect);
                                if r.changed() {
                                    *softness = pct / 100.0;
                                }
                                ui.end_row();
                            };
                        match &mut next.kind {
                            K::Dip { colour } => {
                                ui.label("Colour");
                                ui.color_edit_button_srgb(colour);
                                // The picker's sliders live in a popup; any drag there
                                // continues the same undo step.
                                active |= ui.ctx().dragged_id().is_some();
                                ui.end_row();
                            }
                            K::Wipe {
                                direction,
                                softness,
                            } => {
                                direction_row(ui, direction);
                                softness_row(ui, softness, &mut active, controls);
                            }
                            K::Shape { shape, softness } => {
                                ui.label("Shape");
                                egui::ComboBox::from_id_salt("transition-shape")
                                    .selected_text(shape.label())
                                    .show_ui(ui, |ui| {
                                        for s in Shape::ALL {
                                            ui.selectable_value(shape, s, s.label());
                                        }
                                    });
                                ui.end_row();
                                softness_row(ui, softness, &mut active, controls);
                            }
                            K::Push { direction }
                            | K::Slide { direction }
                            | K::SlideOut { direction } => {
                                direction_row(ui, direction);
                            }
                            K::Dissolve | K::Zoom => {}
                        }
                    });
                ui.add_space(6.0);
                let r = ui.button("Remove transition");
                remove = r.clicked();
                controls.push(r.rect);
            });
        if remove {
            self.end_inspector_gesture();
            self.state.remove_transitions();
            self.touch();
            return;
        }
        if next != current {
            self.state.begin_gesture();
            self.inspector_gesture = true;
            if self.state.update_transition(id, |t| *t = next) {
                self.touch();
            }
        } else if !active {
            self.end_inspector_gesture();
        }
    }

    /// Where each active transition of `track` is drawn: across its cut, as a
    /// strip along the bottom of the clips so their names and handles stay visible.
    fn transition_rects(
        &self,
        rect: Rect,
        lane: Rect,
        track: &framework_core::Track,
    ) -> Vec<(ClipId, Rect, Time)> {
        let origin = rect.left() + HEADER_WIDTH;
        let top =
            (lane.top() + TRACK_HEIGHT - 5.0 - TRANSITION_STRIP).max(rect.top() + RULER_HEIGHT);
        let bottom = (lane.top() + TRACK_HEIGHT - 5.0).min(rect.bottom());
        track
            .cuts()
            .filter_map(|cut| {
                let x0 = origin + self.state.time_to_x(cut.start);
                let x1 = origin + self.state.time_to_x(cut.end);
                (x1 >= origin && x0 <= rect.right() && top < bottom).then(|| {
                    let r = Rect::from_min_max(
                        Pos2::new(x0.max(origin), top),
                        Pos2::new(x1.min(rect.right()), bottom),
                    );
                    (cut.incoming.id, r, cut.at)
                })
            })
            .collect()
    }

    /// The outline of each clip drawn in the preview, bottom first.
    fn outlines(&self, view: Rect, area: Rect) -> Vec<(ClipId, crate::canvas::Outline)> {
        self.preview_layers
            .iter()
            .filter_map(|b| {
                let clip = self.state.project.clip(b.clip)?;
                let t = clip.transform_at(self.state.playhead).clamped();
                let o = crate::canvas::Outline::new(view, (b.width, b.height), &t)
                    .cropped(clip.crop_at(self.state.playhead));
                Some((b.clip, o.keep_handle_in(area)))
            })
            .collect()
    }

    /// Move, scale and rotate handles for the selected clips, drawn over the preview.
    fn canvas_handles(&mut self, ui: &mut egui::Ui, view: Rect, area: Rect) {
        use crate::canvas::{self, Handle};
        let selected = self.state.selected_visuals();
        let outlines = self.outlines(view, area);
        let handles: Vec<_> = outlines
            .iter()
            .filter(|(id, _)| selected.contains(id))
            .copied()
            .collect();
        let resp = ui.interact(area, ui.scope_id().with("canvas"), Sense::click_and_drag());
        let line = self.gradient_line(&outlines);
        if self.drawing_line && (line.is_none() || ui.input(|i| i.key_pressed(egui::Key::Escape))) {
            self.drawing_line = false;
        }
        self.drag_gradient_line(ui, &resp, line);
        // Corner and rotation handles of any selected clip win over moving a body.
        let hit = |p: Pos2| {
            let hits = || {
                handles
                    .iter()
                    .rev()
                    .filter_map(move |(_, o)| o.hit(p).map(|h| (h, *o)))
            };
            hits()
                .find(|(h, _)| *h != Handle::Move)
                .or_else(|| hits().next())
        };
        if resp.drag_started()
            && self.line_drag.is_none()
            && let Some(start) = ui.input(|i| i.pointer.press_origin())
            && let Some((handle, outline)) = hit(start)
        {
            self.end_inspector_gesture();
            self.state.begin_gesture();
            self.canvas_drag = Some(CanvasDrag {
                handle,
                outline,
                start,
            });
        }
        if let Some(d) = self.canvas_drag
            && let Some(now) = resp.interact_pointer_pos()
        {
            let snap = ui.input(|i| i.modifiers.shift);
            let values: Vec<_> = self
                .state
                .gesture_start()
                .map(|start| {
                    selected
                        .iter()
                        .filter_map(|&id| {
                            let clip = start.clip(id)?;
                            let orig = clip.transform_at(self.state.edit_time(clip));
                            let next = canvas::drag(
                                d.handle,
                                &d.outline,
                                view,
                                orig,
                                (d.start, now),
                                snap,
                                self.keep_proportions,
                            );
                            Some((id, next))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut changed = false;
            for (id, next) in values {
                changed |= self.state.update_transforms(&[id], |t| *t = next);
            }
            if changed {
                self.touch();
            }
        }
        if resp.drag_stopped() && self.canvas_drag.take().is_some() {
            self.state.end_gesture("Transformed clip");
        }
        if resp.clicked()
            && !self.drawing_line
            && let Some(p) = resp.interact_pointer_pos()
        {
            // Clicking a picture selects its clip; clicking empty space clears the selection.
            let additive = ui.input(|i| i.modifiers.shift || i.modifiers.command);
            match outlines.iter().rev().find(|(_, o)| o.contains(p)) {
                Some((id, _)) => self.state.select_clip(*id, additive),
                None if !additive => {
                    self.state.selected_clips.clear();
                    self.state.selected_transition = None;
                }
                None => {}
            }
        }
        if let Some(p) = resp.hover_pos() {
            let on_line = line.is_some_and(|(_, o, l)| canvas::line_hit(&o, l, p).is_some());
            let icon = match self.canvas_drag.map(|d| d.handle).or(hit(p).map(|h| h.0)) {
                _ if self.drawing_line => egui::CursorIcon::Crosshair,
                _ if on_line || self.line_drag.is_some() => egui::CursorIcon::Grab,
                Some(Handle::Move) => egui::CursorIcon::Move,
                Some(Handle::Corner(i)) if i % 2 == 0 => egui::CursorIcon::ResizeNwSe,
                Some(Handle::Corner(_)) => egui::CursorIcon::ResizeNeSw,
                Some(Handle::Rotate) => egui::CursorIcon::Alias,
                None => egui::CursorIcon::Default,
            };
            ui.ctx().set_cursor_icon(icon);
        }
        // Painted from the updated transforms, so the outline follows the drag at once.
        let painter = ui.painter_at(area);
        let outlines = self.outlines(view, area);
        for (id, o) in &outlines {
            if selected.contains(id) {
                o.paint(&painter);
            }
        }
        if let Some((id, o, l)) = self.gradient_line(&outlines) {
            let clip = self.state.project.clip(id);
            let colours = clip.and_then(|c| c.generator_at(self.state.edit_time(c)));
            if let Some(Generator::Gradient { from, to, .. }) = colours {
                let colour = |c: [u8; 4]| Color32::from_rgb(c[0], c[1], c[2]);
                canvas::paint_line(&painter, &o, l, (colour(from), colour(to)));
            }
        }
    }

    /// The clip, outline and line of the selected linear gradient. Only with
    /// a single clip selected, so a drag never changes one of several clips
    /// the inspector shows as one.
    fn gradient_line(
        &self,
        outlines: &[(ClipId, crate::canvas::Outline)],
    ) -> Option<(ClipId, crate::canvas::Outline, crate::canvas::Line)> {
        let [id] = self.state.selected_clips[..] else {
            return None;
        };
        let clip = self.state.project.clip(id)?;
        let generator = clip.generator_at(self.state.edit_time(clip))?;
        let (_, outline) = outlines.iter().find(|(c, _)| *c == id)?;
        (generator.generator_type() == GeneratorType::Linear)
            .then(|| Some((id, *outline, generator.line()?)))
            .flatten()
    }

    /// Moves the end points of the gradient line, or draws a new line, by dragging in the preview.
    fn drag_gradient_line(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        line: Option<(ClipId, crate::canvas::Outline, crate::canvas::Line)>,
    ) {
        use crate::canvas::{self, LineGrab};
        if resp.drag_started()
            && self.canvas_drag.is_none()
            && let Some((clip, outline, line)) = line
            && let Some(start) = ui.input(|i| i.pointer.press_origin())
            && let Some(grab) = if self.drawing_line {
                Some(LineGrab::Draw)
            } else {
                canvas::line_hit(&outline, line, start)
            }
        {
            self.end_inspector_gesture();
            self.state.begin_gesture();
            self.line_drag = Some(LineDrag {
                grab,
                clip,
                outline,
                line,
                start,
            });
        }
        if let Some(d) = self.line_drag
            && let Some(now) = resp.interact_pointer_pos()
        {
            let snap = ui.input(|i| i.modifiers.shift);
            let (start, end) = canvas::drag_line(d.grab, &d.outline, d.line, (d.start, now), snap);
            if self
                .state
                .update_generators(&[d.clip], |g| g.set_line(start, end))
            {
                self.touch();
            }
        }
        if resp.drag_stopped()
            && let Some(d) = self.line_drag.take()
        {
            self.state.end_gesture("Changed generator");
            if d.grab == LineGrab::Draw {
                self.drawing_line = false;
            }
        }
    }

    fn preview_panel(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::no_frame()
            .frame(egui::Frame::new().fill(theme::BG))
            .show(ui, |ui| {
                egui::Panel::bottom("transport").show(ui, |ui| self.transport_bar(ui));
                let rect = ui.available_rect_before_wrap();
                match &self.preview_texture {
                    Some(tex) => {
                        let size = fit_aspect(rect.size(), tex.resolution_vec2());
                        let target = Rect::from_center_size(rect.center(), size);
                        egui::Image::new((tex.id(), size)).paint_at(ui, target);
                        self.preview_view = Some((target, rect));
                        self.canvas_handles(ui, target, rect);
                    }
                    None => {
                        ui.centered_and_justified(|ui| {
                            ui.label(egui::RichText::new("No preview").color(theme::TEXT_DIM));
                        });
                    }
                }
            });
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let height = RULER_HEIGHT + TRACK_HEIGHT * self.state.project.tracks.len() as f32 + 48.0;
        egui::Panel::bottom("timeline")
            .resizable(true)
            .default_size(height.max(200.0))
            .size_range(120.0..=f32::INFINITY)
            .show(ui, |ui| {
                let mut commands = Vec::new();
                self.timeline_toolbar(ui, &mut commands);
                let rect = ui.available_rect_before_wrap();
                let response = ui.allocate_rect(rect, Sense::click_and_drag());
                self.timeline_rect = rect;
                self.timeline_input(ui, rect, &response);
                self.timeline_clips(ui, rect, &mut commands);
                for command in commands {
                    self.timeline_command(command);
                }
                self.request_waveforms(rect);
                self.paint_timeline(ui, rect);
                self.lane_volumes(ui, rect);
                self.lane_name_field(ui, rect);
            });
    }

    fn timeline_toolbar(&mut self, ui: &mut egui::Ui, commands: &mut Vec<TimelineCommand>) {
        let cmd = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        ui.horizontal(|ui| {
            let mut button = |ui: &mut egui::Ui, enabled: bool, label: &str, tip: String, c| {
                if ui
                    .add_enabled(enabled, egui::Button::new(label))
                    .on_hover_text(tip)
                    .clicked()
                {
                    commands.push(c);
                }
            };
            button(
                ui,
                self.state.can_undo(),
                "Undo",
                format!("Undo ({cmd} Z)"),
                TimelineCommand::Undo,
            );
            button(
                ui,
                self.state.can_redo(),
                "Redo",
                format!("Redo ({cmd} Shift Z)"),
                TimelineCommand::Redo,
            );
            ui.separator();
            button(
                ui,
                true,
                "Split",
                format!("Split at the playhead (S or {cmd} B)"),
                TimelineCommand::Split,
            );
            button(
                ui,
                true,
                "+ Video lane",
                "Add an empty video lane".into(),
                TimelineCommand::AddLane(TrackKind::Video),
            );
            button(
                ui,
                true,
                "+ Audio lane",
                "Add an empty audio lane".into(),
                TimelineCommand::AddLane(TrackKind::Audio),
            );
            ui.toggle_value(&mut self.snapping, "Snap")
                .on_hover_text("Snap clips to clip edges and the playhead");
            ui.toggle_value(&mut self.playhead_snap, "Snap playhead")
                .on_hover_text(
                    "The playhead snaps to clip starts and ends; hold Shift to move it freely",
                );
            ui.separator();
            ui.label(egui::RichText::new("Zoom").color(theme::TEXT_DIM));
            let width = self.timeline_width;
            if ui
                .add_enabled(self.state.zoom > MIN_ZOOM, egui::Button::new("−"))
                .on_hover_text(format!("Zoom out ({cmd} − or {cmd} + scroll)"))
                .clicked()
            {
                self.state.zoom_step(false, width);
            }
            if ui
                .add_enabled(self.state.zoom < MAX_ZOOM, egui::Button::new("+"))
                .on_hover_text(format!("Zoom in ({cmd} + or {cmd} + scroll)"))
                .clicked()
            {
                self.state.zoom_step(true, width);
            }
            if ui
                .button("Fit")
                .on_hover_text(format!("Show the whole project ({cmd} 0)"))
                .clicked()
            {
                self.state.zoom_to_fit(width);
            }
        });
    }

    fn timeline_input(&mut self, ui: &egui::Ui, rect: Rect, response: &egui::Response) {
        let origin = rect.left() + HEADER_WIDTH;
        self.timeline_width = (rect.right() - origin).max(0.0);
        let in_lanes = |p: Pos2| p.x >= origin && p.y > rect.top() + RULER_HEIGHT;
        let (press, modifiers, down) = ui.input(|i| {
            (
                i.pointer.press_origin(),
                i.modifiers,
                i.pointer.primary_down(),
            )
        });
        let pointer = ui.input(|i| i.pointer.interact_pos());
        // Dragging across empty lane space draws a selection box.
        if response.drag_started()
            && let Some(p) = press.filter(|p| in_lanes(*p))
        {
            let additive = modifiers.shift || modifiers.command;
            self.marquee = Some(Marquee {
                origin: p,
                current: p,
                base: if additive {
                    self.state.selected_clips.clone()
                } else {
                    Vec::new()
                },
            });
        }
        if let Some(m) = &mut self.marquee {
            // Includes the release position on the frame the button goes up.
            if let Some(pos) = pointer {
                m.current = pos;
            }
            let area = Rect::from_two_pos(m.origin, m.current);
            let mut selection = m.base.clone();
            for (id, r) in &self.clip_rects {
                if r.intersects(area) && !selection.contains(id) {
                    selection.push(*id);
                }
            }
            self.state.selected_clips = selection;
            self.state.selected_transition = None;
            if !down {
                self.marquee = None;
            }
        } else if let Some(pos) = response.interact_pointer_pos() {
            let t = self.snap_playhead(
                self.state.x_to_time((pos.x - origin).max(0.0)),
                modifiers.shift,
            );
            // A press in the ruler scrubs, also when the drag moves over the
            // lanes; empty lane space moves the playhead on click.
            if press.is_some_and(|p| p.x >= origin && !in_lanes(p)) {
                self.scrubbing = true;
            }
            // `press_origin` is gone on the release frame: remember the scrub,
            // and treat a click in the ruler like one.
            let ruler_click = response.clicked() && pos.x >= origin && !in_lanes(pos);
            if self.scrubbing || ruler_click {
                self.state.set_playhead(t);
            } else if response.clicked() && in_lanes(pos) {
                self.state.set_playhead(t);
                self.state.selected_clips.clear();
                self.state.selected_transition = None;
                // Clicking empty space in a lane still makes it the active one,
                // so a paste can be aimed at a lane without selecting a clip.
                if let Some((track, _)) = self
                    .lane_rects
                    .iter()
                    .find(|(_, r)| pos.y >= r.top() && pos.y <= r.bottom())
                {
                    self.state.set_active_lane(*track);
                }
            }
        }
        if !down {
            self.scrubbing = false;
        }
        // Cmd/Ctrl + wheel and pinch arrive as zoom_delta.
        let (scroll, zoom, pointer) =
            ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
        let x = pointer.map_or(0.0, |p| (p.x - origin).max(0.0));
        self.zoom_anchor = self.zoom_anchor.filter(|a| (a.x - x).abs() < 1.0);
        // Anywhere over the timeline, also over clips and lane headers.
        if ui.rect_contains_pointer(rect) {
            if zoom != 1.0 {
                self.zoom_at_pointer(zoom, x);
            }
            // The wheel scrolls lanes when they do not fit; horizontal
            // scrolling (or Shift + wheel) always scrolls time.
            let lanes = self.state.project.tracks.len() as f32 * TRACK_HEIGHT;
            let max = (lanes - (rect.height() - RULER_HEIGHT)).max(0.0);
            let mut time_scroll = scroll.x + scroll.y;
            if max > 0.0 && scroll.y != 0.0 && !modifiers.shift {
                self.lane_scroll -= scroll.y;
                time_scroll = scroll.x;
            }
            self.lane_scroll = self.lane_scroll.clamp(0.0, max);
            if time_scroll != 0.0 {
                let delta = -time_scroll / self.state.zoom;
                self.state.scroll = (self.state.scroll + f64::from(delta)).max(0.0);
            }
        }
    }

    /// Zooms around the pointer at timeline offset `x`. The view cannot scroll
    /// before zero, which pushes the time under the pointer away when zooming
    /// out near the start, so that time is remembered until the pointer or the
    /// view moves: zooming back in returns to it.
    fn zoom_at_pointer(&mut self, factor: f32, x: f32) {
        let view = (self.state.zoom, self.state.scroll);
        let secs = self.zoom_anchor.filter(|a| a.view == view).map_or_else(
            || f64::from(x) / f64::from(view.0) + view.1,
            |anchor| anchor.secs,
        );
        self.state.zoom_by(factor);
        self.state.scroll = (secs - f64::from(x) / f64::from(self.state.zoom)).max(0.0);
        self.zoom_anchor = Some(ZoomAnchor {
            x,
            secs,
            view: (self.state.zoom, self.state.scroll),
        });
    }

    /// Snaps a playhead position to the nearest clip edge within
    /// [`SNAP_PX`], unless playhead snapping is off or `free` (Shift held).
    fn snap_playhead(&self, t: Time, free: bool) -> Time {
        if !self.playhead_snap || free {
            return t;
        }
        let threshold = (f64::from(SNAP_PX) / f64::from(self.state.zoom)
            * Time::FLICKS_PER_SECOND as f64) as i64;
        playback::edit_points(&self.state.project)
            .into_iter()
            .map(|p| (p, (p.flicks() - t.flicks()).abs()))
            .filter(|(_, d)| *d <= threshold)
            .min_by_key(|(_, d)| *d)
            .map_or(t, |(p, _)| p)
    }

    /// Track indices in on-screen order (highest video lane first, then the
    /// audio lanes) with their row rectangles.
    fn lane_layout(&self, rect: Rect) -> Vec<(usize, Rect)> {
        let mut order = self.state.project.lanes_of(TrackKind::Video);
        order.reverse();
        order.extend(self.state.project.lanes_of(TrackKind::Audio));
        order
            .into_iter()
            .enumerate()
            .map(|(row, i)| {
                let top = rect.top() + RULER_HEIGHT + row as f32 * TRACK_HEIGHT - self.lane_scroll;
                (
                    i,
                    Rect::from_min_size(
                        Pos2::new(rect.left(), top),
                        Vec2::new(rect.width(), TRACK_HEIGHT - 2.0),
                    ),
                )
            })
            .collect()
    }

    /// Visible part of a clip in a lane, `None` when scrolled out of view
    /// (horizontally, or below a timeline too short for all lanes).
    /// Screen x of a clip's start and end, even when they are scrolled out of view.
    fn clip_span(&self, rect: Rect, clip: &framework_core::Clip) -> (f32, f32) {
        let origin = rect.left() + HEADER_WIDTH;
        (
            origin + self.state.time_to_x(clip.start),
            origin + self.state.time_to_x(clip.end()),
        )
    }

    fn clip_rect(&self, rect: Rect, lane: Rect, clip: &framework_core::Clip) -> Option<Rect> {
        let origin = rect.left() + HEADER_WIDTH;
        let (x0, x1) = self.clip_span(rect, clip);
        let (top, bottom) = (
            (lane.top() + 3.0).max(rect.top() + RULER_HEIGHT),
            (lane.top() + TRACK_HEIGHT - 5.0).min(rect.bottom()),
        );
        (x1 >= origin && x0 <= rect.right() && top < bottom).then(|| {
            Rect::from_min_max(
                Pos2::new(x0.max(origin), top),
                Pos2::new(x1.min(rect.right()), bottom),
            )
        })
    }

    /// Has the waveforms of the clips in view made.
    fn request_waveforms(&mut self, rect: Rect) {
        let project = &self.state.project;
        for &(id, lane) in &self.lane_rects {
            let clips = project.track(id).map_or(&[][..], |t| &t.clips);
            for clip in clips {
                if self.clip_rect(rect, lane, clip).is_some()
                    && let Some(asset) = project.sound_of(clip)
                {
                    self.media_previews.request_waveform(asset);
                }
            }
        }
    }

    /// Mute and solo buttons in a lane header.
    fn lane_buttons(header: Rect) -> (Rect, Rect) {
        let m = Rect::from_min_size(
            Pos2::new(header.left() + 16.0, header.center().y + 1.0),
            Vec2::new(20.0, 15.0),
        );
        (m, m.translate(Vec2::new(24.0, 0.0)))
    }

    /// Opens the effects of a video lane.
    fn lane_effects(header: Rect) -> Rect {
        let (_, solo) = Self::lane_buttons(header);
        solo.translate(Vec2::new(24.0, 0.0))
    }

    /// The volume of an audio lane, to the right of its mute and solo buttons.
    fn lane_volume(header: Rect) -> Rect {
        let (_, solo) = Self::lane_buttons(header);
        Rect::from_min_max(
            Pos2::new(solo.right() + 5.0, solo.top()),
            Pos2::new(header.right() - 20.0, solo.bottom()),
        )
    }

    /// The volume fields in the headers of the audio lanes.
    fn lane_volumes(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let visible =
            Rect::from_min_max(Pos2::new(rect.left(), rect.top() + RULER_HEIGHT), rect.max);
        let mut editing = None;
        // While a lane is dragged the headers move and show the volume as text.
        let headers = if self.lane_drag.is_none() {
            self.lane_rects.clone()
        } else {
            Vec::new()
        };
        for (id, header) in headers {
            let field = Self::lane_volume(header);
            let Some(track) = self.state.project.track(id) else {
                continue;
            };
            if track.kind != TrackKind::Audio || !visible.contains_rect(field) {
                continue;
            }
            let volume = track.gain_db;
            let mut db = volume;
            let r = ui
                .scope_builder(egui::UiBuilder::new().max_rect(field), |ui| {
                    ui.style_mut().override_font_id = Some(FontId::proportional(10.0));
                    let spacing = ui.spacing_mut();
                    spacing.interact_size = field.size();
                    spacing.button_padding = Vec2::new(2.0, 0.0);
                    ui.push_id(("lane-volume", id), |ui| {
                        ui.add_sized(
                            field.size(),
                            egui::DragValue::new(&mut db)
                                .range(MIN_GAIN_DB..=MAX_GAIN_DB)
                                .speed(0.2)
                                .fixed_decimals(1)
                                .custom_formatter(|db, _| volume_text(db))
                                .custom_parser(|text| parse_volume(text, volume))
                                .suffix(" dB"),
                        )
                    })
                    .inner
                })
                .inner
                .on_hover_text("Lane volume: drag sideways, or click to type");
            if db != volume {
                self.end_inspector_gesture();
                self.state.begin_gesture();
                self.lane_volume_edit = Some(id);
                if self.state.set_lane_volume(id, db) {
                    self.volume_changed();
                }
            }
            if r.dragged() || r.has_focus() {
                editing = Some(id);
            }
        }
        if self.lane_volume_edit.is_some() && editing != self.lane_volume_edit {
            self.lane_volume_edit = None;
            self.state.end_gesture("Changed lane volume");
        }
    }

    fn lane_name_rect(header: Rect) -> Rect {
        Rect::from_min_max(
            header.min + Vec2::new(33.0, 3.0),
            Pos2::new(header.right() - 19.0, header.top() + 22.0),
        )
    }

    /// The text field over the name of the lane that is being renamed. Enter
    /// and clicking elsewhere keep the new name, Escape the old one.
    fn lane_name_field(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let Some(mut rename) = self.lane_rename.take() else {
            return;
        };
        let header = self
            .lane_rects
            .iter()
            .find(|(t, _)| *t == rename.track)
            .map(|(_, header)| *header);
        let visible =
            Rect::from_min_max(Pos2::new(rect.left(), rect.top() + RULER_HEIGHT), rect.max);
        if rename.step == RenameStep::Reveal {
            rename.step = RenameStep::Open;
            if let Some(header) = header.filter(|h| !visible.contains_rect(*h)) {
                self.lane_scroll += if header.top() < visible.top() {
                    header.top() - visible.top()
                } else {
                    header.bottom() - visible.bottom()
                };
                self.lane_rename = Some(rename);
                ui.ctx().request_repaint();
                return;
            }
        }
        let Some(field) = header
            .map(Self::lane_name_rect)
            .filter(|r| visible.contains_rect(*r))
        else {
            // Scrolled away, or the lane is gone.
            self.state.rename_lane(rename.track, &rename.name);
            return;
        };
        let widget = egui::Id::unique(("lane-name", rename.track));
        let r = ui.put(
            field,
            egui::TextEdit::singleline(&mut rename.name)
                .id(widget)
                .margin(egui::Margin::symmetric(3, 1)),
        );
        if rename.step == RenameStep::Open {
            // Only now: a field without focus forgets its selection, and the click
            // that opened this one would take its focus away.
            r.request_focus();
            let mut state = egui::text_edit::TextEditState::default();
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(rename.name.chars().count()),
            );
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), widget);
            rename.step = RenameStep::Edit;
        } else if !r.has_focus() {
            if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.state.rename_lane(rename.track, &rename.name);
            }
            return;
        }
        self.lane_rename = Some(rename);
    }

    /// The handle at the left edge of a lane header that drags the lane.
    fn lane_grip(header: Rect) -> Rect {
        Rect::from_min_size(
            header.min + Vec2::new(3.0, 0.0),
            Vec2::new(12.0, header.height()),
        )
    }

    /// The buttons in a lane header that move the lane up and down.
    fn lane_arrows(header: Rect) -> (Rect, Rect) {
        let up = Rect::from_min_size(
            Pos2::new(header.right() - 17.0, header.center().y - 16.0),
            Vec2::new(15.0, 15.0),
        );
        (up, up.translate(Vec2::new(0.0, 17.0)))
    }

    /// Lets the lane whose handle is dragged follow the pointer and moves it
    /// when it is dropped. Escape, or dropping it outside the lanes, cancels.
    fn drag_lane(&mut self, ui: &egui::Ui, rect: Rect, lanes: &[(TrackId, Rect)]) {
        let Some(mut drag) = self.lane_drag.take() else {
            return;
        };
        let (down, press, pointer, cancel, dt) = ui.input(|i| {
            (
                i.pointer.primary_down(),
                i.pointer.press_origin(),
                i.pointer.interact_pos(),
                i.key_pressed(egui::Key::Escape),
                i.stable_dt.min(0.1),
            )
        });
        let project = &self.state.project;
        let kind = |id: TrackId| project.track(id).map(|t| t.kind);
        // Lanes only move among those of their kind.
        let rows: Vec<_> = lanes
            .iter()
            .filter(|(t, _)| kind(*t) == kind(drag.track))
            .collect();
        let Some(from) = rows.iter().position(|(t, _)| *t == drag.track) else {
            return;
        };
        if cancel {
            return;
        }
        let area = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + RULER_HEIGHT), rect.max);
        drag.from = from;
        drag.to = None;
        if let Some(pos) = pointer {
            let (first, last) = (rows[0].1, rows[rows.len() - 1].1);
            drag.moved |= press.is_some_and(|p| p.distance(pos) > LANE_DRAG_MIN);
            drag.top = (pos.y - drag.grab).clamp(first.top(), last.top());
            if area.contains(pos) {
                drag.to = Some(((drag.top - first.top()) / TRACK_HEIGHT).round() as usize);
                // Near the edges, lanes of this kind that are out of view scroll in.
                let step = LANE_SCROLL_SPEED * dt;
                let scroll = if pos.y < area.top() + LANE_SCROLL_ZONE {
                    -(area.top() - first.top()).clamp(0.0, step)
                } else if pos.y > area.bottom() - LANE_SCROLL_ZONE {
                    (last.bottom() - area.bottom()).clamp(0.0, step)
                } else {
                    0.0
                };
                if scroll != 0.0 && down && drag.moved {
                    self.lane_scroll += scroll;
                    ui.ctx().request_repaint();
                }
            }
        }
        if down {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            self.lane_drag = Some(drag);
        } else if let Some(to) = drag.to
            && to != from
        {
            self.state
                .move_lane_by(drag.track, to < from, from.abs_diff(to));
            self.touch();
        }
    }

    /// Lane headers and clip interactions: selection, drag to move, edge
    /// drags to trim, context menus.
    fn timeline_clips(&mut self, ui: &egui::Ui, rect: Rect, commands: &mut Vec<TimelineCommand>) {
        let modifiers = ui.input(|i| i.modifiers);
        let rows: Vec<_> = self
            .lane_layout(rect)
            .into_iter()
            .map(|(i, lane)| {
                let track = &self.state.project.tracks[i];
                let clips: Vec<_> = track
                    .clips
                    .iter()
                    .filter_map(|c| Some((c.id, self.clip_rect(rect, lane, c)?)))
                    .collect();
                let transitions = self.transition_rects(rect, lane, track);
                (track.id, track.kind, lane, clips, transitions)
            })
            .collect();
        self.clip_rects.clear();
        self.lane_rects.clear();
        let mut select = None;
        let mut activate = None;
        let mut start_drag = None;
        let lanes: Vec<(TrackId, Rect)> = rows.iter().map(|r| (r.0, r.2)).collect();
        let mut select_transition = None;
        for (track, kind, lane, clips, transitions) in rows {
            let header =
                Rect::from_min_size(lane.min, Vec2::new(HEADER_WIDTH - 4.0, lane.height()));
            self.lane_rects.push((track, header));
            let (mute, solo) = Self::lane_buttons(header);
            // Lanes scroll underneath the ruler: headers react where they are
            // visible, the buttons in them only as a whole.
            let visible =
                Rect::from_min_max(Pos2::new(rect.left(), rect.top() + RULER_HEIGHT), rect.max);
            let shown = header.intersect(visible);
            if shown.is_positive() {
                let mut head =
                    ui.interact(shown, ui.scope_id().with(("lane", track)), Sense::click());
                if self.lane_drag.is_none() {
                    let kind = match kind {
                        TrackKind::Video => "Video",
                        TrackKind::Audio => "Audio",
                    };
                    let name = self.state.project.track(track).map_or("", |t| &t.name);
                    head = head.on_hover_text(format!(
                        "{kind} lane “{name}”: double-click the name to rename"
                    ));
                }
                if head.clicked() {
                    activate = Some(track);
                }
                if head.double_clicked()
                    && let Some(pos) = head.interact_pointer_pos()
                    && Self::lane_name_rect(header).contains(pos)
                {
                    commands.push(TimelineCommand::RenameLane(Some(track)));
                }
                let movable = [true, false].map(|up| self.state.can_move_lane(track, up));
                head.context_menu(|ui| lane_menu(ui, track, kind, movable, commands));
                let grip = Self::lane_grip(header).intersect(visible);
                let mut grip = ui.interact(
                    grip,
                    ui.scope_id().with(("lane-grip", track)),
                    Sense::drag(),
                );
                if self.lane_drag.is_none() {
                    grip = grip
                        .on_hover_cursor(egui::CursorIcon::Grab)
                        .on_hover_text("Drag to reorder");
                }
                if grip.drag_started_by(egui::PointerButton::Primary) {
                    self.end_inspector_gesture();
                    let (press, now) = ui.input(|i| (i.pointer.press_origin(), i.time));
                    self.lane_drag = Some(LaneDrag {
                        track,
                        grab: press.map_or(0.0, |p| p.y - lane.top()),
                        top: lane.top(),
                        started: now,
                        moved: false,
                        from: 0,
                        to: None,
                    });
                }
            }
            if visible.contains_rect(mute) {
                let tip = match kind {
                    TrackKind::Video => "Mute: hide this lane",
                    TrackKind::Audio => "Mute: silence this lane",
                };
                if ui
                    .interact(mute, ui.scope_id().with(("mute", track)), Sense::click())
                    .on_hover_text(tip)
                    .clicked()
                {
                    commands.push(TimelineCommand::Mute(track));
                }
                if ui
                    .interact(solo, ui.scope_id().with(("solo", track)), Sense::click())
                    .on_hover_text("Solo: play only soloed lanes of this kind")
                    .clicked()
                {
                    commands.push(TimelineCommand::Solo(track));
                }
                let fx = Self::lane_effects(header);
                if kind == TrackKind::Video
                    && ui
                        .interact(fx, ui.scope_id().with(("fx", track)), Sense::click())
                        .on_hover_text("Effects for every clip on this lane")
                        .clicked()
                {
                    commands.push(TimelineCommand::LaneEffects(track));
                }
            }
            let (up, down) = Self::lane_arrows(header);
            for (r, upwards, tip) in [(up, true, "Move lane up"), (down, false, "Move lane down")] {
                let id = ui.scope_id().with(("move-lane", track, upwards));
                if visible.contains_rect(r)
                    && self.state.can_move_lane(track, upwards)
                    && ui
                        .interact(r, id, Sense::click())
                        .on_hover_text(tip)
                        .clicked()
                {
                    commands.push(TimelineCommand::MoveLane(track, upwards));
                }
            }
            for (id, r) in clips {
                self.clip_rects.push((id, r));
                let body =
                    ui.interact(r, ui.scope_id().with(("clip", id)), Sense::click_and_drag());
                let edge = EDGE_PX.min(r.width() / 3.0);
                let left = ui.interact(
                    Rect::from_min_max(r.min, Pos2::new(r.left() + edge, r.bottom())),
                    ui.scope_id().with(("trim-start", id)),
                    Sense::drag(),
                );
                let right = ui.interact(
                    Rect::from_min_max(Pos2::new(r.right() - edge, r.top()), r.max),
                    ui.scope_id().with(("trim-end", id)),
                    Sense::drag(),
                );
                let fade_rects = self.state.project.clip(id).map_or([None, None], |c| {
                    fade_handle_rects(r, self.clip_span(rect, c), c.fades(), self.state.zoom)
                });
                let fade_handles: Vec<(egui::Response, DragKind)> = fade_rects
                    .into_iter()
                    .zip([DragKind::FadeIn, DragKind::FadeOut])
                    .filter_map(|(h, kind)| {
                        let id = ui.scope_id().with(("fade", id, kind == DragKind::FadeIn));
                        h.map(|h| (ui.interact(h, id, Sense::drag()), kind))
                    })
                    .collect();
                let mut handles = vec![
                    (&body, DragKind::Move),
                    (&left, DragKind::TrimStart),
                    (&right, DragKind::TrimEnd),
                ];
                handles.extend(fade_handles.iter().map(|(h, kind)| (h, *kind)));
                for (response, kind) in handles {
                    // Measured from the press, not from where the drag threshold was crossed.
                    if response.drag_started()
                        && let Some(pos) = ui
                            .input(|i| i.pointer.press_origin())
                            .or(response.interact_pointer_pos())
                    {
                        start_drag = Some(ClipDrag {
                            kind,
                            clip: id,
                            origin: pos,
                            lane_scroll: self.lane_scroll,
                            origin_secs: self.x_to_secs(rect, pos.x),
                        });
                    }
                }
                let on_fade = fade_handles.iter().any(|(h, _)| h.hovered() || h.dragged());
                if on_fade || left.hovered() || right.hovered() || left.dragged() || right.dragged()
                {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                } else if body.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if body.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                if body.clicked() {
                    select = Some((id, modifiers.shift || modifiers.command));
                }
                if body.secondary_clicked() && !self.state.selected_clips.contains(&id) {
                    select = Some((id, false));
                }
                body.context_menu(|ui| clip_menu(ui, id, commands));
            }
            for (id, r, at) in transitions {
                let response = ui.interact(
                    r,
                    ui.scope_id().with(("transition", id)),
                    Sense::click_and_drag(),
                );
                if response.hovered() || response.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                if response.clicked() || response.secondary_clicked() {
                    select_transition = Some(id);
                }
                if response.drag_started()
                    && let Some(pos) = ui
                        .input(|i| i.pointer.press_origin())
                        .or(response.interact_pointer_pos())
                {
                    select_transition = Some(id);
                    self.end_inspector_gesture();
                    self.state.begin_gesture();
                    let length = self
                        .state
                        .project
                        .tracks
                        .iter()
                        .flat_map(|t| t.cuts())
                        .find(|c| c.incoming.id == id)
                        .map_or(Time::ZERO, |c| c.end - c.start);
                    self.transition_drag = Some((id, self.x_to_secs(rect, pos.x), length));
                }
                if let Some((drag_id, origin, length)) = self.transition_drag
                    && drag_id == id
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    // Dragging away from the cut lengthens it on both sides.
                    let at = at.as_seconds();
                    let side = if origin >= at { 1.0 } else { -1.0 };
                    let delta = 2.0 * side * (self.x_to_secs(rect, pos.x) - origin);
                    let duration = Time::from_seconds((length.as_seconds() + delta).max(0.0));
                    if self.state.update_transition(id, |t| t.duration = duration) {
                        self.touch();
                    }
                }
                response.context_menu(|ui| transition_menu(ui, commands));
            }
        }
        if let Some(id) = select_transition {
            self.state.selected_clips.clear();
            self.state.selected_transition = Some(id);
        }
        if let Some(payload) = egui::DragAndDrop::payload::<TransitionPayload>(ui.ctx())
            && let Some(pos) = ui.ctx().pointer_latest_pos()
            && let Some((id, x, lane)) = self.cut_near(rect, &lanes, pos)
        {
            let painter = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                ui.scope_id().with("transition-drop"),
            ));
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(x, lane.center().y),
                    Vec2::new(4.0, lane.height()),
                ),
                2.0,
                theme::ACCENT,
            );
            if ui.input(|i| i.pointer.any_released()) {
                egui::DragAndDrop::clear_payload(ui.ctx());
                if let Some(kind) = BROWSER_TRANSITIONS.get(payload.0)
                    && self.state.add_transition_at(id, *kind)
                {
                    self.state.selected_clips.clear();
                    self.touch();
                }
            }
        }
        self.generator_drop(ui, rect, &lanes);
        self.effect_drop(ui, rect, &lanes);
        self.drag_lane(ui, rect, &lanes);
        if self.transition_drag.is_some() && !ui.input(|i| i.pointer.primary_down()) {
            self.transition_drag = None;
            self.state.end_gesture("Changed transition");
        }
        if let Some(track) = activate {
            self.state.set_active_lane(track);
        }
        if let Some((id, additive)) = select {
            self.state.select_clip(id, additive);
        }
        if let Some(drag) = start_drag {
            if !self.state.selected_clips.contains(&drag.clip) {
                self.state
                    .select_clip(drag.clip, modifiers.shift || modifiers.command);
            }
            // A drag rebuilds the timeline from the gesture start, so a pending
            // inspector edit must become its own step first.
            self.end_inspector_gesture();
            self.state.begin_gesture();
            self.drag = Some(drag);
        }
        if let Some(drag) = self.drag {
            if ui.input(|i| i.pointer.primary_down()) {
                self.update_drag(ui, rect, drag);
            } else {
                let label = match drag.kind {
                    DragKind::Move => "Moved",
                    DragKind::TrimStart | DragKind::TrimEnd => "Trimmed",
                    DragKind::FadeIn | DragKind::FadeOut => "Changed fade",
                };
                self.state.end_gesture(label);
                self.drag = None;
            }
        }
    }

    /// Re-applies the ongoing drag to the project as it was when the drag started.
    /// Timeline time under screen `x`, unclamped so it stays linear.
    fn x_to_secs(&self, rect: Rect, x: f32) -> f64 {
        f64::from(x - rect.left() - HEADER_WIDTH) / f64::from(self.state.zoom) + self.state.scroll
    }

    fn update_drag(&mut self, ui: &egui::Ui, rect: Rect, drag: ClipDrag) {
        let (Some(pos), Some(before)) = (
            ui.input(|i| i.pointer.interact_pos()),
            self.state.gesture_start().cloned(),
        ) else {
            return;
        };
        let Some(clip) = before.clip(drag.clip).cloned() else {
            return;
        };
        let zoom = f64::from(self.state.zoom);
        let dx = Time::from_seconds(self.x_to_secs(rect, pos.x) - drag.origin_secs);
        let ids = if self.state.selected_clips.contains(&clip.id) {
            self.state.selected_clips.clone()
        } else {
            vec![clip.id]
        };
        let moving = match drag.kind {
            DragKind::Move => before.with_groups(&ids),
            // Fades leave every clip edge in place, so all of them still snap.
            DragKind::FadeIn | DragKind::FadeOut => vec![clip.id],
            _ => before.with_groups(&[clip.id]),
        };
        let mut points: Vec<Time> = before
            .tracks
            .iter()
            .flat_map(|t| &t.clips)
            .filter(|c| !moving.contains(&c.id))
            .flat_map(|c| [c.start, c.end()])
            .collect();
        points.extend([Time::ZERO, self.state.playhead]);
        // A fade can only snap to points its handle can reach.
        let (fade_in, fade_out) = clip.fades();
        match drag.kind {
            DragKind::FadeIn => points.retain(|p| (clip.start..=clip.end() - fade_out).contains(p)),
            DragKind::FadeOut => points.retain(|p| (clip.start + fade_in..=clip.end()).contains(p)),
            _ => {}
        }
        let threshold = Time::from_seconds(f64::from(SNAP_PX) / zoom);
        // Smallest correction that puts one of `edges` onto a snap point.
        let snap = |edges: &[Time]| -> Time {
            if !self.snapping {
                return Time::ZERO;
            }
            edges
                .iter()
                .flat_map(|e| points.iter().map(move |p| *p - *e))
                .filter(|d| d.flicks().abs() <= threshold.flicks())
                .min_by_key(|d| d.flicks().abs())
                .unwrap_or(Time::ZERO)
        };
        let min = self.state.min_clip_length();
        let mut project = before.clone();
        let result = match drag.kind {
            DragKind::Move => {
                let earliest = moving
                    .iter()
                    .filter_map(|id| before.clip(*id))
                    .map(|c| c.start)
                    .min()
                    .unwrap_or(Time::ZERO);
                let mut delta = dx + snap(&[clip.start + dx, clip.end() + dx]);
                delta = delta.max(-earliest);
                let rows = ((pos.y - drag.origin.y + self.lane_scroll - drag.lane_scroll)
                    / TRACK_HEIGHT)
                    .round() as isize;
                let video = before
                    .locate(clip.id)
                    .is_some_and(|(t, _)| before.tracks[t].kind == TrackKind::Video);
                // Video lanes are drawn top-down from the highest track index.
                let shift = if video { -rows } else { rows };
                // Dropping a clip onto a neighbour on its own lane blends the two.
                let blend = self.state.default_transition;
                project.move_clips(&ids, delta, shift).or_else(|_| {
                    project = before.clone();
                    project.move_clips_blending(&ids, delta, blend)
                })
            }
            DragKind::TrimStart => {
                let t = clip.start + dx;
                project.trim_start(clip.id, t + snap(&[t]), min).map(|_| ())
            }
            DragKind::TrimEnd => {
                let t = clip.end() + dx;
                project.trim_end(clip.id, t + snap(&[t]), min).map(|_| ())
            }
            // Every selected clip gets the fade length the dragged clip shows;
            // `set_fades` also stops each at that clip's other fade.
            DragKind::FadeIn => {
                let end = clip.start + clip.fades().0 + dx;
                let len = (end + snap(&[end]) - clip.start).min(clip.duration - clip.fades().1);
                project.set_fades(&ids, Some(len), None)
            }
            DragKind::FadeOut => {
                let start = clip.end() - clip.fades().1 + dx;
                let len = (clip.end() - start - snap(&[start])).min(clip.duration - clip.fades().0);
                project.set_fades(&ids, None, Some(len))
            }
        };
        if result.is_ok() && project != self.state.project {
            self.state.project = project;
            self.touch();
        }
    }

    /// Applies a timeline command from a shortcut, button or context menu.
    pub fn timeline_command(&mut self, command: TimelineCommand) {
        // Shortcuts and the native menu still arrive while the dialog is open.
        if self.duration_dialog.is_some() {
            return;
        }
        // A name that is being edited counts as entered, so that Undo takes it back.
        if !matches!(command, TimelineCommand::RenameLane(_))
            && let Some(rename) = self.lane_rename.take()
        {
            self.state.rename_lane(rename.track, &rename.name);
        }
        if matches!(command, TimelineCommand::Delete) && self.delete_selected_keyframe() {
            return;
        }
        self.deselect_keyframe();
        if let TimelineCommand::LaneEffects(id) = command {
            self.show_lane_effects(id);
        }
        let st = &mut self.state;
        match command {
            TimelineCommand::Split => {
                st.split_at_playhead();
            }
            TimelineCommand::TrimStart => {
                st.trim_to_playhead(true);
            }
            TimelineCommand::TrimEnd => {
                st.trim_to_playhead(false);
            }
            TimelineCommand::Delete | TimelineCommand::RippleDelete
                if st.selected_transition.is_some() =>
            {
                st.remove_transitions();
            }
            TimelineCommand::Delete => {
                st.delete_selection(false);
            }
            TimelineCommand::RippleDelete => {
                st.delete_selection(true);
            }
            TimelineCommand::Group => {
                st.group_selection();
            }
            TimelineCommand::DeleteOnly => {
                st.delete_selected_only();
            }
            TimelineCommand::Copy => {
                st.copy_selection();
            }
            TimelineCommand::Cut => {
                st.cut_selection();
            }
            TimelineCommand::Paste => {
                st.paste();
            }
            TimelineCommand::Duplicate => {
                st.duplicate_selection();
            }
            TimelineCommand::RemoveFromGroup => {
                st.remove_selection_from_group();
            }
            TimelineCommand::Ungroup => {
                st.ungroup_selection();
            }
            TimelineCommand::SelectAll => st.select_all(),
            TimelineCommand::SelectGroups => st.select_groups(),
            TimelineCommand::Undo => {
                st.undo();
            }
            TimelineCommand::Redo => {
                st.redo();
            }
            TimelineCommand::AddLane(kind) => {
                st.add_lane(kind);
            }
            TimelineCommand::RemoveLane(id) => {
                st.remove_lane(id);
            }
            TimelineCommand::MoveLane(id, up) => {
                st.move_lane(id, up);
            }
            TimelineCommand::RenameLane(id) => {
                let lane = id.or(st.last_active_lane());
                match lane.and_then(|id| st.project.track(id)) {
                    Some(t) if self.lane_rename.as_ref().is_none_or(|r| r.track != t.id) => {
                        self.lane_rename = Some(LaneRename {
                            track: t.id,
                            name: t.name.clone(),
                            step: RenameStep::Reveal,
                        });
                    }
                    Some(_) => {}
                    None => st.status = "Click a lane to rename it".into(),
                }
            }
            TimelineCommand::SetDuration(id) => {
                let rate = st.project.settings.frame_rate;
                let ids = st.selected_clips.clone();
                match id
                    .or(ids.first().copied())
                    .and_then(|id| st.project.clip(id))
                {
                    Some(clip) if !ids.is_empty() => {
                        self.duration_dialog = Some(DurationDialog::new(ids, clip.duration, rate));
                    }
                    _ => st.status = "Select a clip to set its duration".into(),
                }
            }
            TimelineCommand::RemoveKeyframes => st.remove_all_keyframes(false),
            TimelineCommand::RemoveKeyframesEverywhere => st.remove_all_keyframes(true),
            TimelineCommand::Mute(id) => st.toggle_mute(id),
            TimelineCommand::Solo(id) => st.toggle_solo(id),
            TimelineCommand::LaneEffects(_) => {}
            TimelineCommand::FadeIn => {
                st.fade_to_playhead(true);
            }
            TimelineCommand::FadeOut => {
                st.fade_to_playhead(false);
            }
            TimelineCommand::RemoveFades => {
                st.remove_fades();
            }
            TimelineCommand::AddTransition(i) => {
                if let Some(kind) = BROWSER_TRANSITIONS.get(i) {
                    st.add_transition(*kind);
                }
            }
            TimelineCommand::AddDefaultTransition => {
                st.add_default_transition();
            }
            TimelineCommand::AddGenerator(i) => {
                if let Some(kind) = GeneratorType::ALL.get(i) {
                    st.add_generator(kind.default_generator());
                }
            }
            TimelineCommand::RemoveTransitions => {
                st.remove_transitions();
            }
        }
        self.touch();
    }

    /// One lane at `lane`: its header, clips and transitions. `linked` are the
    /// selected clips with those grouped with them.
    fn paint_lane(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        lane: Rect,
        track: &framework_core::Track,
        (linked, group_colors): (
            &[ClipId],
            &std::collections::HashMap<framework_core::GroupId, Color32>,
        ),
    ) {
        let project = &self.state.project;
        let font = FontId::proportional(11.0);
        let active = project.lane_active(track);
        let is_target = self.state.active_lanes.lane(track.kind) == Some(track.id);
        painter.rect_filled(
            lane,
            4.0,
            if is_target {
                theme::ACTIVE_LANE
            } else {
                theme::LANE
            },
        );
        if is_target {
            // A bar down the left edge marks where a paste will land.
            painter.rect_filled(
                Rect::from_min_size(lane.min, Vec2::new(3.0, lane.height())),
                2.0,
                theme::ACCENT,
            );
        }
        let icon = Rect::from_min_size(
            Pos2::new(rect.left() + 17.0, lane.top() + 7.0),
            Vec2::new(15.0, 12.0),
        );
        paint_lane_icon(painter, icon, track.kind, active);
        let header = Rect::from_min_size(lane.min, Vec2::new(HEADER_WIDTH - 4.0, lane.height()));
        paint_grip(painter, Self::lane_grip(header).center());
        let color = if active {
            Color32::WHITE
        } else {
            theme::TEXT_DIM
        };
        let mut name = egui::text::LayoutJob::simple_singleline(
            track.name.clone(),
            FontId::proportional(13.0),
            color,
        );
        let at = Pos2::new(rect.left() + 36.0, lane.top() + 5.0);
        name.wrap = egui::text::TextWrapping::truncate_at_width(
            Self::lane_name_rect(header).right() - at.x,
        );
        painter.galley(at, painter.layout_job(name), color);
        let (mute, solo) = Self::lane_buttons(header);
        for (r, label, on, color) in [
            (mute, "M", track.muted, MUTE_COLOR),
            (solo, "S", track.solo, SOLO_COLOR),
        ] {
            painter.rect_filled(r, 3.0, if on { color } else { theme::PANEL });
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(10.0),
                if on { Color32::BLACK } else { theme::TEXT_DIM },
            );
        }
        if track.kind == TrackKind::Video {
            let on = !track.effects.is_empty();
            let r = Self::lane_effects(header);
            let fill = if on { theme::ACCENT } else { theme::PANEL };
            painter.rect_filled(r, 3.0, fill);
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                "fx",
                FontId::proportional(10.0),
                if on { Color32::WHITE } else { theme::TEXT_DIM },
            );
        }
        if track.kind == TrackKind::Audio && self.lane_drag.is_some() {
            painter.text(
                Self::lane_volume(header).center(),
                Align2::CENTER_CENTER,
                format!("{} dB", volume_text(track.gain_db)),
                FontId::proportional(10.0),
                theme::TEXT_DIM,
            );
        }
        let (up, down) = Self::lane_arrows(header);
        for (r, upwards) in [(up, true), (down, false)] {
            let color = if self.state.can_move_lane(track.id, upwards) {
                theme::TEXT_DIM
            } else {
                theme::TEXT_DIM.gamma_multiply(0.3)
            };
            let dy = if upwards { -2.5 } else { 2.5 };
            let c = r.center();
            painter.line(
                vec![
                    c + Vec2::new(-4.0, -dy),
                    c + Vec2::new(0.0, dy),
                    c + Vec2::new(4.0, -dy),
                ],
                Stroke::new(1.5, color),
            );
        }
        for clip in &track.clips {
            let asset = clip.media.and_then(|id| project.media(id));
            let Some(r) = self.clip_rect(rect, lane, clip) else {
                continue;
            };
            let (name, mut fill) = match (asset, &clip.generator) {
                (Some(asset), _) => (
                    asset.display_name(),
                    match asset.kind() {
                        _ if track.kind == TrackKind::Audio => theme::AUDIO_CLIP,
                        MediaKind::Video => theme::VIDEO_CLIP,
                        MediaKind::Image => theme::IMAGE_CLIP,
                        MediaKind::Audio => theme::AUDIO_CLIP,
                    },
                ),
                (None, Some(generator)) => (generator.label().to_owned(), theme::GENERATOR_CLIP),
                (None, None) => continue,
            };
            if !active {
                fill = fill.gamma_multiply(0.4);
            }
            painter.rect_filled(r, 4.0, fill);
            // A dark edge keeps touching clips of one colour apart.
            painter.rect_stroke(
                r,
                4.0,
                Stroke::new(CLIP_EDGE_PX, theme::BG),
                StrokeKind::Inside,
            );
            if let Some(generator) = &clip.generator_at(clip.start) {
                generators::paint_clip_band(painter, r, generator, active);
            }
            if let Some(asset) = project.sound_of(clip)
                && let Some(peaks) = self.media_previews.waveform(asset.id)
            {
                let secs = asset.info.duration.unwrap_or(Time::ZERO).as_seconds();
                let lane_volume = gain_factor(track.gain_db);
                let start = self.clip_span(rect, clip).0;
                let color = Color32::from_black_alpha(if active { 130 } else { 60 });
                paint_waveform(painter, r, start, color, |from, to| {
                    let at = |x: f32| f64::from(x / self.state.zoom);
                    let source = clip.source_in.as_seconds();
                    let peak = peak_between(peaks, secs, source + at(from), source + at(to));
                    let middle = clip.start + Time::from_seconds(at((from + to) / 2.0));
                    let volume = lane_volume * gain_factor(clip.gain_db_at(middle));
                    (f64::from(peak) * volume * clip.fade_gain(middle)) as f32
                });
            }
            if !clip.effects.is_empty() {
                effects::paint_clip_badge(painter, r);
            }
            if !clip.keyframes.is_empty() {
                keyframes::paint_clip_marker(painter, r);
            }
            let selected = self.state.selected_clips.contains(&clip.id);
            let span = self.clip_span(rect, clip);
            paint_fades(painter, r, span, clip, self.state.zoom, selected);
            if selected || linked.contains(&clip.id) {
                let width = if selected { 2.0 } else { 1.0 };
                painter.rect_stroke(
                    r,
                    4.0,
                    Stroke::new(width, Color32::WHITE),
                    StrokeKind::Inside,
                );
            }
            if selected && r.width() > 3.0 * EDGE_PX {
                // Trim handles.
                for x in [r.left() + 2.0, r.right() - 5.0] {
                    painter.rect_filled(
                        Rect::from_min_size(Pos2::new(x, r.center().y - 8.0), Vec2::new(3.0, 16.0)),
                        1.5,
                        Color32::WHITE,
                    );
                }
            }
            let clipped = painter.with_clip_rect(r.shrink(2.0));
            let mut text_x = 8.0;
            if let Some(color) = clip.group.and_then(|g| group_colors.get(&g)) {
                // Band along the top in the group's colour.
                painter.rect_filled(
                    Rect::from_min_max(r.min, Pos2::new(r.right(), r.top() + 4.0)),
                    egui::CornerRadius {
                        nw: 4,
                        ne: 4,
                        sw: 0,
                        se: 0,
                    },
                    *color,
                );
                paint_link(&clipped, r.left_center() + Vec2::new(8.0, 0.0), *color);
                text_x = 24.0;
            }
            clipped.text(
                r.left_center() + Vec2::new(text_x, 0.0),
                Align2::LEFT_CENTER,
                name,
                font.clone(),
                Color32::WHITE,
            );
        }
        for (id, r, at) in self.transition_rects(rect, lane, track) {
            let selected = self.state.selected_transition == Some(id);
            painter.rect_filled(r, 3.0, Color32::from_black_alpha(150));
            let stroke = if selected {
                Stroke::new(2.0, Color32::WHITE)
            } else {
                Stroke::new(1.0, theme::ACCENT)
            };
            painter.rect_stroke(r, 3.0, stroke, StrokeKind::Inside);
            // Two ramps crossing at the cut.
            let inner = painter.with_clip_rect(r.shrink(2.0));
            let ramp = Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.8));
            inner.line_segment([r.left_bottom(), r.right_top()], ramp);
            inner.line_segment([r.left_top(), r.right_bottom()], ramp);
            let cut_x = rect.left() + HEADER_WIDTH + self.state.time_to_x(at);
            let label = project
                .clip(id)
                .and_then(|c| c.transition_in)
                .map_or("", |t| t.kind.label());
            if r.width() > 70.0 {
                inner.text(
                    Pos2::new(cut_x, r.center().y),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(9.0),
                    Color32::WHITE,
                );
            }
        }
    }

    fn paint_timeline(&self, ui: &egui::Ui, rect: Rect) {
        let painter = ui.painter_at(rect);
        let origin = rect.left() + HEADER_WIDTH;
        let font = FontId::proportional(11.0);

        // Ruler.
        let step = self.state.ruler_step(80.0);
        let first = (self.state.scroll / step).floor() as i64;
        let mut i = first;
        loop {
            let t = Time::from_seconds(i as f64 * step);
            let x = origin + self.state.time_to_x(t);
            if x > rect.right() {
                break;
            }
            if x >= origin {
                painter.line_segment(
                    [
                        Pos2::new(x, rect.top()),
                        Pos2::new(x, rect.top() + RULER_HEIGHT),
                    ],
                    Stroke::new(1.0, theme::TEXT_DIM),
                );
                painter.text(
                    Pos2::new(x + 3.0, rect.top() + 2.0),
                    Align2::LEFT_TOP,
                    crate::state::ruler_label(t, step),
                    font.clone(),
                    theme::TEXT_DIM,
                );
            }
            i += 1;
        }

        // Lanes scroll underneath the ruler.
        let painter = painter.with_clip_rect(Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + RULER_HEIGHT),
            rect.max,
        ));
        let project = &self.state.project;
        let linked = project.with_groups(&self.state.selected_clips);
        let group_colors = group_colors(project);
        let paint = |painter: &egui::Painter, index: usize, lane: Rect| {
            let lane_groups = (&linked[..], &group_colors);
            self.paint_lane(painter, rect, lane, &project.tracks[index], lane_groups);
        };
        let mut dragged = None;
        let kind_of_dragged = self
            .lane_drag
            .and_then(|d| project.track(d.track))
            .map(|t| t.kind);
        let mut row = 0;
        for (index, lane) in self.lane_layout(rect) {
            let track = &project.tracks[index];
            let Some(drag) = self
                .lane_drag
                .filter(|_| Some(track.kind) == kind_of_dragged)
            else {
                paint(&painter, index, lane);
                continue;
            };
            if track.id == drag.track {
                dragged = Some((index, lane, drag));
            } else {
                let shift = ui.ctx().animate_value_with_time(
                    egui::Id::unique(("lane-shift", track.id, drag.started.to_bits())),
                    drag.shift(row) * TRACK_HEIGHT,
                    LANE_SHIFT_SECS,
                );
                paint(&painter, index, lane.translate(Vec2::new(0.0, shift)));
            }
            row += 1;
        }
        if let Some((index, lane, drag)) = dragged {
            let slot = drag.to.map(|to| {
                let rows = to as f32 - drag.from as f32;
                (to, lane.translate(Vec2::new(0.0, rows * TRACK_HEIGHT)))
            });
            if let Some((_, slot)) = slot {
                painter.rect_filled(slot, 4.0, theme::ACCENT.gamma_multiply(0.12));
            }
            let lane = Rect::from_min_size(Pos2::new(lane.left(), drag.top), lane.size());
            painter.add(
                egui::Shadow {
                    offset: [0, 4],
                    blur: 12,
                    spread: 0,
                    color: Color32::from_black_alpha(160),
                }
                .as_shape(lane, 4.0),
            );
            let mut ghost = painter.clone();
            ghost.set_opacity(LANE_GHOST_OPACITY);
            paint(&ghost, index, lane);
            ghost.rect_stroke(
                lane,
                4.0,
                Stroke::new(1.0, Color32::WHITE),
                StrokeKind::Inside,
            );
            // On top, so the lane that is being dragged does not hide it.
            if let Some((to, slot)) = slot {
                let y = if to > drag.from {
                    slot.bottom()
                } else {
                    slot.top()
                };
                painter.hline(slot.x_range(), y, Stroke::new(3.0, theme::ACCENT));
            }
        }

        if let Some(m) = &self.marquee {
            let area = Rect::from_two_pos(m.origin, m.current);
            painter.rect_filled(area, 2.0, theme::ACCENT.gamma_multiply(0.15));
            painter.rect_stroke(
                area,
                2.0,
                Stroke::new(1.0, theme::ACCENT),
                StrokeKind::Inside,
            );
        }

        // Playhead, across ruler and lanes.
        let painter = ui.painter_at(rect);
        let x = origin + self.state.time_to_x(self.state.playhead);
        if x >= origin && x <= rect.right() {
            painter.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                Stroke::new(2.0, theme::PLAYHEAD),
            );
        }
    }

    fn duration_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.duration_dialog.take() else {
            return;
        };
        dialog
            .clips
            .retain(|id| self.state.project.clip(*id).is_some());
        if dialog.clips.is_empty() {
            return;
        }
        let rate = self.state.project.settings.frame_rate;
        let (mut set, mut cancel) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("clip-duration")).show(ctx, |ui| {
            ui.set_width(260.0);
            ui.heading("Set clip duration");
            ui.add_space(6.0);
            egui::Grid::new("clip-duration-fields")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Timecode");
                    let field = egui::TextEdit::singleline(&mut dialog.timecode)
                        .desired_width(120.0)
                        .show(ui);
                    if dialog.opening {
                        dialog.opening = false;
                        field.response.request_focus();
                        let mut state = field.state;
                        let all = egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(dialog.timecode.chars().count()),
                        );
                        state.cursor.set_char_range(Some(all));
                        state.store(ui.ctx(), field.response.id);
                    }
                    if field.response.changed() {
                        dialog.timecode_typed(rate);
                    }
                    ui.end_row();
                    ui.label("Seconds");
                    let seconds = egui::TextEdit::singleline(&mut dialog.seconds);
                    if ui.add(seconds.desired_width(120.0)).changed() {
                        dialog.seconds_typed(rate);
                    }
                    ui.end_row();
                });
            ui.label(
                egui::RichText::new("Hours : minutes : seconds : frames")
                    .small()
                    .color(theme::TEXT_DIM),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let button = egui::Button::new("Set").fill(theme::ACCENT);
                set = ui.add_enabled(dialog.duration.is_some(), button).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if cancel || modal.should_close() {
            return;
        }
        set |= ctx.input(|i| i.key_pressed(egui::Key::Enter));
        match dialog.duration {
            Some(duration) if set => {
                if self.state.set_clip_durations(&dialog.clips, duration) {
                    self.touch();
                }
            }
            _ => {
                // Enter took the focus from the field.
                dialog.opening |= set;
                self.duration_dialog = Some(dialog);
            }
        }
    }

    fn unsaved_dialog(&mut self, ctx: &egui::Context) {
        if self.pending.is_none() {
            return;
        }
        egui::Window::new("Unsaved changes")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("The project has unsaved changes.");
                ui.horizontal(|ui| {
                    for (label, action) in [
                        ("Save", UiAction::SaveAndContinue),
                        ("Discard", UiAction::DiscardChanges),
                        ("Cancel", UiAction::CancelPending),
                    ] {
                        if ui.button(label).clicked() {
                            self.actions.push(action);
                        }
                    }
                });
            });
    }

    /// Restores the user's export presets and default transition saved by
    /// [`eframe::App::save`].
    pub fn load_settings(&mut self, storage: &dyn eframe::Storage) {
        if let Some(presets) = eframe::get_value(storage, PRESETS_KEY) {
            self.state.set_user_presets(presets);
        }
        if let Some(transition) = eframe::get_value(storage, DEFAULT_TRANSITION_KEY) {
            self.state.set_default_transition(transition);
        }
    }

    /// A choice in the browser of the Export window.
    pub fn preset_action(&mut self, action: BrowserAction) {
        self.browser_action(action, false);
    }

    /// A choice in a preset browser: `format` for the one of the Project settings.
    fn browser_action(&mut self, action: BrowserAction, format: bool) {
        match action {
            BrowserAction::Apply(i) => self.state.choose_profile(i),
            BrowserAction::Save(name) => {
                let selected = self.state.save_preset(&name);
                let browser = if format {
                    &mut self.format_browser
                } else {
                    &mut self.preset_browser
                };
                browser.selected = selected;
            }
            BrowserAction::Delete(i) => {
                if self.state.delete_preset(i) {
                    self.preset_browser.deleted(i);
                    self.format_browser.deleted(i);
                }
            }
        }
    }

    /// The project's picture format and preview: the target resolution and
    /// frame rate that the preview and the export both follow, and how the
    /// preview is rendered from them.
    fn project_settings_dialog(&mut self, ctx: &egui::Context) {
        if !self.project_settings_window {
            return;
        }
        let mut open = true;
        let original = self.state.project.settings.clone();
        let mut settings = original.clone();
        self.settings_controls.clear();
        self.settings_entries.clear();
        let (controls, entries) = (&mut self.settings_controls, &mut self.settings_entries);
        let (browser, buttons) = (&mut self.format_browser, &mut self.settings_buttons);
        let selected = self.state.export_profile;
        let (profiles, builtin) = (&self.state.profiles, self.state.builtin_presets());
        let mut browsed = Vec::new();
        let window = browser.window("Project settings");
        let shown = window
            .open(&mut open)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                let collapsed = !browser.open;
                browser.hold_size(ui);
                ui.label(egui::RichText::new("Target").strong());
                ui.horizontal(|ui| {
                    picture_frame(ui, &settings);
                    ui.vertical(|ui| {
                        ui.label(format!(
                            "{} × {} px · {}",
                            settings.width,
                            settings.height,
                            settings.aspect_label()
                        ));
                        buttons[0] = Some(browser.toggle(ui, selected));
                    });
                });
                ui.add_space(4.0);
                egui::Grid::new("project-target")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Aspect ratio");
                        let current = settings.aspect_label();
                        let known = ASPECT_RATIOS.iter().any(|(label, ..)| *label == current);
                        let text = if known {
                            current.clone()
                        } else {
                            format!("Custom ({current})")
                        };
                        let combo = egui::ComboBox::from_id_salt("settings-aspect")
                            .selected_text(text)
                            .show_ui(ui, |ui| {
                                for (label, w, h) in ASPECT_RATIOS {
                                    let r = ui.selectable_label(current == label, label);
                                    entries.push(r.rect);
                                    if r.clicked() {
                                        settings.set_aspect(w, h);
                                    }
                                }
                            });
                        controls.push(combo.response.rect);
                        ui.end_row();
                        ui.label("Resolution");
                        ui.horizontal(|ui| {
                            let short = settings.width.min(settings.height);
                            let named = SHORT_SIDES.iter().find(|(_, s)| *s == short);
                            let combo = egui::ComboBox::from_id_salt("settings-resolution")
                                .selected_text(named.map_or("Custom", |(label, _)| *label))
                                .show_ui(ui, |ui| {
                                    for (label, side) in SHORT_SIDES {
                                        let r = ui.selectable_label(short == side, label);
                                        entries.push(r.rect);
                                        if r.clicked() {
                                            settings.set_short_side(side);
                                        }
                                    }
                                });
                            controls.push(combo.response.rect);
                            let width = ui.add(
                                egui::DragValue::new(&mut settings.width)
                                    .range(MIN_DIMENSION..=MAX_DIMENSION)
                                    .speed(2.0)
                                    .suffix(" px"),
                            );
                            controls.push(width.rect);
                            width.on_hover_text("width");
                            let swap = ui
                                .button("Swap")
                                .on_hover_text("Swap width and height: landscape becomes portrait");
                            buttons[1] = Some(swap.rect);
                            if swap.clicked() {
                                settings.swap_orientation();
                            }
                            let height = ui.add(
                                egui::DragValue::new(&mut settings.height)
                                    .range(MIN_DIMENSION..=MAX_DIMENSION)
                                    .speed(2.0)
                                    .suffix(" px"),
                            );
                            controls.push(height.rect);
                            height.on_hover_text("height");
                        });
                        ui.end_row();
                        ui.label("Frame rate");
                        frame_rate_editor(ui, &mut settings.frame_rate);
                        ui.end_row();
                    });
                ui.add_space(8.0);
                ui.label(egui::RichText::new("Preview").strong());
                egui::Grid::new("project-preview")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Resolution");
                        let shown = settings.clone();
                        let size_of = |scale: PreviewScale| {
                            let mut t = shown.clone();
                            t.preview.scale = scale;
                            let (w, h) = t.preview_size();
                            format!("{} ({w} × {h} px)", scale.label())
                        };
                        let text = size_of(settings.preview.scale);
                        let combo = egui::ComboBox::from_id_salt("settings-preview-scale")
                            .selected_text(text)
                            .show_ui(ui, |ui| {
                                for scale in PreviewScale::ALL {
                                    let label = size_of(scale);
                                    let r = ui.selectable_label(
                                        settings.preview.scale == scale,
                                        label,
                                    );
                                    entries.push(r.rect);
                                    if r.clicked() {
                                        settings.preview.scale = scale;
                                    }
                                }
                            });
                        controls.push(combo.response.rect);
                        ui.end_row();
                        ui.label("Frame rate");
                        let combo = egui::ComboBox::from_id_salt("settings-preview-fps")
                            .selected_text(PreviewSettings::fps_label(settings.preview.max_fps))
                            .show_ui(ui, |ui| {
                                for fps in PreviewSettings::FPS_LIMITS {
                                    let r = ui.selectable_label(
                                        settings.preview.max_fps == fps,
                                        PreviewSettings::fps_label(fps),
                                    );
                                    entries.push(r.rect);
                                    if r.clicked() {
                                        settings.preview.max_fps = fps;
                                    }
                                }
                            });
                        controls.push(combo.response.rect);
                        ui.end_row();
                    });
                ui.label(
                    egui::RichText::new(
                        "The preview has the aspect ratio of the target and is saved with the project.",
                    )
                    .small()
                    .color(theme::TEXT_DIM),
                );
                if collapsed {
                    browser.remember_size(ui);
                }
                    });
                    if browser.open {
                        ui.separator();
                        browsed = browser.panel(ui, profiles, builtin);
                    }
                });
            });
        self.format_browser
            .remember_window(shown.map(|r| r.response.rect));
        let applied = browsed.iter().any(|a| matches!(a, BrowserAction::Apply(_)));
        for action in browsed {
            self.browser_action(action, true);
        }
        // What the controls changed this frame; a preset that was applied
        // meanwhile must not be overwritten by the settings they started from.
        if settings != original && !applied {
            self.state.change_settings(|s| *s = settings);
        }
        if applied {
            self.format_browser.close();
        }
        self.project_settings_window = open;
    }

    fn export_dialog(&mut self, ctx: &egui::Context) {
        let mut open = self.export_window;
        let mut browsed = Vec::new();
        let window = self.preset_browser.window("Export");
        let shown = window.open(&mut open).collapsible(false).show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    let collapsed = !self.preset_browser.open;
                    self.preset_browser.hold_size(ui);
                    ui.horizontal(|ui| {
                        ui.label("Preset");
                        ui.label(egui::RichText::new(&self.state.selected_profile().name).strong());
                        self.export_buttons[0] =
                            Some(self.preset_browser.toggle(ui, self.state.export_profile));
                    });
                    let (clicked, button) = export_settings_editor(
                        ui,
                        &mut self.state.export_settings.video,
                        &self.state.project.settings,
                    );
                    self.export_picture_button = Some(button);
                    if clicked {
                        self.project_settings_window = true;
                    }
                    self.state.sync_custom_profile();
                    ui.label(egui::RichText::new("H.264 / AAC · MP4").color(theme::TEXT_DIM));
                    ui.horizontal(|ui| {
                        ui.text_edit_singleline(&mut self.state.export_path);
                        if ui.button("Browse…").clicked() {
                            self.actions.push(UiAction::ChooseExportPath);
                        }
                    });
                    match self.export_job.as_ref().map(ExportJob::state) {
                        Some(ExportState::Running(p)) => {
                            ui.add(egui::ProgressBar::new(p.fraction()).show_percentage());
                            if ui.button("Cancel").clicked() {
                                self.actions.push(UiAction::CancelExport);
                            }
                        }
                        other => {
                            match other {
                                Some(ExportState::Done(path)) => {
                                    ui.label(format!("Exported {}", path.display()));
                                }
                                Some(ExportState::Failed(e)) => {
                                    ui.colored_label(theme::PLAYHEAD, e);
                                }
                                _ => {}
                            }
                            if ui
                                .add(egui::Button::new("Export").fill(theme::ACCENT))
                                .clicked()
                            {
                                self.actions.push(UiAction::StartExport);
                            }
                        }
                    }
                    if collapsed {
                        self.preset_browser.remember_size(ui);
                    }
                });
                if self.preset_browser.open {
                    ui.separator();
                    let builtin = self.state.builtin_presets();
                    browsed = self.preset_browser.panel(ui, &self.state.profiles, builtin);
                }
            });
        });
        self.preset_browser
            .remember_window(shown.map(|r| r.response.rect));
        if browsed.iter().any(|a| matches!(a, BrowserAction::Apply(_))) {
            self.preset_browser.close();
        }
        for action in browsed {
            self.browser_action(action, false);
        }
        self.export_window = open;
    }
}

/// Storage key of the user's export presets (a stable string, unlike egui's
/// persisted memory, which is keyed by type and lost after upgrades).
const PRESETS_KEY: &str = "export_presets";
const DEFAULT_TRANSITION_KEY: &str = "default_transition";

/// Picture format (read-only: it is the project's) and bitrate of the export dialog.
fn export_settings_editor(
    ui: &mut egui::Ui,
    video: &mut framework_core::VideoSettings,
    settings: &framework_core::ProjectSettings,
) -> (bool, Rect) {
    let mut button = (false, Rect::NOTHING);
    egui::Grid::new("export-settings")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Picture");
            ui.horizontal(|ui| {
                let encoded = encodable_size(settings);
                ui.label(format!(
                    "{} × {} px ({}) · {} fps",
                    encoded.0,
                    encoded.1,
                    settings.aspect_label(),
                    settings.frame_rate
                ));
                let r = ui.button("Project settings…").on_hover_text(
                    "The picture format is a setting of the project, so the preview shows what is exported",
                );
                button = (r.clicked(), r.rect);
            });
            ui.end_row();
            ui.label("Video bitrate");
            ui.add(
                egui::DragValue::new(&mut video.bitrate_kbps)
                    .range(100..=500_000)
                    .speed(50.0)
                    .suffix(" kbit/s"),
            );
            ui.end_row();
        });
    button
}

/// The picture format drawn to scale, so its shape is visible at a glance.
fn picture_frame(ui: &mut egui::Ui, settings: &framework_core::ProjectSettings) {
    let area = vec2(72.0, 56.0);
    let (rect, _) = ui.allocate_exact_size(area, Sense::hover());
    let ratio = settings.width.max(1) as f32 / settings.height.max(1) as f32;
    let size = if ratio > area.x / area.y {
        vec2(area.x, area.x / ratio)
    } else {
        vec2(area.y * ratio, area.y)
    };
    let frame = Rect::from_center_size(rect.center(), size);
    ui.painter().rect_filled(frame, 3.0, theme::BG);
    ui.painter().rect_stroke(
        frame,
        3.0,
        Stroke::new(1.0, theme::TEXT_DIM),
        StrokeKind::Inside,
    );
}

/// The size that is exported: even dimensions, as H.264 with 4:2:0 chroma requires.
fn encodable_size(settings: &framework_core::ProjectSettings) -> (u32, u32) {
    ((settings.width & !1).max(2), (settings.height & !1).max(2))
}

/// Drag value and common presets for a frame rate.
fn frame_rate_editor(ui: &mut egui::Ui, rate: &mut framework_core::Rational) {
    let mut fps = rate.as_f64();
    ui.horizontal(|ui| {
        ui.add(
            egui::DragValue::new(&mut fps)
                .range(1.0..=240.0)
                .max_decimals(3)
                .suffix(" fps"),
        );
        egui::ComboBox::from_id_salt("fps-presets")
            .selected_text("Presets")
            .show_ui(ui, |ui| {
                for preset in [23.976, 24.0, 25.0, 29.97, 30.0, 50.0, 59.94, 60.0] {
                    if ui.selectable_label(false, format!("{preset}")).clicked() {
                        fps = preset;
                    }
                }
            });
    });
    if (fps - rate.as_f64()).abs() > 1e-6 {
        *rate = rate_from_fps(fps);
    }
}

/// The profile with even dimensions, as H.264 with 4:2:0 chroma requires.
/// Applied at export time so typing a width digit by digit is not disturbed.
pub fn encodable(profile: &framework_core::ExportProfile) -> framework_core::ExportProfile {
    let mut p = profile.clone();
    p.video.width = (p.video.width & !1).max(2);
    p.video.height = (p.video.height & !1).max(2);
    p
}

/// Exact rational for a frame rate, recognising NTSC rates such as 29.97 (30000/1001).
pub fn rate_from_fps(fps: f64) -> framework_core::Rational {
    let ntsc = (fps * 1.001).round();
    if fps.fract() == 0.0 {
        framework_core::Rational::new(fps.max(1.0) as u32, 1)
    } else if (ntsc * 1000.0 / 1001.0 - fps).abs() < 0.005 {
        framework_core::Rational::new(ntsc as u32 * 1000, 1001)
    } else {
        framework_core::Rational::new((fps * 1000.0).round().max(1.0) as u32, 1000)
    }
}

fn planned_list(ui: &mut egui::Ui, items: &[(&str, &str)]) {
    for (name, when) in items {
        ui.add_enabled_ui(false, |ui| {
            ui.horizontal(|ui| {
                ui.label(*name);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(*when).small().color(theme::TEXT_DIM));
                });
            });
        });
    }
    ui.add_space(8.0);
    ui.label(
        egui::RichText::new("Coming in later phases – see the roadmap.")
            .small()
            .color(theme::TEXT_DIM),
    );
}

/// Largest size with `content`'s aspect ratio that fits into `avail`.
pub fn fit_aspect(avail: Vec2, content: Vec2) -> Vec2 {
    if content.x <= 0.0 || content.y <= 0.0 || avail.x <= 0.0 || avail.y <= 0.0 {
        return Vec2::ZERO;
    }
    let scale = (avail.x / content.x).min(avail.y / content.y);
    content * scale
}

/// Appends `.fwk` unless the path already ends in it.
pub fn with_project_extension(path: &std::path::Path) -> PathBuf {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(PROJECT_EXTENSION))
    {
        path.to_owned()
    } else {
        let mut p = path.as_os_str().to_owned();
        p.push(format!(".{PROJECT_EXTENSION}"));
        PathBuf::from(p)
    }
}

/// Path a project chosen in a save dialog is written to. The dialog only
/// confirmed replacing `chosen`, so an existing file that appending `.fwk`
/// would silently replace is refused.
pub fn project_save_target(chosen: &std::path::Path) -> Result<PathBuf, String> {
    let path = with_project_extension(chosen);
    if path != chosen && path.exists() {
        Err(format!(
            "{} already exists; select it in the dialog to replace it",
            path.display()
        ))
    } else {
        Ok(path)
    }
}

impl eframe::App for FrameworkApp {
    // `logic` also runs while the window is minimised, unlike `ui`.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        for action in self
            .native_menu
            .as_ref()
            .map(|m| m.poll())
            .unwrap_or_default()
        {
            self.native_menu_action(ctx, action);
        }
        self.handle_close_request(ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, PRESETS_KEY, &self.state.user_presets());
        eframe::set_value(
            storage,
            DEFAULT_TRANSITION_KEY,
            &self.state.default_transition,
        );
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        FrameworkApp::ui(self, ui);
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::Title(self.state.title()));
    }
}

/// Width of the grab zone at each clip edge for trimming.
const EDGE_PX: f32 = 6.0;
const FADE_HANDLE_PX: f32 = 10.0;
/// Distance within which dragged clips snap to edges and the playhead.
const SNAP_PX: f32 = 8.0;
/// Size of the previews in the media pool.
const MEDIA_THUMB: Vec2 = Vec2::new(80.0, 45.0);

/// One item of the media pool: its preview, name and technical details.
fn paint_media_row(
    ui: &egui::Ui,
    rect: Rect,
    asset: &framework_core::MediaAsset,
    preview: &MediaPreview,
    selected: bool,
    hovered: bool,
) {
    let painter = ui.painter_at(rect);
    let (text, dim) = if selected {
        painter.rect_filled(rect, 6.0, theme::ACCENT);
        (Color32::WHITE, Color32::from_white_alpha(200))
    } else {
        if hovered {
            painter.rect_filled(rect, 6.0, theme::ACTIVE_LANE);
        }
        (ui.visuals().widgets.inactive.text_color(), theme::TEXT_DIM)
    };
    let thumb = Rect::from_min_size(rect.min + Vec2::splat(4.0), MEDIA_THUMB);
    painter.rect_filled(thumb, 3.0, theme::BG);
    match preview {
        MediaPreview::Loading => {}
        MediaPreview::Picture(texture) => {
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            painter.image(texture.id(), thumb, uv, Color32::WHITE);
        }
        MediaPreview::Waveform(peaks) => {
            let width = f64::from(thumb.width());
            paint_waveform(
                &painter,
                thumb,
                thumb.left(),
                theme::AUDIO_CLIP,
                |from, to| peak_between(peaks, width, from.into(), to.into()),
            );
        }
        MediaPreview::Failed(_) => {
            painter.text(
                thumb.center(),
                Align2::CENTER_CENTER,
                "No preview",
                FontId::proportional(11.0),
                theme::TEXT_DIM,
            );
        }
    }
    let detail = match (&asset.info.video, asset.info.duration) {
        (Some(v), Some(d)) => format!("{}×{} · {d}", v.width, v.height),
        (Some(v), None) => format!("{}×{} · image", v.width, v.height),
        (None, Some(d)) => format!("audio · {d}"),
        (None, None) => String::new(),
    };
    let left = thumb.right() + 8.0;
    for (line, size, color, y) in [
        (asset.display_name(), 13.0, text, thumb.top() + 5.0),
        (detail, 11.0, dim, thumb.top() + 25.0),
    ] {
        let mut job =
            egui::text::LayoutJob::simple_singleline(line, FontId::proportional(size), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(rect.right() - 6.0 - left);
        painter.galley(Pos2::new(left, y), painter.layout_job(job), color);
    }
}

/// The loudest of `peaks`, which cover `length`, in a part of that length.
fn peak_between(peaks: &[f32], length: f64, from: f64, to: f64) -> f32 {
    let index = |at: f64| at.max(0.0) / length * peaks.len() as f64;
    let first = index(from) as usize;
    let end = (index(to).ceil() as usize).clamp(first + 1, peaks.len().max(first + 1));
    let part = peaks.get(first..end).unwrap_or_default();
    part.iter().copied().fold(0.0, f32::max)
}

/// Draws bars around the middle of `r`. `peak` tells their height, 0 to 1, for
/// the part between two distances from `start`. The bars keep their place
/// relative to `start` when `r` shows only part of a clip.
fn paint_waveform(
    painter: &egui::Painter,
    r: Rect,
    start: f32,
    color: Color32,
    peak: impl Fn(f32, f32) -> f32,
) {
    const STEP: f32 = 2.0;
    let first = ((r.left() - start) / STEP).ceil() as usize;
    let end = ((r.right() - start) / STEP).floor() as usize;
    for i in first..end {
        let from = i as f32 * STEP;
        let peak = peak(from, from + STEP).min(1.0);
        let half = (peak * (r.height() / 2.0 - 3.0)).max(0.5);
        painter.vline(
            start + from + STEP / 2.0,
            r.center().y - half..=r.center().y + half,
            Stroke::new(1.2, color),
        );
    }
}

/// Opacity of the lane that follows the pointer while it is dragged.
const LANE_GHOST_OPACITY: f32 = 0.8;

/// Height of the zones at the top and bottom of the lanes in which dragging a
/// lane scrolls, and how fast (points per second).
const LANE_SCROLL_ZONE: f32 = 24.0;
const LANE_SCROLL_SPEED: f32 = 300.0;
/// Distance the pointer moves before dragging a lane scrolls.
const LANE_DRAG_MIN: f32 = 3.0;
/// Seconds the other lanes take to make room for the one being dragged.
const LANE_SHIFT_SECS: f32 = 0.12;

/// A lane being dragged by its handle.
#[derive(Debug, Clone, Copy)]
struct LaneDrag {
    track: TrackId,
    /// Distance from the top of the lane to the point that was grabbed.
    grab: f32,
    /// Where the top of the lane that follows the pointer is.
    top: f32,
    /// When the drag started; tells the animations of different drags apart.
    started: f64,
    /// Whether the pointer has moved; pressing the handle alone must not scroll.
    moved: bool,
    /// The lane's row among the lanes of its kind, and the one it would be
    /// dropped on (`None` outside the lanes).
    from: usize,
    to: Option<usize>,
}

impl LaneDrag {
    /// How many rows the lane at `row` moves to make room.
    fn shift(&self, row: usize) -> f32 {
        let to = self.to.unwrap_or(self.from);
        if row > self.from && row <= to {
            -1.0
        } else if row < self.from && row >= to {
            1.0
        } else {
            0.0
        }
    }
}

/// An ongoing edit of a lane's name.
#[derive(Debug, Clone)]
struct LaneRename {
    track: TrackId,
    /// The text so far.
    name: String,
    step: RenameStep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenameStep {
    /// Scroll the lane into view if it is not.
    Reveal,
    /// Show the text field for the first time.
    Open,
    Edit,
}

/// The point a wheel or pinch zoom keeps under the pointer.
#[derive(Debug, Clone, Copy)]
struct ZoomAnchor {
    /// Pointer offset from the start of the time area.
    x: f32,
    secs: f64,
    /// Zoom and scroll that the last zoom step left behind.
    view: (f32, f64),
}

/// A film camera for video lanes, a loudspeaker for audio lanes, in the
/// colours of their clips.
fn paint_lane_icon(painter: &egui::Painter, r: Rect, kind: TrackKind, active: bool) {
    let color = match kind {
        TrackKind::Video => theme::VIDEO_LANE_ICON,
        TrackKind::Audio => theme::AUDIO_LANE_ICON,
    }
    .gamma_multiply(if active { 1.0 } else { 0.5 });
    let at = |x: f32, y: f32| r.min + Vec2::new(x * r.width(), y * r.height());
    let fill = |points: Vec<Pos2>| {
        painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
    };
    match kind {
        TrackKind::Video => {
            painter.rect_filled(Rect::from_min_max(at(0.0, 0.1), at(0.64, 0.9)), 2.0, color);
            fill(vec![
                at(0.7, 0.42),
                at(1.0, 0.15),
                at(1.0, 0.85),
                at(0.7, 0.58),
            ]);
        }
        TrackKind::Audio => {
            painter.rect_filled(Rect::from_min_max(at(0.0, 0.3), at(0.2, 0.7)), 0.0, color);
            fill(vec![at(0.2, 0.3), at(0.5, 0.0), at(0.5, 1.0), at(0.2, 0.7)]);
            for radius in [0.2, 0.42] {
                let arc = (-4..=4)
                    .map(|i| {
                        let a = i as f32 * 0.22;
                        at(0.55, 0.5) + Vec2::new(a.cos(), a.sin()) * radius * r.width()
                    })
                    .collect();
                painter.line(arc, Stroke::new(1.3, color));
            }
        }
    }
}

/// Six dots that mark something as draggable.
fn paint_grip(painter: &egui::Painter, center: Pos2) {
    for x in [-2.0, 2.0] {
        for y in [-4.0, 0.0, 4.0] {
            painter.circle_filled(center + Vec2::new(x, y), 1.2, theme::TEXT_DIM);
        }
    }
}

const MUTE_COLOR: Color32 = Color32::from_rgb(0xe0, 0x6c, 0x4c);
const SOLO_COLOR: Color32 = Color32::from_rgb(0xe8, 0xc5, 0x47);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragKind {
    Move,
    TrimStart,
    TrimEnd,
    FadeIn,
    FadeOut,
}

/// Hit areas of the fade in and fade out handles of a clip drawn at `r`
/// whose full extent is `span` (screen x of its start and end). Each handle
/// sits next to where its fade ends, clear of the trim edges: the fade in
/// handle on the left of that point and the fade out handle on the right, so
/// they never overlap. A handle is `None` when the clip is too narrow or the
/// handle is scrolled out of view.
fn fade_handle_rects(
    r: Rect,
    (x0, x1): (f32, f32),
    (fade_in, fade_out): (Time, Time),
    zoom: f32,
) -> [Option<Rect>; 2] {
    if x1 - x0 <= 3.0 * EDGE_PX + 2.0 * FADE_HANDLE_PX {
        return [None, None];
    }
    let (lo, hi) = (x0 + EDGE_PX + FADE_HANDLE_PX, x1 - EDGE_PX - FADE_HANDLE_PX);
    let px = |t: Time| t.as_seconds() as f32 * zoom;
    let at = |left: f32| {
        let h = Rect::from_min_size(Pos2::new(left, r.top() + 1.0), Vec2::splat(FADE_HANDLE_PX));
        (h.left() >= r.left() && h.right() <= r.right()).then_some(h)
    };
    [
        at((x0 + px(fade_in)).clamp(lo, hi) - FADE_HANDLE_PX),
        at((x1 - px(fade_out)).clamp(lo, hi)),
    ]
}

#[derive(Debug, Clone, Copy)]
struct ClipDrag {
    kind: DragKind,
    clip: ClipId,
    origin: Pos2,
    /// Lane scroll and timeline time (seconds) under the pointer at the press,
    /// so scrolling or zooming mid-drag keeps the clip under the pointer.
    lane_scroll: f32,
    origin_secs: f64,
}

/// Box selection in the timeline; `base` is kept when Shift/Cmd was held.
#[derive(Debug, Clone)]
struct Marquee {
    origin: Pos2,
    current: Pos2,
    base: Vec<ClipId>,
}

/// Distinct, light colours for grouped clips (readable on every clip fill).
const GROUP_PALETTE: [Color32; 8] = [
    Color32::from_rgb(0xff, 0xd1, 0x66),
    Color32::from_rgb(0xff, 0x8f, 0xab),
    Color32::from_rgb(0x7f, 0xff, 0xd4),
    Color32::from_rgb(0xff, 0xa8, 0x5c),
    Color32::from_rgb(0xc7, 0xa6, 0xff),
    Color32::from_rgb(0xa8, 0xe6, 0x5c),
    Color32::from_rgb(0x66, 0xd9, 0xff),
    Color32::from_rgb(0xff, 0xff, 0xff),
];

/// A colour per group, assigned in timeline order so it stays stable while editing.
fn group_colors(
    project: &framework_core::Project,
) -> std::collections::HashMap<framework_core::GroupId, Color32> {
    let mut colors = std::collections::HashMap::new();
    for group in project
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter_map(|c| c.group)
    {
        let next = GROUP_PALETTE[colors.len() % GROUP_PALETTE.len()];
        colors.entry(group).or_insert(next);
    }
    colors
}

/// Two interlocking chain links marking a grouped clip.
fn paint_link(painter: &egui::Painter, left_center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    for (dx, dy) in [(0.0, -1.5), (5.0, 1.5)] {
        let r = Rect::from_min_size(left_center + Vec2::new(dx, dy - 2.5), Vec2::new(8.0, 5.0));
        painter.rect_stroke(r, 2.5, stroke, StrokeKind::Middle);
    }
}

/// Timeline edits triggered by shortcuts, toolbar buttons and context menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineCommand {
    Split,
    TrimStart,
    TrimEnd,
    Delete,
    RippleDelete,
    Group,
    Ungroup,
    /// Delete the selected clips but not the rest of their groups.
    DeleteOnly,
    /// Copy the selected clips (with their groups) to the clipboard.
    Copy,
    /// Copy the selected clips and delete them.
    Cut,
    /// Paste the clipboard at the playhead.
    Paste,
    /// Copy the selected clips and place the copies right behind them.
    Duplicate,
    /// Take the selected clips out of their groups.
    RemoveFromGroup,
    SelectAll,
    /// Add every clip grouped with a selected one to the selection.
    SelectGroups,
    Undo,
    Redo,
    AddLane(TrackKind),
    RemoveLane(TrackId),
    /// Move a lane up (`true`) or down on screen.
    MoveLane(TrackId, bool),
    /// Edit the name of a lane, or of the one that became active last.
    RenameLane(Option<TrackId>),
    /// Ask for the duration of the selected clips, starting from that of this
    /// one or of the first.
    SetDuration(Option<ClipId>),
    /// Remove the keyframes of the selected clips.
    RemoveKeyframes,
    /// Remove the keyframes of all clips.
    RemoveKeyframesEverywhere,
    Mute(TrackId),
    Solo(TrackId),
    /// Show the effects of a lane in the inspector.
    LaneEffects(TrackId),
    /// Fade the clips under the playhead in up to it.
    FadeIn,
    /// Fade the clips under the playhead out from it.
    FadeOut,
    /// Remove the fades of the selected clips.
    RemoveFades,
    /// Add the transition `BROWSER_TRANSITIONS[i]` at the nearest cut, or
    /// change the selected transition to it.
    AddTransition(usize),
    /// Add the default transition (see [`EditorState::default_transition`]) at
    /// the nearest cut, or change the selected transition to its type.
    AddDefaultTransition,
    /// Adds the generator at this index of [`GeneratorType::ALL`] at the playhead.
    AddGenerator(usize),
    /// Remove the selected transition, or those at the selected clips.
    RemoveTransitions,
}

/// Width of the dark outline that separates clips on the timeline.
const CLIP_EDGE_PX: f32 = 1.5;

/// Height of a transition's strip at the bottom of a lane.
const TRANSITION_STRIP: f32 = 13.0;

/// Transition types offered in the inspector, with their default parameters.
const TRANSITION_TYPES: [(&str, framework_core::TransitionKind); 8] = {
    use framework_core::{Direction, Shape, TransitionKind as K};
    [
        ("Cross dissolve", K::Dissolve),
        ("Dip to colour", K::Dip { colour: [0, 0, 0] }),
        (
            "Wipe",
            K::Wipe {
                direction: Direction::Left,
                softness: 0.1,
            },
        ),
        (
            "Shape wipe",
            K::Shape {
                shape: Shape::Circle,
                softness: 0.05,
            },
        ),
        (
            "Push",
            K::Push {
                direction: Direction::Left,
            },
        ),
        (
            "Slide in",
            K::Slide {
                direction: Direction::Left,
            },
        ),
        (
            "Slide out",
            K::SlideOut {
                direction: Direction::Left,
            },
        ),
        ("Zoom", K::Zoom),
    ]
};

/// Index of `kind`'s type in [`TRANSITION_TYPES`].
fn transition_type(kind: &framework_core::TransitionKind) -> usize {
    use framework_core::TransitionKind as K;
    match kind {
        K::Dissolve => 0,
        K::Dip { .. } => 1,
        K::Wipe { .. } => 2,
        K::Shape { .. } => 3,
        K::Push { .. } => 4,
        K::Slide { .. } => 5,
        K::SlideOut { .. } => 6,
        K::Zoom => 7,
    }
}

/// Draws a thumbnail of `kind` at `progress` (0–1) from an orange "outgoing"
/// picture to a blue "incoming" one, clipped by `painter`.
fn paint_transition_preview(
    painter: &egui::Painter,
    r: Rect,
    kind: &framework_core::TransitionKind,
    progress: f32,
) {
    use framework_core::{Shape as S, TransitionKind as K};
    let a = Color32::from_rgb(222, 128, 58);
    let b = Color32::from_rgb(58, 128, 222);
    let p = progress.clamp(0.0, 1.0);
    let size = r.size();
    let offset = |d: framework_core::Direction, amount: f32| {
        let (x, y) = d.vector();
        Vec2::new(x as f32 * size.x, y as f32 * size.y) * amount
    };
    // A picture with a bright bar so movement is visible.
    let picture = |rect: Rect, colour: Color32| {
        painter.rect_filled(rect, 0.0, colour);
        let bar = Rect::from_min_size(
            rect.min + rect.size() * Vec2::new(0.2, 0.62),
            rect.size() * Vec2::new(0.6, 0.12),
        );
        painter.rect_filled(bar, 1.0, Color32::from_white_alpha(140));
    };
    match *kind {
        K::Dissolve => {
            picture(r, a);
            painter.rect_filled(r, 0.0, b.gamma_multiply(p));
        }
        K::Dip {
            colour: [cr, cg, cb],
        } => {
            let dip = Color32::from_rgb(cr, cg, cb);
            let (base, amount) = if p < 0.5 {
                (a, p * 2.0)
            } else {
                (b, (1.0 - p) * 2.0)
            };
            picture(r, base);
            painter.rect_filled(r, 0.0, dip.gamma_multiply(amount));
        }
        K::Wipe { direction, .. } => {
            picture(r, a);
            let revealed = r.translate(-offset(direction, 1.0 - p)).intersect(r);
            painter.with_clip_rect(revealed).rect_filled(r, 0.0, b);
        }
        K::Push { direction } => {
            picture(r.translate(offset(direction, p)), a);
            picture(r.translate(-offset(direction, 1.0 - p)), b);
        }
        K::Slide { direction } => {
            picture(r, a);
            picture(r.translate(-offset(direction, 1.0 - p)), b);
        }
        K::SlideOut { direction } => {
            picture(r, b);
            picture(r.translate(offset(direction, p)), a);
        }
        K::Zoom => {
            picture(r.expand2(size * p * 0.5), a);
            painter.rect_filled(r, 0.0, b.gamma_multiply(p));
        }
        K::Shape { shape, .. } => {
            picture(r, a);
            let c = r.center();
            let reach = size.length() * 0.5 * p;
            // Star-shaped outline around the centre, drawn as a triangle fan.
            let fan = |points: Vec<Pos2>| {
                for k in 0..points.len() {
                    let next = points[(k + 1) % points.len()];
                    painter.add(egui::Shape::convex_polygon(
                        vec![c, points[k], next],
                        b,
                        Stroke::NONE,
                    ));
                }
            };
            let polar = |n: usize, radius: &dyn Fn(f32) -> f32| {
                (0..n)
                    .map(|k| {
                        let t = k as f32 / n as f32 * std::f32::consts::TAU;
                        c + Vec2::angled(t - std::f32::consts::FRAC_PI_2) * radius(t)
                    })
                    .collect::<Vec<_>>()
            };
            match shape {
                S::Circle => {
                    painter.circle_filled(c, reach, b);
                }
                S::Rectangle => {
                    painter.rect_filled(Rect::from_center_size(c, size * p), 0.0, b);
                }
                S::Diamond => fan(vec![
                    c - Vec2::new(0.0, size.y * p),
                    c + Vec2::new(size.x * p, 0.0),
                    c + Vec2::new(0.0, size.y * p),
                    c - Vec2::new(size.x * p, 0.0),
                ]),
                S::Triangle => fan(polar(3, &|_| reach * 2.0)),
                S::Star => fan(polar(10, &|t| {
                    let outer = (t / std::f32::consts::TAU * 10.0).round() as i32 % 2 == 0;
                    if outer { reach * 1.6 } else { reach * 0.7 }
                })),
                S::Heart => {
                    let points = (0..48)
                        .map(|k| {
                            let t = k as f32 / 48.0 * std::f32::consts::TAU;
                            let x = 16.0 * t.sin().powi(3);
                            let y = 13.0 * t.cos()
                                - 5.0 * (2.0 * t).cos()
                                - 2.0 * (3.0 * t).cos()
                                - (4.0 * t).cos();
                            c + Vec2::new(x, -y - 2.0) * (reach / 12.0)
                        })
                        .collect();
                    fan(points);
                }
            }
        }
    }
}

/// Drag-and-drop payload of a transition from the Effects browser.
struct TransitionPayload(usize);

/// How far from a cut (in points) a dropped transition still lands on it.
const CUT_DROP_DISTANCE: f32 = 40.0;

/// Transitions listed in the Effects browser, in order.
const BROWSER_TRANSITIONS: [framework_core::TransitionKind; 14] = {
    use framework_core::{Shape, TransitionKind as K};
    const fn shape_wipe(shape: Shape) -> K {
        K::Shape {
            shape,
            softness: 0.05,
        }
    }
    let p = K::PRESETS;
    [
        p[0],
        p[1],
        p[2],
        p[3],
        shape_wipe(Shape::Circle),
        shape_wipe(Shape::Rectangle),
        shape_wipe(Shape::Diamond),
        shape_wipe(Shape::Triangle),
        shape_wipe(Shape::Star),
        shape_wipe(Shape::Heart),
        p[5],
        p[6],
        p[7],
        p[8],
    ]
};

fn transition_menu(ui: &mut egui::Ui, commands: &mut Vec<TimelineCommand>) {
    if menu_item(ui, "Remove transition", shortcut_label(false, false, "Del")) {
        commands.push(TimelineCommand::RemoveTransitions);
        ui.close();
    }
}

fn shortcut_label(cmd: bool, shift: bool, key: &str) -> String {
    let mut s = String::new();
    if cmd {
        s.push_str(if cfg!(target_os = "macos") {
            "Cmd "
        } else {
            "Ctrl "
        });
    }
    if shift {
        s.push_str("Shift ");
    }
    s + key
}

/// Alt is called Option on macOS.
fn alt_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Opt"
    } else {
        "Alt"
    }
}

fn menu_item(ui: &mut egui::Ui, label: &str, shortcut: String) -> bool {
    ui.add(egui::Button::new(label).shortcut_text(shortcut))
        .clicked()
}

/// Darkens the faded parts of a clip under a ramp line and draws the fade handles.
fn paint_fades(
    painter: &egui::Painter,
    r: Rect,
    span: (f32, f32),
    clip: &framework_core::Clip,
    zoom: f32,
    selected: bool,
) {
    let fades = clip.fades();
    let ramps = painter.with_clip_rect(r.intersect(painter.clip_rect()));
    for (t, edge, dir) in [(fades.0, span.0, 1.0), (fades.1, span.1, -1.0)] {
        if t.is_zero() {
            continue;
        }
        let inner = edge + dir * t.as_seconds() as f32 * zoom;
        let (top, bottom) = (Pos2::new(inner, r.top()), Pos2::new(edge, r.bottom()));
        ramps.add(egui::Shape::convex_polygon(
            vec![Pos2::new(edge, r.top()), top, bottom],
            Color32::from_black_alpha(110),
            Stroke::NONE,
        ));
        ramps.line_segment([bottom, top], Stroke::new(1.0, Color32::WHITE));
    }
    let handles = fade_handle_rects(r, span, fades, zoom);
    for (h, t) in handles.iter().zip([fades.0, fades.1]) {
        if let Some(h) = h
            && (selected || !t.is_zero())
        {
            painter.circle(
                h.center(),
                3.5,
                Color32::WHITE,
                Stroke::new(1.0, Color32::BLACK),
            );
        }
    }
}

fn clip_menu(ui: &mut egui::Ui, clip: ClipId, commands: &mut Vec<TimelineCommand>) {
    use TimelineCommand as C;
    let items = [
        ("Cut", shortcut_label(true, false, "X"), C::Cut),
        ("Copy", shortcut_label(true, false, "C"), C::Copy),
        ("Paste", shortcut_label(true, false, "V"), C::Paste),
        ("Duplicate", shortcut_label(true, false, "D"), C::Duplicate),
        (
            "Split at playhead",
            shortcut_label(false, false, "S"),
            C::Split,
        ),
        (
            "Trim start to playhead",
            shortcut_label(false, false, "Q"),
            C::TrimStart,
        ),
        (
            "Trim end to playhead",
            shortcut_label(false, false, "W"),
            C::TrimEnd,
        ),
        (
            "Set clip duration…",
            String::new(),
            C::SetDuration(Some(clip)),
        ),
        ("Fade in to playhead", String::new(), C::FadeIn),
        ("Fade out from playhead", String::new(), C::FadeOut),
        ("Remove fades", String::new(), C::RemoveFades),
        ("Remove all keyframes", String::new(), C::RemoveKeyframes),
        ("Delete", shortcut_label(false, false, "Del"), C::Delete),
        (
            "Delete, keep linked clips",
            format!("{} Del", alt_label()),
            C::DeleteOnly,
        ),
        (
            "Ripple delete",
            shortcut_label(false, true, "Del"),
            C::RippleDelete,
        ),
        ("Group", shortcut_label(true, false, "G"), C::Group),
        ("Ungroup", shortcut_label(true, true, "G"), C::Ungroup),
        (
            "Remove from group",
            format!("{}{} G", shortcut_label(true, false, ""), alt_label()),
            C::RemoveFromGroup,
        ),
        ("Select all clips in group", String::new(), C::SelectGroups),
    ];
    for (i, (label, shortcut, command)) in items.into_iter().enumerate() {
        if i == 4 || i == 8 || i == 12 || i == 15 {
            ui.separator();
        }
        if menu_item(ui, label, shortcut) {
            commands.push(command);
            ui.close();
        }
    }
    ui.separator();
    if menu_item(ui, "Remove transitions", String::new()) {
        commands.push(TimelineCommand::RemoveTransitions);
        ui.close();
    }
}

fn lane_menu(
    ui: &mut egui::Ui,
    track: TrackId,
    kind: TrackKind,
    [up, down]: [bool; 2],
    commands: &mut Vec<TimelineCommand>,
) {
    use TimelineCommand as C;
    let items = [
        ("Add video lane", true, C::AddLane(TrackKind::Video)),
        ("Add audio lane", true, C::AddLane(TrackKind::Audio)),
        ("Rename lane", true, C::RenameLane(Some(track))),
        (
            "Lane effects",
            kind == TrackKind::Video,
            C::LaneEffects(track),
        ),
        ("Move lane up", up, C::MoveLane(track, true)),
        ("Move lane down", down, C::MoveLane(track, false)),
        (
            match kind {
                TrackKind::Video => "Delete video lane",
                TrackKind::Audio => "Delete audio lane",
            },
            true,
            C::RemoveLane(track),
        ),
    ];
    for (label, enabled, command) in items {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            commands.push(command);
            ui.close();
        }
    }
}

/// How long the audio clock may stand still before playback falls back to the wall clock.
const AUDIO_STALL: std::time::Duration = std::time::Duration::from_millis(500);

/// Transport icons, painted as vector shapes so they look the same everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Icon {
    Start,
    Reverse,
    Play,
    Pause,
    Forward,
    End,
}

/// Reads a number typed into a field that shows `value` with `decimals` places.
/// A field commits its text when it loses the keyboard, so text that is still
/// what the field showed gives `value` itself and not the rounded number.
fn parse_number(text: &str, value: f64, decimals: usize) -> Option<f64> {
    let text: String = text.split_whitespace().collect();
    let number: f64 = text.replace('−', "-").parse().ok()?;
    let untouched = format!("{value:.decimals$}").parse() == Ok(number);
    Some(if untouched { value } else { number })
}

/// Heading of an inspector section that applies to `count` clips.
fn clips_selected(ui: &mut egui::Ui, title: &str, count: usize) {
    ui.label(egui::RichText::new(title).strong().size(15.0));
    if count > 1 {
        let text = format!("{count} clips selected");
        ui.label(egui::RichText::new(text).color(theme::TEXT_DIM));
    }
    ui.add_space(4.0);
}

fn volume_text(db: f64) -> String {
    if db <= MIN_GAIN_DB {
        "-∞".into()
    } else {
        format!("{db:.1}")
    }
}

/// Reads a typed volume, with or without its unit.
fn parse_volume(text: &str, value: f64) -> Option<f64> {
    let text = text.to_lowercase().replace("db", "").replace('∞', "inf");
    parse_number(&text, value, 1)
        .filter(|db| !db.is_nan())
        .map(|db| db.clamp(MIN_GAIN_DB, MAX_GAIN_DB))
}

/// Slider for the volume of clips; `edit` is set when it was changed.
fn volume_slider(ui: &mut egui::Ui, volume: f64, edit: &mut Option<f64>) -> egui::Response {
    // Rounded like the slider does, which must not count as an edit.
    let volume = (volume * 10.0).round() / 10.0;
    let mut db = volume;
    let r = ui.horizontal(|ui| {
        ui.label("Volume");
        ui.add(
            egui::Slider::new(&mut db, MIN_GAIN_DB..=MAX_GAIN_DB)
                .fixed_decimals(1)
                .custom_formatter(|db, _| volume_text(db))
                .custom_parser(|text| parse_volume(text, volume))
                .suffix(" dB"),
        )
    });
    *edit = (db != volume).then_some(db);
    r.inner
}

/// A padlock that is closed while the width and height of clips are locked together.
fn lock_button(ui: &mut egui::Ui, locked: &mut bool) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(Vec2::new(24.0, 22.0), Sense::click());
    if response.clicked() {
        *locked = !*locked;
        response.mark_changed();
    }
    response.widget_info(|| {
        let kind = egui::Role::CheckBox;
        egui::WidgetInfo::selected(kind, true, *locked, "Lock aspect ratio")
    });
    let visuals = ui.style().interact_selectable(&response, *locked);
    let painter = ui.painter();
    painter.rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    let color = visuals.fg_stroke.color;
    let c = rect.center();
    let body = Rect::from_center_size(c + Vec2::new(0.0, 3.0), Vec2::new(11.0, 8.0));
    painter.rect_filled(body, 1.5, color);
    // The open shackle is swung out to the right, held by its left leg there.
    let x = if *locked { c.x } else { c.x + 7.0 };
    let (radius, top) = (3.3, body.top() - 2.5);
    let mut shackle = vec![Pos2::new(x - radius, body.top() + 1.0)];
    shackle.extend((0..=8).map(|i| {
        let a = std::f32::consts::PI * (1.0 + i as f32 / 8.0);
        Pos2::new(x + radius * a.cos(), top + radius * a.sin())
    }));
    let end = if *locked { body.top() + 1.0 } else { top + 1.5 };
    shackle.push(Pos2::new(x + radius, end));
    painter.line(shackle, Stroke::new(1.6, color));
    response.on_hover_text(if *locked {
        "Ratio locked: width and height change together, here and with the corner handles"
    } else {
        "Ratio unlocked: width and height change separately, here and with the corner handles"
    })
}

fn icon_button(ui: &mut egui::Ui, icon: Icon) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(26.0, 22.0), Sense::click());
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, 4.0, ui.visuals().widgets.hovered.bg_fill);
    }
    let color = if response.hovered() {
        Color32::WHITE
    } else {
        ui.visuals().text_color()
    };
    let c = rect.center();
    // Triangle pointing towards x = `tip`, with its flat side at x = `base`.
    let triangle = |tip: f32, base: f32| {
        egui::Shape::convex_polygon(
            vec![
                Pos2::new(base, c.y - 5.0),
                Pos2::new(tip, c.y),
                Pos2::new(base, c.y + 5.0),
            ],
            color,
            Stroke::NONE,
        )
    };
    let bar = |x: f32| {
        egui::Shape::rect_filled(
            Rect::from_min_max(Pos2::new(x, c.y - 5.0), Pos2::new(x + 2.0, c.y + 5.0)),
            0.0,
            color,
        )
    };
    let shapes = match icon {
        Icon::Play => vec![triangle(c.x + 5.0, c.x - 4.0)],
        Icon::Pause => vec![bar(c.x - 4.0), bar(c.x + 2.0)],
        Icon::Reverse => vec![triangle(c.x - 7.0, c.x), triangle(c.x, c.x + 7.0)],
        Icon::Forward => vec![triangle(c.x + 7.0, c.x), triangle(c.x, c.x - 7.0)],
        Icon::Start => vec![bar(c.x - 6.0), triangle(c.x - 4.0, c.x + 5.0)],
        Icon::End => vec![triangle(c.x + 4.0, c.x - 5.0), bar(c.x + 4.0)],
    };
    painter.extend(shapes);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput, Rect, pos2, vec2};
    use framework_core::{Generator, MediaAsset, Project};
    use generators::{GeneratorEdit, GeneratorPayload};

    fn input(events: Vec<Event>) -> RawInput {
        RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            events,
            ..Default::default()
        }
    }

    pub(super) fn frame(app: &mut FrameworkApp, ctx: &egui::Context, events: Vec<Event>) {
        let mut out = ctx.run_ui(input(events), |ui| app.ui(ui));
        out.textures_delta.clear();
    }

    fn key(key: egui::Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    pub(super) fn click(pos: egui::Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    fn test_dir() -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!("framework-app-ui-{}-{n}", std::process::id()))
    }

    pub(super) fn app_with_project() -> (egui::Context, FrameworkApp) {
        let dir = test_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("ui.mp4");
        let image = dir.join("ui.png");
        let audio = dir.join("ui.wav");
        framework_media::synthetic::write_test_video(&video, (64, 36), 10, 10, true).unwrap();
        framework_media::synthetic::write_test_png(&image, (16, 16), [9, 9, 9]).unwrap();
        framework_media::synthetic::write_test_wav(&audio, 8000, 1, 0.5, 100).unwrap();
        let mut project = Project::new("ui");
        for path in [&video, &image, &audio] {
            let info = framework_media::probe(path).unwrap();
            let kind = info.kind;
            let id = project.add_media(MediaAsset::new(path.clone(), info));
            let track = project.default_track_for(kind);
            project.append_media(track, id).unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = FrameworkApp::new(&ctx);
        app.use_dialogs = false;
        app.state = EditorState::new(project);
        app.state.export_path = dir.join("ui-export.mp4").to_string_lossy().into_owned();
        app.state.project_path = Some(dir.join("project.fwk"));
        app.touch();
        (ctx, app)
    }

    #[test]
    fn collect_and_save_embeds_media() {
        let (ctx, mut app) = app_with_project();
        let path = app
            .state
            .project_path
            .clone()
            .unwrap()
            .with_file_name("collected.fwk");
        app.save_project(&path, SaveMode::Collect);
        assert!(
            app.state.status.contains("embedded media"),
            "{}",
            app.state.status
        );
        assert!(!app.state.dirty);
        assert!(app.state.project.media.iter().all(|m| m.location.is_some()));
        // Re-saving over the open container works while the preview reads from it.
        frame(&mut app, &ctx, vec![]);
        app.save_project(&path, SaveMode::Reference);
        assert!(
            app.state.status.starts_with("Saved"),
            "{}",
            app.state.status
        );
        assert!(app.open_project(&path));
        assert!(app.state.project.media.iter().all(|m| m.embedded.is_some()));
    }

    #[test]
    fn timeline_zoom_shortcuts() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        assert!(app.timeline_width > 0.0);
        let zoom = app.state.zoom;
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Plus, Modifiers::COMMAND)],
        );
        assert_eq!(app.state.zoom, zoom * crate::state::ZOOM_STEP);
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Equals, Modifiers::COMMAND)],
        );
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Minus, Modifiers::COMMAND)],
        );
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Minus, Modifiers::COMMAND)],
        );
        assert!((app.state.zoom - zoom).abs() < 1e-3);
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Num0, Modifiers::COMMAND)],
        );
        let duration = app.state.project.duration().as_seconds() as f32;
        assert!((app.state.zoom * duration - app.timeline_width).abs() < 1.0);
        // The whole UI does not zoom.
        assert_eq!(ctx.zoom_factor(), 1.0);
    }

    #[test]
    fn export_presets_are_saved_from_the_dialog_and_persist() {
        let (ctx, mut app) = app_with_project();
        app.export_window = true;
        app.state.export_settings.video.bitrate_kbps = 7777;
        let builtin = app.state.builtin_presets();
        use crate::presets::BrowserAction;
        app.preset_action(BrowserAction::Save("My preset".into()));
        assert_eq!(app.state.export_profile, Some(builtin));
        assert_eq!(app.preset_browser.selected, Some(builtin));
        app.preset_browser.open_at(Some(builtin));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert!(app.preset_browser.tile_rect(builtin).is_some());
        app.preset_action(BrowserAction::Apply(0));
        assert_eq!(app.state.export_profile, Some(0));
        app.preset_action(BrowserAction::Delete(0));
        app.preset_action(BrowserAction::Apply(builtin));
        // New Project keeps the presets.
        app.perform(UiAction::New, &ctx);
        assert_eq!(app.state.user_presets().len(), 1);
        let mut storage = MemoryStorage::default();
        eframe::App::save(&mut app, &mut storage);
        let mut reopened = FrameworkApp::new(&ctx);
        assert!(reopened.state.user_presets().is_empty());
        reopened.load_settings(&storage);
        assert_eq!(reopened.state.user_presets()[0].video.bitrate_kbps, 7777);
        storage.0.clear();
        reopened.load_settings(&storage);
        assert_eq!(reopened.state.user_presets().len(), 1);
    }

    #[test]
    fn export_dialog_with_custom_settings() {
        let (ctx, mut app) = app_with_project();
        app.export_window = true;
        frame(&mut app, &ctx, vec![]);
        app.state.choose_profile(2);
        app.state.export_settings.video.width = 1001;
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.export_settings.video.width, 1001);
        assert_eq!(encodable(app.state.selected_profile()).video.width, 1000);
        assert_eq!(app.state.export_profile, None);
        assert_eq!(app.state.selected_profile().name, "Custom");
    }

    /// Runs frames until the preview texture has `size`, or panics.
    fn wait_for_preview(app: &mut FrameworkApp, ctx: &egui::Context, size: [usize; 2]) {
        for _ in 0..300 {
            frame(app, ctx, vec![]);
            if app.preview_texture.as_ref().map(|t| t.resolution()) == Some(size) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!(
            "no {size:?} preview, have {:?}",
            app.preview_texture.as_ref().map(|t| t.resolution())
        );
    }

    /// Clicks the settings control `control`, then its entry `entry`.
    fn choose(app: &mut FrameworkApp, ctx: &egui::Context, control: usize, entry: usize) {
        frame(app, ctx, vec![]);
        let at = app.settings_controls[control].center();
        frame(app, ctx, click(at));
        frame(app, ctx, vec![]);
        let at = app.settings_entries[entry].center();
        frame(app, ctx, click(at));
        frame(app, ctx, vec![]);
    }

    #[test]
    fn the_preview_has_the_aspect_ratio_of_the_project() {
        let (ctx, mut app) = app_with_project();
        wait_for_preview(&mut app, &ctx, [960, 540]);
        // A vertical project previews vertically instead of letterboxed 16:9.
        app.state.change_settings(|s| s.set_aspect(9, 16));
        wait_for_preview(&mut app, &ctx, [540, 960]);
        app.state.change_settings(|s| s.set_aspect(1, 1));
        wait_for_preview(&mut app, &ctx, [540, 540]);
        // Opening a project with another format resizes it as well.
        let mut other = framework_core::Project::new("other");
        other.settings.set_aspect(4, 3);
        other.settings.preview.scale = PreviewScale::Quarter;
        let path = app.state.project_path.clone().unwrap();
        other.save(&path).unwrap();
        assert!(app.open_project(&path));
        wait_for_preview(&mut app, &ctx, [360, 270]);
    }

    #[test]
    fn dragging_a_size_restarts_the_preview_once_when_released() {
        let (ctx, mut app) = app_with_project();
        wait_for_preview(&mut app, &ctx, [960, 540]);
        let at = pos2(10.0, 10.0);
        frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(at),
                pointer(at, PointerButton::Primary, true),
            ],
        );
        for width in [1900, 1800, 1700] {
            app.state.change_settings(|s| s.width = width);
            frame(&mut app, &ctx, vec![]);
            assert_eq!(app.preview_size, (960, 540), "no restart while held");
        }
        frame(
            &mut app,
            &ctx,
            vec![pointer(at, PointerButton::Primary, false)],
        );
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.preview_size, (850, 540));
        wait_for_preview(&mut app, &ctx, [850, 540]);
    }

    #[test]
    fn project_settings_dialog_edits_the_picture_and_the_preview() {
        let (ctx, mut app) = app_with_project();
        app.state.dirty = false;
        app.menu_action(crate::menu::MenuAction::ProjectSettings);
        assert!(app.project_settings_window);
        frame(&mut app, &ctx, vec![]);
        assert!(!app.state.dirty, "opening the dialog changes nothing");
        // Controls: 0 aspect, 1 resolution, 2 width, 3 height, 4 preview size, 5 preview fps.
        assert_eq!(app.settings_controls.len(), 6);
        choose(&mut app, &ctx, 0, 1);
        let s = &app.state.project.settings;
        assert_eq!((s.width, s.height), (1080, 1920));
        assert!(app.state.dirty, "the project is marked as changed");
        // The export follows: the preset with this picture format is selected.
        assert_eq!(app.state.selected_profile().id, "vertical-1080p30");
        choose(&mut app, &ctx, 1, 1);
        let s = &app.state.project.settings;
        assert_eq!((s.width, s.height), (720, 1280));
        assert_eq!(app.state.selected_profile().id, "vertical-720p30");
        choose(&mut app, &ctx, 4, 2);
        assert_eq!(
            app.state.project.settings.preview.scale,
            PreviewScale::Quarter
        );
        choose(&mut app, &ctx, 5, 3);
        assert_eq!(app.state.project.settings.preview.max_fps, Some(15));
        // Dragging the width gives a size without a preset: custom export
        // settings that still follow the project.
        let from = app.settings_controls[2].center();
        drag(&mut app, &ctx, from, from + vec2(30.0, 0.0));
        let s = app.state.project.settings.clone();
        assert!(s.width > 720);
        assert_eq!(app.state.selected_profile().name, "Custom");
        let v = &app.state.selected_profile().video;
        assert_eq!(
            (v.width, v.height, v.frame_rate),
            (s.width, s.height, s.frame_rate)
        );
        // Closing the window keeps the changes.
        app.project_settings_window = false;
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.project.settings, s);
    }

    #[test]
    fn the_settings_window_keeps_its_sizes_across_toggles_and_restarts() {
        let size = |ctx: &egui::Context| {
            #[allow(deprecated)]
            ctx.memory(|m| {
                m.areas()
                    .visible_layer_ids()
                    .into_iter()
                    .filter(|l| l.order == egui::Order::Middle)
                    .filter_map(|l| m.area_rect(l.id))
                    .map(|r| r.size())
                    .next()
                    .unwrap()
            })
        };
        let (mut ctx, mut app) = app_with_project();
        app.project_settings_window = true;
        let mut expected: [Option<Vec2>; 2] = [None; 2];
        for round in 0..8 {
            if round == 4 {
                // The next start of the app restores egui's saved memory.
                let memory = ctx.memory(|m| m.clone());
                (ctx, app) = app_with_project();
                ctx.memory_mut(|m| *m = memory);
                app.project_settings_window = true;
                for _ in 0..6 {
                    frame(&mut app, &ctx, vec![]);
                }
            }
            for n in 0..6 {
                frame(&mut app, &ctx, vec![]);
                // The very first window still measures its contents.
                if round == 0 && n < 5 {
                    continue;
                }
                let now = size(&ctx);
                let want = *expected[usize::from(app.format_browser.open)].get_or_insert(now);
                assert!(
                    (now - want).abs().max_elem() < 1.0,
                    "round {round} frame {n}: {now:?} instead of {want:?}"
                );
            }
            let toggle = app.settings_buttons[0].unwrap();
            frame(&mut app, &ctx, click(toggle.center()));
        }
    }

    #[test]
    fn collapsing_the_browser_during_an_export_shrinks_the_window() {
        let (ctx, mut app) = app_with_project();
        app.export_window = true;
        let progress = framework_media::ExportProgress {
            frame: 1,
            total_frames: 2,
        };
        app.export_job = Some(ExportJob::stuck_in(ExportState::Running(progress)));
        for open in [true, false] {
            for _ in 0..6 {
                frame(&mut app, &ctx, vec![]);
            }
            let toggle = app.export_buttons[0].unwrap();
            frame(&mut app, &ctx, click(toggle.center()));
            assert_eq!(app.preset_browser.open, open);
        }
        for _ in 0..6 {
            frame(&mut app, &ctx, vec![]);
        }
        #[allow(deprecated)]
        let width = ctx.memory(|m| {
            m.areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|l| l.order == egui::Order::Middle)
                .filter_map(|l| m.area_rect(l.id))
                .map(|r| r.width())
                .fold(0.0, f32::max)
        });
        assert!(width < 600.0, "{width}");
    }

    #[test]
    fn lanes_are_renamed_in_their_header() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let (id, header) = app.lane_rects[0];
        let name = |app: &FrameworkApp| app.state.project.track(id).unwrap().name.clone();
        let cmd_r = || vec![key(egui::Key::R, Modifiers::COMMAND)];
        let type_name = |app: &mut FrameworkApp, text: &str, end: Vec<Event>| {
            frame(app, &ctx, vec![]);
            assert!(app.lane_rename.is_some());
            // The old name is selected, so typing replaces it.
            frame(app, &ctx, vec![Event::Text(text.into())]);
            frame(app, &ctx, end);
            frame(app, &ctx, vec![]);
            assert!(app.lane_rename.is_none());
        };
        let enter = || vec![key(egui::Key::Enter, Modifiers::NONE)];
        // Without an active lane there is nothing to rename.
        frame(&mut app, &ctx, cmd_r());
        assert!(app.lane_rename.is_none());
        assert_eq!(app.state.status, "Click a lane to rename it");
        // Double click on the name.
        let at = FrameworkApp::lane_name_rect(header).center();
        let press = |pressed| pointer(at, PointerButton::Primary, pressed);
        for (time, events) in [
            (1.0, vec![Event::PointerMoved(at), press(true)]),
            (1.05, vec![press(false)]),
            (1.1, vec![press(true)]),
            (1.15, vec![press(false)]),
        ] {
            let mut raw = input(events);
            raw.time = Some(time);
            ctx.run_ui(raw, |ui| app.ui(ui)).textures_delta.clear();
        }
        let undo = app.state.undo_depth();
        type_name(&mut app, " Interview ", enter());
        assert_eq!(name(&app), "Interview");
        assert_eq!(app.state.undo_depth(), undo + 1);
        // The shortcut renames the lane that became active last; Escape and
        // an empty name keep the old one.
        frame(&mut app, &ctx, cmd_r());
        let escape = vec![key(egui::Key::Escape, Modifiers::NONE)];
        type_name(&mut app, "Other", escape);
        assert_eq!(name(&app), "Interview");
        frame(&mut app, &ctx, cmd_r());
        type_name(&mut app, " ", enter());
        assert_eq!(name(&app), "Interview");
        assert_eq!(app.state.undo_depth(), undo + 1);
        // From the menu; clicking elsewhere keeps the new name.
        app.timeline_command(TimelineCommand::RenameLane(Some(id)));
        let elsewhere = click(header.right_center() + vec2(400.0, 0.0));
        type_name(&mut app, "A name too long for the header", elsewhere);
        assert_eq!(name(&app), "A name too long for the header");
        // Undo during an edit takes back the edit and nothing before it.
        app.timeline_command(TimelineCommand::RenameLane(Some(id)));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![Event::Text("Draft".into())]);
        app.timeline_command(TimelineCommand::Undo);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(name(&app), "A name too long for the header");
        assert!(app.lane_rename.is_none());
        assert!(app.state.can_redo());
        // A lane out of view is scrolled to, also when only its top is visible.
        for _ in 0..30 {
            app.timeline_command(TimelineCommand::AddLane(TrackKind::Audio));
        }
        let last = app.state.project.tracks.last().unwrap().id;
        app.state.set_active_lane(last);
        for lane in [last, id] {
            app.timeline_command(TimelineCommand::RenameLane(Some(lane)));
            frame(&mut app, &ctx, vec![]);
            type_name(&mut app, "Far away", enter());
            assert_eq!(app.state.project.track(lane).unwrap().name, "Far away");
        }
        // A lane that is deleted meanwhile ends the edit.
        app.timeline_command(TimelineCommand::RenameLane(Some(id)));
        frame(&mut app, &ctx, vec![]);
        app.timeline_command(TimelineCommand::RemoveLane(id));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert!(app.lane_rename.is_none());
    }

    #[test]
    fn arrows_of_a_partly_visible_lane_work() {
        let (ctx, mut app) = app_with_project();
        for _ in 0..30 {
            app.timeline_command(TimelineCommand::AddLane(TrackKind::Audio));
        }
        frame(&mut app, &ctx, vec![]);
        let mute_works = |app: &mut FrameworkApp, row: usize| {
            let (id, header) = app.lane_rects[row];
            let before = app.state.project.track(id).unwrap().muted;
            let (mute, _) = FrameworkApp::lane_buttons(header);
            frame(app, &ctx, click(mute.center()));
            app.state.project.track(id).unwrap().muted != before
        };
        let first = app.state.project.lanes_of(TrackKind::Video).len() + 1;
        let row = (first..app.lane_rects.len())
            .find(|&row| !mute_works(&mut app, row))
            .unwrap();
        let mut partly = 0;
        for scroll in 0..TRACK_HEIGHT as usize {
            app.lane_scroll = scroll as f32;
            frame(&mut app, &ctx, vec![]);
            let (id, header) = app.lane_rects[row];
            let (up, _) = FrameworkApp::lane_arrows(header);
            frame(&mut app, &ctx, click(up.center()));
            frame(&mut app, &ctx, vec![]);
            let moved = app.lane_rects[row - 1].0 == id;
            partly += usize::from(moved && !mute_works(&mut app, row));
        }
        assert!(partly > 10, "{partly}");
    }

    #[test]
    fn the_wheel_zooms_around_the_pointer() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        app.state.zoom = 100.0;
        app.state.set_playhead(Time::from_seconds(1.0));
        let pos = pos2(600.0, 760.0);
        let x = pos.x - (app.lane_rects[0].1.left() + HEADER_WIDTH);
        let under = |app: &FrameworkApp| app.state.x_to_time(x).as_seconds();
        let wheel = |app: &mut FrameworkApp, delta: f32| {
            let event = Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, delta),
                modifiers: Modifiers::COMMAND,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            };
            frame(app, &ctx, vec![Event::PointerMoved(pos), event]);
            for _ in 0..30 {
                frame(app, &ctx, vec![]);
            }
        };
        let start = under(&app);
        wheel(&mut app, 80.0);
        assert!(app.state.zoom > 120.0);
        assert!((under(&app) - start).abs() < 1e-3);
        // Zooming out runs into the start of the timeline; back in, the same
        // time is under the pointer again.
        wheel(&mut app, -200.0);
        assert_eq!(app.state.scroll, 0.0);
        assert!(under(&app) > start + 0.5);
        wheel(&mut app, 200.0);
        assert!((under(&app) - start).abs() < 1e-3, "{}", under(&app));
        // Moving the pointer away and back starts over from what is shown.
        wheel(&mut app, -200.0);
        let shown = under(&app);
        assert!(shown > start + 0.5);
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerMoved(pos + vec2(80.0, 0.0))],
        );
        wheel(&mut app, 100.0);
        assert!((under(&app) - shown).abs() < 1e-3);
        // After the view moved, the time that is under the pointer now counts.
        app.state.scroll += 1.0;
        let start = under(&app);
        wheel(&mut app, 40.0);
        assert!((under(&app) - start).abs() < 1e-3);
    }

    #[test]
    fn lanes_are_reordered_with_the_arrows_and_by_dragging() {
        let (ctx, mut app) = app_with_project();
        for _ in 0..2 {
            app.timeline_command(TimelineCommand::AddLane(TrackKind::Video));
        }
        frame(&mut app, &ctx, vec![]);
        let rows = |app: &FrameworkApp| app.lane_rects.iter().map(|l| l.0).collect::<Vec<_>>();
        let before = rows(&app);
        let (a, b, c) = (before[0], before[1], before[2]);
        let (_, down) = FrameworkApp::lane_arrows(app.lane_rects[0].1);
        frame(&mut app, &ctx, click(down.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(rows(&app)[..3], [b, a, c]);
        // The topmost lane has nowhere to go.
        let (up, _) = FrameworkApp::lane_arrows(app.lane_rects[0].1);
        frame(&mut app, &ctx, click(up.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(rows(&app)[..3], [b, a, c]);
        let (up, _) = FrameworkApp::lane_arrows(app.lane_rects[1].1);
        frame(&mut app, &ctx, click(up.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(rows(&app), before);
        // Only the handle drags; the name does not.
        let name = FrameworkApp::lane_name_rect(app.lane_rects[0].1).center();
        drag(&mut app, &ctx, name, name + vec2(0.0, 2.0 * TRACK_HEIGHT));
        assert_eq!(rows(&app), before);
        // The lane follows the pointer; it lands on the row it covers most.
        let grip = |app: &FrameworkApp, row: usize| {
            FrameworkApp::lane_grip(app.lane_rects[row].1).center()
        };
        let at = grip(&app, 0);
        let top = app.lane_rects[0].1.top();
        let undo = app.state.undo_depth();
        let press = |at| {
            vec![
                Event::PointerMoved(at),
                pointer(at, PointerButton::Primary, true),
            ]
        };
        frame(&mut app, &ctx, press(at));
        for (dy, to) in [(20.0, 0), (30.0, 1), (10.0, 0), (30.0, 1)] {
            let moved = vec![Event::PointerMoved(at + vec2(0.0, dy))];
            frame(&mut app, &ctx, moved);
            frame(&mut app, &ctx, vec![]);
            let drag = app.lane_drag.unwrap();
            assert_eq!((drag.top, drag.to), (top + dy, Some(to)), "{dy}");
            assert_eq!(drag.shift(1), -(to as f32));
            assert_eq!(rows(&app), before, "nothing moves before the drop");
        }
        // Escape cancels, also when the button is released later.
        let escape = vec![key(egui::Key::Escape, Modifiers::NONE)];
        frame(&mut app, &ctx, escape);
        assert!(app.lane_drag.is_none());
        let release = |at| vec![pointer(at, PointerButton::Primary, false)];
        frame(&mut app, &ctx, release(at + vec2(0.0, 30.0)));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(rows(&app), before);
        // So does dropping the lane outside the lanes.
        frame(&mut app, &ctx, press(at));
        let outside = pos2(at.x, 300.0);
        frame(&mut app, &ctx, vec![Event::PointerMoved(outside)]);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.lane_drag.unwrap().to, None);
        frame(&mut app, &ctx, release(outside));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(rows(&app), before);
        assert_eq!(app.state.undo_depth(), undo);
        // Dragging onto the audio lanes stops at the last video lane.
        let (from, to) = (grip(&app, 0), grip(&app, before.len() - 1));
        drag(&mut app, &ctx, from, to);
        frame(&mut app, &ctx, vec![]);
        let video = app.state.project.lanes_of(TrackKind::Video).len();
        assert_eq!(rows(&app)[video - 1], a);
        assert_eq!(rows(&app)[..2], [b, c]);
        assert_eq!(app.state.undo_depth(), undo + 1, "one undo step");
        assert!(app.lane_drag.is_none());
        let (from, to) = (grip(&app, video - 1), grip(&app, 0));
        drag(&mut app, &ctx, from, to);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(rows(&app), before);
    }

    #[test]
    fn dragging_a_lane_to_the_edge_scrolls_the_lanes() {
        let (ctx, mut app) = app_with_project();
        for _ in 0..30 {
            app.timeline_command(TimelineCommand::AddLane(TrackKind::Audio));
        }
        frame(&mut app, &ctx, vec![]);
        let video = app.state.project.lanes_of(TrackKind::Video).len();
        let (id, header) = app.lane_rects[video];
        let at = FrameworkApp::lane_grip(header).center();
        let bottom = pos2(at.x, app.timeline_rect.bottom() - 5.0);
        // Pressing the handle at the edge without moving changes nothing.
        let edge = app
            .lane_rects
            .iter()
            .map(|(_, r)| FrameworkApp::lane_grip(*r))
            .find(|r| r.y_range().contains(bottom.y))
            .unwrap();
        let still = pos2(edge.center().x, bottom.y);
        let before: Vec<_> = app.lane_rects.iter().map(|(id, _)| *id).collect();
        let press = vec![
            Event::PointerMoved(still),
            pointer(still, PointerButton::Primary, true),
        ];
        frame(&mut app, &ctx, press);
        for _ in 0..100 {
            frame(&mut app, &ctx, vec![]);
        }
        assert!(app.lane_drag.is_some());
        assert_eq!(app.lane_scroll, 0.0);
        let release = pointer(still, PointerButton::Primary, false);
        frame(&mut app, &ctx, vec![release]);
        frame(&mut app, &ctx, vec![]);
        let after: Vec<_> = app.lane_rects.iter().map(|(id, _)| *id).collect();
        assert_eq!(after, before);
        let press = vec![
            Event::PointerMoved(at),
            pointer(at, PointerButton::Primary, true),
        ];
        frame(&mut app, &ctx, press);
        frame(&mut app, &ctx, vec![Event::PointerMoved(bottom)]);
        for _ in 0..400 {
            frame(&mut app, &ctx, vec![]);
        }
        // It stops at the last lane.
        let last = app.lane_rects.last().unwrap().1;
        assert!((last.bottom() - app.timeline_rect.bottom()).abs() < 0.5);
        let release = pointer(bottom, PointerButton::Primary, false);
        frame(&mut app, &ctx, vec![release]);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.lane_rects.last().unwrap().0, id);
        // And back up, to the first audio lane rather than the video lanes.
        let scrolled = app.lane_scroll;
        let at = FrameworkApp::lane_grip(app.lane_rects.last().unwrap().1).center();
        let top = pos2(at.x, app.timeline_rect.top() + RULER_HEIGHT + 5.0);
        let press = vec![
            Event::PointerMoved(at),
            pointer(at, PointerButton::Primary, true),
        ];
        frame(&mut app, &ctx, press);
        frame(&mut app, &ctx, vec![Event::PointerMoved(top)]);
        for _ in 0..400 {
            frame(&mut app, &ctx, vec![]);
        }
        assert!(app.lane_scroll < scrolled);
        let release = pointer(top, PointerButton::Primary, false);
        frame(&mut app, &ctx, vec![release]);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.lane_rects[video].0, id);
    }

    #[test]
    fn the_preset_browser_grows_with_its_window() {
        let (ctx, mut app) = app_with_project();
        app.project_settings_window = true;
        for _ in 0..3 {
            frame(&mut app, &ctx, vec![]);
        }
        let browse = app.settings_buttons[0].unwrap();
        frame(&mut app, &ctx, click(browse.center()));
        for _ in 0..4 {
            frame(&mut app, &ctx, vec![]);
        }
        let apply = app.format_browser.button_rect(1).unwrap();
        let size = |app: &FrameworkApp| {
            let first = app.format_browser.tile_rect(0).unwrap();
            let last = app.format_browser.button_rect(1).unwrap();
            (last.right() - first.left(), last.bottom() - first.top())
        };
        let before = size(&app);
        // Dragging the bottom right corner of the window makes it larger.
        let corner = apply.right_bottom() + vec2(10.0, 12.0);
        let to = corner + vec2(120.0, 90.0);
        let mut events = click(corner);
        events.truncate(2);
        events.push(Event::PointerMoved(corner));
        frame(&mut app, &ctx, events);
        frame(&mut app, &ctx, vec![Event::PointerMoved(to)]);
        frame(&mut app, &ctx, vec![Event::PointerMoved(to)]);
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerButton {
                pos: to,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        for _ in 0..3 {
            frame(&mut app, &ctx, vec![]);
        }
        let after = size(&app);
        assert!(
            (after.0 - before.0 - 120.0).abs() < 2.0 && (after.1 - before.1 - 90.0).abs() < 2.0,
            "the list takes the room the window gains: {before:?} {after:?}"
        );
        // Collapsing the browser gives the room back, whatever the window was dragged to.
        let width = |ctx: &egui::Context| {
            #[allow(deprecated)]
            ctx.memory(|m| {
                m.areas()
                    .visible_layer_ids()
                    .into_iter()
                    .filter(|l| l.order == egui::Order::Middle)
                    .filter_map(|l| m.area_rect(l.id))
                    .map(|r| r.width())
                    .fold(0.0, f32::max)
            })
        };
        let wide = width(&ctx);
        let browse = app.settings_buttons[0].unwrap();
        frame(&mut app, &ctx, click(browse.center()));
        for _ in 0..4 {
            frame(&mut app, &ctx, vec![]);
        }
        assert!(!app.format_browser.open);
        assert!(width(&ctx) < wide - 600.0, "{} {wide}", width(&ctx));
    }

    #[test]
    fn the_windows_start_small_and_grow_with_their_browser() {
        let width = |ctx: &egui::Context| {
            #[allow(deprecated)]
            ctx.memory(|m| {
                m.areas()
                    .visible_layer_ids()
                    .into_iter()
                    .filter(|l| l.order == egui::Order::Middle)
                    .filter_map(|l| m.area_rect(l.id))
                    .map(|r| r.width())
                    .fold(0.0, f32::max)
            })
        };
        for export in [false, true] {
            let (ctx, mut app) = app_with_project();
            app.project_settings_window = !export;
            app.export_window = export;
            for _ in 0..6 {
                frame(&mut app, &ctx, vec![]);
            }
            let small = width(&ctx);
            assert!(small < 600.0, "export {export}: {small}");
            let toggle = if export {
                app.export_buttons[0]
            } else {
                app.settings_buttons[0]
            }
            .unwrap();
            frame(&mut app, &ctx, click(toggle.center()));
            for _ in 0..6 {
                frame(&mut app, &ctx, vec![]);
            }
            let wide = width(&ctx);
            assert!(wide > small + 600.0, "export {export}: expands to {wide}");
            frame(&mut app, &ctx, click(toggle.center()));
            for _ in 0..6 {
                frame(&mut app, &ctx, vec![]);
            }
            let back = width(&ctx);
            assert!(
                (back - small).abs() < 1.0,
                "export {export}: {back} {small}"
            );
        }
    }

    #[test]
    fn the_format_browser_and_swap_button_set_the_picture() {
        let (ctx, mut app) = app_with_project();
        app.menu_action(crate::menu::MenuAction::ProjectSettings);
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let [Some(browse), Some(swap)] = app.settings_buttons else {
            panic!("buttons drawn");
        };
        // Swapping turns 16:9 into 9:16 and the export follows.
        frame(&mut app, &ctx, click(swap.center()));
        let s = &app.state.project.settings;
        assert_eq!((s.width, s.height), (1080, 1920));
        assert_eq!(app.state.selected_profile().id, "vertical-1080p30");
        assert!(app.state.dirty);
        let at = app.settings_buttons[1].unwrap().center();
        frame(&mut app, &ctx, click(at));
        assert_eq!(app.state.project.settings.aspect(), (16, 9));
        // A custom size can be swapped, too.
        app.state
            .change_settings(|s| (s.width, s.height) = (1000, 600));
        frame(&mut app, &ctx, vec![]);
        let at = app.settings_buttons[1].unwrap().center();
        frame(&mut app, &ctx, click(at));
        let s = &app.state.project.settings;
        assert_eq!((s.width, s.height), (600, 1000));
        app.state.change_settings(|s| s.set_aspect(16, 9));

        // The browser expands to the right of the window and applies a preset
        // to the project, which keeps its preview settings.
        app.state.change_settings(|s| s.preview.max_fps = Some(15));
        assert!(!app.format_browser.open);
        frame(&mut app, &ctx, click(browse.center()));
        assert!(app.format_browser.open);
        for _ in 0..6 {
            frame(&mut app, &ctx, vec![]);
        }
        let vertical = app
            .state
            .profiles
            .iter()
            .position(|p| p.id == "vertical-720p30")
            .unwrap();
        app.format_browser.filter.orientation = Some(crate::presets::Orientation::Portrait);
        app.format_browser.filter.query = "720".into();
        for _ in 0..3 {
            frame(&mut app, &ctx, vec![]);
        }
        let tile = app.format_browser.tile_rect(vertical).expect("tile shown");
        assert!(tile.left() > browse.right(), "the browser is to the right");
        frame(&mut app, &ctx, click(tile.center()));
        assert_eq!(app.format_browser.selected, Some(vertical));
        // Apply sets the preset, closes the browser and stays set (the window
        // must not write its earlier values back over it).
        frame(&mut app, &ctx, vec![]);
        let apply = app.format_browser.button_rect(1).expect("apply drawn");
        frame(&mut app, &ctx, click(apply.center()));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert!(!app.format_browser.open, "Apply closes the browser");
        let s = &app.state.project.settings;
        assert_eq!((s.width, s.height), (720, 1280));
        assert_eq!(s.preview.max_fps, Some(15));
        assert!(!app.preset_browser.open, "the export has its own browser");
        assert_eq!(app.state.selected_profile().id, "vertical-720p30");

        // Presets are saved and deleted from the same panel.
        let browse = app.settings_buttons[0].unwrap();
        frame(&mut app, &ctx, click(browse.center()));
        for _ in 0..3 {
            frame(&mut app, &ctx, vec![]);
        }
        assert!(app.format_browser.open);
        let builtin = app.state.builtin_presets();
        assert!(app.state.user_presets().is_empty());
        app.format_browser.new_name = "Reel".into();
        frame(&mut app, &ctx, vec![]);
        let save = app.format_browser.button_rect(0).expect("save drawn");
        frame(&mut app, &ctx, click(save.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.user_presets().len(), 1);
        assert_eq!(app.state.user_presets()[0].video.width, 720);
        assert_eq!(app.format_browser.selected, Some(builtin));
        assert!(app.format_browser.new_name.is_empty());
        let delete = app.format_browser.button_rect(2).expect("delete drawn");
        frame(&mut app, &ctx, click(delete.center()));
        frame(&mut app, &ctx, vec![]);
        assert!(app.state.user_presets().is_empty());
        assert_eq!(app.format_browser.selected, None);
        // A built-in preset cannot be deleted: the button does nothing.
        app.format_browser.selected = Some(0);
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let before = app.state.profiles.len();
        let delete = app.format_browser.button_rect(2).unwrap();
        frame(&mut app, &ctx, click(delete.center()));
        assert_eq!(app.state.profiles.len(), before);
        // Collapsing it again.
        frame(&mut app, &ctx, click(browse.center()));
        assert!(!app.format_browser.open);
    }

    #[test]
    fn the_export_window_expands_the_same_browser() {
        let (ctx, mut app) = app_with_project();
        app.export_window = true;
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let button = app.export_buttons[0].expect("button drawn");
        assert!(!app.preset_browser.open && !app.format_browser.open);
        frame(&mut app, &ctx, click(button.center()));
        assert!(app.preset_browser.open);
        assert!(!app.format_browser.open);
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let tile = app.preset_browser.tile_rect(0).expect("tile shown");
        assert!(tile.left() > button.right());
        // A preset saved in either browser is listed in both, and deleting it
        // keeps both highlights on the right preset.
        let builtin = app.state.builtin_presets();
        app.browser_action(crate::presets::BrowserAction::Save("Mine".into()), true);
        assert_eq!(app.format_browser.selected, Some(builtin));
        app.preset_browser.selected = Some(builtin + 1);
        app.browser_action(crate::presets::BrowserAction::Delete(builtin), false);
        assert_eq!(app.format_browser.selected, None);
        assert_eq!(app.preset_browser.selected, Some(builtin));
    }

    #[test]
    fn the_export_dialog_shows_the_picture_and_opens_the_project_settings() {
        let (ctx, mut app) = app_with_project();
        app.state.change_settings(|s| s.set_aspect(1, 1));
        assert_eq!(
            encodable_size(&framework_core::ProjectSettings {
                width: 1001,
                height: 1,
                ..Default::default()
            }),
            (1000, 2)
        );
        app.export_window = true;
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let button = app.export_picture_button.unwrap();
        assert!(!app.project_settings_window);
        frame(&mut app, &ctx, click(button.center()));
        assert!(app.project_settings_window);
        // The export always has the project's picture format, whatever preset
        // is chosen, because choosing one sets the project's.
        let before = app.state.project.settings.clone();
        app.state.choose_profile(1);
        let v = &app.state.selected_profile().video;
        let s = &app.state.project.settings;
        assert_eq!(
            (v.width, v.height, v.frame_rate),
            (s.width, s.height, s.frame_rate)
        );
        assert_ne!(*s, before);
        assert_eq!(encodable(app.state.selected_profile()).video.width, s.width);
    }

    #[test]
    fn frame_rates_become_exact_rationals() {
        use framework_core::Rational;
        assert_eq!(rate_from_fps(25.0), Rational::new(25, 1));
        assert_eq!(rate_from_fps(29.97), Rational::new(30000, 1001));
        assert_eq!(rate_from_fps(23.976), Rational::new(24000, 1001));
        assert_eq!(rate_from_fps(59.94), Rational::new(60000, 1001));
        assert_eq!(rate_from_fps(12.5), Rational::new(12500, 1000));
    }

    #[test]
    fn save_dialog_never_replaces_an_unconfirmed_project() {
        let dir = std::env::temp_dir().join(format!("framework-target-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let existing = dir.join("taken.fwk");
        std::fs::write(&existing, b"x").unwrap();
        assert!(project_save_target(&dir.join("taken")).is_err());
        assert_eq!(project_save_target(&existing).unwrap(), existing);
        assert_eq!(
            project_save_target(&dir.join("new")).unwrap(),
            dir.join("new.fwk")
        );
    }

    #[test]
    fn project_extension_is_appended() {
        use std::path::Path;
        assert_eq!(
            with_project_extension(Path::new("a/b")),
            Path::new("a/b.fwk")
        );
        assert_eq!(
            with_project_extension(Path::new("a/b.fwk")),
            Path::new("a/b.fwk")
        );
        assert_eq!(
            with_project_extension(Path::new("a/b.FWK")),
            Path::new("a/b.FWK")
        );
        assert_eq!(
            with_project_extension(Path::new("b.json")),
            Path::new("b.json.fwk")
        );
    }

    #[test]
    fn canvas_handles_select_move_and_rotate() {
        let (ctx, mut app) = app_with_project();
        let video = app.state.project.tracks[0].clips[0].id;
        for _ in 0..300 {
            frame(&mut app, &ctx, vec![]);
            if app.preview_layers.iter().any(|b| b.clip == video) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        frame(&mut app, &ctx, vec![]);
        let (view, _) = app.preview_view.expect("preview drawn");
        let transform = |app: &FrameworkApp| app.state.project.clip(video).unwrap().transform;
        // Clicking the picture selects its clip.
        app.state.selected_clips.clear();
        frame(&mut app, &ctx, click(view.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.selected_clips, vec![video]);
        // The inspector opened, so the preview moved.
        frame(&mut app, &ctx, vec![]);
        let (view, area) = app.preview_view.expect("preview drawn");
        // Dragging inside moves it, as one undo step.
        drag(
            &mut app,
            &ctx,
            view.center(),
            view.center() + vec2(20.0, 0.0),
        );
        let t = transform(&app);
        assert!(t.x > 0.0 && t.y.abs() < 1e-6, "{t:?}");
        assert!(app.state.undo());
        assert!(transform(&app).is_identity());
        // Dragging the rotation handle 45 degrees around the centre turns it by 45 degrees.
        let (_, o) = app
            .outlines(view, area)
            .into_iter()
            .find(|(c, _)| *c == video)
            .unwrap();
        let (h, c) = (o.rotate_handle(), o.centre);
        let (s, k) = std::f32::consts::FRAC_PI_4.sin_cos();
        let v = h - c;
        let to = c + vec2(v.x * k - v.y * s, v.x * s + v.y * k);
        drag(&mut app, &ctx, h, to);
        let r = transform(&app).rotation;
        assert!((r - 45.0).abs() < 2.0, "{r}");
        // A cropped edge is as good as empty.
        app.state.update_transforms(&[video], |t| t.rotation = 0.0);
        app.state
            .set_value(&[video], framework_core::Param::CropLeft, 0.5);
        frame(&mut app, &ctx, vec![]);
        let (view, _) = app.preview_view.expect("preview drawn");
        let left = view.left_center() + vec2(view.width() * 0.25, 0.0);
        frame(&mut app, &ctx, click(left));
        frame(&mut app, &ctx, vec![]);
        assert!(app.state.selected_clips.is_empty());
        app.state.selected_clips = vec![video];
        frame(&mut app, &ctx, vec![]);
        // Clicking next to a small picture clears the selection.
        app.state.update_transforms(&[video], |t| {
            *t = framework_core::Transform {
                scale: 0.1,
                ..Default::default()
            }
        });
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, click(view.min + vec2(4.0, 4.0)));
        frame(&mut app, &ctx, vec![]);
        assert!(app.state.selected_clips.is_empty());
    }

    #[test]
    fn renders_all_panels_and_receives_preview() {
        let (ctx, mut app) = app_with_project();
        app.state.selected_clips = vec![app.state.project.tracks[0].clips[0].id];
        for _ in 0..200 {
            frame(&mut app, &ctx, vec![]);
            if app.preview_texture.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app.preview_texture.is_some());
        // A second preview result updates the existing texture.
        app.state.set_playhead(Time::from_seconds(3.0));
        for _ in 0..100 {
            frame(&mut app, &ctx, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for tab in [
            BrowserTab::Effects,
            BrowserTab::Generators,
            BrowserTab::Media,
        ] {
            app.browser_tab = tab;
            frame(&mut app, &ctx, vec![]);
        }
        // Zoomed far out and scrolled: ruler/clip culling paths.
        app.state.zoom = 2.0;
        app.state.scroll = 0.5;
        frame(&mut app, &ctx, vec![]);
    }

    #[test]
    fn keyboard_shortcuts_move_playhead() {
        let (ctx, mut app) = app_with_project();
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::ArrowRight, Modifiers::NONE)],
        );
        assert_eq!(
            app.state.playhead,
            Time::from_frames(1, app.state.project.settings.frame_rate)
        );
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::ArrowRight, Modifiers::NONE)],
        );
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::ArrowLeft, Modifiers::NONE)],
        );
        assert_eq!(
            app.state.playhead,
            Time::from_frames(1, app.state.project.settings.frame_rate)
        );
        frame(&mut app, &ctx, vec![key(egui::Key::Home, Modifiers::NONE)]);
        assert_eq!(app.state.playhead, Time::ZERO);
        frame(&mut app, &ctx, vec![key(egui::Key::S, Modifiers::COMMAND)]);
        assert!(
            app.state.status.starts_with("Saved"),
            "{}",
            app.state.status
        );
        frame(&mut app, &ctx, vec![key(egui::Key::I, Modifiers::COMMAND)]);
        assert_eq!(app.state.status, "Imported 0 file(s)");
        app.state.dirty = true;
        frame(&mut app, &ctx, vec![key(egui::Key::O, Modifiers::COMMAND)]);
        assert_eq!(app.pending, Some(UiAction::Open));
    }

    #[test]
    fn timeline_click_scroll_and_zoom() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        // Click inside the timeline, right of the track headers.
        frame(&mut app, &ctx, click(pos2(600.0, 760.0)));
        assert!(app.state.playhead > Time::ZERO);
        let zoom = app.state.zoom;
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerMoved(pos2(600.0, 760.0)), Event::Zoom(2.0)],
        );
        assert!(app.state.zoom > zoom);
        frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(pos2(600.0, 760.0)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(-400.0, 0.0),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                },
            ],
        );
        for _ in 0..30 {
            frame(
                &mut app,
                &ctx,
                vec![Event::PointerMoved(pos2(600.0, 760.0))],
            );
        }
        assert!(app.state.scroll > 0.0);
    }

    #[test]
    fn actions_open_save_export() {
        let (ctx, mut app) = app_with_project();
        let dir = app
            .state
            .project_path
            .clone()
            .unwrap()
            .parent()
            .unwrap()
            .to_owned();
        let path = dir.join("saved.fwk");
        assert!(app.state.save_to(&path, SaveMode::Reference));
        frame(&mut app, &ctx, vec![]);
        for action in [
            UiAction::Save,
            UiAction::SaveAs,
            UiAction::Open,
            UiAction::Import,
            UiAction::ChooseExportPath,
        ] {
            app.perform(action, &ctx);
        }
        assert!(app.open_project(&path));
        assert!(!app.open_project(&dir.join("missing.json")));

        app.export_window = true;
        frame(&mut app, &ctx, vec![]);
        app.perform(UiAction::StartExport, &ctx);
        // A second start while running is ignored.
        app.perform(UiAction::StartExport, &ctx);
        frame(&mut app, &ctx, vec![]);
        while app.export_job().is_some_and(ExportJob::is_running) {
            frame(&mut app, &ctx, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(matches!(
            app.export_job().unwrap().state(),
            ExportState::Done(_)
        ));
        frame(&mut app, &ctx, vec![]);

        // Failure is shown in the dialog.
        app.state.export_path = "/no/such/dir/x.mp4".into();
        app.perform(UiAction::StartExport, &ctx);
        while app.export_job().is_some_and(ExportJob::is_running) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        frame(&mut app, &ctx, vec![]);
        assert!(matches!(
            app.export_job().unwrap().state(),
            ExportState::Failed(_)
        ));

        // Cancel a running export.
        app.state.export_path = dir.join("cancel.mp4").to_string_lossy().into_owned();
        app.perform(UiAction::StartExport, &ctx);
        frame(&mut app, &ctx, vec![]);
        app.perform(UiAction::CancelExport, &ctx);
        while app.export_job().is_some_and(ExportJob::is_running) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        app.state.dirty = false;
        app.perform(UiAction::New, &ctx);
        assert!(app.state.project.media.is_empty());
        app.perform(UiAction::CancelExport, &ctx);
    }

    #[test]
    fn preview_keeps_aspect_ratio() {
        let hd = vec2(960.0, 540.0);
        let close = |a: Vec2, b: Vec2| (a - b).length() < 1e-3;
        assert!(close(
            fit_aspect(vec2(1000.0, 1000.0), hd),
            vec2(1000.0, 562.5)
        ));
        assert!(close(
            fit_aspect(vec2(400.0, 100.0), hd),
            vec2(100.0 * 16.0 / 9.0, 100.0)
        ));
        assert_eq!(fit_aspect(vec2(0.0, 100.0), hd), Vec2::ZERO);
        assert_eq!(fit_aspect(vec2(100.0, 100.0), Vec2::ZERO), Vec2::ZERO);
    }

    #[test]
    fn unsaved_changes_prompt_before_discarding() {
        let (ctx, mut app) = app_with_project();
        app.state.dirty = true;

        app.perform(UiAction::New, &ctx);
        assert_eq!(app.pending, Some(UiAction::New));
        assert!(!app.state.project.media.is_empty());
        frame(&mut app, &ctx, vec![]);
        app.perform(UiAction::CancelPending, &ctx);
        assert_eq!(app.pending, None);
        assert!(!app.state.project.media.is_empty());

        app.perform(UiAction::New, &ctx);
        app.perform(UiAction::DiscardChanges, &ctx);
        assert_eq!(app.pending, None);
        assert!(app.state.project.media.is_empty());

        // Save & continue writes the project before running the action.
        let (ctx, mut app) = app_with_project();
        let path = app.state.project_path.clone().unwrap();
        app.state.dirty = true;
        app.perform(UiAction::Open, &ctx);
        assert_eq!(app.pending, Some(UiAction::Open));
        app.perform(UiAction::SaveAndContinue, &ctx);
        assert!(path.exists());
        assert_eq!(app.pending, None);
        assert!(!app.state.dirty);

        // Closing the window with edits asks first; without edits it closes.
        app.state.dirty = true;
        let mut raw = input(vec![]);
        raw.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                events: vec![egui::ViewportEvent::Close],
                ..Default::default()
            },
        );
        let mut out = ctx.run_ui(raw, |ui| {
            app.ui(ui);
            app.handle_close_request(ui.ctx());
        });
        out.textures_delta.clear();
        assert_eq!(app.pending, Some(UiAction::Quit));
        app.perform(UiAction::DiscardChanges, &ctx);
        assert_eq!(app.pending, None);
        app.perform(UiAction::DiscardChanges, &ctx);
    }

    #[test]
    fn preview_errors_are_reported() {
        let (ctx, mut app) = app_with_project();
        app.state.project.media[0].path = "/nope.mp4".into();
        app.touch();
        for _ in 0..200 {
            frame(&mut app, &ctx, vec![]);
            if app.state.status.starts_with("Preview error") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app.state.status.starts_with("Preview error"));
    }

    #[test]
    fn peaks_of_a_part() {
        let peaks = [0.1, 0.9, 0.2, 0.3];
        assert_eq!(peak_between(&peaks, 2.0, 0.0, 0.5), 0.1);
        assert_eq!(peak_between(&peaks, 2.0, 0.0, 2.0), 0.9);
        assert_eq!(peak_between(&peaks, 2.0, 1.1, 1.2), 0.2);
        assert_eq!(peak_between(&peaks, 2.0, 1.6, 9.0), 0.3);
        assert_eq!(peak_between(&peaks, 2.0, 3.0, 4.0), 0.0);
        assert_eq!(peak_between(&[], 2.0, 0.0, 1.0), 0.0);
    }

    /// Heights of the waveform bars drawn for a clip on the timeline.
    fn waveform_bars(app: &mut FrameworkApp, ctx: &egui::Context, clip: ClipId) -> Vec<f32> {
        let mut out = ctx.run_ui(input(vec![]), |ui| app.ui(ui));
        out.textures_delta.clear();
        let shapes = out.shapes;
        let (track, index) = app.state.project.locate(clip).unwrap();
        let track = &app.state.project.tracks[track];
        let lane = app.lane_rects.iter().find(|(id, _)| *id == track.id);
        let r = app
            .clip_rect(app.timeline_rect, lane.unwrap().1, &track.clips[index])
            .unwrap();
        let bars = shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.width == 1.2 && r.contains(points[0]) && r.contains(points[1]) =>
            {
                Some(points[1].y - points[0].y)
            }
            _ => None,
        });
        bars.collect()
    }

    #[test]
    fn timeline_waveforms_follow_the_volume() {
        let (ctx, mut app) = app_with_project();
        let wav = app.state.project.media[2].path.with_file_name("loud.wav");
        framework_media::synthetic::write_test_wav(&wav, 8000, 1, 1.0, 16_000).unwrap();
        let info = framework_media::probe(&wav).unwrap();
        let id = app.state.project.add_media(MediaAsset::new(wav, info));
        let lane = app.state.project.add_track(TrackKind::Audio);
        let clip = app.state.project.append_media(lane, id).unwrap();
        for _ in 0..2000 {
            frame(&mut app, &ctx, vec![]);
            if app.media_previews.waveform(id).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let full = waveform_bars(&mut app, &ctx, clip);
        assert!(full.len() > 10, "{}", full.len());
        let middle = |bars: &[f32]| bars[bars.len() / 2];
        assert!(middle(&full) > 5.0, "{full:?}");

        app.state.set_lane_volume(lane, -6.0);
        let lane_down = waveform_bars(&mut app, &ctx, clip);
        assert!((middle(&lane_down) / middle(&full) - 0.501).abs() < 0.01);
        app.state.set_clip_volume(&[clip], MIN_GAIN_DB);
        let silent = waveform_bars(&mut app, &ctx, clip);
        assert!(silent.iter().all(|h| *h <= 1.01), "{silent:?}");

        app.state.set_clip_volume(&[clip], 0.0);
        let (t, c) = app.state.project.locate(clip).unwrap();
        app.state.project.tracks[t].clips[c].fade_in = Time::from_seconds(1.0);
        let faded = waveform_bars(&mut app, &ctx, clip);
        assert!(faded[1] < 0.2 * faded[faded.len() - 1], "{faded:?}");
    }

    #[test]
    fn the_meter_shows_what_is_played() {
        let (ctx, mut app) = app_with_project();
        let engine = Arc::new(AudioEngine::new(8000));
        app.audio = Some(engine.clone());
        app.transport_action(Transport::toggle);
        let mut buf = vec![0.0; 80 * 2];
        for _ in 0..500 {
            engine.pull(&mut buf, 2);
            frame(&mut app, &ctx, vec![]);
            if app.meter.level().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(app.meter.level().is_some());
        app.transport_action(Transport::toggle);
        for _ in 0..500 {
            frame(&mut app, &ctx, vec![]);
        }
        assert_eq!(app.meter.level(), None);
    }

    #[test]
    fn media_pool_shows_previews() {
        let (ctx, mut app) = app_with_project();
        let mut gone = app.state.project.media[1].clone();
        gone.id = framework_core::MediaId::new();
        gone.path = "gone.png".into();
        app.state.project.add_media(gone);
        let media = app.state.project.media.clone();
        for _ in 0..2000 {
            frame(&mut app, &ctx, vec![]);
            let loading = |a| matches!(app.media_previews.get(a), MediaPreview::Loading);
            if !media.iter().any(loading) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let previews = &mut app.media_previews;
        assert!(matches!(previews.get(&media[0]), MediaPreview::Picture(_)));
        assert!(matches!(previews.get(&media[1]), MediaPreview::Picture(_)));
        assert!(matches!(previews.get(&media[2]), MediaPreview::Waveform(_)));
        assert!(matches!(previews.get(&media[3]), MediaPreview::Failed(_)));
        frame(&mut app, &ctx, vec![]);

        // Rows are selected with a click and added with a double-click.
        assert_eq!(app.media_rows.len(), 4);
        let (id, row) = app.media_rows[2];
        frame(&mut app, &ctx, click(row.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.selected_media, Some(id));
        let clips = |app: &FrameworkApp| -> usize {
            app.state.project.tracks.iter().map(|t| t.clips.len()).sum()
        };
        let before = clips(&app);
        frame(&mut app, &ctx, click(row.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(clips(&app), before + 1);
    }

    #[test]
    fn media_pool_add_to_timeline_button() {
        let (ctx, mut app) = app_with_project();
        app.state.selected_media = Some(app.state.project.media[0].id);
        let lanes = app.state.project.tracks.len();
        frame(&mut app, &ctx, vec![]);
        assert!(app.state.append_selected_media().is_some());
        app.touch();
        frame(&mut app, &ctx, vec![]);
        // V1 and A1 are in use: the video and its audio get new lanes.
        assert_eq!(app.state.project.tracks.len(), lanes + 2);
    }

    pub(super) fn press(app: &mut FrameworkApp, ctx: &egui::Context, k: egui::Key) {
        frame(app, ctx, vec![key(k, Modifiers::NONE)]);
    }

    #[test]
    fn space_plays_on_the_first_press_after_an_edit() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let clip = app.state.project.tracks[0].clips[0].id;
        let body = |app: &FrameworkApp| rect_of(app, clip).center();
        let edge = |app: &FrameworkApp| rect_of(app, clip).right_center() - vec2(2.0, 0.0);
        type Point<'a> = &'a dyn Fn(&FrameworkApp) -> egui::Pos2;
        let grabs: [(&str, Point); 2] = [("move", &body), ("trim", &edge)];
        for (edit, at) in grabs {
            // A value is being typed in the inspector ...
            let pos = body(&app);
            frame(&mut app, &ctx, click(pos));
            frame(&mut app, &ctx, vec![]);
            let field = app.inspector_controls[0].center();
            frame(&mut app, &ctx, click(field));
            frame(&mut app, &ctx, vec![]);
            assert!(ctx.text_edit_focused(), "{edit}");
            // ... when a clip is dragged in the timeline.
            let from = at(&app);
            drag(&mut app, &ctx, from, from + vec2(-12.0, 0.0));
            frame(&mut app, &ctx, vec![]);
            press(&mut app, &ctx, egui::Key::Space);
            assert!(app.transport.is_playing(), "{edit}");
            press(&mut app, &ctx, egui::Key::Space);
            assert!(!app.transport.is_playing(), "{edit}");
        }
    }

    #[test]
    fn a_typed_value_goes_to_the_clip_it_was_typed_for() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let video = app.state.project.tracks[0].clips[0].id;
        let image = image_clip(&app);
        let x = |app: &FrameworkApp, id| app.state.project.clip(id).unwrap().transform.x;
        for dragged in [false, true] {
            let pos = rect_of(&app, video).center();
            frame(&mut app, &ctx, click(pos));
            frame(&mut app, &ctx, vec![]);
            let field = app.inspector_controls[0].center();
            frame(&mut app, &ctx, click(field));
            frame(&mut app, &ctx, vec![]);
            let typed = if dragged { "20" } else { "10" };
            frame(&mut app, &ctx, vec![Event::Text(typed.into())]);
            let other = rect_of(&app, image).center();
            if dragged {
                drag(&mut app, &ctx, other, other + vec2(12.0, 0.0));
            } else {
                frame(&mut app, &ctx, click(other));
            }
            frame(&mut app, &ctx, vec![]);
            frame(&mut app, &ctx, vec![]);
            assert_eq!(
                (x(&app, video), x(&app, image)),
                (if dragged { 0.2 } else { 0.1 }, 0.0)
            );
        }
    }

    #[test]
    fn dragging_a_clip_keeps_values_the_inspector_shows_rounded() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let id = app.state.project.tracks[0].clips[0].id;
        let exact = framework_core::Transform {
            x: 0.123456,
            rotation: 12.3456,
            ..framework_core::Transform::IDENTITY
        };
        app.state.update_transforms(&[id], |t| *t = exact);
        let pos = rect_of(&app, id).center();
        frame(&mut app, &ctx, click(pos));
        frame(&mut app, &ctx, vec![]);
        for control in [0, 2] {
            let field = app.inspector_controls[control].center();
            frame(&mut app, &ctx, click(field));
            frame(&mut app, &ctx, vec![]);
            assert!(ctx.text_edit_focused(), "{control}");
            let steps = app.state.undo_depth();
            let start = app.state.project.clip(id).unwrap().start;
            let from = rect_of(&app, id).center();
            drag(&mut app, &ctx, from, from + vec2(20.0, 0.0));
            frame(&mut app, &ctx, vec![]);
            let clip = app.state.project.clip(id).unwrap();
            assert!(clip.start > start, "{control}");
            assert_eq!(clip.transform, exact, "{control}");
            assert_eq!(app.state.undo_depth(), steps + 1, "{control}");
        }
    }

    #[test]
    fn transport_shortcuts_play_and_shuttle() {
        let (ctx, mut app) = app_with_project();
        let end = app.state.project.duration();
        press(&mut app, &ctx, egui::Key::Space);
        assert!(app.transport.is_playing());
        std::thread::sleep(std::time::Duration::from_millis(30));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert!(app.state.playhead > Time::ZERO);
        press(&mut app, &ctx, egui::Key::K);
        assert!(!app.transport.is_playing());
        press(&mut app, &ctx, egui::Key::L);
        press(&mut app, &ctx, egui::Key::L);
        assert_eq!(app.transport.speed, 2.0);
        // Reverse from the start pauses at zero.
        press(&mut app, &ctx, egui::Key::Home);
        assert!(!app.transport.is_playing());
        press(&mut app, &ctx, egui::Key::J);
        std::thread::sleep(std::time::Duration::from_millis(5));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.playhead, Time::ZERO);
        assert!(!app.transport.is_playing());
        // Playing at the end starts over; fast playback stops at the end.
        press(&mut app, &ctx, egui::Key::End);
        assert_eq!(app.state.playhead, end);
        press(&mut app, &ctx, egui::Key::Space);
        assert_eq!(app.state.playhead, Time::ZERO);
        app.transport.speed = 1000.0;
        std::thread::sleep(std::time::Duration::from_millis(30));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.playhead, end);
        assert!(!app.transport.is_playing());
        // Up/Down jump between edit points.
        press(&mut app, &ctx, egui::Key::ArrowUp);
        assert!(app.state.playhead < end);
        let back = app.state.playhead;
        press(&mut app, &ctx, egui::Key::ArrowDown);
        assert!(app.state.playhead > back);
    }

    #[test]
    fn playback_follows_the_audio_clock() {
        let (ctx, mut app) = app_with_project();
        let engine = Arc::new(AudioEngine::new(8000));
        app.audio = Some(engine.clone());
        press(&mut app, &ctx, egui::Key::Space);
        let mut buf = vec![0.0; 800 * 2];
        for _ in 0..200 {
            engine.pull(&mut buf, 2);
            if engine.position() >= Some(Time::from_seconds(0.5)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        frame(&mut app, &ctx, vec![]);
        assert_eq!(Some(app.state.playhead), engine.position());
        // Edits while playing restart audio with the new project.
        app.touch();
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.audio_revision, app.project_revision);
        // Clicking the timeline while playing restarts audio at the new position.
        app.state.set_playhead(Time::from_seconds(2.0));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(engine.position(), Some(Time::from_seconds(2.0)));
        // Reaching the end through the audio clock stops playback.
        let end = app.state.project.duration();
        app.state.set_playhead(end - Time::from_seconds(0.01));
        frame(&mut app, &ctx, vec![]);
        for _ in 0..200 {
            engine.pull(&mut buf, 2);
            if engine.position() >= Some(end) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.playhead, end);
        assert!(!app.transport.is_playing());
        assert_eq!(engine.position(), None);
        // Audio errors are reported.
        app.state.project.media[2].path = "/missing.wav".into();
        app.state.set_playhead(Time::ZERO);
        press(&mut app, &ctx, egui::Key::Space);
        for _ in 0..200 {
            frame(&mut app, &ctx, vec![]);
            if app.state.status.starts_with("Audio error") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(
            app.state.status.starts_with("Audio error"),
            "{}",
            app.state.status
        );
    }

    #[test]
    fn stalled_audio_output_falls_back_to_the_wall_clock() {
        let (ctx, mut app) = app_with_project();
        app.audio = Some(Arc::new(AudioEngine::new(8000)));
        press(&mut app, &ctx, egui::Key::Space);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.playhead, Time::ZERO);
        std::thread::sleep(AUDIO_STALL + std::time::Duration::from_millis(50));
        frame(&mut app, &ctx, vec![]);
        assert!(app.audio.is_none());
        assert!(app.state.status.contains("without sound"));
        std::thread::sleep(std::time::Duration::from_millis(20));
        frame(&mut app, &ctx, vec![]);
        assert!(app.state.playhead > Time::ZERO);
    }

    #[test]
    fn transport_bar_and_preview_quality() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        app.state.change_settings(|s| {
            s.preview.scale = PreviewScale::Quarter;
            s.preview.max_fps = Some(10);
        });
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.preview_size, app.state.project.settings.preview_size());
        assert_eq!(app.preview_size, (480, 270));
        // Throttled preview requests while playing at 10 fps.
        app.transport_action(Transport::toggle);
        for _ in 0..5 {
            frame(&mut app, &ctx, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.transport.speed = 4.0;
        frame(&mut app, &ctx, vec![]);
        // Transport buttons: click each one in the bar under the preview.
        for x in (300..700).step_by(24) {
            frame(&mut app, &ctx, click(pos2(x as f32, 500.0)));
        }
        // Changed settings are unsaved changes: New asks first.
        assert!(app.state.dirty);
        app.perform(UiAction::New, &ctx);
        assert_eq!(app.pending, Some(UiAction::New));
        app.perform(UiAction::DiscardChanges, &ctx);
        assert!(!app.transport.is_playing());
    }

    fn pointer(pos: egui::Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    pub(super) fn drag(
        app: &mut FrameworkApp,
        ctx: &egui::Context,
        from: egui::Pos2,
        to: egui::Pos2,
    ) {
        frame(
            app,
            ctx,
            vec![
                Event::PointerMoved(from),
                pointer(from, PointerButton::Primary, true),
            ],
        );
        frame(
            app,
            ctx,
            vec![Event::PointerMoved(from + (to - from) * 0.5)],
        );
        frame(app, ctx, vec![Event::PointerMoved(to)]);
        frame(app, ctx, vec![pointer(to, PointerButton::Primary, false)]);
        frame(app, ctx, vec![]);
    }

    #[derive(Default)]
    struct MemoryStorage(std::collections::HashMap<String, String>);

    impl eframe::Storage for MemoryStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    fn rect_of(app: &FrameworkApp, id: ClipId) -> Rect {
        app.clip_rects.iter().find(|(c, _)| *c == id).unwrap().1
    }

    fn image_clip(app: &FrameworkApp) -> ClipId {
        app.state.project.tracks[0].clips[1].id
    }

    #[test]
    fn transitions_are_added_resized_edited_and_removed() {
        use framework_core::TransitionKind;
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let id = image_clip(&app);
        app.state.selected_clips = vec![id];
        frame(&mut app, &ctx, vec![key(egui::Key::T, Modifiers::COMMAND)]);
        let length = |app: &FrameworkApp| {
            let cut = app.state.project.tracks[0].cuts().next().unwrap();
            cut.end - cut.start
        };
        assert_eq!(app.state.selected_transition, Some(id));
        assert_eq!(
            app.state
                .project
                .clip(id)
                .unwrap()
                .transition_in
                .unwrap()
                .kind,
            TransitionKind::Dissolve
        );
        let before = length(&app);
        frame(&mut app, &ctx, vec![]);
        let r = rect_of(&app, id);
        // The box sits across the cut in the lower half of the clips.
        let grab = egui::pos2(r.left() + 10.0, r.bottom() - 4.0);
        app.state.selected_transition = None;
        frame(&mut app, &ctx, click(grab));
        assert_eq!(app.state.selected_transition, Some(id));
        assert!(app.state.selected_clips.is_empty());
        // 20 px towards the cut at 80 px/s takes 0.25 s off each side.
        drag(&mut app, &ctx, grab, grab - vec2(20.0, 0.0));
        let shrunk = length(&app);
        assert!(
            (before.as_seconds() - shrunk.as_seconds() - 0.5).abs() < 0.05,
            "{before:?} -> {shrunk:?}"
        );
        assert_eq!(app.state.status, "Changed transition");
        assert!(app.state.undo());
        assert_eq!(length(&app), before);
        // The inspector edits the selected transition.
        app.state.selected_transition = Some(id);
        frame(&mut app, &ctx, vec![]);
        app.timeline_command(TimelineCommand::AddTransition(4));
        assert!(matches!(
            app.state
                .project
                .clip(id)
                .unwrap()
                .transition_in
                .unwrap()
                .kind,
            TransitionKind::Shape { .. }
        ));
        frame(&mut app, &ctx, vec![]);
        assert!(!app.inspector_controls.is_empty());
        app.timeline_command(TimelineCommand::Delete);
        assert!(app.state.project.clip(id).unwrap().transition_in.is_none());
        assert!(app.state.project.clip(id).is_some());
        app.state.selected_clips = vec![id];
        app.timeline_command(TimelineCommand::AddTransition(99));
        assert!(app.state.project.clip(id).unwrap().transition_in.is_none());
        app.timeline_command(TimelineCommand::AddTransition(1));
        app.timeline_command(TimelineCommand::RemoveTransitions);
        assert!(app.state.project.clip(id).unwrap().transition_in.is_none());
    }

    #[test]
    fn the_default_transition_is_chosen_in_the_browser_and_used_by_cmd_t() {
        use framework_core::{Direction, TransitionKind};
        let (ctx, mut app) = app_with_project();
        app.browser_tab = BrowserTab::Effects;
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let id = image_clip(&app);
        let transition = |app: &FrameworkApp| app.state.project.clip(id).unwrap().transition_in;
        // Before anything is chosen, the shortcut adds a one second cross dissolve.
        app.state.selected_clips = vec![id];
        frame(&mut app, &ctx, vec![key(egui::Key::T, Modifiers::COMMAND)]);
        let t = transition(&app).unwrap();
        assert_eq!(
            (t.kind, t.duration),
            (TransitionKind::Dissolve, Transition::DEFAULT_DURATION)
        );
        assert!(app.state.undo());
        // Changing the default does not add a transition by itself.
        let push = Transition {
            kind: TransitionKind::Push {
                direction: Direction::Left,
            },
            duration: Time::from_seconds(0.5),
        };
        app.state.set_default_transition(push);
        frame(&mut app, &ctx, vec![]);
        assert!(transition(&app).is_none());
        frame(&mut app, &ctx, vec![key(egui::Key::T, Modifiers::COMMAND)]);
        assert_eq!(transition(&app), Some(push));
        // The menu entry does the same.
        assert!(app.state.undo());
        app.timeline_command(TimelineCommand::AddDefaultTransition);
        assert_eq!(transition(&app), Some(push));
        // It is saved with the other settings and restored on the next start.
        let mut storage = MemoryStorage::default();
        eframe::App::save(&mut app, &mut storage);
        let mut reopened = FrameworkApp::new(&ctx);
        assert_eq!(
            reopened.state.default_transition.kind,
            TransitionKind::Dissolve
        );
        reopened.load_settings(&storage);
        assert_eq!(reopened.state.default_transition, push);
        // Storage without it, or with an out-of-range length, is handled.
        storage.0.clear();
        reopened.load_settings(&storage);
        assert_eq!(reopened.state.default_transition, push);
        eframe::set_value(
            &mut storage,
            DEFAULT_TRANSITION_KEY,
            &Transition {
                kind: TransitionKind::Zoom,
                duration: Time::from_seconds(5000.0),
            },
        );
        reopened.load_settings(&storage);
        assert_eq!(
            reopened.state.default_transition.duration,
            Transition::MAX_DURATION
        );
    }

    #[test]
    fn the_default_transition_controls_edit_type_and_length() {
        let (ctx, mut app) = app_with_project();
        app.browser_tab = BrowserTab::Effects;
        for _ in 0..3 {
            frame(&mut app, &ctx, vec![]);
        }
        let rows = app.default_transition_controls.clone();
        assert_eq!(rows.len(), 2, "type picker and length");
        let before = app.state.default_transition;
        // The length is a drag value: dragging it right makes the default longer.
        let length = rows[1];
        drag(
            &mut app,
            &ctx,
            length.center(),
            length.center() + vec2(40.0, 0.0),
        );
        assert!(app.state.default_transition.duration > before.duration);
        assert_eq!(app.state.default_transition.kind, before.kind);
        // The picker opens a list of the transitions of the browser.
        frame(&mut app, &ctx, click(rows[0].center()));
        frame(&mut app, &ctx, vec![]);
        assert!(egui::Popup::is_any_open(&ctx));
        // Picking an entry makes it the default and closes the list.
        assert_eq!(
            app.default_transition_entries.len(),
            BROWSER_TRANSITIONS.len()
        );
        let entry = app.default_transition_entries[2];
        frame(&mut app, &ctx, click(entry.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.default_transition.kind, BROWSER_TRANSITIONS[2]);
        assert!(!egui::Popup::is_any_open(&ctx), "picking closes the list");
        assert!(!app.state.dirty, "a setting is not a project edit");
    }

    #[test]
    fn transitions_drop_onto_cuts_from_the_effects_browser() {
        let (ctx, mut app) = app_with_project();
        app.browser_tab = BrowserTab::Effects;
        frame(&mut app, &ctx, vec![]);
        let id = image_clip(&app);
        let r = rect_of(&app, id);
        let drop = |app: &mut FrameworkApp, at: egui::Pos2, i: usize| {
            frame(app, &ctx, vec![Event::PointerMoved(at)]);
            egui::DragAndDrop::set_payload(&ctx, TransitionPayload(i));
            frame(app, &ctx, vec![Event::PointerMoved(at)]);
            frame(app, &ctx, vec![pointer(at, PointerButton::Primary, false)]);
        };
        // Too far from the cut: nothing happens.
        drop(&mut app, egui::pos2(r.left() + 60.0, r.center().y), 8);
        assert!(app.state.project.clip(id).unwrap().transition_in.is_none());
        drop(&mut app, egui::pos2(r.left() + 10.0, r.center().y), 8);
        let kind = app
            .state
            .project
            .clip(id)
            .unwrap()
            .transition_in
            .unwrap()
            .kind;
        assert_eq!(kind, BROWSER_TRANSITIONS[8]);
        assert_eq!(kind.label(), "Star wipe");
        assert_eq!(app.state.selected_transition, Some(id));
        assert!(egui::DragAndDrop::payload::<TransitionPayload>(&ctx).is_none());
    }

    #[test]
    fn transition_previews_paint_every_kind() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(input(vec![]), |ui| {
            let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(96.0, 54.0));
            let painter = ui.painter_at(r);
            for kind in BROWSER_TRANSITIONS
                .iter()
                .chain(&[framework_core::TransitionKind::Dip { colour: [9, 9, 9] }])
            {
                for p in [0.0, 0.3, 0.7, 1.0] {
                    paint_transition_preview(&painter, r, kind, p);
                }
            }
        });
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty());
    }

    #[test]
    fn transition_inspector_types_and_parameters() {
        for (i, (_, kind)) in TRANSITION_TYPES.iter().enumerate() {
            assert_eq!(transition_type(kind), i);
        }
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let id = image_clip(&app);
        app.state.selected_clips = vec![id];
        for (i, kind) in BROWSER_TRANSITIONS.iter().enumerate() {
            app.timeline_command(TimelineCommand::AddTransition(i));
            assert_eq!(
                app.state
                    .project
                    .clip(id)
                    .unwrap()
                    .transition_in
                    .unwrap()
                    .kind,
                *kind
            );
            // Every parameter set renders in the inspector.
            frame(&mut app, &ctx, vec![]);
        }
        // An inspector edit is one undo step labelled as a transition change.
        app.state.begin_gesture();
        app.inspector_gesture = true;
        app.state
            .update_transition(id, |t| t.duration = Time::from_seconds(0.4));
        app.end_inspector_gesture();
        assert_eq!(app.state.status, "Changed transition");
        // A transition that no longer exists shows no inspector.
        app.state.project.set_transitions(&[id], None).unwrap();
        frame(&mut app, &ctx, vec![]);
    }

    #[test]
    fn clip_volume_is_edited_in_the_inspector() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let [video, image, sound] = [0, 1, 2].map(|media| {
            let media = app.state.project.media[media].id;
            let mut clips = app.state.project.tracks.iter().flat_map(|t| &t.clips);
            clips.find(|c| c.media == Some(media)).unwrap().id
        });
        app.state.selected_clips = vec![image];
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.volume_control, None, "pictures have no volume");
        let volume = |app: &FrameworkApp, id| app.state.project.clip(id).unwrap().gain_db;
        // The slider is shown for an audio clip alone and below the transform.
        for (selected, id) in [(vec![sound], sound), (vec![video, sound], video)] {
            app.state.selected_clips = selected.clone();
            frame(&mut app, &ctx, vec![]);
            frame(&mut app, &ctx, vec![]);
            assert_eq!(app.inspector_controls.is_empty(), id == sound);
            let steps = app.state.undo_depth();
            let before = volume(&app, id);
            let r = app.volume_control.unwrap();
            let from = r.left_center() + vec2(20.0, 0.0);
            let revision = app.project_revision;
            drag(&mut app, &ctx, from, from + vec2(15.0, 0.0));
            frame(&mut app, &ctx, vec![]);
            assert!(volume(&app, id) < 0.0 && volume(&app, id) != before);
            for other in &selected {
                assert_eq!(volume(&app, *other), volume(&app, id));
            }
            assert_eq!(app.project_revision, revision, "the picture is the same");
            assert_eq!(app.state.undo_depth(), steps + 1);
            assert_eq!(app.state.status, "Changed volume");
        }
        assert!(app.state.dirty);
    }

    #[test]
    fn lane_volume_is_dragged_and_typed_in_the_header() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let (id, header) = *app.lane_rects.last().unwrap();
        let volume = |app: &FrameworkApp| app.state.project.track(id).unwrap().gain_db;
        let field = FrameworkApp::lane_volume(header).center();
        drag(&mut app, &ctx, field, field - vec2(30.0, 0.0));
        frame(&mut app, &ctx, vec![]);
        assert!(volume(&app) < 0.0, "{}", volume(&app));
        assert_eq!(app.state.undo_depth(), 1);
        assert_eq!(app.state.status, "Changed lane volume");
        for (typed, db) in [("-12.5", -12.5), ("-inf", MIN_GAIN_DB), ("99", MAX_GAIN_DB)] {
            let steps = app.state.undo_depth();
            frame(&mut app, &ctx, click(field));
            frame(&mut app, &ctx, vec![]);
            assert!(ctx.text_edit_focused());
            frame(&mut app, &ctx, vec![Event::Text(typed.into())]);
            press(&mut app, &ctx, egui::Key::Enter);
            frame(&mut app, &ctx, vec![]);
            assert_eq!(volume(&app), db);
            assert_eq!(app.state.undo_depth(), steps + 1, "{typed}");
        }
        app.state.undo();
        assert_eq!(volume(&app), MIN_GAIN_DB);
        // Video lanes have no volume: their audio is on its own lane.
        let (video, header) = app.lane_rects[0];
        let at = FrameworkApp::lane_volume(header).center();
        drag(&mut app, &ctx, at, at - vec2(30.0, 0.0));
        assert_eq!(app.state.project.track(video).unwrap().gain_db, 0.0);
    }

    #[test]
    fn typed_volumes_are_read_with_and_without_unit() {
        assert_eq!(parse_volume("-6 dB", 0.0), Some(-6.0));
        assert_eq!(parse_volume("−∞", 0.0), Some(MIN_GAIN_DB));
        assert_eq!(parse_volume("-3.1", -3.14259), Some(-3.14259));
        assert_eq!(parse_volume("nan", 0.0), None);
        assert_eq!(parse_volume("loud", 0.0), None);
        assert_eq!(volume_text(-3.14259), "-3.1");
        assert_eq!(volume_text(MIN_GAIN_DB), "-∞");
    }

    #[test]
    fn inspector_edits_transforms_as_one_undo_step() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        assert!(app.inspector_controls.is_empty());
        let image = image_clip(&app);
        app.state.selected_clips = vec![image];
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.inspector_controls.len(), 6);
        let scale = app.inspector_controls[2].center();
        drag(&mut app, &ctx, scale, scale - vec2(40.0, 0.0));
        let t = app.state.project.clip(image).unwrap().transform;
        assert!(t.scale < 1.0 && t.x == 0.0, "{t:?}");
        assert!(app.state.undo());
        assert!(
            app.state
                .project
                .clip(image)
                .unwrap()
                .transform
                .is_identity()
        );
        assert!(!app.state.can_undo());

        app.state.update_transforms(&[image], |t| t.opacity = 0.25);
        frame(&mut app, &ctx, vec![]);
        let reset = app.inspector_controls[5].center();
        frame(&mut app, &ctx, click(reset));
        frame(&mut app, &ctx, vec![]);
        assert!(
            app.state
                .project
                .clip(image)
                .unwrap()
                .transform
                .is_identity()
        );
        assert!(app.state.can_undo());

        // Typing into the size fields, in percent and in pixels.
        let (ctx, mut app) = app_with_project();
        let image = image_clip(&app);
        app.state.project.settings.width = 1920;
        app.state.project.settings.height = 1080;
        app.state.selected_clips = vec![image];
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let set = |app: &mut FrameworkApp, height: bool, text: &str| {
            let r = if height {
                app.size_controls[3]
            } else {
                app.inspector_controls[2]
            };
            frame(app, &ctx, click(r.center()));
            frame(app, &ctx, vec![]);
            let select_all = key(egui::Key::A, Modifiers::COMMAND);
            frame(app, &ctx, vec![select_all, Event::Text(text.into())]);
            frame(app, &ctx, vec![key(egui::Key::Enter, Modifiers::NONE)]);
            frame(app, &ctx, vec![]);
            let t = app.state.project.clip(image).unwrap().transform;
            // The square image is 1080 × 1080 at scale 1.
            [t.scale, t.height_scale()].map(|s| (s * 1080.0).round())
        };
        assert_eq!(set(&mut app, false, "50"), [540.0, 540.0]);
        let (pixels, keep) = (app.size_controls[1], app.size_controls[2]);
        frame(&mut app, &ctx, click(pixels.center()));
        frame(&mut app, &ctx, vec![]);
        assert!(app.size_in_pixels);
        assert_eq!(set(&mut app, false, "300"), [300.0, 300.0]);
        assert_eq!(set(&mut app, true, "600"), [600.0, 600.0]);
        frame(&mut app, &ctx, click(keep.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(set(&mut app, false, "200"), [200.0, 600.0]);
        assert_eq!(set(&mut app, true, "100"), [200.0, 100.0]);
        // Locking again keeps the stretch.
        frame(&mut app, &ctx, click(keep.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(set(&mut app, true, "400"), [800.0, 400.0]);
        // Every edit was one undo step.
        for _ in 0..6 {
            assert!(app.state.undo());
        }
        assert!(!app.state.can_undo());

        // In pixels, clips of different shapes get the same width.
        let video = app.state.project.tracks[0].clips[0].id;
        app.state.selected_clips = vec![video, image];
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(set(&mut app, false, "480"), [480.0, 480.0]);
        let t = app.state.project.clip(video).unwrap().transform;
        assert_eq!((t.scale, t.aspect), (0.25, 1.0));
        // Also when the first one has it already, and beyond what it can take.
        app.state.update_transforms(&[image], |t| t.scale = 1.0);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(set(&mut app, false, "480"), [480.0, 480.0]);
        // An empty field is no size.
        app.state.update_transforms(&[image], |t| t.scale = 1.0);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(set(&mut app, false, " "), [1080.0, 1080.0]);
        app.state.selected_clips = vec![image, video];
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(set(&mut app, false, "5760"), [4320.0, 4320.0]);
        assert_eq!(app.state.project.clip(video).unwrap().transform.scale, 3.0);

        // A value that does not survive the round trip through percent is no edit.
        let (ctx, mut app) = app_with_project();
        let image = image_clip(&app);
        app.state.selected_clips = vec![image];
        app.state.update_transforms(&[image], |t| t.y = 0.07);
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert!(!app.inspector_gesture && !app.state.can_undo());
        assert_eq!(app.state.project.clip(image).unwrap().transform.y, 0.07);
    }

    #[test]
    fn clip_drags_keep_a_pending_inspector_edit() {
        let (ctx, mut app) = app_with_project();
        let image = image_clip(&app);
        frame(&mut app, &ctx, vec![]);
        // As if the scale was typed and the text field still has focus.
        app.state.selected_clips = vec![image];
        app.state.begin_gesture();
        app.state.update_transforms(&[image], |t| t.scale = 0.5);
        app.inspector_gesture = true;
        let from = rect_of(&app, image).center();
        drag(&mut app, &ctx, from, from + vec2(30.0, 0.0));
        let clip = app.state.project.clip(image).unwrap();
        assert_eq!(clip.transform.scale, 0.5);
        assert!(app.state.undo());
        assert_eq!(app.state.project.clip(image).unwrap().transform.scale, 0.5);
    }

    #[test]
    fn scrolling_during_a_drag_keeps_the_clip_under_the_pointer() {
        let (ctx, mut app) = app_with_project();
        app.snapping = false;
        frame(&mut app, &ctx, vec![]);
        let id = image_clip(&app);
        let start = app.state.project.clip(id).unwrap().start;
        let c = rect_of(&app, id).center();
        frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(c),
                pointer(c, PointerButton::Primary, true),
            ],
        );
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerMoved(c + vec2(20.0, 0.0))],
        );
        // The view scrolls 1 s to the right while the pointer returns.
        app.state.scroll += 1.0;
        frame(&mut app, &ctx, vec![Event::PointerMoved(c)]);
        frame(
            &mut app,
            &ctx,
            vec![pointer(c, PointerButton::Primary, false)],
        );
        let moved = app.state.project.clip(id).unwrap().start - start;
        assert!(
            (moved - Time::from_seconds(1.0)).flicks().abs() < Time::from_seconds(0.05).flicks()
        );
    }

    #[test]
    fn zooming_during_a_drag_does_not_move_the_clip() {
        let (ctx, mut app) = app_with_project();
        app.snapping = false;
        frame(&mut app, &ctx, vec![]);
        let id = image_clip(&app);
        let clip = app.state.project.clip(id).cloned().unwrap();
        let r = rect_of(&app, id);
        let left = r.left() - app.state.time_to_x(clip.start);
        let c = r.center();
        frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(c),
                pointer(c, PointerButton::Primary, true),
            ],
        );
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerMoved(c + vec2(20.0, 0.0))],
        );
        frame(&mut app, &ctx, vec![Event::PointerMoved(c)]);
        app.state.zoom_around(2.0, c.x - left);
        frame(&mut app, &ctx, vec![Event::PointerMoved(c)]);
        frame(
            &mut app,
            &ctx,
            vec![pointer(c, PointerButton::Primary, false)],
        );
        let moved = app.state.project.clip(id).unwrap().start - clip.start;
        assert!(
            moved.flicks().abs() < Time::from_seconds(0.05).flicks(),
            "{moved:?}"
        );
    }

    #[test]
    fn fade_handles_and_commands_set_fades() {
        let (ctx, mut app) = app_with_project();
        app.snapping = false;
        frame(&mut app, &ctx, vec![]);
        let id = image_clip(&app);
        let r = rect_of(&app, id);
        let span = (r.left(), r.right());
        let zoom = app.state.zoom;
        let [Some(fade_in), Some(fade_out)] =
            fade_handle_rects(r, span, (Time::ZERO, Time::ZERO), zoom)
        else {
            panic!("no fade handles");
        };
        // 40 px at 80 px per second is a 0.5 s fade, measured from the press.
        // Every selected clip gets it.
        let other = app
            .state
            .project
            .tracks
            .iter()
            .flat_map(|t| &t.clips)
            .map(|c| c.id)
            .find(|c| *c != id)
            .unwrap();
        app.state.selected_clips = vec![id, other];
        drag(
            &mut app,
            &ctx,
            fade_in.center(),
            fade_in.center() + vec2(40.0, 0.0),
        );
        let near = |t: Time, secs: f64| (t.as_seconds() - secs).abs() < 0.05;
        let clip = app.state.project.clip(id).unwrap();
        assert!(near(clip.fade_in, 0.5), "{:?}", clip.fade_in);
        let fade_in_len = clip.fade_in;
        assert_eq!(app.state.project.clip(other).unwrap().fade_in, fade_in_len);
        assert_eq!(app.state.status, "Changed fade");
        app.state.selected_clips = vec![id];
        drag(
            &mut app,
            &ctx,
            fade_out.center(),
            fade_out.center() - vec2(80.0, 0.0),
        );
        let clip = app.state.project.clip(id).unwrap();
        assert!(near(clip.fade_out, 1.0), "{:?}", clip.fade_out);
        assert!(near(clip.fade_in, 0.5));
        // Lengthening one fade stops at the other, even after both were fitted down.
        let duration = clip.duration;
        app.state
            .project
            .set_fades(&[id], Some(duration), Some(duration))
            .unwrap();
        frame(&mut app, &ctx, vec![]);
        let r = rect_of(&app, id);
        let fades = app.state.project.clip(id).unwrap().fades();
        let [Some(h), _] = fade_handle_rects(r, (r.left(), r.right()), fades, zoom) else {
            panic!("no fade handle");
        };
        drag(&mut app, &ctx, h.center(), h.center() + vec2(40.0, 0.0));
        let clip = app.state.project.clip(id).unwrap();
        assert_eq!(clip.fade_in + clip.fade_out, duration);
        assert_eq!((clip.fade_in, clip.fade_out), fades);
        assert!(app.state.undo());
        assert!(app.state.undo());
        assert!(app.state.project.clip(id).unwrap().fade_out.is_zero());
        // Selected clips get no more fade than the dragged clip has room for.
        let half = Time::from_seconds(0.5);
        app.state
            .project
            .set_fades(&[id], Some(Time::ZERO), Some(duration - half))
            .unwrap();
        app.state.selected_clips = vec![id, other];
        frame(&mut app, &ctx, vec![]);
        let r = rect_of(&app, id);
        let fades = app.state.project.clip(id).unwrap().fades();
        let [Some(h), _] = fade_handle_rects(r, (r.left(), r.right()), fades, zoom) else {
            panic!("no fade handle");
        };
        drag(&mut app, &ctx, h.center(), h.center() + vec2(400.0, 0.0));
        let fade_in = app.state.project.clip(id).unwrap().fade_in;
        assert_eq!(fade_in, half);
        let o = app.state.project.clip(other).unwrap();
        assert_eq!(o.fade_in, half.min(o.duration));
        assert!(app.state.undo());
        app.state
            .project
            .set_fades(&[id], None, Some(Time::ZERO))
            .unwrap();
        // Commands from the clip menu.
        let start = app.state.project.clip(id).unwrap().start;
        app.state.selected_clips = vec![id];
        app.state.set_playhead(start + Time::from_seconds(0.25));
        app.timeline_command(TimelineCommand::FadeIn);
        assert_eq!(
            app.state.project.clip(id).unwrap().fade_in,
            Time::from_seconds(0.25)
        );
        app.timeline_command(TimelineCommand::FadeOut);
        assert!(!app.state.project.clip(id).unwrap().fade_out.is_zero());
        frame(&mut app, &ctx, vec![]);
        app.timeline_command(TimelineCommand::RemoveFades);
        assert!(!app.state.project.clip(id).unwrap().has_fades());
        // Too narrow for handles, and none for an edge scrolled out of view.
        let narrow = Rect::from_min_size(r.min, vec2(20.0, 40.0));
        let no_fades = (Time::ZERO, Time::ZERO);
        let narrow_span = (r.left(), r.left() + 20.0);
        assert_eq!(
            fade_handle_rects(narrow, narrow_span, no_fades, 80.0),
            [None, None]
        );
        let scrolled = (r.left() - 400.0, r.right());
        let [hidden, shown] = fade_handle_rects(r, scrolled, no_fades, 80.0);
        assert!(hidden.is_none() && shown.is_some());
        // Where the fades meet, the handles sit side by side.
        let half = Time::from_seconds(f64::from(r.width()) / 160.0);
        let [Some(a), Some(b)] = fade_handle_rects(r, span, (half, half), 80.0) else {
            panic!("no fade handles");
        };
        assert!(a.right() <= b.left() && (a.right() - r.center().x).abs() < 1.0);
    }

    #[test]
    fn dragging_a_clip_onto_its_neighbour_trims_both_and_adds_the_default_transition() {
        use framework_core::{Direction, TransitionKind};
        let (ctx, mut app) = app_with_project();
        app.snapping = false;
        frame(&mut app, &ctx, vec![]);
        let id = image_clip(&app);
        let r = rect_of(&app, id);
        let start = app.state.project.clip(id).unwrap().start;
        let previous = app.state.project.tracks[0].clips[0].id;
        let previous_end = app.state.project.clip(previous).unwrap().end();
        assert_eq!(start, previous_end);
        // The default's type is used, but its length is the overlap: 0.25 s
        // (20 px at 80 px per second) rather than the default of 0.5 s. Both
        // clips are trimmed by half of it to meet in the middle.
        let push = Transition {
            kind: TransitionKind::Push {
                direction: Direction::Up,
            },
            duration: Time::from_seconds(0.5),
        };
        app.state.set_default_transition(push);
        drag(&mut app, &ctx, r.center(), r.center() - vec2(20.0, 0.0));
        let clip = app.state.project.clip(id).unwrap();
        let half = Time::from_seconds(0.125);
        let tolerance = Time::from_seconds(0.05).flicks();
        assert!((clip.start - (previous_end - half)).flicks().abs() < tolerance);
        assert_eq!(
            app.state.project.clip(previous).unwrap().end(),
            clip.start,
            "the two clips meet"
        );
        let t = clip.transition_in.unwrap();
        assert_eq!(t.kind, push.kind);
        assert!(
            (t.duration - Time::from_seconds(0.25)).flicks().abs()
                < Time::from_seconds(0.05).flicks(),
            "{:?}",
            t.duration
        );
        assert_eq!(
            app.state.default_transition, push,
            "the default is unchanged"
        );
        // One undo step takes the move, both trims and the transition back.
        assert!(app.state.undo());
        let clip = app.state.project.clip(id).unwrap();
        assert_eq!(clip.start, start);
        assert!(clip.transition_in.is_none());
        assert_eq!(
            app.state.project.clip(previous).unwrap().end(),
            previous_end
        );
        // A drag that would cover the neighbour completely is still refused
        // (the timeline stops at zero, so the clip would sit exactly on it).
        let r = rect_of(&app, id);
        let covered = app.state.project.clone();
        drag(&mut app, &ctx, r.center(), r.center() - vec2(400.0, 0.0));
        assert_eq!(app.state.project, covered);
    }

    #[test]
    fn drag_moves_and_trims_clips_with_undo() {
        let (ctx, mut app) = app_with_project();
        app.snapping = false;
        frame(&mut app, &ctx, vec![]);
        let id = image_clip(&app);
        let original = app.state.project.clip(id).unwrap().clone();
        let start = original.start;
        let r = rect_of(&app, id);
        // Move 2 s to the right (80 px per second).
        drag(&mut app, &ctx, r.center(), r.center() + vec2(160.0, 0.0));
        let moved = app.state.project.clip(id).unwrap().start;
        assert!(
            (moved - start - Time::from_seconds(2.0)).flicks().abs()
                < Time::from_seconds(0.05).flicks()
        );
        assert_eq!(app.state.selected_clips, vec![id]);
        assert_eq!(app.state.status, "Moved");
        // Trim the right edge 0.5 s to the left, then the left edge.
        let end = app.state.project.clip(id).unwrap().end();
        let r = rect_of(&app, id);
        drag(
            &mut app,
            &ctx,
            pos2(r.right() - 2.0, r.center().y),
            pos2(r.right() - 42.0, r.center().y),
        );
        let trimmed = app.state.project.clip(id).unwrap().end();
        assert!(trimmed < end);
        let r = rect_of(&app, id);
        drag(
            &mut app,
            &ctx,
            pos2(r.left() + 2.0, r.center().y),
            pos2(r.left() + 42.0, r.center().y),
        );
        assert!(app.state.project.clip(id).unwrap().start > moved);
        assert_eq!(app.state.status, "Trimmed");
        // Dragging onto the audio lane is impossible: the clip stays on its lane.
        let r = rect_of(&app, id);
        drag(
            &mut app,
            &ctx,
            r.center(),
            r.center() + vec2(0.0, TRACK_HEIGHT),
        );
        assert_eq!(app.state.project.locate(id).unwrap().0, 0);
        // Snapping pulls the clip start onto the playhead.
        app.snapping = true;
        app.state.set_playhead(Time::from_seconds(5.0));
        let r = rect_of(&app, id);
        let start = app.state.project.clip(id).unwrap().start;
        let to_playhead = (5.0 - start.as_seconds()) as f32 * app.state.zoom + 3.0;
        drag(
            &mut app,
            &ctx,
            r.center(),
            r.center() + vec2(to_playhead, 0.0),
        );
        assert_eq!(
            app.state.project.clip(id).unwrap().start,
            Time::from_seconds(5.0)
        );
        // Every gesture is one undo step.
        for _ in 0..4 {
            app.timeline_command(TimelineCommand::Undo);
        }
        assert_eq!(app.state.project.clip(id), Some(&original));
    }

    #[test]
    fn clicks_select_and_lane_buttons_toggle() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let video = app.state.project.tracks[0].clips[0].id;
        let image = image_clip(&app);
        let v = rect_of(&app, video).center();
        frame(&mut app, &ctx, click(v));
        assert_eq!(app.state.selected_clips, vec![video]);
        let pos = rect_of(&app, image).center();
        let mut events = vec![Event::ModifiersChanged(Modifiers::SHIFT)];
        events.extend(click(pos));
        frame(&mut app, &ctx, events);
        frame(
            &mut app,
            &ctx,
            vec![Event::ModifiersChanged(Modifiers::NONE)],
        );
        assert_eq!(app.state.selected_clips, vec![video, image]);
        // Right-click selects an unselected clip and opens its menu.
        app.state.selected_clips.clear();
        frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(pos),
                pointer(pos, PointerButton::Secondary, true),
                pointer(pos, PointerButton::Secondary, false),
            ],
        );
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.state.selected_clips, vec![image]);
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Escape, Modifiers::NONE)],
        );
        // Clicking an empty lane area clears the selection.
        let empty = pos2(rect_of(&app, image).right() + 200.0, pos.y);
        frame(&mut app, &ctx, click(empty));
        assert!(app.state.selected_clips.is_empty());
        // Mute and solo buttons; right-click on a lane header opens its menu.
        let (track, header) = app.lane_rects[0];
        let (mute, solo) = FrameworkApp::lane_buttons(header);
        frame(&mut app, &ctx, click(mute.center()));
        frame(&mut app, &ctx, click(solo.center()));
        let t = app.state.project.track(track).unwrap();
        assert!(!t.muted && t.solo, "solo replaces mute");
        let h = header.left_top() + vec2(4.0, 4.0);
        frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(h),
                pointer(h, PointerButton::Secondary, true),
                pointer(h, PointerButton::Secondary, false),
            ],
        );
        frame(&mut app, &ctx, vec![]);
        // Hover cursors over the clip body and edge.
        let r = rect_of(&app, image);
        frame(&mut app, &ctx, vec![Event::PointerMoved(r.center())]);
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerMoved(pos2(r.left() + 1.0, r.center().y))],
        );
    }

    #[test]
    fn box_selection_selects_touched_clips() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let video = app.state.project.tracks[0].clips[0].id;
        let image = image_clip(&app);
        let audio = app.state.project.tracks[1].clips[0].id;
        let (v, i) = (rect_of(&app, video), rect_of(&app, image));
        let playhead = app.state.playhead;
        // From empty space right of the V1 clips back across both of them.
        let from = pos2(i.right() + 40.0, i.top() + 2.0);
        drag(&mut app, &ctx, from, pos2(v.center().x, v.bottom() - 2.0));
        assert_eq!(app.state.selected_clips.len(), 2);
        assert!(
            app.state.selected_clips.contains(&video) && app.state.selected_clips.contains(&image)
        );
        assert_eq!(app.state.playhead, playhead);
        // Shift adds to the selection.
        let a = rect_of(&app, audio);
        let from = pos2(a.right() + 40.0, a.center().y);
        frame(
            &mut app,
            &ctx,
            vec![Event::ModifiersChanged(Modifiers::SHIFT)],
        );
        drag(&mut app, &ctx, from, a.center());
        frame(
            &mut app,
            &ctx,
            vec![Event::ModifiersChanged(Modifiers::NONE)],
        );
        assert_eq!(app.state.selected_clips.len(), 3);
        // The release position counts, even when it differs from the last move.
        let from = pos2(i.right() + 40.0, i.center().y);
        frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(from),
                pointer(from, PointerButton::Primary, true),
            ],
        );
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerMoved(from + vec2(-20.0, 0.0))],
        );
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerMoved(from + vec2(-30.0, 0.0))],
        );
        frame(
            &mut app,
            &ctx,
            vec![pointer(i.center(), PointerButton::Primary, false)],
        );
        assert_eq!(app.state.selected_clips, vec![image]);
        assert_eq!(app.state.playhead, playhead);
        // Scrubbing from the ruler continues over the lanes.
        let ruler = pos2(i.left(), v.top() - 3.0 - RULER_HEIGHT / 2.0);
        drag(&mut app, &ctx, ruler, pos2(i.center().x, i.center().y));
        let expected = app
            .state
            .x_to_time(i.center().x - (app.lane_rects[0].1.left() + HEADER_WIDTH));
        assert!((app.state.playhead - expected).flicks().abs() < Time::from_seconds(0.05).flicks());
        // A single-frame click in the ruler moves the playhead too.
        let click_at = pos2(i.center().x + 40.0, ruler.y);
        frame(&mut app, &ctx, click(click_at));
        let expected = app
            .state
            .x_to_time(click_at.x - (app.lane_rects[0].1.left() + HEADER_WIDTH));
        assert!((app.state.playhead - expected).flicks().abs() < Time::from_seconds(0.05).flicks());
        // A grouped clip shows its link icon.
        app.timeline_command(TimelineCommand::Group);
        frame(&mut app, &ctx, vec![]);
    }

    #[test]
    fn lanes_below_the_timeline_are_not_interactive() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        for _ in 0..30 {
            app.timeline_command(TimelineCommand::AddLane(TrackKind::Audio));
        }
        let media = app.state.project.media[2].id;
        let last = app.state.project.tracks.last().unwrap().id;
        let clip =
            framework_core::Clip::new(media, Time::ZERO, Time::ZERO, Time::from_seconds(0.5));
        let id = app.state.project.add_clip(last, clip).unwrap();
        frame(&mut app, &ctx, vec![]);
        assert!(app.clip_rects.iter().all(|(c, _)| *c != id));
        // The wheel scrolls the lanes into view.
        let over = app.lane_rects[0].1.center() + vec2(300.0, 0.0);
        for _ in 0..40 {
            frame(
                &mut app,
                &ctx,
                vec![
                    Event::PointerMoved(over),
                    Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0.0, -400.0),
                        modifiers: Modifiers::NONE,
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                    },
                ],
            );
        }
        assert!(app.lane_scroll > 0.0);
        assert!(app.clip_rects.iter().any(|(c, _)| *c == id));
    }

    #[test]
    fn playhead_snaps_to_clip_edges() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let id = image_clip(&app);
        let r = rect_of(&app, id);
        let end = app.state.project.clip(id).unwrap().end();
        let ruler = pos2(r.right() - 4.0, r.top() - 3.0 - RULER_HEIGHT / 2.0);
        frame(&mut app, &ctx, click(ruler));
        assert_eq!(app.state.playhead, end);
        // Shift moves it freely, as does turning snapping off.
        let mut events = vec![Event::ModifiersChanged(Modifiers::SHIFT)];
        events.extend(click(ruler));
        frame(&mut app, &ctx, events);
        frame(
            &mut app,
            &ctx,
            vec![Event::ModifiersChanged(Modifiers::NONE)],
        );
        assert!(app.state.playhead < end);
        app.state.set_playhead(Time::ZERO);
        app.playhead_snap = false;
        frame(&mut app, &ctx, click(ruler));
        assert!(app.state.playhead < end && app.state.playhead > Time::ZERO);
    }

    #[test]
    fn zoom_works_over_clips() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let over = rect_of(&app, image_clip(&app)).center();
        let zoom = app.state.zoom;
        frame(&mut app, &ctx, vec![Event::PointerMoved(over)]);
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerMoved(over), Event::Zoom(2.0)],
        );
        assert!(app.state.zoom > zoom);
    }

    #[test]
    fn groups_get_distinct_colours() {
        let (_, mut app) = app_with_project();
        let ids: Vec<ClipId> = app
            .state
            .project
            .tracks
            .iter()
            .flat_map(|t| &t.clips)
            .map(|c| c.id)
            .collect();
        assert!(group_colors(&app.state.project).is_empty());
        app.state.project.group_clips(&ids[..2]).unwrap();
        app.state.project.group_clips(&ids[2..3]).unwrap_err();
        let first = app.state.project.clip(ids[0]).unwrap().group.unwrap();
        let colors = group_colors(&app.state.project);
        assert_eq!(colors.len(), 1);
        assert_eq!(colors[&first], GROUP_PALETTE[0]);
    }

    #[test]
    fn cmd_d_duplicates_the_selection() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let clip = app.state.project.tracks[0].clips[0].id;
        let (start, end, duration) = {
            let c = app.state.project.clip(clip).unwrap();
            (c.start, c.end(), c.duration)
        };
        app.state.selected_clips = vec![clip];

        // Cmd+D is a plain key binding, unlike the clipboard shortcuts.
        frame(&mut app, &ctx, vec![key(egui::Key::D, Modifiers::COMMAND)]);
        assert_eq!(app.state.status, "Duplicated", "{}", app.state.status);
        assert_eq!(app.state.selected_clips.len(), 1);
        let copy = app.state.selected_clips[0];
        assert_ne!(copy, clip);
        // The copy sits directly behind the original, on the same lane.
        assert_eq!(app.state.project.clip(copy).unwrap().start, end);
        assert_eq!(
            app.state.project.clip(clip).unwrap().start,
            start,
            "original"
        );

        // Pressing it again stacks another copy behind that one.
        frame(&mut app, &ctx, vec![key(egui::Key::D, Modifiers::COMMAND)]);
        let third = app.state.selected_clips[0];
        assert_ne!(third, copy);
        assert_eq!(app.state.project.clip(third).unwrap().start, end + duration);
    }

    #[test]
    fn clicking_a_lane_makes_it_the_paste_target() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let video_clip = app.state.project.tracks[0].clips[0].id;
        let v1 = app.state.project.tracks[0].id;

        // Clicking a clip activates the lane it sits on.
        let at = rect_of(&app, video_clip).center();
        frame(&mut app, &ctx, click(at));
        assert_eq!(app.state.selected_clips, vec![video_clip]);
        assert_eq!(app.state.active_lanes.video, Some(v1));

        // Clicking a lane header activates that lane, too.
        let audio = *app
            .lane_rects
            .iter()
            .find(|(t, _)| {
                app.state
                    .project
                    .track(*t)
                    .is_some_and(|t| t.kind == TrackKind::Audio)
            })
            .expect("an audio lane");
        frame(&mut app, &ctx, click(audio.1.center()));
        assert_eq!(app.state.active_lanes.audio, Some(audio.0));
        // One lane of each kind stays active at the same time.
        assert_eq!(app.state.active_lanes.video, Some(v1));

        // Clicking empty space in a lane activates it without selecting a clip.
        let v2 = app.state.add_lane(TrackKind::Video).unwrap();
        frame(&mut app, &ctx, vec![]);
        let empty = app
            .lane_rects
            .iter()
            .find(|(t, _)| *t == v2)
            .expect("the new lane")
            .1;
        let pos = pos2(empty.left() + HEADER_WIDTH + 300.0, empty.center().y);
        frame(&mut app, &ctx, click(pos));
        assert_eq!(app.state.active_lanes.video, Some(v2));
        assert!(app.state.selected_clips.is_empty());
    }

    #[test]
    fn clipboard_shortcuts_copy_cut_and_paste_clips() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let clip = app.state.project.tracks[0].clips[0].id;
        app.state.selected_clips = vec![clip];

        // egui-winit sends Copy/Cut/Paste instead of key presses for the
        // clipboard shortcuts, so those are what the timeline reacts to.
        frame(&mut app, &ctx, vec![Event::Copy]);
        assert!(
            app.state.status.starts_with("Copied"),
            "{}",
            app.state.status
        );

        app.state.set_playhead(Time::from_seconds(30.0));
        let clips = |app: &FrameworkApp| {
            app.state
                .project
                .tracks
                .iter()
                .map(|t| t.clips.len())
                .sum::<usize>()
        };
        let before = clips(&app);
        frame(&mut app, &ctx, vec![Event::Paste(String::new())]);
        assert_eq!(clips(&app), before + 1, "{}", app.state.status);
        assert_eq!(app.state.status, "Pasted");

        // Cut takes the selection off the timeline and keeps it pastable.
        let pasted = app.state.selected_clips.clone();
        frame(&mut app, &ctx, vec![Event::Cut]);
        assert_eq!(clips(&app), before);
        assert!(
            pasted
                .iter()
                .all(|id| app.state.project.clip(*id).is_none())
        );
        frame(&mut app, &ctx, vec![Event::Paste(String::new())]);
        assert_eq!(clips(&app), before + 1);
    }

    #[test]
    fn a_text_field_keeps_its_own_clipboard_shortcuts() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        app.state.selected_clips = vec![app.state.project.tracks[0].clips[0].id];
        // While a text field has the focus the timeline must not copy.
        let id = egui::Id::unique("clipboard-text-field");
        egui::text_edit::TextEditState::default().store(&ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
        app.state.status = "Ready".into();
        frame(&mut app, &ctx, vec![Event::Copy]);
        assert_eq!(app.state.status, "Ready", "the timeline ignored the copy");
        assert!(!app.state.can_paste());
        ctx.memory_mut(|m| m.surrender_focus(id));

        // The native Edit menu hands Cut/Copy/Paste to a focused text field,
        // the way it already does for Undo and Select all.
        use crate::menu::MenuAction;
        egui::text_edit::TextEditState::default().store(&ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
        for command in [
            TimelineCommand::Cut,
            TimelineCommand::Copy,
            TimelineCommand::Paste,
        ] {
            app.text_keys.clear();
            app.native_menu_action(&ctx, MenuAction::Timeline(command));
            assert_eq!(app.text_keys.len(), 1, "{command:?} went to the text field");
        }
        app.text_keys.clear();
        // Without that focus the same entries edit the timeline.
        ctx.memory_mut(|m| m.surrender_focus(id));
        app.native_menu_action(&ctx, MenuAction::Timeline(TimelineCommand::Copy));
        assert!(app.text_keys.is_empty());
        assert!(app.state.can_paste());
    }

    #[test]
    fn menu_actions_dispatch() {
        let (ctx, mut app) = app_with_project();
        app.menu_action(crate::menu::MenuAction::Export);
        assert!(app.export_window);
        app.menu_action(crate::menu::MenuAction::Ui(UiAction::Save));
        assert_eq!(app.actions.last(), Some(&UiAction::Save));
        app.actions.clear();
        app.menu_action(crate::menu::MenuAction::Timeline(
            TimelineCommand::SelectAll,
        ));
        assert!(!app.state.selected_clips.is_empty());
        // Open the File menu in the window and pick an entry.
        frame(&mut app, &ctx, click(pos2(15.0, 10.0)));
        for y in (20..400).step_by(4) {
            frame(&mut app, &ctx, click(pos2(40.0, y as f32)));
        }
    }

    #[test]
    fn the_duration_of_clips_is_typed() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let open = TimelineCommand::SetDuration(None);
        app.state.selected_clips.clear();
        app.timeline_command(open);
        assert!(app.duration_dialog.is_none());
        assert_eq!(app.state.status, "Select a clip to set its duration");

        let id = app.state.project.tracks[0].clips[0].id;
        let length = |app: &FrameworkApp| app.state.project.clip(id).unwrap().duration;
        let original = length(&app);
        app.state.selected_clips = vec![id];
        let press = |k| vec![key(k, Modifiers::NONE)];
        let undo = app.state.undo_depth();
        // Enter without typing changes nothing, nor does Escape after typing.
        for (text, end) in [("", egui::Key::Enter), ("0:10", egui::Key::Escape)] {
            app.timeline_command(open);
            frame(&mut app, &ctx, vec![]);
            frame(&mut app, &ctx, vec![Event::Text(text.into())]);
            frame(&mut app, &ctx, press(end));
            assert!(app.duration_dialog.is_none());
            assert_eq!(length(&app), original);
        }
        assert_eq!(app.state.undo_depth(), undo);
        // The old timecode is selected, so typing replaces it.
        let rate = app.state.project.settings.frame_rate;
        app.timeline_command(TimelineCommand::SetDuration(Some(id)));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![Event::Text("x".into())]);
        frame(&mut app, &ctx, press(egui::Key::Enter));
        assert!(app.duration_dialog.is_some());
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![Event::Text("0:10".into())]);
        // Shortcuts do not edit the timeline behind the dialog.
        frame(&mut app, &ctx, vec![key(egui::Key::T, Modifiers::COMMAND)]);
        app.timeline_command(TimelineCommand::Delete);
        assert_eq!(app.state.undo_depth(), undo);
        frame(&mut app, &ctx, press(egui::Key::Enter));
        assert!(app.duration_dialog.is_none());
        assert_eq!(length(&app), Time::from_frames(10, rate));
        assert_eq!(app.state.undo_depth(), undo + 1);
        // Too long: the status says why it stopped.
        app.state
            .set_clip_durations(&[id], Time::from_seconds(5000.0));
        assert!(
            app.state.status.starts_with("Longest possible duration is"),
            "{}",
            app.state.status
        );
        let clips = app.state.project.tracks.iter().flat_map(|t| &t.clips);
        let all: Vec<_> = clips.map(|c| c.id).collect();
        app.state.ungroup_selection();
        app.state
            .set_clip_durations(&all, Time::from_seconds(5000.0));
        assert!(app.state.status.contains("longest possible duration"));
        // A clip deleted meanwhile closes the dialog.
        app.timeline_command(open);
        app.state.project.remove_clips(&[id], false).unwrap();
        frame(&mut app, &ctx, vec![]);
        assert!(app.duration_dialog.is_none());
    }

    #[test]
    fn duration_fields_follow_each_other() {
        let rate = framework_core::Rational::new(25, 1);
        let mut d = DurationDialog::new(vec![], Time::from_seconds(2.5), rate);
        assert_eq!((&*d.timecode, &*d.seconds), ("00:00:02:12", "2.5"));
        d.seconds = "10,01".into();
        d.seconds_typed(rate);
        assert_eq!(d.duration, Some(Time::from_seconds(10.0)));
        assert_eq!(d.timecode, "00:00:10:00");
        d.timecode = "1:05".into();
        d.timecode_typed(rate);
        assert_eq!(d.seconds, "1.2");
        for bad in ["0", "-1", "nan", "inf", ""] {
            d.seconds = bad.into();
            d.seconds_typed(rate);
            assert_eq!(d.duration, None, "{bad}");
        }
        d.timecode = "0:00".into();
        d.timecode_typed(rate);
        assert_eq!(d.duration, None);
    }

    #[test]
    fn native_menu_actions_respect_text_fields() {
        use crate::menu::MenuAction;
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        app.state.select_all();
        assert!(app.state.split_at_playhead() || app.state.delete_selection(false));
        let edited = app.state.project.tracks.clone();
        // A focused text field gets Cmd+Z itself; the timeline is untouched.
        let id = egui::Id::unique("export-path-test");
        egui::text_edit::TextEditState::default().store(&ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
        app.native_menu_action(&ctx, MenuAction::Timeline(TimelineCommand::Undo));
        assert_eq!(app.state.project.tracks, edited);
        assert_eq!(app.text_keys.len(), 1);
        // Nor does Cmd+R move the focus to a lane's name.
        app.state.set_active_lane(edited[0].id);
        let rename = MenuAction::Timeline(TimelineCommand::RenameLane(None));
        app.native_menu_action(&ctx, rename);
        assert!(app.lane_rename.is_none());
        frame(&mut app, &ctx, vec![]);
        assert!(app.text_keys.is_empty());
        ctx.memory_mut(|m| m.surrender_focus(id));
        app.native_menu_action(&ctx, rename);
        assert!(app.lane_rename.take().is_some());
        app.native_menu_action(&ctx, MenuAction::Timeline(TimelineCommand::Undo));
        assert_ne!(app.state.project.tracks, edited);
        app.native_menu_action(&ctx, MenuAction::Export);
        assert!(app.export_window);
        app.state.dirty = true;
        app.native_menu_action(&ctx, MenuAction::Ui(UiAction::Quit));
    }

    #[test]
    fn menus_offer_all_commands() {
        let ctx = egui::Context::default();
        let mut found = Vec::new();
        for y in (0..900).step_by(3) {
            let mut commands = Vec::new();
            let mut out = ctx.run_ui(input(click(pos2(40.0, y as f32))), |ui| {
                clip_menu(ui, ClipId::new(), &mut commands);
                ui.separator();
                lane_menu(
                    ui,
                    TrackId::new(),
                    TrackKind::Video,
                    [true; 2],
                    &mut commands,
                );
                lane_menu(
                    ui,
                    TrackId::new(),
                    TrackKind::Audio,
                    [true; 2],
                    &mut commands,
                );
            });
            out.textures_delta.clear();
            for c in commands {
                let c = match c {
                    TimelineCommand::RemoveLane(_) => "RemoveLane".to_string(),
                    TimelineCommand::MoveLane(_, up) => format!("MoveLane {up}"),
                    TimelineCommand::RenameLane(_) => "RenameLane".to_string(),
                    TimelineCommand::SetDuration(_) => "SetDuration".to_string(),
                    TimelineCommand::LaneEffects(_) => "LaneEffects".to_string(),
                    c => format!("{c:?}"),
                };
                if !found.contains(&c) {
                    found.push(c);
                }
            }
        }
        assert_eq!(found.len(), 20 + 7, "{found:?}");
        assert_eq!(shortcut_label(true, true, "G").split(' ').count(), 3);
    }

    #[test]
    fn editing_shortcuts_and_commands() {
        let (ctx, mut app) = app_with_project();
        frame(&mut app, &ctx, vec![]);
        let clips = |app: &FrameworkApp| {
            app.state
                .project
                .tracks
                .iter()
                .map(|t| t.clips.len())
                .sum::<usize>()
        };
        let n = clips(&app);
        app.state.set_playhead(Time::from_seconds(0.25));
        press(&mut app, &ctx, egui::Key::S);
        assert_eq!(clips(&app), n + 2);
        frame(&mut app, &ctx, vec![key(egui::Key::Z, Modifiers::COMMAND)]);
        assert_eq!(clips(&app), n);
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Z, Modifiers::COMMAND | Modifiers::SHIFT)],
        );
        assert_eq!(clips(&app), n + 2);
        frame(&mut app, &ctx, vec![key(egui::Key::Z, Modifiers::COMMAND)]);
        frame(&mut app, &ctx, vec![key(egui::Key::Y, Modifiers::COMMAND)]);
        assert_eq!(clips(&app), n + 2);
        frame(&mut app, &ctx, vec![key(egui::Key::Z, Modifiers::COMMAND)]);
        frame(&mut app, &ctx, vec![key(egui::Key::B, Modifiers::COMMAND)]);
        assert_eq!(clips(&app), n + 2);
        app.state.set_playhead(Time::from_seconds(0.1));
        press(&mut app, &ctx, egui::Key::Q);
        assert_eq!(app.state.status, "Trimmed start");
        app.state.set_playhead(Time::from_seconds(0.2));
        press(&mut app, &ctx, egui::Key::W);
        assert_eq!(app.state.status, "Trimmed end");
        frame(&mut app, &ctx, vec![key(egui::Key::A, Modifiers::COMMAND)]);
        assert_eq!(app.state.selected_clips.len(), clips(&app));
        frame(&mut app, &ctx, vec![key(egui::Key::G, Modifiers::COMMAND)]);
        assert_eq!(app.state.status, "Grouped");
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::G, Modifiers::COMMAND | Modifiers::SHIFT)],
        );
        assert_eq!(app.state.status, "Ungrouped");
        let first = app.state.project.tracks[0].clips[0].id;
        app.state.selected_clips = vec![first];
        press(&mut app, &ctx, egui::Key::Delete);
        assert!(app.state.project.clip(first).is_none());
        let next = app.state.project.tracks[0].clips[0].clone();
        app.state.selected_clips = vec![next.id];
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Delete, Modifiers::SHIFT)],
        );
        assert_eq!(app.state.status, "Ripple delete");
        // Removing single clips from a group, deleting only one clip.
        frame(&mut app, &ctx, vec![key(egui::Key::A, Modifiers::COMMAND)]);
        frame(&mut app, &ctx, vec![key(egui::Key::G, Modifiers::COMMAND)]);
        let one = app.state.project.tracks[0].clips[0].id;
        app.state.selected_clips = vec![one];
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::G, Modifiers::COMMAND | Modifiers::ALT)],
        );
        assert_eq!(app.state.status, "Removed from group");
        frame(&mut app, &ctx, vec![key(egui::Key::Delete, Modifiers::ALT)]);
        assert_eq!(app.state.status, "Deleted clip");
        // Lane commands.
        app.timeline_command(TimelineCommand::AddLane(TrackKind::Video));
        let lane = app.state.project.tracks[1].id;
        app.timeline_command(TimelineCommand::MoveLane(lane, false));
        assert_eq!(app.state.project.tracks[0].id, lane);
        app.timeline_command(TimelineCommand::RemoveLane(lane));
        assert!(app.state.project.track(lane).is_none());
        // Many lanes and a grouped clip render.
        app.timeline_command(TimelineCommand::AddLane(TrackKind::Audio));
        app.timeline_command(TimelineCommand::SelectAll);
        app.timeline_command(TimelineCommand::Group);
        frame(&mut app, &ctx, vec![]);
    }

    #[test]
    fn generators_drop_onto_the_timeline_from_the_browser() {
        let (ctx, mut app) = app_with_project();
        app.browser_tab = BrowserTab::Generators;
        frame(&mut app, &ctx, vec![]);
        let before = app
            .state
            .project
            .tracks
            .iter()
            .map(|t| t.clips.len())
            .sum::<usize>();
        let (_, header) = app.lane_rects[0];
        let at = header.center() + vec2(HEADER_WIDTH + 400.0, 0.0);
        let drop = |app: &mut FrameworkApp, at: egui::Pos2, i: usize| {
            frame(app, &ctx, vec![Event::PointerMoved(at)]);
            egui::DragAndDrop::set_payload(&ctx, GeneratorPayload(GeneratorType::ALL[i]));
            frame(app, &ctx, vec![Event::PointerMoved(at)]);
            frame(app, &ctx, vec![pointer(at, PointerButton::Primary, false)]);
        };
        // Dropped on the header: nothing happens (and the payload is kept).
        drop(&mut app, header.center(), 0);
        let count = |app: &FrameworkApp| {
            app.state
                .project
                .tracks
                .iter()
                .map(|t| t.clips.len())
                .sum::<usize>()
        };
        assert_eq!(count(&app), before);
        egui::DragAndDrop::clear_payload(&ctx);
        // Dropped on a lane: the clip lands there, at the pointer's time.
        drop(&mut app, at, 1);
        assert_eq!(count(&app), before + 1);
        let id = app.state.selected_clips[0];
        let clip = app.state.project.clip(id).unwrap();
        assert_eq!(
            clip.generator.unwrap().generator_type(),
            GeneratorType::Linear
        );
        assert!(clip.start > Time::ZERO && app.state.project.clip(id).is_some());
        assert!(egui::DragAndDrop::payload::<GeneratorPayload>(&ctx).is_none());
        // Dropped on the audio lane: generators only go on video, so an empty video lane is used.
        let audio = *app.lane_rects.last().unwrap();
        assert_eq!(
            app.state.project.track(audio.0).unwrap().kind,
            TrackKind::Audio
        );
        drop(&mut app, egui::pos2(at.x, audio.1.center().y), 2);
        assert_eq!(count(&app), before + 2);
        let id = app.state.selected_clips[0];
        let (t, _) = app.state.project.locate(id).unwrap();
        assert_eq!(app.state.project.tracks[t].kind, TrackKind::Video);
    }

    #[test]
    fn generator_clips_are_listed_shown_and_edited_in_the_inspector() {
        let (ctx, mut app) = app_with_project();
        app.browser_tab = BrowserTab::Generators;
        frame(&mut app, &ctx, vec![]);
        app.timeline_command(TimelineCommand::AddGenerator(99));
        app.timeline_command(TimelineCommand::AddGenerator(1));
        let id = app.state.selected_clips[0];
        assert!(app.state.project.clip(id).unwrap().generator.is_some());
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        // Transform controls plus type, two colours, the angle, Fit and Draw.
        assert_eq!(app.inspector_controls.len(), 6 + 6);
        let size = (1920, 1080);
        let angle = app.inspector_controls[app.inspector_controls.len() - 3];
        drag(
            &mut app,
            &ctx,
            angle.center(),
            angle.center() + vec2(30.0, 0.0),
        );
        let g = app.state.project.clip(id).unwrap().generator.unwrap();
        assert!(g.angle(size) > 90.0, "{g:?}");
        assert_eq!(app.state.status, "Changed generator");
        assert!(app.state.undo());
        assert_eq!(
            app.state.project.clip(id).unwrap().generator,
            Some(GeneratorType::Linear.default_generator())
        );

        // Of several gradients, each gets the angle for its own proportions.
        app.timeline_command(TimelineCommand::SelectAll);
        app.timeline_command(TimelineCommand::Duplicate);
        let other = app.state.selected_generators()[0];
        assert_ne!(other, id);
        app.state.selected_clips = vec![id, other];
        app.state
            .update_transforms(&[other], |t| t.set_height_scale(0.5, false));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let angle = app.inspector_controls[app.inspector_controls.len() - 3];
        frame(&mut app, &ctx, click(angle.center()));
        frame(&mut app, &ctx, vec![]);
        let select_all = key(egui::Key::A, Modifiers::COMMAND);
        frame(&mut app, &ctx, vec![select_all, Event::Text("30".into())]);
        frame(&mut app, &ctx, vec![key(egui::Key::Enter, Modifiers::NONE)]);
        frame(&mut app, &ctx, vec![]);
        for (id, size) in [(id, size), (other, (1920, 540))] {
            let g = app.state.project.clip(id).unwrap().generator.unwrap();
            assert!((g.angle(size) - 30.0).abs() < 1e-6, "{}", g.angle(size));
        }

        // Edits of every kind, as the inspector reports them.
        let mut g = Generator::SOLID;
        GeneratorEdit::Type(GeneratorType::Radial).apply(&mut g, size);
        GeneratorEdit::From([1, 1, 1, 255]).apply(&mut g, size);
        GeneratorEdit::To([2, 2, 2, 255]).apply(&mut g, size);
        GeneratorEdit::Angle(15.0).apply(&mut g, size);
        GeneratorEdit::FitLine.apply(&mut g, size);
        assert_eq!(g.generator_type(), GeneratorType::Radial);
        assert_eq!(
            (g.primary_colour(), g.end_colour()),
            ([1, 1, 1, 255], Some([2, 2, 2, 255]))
        );

        // A solid colour has one colour and no angle.
        app.state
            .update_generators(&[id], |g| *g = g.converted(GeneratorType::Solid));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.inspector_controls.len(), 6 + 2);
        // Selecting something else removes the generator section again.
        app.state.selected_clips = vec![image_clip(&app)];
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.inspector_controls.len(), 6);
    }

    #[test]
    fn generator_swatches_and_clip_bands_paint() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(input(vec![]), |ui| {
            let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(96.0, 54.0));
            let painter = ui.painter_at(r);
            for kind in GeneratorType::ALL {
                let generator = kind.default_generator();
                generators::paint_swatch(&painter, r, &generator);
                for active in [true, false] {
                    generators::paint_clip_band(&painter, r, &generator, active);
                }
            }
        });
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty());
    }

    #[test]
    fn generator_clips_appear_on_the_timeline_with_their_name() {
        let (ctx, mut app) = app_with_project();
        app.timeline_command(TimelineCommand::AddGenerator(0));
        let id = app.state.selected_clips[0];
        frame(&mut app, &ctx, vec![]);
        assert!(app.clip_rects.iter().any(|(c, _)| *c == id));
        // Muting its lane dims it, and its media-less clip never breaks painting.
        let (track, _) = app.lane_rects[0];
        app.state
            .project
            .tracks
            .iter_mut()
            .find(|t| t.id == track)
            .unwrap()
            .muted = true;
        frame(&mut app, &ctx, vec![]);
        // A clip with neither media nor generator is skipped.
        let (t, c) = app.state.project.locate(id).unwrap();
        app.state.project.tracks[t].clips[c].generator = None;
        frame(&mut app, &ctx, vec![]);
    }

    #[test]
    fn generator_sections_collapse_and_expand() {
        let (ctx, mut app) = app_with_project();
        ctx.global_style_mut(|s| s.animation_time = 0.0);
        app.browser_tab = BrowserTab::Generators;
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let names: Vec<_> = app.generator_sections.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, ["Colours", "Gradients", "Titles"]);
        let shown = |app: &FrameworkApp| {
            app.generator_cards
                .iter()
                .map(|(k, _)| *k)
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(&app), GeneratorType::ALL);
        // Collapsing a section hides its thumbnails and nothing else.
        let gradients = app.generator_sections[1].1;
        frame(&mut app, &ctx, click(gradients.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(shown(&app), [GeneratorType::Solid]);
        // Expanding again brings the thumbnails back.
        let gradients = app.generator_sections[1].1;
        frame(&mut app, &ctx, click(gradients.center()));
        frame(&mut app, &ctx, vec![]);
        assert_eq!(shown(&app), GeneratorType::ALL);
        // A thumbnail in a section can still be double-clicked to add it.
        let (kind, card) = app.generator_cards[1];
        let before = app
            .state
            .project
            .tracks
            .iter()
            .map(|t| t.clips.len())
            .sum::<usize>();
        let at = card.center();
        let press = |pressed| pointer(at, PointerButton::Primary, pressed);
        // egui's clock starts at -inf, so double clicks need explicit times.
        for (time, events) in [
            (1.0, vec![Event::PointerMoved(at), press(true)]),
            (1.05, vec![press(false)]),
            (1.1, vec![press(true)]),
            (1.15, vec![press(false)]),
        ] {
            let mut raw = input(events);
            raw.time = Some(time);
            ctx.run_ui(raw, |ui| app.ui(ui)).textures_delta.clear();
        }
        frame(&mut app, &ctx, vec![]);
        let after = app
            .state
            .project
            .tracks
            .iter()
            .map(|t| t.clips.len())
            .sum::<usize>();
        assert_eq!(after, before + 1, "{kind:?}");
    }

    /// A project with one linear gradient selected, and a preview that is drawn.
    fn app_with_gradient() -> (egui::Context, FrameworkApp, ClipId) {
        let (ctx, mut app) = app_with_project();
        ctx.global_style_mut(|s| s.animation_time = 0.0);
        app.timeline_command(TimelineCommand::AddGenerator(1));
        let id = app.state.selected_clips[0];
        for _ in 0..300 {
            frame(&mut app, &ctx, vec![]);
            if app.preview_layers.iter().any(|b| b.clip == id) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        (ctx, app, id)
    }

    fn gradient_line_of(app: &FrameworkApp, id: ClipId) -> crate::canvas::Line {
        app.state
            .project
            .clip(id)
            .unwrap()
            .generator
            .unwrap()
            .line()
            .unwrap()
    }

    fn outline_of(app: &FrameworkApp, id: ClipId) -> crate::canvas::Outline {
        let (view, area) = app.preview_view.expect("preview drawn");
        app.outlines(view, area)
            .into_iter()
            .find(|(c, _)| *c == id)
            .unwrap()
            .1
    }

    #[test]
    fn the_gradient_line_end_points_are_dragged_in_the_preview() {
        let (ctx, mut app, id) = app_with_gradient();
        let before = gradient_line_of(&app, id);
        assert_eq!(before, Generator::LINEAR_GRADIENT.line().unwrap());
        let o = outline_of(&app, id);
        // Dragging the end point turns and stretches the line, as one undo step.
        let end = o.to_screen(before.1);
        drag(&mut app, &ctx, end, end + vec2(-30.0, -20.0));
        let after = gradient_line_of(&app, id);
        assert_eq!(after.0, before.0, "the start stays");
        assert!(after.1 != before.1);
        let moved = o.to_picture(end + vec2(-30.0, -20.0));
        assert!((after.1[0] - moved[0]).abs() < 0.02 && (after.1[1] - moved[1]).abs() < 0.02);
        assert_eq!(app.state.status, "Changed generator");
        assert_eq!(
            app.state.selected_clips,
            vec![id],
            "dragging does not deselect"
        );
        assert!(app.state.undo());
        assert_eq!(gradient_line_of(&app, id), before);
        // The start point moves the same way and leaves the end alone.
        let start = o.to_screen(before.0);
        drag(&mut app, &ctx, start, start + vec2(25.0, 15.0));
        let after = gradient_line_of(&app, id);
        assert_eq!(after.1, before.1);
        assert!(after.0[0] > before.0[0]);
        // The picture itself was not moved by the drag.
        assert!(app.state.project.clip(id).unwrap().transform.is_identity());
    }

    #[test]
    fn the_gradient_line_is_drawn_with_the_draw_tool_once() {
        let (ctx, mut app, id) = app_with_gradient();
        let before = gradient_line_of(&app, id);
        let o = outline_of(&app, id);
        let (from, to) = (o.to_screen([0.2, 0.3]), o.to_screen([0.8, 0.7]));
        // Without the tool, a drag on the picture away from the end points moves it.
        drag(&mut app, &ctx, o.centre, o.centre + vec2(12.0, 0.0));
        assert!(app.state.project.clip(id).unwrap().transform.x > 0.0);
        assert_eq!(gradient_line_of(&app, id), before);
        assert!(app.state.undo());
        app.drawing_line = true;
        // Shift snaps the line to steps of 15 degrees.
        let events = |e| {
            let mut v = vec![Event::ModifiersChanged(Modifiers::SHIFT)];
            v.push(e);
            v
        };
        frame(&mut app, &ctx, events(Event::PointerMoved(from)));
        frame(
            &mut app,
            &ctx,
            events(pointer(from, PointerButton::Primary, true)),
        );
        frame(
            &mut app,
            &ctx,
            events(Event::PointerMoved((from + to.to_vec2()) / 2.0)),
        );
        frame(&mut app, &ctx, events(Event::PointerMoved(to)));
        frame(
            &mut app,
            &ctx,
            events(pointer(to, PointerButton::Primary, false)),
        );
        frame(&mut app, &ctx, vec![]);
        let line = gradient_line_of(&app, id);
        assert!(line != before);
        let screen = {
            let (a, b) = (o.to_screen(line.0), o.to_screen(line.1));
            (b - a).angle().to_degrees()
        };
        assert!(
            (screen.rem_euclid(15.0)).min(15.0 - screen.rem_euclid(15.0)) < 0.1,
            "{screen}"
        );
        assert!(!app.drawing_line, "the tool is used up after one line");
        assert!(app.state.undo());
        assert_eq!(gradient_line_of(&app, id), before);
        // Escape puts the tool away without drawing anything.
        app.drawing_line = true;
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Escape, Modifiers::NONE)],
        );
        assert!(!app.drawing_line);
        // And so does selecting something that is not a linear gradient.
        app.drawing_line = true;
        app.state.selected_clips = vec![image_clip(&app)];
        frame(&mut app, &ctx, vec![]);
        assert!(!app.drawing_line);
    }

    #[test]
    fn the_gradient_line_needs_a_single_selected_clip() {
        let (ctx, mut app, id) = app_with_gradient();
        let o = outline_of(&app, id);
        let end = o.to_screen(gradient_line_of(&app, id).1);
        assert!(app.gradient_line(&[(id, o)]).is_some());
        app.state.selected_clips = vec![id, image_clip(&app)];
        assert!(app.gradient_line(&[(id, o)]).is_none());
        // With several clips selected the end point is just part of the picture.
        let before = gradient_line_of(&app, id);
        frame(&mut app, &ctx, vec![]);
        drag(&mut app, &ctx, end, end + vec2(-30.0, -20.0));
        assert_eq!(gradient_line_of(&app, id), before);
        // The draw tool cannot be switched on either: its button is disabled.
        frame(&mut app, &ctx, vec![]);
        let n = app.inspector_controls.len();
        let draw = app.inspector_controls[n - 1];
        frame(&mut app, &ctx, click(draw.center()));
        assert!(!app.drawing_line);
    }

    #[test]
    fn fit_and_draw_buttons_of_the_inspector() {
        let (ctx, mut app, id) = app_with_gradient();
        app.state
            .update_generators(&[id], |g| g.set_line([0.3, 0.3], [0.6, 0.5]));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let n = app.inspector_controls.len();
        let (fit, draw) = (app.inspector_controls[n - 2], app.inspector_controls[n - 1]);
        frame(&mut app, &ctx, click(draw.center()));
        frame(&mut app, &ctx, vec![]);
        assert!(app.drawing_line);
        frame(&mut app, &ctx, click(draw.center()));
        assert!(!app.drawing_line, "the button toggles");
        frame(&mut app, &ctx, click(fit.center()));
        frame(&mut app, &ctx, vec![]);
        let size = (
            app.state.project.settings.width,
            app.state.project.settings.height,
        );
        let g = app.state.project.clip(id).unwrap().generator.unwrap();
        let (start, end) = Generator::fitted_line(g.angle(size), size);
        let (a, b) = gradient_line_of(&app, id);
        assert!(
            (a[0] - start[0]).abs() < 1e-9 && (b[1] - end[1]).abs() < 1e-9,
            "{a:?} {b:?}"
        );
        assert_eq!(app.state.status, "Changed generator");
    }
}
