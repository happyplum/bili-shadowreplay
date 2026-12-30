//! Managed material files, covers and cached waveform peaks. Legacy
//! sidecars still move and are deleted with their parent material.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use ffmpeg_utils::{decode_audio_timeline, AudioDecodeOptions, AudioSink};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

static OUTPUT_OPERATIONS: LazyLock<Arc<RwLock<()>>> = LazyLock::new(|| Arc::new(RwLock::new(())));

/// Acquire before reading the configured output path and keep through the last
/// write. A directory switch must not snapshot a partially published material.
pub(crate) async fn output_operation() -> Arc<OwnedRwLockReadGuard<()>> {
    Arc::new(OUTPUT_OPERATIONS.clone().read_owned().await)
}

pub(crate) async fn output_change() -> OwnedRwLockWriteGuard<()> {
    OUTPUT_OPERATIONS.clone().write_owned().await
}

/// Opaque, URL-safe names let the local media server serve selected files only.
pub(crate) const REFERENCE_PREFIX: &str = "ref-";

/// Waveform resolution of [`Peaks`].
pub const PEAKS_PER_SECOND: u32 = 50;
const PEAKS_SAMPLE_RATE: u32 = 8000;
const PEAKS_VERSION: u32 = 2;

pub fn peaks_path(video: &Path) -> PathBuf {
    video.with_extension("peaks.json")
}

/// Sidecar files to remove together with the material, including legacy Opus samples.
pub fn sidecar_paths(video: &Path) -> Vec<PathBuf> {
    vec![
        video.with_extension("srt"),
        video.with_extension("wav"),
        video.with_extension("mp3"),
        video.with_extension("opus"),
        video.with_extension("danmu.json"),
        peaks_path(video),
    ]
}

/// Naming and relocation also account for conventional covers and legacy ASS
/// exports. Deletion uses the recorded cover and must not assume ownership.
pub fn all_sidecar_paths(video: &Path) -> impl Iterator<Item = PathBuf> {
    sidecar_paths(video)
        .into_iter()
        .chain([video.with_extension("jpg"), video.with_extension("ass")])
}

/// Stage beside the destination so readers never see a partial sidecar.
/// Only the awaiting caller may publish, while it still holds the output lease.
pub(crate) async fn write_sidecar(path: &Path, content: Vec<u8>) -> io::Result<()> {
    let target = path.to_owned();
    let pending = tokio::task::spawn_blocking(move || {
        let parent = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let mut pending = match target.symlink_metadata() {
            Ok(meta) if !meta.is_file() || meta.permissions().readonly() => {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(meta) => {
                let pending = tempfile::NamedTempFile::new_in(parent)?;
                pending.as_file().set_permissions(meta.permissions())?;
                pending
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Match ordinary file creation, including the process umask.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    tempfile::Builder::new()
                        .permissions(std::fs::Permissions::from_mode(0o666))
                        .tempfile_in(parent)?
                }
                #[cfg(not(unix))]
                tempfile::NamedTempFile::new_in(parent)?
            }
            Err(e) => return Err(e),
        };
        pending.write_all(&content)?;
        pending.as_file().sync_all()?;
        Ok(pending)
    })
    .await
    .map_err(io::Error::other)??;
    #[cfg(windows)]
    {
        // tempfile 3.20 uses MoveFileExW, which cannot replace a file still
        // open by a preview reader. Rust's rename supports shared readers.
        // keep clears FILE_ATTRIBUTE_TEMPORARY and hands cleanup to us.
        let source = pending.into_temp_path().keep()?;
        if let Err(error) = std::fs::rename(&source, path) {
            let _ = std::fs::remove_file(source);
            return Err(error);
        }
    }
    #[cfg(not(windows))]
    pending.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Peak amplitude (0-255) of each 1/[`PEAKS_PER_SECOND`] s of audio.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Peaks {
    pub version: u32,
    pub rate: u32,
    pub peaks: Vec<u8>,
}

/// Cache in the library, even when the source lives elsewhere.
pub async fn peaks(video: &Path, cache: &Path) -> Result<Peaks, String> {
    if let Ok(content) = tokio::fs::read(cache).await {
        if let Ok(peaks) = serde_json::from_slice::<Peaks>(&content) {
            if peaks.version == PEAKS_VERSION && peaks.rate == PEAKS_PER_SECOND {
                return Ok(peaks);
            }
        }
    }
    let peaks = compute_peaks(video).await?;
    if let Ok(content) = serde_json::to_vec(&peaks) {
        if let Err(e) = write_sidecar(cache, content).await {
            log::warn!("Failed to cache waveform peaks {}: {e}", cache.display());
        }
    }
    Ok(peaks)
}

#[derive(Default)]
struct PeakSink {
    peaks: Vec<u8>,
    current: u16,
    samples: usize,
}

impl PeakSink {
    fn flush_window(&mut self) {
        self.peaks
            .push((u32::from(self.current) * 255 / 32768) as u8);
        self.current = 0;
        self.samples = 0;
    }
}

impl AudioSink for PeakSink {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        let window = (PEAKS_SAMPLE_RATE / PEAKS_PER_SECOND) as usize;
        for &sample in samples {
            self.current = self.current.max(sample.unsigned_abs());
            self.samples += 1;
            if self.samples == window {
                self.flush_window();
            }
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        if self.samples > 0 {
            self.flush_window();
        }
        Ok(())
    }
}

async fn compute_peaks(video: &Path) -> Result<Peaks, String> {
    let decoded = decode_audio_timeline(
        video,
        AudioDecodeOptions {
            sample_rate: PEAKS_SAMPLE_RATE,
        },
        None,
        PeakSink::default(),
    )
    .await?;
    Ok(Peaks {
        version: PEAKS_VERSION,
        rate: PEAKS_PER_SECOND,
        peaks: decoded.sink.peaks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ffmpeg_utils::ffmpeg_command;

    #[test]
    fn material_moves_include_legacy_sidecars_but_deletion_uses_the_recorded_cover() {
        let video = Path::new("clip.mp4");
        let all = all_sidecar_paths(video).collect::<Vec<_>>();
        for suffix in [
            "jpg",
            "ass",
            "srt",
            "peaks.json",
            "danmu.json",
            "wav",
            "mp3",
            "opus",
        ] {
            assert!(all.contains(&video.with_extension(suffix)));
        }
        let deleted = sidecar_paths(video);
        assert!(!deleted.contains(&video.with_extension("jpg")));
        assert!(!deleted.contains(&video.with_extension("ass")));
        assert!(deleted.contains(&peaks_path(video)));
    }

    #[tokio::test]
    async fn native_peaks_keep_full_scale_partial_windows_and_cached_results() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("peaks.wav");
        let mut writer = hound::WavWriter::create(
            &source,
            hound::WavSpec {
                channels: 1,
                sample_rate: PEAKS_SAMPLE_RATE,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for sample in std::iter::repeat_n(i16::MIN, 160)
            .chain(std::iter::repeat_n(16_384, 160))
            .chain(std::iter::repeat_n(8_192, 7))
        {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();

        let range = ffmpeg_utils::decode_local_audio_timeline(
            &source,
            AudioDecodeOptions {
                sample_rate: PEAKS_SAMPLE_RATE,
            },
            ffmpeg_utils::AudioRange {
                start: 0.02,
                duration: 0.02,
            },
            PeakSink::default(),
        )
        .await
        .unwrap();
        assert_eq!(range.sink.peaks, [127]);
        assert!(!peaks_path(&source).exists());
        std::fs::write(peaks_path(&source), "stale").unwrap();
        let previous = std::fs::File::open(peaks_path(&source)).unwrap();
        let computed = peaks(&source, &peaks_path(&source)).await.unwrap();
        assert_eq!(io::read_to_string(previous).unwrap(), "stale");
        assert_eq!(computed.rate, 50);
        assert_eq!(computed.peaks, [255, 127, 63]);
        assert!(peaks_path(&source).is_file());
        std::fs::remove_file(&source).unwrap();
        assert_eq!(
            peaks(&source, &peaks_path(&source)).await.unwrap().peaks,
            computed.peaks
        );
    }

    #[tokio::test]
    async fn native_peaks_without_an_audio_track_are_empty() {
        let silent = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4");
        assert!(compute_peaks(&silent).await.unwrap().peaks.is_empty());
    }

    async fn run_ffmpeg(args: &[&str], output: &Path) {
        let result = ffmpeg_command()
            .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(args)
            .arg("-y")
            .arg(output)
            .output()
            .await
            .unwrap();
        assert!(result.status.success());
    }

    #[tokio::test]
    #[ignore = "requires FFmpeg"]
    async fn ffmpeg_peaks_are_cached_and_silent_videos_are_flat() {
        let directory = tempfile::tempdir().unwrap();
        let tone = directory.path().join("tone.mp4");
        run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=64x64:r=10:d=2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-c:a",
                "aac",
                "-shortest",
            ],
            &tone,
        )
        .await;
        let first = peaks(&tone, &peaks_path(&tone)).await.unwrap();
        assert!(
            (first.peaks.len() as i64 - 100).abs() <= 3,
            "{}",
            first.peaks.len()
        );
        assert!(first.peaks[50] > 0);
        assert!(peaks_path(&tone).exists());
        assert_eq!(
            peaks(&tone, &peaks_path(&tone)).await.unwrap().peaks,
            first.peaks
        );

        let silent = directory.path().join("silent.mp4");
        run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=64x64:r=10:d=1",
                "-c:v",
                "libx264",
            ],
            &silent,
        )
        .await;
        assert!(peaks(&silent, &peaks_path(&silent))
            .await
            .unwrap()
            .peaks
            .is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sidecar_replacement_preserves_modes_and_leaves_links_alone() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        let video = directory.path().join("clip.mp4");
        let path = peaks_path(&video);
        let other = directory.path().join("other.json");
        std::fs::write(&other, "untouched").unwrap();
        symlink(&other, &path).unwrap();
        assert!(write_sidecar(&path, Vec::new()).await.is_err());
        assert!(path.is_symlink());
        assert_eq!(std::fs::read(&other).unwrap(), b"untouched");

        std::fs::remove_file(&path).unwrap();
        write_sidecar(&path, Vec::new()).await.unwrap();
        let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), mode(&other));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660)).unwrap();
        write_sidecar(&path, Vec::new()).await.unwrap();
        assert_eq!(mode(&path), 0o660);
    }

    #[tokio::test]
    async fn blocked_waveform_cache_does_not_prevent_waveform_computation() {
        let directory = tempfile::tempdir().unwrap();
        let video = directory.path().join("clip.mp4");
        let silent = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4");
        std::fs::copy(silent, &video).unwrap();
        std::fs::create_dir(peaks_path(&video)).unwrap();
        assert!(peaks(&video, &peaks_path(&video))
            .await
            .unwrap()
            .peaks
            .is_empty());
        assert!(peaks_path(&video).is_dir());
        assert_eq!(directory.path().read_dir().unwrap().count(), 2);
    }
}
