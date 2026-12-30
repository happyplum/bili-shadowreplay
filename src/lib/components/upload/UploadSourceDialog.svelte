<script lang="ts">
  import { formatTimecode } from "../../time-format";
  import { open } from "@tauri-apps/plugin-dialog";
  import { Clapperboard, FileVideo, Film, FolderOpen, Loader2, RefreshCw, Search, X } from "lucide-svelte";
  import { onDestroy, onMount } from "svelte";
  import { invoke, withOutputCovers } from "../../invoker";
  import type { ProjectItem, UploadSource, VideoItem } from "../../interface";
  import type { UploadPick } from "../../uploads";
  import { VIDEO_EXTENSIONS } from "../../video-files";
  import { filePreview, materialPreview, projectPreview, type PreviewSource } from "../../video-preview";
  import PreviewThumbnail from "../PreviewThumbnail.svelte";
  import VideoPreview from "../VideoPreview.svelte";

  interface Props {
    onPick: (pick: UploadPick) => Promise<void>;
    onClose: () => void;
  }

  let { onPick, onClose }: Props = $props();

  const tabs = [
    { value: "material", label: "素材", icon: Film },
    { value: "project", label: "切片", icon: Clapperboard },
    { value: "file", label: "视频文件", icon: FileVideo },
  ] as const;

  let tab: UploadSource = $state("project");
  let search = $state("");
  let loading = $state(true);
  let materials: (VideoItem & { coverUrl: string })[] = $state([]);
  let projects: (ProjectItem & { coverUrl: string })[] = $state([]);
  let selectedMaterial: number | null = $state(null);
  let selectedProject: number | null = $state(null);
  let file = $state("");
  let fileSize = $state(0);
  let sizeRequest = 0;
  let creating = $state(false);
  let playback = $state.raw<PreviewSource | null>(null);
  let disposed = false;

  let keyword = $derived(search.trim().toLowerCase());
  let shownMaterials = $derived(
    materials.filter(
      (material) =>
        !keyword ||
        material.title.toLowerCase().includes(keyword) ||
        (material.external_path || material.file).toLowerCase().includes(keyword) ||
        material.note.toLowerCase().includes(keyword),
    ),
  );
  let shownProjects = $derived(
    projects.filter(
      (project) =>
        !keyword ||
        project.title.toLowerCase().includes(keyword) ||
        project.note.toLowerCase().includes(keyword),
    ),
  );
  let pick: UploadPick | null = $derived.by(() => {
    if (tab === "material") {
      const item = shownMaterials.find((material) => material.id === selectedMaterial);
      return item ? { source: "material", item } : null;
    }
    if (tab === "project") {
      const item = shownProjects.find((project) => project.id === selectedProject);
      return item ? { source: "project", item } : null;
    }
    return file ? { source: "file", file } : null;
  });

  onMount(async () => {
    try {
      const [videoList, projectList] = await Promise.all([
        invoke<VideoItem[]>("get_all_videos"),
        invoke<ProjectItem[]>("get_projects"),
      ]);
      if (disposed) return;
      const covers = new Map<string, string>();
      videoList.sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at));
      const videos = await withOutputCovers(videoList, covers);
      if (disposed) return;
      materials = videos;
      const clips = await withOutputCovers(projectList, covers);
      if (!disposed) projects = clips;
    } catch (error) {
      if (!disposed) alert("读取素材和切片失败：" + error);
    } finally {
      if (!disposed) loading = false;
    }
  });

  async function chooseFile() {
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: "视频文件", extensions: VIDEO_EXTENSIONS }],
      });
      if (disposed || typeof selected !== "string") return;
      // The same path can be selected again after the file changes.
      const request = ++sizeRequest;
      file = selected;
      fileSize = 0;
      const size = await invoke<number>("get_file_size", { filePath: selected }).catch(() => 0);
      if (!disposed && request === sizeRequest) fileSize = size;
    } catch (error) {
      if (!disposed) alert("选择文件失败：" + error);
    }
  }

  onDestroy(() => {
    disposed = true;
  });

  async function confirm() {
    if (!pick || creating) return;
    creating = true;
    try {
      await onPick(pick);
    } finally {
      if (!disposed) creating = false;
    }
  }

  function formatSize(bytes: number) {
    if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(2)} GB`;
    if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
    return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  }

  function fileName(path: string) {
    return path.split(/[\\/]/).pop() ?? path;
  }
</script>

<svelte:window
  onkeydown={(event) => {
    if (event.key === "Escape" && !event.defaultPrevented && !event.isComposing && !playback) {
      event.preventDefault();
      onClose();
    }
  }}
/>

{#snippet sourceRow(
  selected: boolean, onSelect: () => void, onPreview: () => void,
  coverUrl: string, title: string, detail: string, badge: string, posted: string,
  previewBlocked = "",
)}
  <div
    class="flex w-full items-center rounded-[8px] border pl-2.5 transition-colors {selected
      ? 'border-accent/70 bg-accent-soft/50'
      : 'border-transparent hover:bg-control-hover/60'}"
  >
    <PreviewThumbnail
      class="h-9 w-16"
      label={`封面预览「${title}」`}
      disabledReason={creating ? "正在打开投稿" : previewBlocked}
      onclick={onPreview}
    >
      {#if coverUrl}
        <img src={coverUrl} alt="" class="h-full w-full object-cover" />
      {:else if previewBlocked}
        <FileVideo class="h-4 w-4 text-fg-faint" />
      {/if}
    </PreviewThumbnail>
    <button
      type="button"
      class="flex min-h-[52px] min-w-0 flex-1 items-center gap-3 py-2 pl-3 pr-2.5 text-left"
      aria-pressed={selected}
      onclick={onSelect}
      ondblclick={() => {
        onSelect();
        void confirm();
      }}
    >
      <span class="min-w-0 flex-1">
        <span class="block truncate text-[12px] font-medium text-fg" {title}>{title}</span>
        <span class="block truncate text-[11px] text-fg-muted">{detail}</span>
      </span>
      {#if posted}
        <span class="ui-badge ui-badge-success">已投稿</span>
      {/if}
      {#if badge}
        <span class="ui-badge">{badge}</span>
      {/if}
    </button>
  </div>
{/snippet}

<div class="ui-modal-backdrop" inert={!!playback}>
  <div class="ui-modal h-[min(600px,90vh)] w-[620px] max-w-full" role="dialog" aria-modal="true" aria-labelledby="upload-source-title">
    <div class="ui-modal-header">
      <h3 id="upload-source-title">新建投稿</h3>
      <button type="button" class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost -mr-1.5" aria-label="关闭" onclick={onClose}>
        <X class="h-4 w-4" />
      </button>
    </div>

    <div class="flex shrink-0 items-center justify-between gap-3 border-b border-line px-[18px] py-3">
      <div class="ui-tabs" role="tablist" aria-label="投稿来源">
        {#each tabs as item (item.value)}
          <button type="button" role="tab" class="ui-tab" aria-selected={tab === item.value} onclick={() => (tab = item.value)}>
            <item.icon class="h-3.5 w-3.5" />
            {item.label}
          </button>
        {/each}
      </div>
      {#if tab !== "file"}
        <div class="relative">
          <Search class="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-fg-faint" />
          <input class="ui-input w-48 pl-8" placeholder="搜索标题或备注" bind:value={search} />
        </div>
      {/if}
    </div>

    <div class="ui-modal-body custom-scrollbar-light p-2">
      {#if tab === "file"}
        <div class="flex h-full flex-col items-center justify-center gap-3 p-6 text-center">
          {#if file}
            <PreviewThumbnail
              class="h-14 w-24"
              label={`预览文件「${fileName(file)}」`}
              disabledReason={creating ? "正在打开投稿" : ""}
              onclick={() => (playback = filePreview(file))}
            />
            <div class="max-w-full space-y-1">
              <p class="truncate text-[13px] font-medium text-fg" title={file}>{fileName(file)}</p>
              <p class="break-all font-mono text-[11px] text-fg-muted">{file}</p>
              {#if fileSize}
                <p class="text-[11px] text-fg-muted">{formatSize(fileSize)}</p>
              {/if}
            </div>
          {:else}
            <FileVideo class="h-10 w-10 text-fg-faint" />
            <div class="space-y-1">
              <p class="text-[13px] font-medium text-fg">选择要投稿的视频文件</p>
              <p class="ui-hint">投稿时直接使用该文件，不会复制到素材库。</p>
            </div>
          {/if}
          <button type="button" class="ui-btn" onclick={chooseFile}>
            <FolderOpen class="h-3.5 w-3.5" />
            {file ? "重新选择" : "选择文件"}
          </button>
        </div>
      {:else if loading}
        <div class="flex h-full items-center justify-center gap-2 text-[12px] text-fg-muted">
          <RefreshCw class="h-4 w-4 animate-spin" />
          加载中...
        </div>
      {:else if tab === "material"}
        {#if shownMaterials.length === 0}
          <div class="flex h-full items-center justify-center text-[12px] text-fg-muted">
            {materials.length ? "没有找到匹配的素材" : "还没有素材，可在素材页导入视频"}
          </div>
        {:else}
          <div class="space-y-0.5">
            {#each shownMaterials as material (material.id)}
              {@render sourceRow(
                selectedMaterial === material.id,
                () => (selectedMaterial = material.id),
                () => (playback = materialPreview(material)),
                material.coverUrl,
                material.title || fileName(material.external_path || material.file),
                [formatTimecode(material.duration, 0), material.note].filter(Boolean).join(" · "),
                "",
                material.bvid,
              )}
            {/each}
          </div>
        {/if}
      {:else if shownProjects.length === 0}
        <div class="flex h-full items-center justify-center text-[12px] text-fg-muted">
          {projects.length ? "没有找到匹配的切片" : "还没有切片，可在切片页新建"}
        </div>
      {:else}
        <div class="space-y-0.5">
          {#each shownProjects as project (project.id)}
            {@render sourceRow(
              selectedProject === project.id,
              () => (selectedProject = project.id),
              () => (playback = projectPreview(project)),
              project.coverUrl,
              project.title || "未命名切片",
              [formatTimecode(project.duration, 0), `${project.clip_count} 段`].join(" · "),
              "投稿时生成视频",
              project.bvid,
              project.clip_count > 0 ? "" : "切片暂无片段",
            )}
          {/each}
        </div>
      {/if}
    </div>

    <div class="ui-modal-footer">
      <button type="button" class="ui-btn" onclick={onClose}>取消</button>
      <button type="button" class="ui-btn ui-btn-primary" disabled={!pick || creating} onclick={confirm}>
        {#if creating}
          <Loader2 class="h-3.5 w-3.5 animate-spin" />
        {/if}
        下一步
      </button>
    </div>
  </div>
</div>

{#if playback}
  <VideoPreview source={playback} label={tab === "file" ? "视频文件预览" : undefined} onClose={() => (playback = null)} />
{/if}
