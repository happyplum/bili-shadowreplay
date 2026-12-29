//! Existing screenshot galleries remain available for choosing a cover image.
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

use crate::{state::State, state_type};
#[cfg(not(test))]
use tauri::State as TauriState;

pub(super) const SCREENSHOTS: &str = "screenshots";

pub(super) fn ensure_gallery(output: &Path) -> std::io::Result<PathBuf> {
    let dir = output.join(SCREENSHOTS);
    std::fs::create_dir_all(&dir)?;
    if !std::fs::symlink_metadata(&dir)?.is_dir() {
        return Err(std::io::Error::other("screenshots 不是普通目录"));
    }
    Ok(dir)
}

/// Keep both images when existing galleries merge during an output directory move.
pub(super) fn image_paths<'a>(dir: &'a Path, name: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    let (stem, ext) = name.rsplit_once('.').expect("validated PNG name");
    std::iter::once(dir.join(name)).chain((2..).map(move |n| dir.join(format!("{stem}_{n}.{ext}"))))
}

// A screenshot can be renamed in the material directory. Accept plain PNG
// filenames, not paths, and never follow links when listing or moving.
pub(super) fn gallery_name(name: &str) -> bool {
    !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
}

async fn gallery_exists(dir: &Path) -> Result<bool, String> {
    match tokio::fs::symlink_metadata(dir).await {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err("screenshots 不是普通目录".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

async fn gallery_dir(state: &State) -> PathBuf {
    Path::new(&state.config.read().await.output).join(SCREENSHOTS)
}

async fn list_gallery(dir: &Path) -> Result<Vec<String>, String> {
    if !gallery_exists(dir).await? {
        return Ok(Vec::new());
    }
    let mut files = tokio::fs::read_dir(dir).await.map_err(|e| e.to_string())?;
    let mut images = Vec::new();
    while let Some(file) = files.next_entry().await.map_err(|e| e.to_string())? {
        let Ok(name) = file.file_name().into_string() else {
            continue;
        };
        if !gallery_name(&name) {
            continue;
        }
        match tokio::fs::symlink_metadata(file.path()).await {
            Ok(meta) if meta.is_file() => images.push((meta.modified().ok(), name)),
            Ok(_) => (),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.to_string()),
        }
    }
    images.sort_unstable_by(|a, b| b.cmp(a));
    Ok(images.into_iter().map(|(_, name)| name).collect())
}

#[cfg_attr(not(test), tauri::command)]
pub async fn list_recording_screenshots(state: state_type!()) -> Result<Vec<String>, String> {
    list_gallery(&gallery_dir(&state).await).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn gallery_lists_only_png_files_in_its_directory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(SCREENSHOTS);
        assert!(list_gallery(&dir).await.unwrap().is_empty());
        std::fs::create_dir_all(dir.join("folder.png")).unwrap();
        std::fs::write(dir.join("测试.PNG"), b"test").unwrap();
        std::fs::write(dir.join("notes.txt"), b"keep").unwrap();
        let outside = root.path().join("outside.png");
        std::fs::write(&outside, b"outside").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, dir.join("link.png")).unwrap();
            let linked_dir = root.path().join("linked_dir");
            std::os::unix::fs::symlink(&dir, &linked_dir).unwrap();
            assert!(list_gallery(&linked_dir).await.is_err());
        }
        assert_eq!(list_gallery(&dir).await.unwrap(), ["测试.PNG"]);
        for invalid in [
            "../outside.png",
            "..\\outside.png",
            "notes.txt",
            ".hidden.png",
        ] {
            assert!(!gallery_name(invalid));
        }
        assert!(outside.exists() && dir.join("notes.txt").exists());
    }
}
