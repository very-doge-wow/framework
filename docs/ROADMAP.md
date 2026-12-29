# Roadmap

This is the persistent implementation plan for Framework. Every agent session
should read it before starting work, keep it up to date when scope changes, and
tick items off as they land. Each major item has a GitHub issue; the issue holds
the detailed discussion, this file holds the big picture.

Effort is given in agent sessions (roughly one week of human engineering each).

## Product goals

- A classic non-linear video editor: multi-lane timeline, cutting, trimming,
  layering, video + image + audio clips.
- Sleek, modern UI and ultra-high performance (Rust everywhere, GPU compositing,
  hardware decode/encode where available).
- Signature features: title/text generation, a "piece to camera" mode with
  automatic, editable emphasis zooms, and automatic white balance with weighting
  modes.
- Configurable output (resolution, frame rate, bitrate) with sensible built-in
  profiles. MP4 (H.264/AAC) first, more formats later.
- Runs on macOS, Linux and Windows. Built, tested and published by GitHub
  Actions. Fully reproducible builds (every dependency pinned).
- Licensed GPL-3.0-or-later (required by FFmpeg with x264).

## Phase 1 – Foundation (2–4 sessions) — [#1](https://github.com/very-doge-wow/framework/issues/1)

- [x] License: GPL-3.0-or-later.
- [x] Architecture document ([ARCHITECTURE.md](ARCHITECTURE.md)) and local build guide ([BUILDING.md](BUILDING.md)).
- [x] Cargo workspace: `framework-core`, `framework-media`, `framework-cli`, `framework-app`.
- [x] FFmpeg 9.1 + x264 via vcpkg manifest, linked dynamically, same build on all three OSes.
- [x] Project model and versioned project format (JSON, superseded by `.fwk` in #22).
- [x] Media probing, sequential decoding, H.264/AAC MP4 export of a layered timeline with mixed audio.
- [x] Built-in export profiles.
- [x] Minimal desktop app shell: browser panel with Media pool / Effects / Generators tabs (the latter two list planned items), preview, timeline, export dialog.
- [x] CI on Linux/macOS/Windows: fmt, clippy, tests, license check, packaged artifacts.
- [x] semantic-release on `main` creates the `v*` tag and GitHub Release; per-OS packages and the matching FFmpeg/x264 source are attached.
- [x] Everything pinned (toolchain, crates, vcpkg, actions by SHA, runner images); Renovate keeps it current, groups non-major crate updates into one PR and proposes a new vcpkg baseline at most once a month (on the 1st).

Acceptance: `framework-cli export` renders a multi-clip project to a playable MP4
on all three platforms in CI; merging a releasable Conventional Commit to `main`
publishes a tagged release.

## Phase 2 – Editor core (8–12 sessions)

- [x] Playback transport: play/pause, J/K/L shuttle (up to 8×, reverse),
      frame and edit-point stepping, audio output with the audio clock driving
      the video (A/V sync), selectable preview quality (resolution, frame
      rate). — [#2](https://github.com/very-doge-wow/framework/issues/2)
- [ ] Real-time playback engine: GPU (wgpu) compositing, decoded-frame cache
      with look-ahead, 1080p multi-track at full frame rate. — [#2](https://github.com/very-doge-wow/framework/issues/2)
- [x] Timeline editing: move (also across lanes), trim, split/cut, ripple
      delete, snapping, multi-select, add/remove/reorder lanes (including empty
      lanes), clip grouping/ungrouping (video with its audio is placed onto
      separate lanes and grouped), time zoom (buttons, Cmd/Ctrl +/−, Cmd/Ctrl +
      wheel), resizable panels, undo/redo for every edit. Cut/split/trim via
      context menus, keyboard shortcuts and draggable clip borders; Solo and
      Mute buttons on every lane. — [#3](https://github.com/very-doge-wow/framework/issues/3)
- [x] Copy, cut and paste clips on the timeline (Cmd/Ctrl+C, X, V; paste at
      the playhead, groups and transitions kept): from the keyboard, the Edit
      menu and the clip context menu, as one undo step. The paste lands on the
      active lane — clicking a clip, a lane header or empty space in a lane
      makes that lane active, one per kind, marked on the timeline — and
      overwrites what is already there, trimming or splitting the clips it
      covers. Pasted clips keep their media or generator, source offset,
      length, transform, fades, transition and detached audio, and their
      positions relative to each other; a copied group stays linked but gets a
      new group id, and a video and its linked audio land on the active lane of
      each kind. Cmd/Ctrl+D duplicates the selection, placing the copies
      directly behind the originals on their own lanes without disturbing the
      clipboard. The clipboard holds the clips inside the app; copying between
      projects and through the system clipboard is out of
      scope. — [#83](https://github.com/very-doge-wow/framework/issues/83)
- [x] Bug: Space sometimes needs several presses to start playback after an
      edit in the timeline. — [#81](https://github.com/very-doge-wow/framework/issues/81)
- [ ] Prerender the timeline or a range marked with I and O (Enter renders),
      with progress, shown on the ruler and in the preview when played from
      the cache; the cache is invalidated by edits inside the range.
      — [#82](https://github.com/very-doge-wow/framework/issues/82)
- [ ] Timeline polish: ripple trim/insert, marquee selection, dragging media
      from the pool onto lanes, vertical lane scrolling. — [#3](https://github.com/very-doge-wow/framework/issues/3)
- [x] Lanes are dragged by a handle in their header: the lane follows the
      pointer, the others make room, a line marks where it lands, the edges
      scroll, and Escape cancels. — [#40](https://github.com/very-doge-wow/framework/issues/40)
- [x] Timeline and dialog fixes: lanes are reordered by dragging
      or with the arrows in their header and renamed (double-click, menu or Cmd/Ctrl+R), a camera or loudspeaker icon marks video and audio
      lanes, Mute and Solo exclude each other on a lane, Cmd/Ctrl + wheel
      returns to the time under the pointer after running into the start of
      the timeline, and the settings and export windows keep their sizes when
      the preset browser is toggled.
      — [#90](https://github.com/very-doge-wow/framework/issues/90)
- [ ] Compositing: per-clip transform (position, scale, rotation, crop,
      opacity), keyframes, transparency for images (alpha). Done: all visible
      lanes are layered with alpha; position, scale, rotation and opacity are
      edited in the inspector or with handles on the preview, the crop in the
      inspector; width and height
      are set in percent or pixels, together or separately
      ([#85](https://github.com/very-doge-wow/framework/issues/85)). Open:
      GPU compositor.
      — [#4](https://github.com/very-doge-wow/framework/issues/4)
- [ ] Keyframes for practically every adjustable setting (transforms, effect
      parameters and toggles, grading, volume): a keyframe icon per setting
      that shows whether it is animated, a keyframe lane between preview and
      timeline, and removing keyframes per setting, per clip or everywhere.
      Done: position, size, rotation, opacity, crop, volume and generator
      settings, effects; linear, held, eased or with a custom Bézier curve. Open:
      grading and titles, each together with the feature itself.
      — [#41](https://github.com/very-doge-wow/framework/issues/41)
- [ ] Media management: import of video/image/audio, relinking missing media,
      optional proxy generation. — [#5](https://github.com/very-doge-wow/framework/issues/5)
  - [x] Thumbnails and waveforms in the media pool.
- [x] Transitions: cross dissolve, dip to colour, wipes, slide/push, zoom,
      audio crossfade; draggable duration, editable in the inspector. Moving
      transition parameters into the shared effect inspector is part of the
      effects system (#19). — [#26](https://github.com/very-doge-wow/framework/issues/26)
  - [x] Transitions on cuts between touching clips: cross dissolve, dip to
        colour, directional wipe, shape wipes (circle, rectangle, diamond,
        triangle, star, heart), push, slide in, slide out, zoom;
        equal-power audio crossfade. Dragged from the Transitions section of
        the Effects browser onto a cut (or double-clicked, or Cmd+T), resized
        by dragging, edited in the inspector, same in preview and export.
  - [x] Configurable default transition and duration: set at the top of the
        Transitions section, used by Cmd+T / "Add default transition" and as
        the length of every new transition; saved with the user settings, not
        in the project.
  - [x] Dragging a clip onto the edge of its neighbour on the same lane
        trims both clips by half of the overlap each, so that they meet in the
        middle of it, and adds the default transition there with the length
        of the overlap: one undo step, shown live while dragging. Dragging
        over more than an edge is still refused.
  - [x] Clip fade in and fade out: draggable handles on each clip, "Fade
        in/out to playhead" and "Remove fades"; fades video opacity and audio
        volume in preview and export.
- [x] Audio editing: clip gain, fades, per-lane volume (waveforms reflect the
      gain), mute/solo, level meters.
      — [#6](https://github.com/very-doge-wow/framework/issues/6)
  - [x] Volume per clip (inspector) and per audio lane (lane header), same in
        playback and export.
  - [x] Waveforms on timeline clips that follow volume and fades, and a level
        meter of the mix at the top right.
- [ ] Effects system: per-clip and per-lane effect stacks (keyframable
      parameters, GPU rendered), one effect inspector next to the preview for
      every effect, and the **Effects** browser tab. — [#19](https://github.com/very-doge-wow/framework/issues/19)
  - [x] Effect stacks on clips and video lanes, with keyframes for every
        setting and for switching an effect on and off; blur, sharpen,
        pixelate, vignette, film grain, mirror and chroma key.
  - [ ] Rendering on the GPU, together with the compositor (#4).
- [ ] Generators: clips whose picture is computed from parameters instead of
      read from a media file, and the **Generators** browser tab. — [#20](https://github.com/very-doge-wow/framework/issues/20)
  - [x] Solid colour, linear gradient and radial gradient clips:
        dragged from the Generators tab onto a video lane (or double-clicked to
        add at the playhead), trimmed, split, moved, layered, faded,
        transformed and used in transitions like any video clip; colours are
        edited in the inspector; stored in the project file (format version
        6); identical in preview and export.
  - [x] The Generators tab has a collapsible section per kind of generator
        (Colours, Gradients, and a planned Titles section); new kinds get
        their own section.
  - [x] The line of a linear gradient is two points, drawn over the preview:
        drag its end points, or use **Draw** in the inspector and drag out a
        new line (Shift snaps to 15°). The first colour holds up to the
        start, the second one from the end; the points may lie outside the
        picture. The inspector also has the angle and **Fit**, which
        stretches the line over the whole picture.
  - [ ] Text generator (phase 3, [#8](https://github.com/very-doge-wow/framework/issues/8)):
        reuses the same mechanism, a new `Generator` variant plus its
        inspector section.
- [x] Export UX: profile picker, custom profile editor (resolution, fps,
      bitrate), saved user presets, background rendering with progress and
      cancel. — [#7](https://github.com/very-doge-wow/framework/issues/7)
- [x] Project settings: the target resolution (aspect ratio, resolution,
      width and height) and frame rate and the preview resolution and frame
      rate are saved in the project (File → Project settings…). The preview
      has the aspect ratio of the target instead of always 16:9, and the
      export, in the app and on the command line, uses the project's picture
      format, so what the preview shows is what is rendered. Choosing an
      export preset sets the project's picture. The settings window shows
      the picture to scale, has the export's preset browser (search,
      orientation, resolution and frame-rate filters) that expands to its
      right (save, delete and apply presets; Apply sets the picture and
      closes it), and a Swap button for width and height, next to all the
      individual settings. The Export window expands the same browser, and
      both windows can be resized while it is open.
      — [#56](https://github.com/very-doge-wow/framework/issues/56)
- [x] `.fwk` project file: Save (references) and Collect and save (embedded
      media). — [#22](https://github.com/very-doge-wow/framework/issues/22)
- [ ] Open `.fwk` projects by double-click: OS file association on macOS,
      Windows and Linux, and opening a project passed on the command line. — [#47](https://github.com/very-doge-wow/framework/issues/47)
- [ ] Keyboard shortcuts: full default set, remappable in Settings. — [#23](https://github.com/very-doge-wow/framework/issues/23)
- [ ] Record audio and video from connected microphones and cameras. — [#24](https://github.com/very-doge-wow/framework/issues/24)
- [x] Native macOS menu bar (File, Edit, Timeline) from the same menu
      definition as the in-window menu bar on Windows/Linux.
- [ ] Consolidate clips: join through edits, compound clips, render in
      place. — [#35](https://github.com/very-doge-wow/framework/issues/35)
- [x] "Set clip duration…" in the clip context menu: trims or extends a clip
      (and its group) from its current start. — [#43](https://github.com/very-doge-wow/framework/issues/43)
- [ ] UI redesign: design system (palette, typography, spacing, motion),
      bundled UI font and icon set, custom controls, cleaner layout; mockups
      approved by the maintainer first. — [#29](https://github.com/very-doge-wow/framework/issues/29)

Acceptance: a user can assemble, cut and layer a multi-track edit with images
and music, play it back smoothly at 1080p, and export it.

## Phase 3 – Titles and text (2–4 sessions) — [#8](https://github.com/very-doge-wow/framework/issues/8)

- [ ] Text clips on the timeline: font, size, colour, outline, shadow, background box.
- [ ] Title templates (lower thirds, centred title, end card) and in/out animations.
- [ ] GPU text rendering with proper shaping (bidi, emoji) and bundled open-licence fonts.

## Phase 4 – Colour and automatic white balance (3–5 sessions) — [#9](https://github.com/very-doge-wow/framework/issues/9)

- [ ] Colour-managed pipeline (BT.709/BT.2020 aware, linear-light compositing).
- [ ] Manual white balance / tint / exposure controls per clip.
- [ ] Automatic white balance with weighting modes: neutral (grey world),
      natural skin tones (skin-tone detection weighting), cinematic (warm/teal
      bias), and user-adjustable strength.
- [ ] Analysis runs in the background and results are cached per clip.
- [ ] Colour grading: colour wheels, curves, `.cube` LUTs, HSL qualifiers,
      scopes (waveform, parade, vectorscope, histogram), grade presets. — [#28](https://github.com/very-doge-wow/framework/issues/28)

## Phase 5 – Piece-to-camera mode (8–12 sessions)

- [ ] Speech analysis: on-device transcription with word timestamps, plus
      prosody features (loudness, pitch, speaking rate, pauses). — [#10](https://github.com/very-doge-wow/framework/issues/10)
- [ ] Face analysis: on-device face detection and tracking to frame zooms on
      the subject. — [#11](https://github.com/very-doge-wow/framework/issues/11)
- [ ] Emphasis detection that classifies moments by type (e.g. loudness peak,
      pitch accent, keyword, pause/beat) and generates zoom-in/zoom-out
      keyframes centred on the face. — [#12](https://github.com/very-doge-wow/framework/issues/12)
- [ ] An "emphasis" lane in the timeline where every detected emphasis is
      visible by type and can be moved, retimed, retyped, disabled or added
      manually; zooms update live. — [#13](https://github.com/very-doge-wow/framework/issues/13)

Models must run locally (e.g. via ONNX Runtime or candle) and have licences
compatible with GPL-3.0 redistribution.

## Phase 6 – Performance, packaging and polish (5–10+ sessions)

- [ ] Hardware decode/encode: VideoToolbox (macOS), NVENC/QSV/AMF (Windows),
      VAAPI/NVENC (Linux), with automatic fallback to software. — [#14](https://github.com/very-doge-wow/framework/issues/14)
- [ ] Profiling and performance budget (4K timeline scrubbing, export speed). — [#15](https://github.com/very-doge-wow/framework/issues/15)
- [ ] Installers and signing: macOS notarised .dmg (universal), Windows signed
      installer, Linux AppImage/Flatpak; bit-for-bit reproducible release
      verification. — [#16](https://github.com/very-doge-wow/framework/issues/16)
- [ ] UI/UX polish: themes, keyboard shortcuts, accessibility, onboarding
      (visual design in #29). — [#17](https://github.com/very-doge-wow/framework/issues/17)
- [ ] In-app auto-update from GitHub Releases with checksum verification.
      Manual install commands: [INSTALLING.md](INSTALLING.md). — [#27](https://github.com/very-doge-wow/framework/issues/27)

## CI hardening (cross-cutting)

- [ ] Security scans: RustSec advisories, FFmpeg/x264 CVEs, npm audit,
      workflow analysis, CodeQL, SBOM per release. — [#32](https://github.com/very-doge-wow/framework/issues/32)
- [ ] Secret scanning: gitleaks on PRs and full history, GitHub push
      protection. — [#33](https://github.com/very-doge-wow/framework/issues/33)
- [ ] Lint job: Rust (fmt, clippy, docs), shell, Markdown, workflows, TOML,
      spelling; `scripts/lint.sh` for local runs. — [#34](https://github.com/very-doge-wow/framework/issues/34)

## Later

- [ ] More output formats (HEVC, AV1, ProRes/MOV, WebM, audio-only). — [#18](https://github.com/very-doge-wow/framework/issues/18)
