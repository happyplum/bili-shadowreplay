use super::*;

use std::{
    fs,
    io::Write,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

#[derive(Default)]
struct Collector {
    samples: Vec<i16>,
    finished: bool,
}

impl AudioSink for Collector {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        self.samples.extend_from_slice(samples);
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        self.finished = true;
        Ok(())
    }
}

fn pcm_wav(path: &Path, rate: u32, samples: &[i16]) {
    let bytes = (samples.len() * 2) as u32;
    let mut data = Vec::with_capacity(44 + bytes as usize);
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(36 + bytes).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16u32.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&rate.to_le_bytes());
    data.extend_from_slice(&(rate * 2).to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    data.extend_from_slice(&16u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&bytes.to_le_bytes());
    for sample in samples {
        data.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, data).unwrap();
}

async fn native(path: &Path, start: f64, duration: f64) -> AudioDecodeResult<Collector> {
    let result = decode_audio_timeline(
        path,
        AudioDecodeOptions {
            sample_rate: 16_000,
        },
        Some(AudioRange { start, duration }),
        Collector::default(),
    )
    .await
    .unwrap();
    assert_eq!(result.samples, result.sink.samples.len() as u64);
    assert!(result.sink.finished);
    result
}

#[tokio::test]
async fn pcm_ranges_preserve_exact_samples_zero_duration_and_eof_without_a_cli() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("精确 范围.wav");
    let samples: Vec<_> = (0..32_003)
        .map(|index| (index * 977) as u16 as i16)
        .collect();
    pcm_wav(&source, 16_000, &samples);
    let result = native(&source, 0.125, 0.777).await;
    assert!(result.has_audio);
    assert_eq!(
        &result.sink.samples,
        &samples[2_000..14_432],
        "PCM sample boundaries",
    );
    assert!(native(&source, 0.0, 0.0).await.sink.samples.is_empty());
    assert!(native(&source, 5.0, 0.5).await.sink.samples.is_empty());
}

#[tokio::test]
async fn missing_audio_and_invalid_ranges_are_distinct_without_a_cli() {
    let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/video/test.mp4");
    let result = native(&video, 0.0, 0.777).await;
    assert!(!result.has_audio);
    assert!(result.sink.samples.is_empty());
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("input.wav");
    pcm_wav(&source, 16_000, &[1; 100]);
    for (start, duration) in [
        (-1.0, 0.5),
        (f64::NAN, 0.5),
        (f64::INFINITY, 0.5),
        (0.0, -1.0),
        (0.0, f64::NAN),
        (0.0, f64::INFINITY),
        (f64::MAX, f64::MAX),
    ] {
        assert!(
            decode_audio_timeline(
                &source,
                AudioDecodeOptions {
                    sample_rate: 16_000,
                },
                Some(AudioRange { start, duration }),
                Collector::default(),
            )
            .await
            .is_err(),
            "accepted start={start}, duration={duration}"
        );
    }
}

#[tokio::test]
async fn cancelling_a_range_drops_unfinished_worker_output_without_a_cli() {
    struct GuardedSink {
        temporary: Option<tempfile::NamedTempFile>,
        started: Option<tokio::sync::oneshot::Sender<()>>,
        dropped: Option<tokio::sync::oneshot::Sender<()>>,
        finished: Arc<AtomicBool>,
    }
    impl AudioSink for GuardedSink {
        fn write(&mut self, samples: &[i16]) -> Result<(), String> {
            let Some(sample) = samples.first() else {
                return Ok(());
            };
            let bytes = sample.to_le_bytes();
            self.temporary
                .as_mut()
                .unwrap()
                .write_all(&bytes)
                .map_err(|error| error.to_string())?;
            if let Some(started) = self.started.take() {
                let _ = started.send(());
                std::thread::sleep(Duration::from_millis(200));
            }
            Ok(())
        }
        fn finish(&mut self) -> Result<(), String> {
            self.finished.store(true, Ordering::Release);
            Ok(())
        }
    }
    impl Drop for GuardedSink {
        fn drop(&mut self) {
            self.temporary.take();
            if let Some(dropped) = self.dropped.take() {
                let _ = dropped.send(());
            }
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("cancel.wav");
    pcm_wav(&source, 48_000, &vec![8_000; 144_000]);
    let temporary = tempfile::NamedTempFile::new_in(directory.path()).unwrap();
    let temporary_path = temporary.path().to_path_buf();
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
    let finished = Arc::new(AtomicBool::new(false));
    let sink = GuardedSink {
        temporary: Some(temporary),
        started: Some(started_tx),
        dropped: Some(dropped_tx),
        finished: finished.clone(),
    };
    let task = tokio::spawn(async move {
        decode_audio_timeline(
            &source,
            AudioDecodeOptions {
                sample_rate: 16_000,
            },
            Some(AudioRange {
                start: 0.0,
                duration: 2.5,
            }),
            sink,
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), started_rx)
        .await
        .unwrap()
        .unwrap();
    task.abort();
    assert!(matches!(task.await, Err(error) if error.is_cancelled()));
    tokio::time::timeout(Duration::from_secs(5), dropped_rx)
        .await
        .unwrap()
        .unwrap();
    assert!(!temporary_path.exists());
    assert!(!finished.load(Ordering::Acquire));
}
