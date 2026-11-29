<script lang="ts">
  import { Clapperboard } from "lucide-svelte";
  import { invoke } from "../invoker";
  import { formatTimecode } from "../time-format";

  interface Props {
    readonly materialId: number;
    readonly materialDuration: number;
    readonly video: HTMLVideoElement | undefined;
    readonly hidden: boolean;
  }

  type SaveState =
    | { readonly kind: "idle" }
    | { readonly kind: "saving" }
    | { readonly kind: "saved"; readonly projectId: number }
    | { readonly kind: "failed" };

  let { materialId, materialDuration, video, hidden }: Props = $props();
  const headingId = $props.id();
  let mediaDuration = $state(0);
  let mediaFailed = $state(false);
  let points = $state<{ start: number | null; end: number | null }>({ start: null, end: null });
  let save = $state<SaveState>({ kind: "idle" });
  let openFailed = $state(false);

  let duration = $derived(Math.min(mediaDuration, materialDuration));
  let canMark = $derived(Number.isFinite(duration) && duration > 0 && !mediaFailed);
  let range = $derived(
    points.start !== null && points.end !== null && points.end > points.start && points.end <= duration
      ? { start: points.start, end: points.end }
      : null,
  );
  let canSave = $derived(canMark && range !== null && save.kind !== "saving" && save.kind !== "saved");
  let hint = $derived.by(() => {
    if (mediaFailed) return "无法播放此素材，不能标记切片范围。";
    if (materialDuration <= 0) return "素材时长未知，暂不能生成切片。";
    if (!canMark) return "等待素材载入。";
    if (points.start === null && points.end === null) return "移动播放头，再分别设入点和出点。";
    if (points.start === null) return "还需设置入点。";
    if (points.end === null) return "还需设置出点。";
    if (points.end <= points.start) return "出点必须晚于入点，请重新设置。";
    if (range === null) return "出点超出了素材时长，请重新设置。";
    return `选中 ${formatTimecode(range.end - range.start, 2)}`;
  });

  $effect(() => {
    const media = video;
    if (!media) return;
    const sync = () => {
      mediaDuration = Number.isFinite(media.duration) ? media.duration : 0;
      mediaFailed = media.error !== null;
    };
    // Reading currentTime at the click works even before the next timeupdate.
    const events = ["loadstart", "loadedmetadata", "durationchange", "error", "emptied"];
    events.forEach((event) => media.addEventListener(event, sync));
    sync();
    return () => events.forEach((event) => media.removeEventListener(event, sync));
  });

  function mark(point: "start" | "end") {
    if (!video || !canMark || save.kind === "saving" || video.error) return;
    const time = video.currentTime;
    if (!Number.isFinite(time)) return;
    const value = Math.min(duration, Math.max(0, time));
    if (points[point] === value) return;
    points[point] = value;
    save = { kind: "idle" };
    openFailed = false;
  }

  function clear() {
    points = { start: null, end: null };
    save = { kind: "idle" };
    openFailed = false;
  }

  async function createCut() {
    if (!canSave || range === null) return;
    const selection = range;
    save = { kind: "saving" };
    try {
      const project = await invoke<{ id: number }>("create_project_from_material_range", {
        materialId,
        range: selection,
      });
      save = { kind: "saved", projectId: project.id };
    } catch (cause) {
      console.warn("快速切片保存失败", cause);
      save = { kind: "failed" };
    }
  }

  async function openCut() {
    if (save.kind !== "saved") return;
    openFailed = false;
    try {
      await invoke("open_project", { projectId: save.projectId });
    } catch {
      openFailed = true;
    }
  }
</script>

<section
  {hidden}
  aria-labelledby={headingId}
  class="quick-cut shrink-0 space-y-2 border-t border-line bg-surface px-3.5 py-2.5"
>
  <h2 id={headingId} class="text-[13px] font-semibold text-fg">快速切片</h2>
  <div class="flex flex-wrap items-center gap-2">
    <button type="button" class="ui-btn h-9" disabled={!canMark || save.kind === "saving"} onclick={() => mark("start")}>
      设入点
      <span class="font-mono tabular-nums text-accent-fg">{points.start === null ? "未设" : formatTimecode(points.start, 2)}</span>
    </button>
    <button type="button" class="ui-btn h-9" disabled={!canMark || save.kind === "saving"} onclick={() => mark("end")}>
      设出点
      <span class="font-mono tabular-nums text-accent-fg">{points.end === null ? "未设" : formatTimecode(points.end, 2)}</span>
    </button>
    <button type="button" class="ui-btn ui-btn-primary cut-create h-9" disabled={!canSave} onclick={createCut}>
      <Clapperboard size={14} aria-hidden="true" />
      {save.kind === "saving" ? "生成中…" : save.kind === "failed" ? "重试生成" : "生成切片"}
    </button>
    <button
      type="button"
      class="ui-btn ui-btn-ghost h-9"
      disabled={save.kind === "saving" || (points.start === null && points.end === null)}
      onclick={clear}
    >清除</button>
  </div>
  <div class="flex min-h-5 flex-wrap items-center gap-x-3 gap-y-1">
    <p role="status" class="text-xs leading-relaxed text-fg-secondary">
      {#if save.kind === "saved"}
        <span class="text-success-fg">切片已保存。</span>
      {:else}
        {hint}
      {/if}
    </p>
    {#if save.kind === "saved"}
      <button type="button" class="ui-btn ui-btn-ghost text-accent-fg" onclick={openCut}>打开切片</button>
    {/if}
  </div>
  {#if save.kind === "failed"}
    <p role="alert" class="text-xs leading-relaxed text-danger-fg">未能保存切片，已保留入点和出点，可以重试。</p>
  {:else if openFailed}
    <p role="alert" class="text-xs leading-relaxed text-danger-fg">无法打开切片，可以在切片列表中找到它。</p>
  {/if}
</section>

<style>
  .cut-create {
    background-color: #0068c9;
  }
  .cut-create:where(:hover:not(:disabled)) {
    background-color: #076bc7;
  }
  @media (pointer: coarse) {
    button { min-height: 44px; }
  }
</style>
