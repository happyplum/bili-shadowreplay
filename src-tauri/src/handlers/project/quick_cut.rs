use super::materials::{enqueue, inspect_output, MaterialBatch};
use super::*;
use crate::ffmpeg::project::quick_cut;

const TASK_TYPE: &str = "export_project_quick_cut";

/// Cut the marked window out of the main track by stream copy and publish it
/// as one material without re-encoding.
pub(super) async fn queue(
    state: &State,
    event_id: String,
    source: EditorSource,
    timeline: Timeline,
    range: ProjectExportRange,
) -> Result<TaskRow, String> {
    let info = source.export_info(state, None).await?;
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
        let path = material.source_path(&output);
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

    let task = TaskRow::pending(event_id, TASK_TYPE, "等待无损导出", json!(info).to_string());
    enqueue(state, task, output, move |reporter, output| async move {
        cut(&reporter, &info.title, &pieces, &files, &output).await
    })
    .await
}

async fn cut(
    reporter: &ProgressReporter,
    title: &str,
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
    reporter.update("正在无损导出").await;
    let name = format!("project-quick-cut-{}.mp4", batch.uuid);
    let path = batch.staging.join(&name);
    let coverage = quick_cut::render(Some(reporter), pieces, file, &path, &batch.staging).await?;
    // Native inspection may still hold a Windows file handle after the
    // awaiting job is aborted. This worker owns a lease until both reads finish.
    let (duration, size) = tokio::spawn(inspect_output(path, batch.lease.clone()))
        .await
        .map_err(|error| format!("读取无损导出信息失败: {error}"))??;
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
        cover: format!("project-quick-cut-{}.jpg", batch.uuid),
        file: name,
        external_path: String::new(),
        note: format!("无损导出，从入点精确开始，不重编码：{covered}"),
        size,
        status: 0,
        bvid: String::new(),
        title: format!("{title} - 无损导出"),
        created_at: Local::now().to_rfc3339(),
        duration,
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
    use chrono::Utc;
    use std::sync::Arc;

    async fn setup() -> (Arc<Database>, TaskRow, tempfile::TempDir) {
        let pool = crate::database::memory_pool().await;
        let db = Arc::new(Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        ));
        let task = db.generate_task(TASK_TYPE, "waiting", "{}").await.unwrap();
        (db, task, tempfile::tempdir().unwrap())
    }

    fn project_row(timeline: &Timeline) -> ProjectRow {
        ProjectRow {
            id: 0,
            title: "夜间回放".into(),
            note: String::new(),
            timeline: timeline.to_json(),
            status: 0,
            bvid: String::new(),
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
        }
    }

    #[tokio::test]
    async fn submitting_a_blocked_window_queues_no_task_and_publishes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(directory.path()).await;
        let timeline = Timeline::from_materials(&[(1, 5.0), (2, 5.0)]);
        let project = state.db.add_project(&project_row(&timeline)).await.unwrap();
        let error = queue(
            &state,
            "blocked-1".into(),
            EditorSource::Project(project.id),
            timeline,
            ProjectExportRange {
                start: 4.0,
                end: 8.0,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error, quick_cut::QuickCutBlocked::SpansClips.to_string());
        assert!(state.db.get_tasks().await.unwrap().is_empty());
        assert!(state.db.get_all_videos().await.unwrap().is_empty());
    }

    async fn gop_source(directory: &Path, preset: &str) -> PathBuf {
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
                preset,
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

    #[tokio::test]
    async fn quick_cut_upload_copies_b_frames_without_creating_a_material_or_reencoding() {
        let root = tempfile::tempdir().unwrap();
        let mut state = crate::state::test_state(root.path()).await;
        Arc::get_mut(&mut state.task_manager).unwrap().start();
        let source = gop_source(root.path(), "medium").await;
        let video = state
            .db
            .add_video(&VideoRow {
                id: 0,
                file: "recording.mp4".into(),
                external_path: source.to_string_lossy().into_owned(),
                duration: 12.0,
                size: source.metadata().unwrap().len() as i64,
                status: 1,
                title: "OBS".into(),
                note: String::new(),
                cover: String::new(),
                bvid: String::new(),
                created_at: Utc::now().to_rfc3339(),
            })
            .await
            .unwrap();
        let mut timeline = Timeline::from_materials(&[(video.id, video.duration)]);
        timeline.render_settings.codec = crate::project::VideoCodec::Av1;
        timeline.clips[0].start = 1.0;
        let project = create_project_from_range(
            state.clone(),
            EditorSource::Draft(video.title),
            timeline,
            ProjectExportRange {
                start: 2.5,
                end: 7.0,
            },
        )
        .await
        .unwrap()
        .project;
        let cut = Timeline::parse(&project.timeline).unwrap();
        assert!(cut.uses_stream_copy());
        assert_eq!(cut.clips[0].start, 3.5);
        let directory = output_dir(&state).await.join("uploads/1");
        let (path, done) = project_upload_video(&state, "fast", project.id, &directory)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(20), done.unwrap())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let video = ffmpeg_utils::extract_video_metadata(&path).await.unwrap();
        assert_eq!(
            (video.video_codec.as_str(), video.audio_codec.as_str()),
            ("h264", "aac")
        );
        let measured = ffmpeg_utils::measure_file(&path).await.unwrap();
        assert!(measured.has_b_pictures);
        assert!((measured.last_picture.unwrap() - 4.5).abs() <= 0.2);
        assert_eq!(state.db.get_all_videos().await.unwrap().len(), 1);
        let (retry, done) = project_upload_video(&state, "retry", project.id, &directory)
            .await
            .unwrap();
        assert_eq!(path, retry);
        assert!(done.is_none());
    }

    /// The whole publication, from the cut to the library row, through the
    /// real publish path the export uses.
    #[tokio::test]
    async fn a_quick_cut_publishes_one_material_named_for_the_project_with_its_coverage() {
        let (db, task, output) = setup().await;
        let source = gop_source(output.path(), "ultrafast").await;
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
        let batch = cut(&reporter, &project.title, &pieces, &files, output.path())
            .await
            .unwrap();
        assert_eq!(batch.videos.len(), 1);
        let rows = publish_batch(TASK_TYPE, &db, &task.id, "done", batch)
            .await
            .unwrap()
            .unwrap();
        let stored = db.get_video(rows[0].id).await.unwrap();
        assert_eq!(stored.title, "夜间回放 - 无损导出");
        assert!(!stored.is_external());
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
