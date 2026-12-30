<script lang="ts">
  import { X } from "lucide-svelte";
  import { trapFocus } from "../focus-trap";

  interface Props {
    show?: boolean;
  }

  let { show = $bindable(false) }: Props = $props();

  interface Shortcut {
    // 每一项是一组同时按下的键，多组之间是“或”的关系
    keys: string[][];
    description: string;
  }

  const playbackShortcuts: Shortcut[] = [
    { keys: [["Space"]], description: "点击高亮按钮，默认播放 / 暂停" },
    { keys: [["←"], ["→"]], description: "后退 / 前进 5 秒" },
    { keys: [["Shift", "←"], ["Shift", "→"]], description: "暂停并后退 / 前进一帧" },
    { keys: [["G"]], description: "输入帧号跳转（从 0 开始）" },
  ];

  const previewShortcuts: Shortcut[] = [
    { keys: [["I"], ["O"]], description: "设置入点 / 出点（含当前帧）" },
    { keys: [["Shift", "L"]], description: "开启 / 关闭范围循环" },
    { keys: [["Shift", "X"]], description: "清除预览范围" },
  ];

  const editShortcuts: Shortcut[] = [
    { keys: [["M"]], description: "快速打点 / 调整较近的一端 / 原位取消" },
    { keys: [["["]], description: "设置选区入点" },
    { keys: [["]"]], description: "设置选区出点" },
    { keys: [["Ctrl/⌘", "B"]], description: "在播放头处分割片段" },
    { keys: [["Delete"], ["Backspace"]], description: "删除选中的片段" },
    { keys: [["Esc"]], description: "取消选择" },
    { keys: [["Ctrl/⌘", "Z"]], description: "撤销" },
    { keys: [["Ctrl/⌘", "Shift", "Z"], ["Ctrl", "Y"]], description: "重做" },
    { keys: [["Ctrl/⌘", "S"]], description: "立即保存" },
  ];
</script>

<svelte:window
  onkeydown={(event) => {
    if (show && event.key === "Escape") {
      event.preventDefault();
      event.stopImmediatePropagation();
      show = false;
    }
  }}
/>

{#snippet shortcutGroup(title: string, items: Shortcut[], hint = "")}
  <section>
    <div class="mb-2 flex items-baseline justify-between gap-2">
      <h3 class="text-xs font-medium text-gray-300">{title}</h3>
      {#if hint}
        <span class="text-[11px] text-gray-500">{hint}</span>
      {/if}
    </div>
    <ul class="space-y-2">
      {#each items as item}
        <li class="flex items-center justify-between gap-4">
          <span class="text-[13px] text-gray-300">{item.description}</span>
          <span class="flex shrink-0 items-center gap-1 text-[11px] text-gray-500">
            {#each item.keys as combo, comboIndex}
              {#if comboIndex > 0}
                <span class="px-0.5">/</span>
              {/if}
              {#each combo as key, keyIndex}
                {#if keyIndex > 0}
                  <span>+</span>
                {/if}
                <kbd
                  class="inline-flex h-5 min-w-[1.25rem] items-center justify-center rounded border border-gray-600 bg-[#2c2c2e] px-1.5 font-mono text-[11px] leading-none text-gray-200"
                  >{key}</kbd
                >
              {/each}
            {/each}
          </span>
        </li>
      {/each}
    </ul>
  </section>
{/snippet}

{#if show}
  <div class="fixed inset-0 z-[1100] flex items-center justify-center p-4">
    <button
      type="button"
      class="absolute inset-0 bg-black/60"
      aria-label="关闭快捷键说明"
      onclick={() => (show = false)}
    ></button>
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="shortcut-help-title"
      use:trapFocus
      tabindex="-1"
      class="relative flex w-[720px] max-w-full max-h-[92vh] flex-col rounded-lg bg-[#1c1c1e] shadow-2xl"
    >
      <div
        class="flex shrink-0 items-center justify-between border-b border-gray-800/50 px-4 py-3"
      >
        <h2 id="shortcut-help-title" class="text-base font-medium text-white">
          快捷键说明
        </h2>
        <button
          type="button"
          class="text-gray-400 hover:text-white"
          aria-label="关闭"
          onclick={() => (show = false)}
        >
          <X class="h-5 w-5" />
        </button>
      </div>

      <div class="sidebar-scrollbar overflow-y-auto px-4 py-4">
        <div class="grid gap-x-8 gap-y-5 sm:grid-cols-2">
          <div class="space-y-5">
            {@render shortcutGroup("播放", playbackShortcuts)}
            {@render shortcutGroup("预览范围", previewShortcuts, "仅影响本次预览")}
          </div>
          {@render shortcutGroup("剪辑", editShortcuts)}
        </div>
        <ul class="mt-5 list-disc space-y-1 border-t border-gray-800/50 pl-4 pt-3 text-xs leading-relaxed text-gray-400">
          <li>操作时间轴会保留按钮焦点。点击「快速打点」后，可移动播放头，按空格继续打点。</li>
          <li>按 M 快速打点，也可用 [ 和 ] 分别设置选区入点和出点。</li>
          <li>拖动片段边缘时会吸附到片段边界和播放头，按住 Shift 可暂时关闭吸附。</li>
          <li>在输入框中编辑时，剪辑快捷键不生效。</li>
        </ul>
      </div>
    </div>
  </div>
{/if}
