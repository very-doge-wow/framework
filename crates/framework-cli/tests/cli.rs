use clap::Parser;
use framework_cli::{Cli, resolve_export, resolve_profile, run};
use std::path::PathBuf;

fn dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("framework-cli-tests-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn exec(args: &[&str]) -> anyhow::Result<String> {
    let mut out = Vec::new();
    let mut argv = vec!["framework-cli"];
    argv.extend_from_slice(args);
    run(Cli::try_parse_from(argv)?, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn profiles_lists_builtins() {
    let out = exec(&["profiles"]).unwrap();
    assert!(out.contains("1080p30"));
    assert!(out.contains("vertical-1080p30"));
    assert_eq!(
        out.lines().count(),
        framework_core::ExportProfile::builtin().len()
    );
}

#[test]
fn resolve_profile_overrides_and_validation() {
    let p = resolve_profile("720p30", Some(640), Some(360), Some(25), Some(1500)).unwrap();
    assert_eq!((p.video.width, p.video.height), (640, 360));
    assert_eq!(p.video.frame_rate.num, 25);
    assert_eq!(p.video.bitrate_kbps, 1500);
    assert!(resolve_profile("nope", None, None, None, None).is_err());
    assert!(resolve_profile("720p30", Some(641), None, None, None).is_err());
    assert!(resolve_profile("720p30", None, None, Some(0), None).is_err());
    assert!(resolve_profile("720p30", None, None, None, Some(0)).is_err());
}

#[test]
fn exports_follow_the_project_unless_a_profile_is_named() {
    use framework_core::{ProjectSettings, Rational};
    let mut settings = ProjectSettings::default();
    settings.set_aspect(9, 16);
    settings.frame_rate = Rational::new(24, 1);
    let p = resolve_export(&settings, None, None, None, None, None).unwrap();
    assert_eq!((p.video.width, p.video.height), (1080, 1920));
    assert_eq!(p.video.frame_rate, Rational::new(24, 1));
    assert_eq!(p.video.bitrate_kbps, 12_000);
    // Overrides still win, and a named profile is used as it is.
    let p = resolve_export(&settings, None, Some(540), None, Some(60), Some(900)).unwrap();
    assert_eq!((p.video.width, p.video.height), (540, 1920));
    assert_eq!((p.video.frame_rate.num, p.video.bitrate_kbps), (60, 900));
    let p = resolve_export(&settings, Some("720p30"), None, None, None, None).unwrap();
    assert_eq!((p.video.width, p.video.height), (1280, 720));
    assert!(resolve_export(&settings, Some("nope"), None, None, None, None).is_err());
    // Odd sizes in the project are rounded down to what the encoder accepts,
    // and the bitrate follows the number of pixels.
    settings.width = 1001;
    settings.height = 563;
    let p = resolve_export(&settings, None, None, None, None, None).unwrap();
    assert_eq!((p.video.width, p.video.height), (1000, 562));
    assert_eq!(
        u64::from(p.video.bitrate_kbps),
        12_000_u64 * 1000 * 562 / (1920 * 1080)
    );
    // A size with a preset has its bitrate: 4K is not starved at 12 Mbit/s.
    settings.width = 3840;
    settings.height = 2160;
    let p = resolve_export(&settings, None, None, None, None, None).unwrap();
    assert_eq!(p.video.bitrate_kbps, 45_000);
    // The bitrate of tiny pictures does not drop to nothing.
    settings.width = 16;
    settings.height = 16;
    let p = resolve_export(&settings, None, None, None, None, None).unwrap();
    assert_eq!(p.video.bitrate_kbps, 500);
}

#[test]
fn a_vertical_project_exports_vertically_by_default() {
    let d = dir();
    let image = d.join("vertical.png");
    framework_media::synthetic::write_test_png(&image, (16, 16), [1, 2, 3]).unwrap();
    let project = d.join("vertical.fwk");
    let mut p = framework_core::Project::new("Vertical");
    p.settings.width = 36;
    p.settings.height = 64;
    p.settings.frame_rate = framework_core::Rational::new(10, 1);
    let info = framework_media::probe(&image).unwrap();
    let media = p.add_media(framework_core::MediaAsset::new(image, info));
    p.place_media(media).unwrap();
    p.save(&project).unwrap();
    let project = project.to_str().unwrap();
    let info = exec(&["info", project]).unwrap();
    assert!(info.contains("picture: 36x64 (9:16) @ 10 fps"), "{info}");

    let out = d.join("vertical.mp4");
    exec(&["export", project, "-o", out.to_str().unwrap()]).unwrap();
    let v = framework_media::probe(&out).unwrap().video.unwrap();
    assert_eq!((v.width, v.height), (36, 64));
    assert_eq!(v.frame_rate, framework_core::Rational::new(10, 1));
    // A named profile or a size is still honoured, with a warning on stderr.
    exec(&[
        "export",
        project,
        "-o",
        out.to_str().unwrap(),
        "--width",
        "64",
        "--height",
        "36",
    ])
    .unwrap();
    let v = framework_media::probe(&out).unwrap().video.unwrap();
    assert_eq!((v.width, v.height), (64, 36));
}

#[test]
fn new_info_probe_export_round_trip() {
    let d = dir();
    let video = d.join("in.mp4");
    let image = d.join("in.png");
    framework_media::synthetic::write_test_video(&video, (64, 36), 10, 10, true).unwrap();
    framework_media::synthetic::write_test_png(&image, (16, 16), [1, 2, 3]).unwrap();
    let project = d.join("p.fwk");
    let p = project.to_str().unwrap();

    let probe = exec(&["probe", video.to_str().unwrap()]).unwrap();
    assert!(probe.contains("\"kind\": \"video\""));

    exec(&[
        "new",
        p,
        video.to_str().unwrap(),
        image.to_str().unwrap(),
        "--name",
        "Demo",
    ])
    .unwrap();
    let info = exec(&["info", p]).unwrap();
    assert!(info.starts_with("Demo: 00:00:06."), "{info}");
    assert!(info.contains("V1 (Video): 2 clip(s)"));

    // Default name comes from the file stem.
    let unnamed = d.join("unnamed.fwk");
    exec(&["new", unnamed.to_str().unwrap()]).unwrap();
    assert!(
        exec(&["info", unnamed.to_str().unwrap()])
            .unwrap()
            .starts_with("unnamed:")
    );

    let out = d.join("out.mp4");
    let msg = exec(&[
        "export",
        p,
        "-o",
        out.to_str().unwrap(),
        "-p",
        "draft-540p",
        "--width",
        "64",
        "--height",
        "64",
        "--fps",
        "10",
        "--bitrate",
        "300",
    ])
    .unwrap();
    assert!(msg.contains("wrote"));
    let info = framework_media::probe(&out).unwrap();
    assert_eq!(info.video.unwrap().width, 64);

    assert!(exec(&["export", p, "-o", out.to_str().unwrap(), "-p", "bogus"]).is_err());
    assert!(exec(&["probe", "/nope.mp4"]).is_err());
    assert!(exec(&["new", d.join("x.json").to_str().unwrap(), "/nope.mp4"]).is_err());
    assert!(exec(&["info", "/nope.json"]).is_err());

    let collected = d.join("collected.fwk");
    let msg = exec(&["collect", p, collected.to_str().unwrap()]).unwrap();
    assert!(msg.contains("embedded media"));
    std::fs::remove_file(&video).unwrap();
    let info = exec(&["info", collected.to_str().unwrap()]).unwrap();
    assert!(info.contains("V1 (Video): 2 clip(s)"));
    assert!(exec(&["collect", p, d.join("no/dir/x.fwk").to_str().unwrap()]).is_err());
}

#[test]
fn self_test_passes() {
    let out = exec(&["self-test", dir().join("self").to_str().unwrap()]).unwrap();
    assert!(out.contains("self-test OK"), "{out}");
}
