use super::*;

#[test]
fn bounded_portrait_and_cancelled_render() {
    assert_eq!(Layout::new((2160, 3840), false).size, (540, 960));
    let layout = Layout::new((160, 90), false);
    assert_eq!(layout.size, (160, 90));
    let portrait = Layout::new((2160, 3840), true);
    assert_eq!(portrait.size, (180, 320));
    let sheets = portrait.sheets(&(0..26).collect::<Vec<_>>());
    assert_eq!(sheets[0]["columns"], 6);
    assert_eq!(sheets[0]["rows"], 4);
    assert_eq!(sheets[1], json!({"columns":2,"rows":1,"frames":[24,25]}));
    let timeline = Timeline::from_materials(&[(1, 1.)]);
    let frames = samples(&timeline, &[0], 30.).unwrap();
    let result = render(frames, 30., layout, None, || true);
    assert_eq!(result.unwrap_err(), "Preview cancelled");
}

#[test]
fn dark_incoming_frames_offer_valid_review_windows_not_automatic_trims() {
    let coverage = json!({"cut_frames":[30,90,200,300,499,509]});
    let dark = json!([29, 90, 91, 215, 316, 499, 509]);
    let windows = window::dark_cut_windows(&coverage, &dark, 30., 510);
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0]["from_frame"], 90);
    assert_eq!(windows[1]["from_frame"], 200);
    assert_eq!(windows[0]["duration_frames"], 110);
    assert_eq!(windows[2]["duration_frames"], 10);
    for value in windows {
        let request: Window = serde_json::from_value(value).unwrap();
        request.select(30., 510).unwrap();
    }
    assert!(window::dark_cut_windows(&Value::Null, &dark, 30., 510).is_empty());
    assert!(window::dark_cut_windows(&coverage, &json!([29, 509]), 30., 510).is_empty());
}

#[tokio::test]
async fn window_sheet_follows_the_saved_cut_without_modifying_it() {
    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let output = output_dir(&state).await;
    std::fs::create_dir_all(&output).unwrap();
    let file = "cut.mp4";
    let fixture = "crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4";
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join(fixture),
        output.join(file),
    )
    .unwrap();
    let video = serde_json::from_value(json!({
        "id":0,"room_id":"1","cover":"","file":file,"note":"","length":1,"size":12048,
        "status":0,"bvid":"","title":"Clip","desc":"","tags":"","area":0,"created_at":"",
        "platform":"bilibili","duration":0
    }))
    .unwrap();
    let video = state.db.add_video(&video).await.unwrap();
    let timeline = Timeline::from_materials(&[(video.id, 0.5), (video.id, 0.5)]).to_json();
    let row = serde_json::from_value(json!({
        "id":0,"room_id":"1","platform":"bilibili","title":"Review","note":"","cover":"",
        "timeline":timeline,"profile":"","status":0,"bvid":"","created_at":"","updated_at":"saved"
    }))
    .unwrap();
    let id = state.db.add_project(&row).await.unwrap().id;
    let window = serde_json::from_value(json!({
        "from_frame":0, "duration_frames":10, "max_frames":10
    }))
    .unwrap();
    let saved = preview_project_frames(&state, id, Request::Window(window))
        .await
        .unwrap();
    let view = &saved["response"];
    assert_eq!(view["frames"], json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]));
    assert_eq!(view["duration_frames"], 10);
    assert_eq!(view["frame_count"], 10);
    assert_eq!(view["window"]["duration_frames"], 10);
    assert_eq!(view["window"]["last_frame"], 9);
    assert_eq!(
        view["sheets"],
        json!([{"columns":4,"rows":3,"frames":view["frames"]}])
    );
    assert!(view.get("page").is_none());
    let deltas = &view["window"]["change_hint"]["mean_abs_luma_delta"];
    assert_eq!(deltas.as_array().unwrap().len(), 9);
    assert_eq!(saved["parts"].as_array().unwrap().len(), 1);
    assert_eq!(saved["parts"][0]["mimeType"], "image/jpeg");
    let jpeg = STANDARD
        .decode(saved["parts"][0]["data"].as_str().unwrap())
        .unwrap();
    let pixels = PreviewFrame::new((384, 192), Some(&jpeg))
        .unwrap()
        .luma()
        .unwrap();
    // The last two grid cells are unused. All video cells contain the seek fixture.
    for tile in 0..12 {
        let origin = tile / 4 * 64 * 384 + tile % 4 * 96;
        let bright = (0..64).any(|row| {
            let start = origin + row * 384;
            pixels[start..start + 96].iter().any(|&luma| luma > 100)
        });
        assert_eq!(bright, tile < 10, "tile {tile}");
    }
    assert_eq!(state.db.get_project(id).await.unwrap().timeline, timeline);
    assert!(state.db.get_tasks().await.unwrap().is_empty());
    assert_eq!(
        std::fs::read_dir(output_dir(&state).await).unwrap().count(),
        1
    );
}
