<script lang="ts">
  import type { FrameInterpolationEngine, RenderSettings } from "../interface";
  import { canStreamCopy, defaultRenderSettings, RENDER_PRESETS } from "../project-timeline";

  interface Props {
    value?: RenderSettings;
    singleOriginalClip: boolean;
    disabled?: boolean;
    layout?: "stacked" | "rows";
  }

  let { value = $bindable(defaultRenderSettings()), singleOriginalClip, disabled = false, layout = "stacked" }: Props = $props();
  const componentId = $props.id();
  const interpolationHintId = `${componentId}-interpolation-hint`;
  const av1HintId = `${componentId}-av1-hint`;
  let copyAvailable = $derived(canStreamCopy(value, singleOriginalClip));
  let copying = $derived(copyAvailable && value.stream_copy);
  let showAv1Hint = $derived(!copying && value.codec === "av1");

  function selectCodec(choice: RenderSettings["codec"] | "copy") {
    if (choice === "copy") {
      value.stream_copy = true;
    } else {
      delete value.stream_copy;
      value.codec = choice;
    }
  }

  const bitrates = [2000, 4000, 6000, 8000, 10000, 12000, 16000, 20000, 30000, 50000];
  let labelClass = $derived(layout === "rows"
    ? "grid grid-cols-[minmax(5rem,1fr)_minmax(0,min(55%,24rem))] items-center gap-4"
    : "block space-y-1.5");
  let captionClass = $derived(layout === "rows"
    ? "text-[12px] font-normal text-fg-secondary"
    : "ui-label");
</script>

<fieldset class="space-y-3 disabled:opacity-70" {disabled}>
  <label class={labelClass}>
    <span class={captionClass}>分辨率</span>
    <select
      class="ui-input w-full"
      aria-label="分辨率"
      bind:value={value.resolution}
    >
      <option value="original">使用原分辨率</option>
      {#each Object.entries(RENDER_PRESETS) as [resolution, preset]}
        <option value={resolution}>{preset.label}（{preset.width} × {preset.height}）</option>
      {/each}
    </select>
  </label>
  <label class={labelClass}>
    <span class={captionClass}>编码格式</span>
    <select class="ui-input w-full" aria-label="编码格式" aria-describedby={showAv1Hint ? av1HintId : undefined}
      bind:value={() => copying ? "copy" : value.codec, selectCodec}
    >
      <option value="copy" disabled={!copyAvailable}>原编码（快速）</option>
      <option value="h264">H.264 (AVC)</option>
      <option value="hevc">H.265 (HEVC)</option>
      <option value="av1">AV1</option>
    </select>
  </label>
  {#if copying}
    <p class="ui-hint">
      直接截取，不重编码。{#if layout === "stacked"}出点可能相差约 0.2 秒。{/if}
      文件可能保留入点前的画面数据，正常播放时会跳过。需要精确切点时请选择其他编码。
    </p>
  {:else}
    {#if !copyAvailable}
      <p class="ui-hint">原编码快速导出仅支持单段、原音量、原分辨率且不补帧的切片。</p>
    {/if}
    <label class={labelClass}>
      <span class={captionClass}>编码偏好</span>
      <select class="ui-input w-full" aria-label="编码偏好" bind:value={value.priority}>
        <option value="quality">画质优先</option>
        <option value="speed">速度优先</option>
      </select>
    </label>
    <label class={labelClass}>
      <span class={captionClass}>视频码率</span>
      <select class="ui-input w-full" aria-label="视频码率" bind:value={value.bitrate_kbps}>
        {#each bitrates as bitrate}
          <option value={bitrate}>{bitrate / 1000} Mbps</option>
        {/each}
        {#if !bitrates.includes(value.bitrate_kbps)}
          <option value={value.bitrate_kbps}>{value.bitrate_kbps / 1000} Mbps</option>
        {/if}
      </select>
    </label>
    {#if showAv1Hint}
      <p id={av1HintId} class="text-xs leading-relaxed text-fg-secondary">
        <span class="block">速度优先：NVIDIA NVENC → AMD AMF → CPU。</span>
        <span class="block">硬编不可用才回退。画质优先直接用 CPU。</span>
      </p>
    {/if}
  {/if}
  <label class="flex items-start justify-between gap-3">
    <span class="min-w-0">
      <span class="block text-[12px] font-medium text-fg">补帧至 60 fps</span>
      <span class="ui-hint block">为主轨中低于 60 fps 的片段补帧，渲染耗时会增加。</span>
    </span>
    <span class="ui-switch mt-0.5">
      <input type="checkbox" aria-label="补帧至 60 fps" bind:checked={value.frame_interpolation} />
      <span></span>
    </span>
  </label>
  {#if value.frame_interpolation}
    <div class="space-y-1">
      <label class={labelClass}>
        <span class={captionClass}>补帧引擎</span>
        <select
          class="ui-input w-full"
          aria-label="补帧引擎"
          aria-describedby={interpolationHintId}
          bind:value={() => value.frame_interpolation_engine ?? "cpu", (engine: FrameInterpolationEngine | "cpu") => {
            if (engine === "cpu") delete value.frame_interpolation_engine;
            else value.frame_interpolation_engine = engine;
          }}
        >
          <option value="cpu">CPU（默认）</option>
          <option value="amd_frc">AMD FRC</option>
          <option value="rife_vulkan">RIFE Vulkan</option>
        </select>
      </label>
      <p id={interpolationHintId} class="ui-hint">
        AMD FRC（Windows）支持 30 fps。RIFE Vulkan（Windows x64）需本地运行时，支持 15/20/24/25/30 fps。其他低帧率用 CPU，60 fps 及以上不补帧。
      </p>
    </div>
  {/if}
  {#if !copying}
    <p class="ui-hint">
      预设分辨率使用标注的固定尺寸，原分辨率按首个素材尺寸输出。素材等比缩放并补黑边，不拉伸、不裁切。画质优先通常耗时更长，实际效果取决于编码器。码率为目标值，越高文件通常越大。H.264 的播放兼容性更广。
    </p>
  {/if}
</fieldset>
