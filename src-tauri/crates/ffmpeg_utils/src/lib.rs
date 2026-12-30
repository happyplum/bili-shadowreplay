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
    decode_audio, decode_audio_timeline, encode_flac_preview, AudioDecodeOptions,
    AudioDecodeResult, AudioRange, AudioSink, AudioTiming,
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
    scale_pad_filter, AudioEncodeOptions, AvOptions, ColorSource, FilterGraphPlan, FrameRatePolicy,
    GraphInput, GraphOutput, HardwareDevice, InputSeek, MediaBindings, MediaError, MediaInput,
    MediaJobResult, MediaKind, MediaOutput, MediaPlan, MediaProgress, MediaProgressCallback,
    MediaProgressTotal, MediaResourceLease, MediaSource, MediaStage, NegativeTs, StreamMode,
    StreamRoute, StreamSelector, StreamSource, VideoEncodeOptions, VideoFrame, VideoFrameInfo,
    VideoFrameProcessor, VideoFrameProcessorFactory, VideoRational,
};
pub use metadata::{
    extract_video_metadata, measure_file, probe_local_media_details, probe_media, scan_copy_window,
    AudioStreamMetadata, CopyWindowScan, MediaMeasure, MediaProbe, VideoMetadata,
};
pub use video_frame::{
    extract_jpeg, extract_jpeg_previews, extract_jpeg_scaled, extract_local_jpeg_previews,
    write_jpeg,
};
