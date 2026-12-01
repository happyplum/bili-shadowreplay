use super::*;

#[test]
fn project_range_cuts_after_picture_grid_with_both_original_clocks() {
    // One clip split into parts at 25 Hz, then converted to the 60 Hz grid.
    let clips = [timed("source", 3.0)];
    let grid = plan_segments(
        &[PlanClip {
            id: "source",
            duration: 3.0,
        }],
        25.0,
        SegmentLimits {
            seconds: 1.1,
            parts: 16,
        },
    );
    let grid = super::super::interpolation::picture_grid(grid, &clips, 25.0);
    let selected = range::Selection::new(
        &grid,
        60.0,
        ProjectExportRange {
            start: 1.25,
            end: 2.25,
        },
        3.0,
    )
    .unwrap();
    assert_eq!(selected.originals, [1, 2]);
    assert_eq!(selected.first_sample, 60_000);
    let [left, right] = selected.segments.as_slice() else {
        panic!()
    };
    assert_eq!(
        (left.first_frame, left.frames, left.samples),
        (75, 45, 36_000)
    );
    assert_eq!(
        (right.first_frame, right.frames, right.samples),
        (120, 15, 12_000)
    );
    assert_eq!((left.parts[0].skip, left.parts[0].video_skip), (1.25, 1.25));
    let window = super::super::interpolation::window(true, &clips[0], &left.parts[0]).unwrap();
    assert!(window.start < 1.0 && window.end > 1.75, "{window:?}");
    let mut music = sound(0.5, 3.0, 3.125, true);
    music.fade_in = 1.5;
    music.fade_out = 1.0;
    music.duck = vec![(0.5, 1.0), (2.0, 0.5), (3.0, 1.0)];
    let sounds = [music, sound(0.0, 0.1, 0.0, false)];
    let mut mixed = place_sounds(&sounds, &grid);
    selected.cut_sounds(&mut mixed);
    assert_eq!(mixed.len(), 1);
    assert_eq!(
        (mixed[0].first, mixed[0].offset, mixed[0].samples),
        (0, 36_000, 48_000)
    );
    assert_eq!(mixed[0].duck, [(0, 0.75), (36_000, 0.5), (84_000, 1.0)]);
    assert_eq!(mixed[0].seek(), (2.875, 1.0));
    let filter = sound_filter(&mut mixed, 48_000, &mut Vec::new()).unwrap();
    assert!(filter.contains(
        "asetpts=N+36000,afade=t=in:ns=72000,afade=t=out:ss=72000:ns=48000,asetpts=PTS-STARTPTS"
    ));
}

#[test]
fn project_range_keeps_final_frame_and_rounds_positive_subframe_ranges_once() {
    let original = one_segment(&[0.99, 1.01], 30.0);
    let grid = [original];
    let select = |start, end| {
        range::Selection::new(&grid, 30.0, ProjectExportRange { start, end }, 2.0).unwrap()
    };
    let last = select(1.999, 2.0);
    assert_eq!(
        (last.segments[0].first_frame, last.segments[0].frames),
        (59, 1)
    );
    let cross = select(29.0 / 30.0, 1.0);
    let parts = &cross.segments[0].parts;
    assert_eq!((parts[0].frames, parts[0].samples), (1, 1120));
    assert_eq!((parts[1].frames, parts[1].samples), (0, 480));
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264 and minterpolate"]
async fn project_range_matches_full_source_frames_through_interpolation_and_eof() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=black:s=128x72:r=25:d=3,geq=lum='16+mod(N*7,210)':cb=128:cr=128",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-qp",
            "0",
        ],
        &source,
    )
    .await;
    let whole = dir.path().join("whole.mp4");
    let cut = dir.path().join("cut.mp4");
    for (motion, fps) in [(false, 25.0), (true, 60.0)] {
        let mut job = ProjectRender {
            fps: 25.0,
            clips: vec![RenderClip {
                id: "clip".into(),
                path: source.clone(),
                start: 0.51,
                duration: 3.0,
                has_audio: false,
                fps: 25.0,
                file_duration: 3.0,
                volume: 1.0,
            }],
            overlays: vec![],
            sounds: vec![],
            subtitle_ass: None,
            fonts_directory: None,
            danmus: vec![],
            danmu_options: Default::default(),
            render_settings: crate::project::RenderSettings {
                frame_interpolation: motion,
                resolution: crate::project::RenderResolution::Original,
                ..Default::default()
            },
            output: &whole,
            segment_cache: None,
        };
        let limits = SegmentLimits {
            seconds: 1.1,
            parts: 16,
        };
        render_with_encoder(&NoopReporter, &job, limits, "libx264")
            .await
            .unwrap();
        let reference = frame_greys(&whole).await;
        job.output = &cut;
        for (start, end) in [(1.24, 1.64), (2.36, 3.0)] {
            render_selection(
                &NoopReporter,
                &job,
                limits,
                hwaccel::RenderPipeline::cpu("libx264"),
                vec![],
                Some(ProjectExportRange { start, end }),
            )
            .await
            .unwrap();
            let actual = frame_greys(&cut).await;
            let expected = &reference[(start * fps).round() as usize..(end * fps).round() as usize];
            assert_eq!(actual.len(), expected.len());
            for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
                assert!(
                    a.abs_diff(*b) <= 3,
                    "motion={motion} range={start}..{end} frame={i}: {a} vs {b}"
                );
            }
        }
    }
}

/// Two independent public-entry exports cross the main-track cut. Decode
/// their files (not the render plan) to check origin, end, layer timing and
/// the actual mixed waveform against the same interval of a full export.
#[tokio::test]
#[ignore = "requires FFmpeg/ffprobe with libx264 and native system fonts"]
async fn project_range_exports_selected_picture_layers_and_sound() {
    let dir = tempfile::tempdir().unwrap();
    let red = dir.path().join("red.mp4");
    let blue = dir.path().join("blue.mp4");
    let music = dir.path().join("music.wav");
    for (path, color, size, rate) in [(&red, "red", "320x180", 25), (&blue, "blue", "160x90", 20)] {
        run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                &format!("color={color}:s={size}:r={rate}:d=2"),
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=314:sample_rate=48000:duration=2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-c:a",
                "aac",
            ],
            path,
        )
        .await;
    }
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=769:sample_rate=48000:duration=3",
            "-ac",
            "2",
        ],
        &music,
    )
    .await;
    let ass = "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\
        [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
        Style: Default,Arial,130,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,0,0,5,0,0,0,1\n\
        [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
        Dialogue: 0,0:00:01.20,0:00:01.60,Default,,0,0,0,,RANGE\n";
    let full = dir.path().join("full.mp4");
    let first = dir.path().join("first.mp4");
    let second = dir.path().join("second.mp4");
    let job = |output| ProjectRender {
        fps: 25.0,
        clips: vec![
            RenderClip {
                path: red.clone(),
                start: 0.24,
                duration: 1.0,
                fps: 25.0,
                ..timed("first", 1.0)
            },
            RenderClip {
                path: blue.clone(),
                start: 0.1,
                duration: 0.6,
                fps: 20.0,
                ..timed("second", 0.6)
            },
            RenderClip::blank(0.4),
        ],
        overlays: vec![RenderOverlay {
            start: 1.12,
            end: 1.68,
            layer: OverlayLayer::Video(VideoLayer {
                path: red.clone(),
                source_start: 0.04,
                playback_rate: None,
                crop: None,
                motion: None,
                duration: 2.0,
                has_audio: true,
                x: 240.0,
                y: 135.0,
                width: 480.0,
                rotation: 0.0,
                volume: 0.35,
                opacity: 1.0,
            }),
        }],
        sounds: vec![RenderSound {
            path: music.clone(),
            start: 0.1,
            end: 2.0,
            source_start: 0.075,
            volume: 0.8,
            fade_in: 1.3,
            fade_out: 0.6,
            seek: true,
            duck: vec![],
        }],
        subtitle_ass: Some(ass.into()),
        fonts_directory: None,
        danmus: vec![],
        danmu_options: Default::default(),
        render_settings: crate::project::RenderSettings {
            codec: crate::project::VideoCodec::H264,
            resolution: crate::project::RenderResolution::Original,
            ..Default::default()
        },
        output,
        segment_cache: None,
    };
    render_with_encoder(&NoopReporter, &job(&full), SEGMENT_LIMITS, "libx264")
        .await
        .unwrap();
    let reference = mono(&full).await;
    for (output, start, end) in [(&first, 0.8, 1.2), (&second, 0.92, 1.88)] {
        render_project_range_with_resources(
            &NoopReporter,
            job(output),
            ProjectExportRange { start, end },
            vec![],
        )
        .await
        .unwrap();
        let probe = ffmpeg_utils::ffprobe_command()
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=start_time,nb_frames,width,height,avg_frame_rate",
                "-of",
                "json",
            ])
            .arg(output)
            .output()
            .await
            .unwrap();
        assert!(probe.status.success());
        let data: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
        let v = &data["streams"][0];
        assert_eq!(v["start_time"], "0.000000");
        assert_eq!(v["nb_frames"], ((end - start) * 25.0).round().to_string());
        assert_eq!(
            (&v["width"], &v["height"]),
            (&serde_json::json!(320), &serde_json::json!(180))
        );
        assert_eq!(v["avg_frame_rate"], "25/1");
        let bg = |time| area_color(output, time, [272, 140, 32, 24]);
        assert!(bg(0.0).await[0] > 180);
        assert!(bg(1.04 - start).await[2] > 180);
        let samples = mono(output).await;
        let len = ((end - start) * SAMPLE_RATE).round() as usize;
        let base = (start * SAMPLE_RATE).round() as usize;
        // Ignore the AAC encoder's boundary windows/padding, not mix timing.
        for i in (2048..len - 2048).step_by(2048) {
            let error = (i..i + 1024)
                .map(|n| (f64::from(samples[n]) - f64::from(reference[base + n])).powi(2))
                .sum::<f64>();
            assert!(
                (error / 1024.0).sqrt() < 140.0,
                "different mixed audio at sample {i}"
            );
        }
    }
    assert!(area_color(&second, 0.4, [20, 10, 24, 24]).await[0] > 180); // overlay
    assert!(area_color(&second, 0.12, [20, 10, 24, 24]).await[2] > 180); // before overlay
    assert!(area_color(&second, 0.88, [20, 10, 24, 24])
        .await
        .iter()
        .all(|&x| x < 12)); // tail
    for (t, expected) in [(0.12, false), (0.4, true), (0.80, false)] {
        let raw = ffmpeg_command()
            .args(["-v", "error", "-ss", &t.to_string(), "-i"])
            .arg(&second)
            .args([
                "-frames:v",
                "1",
                "-vf",
                "crop=160:72:80:54",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "-",
            ])
            .output()
            .await
            .unwrap();
        assert!(raw.status.success());
        let white = raw
            .stdout
            .chunks_exact(3)
            .filter(|px| px.iter().all(|&c| c > 190))
            .count();
        assert_eq!(white > 20, expected, "{white} white subtitle pixels at {t}");
    }
}
