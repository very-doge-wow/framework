# Architecture

## Goals that drive the design

- **Performance**: Rust everywhere, FFmpeg for codecs, GPU rendering via
  wgpu, background threads for decoding/rendering so the UI never blocks.
- **Cross-platform**: one code base for macOS, Linux and Windows; the same
  FFmpeg build (vcpkg) on all three.
- **Testability**: GUI-independent core, synthetic test media, ≥ 95 % line
  coverage.
- **Reproducibility**: every input pinned (see `AGENTS.md`).

## Crates

```
framework-core   pure data model, no FFmpeg/GUI   (time, project, profiles)
      ▲
framework-media  FFmpeg: probe, decode, render, export, preview, synthetic media
      ▲
framework-cli    command-line front end (scriptable, used for CI smoke tests)
framework-app    egui/eframe desktop editor (wgpu renderer)
```

### framework-core

- `Time`: `i64` in **flicks** (1/705 600 000 s). Every common frame rate and
  sample rate divides it exactly, so frame/sample positions never drift.
- `ProjectSettings` (`settings`) – the project's picture format, saved in
  the project file: the target resolution and frame rate, which both the
  preview and the export use, and `PreviewSettings` (preview resolution as a
  fraction of the target, optional preview frame-rate limit). The preview
  size is derived from the target (`preview_size`), so it always has the
  target's aspect ratio; `set_aspect` and `set_short_side` change the shape
  or the size and keep the other. Preview settings other than the defaults
  raise the file's format version to 7.
- `Project` → `MediaAsset`s (probed metadata) and `Track`s (lanes) holding
  non-overlapping `Clip`s (`start`, `source_in`, `duration`, `transform`).
  For video tracks, a higher index is composited on top. `Transform` holds
  the position (fraction of the frame), scale (width, 1 = fit), aspect (height
  relative to that, 1 = the picture's own proportions; other values raise the
  file's format version to 8), rotation (degrees) and opacity. The inspector
  shows sizes in percent or in output pixels; pixels are converted with
  `framework_media::fitted_size` and never stored, so clips keep their share
  of the frame when the project's resolution changes. Clips may share a `GroupId`
  (moved, split and deleted together); `audio_detached` marks a video clip
  whose audio sits on its own audio lane. Tracks have `muted` and `solo`
  (`Project::lane_active`). Clips can have keyframes per
  setting (`Clip::keyframes`), with times counted from the clip's start;
  `Clip::transform_at`, `Clip::crop_at`, `Clip::generator_at` and `Clip::gain_db_at` give the
  values that preview and export use. Settings made of several values, such as
  the channels of a colour (`Param::group`), get their keyframes together.
  `Interpolation` is chosen per keyframe; cutting an eased section in two
  splits its curve, so the motion stays the same. Clips and tracks have a volume in decibels
  (`gain_db`, -60 = silent to +12; other values than 0 raise the file's format
  version to 9), which `AudioMixer` applies in playback and export. Changing it
  while playing swaps the project in `AudioEngine` instead of restarting audio.
- `Generator` (`generator`) – a clip's picture computed from parameters
  (solid colour, linear and radial gradient) instead of read from media. A
  linear gradient's line is two `Point`s in picture proportions (`[0, 0]` top
  left, `[1, 1]` bottom right, may lie outside), so it scales with the
  picture; the angle is derived from it for a given picture size. A
  `Clip` has either `media` or a `generator`; generator clips live on video
  lanes only, have no source length (they can be trimmed to any duration) and
  no audio. `Generator::fill` evaluates any region of the picture, so the
  compositor, the inspector swatches and the tests share one implementation.
  New generator kinds (text, #8) are new variants; each `GeneratorType`
  belongs to a `GeneratorCategory`, which is a section of the Generators tab.
- `Effect` (`effect`) – a kind with a value for each of its settings.
  `EffectParam::spec` describes a setting (name, limits, default, unit), and
  the inspector is built from it, so a new effect needs no UI of its own.
  Clips and lanes each have a stack; `Project::effects_at` gives those that
  are on at a time, the clip's before the lane's. Their settings are keyed by
  `Param::Effect(EffectId, EffectParam)`. The trait `Animated` is what clips
  and lanes share for effects and keyframes; keyframes of a lane count from
  the start of the timeline. Stored from format version 12 on.
- `edit` – all timeline edits (`split_clips`, `trim_start`/`trim_end`,
  `move_clips`, `remove_clips` with ripple, groups, lanes, `place_media`).
  Each either succeeds completely or leaves the project unchanged; the app
  wraps them in `EditorState::edit`, which records one undo step per edit
  (drags are one step via `begin_gesture`/`end_gesture`).
- `clipboard` – the clips copied or cut from the timeline (`Clipboard`), the
  lanes a paste is aimed at (`PasteTarget`: one lane per kind) and
  `Project::paste_clips`, which lays them down with the earliest clip at the
  playhead. The clips of one source lane go onto the active lane of their
  kind; clips from further lanes keep their distance from it in lane order,
  and a copied video and its linked audio land on the active video and audio
  lane at once. Anything already there is overwritten: clips under the paste
  are dropped, clips reaching into it are trimmed, and a clip that spans it is
  split in two, with the tail picking the source up where the paste ends.
  Clips keep everything they were copied with and their positions relative to
  each other; a copied group stays linked under a new `GroupId`, so a paste is
  independent of its original. A transition belongs to a cut, so it only comes
  along when both clips of that cut are copied. Without an active lane (or
  when it is gone or will not take the clip) the clips go back to the lane
  they came from, else onto an empty lane of the right kind. `start` and
  `span` say where the copied clips sat and how far they reach, which is how
  Duplicate (Cmd/Ctrl+D) places a copy right behind the originals without
  touching the clipboard. The clipboard holds the clips inside the app (they
  reference the project's media), so it is not the system clipboard.
- Project files are versioned JSON (`format_version`); newer versions are
  rejected with a clear error, migrations go in `Project::from_json`.
- `ExportProfile`: container/codec/resolution/frame rate/bitrate plus the
  built-in presets.

### framework-media

- `probe` – reads stream metadata and classifies video/audio/image.
- `VideoReader` – sequential-optimised decoder with seeking; still images
  return their single frame for any time.
- `AudioReader` – decodes and resamples to interleaved stereo `f32` at the
  project rate; `mix_into` adds samples at an arbitrary source position.
- `compositor` – per output frame, every visible video/image clip is decoded
  (generator clips are computed, only for the part that lands in the frame,
  and cached until their parameters or size change),
  scaled with its transform and alpha-blended over the lanes below it into an
  RGBA frame (rotated pictures use bilinear inverse mapping). Only the part of
  a picture that lands in the frame is cropped and scaled, so large zooms stay
  cheap. Preview and export share it, so both show the same picture; the
  preview also reports each clip's box for the on-canvas handles.
  Transitions are stored on the incoming clip and centred on the cut; while
  one runs, both clips are drawn into transparent scratch layers and mixed
  (dissolve, wipes, zoom) or moved (push, slide) before blending onto the
  frame. Audio crossfades with equal-power gains in the mixer. The default
  transition (type and length of new ones) is a user setting kept in
  `EditorState`, saved with the export presets, not in the project. A clip
  dragged onto the edge of its neighbour does not stay overlapped: both clips
  are trimmed by half of the overlap each so that they meet exactly in the
  middle of it, and the default transition is added there with the length of
  the overlap (`Project::move_clips_blending`). The transition, centred on the
  cut, plays the trimmed-off media on both sides, so the picture is that of
  the overlap. Grouped clips (a video and its audio) are trimmed along.
- `effects` – applies a stack to the visible part of a clip's picture, after
  cropping and before placing it, in 32-bit float on all processor cores.
  Lengths are relative to the picture's height, so the preview at a lower
  resolution shows the same as the export. `effects::margin` says how far
  around that part an effect looks. The result is cached per clip.
- `export` – renders a project: each composited frame is converted to YUV and
  encoded with libx264; audio
  from all unmuted tracks is mixed and encoded with FFmpeg's AAC encoder into
  MP4 (`+faststart`). Cancellable, reports progress.
- `PreviewRenderer` – renders single RGBA frames for the editor preview,
  keeping decoders open for cheap scrubbing.
- `thumbnail`, `waveform` – a small picture of a video or image, and the peaks
  of an audio source.
- `synthetic` – generates test videos/images/WAVs (used by tests and
  `framework-cli self-test`).

The compositor runs on the CPU. A later step moves it to wgpu (still shared
by preview and export). `Clip::crop` cuts whole picture pixels off the edges
and leaves the rest in place (format version 11).

### framework-app

- `EditorState` – toolkit-independent state (project, playhead, zoom,
  selection, export settings) with unit tests.
- `ui::FrameworkApp` – egui UI: media bin, preview, timeline, export dialog.
  UI code is exercised headlessly in tests through `egui::Context::run`.
  `ui::generators` holds the Generators tab (one collapsible section per
  category), dropping generators on the timeline and their inspector section.
  `ui::effects` does the same for effects.
  The line of a selected linear gradient is dragged in the preview through
  `canvas::drag_line`, which works in screen space so Shift snaps to 15° on
  the rotated picture.
- `worker` – `PreviewWorker` (latest-request-wins background rendering) and
  `ExportJob` (background export with progress and cancel). The preview
  worker is restarted whenever the project's `preview_size` changes (edited
  settings, a preset, an opened project).
- `media_previews` – thumbnails and waveforms for the media pool and the
  timeline, made on two background threads when an item first comes into view
  and kept in memory. Waveforms hold the peaks of the source; volume and fades
  are applied when a clip is painted.
- `meter` – level meter of the samples `AudioEngine` hands to the sound device.
- Project settings – `EditorState::change_settings` is the one way to change
  `ProjectSettings` (marks the project as changed; not an undo step, like
  the media bin). The export's resolution and frame rate are always the
  project's: `EditorState` keeps `export_settings` in step, picks the preset
  with the same picture format, and choosing a preset sets the project's
  picture. `framework-cli export` without `--profile` does the same.
  The Export and the Project settings windows each hold a `PresetBrowser`
  (`preset_browser`, `format_browser`) that expands to their right as a panel
  (at least `presets::PANEL` large, and it takes the room when the window is
  dragged larger; the windows are resizable only while it is expanded and
  return to their size when it is collapsed) and lists the same presets; a
  preset saved or deleted in one shows in the other. Its footer saves the
  current settings, deletes the selected user preset and applies the selected
  one, which also collapses the browser.
  `ProjectSettings::swap_orientation` turns the picture on its side.
- `menu` – the menu definition (`menus()`), drawn in the window on
  Windows/Linux and installed as the native macOS menu bar (`NativeMenu`,
  muda). Only Cmd shortcuts become native key equivalents so plain keys
  keep reaching text fields; Quit is our own item to keep the unsaved-changes
  prompt. Cut, Copy and Paste are forwarded to a focused text field the way
  Undo and Select all are, so text editing keeps its own clipboard. From the
  keyboard these arrive as `egui::Event::Copy`/`Cut`/`Paste` rather than key
  presses (egui-winit converts them), and the timeline only takes them when
  no text field wants them.
- `canvas` – the outline, corner, rotation and move handles drawn over the
  preview for the selected clips, and the transform a handle drag produces.
- `playback` – transport (play/pause, J/K/L shuttle), edit points and
  timecode, independent of egui.
- `audio_out` – `AudioEngine` mixes the timeline (`framework_media::AudioMixer`,
  shared with export) on a thread ahead of the sound device; `AudioOutput`
  connects it to the default device with cpal. At normal speed the number of
  samples the device has played is the clock the playhead follows, so video
  stays in sync with audio; shuttle speeds use wall-clock time and are silent.

## FFmpeg and licensing

FFmpeg 9.1 is built by vcpkg with `gpl`, `x264` and `zlib` features and linked
**dynamically**. Because x264 is GPL, Framework is GPL-3.0-or-later. Releases
ship the shared libraries next to the binaries and attach the corresponding
FFmpeg/x264/zlib source archive (`scripts/bundle-sources.sh`).

## Build, CI and releases

- `scripts/vcpkg-install.sh` builds FFmpeg for the host triplet;
  `scripts/ffmpeg-env.sh` exports `FFMPEG_DIR` and library paths.
- `.github/workflows/build.yml` (reusable): fmt, clippy, tests, coverage
  gate, cargo-deny, release build, packaging and smoke test on Linux, macOS
  and Windows.
- `ci.yml` runs it for PRs, only for arm64 unless the PR changes dependencies or
  the build itself (`scripts/ci-platforms.sh`); an x86_64-only failure in other
  PRs shows up on `main`, where it blocks the release. `commitlint.yml` checks
  Conventional Commits.
- `release.yml` builds every push to `main` exactly once: semantic-release
  computes the next version in dry-run mode, the build stamps it into the
  packages, and only when all packages and the FFmpeg source bundle succeeded
  does semantic-release create the tag and GitHub Release with those artifacts.
