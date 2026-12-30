use crate::database::upload::UploadRow;
use crate::database::video::VideoRow;
use crate::ffmpeg;
use crate::ffmpeg::runner::TempArtifact;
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

/// Only FLV needs a new file for playback in the desktop webview.
#[derive(Debug, PartialEq, Eq)]
enum VideoImport<'a> {
    Reference(&'a str),
    ConvertFlv,
    StageAndConvertFlv,
}

impl<'a> VideoImport<'a> {
    fn for_source(source: &'a Path) -> Self {
        let extension = source.extension().and_then(|s| s.to_str()).unwrap_or("mp4");
        if !extension.eq_ignore_ascii_case("flv") {
            return Self::Reference(extension);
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
            Self::Reference(ext)
                if !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_alphanumeric()) =>
            {
                ext
            }
            _ => "mp4",
        }
    }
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

async fn stage_network_flv(
    source: &Path,
    mut dest_file: File,
    reporter: &impl ProgressReporterTrait,
) -> Result<(), String> {
    let mut source_file = File::open(source)
        .await
        .map_err(|e| format!("无法打开网络源文件: {e}"))?;
    let total_size = source_file
        .metadata()
        .await
        .map_err(|e| format!("无法获取文件大小: {e}"))?
        .len();
    let mut copied = 0u64;

    let mut buffer = vec![0u8; 64 * 1024];
    let mut last_reported_percent = 0;

    loop {
        let bytes_read = read_network_chunk(&mut source_file, &mut buffer, reporter).await?;
        if bytes_read == 0 {
            break;
        }

        dest_file
            .write_all(&buffer[..bytes_read])
            .await
            .map_err(|e| format!("写入临时文件失败: {e}"))?;
        copied += bytes_read as u64;

        // 计算进度百分比，只在变化时更新
        let percent = if total_size > 0 {
            ((copied as f64 / total_size as f64) * 100.0) as u32
        } else {
            0
        };

        if percent != last_reported_percent {
            reporter
                .update(&format!(
                    "正在从网络复制文件... {percent}% ({:.1}MB/{:.1}MB)",
                    copied as f64 / (1024.0 * 1024.0),
                    total_size as f64 / (1024.0 * 1024.0)
                ))
                .await;
            last_reported_percent = percent;
        }
    }

    dest_file
        .flush()
        .await
        .map_err(|e| format!("刷新临时文件缓冲区失败: {e}"))?;
    reporter.update("网络文件复制完成").await;
    Ok(())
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
    stage_network_flv(source, File::from_std(file), reporter).await?;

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
            ("recording", Reference("mp4"), "mp4"),
            ("clip.FLV.mp4", Reference("mp4"), "mp4"),
            (r"\\server\share\clip.MKV", Reference("MKV"), "MKV"),
            ("https://example.test/clip.webm", Reference("webm"), "webm"),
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
    async fn batch_import_keeps_successes_and_never_owns_the_original() {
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
        assert!(video.duration > 0.0);
        let output = PathBuf::from(&state.config.read().await.output);
        let stored = output.join(&video.file);
        let cover = output.join(&video.cover);
        assert_eq!(video.source_path(&output), recording);
        assert!(!stored.exists() && cover.is_file());
        assert_eq!(std::fs::read_dir(&output).unwrap().count(), 1);
        let again = import_external_video(
            state.clone(),
            "again".into(),
            recording.to_string_lossy().into_owned(),
            "重复".into(),
        )
        .await
        .unwrap();
        assert_eq!(again.id, video.id);
        assert_eq!(again.title, "录制 1");
        delete_video(state.clone(), video.id).await.unwrap();
        assert!(get_all_videos(state).await.unwrap().is_empty());
        assert!(!stored.exists() && !cover.exists());
        assert_eq!(
            std::fs::read(recording).unwrap(),
            std::fs::read(fixture).unwrap()
        );
    }

    #[test]
    fn only_flv_conversion_owns_a_video_target() {
        let dir = tempfile::tempdir().unwrap();
        let reference = reserve_import(dir.path(), "clip", &VideoImport::Reference("mkv")).unwrap();
        let converted = reserve_import(dir.path(), "clip", &VideoImport::ConvertFlv).unwrap();
        let ref_path = dir.path().join(&reference.key);
        let generated = dir.path().join(&converted.key);
        assert!(ref_path.with_extension("jpg").is_file());
        assert!(!ref_path.exists());
        assert!(generated.with_extension("jpg").is_file() && generated.is_file());
        drop((reference, converted));
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[tokio::test]
    async fn reimporting_a_finished_recording_reuses_its_id_and_enables_editing() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        let source = dir.path().join("OBS.mp4");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4");
        let original = state
            .db
            .add_video(&VideoRow {
                id: 0,
                title: "OBS".into(),
                file: "ref-recording.mp4".into(),
                external_path: source.to_string_lossy().into_owned(),
                cover: String::new(),
                note: String::new(),
                duration: 0.0,
                size: 0,
                status: 1,
                bvid: String::new(),
                created_at: Utc::now().to_rfc3339(),
            })
            .await
            .unwrap();

        let size = std::fs::copy(fixture, &source).unwrap();
        let refreshed = import_external_video(
            state.clone(),
            "reimport".into(),
            original.external_path,
            "重复".into(),
        )
        .await
        .unwrap();
        assert_eq!(refreshed.id, original.id);
        assert_eq!(refreshed.title, original.title);
        assert!(refreshed.duration > 0.0);
        assert_eq!(refreshed.size, size as i64);
        crate::handlers::project::create_project(state, String::new(), vec![original.id])
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn concurrent_imports_share_one_row_but_matching_names_in_other_folders_stay_separate() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4");
        for folder in ["first", "second"] {
            let parent = dir.path().join(folder);
            std::fs::create_dir(&parent).unwrap();
            std::fs::copy(&fixture, parent.join("OBS.mp4")).unwrap();
        }
        let import = |event: &str, folder: &str| {
            import_external_video(
                state.clone(),
                event.into(),
                dir.path()
                    .join(folder)
                    .join("OBS.mp4")
                    .to_string_lossy()
                    .into_owned(),
                "OBS".into(),
            )
        };
        let (a, b) = tokio::join!(import("a", "first"), import("b", "first"));
        let first = a.unwrap();
        assert_eq!(first.id, b.unwrap().id);
        let second = import("c", "second").await.unwrap();
        assert_ne!(first.id, second.id);
        assert_ne!(first.cover, second.cover);
        let output = PathBuf::from(&state.config.read().await.output);
        assert_eq!(output.read_dir().unwrap().count(), 2);
        delete_video(state, first.id).await.unwrap();
        assert!(output.join(second.cover).is_file());
        assert!(dir.path().join("first/OBS.mp4").is_file());
    }

    #[tokio::test]
    async fn flv_conversion_preserves_the_original_and_reimporting_the_mp4_reuses_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/tests/fixtures/sample.flv");
        let original = dir.path().join("OBS.flv");
        std::fs::copy(&fixture, &original).unwrap();
        let video = import_external_video(
            state.clone(),
            "convert".into(),
            original.to_string_lossy().into_owned(),
            "OBS".into(),
        )
        .await
        .unwrap();
        let output = PathBuf::from(&state.config.read().await.output);
        let mp4 = video.source_path(&output);
        assert!(!video.is_external());
        assert!(mp4.starts_with(&output) && mp4.is_file() && video.file.ends_with(".mp4"));
        assert_eq!(
            video.duration,
            ffmpeg_utils::extract_video_metadata(&mp4)
                .await
                .unwrap()
                .duration
        );
        let again = import_external_video(
            state.clone(),
            "repeat".into(),
            mp4.to_string_lossy().into_owned(),
            "OBS".into(),
        )
        .await
        .unwrap();
        assert_eq!(again.id, video.id);
        let neighbor = mp4.with_extension("srt");
        let waveform = crate::material::peaks_path(&mp4);
        std::fs::write(&neighbor, b"personal").unwrap();
        std::fs::write(&waveform, b"waveform").unwrap();
        delete_video(state, video.id).await.unwrap();
        assert!(!mp4.exists() && !waveform.exists());
        assert_eq!(std::fs::read(neighbor).unwrap(), b"personal");
        assert_eq!(
            std::fs::read(original).unwrap(),
            std::fs::read(fixture).unwrap()
        );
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
    async fn network_flv_staging_flushes_the_final_chunk_and_reports_progress() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.mp4");
        let dest = dir.path().join("copy.mp4");
        let bytes: Vec<_> = (0..200_003).map(|i| (i % 251) as u8).collect();
        tokio::fs::write(&source, &bytes).await.unwrap();
        let messages = Messages::default();
        let file = File::from_std(std::fs::File::create_new(&dest).unwrap());
        stage_network_flv(&source, file, &messages).await.unwrap();
        assert_eq!(tokio::fs::read(&dest).await.unwrap(), bytes);
        let updates = messages.0.lock().unwrap().clone();
        assert!(updates.ends_with(&[
            "正在从网络复制文件... 100% (0.2MB/0.2MB)".into(),
            "网络文件复制完成".into(),
        ]));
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
    state.db.get_video(id).await.map_err(Into::into)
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

    crate::handlers::project::remove_material_from_projects(&state, id).await?;
    state.db.delete_video(id).await?;

    // External originals and their neighbors belong to the user.
    let key = output.join(&video.file);
    if !video.is_external() {
        if let Err(e) = tokio::fs::remove_file(&key).await {
            log::warn!("删除视频文件失败: {} - {e}", key.display());
        }
    }
    let _ = tokio::fs::remove_file(crate::material::peaks_path(&key)).await;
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
pub async fn update_video_note(state: state_type!(), id: i64, note: String) -> Result<(), String> {
    log::info!("Update video note: {id} -> {note}");
    state.db.update_video_note(id, &note).await?;
    Ok(())
}

struct ImportTarget {
    // Stable relative key. A reference reserves only the thumbnail, never a
    // placeholder video. Only a generated MP4 may acquire a video cleanup guard.
    key: String,
    converted: Option<TempArtifact>,
    thumbnail: TempArtifact,
}

fn reserve_import(
    output: &Path,
    title: &str,
    mode: &VideoImport<'_>,
) -> std::io::Result<ImportTarget> {
    let stamp = uuid::Uuid::new_v4().simple();
    let stem = match mode {
        VideoImport::Reference(_) => format!("{}{stamp}", crate::material::REFERENCE_PREFIX),
        _ => format!(
            "{}{}{}_{stamp}",
            crate::constants::PREFIX_IMPORTED,
            sanitize_filename(title),
            Utc::now().format("%Y%m%d_%H%M%S"),
        ),
    };
    let key = format!("{stem}.{}", mode.extension());
    let path = output.join(&key);
    let converted = if matches!(mode, VideoImport::Reference(_)) {
        None
    } else {
        std::fs::File::create_new(&path)?;
        Some(TempArtifact::new(&path))
    };
    let cover = path.with_extension("jpg");
    std::fs::File::create_new(&cover)?;
    Ok(ImportTarget {
        key,
        converted,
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

    let source = std::path::absolute(&file_path).map_err(|e| format!("无法定位视频: {e}"))?;
    let operation = crate::material::output_operation().await;
    let output = PathBuf::from(&state.config.read().await.output);
    let resolved = state
        .temp_storage
        .resolve_persistent_source(&source)
        .await?;
    // A library file already has an owner. A second external row would be
    // stranded when the managed original is moved or deleted.
    if let Ok(root) = tokio::fs::canonicalize(&output).await {
        if let Ok(relative) = resolved.strip_prefix(root) {
            let key = relative
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            if let Some(existing) = state.db.managed_video(&key).await? {
                reporter.finish(true, "素材已在库中").await;
                return Ok(existing);
            }
        }
    }
    // Bind a file symlink to the selected target, including for MCP readers.
    let source = if source.is_symlink() {
        resolved
    } else {
        source
    };
    let mode = VideoImport::for_source(&source);
    let external_path = if matches!(mode, VideoImport::Reference(_)) {
        let path = source.to_str().ok_or("视频路径无效")?;
        if let Some(mut existing) = state.db.referenced_video(path).await? {
            // OBS may finalize the duration only when recording stops. A
            // still-incomplete file can continue to use its preview entry.
            if existing.duration <= 0.0 {
                let metadata = ffmpeg_utils::extract_video_metadata(&source)
                    .await
                    .ok()
                    .filter(|m| m.duration.is_finite() && m.duration > 0.0);
                if let Some(metadata) = metadata {
                    let size = i64::try_from(metadata.file_size).map_err(|_| "素材文件过大")?;
                    existing = state
                        .db
                        .refresh_recording_metadata(existing.id, metadata.duration, size)
                        .await?;
                }
            }
            reporter.finish(true, "素材已在库中").await;
            return Ok(existing);
        }
        path.to_owned()
    } else {
        String::new()
    };
    let title = if title.trim().is_empty() {
        source
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    } else {
        title
    };
    tokio::fs::create_dir_all(&output)
        .await
        .map_err(|e| e.to_string())?;
    let ImportTarget {
        key,
        converted,
        thumbnail,
    } = reserve_import(&output, &title, &mode).map_err(|e| format!("无法创建素材文件: {e}"))?;
    let target = output.join(&key);
    let input = match mode {
        VideoImport::Reference(_) => &source,
        VideoImport::ConvertFlv => {
            reporter.update("正在转换 FLV 为 MP4...").await;
            ffmpeg::convert_video_format(&source, &target, &reporter).await?;
            &target
        }
        VideoImport::StageAndConvertFlv => {
            copy_then_convert_strategy(&source, &target, &reporter).await?;
            &target
        }
    };

    // Read the playable file. An FLV input may not declare the duration
    // that becomes available when the MP4 has been finalized.
    reporter.update("正在读取视频信息...").await;
    let metadata = ffmpeg_utils::extract_video_metadata(input).await?;
    reporter.update("正在生成视频缩略图...").await;
    let timestamp = ffmpeg::get_random_thumbnail_timestamp(metadata.duration);
    let cover_path = target.with_extension("jpg");
    let cover = match ffmpeg::metadata::generate_thumbnail_at(input, timestamp, &cover_path).await {
        Ok(()) => cover_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("缩略图文件名无效")?
            .to_owned(),
        Err(error) => {
            log::warn!("生成缩略图失败: {error}");
            String::new()
        }
    };
    let thumbnail = (!cover.is_empty()).then_some(thumbnail);
    let size = input.metadata().map_err(|e| e.to_string())?.len();
    let size = i64::try_from(size).map_err(|_| "素材文件过大")?;
    reporter.update("正在保存视频信息...").await;
    let video = VideoRow {
        id: 0,
        title,
        file: key,
        external_path,
        note: String::new(),
        duration: metadata.duration,
        size,
        status: 1, // 导入完成
        cover,
        bvid: String::new(),
        created_at: Utc::now().to_rfc3339(),
    };

    // Cancellation while SQLite acknowledges the insert must not remove files
    // already referenced by a committed row.
    let db = state.db.clone();
    let result = tokio::spawn(async move {
        let _operation = operation;
        let saved = match db.add_video(&video).await {
            Ok(row) => row,
            // Two windows can select the same path before either has saved it.
            // Drop the losing thumbnail and use the already committed row.
            Err(crate::database::DatabaseError::DB(sqlx::Error::Database(error)))
                if video.is_external() && error.is_unique_violation() =>
            {
                return db
                    .referenced_video(&video.external_path)
                    .await?
                    .ok_or_else(|| error.to_string());
            }
            Err(error) => return Err(error.into()),
        };
        if let Some(output) = converted {
            output.keep();
        }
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
