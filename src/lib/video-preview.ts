import { convertFileSrc } from "@tauri-apps/api/core";
import type { ProjectItem, RenderResolution, UploadItem, VideoItem } from "./interface";
import { get_static_url, invoke } from "./invoker";
import { frameRateQuery, parseTimeline, placeClips } from "./project-timeline";
import { playbackTracks } from "./project-playback";

export type PreviewSource =
  | { kind: "video"; title: string; url: () => string | Promise<string> }
  | { kind: "project"; title: string; id: number; resolution?: RenderResolution };

export function materialPreview({ title, file }: Pick<VideoItem, "file" | "title">): PreviewSource {
  return { kind: "video", title: title || file, url: () => get_static_url("output", file) };
}

export function projectPreview({ id, title }: Pick<ProjectItem, "id" | "title">): PreviewSource {
  return { kind: "project", id, title: title || "未命名切片" };
}

export function filePreview(path: string): PreviewSource {
  return { kind: "video", title: path.split(/[\\/]/).pop() || path, url: () => convertFileSrc(path) };
}

export function uploadPreview(upload: UploadItem, resolution?: RenderResolution): PreviewSource {
  const title = upload.source_title || "投稿预览";
  if (upload.source === "project") {
    return { kind: "project", id: upload.source_id, title, resolution: resolution ?? upload.render_settings.resolution };
  }
  return { kind: "video", title, url: () => sourceVideoUrl(upload) };
}

/** For a project this is only the original used to pick a cover frame. */
export async function sourceVideoUrl(upload: UploadItem) {
  if (upload.video) return get_static_url(upload.video.base, upload.video.path);
  if (upload.source === "file" && upload.source_state === "file") return convertFileSrc(upload.file);
  return "";
}

export async function projectPlayback(id: number) {
  const project = await invoke<ProjectItem>("get_project", { id });
  const timeline = parseTimeline(project.timeline);
  if (!timeline.clips.length) throw new Error("切片里还没有片段。");

  const { materialIds } = frameRateQuery(timeline);
  const sources = new Map(await Promise.all(materialIds.map(async (id) => {
    const { file } = await invoke<VideoItem>("get_video", { id });
    return [id, { file, url: await get_static_url("output", file) }] as const;
  })));
  return { ...playbackTracks(placeClips(timeline), sources), materialIds, resolution: timeline.render_settings.resolution };
}
