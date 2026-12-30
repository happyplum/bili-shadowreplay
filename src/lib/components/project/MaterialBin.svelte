<script lang="ts" module>
  export interface BinMaterial {
    id: number;
    name: string;
    note: string;
    coverUrl: string;
    duration: number;
    createdAt: string;
  }
</script>

<script lang="ts">
  import { Film, Plus, Search } from "lucide-svelte";
  import PreviewThumbnail from "../PreviewThumbnail.svelte";
  import { MATERIAL_DRAG_TYPE } from "./ProjectTimeline.svelte";
  import { formatTimecode } from "../../time-format";

  interface Props {
    materials: BinMaterial[];
    currentMaterialId?: number;
    onAdd: (material: BinMaterial) => void;
    onPreview: (material: BinMaterial) => void;
  }

  let { materials, currentMaterialId, onAdd, onPreview }: Props = $props();

  let search = $state("");

  let shown = $derived.by(() => {
    const keyword = search.trim().toLowerCase();
    return materials
      .filter(
        (material) =>
          !keyword ||
          material.name.toLowerCase().includes(keyword) ||
          material.note.toLowerCase().includes(keyword),
      )
      .sort((a, b) => new Date(b.createdAt).getTime() - new Date(a.createdAt).getTime());
  });

  function dragStart(event: DragEvent, material: BinMaterial) {
    event.dataTransfer?.setData(MATERIAL_DRAG_TYPE, String(material.id));
    if (event.dataTransfer) event.dataTransfer.effectAllowed = "copy";
  }
</script>

<aside class="bin" aria-label="素材库">
  <div class="bin-head">
    <h2>素材库</h2>
    <label class="search">
      <Search class="h-3.5 w-3.5 shrink-0 text-[#6f7b8d]" />
      <input bind:value={search} placeholder="搜索素材" data-hotkey-block />
    </label>
  </div>

  <div class="bin-list sidebar-scrollbar">
    {#each shown as material (material.id)}
      <div
        class="item"
        role="listitem"
        aria-current={material.id === currentMaterialId ? "true" : undefined}
        draggable="true"
        ondragstart={(event) => dragStart(event, material)}
        title="拖到时间轴可插入片段，点击 ＋ 追加到末尾"
      >
        <PreviewThumbnail
          class="h-9 w-16"
          title="预览素材"
          label={`预览素材「${material.name}」`}
          corner={true}
          onclick={() => onPreview(material)}
        >
          {#if material.coverUrl}
            <img src={material.coverUrl} alt="" draggable="false" class="h-full w-full object-cover" />
          {:else}
            <Film class="h-4 w-4 text-[#6f7b8d]" />
          {/if}
          <span class="length">{formatTimecode(material.duration, 0)}</span>
        </PreviewThumbnail>
        <div class="meta">
          <span class="name" title={material.name}>{material.name}</span>
          {#if material.note}<span class="note" title={material.note}>{material.note}</span>{/if}
        </div>
        <button type="button" class="add" title="追加到时间轴末尾" onclick={() => onAdd(material)}>
          <Plus class="h-3.5 w-3.5" />
        </button>
      </div>
    {:else}
      <div class="empty">
        {materials.length === 0 ? "还没有素材，请先导入视频" : "没有匹配的素材"}
      </div>
    {/each}
  </div>
</aside>

<style>
  .bin {
    display: flex;
    width: 248px;
    flex-shrink: 0;
    flex-direction: column;
    border-right: 1px solid #222a35;
    background: #171c25;
    color: #dce5f3;
  }

  .bin-head {
    display: flex;
    flex-direction: column;
    gap: 8px;
    border-bottom: 1px solid #222a35;
    padding: 12px;
  }

  h2 {
    margin: 0;
    font-size: 12px;
    font-weight: 600;
  }

  .search {
    display: flex;
    align-items: center;
    gap: 6px;
    border: 1px solid #293442;
    border-radius: 8px;
    background: #0f131a;
    padding: 5px 8px;
  }

  .search input {
    min-width: 0;
    flex: 1;
    border: 0;
    background: transparent;
    padding: 0;
    color: #e9eef8;
    font-size: 12px;
    outline: none;
  }

  .search input:focus {
    box-shadow: none;
  }

  .bin-list {
    flex: 1;
    overflow-y: auto;
    padding: 6px;
  }

  .item {
    display: flex;
    align-items: center;
    gap: 8px;
    border-radius: 8px;
    padding: 6px;
    cursor: grab;
  }

  .item:hover {
    background: rgb(255 255 255 / 4%);
  }

  .item[aria-current="true"] {
    background: rgb(var(--c-accent-soft));
    box-shadow: inset 0 0 0 1px rgb(var(--c-accent-fg) / 30%);
  }

  .length {
    position: absolute;
    right: 2px;
    bottom: 2px;
    border-radius: 3px;
    background: rgb(0 0 0 / 70%);
    padding: 0 3px;
    color: #f3f4f6;
    font-family: ui-monospace, monospace;
    font-size: 9px;
    line-height: 11px;
  }

  .meta {
    display: flex;
    min-width: 0;
    flex: 1;
    flex-direction: column;
    gap: 2px;
  }

  .name,
  .note {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .name {
    font-size: 11px;
  }

  .note {
    color: #718095;
    font-size: 10px;
  }

  .add {
    display: inline-flex;
    flex-shrink: 0;
    border-radius: 6px;
    padding: 4px;
    color: #8c98aa;
  }

  .add:hover {
    background: rgb(10 132 255 / 20%);
    color: #55b9ff;
  }

  .empty {
    padding: 24px 12px;
    color: #718095;
    font-size: 11px;
    text-align: center;
  }
</style>
