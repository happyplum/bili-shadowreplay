use crate::database::upload::UploadRow;
use crate::database::video::VideoRow;
use crate::ffmpeg;
use crate::ffmpeg::runner::TempArtifact;
use crate::handlers::utils::decode_cover;
use crate::progress::progress_reporter::{ProgressReporter, ProgressReporterTrait};
use base64::Engine;
use chrono::{Local, Utc};
use recorder::platforms::bilibili;
use recorder::platforms::bilibili::profile::{Profile, UploadTarget};
use std::path::{Path, PathBuf};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::state::State;
use crate::state_type;

#[cfg(not(test))]
use {tauri::State as TauriState, tauri_plugin_notification::NotificationExt};

/// Reserve the output suffix and choose how to write it from the same decision.
#[derive(Debug, PartialEq, Eq)]
enum VideoImport<'a> {
    Copy(&'a str),
    ConvertFlv,
    StageAndConvertFlv,
}

impl<'a> VideoImport<'a> {
    fn for_source(source: &'a Path) -> Self {
        let extension = source.extension().and_then(|s| s.to_str()).unwrap_or("mp4");
        if !extension.eq_ignore_ascii_case("flv") {
            return Self::Copy(extension);
        }

        // Only FLV conversion needs staging. Drive letters are not network schemes.
        let path = source.to_string_lossy();
        let protocols = [
            "ftp://", "sftp://", "ftps://", "http://", "https://", "smb://", "cifs://", "nfs://",
            "afp://", "ssh://", "scp://",
        ];
        if path.starts_with("\\\\")
            || protocols.iter().any(|prefix| {
                path.get(..prefix.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
            })
        {
            Self::StageAndConvertFlv
        } else {
            Self::ConvertFlv
        }
    }

    fn extension(&self) -> &str {
        match self {
            Self::Copy(extension) => extension,
            Self::ConvertFlv | Self::StageAndConvertFlv => "mp4",
        }
    }
}

enum ImportCopy {
    Direct,
    NetworkStage,
}

// Only reads from a network source are retried. A successful read starts a
// fresh retry budget for the next chunk; never replay a partially written chunk.
async fn read_network_chunk(
    source: &mut (impl tokio::io::AsyncRead + Unpin),
    buffer: &mut [u8],
    reporter: &impl ProgressReporterTrait,
) -> Result<usize, String> {
    const MAX_ATTEMPTS: u32 = 3;
    let mut attempt = 0;
    loop {
        let error = match source.read(buffer).await {
            Ok(n) => return Ok(n),
            Err(error) => error,
        };
        attempt += 1;
        log::warn!("网络读取错误 (尝试 {attempt}/{MAX_ATTEMPTS}): {error}");
        if attempt == MAX_ATTEMPTS {
            return Err(format!("网络文件读取失败，已重试{MAX_ATTEMPTS}次: {error}"));
        }
        tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
        reporter
            .update(&format!(
                "网络连接中断，正在重试... ({attempt}/{MAX_ATTEMPTS})"
            ))
            .await;
    }
}

async fn copy_file_with_progress(
    source: &Path,
    mut dest_file: File,
    mode: ImportCopy,
    reporter: &impl ProgressReporterTrait,
) -> Result<(), String> {
    let (source_label, dest_label) = match mode {
        ImportCopy::Direct => ("源文件", "文件"),
        ImportCopy::NetworkStage => ("网络源文件", "临时文件"),
    };
    let mut source_file = File::open(source)
        .await
        .map_err(|e| format!("无法打开{source_label}: {e}"))?;
    let total_size = source_file
        .metadata()
        .await
        .map_err(|e| format!("无法获取文件大小: {e}"))?
        .len();
    let mut copied = 0u64;

    let mut buffer = vec![0u8; 64 * 1024];
    let mut last_reported_percent = 0;

    loop {
        let bytes_read = match mode {
            ImportCopy::Direct => source_file
                .read(&mut buffer)
                .await
                .map_err(|e| format!("读取文件失败: {e}"))?,
            ImportCopy::NetworkStage => {
                read_network_chunk(&mut source_file, &mut buffer, reporter).await?
            }
        };
        if bytes_read == 0 {
            break;
        }

        dest_file
            .write_all(&buffer[..bytes_read])
            .await
            .map_err(|e| format!("写入{dest_label}失败: {e}"))?;
        copied += bytes_read as u64;

        // 计算进度百分比，只在变化时更新
        let percent = if total_size > 0 {
            ((copied as f64 / total_size as f64) * 100.0) as u32
        } else {
            0
        };

        if percent != last_reported_percent {
            let message = match mode {
                ImportCopy::Direct => format!("正在复制视频文件... {percent}%"),
                ImportCopy::NetworkStage => format!(
                    "正在从网络复制文件... {percent}% ({:.1}MB/{:.1}MB)",
                    copied as f64 / (1024.0 * 1024.0),
                    total_size as f64 / (1024.0 * 1024.0)
                ),
            };
            reporter.update(&message).await;
            last_reported_percent = percent;
        }
    }

    dest_file
        .flush()
        .await
        .map_err(|e| format!("刷新{dest_label}缓冲区失败: {e}"))?;
    if matches!(mode, ImportCopy::NetworkStage) {
        reporter.update("网络文件复制完成").await;
    }
    Ok(())
}

// 智能边拷贝边转换函数（针对网络文件优化）
async fn copy_and_convert_with_progress(
    source: &Path,
    dest: &Path,
    reserved: File,
    mode: VideoImport<'_>,
    reporter: &ProgressReporter,
) -> Result<(), String> {
    if matches!(mode, VideoImport::Copy(_)) {
        return copy_file_with_progress(source, reserved, ImportCopy::Direct, reporter).await;
    }
    reporter.update("准备转换视频格式 (FLV → MP4)...").await;
    // The converter publishes by path, not through the reserved handle.
    drop(reserved);

    if matches!(mode, VideoImport::StageAndConvertFlv) {
        // 网络文件：先复制到本地临时位置，再转换
        reporter
            .update("检测到网络文件，使用先复制后转换策略...")
            .await;
        copy_then_convert_strategy(source, dest, reporter).await
    } else {
        // 本地文件：直接转换（更高效）
        reporter.update("检测到本地文件，使用直接转换策略...").await;
        ffmpeg::convert_video_format(source, dest, reporter).await
    }
}

fn network_copy_target(source: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    let extension = source.extension().and_then(|e| e.to_str()).unwrap_or("tmp");
    tempfile::Builder::new()
        .prefix("temp_video_")
        .suffix(&format!(".{extension}"))
        .tempfile()
}

// 网络文件处理策略：先复制到本地临时位置，再转换
async fn copy_then_convert_strategy(
    source: &Path,
    dest: &Path,
    reporter: &ProgressReporter,
) -> Result<(), String> {
    let (file, temp_path) = network_copy_target(source)
        .map_err(|e| format!("无法创建本地临时文件: {e}"))?
        .into_parts();

    // 第一步：将网络文件复制到本地临时位置（使用优化的缓冲区）
    reporter
        .update("第1步：从网络复制文件到本地临时位置...")
        .await;
    copy_file_with_progress(
        source,
        File::from_std(file),
        ImportCopy::NetworkStage,
        reporter,
    )
    .await?;

    // 第二步：从本地临时文件转换到目标位置
    reporter.update("第2步：从临时文件转换到目标格式...").await;
    ffmpeg::convert_video_format(&temp_path, dest, reporter).await
}

#[cfg(test)]
mod copy_tests {
    use super::*;

    #[derive(Clone, Default)]
    struct Messages(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
    #[async_trait::async_trait]
    impl ProgressReporterTrait for Messages {
        async fn update(&self, content: &str) {
            self.0.lock().unwrap().push(content.to_owned());
        }
        async fn finish(&self, _: bool, _: &str) {}
    }

    #[test]
    fn video_import_route_and_extension_agree() {
        use VideoImport::*;
        for (path, mode, extension) in [
            ("recording", Copy("mp4"), "mp4"),
            ("clip.FLV.mp4", Copy("mp4"), "mp4"),
            (r"\\server\share\clip.MKV", Copy("MKV"), "MKV"),
            ("https://example.test/clip.webm", Copy("webm"), "webm"),
            ("录播/片段.FlV", ConvertFlv, "mp4"),
            (r"C:\videos\clip.flv", ConvertFlv, "mp4"),
            ("D:/clip.flv", ConvertFlv, "mp4"),
            ("file:///clip.flv", ConvertFlv, "mp4"),
            (r"\\server\share\clip.FLV", StageAndConvertFlv, "mp4"),
            ("SmB://server/clip.flv", StageAndConvertFlv, "mp4"),
        ] {
            let actual = VideoImport::for_source(Path::new(path));
            assert_eq!(actual, mode, "{path}");
            assert_eq!(actual.extension(), extension, "{path}");
        }
    }

    #[test]
    fn import_filename_limits_the_title_to_fifty_characters() {
        let title = format!("{}🎬/ignored.mp4", "录".repeat(48));
        assert_eq!(sanitize_filename(&title), format!("{}🎬_", "录".repeat(48)));
        assert_eq!(sanitize_filename("a:b?c.mp4"), "a_b_c.mp4");
    }

    #[tokio::test]
    async fn batch_import_without_a_room_keeps_successes_and_never_owns_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        let recording = dir.path().join("录制 1.mp4");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4");
        std::fs::copy(&fixture, &recording).unwrap();
        let result = batch_import_external_videos(
            state.clone(),
            "batch".into(),
            vec![
                dir.path()
                    .join("missing.mp4")
                    .to_string_lossy()
                    .into_owned(),
                recording.to_string_lossy().into_owned(),
            ],
        )
        .await
        .unwrap();
        assert_eq!((result.successful_imports, result.failed_imports), (1, 1));
        let videos = get_all_videos(state.clone()).await.unwrap();
        assert_eq!(videos.len(), 1);
        let video = &videos[0];
        assert_eq!(result.imported_video_ids, [video.id]);
        assert_eq!(video.title, "录制 1");
        assert_eq!(video.platform, "imported");
        assert!(video.duration > 0.0);
        let output = PathBuf::from(&state.config.read().await.output);
        let stored = output.join(&video.file);
        let cover = output.join(&video.cover);
        assert!(stored.is_file() && cover.is_file());
        delete_video(state.clone(), video.id).await.unwrap();
        assert!(get_all_videos(state).await.unwrap().is_empty());
        assert!(!stored.exists() && !cover.exists());
        assert_eq!(
            std::fs::read(recording).unwrap(),
            std::fs::read(fixture).unwrap()
        );
    }

    #[tokio::test]
    async fn same_second_imports_reserve_distinct_videos_and_covers_before_copying() {
        let dir = tempfile::tempdir().unwrap();
        let timestamp = "20260401_123456";
        let mp4 = VideoImport::for_source(Path::new("first.mp4"));
        let flv = VideoImport::for_source(Path::new("second.FLV"));
        let first = reserve_import(dir.path(), "same/title", timestamp, &mp4).unwrap();
        let second = reserve_import(dir.path(), "same_title", timestamp, &flv).unwrap();
        assert_ne!(first.path, second.path);
        for target in [&first.path, &second.path] {
            assert_eq!(target.extension().unwrap(), "mp4");
            assert!(target.is_file());
            assert!(target.with_extension("jpg").is_file());
        }
        let source = dir.path().join("input.mp4");
        std::fs::write(&source, b"first").unwrap();
        copy_file_with_progress(
            &source,
            first.file,
            ImportCopy::Direct,
            &Messages::default(),
        )
        .await
        .unwrap();
        let failed = second.path.clone();
        drop(second);
        assert!(!failed.exists());
        assert!(!failed.with_extension("jpg").exists());
        assert_eq!(std::fs::read(first.path).unwrap(), b"first");
    }

    #[test]
    fn concurrent_network_copies_have_independent_cleanup() {
        let input = Path::new("video.flv");
        let first = network_copy_target(input).unwrap();
        let second = network_copy_target(input).unwrap();
        let path = first.path().to_path_buf();
        assert_eq!(path.extension().unwrap(), "flv");
        assert_ne!(path, second.path());
        drop(first);
        assert!(!path.exists());
        assert!(second.path().is_file());
    }

    #[tokio::test(start_paused = true)]
    async fn network_copy_retries_only_consecutive_read_failures() {
        // Two errors, a successful byte, then a permanent failure.
        struct Source(u32);
        impl tokio::io::AsyncRead for Source {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                self.0 += 1;
                if self.0 == 3 {
                    buf.put_slice(b"x");
                    std::task::Poll::Ready(Ok(()))
                } else {
                    std::task::Poll::Ready(Err(std::io::Error::other("offline")))
                }
            }
        }

        let mut source = Source(0);
        let mut buffer = [0];
        let messages = Messages::default();
        let start = tokio::time::Instant::now();
        let read = read_network_chunk(&mut source, &mut buffer, &messages);
        assert_eq!(read.await.unwrap(), 1);
        assert_eq!(&buffer, b"x");
        let read = read_network_chunk(&mut source, &mut buffer, &messages);
        assert_eq!(
            read.await.unwrap_err(),
            "网络文件读取失败，已重试3次: offline"
        );
        assert_eq!(source.0, 6);
        assert_eq!(start.elapsed().as_secs(), 4);
        let retries = messages.0.lock().unwrap();
        assert_eq!(retries.len(), 4);
        assert_eq!(retries[..2], retries[2..]);
    }

    #[tokio::test]
    async fn both_copy_paths_flush_the_final_chunk_and_report_progress() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.mp4");
        let dest = dir.path().join("copy.mp4");
        let bytes: Vec<_> = (0..200_003).map(|i| (i % 251) as u8).collect();
        tokio::fs::write(&source, &bytes).await.unwrap();
        for mode in [ImportCopy::Direct, ImportCopy::NetworkStage] {
            let messages = Messages::default();
            let file = File::from_std(std::fs::File::create_new(&dest).unwrap());
            let network = matches!(mode, ImportCopy::NetworkStage);
            copy_file_with_progress(&source, file, mode, &messages)
                .await
                .unwrap();
            assert_eq!(tokio::fs::read(&dest).await.unwrap(), bytes);
            let updates = messages.0.lock().unwrap().clone();
            if network {
                assert!(updates.ends_with(&[
                    "正在从网络复制文件... 100% (0.2MB/0.2MB)".into(),
                    "网络文件复制完成".into(),
                ]));
            } else {
                assert_eq!(updates.last().unwrap(), "正在复制视频文件... 100%");
            }
            tokio::fs::remove_file(&dest).await.unwrap();
        }
    }
}

/// One notification per completed batch. Notification failure must not roll
/// back an already committed set of materials.
pub(crate) async fn notify_materials_created(
    state: &State,
    videos: &[VideoRow],
) -> Result<(), String> {
    if state.config.read().await.clip_notify {
        let duration: f64 = videos.iter().map(|video| video.duration).sum();
        let names = videos
            .iter()
            .map(|video| video.file.as_str())
            .collect::<Vec<_>>()
            .join("、");
        let summary = format!(
            "已生成 {} 个素材，总长度 {duration:.0}s：{names}",
            videos.len()
        );
        log::info!("{summary}");
        #[cfg(not(test))]
        state
            .app_handle
            .notification()
            .builder()
            .title("BiliShadowReplay - 素材生成完成")
            .body(summary)
            .show()
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub(crate) struct PostedVideo {
    pub bvid: String,
    pub profile: Profile,
    pub warning: String,
}

pub(crate) enum UploadError {
    Preparation(String),
    Rejected(String),
    Unconfirmed,
}

impl From<String> for UploadError {
    fn from(message: String) -> Self {
        Self::Preparation(message)
    }
}

/// The JPEG at `path` as a base64 data URL, as Bilibili takes covers.
async fn cover_data_url(path: &Path) -> Result<String, String> {
    let bytes = tokio::fs::read(path).await.map_err(|e| {
        log::error!("Read cover file error: {} {}", e, path.display());
        e.to_string()
    })?;
    Ok(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

pub(super) fn upload_client() -> Result<reqwest::Client, String> {
    let builder = reqwest::Client::builder();
    #[cfg(feature = "e2e")]
    let builder = builder.no_proxy();
    builder
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(std::time::Duration::from_secs(90))
        .build()
        .map_err(|e| e.to_string())
}

/// Upload `file` as a new submission or a new part of an existing submission.
pub(crate) async fn upload_video_file(
    state: &State,
    reporter: &ProgressReporter,
    upload: &UploadRow,
    file: &Path,
    cover_path: &Path,
    cover43_path: Option<&Path>,
    mut profile: Profile,
) -> Result<PostedVideo, UploadError> {
    use bilibili::api::SubmitError;

    let account = state
        .db
        .get_account("bilibili", &upload.uid)
        .await
        .map_err(String::from)?
        .to_account();
    let client = upload_client()?;
    let creator = bilibili::api::creator::Creator::new(&client, &account);
    if !profile.is_append() {
        reporter.update("正在上传封面").await;
        let cover_base64 = cover_data_url(cover_path).await?;
        profile.cover = bilibili::api::upload_cover(&client, &account, &cover_base64)
            .await
            .map_err(|e| format!("封面上传失败：{e}"))?;
        // Without it Bilibili crops the 16:9 cover, so a failure is not fatal.
        if let Some(path) = cover43_path {
            profile.cover43 = match cover_data_url(path).await {
                Ok(data) => bilibili::api::upload_cover(&client, &account, &data)
                    .await
                    .inspect_err(|e| log::warn!("Failed to upload the 4:3 cover: {e}"))
                    .ok(),
                Err(_) => None,
            };
        }
    }

    // prepare_video transfers the entire file, including all upload chunks.
    reporter.update("正在上传视频").await;
    let video = bilibili::api::prepare_video(&client, &account, file)
        .await
        .map_err(|e| format!("视频上传失败：{e}"))?;
    let editing = match &profile.target {
        Some(UploadTarget::Append { archive }) => {
            reporter.update("正在核对原稿件").await;
            archive.as_ref()
        }
        Some(UploadTarget::Season { .. }) => {
            reporter.update("正在核对合集分组").await;
            None
        }
        None => None,
    };
    let request = creator.prepare_submission(&profile, &video).await?;
    if !state
        .db
        .begin_submission(upload.id, &Local::now().to_rfc3339())
        .await
        .map_err(String::from)?
    {
        return Err("投稿状态已改变，未提交".to_string().into());
    }
    reporter
        .update(if editing.is_some() {
            "正在追加分 P"
        } else {
            "正在提交新稿件"
        })
        .await;
    match bilibili::api::submit_video(&client, request, editing).await {
        Ok(ret) => {
            // The video is already posted. A placement failure must never
            // allow another submission of the same file.
            let mut warning = String::new();
            if let Some(UploadTarget::Season {
                section: Some(section),
                ..
            }) = &profile.target
            {
                reporter.update("正在加入合集").await;
                if let Err(e) = creator
                    .add_to_section(section.id, ret.aid, video.cid, &profile.title)
                    .await
                {
                    warning = format!("未能确认加入合集，请到 B 站创作中心核实（{e}）");
                }
            }
            Ok(PostedVideo {
                bvid: ret.bvid,
                profile,
                warning,
            })
        }
        Err(SubmitError::NotSent) => Err(UploadError::Rejected("无法连接 B 站，未提交".into())),
        Err(SubmitError::Rejected(code)) => {
            let action = if editing.is_some() {
                "追加分 P"
            } else {
                "投稿"
            };
            log::warn!(
                "Upload {}: Bilibili rejected {action} (code {code})",
                upload.id
            );
            let reason = if code == 21001 { "参数错误，" } else { "" };
            Err(UploadError::Rejected(format!(
                "B 站拒绝{action}，{reason}错误码 {code}"
            )))
        }
        Err(SubmitError::Indeterminate) => Err(UploadError::Unconfirmed),
    }
}

pub(crate) async fn notify_posted(state: &State, bvid: &str) {
    if state.config.read().await.post_notify {
        let summary = format!("投稿了视频：{bvid}");
        log::info!("{summary}");
        #[cfg(not(test))]
        state
            .app_handle
            .notification()
            .builder()
            .title("BiliShadowReplay - 投稿成功")
            .body(&summary)
            .show()
            .unwrap_or_else(|e| log::warn!("Failed to show post notification: {e}"));
    }
}

#[cfg_attr(not(test), tauri::command)]
pub async fn cancel(state: state_type!(), event_id: String) -> Result<(), String> {
    log::info!("Cancel task: {event_id}");
    let cancel_result = state
        .task_manager
        .cancel_task_if(&event_id, async {
            Ok(state.db.cancel_task_if_active(&event_id).await?)
        })
        .await;
    match cancel_result {
        Ok(_) => Ok(()),
        Err(e) if e == "Task not found" => {
            let task = state.db.get_task(&event_id).await?;
            if matches!(task.status.as_str(), "pending" | "processing") {
                return Err("任务尚未进入队列或不支持取消，请稍后重试".to_string());
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[cfg_attr(not(test), tauri::command)]
pub async fn get_video(state: state_type!(), id: i64) -> Result<VideoRow, String> {
    let video = state.db.get_video(id).await?;
    Ok(ensure_material_duration(&state, video).await)
}

/// Probe and store the exact length of materials created before it was kept.
pub(crate) async fn ensure_material_duration(state: &State, mut video: VideoRow) -> VideoRow {
    if video.duration > 0.0 {
        return video;
    }
    let path = Path::new(&state.config.read().await.output).join(&video.file);
    match ffmpeg_utils::extract_video_metadata(&path).await {
        Ok(metadata) if metadata.duration > 0.0 => {
            video.duration = metadata.duration;
            if let Err(e) = state
                .db
                .update_video_duration(video.id, video.duration)
                .await
            {
                log::warn!("Failed to save material duration {}: {e}", video.id);
            }
        }
        Ok(_) => video.duration = video.length as f64,
        Err(e) => {
            log::warn!("Failed to probe material {}: {e}", path.display());
            video.duration = video.length as f64;
        }
    }
    video
}

#[cfg_attr(not(test), tauri::command)]
pub async fn get_all_videos(state: state_type!()) -> Result<Vec<VideoRow>, String> {
    state.db.get_all_videos().await.map_err(|e| e.to_string())
}

#[cfg_attr(not(test), tauri::command)]
pub async fn get_video_cover(state: state_type!(), id: i64) -> Result<String, String> {
    state
        .db
        .get_video_cover(id)
        .await
        .map_err(|e| e.to_string())
}

#[cfg_attr(not(test), tauri::command)]
pub async fn delete_video(state: state_type!(), id: i64) -> Result<(), String> {
    let _operation = crate::material::output_operation().await;
    let video = state.db.get_video(id).await?;
    let output = PathBuf::from(&state.config.read().await.output);

    // Check all references, including read-only legacy projects, before
    // deleting the database row or any of its files.
    crate::handlers::project::remove_material_from_projects(&state, id).await?;

    // delete video from db
    state.db.delete_video(id).await?;

    // delete video files
    let filepath = output.join(&video.file);
    let file = Path::new(&filepath);
    if let Err(e) = std::fs::remove_file(file) {
        log::warn!("删除视频文件失败: {} - {}", file.display(), e);
    } else {
        log::info!("已删除视频文件: {}", file.display());
    }

    // delete all related files
    for sidecar in crate::material::sidecar_paths(file) {
        let _ = tokio::fs::remove_file(sidecar).await;
    }
    if !video.cover.is_empty() {
        let cover_path = output.join(&video.cover);
        let _ = tokio::fs::remove_file(cover_path).await;
    }

    Ok(())
}

#[cfg_attr(not(test), tauri::command)]
pub async fn get_video_typelist(
    state: state_type!(),
) -> Result<Vec<bilibili::response::Typelist>, String> {
    let account = state.db.get_account_by_platform("bilibili").await?;
    #[cfg(feature = "e2e")]
    let client = upload_client()?;
    #[cfg(not(feature = "e2e"))]
    let client = reqwest::Client::new();
    match bilibili::api::get_video_typelist(&client, &account.to_account()).await {
        Ok(typelist) => Ok(typelist),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg_attr(not(test), tauri::command)]
pub async fn update_video_cover(
    state: state_type!(),
    id: i64,
    cover: String,
) -> Result<(), String> {
    let _operation = crate::material::output_operation().await;
    let video = state.db.get_video(id).await?;
    let output_path = Path::new(state.config.read().await.output.as_str()).join(&video.file);
    let cover_path = output_path.with_extension("jpg");
    let cover_file_name = cover_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("Invalid cover path: {}", cover_path.display()))?;
    let bytes = decode_cover(&cover)?;
    crate::material::write_sidecar(&cover_path, bytes)
        .await
        .map_err(|e| e.to_string())?;
    log::debug!("Update video cover: {id} {cover_file_name}");
    Ok(state.db.update_video_cover(id, cover_file_name).await?)
}

#[cfg_attr(not(test), tauri::command)]
pub async fn update_video_note(state: state_type!(), id: i64, note: String) -> Result<(), String> {
    log::info!("Update video note: {id} -> {note}");
    state.db.update_video_note(id, &note).await?;
    Ok(())
}

// Reserve the final extension (including FLV -> MP4) and the shared thumbnail
// stem before copying. Neither concurrent imports nor an existing sidecar may
// be overwritten. Only arm rollback guards after exclusive creation.
struct ImportTarget {
    path: PathBuf,
    file: File,
    video: TempArtifact,
    thumbnail: TempArtifact,
}

fn reserve_import(
    output: &Path,
    title: &str,
    timestamp: &str,
    mode: &VideoImport<'_>,
) -> std::io::Result<ImportTarget> {
    let prefix = format!(
        "{}{}{timestamp}_",
        crate::constants::PREFIX_IMPORTED,
        sanitize_filename(title),
    );
    let extension = mode.extension();
    let (file, path) = tempfile::Builder::new()
        .prefix(&prefix)
        .rand_bytes(12)
        .suffix(&format!(".{extension}"))
        .tempfile_in(output)?
        .keep()
        .map_err(|e| e.error)?;
    let video = TempArtifact::new(&path);
    let cover = path.with_extension("jpg");
    std::fs::File::create_new(&cover)?;
    Ok(ImportTarget {
        path,
        file: File::from_std(file),
        video,
        thumbnail: TempArtifact::new(cover),
    })
}

#[cfg_attr(not(test), tauri::command)]
pub async fn import_external_video(
    state: state_type!(),
    event_id: String,
    file_path: String,
    title: String,
) -> Result<VideoRow, String> {
    let reporter = ProgressReporter::new(state.db.clone(), &state.events, &event_id).await?;

    let source_path = Path::new(&file_path);
    if !source_path.exists() {
        return Err("文件不存在".to_string());
    }

    reporter.update("正在提取视频元数据...").await;
    let metadata = ffmpeg_utils::extract_video_metadata(source_path).await?;
    let operation = crate::material::output_operation().await;
    let output_str = state.config.read().await.output.clone();
    let output_dir = Path::new(&output_str);
    if !output_dir.exists() {
        std::fs::create_dir_all(output_dir).map_err(|e| e.to_string())?;
    }

    let timestamp = Utc::now().format("%Y%m%d_%H%M%S").to_string();
    let mode = VideoImport::for_source(source_path);
    let ImportTarget {
        path: final_target_full_path,
        file,
        video: video_guard,
        thumbnail,
    } = reserve_import(output_dir, &title, &timestamp, &mode)
        .map_err(|e| format!("无法创建导入文件: {e}"))?;
    let target_filename = final_target_full_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("导入文件名无效")?
        .to_string();
    copy_and_convert_with_progress(source_path, &final_target_full_path, file, mode, &reporter)
        .await?;

    // 步骤3: 生成缩略图
    reporter.update("正在生成视频缩略图...").await;

    // 从视频中随机截取缩略图
    let thumbnail_timestamp = ffmpeg::get_random_thumbnail_timestamp(metadata.duration);
    let cover_path =
        match ffmpeg::generate_thumbnail(&final_target_full_path, thumbnail_timestamp).await {
            Ok(path) => path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| format!("Invalid thumbnail path: {}", path.display()))?
                .to_string(),
            Err(e) => {
                log::warn!("生成缩略图失败: {e}");
                String::new() // 使用空字符串，前端会显示默认图标
            }
        };
    // Release a failed thumbnail reservation before publishing the row, so
    // an immediate cover edit can't be undone by delayed rollback.
    let thumbnail = (!cover_path.is_empty()).then_some(thumbnail);

    // 步骤4: 保存到数据库
    reporter.update("正在保存视频信息...").await;

    let Ok(size) = i64::try_from(
        final_target_full_path
            .metadata()
            .map_err(|e| e.to_string())?
            .len(),
    ) else {
        log::error!(
            "Failed to convert metadata length to i64: {}",
            final_target_full_path
                .metadata()
                .map_err(|e| e.to_string())?
                .len()
        );
        return Err("Failed to convert metadata length to i64".to_string());
    };

    // 添加到数据库
    let video = VideoRow {
        id: 0,
        room_id: "bsr:import".into(),
        platform: "imported".to_string(),
        title,
        file: target_filename,
        note: String::new(),
        length: metadata.duration as i64,
        size,
        status: 1, // 导入完成
        cover: cover_path,
        desc: String::new(),
        tags: String::new(),
        bvid: String::new(),
        area: 0,
        created_at: Utc::now().to_rfc3339(),
        live_id: String::new(),
        source: String::new(),
        duration: metadata.duration,
        danmu_embedded: false,
    };

    // Cancellation while SQLite acknowledges the insert must not remove files
    // already referenced by a committed row.
    let db = state.db.clone();
    let result = tokio::spawn(async move {
        let _operation = operation;
        let saved = db.add_video(&video).await?;
        video_guard.keep();
        if let Some(thumbnail) = thumbnail {
            thumbnail.keep();
        }
        Ok::<_, String>(saved)
    })
    .await
    .map_err(|e| e.to_string())??;

    // 完成进度通知
    reporter.finish(true, "视频导入完成").await;

    log::info!("导入视频成功: {} -> {}", file_path, result.file);
    Ok(result)
}

// 获取文件大小
#[cfg_attr(not(test), tauri::command)]
pub async fn get_file_size(file_path: String) -> Result<u64, String> {
    let path = Path::new(&file_path);
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(metadata.len()),
        Err(e) => Err(format!("无法获取文件信息: {e}")),
    }
}

// 辅助函数：清理文件名
fn sanitize_filename(name: &str) -> String {
    name.chars()
        .take(50)
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect()
}

/// 批量导入结果结构
#[derive(serde::Serialize, serde::Deserialize)]
pub struct BatchImportResult {
    pub successful_imports: i32,
    pub failed_imports: i32,
    pub imported_video_ids: Vec<i64>,
    pub errors: Vec<String>,
}

/// 批量导入外部视频文件
///
/// # 参数
/// - `state`: 应用状态
/// - `event_id`: 进度事件ID
/// - `file_paths`: 要导入的文件路径列表
///
/// # 返回值
/// 返回批量导入结果，包含成功数量、失败数量、视频ID列表和错误信息
#[cfg_attr(not(test), tauri::command)]
pub async fn batch_import_external_videos(
    state: state_type!(),
    event_id: String,
    file_paths: Vec<String>,
) -> Result<BatchImportResult, String> {
    if file_paths.is_empty() {
        return Ok(BatchImportResult {
            successful_imports: 0,
            failed_imports: 0,
            imported_video_ids: Vec::new(),
            errors: Vec::new(),
        });
    }

    let mut successful_imports = 0;
    let mut failed_imports = 0;
    let mut imported_video_ids = Vec::new();
    let mut errors = Vec::new();

    // 设置批量进度事件发射器
    let batch_reporter = ProgressReporter::new(state.db.clone(), &state.events, &event_id).await?;

    let total_files = file_paths.len();

    for (index, file_path) in file_paths.iter().enumerate() {
        let current_index = index + 1;
        let title = Path::new(file_path)
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("unknown")
            .to_string();

        // 更新批量进度，只显示进度信息
        batch_reporter
            .update(&format!(
                "正在导入第{current_index}个，共{total_files}个文件"
            ))
            .await;

        // 为每个文件创建独立的事件ID
        let file_event_id = format!("{event_id}_file_{index}");

        // 调用现有的单文件导入函数
        match import_external_video(state.clone(), file_event_id, file_path.clone(), title).await {
            Ok(video) => {
                imported_video_ids.push(video.id);
                successful_imports += 1;
                log::info!("批量导入成功: {} (ID: {})", file_path, video.id);
            }
            Err(e) => {
                let error_msg = format!("导入失败 {file_path}: {e}");
                errors.push(error_msg.clone());
                failed_imports += 1;
                log::error!("批量导入失败: {error_msg}");
            }
        }
    }

    // 完成批量导入
    let result_msg = if failed_imports == 0 {
        format!("批量导入完成：成功导入{successful_imports}个文件")
    } else {
        format!("批量导入完成：成功{successful_imports}个，失败{failed_imports}个")
    };
    batch_reporter
        .finish(failed_imports == 0, &result_msg)
        .await;

    Ok(BatchImportResult {
        successful_imports,
        failed_imports,
        imported_video_ids,
        errors,
    })
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    use crate::task::{Task, TaskManager, TaskManagerConfig, TaskPriority};
    use std::sync::Arc;

    async fn fixture(dir: &Path, start_scheduler: bool) -> State {
        let mut state = crate::state::test_state(dir).await;
        let mut task_manager = TaskManager::with_config(TaskManagerConfig {
            max_queue_size: 1,
            check_interval_ms: 5,
            ..Default::default()
        });
        if start_scheduler {
            task_manager.start();
        }
        state.task_manager = Arc::new(task_manager);
        state
    }

    #[tokio::test]
    async fn queue_rejection_preserves_already_finished_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), false).await;
        state
            .task_manager
            .add_task(Task::new_with_default_priority("held".into(), async {
                Ok(())
            }))
            .await
            .unwrap();
        for status in ["cancelled", "success", "failed"] {
            let task = state
                .db
                .generate_task("export_project", "", "{}")
                .await
                .unwrap();
            assert!(state
                .db
                .finish_active_task(&task.id, status, "original", None)
                .await
                .unwrap());
            let error = state
                .task_manager
                .enqueue_recorded(&state.db, &task.id, "加入导出队列失败", async {
                    Ok(())
                })
                .await
                .unwrap_err();
            assert_eq!(error, "Queue is full");
            let stored = state.db.get_task(&task.id).await.unwrap();
            assert_eq!(stored.status, status);
            assert_eq!(stored.message, "original");
        }
    }

    #[tokio::test]
    async fn cancelling_pending_and_running_tasks_closes_result_without_failure_progress() {
        use crate::{
            events::{AppEvent, DataChange},
            task::TaskStatus,
        };
        use tokio::{
            sync::oneshot,
            time::{timeout, Duration},
        };

        for running in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let state = fixture(dir.path(), running).await;
            let task = state
                .db
                .generate_task("export_project_materials", "waiting", "{}")
                .await
                .unwrap();
            let (started_tx, started_rx) = oneshot::channel();
            let (result_tx, result_rx) = oneshot::channel();
            state
                .task_manager
                .add_task(Task::new(
                    task.id.clone(),
                    TaskPriority::Normal,
                    async move {
                        started_tx.send(()).unwrap();
                        let result = std::future::pending::<Result<(), String>>().await;
                        let _ = result_tx.send(result);
                        Ok(())
                    },
                ))
                .await
                .unwrap();
            if running {
                timeout(Duration::from_secs(1), started_rx)
                    .await
                    .unwrap()
                    .unwrap();
            }
            let mut events = state.events.subscribe();

            cancel(state.clone(), task.id.clone()).await.unwrap();

            assert_eq!(
                state.db.get_task(&task.id).await.unwrap().status,
                "cancelled"
            );
            assert_eq!(
                state.task_manager.get_task_status(&task.id).await,
                Some(TaskStatus::Cancelled)
            );
            assert!(timeout(Duration::from_secs(1), result_rx)
                .await
                .expect("dropping the task must unblock its result receiver")
                .is_err());
            assert!(matches!(
                timeout(Duration::from_secs(1), events.recv())
                    .await
                    .unwrap()
                    .unwrap(),
                AppEvent::DataChanged(DataChange::Tasks)
            ));
            assert!(
                timeout(Duration::from_millis(10), events.recv())
                    .await
                    .is_err(),
                "cancellation must refresh tasks without publishing failure progress"
            );
        }
    }

    #[tokio::test]
    async fn cancellation_preserves_committed_result_while_worker_is_still_running() {
        use crate::task::TaskStatus;
        use tokio::{
            sync::oneshot,
            time::{timeout, Duration},
        };

        for status in ["success", "failed"] {
            let dir = tempfile::tempdir().unwrap();
            let state = fixture(dir.path(), true).await;
            let task = state
                .db
                .generate_task("export_project", "waiting", "{}")
                .await
                .unwrap();
            let task_id = task.id.clone();
            let worker_db = state.db.clone();
            let (committed_tx, committed_rx) = oneshot::channel();
            let (release_tx, release_rx) = oneshot::channel();
            state
                .task_manager
                .add_task(Task::new(
                    task.id.clone(),
                    TaskPriority::Normal,
                    async move {
                        worker_db
                            .update_task(&task_id, status, "finished", Some("{\"finished\":true}"))
                            .await
                            .unwrap();
                        committed_tx.send(()).unwrap();
                        // Hold the worker after the terminal DB commit, reproducing the
                        // window before the scheduler removes its running handle.
                        release_rx.await.unwrap();
                        if status == "failed" {
                            Err("encode failed".to_string())
                        } else {
                            Ok(())
                        }
                    },
                ))
                .await
                .unwrap();
            timeout(Duration::from_secs(1), committed_rx)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                state.task_manager.get_task_status(&task.id).await,
                Some(TaskStatus::Running)
            );
            let mut events = state.events.subscribe();

            cancel(state.clone(), task.id.clone()).await.unwrap();

            let row = state.db.get_task(&task.id).await.unwrap();
            assert_eq!(row.status, status);
            assert_eq!(row.message, "finished");
            assert_eq!(row.metadata, "{\"finished\":true}");
            assert_eq!(
                state.task_manager.get_task_status(&task.id).await,
                Some(TaskStatus::Running)
            );
            assert!(
                timeout(Duration::from_millis(10), events.recv())
                    .await
                    .is_err(),
                "ignored cancellation must not publish cancelled progress"
            );
            release_tx
                .send(())
                .expect("completed worker must not be aborted");
            let expected = if status == "failed" {
                TaskStatus::Failed("encode failed".into())
            } else {
                TaskStatus::Completed
            };
            timeout(Duration::from_secs(1), async {
                while state.task_manager.get_task_status(&task.id).await != Some(expected.clone()) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn cancelling_an_unmanaged_task_does_not_claim_it_was_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), false).await;
        let task = state
            .db
            .generate_task("upload", "working", "{}")
            .await
            .unwrap();
        assert!(cancel(state.clone(), task.id.clone()).await.is_err());
        assert_eq!(state.db.get_task(&task.id).await.unwrap().status, "pending");
    }
}
