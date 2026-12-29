use crate::{database::Database, handlers::utils::decode_data_url};
use std::{path::PathBuf, sync::Arc};

pub async fn try_convert_clip_covers(
    db: &Arc<Database>,
    output_path: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    let videos = db.get_all_videos().await?;
    log::debug!("videos: {}", videos.len());
    for video in &videos {
        let cover = video.cover.clone();
        if cover.starts_with("data:") {
            let bytes = match decode_data_url(&cover) {
                Ok(bytes) => bytes,
                Err(e) => {
                    log::warn!("Skipping invalid cover for {}: {e}", video.file);
                    continue;
                }
            };

            let video_file_path = output_path.join(video.file.clone());
            let cover_file_path = video_file_path.with_extension("jpg");
            log::debug!("cover_file_path: {}", cover_file_path.display());
            tokio::fs::write(&cover_file_path, bytes).await?;

            log::info!("convert clip cover: {}", cover_file_path.display());
            let cover_name = cover_file_path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| format!("Invalid cover path: {}", cover_file_path.display()))?;
            db.update_video_cover(video.id, cover_name).await?;
        }
    }
    Ok(())
}
