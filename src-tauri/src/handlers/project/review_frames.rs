//! Read-only review of a saved cut. Sample its main video without exporting
//! a project or filling the render cache.
use super::*;
use crate::project::timeline_frame as frame_at;
use base64::{engine::general_purpose::STANDARD, Engine};
use native_overlay::cover::PreviewFrame;
use serde_json::Value;
use std::time::Duration;

mod auto;
mod window;
pub(crate) use window::{Window, MAX_WINDOW_FRAMES, MAX_WINDOW_SAMPLES};

const MAX_EDGE: u32 = 960;
const MAX_FRAMES: usize = 5;
const MAX_SOURCES: usize = 32;
const MAX_SOURCE_JPEG_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_TIMELINE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Layout {
    size: (u32, u32),
    max_edge: u32,
    tiles: usize,
}

impl Layout {
    fn new((width, height): (u32, u32), contact_sheet: bool) -> Self {
        let max_edge = if contact_sheet { auto::EDGE } else { MAX_EDGE };
        let scale = (f64::from(max_edge) / f64::from(width.max(height))).min(1.);
        let resize = |side| (f64::from(side) * scale).round().max(1.) as u32;
        Self {
            size: (resize(width), resize(height)),
            max_edge,
            tiles: if contact_sheet { auto::TILES } else { 1 },
        }
    }

    // A full sheet uses 4×6 landscape or 6×4 portrait tiles. Trim unused
    // rows and columns on the final sheet; only trailing cells can be blank.
    fn grid(self, count: usize) -> (u32, u32) {
        let columns = (count as u32).min(if self.size.0 >= self.size.1 { 4 } else { 6 });
        (columns, (count as u32).div_ceil(columns))
    }

    fn sheets(self, frames: &[u64]) -> Vec<Value> {
        frames
            .chunks(self.tiles)
            .map(|frames| {
                let (columns, rows) = self.grid(frames.len());
                json!({"columns":columns, "rows":rows, "frames":frames})
            })
            .collect()
    }
}

struct Sample {
    frame: u64,
    material: i64,
    time: f64,
    jpeg: Vec<u8>,
}

fn samples(timeline: &Timeline, frames: &[u64], fps: f64) -> Result<Vec<Sample>, String> {
    frames
        .iter()
        .map(|&frame| {
            let (clip, time) = timeline
                .main_picture(fps, frame)
                .ok_or_else(|| format!("No clip at project frame {frame}"))?;
            Ok(Sample {
                frame,
                material: clip.material_id,
                time,
                jpeg: Vec::new(),
            })
        })
        .collect()
}

struct Source {
    material: VideoRow,
    probe: ffmpeg_utils::MediaProbe,
}

async fn load_source(
    state: &State,
    output: &Path,
    sources: &mut HashMap<i64, Source>,
    id: i64,
) -> Result<(), String> {
    if sources.contains_key(&id) {
        return Ok(());
    }
    if sources.len() >= MAX_SOURCES {
        return Err(format!(
            "Preview supports at most {MAX_SOURCES} video sources"
        ));
    }
    let row = state
        .db
        .get_video(id)
        .await
        .map_err(|_| format!("Unknown material {id}"))?;
    let path = checked_material_path(output, &row)?;
    let probe = ffmpeg_utils::probe_local_media_details(&path)
        .await
        .map_err(|_| format!("Cannot probe local material {id}"))?;
    let (w, h) = probe.display_dimensions;
    if w.min(h) == 0
        || w.max(h) > 8192
        || u64::from(w) * u64::from(h) > 16_777_216
        || !probe.metadata.duration.is_finite()
        || probe.metadata.duration <= 0.
    {
        return Err(format!(
            "Unsupported video dimensions or duration for material {id}"
        ));
    }
    sources.insert(
        id,
        Source {
            material: row,
            probe,
        },
    );
    Ok(())
}

async fn decode(
    output: &Path,
    sources: &HashMap<i64, Source>,
    samples: &mut [Sample],
    max_edge: u32,
) -> Result<(), String> {
    let mut groups = HashMap::<i64, Vec<&mut Sample>>::new();
    for sample in samples {
        groups.entry(sample.material).or_default().push(sample);
    }
    let mut remaining = MAX_SOURCE_JPEG_BYTES;
    for (id, mut group) in groups {
        let source = &sources[&id];
        // Hold the last picture for trailing audio, as the export does.
        let last = (crate::ffmpeg::project::picture_end(&source.probe) - 0.001).max(0.);
        // Preserve request order even when several clips share a source.
        for batch in group.chunks_mut(10) {
            let path = checked_material_path(output, &source.material)?;
            let times: Vec<_> = batch.iter().map(|s| s.time.min(last)).collect();
            let pictures =
                ffmpeg_utils::extract_local_jpeg_previews(&path, &times, Some(3), max_edge)
                    .await
                    .map_err(|e| format!("Cannot sample material {id}: {e}"))?;
            for (sample, jpeg) in batch.iter_mut().zip(pictures) {
                remaining = remaining
                    .checked_sub(jpeg.len())
                    .ok_or("Preview source pictures exceed 32 MiB")?;
                sample.jpeg = jpeg;
            }
        }
    }
    Ok(())
}

/// Sample the central area and ignore letterboxing at the outer edges.
fn dark_center((width, height): (u32, u32), luma: &[u8]) -> bool {
    let (w, h) = (width as usize, height as usize);
    let step = (w.max(h) / 320).max(1);
    let mut center = 0;
    let mut lit = 0;
    for y in (step..h).step_by(step) {
        for x in (step..w).step_by(step) {
            if (4..20).contains(&(x * 24 / w)) && (3..11).contains(&(y * 14 / h)) {
                center += 1;
                lit += usize::from(luma[y * w + x] > 22);
            }
        }
    }
    center > 0 && lit * 100 < center
}

fn render(
    samples: Vec<Sample>,
    fps: f64,
    layout: Layout,
    mut changes: Option<&mut window::Changes>,
    cancelled: impl Fn() -> bool,
) -> Result<(Vec<Value>, Value), String> {
    let size = layout.size;
    let mut dark = Vec::new();
    let mut parts = Vec::with_capacity(samples.len().div_ceil(layout.tiles));
    let mut picture = |sample: &Sample| {
        if cancelled() {
            return Err("Preview cancelled".into());
        }
        let mut picture = PreviewFrame::new(size, Some(&sample.jpeg))?;
        let pixels = picture.luma()?;
        if dark_center(size, &pixels) {
            dark.push(sample.frame);
        }
        if let Some(changes) = &mut changes {
            changes.add(pixels);
        }
        Ok::<_, String>(picture)
    };
    for chunk in samples.chunks(layout.tiles) {
        let jpeg = if let [scene] = chunk {
            picture(scene)?.jpeg()?
        } else {
            let (columns, rows) = layout.grid(chunk.len());
            let mut sheet = PreviewFrame::new((columns * size.0, rows * size.1), None)?;
            for (i, scene) in chunk.iter().enumerate() {
                let origin = (i as u32 % columns * size.0, i as u32 / columns * size.1);
                sheet.tile(picture(scene)?, origin);
            }
            sheet.jpeg()?
        };
        if jpeg.len() > 1024 * 1024 {
            return Err("Preview JPEG exceeds 1 MiB".into());
        }
        parts.push(json!({"type":"image", "mimeType":"image/jpeg", "data":STANDARD.encode(jpeg)}));
    }
    // Do not let several samples from a single dark transition crowd out later cuts.
    dark.sort_unstable();
    dark.dedup_by(|a, b| a.abs_diff(*b) < (fps * 0.75).ceil() as u64);
    dark.truncate(8);
    Ok((parts, json!({"dark_center_frames":dark})))
}

pub(crate) enum Request {
    Explicit(Vec<u64>),
    Automatic(usize),
    Window(Window),
}

pub(crate) async fn preview_project_frames(
    state: &State,
    id: i64,
    request: Request,
) -> Result<Value, String> {
    if matches!(&request, Request::Explicit(frames) if !(1..=MAX_FRAMES).contains(&frames.len())) {
        return Err(format!("Expected 1 to {MAX_FRAMES} project frames"));
    }
    tokio::time::timeout(Duration::from_secs(30), preview(state, id, request))
        .await
        .map_err(|_| "Project preview timed out".to_string())?
}

async fn load_timeline(
    state: &State,
    output: &Path,
    sources: &mut HashMap<i64, Source>,
    raw: &str,
) -> Result<(Timeline, f64), String> {
    if raw.len() > MAX_TIMELINE_BYTES {
        return Err("Timeline too large for frame review".into());
    }
    let timeline = Timeline::parse(raw)?;
    if !(1..=256).contains(&timeline.clips.len()) {
        return Err("Empty or overly complex project for frame review".into());
    }
    saved_export::check_structure(&timeline)?;
    for clip in &timeline.clips {
        load_source(state, output, sources, clip.material_id).await?;
    }
    timeline.validate(|id| sources.get(&id).map(|s| s.probe.playback_duration()))?;
    let fps = project_frame_rate(
        timeline
            .clips
            .iter()
            .map(|c| sources[&c.material_id].probe.metadata.fps),
    );
    if !(1.0..=60.).contains(&fps) {
        return Err("Unsupported project frame rate".into());
    }
    Ok((timeline, fps))
}

async fn preview(state: &State, id: i64, request: Request) -> Result<Value, String> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let slot = SLOTS.acquire().await.map_err(|e| e.to_string())?;
    let operation = crate::material::output_operation().await;
    let saved = state
        .db
        .get_project(id)
        .await
        .map_err(|_| format!("Unknown project {id}"))?;
    let output = output_dir(state).await;
    let mut sources = HashMap::new();
    let (timeline, fps) = load_timeline(state, &output, &mut sources, &saved.timeline).await?;
    let revision = crate::project::timeline_revision(id, &saved.timeline, fps);
    let duration_frames = frame_at(timeline.duration(), fps);
    let contact_sheet = !matches!(request, Request::Explicit(_));
    let mut changes = matches!(request, Request::Window(_)).then(window::Changes::default);
    let auto::Selection {
        frames,
        mut metadata,
        mut warnings,
    } = match request {
        Request::Explicit(frames) => auto::Selection {
            frames,
            metadata: json!({}),
            warnings: vec![],
        },
        Request::Automatic(page) => auto::select(&timeline, fps, duration_frames, page)?,
        Request::Window(window) => window.select(fps, duration_frames)?,
    };
    if frames.iter().any(|&frame| frame >= duration_frames) {
        return Err(format!(
            "Expected zero-based frames below {duration_frames}"
        ));
    }
    let first = &sources[&timeline.clips[0].material_id].probe;
    let canvas = hwaccel::output_dimensions_from_probe(first, Some(&timeline.render_settings));
    let layout = Layout::new(canvas, contact_sheet);
    let mut frames_to_draw = samples(&timeline, &frames, fps)?;
    decode(&output, &sources, &mut frames_to_draw, layout.max_edge).await?;

    // Keep the slot until the Skia worker actually stops on cancellation.
    let (send, receive) = oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let _guards = (operation, slot);
        let result = render(frames_to_draw, fps, layout, changes.as_mut(), || {
            send.is_closed()
        });
        let _ = send.send((result, changes.map(window::Changes::report)));
    });
    let (result, change_hint) = receive.await.map_err(|_| "Project preview worker failed")?;
    let (parts, mut layout_review) = result?;
    let windows = window::dark_cut_windows(
        &metadata["coverage"],
        &layout_review["dark_center_frames"],
        fps,
        duration_frames,
    );
    if !windows.is_empty() {
        layout_review["dark_cut_windows"] = Value::Array(windows);
        warnings.push("A dark sample was found near a cut. Inspect dark_cut_windows with window to check its duration.");
    }
    warnings.push("Downscaled JPEG review. Timing and colors may differ from the export.");
    if contact_sheet {
        metadata["sheets"] = json!(layout.sheets(&frames));
    }
    if let Some(hint) = change_hint {
        metadata["window"]["change_hint"] = hint;
    }
    metadata["project_id"] = json!(id);
    metadata["revision"] = json!(revision);
    metadata["fps"] = json!(fps);
    metadata["duration_frames"] = json!(duration_frames);
    metadata["width"] = json!(layout.size.0);
    metadata["height"] = json!(layout.size.1);
    metadata["frames"] = json!(frames);
    metadata["frame_count"] = json!(frames.len());
    metadata["layout_review"] = layout_review;
    metadata["warnings"] = json!(warnings);
    Ok(json!({"response":metadata, "parts":parts}))
}

#[cfg(test)]
mod tests;
