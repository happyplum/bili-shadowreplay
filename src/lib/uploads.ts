import { writable } from "svelte/store";
import { invoke } from "./invoker";
import {
  default_profile,
  type Profile,
  type ProjectItem,
  type UploadItem,
  type UploadStatus,
  type UploadTarget,
  type VideoItem,
} from "./interface";
import type { ActiveTask } from "./task-progress";

/** A material or project another page asked to post. */
export interface UploadRequest {
  source: "material" | "project";
  id: number;
}

/** Set by other pages; the 投稿 page opens a draft for it and clears it. */
export const uploadRequest = writable<UploadRequest | null>(null);

export function requestUpload(source: UploadRequest["source"], id: number) {
  uploadRequest.set({ source, id });
}

/** What a new upload posts. */
export type UploadPick =
  | { source: "material"; item: VideoItem }
  | { source: "project"; item: ProjectItem }
  | { source: "file"; file: string };

function fileStem(path: string) {
  return (path.split(/[\\/]/).pop() ?? path).replace(/\.[^.]+$/, "");
}

function findDraft(uploads: UploadItem[], source: UploadRequest["source"], id: number) {
  return uploads.find((upload) =>
    upload.source === source && upload.source_id === id && isUploadEditable(upload),
  );
}

/** Only fetch the source for a new preview or to verify a missing source. */
export async function draftFromRequest({ source, id }: UploadRequest, getUploads: () => UploadItem[]) {
  const draft = findDraft(getUploads(), source, id);
  if (draft && draft.source_state !== "missing") return draft;
  const pick: UploadPick = source === "material"
    ? { source, item: await invoke<VideoItem>("get_video", { id }) }
    : { source, item: await invoke<ProjectItem>("get_project", { id }) };
  // A refresh may have brought in a draft while the source was loading.
  return draftUpload(pick, getUploads());
}

/**
 * The source's unposted draft among `uploads`, or a new one; a posted or
 * running upload of it is left as it is.
 */
export async function draftUpload(pick: UploadPick, uploads: UploadItem[]): Promise<UploadItem> {
  if (pick.source !== "file") {
    const draft = findDraft(uploads, pick.source, pick.item.id);
    if (draft) return draft;
  }
  const source = { source: pick.source, sourceId: pick.source === "file" ? 0 : pick.item.id,
    file: pick.source === "file" ? pick.file : "" };
  const profile = pick.source === "file" ? { ...default_profile(), title: fileStem(pick.file) }
    : pick.source === "project" ? draftProfile(pick.item.title)
    : draftProfile(pick.item.title || fileStem(pick.item.external_path || pick.item.file));
  return invoke<UploadItem>("preview_upload", { source, profile });
}

/** Reopen the form without reusing any files from a previous submission. */
export function parseProfile(json: string): Profile {
  const profile = default_profile();
  if (!json) return profile;
  try {
    const stored = JSON.parse(json);
    for (const field of Object.keys(profile)) {
      if (field !== "videos" && stored[field] !== undefined) profile[field] = stored[field];
    }
    if (stored.target?.kind === "append" || stored.target?.kind === "season") profile.target = stored.target;
    return profile;
  } catch {
    return default_profile();
  }
}

export function targetBlocker(target?: UploadTarget) {
  if (target?.kind === "append" && !target.archive) return "请选择要追加分 P 的稿件";
  if (target?.kind === "season" && (!target.season || !target.section)) return "请选择合集和分组";
  return "";
}

/** Append targets and season selections must stay with their original account and draft. */
function withoutTarget({ target: _, ...profile }: Profile): Profile {
  return profile;
}

const IMPORT_TEMPLATE = "profile-bsr:import";

export function saveUploadTemplate(profile: Profile) {
  localStorage.setItem(IMPORT_TEMPLATE, JSON.stringify(withoutTarget(profile)));
}

/** Materials and projects start from the last saved template with their own title. */
export function draftProfile(title: string): Profile {
  const template = localStorage.getItem(IMPORT_TEMPLATE);
  return { ...withoutTarget(parseProfile(template ?? "")), title };
}

export function uploadTitle(upload: UploadItem) {
  return parseProfile(upload.profile).title || "未命名投稿";
}

/** Drafts and failed attempts can be edited and reused for another attempt. */
export function isUploadEditable(upload: UploadItem) {
  return upload.status === "draft" || upload.status === "failed";
}

export function isUploadActive(upload: UploadItem) {
  return upload.status === "exporting" || upload.status === "posting" || upload.status === "submitting";
}

const statusLabels: Record<UploadStatus, string> = {
  draft: "草稿",
  exporting: "正在生成视频",
  posting: "正在准备投稿",
  submitting: "正在提交稿件",
  unconfirmed: "待确认",
  posted: "已投稿",
  failed: "投稿失败",
};

/** Index one newest-first snapshot, keeping the first usable message for each upload. */
export function createUploadStatusLabel(tasks: readonly ActiveTask[]) {
  const stages = new Map<number, string>();
  for (const task of tasks) {
    if (task.task_type !== "upload") continue;
    const stage = task.update?.content || task.message;
    if (!stage) continue;
    try {
      const id = JSON.parse(task.metadata)?.upload_id;
      if (typeof id === "number" && !stages.has(id)) stages.set(id, stage);
    } catch {
      // Skip malformed metadata without hiding progress on other uploads.
    }
  }
  return (upload: UploadItem) =>
    (isUploadActive(upload) && stages.get(upload.id)) || statusLabels[upload.status];
}

export const sourceLabels: Record<UploadItem["source"], string> = {
  material: "素材",
  project: "切片",
  file: "视频文件",
};

/** How the video to upload is found, for the source's current state. */
export function sourceDescription(upload: Pick<UploadItem, "source" | "source_state">) {
  if (upload.source_state === "missing") {
    return upload.source === "file" ? "视频文件已不存在，无法投稿。" : "投稿来源不可用，请检查切片和素材文件。";
  }
  switch (upload.source) {
    case "material":
      return "直接使用素材的视频文件投稿。";
    case "file":
      return "直接使用选定的视频文件投稿。";
    case "project":
      return "投稿时按切片的时间轴和导出设置生成视频。";
  }
}
