import { save } from "@tauri-apps/plugin-dialog";
import type { TaskRow } from "../../db";
import { generateEventId, type ExportStarted, type RenderResolution, type RenderSettings } from "../../interface";
import { invoke } from "../../invoker";
import { defaultRenderSettings } from "../../project-timeline";
import { announceTask, openTaskCenter, settleTask } from "../../stores/tasks";
import { createStateRefresh, watchStateChanges } from "../../state-refresh";
import { isActiveTaskStatus } from "../../task-progress";
import type { ProjectDocument } from "./project-editor-document.svelte";

export type ExportDocument = Pick<
  ProjectDocument,
  "projectId" | "source" | "project" | "timeline" | "title" | "baseSnapshot" | "saveAll" | "projectRefresh"
>;

export interface ProjectExportOptions {
  doc: ExportDocument;
  alert: (message: string) => void;
  confirm: (message: string) => boolean | Promise<boolean>;
  pausePlayer: () => void;
}

/** The export settings dialog, the editor's output resolution and the export
 * task it starts and follows to completion. */
export class ProjectExport {
  showSettings = $state(false);
  preparing = $state(false);
  settings = $state<RenderSettings>(defaultRenderSettings());
  pendingResolution = $state<RenderResolution | null>(null);
  resolutionSaving: Promise<boolean> | null = null;
  exporting = $state<string | null>(null);
  /** The options the dialog opened with, to persist only what changed. */
  private base = defaultRenderSettings();
  private stopWatch: (() => void) | null = null;

  constructor(private readonly options: ProjectExportOptions) {}

  closeSettings() {
    if (!this.preparing) this.showSettings = false;
  }

  async changeOutputResolution(resolution: RenderResolution) {
    if (this.pendingResolution) return;
    const doc = this.options.doc;
    if (doc.projectId === null) {
      doc.timeline = { ...doc.timeline, render_settings: { ...doc.timeline.render_settings, resolution } };
      return;
    }
    this.pendingResolution = resolution;
    this.resolutionSaving = (async () => {
      try {
        // Output options are saved separately: timeline saves deliberately keep
        // the backend's current export/upload options.
        await doc.saveAll();
        await invoke("update_project_output_settings", {
          id: doc.projectId,
          renderSettings: {
            ...doc.timeline.render_settings,
            resolution,
          },
        });
        await doc.projectRefresh.run();
        return true;
      } catch (error) {
        this.options.alert("保存分辨率失败：" + error);
        return false;
      } finally {
        this.pendingResolution = null;
      }
    })();
    await this.resolutionSaving;
    this.resolutionSaving = null;
  }

  async openSettings() {
    if (this.preparing || this.exporting || this.pendingResolution) return;
    this.options.pausePlayer();
    this.preparing = true;
    try {
      if (this.options.doc.projectId !== null) await this.options.doc.projectRefresh.run();
      const timeline = this.options.doc.timeline;
      this.settings = { ...timeline.render_settings };
      this.base = { ...this.settings };
      this.showSettings = true;
    } catch (error) {
      this.options.alert("读取导出设置失败：" + error);
    } finally {
      this.preparing = false;
    }
  }

  async confirm() {
    if (this.preparing || this.exporting) return;
    this.preparing = true;
    try {
      await this.exportProject();
    } catch (error) {
      this.options.alert("导出失败：" + error);
    } finally {
      this.preparing = false;
    }
  }

  private encodingChanged() {
    const before = this.base;
    return this.settings.codec !== before.codec ||
      Boolean(this.settings.stream_copy) !== Boolean(before.stream_copy) ||
      this.settings.priority !== before.priority ||
      this.settings.bitrate_kbps !== before.bitrate_kbps ||
      this.settings.resolution !== before.resolution ||
      Boolean(this.settings.frame_interpolation) !== Boolean(before.frame_interpolation) ||
      this.settings.frame_interpolation_engine !== before.frame_interpolation_engine;
  }

  async exportRangesAsMaterials(eventId: string, ranges: { start: number; end: number }[], frameInterpolation: boolean) {
    const timeline = this.options.doc.timeline;
    return invoke<TaskRow>("export_project_materials", {
      source: this.options.doc.source, eventId, timeline, ranges, frameInterpolation,
    });
  }

  /** Export an MP4 to the selected local file. */
  private async exportProject() {
    const doc = this.options.doc;
    if (this.exporting || !doc.project) return;
    const timeline = doc.timeline;
    if (timeline.clips.length === 0) {
      this.options.alert("时间轴上还没有片段");
      return;
    }
    // The file takes the title at export start; the task records the title saved then.
    const fileName = `${(doc.title || "切片").replace(/[\\/:*?"<>|]/g, "_")}.mp4`;
    const target = await save({
      title: "导出切片",
      defaultPath: fileName,
      filters: [{ name: "MP4 视频", extensions: ["mp4"] }],
    });
    if (!target) return;
    if (doc.projectId !== null) {
      await doc.saveAll();
      // Only persist after the file picker succeeds. Omitted options are kept
      // atomically by the backend, including changes made while the picker was open.
      if (this.encodingChanged()) {
        await invoke("update_project_output_settings", {
          id: doc.projectId, renderSettings: $state.snapshot(this.settings),
        });
        this.base = { ...this.settings };
      }
      await doc.projectRefresh.run();
    }
    this.showSettings = false;
    const eventId = generateEventId();
    this.exporting = eventId;
    try {
      announceTask({
        id: eventId,
        task_type: "export_project",
        metadata: JSON.stringify({ project_id: doc.projectId ?? undefined, title: doc.title }),
      });
      const started = await invoke<ExportStarted>("export_project", {
        eventId,
        source: doc.source,
        timeline: doc.projectId === null
          ? { ...doc.timeline, render_settings: $state.snapshot(this.settings) }
          : doc.timeline,
        target,
        base: doc.baseSnapshot,
      });
      if (this.exporting !== eventId) return;
      openTaskCenter(eventId);
      // Cancellation need not emit progress-finished. Subscribe then read the
      // persisted result, including exports that finished before invoke returned.
      const refresh = createStateRefresh(async () => {
        const tasks = await invoke<TaskRow[]>("get_tasks");
        if (this.exporting !== eventId) return;
        const task = tasks.find((row) => row.id === eventId);
        if (task && isActiveTaskStatus(task.status)) return;
        this.exporting = null;
        this.stopWatch?.();
        this.stopWatch = null;
        if (task?.status === "success") await this.exportFinished(started);
        else if (task?.status === "failed") this.options.alert(task.message || "导出失败");
      });
      this.stopWatch = watchStateChanges(refresh, ["tasks-changed"], 5000);
    } catch (error) {
      this.exporting = null;
      this.options.alert("导出失败：" + error);
    } finally {
      settleTask(eventId);
    }
  }

  private async exportFinished(started: ExportStarted) {
    // Tauri's dialog plugin makes confirm() asynchronous.
    if (await this.options.confirm(`导出完成：${started.path}\n\n是否在文件夹中显示？`)) {
      void invoke("show_in_folder", { path: started.path });
    }
  }

  dispose() {
    this.exporting = null;
    this.stopWatch?.();
    this.stopWatch = null;
  }
}
