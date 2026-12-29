use super::*;

fn plan(timeline: &Timeline, page: usize) -> Result<Selection, String> {
    select(timeline, 30., frame_at(timeline.duration(), 30.), page)
}

// Non-overlapping events leave no accidental savings from deduplication.
fn project(clips: usize) -> Timeline {
    Timeline::from_materials(&(1..=clips as i64).map(|id| (id, 10.0)).collect::<Vec<_>>())
}

#[test]
fn long_reaction_uses_spare_tiles_even_when_split_without_a_cut() {
    let mut timeline = project(2);
    timeline.clips[0].end = 21.;
    timeline.clips[1].material_id = 1;
    timeline.clips[1].start = 21.;
    timeline.clips[1].end = 68.;
    let selection = plan(&timeline, 0).unwrap();
    let coverage = &selection.metadata["coverage"];
    assert_eq!(coverage["cuts_total"], 0);
    assert_eq!(coverage["pacing_frames"].as_array().unwrap().len(), 8);
    assert!(selection.frames.windows(2).all(|w| w[1] - w[0] <= 255));
    timeline.clips.truncate(1);
    timeline.clips[0].end = 68.;
    assert_eq!(plan(&timeline, 0).unwrap().frames, selection.frames);
    let mut frames = BTreeSet::from([0, 300, 3000]);
    assert_eq!(pacing_samples(&mut frames, 301, 30.), [150]);
    frames.extend(0..PAGE_SIZE as u64);
    assert!(pacing_samples(&mut frames, 3001, 30.).is_empty());
}

#[test]
fn short_edit_fits_one_page_with_neighbors_and_reaction_samples() {
    let timeline = project(5);
    let first = plan(&timeline, 0).unwrap();
    assert_eq!(first.metadata["total_pages"], 1);
    assert_eq!(first.metadata["next_page"], Value::Null);
    let coverage = &first.metadata["coverage"];
    assert_eq!(coverage["cut_frames"], json!([300, 600, 900, 1200]));
    for at in [300, 600, 900, 1200] {
        assert!(first.frames.windows(3).any(|w| w == [at - 1, at, at + 1]));
        assert!(first.frames.contains(&(at + 15)));
    }
    assert_eq!(first.frames[0], 0);
    assert_eq!(first.frames.last(), Some(&1499));
    assert!(first.frames.len() <= PAGE_SIZE);
    assert!(plan(&timeline, 1).is_err());
    assert!(plan(&timeline, usize::MAX).is_err());
}

#[test]
fn pages_are_repeatable_bounded_and_preserve_all_transition_windows() {
    let timeline = project(30);
    let mut cuts = Vec::new();
    let mut page = 0;
    loop {
        let selection = plan(&timeline, page).unwrap();
        let repeated = plan(&timeline, page).unwrap();
        assert_eq!(repeated.frames, selection.frames);
        assert_eq!(repeated.metadata, selection.metadata);
        let meta = &selection.metadata;
        let coverage = &meta["coverage"];
        assert_eq!(meta["page"], page);
        assert_eq!(coverage["cuts_total"], 29);
        assert!((1..=PAGE_SIZE).contains(&selection.frames.len()));
        assert!(selection.frames.windows(2).all(|w| w[0] < w[1]));
        for value in coverage["cut_frames"].as_array().unwrap() {
            let at = value.as_u64().unwrap();
            assert!(selection
                .frames
                .windows(3)
                .any(|w| w == [at - 1, at, at + 1]));
            cuts.push(at);
        }
        page += 1;
        if meta["next_page"].is_null() {
            assert_eq!(meta["total_pages"], page);
            break;
        }
        assert_eq!(meta["next_page"], page);
    }
    assert_eq!(cuts, (1..30).map(|n| n * 300).collect::<Vec<_>>());
    assert!(plan(&timeline, page).is_err());
}

#[test]
fn tiny_projects_deduplicate_and_report_unrenderable_cuts() {
    let timeline = Timeline::from_materials(&[(1, 0.01), (2, 0.01)]);
    let selected = plan(&timeline, 0).unwrap();
    assert_eq!(selected.frames, [0]);
    assert_eq!(selected.metadata["coverage"]["unsampled_cuts"], 1);
    assert_eq!(selected.metadata["coverage"]["cut_frames"], json!([]));
    assert!(plan(&Timeline::default(), 0).is_err());
}
