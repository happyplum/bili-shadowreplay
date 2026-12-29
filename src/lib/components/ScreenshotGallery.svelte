<script lang="ts">
  import { Camera, X } from "lucide-svelte";
  import { onMount } from "svelte";
  import { trapFocus } from "../focus-trap";
  import { get_static_url, invoke } from "../invoker";

  let { onclose, onpick }: { onclose: () => void; onpick: (url: string) => void } = $props();
  let dialog: HTMLDialogElement;
  type Shot = { name: string; url: string };
  let shots = $state<Shot[]>([]);
  let selected = $state<Shot | null>(null);
  let loading = $state(true);
  let error = $state("");

  async function load() {
    loading = true;
    error = "";
    try {
      const names = await invoke<string[]>("list_recording_screenshots");
      shots = await Promise.all(names.map(async name => ({
        name, url: await get_static_url("output", `screenshots/${name}`),
      })));
      selected = shots[0] ?? null;
    } catch (cause) {
      error = `无法读取截图：${cause}`;
    } finally {
      loading = false;
    }
  }

  onMount(() => {
    dialog.showModal();
    void load();
  });

  // Old filenames share a long prefix. Show the frame time in the grid.
  function screenshotLabel(name: string) {
    const match = /^录播截图_.+_(\d+-(?:\d{2}-)?\d{2}\.\d{3})(?:_(\d+))?\.png$/i.exec(name);
    if (!match) return name;
    const time = match[1].replaceAll("-", ":");
    return match[2] ? `${time} (${match[2]})` : time;
  }
</script>

<dialog bind:this={dialog} use:trapFocus aria-label="选择历史截图"
  class="ui-modal m-auto h-[min(660px,85vh)] w-[min(960px,94vw)] p-0 backdrop:bg-black/50"
  onkeydown={(event) => event.stopPropagation()}
  oncancel={(event) => {
    event.preventDefault();
    onclose();
  }}>
  <header class="ui-modal-header">
    <h2>选择历史截图</h2>
    <button class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost" aria-label="关闭截图库" onclick={onclose}><X size={16} /></button>
  </header>
  {#if loading || error || !selected}
    <div class="flex flex-1 flex-col items-center justify-center gap-3 p-5 text-sm text-fg-muted">
      {#if loading}
        <p role="status">正在读取截图…</p>
      {:else if error}
        <p role="alert">{error}</p>
        <button class="ui-btn" onclick={load}>重试</button>
      {:else}
        <Camera size={24} />
        <p>没有历史截图</p>
        <p class="text-xs">可以返回封面编辑器，从视频中截帧或上传本地图片。</p>
      {/if}
    </div>
  {:else}
    <div class="flex min-h-0 flex-1 flex-col sm:flex-row">
      <div class="grid max-h-[25%] shrink-0 grid-cols-3 content-start gap-2 overflow-y-auto p-3 sm:max-h-full sm:w-[32%] sm:grid-cols-2"
        aria-label="截图列表" role="group">
        {#each shots as shot (shot.name)}
          <button class="min-w-0 rounded-md border p-1 text-left {shot.name === selected.name ? 'border-accent bg-accent-soft' : 'border-transparent hover:bg-control-hover'}"
            title={shot.name} aria-label={shot.name} aria-pressed={shot.name === selected.name} onclick={() => (selected = shot)}>
            <img class="aspect-video w-full rounded-sm bg-sunken object-contain" src={shot.url} alt="" loading="lazy" />
            <span class="block truncate pt-1 text-[11px] tabular-nums">{screenshotLabel(shot.name)}</span>
          </button>
        {/each}
      </div>
      <figure class="flex min-h-0 min-w-0 flex-1 flex-col bg-sunken p-3">
        <img class="min-h-0 w-full flex-1 object-contain" src={selected.url} alt={`截图预览：${selected.name}`} />
        <figcaption class="break-all pt-2 text-center text-xs text-fg-muted">{selected.name}</figcaption>
      </figure>
    </div>
    <footer class="ui-modal-footer">
      <button class="ui-btn ui-btn-primary" onclick={() => onpick(selected.url)}>使用这张截图</button>
    </footer>
  {/if}
</dialog>
