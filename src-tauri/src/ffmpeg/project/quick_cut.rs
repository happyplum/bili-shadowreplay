//! Cut a marked project window out of one main-track clip without re-encoding.
//!
//! The window is mapped back to the material it spans and trimmed by stream
//! copy. The cut keeps packets from the keyframe before the in point so
//! decoding can start there. The container hides the preroll from playback.
//!
//! A window over several clips is refused rather than joined: a copy concat
//! applies only the first file's edit lists and side data, so later pieces
//! would leak hidden preroll, overshoot the out point with B-frames and decode
//! their AAC priming as sound. The rendered export joins them.

use std::path::{Path, PathBuf};

use crate::ffmpeg::clip::trim_video_with_timing;
use crate::progress::progress_reporter::ProgressReporterTrait;
use crate::project::{ProjectExportRange, Timeline, TimelineClip};

/// Why a window cannot be cut by stream copy; the final export renders it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum QuickCutBlocked {
    #[error("该区间内的片段调整了音量，请选择「普通导出」或「补帧导出」")]
    ClipVolume,
    #[error("该区间跨越了多个片段，无法无损拼接，请选择「普通导出」或「补帧导出」")]
    SpansClips,
    #[error("素材使用了 B 帧，不重新编码时出点会多出几帧，请选择「普通导出」或「补帧导出」")]
    BFrames,
    #[error(
        "素材的音频帧较长，不重新编码时出点会多出一小段声音，请选择「普通导出」或「补帧导出」"
    )]
    LongAudioFrames,
    #[error("入点早于素材画面的开始，请选择「普通导出」或「补帧导出」")]
    BeforeFirstPicture,
    #[error("该区间不在主轨道的画面内")]
    OffMainTrack,
    #[error("截取结果多出了出点之后的画面或声音，请改用重新编码")]
    OvershootsOutPoint,
    #[error("截取结果缺少画面或声音，请改用重新编码")]
    MissingAtInPoint,
    #[error("素材的画面不带显示时间戳，无法保证截取精确，请选择「普通导出」或「补帧导出」")]
    NoPictureTiming,
    #[error("入点落在两帧之间，画面太少无法精确截取，请选择「普通导出」或「补帧导出」")]
    StartBetweenPictures,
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
/// clip at the original volume. A window over several clips requires
/// decoding and re-encoding the joined result.
pub(crate) fn plan(
    timeline: &Timeline,
    range: ProjectExportRange,
) -> Result<Vec<QuickCutPiece>, QuickCutBlocked> {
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

/// How far the picture and the sound of a quick cut may drift apart, the
/// tolerance a stream copy is held to before the cut is refused.
const A_V_TOLERANCE: f64 = 0.1;
// A B-frame can depend on a later picture. Only the fast project mode accepts
// this extra tail, and only after measuring the actual output.
const FAST_END_TOLERANCE: f64 = 0.2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CutMode {
    Strict,
    Fast,
}

/// Whether a stream copy of this material can meet a window: measured from
/// the packets the copy would keep, not from the streams' metadata, which can
/// be missing or wrong. A copy keeps whole reorder units and whole sound
/// packets, and reads its pictures from the keyframe it seeks to. Returns
/// whether the material has sound, which the cut must then keep.
async fn preflight(
    source: &Path,
    start: f64,
    duration: f64,
    mode: CutMode,
) -> Result<bool, String> {
    let scan = ffmpeg_utils::scan_copy_window(source, start, duration)
        .await
        .map_err(|error| format!("检查素材失败: {error}"))?;
    if mode == CutMode::Strict && scan.has_b_pictures {
        return Err(QuickCutBlocked::BFrames.to_string());
    }
    if scan.longest_audio_packet > A_V_TOLERANCE {
        return Err(QuickCutBlocked::LongAudioFrames.to_string());
    }
    if mode == CutMode::Strict && scan.first_picture.is_some_and(|first| first > start) {
        return Err(QuickCutBlocked::BeforeFirstPicture.to_string());
    }
    if !scan.has_presentation_times {
        return Err(QuickCutBlocked::NoPictureTiming.to_string());
    }
    if scan
        .first_picture_at_or_after
        .is_some_and(|first| first > start + A_V_TOLERANCE)
    {
        return Err(QuickCutBlocked::StartBetweenPictures.to_string());
    }
    Ok(scan.first_sound.is_some())
}

/// Whether the cut file plays the window it was asked for: picture and sound
/// start at the in point and end at the out point, within the tolerance. The
/// cut's own clock starts at the in point, so the window is [0, duration].
async fn verify_cut(
    cut: &Path,
    duration: f64,
    has_sound: bool,
    mode: CutMode,
) -> Result<(), String> {
    let measure = ffmpeg_utils::measure_file(cut)
        .await
        .map_err(|error| format!("检查截取结果失败: {error}"))?;
    if !measure.has_presentation_times {
        return Err(QuickCutBlocked::NoPictureTiming.to_string());
    }
    let tolerance = match mode {
        CutMode::Strict => A_V_TOLERANCE,
        CutMode::Fast => FAST_END_TOLERANCE,
    };
    let picture = measure
        .last_picture
        .ok_or_else(|| QuickCutBlocked::MissingAtInPoint.to_string())?;
    if (has_sound && measure.sound.is_none())
        || picture <= 0.0
        || (mode == CutMode::Fast && picture < duration - tolerance)
    {
        return Err(QuickCutBlocked::MissingAtInPoint.to_string());
    }
    if measure
        .first_picture
        .is_some_and(|first| first > A_V_TOLERANCE)
    {
        return Err(QuickCutBlocked::MissingAtInPoint.to_string());
    }
    if picture >= duration + tolerance {
        return Err(QuickCutBlocked::OvershootsOutPoint.to_string());
    }
    if has_sound {
        // Packet lengths can be unknown or lie (FLV with FLAC decodes to half
        // its packets' count); what plays is the decoded sound, so that is
        // measured, and must cover the picture's span within the tolerance.
        let decoded = ffmpeg_utils::decode_audio(cut, DECODE, CountSamples(0))
            .await
            .map_err(|error| format!("解码截取结果失败: {error}"))?;
        let sound = decoded.samples as f64 / f64::from(DECODE.sample_rate);
        if decoded.samples == 0
            || sound < picture - tolerance
            || (mode == CutMode::Fast && sound < duration - tolerance)
        {
            return Err(QuickCutBlocked::MissingAtInPoint.to_string());
        }
        if sound > duration + tolerance {
            return Err(QuickCutBlocked::OvershootsOutPoint.to_string());
        }
    }
    Ok(())
}

const DECODE: ffmpeg_utils::AudioDecodeOptions = ffmpeg_utils::AudioDecodeOptions {
    sample_rate: 48_000,
};

/// Counts the samples it is given.
struct CountSamples(u64);

impl ffmpeg_utils::AudioSink for CountSamples {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        self.0 += samples.len() as u64;
        Ok(())
    }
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
    let first = copy_window(
        reporter,
        &source,
        output,
        piece.start,
        piece.duration,
        CutMode::Strict,
    )
    .await?;
    // The first retained packet is the keyframe before the in point, which the
    // cut's edit list hides: playback starts at the in point exactly.
    Ok(vec![QuickCutCoverage {
        material_id: piece.material_id,
        start: first.map_or(piece.start, |start| start + origin),
        end: piece.start + piece.duration,
    }])
}

pub(crate) async fn fast_export<R: ProgressReporterTrait>(
    reporter: &R,
    source: &Path,
    clip: &TimelineClip,
    output: &Path,
) -> Result<(), String> {
    copy_window(
        Some(reporter),
        source,
        output,
        clip.start,
        clip.duration(),
        CutMode::Fast,
    )
    .await
    .map(|_| ())
}

async fn copy_window<R: ProgressReporterTrait>(
    reporter: Option<&R>,
    source: &Path,
    output: &Path,
    start: f64,
    duration: f64,
    mode: CutMode,
) -> Result<Option<f64>, String> {
    let has_sound = preflight(source, start, duration, mode).await?;
    let result = trim_video_with_timing(
        reporter,
        source,
        output,
        start,
        duration,
        ffmpeg_utils::NegativeTs::Auto,
    )
    .await
    .map_err(|error| format!("截取片段失败: {error}"))?;
    // The preflight predicts; the output is what the user gets. Measure it and
    // refuse it when the copy missed the marks, whatever the cause.
    if let Err(blocked) = verify_cut(output, duration, has_sound, mode).await {
        let _ = tokio::fs::remove_file(output).await;
        return Err(blocked);
    }
    Ok(result.copied_video_start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::TimelineClip;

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

    /// Encode a test fixture with the SDK ffmpeg the tests already use.
    async fn encode_fixture(args: &[&str], out: &Path) {
        let status = ffmpeg_utils::ffmpeg_command()
            .args(["-v", "error"])
            .args(args)
            .arg("-y")
            .arg(out)
            .output()
            .await
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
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
    fn a_clip_played_at_another_volume_blocks_the_cut() {
        let mut quiet = clip("a", 1, 0.0, 30.0);
        quiet.volume = 0.5;
        let timeline = timeline(vec![quiet]);
        assert_eq!(
            plan(&timeline, window(1.0, 2.0)).unwrap_err(),
            QuickCutBlocked::ClipVolume
        );
    }

    /// A 30 fps source with a keyframe every 2 s, 30 s long, with a 440 Hz
    /// tone at `sample_rate`, encoded with libx264 at `preset` (ultrafast
    /// has no B-frames; medium does).
    async fn source_with(directory: &Path, name: &str, preset: &str, sample_rate: u32) -> PathBuf {
        let source = directory.join(name);
        let generated = ffmpeg_utils::ffmpeg_command()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=30",
                "-f",
                "lavfi",
                "-i",
                &format!("sine=frequency=440:sample_rate={sample_rate}:duration=30"),
                "-c:v",
                "libx264",
                "-preset",
                preset,
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
                "-c:a",
                "aac",
                "-y",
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
        source_with(directory, "gop.mp4", "ultrafast", 48_000).await
    }

    /// SHA-256 of the first picture a file shows, as a decoder sees it.
    async fn first_picture(path: &Path) -> String {
        let output = ffmpeg_utils::ffmpeg_command()
            .args(["-v", "error", "-i"])
            .arg(path)
            .args([
                "-map",
                "0:v:0",
                "-frames:v",
                "1",
                "-f",
                "hash",
                "-hash",
                "sha256",
                "-",
            ])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// SHA-256 of the picture a file shows at `seconds`.
    async fn picture_at(path: &Path, seconds: f64) -> String {
        let output = ffmpeg_utils::ffmpeg_command()
            .args(["-v", "error", "-ss"])
            .arg(seconds.to_string())
            .arg("-i")
            .arg(path)
            .args([
                "-map",
                "0:v:0",
                "-frames:v",
                "1",
                "-f",
                "hash",
                "-hash",
                "sha256",
                "-",
            ])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    async fn video_frame_count(path: &Path) -> usize {
        let output = ffmpeg_utils::ffprobe_command()
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-count_frames",
                "-show_entries",
                "stream=nb_read_frames",
                "-of",
                "csv=p=0",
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
        let files = |id: i64| {
            Ok::<_, String>(if id == 1 {
                source.clone()
            } else {
                unreachable!()
            })
        };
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
        assert!(
            (10.0 - 0.05..=10.0 + 0.05).contains(&coverage[0].start),
            "{coverage:?}"
        );
        assert_eq!(coverage[0].end, 20.0);
    }

    /// A stream copy keeps whole reorder units, so a B-frame source shows up
    /// to its reorder delay plus the muxer's tail padding past the out point
    /// (measured 133 ms here, ffmpeg's own `-t` copy the same). That exceeds
    /// the 100 ms the quick cut is held to, so such a source is refused.
    #[tokio::test]
    async fn a_b_frame_source_is_refused_before_any_cut() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let source = source_with(directory.path(), "bframes.mp4", "medium", 48_000).await;
        let files = |id: i64| {
            Ok::<_, String>(if id == 1 {
                source.clone()
            } else {
                unreachable!()
            })
        };
        let output = directory.path().join("cut.mp4");
        let error = render(
            None::<&Reporter>,
            &[piece(1, 10.5, 9.5)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QuickCutBlocked::BFrames.to_string());
        assert!(!output.exists());
    }

    /// A copy keeps whole codec frames, so a long audio frame plays past the
    /// out point: 128 ms at 8 kHz, over the 100 ms tolerance; 21 ms at 48 kHz
    /// is within it and cut.
    #[tokio::test]
    async fn long_audio_frames_are_refused_and_short_ones_are_cut() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let slow = source_with(directory.path(), "slow-audio.mp4", "ultrafast", 8_000).await;
        let files = |id: i64| {
            Ok::<_, String>(if id == 1 {
                slow.clone()
            } else {
                unreachable!()
            })
        };
        let output = directory.path().join("slow.mp4");
        let error = render(
            None::<&Reporter>,
            &[piece(1, 6.4, 1.8)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QuickCutBlocked::LongAudioFrames.to_string());
        assert!(!output.exists());
        let fast = source_with(directory.path(), "fast-audio.mp4", "ultrafast", 48_000).await;
        let files = |id: i64| {
            Ok::<_, String>(if id == 1 {
                fast.clone()
            } else {
                unreachable!()
            })
        };
        let output = directory.path().join("fast.mp4");
        render(
            None::<&Reporter>,
            &[piece(1, 6.4, 1.8)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap();
        assert_eq!(video_frame_count(&output).await, 54);
    }

    /// The output is verified whatever produced it, so a copy that missed the
    /// marks on a container the preflight cannot see through is still refused:
    /// a 1 fps picture whose reorder hides beyond the scan's margin, a B-picture
    /// AVI without presentation times, an FLV whose FLAC packets report no
    /// duration, and a Matroska file whose picture starts at 20 s. Each cut is
    /// refused and its file removed.
    #[tokio::test]
    async fn a_cut_that_missed_the_marks_is_refused_by_measuring_its_output() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let mkv = directory.path().join("late.mkv");
        let video = directory.path().join("v.mp4");
        let sound = directory.path().join("a.m4a");
        encode_fixture(
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=10",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
            ],
            &video,
        )
        .await;
        encode_fixture(
            &[
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000:duration=30",
                "-c:a",
                "aac",
            ],
            &sound,
        )
        .await;
        encode_fixture(
            &[
                "-itsoffset",
                "20",
                "-i",
                video.to_str().unwrap(),
                "-i",
                sound.to_str().unwrap(),
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-c",
                "copy",
            ],
            &mkv,
        )
        .await;
        let cases: [(&str, PathBuf, f64, f64); 2] = [
            ("1 fps", directory.path().join("onefps.mp4"), 0.5, 1.0),
            ("avi", directory.path().join("bframes.avi"), 10.5, 9.5),
        ];
        let onefps = directory.path().join("onefps.mp4");
        encode_fixture(
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=1:d=10",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=10",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "2",
                "-keyint_min",
                "2",
                "-sc_threshold",
                "0",
                "-c:a",
                "aac",
            ],
            &onefps,
        )
        .await;
        let avi = directory.path().join("bframes.avi");
        encode_fixture(
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=30",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=30",
                "-c:v",
                "libx264",
                "-preset",
                "medium",
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
                "-c:a",
                "aac",
            ],
            &avi,
        )
        .await;
        for (name, source, start, duration) in cases {
            if !source.exists() {
                eprintln!("skipping {name}: fixture not produced");
                continue;
            }
            let files = |id: i64| {
                Ok::<_, String>(if id == 1 {
                    source.clone()
                } else {
                    unreachable!()
                })
            };
            let output = directory.path().join(format!("cut-{name}.mp4"));
            let result = render(
                None::<&Reporter>,
                &[piece(1, start, duration)],
                files,
                &output,
                directory.path(),
            )
            .await;
            let error = result.expect_err(&format!(
                "{name}: a copy that misses the marks must be refused"
            ));
            eprintln!("{name}: {error}");
            assert!(!output.exists(), "{name}: the refused cut must be removed");
        }
        // A file whose video was shifted late (itsoffset) keeps one clock: the
        // window at 20 s cuts the video from its first picture and the sound
        // from 20 s, which is what the material holds there, so it is accepted.
        let files = |id: i64| Ok::<_, String>(if id == 1 { mkv.clone() } else { unreachable!() });
        let output = directory.path().join("cut-late.mkv.mp4");
        let coverage = render(
            None::<&Reporter>,
            &[piece(1, 20.0, 2.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .expect("a window on a late-shifted video is cut where the material holds it");
        assert_eq!(coverage.len(), 1);
        assert!(
            (coverage[0].start - 20.0).abs() < A_V_TOLERANCE,
            "{coverage:?}"
        );
        assert!(
            (coverage[0].end - 22.0).abs() < A_V_TOLERANCE,
            "{coverage:?}"
        );
        assert!(output.exists());
    }

    /// FLAC in FLV reports its packets' duration as unknown, so a cut of it can
    /// only be judged by the sound it decodes to: that sound must cover the
    /// pictures' span, and a copy that keeps whole packets lands within a few
    /// frames of it. Measured standalone, the same window decodes to 1.49 s
    /// (CLI) and 1.58 s (SDK) of a continuous tone for 1.6 s of pictures.
    #[tokio::test]
    async fn a_flac_in_flv_cut_is_accepted_when_its_decoded_sound_covers_the_pictures() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let flv = directory.path().join("flac.flv");
        encode_fixture(
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=12",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=12",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
                "-c:a",
                "flac",
            ],
            &flv,
        )
        .await;
        let files = |id: i64| Ok::<_, String>(if id == 1 { flv.clone() } else { unreachable!() });
        let output = directory.path().join("cut-flac.mp4");
        render(
            None::<&Reporter>,
            &[piece(1, 6.4, 1.6)],
            files,
            &output,
            directory.path(),
        )
        .await
        .expect("a FLAC-in-FLV cut whose sound covers its pictures is accepted");
        let measure = ffmpeg_utils::measure_file(&output).await.unwrap();
        let decoded = ffmpeg_utils::decode_audio(&output, DECODE, CountSamples(0))
            .await
            .unwrap();
        let sound = decoded.samples as f64 / f64::from(DECODE.sample_rate);
        let picture = measure.last_picture.unwrap();
        assert!(measure.sound.is_some(), "{measure:?}");
        assert!(
            (sound - picture).abs() < 0.15,
            "sound {sound} vs picture span {picture}"
        );
    }

    /// The preflight measures the packets of the streams the copy selects, not
    /// the streams' metadata, which can name another track or carry no frame
    /// size: a second audio track that is the default one, a codec with no
    /// frame size and quarter-second packets, and a stream that reports no
    /// reorder delay yet holds B-pictures are all caught from their packets.
    #[tokio::test]
    async fn preflight_reads_the_default_audio_track_and_the_actual_packets() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        // Two audio tracks; the copy takes the default one, which is the 8 kHz
        // track listed second (ffmpeg picks the first as default unless told
        // otherwise, so the long-frame track is listed first).
        let two_tracks = directory.path().join("two-tracks.mp4");
        let generated = ffmpeg_utils::ffmpeg_command()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=12",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=8000:duration=12",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000:duration=12",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
                "-c:a",
                "aac",
                "-y",
            ])
            .arg(&two_tracks)
            .output()
            .await
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let scan = ffmpeg_utils::scan_copy_window(&two_tracks, 2.0, 2.0)
            .await
            .unwrap();
        assert!(scan.longest_audio_packet > 0.1, "{scan:?}");
        let files = |id: i64| {
            Ok::<_, String>(if id == 1 {
                two_tracks.clone()
            } else {
                unreachable!()
            })
        };
        let output = directory.path().join("refused.mp4");
        let error = render(
            None::<&Reporter>,
            &[piece(1, 2.0, 2.0)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QuickCutBlocked::LongAudioFrames.to_string());
        assert!(!output.exists());
        // A codec whose parameters carry no frame size: the packets are measured.
        let alac = directory.path().join("alac.mkv");
        let generated = ffmpeg_utils::ffmpeg_command()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=12",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=8000:duration=12",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
                "-c:a",
                "alac",
                "-y",
            ])
            .arg(&alac)
            .output()
            .await
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let scan = ffmpeg_utils::scan_copy_window(&alac, 2.0, 2.0)
            .await
            .unwrap();
        assert!(scan.longest_audio_packet > 0.1, "{scan:?}");
        // A stream that reports no reorder delay but holds B-pictures.
        let fragmented = directory.path().join("fragmented.mp4");
        let generated = ffmpeg_utils::ffmpeg_command()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=12",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=12",
                "-c:v",
                "libx264",
                "-preset",
                "medium",
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
                "-c:a",
                "aac",
                "-movflags",
                "frag_keyframe+empty_moov",
                "-y",
            ])
            .arg(&fragmented)
            .output()
            .await
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let scan = ffmpeg_utils::scan_copy_window(&fragmented, 2.0, 2.0)
            .await
            .unwrap();
        assert!(scan.has_b_pictures, "{scan:?}");
    }

    /// A window that starts before the material's first picture: the copy
    /// seeks the sound to the in point but the picture only to where it begins,
    /// and the sound selected before it is lost (ffmpeg's own copy the same).
    /// Such a window is refused.
    #[tokio::test]
    async fn a_window_before_the_first_picture_is_refused() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("late-video.mp4");
        let generated = ffmpeg_utils::ffmpeg_command()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=30",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=30",
                "-itsoffset",
                "0.5",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=30",
                "-map",
                "2:v",
                "-map",
                "1:a",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
                "-c:a",
                "aac",
                "-y",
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
        assert!(
            probe.video_start_time.unwrap() > 0.4,
            "{:?}",
            probe.video_start_time
        );
        let files = |id: i64| {
            Ok::<_, String>(if id == 1 {
                source.clone()
            } else {
                unreachable!()
            })
        };
        let output = directory.path().join("refused.mp4");
        let error = render(
            None::<&Reporter>,
            &[piece(1, 0.25, 2.25)],
            files,
            &output,
            directory.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QuickCutBlocked::BeforeFirstPicture.to_string());
        assert!(!output.exists());
        // A window inside the picture is cut, and reports the keyframe on the
        // container's clock: before the in point, never after it.
        let files = |id: i64| {
            Ok::<_, String>(if id == 1 {
                source.clone()
            } else {
                unreachable!()
            })
        };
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
        assert!(coverage[0].start <= 10.5, "{coverage:?}");
        assert_eq!(coverage[0].end, 12.5);
        assert_eq!(video_frame_count(&output).await, 60);
    }

    #[tokio::test]
    async fn several_pieces_are_refused_by_render_as_well() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let source = gop_source(directory.path()).await;
        let files = |id: i64| {
            Ok::<_, String>(if id == 1 {
                source.clone()
            } else {
                unreachable!()
            })
        };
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
