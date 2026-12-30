<script lang="ts">
  import { Clapperboard } from "lucide-svelte";
  import { onMount } from "svelte";
  import { get_static_url, invoke, set_title } from "../invoker";
  import type { VideoItem } from "../interface";
  import { formatSize } from "../size-format";
  import { formatTimecode } from "../time-format";
  import TitleBar from "./TitleBar.svelte";
  import MaterialPlaybackControls from "./MaterialPlaybackControls.svelte";
  import MaterialQuickCut from "./MaterialQuickCut.svelte";

  interface Props {
    materialId: number;
  }

  let { materialId }: Props = $props();

  let material: VideoItem | null = $state(null);
  let url = $state("");
  let error = $state("");
  let creating = $state(false);
  let video: HTMLVideoElement = $state();
  let player: HTMLElement = $state();
  let controls: MaterialPlaybackControls = $state();
  let fullscreen = $state(false);

  onMount(async () => {
    try {
      material = await invoke<VideoItem>("get_video", { id: materialId });
      url = await get_static_url("output", material.file);
      await set_title(material.title || material.file);
    } catch (cause) {
      error = String(cause);
    }
  });

  async function createProject() {
    if (!material || creating) return;
    creating = true;
    try {
      const project = await invoke<{ id: number }>("create_project", {
        title: "",
        materialIds: [material.id],
      });
      await invoke("open_project", { projectId: project.id });
    } catch (cause) {
      alert("新建切片失败：" + cause);
    } finally {
      creating = false;
    }
  }
</script>

<main class="flex h-screen flex-col bg-[#1c1c1e] text-white">
  <div class="contents" inert={fullscreen}>
    <TitleBar tone="dark" title={material ? material.title || material.file : "素材预览"}>
      {#if material}
        <span class="truncate text-[12px] text-slate-400" title={material.external_path || material.note || material.file}>
          {formatTimecode(material.duration || material.length, 0)} · {formatSize(material.size)}
          · {new Date(material.created_at).toLocaleString()}
          {#if material.note} · {material.note}{/if}
        </span>
      {/if}
      {#snippet actions()}
        {#if material}
          <button class="ui-btn ui-btn-sm" disabled={creating} onclick={createProject}>
            <Clapperboard size={14} />
            用整段素材新建切片
          </button>
        {/if}
      {/snippet}
    </TitleBar>
  </div>

  {#if error}
    <div class="flex flex-1 items-center justify-center text-sm text-red-300">加载素材失败：{error}</div>
  {:else}
    <div bind:this={player} class="material-player" class:native-fullscreen={fullscreen}>
      <div class="relative min-h-0 min-w-0 flex-1 overflow-hidden bg-black">
        {#if url}
          <!-- svelte-ignore a11y_media_has_caption -->
          <video
            bind:this={video}
            src={url}
            playsinline
            class="absolute inset-0 h-full w-full object-contain"
          ></video>
          <button
            type="button"
            class="picture-toggle absolute inset-0 h-full w-full"
            aria-label="播放或暂停"
            title="播放 / 暂停"
            onclick={() => controls?.togglePlayback()}
          ></button>
        {/if}
      </div>
      <MaterialPlaybackControls bind:this={controls} {video} container={player} bind:fullscreen />
      {#if material}
        <MaterialQuickCut materialId={material.id} materialDuration={material.duration || material.length} {video} hidden={fullscreen} />
      {/if}
    </div>
  {/if}
</main>

<style>
  .material-player {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    background: black;
  }
  .material-player.native-fullscreen {
    position: fixed;
    inset: 0;
    z-index: 1000;
  }
  .picture-toggle:focus-visible { outline: 2px solid #0a84ff; outline-offset: -3px; }
</style>
