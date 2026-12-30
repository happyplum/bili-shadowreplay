import type { ProjectTimeline, RenderResolution, RenderSettings, TimelineClip } from "./interface";

// Clips follow one another on the main track. Return new snapshots for undo
// and keep edits on the same whole-frame grid as the renderer.

export const MIN_CLIP_DURATION = 0.1;
/** Ignore floating point noise near frame and clip boundaries. */
const EPSILON = 1e-6;

export interface PlacedClip {
  clip: TimelineClip;
  index: number;
  /** Project time where the clip starts. */
  offset: number;
  duration: number;
}

function newId(): string {
  const random = globalThis.crypto?.randomUUID?.() ?? `${Math.random().toString(36).slice(2)}${Date.now().toString(36)}`;
  return random.replace(/-/g, "").slice(0, 12);
}

export function defaultRenderSettings(): RenderSettings {
  return { codec: "hevc", priority: "speed", bitrate_kbps: 10000, resolution: "original" };
}

export function canStreamCopy(settings: RenderSettings, singleOriginalClip: boolean) {
  return singleOriginalClip && settings.resolution === "original" && !settings.frame_interpolation;
}

/** Fixed canvases in selector order, mirroring RenderResolution::dimensions. */
export const RENDER_PRESETS = {
  "4k": { label: "4K", width: 3840, height: 2160 },
  "2k": { label: "2K", width: 2560, height: 1440 },
  "1080p": { label: "1080p", width: 1920, height: 1080 },
  portrait: { label: "竖屏 9:16", width: 1080, height: 1920 },
  square: { label: "方形 1:1", width: 1080, height: 1080 },
} satisfies Record<Exclude<RenderResolution, "original">, { label: string; width: number; height: number }>;

/** YUV 4:2:0 output requires even sizes. */
export function renderDimensions(resolution: RenderResolution, sourceWidth: number, sourceHeight: number): { width: number; height: number } {
  if (resolution === "original") {
    const even = (value: number) => Math.ceil(Math.max(2, Number.isFinite(value) ? value : 2) / 2) * 2;
    return { width: even(sourceWidth), height: even(sourceHeight) };
  }
  const { width, height } = RENDER_PRESETS[resolution];
  return { width, height };
}

/** A timeline can omit the default output settings. */
export function normalizeRenderSettings(value: RenderSettings = defaultRenderSettings()): RenderSettings {
  const { codec, priority, bitrate_kbps, resolution, frame_interpolation, frame_interpolation_engine } = value;
  return {
    codec, priority, bitrate_kbps, resolution,
    ...(value.stream_copy ? { stream_copy: true } : {}),
    ...(frame_interpolation ? { frame_interpolation: true } : {}),
    ...(frame_interpolation_engine === "amd_frc" || frame_interpolation_engine === "rife_vulkan" ? { frame_interpolation_engine } : {}),
  };
}

export function emptyTimeline(): ProjectTimeline {
  return { clips: [], render_settings: defaultRenderSettings() };
}

export function parseTimeline(json: string): ProjectTimeline {
  const value: ProjectTimeline = JSON.parse(json);
  if (!Array.isArray(value?.clips)) throw new Error("时间轴数据无效");
  return {
    clips: value.clips.map(({ id, material_id, start, end, volume }) => ({
      id, material_id, start, end, ...(volume == null ? {} : { volume }),
    })),
    render_settings: normalizeRenderSettings(value.render_settings),
  };
}

export function timelineMaterials(timeline: ProjectTimeline): Set<number> {
  return new Set(timeline.clips.map((clip) => clip.material_id));
}

function clipDuration(clip: TimelineClip): number {
  return Math.max(0, clip.end - clip.start);
}

export function placeClips(timeline: ProjectTimeline): PlacedClip[] {
  let offset = 0;
  return timeline.clips.map((clip, index) => {
    const duration = clipDuration(clip);
    const placed = { clip, index, offset, duration };
    offset += duration;
    return placed;
  });
}

/** How long the clips of the main track last together. */
export function timelineDuration(timeline: ProjectTimeline): number {
  return timeline.clips.reduce((total, clip) => total + clipDuration(clip), 0);
}

/** The clip shown at project time `time`; at a cut, the later one. */
export function clipAt(timeline: ProjectTimeline, time: number): PlacedClip | null {
  const placed = placeClips(timeline);
  for (const item of placed) {
    if (time < item.offset + item.duration - EPSILON) return item;
  }
  return placed[placed.length - 1] ?? null;
}

/** Translate a saved cut's first source frame into the open editor's clock.
 * If footage is repeated, prefer the occurrence under the playhead. */
export function cutStartInTimeline(placed: PlacedClip[], first: TimelineClip, currentClipId?: string): number | null {
  let earliest: number | null = null;
  for (const { clip, offset } of placed) {
    if (clip.material_id !== first.material_id) continue;
    if (first.start < clip.start - EPSILON || first.start >= clip.end - EPSILON) continue;
    const position = offset + Math.max(0, first.start - clip.start);
    if (clip.id === currentClipId) return position;
    earliest ??= position;
  }
  return earliest;
}

export interface TimelineRange {
  start: number;
  end: number;
}

/** Match the saved source frames, even if the open timeline was split or trimmed. */
export function cutRangesInTimeline(placed: PlacedClip[], parts: TimelineClip[], currentClipId?: string): TimelineRange[] {
  const ranges: TimelineRange[] = [];
  for (const part of parts) {
    const matches = [];
    const previousEnd = ranges[ranges.length - 1]?.end;
    for (const { clip, offset } of placed) {
      if (clip.material_id !== part.material_id) continue;
      const start = Math.max(clip.start, part.start);
      const end = Math.min(clip.end, part.end);
      if (end - start <= EPSILON) continue;
      const shift = offset - clip.start;
      // Follow adjacent parts of a cut. For repeated footage, otherwise use
      // the same preference as clicking its name.
      const adjacent = previousEnd !== undefined && Math.abs(start + shift - previousEnd) < EPSILON;
      matches.push({ start, end, shift, priority: adjacent ? 0 : clip.id === currentClipId ? 1 : 2 });
    }
    matches.sort((a, b) => a.start - b.start || a.priority - b.priority);
    let cursor = part.start;
    for (const { start, end, shift } of matches) {
      if (end <= cursor + EPSILON) continue;
      ranges.push({ start: Math.max(start, cursor) + shift, end: end + shift });
      cursor = end;
    }
  }

  // Draw adjoining or overlapping portions once, with no seams or darker tint.
  const merged: TimelineRange[] = [];
  for (const range of ranges.sort((a, b) => a.start - b.start)) {
    const last = merged[merged.length - 1];
    if (last && range.start <= last.end + EPSILON) last.end = Math.max(last.end, range.end);
    else merged.push(range);
  }
  return merged;
}

/**
 * A length this close to whole frames is them: material lengths are rounded,
 * as is the frame rate, so a file of 360 frames at 30000/1001 FPS lasts
 * 359.9996 frames at 29.97.
 */
const FRAME_TOLERANCE = 0.01;

/** Reordering or splitting a clip does not change the project's frame rate. */
export function frameRateQuery(timeline: ProjectTimeline): { materialIds: number[] } {
  return { materialIds: [...timelineMaterials(timeline)].sort((a, b) => a - b) };
}

/** Preview marks are project times, not edits. Keep their positions across frame rate changes. */
export interface PreviewMarks {
  start?: number;
  end?: number;
}

/** Moving one mark past the other drops the old mark. Equal marks preview a single frame. */
export function markPreview(marks: PreviewMarks, edge: "start" | "end", time: number): PreviewMarks {
  if (edge === "start" && marks.end != null && time > marks.end) return { start: time };
  if (edge === "end" && marks.start != null && time < marks.start) return { end: time };
  return { ...marks, [edge]: time };
}

/** Zero-based project frames. A partial final frame counts, but the end itself is not a frame. */
export function previewFrames(duration: number, fps: number) {
  if (!(duration > 0 && fps > 0 && Number.isFinite(duration * fps))) return null;
  const count = Math.max(1, Math.ceil(duration * fps - EPSILON));
  const clamp = (frame: number) => Math.max(0, Math.min(frame, count - 1));
  const at = (time: number) => clamp(Math.floor(time * fps + EPSILON));
  const timeOf = (frame: number) => clamp(frame) / fps;
  return {
    count,
    at,
    timeOf,
    step(time: number, direction: -1 | 1) {
      // From the exact project end, step back onto the last frame, not past it.
      return timeOf((time >= duration ? count : at(time)) + direction);
    },
    range(marks: PreviewMarks) {
      if (marks.start == null && marks.end == null) return null;
      const from = at(marks.start ?? 0);
      const to = at(marks.end ?? duration);
      // The out frame is included; the clock runs up to the next boundary.
      return { from, to, start: timeOf(from), last: timeOf(to), end: Math.min(duration, (to + 1) / fps) };
    },
  };
}

/** Frames at `fps` of `duration`, short of what does not make a whole frame. */
function wholeFrames(duration: number, fps: number): number {
  return Math.floor(duration * fps + FRAME_TOLERANCE);
}

/**
 * `timeline` with every clip shortened to whole frames at `fps`, by less than
 * one; `timeline` itself when they all are, or without a frame rate.
 */
export function snapClips(timeline: ProjectTimeline, fps: number): ProjectTimeline {
  if (!(fps > 0)) return timeline;
  let changed = false;
  const clips = timeline.clips.map((clip) => {
    const frames = wholeFrames(clipDuration(clip), fps);
    if (Math.abs(clipDuration(clip) * fps - frames) < EPSILON || frames < 1) return clip;
    changed = true;
    return { ...clip, end: clip.start + frames / fps };
  });
  return changed ? { ...timeline, clips } : timeline;
}

function replaceClip(timeline: ProjectTimeline, clip: TimelineClip): ProjectTimeline {
  return { ...timeline, clips: timeline.clips.map((item) => (item.id === clip.id ? clip : item)) };
}

/** Insert `clips` at `index`, each shortened to whole frames at `fps`. */
export function insertClips(
  timeline: ProjectTimeline,
  clips: Omit<TimelineClip, "id">[],
  index: number,
  fps: number,
): ProjectTimeline {
  const added = clips
    .map((clip) => (fps > 0 ? { ...clip, end: clip.start + wholeFrames(clip.end - clip.start, fps) / fps } : clip))
    .filter((clip) => clip.end - clip.start >= MIN_CLIP_DURATION)
    .map((clip) => ({ ...clip, id: newId() }));
  if (!added.length) return timeline;
  const next = [...timeline.clips];
  next.splice(Math.max(0, Math.min(index, next.length)), 0, ...added);
  return { ...timeline, clips: next };
}

export function removeClips(timeline: ProjectTimeline, clipIds: readonly string[]): ProjectTimeline {
  const selected = new Set(clipIds);
  const clips = timeline.clips.filter((clip) => !selected.has(clip.id));
  return clips.length === timeline.clips.length ? timeline : { ...timeline, clips };
}

/** The parts that cannot be merged independently, as in Timeline::same_structure. */
function structure(timeline: ProjectTimeline) {
  return JSON.stringify(timeline.clips);
}

/** Adopt another editor's cut only when there is no local draft to lose. */
export function mergeRemoteTimeline(
  local: ProjectTimeline,
  base: ProjectTimeline,
  remote: ProjectTimeline,
  clean = local === base || JSON.stringify(local) === JSON.stringify(base),
): ProjectTimeline {
  const saved = structure(remote);
  if (saved !== structure(base)) {
    if (clean) return remote;
    // Deleting library sources also changes the structure. Replay just the
    // supported backend edits on the base before deciding this is a conflict.
    const expected = mergeSavedEdits(base, base, remote);
    if (saved !== structure(expected) && saved !== structure(local)) {
      throw new Error("时间轴已在其他窗口修改。请先保留本地修改，再重新载入切片。");
    }
  }
  return mergeSavedEdits(local, base, remote);
}

/** Refresh render settings and remove all uses of deleted library materials, including local splits. */
export function mergeSavedEdits(
  local: ProjectTimeline,
  base: ProjectTimeline,
  remote: ProjectTimeline,
): ProjectTimeline {
  const remaining = timelineMaterials(remote);
  const removed = new Set([...timelineMaterials(base)].filter((id) => !remaining.has(id)));
  const clips = removed.size ? local.clips.filter((clip) => !removed.has(clip.material_id)) : local.clips;
  const renderChanged = JSON.stringify(remote.render_settings) !== JSON.stringify(local.render_settings);
  if (clips.length === local.clips.length && !renderChanged) return local;
  return { ...local, clips, render_settings: remote.render_settings };
}

/** Insert the selected clips in their original order. The index counts only unselected clips. */
export function moveTimelineSelection(
  timeline: ProjectTimeline,
  clipIds: readonly string[],
  mainIndex: number,
): ProjectTimeline {
  if (!Number.isFinite(mainIndex)) return timeline;
  const ids = new Set(clipIds);
  const selected = timeline.clips.filter((clip) => ids.has(clip.id));
  if (!selected.length) return timeline;
  const clips = timeline.clips.filter((clip) => !ids.has(clip.id));
  clips.splice(Math.max(0, Math.min(mainIndex, clips.length)), 0, ...selected);
  if (clips.every((clip, index) => clip === timeline.clips[index])) return timeline;
  return { ...timeline, clips };
}

/** Split the clip under project time `time` at the nearest frame. */
export function splitClip(
  timeline: ProjectTimeline,
  time: number,
  fps: number,
): { timeline: ProjectTimeline; clipId: string | null } {
  const placed = placeClips(timeline).find(
    (item) => time - item.offset >= MIN_CLIP_DURATION && item.offset + item.duration - time >= MIN_CLIP_DURATION,
  );
  if (!placed) return { timeline, clipId: null };
  const into = fps > 0 ? Math.round((time - placed.offset) * fps) / fps : time - placed.offset;
  if (into < MIN_CLIP_DURATION || placed.duration - into < MIN_CLIP_DURATION) return { timeline, clipId: null };
  const cut = placed.clip.start + into;
  const left = { ...placed.clip, end: cut };
  const right = { ...placed.clip, id: newId(), start: cut };
  const clips = [...timeline.clips];
  clips.splice(placed.index, 1, left, right);
  return { timeline: { ...timeline, clips }, clipId: right.id };
}

/**
 * Move one edge of a clip to `sourceTime`, keeping it within the material.
 * With a frame rate `fps`, the clip then lasts the whole frames nearest.
 */
export function trimClip(
  timeline: ProjectTimeline,
  clipId: string,
  edge: "start" | "end",
  sourceTime: number,
  materialDuration: number,
  fps: number,
): ProjectTimeline {
  const clip = timeline.clips.find((item) => item.id === clipId);
  if (!clip) return timeline;
  const shortest = fps > 0 ? Math.ceil(MIN_CLIP_DURATION * fps - EPSILON) / fps : MIN_CLIP_DURATION;
  // The length in whole frames nearest to `length`, at least one, but no more
  // than `longest`: with less than a frame of material left, all of it.
  const frames = (length: number, longest: number) => {
    const most = fps > 0 ? wholeFrames(longest, fps) : 0;
    if (most < 1) return Math.min(length, longest);
    return Math.max(1, Math.min(Math.round(length * fps), most)) / fps;
  };
  if (edge === "start") {
    const length = frames(Math.max(clip.end - sourceTime, shortest), clip.end);
    return replaceClip(timeline, { ...clip, start: Math.max(0, clip.end - length) });
  }
  const limit = materialDuration > 0 ? materialDuration : Number.POSITIVE_INFINITY;
  const length = frames(Math.max(sourceTime - clip.start, shortest), limit - clip.start);
  return replaceClip(timeline, { ...clip, end: clip.start + length });
}
