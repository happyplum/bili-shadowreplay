use super::*;
use crate::task::TaskManager;
use std::{fs, sync::Arc, time::Duration};

async fn low_fps_project(root: &Path) -> (State, i64) {
    let state = crate::state::test_state(root).await;
    let output = root.join("output");
    fs::create_dir_all(&output).unwrap();
    let file = output.join("clip.mp4");
    fs::write(
        &file,
        include_bytes!("../../../tests/video/subtitle-black.mp4"),
    )
    .unwrap();
    state
        .db
        .add_video(
            &serde_json::from_value(json!({
                "id":0,"room_id":"1","cover":"","file":"clip.mp4","note":"","length":1,"size":12048,
                "status":0,"bvid":"","title":"Clip","desc":"","tags":"","area":0,"created_at":"",
                "platform":"bilibili","duration":1.1
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let project = call(&state, "create_project", json!({"material_ids":[1]}))
        .await
        .unwrap();
    let id = project["project"]["id"].as_i64().unwrap();
    (state, id)
}

#[tokio::test]
async fn material_library_and_main_track_edits_round_trip() {
    let root = tempfile::tempdir().unwrap();
    let (state, id) = low_fps_project(root.path()).await;
    let materials = call(&state, "get_all_videos", json!({})).await.unwrap();
    let material_id = &materials["videos"][0]["id"];
    call(
        &state,
        "update_video_note",
        json!({"id":material_id, "note":"按时间选段"}),
    )
    .await
    .unwrap();
    let video = call(&state, "get_video", json!({"id":material_id}))
        .await
        .unwrap();
    assert_eq!(video["video"]["note"], "按时间选段");

    let edit = |clips: Value| json!({"id":id, "clips":clips});
    let saved = state.db.get_project(id).await.unwrap();
    for invalid in [
        json!([]),
        json!([{"material_id":material_id, "start":0.5, "end":0.5}]),
    ] {
        assert!(call(&state, "set_project_clips", edit(invalid))
            .await
            .is_err());
    }
    assert_eq!(
        state.db.get_project(id).await.unwrap().timeline,
        saved.timeline
    );
    let result = call(
        &state,
        "set_project_clips",
        edit(json!([
            {"material_id":material_id, "start":0.1, "end":0.8, "volume":0.5}
        ])),
    )
    .await
    .unwrap();
    let clip = &result["project"]["timeline"]["clips"][0];
    assert_eq!(clip["start"], 0.1);
    assert_eq!(clip["end"], 0.8);
    assert_eq!(clip["volume"], 0.5);
    let usage = call(&state, "get_material_usage", json!({"id":material_id}))
        .await
        .unwrap();
    assert_eq!(usage["projects"][0]["id"], id);
}

#[tokio::test]
async fn local_material_references_allow_reading_by_id_without_disclosing_the_path() {
    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let source = root.path().join("OBS original.mp4");
    fs::write(
        &source,
        include_bytes!("../../../tests/video/subtitle-black.mp4"),
    )
    .unwrap();
    fs::write(source.with_extension("jpg"), b"private photo").unwrap();
    let video = handlers::video::import_external_video(
        state.clone(),
        "import".into(),
        source.to_string_lossy().into_owned(),
        "Clip".into(),
    )
    .await
    .unwrap();
    let id = video.id;
    assert!(video.is_external());
    let library = call(&state, "get_all_videos", json!({})).await.unwrap();
    let one = call(&state, "get_video", json!({"id": id})).await.unwrap();
    for item in [&one["video"], &library["videos"][0]] {
        assert_eq!(item["file"], video.file);
        assert!(item.get("external_path").is_none());
    }
    let info = call(&state, "get_video_metadata", json!({"video_id":id}))
        .await
        .unwrap();
    assert_eq!(info["width"], 160);
    let project = call(&state, "create_project", json!({"material_ids":[id]}))
        .await
        .unwrap();
    let project_id = &project["project"]["id"];
    let composition = call(&state, "get_project_composition", json!({"id":project_id}))
        .await
        .unwrap();
    assert_eq!(composition["clips"][0]["material_id"], id);

    let draft = call(
        &state,
        "create_upload_draft",
        json!({
            "source":"material", "source_id":id, "title":"Local reference"
        }),
    )
    .await
    .unwrap();
    let project_draft = call(
        &state,
        "create_upload_draft",
        json!({
            "source":"project", "source_id":project_id, "title":"Local cut"
        }),
    )
    .await
    .unwrap();
    for upload in [&draft["upload"], &project_draft["upload"]] {
        assert_eq!(upload["video"]["path"], video.file);
        let row = state
            .db
            .get_upload(upload["id"].as_i64().unwrap())
            .await
            .unwrap();
        assert_eq!(
            handlers::upload::frame_video_path(&state, &row)
                .await
                .as_deref(),
            Some(source.as_path())
        );
    }
    let draft_id = &draft["upload"]["id"];
    let preview = call(
        &state,
        "design_upload_cover",
        json!({
            "id": draft_id, "material_id": id, "timestamp":0.1
        }),
    )
    .await
    .unwrap();
    assert_eq!(preview["parts"].as_array().unwrap().len(), 2);
    assert_eq!(
        fs::read(source.with_extension("jpg")).unwrap(),
        b"private photo"
    );

    // A cached preview must not make a missing original usable again.
    fs::remove_file(&source).unwrap();
    assert!(call(&state, "get_video_metadata", json!({"video_id":id}))
        .await
        .is_err());
    let drafts = call(&state, "get_uploads", json!({})).await.unwrap();
    let drafts = drafts["uploads"].as_array().unwrap();
    assert_eq!(drafts.len(), 2);
    for draft in drafts {
        assert_eq!(draft["source_state"], "missing");
        assert!(draft["video"].is_null());
    }
}

#[tokio::test]
async fn draft_render_edits_use_the_latest_project_interpolation_settings() {
    let root = tempfile::tempdir().unwrap();
    let (state, id) = low_fps_project(root.path()).await;
    let project = call(
        &state,
        "update_project_output_settings",
        json!({
            "id":id,
            "render_settings":{
                "codec":"h264", "priority":"speed", "bitrate_kbps":8000,
                "frame_interpolation":true, "frame_interpolation_engine":"rife_vulkan"
            }
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        project["project"]["timeline"]["render_settings"]["frame_interpolation"],
        true
    );

    let draft = call(
        &state,
        "create_upload_draft",
        json!({
            "source":"project", "source_id":id, "title":"Local project"
        }),
    )
    .await
    .unwrap();
    let updated = call(&state, "update_upload_render_settings",json!({
        "id": draft["upload"]["id"],
        "render_settings":{"codec":"av1","priority":"quality","bitrate_kbps":5000,"resolution":"square"}
    })).await.unwrap();
    let settings = &updated["upload"]["render_settings"];
    assert_eq!(settings["codec"], "av1");
    assert_eq!(settings["resolution"], "square");
    assert_eq!(settings["frame_interpolation"], true);
    assert_eq!(settings["frame_interpolation_engine"], "rife_vulkan");
    let saved = call(&state, "get_project", json!({"id":id})).await.unwrap();
    assert_eq!(&saved["project"]["timeline"]["render_settings"], settings);
}

#[tokio::test]
async fn export_project_preflights_then_queues_a_saved_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let (mut state, id) = low_fps_project(root.path()).await;
    let args = json!({"id":id});
    let schema = definitions()
        .into_iter()
        .find(|t| t["name"] == "export_project")
        .unwrap();
    assert_eq!(schema["inputSchema"]["required"], json!(["id"]));
    assert_eq!(schema["inputSchema"]["additionalProperties"], false);
    assert_eq!(schema["annotations"]["readOnlyHint"], false);
    assert_eq!(schema["annotations"]["destructiveHint"], false);
    for invalid in [
        json!({}),
        json!({"id":"1"}),
        json!({"id":id,"path":"bad.mp4"}),
        json!({"id":id,"code":"bad"}),
        json!({"id":id,"timeline":{}}),
    ] {
        assert!(call(&state, "export_project", invalid).await.is_err());
    }

    let saved = state.db.get_project(id).await.unwrap();
    let unsupported = json!({
        "clips":[{"id":"a","material_id":1,"start":0,"end":1,"volume":0.5}],
        "subtitles":[{"id":"s","clip_id":"a","start":0.2,"end":0.8,"text":"Legacy"}]
    })
    .to_string();
    assert!(state
        .db
        .replace_project_timeline(id, &saved.timeline, &unsupported, "legacy")
        .await
        .unwrap());
    assert!(call(&state, "export_project", args.clone()).await.is_err());
    assert!(call(
        &state,
        "update_project_output_settings",
        json!({
            "id":id, "render_settings":{"codec":"h264","priority":"quality","bitrate_kbps":1000}
        })
    )
    .await
    .is_err());
    assert_eq!(
        state.db.get_project(id).await.unwrap().timeline,
        unsupported
    );
    assert!(state.db.get_tasks().await.unwrap().is_empty());
    assert_eq!(state.task_manager.queue_size().await, 0);

    let snapshot = json!({
        "clips":[{"id":"a","material_id":1,"start":0,"end":1,"volume":0.5}],
        "render_settings":{"priority":"quality","codec":"h264","bitrate_kbps":1000}
    })
    .to_string();
    assert!(state
        .db
        .replace_project_timeline(id, &unsupported, &snapshot, "saved")
        .await
        .unwrap());
    let pending = call(&state, "export_project", args.clone()).await.unwrap();
    let pending_path = Path::new(pending["path"].as_str().unwrap());
    assert!(pending_path.starts_with(state.temp_storage.root()));
    assert_eq!(state.task_manager.queue_size().await, 1);
    let task = json!({"id":pending["task_id"]});
    let cancelled = call(&state, "cancel_task", task).await.unwrap();
    assert_eq!(cancelled["task"]["status"], "cancelled");
    assert!(cancelled["task"]["metadata"].get("result").is_none());

    let mut manager = TaskManager::new();
    manager.start();
    state.task_manager = Arc::new(manager);
    let started = call(&state, "export_project", args).await.unwrap();
    assert!(started.get("download").is_none());
    let path = Path::new(started["path"].as_str().unwrap());
    assert_ne!(path, pending_path);
    assert!(path.starts_with(state.temp_storage.root()));
    let row = state.db.get_project(id).await.unwrap();
    assert_eq!(row.timeline, snapshot);
    assert_eq!(row.updated_at, "saved");

    let task = wait_for_export(&state, &started).await;
    assert_eq!(task["task"]["metadata"]["result"], json!({"path":path}));
    let rendered = ffmpeg_utils::extract_video_metadata(path).await.unwrap();
    assert_eq!((rendered.width, rendered.height), (160, 90));
    assert!(!rendered.audio_codec.is_empty());
}

async fn wait_for_export(state: &State, started: &Value) -> Value {
    let task = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let task = call(state, "get_task", json!({"id":started["task_id"]}))
                .await
                .unwrap();
            if !matches!(
                task["task"]["status"].as_str(),
                Some("pending" | "processing")
            ) {
                break task;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(task["task"]["status"], "success", "{task}");
    task
}
