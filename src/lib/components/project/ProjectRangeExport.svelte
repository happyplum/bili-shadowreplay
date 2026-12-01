<script lang="ts">
  import { ChevronDown, Download, ListChecks, X } from "lucide-svelte";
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

  interface MarkedRange extends Range {
    key: number;
  }

  interface Props {
    time: number;
    duration: number;
    enabled: boolean;
    onSeek: (time: number) => void;
    onSubmit: (eventId: string, ranges: Range[]) => Promise<TaskRow>;
  }

  let { time, duration, enabled, onSeek, onSubmit }: Props = $props();

  const MAX_RANGES = 50;
  let nextKey = 0;
  let destroyed = false;
  let start = $state<number | null>(null);
  let ranges = $state.raw<MarkedRange[]>([]);
  let expanded = $state(false);
  let preparing = $state(false);
  let taskId = $state<string | null>(null);
  let error = $state("");
  let result = $state("");
  let busy = $derived(preparing || taskId !== null);
  let invalid = $derived(ranges.some((range) => range.end > duration));
  let canMark = $derived(enabled && !busy && ranges.length < MAX_RANGES);
  const listId = $props.id();

  function currentPosition() {
    return Math.max(0, Math.min(time, duration));
  }

  export function markIn() {
    if (!canMark) return;
    const position = currentPosition();
    result = "";
    if (position >= duration) {
      error = "入点须早于切片结尾。";
      return;
    }
    start = position;
    error = "";
  }

  export function markOut() {
    if (!canMark) return;
    if (start === null) {
      error = "请先设入点。";
      return;
    }
    const end = currentPosition();
    if (end <= start) {
      error = "出点必须晚于入点。";
      return;
    }
    ranges = [...ranges, { key: nextKey++, start, end }];
    start = null;
    error = "";
  }

  function clearStart() {
    start = null;
    error = "";
  }

  function removeRange(key: number) {
    if (busy) return;
    ranges = ranges.filter((range) => range.key !== key);
    expanded &&= ranges.length > 0;
    error = "";
  }

  async function submit() {
    if (!enabled || busy || invalid || ranges.length === 0) return;
    preparing = true;
    error = "";
    result = "";
    try {
      const task = await onSubmit(generateEventId(), ranges.map(({ start, end }) => ({ start, end })));
      if (!destroyed) taskId = task.id;
    } catch (cause) {
      if (!destroyed) error = `未能开始导出，已保留选区。${cause instanceof Error ? cause.message : String(cause)}`;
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
        result = `已生成 ${ranges.length} 个素材，可在「素材」中查看。`;
        ranges = [];
        expanded = false;
      } else if (task?.status === "cancelled") {
        result = "任务已取消，已保留选区。";
      } else {
        error = task
          ? `导出失败，已保留选区。${task.message}`
          : "任务状态已不可用，请先到「素材」核对结果，再决定是否重试。";
      }
    });
    return watchStateChanges(refresh, ["tasks-changed"], 5000);
  });

  onDestroy(() => { destroyed = true; });
</script>

<section class="range-export" aria-label="选区导出" data-project-range-export>
  <div class="range-tools">
    <span class="range-heading">选区导出</span>
    <div class="range-marks">
      <button type="button" class="tool-button" class:active={start !== null} disabled={!canMark} aria-keyshortcuts="[" title="在播放头处设入点（[）" onclick={markIn}>
        设入点 <kbd>[</kbd>
      </button>
      <button type="button" class="tool-button" disabled={!canMark || start === null} aria-keyshortcuts="]" title="在播放头处设出点并加入选区（]）" onclick={markOut}>
        设出点 <kbd>]</kbd>
      </button>
      {#if start !== null}
        <span class="range-in" title="当前入点">{formatTimecode(start, 2)}</span>
        <button type="button" class="icon-button" disabled={busy} aria-label="清除入点" title="清除入点" onclick={clearStart}>
          <X class="h-4 w-4" />
        </button>
      {/if}
    </div>
    <div class="range-actions">
      <button type="button" class="tool-button count" disabled={ranges.length === 0} aria-expanded={expanded} aria-controls={listId} onclick={() => (expanded = !expanded)}>
        {ranges.length} 个选区
        <ChevronDown class="h-3 w-3" />
      </button>
      {#if taskId}
        <button type="button" class="tool-button" onclick={() => openTaskCenter(taskId)}>
          <ListChecks class="h-3.5 w-3.5" />查看任务
        </button>
      {:else}
        <button type="button" class="footer-button export-material" disabled={!enabled || busy || invalid || ranges.length === 0} title="按当前切片导出设置，把每个选区分别保存到素材库" onclick={submit}>
          <Download class="h-3.5 w-3.5" />
          {preparing ? "准备中…" : "导出为素材"}
        </button>
      {/if}
    </div>
  </div>
  <div class="range-result" aria-live="polite">
    {#if error || invalid}
      <p class="range-error">{error || "有选区超过当前切片长度，请移除后重新打点。"}</p>
    {:else if taskId || result}
      <p>{taskId ? `正在导出 ${ranges.length} 个选区…` : result}</p>
    {:else if ranges.length === MAX_RANGES}
      <p>每批最多 {MAX_RANGES} 个选区，请先导出或移除选区。</p>
    {/if}
  </div>
  <ol id={listId} hidden={!expanded} aria-label="待导出的选区" class="range-list sidebar-scrollbar">
    {#each ranges as range, index (range.key)}
      <li>
        <button type="button" class="range-jump" title="跳到入点" onclick={() => onSeek(range.start)}>
          <span class="range-number">{index + 1}</span>
          {formatTimecode(range.start, 2)} – {formatTimecode(range.end, 2)}
        </button>
        <span class="range-duration">{range.end > duration ? "超出切片" : formatTimecode(range.end - range.start, 2)}</span>
        <button type="button" class="icon-button range-remove" disabled={busy} aria-label={`移除选区 ${index + 1}`} title="移除选区" onclick={() => removeRange(range.key)}>
          <X class="h-4 w-4" />
        </button>
      </li>
    {/each}
  </ol>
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

  .range-in, .range-jump, .range-duration, .count {
    font-variant-numeric: tabular-nums;
  }

  .export-material:not(:disabled) {
    border-color: #2871a6;
    background: #15344c;
    color: #bfe4ff;
  }

  .export-material:hover:not(:disabled) { background: #1b425e; }

  .range-result p { padding: 0 12px 5px; }
  .range-error { color: #ffadab; overflow-wrap: anywhere; }

  .range-list:not([hidden]) {
    max-height: min(142px, 22vh);
    overflow-y: auto;
    margin: 0;
    border-top: 1px solid #293442;
    padding: 0 12px;
  }

  .range-list li { display: flex; align-items: center; gap: 8px; }
  .range-list li + li { border-top: 1px solid #293442; }

  .range-jump {
    display: inline-flex;
    align-items: center;
    color: #dce5f3;
    text-align: start;
    min-height: 30px;
  }

  .range-jump:hover { color: #55b9ff; }
  .range-number { display: inline-block; min-width: 2.2em; color: #aebbd0; }
  .range-duration { margin-left: auto; }
  .range-remove:disabled { opacity: 0.45; }
  button:focus-visible { outline: 2px solid #55b9ff; outline-offset: 1px; }

  @media (max-width: 540px), (pointer: coarse) {
    .range-tools { padding-inline: 8px; }
    .range-actions { margin-left: 0; }
    .range-tools :is(.tool-button, .footer-button, .icon-button),
    .range-jump, .range-remove { min-height: 44px; }
    .range-remove { min-width: 44px; }
    kbd { display: none; }
  }
</style>
