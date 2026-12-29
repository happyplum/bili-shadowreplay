use super::super::tests::example;
use super::*;
use crate::project::Timeline;

fn run(c: &mut Composition, mode: &str, ranges: &[(u32, u32)]) -> Result<(), String> {
    c.saved = c.timeline.to_json();
    let ranges: Vec<_> = ranges
        .iter()
        .map(|&(from, length)| json!({"from_frame":from,"duration_frames":length}))
        .collect();
    let request = Request::parse(&json!({
        "id":c.id, "revision":c.revision(), "mode":mode, "ranges":ranges
    }))?;
    apply(c, &request)?;
    c.validate(None)
}

fn shots(c: &Composition) -> Vec<(i64, f64, f64)> {
    c.timeline
        .clips
        .iter()
        .map(|clip| (clip.material_id, clip.start, clip.end))
        .collect()
}

#[test]
fn keep_reorders_and_replays_original_ranges_across_trimmed_clips() {
    let mut c = example();
    c.timeline.clips[1].volume = 0.25;
    c.timeline.render_settings.bitrate_kbps = 5000;
    let originals = c.timeline.clips.clone();
    c.timeline.render_settings.frame_interpolation = true;
    run(&mut c, "keep", &[(90, 60), (30, 60), (30, 60)]).unwrap();
    assert_eq!(
        shots(&c),
        [
            (2, 2.0, 4.0),
            (1, 3.0, 4.0),
            (2, 1.0, 2.0),
            (1, 3.0, 4.0),
            (2, 1.0, 2.0)
        ]
    );
    let t = &c.timeline;
    assert_eq!(t.clips[0].id, originals[1].id);
    assert_eq!(t.clips[1].id, originals[0].id);
    assert_eq!(t.clips[4].volume, 0.25);
    assert_eq!(t.render_settings.bitrate_kbps, 5000);
    assert!(t.render_settings.frame_interpolation);
    assert_eq!(Timeline::parse(&t.to_json()).unwrap(), *t);
    changes::check_ids(t).unwrap();
}

#[test]
fn remove_takes_the_union_including_first_and_last_frames() {
    let mut c = example();
    run(
        &mut c,
        "remove",
        &[(60, 30), (0, 15), (150, 30), (45, 30), (120, 15), (60, 3)],
    )
    .unwrap();
    assert_eq!(shots(&c), [(1, 2.5, 3.5), (2, 2.0, 3.0), (2, 3.5, 4.0)]);
    let view = c.view(0, 100);
    assert_eq!(view["main_duration_frames"], 75);
    assert_eq!(view["clips"][2]["from_frame"], 60);
}

#[test]
fn exact_fractional_boundaries_and_snapshot_rate_survive_main_track_changes() {
    let mut c = example();
    c.fps = 29.97;
    for media in c.materials.values_mut() {
        media.fps = c.fps;
    }
    c.timeline.clips[0].start = 2.005;
    let original = c.timeline.clips.clone();
    run(&mut c, "split", &[(30, 30), (60, 120)]).unwrap();
    assert_eq!(c.timeline.clips.len(), 3);
    assert_eq!(c.timeline.clips[0].end, 2.005 + 30.0 / 29.97);
    assert_eq!(c.timeline.clips[1].end, original[0].end);
    assert_eq!(c.timeline.clips[2], original[1]);
    assert_eq!(c.view(0, 100)["main_duration_frames"], 180);

    let mut c = example();
    c.materials.get_mut(&1).unwrap().fps = 60.0;
    c.fps = 60.0;
    run(&mut c, "keep", &[(120, 60), (240, 120)]).unwrap();
    assert_eq!(shots(&c), [(2, 1.0, 2.0), (2, 3.0, 5.0)]);
    assert_eq!(c.fps, 30.0);
    assert_eq!(c.view(0, 100)["main_duration_frames"], 90);
}

#[test]
fn schema_and_parser_reject_ambiguous_stale_empty_or_unbounded_plans() {
    let (_, _, schema) = super::super::definitions()
        .into_iter()
        .find(|(name, _, _)| *name == "cut_project_ranges")
        .unwrap();
    assert_eq!(
        schema["required"],
        json!(["id", "revision", "mode", "ranges"])
    );
    assert_eq!(schema["properties"]["dry_run"]["default"], true);
    assert_eq!(schema["properties"]["ranges"]["maxItems"], MAX_EDITS);
    assert_eq!(
        schema["properties"]["ranges"]["items"]["additionalProperties"],
        false
    );
    let mut args = json!({"id":1,"revision":"stale","mode":"keep","ranges":[{"from_frame":0,"duration_frames":30}]});
    assert_eq!(
        apply(&mut example(), &Request::parse(&args).unwrap()).unwrap_err(),
        STALE
    );
    args["ranges"][0]["clip_id"] = json!("other");
    assert!(Request::parse(&args).is_err());
    for (mode, ranges) in [
        ("keep", vec![]),
        ("rip", vec![(0, 30)]),
        ("split", vec![(0, 0)]),
        ("remove", vec![(0, 100), (90, 90)]),
        ("keep", vec![(60, 121)]),
        ("split", vec![(0, 1)]),
        ("remove", vec![(u32::MAX, u32::MAX)]),
        ("keep", vec![(0, 30); MAX_EDITS + 1]),
    ] {
        let mut c = example();
        let before = c.timeline.clone();
        assert!(
            run(&mut c, mode, &ranges).is_err(),
            "accepted {mode} {ranges:?}"
        );
        assert_eq!(c.timeline, before);
    }
    let mut c = example();
    c.timeline = Timeline::from_materials(&[(1, 1.0); 6]);
    assert!(run(&mut c, "keep", &[(0, 180); MAX_EDITS]).is_err());
}
