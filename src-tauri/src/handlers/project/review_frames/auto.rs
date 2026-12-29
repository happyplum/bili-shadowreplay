//! Select on the absolute output grid, not in source seconds. The plan is
//! rebuilt from the saved revision on each request; only one page is rendered.
use super::*;
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;

pub(super) const EDGE: u32 = 320;
pub(super) const TILES: usize = 24;
const PAGE_SIZE: usize = TILES * 4;

#[derive(Default)]
struct Page {
    frames: BTreeSet<u64>,
    cuts: Vec<u64>,
}

pub(super) struct Selection {
    pub frames: Vec<u64>,
    pub metadata: Value,
    pub warnings: Vec<&'static str>,
}

// Spend spare first-page tiles on the largest gaps without displacing a cut.
fn pacing_samples(frames: &mut BTreeSet<u64>, main_end: u64, fps: f64) -> Vec<u64> {
    let mut added = Vec::new();
    let threshold = frame_at(8., fps).max(1);
    while frames.len() < PAGE_SIZE && added.len() < 8 {
        let Some((a, b)) = frames
            .range(..main_end)
            .copied()
            .zip(frames.range(..main_end).copied().skip(1))
            .max_by_key(|(a, b)| b - a)
        else {
            break;
        };
        if b - a <= threshold {
            break;
        }
        let frame = a.midpoint(b);
        frames.insert(frame);
        added.push(frame);
    }
    added.sort_unstable();
    added
}

pub(super) fn select(
    timeline: &Timeline,
    fps: f64,
    duration: u64,
    page: usize,
) -> Result<Selection, String> {
    let last = duration
        .checked_sub(1)
        .ok_or("Project has no video frames")?;
    let mut events = Vec::new();
    let mut cuts = 0;
    let mut unsampled_cuts = 0;
    for pair in timeline.placed().windows(2) {
        let (left, right) = (pair[0].clip, pair[1].clip);
        // A continuous split is not a cut.
        if left.continues_into(right, fps) {
            continue;
        }
        cuts += 1;
        let at = frame_at(pair[1].offset, fps);
        if at == frame_at(pair[0].offset, fps)
            || at == frame_at(pair[1].offset + right.duration(), fps)
        {
            unsampled_cuts += 1;
        } else {
            events.push(at);
        }
    }
    let mut first = Page::default();
    for at in [0, duration / 2, last] {
        first
            .frames
            .extend(at.saturating_sub(1)..=(at + 1).min(last));
    }
    let mut pages = vec![first];
    // Keep the neighboring frames and the following reaction together.
    let reaction = (fps * 0.5).round() as u64;
    for at in events {
        let window = BTreeSet::from([
            at.saturating_sub(1),
            at,
            (at + 1).min(last),
            (at + reaction).min(last),
        ]);
        let current = pages.last().unwrap();
        if current.frames.len() + window.difference(&current.frames).count() > PAGE_SIZE {
            pages.push(Page::default());
        }
        let current = pages.last_mut().unwrap();
        current.frames.extend(window);
        current.cuts.push(at);
    }
    let total_pages = pages.len();
    let mut selected = pages
        .into_iter()
        .nth(page)
        .ok_or_else(|| format!("Expected zero-based review page below {total_pages}"))?;
    let next_page = (page + 1 < total_pages).then_some(page + 1);
    let mut warnings = vec!["Sampling only. Review playback and audio in the editor."];
    let pacing = if page == 0 {
        pacing_samples(&mut selected.frames, duration, fps)
    } else {
        Vec::new()
    };
    if total_pages > 1 {
        warnings.push("Partial page. Review the remaining pages of this revision.");
    }
    if unsampled_cuts > 0 {
        warnings.push("Some sides of cuts have no output frame at this frame rate.");
    }
    Ok(Selection {
        frames: selected.frames.into_iter().collect(),
        metadata: json!({
            "page":page, "total_pages":total_pages, "next_page":next_page,
            "coverage": {
                "cuts_total": cuts, "cut_frames": selected.cuts,
                "pacing_frames": pacing,
                "unsampled_cuts": unsampled_cuts
            }
        }),
        warnings,
    })
}
