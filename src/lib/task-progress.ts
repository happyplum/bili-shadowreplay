import type { TaskRow } from "./db";
import type { ProgressUpdate, StageProgress } from "./interface";

/** Whole completed percentage, or null while the stage length is unknown. */
export function progressPercent(progress?: StageProgress | null): number | null {
  if (!progress?.total || progress.total <= 0) return null;
  const fraction = Math.min(Math.max(progress.processed / progress.total, 0), 1);
  return Math.floor(fraction * 100);
}

/** Wall-clock seconds left at the current speed, or null without a total and speed. */
export function remainingSeconds(progress?: StageProgress | null): number | null {
  if (!progress?.total || !progress.speed || progress.speed <= 0) return null;
  return Math.max(progress.total - progress.processed, 0) / progress.speed;
}

export function formatClock(seconds: number, withHours = false) {
  const total = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const secs = total % 60;
  const parts = withHours || hours > 0 ? [hours, minutes, secs] : [minutes, secs];
  return parts.map((part) => part.toString().padStart(2, "0")).join(":");
}

export function formatRemaining(seconds: number) {
  // Round up first so 59.1 s reads "1 分钟" rather than "60 秒".
  const totalSeconds = Math.max(1, Math.ceil(seconds));
  if (totalSeconds < 60) return `${totalSeconds} 秒`;
  const totalMinutes = Math.ceil(totalSeconds / 60);
  if (totalMinutes < 60) return `${totalMinutes} 分钟`;
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  return minutes > 0 ? `${hours} 小时 ${minutes} 分` : `${hours} 小时`;
}

/** Backend task states that are still waiting or running. */
export function isActiveTaskStatus(status: TaskRow["status"]): boolean {
  return status === "pending" || status === "processing";
}

export interface ActiveTask extends TaskRow {
  /** Latest live progress, or null until the task reports any. */
  update: ProgressUpdate | null;
}

/**
 * Active backend tasks plus tasks started here that the backend has not listed
 * yet, newest first.
 */
export function mergeActiveTasks(
  rows: TaskRow[],
  announced: TaskRow[],
): TaskRow[] {
  const listed = new Set(rows.map((row) => row.id));
  return [
    ...rows.filter((row) => isActiveTaskStatus(row.status)),
    ...announced.filter((task) => !listed.has(task.id)),
  ].sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at));
}

const taskNames: Record<TaskRow["task_type"], string> = {
  export_project: "切片导出",
  export_project_materials: "选区导出为素材",
  export_project_quick_cut: "无损导出为素材",
  upload: "投稿",
};

export function taskTypeName(taskType: TaskRow["task_type"]) {
  return taskNames[taskType];
}

/** One-line summary of what a task works on, from its metadata. */
export function describeTask(task: Pick<TaskRow, "metadata">) {
  let metadata: any;
  try {
    metadata = JSON.parse(task.metadata);
  } catch {
    return "";
  }
  if (typeof metadata?.title === "string" && metadata.title) {
    return Number.isInteger(metadata.range_count) && metadata.range_count > 0
      ? `${metadata.title} · ${metadata.range_count} 个选区`
      : metadata.title;
  }
  if (metadata?.project_id !== undefined) return `切片 #${metadata.project_id}`;
  return "";
}

/** Task types the backend runs on its task queue; others cannot be cancelled. */
const CANCELLABLE_TASK_TYPES = new Set([
  "export_project",
  "export_project_materials",
  "export_project_quick_cut",
]);

export function isCancellableTask(taskType: TaskRow["task_type"]) {
  return CANCELLABLE_TASK_TYPES.has(taskType);
}
