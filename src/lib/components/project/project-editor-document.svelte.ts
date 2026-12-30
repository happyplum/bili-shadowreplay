import type { ProjectItem, ProjectTimeline } from "../../interface";
import { invoke, log, set_title } from "../../invoker";
import {
  emptyTimeline,
  mergeRemoteTimeline,
  mergeSavedEdits,
  parseTimeline,
  snapClips,
} from "../../project-timeline";
import { createStateRefresh } from "../../state-refresh";

export const HISTORY_LIMIT = 100;
export const SAVE_DELAY_MS = 800;

export type SaveState = "saved" | "pending" | "saving" | "error";
type EditorView = Pick<ProjectItem, "title" | "timeline">;

export interface ProjectDocumentOptions {
  getProjectId: () => number | null;
  confirm: (message: string) => boolean | Promise<boolean>;
  alert: (message: string) => void;
  getFrameRate: () => number;
  requestFrameRate: () => void;
  loadMaterialData: (timeline: ProjectTimeline) => void;
  /** Clear stale selections when another window replaces the saved cut. */
  onRemoteReplaced: () => void;
  /** An output resolution write still running; closing awaits it. */
  getResolutionSaving: () => Promise<boolean> | null;
}

export function sameTimeline(next: ProjectTimeline, before: ProjectTimeline) {
  return next === before || JSON.stringify(next) === JSON.stringify(before);
}

/**
 * The project document open in the editor: the timeline and its undo history,
 * the serialized autosave queue and base it writes against, pointer-gesture
 * holds and the title saved alongside them.
 */
export class ProjectDocument {
  project = $state<EditorView | null>(null);
  private initialDraft = $state.raw<ProjectTimeline | null>(null);
  timeline = $state.raw<ProjectTimeline>(emptyTimeline());
  undoStack = $state.raw<ProjectTimeline[]>([]);
  redoStack = $state.raw<ProjectTimeline[]>([]);
  title = $state("");
  saveState = $state<SaveState>("saved");
  saveError = $state("");

  /** The saved timeline as last seen, to tell the backend's edits from local ones. */
  syncedTimeline = "";
  titleBase = "";
  latestTitle = "";
  private titleSaving: Promise<void> | null = null;
  private titleWrites = 0;
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  private saving: Promise<void> | null = null;
  private activeGestures = 0;
  gestureFinished: Promise<void> | null = null;
  private releaseGesture = () => {};
  destroyed = false;
  readonly projectRefresh = createStateRefresh(() => this.refreshProject());

  constructor(private readonly options: ProjectDocumentOptions) {}

  get projectId() {
    return this.options.getProjectId();
  }

  get source(): { project: number } | { draft: string } {
    const id = this.projectId;
    return id === null ? { draft: this.title } : { project: id };
  }

  get hasUnsavedChanges() {
    return this.projectId === null && this.initialDraft !== null &&
      (this.title !== this.titleBase || !sameTimeline(this.timeline, this.initialDraft));
  }

  get baseSnapshot(): ProjectTimeline {
    return this.initialDraft ?? parseTimeline(this.syncedTimeline);
  }

  get hasScheduledSave() {
    return this.saveTimer !== null;
  }

  timelineGesture(active: boolean) {
    if (active) {
      if (++this.activeGestures === 1) {
        this.gestureFinished = new Promise((resolve) => { this.releaseGesture = resolve; });
      }
    } else if (--this.activeGestures === 0) {
      this.gestureFinished = null;
      this.releaseGesture();
    }
  }

  hasTimelineDraft() {
    return this.saveState !== "saved" || this.saving !== null || this.gestureFinished !== null;
  }

  /** Take a refresh or write acknowledgement. Return whether settling the
   * resulting timeline made another edit that needs saving. */
  private applyProjectView(view: ProjectItem, base?: ProjectTimeline): boolean {
    this.project = view;
    if (!base && view.timeline === this.syncedTimeline) return false;
    const remote = parseTimeline(view.timeline);
    // A write acknowledges exactly the snapshot we sent, not subsequent
    // remote changes. Preserve edits made while that request was running.
    const merged = base
      ? mergeSavedEdits(this.timeline, base, remote)
      : mergeRemoteTimeline(this.timeline, parseTimeline(this.syncedTimeline), remote, !this.hasTimelineDraft());
    // A conflicting refresh must not advance the base of the next save.
    this.syncedTimeline = view.timeline;
    if (merged === remote) {
      // History holds complete timelines. Undo must not resurrect an old cut.
      this.undoStack = [];
      this.redoStack = [];
      this.options.onRemoteReplaced();
      this.options.loadMaterialData(remote);
    }
    // Never re-trim another editor's cut to our possibly stale frame rate.
    const settled = merged === remote ? merged : snapClips(merged, this.options.getFrameRate());
    if (settled !== this.timeline) this.timeline = settled;
    return settled !== merged;
  }

  // Keep the project current, merging the backend's edits into local ones.
  async refreshProject() {
    if (this.projectId === null) return;
    // Do not advance the base underneath a pointer gesture. Read after commit
    // or cancellation, and discard a read that raced the start of a drag.
    while (this.saving || this.gestureFinished) await (this.saving ?? this.gestureFinished);
    if (this.destroyed || !this.project) return;
    const writes = this.titleWrites;
    const readBase = this.syncedTimeline;
    const view = await invoke<ProjectItem>("get_project", { id: this.options.getProjectId() });
    if (this.destroyed) return;
    if (this.saving || this.gestureFinished || readBase !== this.syncedTimeline) this.projectRefresh.schedule();
    else {
      try {
        if (this.applyProjectView(view)) this.scheduleSave();
      } catch (error) {
        // Keep the draft and the old base. Report a conflict even if the
        // debounced save hasn't run yet, and still receive independent titles.
        this.cancelScheduledSave();
        this.saveState = "error";
        this.saveError = String(error);
      }
    }
    // Don't apply a snapshot taken before our own rename committed.
    if (this.titleSaving || writes !== this.titleWrites) {
      if (this.titleSaving) await this.titleSaving.catch(() => {});
      this.projectRefresh.schedule();
    } else {
      await this.receiveTitle(view.title);
    }
  }

  scheduleSave() {
    if (this.projectId === null) return;
    this.saveState = "pending";
    this.cancelScheduledSave();
    this.saveTimer = setTimeout(() => this.autosaveTimeline(), SAVE_DELAY_MS);
  }

  autosaveTimeline() {
    void this.flushSave().catch((error) => log.error("Failed to save project timeline:", error));
  }

  /** Share in-flight writes and drain edits made during them. Failures remain retryable. */
  async flushSave() {
    if (this.projectId === null) return;
    this.cancelScheduledSave();
    while (this.saving || this.saveState !== "saved") {
      if (this.gestureFinished) {
        await this.gestureFinished;
        continue;
      }
      this.saving ??= this.saveTimelineSnapshot(this.timeline).finally(() => { this.saving = null; });
      await this.saving;
    }
  }

  private async saveTimelineSnapshot(snapshot: ProjectTimeline) {
    this.saveState = "saving";
    try {
      const view = await invoke<ProjectItem>("update_project_timeline", {
        id: this.options.getProjectId(),
        timeline: snapshot,
        // Compare against the exact persisted timeline, including optional fields.
        base: this.baseSnapshot,
      });
      // Don't mistake an uncommitted preview for another edit to save.
      while (this.gestureFinished) await this.gestureFinished;
      const editedMeanwhile = !sameTimeline(this.timeline, snapshot);
      // The backend preserves output settings and drops clips of deleted materials.
      const unsaved = this.applyProjectView(view, snapshot);
      this.saveState = editedMeanwhile || unsaved ? "pending" : "saved";
    } catch (error) {
      this.saveState = "error";
      this.saveError = String(error);
      throw error;
    }
  }

  commitGesture(next: ProjectTimeline, before: ProjectTimeline) {
    // Returning a handle to its origin or clamping it at the same frame can
    // produce a new object without an edit. Don't turn that into a conflict.
    if (sameTimeline(next, before)) {
      this.timeline = before;
      return;
    }
    this.commit(next, before);
  }

  /** Apply an edit as one undo step. */
  commit(next: ProjectTimeline, before: ProjectTimeline = this.timeline) {
    next = snapClips(next, this.options.getFrameRate());
    if (next === before) {
      this.timeline = before;
      return;
    }
    this.undoStack = [...this.undoStack.slice(-(HISTORY_LIMIT - 1)), before];
    this.redoStack = [];
    this.timeline = next;
    this.scheduleSave();
    this.options.loadMaterialData(this.timeline);
    // Asked again after it failed to load.
    if (!this.options.getFrameRate()) this.options.requestFrameRate();
  }

  /** Restore a history step with the current output settings, on the current frames. */
  private restoreHistory(target: ProjectTimeline) {
    // Output settings are not edits, so history leaves them as they are. A
    // step from before the clips were put on frames goes on them again.
    const restored = { ...target, render_settings: this.timeline.render_settings };
    // Undoing the first edit restores the exact original duration, including a
    // fractional last frame. Snapping it would leave an untouched draft dirty.
    this.timeline = target.clips === this.initialDraft?.clips
      ? restored
      : snapClips(restored, this.options.getFrameRate());
    this.scheduleSave();
  }

  undo() {
    const previous = this.undoStack[this.undoStack.length - 1];
    if (!previous) return;
    this.redoStack = [...this.redoStack, this.timeline];
    this.undoStack = this.undoStack.slice(0, -1);
    this.restoreHistory(previous);
  }

  redo() {
    const next = this.redoStack[this.redoStack.length - 1];
    if (!next) return;
    this.undoStack = [...this.undoStack, this.timeline];
    this.redoStack = this.redoStack.slice(0, -1);
    this.restoreHistory(next);
  }

  /** Save the timeline and title before exporting or posting. */
  async saveAll() {
    await Promise.all([this.flushSave(), this.saveInfo()]);
  }

  private async receiveTitle(remote: string) {
    this.latestTitle = remote;
    if (remote === this.titleBase || (this.title !== this.titleBase && this.title !== remote)) return;
    this.title = this.titleBase = remote;
    await set_title(remote || "切片");
  }

  private async writeTitle(saved: string, expected: string) {
    for (;;) {
      const current = await invoke<string | null>("update_project_info", {
        id: this.options.getProjectId(), title: saved, expectedTitle: expected,
      });
      if (current == null || current === saved) break;
      this.latestTitle = current;
      if (this.title !== saved) return; // A newer draft must make its own decision.
      if (!await this.options.confirm(`标题已被改为「${current}」。要用本地标题「${saved}」替换它吗？`)) {
        throw new Error("未覆盖最新标题，本地草稿已保留。");
      }
      if (this.title !== saved) return;
      expected = current; // Only overwrite the version the user just saw.
    }
    this.titleBase = this.latestTitle = saved;
    await set_title(saved || "切片");
  }

  async saveInfo() {
    if (!this.project || this.projectId === null) return;
    // Blur, close and export can coincide. Drain newer edits after the shared write.
    while (this.titleSaving || this.title !== this.titleBase) {
      if (!this.titleSaving) {
        this.titleSaving = this.writeTitle(this.title, this.titleBase).finally(() => {
          this.titleWrites++;
          this.titleSaving = null;
        });
      }
      await this.titleSaving;
    }
    // Undoing the draft may have exposed a rename we couldn't adopt while typing.
    if (this.titleBase !== this.latestTitle) await this.receiveTitle(this.latestTitle);
  }

  private cancelScheduledSave() {
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.saveTimer = null;
  }

  /** Install the loaded project, its settled timeline and its title. */
  async initialize(view: EditorView, loaded: ProjectTimeline) {
    this.project = view;
    this.initialDraft = this.projectId === null ? loaded : null;
    this.timeline = loaded;
    this.syncedTimeline = view.timeline;
    this.title = this.titleBase = this.latestTitle = view.title;
    await set_title(view.title || "切片");
  }

  async handleCloseRequested(event: { preventDefault(): void }) {
    try {
      if (this.projectId === null) {
        if (!this.hasUnsavedChanges) return;
        const discard = await this.options.confirm(
          "有未保存的修改，是否放弃修改并关闭？取消后可继续编辑并点击「保存为切片」。",
        );
        if (!discard) event.preventDefault();
        return;
      }
      // Closing does not blur the current edit. Tauri destroys the window after
      // this handler returns unless we explicitly keep it open for a retry.
      if (await this.options.getResolutionSaving() === false) {
        event.preventDefault(); // The resolution action already reported its error.
        return;
      }
      await this.saveAll();
    } catch (error) {
      // Retrying a stale structural save can never succeed. A desktop
      // window has no browser reload button, so allow an explicit discard
      // without relaxing the close guard for ordinary write failures.
      if (String(error).includes("已在其他窗口修改")) {
        if (!await this.options.confirm("切片已在其他窗口修改。放弃本窗口未保存的修改并关闭？取消可继续保留本地草稿。")) {
          event.preventDefault();
          return;
        }
        this.cancelScheduledSave();
        return;
      }
      event.preventDefault();
      this.options.alert("保存失败，窗口未关闭。请重试：" + error);
    }
  }

  dispose() {
    this.destroyed = true;
    if (this.saveTimer) this.autosaveTimeline();
  }
}
