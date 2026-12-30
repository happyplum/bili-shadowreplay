use std::{
    ffi::{CStr, CString},
    path::Path,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
};

use ffmpeg_next::{self as ffmpeg, ffi, format, Rational};
use serde::{Deserialize, Serialize};

use crate::command::path_str;

/// Metadata for the selected video and audio streams.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoMetadata {
    /// Positive video-track duration, falling back to the container span.
    /// Unknown and zero durations are reported as `0.0`.
    pub duration: f64,
    /// Coded dimensions, before applying the stream display matrix.
    pub width: u32,
    pub height: u32,
    pub video_codec: String,
    /// Empty when the file has no audio stream or its codec is unknown.
    pub audio_codec: String,
    /// Container bit rate in bits per second, `0` when unknown.
    pub bitrate: u64,
    /// The selected video stream's `r_frame_rate`, `0.0` when unknown.
    pub fps: f64,
    /// Input size in bytes, `0` when unknown.
    pub file_size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioStreamMetadata {
    pub codec: String,
    pub sample_rate: u32,
    /// Timestamp of the first sample in seconds; absent when unknown.
    pub start_time: Option<f64>,
}

/// Preview audio and project cuts use the container and stream clocks separately.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaProbe {
    pub metadata: VideoMetadata,
    /// Pixel dimensions after the same stream autorotation used by media decoding.
    /// Quarter-turn matrices swap the coded dimensions; SAR is not applied.
    pub display_dimensions: (u32, u32),
    pub container_duration: Option<f64>,
    pub container_start_time: Option<f64>,
    pub video_start_time: Option<f64>,
    pub audio: Option<AudioStreamMetadata>,
}

impl MediaProbe {
    /// Material in/out points are measured from the start of playback. An
    /// earlier audio packet can make this longer than the video stream alone.
    pub fn playback_duration(&self) -> f64 {
        self.container_duration
            .filter(|duration| duration.is_finite() && *duration > 0.0)
            .unwrap_or(self.metadata.duration)
    }
}

/// Probe through libavformat, without starting ffprobe. Blocking demuxer work
/// stays off Tokio's executor and observes cancellation while opening/reading.
pub async fn probe_media(file_path: &Path) -> Result<MediaProbe, String> {
    let path = file_path.to_path_buf();
    run_media(move |cancelled| describe(&open_input(&path, cancelled)?)).await
}

/// What a file holds, measured from the packets of the streams a copy trim
/// selects: what a cut actually plays, as opposed to what its metadata says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaMeasure {
    /// Pictures in the selected video stream.
    pub pictures: u64,
    /// Presentation time of the first and the last picture, in seconds from
    /// the file's start; decode times when the stream carries no presentation
    /// times. None when the stream has no pictures.
    pub first_picture: Option<f64>,
    pub last_picture: Option<f64>,
    /// Presentation times went backwards: the pictures use B-frames.
    pub has_b_pictures: bool,
    /// The video stream carries presentation times. Without them (AVI), when
    /// the pictures display cannot be known from the packets, and a cut of
    /// them cannot be held to its marks.
    pub has_presentation_times: bool,
    /// Sound in the selected audio stream: its total packet duration and the
    /// presentation time of its first packet, in seconds. None without sound.
    pub sound: Option<(f64, f64)>,
}

/// Measure the streams a copy trim of this file selects, reading the whole
/// file. Meant for the output of a cut, which is short.
pub async fn measure_file(file_path: &Path) -> Result<MediaMeasure, String> {
    let path = file_path.to_path_buf();
    run_media(move |cancelled| {
        let mut input = open_input(&path, cancelled.clone())?;
        let video = crate::video_frame::video_stream(&input);
        let audio = crate::audio::audio_stream(&input);
        if video.is_none() {
            return Err("未找到视频流".into());
        }
        let origin = unsafe { (*input.as_ptr()).start_time };
        let origin = if origin == ffmpeg::ffi::AV_NOPTS_VALUE {
            0
        } else {
            origin
        };
        let origin_s = origin as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE);
        let seconds = |ticks: i64, base: ffmpeg::Rational| ticks as f64 * f64::from(base);
        let mut measure = MediaMeasure {
            pictures: 0,
            first_picture: None,
            last_picture: None,
            has_b_pictures: false,
            has_presentation_times: true,
            sound: None,
        };
        let mut last_picture: Option<f64> = None;
        let mut sound_length = 0.0;
        let mut sound_start: Option<f64> = None;
        for (stream, packet) in input.packets() {
            if cancelled.load(Ordering::Acquire) {
                return Err("媒体处理已取消".into());
            }
            let is_video = video.is_some_and(|index| index == stream.index());
            let is_audio = audio.is_some_and(|index| index == stream.index());
            if !is_video && !is_audio {
                continue;
            }
            let base = stream.time_base();
            if is_video {
                measure.pictures += 1;
                // A stream may carry no presentation times (AVI): decode times
                // then stand in for them, and the flag says so.
                let shown = packet
                    .pts()
                    .or_else(|| {
                        measure.has_presentation_times = false;
                        packet.dts()
                    })
                    .map(|ticks| seconds(ticks, base) - origin_s);
                if let Some(shown) = shown {
                    // Pictures arrive in decode order; the window they display
                    // over is the range of their presentation times.
                    measure.first_picture = Some(
                        measure
                            .first_picture
                            .map_or(shown, |first| first.min(shown)),
                    );
                    let ends = shown + seconds(packet.duration(), base);
                    measure.last_picture =
                        Some(measure.last_picture.map_or(ends, |last| last.max(ends)));
                    if last_picture.is_some_and(|last| shown < last) {
                        measure.has_b_pictures = true;
                    }
                    last_picture = Some(shown);
                }
            } else {
                sound_length += seconds(packet.duration(), base);
                if sound_start.is_none() {
                    sound_start = packet
                        .pts()
                        .or_else(|| packet.dts())
                        .map(|ticks| seconds(ticks, base) - origin_s);
                }
            }
        }
        if sound_start.is_some() || sound_length > 0.0 {
            measure.sound = Some((sound_start.unwrap_or(0.0), sound_length));
        }
        Ok(measure)
    })
    .await
}

/// What a stream copy of `[start, start + duration)` of a file would actually
/// keep, measured from the packets of the streams the copy selects rather than
/// from the streams' metadata, which can be missing or wrong.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CopyWindowScan {
    /// Presentation times went backwards inside the window: the pictures use
    /// B-frames, whose decode times precede the out point while they display
    /// after it.
    pub has_b_pictures: bool,
    /// The longest sound packet in the window, in seconds; a copy keeps whole
    /// packets, so the last one can play this long past the out point.
    pub longest_audio_packet: f64,
    /// Presentation time of the first picture the copy would read, on the
    /// file's clock, when one is found in or before the window.
    pub first_picture: Option<f64>,
    /// Presentation time of the first picture that displays at or after the
    /// window's start. A copy's shown span begins there, so when the start
    /// falls between pictures the copy would start late by their difference.
    pub first_picture_at_or_after: Option<f64>,
    /// Presentation time of the first sound the copy would read, when found.
    pub first_sound: Option<f64>,
    /// The video stream carries presentation times. Without them (AVI), when
    /// the pictures display cannot be known, and the muxer would invent
    /// display times for the cut that hide any overshoot.
    pub has_presentation_times: bool,
}

/// Measure the streams a copy trim of `[start, start + duration)` selects,
/// reading their packets from the window's start to just past its end. The
/// seek and the stream selection are the copy trim's own.
pub async fn scan_copy_window(
    file_path: &Path,
    start: f64,
    duration: f64,
) -> Result<CopyWindowScan, String> {
    let path = file_path.to_path_buf();
    run_media(move |cancelled| {
        let mut input = open_input(&path, cancelled.clone())?;
        let video = crate::video_frame::video_stream(&input);
        let audio = crate::audio::audio_stream(&input);
        if video.is_none() {
            return Err("未找到视频流".into());
        }
        let origin = unsafe { (*input.as_ptr()).start_time };
        let origin = if origin == ffmpeg::ffi::AV_NOPTS_VALUE {
            0
        } else {
            origin
        };
        let seek = origin
            .checked_add((start.max(0.0) * f64::from(ffmpeg::ffi::AV_TIME_BASE)) as i64)
            .ok_or("媒体定位时间溢出")?;
        let _seek_result = input.seek(seek, ..seek);
        let seconds = |ticks: i64, base: ffmpeg::Rational| ticks as f64 * f64::from(base);
        let origin_s = origin as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE);
        let window_end = start.max(0.0) + duration;
        let margin = 2.0;
        let mut scan = CopyWindowScan {
            has_b_pictures: false,
            longest_audio_packet: 0.0,
            first_picture: None,
            first_picture_at_or_after: None,
            first_sound: None,
            has_presentation_times: true,
        };
        let mut last_picture: Option<f64> = None;
        let mut keyframe_seen = false;
        for (stream, packet) in input.packets() {
            if cancelled.load(Ordering::Acquire) {
                return Err("媒体处理已取消".into());
            }
            let is_video = video.is_some_and(|index| index == stream.index());
            let is_audio = audio.is_some_and(|index| index == stream.index());
            if !is_video && !is_audio {
                continue;
            }
            let base = stream.time_base();
            let pts = packet.pts().map(|pts| seconds(pts, base));
            if is_video {
                // Like the copy: pictures before the first keyframe are dropped.
                if !keyframe_seen && !packet.is_key() {
                    continue;
                }
                keyframe_seen = true;
                if pts.is_none() {
                    scan.has_presentation_times = false;
                }
                if let Some(pts) = pts {
                    let shown = pts - origin_s;
                    if scan.first_picture.is_none() {
                        scan.first_picture = Some(shown);
                    }
                    // With B-frames a later reference picture can be read first.
                    if shown >= start
                        && scan
                            .first_picture_at_or_after
                            .is_none_or(|first| shown < first)
                    {
                        scan.first_picture_at_or_after = Some(shown);
                    }
                    if last_picture.is_some_and(|last| shown < last) {
                        scan.has_b_pictures = true;
                    }
                    last_picture = Some(shown);
                    if shown > window_end + margin {
                        break;
                    }
                }
            } else if let Some(pts) = pts {
                let shown = pts - origin_s;
                let length = seconds(packet.duration(), base);
                if shown < window_end + margin && length > scan.longest_audio_packet {
                    scan.longest_audio_packet = length;
                }
                if scan.first_sound.is_none() {
                    scan.first_sound = Some(shown);
                }
            }
        }
        Ok(scan)
    })
    .await
}

pub async fn extract_video_metadata(file_path: &Path) -> Result<VideoMetadata, String> {
    probe_media(file_path).await.map(|probe| probe.metadata)
}

/// Probe a library file without allowing playlist demuxers or network protocols.
pub async fn probe_local_media_details(file_path: &Path) -> Result<MediaProbe, String> {
    let path = file_path.to_path_buf();
    run_media(move |cancelled| describe(&open_local_input(&path, cancelled)?)).await
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Own the cancellation signal outside the blocking task so dropping the async
/// caller interrupts the native input while the worker retains its I/O guards.
pub(crate) async fn run_media<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(Arc<AtomicBool>) -> Result<T, String> + Send + 'static,
{
    let cancel = CancelOnDrop(Arc::new(AtomicBool::new(false)));
    let token = cancel.0.clone();
    let result = tokio::task::spawn_blocking(move || {
        initialize()?;
        crate::diagnostics::capture(|| work(token))
    })
    .await
    .map_err(|error| format!("媒体处理任务失败: {error}"))?;
    drop(cancel);
    result
}

pub(crate) fn initialize() -> Result<(), String> {
    static INITIALIZED: OnceLock<Result<(), String>> = OnceLock::new();
    INITIALIZED
        .get_or_init(|| {
            ffmpeg::init().map_err(|error| format!("初始化 FFmpeg 失败: {error}"))?;
            crate::diagnostics::install();
            Ok(())
        })
        .clone()
}

/// Owns a context even before open succeeds. `avformat_open_input` may free and
/// null it on failure. Closing a null context is safe.
struct OpeningContext(*mut ffi::AVFormatContext);

impl Drop for OpeningContext {
    fn drop(&mut self) {
        // SAFETY: this pointer is either our sole context allocation or null.
        unsafe { ffi::avformat_close_input(&mut self.0) };
    }
}

pub(crate) fn open_input(
    file_path: &Path,
    cancelled: Arc<AtomicBool>,
) -> Result<format::context::Input, String> {
    open_source(file_path, cancelled, false)
}

pub(crate) fn open_local_input(
    file_path: &Path,
    cancelled: Arc<AtomicBool>,
) -> Result<format::context::Input, String> {
    open_source(file_path, cancelled, true)
}

fn open_source(
    path: &Path,
    cancelled: Arc<AtomicBool>,
    local_only: bool,
) -> Result<format::context::Input, String> {
    initialize()?;
    if cancelled.load(Ordering::Acquire) {
        return Err("媒体探测已取消".into());
    }
    let filename = CString::new(path_str(path)?)
        .map_err(|_| format!("媒体路径包含 NUL: {}", path.display()))?;
    let token = cancelled.clone();
    let interrupt = ffmpeg::util::interrupt::new(Box::new(move || token.load(Ordering::Acquire)));
    // SAFETY: allocate our context and configure it before any demuxer can run.
    let mut opening = OpeningContext(unsafe { ffi::avformat_alloc_context() });
    if opening.0.is_null() {
        return Err("分配媒体探测上下文失败".into());
    }
    let mut options = ffmpeg::Dictionary::new();
    if local_only {
        options.set(
            "format_whitelist",
            "mpegts,mov,matroska,webm,flv,avi,wav,flac,mp3,ogg",
        );
        options.set("protocol_whitelist", "file");
    }
    unsafe {
        (*opening.0).interrupt_callback = interrupt.interrupt;
        let mut raw_options = options.disown();
        let result = ffi::avformat_open_input(
            &mut opening.0,
            filename.as_ptr(),
            ptr::null(),
            &mut raw_options,
        );
        let _options = ffmpeg::Dictionary::own(raw_options);
        if result < 0 {
            return Err(format!("打开媒体失败: {}", ffmpeg::Error::from(result)));
        }
        let result = ffi::avformat_find_stream_info(opening.0, ptr::null_mut());
        if cancelled.load(Ordering::Acquire) {
            return Err("媒体探测已取消".into());
        }
        // Keep discovered streams even when some codec parameters are missing.
        if (*opening.0).nb_streams == 0 {
            return Err(if result < 0 {
                format!("未找到视频流: {}", ffmpeg::Error::from(result))
            } else {
                "未找到视频流".into()
            });
        }
        let context = std::mem::replace(&mut opening.0, ptr::null_mut());
        Ok(format::context::Input::wrap_with_interrupt(
            context,
            interrupt.guard,
        ))
    }
}

fn timestamp(value: i64, time_base: Rational) -> Option<f64> {
    if value == ffi::AV_NOPTS_VALUE || time_base.denominator() == 0 {
        return None;
    }
    let seconds =
        value as f64 * f64::from(time_base.numerator()) / f64::from(time_base.denominator());
    seconds.is_finite().then_some(seconds)
}

fn video_duration(video: Option<f64>, container: Option<f64>) -> f64 {
    video
        .filter(|duration| *duration > 0.0)
        .or_else(|| container.filter(|duration| *duration > 0.0))
        .unwrap_or(0.0)
}

fn frame_rate(rate: Rational) -> f64 {
    if rate.denominator() == 0 {
        0.0
    } else {
        f64::from(rate.numerator()) / f64::from(rate.denominator())
    }
}

fn codec_name(parameters: &ffmpeg::codec::Parameters) -> String {
    // SAFETY: parameters retain their owning format context. Descriptors have
    // static lifetimes. Match ffprobe's descriptor name, including an empty
    // codec name when no descriptor is available.
    unsafe {
        let descriptor = ffi::avcodec_descriptor_get((*parameters.as_ptr()).codec_id);
        if descriptor.is_null() {
            String::new()
        } else {
            CStr::from_ptr((*descriptor).name)
                .to_string_lossy()
                .into_owned()
        }
    }
}

fn describe(input: &format::context::Input) -> Result<MediaProbe, String> {
    if input.nb_streams() == 0 {
        return Err("未找到视频流".into());
    }
    let container_clock = Rational(1, ffi::AV_TIME_BASE);
    let container_duration = timestamp(input.duration(), container_clock);
    // SAFETY: input owns a live format context throughout this read.
    let container_start_time = unsafe { timestamp((*input.as_ptr()).start_time, container_clock) };
    // The same stream a copy trim selects, so that what is probed is what is
    // cut: a file can carry several video tracks and the first is not always
    // the one played.
    let video = crate::video_frame::video_stream(input)
        .and_then(|index| input.streams().find(|s| s.index() == index));
    let audio_stream = crate::audio::audio_stream(input)
        .and_then(|index| input.streams().find(|s| s.index() == index));
    let audio = audio_stream.map(|stream| {
        let parameters = stream.parameters();
        AudioStreamMetadata {
            codec: codec_name(&parameters),
            // SAFETY: the parameters are borrowed from the live input.
            sample_rate: unsafe { (*parameters.as_ptr()).sample_rate.max(0) as u32 },
            start_time: timestamp(stream.start_time(), stream.time_base()),
        }
    });
    let video_start_time = video
        .as_ref()
        .and_then(|stream| timestamp(stream.start_time(), stream.time_base()));
    let mut metadata = VideoMetadata {
        duration: video_duration(
            video
                .as_ref()
                .and_then(|stream| timestamp(stream.duration(), stream.time_base())),
            container_duration,
        ),
        width: 0,
        height: 0,
        video_codec: String::new(),
        audio_codec: audio
            .as_ref()
            .map_or_else(String::new, |audio| audio.codec.clone()),
        bitrate: input.bit_rate().max(0) as u64,
        fps: 0.0,
        file_size: input.io_size().unwrap_or(0).max(0) as u64,
    };
    let mut display_dimensions = (0, 0);
    if let Some(stream) = video {
        let parameters = stream.parameters();
        // SAFETY: the codec parameters remain owned by input until this returns.
        unsafe {
            metadata.width = (*parameters.as_ptr()).width.max(0) as u32;
            metadata.height = (*parameters.as_ptr()).height.max(0) as u32;
        }
        metadata.video_codec = codec_name(&parameters);
        metadata.fps = frame_rate(stream.rate());
        let matrix = stream
            .side_data()
            .find(|side| side.kind() == ffmpeg::packet::side_data::Type::DisplayMatrix)
            .and_then(|side| crate::video_frame::display_matrix(side.data()));
        display_dimensions =
            crate::video_frame::rotated_dimensions((metadata.width, metadata.height), matrix);
    }
    Ok(MediaProbe {
        metadata,
        display_dimensions,
        container_duration,
        container_start_time,
        video_start_time,
        audio,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io, path::PathBuf};

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/video")
            .join(name)
    }

    fn ts_fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    #[test]
    fn duration_falls_back_only_when_the_video_track_has_no_positive_length() {
        for (video, container, expected) in [
            (Some(9.5), Some(10.0), 9.5),
            (None, Some(5.023_222), 5.023_222),
            (Some(0.0), Some(4.0), 4.0),
            (Some(-1.0), Some(4.0), 4.0),
            (Some(0.0), None, 0.0),
            (None, Some(0.0), 0.0),
            (None, None, 0.0),
        ] {
            assert_eq!(video_duration(video, container), expected);
        }
    }

    #[test]
    fn timestamps_keep_zero_and_negative_starts_but_reject_nopts() {
        assert_eq!(timestamp(ffi::AV_NOPTS_VALUE, Rational(1, 1)), None);
        assert_eq!(timestamp(10, Rational(1, 0)), None);
        assert_eq!(timestamp(0, Rational(1, 48_000)), Some(0.0));
        assert_eq!(
            timestamp(-1024, Rational(1, 48_000)),
            Some(-1024.0 / 48_000.0)
        );
        assert_eq!(frame_rate(Rational(0, 0)), 0.0);
        assert_eq!(frame_rate(Rational(60_000, 1001)), 60_000.0 / 1001.0);
    }

    #[tokio::test]
    async fn probes_a_recorded_file_without_an_audio_track() {
        let metadata = extract_video_metadata(&fixture("test.mp4")).await.unwrap();
        assert!((metadata.duration - 5.45).abs() < 1e-6);
        assert_eq!((metadata.width, metadata.height), (3240, 2160));
        assert_eq!(metadata.video_codec, "h264");
        assert_eq!(metadata.audio_codec, "");
        assert_eq!(metadata.fps, 60.0);
        assert_eq!(
            metadata.file_size,
            std::fs::metadata(fixture("test.mp4")).unwrap().len()
        );
    }

    #[tokio::test]
    async fn display_dimensions_follow_rotation_without_changing_coded_metadata() {
        // Remux a real video to attach a track display matrix; probe with the
        // native implementation, without relying on ffprobe's interpretation.
        let available = crate::ffmpeg_command().arg("-version").output().await;
        if !available.is_ok_and(|output| output.status.success()) {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/video_frame/fixtures/seek.mp4");
        let original = probe_media(&source).await.unwrap();
        let coded = (original.metadata.width, original.metadata.height);
        assert_ne!(coded.0, coded.1, "fixture must distinguish a quarter turn");
        assert_eq!(original.display_dimensions, coded);
        for (angle, transpose) in [
            (0, false),
            (90, true),
            (-90, true),
            (180, false),
            (45, false),
        ] {
            let output = directory.path().join(format!("rotation-{angle}.mp4"));
            let remuxed = crate::ffmpeg_command()
                .args(["-v", "error", "-display_rotation", &angle.to_string(), "-i"])
                .arg(&source)
                .args(["-c", "copy", "-y"])
                .arg(&output)
                .output()
                .await
                .unwrap();
            assert!(
                remuxed.status.success(),
                "{}",
                String::from_utf8_lossy(&remuxed.stderr)
            );
            let probe = probe_media(&output).await.unwrap();
            assert_eq!(
                (probe.metadata.width, probe.metadata.height),
                coded,
                "coded dimensions at {angle}"
            );
            assert_eq!(
                probe.display_dimensions,
                if transpose { (coded.1, coded.0) } else { coded },
                "display dimensions at {angle}"
            );
        }
    }

    #[tokio::test]
    async fn probes_audio_only_files_and_exposes_the_first_audio_clock() {
        let probe = probe_media(&fixture("../audio/silence.wav")).await.unwrap();
        assert_eq!(probe.metadata.video_codec, "");
        assert_eq!((probe.metadata.width, probe.metadata.height), (0, 0));
        assert_eq!(probe.display_dimensions, (0, 0));
        assert_eq!(probe.metadata.audio_codec, "pcm_s16le");
        assert_eq!(probe.metadata.duration, 0.25);
        let audio = probe.audio.unwrap();
        assert_eq!(audio.codec, "pcm_s16le");
        assert_eq!(audio.sample_rate, 16_000);
        assert_eq!(audio.start_time, None);
    }

    #[tokio::test]
    async fn ts_files_with_missing_parameters_keep_known_metadata() {
        let valid = extract_video_metadata(&ts_fixture("probe-h264.ts"))
            .await
            .unwrap();
        let missing = extract_video_metadata(&ts_fixture("probe-h264-no-parameters.ts"))
            .await
            .unwrap();
        assert_eq!((valid.width, valid.height), (64, 48));
        assert_eq!((missing.width, missing.height), (0, 0));
        assert_eq!(missing.video_codec, "h264");
        assert!((missing.duration - 0.4).abs() < 1e-6);
        assert_eq!(missing.fps, 25.0);
    }

    #[tokio::test]
    async fn invalid_or_missing_inputs_return_errors() {
        let dir = tempfile::tempdir().unwrap();
        assert!(probe_media(&dir.path().join("absent.mp4")).await.is_err());
        let invalid = dir.path().join("invalid.mp4");
        std::fs::write(&invalid, b"not a media file").unwrap();
        assert!(probe_media(&invalid).await.is_err());
    }

    #[tokio::test]
    async fn restricted_probes_reject_manifests_without_opening_nested_inputs() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/segment.ts", listener.local_addr().unwrap());
        let local = ts_fixture("probe-h264.ts");
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("clip.mp4");
        for target in [url, local.to_str().unwrap().to_owned()] {
            for manifest in [
                format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n{target}\n#EXT-X-ENDLIST\n"),
                format!("ffconcat version 1.0\nfile '{target}'\n"),
            ] {
                std::fs::write(&file, &manifest).unwrap();
                assert!(probe_local_media_details(&file).await.is_err());
            }
        }
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[tokio::test]
    async fn cancelling_a_stalled_http_probe_closes_its_native_connection() {
        use std::time::Duration;
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
            sync::oneshot,
            time::timeout,
        };

        // Always release the socket and abort the probe on assertion failure:
        // Tokio cannot abort a running spawn_blocking task by itself.
        struct AbortOnDrop(tokio::task::AbortHandle);
        impl Drop for AbortOnDrop {
            fn drop(&mut self) {
                self.0.abort();
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (ready_tx, ready_rx) = oneshot::channel();
        let mut server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut bytes = [0; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = socket.read(&mut bytes).await.unwrap();
                assert!(read > 0 && request.len() < 16 * 1024);
                request.extend_from_slice(&bytes[..read]);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: 1000000000\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            ready_tx.send(()).unwrap();
            // With no response body the native demuxer blocks in HTTP read.
            // Only cancelling/closing that client can make this return EOF.
            socket.read(&mut bytes).await
        });
        let _server_guard = AbortOnDrop(server.abort_handle());
        let url = PathBuf::from(format!("http://{address}/stalled.ts"));
        let probe = tokio::spawn(async move { probe_media(&url).await });
        let _probe_guard = AbortOnDrop(probe.abort_handle());
        timeout(Duration::from_secs(5), ready_rx)
            .await
            .expect("native probe did not open the HTTP input")
            .unwrap();
        // The probe cannot finish without a body, and cancelling it must be
        // what ends the server's read: either at EOF, or with the reset a
        // closed socket with unread data produces on Windows.
        assert!(!probe.is_finished());
        probe.abort();
        assert!(probe.await.unwrap_err().is_cancelled());
        let closed = timeout(Duration::from_secs(5), &mut server)
            .await
            .expect("cancelled native worker retained the HTTP socket")
            .unwrap();
        let closed = match closed {
            Ok(0) => true,
            Err(error) => error.kind() == std::io::ErrorKind::ConnectionReset,
            Ok(_) => false,
        };
        assert!(closed, "the cancelled probe's connection stayed open");
    }

    #[tokio::test]
    async fn native_fields_match_ffprobe_when_available() {
        use crate::ffprobe_command;
        let available = ffprobe_command().arg("-version").output().await;
        if !available.is_ok_and(|output| output.status.success()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let joined = dir.path().join("joined.mp4");
        let mut contents = std::fs::read(fixture("init.m4s")).unwrap();
        contents.extend(std::fs::read(fixture("segment.m4s")).unwrap());
        std::fs::write(&joined, contents).unwrap();
        for path in [
            fixture("test.mp4"),
            fixture("../audio/silence.wav"),
            joined,
            ts_fixture("probe-h264.ts"),
            ts_fixture("probe-h264-no-parameters.ts"),
        ] {
            let output = ffprobe_command()
                .args([
                    "-v",
                    "quiet",
                    "-show_streams",
                    "-show_format",
                    "-of",
                    "json",
                ])
                .arg(&path)
                .output()
                .await
                .unwrap();
            assert!(output.status.success(), "{}", path.display());
            let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            let probe = probe_media(&path).await.unwrap();
            let metadata = &probe.metadata;
            let streams = report["streams"].as_array().unwrap();
            let video = streams
                .iter()
                .find(|stream| stream["codec_type"] == "video");
            let audio = streams
                .iter()
                .find(|stream| stream["codec_type"] == "audio");
            let number = |value: &serde_json::Value| {
                value.as_str().and_then(|value| value.parse::<f64>().ok())
            };
            let close = |actual: Option<f64>, expected: Option<f64>| match (actual, expected) {
                (Some(actual), Some(expected)) => assert!(
                    (actual - expected).abs() <= 1e-6,
                    "{}: {actual} != {expected}",
                    path.display()
                ),
                (None, None) => (),
                pair => panic!("{}: {pair:?}", path.display()),
            };
            close(
                probe.container_duration,
                number(&report["format"]["duration"]),
            );
            close(
                probe.container_start_time,
                number(&report["format"]["start_time"]),
            );
            close(
                probe.video_start_time,
                video.and_then(|stream| number(&stream["start_time"])),
            );
            close(
                Some(metadata.duration),
                Some(video_duration(
                    video.and_then(|stream| number(&stream["duration"])),
                    number(&report["format"]["duration"]),
                )),
            );
            assert_eq!(
                metadata.width,
                video
                    .and_then(|stream| stream["width"].as_u64())
                    .unwrap_or(0) as u32
            );
            assert_eq!(
                metadata.height,
                video
                    .and_then(|stream| stream["height"].as_u64())
                    .unwrap_or(0) as u32
            );
            assert_eq!(
                metadata.video_codec,
                video
                    .and_then(|stream| stream["codec_name"].as_str())
                    .unwrap_or("")
            );
            assert_eq!(
                metadata.audio_codec,
                audio
                    .and_then(|stream| stream["codec_name"].as_str())
                    .unwrap_or("")
            );
            let expected_fps = video
                .and_then(|stream| stream["r_frame_rate"].as_str())
                .and_then(|rate| rate.split_once('/'))
                .and_then(|(numerator, denominator)| {
                    let numerator = numerator.parse::<f64>().ok()?;
                    let denominator = denominator.parse::<f64>().ok()?;
                    (denominator != 0.0).then_some(numerator / denominator)
                })
                .unwrap_or(0.0);
            close(Some(metadata.fps), Some(expected_fps));
            assert_eq!(
                metadata.bitrate,
                report["format"]["bit_rate"]
                    .as_str()
                    .and_then(|rate| rate.parse::<u64>().ok())
                    .unwrap_or(0)
            );
            assert_eq!(metadata.file_size, std::fs::metadata(&path).unwrap().len());
            if let (Some(probed), Some(stream)) = (&probe.audio, audio) {
                assert_eq!(
                    probed.sample_rate,
                    stream["sample_rate"]
                        .as_str()
                        .unwrap()
                        .parse::<u32>()
                        .unwrap()
                );
                close(probed.start_time, number(&stream["start_time"]));
            }
        }
    }
}
