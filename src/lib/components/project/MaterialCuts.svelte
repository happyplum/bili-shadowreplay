<script lang="ts">
  import { ArrowUpRight, Film, PanelRightClose, Pencil, Play, Scissors } from "lucide-svelte";
  import { onMount, tick } from "svelte";
  import type { ProjectItem, TimelineClip } from "../../interface";
  import { invoke } from "../../invoker";
  import { cutRangesInTimeline, cutStartInTimeline, parseTimeline, type PlacedClip, type TimelineRange } from "../../project-timeline";
  import { createStateRefresh, watchStateChanges } from "../../state-refresh";
  import { formatTimecode } from "../../time-format";

  interface Props {
    projectId: number | null;
    currentClip?: TimelineClip;
    placed: PlacedClip[];
    materials: ReadonlyMap<number, { name: string }>;
    onJump: (position: number) => void;
    onHighlight: (ranges: TimelineRange[]) => void;
    onPreview: (cut: Cut) => void;
    onCollapse: () => void;
  }

  type Cut = Pick<ProjectItem, "id" | "title" | "duration"> & { clips: TimelineClip[] };
  let { projectId, currentClip, placed, materials, onJump, onHighlight, onPreview, onCollapse }: Props = $props();
  let cuts = $state.raw<Cut[]>([]);
  let loading = $state(true);
  let loadError = $state("");
  let message = $state("");
  let selected = $state<number | null>(null);
  let hoveredId = $state<number | null>(null);
  let editing = $state<{ id: number; materialId: number; original: string; draft: string } | null>(null);
  let saving = $state(false);

  // Reuse the project list and its change events. Moving the playhead only
  // filters the in-memory list, even when playback crosses a cut.
  const refresh = createStateRefresh(async () => {
    try {
      const projects = await invoke<ProjectItem[]>("get_projects");
      cuts = projects
        .filter((p) => p.id !== projectId && p.clip_count > 0)
        .map(({ id, title, duration, timeline }) => ({ id, title, duration, clips: parseTimeline(timeline).clips }));
      if (editing && !cuts.some((cut) => cut.id === editing?.id)) editing = null;
      loadError = "";
    } catch (cause) {
      loadError = "加载切片失败：" + cause;
    } finally {
      loading = false;
    }
  });
  onMount(() => watchStateChanges(refresh, ["projects-changed"]));

  // Don't switch the list away from a title being typed as playback advances.
  let materialId = $derived(editing?.materialId ?? currentClip?.material_id);
  let source = $derived(materialId == null ? "" : materials.get(materialId)?.name);
  let rows = $derived.by(() => {
    const result = [];
    for (const cut of cuts) {
      const part = cut.clips.find((clip) => clip.material_id === materialId);
      if (!part) continue;
      const position = cutStartInTimeline(placed, cut.clips[0], currentClip?.id);
      result.push({ cut, position, sourceStart: part.start });
    }
    return result.sort((a, b) => a.sourceStart - b.sourceStart || a.cut.id - b.cut.id);
  });

  $effect(() => {
    if (hoveredId === null) return;
    const row = rows.find(({ cut }) => cut.id === hoveredId);
    if (!row) return;
    onHighlight(cutRangesInTimeline(placed, row.cut.clips, currentClip?.id));
    return () => onHighlight([]);
  });

  function rename(cut: Cut) {
    const materialId = cut.clips.find((clip) => clip.material_id === currentClip?.material_id)?.material_id
      ?? cut.clips[0].material_id;
    selected = cut.id;
    message = "";
    editing = { id: cut.id, materialId, original: cut.title, draft: cut.title };
  }

  export async function revealCreated(id: number) {
    await refresh.run();
    const cut = cuts.find((cut) => cut.id === id);
    if (cut) rename(cut);
  }

  function focusTitle(input: HTMLInputElement) {
    void tick().then(() => {
      if (!input.isConnected) return;
      input.scrollIntoView({ block: "nearest" });
      input.focus();
      input.select();
    });
  }

  async function saveTitle() {
    if (!editing || saving) return;
    const edit = editing;
    const title = edit.draft.trim();
    if (!title || title === edit.original) {
      editing = null;
      return;
    }
    saving = true;
    try {
      const current = await invoke<string | null>("update_project_info", {
        id: edit.id, title, expectedTitle: edit.original,
      });
      if (current != null && current !== title) {
        message = `标题已在其他窗口改为「${current}」，请核对后再改名。`;
      }
      await refresh.run();
      if (editing === edit) editing = null;
    } catch (cause) {
      message = "改名失败：" + cause;
    } finally {
      saving = false;
    }
  }

  async function openCut(id: number) {
    try {
      await invoke("open_project", { projectId: id });
    } catch (cause) {
      message = "打开切片失败：" + cause;
      void refresh.run();
    }
  }
</script>

<aside class="flex w-[264px] shrink-0 flex-col border-l border-[#222a35] bg-[#171c25] text-[12px] text-[#dce5f3]" aria-label="素材切片">
  <div class="shrink-0 border-b border-[#222a35] px-3 pb-3 pt-2">
    <div class="flex items-center gap-2">
      <h2 class="font-semibold">素材切片</h2>
      <span class="rounded bg-[#293442] px-1.5 text-[11px] tabular-nums text-[#b1bfd2]">{rows.length}</span>
      <button type="button" class="icon-button ml-auto" title="收起切片列表" aria-label="收起切片列表" onclick={onCollapse}>
        <PanelRightClose class="h-4 w-4" />
      </button>
    </div>
    <div class="mt-1 flex items-center gap-1.5 text-[#9caec5]">
      <Film class="h-3.5 w-3.5 shrink-0" />
      <span class="truncate" title={source}>{source || "跟随播放头所在素材"}</span>
    </div>
  </div>
  {#if loadError || message}
    <p role="alert" class="break-words px-3 pt-2 text-[#ffadab]">{loadError || message}</p>
  {/if}
  <div class="sidebar-scrollbar min-h-0 flex-1 overflow-y-auto p-1.5">
    {#each rows as { cut, position } (cut.id)}
      {@const name = cut.title || "未命名切片"}
      <div
        class="cut-row"
        class:selected={selected === cut.id}
        role="group"
        aria-label={name}
        onpointerenter={() => (hoveredId = cut.id)}
        onpointerleave={() => (hoveredId = null)}
      >
        {#if editing?.id === cut.id}
          <div class="min-w-0 flex-1 py-1">
            <input
              use:focusTitle
              class="ui-input w-full text-[12px]"
              aria-label="切片名称"
              bind:value={editing.draft}
              readonly={saving}
              onblur={saveTitle}
              onkeydown={(event) => {
                if (event.isComposing || saving) return;
                if (event.key === "Enter") event.currentTarget.blur();
                if (event.key === "Escape") editing = null;
              }}
            />
            <p class="mt-1 text-[11px] text-[#9caec5]">{saving ? "正在保存…" : "Enter 保存 · Esc 取消"}</p>
          </div>
        {:else}
          <button
            type="button"
            class="min-w-0 flex-1 py-2 text-left"
            title={position === null ? "起点不在当前时间轴，打开切片查看" : `定位到 ${formatTimecode(position, 2)} · ${name}`}
            onclick={(event) => {
              if (position === null) return void openCut(cut.id);
              selected = cut.id;
              message = "";
              onJump(position);
              event.currentTarget.blur();
            }}
          >
            <span class="block truncate font-medium">{name}</span>
            <span class="mt-1 flex items-center gap-1 text-[11px] tabular-nums text-[#9caec5]">
              {#if position === null}
                <span>起点在时间轴外 · 打开切片</span>
              {:else}
                <span class="text-[#68bcff]">{formatTimecode(position, 2)}</span>
                <span>·</span>
                <span>时长 {formatTimecode(cut.duration, 2)}</span>
              {/if}
            </span>
          </button>
          <button
            type="button"
            class="icon-button"
            title="预览切片"
            aria-label={`预览切片「${name}」`}
            aria-haspopup="dialog"
            data-hotkey-block
            onclick={() => onPreview(cut)}
          >
            <Play class="h-3.5 w-3.5 text-[#68bcff]" fill="currentColor" />
          </button>
          <button type="button" class="icon-button" title="重命名" aria-label={`重命名「${name}」`} disabled={saving} onclick={() => rename(cut)}>
            <Pencil class="h-3.5 w-3.5" />
          </button>
          <button type="button" class="icon-button" title="打开切片" aria-label={`打开切片「${name}」`} onclick={() => openCut(cut.id)}>
            <ArrowUpRight class="h-4 w-4" />
          </button>
        {/if}
      </div>
    {:else}
      {#if !loadError}
        <div class="flex flex-col items-center gap-2 px-3 py-10 text-center text-[#9caec5]">
          <Scissors class="h-5 w-5 text-[#70829b]" />
          {#if loading}
            <p>正在加载切片…</p>
          {:else if materialId == null}
            <p>将素材添加到时间轴后查看切片</p>
          {:else}
            <p>该素材还没有其他切片</p>
            <p class="text-[11px]">设好入点和出点，点击「快速切片」</p>
          {/if}
        </div>
      {/if}
    {/each}
  </div>
</aside>

<style>
  .cut-row {
    display: flex;
    align-items: center;
    min-height: 56px;
    padding: 0 5px 0 10px;
    border-radius: 8px;
  }
  .cut-row:hover { background: rgb(255 255 255 / 4%); }
  .cut-row.selected { background: #15344c; }
</style>
