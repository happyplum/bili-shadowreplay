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

fn video_input(output: &Path, video: &VideoRow) -> Result<PathBuf, String> {
    if video.is_external() {
        return checked_material_path(output, video);
    }
    resolve_video_path(output, &video.file)
}

// Some older managed rows held absolute paths, which must still point into
// the output directory. Only an explicit reference can point elsewhere.
fn resolve_video_path(output: &Path, file: &str) -> Result<PathBuf, String> {
    let path = Path::new(file);
    let relative = path.strip_prefix(output).unwrap_or(path);
    let key = relative.to_str().ok_or("素材文件路径无效")?;
    #[cfg(windows)]
    let normalized = key.replace(std::path::MAIN_SEPARATOR, "/");
    #[cfg(windows)]
    let key = normalized.as_str();
    crate::handlers::project::local_path(output, key)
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
    let video_path = video_input(&output_dir, &video)?;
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
    let mut videos = Vec::new();
    for id in &video_ids {
        let video = state
            .db
            .get_video(*id)
            .await
            .map_err(|e| format!("Failed to get video {}: {}", id, e))?;
        videos.push(video);
    }

    let output_dir = PathBuf::from(&state.config.read().await.output);
    let video_paths = videos
        .iter()
        .map(|video| video_input(&output_dir, video))
        .collect::<Result<Vec<_>, _>>()?;
    let output_filename = format!(
        "merged_{}_{}.mp4",
        chrono::Local::now().format("%Y%m%d_%H%M%S"),
        uuid::Uuid::new_v4()
    );
    let output_path = output_dir.join(&output_filename);

    let transition_type = transition.as_deref().unwrap_or("none");

    // If no transition or only one video, use simple concat
    if render_settings.is_none() && (transition_type == "none" || videos.len() == 1) {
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
            None,
            render_settings.as_ref(),
        )
        .await
        .map_err(|e| format!("FFmpeg merge with transition failed: {}", e))?;
    }

    // Get file size
    let file_size = tokio::fs::metadata(&output_path)
        .await
        .map_err(|e| format!("Failed to get file size: {}", e))?
        .len();

    // Transitions overlap neighbouring videos, so the merged length is shorter
    // than the sum of the inputs; read it from the result instead.
    let total_duration = match extract_video_metadata(&output_path).await {
        Ok(metadata) => metadata.duration as i64,
        Err(e) => {
            log::warn!("Failed to read merged video length: {e}");
            videos.iter().map(|v| v.length).sum()
        }
    };

    // Create new video row
    let new_video = VideoRow {
        id: 0, // Will be auto-generated
        room_id: videos[0].room_id.clone(),
        cover: String::new(),
        // A merge always creates a managed file, even if all inputs were external.
        file: output_filename,
        external_path: String::new(),
        note: output_note,
        length: total_duration,
        size: file_size as i64,
        status: 0,
        bvid: String::new(),
        title: output_title,
        desc: String::new(),
        tags: String::new(),
        area: 0,
        created_at: chrono::Utc::now().to_rfc3339(),
        platform: videos[0].platform.clone(),
        live_id: String::new(),
        source: String::new(),
        duration: 0.0,
        danmu_embedded: videos.iter().all(|video| video.danmu_embedded),
    };

    // Insert into database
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

    #[test]
    fn inspection_accepts_local_files_and_legacy_absolute_keys_only_in_the_library() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("library");
        std::fs::create_dir(&output).unwrap();
        let file = output.join("clip.mp4");
        std::fs::write(&file, b"video").unwrap();
        assert_eq!(resolve_video_path(&output, "clip.mp4").unwrap(), file);
        assert_eq!(
            resolve_video_path(&output, file.to_str().unwrap()).unwrap(),
            file
        );
        let other = directory.path().join("other.mp4");
        std::fs::write(&other, b"not a material").unwrap();
        assert!(resolve_video_path(&output, other.to_str().unwrap()).is_err());
        assert!(resolve_video_path(&output, "../other.mp4").is_err());
    }
}
