//! Export only a saved project to a session-owned location. No path, asset
//! or timeline supplied by a tool caller may reach the local decoder.
use super::*;

/// Like output migration, allow a configured root alias but no links below it.
fn check_file(output: &Path, path: &Path) -> Result<(), String> {
    let relative = path
        .strip_prefix(output)
        .map_err(|_| "文件不在素材目录内")?;
    output_subdir(output, relative.parent().unwrap_or(Path::new("")), false)
        .map_err(|e| format!("无法访问素材目录: {e}"))?;
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(format!(
            "找不到普通文件 {}，请检查素材目录",
            relative.display()
        ));
    }
    Ok(())
}

pub(crate) fn local_path(output: &Path, key: &str) -> Result<PathBuf, String> {
    crate::safe_path::validate_key(key).map_err(|_| "素材文件路径无效")?;
    let path = output.join(key);
    check_file(output, &path)?;
    Ok(path)
}

/// Only an imported material record can grant access outside the library.
/// Paths from MCP tool arguments still have to pass `local_path`.
pub(crate) fn checked_material_path(output: &Path, material: &VideoRow) -> Result<PathBuf, String> {
    if !material.is_external() {
        return local_path(output, &material.file);
    }
    let path = material.source_path(output);
    if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(format!(
            "找不到素材「{}」的原文件，请检查文件位置",
            material_title(material)
        ));
    }
    Ok(path)
}

async fn probe(output: &Path, material: &VideoRow) -> Result<ffmpeg_utils::MediaProbe, String> {
    let path = checked_material_path(output, material)?;
    ffmpeg_utils::probe_local_media_details(&path)
        .await
        .map_err(|e| {
            format!(
                "无法读取本地素材 {}，请检查文件或从编辑器导出: {e}",
                material_title(material)
            )
        })
}

pub(super) fn check_structure(timeline: &Timeline) -> Result<(), String> {
    let anchors: HashSet<_> = timeline.clips.iter().map(|c| &c.id).collect();
    if anchors.len() != timeline.clips.len() {
        return Err("片段编号重复，请在编辑器检查时间轴".into());
    }
    // Reject impossible lengths before space estimates and frame counts.
    if timeline.duration() > u32::MAX as f64 {
        return Err("切片时长超出范围，请在编辑器检查时间轴".into());
    }
    Ok(())
}

pub(crate) async fn export_saved_project(state: &State, id: i64) -> Result<ExportStarted, String> {
    let _operation = crate::material::output_operation().await;
    let project = state
        .db
        .get_project(id)
        .await
        .map_err(|_| format!("Project {id} not found"))?;
    let timeline = Timeline::parse(&project.timeline)?;
    check_structure(&timeline)?;
    let output = output_dir(state).await;
    let mut materials = HashMap::new();
    for id in timeline.material_ids() {
        let mut material = state
            .db
            .get_video(id)
            .await
            .map_err(|_| format!("素材 {id} 不存在"))?;
        let source = probe(&output, &material).await?;
        let metadata = &source.metadata;
        if metadata.width == 0 || metadata.height == 0 {
            return Err(format!("素材 {id} 没有可用的视频画面"));
        }
        if source.playback_duration() > 0. {
            material.duration = source.playback_duration();
        }
        materials.insert(id, material);
    }
    validate_timeline(&timeline, &materials)?;
    let task_id = uuid::Uuid::new_v4().to_string();
    let path = state
        .temp_storage
        .root()
        .join(managed_export_dir(id))
        .join(format!("{task_id}.mp4"));
    let (task, _) = queue_export(
        state,
        &task_id,
        project.into(),
        timeline,
        &materials,
        ExportTarget::Managed(path.clone()),
    )
    .await?;
    Ok(ExportStarted {
        task,
        path: path.to_string_lossy().into_owned(),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn reject_linked_files_and_directories() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("clips");
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("clip.mp4"), b"video").unwrap();
        symlink(outside.path(), &dir).unwrap();
        assert!(local_path(root.path(), "clips/clip.mp4").is_err());
        std::fs::remove_file(&dir).unwrap();
        std::fs::create_dir(&dir).unwrap();
        symlink(outside.path().join("clip.mp4"), dir.join("clip.mp4")).unwrap();
        assert!(local_path(root.path(), "clips/clip.mp4").is_err());
    }
}
