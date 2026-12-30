//! Copy output assets before publishing a directory change. A filename in the
//! output root alone is never evidence that BSR owns a video.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

use super::sticker;
use crate::database::Database;

#[derive(Default)]
struct OutputManifest {
    // Include absent waveforms so a clip never inherits a stale cache.
    files: BTreeSet<PathBuf>,
}

impl OutputManifest {
    fn add(&mut self, key: &str) -> io::Result<()> {
        if !key.is_empty() {
            crate::safe_path::validate_key(key)?;
            self.files.insert(PathBuf::from(key));
        }
        Ok(())
    }

    fn video(&mut self, file: &str, cover: &str, external: bool) -> io::Result<()> {
        crate::safe_path::validate_key(file)?;
        self.add(cover)?;
        self.files
            .insert(crate::material::peaks_path(Path::new(file)));
        if !external {
            self.files.insert(PathBuf::from(file));
        }
        Ok(())
    }

    async fn load(db: &Database, upload_covers: &[String]) -> Result<Self, String> {
        let mut manifest = Self::default();
        for video in db.get_all_videos().await? {
            manifest
                .video(&video.file, &video.cover, video.is_external())
                .map_err(|e| e.to_string())?;
        }
        for cover in upload_covers {
            manifest.add(cover).map_err(|e| e.to_string())?;
        }
        Ok(manifest)
    }

    fn collect_stickers(&mut self, root: &Path) -> io::Result<()> {
        let dir = Path::new(sticker::STICKER_DIR);
        let path = root.join(dir);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        }
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_str().is_some_and(sticker::is_sticker_name) && entry.file_type()?.is_file() {
                self.files.insert(dir.join(name));
            }
        }
        Ok(())
    }
}

/// The configured root may itself be an alias. Below it, never follow links
/// when reading, creating directories, or cleaning up a file.
fn check_directory(root: &Path, relative: &Path) -> io::Result<()> {
    let mut path = root.to_owned();
    for part in relative {
        path.push(part);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Err(material_conflict(&path)),
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn material_conflict(target: &Path) -> io::Error {
    io::Error::new(
        ErrorKind::AlreadyExists,
        format!("素材路径冲突：{}", target.display()),
    )
}

fn is_regular_file(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(material_conflict(path)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// An earlier attempt may have published the complete file and stopped before
/// saving the config. Size alone is not enough to distinguish a collision.
fn identical(source: &Path, target: &Path) -> io::Result<bool> {
    let mut a = fs::File::open(source)?;
    let mut b = fs::File::open(target)?;
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let mut left = vec![0; 64 * 1024];
    let mut right = vec![0; left.len()];
    loop {
        let n = a.read(&mut left)?;
        if n == 0 {
            return Ok(b.read(&mut right)? == 0);
        }
        b.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
    }
}

fn remove_if_identical(remove: &Path, keep: &Path) -> io::Result<()> {
    if !is_regular_file(remove)? || !is_regular_file(keep)? || !identical(remove, keep)? {
        return Err(io::Error::other("迁移文件已更改"));
    }
    fs::remove_file(remove)
}

struct StagedFile {
    source: PathBuf,
    target: PathBuf,
    created: bool,
}

pub(super) struct PendingMigration {
    source: PathBuf,
    target: PathBuf,
    copies: Vec<StagedFile>,
}

impl PendingMigration {
    fn stage(&mut self, source: PathBuf, target: PathBuf, reuse: bool) -> io::Result<()> {
        if !reuse {
            let parent = target.parent().expect("planned target parent");
            fs::create_dir_all(parent)?;
            let temporary = tempfile::NamedTempFile::new_in(parent)?;
            fs::copy(&source, temporary.path())?;
            temporary.as_file().sync_all()?;
            temporary
                .persist_noclobber(&target)
                .map_err(|error| error.error)?;
        }
        self.copies.push(StagedFile {
            source,
            target,
            created: !reuse,
        });
        Ok(())
    }

    // On failure, clean up only copies this attempt actually created. On
    // success, remove originals only if the published bytes are still intact.
    fn cleanup(&mut self, published: bool) {
        for copy in self.copies.drain(..) {
            if !published && !copy.created {
                continue;
            }
            let (remove, keep) = if published {
                (&copy.source, &copy.target)
            } else {
                (&copy.target, &copy.source)
            };
            let result = (|| {
                for (root, file) in [(&self.source, &copy.source), (&self.target, &copy.target)] {
                    let relative = file.strip_prefix(root).expect("planned path");
                    check_directory(root, relative.parent().expect("planned parent"))?;
                }
                remove_if_identical(remove, keep)
            })();
            if let Err(error) = result {
                log::warn!("保留迁移文件 {}: {error}", remove.display());
            }
        }
    }

    pub(super) fn finish(mut self, published: bool) -> usize {
        let count = self.copies.len();
        self.cleanup(published);
        count
    }
}

impl Drop for PendingMigration {
    fn drop(&mut self) {
        self.cleanup(false);
    }
}

fn run_plan(
    mut manifest: OutputManifest,
    source: &Path,
    target: &Path,
) -> io::Result<PendingMigration> {
    let mut pending = PendingMigration {
        source: source.to_owned(),
        target: target.to_owned(),
        copies: Vec::new(),
    };
    manifest.collect_stickers(source)?;
    // Preflight the full namespace before copying potentially large files.
    let mut files = Vec::new();
    for key in manifest.files {
        let parent = key.parent().expect("validated relative file");
        check_directory(source, parent)?;
        check_directory(target, parent)?;
        let from = source.join(&key);
        let to = target.join(&key);
        let exists = is_regular_file(&from)?;
        let reuse = is_regular_file(&to)?;
        if reuse && (!exists || !identical(&from, &to)?) {
            return Err(material_conflict(&to));
        }
        if exists {
            files.push((from, to, reuse));
        }
    }
    for (from, to, reuse) in files {
        pending.stage(from, to, reuse)?;
    }

    Ok(pending)
}

pub(super) async fn prepare_output(
    db: &Database,
    upload_covers: &[String],
    source: &Path,
    target: &Path,
) -> Result<PendingMigration, String> {
    let manifest = OutputManifest::load(db, upload_covers).await?;
    let source = source.to_owned();
    let target = target.to_owned();
    tokio::task::spawn_blocking(move || run_plan(manifest, &source, &target))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write(root: &Path, key: &str, bytes: &[u8]) -> PathBuf {
        let path = root.join(key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    fn manifest() -> OutputManifest {
        let mut manifest = OutputManifest::default();
        manifest
            .video("直播.01.mkv", "thumbnail.png", false)
            .unwrap();
        manifest
    }

    #[test]
    fn only_managed_files_recorded_covers_and_waveforms_move() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let owned = [
            "直播.01.mkv",
            "直播.01.peaks.json",
            "thumbnail.png",
            "cover_stickers/123-aa.png",
        ];
        let unrelated = [
            "vacation.mp4",
            "vacation.jpg",
            "直播.01.jpg",
            "直播.01.srt",
            "直播.01.tmp.mp4",
            "直播.01.json",
            "直播.02.peaks.json",
            "cover_stickers/notes.png",
            "cover_stickers/456-ab.png/nested.png",
            "other/frame.png",
        ];
        for key in owned.iter().chain(&unrelated) {
            write(src.path(), key, key.as_bytes());
        }
        let pending = run_plan(manifest(), src.path(), dst.path()).unwrap();
        for key in owned {
            assert_eq!(fs::read(src.path().join(key)).unwrap(), key.as_bytes());
            assert_eq!(fs::read(dst.path().join(key)).unwrap(), key.as_bytes());
        }
        assert_eq!(pending.finish(true), owned.len());
        for key in owned {
            assert!(!src.path().join(key).exists());
        }
        for key in unrelated {
            assert!(src.path().join(key).is_file());
            assert!(!dst.path().join(key).exists());
        }
    }

    #[test]
    fn rejects_different_bytes_and_orphan_waveforms_before_copying() {
        for key in [
            "直播.01.mkv",
            "thumbnail.png",
            "直播.01.peaks.json",
            "cover_stickers/123-aa.png",
            "uploads/7/cover.jpg",
        ] {
            let src = tempdir().unwrap();
            let dst = tempdir().unwrap();
            let mut plan = manifest();
            plan.add("uploads/7/cover.jpg").unwrap();
            // No source waveform: the material must not inherit a stale cache.
            for name in [
                "直播.01.mkv",
                "thumbnail.png",
                "cover_stickers/123-aa.png",
                "uploads/7/cover.jpg",
            ] {
                write(src.path(), name, b"mine");
            }
            let existing = write(dst.path(), key, b"keep");
            let error = run_plan(plan, src.path(), dst.path()).err().unwrap();
            assert_eq!(error.kind(), ErrorKind::AlreadyExists);
            assert_eq!(fs::read(existing).unwrap(), b"keep");
            assert_eq!(fs::read_dir(dst.path()).unwrap().count(), 1);
            assert_eq!(fs::read(src.path().join("直播.01.mkv")).unwrap(), b"mine");
        }
    }

    #[test]
    fn rollback_removes_only_new_copies_and_retry_reuses_complete_files() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let clip = write(src.path(), "直播.01.mkv", b"video");
        let sidecar = write(src.path(), "直播.01.peaks.json", b"waveform");
        let image = write(src.path(), "cover_stickers/123-aa.png", b"image");
        // A process stopped between publishing the video and its sidecar.
        let reused = write(dst.path(), "直播.01.mkv", b"video");
        let pending = run_plan(manifest(), src.path(), dst.path()).unwrap();
        assert_eq!(pending.finish(false), 3);
        assert!(clip.is_file() && sidecar.is_file() && image.is_file());
        assert!(reused.is_file());
        assert!(!dst.path().join("cover_stickers/123-aa.png").exists());
        assert!(!dst.path().join("直播.01.peaks.json").exists());

        let pending = run_plan(manifest(), src.path(), dst.path()).unwrap();
        assert!(clip.is_file() && sidecar.is_file() && image.is_file());
        assert_eq!(pending.finish(true), 3);
        assert!(!clip.exists() && !sidecar.exists() && !image.exists());
        assert_eq!(
            fs::read(dst.path().join("cover_stickers/123-aa.png")).unwrap(),
            b"image"
        );
    }

    #[test]
    fn cleanup_preserves_changed_files_on_either_side() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let clip = write(src.path(), "直播.01.mkv", b"video");
        let pending = run_plan(manifest(), src.path(), dst.path()).unwrap();
        let changed = write(dst.path(), "直播.01.mkv", b"other");
        drop(pending);
        assert_eq!(fs::read(&changed).unwrap(), b"other");
        fs::remove_file(changed).unwrap();
        let pending = run_plan(manifest(), src.path(), dst.path()).unwrap();
        fs::write(&clip, b"newer").unwrap();
        pending.finish(true);
        assert_eq!(fs::read(clip).unwrap(), b"newer");
    }

    #[test]
    fn manifest_rejects_unsafe_keys() {
        for path in [
            "../personal.mp4",
            "/personal.mp4",
            "uploads/../../cover.jpg",
            "C:\\x",
        ] {
            assert!(manifest().add(path).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn never_follow_linked_assets_directories_or_stickers() {
        use std::os::unix::fs::symlink;
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let other = tempdir().unwrap();
        let private = write(other.path(), "7/cover.jpg", b"private");
        let mut plan = manifest();
        plan.add("uploads/7/cover.jpg").unwrap();
        symlink(other.path(), src.path().join("uploads")).unwrap();
        assert!(run_plan(plan, src.path(), dst.path()).is_err());
        symlink(&private, dst.path().join("直播.01.mkv")).unwrap();
        assert!(run_plan(manifest(), src.path(), dst.path()).is_err());
        fs::remove_file(dst.path().join("直播.01.mkv")).unwrap();
        let image = write(src.path(), "cover_stickers/123-aa.png", b"image");
        symlink(&private, src.path().join("cover_stickers/123-bb.png")).unwrap();
        symlink(other.path(), dst.path().join("cover_stickers")).unwrap();
        assert!(run_plan(manifest(), src.path(), dst.path()).is_err());
        assert!(image.exists() && !other.path().join("123-aa.png").exists());
        fs::remove_file(dst.path().join("cover_stickers")).unwrap();
        run_plan(manifest(), src.path(), dst.path())
            .unwrap()
            .finish(true);
        assert!(!dst.path().join("cover_stickers/123-bb.png").exists());
        assert_eq!(fs::read(private).unwrap(), b"private");
    }

    #[tokio::test]
    async fn switching_output_waits_for_material_publication() {
        let root = tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let operation = crate::material::output_operation().await;
        write(root.path(), "output/live.mp4", b"video");
        let next = root.path().join("next");
        let switch = crate::handlers::config::set_output_path_inner(
            state.clone(),
            next.to_string_lossy().into_owned(),
        );
        tokio::pin!(switch);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(30), &mut switch)
                .await
                .is_err()
        );
        write(root.path(), "output/live.peaks.json", b"waveform");
        write(root.path(), "output/live.jpg", b"image");
        state
            .db
            .add_video(&crate::database::video::VideoRow {
                id: 0,
                title: "clip".into(),
                file: "live.mp4".into(),
                external_path: String::new(),
                cover: "live.jpg".into(),
                note: String::new(),
                duration: 1.5,
                size: 5,
                status: 1,
                bvid: String::new(),
                created_at: String::new(),
            })
            .await
            .unwrap();
        drop(operation);
        switch.await.unwrap();
        assert_eq!(fs::read(next.join("live.mp4")).unwrap(), b"video");
        assert_eq!(fs::read(next.join("live.peaks.json")).unwrap(), b"waveform");
        assert_eq!(fs::read(next.join("live.jpg")).unwrap(), b"image");
        assert!(!root.path().join("output/live.jpg").exists());
    }
}
