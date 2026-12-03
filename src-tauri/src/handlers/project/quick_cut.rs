use super::materials::{enqueue, inspect_output, source_identity, MaterialBatch};
use super::*;
use crate::ffmpeg::project::quick_cut;

const TASK_TYPE: &str = "export_project_quick_cut";

/// Cut the marked window out of the main track by stream copy and publish it
/// as one material, without drawing subtitles, overlays or extra sounds.
pub(super) async fn queue(
    state: &State,
    event_id: String,
    id: i64,
    timeline: Timeline,
    range: ProjectExportRange,
) -> Result<TaskRow, String> {
    let project = state.db.get_project(id).await?;
    // The editor's timeline is what the user marked; the render export takes
    // the submitted timeline too.
    range.validate(timeline.duration())?;
    let pieces = quick_cut::plan(&timeline, range).map_err(|blocked| blocked.to_string())?;
    let output = output_dir(state).await;
    let mut probes = MaterialProbes::new();
    let mut files = HashMap::new();
    for material_id in pieces
        .iter()
        .map(|piece| piece.material_id)
        .collect::<HashSet<_>>()
    {
        let material = state.db.get_video(material_id).await?;
        let path = output.join(&material.file);
        probe_material(&mut probes, &path, false).await?;
        files.insert(material_id, path);
    }
    // A copy cut keeps the source's bitrate; one piece plus the staging copy.
    let seconds = pieces
        .iter()
        .map(|piece| piece.duration)
        .sum::<f64>()
        .ceil() as u64;
    let bytes = seconds.saturating_mul(EXPORT_BYTES_PER_SECOND * 2);
    check_free_space(&[(output.clone(), bytes)]).await?;

    let task = TaskRow::pending(
        event_id,
        TASK_TYPE,
        "等待快速切片",
        json!({ "project_id": id, "title": project.title }).to_string(),
    );
    enqueue(state, task, output, move |reporter, output| async move {
        cut(&reporter, &project, &pieces, &files, &output).await
    })
    .await
}

async fn cut(
    reporter: &ProgressReporter,
    project: &ProjectRow,
    pieces: &[quick_cut::QuickCutPiece],
    files: &HashMap<i64, PathBuf>,
    output: &Path,
) -> Result<MaterialBatch, String> {
    let file = |material_id: i64| {
        files
            .get(&material_id)
            .cloned()
            .ok_or_else(|| format!("素材 {material_id} 不存在"))
    };
    let mut batch = MaterialBatch::new(output, 1)?;
    reporter.update("快速切片中").await;
    let name = format!("project-quick-cut-{}.mp4", batch.uuid);
    let path = batch.staging.join(&name);
    let coverage = quick_cut::render(Some(reporter), pieces, file, &path, &batch.staging).await?;
    // Native inspection may still hold a Windows file handle after the
    // awaiting job is aborted. This worker owns a lease until both reads finish.
    let (duration, size) = tokio::spawn(inspect_output(path, batch.lease.clone()))
        .await
        .map_err(|error| format!("读取快速切片信息失败: {error}"))??;
    let (room_id, platform) = source_identity(project);
    // Where the cut really reads each material, keyframe preroll included.
    let covered = coverage
        .iter()
        .map(|piece| {
            format!(
                "素材 {} {:.3}-{:.3}s",
                piece.material_id, piece.start, piece.end
            )
        })
        .collect::<Vec<_>>()
        .join("；");
    batch.videos.push(VideoRow {
        id: 0,
        room_id,
        platform,
        cover: format!("project-quick-cut-{}.jpg", batch.uuid),
        file: name,
        note: format!("快速切片，从入点精确开始，不重编码：{covered}"),
        length: duration as i64,
        size,
        status: 0,
        bvid: String::new(),
        title: format!("{} - 快速切片", project.title),
        desc: String::new(),
        tags: String::new(),
        area: 0,
        created_at: Local::now().to_rfc3339(),
        live_id: String::new(),
        source: String::new(),
        duration,
        danmu_embedded: false,
    });
    reporter.update("正在发布素材").await;
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use super::materials::publish_batch;
    use super::*;
    use crate::database::credentials::CredentialCipher;
    use crate::events::EventBus;
    #[cfg(feature = "headless")]
    use crate::mcp::McpServer;
    use crate::project::{AudioItem, AudioSource, AudioTrack};
    #[cfg(feature = "headless")]
    use crate::recorder_manager::RecorderManager;
    #[cfg(feature = "headless")]
    use crate::task::{TaskManager, TaskManagerConfig};
    #[cfg(feature = "headless")]
    use crate::webhook::poster::{WebhookConfig, WebhookPoster};
    use chrono::Utc;
    use std::sync::Arc;
    #[cfg(feature = "headless")]
    use tokio::sync::RwLock;

    fn timeline(clips: Vec<crate::project::TimelineClip>) -> Timeline {
        Timeline {
            clips,
            ..Timeline::default()
        }
    }

    fn clip(id: &str, material_id: i64, start: f64, end: f64) -> crate::project::TimelineClip {
        crate::project::TimelineClip {
            id: id.into(),
            material_id,
            start,
            end,
            volume: 1.0,
        }
    }

    #[test]
    fn a_window_with_an_overlay_or_an_extra_sound_is_rejected_before_any_task_is_queued() {
        let mut timeline = timeline(vec![clip("a", 1, 0.0, 30.0)]);
        timeline.tracks.push(crate::project::OverlayTrack {
            id: "t".into(),
            kind: Some(crate::project::TrackKind::Video),
            items: vec![crate::project::Overlay {
                id: "pip".into(),
                animation: Default::default(),
                keyframes: vec![],
                graphic_role: None,
                clip_id: "a".into(),
                start: 5.0,
                duration: 3.0,
                content: crate::project::OverlayContent::Text {
                    element: serde_json::json!({ "x": 0, "y": 0 }),
                },
            }],
        });
        timeline.audio_tracks.push(AudioTrack {
            id: "music".into(),
            items: vec![AudioItem {
                id: "bgm".into(),
                clip_id: "a".into(),
                start: 20.0,
                duration: 3.0,
                source: AudioSource::File { audio_id: 7 },
                source_start: 0.0,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                duck_db: 0.0,
            }],
        });
        let window = |start, end| ProjectExportRange { start, end };
        assert_eq!(
            quick_cut::plan(&timeline, window(4.0, 8.0)).unwrap_err(),
            quick_cut::QuickCutBlocked::Overlay
        );
        assert_eq!(
            quick_cut::plan(&timeline, window(19.0, 22.0)).unwrap_err(),
            quick_cut::QuickCutBlocked::ExtraAudio
        );
        let blocked = quick_cut::plan(&timeline, window(4.0, 8.0))
            .unwrap_err()
            .to_string();
        assert!(blocked.contains("导出为素材"));
    }

    async fn setup() -> (Arc<Database>, TaskRow, tempfile::TempDir) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for migration in crate::get_migrations() {
            sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
        }
        let db = Arc::new(Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        ));
        let task = db.generate_task(TASK_TYPE, "waiting", "{}").await.unwrap();
        (db, task, tempfile::tempdir().unwrap())
    }

    /// The application state over a real in-memory database with its scheduler
    /// stopped, so a queued task is recorded without a worker picking it up.
    /// Only the headless build has a `State` without a Tauri app handle.
    #[cfg(feature = "headless")]
    async fn state(directory: &Path) -> State {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for migration in crate::get_migrations() {
            sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
        }
        let events = EventBus::new();
        let db = Arc::new(Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            events.clone(),
        ));
        let config = Arc::new(RwLock::new(
            serde_json::from_value(json!({
                "output": directory, "cache": directory,
                "live_start_notify": false, "live_end_notify": false,
                "clip_notify": false, "post_notify": false,
            }))
            .unwrap(),
        ));
        let task_manager = Arc::new(TaskManager::with_config(TaskManagerConfig {
            max_queue_size: 2,
            check_interval_ms: 5,
            ..Default::default()
        }));
        let webhook_poster = WebhookPoster::new(WebhookConfig::default()).unwrap();
        let recorder_manager = Arc::new(RecorderManager::new(
            events.clone(),
            db.clone(),
            config.clone(),
            task_manager.clone(),
            directory.to_path_buf(),
            webhook_poster.clone(),
        ));
        State {
            agent: Default::default(),
            mcp_server: Arc::new(McpServer::default()),
            temp_storage: crate::temp_storage::TempStorage::new().unwrap(),
            db,
            config,
            webhook_poster,
            recorder_manager,
            task_manager,
            resource_dir: directory.to_path_buf(),
            events,
            readonly: false,
        }
    }

    fn project_row(timeline: &Timeline) -> ProjectRow {
        ProjectRow {
            id: 0,
            room_id: "123".into(),
            platform: "bilibili".into(),
            title: "夜间回放".into(),
            note: String::new(),
            cover: String::new(),
            timeline: timeline.to_json(),
            profile: String::new(),
            status: 0,
            bvid: String::new(),
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
        }
    }

    /// Submitting a blocked window reaches the queue and leaves the task and
    /// material stores exactly as they were.
    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn submitting_a_blocked_window_queues_no_task_and_publishes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let state = state(directory.path()).await;
        let mut timeline = timeline(vec![clip("a", 1, 0.0, 30.0)]);
        timeline.audio_tracks.push(AudioTrack {
            id: "music".into(),
            items: vec![AudioItem {
                id: "bgm".into(),
                clip_id: "a".into(),
                start: 5.0,
                duration: 3.0,
                source: AudioSource::File { audio_id: 7 },
                source_start: 0.0,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                duck_db: 0.0,
            }],
        });
        let project = state.db.add_project(&project_row(&timeline)).await.unwrap();
        let error = queue(
            &state,
            "blocked-1".into(),
            project.id,
            timeline,
            ProjectExportRange {
                start: 4.0,
                end: 8.0,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error, quick_cut::QuickCutBlocked::ExtraAudio.to_string());
        assert!(state.db.get_tasks().await.unwrap().is_empty());
        assert!(state.db.get_all_videos().await.unwrap().is_empty());
    }

    async fn gop_source(directory: &Path) -> PathBuf {
        let source = directory.join("material.mp4");
        let generated = ffmpeg_utils::ffmpeg_command()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=12",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=12",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
                "-c:a",
                "aac",
                "-y",
            ])
            .arg(&source)
            .output()
            .await
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        source
    }

    /// The whole publication, from the cut to the library row, through the
    /// real publish path the export uses.
    #[tokio::test]
    async fn a_quick_cut_publishes_one_material_named_for_the_project_with_its_coverage() {
        let (db, task, output) = setup().await;
        let source = gop_source(output.path()).await;
        let reporter = ProgressReporter::new(db.clone(), &EventBus::new(), &task.id)
            .await
            .unwrap();
        let project = project_row(&Timeline::default());
        let pieces = vec![quick_cut::QuickCutPiece {
            material_id: 7,
            start: 1.5,
            duration: 4.0,
        }];
        let files = HashMap::from([(7, source)]);
        let batch = cut(&reporter, &project, &pieces, &files, output.path())
            .await
            .unwrap();
        assert_eq!(batch.videos.len(), 1);
        let rows = publish_batch(TASK_TYPE, &db, &task.id, "done", batch)
            .await
            .unwrap()
            .unwrap();
        let stored = db.get_video(rows[0].id).await.unwrap();
        assert_eq!(stored.title, "夜间回放 - 快速切片");
        assert_eq!(stored.room_id, "123");
        assert_eq!(stored.platform, "bilibili");
        assert!(!stored.danmu_embedded);
        assert!(
            stored.note.contains("素材 7") && stored.note.contains("5.500s"),
            "{}",
            stored.note
        );
        assert!(
            (3.9..=4.1).contains(&stored.duration),
            "{}",
            stored.duration
        );
        assert!(stored.size > 0);
        assert!(output.path().join(&stored.file).is_file());
        assert!(output.path().join(&stored.cover).is_file());
        assert_eq!(db.get_task(&task.id).await.unwrap().status, "success");
    }
}
