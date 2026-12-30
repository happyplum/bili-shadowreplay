import { convertFileSrc } from "@tauri-apps/api/core";
import type { ProjectItem, UploadItem, VideoItem } from "../../interface";
import { get_static_url, invoke } from "../../invoker";
import { frameRateQuery, parseTimeline, placeClips } from "../../project-timeline";
import { playbackTracks } from "../../project-playback";

/** For a project this is only the original used to pick a cover frame. */
export async function sourceVideoUrl(upload: UploadItem) {
  if (upload.video) return get_static_url(upload.video.base, upload.video.path);
  if (upload.source === "file" && upload.source_state === "file") return convertFileSrc(upload.file);
  return "";
}

export async function projectPlayback(id: number) {
  const project = await invoke<ProjectItem>("get_project", { id });
  if (project.unavailable_reason) throw new Error(project.unavailable_reason);
  const timeline = parseTimeline(project.timeline);
  if (!timeline.clips.length) throw new Error("切片里还没有片段。");

  const { materialIds } = frameRateQuery(timeline);
  const sources = new Map(await Promise.all(materialIds.map(async (id) => {
    const { file } = await invoke<VideoItem>("get_video", { id });
    return [id, { file, url: await get_static_url("output", file) }] as const;
  })));
  return { ...playbackTracks(placeClips(timeline), sources), materialIds };
}
