<script lang="ts">
  import { Play } from "lucide-svelte";
  import type { Snippet } from "svelte";

  interface Props {
    label: string;
    onclick: () => void;
    title?: string;
    class?: string;
    disabledReason?: string;
    children?: Snippet;
    corner?: boolean;
    large?: boolean;
  }

  let {
    label, onclick, title = "播放预览", class: size = "h-10 w-16", disabledReason,
    children, corner = false, large = false,
  }: Props = $props();
</script>

<button
  type="button"
  class="group/cover relative flex shrink-0 items-center justify-center overflow-hidden rounded-[6px] border border-line bg-sunken focus-visible:outline-accent {size}"
  title={disabledReason || title}
  aria-label={label}
  aria-haspopup="dialog"
  data-hotkey-block
  disabled={!!disabledReason}
  {onclick}
>
  {@render children?.()}
  {#if !disabledReason}
    <span
      class="pointer-events-none absolute grid place-items-center rounded-full bg-black/55 text-white transition-colors group-hover/cover:bg-black/75 group-focus-visible/cover:bg-black/75 {corner
        ? 'left-1 top-1 h-4 w-4'
        : large ? 'h-9 w-9' : 'h-5 w-5'}"
    >
      <Play class="ml-px {corner ? 'h-2.5 w-2.5' : large ? 'h-5 w-5' : 'h-3 w-3'}" fill="currentColor" />
    </span>
  {/if}
</button>
