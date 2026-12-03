//! Cut a marked project window out of the main track without re-encoding.
//!
//! The window is mapped back to the material files it spans, each piece is
//! trimmed by stream copy, and the pieces are joined by copy concat. Nothing
//! is drawn, mixed or burned: subtitles, overlays and extra sounds are left to
//! the final export. A single cut keeps the packets from the keyframe before the
//! in point on, and the container hides that preroll, so playback starts at the
//! in point and ends exactly where asked. A join applies only the first file's
//! edit list, so each joined piece starts at its retained keyframe instead, and
//! reports that in its coverage. Pieces whose decoders, clocks or display a
//! copy concat cannot reconcile are refused rather than published unplayable.

use std::path::{Path, PathBuf};

use crate::ffmpeg::clip::trim_video_with_timing;
use crate::ffmpeg::general::concat_copy_videos;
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
    #[error("该区间跨越了分辨率或编码格式不同的素材，无法无重编码拼接，请用「导出为素材」")]
    IncompatibleStreams,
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

/// The main-track clips a window spans, in project-time order.
///
/// Main-track clips play back to back, so a clip starts where the previous ones
/// end; a window over several clips becomes one piece per clip. Overlays and
/// extra sounds on the window, or a clip played at another volume, cannot be
/// reproduced by copying packets and block the cut.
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

/// The stream shape a copy concat needs every piece to share: dimensions, the
/// video clock, and the whole decoder configuration of both picture and
/// sound, since the first piece's decoders and clocks are imposed on every
/// later one.
#[derive(Debug, Clone, PartialEq)]
struct StreamShape {
    width: u32,
    height: u32,
    video_time_base: Option<(u32, u32)>,
    video_config: Option<ffmpeg_utils::VideoDecoderConfig>,
    audio_config: Option<ffmpeg_utils::AudioDecoderConfig>,
}

impl StreamShape {
    fn of(probe: &ffmpeg_utils::MediaProbe) -> Self {
        Self {
            width: probe.metadata.width,
            height: probe.metadata.height,
            video_time_base: probe.video_time_base,
            video_config: probe.video_config.clone(),
            audio_config: probe.audio_config.clone(),
        }
    }
}

/// Trim each piece by stream copy and join the pieces into `output`, reporting
/// where in its material each piece really starts.
pub(crate) async fn render<R: ProgressReporterTrait>(
    reporter: Option<&R>,
    pieces: &[QuickCutPiece],
    file: impl Fn(i64) -> Result<PathBuf, String>,
    output: &Path,
    directory: &Path,
) -> Result<Vec<QuickCutCoverage>, String> {
    let count = pieces.len();
    let mut cuts = Vec::with_capacity(count);
    let mut coverage = Vec::with_capacity(count);
    let mut shape: Option<StreamShape> = None;
    for (index, piece) in pieces.iter().enumerate() {
        let stage = match count {
            1 => "截取片段".to_string(),
            n => format!("截取片段 {}/{}", index + 1, n),
        };
        let source = file(piece.material_id)?;
        let cut = directory.join(format!("quick-cut-{index}.mp4"));
        let result =
            trim_video_with_timing(reporter, &source, &cut, piece.start, piece.duration, ffmpeg_utils::NegativeTs::Auto)
                .await
                .map_err(|error| format!("{stage}失败: {error}"))?;
        // The first retained packet's time in the material, from the stream's
        // own start: the keyframe the decoder needs, which the cut then hides
        // behind the in point.
        let retained = result.copied_video_start.unwrap_or(piece.start);
        let mut start = piece.start;
        if count > 1 && retained < piece.start {
            // A join applies only the first file's edit list, so preroll hidden
            // in a later piece would play before its in point. A joined piece
            // therefore starts where its retained keyframe is, with the same
            // out point: nothing is hidden, and the join is exact.
            start = retained;
            trim_video_with_timing(
                reporter,
                &source,
                &cut,
                start,
                piece.start + piece.duration - start,
                ffmpeg_utils::NegativeTs::Auto,
            )
            .await
            .map_err(|error| format!("{stage}失败: {error}"))?;
        }
        coverage.push(QuickCutCoverage {
            material_id: piece.material_id,
            start: if count == 1 { retained } else { start },
            end: piece.start + piece.duration,
        });
        let probe = ffmpeg_utils::probe_media(&cut)
            .await
            .map_err(|error| format!("{stage}失败: {error}"))?;
        // A copy concat reads every piece on the first piece's clocks and
        // decodes it with the first piece's audio decoder, so the pieces must
        // share the whole shape.
        let piece_shape = StreamShape::of(&probe);
        if let Some(shape) = &shape {
            if shape != &piece_shape {
                return Err(QuickCutBlocked::IncompatibleStreams.to_string());
            }
        } else {
            shape = Some(piece_shape);
        }
        cuts.push(cut);
    }
    if count == 1 {
        // The pieces are cut into the batch's staging directory, on the same
        // volume as the output, so this is a metadata rename.
        tokio::fs::rename(&cuts[0], output)
            .await
            .map_err(|error| format!("保存快速切片失败: {error}"))?;
        return Ok(coverage);
    }
    concat_copy_videos(reporter, &cuts, output).await?;
    Ok(coverage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Overlay, OverlayContent, OverlayTrack, TimelineClip, TrackKind};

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
    fn a_window_across_a_clip_boundary_becomes_one_piece_per_clip() {
        let timeline = timeline(vec![clip("a", 1, 2.0, 12.0), clip("b", 2, 0.0, 20.0)]);
        let pieces = plan(&timeline, window(8.0, 12.0)).unwrap();
        assert_eq!(
            pieces,
            vec![piece(1, 2.0 + 8.0, 2.0), piece(2, 0.0, 2.0)]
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
        timeline.audio_tracks.push(crate::project::AudioTrack {
            id: "music".into(),
            items: vec![crate::project::AudioItem {
                id: "bgm".into(),
                clip_id: "a".into(),
                start: 5.0,
                duration: 3.0,
                source: crate::project::AudioSource::File { audio_id: 7 },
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

    /// A 30 fps source with a keyframe every 2 s, 30 s long, with sound.
    async fn gop_source(directory: &Path) -> PathBuf {
        let source = directory.join("gop.mp4");
        let generated = ffmpeg_utils::ffmpeg_command()
            .args([
                "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=30",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=30",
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
        source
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
        let duration = ffmpeg_utils::probe_media(&output)
            .await
            .unwrap()
            .container_duration
            .unwrap();
        assert!((9.5..=9.6).contains(&duration), "duration {duration}");
        // The retained keyframe is reported as where the piece begins reading.
        assert_eq!(coverage[0].material_id, 1);
        assert!((10.0 - 0.05..=10.0 + 0.05).contains(&coverage[0].start), "{coverage:?}");
        assert_eq!(coverage[0].end, 20.0);
    }

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video")
    }

    #[tokio::test]
    async fn pieces_of_different_codecs_are_refused_before_any_join() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let fixtures = fixtures();
        let h264 = fixtures.join("subtitle-black.mp4");
        let av1 = fixtures.join("av1-aac.mp4");
        let files = |id: i64| {
            Ok::<_, String>(match id {
                1 => h264.clone(),
                2 => av1.clone(),
                _ => unreachable!(),
            })
        };
        let output = directory.path().join("joined.mp4");
        let error = render(
            None::<&Reporter>,
            &[piece(1, 0.0, 1.0), piece(2, 0.0, 1.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QuickCutBlocked::IncompatibleStreams.to_string());
        assert!(!output.exists());
    }

    /// A red or blue 160x90 30 fps source, 2 s, keyframes every 1 s, on the
    /// given video time base, encoded with `video` encoder arguments (e.g.
    /// `["-c:v", "libx264", "-preset", "ultrafast"]`, or `["-c:v", "mpeg4",
    /// "-profile:v", "3"]`); silent AAC at `sample_rate` with the explicit
    /// channel `layout` when given, no sound otherwise.
    async fn source_with(
        directory: &Path,
        name: &str,
        color: &str,
        timescale: u32,
        video: &[&str],
        audio: Option<(u32, &str)>,
    ) -> PathBuf {
        encode_source(directory, name, color, timescale, video, audio).await
    }

    /// [`source_with`] with an MP4 display rotation in degrees applied by
    /// remuxing the encoded file (`-display_rotation`), or none.
    async fn source_rotated_with(
        directory: &Path,
        name: &str,
        color: &str,
        timescale: u32,
        video: &[&str],
        audio: Option<(u32, &str)>,
        rotation: Option<u32>,
    ) -> PathBuf {
        let plain = encode_source(directory, name, color, timescale, video, audio).await;
        let Some(degrees) = rotation else {
            return plain;
        };
        let rotated = directory.join(format!("{name}-{timescale}-rot{degrees}.mp4"));
        let remuxed = ffmpeg_utils::ffmpeg_command()
            .args(["-v", "error", "-display_rotation"])
            .arg(degrees.to_string())
            .arg("-i")
            .arg(&plain)
            .args(["-c", "copy", "-y"])
            .arg(&rotated)
            .output()
            .await
            .unwrap();
        assert!(
            remuxed.status.success(),
            "{}",
            String::from_utf8_lossy(&remuxed.stderr)
        );
        rotated
    }

    async fn encode_source(
        directory: &Path,
        name: &str,
        color: &str,
        timescale: u32,
        video: &[&str],
        audio: Option<(u32, &str)>,
    ) -> PathBuf {
        let (rate, layout) = audio.unwrap_or((0, ""));
        let source = directory.join(format!("{name}-{timescale}-{rate}-{layout}.mp4"));
        let mut command = ffmpeg_utils::ffmpeg_command();
        command.args([
            "-f", "lavfi", "-i", &format!("color={color}:s=160x90:r=30:d=2"),
        ]);
        if audio.is_some() {
            command.args([
                "-f", "lavfi", "-i", &format!("anullsrc=r={rate}:cl=mono:d=2"),
                "-channel_layout", layout, "-c:a", "aac",
            ]);
        }
        let generated = command
            .args(video)
            .args(["-g", "30", "-bf", "0"])
            .arg("-video_track_timescale")
            .arg(timescale.to_string())
            .args(["-y"])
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

    /// A red or blue H.264 source; see [`source_with`].
    async fn tinted_source(
        directory: &Path,
        color: &str,
        timescale: u32,
        audio: Option<(u32, &str)>,
    ) -> PathBuf {
        source_with(
            directory,
            color,
            color,
            timescale,
            &["-c:v", "libx264", "-preset", "ultrafast"],
            audio,
        )
        .await
    }

    #[tokio::test]
    async fn pieces_of_two_compatible_materials_are_joined_and_both_play() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let red = tinted_source(directory.path(), "red", 15360, None).await;
        let blue = tinted_source(directory.path(), "blue", 15360, None).await;
        let files = |id: i64| {
            Ok::<_, String>(match id {
                1 => red.clone(),
                2 => blue.clone(),
                _ => unreachable!(),
            })
        };
        let output = directory.path().join("joined.mp4");
        let coverage = render(
            None::<&Reporter>,
            &[piece(1, 0.0, 2.0), piece(2, 0.0, 2.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap();
        assert_eq!(
            coverage,
            vec![
                QuickCutCoverage { material_id: 1, start: 0.0, end: 2.0 },
                QuickCutCoverage { material_id: 2, start: 0.0, end: 2.0 },
            ]
        );
        // Four seconds of frames at 30 fps; the first and the third second are
        // the first picture of each material.
        assert_eq!(video_frame_count(&output).await, 120);
        assert_eq!(first_picture(&output).await, first_picture(&red).await);
        assert_ne!(first_picture(&output).await, first_picture(&blue).await);
        assert_eq!(picture_at(&output, 2.0).await, first_picture(&blue).await);
        let duration = ffmpeg_utils::probe_media(&output)
            .await
            .unwrap()
            .container_duration
            .unwrap();
        assert!((3.9..=4.1).contains(&duration), "duration {duration}");
    }

    /// A copy concat reads the second piece on the first piece's clock: the
    /// same codecs, size and frame rate on another time base come out twice
    /// as long. Such a pair is refused, not published.
    #[tokio::test]
    async fn pieces_on_different_video_clocks_are_refused_before_any_join() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let red = tinted_source(directory.path(), "red", 15360, None).await;
        let blue = tinted_source(directory.path(), "blue", 30720, None).await;
        let files = |id: i64| {
            Ok::<_, String>(match id {
                1 => red.clone(),
                2 => blue.clone(),
                _ => unreachable!(),
            })
        };
        let output = directory.path().join("joined.mp4");
        let error = render(
            None::<&Reporter>,
            &[piece(1, 0.0, 2.0), piece(2, 0.0, 2.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QuickCutBlocked::IncompatibleStreams.to_string());
        assert!(!output.exists());
    }

    /// The concat reads audio on the first piece's clock too: AAC at another
    /// sample rate comes out twice as long. Such a pair is refused as well.
    #[tokio::test]
    async fn pieces_on_different_audio_clocks_are_refused_before_any_join() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let red = tinted_source(directory.path(), "red", 15360, Some((24_000, "mono"))).await;
        let blue = tinted_source(directory.path(), "blue", 15360, Some((48_000, "mono"))).await;
        let files = |id: i64| {
            Ok::<_, String>(match id {
                1 => red.clone(),
                2 => blue.clone(),
                _ => unreachable!(),
            })
        };
        let output = directory.path().join("joined.mp4");
        let error = render(
            None::<&Reporter>,
            &[piece(1, 0.0, 2.0), piece(2, 0.0, 2.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QuickCutBlocked::IncompatibleStreams.to_string());
        assert!(!output.exists());
    }

    /// The control for the audio clock: the same pair at one sample rate is
    /// joined, and both its sound and picture run the four seconds asked for.
    #[tokio::test]
    async fn pieces_at_one_audio_clock_are_joined_with_sound_in_sync() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let red = tinted_source(directory.path(), "red", 15360, Some((48_000, "mono"))).await;
        let blue = tinted_source(directory.path(), "blue", 15360, Some((48_000, "mono"))).await;
        let files = |id: i64| {
            Ok::<_, String>(match id {
                1 => red.clone(),
                2 => blue.clone(),
                _ => unreachable!(),
            })
        };
        let output = directory.path().join("joined.mp4");
        render(
            None::<&Reporter>,
            &[piece(1, 0.0, 2.0), piece(2, 0.0, 2.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap();
        let probe = ffmpeg_utils::probe_media(&output).await.unwrap();
        let video = probe.metadata.duration;
        let audio = probe.container_duration.unwrap();
        assert!((3.9..=4.1).contains(&video), "video {video}");
        assert!((audio - video).abs() < 0.1, "audio {audio} vs video {video}");
        assert_eq!(video_frame_count(&output).await, 120);
    }

    /// The concat decodes every piece with the first piece's audio decoder:
    /// mono followed by 5.1 keeps every picture but the sound stops decoding at
    /// the join. So do two layouts of the same channel count, 3.0 then 2.1.
    /// Such pairs are refused; the same layout twice is the control.
    #[tokio::test]
    async fn pieces_on_different_audio_layouts_are_refused_before_any_join() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let red = tinted_source(directory.path(), "red", 15360, Some((48_000, "3.0"))).await;
        let wide = tinted_source(directory.path(), "blue", 15360, Some((48_000, "5.1"))).await;
        let lfe = tinted_source(directory.path(), "blue", 15360, Some((48_000, "2.1"))).await;
        let same = tinted_source(directory.path(), "blue", 15360, Some((48_000, "3.0"))).await;
        for (label, blue) in [("5.1", wide), ("2.1", lfe)] {
            let files = |id: i64| {
                Ok::<_, String>(match id {
                    1 => red.clone(),
                    2 => blue.clone(),
                    _ => unreachable!(),
                })
            };
            let output = directory.path().join(format!("joined-{label}.mp4"));
            let error = render(
                None::<&Reporter>,
                &[piece(1, 0.0, 2.0), piece(2, 0.0, 2.0)],
                files,
                &output,
                directory.path(),
            )
            .await
            .unwrap_err();
            assert_eq!(error, QuickCutBlocked::IncompatibleStreams.to_string(), "{label}");
            assert!(!output.exists(), "{label}");
        }
        // The control: the same layout twice joins, and both sound and picture run on.
        let files = |id: i64| {
            Ok::<_, String>(match id {
                1 => red.clone(),
                2 => same.clone(),
                _ => unreachable!(),
            })
        };
        let output = directory.path().join("joined-same.mp4");
        render(
            None::<&Reporter>,
            &[piece(1, 0.0, 2.0), piece(2, 0.0, 2.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap();
        assert_eq!(video_frame_count(&output).await, 120);
    }

    /// Two MPEG-4 Part 2 streams of one codec name, size and pixel format but
    /// different profiles pass a name-and-size check, yet the second clip's
    /// pictures decode differently from its source. The whole decoder
    /// configuration is compared, so the pair is refused; the same profile
    /// twice joins and every picture matches its source.
    #[tokio::test]
    async fn pieces_of_different_video_profiles_are_refused_before_any_join() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let mpeg4 = ["-c:v", "mpeg4"];
        let red = source_with(directory.path(), "red-simple", "red", 15360, &mpeg4, None).await;
        let core = source_with(
            directory.path(),
            "blue-core",
            "blue",
            15360,
            &["-c:v", "mpeg4", "-profile:v", "2"],
            None,
        )
        .await;
        let blue = source_with(directory.path(), "blue-simple", "blue", 15360, &mpeg4, None).await;
        let pieces = [piece(1, 0.0, 2.0), piece(2, 0.0, 2.0)];
        let output = directory.path().join("refused.mp4");
        let error = render(
            None::<&Reporter>,
            &pieces,
            |id| Ok::<_, String>(if id == 1 { red.clone() } else { core.clone() }),
            &output,
            directory.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QuickCutBlocked::IncompatibleStreams.to_string());
        assert!(!output.exists());
        let joined = directory.path().join("joined.mp4");
        render(
            None::<&Reporter>,
            &pieces,
            |id| Ok::<_, String>(if id == 1 { red.clone() } else { blue.clone() }),
            &joined,
            directory.path(),
        )
        .await
        .unwrap();
        assert_eq!(video_frame_count(&joined).await, 120);
        assert_eq!(first_picture(&joined).await, first_picture(&red).await);
        assert_eq!(picture_at(&joined, 2.0).await, first_picture(&blue).await);
    }

    /// A join applies only the first file's edit list, so preroll hidden
    /// behind a later piece's in point would play before it. Joined pieces
    /// therefore start at their retained keyframe instead: the join is exact.
    #[tokio::test]
    async fn joined_pieces_do_not_leak_the_preroll_hidden_behind_the_in_point() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let source = gop_source(directory.path()).await;
        let files = |id: i64| Ok::<_, String>(if id == 1 { source.clone() } else { unreachable!() });
        let output = directory.path().join("joined.mp4");
        // Both pieces start half a second past a keyframe, as a marked window
        // usually does; on its own each shows exactly 2 s (60 frames).
        let coverage = render(
            None::<&Reporter>,
            &[piece(1, 10.5, 2.0), piece(1, 4.5, 2.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap();
        assert_eq!(
            coverage
                .iter()
                .map(|piece| (piece.start, piece.end))
                .collect::<Vec<_>>(),
            vec![(10.0, 12.5), (4.0, 6.5)],
            "joined pieces report the keyframe they start at"
        );
        // Every picture shown is a retained one, each exactly once: the
        // first piece's in point 0.5 s in, the second piece's keyframe at the
        // join, and its in point 0.5 s after that.
        assert_eq!(video_frame_count(&output).await, 75 + 75);
        assert_eq!(picture_at(&output, 0.5).await, picture_at(&source, 10.5).await);
        assert_eq!(picture_at(&output, 2.5).await, picture_at(&source, 4.0).await);
        assert_eq!(picture_at(&output, 3.0).await, picture_at(&source, 4.5).await);
    }

    /// Two pieces that differ only in their display matrix join with the later
    /// one shown rotated; such a pair is refused.
    #[tokio::test]
    async fn pieces_of_different_display_rotation_are_refused_before_any_join() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let h264 = ["-c:v", "libx264", "-preset", "ultrafast"];
        let upright = source_rotated_with(directory.path(), "red-0", "red", 15360, &h264, None, Some(0)).await;
        let flipped = source_rotated_with(directory.path(), "blue-180", "blue", 15360, &h264, None, Some(180)).await;
        let same = source_rotated_with(directory.path(), "blue-0", "blue", 15360, &h264, None, Some(0)).await;
        let pieces = [piece(1, 0.0, 2.0), piece(2, 0.0, 2.0)];
        let output = directory.path().join("refused.mp4");
        let error = render(
            None::<&Reporter>,
            &pieces,
            |id| Ok::<_, String>(if id == 1 { upright.clone() } else { flipped.clone() }),
            &output,
            directory.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QuickCutBlocked::IncompatibleStreams.to_string());
        assert!(!output.exists());
        let joined = directory.path().join("joined.mp4");
        render(
            None::<&Reporter>,
            &pieces,
            |id| Ok::<_, String>(if id == 1 { upright.clone() } else { same.clone() }),
            &joined,
            directory.path(),
        )
        .await
        .unwrap();
        assert_eq!(video_frame_count(&joined).await, 120);
    }

    /// The configuration compared is the whole decoder setup, so two AAC
    /// profiles that share every other field still differ: the profile and the
    /// codec's private header (the AudioSpecificConfig) are part of it.
    #[test]
    fn audio_configurations_differing_only_in_profile_or_header_are_not_equal() {
        use ffmpeg_utils::{AudioDecoderConfig, AudioLayout};
        let base = AudioDecoderConfig {
            codec_id: 86018,
            profile: 1,
            level: 0,
            format: 6,
            codec_tag: 0x6134706D,
            sample_rate: 44_100,
            layout: AudioLayout::Native { channels: 2, mask: 0x3 },
            seek_preroll: 0,
            extradata: vec![0x12, 0x10],
        };
        let same = base.clone();
        assert_eq!(base, same);
        let mut other_profile = base.clone();
        other_profile.profile = 2;
        assert_ne!(base, other_profile);
        let mut other_header = base.clone();
        other_header.extradata = vec![0x29, 0x90];
        assert_ne!(base, other_header);
        let mut other_mask = base.clone();
        other_mask.layout = AudioLayout::Native { channels: 2, mask: 0x103 };
        assert_ne!(base, other_mask);
    }
}
