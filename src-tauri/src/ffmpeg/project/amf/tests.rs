use super::*;

const SPEC: RawSpec = RawSpec {
    width: 32,
    height: 18,
    fps: 30,
    format: RawFormat::Yuv420p,
};

fn fixture(values: &[u8]) -> Vec<u8> {
    let luma = (SPEC.width * SPEC.height) as usize;
    let mut packed = Vec::new();
    for &value in values {
        packed.extend(std::iter::repeat_n(value, luma));
        packed.extend(std::iter::repeat_n(128, SPEC.frame_bytes() - luma));
    }
    packed
}

fn assemble_fixture(
    source: &[u8],
    driver: Option<&[u8]>,
    previous_output: Option<&[u8]>,
) -> (Result<(), String>, Option<Vec<u8>>) {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("input.raw");
    let output = directory.path().join("output.raw");
    let raw = directory.path().join("driver.raw");
    std::fs::write(&input, fixture(source)).unwrap();
    if let Some(previous) = previous_output {
        std::fs::write(&output, previous).unwrap();
    }
    let driver = driver.map(|values| {
        std::fs::write(&raw, fixture(values)).unwrap();
        raw.as_path()
    });
    let layout = Layout::new(SPEC, source.len() as u64).unwrap();
    let result = assemble(&input, driver, &output, layout, directory.path());
    let picture_bytes = output.exists().then(|| std::fs::read(output).unwrap());
    (result, picture_bytes)
}

#[test]
fn keeps_source_evens_and_selects_only_between_anchor_odds() {
    let (result, output) = assemble_fixture(
        &[32, 42, 52],
        Some(&[71, 72, 73, 74, 75, 76, 32, 37, 42, 47, 52]),
        None,
    );
    result.unwrap();
    assert_eq!(output.unwrap(), fixture(&[32, 37, 42, 47, 52, 52]));
}

#[test]
fn wrong_late_anchor_cannot_replace_output_even_with_correct_count() {
    let (result, output) = assemble_fixture(
        &[32, 42, 52],
        Some(&[71, 72, 73, 74, 75, 76, 32, 37, 42, 47, 53]),
        Some(b"previous output"),
    );
    let error = result.unwrap_err();
    assert!(error.contains("源帧 2"), "{error}");
    assert!(error.contains("原始输出帧 10"), "{error}");
    assert_eq!(output.as_deref(), Some(b"previous output".as_slice()));
}

#[test]
fn rejects_early_tail_even_if_present_anchors_match() {
    let (result, output) = assemble_fixture(
        &[32, 42, 52],
        Some(&[71, 72, 73, 74, 75, 76, 32, 37, 42, 47]),
        None,
    );
    let error = result.unwrap_err();
    assert!(error.contains("驱动画面大小异常"), "{error}");
    assert!(output.is_none());
}

#[test]
fn hard_cut_duplicates_only_the_starting_picture() {
    let (result, output) = assemble_fixture(
        &[32, 212, 222],
        Some(&[71, 72, 73, 74, 75, 76, 32, 128, 212, 217, 222]),
        None,
    );
    result.unwrap();
    assert_eq!(output.unwrap(), fixture(&[32, 32, 212, 217, 222, 222]));
}

#[tokio::test]
async fn one_picture_bypasses_driver() {
    let scratch = Arc::new(tempfile::tempdir().unwrap());
    let input = scratch.path().join("input.raw");
    let output = scratch.path().join("output.raw");
    std::fs::write(&input, fixture(&[32])).unwrap();
    interpolate(&input, &output, SPEC, 1, &scratch)
        .await
        .unwrap();
    assert_eq!(std::fs::read(output).unwrap(), fixture(&[32, 32]));
    assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 2);
}
