<script lang="ts">
  import { Download, ListChecks, Scissors, X } from "lucide-svelte";
  import { onDestroy } from "svelte";
  import type { TaskRow } from "../../db";
  import { generateEventId } from "../../interface";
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
    quickCutBlocked: string | null;
    onSeek: (time: number) => void;
    onSubmit: (eventId: string, ranges: Range[]) => Promise<TaskRow>;
    onSubmitQuickCut: (eventId: string, range: Range) => Promise<TaskRow>;
  }

  let {
    time,
    duration,
    enabled,
    inPoint = $bindable(null),
    outPoint = $bindable(null),
    quickCutBlocked = null,
    onSeek,
    onSubmit,
    onSubmitQuickCut,
  }: Props = $props();

  let destroyed = false;
  let preparing = $state(false);
  let taskId = $state<string | null>(null);
  let error = $state("");
  let result = $state("");
  let busy = $derived(preparing || taskId !== null);
  let canMark = $derived(enabled && !busy);
  // One window: the out point is past the in point, and both fit the project.
  let range = $derived.by(() => {
    if (inPoint === null || outPoint === null) return null;
    if (outPoint <= inPoint || outPoint > duration) return null;
    return { start: inPoint, end: outPoint };
  });
  let canExport = $derived(enabled && !busy && range !== null);
  let canQuickCut = $derived(canExport && quickCutBlocked === null);
  let hint = $derived.by(() => {
    if (inPoint === null && outPoint === null) return "移动播放头，再分别设入点和出点。";
    if (inPoint === null) return "还需设置入点。";
    if (outPoint === null) return "已设入点，移动播放头后设出点。";
    if (outPoint <= inPoint) return "出点必须晚于入点，请在入点之后重新设出点。";
    if (outPoint > duration) return "出点超出了切片长度，请重新设出点。";
    return `选中 ${formatTimecode(outPoint - inPoint, 2)}`;
  });

  function currentPosition() {
    return Math.max(0, Math.min(time, duration));
  }

  /** Record the in point at the playhead, replacing any earlier one. */
  export function markIn() {
    if (!canMark) return;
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
    const position = currentPosition();
    result = "";
    outPoint = position;
    // An out point before the in point is kept and reported, not discarded:
    // the next mark of either point may make the pair valid.
    error = position === 0 ? "出点必须晚于 0。" : inPoint !== null && position <= inPoint ? "出点必须晚于入点。" : "";
  }

  function clearMarks() {
    if (busy) return;
    inPoint = null;
    outPoint = null;
    error = "";
    result = "";
  }

  async function submit(quick: boolean) {
    if (!canExport || range === null || (quick && !canQuickCut)) return;
    const selection = range;
    preparing = true;
    error = "";
    result = "";
    try {
      const task = quick
        ? await onSubmitQuickCut(generateEventId(), selection)
        : await onSubmit(generateEventId(), [selection]);
      if (!destroyed) taskId = task.id;
    } catch (cause) {
      if (!destroyed) error = `未能开始${quick ? "快速切片" : "导出"}，已保留入点和出点。${cause instanceof Error ? cause.message : String(cause)}`;
    } finally {
      if (!destroyed) preparing = false;
    }
  }

  // Read the persisted result: a short task can finish before submit returns,
  // and state-resync/fallback also covers a temporarily disconnected web client.
  $effect(() => {
    const id = taskId;
    if (id === null) return;
    const refresh = createStateRefresh(async () => {
      const tasks = await invoke<TaskRow[]>("get_tasks");
      if (destroyed || taskId !== id) return;
      const task = tasks.find((item) => item.id === id);
      if (task && isActiveTaskStatus(task.status)) return;
      taskId = null;
      if (task?.status === "success" || task?.status === "completed") {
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

<section class="range-export" aria-label="入点出点导出" data-project-range-export>
  <div class="range-tools">
    <span class="range-heading">入点 / 出点</span>
    <div class="range-marks">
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
        <button type="button" class="icon-button" disabled={busy} aria-label="清除入点和出点" title="清除入点和出点" onclick={clearMarks}>
          <X class="h-4 w-4" />
        </button>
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
          class="footer-button export-material"
          disabled={!canQuickCut}
          title={quickCutBlocked ?? "不重新编码，按时间段精确截取入点到出点，保存为一个素材；字幕、叠加和额外音频留给最终导出"}
          data-quick-cut
          onclick={() => submit(true)}
        >
          <Scissors class="h-3.5 w-3.5" />
          {preparing ? "准备中…" : "快速切片"}
        </button>
        <button
          type="button"
          class="footer-button"
          disabled={!canExport}
          title="按当前切片导出设置渲染入点到出点，带字幕、叠加和混音，保存为一个素材"
          onclick={() => submit(false)}
        >
          <Download class="h-3.5 w-3.5" />
          {preparing ? "准备中…" : "导出为素材"}
        </button>
      {/if}
    </div>
  </div>
  <div class="range-result" aria-live="polite">
    {#if error}
      <p class="range-error">{error}</p>
    {:else if taskId || result}
      <p>{taskId ? "正在导出…" : result}</p>
    {:else}
      <p>{hint}</p>
    {/if}
  </div>
</section>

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

  .range-heading {
    color: #e9eef8;
    font-weight: 600;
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

  .export-material:not(:disabled) {
    border-color: #2871a6;
    background: #15344c;
    color: #bfe4ff;
  }

  .export-material:hover:not(:disabled) { background: #1b425e; }

  .range-result { min-height: 20px; }
  .range-result p { padding: 0 12px 5px; }
  .range-error { color: #ffadab; overflow-wrap: anywhere; }

  button:focus-visible { outline: 2px solid #55b9ff; outline-offset: 1px; }

  @media (max-width: 540px), (pointer: coarse) {
    .range-tools { padding-inline: 8px; }
    .range-actions { margin-left: 0; }
    .range-tools :is(.tool-button, .footer-button, .icon-button) { min-height: 44px; }
    kbd { display: none; }
  }
</style>
