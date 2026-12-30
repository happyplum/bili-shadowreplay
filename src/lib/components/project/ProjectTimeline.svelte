<script lang="ts" module>
  export interface MaterialInfo {
    id: number;
    name: string;
    coverUrl: string;
    url: string;
    /** Relative to the output directory. */
    file: string;
    duration: number;
  }

  export const MATERIAL_DRAG_TYPE = "application/x-bsr-material";
</script>

<script lang="ts">
  import { Film } from "lucide-svelte";
  import { onDestroy } from "svelte";
  import type { MaterialPeaks, ProjectTimeline } from "../../interface";
  import { moveTimelineSelection, placeClips, timelineDuration, trimClip, type PlacedClip, type TimelineRange } from "../../project-timeline";
  import type { PreviewRange } from "../../project-player";
  import { formatTimecode } from "../../time-format";

  interface Props {
    timeline: ProjectTimeline;
    materials: Map<number, MaterialInfo>;
    peaks: Map<number, MaterialPeaks>;
    /** Trims land on frames at this rate; 0 for none. */
    frameRate: number;
    previewRange: PreviewRange | null;
    highlightedRanges?: TimelineRange[];
    time: number;
    /** 1 fits the whole project into view. */
    zoom: number;
    /** The one export in point on the timeline, in seconds; null when unset. */
    inPoint?: number | null;
    /** The one export out point on the timeline, in seconds; null when unset. */
    outPoint?: number | null;
    selectedClipIds: string[];
    onSeek: (time: number) => void;
    onJump: (time: number) => void;
    onMoveMarks?: (start: number | null, end: number | null) => void;
    onScrub?: (active: boolean) => void;
    /** Also covers edits that only draw a ghost until pointer-up. */
    onGesture: (active: boolean) => void;
    /** Finish an edit that started from `before`. */
    onCommit: (timeline: ProjectTimeline, before: ProjectTimeline) => void;
    onSelectClips: (ids: string[]) => void;
    /** Insert between clips, without altering either neighbour. */
    onDropMaterial: (materialId: number, index: number) => void;
    onZoom: (zoom: number) => void;
  }

  let {
    timeline,
    materials,
    peaks,
    frameRate,
    previewRange,
    highlightedRanges = [],
    time,
    zoom,
    inPoint: savedIn = null,
    outPoint: savedOut = null,
    selectedClipIds,
    onSeek,
    onJump,
    onMoveMarks,
    onScrub,
    onGesture,
    onCommit,
    onSelectClips,
    onDropMaterial,
    onZoom,
  }: Props = $props();

  const RULER_HEIGHT = 24;
  const TRACK_HEIGHT = 84;
  const EDGE_PX = 7;
  const SNAP_PX = 8;
  const DRAG_THRESHOLD_PX = 4;
  const MARK_WIDTH = 10;
  /**
   * Narrower than this, a block shows no text, which it has no room for:
   * laid out again at every zoom, thousands of truncated texts cost the most.
   */
  const LABEL_MIN_PX = 20;
  /** How long after a zoom waveforms are drawn again at their new width. */
  const WAVE_SETTLE_MS = 150;
  const TRAILING_PX = 160;
  const TICK_STEPS = [0.1, 0.2, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600];

  let viewport: HTMLElement = $state();
  let viewportWidth = $state(800);
  let snapTime: number | null = $state(null);
  let materialDropIndex: number | null = $state(null);
  let content: HTMLElement = $state();
  let mainTrack: HTMLElement = $state();

  type ClipDrag = {
    kind: "move";
    clipIds: string[];
    pointerX: number;
    index: number | null;
  };
  type TrimDrag = {
    kind: "trim";
    clipId: string;
    edge: "start" | "end";
    base: ProjectTimeline;
    pointerX: number;
    /** Edge position in project px when the drag started. */
    edgeX: number;
    deltaPx: number;
  };
  let drag = $state.raw<ClipDrag | TrimDrag | null>(null);
  let marquee = $state<{ x: number; y: number; width: number; height: number } | null>(null);
  let cancelEdit: (() => void) | null = null;
  let cleanupSelectionGesture = () => {};

  let duration = $derived(timelineDuration(timeline));
  let markPreview = $state.raw<{ start: number | null; end: number | null } | null>(null);
  let inPoint = $derived(markPreview ? markPreview.start : savedIn);
  let outPoint = $derived(markPreview ? markPreview.end : savedOut);
  let pxPerSecond = $derived(
    Math.max(0.0005, ((viewportWidth - 48) / Math.max(duration, 10)) * zoom),
  );
  let contentWidth = $derived(Math.max(viewportWidth, duration * pxPerSecond + TRAILING_PX));
  let closeMarks = $derived(inPoint !== null && outPoint !== null && Math.abs(inPoint - outPoint) * pxPerSecond < MARK_WIDTH);
  let placed = $derived(placeClips(timeline));
  let selected = $derived(new Set(selectedClipIds));
  // Keep hit testing on the saved positions while showing the proposed order.
  let preview = $derived(
    drag?.kind === "move" && drag.index !== null
      ? placeClips(moveTimelineSelection(timeline, drag.clipIds, drag.index))
      : placed,
  );
  let insertion = $derived(materialDropIndex ?? (drag?.kind === "move" ? drag.index : null));
  let tickStep = $derived(TICK_STEPS.find((step) => step * pxPerSecond >= 84) ?? 3600);
  let ticks = $derived(
    Array.from({ length: Math.floor(contentWidth / pxPerSecond / tickStep) + 1 }, (_, i) => i * tickStep),
  );

  $effect(() => {
    if (!viewport) return;
    const observer = new ResizeObserver(() => (viewportWidth = viewport.clientWidth));
    observer.observe(viewport);
    viewportWidth = viewport.clientWidth;
    return () => observer.disconnect();
  });

  // Keep the playhead in view while it moves on its own.
  $effect(() => {
    const x = time * pxPerSecond;
    if (!viewport || drag || marquee || markPreview) return;
    const { scrollLeft, clientWidth } = viewport;
    if (x < scrollLeft || x > scrollLeft + clientWidth - 40) {
      viewport.scrollLeft = Math.max(0, x - clientWidth * 0.2);
    }
  });

  // History and remote refreshes can remove selected clips.
  $effect(() => {
    if (selectedClipIds.length === 0) return;
    const current = new Set(placed.map(({ clip }) => clip.id));
    const remaining = selectedClipIds.filter((id) => current.has(id));
    if (remaining.length !== selectedClipIds.length) onSelectClips(remaining);
  });

  function formatTick(seconds: number) {
    return formatTimecode(seconds, tickStep < 1 ? 1 : 0);
  }

  function timeAt(clientX: number) {
    const rect = viewport.getBoundingClientRect();
    return Math.max(0, (clientX - rect.left + viewport.scrollLeft) / pxPerSecond);
  }

  /** The nearest snap target within reach of `value`, in seconds. */
  function snap(value: number, targets: number[], enabled: boolean): number {
    if (!enabled) {
      snapTime = null;
      return value;
    }
    const threshold = SNAP_PX / pxPerSecond;
    let best: number | null = null;
    for (const target of targets) {
      if (Math.abs(target - value) <= threshold && (best === null || Math.abs(target - value) < Math.abs(best - value))) {
        best = target;
      }
    }
    snapTime = best;
    return best ?? value;
  }

  function clipEdges(): number[] {
    return [...placed.map((p) => p.offset), duration];
  }

  // Drags follow the pointer through window listeners, so they continue
  // outside the timeline without pointer capture.

  let stopScrub = () => {};
  function trackScrub(pointerId: number, update: (x: number) => void, finish?: (commit: boolean) => void) {
    onScrub?.(true);
    const move = (e: PointerEvent) => {
      if (e.pointerId === pointerId) update(e.clientX);
    };
    const up = (e?: PointerEvent) => {
      if (e && e.pointerId !== pointerId) return;
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
      stopScrub = () => {};
      onScrub?.(false);
      finish?.(e?.type === "pointerup");
    };
    stopScrub = up;
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
  }

  // The entire ruler, including the coloured lines, seeks without snapping.
  function startScrub(event: PointerEvent) {
    if (event.button !== 0) return;
    stopScrub();
    const scrub = (x: number) => onSeek(Math.min(timeAt(x), duration));
    scrub(event.clientX);
    trackScrub(event.pointerId, scrub);
  }

  function startMarkDrag(event: PointerEvent, edge: "in" | "out") {
    if (event.button !== 0 || cancelEdit) return;
    stopScrub();
    const start = savedIn;
    const end = savedOut;
    const point = edge === "in" ? start : end;
    const other = edge === "in" ? end : start;
    if (point === null) return;
    onJump(point);
    if (!onMoveMarks) return;

    // Apply the grab offset before timeAt clamps to zero, so either side can reach the start.
    const grabOffsetPx = (timeAt(event.clientX) - point) * pxPerSecond;
    let moved = false;
    markPreview = { start, end };
    trackScrub(event.pointerId, (x) => {
      if (!moved && Math.abs(x - event.clientX) < DRAG_THRESHOLD_PX) return;
      moved = true;
      const next = Math.min(timeAt(x - grabOffsetPx), duration);
      if (other !== null) {
        markPreview = { start: Math.min(next, other), end: Math.max(next, other) };
      } else if (next === duration || (edge === "out" && next > 0)) {
        markPreview = { start: null, end: next };
      } else {
        markPreview = { start: next, end: null };
      }
      onSeek(next);
    }, (commit) => {
      const preview = markPreview;
      markPreview = null;
      if (!moved || !preview) return;
      const collapsed = preview.start !== null && preview.end !== null && preview.end - preview.start < 1e-6;
      if (commit && onMoveMarks && savedIn === start && savedOut === end && !collapsed) {
        onMoveMarks(preview.start, preview.end);
      } else {
        onSeek(point);
      }
    });
  }

  /** Block remote replacement during an edit. Drag previews never change the saved timeline. */
  function trackEditGesture(event: PointerEvent) {
    onGesture(true);
    const move = (e: PointerEvent) => {
      if (e.pointerId === event.pointerId) moveClipDrag(e);
    };
    const finish = (e?: PointerEvent) => {
      if (e && e.pointerId !== event.pointerId) return;
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      cancelEdit = null;
      snapTime = null;
      try {
        if (e?.type === "pointerup") endClipDrag();
      } finally {
        drag = null;
        onGesture(false);
      }
    };
    cancelEdit = () => finish();
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
  }

  /** Empty track space starts a box; a click still seeks and clears selection. */
  function startMarquee(event: PointerEvent) {
    if (cancelEdit || event.button !== 0 || (event.target as HTMLElement).closest("[data-item], .ruler, .point-mark")) return;
    event.preventDefault();
    cleanupSelectionGesture();
    const rect = content.getBoundingClientRect();
    const origin = { x: event.clientX - rect.left, y: event.clientY - rect.top };
    const previous = event.shiftKey || event.ctrlKey || event.metaKey ? selectedClipIds : [];
    let moved = false;
    const move = (e: PointerEvent) => {
      if (e.pointerId !== event.pointerId) return;
      const bounds = content.getBoundingClientRect();
      const x = e.clientX - bounds.left;
      const y = e.clientY - bounds.top;
      if (!moved && Math.hypot(x - origin.x, y - origin.y) < DRAG_THRESHOLD_PX) return;
      moved = true;
      const box = { x: Math.min(origin.x, x), y: Math.min(origin.y, y), width: Math.abs(x - origin.x), height: Math.abs(y - origin.y) };
      marquee = box;
      const next = new Set(previous);
      for (const element of content.querySelectorAll<HTMLElement>("[data-item]")) {
        const item = element.getBoundingClientRect();
        const left = item.left - bounds.left;
        const top = item.top - bounds.top;
        if (left <= box.x + box.width && left + item.width >= box.x &&
            top <= box.y + box.height && top + item.height >= box.y) {
          next.add(element.dataset.item!);
        }
      }
      onSelectClips([...next]);
    };
    const finish = (e: PointerEvent) => {
      if (e.pointerId !== event.pointerId) return;
      cleanupSelectionGesture();
      marquee = null;
      if (!moved && e.type !== "pointercancel") {
        onSelectClips([]);
        onSeek(Math.min(timeAt(e.clientX), duration));
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
    cleanupSelectionGesture = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
    };
  }

  function cancelGesture(event: KeyboardEvent | FocusEvent) {
    if (event instanceof KeyboardEvent && event.key !== "Escape") return;
    cleanupSelectionGesture();
    stopScrub();
    cancelEdit?.();
    marquee = null;
    materialDropIndex = null;
  }

  onDestroy(() => {
    stopScrub();
    cleanupSelectionGesture();
    cancelEdit?.();
  });

  // Clips: reorder by dragging the body, trim by dragging an edge.
  function startClipDrag(event: PointerEvent, item: PlacedClip) {
    if (cancelEdit || event.button !== 0) return;
    event.stopPropagation();
    const id = item.clip.id;
    const alreadySelected = selectedClipIds.includes(id);
    if (event.shiftKey || event.ctrlKey || event.metaKey) {
      onSelectClips(alreadySelected ? selectedClipIds.filter((value) => value !== id) : [...selectedClipIds, id]);
      return;
    }
    const clipIds = alreadySelected ? selectedClipIds : [id];
    if (!alreadySelected) onSelectClips(clipIds);
    const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
    const x = event.clientX - rect.left;
    const edgeSize = Math.min(EDGE_PX, rect.width / 3);
    const edge = x < edgeSize ? "start" : rect.width - x < edgeSize ? "end" : null;
    if (edge && clipIds.length === 1) {
      drag = {
        kind: "trim",
        clipId: item.clip.id,
        edge,
        base: timeline,
        pointerX: event.clientX,
        edgeX: (edge === "start" ? item.offset : item.offset + item.duration) * pxPerSecond,
        deltaPx: 0,
      };
    } else {
      drag = { kind: "move", clipIds, pointerX: event.clientX, index: null };
    }
    trackEditGesture(event);
  }

  /** The pointer crosses a slot when it passes a clip's midpoint. */
  function insertionIndex(clientX: number, moving: readonly string[] = []) {
    const t = timeAt(clientX);
    const excluded = new Set(moving);
    let index = 0;
    for (const item of placed) {
      if (t <= item.offset + item.duration / 2) break;
      if (!excluded.has(item.clip.id)) index++;
    }
    return index;
  }

  function moveClipDrag(event: PointerEvent) {
    const state = drag;
    if (!state) return;
    if (state.kind === "move") {
      if (state.index === null && Math.abs(event.clientX - state.pointerX) < DRAG_THRESHOLD_PX) return;
      const index = insertionIndex(event.clientX, state.clipIds);
      if (index !== state.index) drag = { ...state, index };
      return;
    }
    // Snap the edge to the playhead and to the other clips' edges.
    const edgeTime = (state.edgeX + event.clientX - state.pointerX) / pxPerSecond;
    const snapped = snap(edgeTime, [time, ...clipEdges()], !event.shiftKey);
    drag = { ...state, deltaPx: snapped * pxPerSecond - state.edgeX };
  }

  /** Material time the dragged edge points at. */
  function trimSource(state: TrimDrag): { clip: PlacedClip; source: number } | null {
    const item = placeClips(state.base).find((p) => p.clip.id === state.clipId);
    if (!item) return null;
    const delta = state.deltaPx / pxPerSecond;
    const source = state.edge === "start" ? item.clip.start + delta : item.clip.end + delta;
    return { clip: item, source };
  }

  function trimmed(state: TrimDrag): ProjectTimeline {
    const result = trimSource(state);
    if (!result) return state.base;
    const material = materials.get(result.clip.clip.material_id);
    return trimClip(state.base, state.clipId, state.edge, result.source, material?.duration ?? 0, frameRate);
  }

  function endClipDrag() {
    const state = drag;
    if (!state) return;
    if (state.kind === "move") {
      if (state.index !== null) {
        const next = moveTimelineSelection(timeline, state.clipIds, state.index);
        if (next !== timeline) onCommit(next, timeline);
      }
      return;
    }
    if (Math.abs(state.deltaPx) < 0.5) return;
    const result = trimSource(state);
    if (!result) return;
    const material = materials.get(result.clip.clip.material_id);
    const next = trimClip(timeline, state.clipId, state.edge, result.source, material?.duration ?? 0, frameRate);
    onCommit(next, timeline);
    // Show the frame at the edit point.
    const item = placeClips(next).find((p) => p.clip.id === state.clipId);
    const frame = frameRate > 0 ? 1 / frameRate : 0.04;
    if (item) onSeek(state.edge === "start" ? item.offset : Math.max(item.offset, item.offset + item.duration - frame));
  }

  /** Geometry of a clip while it is being trimmed: the kept part and the change. */
  function trimPreview(item: PlacedClip) {
    if (drag?.kind !== "trim" || drag.clipId !== item.clip.id) return null;
    const next = placeClips(trimmed(drag)).find((p) => p.clip.id === item.clip.id);
    if (!next) return null;
    const removed = next.duration < item.duration;
    const change = Math.abs(next.duration - item.duration) * pxPerSecond;
    const width = item.duration * pxPerSecond;
    // Trimming darkens the part being removed; extending shows the part added.
    const start = drag.edge === "start";
    const left = start ? (removed ? 0 : -change) : removed ? width - change : width;
    // Where the edge will be, in the clip's own coordinates.
    const tip = start ? (removed ? change : -change) : removed ? width - change : width + change;
    return {
      left,
      width: change,
      removed,
      tip,
      label: start ? "入点" : "出点",
      source: start ? next.clip.start : next.clip.end,
    };
  }

  // Materials dragged in from the material bin.
  function dragOver(event: DragEvent) {
    if (!event.dataTransfer?.types.includes(MATERIAL_DRAG_TYPE)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
    materialDropIndex = insertionIndex(event.clientX);
  }

  function drop(event: DragEvent) {
    const id = Number(event.dataTransfer?.getData(MATERIAL_DRAG_TYPE));
    materialDropIndex = null;
    if (!Number.isSafeInteger(id) || id <= 0) return;
    event.preventDefault();
    onDropMaterial(id, insertionIndex(event.clientX));
  }

  function wheel(event: WheelEvent) {
    if (event.ctrlKey || event.metaKey) {
      event.preventDefault();
      // Zoom around the pointer.
      const anchor = timeAt(event.clientX);
      const nextZoom = Math.min(200, Math.max(1, zoom * (event.deltaY < 0 ? 1.15 : 1 / 1.15)));
      onZoom(nextZoom);
      requestAnimationFrame(() => {
        const rect = viewport.getBoundingClientRect();
        viewport.scrollLeft = anchor * pxPerSecond - (event.clientX - rect.left);
      });
    } else if (Math.abs(event.deltaY) > Math.abs(event.deltaX)) {
      event.preventDefault();
      viewport.scrollLeft += event.deltaY;
    }
  }

  // Source audio in the visible part of the clip.
  function waveform(
    canvas: HTMLCanvasElement,
    params: { data: MaterialPeaks | undefined; from: number; length: number; width: number },
  ) {
    let current = params;
    let drawn = params;
    // While zooming, the canvas stretches with its clip until the zoom settles.
    let settle: ReturnType<typeof setTimeout> | undefined;
    // The canvas's height as last laid out, told by an observer: reading it
    // after other canvases changed would lay the page out again for each clip.
    let height = 0;
    const observer = new ResizeObserver(([entry]) => {
      if (entry.contentRect.height === height) return;
      height = entry.contentRect.height;
      draw(current);
    });
    observer.observe(canvas);
    function draw(params: typeof current) {
      drawn = params;
      const { data, width } = params;
      const ratio = window.devicePixelRatio || 1;
      // Browsers cap canvas size; long clips at high zoom are drawn coarser.
      const pixels = Math.min(Math.max(1, Math.round(width * ratio)), 16000);
      // Until the observer tells, about what the track gives it.
      if (!height) height = 40;
      canvas.width = pixels;
      canvas.height = Math.round(height * ratio);
      const context = canvas.getContext("2d");
      if (!context) return;
      context.clearRect(0, 0, canvas.width, canvas.height);
      if (!data || data.peaks.length === 0) return;
      const from = params.from * data.rate;
      const span = params.length * data.rate;
      let max = 1;
      for (let i = Math.floor(from); i < Math.min(data.peaks.length, from + span); i++) max = Math.max(max, data.peaks[i]);
      context.fillStyle = "rgba(196, 181, 253, 0.55)";
      const middle = canvas.height / 2;
      for (let x = 0; x < pixels; x++) {
        const begin = Math.floor(from + (x / pixels) * span);
        const end = Math.max(begin + 1, Math.floor(from + ((x + 1) / pixels) * span));
        let peak = 0;
        for (let i = begin; i < end && i < data.peaks.length; i++) peak = Math.max(peak, data.peaks[i]);
        const h = Math.max(1, (peak / max) * middle * 0.95);
        context.fillRect(x, middle - h, 1, h * 2);
      }
    }
    draw(params);
    return {
      update(next: typeof params) {
        current = next;
        const same = next.data === drawn.data && next.from === drawn.from && next.length === drawn.length;
        clearTimeout(settle);
        if (same) {
          settle = setTimeout(() => draw(current), WAVE_SETTLE_MS);
        } else {
          draw(next);
        }
      },
      destroy() {
        clearTimeout(settle);
        observer.disconnect();
      },
    };
  }
</script>

<svelte:window onkeydown={cancelGesture} onblur={cancelGesture} ondragend={() => (materialDropIndex = null)} />

{#snippet pointMark(point: number, edge: "in" | "out")}
  {@const isIn = edge === "in"}
  {@const label = (isIn ? "入点 " : "出点 ") + formatTimecode(point, 2)}
  <!-- When both lines fit under the pointer, give each half of the track. -->
  <button
    type="button"
    class="point-mark"
    class:in-mark={isIn}
    class:out-mark={!isIn}
    class:movable={!!onMoveMarks}
    style:left="{point * pxPerSecond}px"
    style:width="{MARK_WIDTH}px"
    style:--hit-top="{RULER_HEIGHT + (closeMarks && !isIn ? TRACK_HEIGHT / 2 : 0)}px"
    style:height="{closeMarks ? TRACK_HEIGHT / 2 : TRACK_HEIGHT}px"
    style:--line-height="{RULER_HEIGHT + TRACK_HEIGHT}px"
    title="{label} · 点击定位{onMoveMarks ? '，拖动调整，按 M 取消该点' : ''}"
    aria-label="跳到{label}"
    data-in-mark={isIn ? "" : undefined}
    data-out-mark={isIn ? undefined : ""}
    onpointerdown={(event) => startMarkDrag(event, edge)}
    onclick={(event) => { if (event.detail === 0) onJump(point); }}
  >
    <span>{isIn ? "{" : "}"}</span>
  </button>
{/snippet}

<div class="timeline" title="在轨道空白处拖动框选，Ctrl / Cmd / Shift 点击增减选择，拖动所选片段一起移动，Esc 取消选择">
  <div class="labels">
    <div class="label ruler-label" style:height="{RULER_HEIGHT}px">时间</div>
    <div class="label main-label" style:height="{TRACK_HEIGHT}px" title="片段按顺序连续播放">
      <Film class="h-3.5 w-3.5 shrink-0 text-[#8b5cf6]" />
      主轨
    </div>
  </div>

  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="viewport sidebar-scrollbar" bind:this={viewport} onwheel={wheel}>
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="content" bind:this={content} onpointerdown={startMarquee} style:width="{contentWidth}px" style:--pps={pxPerSecond}>
      {#if marquee}
        <div class="selection-box" style:left="{marquee.x}px" style:top="{marquee.y}px" style:width="{marquee.width}px" style:height="{marquee.height}px"></div>
      {/if}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="ruler" style:height="{RULER_HEIGHT}px" onpointerdown={startScrub}>
        {#if previewRange}
          <div
            class="preview-range"
            style:left="{previewRange.start * pxPerSecond}px"
            style:width="{(previewRange.end - previewRange.start) * pxPerSecond}px"
          ></div>
        {/if}
        {#each ticks as tick}
          <div class="tick" style:left="{tick * pxPerSecond}px">
            <span>{formatTick(tick)}</span>
          </div>
        {/each}
      </div>

      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="track video-track"
        class:target={materialDropIndex !== null}
        bind:this={mainTrack}
        style:height="{TRACK_HEIGHT}px"
        ondragover={dragOver}
        ondragleave={(event) => {
          if (!mainTrack.contains(event.relatedTarget as Node)) materialDropIndex = null;
        }}
        ondrop={drop}
      >
        {#if placed.length === 0}
          <div class="track-hint">从左侧拖入素材，或点击「＋」追加到主轨</div>
        {/if}
        {#each preview as item (item.clip.id)}
          {@const material = materials.get(item.clip.material_id)}
          {@const width = item.duration * pxPerSecond}
          {@const wide = width > 64}
          {@const labelled = width >= LABEL_MIN_PX}
          {@const trim = trimPreview(item)}
          <div
            class="clip"
            class:labelled
            class:selected={selected.has(item.clip.id)}
            data-kind="clips"
            data-item={item.clip.id}
            class:dragging={drag?.kind === "move" && drag.index !== null && selected.has(item.clip.id)}
            class:missing={!material}
            role="button"
            tabindex="-1"
            style:--start={item.offset}
            style:--length={item.duration}
            title="{material?.name ?? "素材已删除"}（{formatTimecode(item.duration)}）"
            onpointerdown={(event) => startClipDrag(event, item)}
          >
            {#if labelled}
              <div class="clip-head">
                {#if material?.coverUrl && wide}
                  <img src={material.coverUrl} alt="" draggable="false" />
                {:else}
                  <Film class="h-3 w-3 shrink-0 text-violet-300" />
                {/if}
                <span class="clip-name">{material?.name ?? "素材已删除"}</span>
                <span class="clip-length">{formatTimecode(item.duration)}</span>
              </div>
            {/if}
            <canvas
              class="clip-wave"
              use:waveform={{ data: peaks.get(item.clip.material_id), from: item.clip.start, length: item.duration, width }}
            ></canvas>
            {#if selected.size < 2 || !selected.has(item.clip.id)}
              <span class="edge start"></span>
              <span class="edge end"></span>
            {/if}
            {#if trim}
              <div
                class="trim-change"
                class:removed={trim.removed}
                style:left="{trim.left}px"
                style:width="{trim.width}px"
              ></div>
              <div class="trim-tip" style:left="{trim.tip}px">
                {trim.label} {formatTimecode(trim.source)}
              </div>
            {/if}
          </div>
        {/each}
        {#if insertion !== null}
          {@const at = preview[insertion]?.offset ?? duration}
          <div class="insert-marker" style:left="{at * pxPerSecond}px">
            <span class="drop-label">{insertion === preview.length ? "追加" : "插入"} · {formatTimecode(at)}</span>
          </div>
        {/if}
      </div>
      <div class="selection-status">
        {#if selected.size > 1}
          已选 {selected.size} 段 · 拖动一起移动 · Esc 取消
        {/if}
      </div>

      {#each ticks as tick}
        <div class="grid-line" style:left="{tick * pxPerSecond}px" style:top="{RULER_HEIGHT}px"></div>
      {/each}
      {#if snapTime !== null}
        <div class="snap-line" style:left="{snapTime * pxPerSecond}px"></div>
      {/if}
      {#each highlightedRanges as range}
        <div
          class="cut-highlight"
          aria-hidden="true"
          style:left="{range.start * pxPerSecond}px"
          style:width="{(range.end - range.start) * pxPerSecond}px"
          style:height="{RULER_HEIGHT + TRACK_HEIGHT}px"
        ></div>
      {/each}
      {#if inPoint !== null && outPoint !== null && outPoint > inPoint}
        <div class="range-span" style:left="{inPoint * pxPerSecond}px" style:width="{(outPoint - inPoint) * pxPerSecond}px" style:top="{RULER_HEIGHT}px" data-range-span></div>
      {/if}
      {#if inPoint !== null}
        {@render pointMark(inPoint, "in")}
      {/if}
      {#if outPoint !== null}
        {@render pointMark(outPoint, "out")}
      {/if}
      <div class="playhead" style:left="{time * pxPerSecond}px">
        <span></span>
      </div>
    </div>
  </div>
</div>

<style>
  .selection-box {
    position: absolute;
    z-index: 30;
    border: 1px solid #55b9ff;
    background: rgb(10 132 255 / 18%);
    pointer-events: none;
  }

  .selection-status {
    position: sticky;
    width: max-content;
    height: 22px;
    padding: 3px 8px;
    color: #8dcdff;
    font-size: 11px;
    pointer-events: none;
  }

  .drop-label {
    position: absolute;
    top: -20px;
    padding: 2px 5px;
    border-radius: 3px;
    background: #0a84ff;
    color: white;
    white-space: nowrap;
    font-size: 10px;
  }

  .timeline {
    display: flex;
    border-top: 1px solid rgb(31 41 55 / 50%);
    background: #1c1c1e;
    user-select: none;
  }

  .labels {
    display: flex;
    width: 72px;
    height: max-content;
    flex-shrink: 0;
    flex-direction: column;
    border-right: 1px solid rgb(31 41 55 / 70%);
    background: #242426;
    color: #9ca3af;
    font-size: 12px;
  }

  .label {
    display: flex;
    align-items: center;
    gap: 8px;
    white-space: nowrap;
    border-bottom: 1px solid rgb(31 41 55 / 70%);
    padding: 0 12px;
  }

  .ruler-label {
    font-size: 10px;
    letter-spacing: 0.05em;
  }

  .main-label {
    background: rgb(139 92 246 / 8%);
  }

  .viewport {
    position: relative;
    flex: 1;
    height: max-content;
    overflow-x: auto;
    overflow-y: hidden;
  }

  .content {
    position: relative;
    min-width: 100%;
  }

  .ruler {
    position: relative;
    border-bottom: 1px solid rgb(31 41 55 / 70%);
    background: #202022;
    cursor: pointer;
  }

  .preview-range {
    position: absolute;
    inset-block: 0;
    min-width: 2px;
    border: solid #55b9ff;
    border-width: 2px 1px 0;
    background: rgb(53 167 255 / 15%);
    pointer-events: none;
  }

  .tick {
    position: absolute;
    top: 0;
    bottom: 0;
    border-left: 1px solid rgb(75 85 99 / 70%);
  }

  .tick span {
    position: absolute;
    top: 4px;
    left: 4px;
    color: #9ca3af;
    font-size: 10px;
    white-space: nowrap;
  }

  .grid-line {
    position: absolute;
    bottom: 0;
    border-left: 1px solid rgb(55 65 81 / 35%);
    pointer-events: none;
  }

  .track {
    position: relative;
    border-bottom: 1px solid rgb(31 41 55 / 70%);
  }

  .video-track {
    background: rgb(46 16 101 / 10%);
  }

  .video-track.target {
    background: rgb(139 92 246 / 16%);
  }

  .track-hint {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    padding-left: 16px;
    color: #9ca3af;
    font-size: 12px;
    pointer-events: none;
  }

  .clip.labelled {
    border-radius: 6px;
  }

  /* Without its heading, a clip's waveform fills it. */
  .clip:not(.labelled) .clip-wave {
    top: 0;
    height: 100%;
  }

  .clip {
    position: absolute;
    top: 4px;
    bottom: 4px;
    left: calc(var(--start) * var(--pps) * 1px);
    width: max(3px, calc(var(--length) * var(--pps) * 1px));
    overflow: visible;
    border: 1px solid rgb(139 92 246 / 50%);
    background: rgb(139 92 246 / 15%);
    cursor: grab;
  }

  .clip.selected {
    z-index: 5;
    border-color: #c4b5fd;
    box-shadow: 0 0 0 1px #c4b5fd;
  }

  .clip.dragging {
    opacity: 0.55;
    cursor: grabbing;
  }

  .clip.missing {
    border-color: rgb(248 113 113 / 60%);
    background: rgb(248 113 113 / 12%);
  }

  .clip-head {
    display: flex;
    height: 22px;
    align-items: center;
    gap: 6px;
    overflow: hidden;
    border-radius: 5px 5px 0 0;
    background: rgb(139 92 246 / 20%);
    padding: 0 6px;
    color: #ede9fe;
    font-size: 11px;
  }

  .clip-head img {
    height: 16px;
    width: 28px;
    flex-shrink: 0;
    border-radius: 3px;
    object-fit: cover;
  }

  .clip-name {
    min-width: 0;
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .clip-length {
    flex-shrink: 0;
    color: rgb(221 214 254 / 70%);
    font-family: ui-monospace, monospace;
    font-size: 10px;
  }

  .clip-wave {
    position: absolute;
    top: 22px;
    right: 0;
    bottom: 0;
    left: 0;
    width: 100%;
    height: calc(100% - 22px);
    pointer-events: none;
  }

  .edge {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 7px;
    cursor: ew-resize;
  }

  .edge.start {
    left: -1px;
    border-radius: 6px 0 0 6px;
  }

  .edge.end {
    right: -1px;
    border-radius: 0 6px 6px 0;
  }

  .clip:hover .edge,
  .clip.selected .edge {
    background: rgb(196 181 253 / 45%);
  }

  .trim-change {
    position: absolute;
    top: -1px;
    bottom: -1px;
    border-radius: 6px;
    background: rgb(196 181 253 / 25%);
    outline: 1px dashed #c4b5fd;
    pointer-events: none;
  }

  .trim-change.removed {
    background: rgb(0 0 0 / 55%);
  }

  .trim-tip {
    position: absolute;
    top: -22px;
    z-index: 30;
    transform: translateX(-50%);
    border-radius: 4px;
    background: #111827;
    padding: 2px 6px;
    color: #ede9fe;
    font-family: ui-monospace, monospace;
    font-size: 10px;
    white-space: nowrap;
    pointer-events: none;
  }

  .insert-marker {
    position: absolute;
    top: 0;
    bottom: 0;
    z-index: 30;
    width: 2px;
    margin-left: -1px;
    background: #fbbf24;
    pointer-events: none;
  }

  .snap-line {
    position: absolute;
    top: 24px;
    bottom: 0;
    z-index: 35;
    width: 1px;
    background: #fcd34d;
    pointer-events: none;
  }

  .playhead {
    position: absolute;
    top: 0;
    bottom: 0;
    z-index: 40;
    width: 1px;
    background: #0a84ff;
    pointer-events: none;
  }

  .playhead span {
    position: absolute;
    top: 0;
    left: 50%;
    width: 10px;
    height: 10px;
    transform: translateX(-50%);
    border-radius: 0 0 2px 2px;
    background: #0a84ff;
  }

  /* Only the track catches the pointer. The line and bracket extend over the ruler. */
  .point-mark {
    position: absolute;
    top: var(--hit-top);
    z-index: 39;
    transform: translateX(-50%);
    padding: 0;
    border: 0;
    background: none;
    color: #22c55e;
    cursor: pointer;
    touch-action: none;
  }

  .point-mark.movable { cursor: ew-resize; }
  .point-mark:hover, .point-mark:focus-visible { background: rgb(255 255 255 / 16%); }

  .point-mark::before {
    content: "";
    position: absolute;
    top: calc(-1 * var(--hit-top));
    height: var(--line-height);
    left: 50%;
    width: 2px;
    margin-left: -1px;
    background: currentColor;
    pointer-events: none;
  }

  .point-mark span {
    position: absolute;
    top: calc(-1 * var(--hit-top));
    left: 50%;
    transform: translateX(-50%);
    font: 700 13px/24px ui-monospace, monospace;
    pointer-events: none;
  }

  .out-mark { color: #f97316; }

  .cut-highlight {
    position: absolute;
    top: 0;
    z-index: 10;
    min-width: 2px;
    pointer-events: none;
    background: rgb(134 239 172 / 23%);
    border: solid rgb(134 239 172 / 85%);
    border-width: 2px 1px 1px;
  }

  .range-span {
    position: absolute;
    bottom: 0;
    z-index: 1;
    background: rgb(34 197 94 / 12%);
    border-top: 1px solid rgb(34 197 94 / 55%);
    pointer-events: none;
  }
</style>
