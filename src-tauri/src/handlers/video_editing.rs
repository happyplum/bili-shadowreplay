use crate::database::video::VideoRow;
use crate::handlers::project::checked_material_path;
use crate::state::State;
use crate::state_type;
use base64::Engine;
use ffmpeg_utils::{extract_video_metadata, VideoMetadata};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[cfg(not(test))]
use tauri::State as TauriState;

#[derive(Debug, Serialize, Deserialize)]
pub struct VideoFrame {
    pub timestamp: f64,
    pub image_base64: String,
}

pub(crate) async fn extract_inspection_frames(
    state: state_type!(),
    video_id: i64,
    timestamps: Vec<f64>,
    max_frames: usize,
) -> Result<Vec<VideoFrame>, String> {
    // Bound simultaneous decoder sessions even across different MCP clients.
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _slot = SLOTS.acquire().await.map_err(|error| error.to_string())?;
    let (video_path, metadata) = material_metadata(state, video_id).await?;
    let selected = frame_timestamps(timestamps, max_frames, metadata.duration);
    inspection_frames(&video_path, selected).await
}

async fn inspection_frames(
    video_path: &Path,
    timestamps: Vec<f64>,
) -> Result<Vec<VideoFrame>, String> {
    let images = ffmpeg_utils::extract_jpeg_previews(video_path, &timestamps, Some(5), 768).await?;
    Ok(timestamps
        .into_iter()
        .zip(images)
        .map(|(timestamp, image)| VideoFrame {
            timestamp,
            image_base64: base64::engine::general_purpose::STANDARD.encode(image),
        })
        .collect())
}

async fn material_metadata(
    state: state_type!(),
    video_id: i64,
) -> Result<(PathBuf, VideoMetadata), String> {
    let video = state
        .db
        .get_video(video_id)
        .await
        .map_err(|e| format!("Failed to get video: {}", e))?;

    let output_dir = PathBuf::from(&state.config.read().await.output);
    let video_path = checked_material_path(&output_dir, &video)?;
    let metadata = extract_video_metadata(&video_path).await?;
    Ok((video_path, metadata))
}

fn frame_timestamps(timestamps: Vec<f64>, max_frames: usize, duration: f64) -> Vec<f64> {
    let max_frames = max_frames.min(10);
    if timestamps.is_empty() {
        (0..max_frames)
            .map(|i| (i as f64 / max_frames as f64) * duration)
            .collect()
    } else {
        // Limit first. Keep NaN for the native timestamp validator, just as
        // the original single-frame path did.
        timestamps
            .into_iter()
            .take(max_frames)
            .filter(|time| *time <= duration || time.is_nan())
            .collect()
    }
}

/// Get detailed video metadata
pub(crate) async fn get_video_metadata(
    state: state_type!(),
    video_id: i64,
) -> Result<VideoMetadata, String> {
    Ok(material_metadata(state, video_id).await?.1)
}

/// Merge multiple videos into one
pub(crate) async fn merge_videos(
    state: state_type!(),
    video_ids: Vec<i64>,
    output_title: String,
    output_note: String,
    transition: Option<String>,
    render_settings: Option<crate::project::RenderSettings>,
) -> Result<i64, String> {
    if let Some(settings) = &render_settings {
        settings.validate()?;
    }
    if video_ids.is_empty() {
        return Err("No videos to merge".to_string());
    }

    let _operation = crate::material::output_operation().await;
    let output_dir = PathBuf::from(&state.config.read().await.output);
    let mut video_paths = Vec::with_capacity(video_ids.len());
    for id in &video_ids {
        let video = state
            .db
            .get_video(*id)
            .await
            .map_err(|e| format!("Failed to get video {}: {}", id, e))?;
        video_paths.push(checked_material_path(&output_dir, &video)?);
    }

    let output_filename = format!(
        "merged_{}_{}.mp4",
        chrono::Local::now().format("%Y%m%d_%H%M%S"),
        uuid::Uuid::new_v4()
    );
    let output_path = output_dir.join(&output_filename);

    let transition_type = transition.as_deref().unwrap_or("none");

    // If no transition or only one video, use simple concat
    if render_settings.is_none() && (transition_type == "none" || video_paths.len() == 1) {
        crate::ffmpeg::general::concat_copy_videos(
            None::<&crate::progress::progress_reporter::ProgressReporter>,
            &video_paths,
            &output_path,
        )
        .await
        .map_err(|error| format!("Video merge failed: {error}"))?;
    } else {
        // Only pass known xfade transitions into the filter graph
        let xfade_transition = match transition_type {
            "none" => "none",
            "fade" => "fade",
            "dissolve" => "dissolve",
            "wipeleft" => "wipeleft",
            "wiperight" => "wiperight",
            "slideup" => "slideup",
            "slidedown" => "slidedown",
            _ => "fade",
        };

        // Cross-fades the audio along with the video
        // and conforms inputs of different size or frame rate for xfade.
        crate::ffmpeg::general::concat_videos_with_settings(
            None::<&crate::progress::progress_reporter::ProgressReporter>,
            &video_paths,
            &output_path,
            Some(xfade_transition),
            render_settings.as_ref(),
        )
        .await
        .map_err(|e| format!("FFmpeg merge with transition failed: {}", e))?;
    }

    let merged = crate::ffmpeg::runner::TempArtifact::new(&output_path);
    let file_size = tokio::fs::metadata(&output_path)
        .await
        .map_err(|e| format!("Failed to get file size: {}", e))?
        .len();

    // Transitions overlap neighbouring videos, so measure the finished output.
    let duration = extract_video_metadata(&output_path).await?.duration;

    // Create new video row
    let new_video = VideoRow {
        id: 0, // Will be auto-generated
        cover: String::new(),
        // A merge always creates a managed file, even if all inputs were external.
        file: output_filename,
        external_path: String::new(),
        note: output_note,
        duration,
        size: file_size as i64,
        status: 0,
        bvid: String::new(),
        title: output_title,
        created_at: chrono::Utc::now().to_rfc3339(),
    };

    // Once SQLite starts the insert, cancellation cannot rule out a commit.
    merged.keep();
    let result = state
        .db
        .add_video(&new_video)
        .await
        .map_err(|e| format!("Failed to insert video: {}", e))?;

    Ok(result.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn merge_stores_the_finished_video_duration_at_full_precision() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        let input = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4");
        let source = crate::handlers::video::import_external_video(
            state.clone(),
            "import".into(),
            input.to_string_lossy().into_owned(),
            "original".into(),
        )
        .await
        .unwrap();
        let id = merge_videos(
            state.clone(),
            vec![source.id, source.id],
            "joined".into(),
            String::new(),
            None,
            None,
        )
        .await
        .unwrap();
        let merged = state.db.get_video(id).await.unwrap();
        assert!(!merged.is_external());
        let output = PathBuf::from(&state.config.read().await.output).join(&merged.file);
        let metadata = extract_video_metadata(&output).await.unwrap();
        assert!(metadata.duration.fract() > 0.0);
        assert_eq!(merged.duration, metadata.duration);
    }

    #[test]
    fn frame_selection_limits_before_filtering_and_preserves_explicit_timestamps() {
        assert_eq!(
            frame_timestamps(vec![3.0, 8.0, 0.25, 3.0, 1.0], 4, 3.0),
            [3.0, 0.25, 3.0]
        );
        assert_eq!(frame_timestamps(vec![], 3, 9.0), [0.0, 3.0, 6.0]);
        assert!(frame_timestamps(vec![], 0, 9.0).is_empty());
        assert_eq!(frame_timestamps(vec![], 11, 9.0).len(), 10);
        assert_eq!(frame_timestamps(vec![1.0; 11], 11, 9.0).len(), 10);
    }

    #[tokio::test]
    async fn inspection_frames_pair_base64_jpegs_with_original_timestamps_without_gui() {
        let video_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4");
        let times = vec![0.45, 0.0, 1.0, 0.45, 0.1000009];
        let frames = inspection_frames(&video_path, times.clone()).await.unwrap();
        assert_eq!(frames.len(), times.len());
        for (frame, time) in frames.iter().zip(times) {
            assert_eq!(frame.timestamp, time);
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&frame.image_base64)
                .unwrap();
            assert_eq!(
                bytes,
                ffmpeg_utils::extract_jpeg(&video_path, time, Some(5))
                    .await
                    .unwrap()
            );
        }
    }
}
