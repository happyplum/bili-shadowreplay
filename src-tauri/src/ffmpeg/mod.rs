use std::path::Path;

pub mod audio;
pub mod clip;
pub mod general;
pub mod hwaccel;
pub mod metadata;
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native_gpu;
pub mod project;
mod project_plan;
pub mod runner;

use crate::progress::progress_reporter::{ProgressReporter, ProgressReporterTrait};
#[cfg(test)]
pub(crate) use audio::get_audio_duration;
#[cfg(test)]
pub use clip::trim_video;
#[cfg(test)]
use ffmpeg_utils::extract_video_metadata;
pub use metadata::{
    check_ffmpeg, check_videos, extract_frame, generate_thumbnail, get_random_thumbnail_timestamp,
};

use self::runner::{run_native_media, ProgressMode, ProgressTotal};

/// Duration of each `xfade` / `acrossfade` overlap when concatenating clips.
pub const TRANSITION_DURATION_SECS: f64 = 1.0;

// 执行FFmpeg转换的通用函数
async fn execute_native_conversion(
    plan: ffmpeg_utils::MediaPlan,
    reporter: &ProgressReporter,
    mode_name: &str,
) -> Result<(), String> {
    run_native_media(
        plan,
        ProgressMode::stage(
            format!("转换视频格式（{mode_name}）"),
            ProgressTotal::FirstInput,
        ),
        format!("视频格式转换失败 ({mode_name})"),
        Some(reporter),
    )
    .await?;

    reporter
        .update(&format!("视频格式转换完成 100% ({mode_name})"))
        .await;
    Ok(())
}

// 尝试流复制转换（无损，速度快）
pub async fn try_stream_copy_conversion(
    source: &Path,
    dest: &Path,
    reporter: &ProgressReporter,
) -> Result<(), String> {
    reporter.update("正在转换视频格式... 0% (无损模式)").await;

    let mut plan = clip::single_input_plan(
        source,
        dest,
        ffmpeg_utils::StreamMode::Copy,
        ffmpeg_utils::StreamMode::Copy,
    );
    plan.outputs[0].negative_ts = ffmpeg_utils::NegativeTs::MakeZero;
    plan.outputs[0].faststart = true;
    execute_native_conversion(plan, reporter, "无损转换").await
}

// 高质量重编码转换（兼容性好，质量高）
pub async fn try_high_quality_conversion(
    source: &Path,
    dest: &Path,
    reporter: &ProgressReporter,
) -> Result<(), String> {
    reporter.update("正在转换视频格式... 0% (高质量模式)").await;

    let video = ffmpeg_utils::VideoEncodeOptions {
        encoder: "libx264".into(),
        options: [
            ("preset".into(), "slow".into()),
            ("crf".into(), "18".into()),
        ]
        .into_iter()
        .collect(),
        ..Default::default()
    };
    let audio = ffmpeg_utils::AudioEncodeOptions {
        bit_rate: Some(192_000),
        ..Default::default()
    };
    let mut plan = clip::single_input_plan(
        source,
        dest,
        ffmpeg_utils::StreamMode::Video(video),
        ffmpeg_utils::StreamMode::Audio(audio),
    );
    plan.outputs[0].negative_ts = ffmpeg_utils::NegativeTs::MakeZero;
    plan.outputs[0].faststart = true;
    execute_native_conversion(plan, reporter, "高质量转换").await
}

// 带进度的视频格式转换函数（智能质量保持策略）
pub async fn convert_video_format(
    source: &Path,
    dest: &Path,
    reporter: &ProgressReporter,
) -> Result<(), String> {
    // 先尝试stream copy（无损转换），如果失败则使用高质量重编码
    match try_stream_copy_conversion(source, dest, reporter).await {
        Ok(()) => Ok(()),
        Err(stream_copy_error) => {
            reporter.update("流复制失败，使用高质量重编码模式...").await;
            log::warn!("Stream copy failed: {stream_copy_error}, falling back to re-encoding");
            try_high_quality_conversion(source, dest, reporter).await
        }
    }
}

// tests
#[cfg(test)]
mod tests {
    use super::*;

    // 测试视频元数据提取
    #[tokio::test]
    async fn test_extract_video_metadata() {
        let test_video = Path::new("tests/video/test.mp4");
        if test_video.exists() {
            let metadata = extract_video_metadata(test_video).await.unwrap();
            println!("metadata: {:?}", metadata);
            assert!(metadata.duration > 0.0);
            assert!(metadata.width > 0);
            assert!(metadata.height > 0);
        }
    }

    // 测试音频时长获取
    #[tokio::test]
    async fn test_get_audio_duration() {
        let test_audio = Path::new("tests/audio/test.wav");
        if test_audio.exists() {
            let duration = get_audio_duration(test_audio).await.unwrap();
            assert!(duration > 0);
        }
    }

    // 测试缩略图生成
    #[tokio::test]
    async fn test_generate_thumbnail() {
        let file = Path::new("tests/video/test.mp4");
        if file.exists() {
            let thumbnail_file = generate_thumbnail(file, 0.0).await.unwrap();
            assert!(thumbnail_file.exists());
            assert_eq!(thumbnail_file.extension().unwrap(), "jpg");
            // clean up
            let _ = std::fs::remove_file(thumbnail_file);
        }
    }

    // 测试 FFmpeg 版本检查
    #[tokio::test]
    async fn test_check_ffmpeg() {
        let result = check_ffmpeg().await;
        match result {
            Ok(version) => {
                assert!(!version.is_empty());
                // FFmpeg 版本字符串可能不包含 "ffmpeg" 这个词，所以检查是否包含数字
                assert!(version.chars().any(|c| c.is_ascii_digit()));
            }
            Err(_) => {
                // FFmpeg 可能没有安装，这是正常的
                println!("FFmpeg not available for testing");
            }
        }
    }

    // 测试硬件加速能力探测
    #[tokio::test]
    async fn test_list_supported_hwaccels() {
        match super::hwaccel::list_supported_hwaccels().await {
            Ok(hwaccels) => {
                println!("hwaccels: {:?}", hwaccels);
                let mut sorted = hwaccels.clone();
                sorted.sort();
                sorted.dedup();
                assert_eq!(sorted.len(), hwaccels.len());
            }
            Err(_) => {
                println!("FFmpeg hardware acceleration query not available for testing");
            }
        }
    }
}
