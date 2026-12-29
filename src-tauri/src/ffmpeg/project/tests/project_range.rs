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
/// their files to check the original picture and audio cut points and
/// compare the waveform with the same interval of a full export.
#[tokio::test]
#[ignore = "requires FFmpeg/ffprobe with libx264"]
async fn project_range_exports_selected_picture_and_original_sound() {
    let dir = tempfile::tempdir().unwrap();
    let red = dir.path().join("red.mp4");
    let blue = dir.path().join("blue.mp4");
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
                duration: 1.0,
                fps: 20.0,
                ..timed("second", 1.0)
            },
        ],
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
        // Ignore the AAC encoder's boundary windows/padding, not clip timing.
        for i in (2048..len - 2048).step_by(2048) {
            let error = (i..i + 1024)
                .map(|n| (f64::from(samples[n]) - f64::from(reference[base + n])).powi(2))
                .sum::<f64>();
            assert!(
                (error / 1024.0).sqrt() < 140.0,
                "different original audio at sample {i}"
            );
        }
    }
}
