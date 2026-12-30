//! Commands for materials (素材) and projects (切片).

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::oneshot;

use crate::database::project::ProjectRow;
use crate::database::task::TaskRow;
use crate::database::upload::UploadRow;
use crate::database::video::VideoRow;
use crate::database::Database;
use crate::ffmpeg::hwaccel;
use crate::ffmpeg::project::{
    file_identity, limit_segment_caches, output_fps, project_frame_rate,
    render_project_with_resources, ProjectRender, RenderClip,
};
use crate::ffmpeg::runner::TempArtifact;
use crate::handlers::utils::{
    decode_cover, output_disk_info, output_subdir, remove_regular_file, DiskInfo,
};
use crate::handlers::video::{ensure_material_duration, notify_materials_created};
use crate::material::Peaks;
use crate::progress::progress_reporter::{ProgressReporter, ProgressReporterTrait};
use crate::project::{
    MaterialClipRange, ProjectExportRange, RenderSettings, Timeline, TimelineClip,
};
use crate::state::State;
use crate::state_type;

#[cfg(not(test))]
use tauri::State as TauriState;

mod materials;
mod quick_cut;

/// Directory of a project's own files, relative to the output directory.
fn project_dir(id: i64) -> String {
    format!("projects/{id}")
}

/// Session-private files created for exports requested over MCP.
fn managed_export_dir(id: i64) -> String {
    format!("exports/{id}")
}

/// Where projects' rendered segments are kept, in the cache.
const SEGMENT_CACHES: &str = "project_segments";

/// Where a project's rendered segments are kept, in the cache.
fn segment_cache_dir(id: i64) -> String {
    format!("{SEGMENT_CACHES}/{id}")
}

/// The most the segment caches of all projects may take together; the least
/// recently used go first.
const SEGMENT_CACHE_LIMIT: u64 = 10 * 1024 * 1024 * 1024;

/// A project with what the lists and the editor show about it.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectView {
    #[serde(flatten)]
    pub project: ProjectRow,
    pub duration: f64,
    pub clip_count: usize,
    /// Cover to show, relative to the output directory: the project's own or
    /// the first material's thumbnail.
    pub display_cover: String,
    /// A project upload always renders the saved cut and output settings.
    pub needs_render: bool,
    /// Preserve incompatible projects in the list without offering to edit them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectBrief {
    pub id: i64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportStarted {
    pub task: TaskRow,
    /// The file being written.
    pub path: String,
}

async fn output_dir(state: &State) -> PathBuf {
    PathBuf::from(&state.config.read().await.output)
}

fn material_duration(video: &VideoRow) -> f64 {
    if video.duration > 0.0 {
        video.duration
    } else {
        video.length as f64
    }
}

/// Load the available rows without probing files or updating durations.
pub(super) async fn load_materials(state: &State, ids: &[i64]) -> Vec<VideoRow> {
    match state.db.project_videos(ids).await {
        Ok(videos) => videos,
        Err(_) => {
            // Keep best-effort lookup if a single legacy row cannot be decoded.
            let mut videos = Vec::new();
            for &id in ids {
                if let Ok(video) = state.db.get_video(id).await {
                    videos.push(video);
                }
            }
            videos
        }
    }
}

async fn materials_by_id(state: &State, ids: &[i64]) -> Result<HashMap<i64, VideoRow>, String> {
    let videos = load_materials(state, ids).await;
    let mut materials = HashMap::with_capacity(videos.len());
    for video in videos {
        materials.insert(video.id, ensure_material_duration(state, video).await);
    }
    Ok(materials)
}

fn validate_timeline(
    timeline: &Timeline,
    materials: &HashMap<i64, VideoRow>,
) -> Result<(), String> {
    timeline.validate(|id| materials.get(&id).map(material_duration))
}

pub(super) fn project_view(
    project: ProjectRow,
    timeline: &Timeline,
    materials: &HashMap<i64, VideoRow>,
) -> ProjectView {
    let first_cover = timeline
        .clips
        .first()
        .and_then(|clip| materials.get(&clip.material_id))
        .map(|material| material.cover.as_str());
    project_summary(project, timeline, first_cover)
}

fn project_summary(
    project: ProjectRow,
    timeline: &Timeline,
    first_cover: Option<&str>,
) -> ProjectView {
    ProjectView {
        needs_render: true,
        unavailable_reason: None,
        duration: timeline.duration(),
        clip_count: timeline.clips.len(),
        display_cover: project_cover(&project, first_cover),
        project,
    }
}

fn project_cover(project: &ProjectRow, first_cover: Option<&str>) -> String {
    if project.cover.is_empty() {
        first_cover.unwrap_or_default().to_owned()
    } else {
        project.cover.clone()
    }
}

pub(super) async fn project_view_assets(
    state: &State,
    project: &ProjectRow,
) -> Result<(Timeline, HashMap<i64, VideoRow>), String> {
    let timeline = Timeline::parse(&project.timeline)?;
    let materials = materials_by_id(state, &timeline.material_ids()).await?;
    Ok((timeline, materials))
}

async fn single_project_view(state: &State, project: ProjectRow) -> Result<ProjectView, String> {
    let (timeline, materials) = project_view_assets(state, &project).await?;
    Ok(project_view(project, &timeline, &materials))
}

#[cfg_attr(not(test), tauri::command)]
pub async fn get_projects(state: state_type!()) -> Result<Vec<ProjectView>, String> {
    let projects = state.db.get_projects().await?;
    // Keep only the list positions needing each thumbnail, not all decoded
    // timelines or every video in the library.
    let mut pending = HashMap::<i64, Vec<usize>>::new();
    let mut views = Vec::with_capacity(projects.len());
    for (index, project) in projects.into_iter().enumerate() {
        let timeline = match Timeline::parse(&project.timeline) {
            Ok(timeline) => timeline,
            Err(reason) => {
                views.push(ProjectView {
                    display_cover: project.cover.clone(),
                    project,
                    duration: 0.0,
                    clip_count: 0,
                    needs_render: true,
                    unavailable_reason: Some(reason),
                });
                continue;
            }
        };
        if project.cover.is_empty() {
            if let Some(first) = timeline.clips.first() {
                pending.entry(first.material_id).or_default().push(index);
            }
        }
        views.push(project_summary(project, &timeline, None));
    }
    let ids: Vec<_> = pending.keys().copied().collect();
    for (id, cover) in state.db.project_material_covers(&ids).await? {
        for &index in &pending[&id] {
            views[index].display_cover.clone_from(&cover);
        }
    }
    Ok(views)
}

#[cfg_attr(not(test), tauri::command)]
pub async fn get_project(state: state_type!(), id: i64) -> Result<ProjectView, String> {
    let project = state.db.get_project(id).await?;
    single_project_view(&state, project).await
}

/// Claim a new cover, keeping rollback armed until the set is complete.
pub(crate) async fn write_cover(path: &Path, cover: &str) -> Result<TempArtifact, String> {
    let bytes = decode_cover(cover)?;
    crate::handlers::utils::write_new_asset(path, &bytes).await
}

async fn create_project_inner(
    state: &State,
    title: String,
    first: Option<&VideoRow>,
    timeline: Timeline,
) -> Result<ProjectView, String> {
    let _operation = crate::material::output_operation().await;
    let title = if !title.trim().is_empty() {
        title.trim().to_string()
    } else if let Some(first) = first {
        material_title(first)
    } else {
        "未命名切片".to_string()
    };
    let now = Local::now().to_rfc3339();
    let project = state
        .db
        .add_project(&ProjectRow {
            id: 0,
            room_id: String::new(),
            platform: String::new(),
            title,
            note: String::new(),
            cover: String::new(),
            timeline: timeline.to_json(),
            profile: String::new(),
            status: 0,
            bvid: String::new(),
            created_at: now.clone(),
            updated_at: now,
        })
        .await?;
    Ok(project_summary(
        project,
        &timeline,
        first.map(|video| video.cover.as_str()),
    ))
}

#[cfg_attr(not(test), tauri::command)]
pub async fn create_project(
    state: state_type!(),
    title: String,
    material_ids: Vec<i64>,
) -> Result<ProjectView, String> {
    // The desktop list can contain unreadable legacy rows. Keep its original
    // best-effort behavior and the order of all available clips.
    create_project_from_ids(&state, title, &material_ids, false).await
}

/// An explicit MCP sequence must not silently lose any requested clips.
pub(crate) async fn create_project_strict(
    state: &State,
    title: String,
    material_ids: Vec<i64>,
) -> Result<ProjectView, String> {
    create_project_from_ids(state, title, &material_ids, true).await
}

async fn create_project_from_ids(
    state: &State,
    title: String,
    ids: &[i64],
    require_all: bool,
) -> Result<ProjectView, String> {
    let materials = materials_by_id(state, ids).await?;
    let mut clips = Vec::with_capacity(ids.len());
    for &id in ids {
        if let Some(material) = materials.get(&id) {
            clips.push((id, material_duration(material)));
        } else if require_all {
            return Err(format!("素材 {id} 不存在"));
        }
    }
    let first = clips.first().and_then(|(id, _)| materials.get(id));
    create_project_inner(state, title, first, Timeline::from_materials(&clips)).await
}

/// Save the selected range in the initial insert, without creating a full-length
/// project first or writing another media file.
#[cfg_attr(not(test), tauri::command)]
pub async fn create_project_from_material_range(
    state: state_type!(),
    material_id: i64,
    range: MaterialClipRange,
) -> Result<ProjectView, String> {
    let material = state.db.get_video(material_id).await?;
    let material = ensure_material_duration(&state, material).await;
    let timeline = range
        .timeline(material.id, material_duration(&material))
        .map_err(|error| error.to_string())?;
    create_project_inner(&state, String::new(), Some(&material), timeline).await
}

/// Keep the editor's current selection, including edits not yet autosaved,
/// in a separate project. The original timeline and media stay untouched.
#[cfg_attr(not(test), tauri::command)]
pub async fn create_project_from_range(
    state: state_type!(),
    id: i64,
    mut timeline: Timeline,
    range: ProjectExportRange,
) -> Result<ProjectView, String> {
    let project = state.db.get_project(id).await?;
    timeline.render_settings = Timeline::parse(&project.timeline)?.render_settings;
    let selection = range.timeline(&timeline)?;
    let materials = materials_by_id(&state, &selection.material_ids()).await?;
    validate_timeline(&selection, &materials)?;
    let first = selection
        .clips
        .first()
        .and_then(|clip| materials.get(&clip.material_id));
    let title = format!("{} - {:.2}–{:.2} 秒", project.title, range.start, range.end);
    create_project_inner(&state, title, first, selection).await
}

#[cfg_attr(not(test), tauri::command)]
/// Save the title, the note or both: the editor saves only the title and the
/// projects list only the note, so neither undoes the other.
pub async fn update_project_info(
    state: state_type!(),
    id: i64,
    title: Option<String>,
    note: Option<String>,
    expected_title: Option<String>,
) -> Result<Option<String>, String> {
    Timeline::parse(&state.db.get_project(id).await?.timeline)?;
    let now = Local::now().to_rfc3339();
    Ok(state
        .db
        .update_project_info(
            id,
            title.as_deref(),
            note.as_deref(),
            expected_title.as_deref(),
            &now,
        )
        .await?)
}

#[cfg_attr(not(test), tauri::command)]
/// Save the editor's timeline. `base` is the saved timeline the editor last
/// knew, so edits the backend made since are kept.
pub async fn update_project_timeline(
    state: state_type!(),
    id: i64,
    timeline: Timeline,
    base: Option<Timeline>,
) -> Result<ProjectView, String> {
    let committed = save_editor_timeline(&state.db, id, timeline, base).await?;
    let mut project = state.db.get_project(id).await?;
    // A second editor may already have written again. Acknowledge only our
    // own write; the editor handles subsequent changes as separate refreshes.
    project.timeline = committed.to_json();
    single_project_view(&state, project).await
}

/// A request may reuse a clip id when it still refers to the same material.
#[derive(Debug, Clone, Deserialize)]
pub struct ClipRequest {
    #[serde(default)]
    pub clip_id: Option<String>,
    pub material_id: i64,
    /// In point within the material, in seconds.
    #[serde(default)]
    pub start: f64,
    /// Out point within the material; the material's end when absent.
    #[serde(default)]
    pub end: Option<f64>,
    #[serde(default)]
    pub volume: Option<f64>,
}

/// Replace the project's main track with these clips in order.
pub(crate) async fn set_project_clips(
    state: &State,
    id: i64,
    clips: Vec<ClipRequest>,
) -> Result<ProjectView, String> {
    if clips.is_empty() {
        return Err("切片至少需要一个片段".to_string());
    }
    let ids: Vec<i64> = clips.iter().map(|clip| clip.material_id).collect();
    let materials = materials_by_id(state, &ids).await?;
    let mut requested = Vec::with_capacity(clips.len());
    for (index, clip) in clips.into_iter().enumerate() {
        let material = materials
            .get(&clip.material_id)
            .ok_or_else(|| format!("第 {} 个片段的素材不存在", index + 1))?;
        let duration = material_duration(material);
        if clip
            .end
            .is_some_and(|end| duration > 0.0 && end > duration + 0.5)
        {
            return Err(format!(
                "第 {} 个片段超出了素材的长度（{duration:.2} 秒）",
                index + 1
            ));
        }
        requested.push(TimelineClip {
            id: clip.clip_id.unwrap_or_default(),
            material_id: clip.material_id,
            start: clip.start,
            end: clip.end.unwrap_or(duration),
            volume: clip.volume.unwrap_or(1.0),
        });
    }
    // Checked as an export checks it, before anything is saved.
    Timeline {
        clips: requested.clone(),
        ..Timeline::default()
    }
    .validate(|id| materials.get(&id).map(material_duration))?;
    edit_project_timeline(&state.db, id, |timeline| {
        let mut used = HashSet::new();
        let clips: Vec<_> = requested
            .iter()
            .cloned()
            .map(|mut clip| {
                let existing = timeline
                    .clips
                    .iter()
                    .any(|old| old.id == clip.id && old.material_id == clip.material_id);
                if !existing || used.contains(&clip.id) {
                    clip.id = crate::project::new_id();
                }
                used.insert(clip.id.clone());
                clip
            })
            .collect();
        timeline.replace_clips(clips);
        true
    })
    .await?;
    single_project_view(state, state.db.get_project(id).await?).await
}

/// Export and posting use the same saved encoding and interpolation settings.
#[cfg_attr(not(test), tauri::command)]
pub async fn update_project_output_settings(
    state: state_type!(),
    id: i64,
    render_settings: RenderSettings,
) -> Result<(), String> {
    patch_project_output_settings(&state.db, id, render_settings).await
}

async fn patch_project_output_settings(
    db: &Database,
    id: i64,
    render_settings: RenderSettings,
) -> Result<(), String> {
    render_settings.validate()?;
    edit_project_timeline(db, id, |timeline| {
        let changed = timeline.render_settings != render_settings;
        timeline.render_settings = render_settings.clone();
        changed
    })
    .await
}

/// Attempts at an edit before giving up on a timeline that keeps changing.
const TIMELINE_EDIT_ATTEMPTS: usize = 5;
const TIMELINE_EDIT_CONFLICT: &str = "切片正在被修改，请稍后重试";

struct TimelineSnapshot {
    id: i64,
    // Compare against the exact stored string, not a reserialization.
    stored_json: String,
    timeline: Timeline,
}

impl TimelineSnapshot {
    async fn read(db: &Database, id: i64) -> Result<Self, String> {
        let stored_json = db.get_project(id).await?.timeline;
        let timeline = Timeline::parse(&stored_json)?;
        Ok(Self {
            id,
            stored_json,
            timeline,
        })
    }

    async fn save_if_unchanged(&self, db: &Database) -> Result<bool, String> {
        let now = Local::now().to_rfc3339();
        Ok(db
            .replace_project_timeline(self.id, &self.stored_json, &self.timeline.to_json(), &now)
            .await?)
    }
}

/// Save timeline edits while preserving output settings changed independently
/// in an export or upload dialog.
async fn save_editor_timeline(
    db: &Database,
    id: i64,
    edited: Timeline,
    mut base: Option<Timeline>,
) -> Result<Timeline, String> {
    for _ in 0..TIMELINE_EDIT_ATTEMPTS {
        let mut snapshot = TimelineSnapshot::read(db, id).await?;
        let mut timeline = edited.clone();
        // Legacy callers have no earlier snapshot. Pin the first read so a
        // failed compare-and-swap never rebases a stale edit onto a new cut.
        let original = base.as_ref().unwrap_or(&snapshot.timeline);
        timeline.merge_saved_edits(original, &snapshot.timeline)?;
        base.get_or_insert(snapshot.timeline);
        // An editor that has not heard of a deletion yet must not restore its
        // clips; checked on each attempt, as a deletion edits the timeline.
        for material_id in db.missing_project_materials(&timeline.material_ids()).await {
            timeline.remove_material(material_id);
        }
        snapshot.timeline = timeline;
        if snapshot.save_if_unchanged(db).await? {
            return Ok(snapshot.timeline);
        }
    }
    Err(TIMELINE_EDIT_CONFLICT.to_string())
}

#[cfg_attr(not(test), tauri::command)]
pub async fn delete_project(state: state_type!(), id: i64) -> Result<(), String> {
    let _operation = crate::material::output_operation().await;
    delete_project_assets(&state.db, &output_dir(&state).await, id).await?;
    // Unlike the shared output tree, these directories are session-private.
    let cache = state.temp_storage.root().to_path_buf();
    for directory in [
        cache.join(managed_export_dir(id)),
        cache.join(segment_cache_dir(id)),
    ] {
        if directory.exists() {
            if let Err(e) = tokio::fs::remove_dir_all(&directory).await {
                log::warn!("删除切片目录失败: {} - {e}", directory.display());
            }
        }
    }
    Ok(())
}

async fn delete_project_assets(db: &Database, output: &Path, id: i64) -> Result<(), String> {
    // A DELETE matching zero rows also succeeds. Never infer ownership from
    // the caller's id alone, or from a material thumbnail used as a fallback.
    let project = db.get_project(id).await?;
    Timeline::parse(&project.timeline)?;
    db.delete_project(id).await?;
    let relative = project_dir(id);
    if project.cover == format!("{relative}/cover.jpg") {
        if let Ok(directory) = output_subdir(output, Path::new(&relative), false) {
            remove_regular_file(&directory.join("cover.jpg")).await;
            let _ = tokio::fs::remove_dir(directory).await;
        }
    }
    Ok(())
}

/// Projects that use the material.
async fn projects_using(db: &Database, material_id: i64) -> Result<Vec<ProjectRow>, String> {
    let mut projects = Vec::new();
    for project in db.get_projects().await? {
        let ids = Timeline::saved_material_ids(&project.timeline)
            .map_err(|error| format!("无法确认切片「{}」的素材引用：{error}", project.title))?;
        if ids.contains(&material_id) {
            projects.push(project);
        }
    }
    Ok(projects)
}

#[cfg_attr(not(test), tauri::command)]
pub async fn get_material_usage(
    state: state_type!(),
    id: i64,
) -> Result<Vec<ProjectBrief>, String> {
    Ok(projects_using(&state.db, id)
        .await?
        .into_iter()
        .map(|project| ProjectBrief {
            unavailable_reason: Timeline::parse(&project.timeline).err(),
            id: project.id,
            title: project.title,
        })
        .collect())
}

/// Take a material that is about to be deleted out of every project.
pub(crate) async fn remove_material_from_projects(
    state: &State,
    material_id: i64,
) -> Result<(), String> {
    // Preflight every reference before editing any of them. An old project can
    // still depend on this file through an overlay or an extra sound track.
    let projects = projects_using(&state.db, material_id).await?;
    for project in &projects {
        Timeline::parse(&project.timeline).map_err(|error| {
            format!("无法删除素材，切片「{}」仍在使用它。{error}", project.title)
        })?;
    }
    for project in projects {
        edit_project_timeline(&state.db, project.id, |timeline| {
            timeline.remove_material(material_id)
        })
        .await?;
    }
    Ok(())
}

/// Apply `edit`, which tells whether it changed anything, to the project's
/// saved timeline. The write only replaces the timeline it was made from, so
/// a save from the editor in between is edited again instead of overwritten.
pub(crate) async fn edit_project_timeline(
    db: &Database,
    id: i64,
    mut edit: impl FnMut(&mut Timeline) -> bool,
) -> Result<(), String> {
    try_edit_project_timeline(db, id, |timeline| Ok(edit(timeline))).await
}

pub(crate) async fn try_edit_project_timeline(
    db: &Database,
    id: i64,
    mut edit: impl FnMut(&mut Timeline) -> Result<bool, String>,
) -> Result<(), String> {
    for _ in 0..TIMELINE_EDIT_ATTEMPTS {
        let mut snapshot = TimelineSnapshot::read(db, id).await?;
        if !edit(&mut snapshot.timeline)? {
            return Ok(());
        }
        if snapshot.save_if_unchanged(db).await? {
            return Ok(());
        }
    }
    Err(TIMELINE_EDIT_CONFLICT.to_string())
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum ProjectFrameRate {
    Rate(f64),
    Preview {
        frame_rate: f64,
        video_starts: HashMap<i64, f64>,
    },
}

/// The editor also needs the first picture on each file's playback clock.
/// Reuse the frame-rate probes; export and older clients still get a number.
#[cfg_attr(not(test), tauri::command)]
pub async fn get_project_frame_rate(
    state: state_type!(),
    material_ids: Vec<i64>,
    include_video_starts: Option<bool>,
) -> Result<ProjectFrameRate, String> {
    let materials = materials_by_id(&state, &material_ids).await?;
    let output = output_dir(&state).await;
    let mut rates = Vec::with_capacity(materials.len());
    let mut video_starts = HashMap::new();
    for material in materials.values() {
        let probe = ffmpeg_utils::probe_media(&material.source_path(&output)).await?;
        rates.push(probe.metadata.fps);
        if let (Some(video), Some(origin)) = (probe.video_start_time, probe.container_start_time) {
            if video > origin {
                video_starts.insert(material.id, video - origin);
            }
        }
    }
    let frame_rate = project_frame_rate(rates);
    Ok(if include_video_starts.unwrap_or(false) {
        ProjectFrameRate::Preview {
            frame_rate,
            video_starts,
        }
    } else {
        ProjectFrameRate::Rate(frame_rate)
    })
}

#[cfg_attr(not(test), tauri::command)]
pub async fn get_material_peaks(state: state_type!(), id: i64) -> Result<Peaks, String> {
    let video = state.db.get_video(id).await?;
    let _operation = crate::material::output_operation().await;
    let output = output_dir(&state).await;
    let cache = crate::material::peaks_path(&output.join(&video.file));
    crate::material::peaks(&video.source_path(&output), &cache).await
}

/// Baseline space budget for video and encoded sound. Higher selected bitrates
/// add their headroom to both output and segment budgets.
const EXPORT_BYTES_PER_SECOND: u64 = 12_000_000 / 8 + 192_000 / 8;
/// Bytes its segments take per second besides: the same video, and WAV sound.
const SEGMENT_BYTES_PER_SECOND: u64 = 12_000_000 / 8 + 48_000 * 2 * 2;

/// `bytes` in GB, or in MB below one.
fn readable_size(bytes: u64) -> String {
    let megabytes = bytes as f64 / 1024.0 / 1024.0;
    if megabytes < 1024.0 {
        format!("{} MB", megabytes.ceil())
    } else {
        format!("{:.1} GB", megabytes / 1024.0)
    }
}

/// What the files directly in `directory` take, 0 when it does not exist.
async fn directory_size(directory: &Path) -> u64 {
    let mut size = 0;
    if let Ok(mut entries) = tokio::fs::read_dir(directory).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let Ok(metadata) = entry.metadata().await {
                if metadata.is_file() {
                    size += metadata.len();
                }
            }
        }
    }
    size
}

/// What the segments of `seconds` of a project add to a segment cache holding
/// `cached` bytes: those found there are used, not written again.
fn segment_writes(seconds: u64, cached: u64, extra_video_bytes: u64) -> u64 {
    (seconds * SEGMENT_BYTES_PER_SECOND + extra_video_bytes).saturating_sub(cached)
}

/// The export is staged beside its target. Segments go in the project's
/// cache when there is one, otherwise beside the target too.
fn export_writes(
    target: &Path,
    duration: f64,
    bitrate_kbps: u32,
    segment_cache: Option<(&Path, u64)>,
) -> [(PathBuf, u64); 2] {
    let beside_target = target.parent().unwrap_or(target);
    let (segments, cached) = segment_cache.unwrap_or((beside_target, 0));
    let seconds = duration.max(0.0).ceil() as u64;
    let peak_kbps = u64::from(bitrate_kbps) * 5 / 4;
    let extra_video_bytes = peak_kbps.saturating_sub(12_000) * 1000 / 8 * seconds;
    [
        (
            beside_target.to_path_buf(),
            seconds * EXPORT_BYTES_PER_SECOND + extra_video_bytes,
        ),
        (
            segments.to_path_buf(),
            segment_writes(seconds, cached, extra_video_bytes),
        ),
    ]
}

/// Apply the free-space reserve once per disk, including all writes to it.
async fn check_free_space(writes: &[(PathBuf, u64)]) -> Result<(), String> {
    let mut disks: Vec<(DiskInfo, u64)> = Vec::new();
    for (directory, bytes) in writes {
        let Some(info) = output_disk_info(directory).await? else {
            continue;
        };
        match disks
            .iter_mut()
            .find(|(current, _)| current.disk == info.disk)
        {
            Some((_, needed)) => *needed = needed.saturating_add(*bytes),
            None => disks.push((info, *bytes)),
        }
    }
    for (info, needed) in disks {
        if !info.can_fit_write(needed) {
            let disk = info.disk;
            return Err(if needed == 0 {
                format!("存储空间不足（{disk} 少于 1GB），已取消")
            } else {
                format!(
                    "存储空间不足：需要约 {}，{disk} 剩余 {}（另需保留 1GB），已取消",
                    readable_size(needed),
                    readable_size(info.free),
                )
            });
        }
    }
    Ok(())
}

/// A retry can reuse an unchanged upload render. Otherwise the returned
/// receiver completes once the newly queued render has been written.
pub(crate) async fn project_upload_video(
    state: &State,
    event_id: &str,
    id: i64,
    directory: &Path,
) -> Result<(PathBuf, Option<oneshot::Receiver<Result<(), String>>>), String> {
    let project = state.db.get_project(id).await?;
    let timeline = Timeline::parse(&project.timeline)?;
    if timeline.clips.is_empty() {
        return Err("切片没有片段".to_string());
    }
    let materials = materials_by_id(state, &timeline.material_ids()).await?;
    validate_timeline(&timeline, &materials)?;
    let pipeline = hwaccel::get_render_pipeline(&timeline.render_settings).await;
    let sources = upload_source_identity(&timeline, &materials).await?;
    let hash = upload_render_hash(&timeline, pipeline, &sources);
    let target = directory.join(format!("{UPLOAD_RENDER_PREFIX}{hash}.mp4"));
    if target.is_file() && !timeline.render_settings.accelerated_interpolation() {
        return Ok((target, None));
    }
    // Complete upload filenames do not include the probed GPU route or the
    // locally installed RIFE assets. Reassemble from versioned segments
    // instead of returning a result from a different engine on retry.
    remove_upload_renders(directory).await;
    let (_, done) = queue_export(
        state,
        event_id,
        &project,
        timeline,
        &materials,
        ExportTarget::Upload(target.clone()),
    )
    .await?;
    Ok((target, Some(done)))
}

/// A material's title, or its file name without the extension.
pub(crate) fn material_title(material: &VideoRow) -> String {
    if material.title.is_empty() {
        Path::new(if material.is_external() {
            &material.external_path
        } else {
            &material.file
        })
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_string()
    } else {
        material.title.clone()
    }
}

const UPLOAD_RENDER_PREFIX: &str = "render_";

/// Delete the videos rendered for an upload in `directory`.
pub(crate) async fn remove_upload_renders(directory: &Path) {
    // Neither uploads/ nor its numbered child may redirect cleanup.
    if !directory
        .parent()
        .is_some_and(|parent| std::fs::symlink_metadata(parent).is_ok_and(|m| m.is_dir()))
        || !std::fs::symlink_metadata(directory).is_ok_and(|m| m.is_dir())
    {
        return;
    }
    let Ok(mut entries) = tokio::fs::read_dir(directory).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        // Timeline::render_hash uses the first eight bytes in lowercase hex.
        if entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(UPLOAD_RENDER_PREFIX))
            .and_then(|name| name.strip_suffix(".mp4"))
            .is_some_and(|hash| {
                hash.len() == 16 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
        {
            remove_regular_file(&entry.path()).await;
        }
    }
}

/// The project's cover, or the first material's thumbnail.
pub(crate) async fn project_cover_file(
    state: &State,
    project: &ProjectRow,
) -> Result<PathBuf, String> {
    let output = output_dir(state).await;
    if !project.cover.is_empty() {
        return Ok(output.join(&project.cover));
    }
    let timeline = Timeline::parse(&project.timeline)?;
    let first = timeline
        .clips
        .first()
        .ok_or_else(|| "切片没有片段".to_string())?;
    let material = state.db.get_video(first.material_id).await?;
    // Linked recordings use their library key for all writable sidecars.
    let path = output.join(&material.file).with_extension("jpg");
    if path.exists() {
        Ok(path)
    } else {
        Err("切片没有封面，请先设置封面".to_string())
    }
}

/// Where an export is written.
enum ExportTarget {
    /// A file the user asked for, who is told when it is done.
    User(PathBuf),
    /// A unique session file whose location is returned on task success.
    Managed(PathBuf),
    /// A video rendered for an upload, which reports its own result.
    Upload(PathBuf),
}

impl ExportTarget {
    fn path(&self) -> &Path {
        match self {
            Self::User(path) | Self::Upload(path) | Self::Managed(path) => path,
        }
    }
}

/// A linked recording can change independently of its saved timeline. Use the
/// same file metadata as the segment cache, without reading the movie again.
async fn upload_source_identity(
    timeline: &Timeline,
    materials: &HashMap<i64, VideoRow>,
) -> Result<String, String> {
    let mut identity = String::new();
    for id in timeline.material_ids() {
        let Some(video) = materials.get(&id).filter(|v| v.is_external()) else {
            continue;
        };
        let stamp = file_identity(Path::new(&video.external_path))
            .await
            .map_err(|error| {
                format!("无法读取素材「{}」的原文件：{error}", material_title(video))
            })?;
        identity.push_str(&stamp);
        identity.push('\0');
    }
    Ok(identity)
}

fn upload_render_hash(
    timeline: &Timeline,
    pipeline: hwaccel::RenderPipeline,
    sources: &str,
) -> String {
    let mut extra = format!(
        "encoder:{}\nrenderer:{}\n",
        pipeline.encoder,
        pipeline.cache_identity()
    );
    extra.push_str(&serde_json::to_string(&timeline.render_settings).unwrap());
    if timeline.render_settings.frame_interpolation {
        extra.push_str(crate::ffmpeg::project::INTERPOLATION_VERSION);
    }
    extra.push('\0');
    // Encoder defaults such as GOP length affect the complete file even when
    // the user's chosen output settings have not changed.
    extra.push_str(
        &serde_json::to_string(&hwaccel::project_quality_args(
            pipeline.encoder,
            &timeline.render_settings,
        ))
        .unwrap(),
    );
    extra.push('\0');
    extra.push_str(sources);
    timeline.render_hash(&extra)
}

/// Everything an export needs, fixed when it is queued so that later edits
/// cannot change a waiting job.
struct ExportJob {
    timeline: Timeline,
    /// Each material's file, by id.
    files: HashMap<i64, PathBuf>,
    /// A range export uses its own workspace and leaves the full cache intact.
    segment_cache: Option<PathBuf>,
}

pub(crate) mod review_frames;
mod saved_export;
pub(crate) use review_frames::preview_project_frames;
pub(crate) use saved_export::{checked_material_path, export_saved_project, local_path};

/// Render the cut to an MP4 file chosen in the desktop save dialog.
#[cfg_attr(not(test), tauri::command)]
pub async fn export_project(
    state: state_type!(),
    event_id: String,
    id: i64,
    timeline: Timeline,
    target: String,
    base: Option<Timeline>,
) -> Result<ExportStarted, String> {
    let project = state.db.get_project(id).await?;
    if timeline.clips.is_empty() {
        return Err("时间轴上还没有片段".to_string());
    }
    let materials = materials_by_id(&state, &timeline.material_ids()).await?;
    validate_timeline(&timeline, &materials)?;
    let timeline = save_editor_timeline(&state.db, id, timeline, base).await?;
    let path = mp4_path(PathBuf::from(target));
    let (task, _) = queue_export(
        &state,
        &event_id,
        &project,
        timeline,
        &materials,
        ExportTarget::User(path.clone()),
    )
    .await?;
    Ok(ExportStarted {
        task,
        path: path.to_string_lossy().into_owned(),
    })
}

/// Cut each marked project-time range into the material library.
#[cfg_attr(not(test), tauri::command)]
pub async fn export_project_materials(
    state: state_type!(),
    event_id: String,
    id: i64,
    timeline: Timeline,
    ranges: Vec<ProjectExportRange>,
    frame_interpolation: Option<bool>,
) -> Result<TaskRow, String> {
    materials::queue(&state, event_id, id, timeline, ranges, frame_interpolation).await
}

/// Cut the marked window out of the main track by stream copy, without
/// re-encoding, and publish it as one material.
#[cfg_attr(not(test), tauri::command)]
pub async fn export_project_quick_cut(
    state: state_type!(),
    event_id: String,
    id: i64,
    timeline: Timeline,
    range: ProjectExportRange,
) -> Result<TaskRow, String> {
    quick_cut::queue(&state, event_id, id, timeline, range).await
}

/// `path` with the `.mp4` extension the encoder writes.
fn mp4_path(path: PathBuf) -> PathBuf {
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("mp4"))
    {
        path
    } else {
        let mut name = path.into_os_string();
        name.push(".mp4");
        PathBuf::from(name)
    }
}

impl ExportJob {
    fn new(
        output: &Path,
        timeline: Timeline,
        materials: &HashMap<i64, VideoRow>,
        segment_cache: Option<PathBuf>,
    ) -> Self {
        Self {
            timeline,
            files: materials
                .iter()
                .map(|(id, material)| (*id, material.source_path(output)))
                .collect(),
            segment_cache,
        }
    }
}

/// The receiver yields the render result or closes when cancelled.
async fn queue_export(
    state: &State,
    event_id: &str,
    project: &ProjectRow,
    timeline: Timeline,
    materials: &HashMap<i64, VideoRow>,
    target: ExportTarget,
) -> Result<(TaskRow, oneshot::Receiver<Result<(), String>>), String> {
    let output = output_dir(state).await;
    let cache = state
        .temp_storage
        .root()
        .join(segment_cache_dir(project.id));
    let cached_bytes = directory_size(&cache).await;
    let writes = export_writes(
        target.path(),
        timeline.duration(),
        timeline.render_settings.bitrate_kbps,
        Some((&cache, cached_bytes)),
    );
    check_free_space(&writes).await?;
    let job = ExportJob::new(&output, timeline, materials, Some(cache));
    if let ExportTarget::User(path) = &target {
        job.check_destination(path)?;
    }
    let mut metadata = json!({ "project_id": project.id, "title": project.title });
    let task = TaskRow::pending(event_id, "export_project", "等待导出", metadata.to_string());
    state.db.add_task(&task).await?;
    let reporter = ProgressReporter::new(state.db.clone(), &state.events, event_id).await?;

    let state_clone = state.clone();
    // Publish the output in the same terminal transition as success. A failed
    // or cancelled task must never advertise a completed file.
    let completed = if let ExportTarget::Managed(path) = &target {
        metadata["result"] = json!({ "path": path });
        Some(metadata.to_string())
    } else {
        None
    };
    let (done_tx, done) = oneshot::channel();
    state
        .task_manager
        .enqueue_recorded(&state.db, event_id, "加入导出队列失败", async move {
            reporter.update("准备导出").await;
            let result = export_project_inner(&state_clone, &reporter, job, target, &output).await;
            reporter
                .finish_task_with("导出", &result, |_| ("导出完成".into(), completed))
                .await?;
            let _ = done_tx.send(result.clone());
            result
        })
        .await?;
    Ok((task, done))
}

fn export_staging(target: &Path) -> std::io::Result<tempfile::TempPath> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    tempfile::Builder::new()
        .prefix(".bili-export-")
        .suffix(".mp4")
        .tempfile_in(parent)
        .map(tempfile::NamedTempFile::into_temp_path)
}

async fn export_project_inner(
    state: &State,
    reporter: &ProgressReporter,
    job: ExportJob,
    target: ExportTarget,
    output: &Path,
) -> Result<(), String> {
    // Don't pin the read lock while queued: another worker may be waiting
    // behind an output change. Reject stale absolute paths once we start.
    let _operation = crate::material::output_operation().await;
    if output_dir(state).await != output {
        return Err("素材目录已切换，请重新导出".to_string());
    }
    let managed = matches!(&target, ExportTarget::Managed(_));
    if managed {
        // A referenced file is not removed when its library row is deleted.
        // Recheck the approved path before the queued MCP job opens it.
        for (&id, path) in &job.files {
            let row = state.db.get_video(id).await?;
            if checked_material_path(output, &row)? != *path {
                return Err("素材路径已改变，请重新导出".into());
            }
        }
    }
    let path = target.path();
    if let Some(parent) = path.parent() {
        if matches!(&target, ExportTarget::Upload(_)) {
            let relative = parent.strip_prefix(output).map_err(|_| "投稿目录已切换")?;
            output_subdir(output, relative, true).map_err(|e| e.to_string())?;
        } else {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    // Written beside the target and moved over it once complete, so a failed
    // export never replaces an existing file with a broken one.
    let staging = export_staging(path).map_err(|e| format!("创建导出临时文件失败: {e}"))?;
    let render = job
        .project_render(&staging, &mut HashMap::new(), managed)
        .await?;
    render_project_with_resources(reporter, render, Vec::new()).await?;
    if let Some(segment_cache) = &job.segment_cache {
        let root = state.temp_storage.root().join(SEGMENT_CACHES);
        limit_segment_caches(&root, segment_cache, SEGMENT_CACHE_LIMIT).await;
    }
    if matches!(&target, ExportTarget::User(_)) {
        job.check_destination(path)?;
    }
    staging
        .persist(path)
        .map_err(|e| format!("保存导出文件失败: {e}"))?;
    Ok(())
}

async fn probe_material<'a>(
    probed: &'a mut MaterialProbes,
    path: &Path,
    local_only: bool,
) -> Result<&'a ffmpeg_utils::MediaProbe, String> {
    Ok(match probed.entry(path.to_path_buf()) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => entry.insert(if local_only {
            ffmpeg_utils::probe_local_media_details(path).await?
        } else {
            ffmpeg_utils::probe_media(path).await?
        }),
    })
}

type MaterialProbes = HashMap<PathBuf, ffmpeg_utils::MediaProbe>;

impl ExportJob {
    /// The save dialog can select a source through a different directory alias.
    fn check_destination(&self, target: &Path) -> Result<(), String> {
        let resolved = target.canonicalize().ok();
        for path in self.files.values() {
            if path == target
                || resolved.as_ref().is_some_and(|destination| {
                    path.canonicalize().is_ok_and(|source| {
                        #[cfg(windows)]
                        {
                            source
                                .as_os_str()
                                .eq_ignore_ascii_case(destination.as_os_str())
                        }
                        #[cfg(not(windows))]
                        {
                            source == *destination
                        }
                    })
                })
            {
                return Err("不能覆盖切片使用的素材文件".into());
            }
        }
        Ok(())
    }

    async fn project_render<'a>(
        &'a self,
        output: &'a Path,
        probed: &mut MaterialProbes,
        local_only: bool,
    ) -> Result<ProjectRender<'a>, String> {
        let mut clips = Vec::with_capacity(self.timeline.clips.len());
        for clip in &self.timeline.clips {
            let path = self
                .files
                .get(&clip.material_id)
                .ok_or_else(|| format!("素材 {} 不存在", clip.material_id))?;
            let metadata = &probe_material(probed, path, local_only).await?.metadata;
            clips.push(RenderClip {
                id: clip.id.clone(),
                path: path.clone(),
                start: clip.start,
                duration: clip.duration(),
                has_audio: !metadata.audio_codec.is_empty(),
                fps: metadata.fps,
                file_duration: metadata.duration,
                volume: clip.volume,
            });
        }
        let fps = output_fps(&clips);
        Ok(ProjectRender {
            clips,
            fps,
            render_settings: self.timeline.render_settings.clone(),
            output,
            segment_cache: self.segment_cache.as_deref(),
        })
    }
}

/// Give every video that existed before projects its own single-material
/// project, carrying over its title, note and upload state.
pub async fn create_legacy_projects(db: Arc<Database>, output: PathBuf) {
    let videos = match db.get_videos_needing_project().await {
        Ok(videos) => videos,
        Err(e) => {
            log::error!("Failed to list videos for project migration: {e}");
            return;
        }
    };
    if videos.is_empty() {
        return;
    }
    log::info!("Creating projects for {} existing videos", videos.len());
    for mut video in videos {
        let path = video.source_path(&output);
        if video.duration <= 0.0 {
            if let Ok(metadata) = ffmpeg_utils::extract_video_metadata(&path).await {
                if metadata.duration > 0.0 {
                    video.duration = metadata.duration;
                    let _ = db.update_video_duration(video.id, video.duration).await;
                }
            }
        }
        let timeline = Timeline::from_materials(&[(video.id, material_duration(&video))]);
        let title = material_title(&video);
        let posted = !video.bvid.is_empty();
        let profile = if posted {
            json!({
                "title": video.title,
                "desc": video.desc,
                "tag": video.tags,
                "tid": video.area,
            })
            .to_string()
        } else {
            String::new()
        };
        let project = ProjectRow {
            id: 0,
            room_id: video.room_id.clone(),
            platform: video.platform.clone(),
            title,
            note: video.note.clone(),
            cover: String::new(),
            timeline: timeline.to_json(),
            profile,
            status: i64::from(posted),
            bvid: video.bvid.clone(),
            created_at: video.created_at.clone(),
            updated_at: video.created_at.clone(),
        };
        let upload = posted.then(|| UploadRow {
            id: 0,
            source: "project".to_string(),
            // Set to the new project's id.
            source_id: 0,
            file: String::new(),
            room_id: project.room_id.clone(),
            uid: String::new(),
            cover: String::new(),
            cover43: String::new(),
            cover_project: String::new(),
            profile: project.profile.clone(),
            danmu: false,
            render_settings_json: "{}".to_string(),
            status: "posted".to_string(),
            message: String::new(),
            bvid: project.bvid.clone(),
            created_at: project.created_at.clone(),
            updated_at: project.created_at.clone(),
        });
        if let Err(e) = db.add_legacy_project(video.id, &project, upload).await {
            log::error!("Failed to create project for video {}: {e}", video.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{EncodingPriority, VideoCodec};

    #[tokio::test]
    async fn segments_in_the_cache_are_not_counted_as_written_again() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(directory_size(&directory.path().join("none")).await, 0);
        std::fs::write(directory.path().join("a.mp4"), vec![0; 3000]).unwrap();
        std::fs::write(directory.path().join("a.wav"), vec![0; 1000]).unwrap();
        std::fs::create_dir(directory.path().join("folder")).unwrap();
        let cached = directory_size(directory.path()).await;
        assert_eq!(cached, 4000);
        // Of a minute, what is cached is not written again, and nothing for
        // a cache holding as much.
        assert_eq!(
            segment_writes(60, cached, 0),
            60 * SEGMENT_BYTES_PER_SECOND - 4000
        );
        assert_eq!(segment_writes(60, 60 * SEGMENT_BYTES_PER_SECOND, 0), 0);
        assert_eq!(
            segment_writes(60, 60 * SEGMENT_BYTES_PER_SECOND, 9000),
            9000
        );
        assert_eq!(readable_size(20 * 1024 * 1024), "20 MB");
        assert_eq!(readable_size(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
    }

    #[test]
    fn export_writes_without_a_cache_stay_beside_the_target() {
        let target = Path::new("out/video.mp4");
        assert_eq!(
            export_writes(target, 0.1, 9_599, None),
            [
                (PathBuf::from("out"), EXPORT_BYTES_PER_SECOND),
                (PathBuf::from("out"), SEGMENT_BYTES_PER_SECOND),
            ]
        );
        let writes = export_writes(target, -1.0, 10_000, None);
        assert_eq!(writes.map(|(_, bytes)| bytes), [0, 0]);
    }

    #[test]
    fn export_writes_credit_cached_bytes_only_against_segments() {
        let target = Path::new("out/video.mp4");
        let cache = Path::new("segments");
        let cached = 2 * SEGMENT_BYTES_PER_SECOND + 100;
        let writes = export_writes(target, 1.1, 9_600, Some((cache, cached)));
        assert_eq!(writes[1].1, 0);
        // 9,601 kbps peaks at 12,001 kbps: 125 extra bytes per second.
        assert_eq!(
            export_writes(target, 1.1, 9_601, Some((cache, cached))),
            [
                (PathBuf::from("out"), 2 * EXPORT_BYTES_PER_SECOND + 250),
                (cache.to_path_buf(), 150),
            ]
        );
    }

    #[tokio::test]
    async fn exports_need_the_space_they_write_on_each_disk() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("export");
        let free = output_disk_info(directory.path())
            .await
            .unwrap()
            .unwrap()
            .free;
        let writes = |bytes: u64| {
            vec![
                (target.clone(), bytes / 2),
                (target.join("segments"), bytes - bytes / 2),
            ]
        };
        assert!(check_free_space(&writes(0)).await.is_ok());
        // On one disk, the two together are what counts.
        let error = check_free_space(&writes(free)).await.unwrap_err();
        assert!(error.contains("需要约"), "{error}");
        let huge = [(target.clone(), u64::MAX), (target.join("segments"), 1)];
        assert!(check_free_space(&huge).await.is_err());
    }

    use crate::database::credentials::CredentialCipher;

    #[tokio::test]
    async fn a_video_whose_migration_fails_is_left_for_the_next_start() {
        let pool = crate::database::memory_pool().await;
        sqlx::raw_sql(
            "INSERT INTO videos (room_id, cover, file, note, length, size, status, bvid, title, desc, tags, area, created_at, platform, needs_project)
             VALUES ('1', 'a.jpg', 'a.mp4', '', 30, 1, 1, 'BV1xx', 'Posted', '', '', 21, '2026-01-01T00:00:00+08:00', 'bilibili', 1);
             DROP TABLE uploads;",
        )
        .execute(&pool)
        .await
        .unwrap();
        let db = Arc::new(Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            crate::events::EventBus::new(),
        ));
        let output = tempfile::tempdir().unwrap();

        // Recording its upload fails, so its project must not be kept either.
        create_legacy_projects(db.clone(), output.path().to_path_buf()).await;

        assert!(db.get_projects().await.unwrap().is_empty());
        assert_eq!(db.get_videos_needing_project().await.unwrap().len(), 1);
    }

    fn sample_project() -> ProjectRow {
        ProjectRow {
            id: 0,
            room_id: "1".into(),
            platform: "bilibili".into(),
            title: "t".into(),
            note: String::new(),
            cover: String::new(),
            timeline: Timeline::from_materials(&[(1, 10.0)]).to_json(),
            profile: String::new(),
            status: 0,
            bvid: String::new(),
            created_at: "2026-10-18".into(),
            updated_at: "2026-10-18".into(),
        }
    }

    async fn output_settings_project() -> (Database, ProjectRow) {
        let pool = crate::database::memory_pool().await;
        let db = Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            crate::events::EventBus::new(),
        );
        let project = db.add_project(&sample_project()).await.unwrap();
        (db, project)
    }

    #[tokio::test]
    async fn a_legacy_layer_protects_its_file_and_cannot_be_dropped_by_autosave() {
        let directory = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(directory.path()).await;
        let db = &state.db;
        let mut legacy = sample_project();
        let mut saved: serde_json::Value = serde_json::from_str(&legacy.timeline).unwrap();
        saved["tracks"] = json!([{"id": "video", "items": [{"kind": "video", "material_id": 42}]}]);
        legacy.timeline = saved.to_string();
        let legacy = db.add_project(&legacy).await.unwrap();

        let current = db
            .add_project(&ProjectRow {
                timeline: Timeline::from_materials(&[(42, 8.0)]).to_json(),
                ..sample_project()
            })
            .await
            .unwrap();
        let refs = projects_using(db, 42).await.unwrap();
        assert_eq!(refs.len(), 2);
        assert!(remove_material_from_projects(&state, 42).await.is_err());
        assert_eq!(
            db.get_project(current.id).await.unwrap().timeline,
            current.timeline
        );

        assert!(
            save_editor_timeline(db, legacy.id, Timeline::default(), None)
                .await
                .is_err()
        );
        assert!(delete_project_assets(db, directory.path(), legacy.id)
            .await
            .is_err());
        assert!(export_saved_project(&state, legacy.id).await.is_err());
        assert_eq!(
            db.get_project(legacy.id).await.unwrap().timeline,
            legacy.timeline
        );
        assert!(db.get_tasks().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_empty_project_cover_does_not_claim_the_thumbnail_path() {
        let output = tempfile::tempdir().unwrap();
        let path = output.path().join("cover.jpg");
        assert!(write_cover(&path, "data:image/jpeg;base64,").await.is_err());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn deleting_a_project_only_removes_its_recorded_cover() {
        let (db, previous) = output_settings_project().await;
        let cover = format!("{}/cover.jpg", project_dir(previous.id + 1));
        let project = db
            .add_project(&ProjectRow {
                cover: cover.clone(),
                ..previous
            })
            .await
            .unwrap();
        let output = tempfile::tempdir().unwrap();
        let directory = output.path().join(project_dir(project.id));
        std::fs::create_dir_all(directory.join("user")).unwrap();
        let other = directory.join("user/keep.mp4");
        std::fs::write(&other, b"not ours").unwrap();
        write_cover(&output.path().join(&cover), "data:image/jpeg;base64,YQ==")
            .await
            .unwrap()
            .keep();
        delete_project_assets(&db, output.path(), project.id)
            .await
            .unwrap();
        assert!(!output.path().join(&cover).exists());
        assert_eq!(std::fs::read(&other).unwrap(), b"not ours");

        // Neither a missing row nor a later cover write can claim this file.
        std::fs::write(output.path().join(&cover), b"mine").unwrap();
        assert!(delete_project_assets(&db, output.path(), project.id)
            .await
            .is_err());
        assert!(
            write_cover(&output.path().join(&cover), "data:image/jpeg;base64,YQ==")
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(output.path().join(cover)).unwrap(), b"mine");
    }

    #[test]
    fn overlapping_exports_never_use_or_remove_a_part_file_beside_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("movie.mp4");
        let unrelated = dir.path().join("movie.part.mp4");
        std::fs::write(&target, b"previous").unwrap();
        std::fs::write(&unrelated, b"other material").unwrap();
        let cancelled = export_staging(&target).unwrap();
        let complete = export_staging(&target).unwrap();
        assert_ne!(&*cancelled, &*complete);
        assert_eq!(complete.extension().unwrap(), "mp4");
        assert_eq!(complete.parent(), target.parent());
        let partial = cancelled.to_path_buf();
        drop(cancelled);
        assert!(!partial.exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"previous");
        std::fs::write(&complete, b"complete").unwrap();
        complete.persist(&target).unwrap();
        assert_eq!(std::fs::read(target).unwrap(), b"complete");
        assert_eq!(std::fs::read(unrelated).unwrap(), b"other material");
    }

    #[tokio::test]
    async fn output_settings_patches_preserve_timeline_edits() {
        let (db, project) = output_settings_project().await;
        let bitrate_settings = RenderSettings {
            codec: VideoCodec::H264,
            priority: EncodingPriority::Quality,
            bitrate_kbps: 12_000,
            resolution: crate::project::RenderResolution::Original,
            frame_interpolation: true,
            frame_interpolation_engine: crate::project::FrameInterpolationEngine::AmdFrc,
        };
        // Another dialog and the editor save after this export dialog opened.
        edit_project_timeline(&db, project.id, |timeline| {
            timeline.clips[0].end = 8.0;
            true
        })
        .await
        .unwrap();
        patch_project_output_settings(&db, project.id, bitrate_settings.clone())
            .await
            .unwrap();
        let stored = Timeline::parse(&db.get_project(project.id).await.unwrap().timeline).unwrap();
        assert_eq!(stored.render_settings, bitrate_settings);
        assert_eq!(stored.clips[0].end, 8.0);

        let default_settings = RenderSettings::default();
        patch_project_output_settings(&db, project.id, default_settings.clone())
            .await
            .unwrap();
        let stored = Timeline::parse(&db.get_project(project.id).await.unwrap().timeline).unwrap();
        // Replacing render settings replaces codec, priority and bitrate together.
        assert_eq!(stored.render_settings, default_settings);
        assert_eq!(stored.clips[0].end, 8.0);
    }

    #[tokio::test]
    async fn output_settings_no_op_patches_do_not_write() {
        let (db, project) = output_settings_project().await;
        let timeline = Timeline::parse(&project.timeline).unwrap();
        patch_project_output_settings(&db, project.id, timeline.render_settings)
            .await
            .unwrap();
        let stored = db.get_project(project.id).await.unwrap();
        assert_eq!(stored.timeline, project.timeline);
        assert_eq!(stored.updated_at, project.updated_at);
    }

    #[tokio::test]
    async fn output_settings_invalid_patches_do_not_change_any_field() {
        let (db, project) = output_settings_project().await;
        for bitrate_kbps in [0, 1, 499, 100_001] {
            let settings = RenderSettings {
                bitrate_kbps,
                ..RenderSettings::default()
            };
            let expected_error = settings.validate().unwrap_err();
            let error = patch_project_output_settings(&db, project.id, settings)
                .await
                .unwrap_err();
            assert_eq!(error, expected_error);
            let stored = db.get_project(project.id).await.unwrap();
            assert_eq!(stored.timeline, project.timeline);
            assert_eq!(stored.updated_at, project.updated_at);
        }
    }

    #[tokio::test]
    async fn a_stale_timeline_snapshot_must_retry_against_the_exact_stored_json() {
        let (db, project) = output_settings_project().await;
        let mut stale = TimelineSnapshot::read(&db, project.id).await.unwrap();
        stale.timeline.clips[0].volume = 0.5;

        // Another writer trims the clip and stores valid but noncanonical JSON.
        let mut trimmed = Timeline::parse(&project.timeline).unwrap();
        trimmed.clips[0].end = 8.0;
        let json = format!(" {}\n", trimmed.to_json());
        assert!(db
            .replace_project_timeline(project.id, &project.timeline, &json, "other")
            .await
            .unwrap());
        assert!(!stale.save_if_unchanged(&db).await.unwrap());
        let stored = db.get_project(project.id).await.unwrap();
        assert_eq!(stored.timeline, json);
        assert_eq!(stored.updated_at, "other");

        edit_project_timeline(&db, project.id, |timeline| {
            timeline.clips[0].volume = 0.5;
            true
        })
        .await
        .unwrap();
        let stored = db.get_project(project.id).await.unwrap();
        let timeline = Timeline::parse(&stored.timeline).unwrap();
        assert_eq!(timeline.clips[0].end, 8.0);
        assert_eq!(timeline.clips[0].volume, 0.5);
        assert_ne!(stored.updated_at, "other");
    }

    #[tokio::test]
    async fn a_stale_editor_cannot_overwrite_another_windows_trim() {
        let (db, project) = output_settings_project().await;
        let base = Timeline::parse(&project.timeline).unwrap();
        edit_project_timeline(&db, project.id, |timeline| {
            timeline.clips[0].end = 8.0;
            true
        })
        .await
        .unwrap();
        let mut stale = base.clone();
        stale.clips[0].volume = 0.5;
        let error = save_editor_timeline(&db, project.id, stale, Some(base))
            .await
            .unwrap_err();
        assert!(error.contains("时间轴已在其他窗口修改"));
        let stored = Timeline::parse(&db.get_project(project.id).await.unwrap().timeline).unwrap();
        assert_eq!((stored.clips[0].end, stored.clips[0].volume), (8.0, 1.0));
    }

    #[tokio::test]
    async fn editor_saves_keep_output_settings_switched_elsewhere() {
        let pool = crate::database::memory_pool().await;
        sqlx::raw_sql(
            "INSERT INTO videos (id, room_id, cover, file, note, length, size, status, bvid, title, desc, tags, area, created_at, platform)
             VALUES (1, '1', '', 'a.mp4', '', 10, 1, 0, '', '', '', '', 0, '', 'bilibili');",
        )
        .execute(&pool)
        .await
        .unwrap();
        let db = Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            crate::events::EventBus::new(),
        );
        let editor = Timeline::from_materials(&[(1, 10.0)]);
        let project = db
            .add_project(&ProjectRow {
                id: 0,
                room_id: "1".into(),
                platform: "bilibili".into(),
                title: "t".into(),
                note: String::new(),
                cover: String::new(),
                timeline: editor.to_json(),
                profile: String::new(),
                status: 0,
                bvid: String::new(),
                created_at: "2026-10-18".into(),
                updated_at: "2026-10-18".into(),
            })
            .await
            .unwrap();

        // The upload dialog changes encoding and interpolation during editing.
        edit_project_timeline(&db, project.id, |timeline| {
            timeline.render_settings = RenderSettings {
                codec: VideoCodec::H264,
                priority: EncodingPriority::Quality,
                bitrate_kbps: 12_000,
                resolution: crate::project::RenderResolution::Original,
                frame_interpolation: true,
                frame_interpolation_engine: crate::project::FrameInterpolationEngine::RifeVulkan,
            };
            true
        })
        .await
        .unwrap();
        let mut trimmed = editor.clone();
        trimmed.clips[0].end = 8.0;
        for base in [None, Some(editor)] {
            let saved = save_editor_timeline(&db, project.id, trimmed.clone(), base)
                .await
                .unwrap();
            // Both new and old editors preserve settings saved by the upload dialog.
            assert!(saved.render_settings.frame_interpolation);
            assert_eq!(
                saved.render_settings.frame_interpolation_engine,
                crate::project::FrameInterpolationEngine::RifeVulkan
            );
            assert_eq!(saved.render_settings.codec, VideoCodec::H264);
            assert_eq!(saved.render_settings.priority, EncodingPriority::Quality);
            assert_eq!(saved.render_settings.bitrate_kbps, 12_000);
        }
        let stored = Timeline::parse(&db.get_project(project.id).await.unwrap().timeline).unwrap();
        assert_eq!(stored.clips[0].end, 8.0);
    }

    #[tokio::test]
    async fn editor_saves_drop_clips_of_deleted_materials() {
        let pool = crate::database::memory_pool().await;
        sqlx::raw_sql(
            "INSERT INTO videos (id, room_id, cover, file, note, length, size, status, bvid, title, desc, tags, area, created_at, platform)
             VALUES (1, '1', '', 'a.mp4', '', 10, 1, 0, '', '', '', '', 0, '', 'bilibili');",
        )
        .execute(&pool)
        .await
        .unwrap();
        let db = Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            crate::events::EventBus::new(),
        );
        // Material 2 was deleted while an editor still had a clip of it.
        let editor = Timeline::from_materials(&[(1, 10.0), (2, 5.0)]);
        let project = db
            .add_project(&ProjectRow {
                id: 0,
                room_id: "1".into(),
                platform: "bilibili".into(),
                title: "t".into(),
                note: String::new(),
                cover: String::new(),
                timeline: Timeline::from_materials(&[(1, 10.0)]).to_json(),
                profile: String::new(),
                status: 0,
                bvid: String::new(),
                created_at: "2026-10-18".into(),
                updated_at: "2026-10-18".into(),
            })
            .await
            .unwrap();

        let saved = save_editor_timeline(&db, project.id, editor, None)
            .await
            .unwrap();

        assert_eq!(saved.material_ids(), vec![1]);
        let stored = Timeline::parse(&db.get_project(project.id).await.unwrap().timeline).unwrap();
        assert_eq!(stored.material_ids(), vec![1]);
    }

    #[test]
    fn a_render_is_identified_by_effective_encoding_and_interpolation() {
        let mut timeline = Timeline::from_materials(&[(1, 10.0)]);
        let pipeline = hwaccel::RenderPipeline::cpu("libx265");
        let hash = upload_render_hash(&timeline, pipeline, "");
        assert_eq!(hash, upload_render_hash(&timeline, pipeline, ""));
        assert_ne!(
            hash,
            upload_render_hash(&timeline, hwaccel::RenderPipeline::cpu("hevc_nvenc"), "")
        );
        assert_ne!(
            hash,
            upload_render_hash(&timeline, hwaccel::RenderPipeline::gpu("libx265"), "")
        );

        let mut extra = format!("encoder:libx265\nrenderer:{}\n", pipeline.cache_identity());
        extra.push_str(&serde_json::to_string(&timeline.render_settings).unwrap());
        extra.push('\0');
        assert_ne!(hash, timeline.render_hash(&extra));
        extra.push_str(
            &serde_json::to_string(&hwaccel::project_quality_args(
                "libx265",
                &timeline.render_settings,
            ))
            .unwrap(),
        );
        extra.push('\0');
        assert_eq!(hash, timeline.render_hash(&extra));

        timeline.render_settings.frame_interpolation = true;
        assert_ne!(hash, upload_render_hash(&timeline, pipeline, ""));
    }

    #[test]
    fn exports_keep_the_mp4_extension_the_encoder_writes() {
        assert_eq!(mp4_path("a/b.mp4".into()), PathBuf::from("a/b.mp4"));
        assert_eq!(mp4_path("a/b.MP4".into()), PathBuf::from("a/b.MP4"));
        assert_eq!(mp4_path("a/b".into()), PathBuf::from("a/b.mp4"));
        // A dot in the name is not an extension to replace.
        assert_eq!(mp4_path("a/v1.2".into()), PathBuf::from("a/v1.2.mp4"));
    }

    #[tokio::test]
    async fn linked_recording_is_read_only_even_through_an_export_alias() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let source = root.path().join("OBS 原片.mp4");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4");
        std::fs::copy(&fixture, &source).unwrap();
        let adjacent = source.with_extension("jpg");
        std::fs::write(&adjacent, b"user artwork").unwrap();
        let video = crate::handlers::video::import_external_video(
            state.clone(),
            "import".into(),
            source.to_string_lossy().into_owned(),
            "OBS".into(),
        )
        .await
        .unwrap();
        let output = output_dir(&state).await;
        assert_eq!(checked_material_path(&output, &video).unwrap(), source);
        assert!(local_path(&output, &video.external_path).is_err());
        let project = create_project(state.clone(), String::new(), vec![video.id])
            .await
            .unwrap()
            .project;
        let timeline = Timeline::parse(&project.timeline).unwrap();
        let materials = materials_by_id(&state, &timeline.material_ids())
            .await
            .unwrap();
        let job = ExportJob::new(&output, timeline.clone(), &materials, None);
        assert_eq!(job.files[&video.id], source);
        let cover = project_cover_file(&state, &project).await.unwrap();
        assert_eq!(cover, output.join(&video.cover));
        assert_eq!(std::fs::read(&adjacent).unwrap(), b"user artwork");
        get_project_frame_rate(state.clone(), vec![video.id], Some(true))
            .await
            .unwrap();
        get_material_peaks(state.clone(), video.id).await.unwrap();
        assert!(crate::material::peaks_path(&output.join(&video.file)).is_file());
        assert!(!crate::material::peaks_path(&source).exists());

        let alias = output.join("..").join(source.file_name().unwrap());
        let rejected = export_project(
            state.clone(),
            "export".into(),
            project.id,
            timeline.clone(),
            alias.to_string_lossy().into_owned(),
            None,
        )
        .await
        .err()
        .unwrap();
        assert!(rejected.contains("不能覆盖"), "{rejected}");
        assert!(state.db.get_tasks().await.unwrap().is_empty());
        assert_eq!(
            std::fs::read(&source).unwrap(),
            std::fs::read(&fixture).unwrap()
        );

        let previous = upload_source_identity(&timeline, &materials).await.unwrap();
        std::fs::write(&source, b"replacement").unwrap();
        let replacement = upload_source_identity(&timeline, &materials).await.unwrap();
        assert_ne!(previous, replacement);
        std::fs::remove_file(&source).unwrap();
        assert!(upload_source_identity(&timeline, &materials).await.is_err());
        assert!(checked_material_path(&output, &video).is_err());
    }

    #[tokio::test]
    async fn existing_videos_get_one_project_each_with_their_upload_state() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrations = crate::get_migrations();
        let (before, after): (Vec<_>, Vec<_>) =
            migrations.into_iter().partition(|m| m.version < 18);
        for migration in before {
            sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
        }
        sqlx::raw_sql(
            "INSERT INTO videos (room_id, cover, file, note, length, size, status, bvid, title, desc, tags, area, created_at, platform)
             VALUES ('1', 'a.jpg', 'a.mp4', 'note', 30, 1, 1, 'BV1xx', 'Posted', 'desc', 'tag', 21, '2026-01-01T00:00:00+08:00', 'bilibili'),
                    ('1', 'b.jpg', 'b.mp4', '', 12, 1, 0, '', '', '', '', 0, '2026-01-02T00:00:00+08:00', 'bilibili');",
        )
        .execute(&pool)
        .await
        .unwrap();
        for migration in after {
            sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
        }
        let db = Arc::new(Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            crate::events::EventBus::new(),
        ));
        let output = tempfile::tempdir().unwrap();

        create_legacy_projects(db.clone(), output.path().to_path_buf()).await;
        // Running again, as on every startup, must not duplicate projects.
        create_legacy_projects(db.clone(), output.path().to_path_buf()).await;

        let mut projects = db.get_projects().await.unwrap();
        projects.sort_by_key(|project| project.id);
        assert_eq!(projects.len(), 2);
        let posted = &projects[0];
        assert_eq!((posted.title.as_str(), posted.status), ("Posted", 1));
        assert_eq!(
            (posted.bvid.as_str(), posted.note.as_str()),
            ("BV1xx", "note")
        );
        // Its submission is listed with the other uploads.
        let uploads = db.get_uploads().await.unwrap();
        assert_eq!(uploads.len(), 1);
        assert_eq!(
            (
                uploads[0].source.as_str(),
                uploads[0].source_id,
                uploads[0].status.as_str(),
                uploads[0].bvid.as_str()
            ),
            ("project", posted.id, "posted", "BV1xx")
        );
        let timeline = Timeline::parse(&posted.timeline).unwrap();
        assert_eq!(timeline.clips.len(), 1);
        // The file cannot be probed, so the stored whole-second length is used.
        assert_eq!(
            (timeline.clips[0].start, timeline.clips[0].end),
            (0.0, 30.0)
        );
        let unposted = &projects[1];
        assert_eq!((unposted.title.as_str(), unposted.status), ("b", 0));
        assert_eq!(Timeline::parse(&unposted.timeline).unwrap().clips.len(), 1);

        // Videos created from now on are materials only.
        db.add_video(&VideoRow {
            id: 0,
            room_id: "1".into(),
            cover: String::new(),
            file: "c.mp4".into(),
            external_path: String::new(),
            note: String::new(),
            length: 1,
            size: 1,
            status: 0,
            bvid: String::new(),
            title: String::new(),
            desc: String::new(),
            tags: String::new(),
            area: 0,
            created_at: String::new(),
            platform: "bilibili".into(),
            live_id: "live".into(),
            source: String::new(),
            duration: 1.0,
            danmu_embedded: false,
        })
        .await
        .unwrap();
        create_legacy_projects(db.clone(), output.path().to_path_buf()).await;
        assert_eq!(db.get_projects().await.unwrap().len(), 2);
    }
}
