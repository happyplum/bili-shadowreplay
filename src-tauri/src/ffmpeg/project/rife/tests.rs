use super::*;
use std::ffi::{OsStr, OsString};
use tempfile::tempdir;

fn rgb(fps: u32) -> RawSpec {
    RawSpec {
        width: 32,
        height: 32,
        fps,
        format: RawFormat::Rgb24,
    }
}

#[test]
fn batches_preserve_the_rational_grid_and_have_real_right_context() {
    for (fps, input_step, output_step) in
        [(15, 1, 4), (20, 1, 3), (24, 2, 5), (25, 5, 12), (30, 1, 2)]
    {
        let grid = Grid::new(rgb(fps), 100 * input_step).unwrap();
        let mut at = 0;
        while at < grid.frames {
            let (emit, staged) = grid.batch(grid.frames - at);
            assert!(staged >= 2);
            assert_eq!(emit % input_step, 0);
            assert_eq!(staged % input_step, 0);
            if at + emit < grid.frames {
                assert_eq!(staged, emit + input_step);
            }
            for out in 0..grid.count(emit) {
                let (left, anchor) = grid.sample(out);
                let global_output = at / input_step * output_step + out;
                assert_eq!(left + at, global_output * u64::from(fps) / 60);
                assert_eq!(anchor, global_output.is_multiple_of(output_step));
                if !anchor && at + emit < grid.frames {
                    assert!(left + 1 < staged);
                }
            }
            at += emit;
        }
        assert_eq!(grid.count(at), 100 * output_step);
    }
    assert!(Grid::new(rgb(24), 3).is_err());
    assert!(Grid::new(rgb(25), 4).is_err());
    assert!(Grid::new(rgb(29), 10).is_err());
    assert!(Grid::new(rgb(15), u64::MAX).is_err());
    assert!(Grid::new(
        RawSpec {
            format: RawFormat::Yuv420p,
            ..rgb(30)
        },
        2
    )
    .is_err());
}

fn fake_outputs(dir: &Path, grid: Grid) {
    let rgb = vec![131; grid.bytes];
    for index in 1..=grid.count(grid.frames) {
        write_png(&dir.join(frame_name(index)), grid.spec, &rgb).unwrap();
    }
}

#[test]
fn stitched_rgb_uses_exact_anchors_left_cut_holds_and_clip_tail() {
    let grid = Grid::new(rgb(25), 5).unwrap();
    let dir = tempdir().unwrap();
    fake_outputs(dir.path(), grid);
    let samples = [0, 1, 2, 252, 253];
    let source: Vec<_> = samples
        .into_iter()
        .flat_map(|v| vec![v; grid.bytes])
        .collect();
    let mut out = Vec::new();
    stitch(
        grid,
        5,
        5,
        dir.path(),
        &mut source.as_slice(),
        &mut out,
        &AtomicBool::default(),
    )
    .unwrap();
    // At 25 fps, output slot 5 lies at source frame 2 + 1/12. Hold the
    // old scene until the first output slot at/after source frame 3.
    let expected = [0, 131, 131, 131, 131, 2, 2, 2, 131, 131, 253, 253];
    assert_eq!(out.len(), expected.len() * grid.bytes);
    for (frame, value) in out.chunks_exact(grid.bytes).zip(expected) {
        assert!(frame.iter().all(|&channel| channel == value));
    }
}

#[test]
fn padded_one_frame_stays_exact_at_rational_rates() {
    for (fps, frames) in [(24, 2), (25, 5)] {
        let grid = Grid::new(rgb(fps), frames).unwrap();
        let dir = tempdir().unwrap();
        fake_outputs(dir.path(), grid);
        let source = vec![17; grid.bytes * frames as usize];
        let mut output = Vec::new();
        stitch(
            grid,
            frames,
            frames,
            dir.path(),
            &mut source.as_slice(),
            &mut output,
            &AtomicBool::default(),
        )
        .unwrap();
        assert_eq!(output.len(), grid.bytes * grid.count(frames) as usize);
        assert!(output.iter().all(|&channel| channel == 17), "{fps} fps");
    }
}

#[test]
fn validates_all_pngs_including_discarded_anchors_and_context() {
    let grid = Grid::new(rgb(24), 4).unwrap();
    let dir = tempdir().unwrap();
    fake_outputs(dir.path(), grid);
    let source = vec![0; grid.bytes * 4];
    let read = || {
        stitch(
            grid,
            2,
            4,
            dir.path(),
            &mut source.as_slice(),
            &mut Vec::new(),
            &AtomicBool::default(),
        )
    };
    assert!(read().is_ok());
    let extra = dir.path().join("README.txt");
    fs::write(&extra, b"not a frame").unwrap();
    assert!(read().unwrap_err().contains("意外文件"));
    fs::remove_file(extra).unwrap();
    let anchor = dir.path().join(frame_name(1));
    fs::remove_file(&anchor).unwrap();
    assert!(read().unwrap_err().contains("帧数不符"));
    write_png(
        &anchor,
        RawSpec {
            width: 1,
            height: 1,
            ..grid.spec
        },
        &[0; 3],
    )
    .unwrap();
    assert!(read().unwrap_err().contains("不是预期尺寸"));
    fs::remove_file(&anchor).unwrap();
    write_png(&anchor, grid.spec, &vec![0; grid.bytes]).unwrap();
    let context = dir.path().join(frame_name(10));
    let mut truncated = fs::read(&context).unwrap();
    truncated.truncate(truncated.len() - 8);
    fs::write(context, truncated).unwrap();
    assert!(read().is_err());
}

fn package(dir: &Path) -> Runtime {
    fs::create_dir(dir.join(MODEL)).unwrap();
    for file in [
        EXE,
        "vcomp140.dll",
        "rife-v4.6/flownet.param",
        "rife-v4.6/flownet.bin",
    ] {
        fs::write(dir.join(file), b"fixture data; never executed").unwrap();
    }
    Runtime::from_dir(dir).unwrap()
}

#[test]
fn pinned_files_and_sidecar_determine_identity_and_argv() {
    let parent = tempdir().unwrap();
    let dir = parent.path().join("portable with spaces");
    fs::create_dir(&dir).unwrap();
    let runtime = package(&dir);
    assert!(Runtime::from_dir(Path::new("not-absolute")).is_err());
    let expected = format!("{:x}", Sha256::digest(b"fixture data; never executed"));
    assert_eq!(runtime.cache_identity().matches(&expected).count(), 4);
    let input = parent.path().join("in data");
    let output = parent.path().join("out data");
    let command = runtime.command(&input, &output, 12);
    let model = runtime.dir.join(MODEL);
    let expected: Vec<OsString> = [
        OsStr::new("-i"),
        input.as_os_str(),
        OsStr::new("-o"),
        output.as_os_str(),
        OsStr::new("-m"),
        model.as_os_str(),
        OsStr::new("-n"),
        OsStr::new("12"),
        OsStr::new("-f"),
        OsStr::new("%08d.png"),
        OsStr::new("-g"),
        OsStr::new("0"),
        OsStr::new("-j"),
        OsStr::new("1:1:1"),
    ]
    .into_iter()
    .map(OsStr::to_os_string)
    .collect();
    assert_eq!(command.get_program(), runtime.dir.join(EXE).as_os_str());
    assert_eq!(command.get_current_dir(), Some(runtime.dir.as_path()));
    assert!(command
        .get_args()
        .eq(expected.iter().map(OsString::as_os_str)));

    let dll = dir.join("vcomp140.dll");
    fs::write(&dll, b"changed dll").unwrap();
    assert_ne!(
        runtime.cache_identity(),
        Runtime::from_dir(&dir).unwrap().cache_identity()
    );
    assert!(hash_file(&dll, 1).is_err());
    fs::remove_file(&dll).unwrap();
    assert!(Runtime::from_dir(&dir).is_err());
    fs::create_dir(&dll).unwrap();
    assert!(Runtime::from_dir(&dir).is_err());
}

#[tokio::test]
async fn one_source_frame_is_held_and_published_without_launching() {
    let scratch = Arc::new(tempdir().unwrap());
    let runtime = package(scratch.path());
    let source = scratch.path().join("source.raw");
    let output = scratch.path().join("result.raw");
    let spec = rgb(15);
    let pixels = vec![17; spec.frame_bytes()];
    fs::write(&source, &pixels).unwrap();
    runtime
        .interpolate(&source, &output, spec, 1, &scratch)
        .await
        .unwrap();
    assert_eq!(fs::read(&output).unwrap(), pixels.repeat(4));
    let bad = scratch.path().join("bad.raw");
    assert!(runtime
        .interpolate(&source, &bad, spec, 2, &scratch)
        .await
        .is_err());
    assert!(!bad.exists());
    assert!(runtime
        .interpolate(&source, &output, spec, 1, &scratch)
        .await
        .is_err());
    assert_eq!(fs::read(output).unwrap(), pixels.repeat(4));
}

const CHILD_READY: &str = "RIFE_TEST_HELPER_READY_PATH";

#[test]
fn sleeping_subprocess_fixture() {
    if let Some(path) = std::env::var_os(CHILD_READY) {
        fs::write(path, b"ready").unwrap();
        thread::sleep(Duration::from_secs(30));
    }
}

#[tokio::test]
async fn live_subprocess_is_cancelled_before_scratch_release() {
    let scratch = Arc::new(tempdir().unwrap());
    let path = scratch.path().to_owned();
    let ready = path.join("ready");
    let scratch_lease = scratch.clone();
    let cancel = Cancel::default();
    let flag = cancel.0.clone();
    let module = module_path!().split_once("::").unwrap().1;
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .arg("--exact")
        .arg(format!("{module}::sleeping_subprocess_fixture"))
        .env(CHILD_READY, &ready);
    let child = tokio::task::spawn_blocking(move || {
        let _lease = scratch_lease;
        run_child(&mut command, &flag, Duration::from_secs(10))
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready.is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("subprocess did not reach its live marker");
    drop(scratch);
    assert!(path.is_dir());
    drop(cancel);
    let result = tokio::time::timeout(Duration::from_secs(5), child)
        .await
        .expect("live subprocess was not reaped")
        .unwrap()
        .unwrap_err();
    assert!(result.contains("已取消"), "{result}");
    assert!(!path.exists());
}

#[test]
fn diagnostics_stay_bounded_and_remember_early_failures() {
    let mut stderr = vec![b'x'; 4094];
    stderr.extend_from_slice(b"decode image 00000001.png failed\n");
    stderr.extend_from_slice(&[b'x'; 16384]);
    let (failed, tail) = diagnostics(stderr.as_slice()).unwrap();
    assert!(failed);
    assert_eq!(tail, vec![b'x'; 4096]);
    assert!(!diagnostics(&b"GPU 0 ready\n"[..]).unwrap().0);
}
