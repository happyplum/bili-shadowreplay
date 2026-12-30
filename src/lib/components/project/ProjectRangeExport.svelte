<script lang="ts">
  import { Download, ListChecks, Scissors, X } from "lucide-svelte";
  import { onDestroy } from "svelte";
  import type { TaskRow } from "../../db";
  import { trapFocus } from "../../focus-trap";
  import { generateEventId, type FrameInterpolationEngine } from "../../interface";
  import { invoke } from "../../invoker";
  import { createStateRefresh, watchStateChanges } from "../../state-refresh";
  import { openTaskCenter } from "../../stores/tasks";
  import { isActiveTaskStatus } from "../../task-progress";
  import { formatTimecode } from "../../time-format";

  interface Range {
    start: number;
    end: number;
  }

  interface Props {
    time: number;
    duration: number;
    enabled: boolean;
    /** The one in point on the timeline, in seconds; null until marked. */
    inPoint: number | null;
    /** The one out point on the timeline, in seconds; null until marked. */
    outPoint: number | null;
    /** Why the window cannot be cut by stream copy, when it cannot. */
    losslessBlocked: string | null;
    engine?: FrameInterpolationEngine;
    onCreateCut: (range: Range) => Promise<{ id: number }>;
    onOpenExport: () => void;
    onSubmit: (eventId: string, ranges: Range[], interpolate: boolean) => Promise<TaskRow>;
    onSubmitLossless: (eventId: string, range: Range) => Promise<TaskRow>;
  }

  let {
    time,
    duration,
    enabled,
    inPoint = $bindable(null),
    outPoint = $bindable(null),
    losslessBlocked = null,
    engine,
    onCreateCut,
    onOpenExport,
    onSubmit,
    onSubmitLossless,
  }: Props = $props();

  let destroyed = false;
  let preparing = $state(false);
  let taskId = $state<string | null>(null);
  let createdId = $state<number | null>(null);
  let choosingExport = $state(false);
  let error = $state("");
  let result = $state("");
  let busy = $derived(preparing || taskId !== null);
  let canMark = $derived(enabled && !busy && !choosingExport);
  // One window: the out point is past the in point, and both fit the project.
  let range = $derived.by(() => {
    if (inPoint === null || outPoint === null) return null;
    if (outPoint <= inPoint || outPoint > duration) return null;
    return { start: inPoint, end: outPoint };
  });
  let canExport = $derived(enabled && !busy && range !== null);
  let engineName = $derived(engine === "amd_frc" ? "AMD FRC" : engine === "rife_vulkan" ? "RIFE Vulkan" : "CPU");
  let hint = $derived.by(() => {
    if (inPoint === null && outPoint === null) return "在选区两端各按一次 M，先后顺序不限。";
    if (inPoint === null || outPoint === null) return "移到另一端按 M 完成选区，原位再按可取消打点。";
    if (outPoint <= inPoint) return "出点必须晚于入点，请在入点之后重新设出点。";
    if (outPoint > duration) return "出点超出了切片长度，请重新设出点。";
    return `选中 ${formatTimecode(outPoint - inPoint, 2)} · 按 M 调整较近的一端，拖动标记可微调，点击标记后按 M 取消。`;
  });

  function currentPosition() {
    return Math.max(0, Math.min(time, duration));
  }

  export function canMoveMarks() {
    return canMark;
  }

  export function setMarks(start: number | null, end: number | null) {
    if (!canMark) return;
    createdId = null;
    result = "";
    error = "";
    inPoint = start;
    outPoint = end;
  }

  export function quickMark() {
    if (!canMark || duration <= 0) return;
    const position = currentPosition();
    // A round trip through frame stepping or a five-second seek can introduce rounding error.
    const epsilon = 1e-6;
    const atIn = inPoint !== null && Math.abs(position - inPoint) < epsilon;
    const atOut = outPoint !== null && Math.abs(position - outPoint) < epsilon;
    if (atIn || atOut) {
      setMarks(atIn ? null : inPoint, atOut ? null : outPoint);
      return;
    }

    let anchor = inPoint ?? outPoint;
    if (anchor === null) {
      if (position === duration) setMarks(null, position);
      else setMarks(position, null);
      return;
    }
    if (inPoint !== null && outPoint !== null) {
      // Keep the farther endpoint. At the midpoint, move the later one.
      const midpoint = (inPoint + outPoint) / 2;
      anchor = position < midpoint - epsilon ? Math.max(inPoint, outPoint) : Math.min(inPoint, outPoint);
    }
    setMarks(Math.min(anchor, position), Math.max(anchor, position));
  }

  /** Record the in point at the playhead, replacing any earlier one. */
  export function markIn() {
    if (!canMark) return;
    createdId = null;
    const position = currentPosition();
    result = "";
    if (position >= duration) {
      error = "入点须早于切片结尾。";
      return;
    }
    inPoint = position;
    error = "";
  }

  /** Record the out point at the playhead, replacing any earlier one. */
  export function markOut() {
    if (!canMark) return;
    createdId = null;
    const position = currentPosition();
    result = "";
    outPoint = position;
    // An out point before the in point is kept and reported, not discarded:
    // the next mark of either point may make the pair valid.
    error = position === 0 ? "出点必须晚于 0。" : inPoint !== null && position <= inPoint ? "出点必须晚于入点。" : "";
  }

  async function createCut() {
    if (!canExport || !range) return;
    preparing = true;
    error = "";
    result = "";
    try {
      const project = await onCreateCut(range);
      if (destroyed) return;
      inPoint = null;
      outPoint = null;
      createdId = project.id;
    } catch (cause) {
      if (!destroyed) error = `生成切片失败，已保留入点和出点。${cause instanceof Error ? cause.message : String(cause)}`;
    } finally {
      if (!destroyed) preparing = false;
    }
  }

  async function openCut() {
    if (createdId === null) return;
    try {
      await invoke("open_project", { projectId: createdId });
    } catch {
      error = "无法打开新切片，可以在「切片」列表中找到它。";
    }
  }

  async function submit(mode: "lossless" | "normal" | "interpolate") {
    if (!canExport || range === null || (mode === "lossless" && losslessBlocked)) return;
    const selection = range;
    choosingExport = false;
    preparing = true;
    error = "";
    result = "";
    try {
      const task = mode === "lossless"
        ? await onSubmitLossless(generateEventId(), selection)
        : await onSubmit(generateEventId(), [selection], mode === "interpolate");
      if (!destroyed) taskId = task.id;
    } catch (cause) {
      if (!destroyed) error = `未能开始导出，已保留入点和出点。${cause instanceof Error ? cause.message : String(cause)}`;
    } finally {
      if (!destroyed) preparing = false;
    }
  }

  // A short task can finish before submit returns, so also read the persisted result.
  $effect(() => {
    const id = taskId;
    if (id === null) return;
    const refresh = createStateRefresh(async () => {
      const tasks = await invoke<TaskRow[]>("get_tasks");
      if (destroyed || taskId !== id) return;
      const task = tasks.find((item) => item.id === id);
      if (task && isActiveTaskStatus(task.status)) return;
      taskId = null;
      if (task?.status === "success") {
        result = "已生成 1 个素材，可在「素材」中查看。";
        inPoint = null;
        outPoint = null;
      } else if (task?.status === "cancelled") {
        result = "任务已取消，已保留入点和出点。";
      } else {
        error = task
          ? `导出失败，已保留入点和出点。${task.message}`
          : "任务状态已不可用，请先到「素材」核对结果，再决定是否重试。";
      }
    });
    return watchStateChanges(refresh, ["tasks-changed"], 5000);
  });

  onDestroy(() => { destroyed = true; });
</script>

<svelte:window onkeydown={(event) => {
  if (choosingExport && event.key === "Escape") {
    event.preventDefault();
    choosingExport = false;
  }
}} />

<section class="range-export" aria-label="选区切片与导出" data-project-range-export>
  <div class="range-tools">
    <div class="range-marks">
      <button
        type="button"
        class="tool-button"
        disabled={!canMark}
        aria-keyshortcuts="M"
        title="按 M 打点或调整较近的一端，在已有标记处再按可取消"
        onclick={quickMark}
      >
        快速打点
        <kbd>M</kbd>
      </button>
      <button
        type="button"
        class="tool-button"
        class:active={inPoint !== null}
        disabled={!canMark}
        aria-keyshortcuts="["
        title="在播放头处设入点，再次设置会覆盖（[）"
        onclick={markIn}
      >
        设入点
        <kbd>[</kbd>
        <span class="range-value" data-in-point>{inPoint === null ? "" : formatTimecode(inPoint, 2)}</span>
      </button>
      <button
        type="button"
        class="tool-button"
        class:active={outPoint !== null}
        disabled={!canMark}
        aria-keyshortcuts="]"
        title="在播放头处设出点，再次设置会覆盖（]）"
        onclick={markOut}
      >
        设出点
        <kbd>]</kbd>
        <span class="range-value" data-out-point>{outPoint === null ? "" : formatTimecode(outPoint, 2)}</span>
      </button>
      {#if inPoint !== null || outPoint !== null}
        <button type="button" class="icon-button" disabled={!canMark} aria-label="清除入点和出点" title="清除入点和出点" onclick={() => setMarks(null, null)}>
          <X class="h-4 w-4" />
        </button>
      {/if}
    </div>
    <div class="range-result" aria-live="polite">
      {#if error}
        <p class="range-error">{error}</p>
      {:else if createdId !== null}
        <p>已保存到「切片」。<button type="button" class="text-[#55b9ff] hover:underline" onclick={openCut}>打开切片</button></p>
      {:else if preparing}
        <p>正在处理选区…</p>
      {:else if taskId || result}
        <p>{taskId ? "正在导出…" : result}</p>
      {:else}
        <p class="truncate" title={hint}>{hint}</p>
      {/if}
    </div>
    <div class="range-actions">
      {#if taskId}
        <button type="button" class="tool-button" onclick={() => openTaskCenter(taskId)}>
          <ListChecks class="h-3.5 w-3.5" />查看任务
        </button>
      {:else}
        <button
          type="button"
          class="footer-button create-cut"
          disabled={!canExport}
          title="将所选范围保存为新的可编辑切片，保留原工程和原片"
          data-quick-cut
          onclick={createCut}
        >
          <Scissors class="h-3.5 w-3.5" />
          快速切片
        </button>
        <button
          type="button"
          class="footer-button"
          disabled={!canExport}
          title="选择导出方式，将所选范围保存为视频素材"
          aria-haspopup="dialog"
          onclick={() => { onOpenExport(); choosingExport = true; }}
        >
          <Download class="h-3.5 w-3.5" />
          导出为素材
        </button>
      {/if}
    </div>
  </div>
</section>

{#if choosingExport}
  <div class="ui-modal-backdrop z-[1100]">
    <div use:trapFocus class="ui-modal w-[440px] max-w-full" role="dialog" aria-modal="true" aria-labelledby="material-export-title">
      <div class="ui-modal-header">
        <h3 id="material-export-title">导出为素材</h3>
        <button type="button" class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost" aria-label="关闭导出方式" onclick={() => (choosingExport = false)}>
          <X class="h-4 w-4" />
        </button>
      </div>
      <div class="ui-modal-body space-y-4">
        {#if range}
          <p class="text-[13px] tabular-nums">{formatTimecode(range.start, 2)} – {formatTimecode(range.end, 2)}，生成的视频将保存到「素材」。</p>
        {:else}
          <p class="text-[13px] text-danger-fg">{hint}</p>
        {/if}
        <div class="grid grid-cols-[auto_1fr] items-center gap-3">
          <button type="button" class="ui-btn" disabled={!canExport || !!losslessBlocked} onclick={() => submit("lossless")}>无损导出</button>
          <p class="ui-hint">{losslessBlocked ?? "保留原画质和帧率，直接截取单个片段。"}</p>
          <button type="button" class="ui-btn" disabled={!canExport} onclick={() => submit("interpolate")}>补帧导出</button>
          <p class="ui-hint">使用 {engineName} 补帧至 60 fps，沿用工程编码设置。</p>
          <button type="button" class="ui-btn" disabled={!canExport} onclick={() => submit("normal")}>普通导出</button>
          <p class="ui-hint">按工程设置重新编码，不补帧。适合拼接或调整过音量的片段。</p>
        </div>
      </div>
    </div>
  </div>
{/if}

<style>
  .range-export {
    flex: none;
    background: #171c25;
    border-bottom: 1px solid #293442;
    color: #aebbd0;
    font-size: 12px;
  }

  .range-tools, .range-marks, .range-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }

  .range-tools {
    padding: 5px 12px;
    column-gap: 10px;
  }

  .range-actions { margin-left: auto; }

  kbd {
    border-radius: 3px;
    background: #121923;
    padding: 0 4px;
    color: #aebbd0;
    line-height: 16px;
  }

  .range-value {
    min-width: 3.5em;
    color: #55b9ff;
    font-variant-numeric: tabular-nums;
    text-align: start;
  }

  .create-cut:not(:disabled) {
    border-color: #2871a6;
    background: #15344c;
    color: #bfe4ff;
  }

  .create-cut:hover:not(:disabled) { background: #1b425e; }

  .range-result { flex: 1 1 12em; min-width: 0; }
  .range-error { color: #ffadab; overflow-wrap: anywhere; }

  button:focus-visible { outline: 2px solid #55b9ff; outline-offset: 1px; }

  @media (max-width: 540px), (pointer: coarse) {
    .range-tools { padding-inline: 8px; }
    .range-actions { margin-left: 0; }
    .range-tools :is(.tool-button, .footer-button, .icon-button) { min-height: 44px; }
    kbd { display: none; }
  }
</style>
