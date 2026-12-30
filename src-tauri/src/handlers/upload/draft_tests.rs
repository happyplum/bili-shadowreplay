use super::*;
use crate::{database::credentials::CredentialCipher, material::output_change};
use std::sync::Arc;

fn draft(file: &Path) -> UploadRow {
    UploadRow {
        id: 0,
        source: "file".into(),
        source_id: 0,
        file: file.to_string_lossy().into_owned(),
        uid: String::new(),
        cover: String::new(),
        cover43: String::new(),
        cover_project: String::new(),
        profile: "{}".into(),
        status: "draft".into(),
        message: String::new(),
        bvid: String::new(),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

async fn test_app() -> (tempfile::TempDir, crate::state::State, sqlx::SqlitePool) {
    let root = tempfile::tempdir().unwrap();
    let mut state = crate::state::test_state(root.path()).await;
    // Seed fixtures through a connection to the same test database.
    let pool = crate::database::memory_pool().await;
    state.db = Arc::new(Database::new(
        pool.clone(),
        CredentialCipher::new(&[0; 32]).unwrap(),
        state.events.clone(),
    ));
    (root, state, pool)
}

#[tokio::test]
async fn output_changes_block_material_and_project_mutations_before_row_lookup() {
    use crate::handlers::{project, video};

    let (_root, state, _) = test_app().await;
    let change = output_change().await;
    // Missing ids fail immediately once a command reaches the DB. Until
    // publication completes, even those commands must wait at the gate.
    let deadline = std::time::Duration::from_millis(30);
    assert!(
        tokio::time::timeout(deadline, video::delete_video(state.clone(), 1))
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(deadline, project::delete_project(state.clone(), 1))
            .await
            .is_err()
    );
    assert!(tokio::time::timeout(
        deadline,
        super::post_upload(state.clone(), "not-submitted".into(), 1)
    )
    .await
    .is_err());
    drop(change);
    assert!(project::delete_project(state, 1).await.is_err());
}

#[tokio::test]
async fn project_draft_keeps_interpolation_in_sync_without_overwriting_another_editor() {
    use super::draft::save_upload_draft;
    use crate::project::{FrameInterpolationEngine, RenderSettings, Timeline};
    use serde_json::json;

    let (_root, state, pool) = test_app().await;
    let project = sqlx::query(
        r#"INSERT INTO projects (title, note, timeline, status, bvid, created_at, updated_at)
             VALUES ('工程', '', '{"clips":[]}', 0, '', '', '')"#,
    )
    .execute(&pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let base = RenderSettings::default();
    let changed = RenderSettings {
        frame_interpolation: true,
        frame_interpolation_engine: FrameInterpolationEngine::RifeVulkan,
        ..base.clone()
    };
    let mut edit = json!({
        "id":0, "source":{"source":"project","sourceId":project},
        "uid":"", "profile":{"title":"原稿件"},
        "renderSettings":{"base":base,"value":changed}
    });
    let saved = save_upload_draft(state.clone(), serde_json::from_value(edit.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(saved.render_settings, changed);
    edit["id"] = saved.upload.id.into();
    edit["expectedAt"] = saved.upload.updated_at.into();
    edit["profile"]["title"] = "来自旧窗口的修改".into();
    edit["renderSettings"]["value"] = json!(base);
    let result = save_upload_draft(state.clone(), serde_json::from_value(edit).unwrap()).await;
    assert!(result.unwrap_err().contains("其他窗口"));
    let timeline = Timeline::parse(&state.db.get_project(project).await.unwrap().timeline).unwrap();
    assert_eq!(timeline.render_settings, changed);
    assert_eq!(
        state.db.get_upload(saved.upload.id).await.unwrap().profile,
        saved.upload.profile
    );
}

#[tokio::test]
async fn a_missing_project_or_material_still_allows_saving_draft_details() {
    use super::{draft::save_upload_draft, get_upload};
    use serde_json::json;

    let (_root, state, _) = test_app().await;
    for source in ["material", "project"] {
        let row = state
            .db
            .add_upload(&UploadRow {
                source: source.into(),
                source_id: 999,
                ..draft(Path::new(""))
            })
            .await
            .unwrap();
        let view = get_upload(state.clone(), row.id).await.unwrap();
        assert_eq!(view.source_state, "missing");
        let edit = json!({
            "id": row.id, "expectedAt": row.updated_at, "uid": "1",
            "profile": {"title":"保留投稿说明"}
        });
        let saved = save_upload_draft(state.clone(), serde_json::from_value(edit).unwrap())
            .await
            .unwrap();
        assert_eq!(saved.source_state, "missing");
        assert_eq!(saved.upload.uid, "1");
        assert_eq!(
            saved.upload.profile,
            json!({"title":"保留投稿说明"}).to_string()
        );
    }
}

#[tokio::test]
async fn empty_cover_payloads_leave_the_saved_pair_and_draft_untouched() {
    use super::draft::save_upload_draft;

    let (root, state, _) = test_app().await;
    let row = state
        .db
        .add_upload(&draft(Path::new("movie.mp4")))
        .await
        .unwrap();
    let valid = "data:image/jpeg;base64,YQ==";
    let empty = "data:image/jpeg;base64,";
    let edit = serde_json::json!({
        "id": row.id, "expectedAt": row.updated_at, "uid": "", "profile": {},
        "covers": {"cover": valid, "cover43": valid}
    });
    let saved = save_upload_draft(state.clone(), serde_json::from_value(edit).unwrap())
        .await
        .unwrap()
        .upload;
    for (wide, home) in [(empty, valid), (valid, empty)] {
        let edit = serde_json::json!({
            "id": row.id, "expectedAt": saved.updated_at, "uid": "", "profile": {"title":"changed"},
            "covers": {"cover": wide, "cover43": home}
        });
        assert!(
            save_upload_draft(state.clone(), serde_json::from_value(edit).unwrap())
                .await
                .is_err()
        );
    }
    let current = state.db.get_upload(row.id).await.unwrap();
    assert_eq!(current.profile, saved.profile);
    assert_eq!(current.updated_at, saved.updated_at);
    assert_eq!(current.cover, saved.cover);
    assert_eq!(current.cover43, saved.cover43);
    let output = root.path().join("output");
    for path in [saved.cover, saved.cover43] {
        assert_eq!(std::fs::read(output.join(path)).unwrap(), b"a");
    }
    let dir = output.join(super::upload_dir(row.id));
    assert_eq!(dir.read_dir().unwrap().count(), 2);
}

#[tokio::test]
async fn file_draft_preserves_original_through_preview_output_switch_and_deletion() {
    let (root, state, _) = test_app().await;
    let output = root.path().join("output");
    let temporary = state.temp_storage.root().join("exports").join("clip.mp4");
    std::fs::create_dir_all(temporary.parent().unwrap()).unwrap();
    std::fs::write(&temporary, b"temporary export").unwrap();
    let edit = serde_json::json!({
        "id": 0, "source": {"source": "file", "file": temporary}, "uid": "", "profile": {}
    });
    assert!(
        super::draft::save_upload_draft(state.clone(), serde_json::from_value(edit).unwrap())
            .await
            .is_err()
    );
    assert!(state.db.get_uploads().await.unwrap().is_empty());
    assert_eq!(std::fs::read(&temporary).unwrap(), b"temporary export");

    let input = root.path().join("视频.mp4");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4"),
        &input,
    )
    .unwrap();
    // Opening the editor must not create a row or touch the input.
    let draft_source = serde_json::json!({ "source": "file", "file": input });
    let preview = super::draft::preview_upload(
        state.clone(),
        serde_json::from_value(draft_source.clone()).unwrap(),
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(preview.upload.id, 0);
    assert!(preview.display_cover.starts_with("data:image/jpeg;base64,"));
    assert!(state.db.get_uploads().await.unwrap().is_empty());
    let mut edit = serde_json::json!({
        "id": 0, "source": draft_source, "uid": "", "profile": {"title":"new"},
        "covers": {"cover": preview.display_cover, "cover43": "invalid"}
    });
    assert!(super::draft::save_upload_draft(
        state.clone(),
        serde_json::from_value(edit.clone()).unwrap(),
    )
    .await
    .is_err());
    assert!(state.db.get_uploads().await.unwrap().is_empty());
    edit["covers"]["cover43"] = serde_json::Value::Null;
    let saved = super::draft::save_upload_draft(
        state.clone(),
        serde_json::from_value(edit.clone()).unwrap(),
    )
    .await
    .unwrap();
    assert!(output.join(&saved.upload.cover).is_file());
    edit["id"] = saved.upload.id.into();
    edit["expectedAt"] = "stale".into();
    assert!(super::draft::save_upload_draft(
        state.clone(),
        serde_json::from_value(edit.clone()).unwrap()
    )
    .await
    .is_err());
    assert_eq!(saved.upload.file, input.to_string_lossy());
    edit["expectedAt"] = saved.upload.updated_at.clone().into();
    let save =
        super::draft::save_upload_draft(state.clone(), serde_json::from_value(edit).unwrap());
    tokio::pin!(save);
    {
        // Cover writes and posting claims must wait before reading any
        // paths or changing a row while output relocation owns the gate.
        let _change = output_change().await;
        let deadline = std::time::Duration::from_millis(30);
        assert!(tokio::time::timeout(deadline, &mut save).await.is_err());
        assert!(tokio::time::timeout(
            deadline,
            super::post_upload(state.clone(), "not-submitted".into(), saved.upload.id,)
        )
        .await
        .is_err());
    }
    let saved = save.await.unwrap();
    let mut cover = output.join(&saved.upload.cover);
    assert!(cover.is_file());
    let rejected_output = root.path().join("rejected-output");
    // A failed settings-file write must discard the staged copies.
    let config_path = state.config.read().await.config_path.clone();
    state.config.write().await.config_path = root
        .path()
        .join("missing/config.toml")
        .to_string_lossy()
        .into_owned();
    assert!(crate::handlers::config::set_output_path_inner(
        state.clone(),
        rejected_output.to_string_lossy().into_owned(),
    )
    .await
    .is_err());
    state.config.write().await.config_path = config_path;
    assert!(cover.is_file());
    assert!(!rejected_output.join(&saved.upload.cover).exists());
    assert!(input.is_file());
    let mut output = output;
    // Switching twice must preserve cover keys and unrelated files.
    for next_output in [
        root.path().join("next-output"),
        root.path().join("third-output"),
    ] {
        let previous = state.db.get_upload(saved.upload.id).await.unwrap();
        let sibling = output.join(format!("uploads/{}/notes.txt", previous.id));
        std::fs::write(&sibling, b"keep").unwrap();
        crate::handlers::config::set_output_path_inner(
            state.clone(),
            next_output.to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
        assert_eq!(Path::new(&previous.file), input.as_path());
        assert!(!cover.exists());
        let next = state.db.get_upload(saved.upload.id).await.unwrap();
        assert_eq!(next.cover, previous.cover);
        assert_eq!(std::fs::read(sibling).unwrap(), b"keep");
        output = next_output;
        cover = output.join(&next.cover);
        assert!(cover.is_file());
    }
    let loaded = super::get_upload(state.clone(), saved.upload.id)
        .await
        .unwrap();
    assert_eq!(loaded.source_state, "file");
    assert!(loaded.video.is_none());
    assert_eq!(
        super::frame_video_path(&state, &loaded.upload)
            .await
            .as_deref(),
        Some(input.as_path())
    );
    super::delete_upload(state, loaded.upload.id).await.unwrap();
    assert!(input.is_file());
    assert!(!cover.exists());
}

#[tokio::test]
async fn active_project_upload_blocks_output_switch() {
    let (_root, state, _) = test_app().await;
    let mut upload = draft(Path::new(""));
    upload.source = "project".into();
    upload.status = "exporting".into();
    state.db.add_upload(&upload).await.unwrap();
    let result = upload_covers(&state.db).await;
    assert!(matches!(result, Err(error) if error.contains("投稿进行中")));
}

#[tokio::test]
async fn output_switch_uses_database_assets_without_claiming_neighbors() {
    let (root, state, pool) = test_app().await;
    let output = root.path().join("output");
    let next = root.path().join("next");
    sqlx::raw_sql(
            r#"INSERT INTO videos (cover, file, external_path, note, duration, size, status, bvid, title, created_at)
             VALUES ('preview.jpg', 'import.mov', '', '', 10, 1, 0, '', '', '');
             INSERT INTO projects (title, note, timeline, status, bvid, created_at, updated_at)
             VALUES ('', '', '{"clips":[]}', 0, '', '', '');"#,
        )
        .execute(&pool)
        .await
        .unwrap();
    let external = output.join("unrelated.mp4");
    let mut owned = vec![
        "import.mov".to_string(),
        "import.peaks.json".into(),
        "preview.jpg".into(),
        "cover_stickers/123-ab.png".into(),
    ];
    for (id, source) in [(1, "material"), (2, "project"), (3, "file")] {
        let mut upload = draft(&external);
        upload.source = source.into();
        upload.cover = format!("uploads/{id}/wide.jpg");
        upload.cover43 = format!("uploads/{id}/home.jpg");
        upload.cover_project = format!("uploads/{id}/design.json");
        state.db.add_upload(&upload).await.unwrap();
        owned.extend([upload.cover, upload.cover43, upload.cover_project]);
    }
    let unrelated = [
        "unrelated.mp4",
        "projects/1/notes.txt",
        "uploads/3/other.jpg",
        "cover_stickers/sketch.png",
    ];
    for key in owned.iter().map(String::as_str).chain(unrelated) {
        let path = output.join(key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, key).unwrap();
    }
    crate::handlers::config::set_output_path_inner(state, next.to_string_lossy().into_owned())
        .await
        .unwrap();
    for key in owned {
        assert_eq!(std::fs::read(next.join(&key)).unwrap(), key.as_bytes());
        assert!(!output.join(&key).exists());
    }
    for key in unrelated {
        assert!(output.join(key).is_file());
        assert!(!next.join(key).exists());
    }
}

#[tokio::test]
async fn editable_cover_design_round_trip() {
    use super::{draft::save_upload_draft, ensure_cover_exports};
    use crate::handlers::cover_ai::design_upload_cover;
    use serde_json::{from_value, json, Value};

    let (root, state, _) = test_app().await;
    let output = root.path().join("output");
    let video = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4");
    let source = json!({"source":"file", "file":video});
    let profile = json!({"title":"精彩回顾：最后一刻的精彩瞬间"});
    // Only the model is stubbed. Frame extraction, layout, save and re-render use production code.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    state.config.write().await.llm = crate::config::LlmConfig::default()
        .with_settings(
            "custom".into(),
            Some(format!("http://{address}/v1")),
            Some("fixture".into()),
            "fixture".into(),
        )
        .unwrap();
    let app = axum::Router::new().route("/v1/chat/completions", axum::routing::post(|axum::Json(request):axum::Json<Value>| async move {
            assert!(request.to_string().contains("data:image/jpeg;base64,"));
            axum::Json(json!({"id":"test","object":"chat.completion","created":1,"model":"fixture",
                "choices":[{"index":0,"message":{"role":"assistant","content":"{\"frame_index\":1,\"style\":\"tag-red\",\"position\":{\"x\":0.5,\"y\":0.8}}"},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20}}))
        }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let design = design_upload_cover(
        state.clone(),
        0,
        Some(from_value(source.clone()).unwrap()),
        Some(profile.clone()),
    )
    .await
    .unwrap();
    server.abort();
    assert_eq!(design.warning, None);
    assert!(state.db.get_uploads().await.unwrap().is_empty());
    // Exercise the wire encoding, rather than widening f32 to f64 via to_value.
    let document: Value =
        serde_json::from_slice(&serde_json::to_vec(&design.project).unwrap()).unwrap();
    let mut edit =
        json!({"id":0,"source":source,"profile":profile,"uid":"","coverProject":document});
    let row = save_upload_draft(state.clone(), from_value(edit.clone()).unwrap())
        .await
        .unwrap()
        .upload;
    let read = |path: &str| std::fs::read(output.join(path)).unwrap();
    let wide = read(&row.cover);
    let home = read(&row.cover43);
    let mut reopened: Value = serde_json::from_slice(&read(&row.cover_project)).unwrap();
    assert_eq!(reopened, edit["coverProject"]);
    assert_eq!(reopened["covers"]["home"][0]["background"], "#FF3B30");
    assert_eq!(reopened["covers"]["wide"][0]["kind"], "text");
    reopened["covers"]["home"][0]["content"] = "手动调整".into();
    reopened["syncCovers"] = false.into();
    edit["id"] = row.id.into();
    edit["expectedAt"] = row.updated_at.into();
    edit["coverProject"] = reopened.clone();
    let saved = save_upload_draft(state.clone(), from_value(edit.clone()).unwrap())
        .await
        .unwrap()
        .upload;
    assert_eq!(read(&saved.cover), wide);
    assert_ne!(read(&saved.cover43), home);
    assert_eq!(
        serde_json::from_slice::<Value>(&read(&saved.cover_project)).unwrap(),
        reopened
    );
    assert!(!output.join(row.cover_project).exists());
    let home = read(&saved.cover43);
    std::fs::remove_file(output.join(&saved.cover43)).unwrap();
    ensure_cover_exports(&output, &saved).await.unwrap();
    assert_eq!(read(&saved.cover43), home);
    edit["expectedAt"] = saved.updated_at.into();
    edit["coverProject"]["version"] = 99.into();
    assert!(
        save_upload_draft(state.clone(), from_value(edit.clone()).unwrap())
            .await
            .is_err()
    );
    assert_eq!(
        state.db.get_upload(saved.id).await.unwrap().cover_project,
        saved.cover_project
    );
    edit["coverProject"] = Value::Null;
    edit["covers"] = json!({"cover": design.cover});
    let replaced = save_upload_draft(state, from_value(edit).unwrap())
        .await
        .unwrap()
        .upload;
    assert!(replaced.cover_project.is_empty());
    assert!(!output.join(saved.cover_project).exists());
}

#[tokio::test]
async fn upload_cleanup_preserves_unrecorded_covers_render_lookalikes_and_neighbors() {
    let output = tempfile::tempdir().unwrap();
    let directory = output.path().join("uploads/7");
    std::fs::create_dir_all(directory.join("user")).unwrap();
    let mut row = draft(Path::new(""));
    row.source = "project".into();
    row.id = 7;
    row.cover = "uploads/7/cover.jpg".into();
    row.cover43 = "uploads/7/../other.jpg".into();
    row.cover_project = "uploads/7/cover_example.json".into();
    let render = format!(
        "render_{}.mp4",
        crate::project::Timeline::default().render_hash("")
    );
    for name in ["cover.jpg", "cover_example.json", &render] {
        std::fs::write(directory.join(name), b"ours").unwrap();
    }
    let unrelated = [
        "cover_other.jpg",
        "user/file.txt",
        "../other.jpg",
        "render_notes.txt",
        "render_0123456789abcdef.part.mp4",
        "render_0123456789abcdeg.mp4",
    ];
    for name in unrelated {
        std::fs::write(directory.join(name), b"mine").unwrap();
    }
    // A directly selected video can have the same name as a project render.
    let mut direct = draft(&directory.join(&render));
    direct.id = row.id;
    super::remove_upload_directory(output.path(), &direct).await;
    assert!(directory.join(&render).is_file());
    // The delete command already holds a storage guard.
    let change = output_change().await;
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        super::remove_upload_directory(output.path(), &row),
    )
    .await
    .unwrap();
    drop(change);
    assert!(!directory.join(render).exists());
    assert!(!output.path().join(row.cover).exists());
    assert!(!output.path().join(row.cover_project).exists());
    for name in unrelated {
        assert_eq!(std::fs::read(directory.join(name)).unwrap(), b"mine");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn upload_cleanup_does_not_follow_a_linked_uploads_tree() {
    let output = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    std::fs::create_dir(external.path().join("7")).unwrap();
    std::os::unix::fs::symlink(external.path(), output.path().join("uploads")).unwrap();
    let mut row = draft(Path::new("external.mp4"));
    row.id = 7;
    row.cover = "uploads/7/cover.jpg".into();
    let cover = external.path().join("7/cover.jpg");
    let render = external.path().join("7/render_0123456789abcdef.mp4");
    std::fs::write(&cover, b"cover").unwrap();
    std::fs::write(&render, b"render").unwrap();
    super::remove_upload_directory(output.path(), &row).await;
    assert!(cover.exists());
    assert!(render.exists());
}
