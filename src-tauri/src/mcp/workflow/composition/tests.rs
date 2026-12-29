use super::*;
use std::path::PathBuf;

pub(super) fn example() -> Composition {
    let mut timeline = Timeline::from_materials(&[(1, 4.0), (2, 5.0)]);
    timeline.clips[0].start = 2.0;
    timeline.clips[1].start = 1.0;
    let mut materials = HashMap::new();
    for id in 1..=2 {
        materials.insert(
            id,
            Media {
                fps: 30.0,
                duration: 5.0,
                dimensions: (1920, 1080),
                has_audio: id == 2,
            },
        );
    }
    Composition {
        id: 1,
        saved: timeline.to_json(),
        timeline,
        materials,
        fps: 30.0,
    }
}

#[test]
fn schema_advertises_only_structured_clip_updates() {
    let (_, _, schema) = definitions()
        .into_iter()
        .find(|(name, _, _)| *name == "edit_project_composition")
        .unwrap();
    assert_eq!(schema["required"], json!(["id", "revision", "edits"]));
    assert_eq!(schema["properties"]["dry_run"]["default"], true);
    let edit = &schema["properties"]["edits"]["items"];
    assert_eq!(edit["additionalProperties"], false);
    assert_eq!(edit["properties"]["op"]["enum"], json!(["update"]));
    let clip = &edit["properties"]["item"];
    assert_eq!(clip["additionalProperties"], false);
    assert_eq!(clip["properties"]["kind"]["enum"], json!(["clip"]));
}

#[test]
fn paging_preserves_project_offsets_and_does_not_quantize_source_times() {
    let mut c = example();
    c.fps = 29.97;
    c.timeline.clips[0].start = 2.005;
    let view = c.view(1, 1);
    assert_eq!(view["total_clips"], 2);
    assert_eq!(view["clips"][0]["from_frame"], 60);
    assert_eq!(view["clips"][0]["duration_frames"], 120);
    assert_eq!(view["clips"][0]["id"], c.timeline.clips[1].id);
    assert_eq!(
        view["quality_checks"]["clips_without_original_sound"],
        json!([c.timeline.clips[0].id])
    );
    assert_eq!(c.view(0, 1)["clips"][0]["source_start_seconds"], 2.005);
}

#[test]
fn duplicate_or_empty_clip_ids_cannot_be_addressed() {
    let mut c = example();
    c.timeline.clips[0].id = c.timeline.clips[1].id.clone();
    assert!(changes::check_ids(&c.timeline).is_err());
    c.timeline.clips[0].id.clear();
    assert!(changes::check_ids(&c.timeline).is_err());
}

async fn project_fixture() -> (
    tempfile::TempDir,
    State,
    crate::database::project::ProjectRow,
) {
    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let output = PathBuf::from(&state.config.read().await.output);
    std::fs::create_dir_all(&output).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4");
    std::fs::copy(fixture, output.join("clip.mp4")).unwrap();
    let video = serde_json::from_value(json!({
        "id":0, "file":"clip.mp4", "room_id":"", "cover":"", "note":"",
        "length":5, "duration":5.45, "size":1024, "status":1, "bvid":"", "title":"clip",
        "desc":"", "tags":"", "area":0, "created_at":"2026-12-01", "platform":"imported"
    }))
    .unwrap();
    let material = state.db.add_video(&video).await.unwrap();
    let timeline = Timeline::from_materials(&[(material.id, material.duration)]);
    let row = serde_json::from_value(json!({
        "id":0, "room_id":"", "platform":"imported", "cover":"", "note":"",
        "title":"clip", "status":0, "bvid":"", "profile":"{}", "timeline":timeline.to_json(),
        "created_at":"2026-12-01", "updated_at":"2026-12-01"
    }))
    .unwrap();
    let project = state.db.add_project(&row).await.unwrap();
    (root, state, project)
}

#[tokio::test]
async fn copy_cut_with_audio_lead_can_keep_the_original_out_point() {
    let (_root, state, project) = project_fixture().await;
    let path = PathBuf::from(&state.config.read().await.output).join("clip.mp4");
    let mut source = ffmpeg_utils::probe_local_media_details(&path)
        .await
        .unwrap();
    // A stream copy can start with 47ms of audio before the first picture.
    source.container_duration = Some(19.247);
    source.metadata.duration = 19.2;
    let mut c = Composition::load(&state, project.id).await.unwrap();
    let clip = &mut c.timeline.clips[0];
    clip.end = 19.225;
    c.materials
        .insert(clip.material_id, inspected_media(source, 19.247).unwrap());
    c.validate(None).unwrap();
    c.timeline.clips[0].end = 19.25;
    assert!(c.validate(None).is_err());
}

#[tokio::test]
async fn dry_run_and_failed_or_stale_plans_never_change_the_saved_timeline() {
    let (_root, state, project) = project_fixture().await;
    let id = project.id;
    let inspect = json!({"id":id});
    let view = get(&state, &inspect).await.unwrap();
    assert_eq!(view["fps"], 60.0);
    assert_eq!(view["main_duration_frames"], 327);
    let clip = &view["clips"][0]["id"];
    let mut args = json!({"id":id, "revision":view["revision"], "edits":[
        {"op":"update","id":clip, "duration_frames":90, "item":{"kind":"clip","source_start_frame":30,"volume":0.5}}
    ]});
    let preview = edit(&state, &args).await.unwrap();
    assert_eq!(preview["edited_ids"], json!([clip]));
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["revision"], view["revision"]);
    assert_eq!(preview["clips"][0]["source_start_seconds"], 0.5);
    assert_eq!(preview["clips"][0]["source_end_seconds"], 2.0);
    assert_eq!(preview["clips"][0]["volume"], 0.5);
    args["dry_run"] = json!(false);
    for patch in [
        json!({"op":"update","id":clip,"item":{"kind":"clip","index":1}}),
        json!({"op":"update","id":clip,"item":{"kind":"clip","source_start_frame":328}}),
        json!({"op":"update","id":clip,"item":{"kind":"clip","volume":-1.0}}),
        json!({"op":"update","id":clip,"item":{"kind":"clip","index":0},"duration_frames":1}),
        json!({"op":"update","id":clip,"item":{"kind":"sticker"}}),
        json!({"op":"update","id":clip,"item":{"kind":"clip","from_frame":1}}),
    ] {
        let mut bad = args.clone();
        bad["edits"][0] = patch;
        assert!(edit(&state, &bad).await.is_err(), "accepted {bad}");
    }
    let mut bad = args.clone();
    bad["edits"]
        .as_array_mut()
        .unwrap()
        .push(args["edits"][0].clone());
    assert!(edit(&state, &bad).await.is_err());
    assert_eq!(
        state.db.get_project(id).await.unwrap().timeline,
        project.timeline
    );
    // Exactly one concurrent approval can replace the inspected snapshot.
    let saved = match tokio::join!(edit(&state, &args), edit(&state, &args)) {
        (Ok(saved), Err(stale)) | (Err(stale), Ok(saved)) => {
            assert_eq!(stale, STALE);
            saved
        }
        other => panic!("Expected exactly one successful commit: {other:?}"),
    };
    assert_ne!(saved["revision"], view["revision"]);
    assert_eq!(edit(&state, &args).await.unwrap_err(), STALE);
    let current = get(&state, &inspect).await.unwrap();
    assert_eq!(current["revision"], saved["revision"]);
    assert_eq!(current["clips"], preview["clips"]);
}
