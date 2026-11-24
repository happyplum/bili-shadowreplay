use super::*;

/// Left edge of the white block at mid-height, one observation per decoded
/// frame. Compression noise alone cannot move this high-contrast edge.
async fn edges(path: &Path) -> Vec<usize> {
    let decoded = ffmpeg_command()
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-vf",
            "crop=256:2:0:48",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "gray",
            "-f",
            "rawvideo",
            "-",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        decoded.status.success(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    decoded
        .stdout
        .chunks_exact(512)
        .map(|frame| frame[..256].iter().position(|&pixel| pixel > 150).unwrap())
        .collect()
}

async fn moving_source(directory: &Path) -> PathBuf {
    let path = directory.join("moving.mp4");
    run_ffmpeg(&[
        "-f", "lavfi", "-i",
        "nullsrc=s=256x96:r=24:d=3,geq=lum='if(between(X,mod(4*N,208),mod(4*N,208)+31)*between(Y,24,71),235,16)':cb=128:cr=128",
        "-f", "lavfi", "-i", "sine=f=800:r=48000:d=3",
        "-c:v", "libx264", "-crf", "0", "-c:a", "aac",
    ], &path).await;
    path
}

#[tokio::test]
async fn motion_interpolation_adds_intermediate_positions_without_changing_audio_or_cuts() {
    let directory = tempfile::tempdir().unwrap();
    let source = moving_source(directory.path()).await;
    let source_edges = edges(&source).await;
    let output = directory.path().join("render.mp4");
    let cache = directory.path().join("segments");
    let main = RenderClip {
        path: source,
        start: 0.5,
        duration: 2.0,
        file_duration: 3.0,
        ..clip(true, 24.0)
    };
    let mut project = ProjectRender {
        output: &output,
        overlays: Vec::new(),
        segment_cache: Some(&cache),
        ..job(vec![main], 0.0, 0.0)
    };
    project.render_settings.codec = crate::project::VideoCodec::H264;
    let limits = SegmentLimits {
        seconds: 1.0,
        parts: 16,
    };
    for enabled in [false, true] {
        project.render_settings.frame_interpolation = enabled;
        let stats = render_with_encoder(&NoopReporter, &project, limits, "libx264")
            .await
            .unwrap();
        assert_eq!((stats.segments, stats.reused), (2, 0));
        let positions = edges(&output).await;
        let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
        assert_eq!(metadata.fps, if enabled { 60.0 } else { 24.0 });
        assert!(
            (metadata.duration - 2.0).abs() < 0.025,
            "{}",
            metadata.duration
        );
        assert_eq!(metadata.audio_codec, "aac");
        let timing = ffmpeg_utils::ffprobe_command()
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=start_time,duration",
                "-of",
                "csv=p=0",
            ])
            .arg(&output)
            .output()
            .await
            .unwrap();
        assert!(timing.status.success());
        let times: Vec<f64> = std::str::from_utf8(&timing.stdout)
            .unwrap()
            .trim()
            .split(',')
            .map(|s| s.parse().unwrap())
            .collect();
        assert!(
            times[0].abs() < 0.001 && (times[1] - 2.0).abs() < 0.025,
            "{times:?}"
        );
        let mut samples = 0;
        for entry in std::fs::read_dir(&cache).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "wav") {
                let mut wav = hound::WavReader::open(path).unwrap();
                samples += wav.duration();
                assert!(wav
                    .samples::<i16>()
                    .take(9600)
                    .any(|v| v.unwrap().unsigned_abs() > 1000));
            }
        }
        assert_eq!(samples, 96_000);
        eprintln!(
            "motion={enabled} fps={} frames={} duration={} pcm_samples={samples} edges={:?}",
            metadata.fps,
            positions.len(),
            metadata.duration,
            &positions[positions.len() / 2..][..3]
        );
        if enabled {
            assert_eq!(positions.len(), 120);
            // Compare with *both* decoded source neighbors, around a segment
            // boundary. Merely raising the encoder rate cannot pass this.
            assert_eq!(positions[60], source_edges[36]);
            assert!(
                source_edges[36] < positions[61] && positions[61] < source_edges[37],
                "source {:?}, render {:?}",
                &source_edges[35..39],
                &positions[58..65]
            );
            assert_eq!(positions.last(), source_edges.get(59));
        } else {
            assert_eq!(positions, source_edges[12..60]);
        }
    }
}

#[tokio::test]
async fn single_picture_before_a_jump_holds_until_the_cut() {
    let directory = tempfile::tempdir().unwrap();
    let source = moving_source(directory.path()).await;
    let source_edges = edges(&source).await;
    let output = directory.path().join("cut.mp4");
    // 2.99s is before the container ends, but after its final picture.
    let clips = [(0.0, 1.0 / 24.0), (1.0, 0.5), (2.99, 0.25)].map(|(start, duration)| RenderClip {
        path: source.clone(),
        start,
        duration,
        file_duration: 3.0,
        ..clip(false, 24.0)
    });
    let mut project = ProjectRender {
        output: &output,
        overlays: Vec::new(),
        ..job(clips.into(), 0.0, 0.0)
    };
    project.render_settings.frame_interpolation = true;
    render_with_encoder(&NoopReporter, &project, SEGMENT_LIMITS, "libx264")
        .await
        .unwrap();
    let positions = edges(&output).await;
    assert_eq!(positions.len(), 48);
    assert_eq!(positions[..3], [source_edges[0]; 3]);
    assert_eq!(positions[3], source_edges[24]);
    assert_eq!(positions[33..], [source_edges[71]; 15]);
}

#[tokio::test]
async fn high_rate_sources_keep_the_legacy_cap_and_selected_frames() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("render.mp4");
    for rate in [60, 120] {
        let source = directory.path().join(format!("{rate}.mp4"));
        // Smaller than MCI's minimum height: accidentally enabling MCI for
        // either source also fails at filter configuration.
        run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=s=64x16:r={rate}:d=0.5"),
                "-c:v",
                "libx264",
            ],
            &source,
        )
        .await;
        let mut project = ProjectRender {
            output: &output,
            overlays: Vec::new(),
            ..job(
                vec![RenderClip {
                    path: source,
                    start: 0.0,
                    duration: 0.5,
                    file_duration: 0.5,
                    ..clip(false, f64::from(rate))
                }],
                0.0,
                0.0,
            )
        };
        let mut control = Vec::new();
        for enabled in [false, true] {
            project.render_settings.frame_interpolation = enabled;
            render_with_encoder(&NoopReporter, &project, SEGMENT_LIMITS, "libx264")
                .await
                .unwrap();
            let decoded = ffmpeg_command()
                .args(["-v", "error", "-i"])
                .arg(&output)
                .args([
                    "-map",
                    "0:v:0",
                    "-fps_mode",
                    "passthrough",
                    "-pix_fmt",
                    "gray",
                    "-f",
                    "rawvideo",
                    "-",
                ])
                .output()
                .await
                .unwrap();
            assert!(decoded.status.success());
            assert_eq!(decoded.stdout.len(), 30 * 64 * 16);
            if enabled {
                assert_eq!(decoded.stdout, control);
            } else {
                control = decoded.stdout;
            }
        }
    }
}
