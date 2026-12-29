//! Native probing, playback audio, preview frames and structured media execution.
//! External executable helpers exist only in unit tests or with the explicit
//! `cli-test-oracles` feature.

mod audio;
mod capabilities;
mod command;
mod diagnostics;
mod discontinuity;
mod media;
mod metadata;
mod output;
pub mod profiling;
mod video_frame;

#[cfg(all(feature = "vulkan-video", not(bsr_ffmpeg_9_0)))]
compile_error!("The vulkan-video feature requires FFmpeg 9 or newer");
#[cfg(all(feature = "vulkan-video", not(target_pointer_width = "64")))]
compile_error!("The vulkan-video backend requires a 64-bit target");
#[cfg(all(feature = "vulkan-video", bsr_ffmpeg_9_0, target_pointer_width = "64"))]
pub mod vulkan_video;

pub use audio::{
    decode_audio, decode_audio_range, decode_audio_timeline, decode_local_audio_timeline,
    decode_local_stereo_timeline, encode_flac_preview, AudioDecodeOptions, AudioDecodeResult,
    AudioRange, AudioSink, AudioTiming,
};
pub use capabilities::{
    available_video_encoders, linked_ffmpeg_version, video_is_sdr_bt709, video_supports_gpu_sdr,
    video_supports_motion_grid,
};
pub use command::path_str;
#[cfg(any(test, feature = "cli-test-oracles"))]
pub use command::{ffmpeg_command, ffmpeg_path, ffprobe_command, ffprobe_path};
pub use discontinuity::is_timestamp_discontinuity;
pub use media::{
    execute_media_plan, execute_with_sources, parse_frame_rate, probe_video_encoder,
    raw_video_channel, scale_pad_filter, AudioEncodeOptions, AvOptions, ColorSource,
    FilterGraphPlan, FrameRatePolicy, GraphInput, GraphOutput, HardwareDevice, InputSeek,
    MediaBindings, MediaError, MediaInput, MediaJobResult, MediaKind, MediaOutput, MediaPlan,
    MediaProgress, MediaProgressCallback, MediaProgressTotal, MediaResourceLease, MediaSource,
    MediaStage, NegativeTs, RawVideoAlpha, RawVideoCancelHandle, RawVideoFrame, RawVideoInput,
    RawVideoSender, RawVideoSpec, RawVideoStats, SilenceSource, StreamMode, StreamRoute,
    StreamSelector, StreamSource, SubtitleEncodeOptions, VideoEncodeOptions, VideoFrame,
    VideoFrameInfo, VideoFrameProcessor, VideoFrameProcessorFactory, VideoRational,
};
pub use metadata::{
    extract_video_metadata, extract_video_metadata_from_bytes, extract_video_metadata_from_parts,
    extract_video_metadata_with_init, measure_file, probe_local_media, probe_local_media_details,
    probe_media, probe_media_from_parts, scan_copy_window, AudioDecoderConfig, AudioLayout,
    AudioStreamMetadata, CopyWindowScan, MediaMeasure, MediaProbe, VideoDecoderConfig,
    VideoMetadata,
};
pub use video_frame::{
    extract_jpeg, extract_jpeg_from_bytes, extract_jpeg_previews, extract_jpeg_scaled,
    extract_local_jpeg_previews, write_jpeg,
};
