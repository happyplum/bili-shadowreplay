use super::*;
use crate::ffmpeg::{self, project::render_project_range_with_resources};
use crate::progress::progress_reporter::StageProgress;
use ffmpeg_utils::MediaResourceLease;
use recorder::platforms::PlatformType;

const TASK_TYPE: &str = "export_project_materials";
const MAX_RANGES: usize = 50;

pub(super) async fn queue(
    state: &State,
    event_id: String,
    id: i64,
    mut timeline: Timeline,
    ranges: Vec<ProjectExportRange>,
    subtitle_ass: Option<String>,
    overlays: Option<Vec<OverlayImage>>,
) -> Result<TaskRow, String> {
    let project = state.db.get_project(id).await?;
    let current = Timeline::parse(&project.timeline)?;
    timeline.danmu = current.danmu;
    timeline.render_settings = current.render_settings;
    validate_ranges(&ranges, timeline.duration())?;
    let output = output_dir(state).await;
    // Legacy lengths can be probed here without updating a source DB row.
    // Carry successful probes into rendering instead of reading the files twice.
    let mut probes = MaterialProbes::new();
    let mut materials = HashMap::new();
    for mut material in state.db.project_videos(&timeline.material_ids()).await? {
        if material.duration <= 0.0 {
            if let Ok(probe) =
                probe_material(&mut probes, &output.join(&material.file), false).await
            {
                material.duration = probe.metadata.duration;
            }
        }
        materials.insert(material.id, material);
    }
    let audio = audio_by_id(state, &timeline.audio_ids()).await;
    validate_timeline(&timeline, &materials, &audio)?;
    let count = ranges.len();
    let mut job = prepare_export_job(
        state,
        &output,
        ExportSource {
            task_type: TASK_TYPE,
            title: project.title.clone(),
            metadata: json!({ "project_id": id, "title": project.title, "range_count": count }),
            timeline,
            materials: &materials,
            audio: &audio,
            subtitle_ass,
            overlay_images: overlays.unwrap_or_default(),
            danmu_options: danmu_options(state).await,
            origin: ExportOrigin::Project(id),
        },
    )
    .await?;
    // Partial renders use a private workspace and leave the full export cache intact.
    job.segment_cache = None;
    let (total_seconds, max_seconds) = ranges.iter().fold((0u64, 0u64), |(total, max), range| {
        let seconds = (range.end - range.start).ceil() as u64;
        (total.saturating_add(seconds), max.max(seconds))
    });
    let peak_kbps = u64::from(job.timeline.render_settings.bitrate_kbps) * 5 / 4;
    let extra_per_second = peak_kbps.saturating_sub(12_000) * 1000 / 8;
    // All staged MP4s coexist, but only one range's render workspace does.
    let bytes = total_seconds
        .saturating_mul(EXPORT_BYTES_PER_SECOND + extra_per_second)
        .saturating_add(max_seconds.saturating_mul(SEGMENT_BYTES_PER_SECOND + extra_per_second));
    // Bound the arithmetic in the shared free-space check even for unusual
    // user-supplied timelines (e.g. a mostly empty tail extending by millennia).
    if bytes >= u64::MAX / 4 {
        return Err("导出范围需要的存储空间过大".to_string());
    }
    check_free_space(&[(output.clone(), bytes)]).await?;

    let task = TaskRow::pending(
        &event_id,
        job.task_type,
        &format!("等待导出 {count} 个范围"),
        job.metadata.to_string(),
    );
    enqueue(state, task, output, move |reporter, output| async move {
        render_batch(&reporter, job, project, probes, &output, ranges).await
    })
    .await
}

pub(super) async fn enqueue<F, Fut>(
    state: &State,
    task: TaskRow,
    output: PathBuf,
    render: F,
) -> Result<TaskRow, String>
where
    F: FnOnce(ProgressReporter, PathBuf) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<MaterialBatch, String>> + Send,
{
    let reporter = ProgressReporter::new(state.db.clone(), &state.events, &task.id).await?;
    state.db.add_task(&task).await?;
    let worker_state = state.clone();
    let task_type = task.task_type.clone();
    state
        .task_manager
        .enqueue_recorded(&state.db, &task.id, "加入导出队列失败", async move {
            let operation = crate::material::output_operation().await;
            let result = if output_dir(&worker_state).await == output {
                render(reporter.clone(), output).await
            } else {
                Err("素材目录已切换，请重新导出".to_string())
            };
            // Keep the output directory stable through the SQLite commit even on cancellation.
            tokio::spawn(async move {
                let _operation = operation;
                finalize(worker_state, &task_type, reporter, result).await
            })
            .await
            .map_err(|error| format!("完成素材导出任务失败: {error}"))?
        })
        .await?;
    Ok(task)
}

fn validate_ranges(ranges: &[ProjectExportRange], duration: f64) -> Result<(), String> {
    if !(1..=MAX_RANGES).contains(&ranges.len()) {
        return Err(format!("请选择 1–{MAX_RANGES} 个导出范围"));
    }
    for (index, range) in ranges.iter().copied().enumerate() {
        range
            .validate(duration)
            .map_err(|error| format!("第 {} 个导出范围: {error}", index + 1))?;
    }
    Ok(())
}

async fn render_batch(
    reporter: &ProgressReporter,
    mut job: ExportJob,
    project: ProjectRow,
    probes: MaterialProbes,
    output: &Path,
    ranges: Vec<ProjectExportRange>,
) -> Result<MaterialBatch, String> {
    let count = ranges.len();
    reporter.update(&format!("准备导出 {count} 个范围")).await;
    let mut prepared = PreparedRender::prepare(&mut job, probes).await?;
    tokio::fs::create_dir_all(output)
        .await
        .map_err(|error| format!("创建素材目录失败: {error}"))?;
    let mut batch = MaterialBatch::new(output, count)?;
    let (room_id, platform) = source_identity(&project);
    for (index, range) in ranges.into_iter().enumerate() {
        let index = index + 1;
        let stage = BatchProgress {
            reporter: reporter.clone(),
            prefix: format!("导出范围 {index}/{count}"),
        };
        stage.update("渲染中").await;
        let name = format!("project-material-{}-{index:02}.mp4", batch.uuid);
        let path = batch.staging.join(&name);
        let mut resources = prepared.resources.clone();
        resources.push(batch.lease.clone());
        let indexed_error = |error| format!("第 {index}/{count} 个导出范围: {error}");
        let render = prepared
            .project_render(&job, &path)
            .await
            .map_err(indexed_error)?;
        let danmu_embedded = render.danmus.iter().any(DanmuEntry::is_danmu);
        render_project_range_with_resources(&stage, render, range, resources)
            .await
            .map_err(indexed_error)?;
        stage.update("正在生成素材信息").await;
        // Native inspection may still hold a Windows file handle after the
        // awaiting job is aborted. This worker owns a lease until both reads finish.
        let (duration, size) = tokio::spawn(inspect_output(path, batch.lease.clone()))
            .await
            .map_err(|error| indexed_error(error.to_string()))?
            .map_err(indexed_error)?;
        let cover = format!("project-material-{}-{index:02}.jpg", batch.uuid);
        batch.videos.push(VideoRow {
            id: 0,
            room_id: room_id.clone(),
            platform: platform.clone(),
            cover,
            file: name,
            note: String::new(),
            length: duration as i64,
            size,
            status: 0,
            bvid: String::new(),
            title: format!("{} - 范围 {index}", project.title),
            desc: String::new(),
            tags: String::new(),
            area: 0,
            created_at: Local::now().to_rfc3339(),
            live_id: String::new(),
            source: String::new(),
            duration,
            danmu_embedded,
        });
    }
    reporter.update(&format!("正在发布 {count} 个素材")).await;
    Ok(batch)
}

pub(super) fn source_identity(project: &ProjectRow) -> (String, String) {
    let room = project.room_id.trim();
    let platform = project.platform.trim().parse::<PlatformType>();
    match platform {
        Ok(platform) if !room.is_empty() => (room.to_string(), platform.as_str().to_string()),
        _ => (String::new(), String::new()),
    }
}

pub(super) async fn inspect_output(
    path: PathBuf,
    _lease: MediaResourceLease,
) -> Result<(f64, i64), String> {
    let probe = ffmpeg_utils::probe_media(&path).await?;
    let duration = probe
        .container_duration
        .filter(|duration| duration.is_finite() && *duration > 0.0)
        .unwrap_or(probe.metadata.duration);
    if !duration.is_finite()
        || duration <= 0.0
        || probe.metadata.width == 0
        || probe.metadata.height == 0
    {
        return Err("输出文件没有可播放的视频".to_string());
    }
    let size = i64::try_from(
        tokio::fs::metadata(&path)
            .await
            .map_err(|error| format!("读取导出文件失败: {error}"))?
            .len(),
    )
    .map_err(|error| error.to_string())?;
    ffmpeg::generate_thumbnail(&path, ffmpeg::get_random_thumbnail_timestamp(duration)).await?;
    Ok((duration, size))
}

pub(super) struct MaterialBatch {
    output: PathBuf,
    pub(super) staging: PathBuf,
    pub(super) lease: MediaResourceLease,
    pub(super) uuid: uuid::Uuid,
    pub(super) videos: Vec<VideoRow>,
}

impl MaterialBatch {
    pub(super) fn new(output: &Path, count: usize) -> Result<Self, String> {
        let directory = tempfile::Builder::new()
            .prefix(".project-materials-")
            .tempdir_in(output)
            .map_err(|error| format!("创建素材暂存目录失败: {error}"))?;
        Ok(Self {
            output: output.to_path_buf(),
            staging: directory.path().to_path_buf(),
            lease: MediaResourceLease::new(directory),
            uuid: uuid::Uuid::new_v4(),
            videos: Vec::with_capacity(count),
        })
    }
}

#[derive(Default)]
struct Promotions(Vec<PathBuf>);

impl Promotions {
    fn promote(&mut self, staging: &Path, output: &Path, names: &[String]) -> Result<(), String> {
        for name in names {
            let target = output.join(name);
            if target.try_exists().map_err(|error| error.to_string())? {
                return Err(format!("目标素材已存在: {name}"));
            }
            // Same-volume metadata operation; no uncancellable background copy.
            std::fs::rename(staging.join(name), &target)
                .map_err(|error| format!("保存素材 {name} 失败: {error}"))?;
            self.0.push(target);
        }
        Ok(())
    }

    fn keep(&mut self) {
        self.0.clear();
    }
}

impl Drop for Promotions {
    fn drop(&mut self) {
        for path in &self.0 {
            if let Err(error) = std::fs::remove_file(path) {
                log::warn!("清理未发布素材 {} 失败: {error}", path.display());
            }
        }
    }
}

async fn finalize(
    state: State,
    task_type: &str,
    reporter: ProgressReporter,
    result: Result<MaterialBatch, String>,
) -> Result<(), String> {
    let result = match result {
        Ok(batch) => {
            let message = format!("已导出 {} 个素材", batch.videos.len());
            match publish_batch(task_type, &state.db, &reporter.event_id, &message, batch).await {
                Ok(Some(videos)) => {
                    reporter.finish(true, &message).await;
                    if let Err(error) =
                        notify_materials_created(&state, &videos[0].room_id, &videos).await
                    {
                        log::warn!("发送素材导出通知失败: {error}");
                    }
                    return Ok(());
                }
                Ok(None) => return Err("素材导出任务已结束或取消".to_string()),
                Err(error) => error,
            }
        }
        Err(error) => error,
    };
    let message = format!("导出素材失败: {result}");
    if state
        .db
        .finish_active_task(&reporter.event_id, "failed", &message, None)
        .await?
    {
        reporter.finish(false, &message).await;
    }
    Err(result)
}

pub(super) async fn publish_batch(
    task_type: &str,
    db: &Database,
    task_id: &str,
    message: &str,
    batch: MaterialBatch,
) -> Result<Option<Vec<VideoRow>>, String> {
    let names = batch
        .videos
        .iter()
        .flat_map(|video| [video.file.clone(), video.cover.clone()])
        .collect::<Vec<_>>();
    let mut promotions = Promotions(Vec::with_capacity(names.len()));
    let result = db
        .publish_project_materials(task_id, task_type, message, batch.videos, || {
            promotions.promote(&batch.staging, &batch.output, &names)
        })
        .await?;
    if result.is_some() {
        promotions.keep();
    }
    Ok(result)
}

/// Keep the batch's range index visible even when the renderer changes stages.
#[derive(Clone)]
struct BatchProgress {
    reporter: ProgressReporter,
    prefix: String,
}

#[async_trait::async_trait]
impl ProgressReporterTrait for BatchProgress {
    async fn update(&self, content: &str) {
        self.reporter
            .update(&format!("{} · {content}", self.prefix))
            .await;
    }

    async fn progress(&self, mut progress: StageProgress) {
        progress.stage = format!("{} · {}", self.prefix, progress.stage);
        self.reporter.progress(progress).await;
    }

    async fn finish(&self, _success: bool, _message: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::credentials::CredentialCipher;
    use crate::events::EventBus;

    #[test]
    fn checks_range_count_and_reports_the_first_bad_index() {
        let range = ProjectExportRange {
            start: 1.0,
            end: 2.0,
        };
        assert!(validate_ranges(&[], 5.0).is_err());
        assert!(validate_ranges(&[range; MAX_RANGES + 1], 5.0).is_err());
        // No sort, deduplication, merging, or minimum gap between ranges.
        assert!(validate_ranges(&[range; MAX_RANGES], 2.0).is_ok());
        let early = ProjectExportRange {
            start: 0.0,
            end: 1.5,
        };
        assert!(validate_ranges(&[range, early], 2.0).is_ok());
        for invalid in [
            ProjectExportRange {
                start: -1.0,
                end: 1.0,
            },
            ProjectExportRange {
                start: 1.0,
                end: 1.0,
            },
            ProjectExportRange {
                start: 2.0,
                end: 1.0,
            },
            ProjectExportRange {
                start: f64::NAN,
                end: 1.0,
            },
            ProjectExportRange {
                start: 0.0,
                end: f64::INFINITY,
            },
            ProjectExportRange {
                start: 1.0,
                end: 2.0001,
            },
        ] {
            assert!(validate_ranges(&[range, invalid], 2.0)
                .unwrap_err()
                .contains("第 2 个"));
        }
    }

    async fn setup() -> (Database, TaskRow, tempfile::TempDir) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for migration in crate::get_migrations() {
            sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
        }
        let db = Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        );
        let task = db.generate_task(TASK_TYPE, "waiting", "{}").await.unwrap();
        (db, task, tempfile::tempdir().unwrap())
    }

    fn fake_batch(output: &Path) -> MaterialBatch {
        let mut batch = MaterialBatch::new(output, 2).unwrap();
        for index in [1, 2] {
            let file = format!("project-material-{}-{index:02}.mp4", batch.uuid);
            let cover = format!("project-material-{}-{index:02}.jpg", batch.uuid);
            std::fs::write(batch.staging.join(&file), b"placeholder").unwrap();
            std::fs::write(batch.staging.join(&cover), b"placeholder").unwrap();
            batch.videos.push(VideoRow {
                id: 0,
                room_id: "123".into(),
                platform: "bilibili".into(),
                cover,
                file,
                note: String::new(),
                length: 1,
                size: 11,
                status: 0,
                bvid: String::new(),
                title: format!("Range {index}"),
                desc: String::new(),
                tags: String::new(),
                area: 0,
                created_at: Local::now().to_rfc3339(),
                live_id: String::new(),
                source: String::new(),
                duration: 1.75,
                danmu_embedded: false,
            });
        }
        batch
    }

    #[tokio::test]
    async fn publication_commits_all_files_and_rows_in_request_order() {
        let (db, task, output) = setup().await;
        let batch = fake_batch(output.path());
        let staging = batch.staging.clone();
        let rows = publish_batch(TASK_TYPE, &db, &task.id, "done", batch)
            .await
            .unwrap()
            .unwrap();
        assert!(!staging.exists());
        assert_eq!(db.get_task(&task.id).await.unwrap().status, "success");
        assert!(!db.cancel_task_if_active(&task.id).await.unwrap());
        assert_eq!(db.get_all_videos().await.unwrap().len(), 2);
        assert!(rows[0].id < rows[1].id);
        for (index, row) in rows.iter().enumerate() {
            assert_eq!(row.title, format!("Range {}", index + 1));
            assert!(row.live_id.is_empty() && row.source.is_empty() && row.bvid.is_empty());
            assert!(output.path().join(&row.file).is_file());
            assert!(output.path().join(&row.cover).is_file());
        }
    }

    #[tokio::test]
    async fn cancellation_claim_prevents_all_publication() {
        let (db, task, output) = setup().await;
        let batch = fake_batch(output.path());
        assert!(db.cancel_task_if_active(&task.id).await.unwrap());
        assert!(publish_batch(TASK_TYPE, &db, &task.id, "done", batch)
            .await
            .unwrap()
            .is_none());
        assert_eq!(db.get_task(&task.id).await.unwrap().status, "cancelled");
        assert!(db.get_all_videos().await.unwrap().is_empty());
        assert_eq!(std::fs::read_dir(output.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn failed_promotion_rolls_back_prior_files_rows_and_success_claim() {
        let (db, task, output) = setup().await;
        let batch = fake_batch(output.path());
        // Fail the last rename, after inserts and three successful renames.
        std::fs::remove_file(batch.staging.join(&batch.videos[1].cover)).unwrap();
        assert!(publish_batch(TASK_TYPE, &db, &task.id, "done", batch)
            .await
            .is_err());
        assert!(db.get_all_videos().await.unwrap().is_empty());
        assert_eq!(db.get_task(&task.id).await.unwrap().status, "pending");
        assert_eq!(std::fs::read_dir(output.path()).unwrap().count(), 0);
    }
}
