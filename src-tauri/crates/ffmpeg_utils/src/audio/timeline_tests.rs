use super::file_test_helpers::{cli, has_cli};
use super::*;
use std::{fs, path::Path};

#[derive(Default)]
struct Samples(Vec<i16>);
impl AudioSink for Samples {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        self.0.extend_from_slice(samples);
        Ok(())
    }
}

#[test]
fn waveform_scan_skips_large_video_packets() {
    if !has_cli() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("large-frames.mp4");
    // Each video packet is larger than the demuxer's read-ahead buffer.
    cli(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=1280x720:r=4:d=4",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "1",
            "-qp",
            "0",
            "-c:a",
            "aac",
        ],
        &source,
    );
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut input = open_input(&source, cancelled.clone()).unwrap();
    let decoded = range::decode_range_sync(
        &mut input,
        8_000,
        0,
        i64::MAX,
        Samples::default(),
        cancelled,
    )
    .unwrap();
    assert!(decoded.samples.abs_diff(32_000) < 256);
    // SAFETY: the local MP4 input owns this AVIOContext until drop.
    let read = unsafe { (*(*input.as_ptr()).pb).bytes_read as u64 };
    let size = fs::metadata(source).unwrap().len();
    assert!(read < size / 2, "read {read} of {size} bytes");
}

pub(super) fn delayed_gapped_audio(path: &Path) {
    cli(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=s=64x64:r=30:d=4",
            "-f",
            "lavfi",
            "-i",
            "sine=sample_rate=44100:duration=3",
            "-filter_complex",
            "[1:a]asetpts=PTS+0.25/TB+gte(T\\,1)*0.4/TB[a]",
            "-map",
            "0:v",
            "-map",
            "[a]",
            "-c:v",
            "libx264",
            "-threads:v",
            "1",
            "-c:a",
            "aac",
        ],
        path,
    );
}

#[tokio::test]
async fn playback_pcm_retains_leading_delay_and_internal_gaps() {
    if !has_cli() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("delayed-gap.mp4");
    delayed_gapped_audio(&input);
    for range in [
        None,
        Some(AudioRange {
            start: 1.35,
            duration: 0.6,
        }),
    ] {
        let decoded = decode_audio_timeline(
            &input,
            AudioDecodeOptions {
                sample_rate: 16_000,
            },
            range,
            Samples::default(),
        )
        .await
        .unwrap();
        let oracle = directory.path().join("oracle.pcm");
        let mut args = vec!["-i".to_string(), input.to_str().unwrap().to_string()];
        if let Some(range) = range {
            args.splice(0..0, ["-ss".into(), range.start.to_string()]);
            args.extend(["-t".into(), range.duration.to_string()]);
        }
        args.extend(
            [
                "-vn",
                "-af",
                "aresample=16000:async=1:min_hard_comp=0.001:first_pts=0",
                "-ac",
                "1",
                "-ar",
                "16000",
                "-f",
                "s16le",
            ]
            .map(str::to_string),
        );
        cli(
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
            &oracle,
        );
        let actual: Vec<u8> = decoded
            .sink
            .0
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let expected = fs::read(oracle).unwrap();
        assert!(
            actual == expected,
            "range={range:?}: lengths {} vs {}, first differing byte {:?}",
            actual.len(),
            expected.len(),
            actual.iter().zip(&expected).position(|(a, b)| a != b)
        );
        if range.is_none() {
            assert!(decoded.sink.0[..1600].iter().all(|sample| *sample == 0));
            assert!(decoded.sink.0[23_200..24_800]
                .iter()
                .all(|sample| *sample == 0));
            assert!((decoded.samples as f64 / 16_000.0 - 3.65).abs() < 0.03);
        }
    }
}
