//! Cut a marked project window out of one main-track clip without re-encoding.
//!
//! The window is mapped back to the material it spans and trimmed by stream
//! copy. Nothing is drawn, mixed or burned: subtitles, overlays and extra
//! sounds are left to the final export. The cut keeps the packets from the
//! keyframe before the in point on, and the container hides that preroll, so
//! playback starts at the in point and ends exactly where asked.
//!
//! A window over several clips is refused rather than joined: a copy concat
//! applies only the first file's edit lists and side data, so later pieces
//! would leak hidden preroll, overshoot the out point with B-frames and decode
//! their AAC priming as sound. The rendered export joins them.

use std::path::{Path, PathBuf};

use crate::ffmpeg::clip::trim_video_with_timing;
use crate::progress::progress_reporter::ProgressReporterTrait;
use crate::project::{ProjectExportRange, Timeline};

/// Why a window cannot be cut by stream copy; the final export renders it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum QuickCutBlocked {
    #[error("该区间包含叠加的画面、文字或贴纸，请用「导出为素材」")]
    Overlay,
    #[error("该区间包含额外加入的音频，请用「导出为素材」")]
    ExtraAudio,
    #[error("该区间内的片段调整了音量，请用「导出为素材」")]
    ClipVolume,
    #[error("该区间跨越了多个片段，无法无重编码拼接，请用「导出为素材」")]
    SpansClips,
    #[error("该区间不在主轨道的画面内")]
    OffMainTrack,
}

/// The part of one material file a quick cut keeps, in material time.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QuickCutPiece {
    pub material_id: i64,
    pub start: f64,
    pub duration: f64,
}

/// The main-track clip a window spans.
///
/// Main-track clips play back to back, so a clip starts where the previous ones
/// end. A window is cut by stream copy only while it is a plain span of ONE
/// clip: overlays and extra sounds on the window, or a clip played at another
/// volume, cannot be reproduced by copying packets, and a window over several
/// clips would have to be joined (see [`plan`]).
pub(crate) fn plan(
    timeline: &Timeline,
    range: ProjectExportRange,
) -> Result<Vec<QuickCutPiece>, QuickCutBlocked> {
    if timeline
        .placed_overlays()
        .iter()
        .any(|overlay| overlay.start < range.end && overlay.end > range.start)
    {
        return Err(QuickCutBlocked::Overlay);
    }
    if timeline
        .placed_audio()
        .iter()
        .any(|audio| audio.start < range.end && audio.end > range.start)
    {
        return Err(QuickCutBlocked::ExtraAudio);
    }
    let mut pieces = Vec::new();
    let mut offset: f64 = 0.0;
    for clip in &timeline.clips {
        let length = clip.duration();
        let start = offset.max(range.start);
        let end = (offset + length).min(range.end);
        if start < end {
            if clip.volume != 1.0 {
                return Err(QuickCutBlocked::ClipVolume);
            }
            pieces.push(QuickCutPiece {
                material_id: clip.material_id,
                start: clip.start + (start - offset),
                duration: end - start,
            });
        }
        offset += length;
    }
    if pieces.is_empty() {
        return Err(QuickCutBlocked::OffMainTrack);
    }
    // A join by stream copy cannot be made exact: the concat applies only the
    // first file's edit lists and side data, so later pieces leak the preroll
    // hidden behind their in points, overshoot the out point with B-frames and
    // decode their AAC priming as sound. One piece is exact; several are the
    // rendered export's job.
    if pieces.len() > 1 {
        return Err(QuickCutBlocked::SpansClips);
    }
    Ok(pieces)
}

/// Where each cut piece actually begins in its material: the in point, or the
/// keyframe before it when the trim had to keep preroll to decode from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QuickCutCoverage {
    pub material_id: i64,
    /// First material time retained in the piece: the keyframe the decoder
    /// reads before the in point, which playback then skips.
    pub start: f64,
    /// Material time the piece plays until.
    pub end: f64,
}

/// Trim the window's one piece by stream copy into `output`, reporting
/// where in its material the cut begins reading.
pub(crate) async fn render<R: ProgressReporterTrait>(
    reporter: Option<&R>,
    pieces: &[QuickCutPiece],
    file: impl Fn(i64) -> Result<PathBuf, String>,
    output: &Path,
    _directory: &Path,
) -> Result<Vec<QuickCutCoverage>, String> {
    let [piece] = pieces else {
        return Err(QuickCutBlocked::SpansClips.to_string());
    };
    let source = file(piece.material_id)?;
    // The trim seeks on the container's clock, while the retained packet's time
    // is reported on the video stream's own; bring it back to the container's
    // clock so it can be reported beside the in point.
    let origin = {
        let probe = ffmpeg_utils::probe_media(&source).await?;
        probe.video_start_time.unwrap_or(0.0) - probe.container_start_time.unwrap_or(0.0)
    };
    let result = trim_video_with_timing(
        reporter,
        &source,
        output,
        piece.start,
        piece.duration,
        ffmpeg_utils::NegativeTs::Auto,
    )
    .await
    .map_err(|error| format!("截取片段失败: {error}"))?;
    // The first retained packet is the keyframe before the in point, which the
    // cut's edit list hides: playback starts at the in point exactly.
    let retained = result
        .copied_video_start
        .map_or(piece.start, |start| start + origin);
    Ok(vec![QuickCutCoverage {
        material_id: piece.material_id,
        start: retained,
        end: piece.start + piece.duration,
    }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{AudioItem, AudioSource, AudioTrack, Overlay, OverlayContent, OverlayTrack, TimelineClip, TrackKind};

    fn clip(id: &str, material_id: i64, start: f64, end: f64) -> TimelineClip {
        TimelineClip {
            id: id.into(),
            material_id,
            start,
            end,
            volume: 1.0,
        }
    }

    fn timeline(clips: Vec<TimelineClip>) -> Timeline {
        Timeline {
            clips,
            ..Timeline::default()
        }
    }

    fn piece(material_id: i64, start: f64, duration: f64) -> QuickCutPiece {
        QuickCutPiece {
            material_id,
            start,
            duration,
        }
    }

    fn window(start: f64, end: f64) -> ProjectExportRange {
        ProjectExportRange { start, end }
    }

    #[test]
    fn a_window_inside_one_clip_maps_to_that_clips_material_time() {
        // The second clip starts at 30 s of project time and plays its material from 5 s.
        let timeline = timeline(vec![clip("a", 1, 0.0, 30.0), clip("b", 2, 5.0, 45.0)]);
        let pieces = plan(&timeline, window(34.0, 40.0)).unwrap();
        assert_eq!(pieces, vec![piece(2, 5.0 + 4.0, 6.0)]);
    }

    #[test]
    fn a_window_across_a_clip_boundary_is_refused() {
        // A copy concat cannot join pieces exactly, so a window over two clips
        // is the rendered export's job, whichever materials they play.
        let two_materials = timeline(vec![clip("a", 1, 2.0, 12.0), clip("b", 2, 0.0, 20.0)]);
        assert_eq!(
            plan(&two_materials, window(8.0, 12.0)).unwrap_err(),
            QuickCutBlocked::SpansClips
        );
        let same_material = timeline(vec![clip("a", 1, 0.0, 10.0), clip("b", 1, 10.0, 30.0)]);
        assert_eq!(
            plan(&same_material, window(8.0, 12.0)).unwrap_err(),
            QuickCutBlocked::SpansClips
        );
        // A window that ends exactly on the boundary belongs to the first clip.
        assert_eq!(
            plan(&two_materials, window(8.0, 10.0)).unwrap(),
            vec![piece(1, 2.0 + 8.0, 2.0)]
        );
    }

    #[test]
    fn a_window_past_the_main_track_is_rejected() {
        let timeline = timeline(vec![clip("a", 1, 0.0, 10.0)]);
        assert_eq!(
            plan(&timeline, window(12.0, 15.0)).unwrap_err(),
            QuickCutBlocked::OffMainTrack
        );
    }

    #[test]
    fn overlays_on_the_window_block_the_cut() {
        let mut timeline = timeline(vec![clip("a", 1, 0.0, 30.0)]);
        timeline.tracks.push(OverlayTrack {
            id: "t".into(),
            kind: Some(TrackKind::Video),
            items: vec![Overlay {
                id: "pip".into(),
                animation: Default::default(),
                keyframes: vec![],
                graphic_role: None,
                clip_id: "a".into(),
                start: 5.0,
                duration: 3.0,
                content: OverlayContent::Text {
                    element: serde_json::json!({ "x": 0, "y": 0 }),
                },
            }],
        });
        assert_eq!(
            plan(&timeline, window(4.0, 8.0)).unwrap_err(),
            QuickCutBlocked::Overlay
        );
        // The same window clear of the overlay is cut.
        assert_eq!(
            plan(&timeline, window(10.0, 20.0)).unwrap(),
            vec![piece(1, 10.0, 10.0)]
        );
    }

    #[test]
    fn extra_sounds_on_the_window_block_the_cut() {
        let mut timeline = timeline(vec![clip("a", 1, 0.0, 30.0)]);
        timeline.audio_tracks.push(AudioTrack {
            id: "music".into(),
            items: vec![AudioItem {
                id: "bgm".into(),
                clip_id: "a".into(),
                start: 5.0,
                duration: 3.0,
                source: AudioSource::File { audio_id: 7 },
                source_start: 0.0,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                duck_db: 0.0,
            }],
        });
        assert_eq!(
            plan(&timeline, window(4.0, 8.0)).unwrap_err(),
            QuickCutBlocked::ExtraAudio
        );
        assert_eq!(
            plan(&timeline, window(10.0, 20.0)).unwrap(),
            vec![piece(1, 10.0, 10.0)]
        );
    }

    #[test]
    fn a_clip_played_at_another_volume_blocks_the_cut() {
        let mut quiet = clip("a", 1, 0.0, 30.0);
        quiet.volume = 0.5;
        let timeline = timeline(vec![quiet]);
        assert_eq!(
            plan(&timeline, window(1.0, 2.0)).unwrap_err(),
            QuickCutBlocked::ClipVolume
        );
    }

    /// A 30 fps source with a keyframe every 2 s, 30 s long, with sound,
    /// encoded at `preset` (ultrafast has no B-frames; medium does).
    async fn gop_source_at(directory: &Path, name: &str, preset: &str) -> PathBuf {
        let source = directory.join(name);
        let generated = ffmpeg_utils::ffmpeg_command()
            .args([
                "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=30",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=30",
                "-c:v", "libx264", "-preset", preset, "-g", "60", "-keyint_min", "60",
                "-sc_threshold", "0", "-c:a", "aac", "-y",
            ])
            .arg(&source)
            .output()
            .await
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        source
    }

    async fn gop_source(directory: &Path) -> PathBuf {
        gop_source_at(directory, "gop.mp4", "ultrafast").await
    }

    /// The presentation time of the last picture a file shows.
    async fn last_picture_time(path: &Path) -> f64 {
        let output = ffmpeg_utils::ffprobe_command()
            .args([
                "-v", "error", "-select_streams", "v:0", "-show_frames",
                "-show_entries", "frame=pts_time", "-of", "csv=p=0",
            ])
            .arg(path)
            .output()
            .await
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        text.trim().lines().last().unwrap().trim().parse().unwrap()
    }

    /// SHA-256 of the first picture a file shows, as a decoder sees it.
    async fn first_picture(path: &Path) -> String {
        let output = ffmpeg_utils::ffmpeg_command()
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-map", "0:v:0", "-frames:v", "1", "-f", "hash", "-hash", "sha256", "-"])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .to_owned()
    }

    /// SHA-256 of the picture a file shows at `seconds`.
    async fn picture_at(path: &Path, seconds: f64) -> String {
        let output = ffmpeg_utils::ffmpeg_command()
            .args(["-v", "error", "-ss"])
            .arg(seconds.to_string())
            .arg("-i")
            .arg(path)
            .args(["-map", "0:v:0", "-frames:v", "1", "-f", "hash", "-hash", "sha256", "-"])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .to_owned()
    }

    async fn video_frame_count(path: &Path) -> usize {
        let output = ffmpeg_utils::ffprobe_command()
            .args([
                "-v", "error", "-select_streams", "v:0", "-count_frames",
                "-show_entries", "stream=nb_read_frames", "-of", "csv=p=0",
            ])
            .arg(path)
            .output()
            .await
            .unwrap();
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    #[tokio::test]
    async fn a_cut_plays_from_the_in_point_frame_and_ends_exactly_at_the_out_point() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let source = gop_source(directory.path()).await;
        let files = |id: i64| Ok::<_, String>(if id == 1 { source.clone() } else { unreachable!() });
        let output = directory.path().join("cut.mp4");
        // 10.5 s is half a second past the keyframe at 10 s.
        let coverage = render(
            None::<&Reporter>,
            &[piece(1, 10.5, 9.5)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap();
        // The first picture is the source's frame at the in point, not the
        // keyframe before it; the cut has exactly the 9.5 s of frames asked for.
        assert_eq!(
            first_picture(&output).await,
            picture_at(&source, 10.5).await
        );
        assert_ne!(
            first_picture(&output).await,
            picture_at(&source, 10.0).await
        );
        assert_eq!(video_frame_count(&output).await, 285);
        let probe = ffmpeg_utils::probe_media(&output).await.unwrap();
        let duration = probe.container_duration.unwrap();
        assert!((9.5..=9.6).contains(&duration), "duration {duration}");
        // The retained keyframe is reported as where the piece begins reading.
        assert_eq!(coverage[0].material_id, 1);
        assert!((10.0 - 0.05..=10.0 + 0.05).contains(&coverage[0].start), "{coverage:?}");
        assert_eq!(coverage[0].end, 20.0);
    }

    /// With B-frames the last pictures' decode times precede the out point while
    /// they display after it, and a stream copy keeps them, as every copy tool
    /// does: ffmpeg's own `-t` copy shows the same 287 pictures here, the last
    /// at 9.633 s for a 9.5 s cut. The overshoot is the reorder delay plus the
    /// muxer's padding of the last packet to the sound's frame grid, well inside
    /// a quarter second; the first picture is still the in point.
    #[tokio::test]
    async fn a_cut_of_a_b_frame_source_overshoots_the_out_point_by_a_quarter_second_at_most() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let source = gop_source_at(directory.path(), "bframes.mp4", "medium").await;
        let probe = ffmpeg_utils::probe_media(&source).await.unwrap();
        assert!(probe.video_config.as_ref().map_or(false, |video| video.video_delay > 0));
        let files = |id: i64| Ok::<_, String>(if id == 1 { source.clone() } else { unreachable!() });
        let output = directory.path().join("cut.mp4");
        render(None::<&Reporter>, &[piece(1, 10.5, 9.5)], files, &output, directory.path())
            .await
            .unwrap();
        let last = last_picture_time(&output).await;
        assert!(last < 9.5 + 0.25, "last picture at {last}");
        assert!((285..=287).contains(&video_frame_count(&output).await));
        assert_eq!(first_picture(&output).await, picture_at(&source, 10.5).await);
    }

    #[tokio::test]
    async fn a_cut_whose_video_starts_after_its_sound_reports_the_keyframe_on_the_container_clock() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        // Picture 0.5 s behind the sound: the video stream's own start is then
        // 0.5 s, and a keyframe time read on it must be moved to the container's.
        let source = directory.path().join("late-video.mp4");
        let generated = ffmpeg_utils::ffmpeg_command()
            .args([
                "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=30",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=30",
                "-itsoffset", "0.5", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=30",
                "-map", "2:v", "-map", "1:a",
                "-c:v", "libx264", "-preset", "ultrafast", "-g", "60", "-keyint_min", "60",
                "-sc_threshold", "0", "-c:a", "aac", "-y",
            ])
            .arg(&source)
            .output()
            .await
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let probe = ffmpeg_utils::probe_media(&source).await.unwrap();
        assert!(probe.video_start_time.unwrap() > 0.4, "{:?}", probe.video_start_time);
        let files = |id: i64| Ok::<_, String>(if id == 1 { source.clone() } else { unreachable!() });
        let output = directory.path().join("cut.mp4");
        let coverage = render(
            None::<&Reporter>,
            &[piece(1, 10.5, 2.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap();
        // The retained keyframe, on the container's clock, is the one at 10.5 s
        // of container time minus the video's own 0.5 s offset lands on: it is
        // reported on the same clock as the in point, so it is before it.
        assert!(coverage[0].start <= 10.5, "{coverage:?}");
        assert_eq!(coverage[0].end, 12.5);
        assert_eq!(video_frame_count(&output).await, 60);
    }

    #[tokio::test]
    async fn several_pieces_are_refused_by_render_as_well() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let source = gop_source(directory.path()).await;
        let files = |id: i64| Ok::<_, String>(if id == 1 { source.clone() } else { unreachable!() });
        let output = directory.path().join("joined.mp4");
        let error = render(
            None::<&Reporter>,
            &[piece(1, 10.0, 2.0), piece(1, 4.0, 2.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QuickCutBlocked::SpansClips.to_string());
        assert!(!output.exists());
    }
}
