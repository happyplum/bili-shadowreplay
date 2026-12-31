<script lang="ts">
  import { X } from "lucide-svelte";
  import { onMount, tick } from "svelte";
  import { mountToViewport } from "../actions/mountToViewport";
  import { trapFocus } from "../focus-trap";
  import type { RenderResolution } from "../interface";
  import { invoke } from "../invoker";
  import { pageVisibility } from "../page-visibility";
  import { clipPreview } from "../clip-preview";
  import { createPreviewAudio, ProjectPreviewPlayer } from "../project-playback";
  import { renderDimensions } from "../project-timeline";
  import { projectPlayback, type PreviewSource } from "../video-preview";
  import MaterialPlaybackControls from "./MaterialPlaybackControls.svelte";

  interface Props {
    source: PreviewSource;
    label?: string;
    onClose: () => void;
  }

  let { source, label, onClose }: Props = $props();
  let resolution: RenderResolution = "original";
  const visible = pageVisibility();
  let first: HTMLVideoElement;
  let second: HTMLVideoElement = $state();
  let container: HTMLElement = $state();
  let picture: HTMLButtonElement;
  let controls: MaterialPlaybackControls;
  type CutPlayer = ProjectPreviewPlayer | ReturnType<typeof clipPreview>;
  let media = $state.raw<HTMLVideoElement | CutPlayer>();
  let multiClip = $state(false);
  let fullscreen = $state(false);
  let secondActive = $state(false);
  let aspect = $state<number>();
  let error = $state("");

  $effect(() => {
    if (!visible()) onClose();
  });

  function setCanvas() {
    if (aspect || !first.videoWidth) return;
    const size = renderDimensions(resolution, first.videoWidth, first.videoHeight);
    aspect = size.width / size.height;
  }

  function failed() {
    media?.pause();
    error = "无法播放，请检查原文件是否存在，以及系统是否支持该视频编码。";
  }

  onMount(() => {
    let closed = false;
    const elements = [first];
    let player: CutPlayer | undefined;

    async function start() {
      if (source.kind === "project") {
        const { voices, segments, materialIds, resolution: savedResolution } = await projectPlayback(source.id);
        if (closed) return;
        resolution = source.resolution ?? savedResolution;
        if (segments.length === 1) {
          player = clipPreview(first, segments[0], voices[0].volume);
        } else {
          multiClip = true;
          await tick();
          if (closed) return;
          elements.push(second);
          const audio = createPreviewAudio();
          const cut = new ProjectPreviewPlayer(first, second, audio);
          player = cut;
          cut.addEventListener("activechange", () => { secondActive = cut.activeElement === second; });
          audio.setVoices(voices);
          cut.setSegments(segments);
          void invoke<{ video_starts: Record<number, number> }>("get_project_frame_rate", {
            materialIds,
          }).then(({ video_starts }) => cut.setVideoStarts(video_starts))
            .catch((cause) => console.warn("读取切片画面起点失败", cause));
        }
        media = player;
      } else {
        const url = await source.url();
        if (closed) return;
        if (!url) throw new Error("找不到视频源文件。");
        first.src = url;
        media = first;
      }
      try {
        await media.play();
      } catch (cause) {
        // If autoplay is blocked the normal play button remains available.
        if (!closed && !(cause instanceof DOMException && ["NotAllowedError", "AbortError"].includes(cause.name))) failed();
      }
    }

    void start().catch((cause) => {
      if (!closed) error = `无法打开预览。${cause instanceof Error ? cause.message : String(cause)}`;
    });
    return () => {
      closed = true;
      player?.dispose();
      for (const element of elements) {
        element.pause();
        element.removeAttribute("src");
        element.load();
      }
    };
  });
</script>

<svelte:window onkeydowncapture={(event) => {
  if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) return;
  event.preventDefault();
  if (fullscreen) void controls.toggleFullscreen();
  else onClose();
}} />

<div use:mountToViewport class="ui-modal-backdrop z-[1300]">
  <div
    use:trapFocus={{ initial: () => picture }}
    bind:this={container}
    class="ui-modal preview"
    class:fullscreen
    role="dialog"
    aria-modal="true"
    aria-label={label ?? (source.kind === "project" ? "切片预览" : "素材预览")}
  >
    {#if !fullscreen}
      <div class="ui-modal-header">
        <h3 class="truncate" title={source.title}>{source.title}</h3>
        <span class="ml-auto shrink-0 text-[11px] font-normal text-fg-muted">
          {source.kind === "project" ? "本地切片预览 · 不含补帧" : "本地视频预览"}
        </span>
        <button type="button" class="ui-btn ui-btn-icon ui-btn-ghost" aria-label="关闭预览" onclick={onClose}>
          <X class="h-4 w-4" />
        </button>
      </div>
    {/if}
    <div class="stage">
      <div class="canvas" style:--aspect={aspect ?? 16 / 9}>
        <!-- svelte-ignore a11y_media_has_caption -->
        <video bind:this={first} class:visible={!secondActive} playsinline onloadedmetadata={setCanvas} onerror={failed}></video>
        {#if multiClip}
          <!-- svelte-ignore a11y_media_has_caption -->
          <video bind:this={second} class:visible={secondActive} playsinline onerror={failed}></video>
        {/if}
      </div>
      <button type="button" bind:this={picture} class="absolute inset-0" aria-label="播放或暂停"
        onclick={() => { if (!error) void controls.togglePlayback(); }}></button>
      {#if error}
        <p class="pointer-events-none absolute inset-0 grid place-items-center bg-black/80 p-6 text-sm text-white" role="alert">{error}</p>
      {:else if !media}
        <span class="pointer-events-none absolute text-sm text-slate-300" role="status">正在打开视频…</span>
      {/if}
    </div>
    <MaterialPlaybackControls bind:this={controls} video={error ? undefined : media} {container} bind:fullscreen />
  </div>
</div>

<style>
  .preview { width: min(1000px, 100%); height: min(680px, 92vh); max-height: 100%; }
  .preview.fullscreen { position: fixed; inset: 0; width: 100%; height: 100%; border: 0; border-radius: 0; }
  .stage { position: relative; display: grid; place-items: center; flex: 1; min-height: 0; background: #10141b; container-type: size; }
  .canvas { position: relative; width: min(100cqw, calc(100cqh * var(--aspect))); aspect-ratio: var(--aspect); background: black; }
  video { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: contain; visibility: hidden; }
  video.visible { visibility: visible; }
</style>
