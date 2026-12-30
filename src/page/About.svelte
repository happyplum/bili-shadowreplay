<script lang="ts">
  import { onMount } from "svelte";
  import { open } from "../lib/invoker";
  import { BookOpen, MessageCircle, MessageSquareWarning, Download, LoaderCircle, Heart, RefreshCw } from "lucide-svelte";
  import { hasNewVersion, latestVersion, updateStatus, checkForUpdates, installUpdate } from "../lib/stores/version";
  import { registerCommands } from "../lib/stores/commands";
  import FeedbackModal from "../lib/components/FeedbackModal.svelte";

  const DOCS_URL = "https://bsr.powerlive.io/";
  const COMMUNITY_URL = "https://qm.qq.com/q/v4lrE6gyum";
  const RELEASES_URL = "https://github.com/happyplum/bili-shadowreplay/releases";

  let version = `v${__APP_VERSION__}`;
  let showDonateModal = $state(false);
  let showFeedbackModal = $state(false);
  let updateBusy = $derived(["checking", "downloading", "installing", "restarting"].includes($updateStatus.phase));
  let downloadPercent = $derived($updateStatus.total
    ? Math.min(100, Math.floor($updateStatus.downloaded / $updateStatus.total * 100))
    : undefined);

  onMount(() =>
    registerCommands([
      {
        id: "about:check-update",
        group: "action",
        title: "检查更新",
        detail: "关于",
        icon: RefreshCw,
        keywords: ["check update", "upgrade", "version"],
        page: "关于",
        run: checkForUpdates,
      },
      {
        id: "about:docs",
        group: "action",
        title: "使用说明",
        detail: "关于",
        icon: BookOpen,
        keywords: ["docs", "documentation", "help", "manual"],
        run: () => open(DOCS_URL),
      },
      {
        id: "about:community",
        group: "action",
        title: "交流群",
        detail: "关于",
        icon: MessageCircle,
        keywords: ["community", "qq", "group"],
        run: () => open(COMMUNITY_URL),
      },
      {
        id: "about:feedback",
        group: "action",
        title: "反馈问题",
        detail: "关于",
        icon: MessageSquareWarning,
        keywords: ["feedback", "bug", "report", "log"],
        page: "关于",
        run: () => (showFeedbackModal = true),
      },
      {
        id: "about:donate",
        group: "action",
        title: "打赏支持",
        detail: "关于",
        icon: Heart,
        keywords: ["donate", "sponsor", "support"],
        page: "关于",
        run: () => (showDonateModal = true),
      },
    ]),
  );

  function toggleDonateModal() {
    showDonateModal = !showDonateModal;
  }

  function handleModalClickOutside(event) {
    const modal = document.querySelector(".mac-modal");
    if (modal && !modal.contains(event.target)) {
      showDonateModal = false;
    }
  }
</script>

<div class="flex-1 overflow-auto bg-canvas p-6 custom-scrollbar-light">
  <div class="mx-auto max-w-2xl space-y-8">
    <!-- App Info -->
    <div class="space-y-4 text-center">
      <img src="/icon.svg" alt="BiliBili ShadowReplay Logo" class="mx-auto h-20 w-20" />
      <div class="space-y-1">
        <h1 class="text-[22px] font-semibold text-fg">
          BiliBili ShadowReplay
        </h1>
        <p class="text-[12px] text-fg-muted tabular-nums">Version {version}</p>
      </div>
      <div class="space-y-2" aria-live="polite" aria-busy={updateBusy}>
        {#if $hasNewVersion}
          <button
            class="ui-btn ui-btn-primary disabled:cursor-wait disabled:opacity-60"
            disabled={updateBusy}
            onclick={installUpdate}
          >
            {#if updateBusy}<LoaderCircle class="w-3.5 h-3.5 animate-spin" />{:else}<Download class="w-3.5 h-3.5" />{/if}
            {#if $updateStatus.phase === "downloading"}
              正在下载{downloadPercent === undefined ? "…" : ` ${downloadPercent}%`}
            {:else if $updateStatus.phase === "installing"}正在更新…
            {:else if $updateStatus.phase === "restarting"}正在重启…
            {:else if $updateStatus.phase === "restart-required"}重启应用
            {:else if $updateStatus.phase === "blocked"}继续更新并重启
            {:else}更新至 {$latestVersion} 并重启{/if}
          </button>
          {#if $updateStatus.phase === "available"}
            <p class="ui-hint">下载完成后会自动重启，请先保存并关闭剪辑器。</p>
          {:else if $updateStatus.phase === "blocked"}
            <p class="ui-hint" role="status">{$updateStatus.error}</p>
          {/if}
          {#if $updateStatus.phase === "downloading" && downloadPercent !== undefined}
            <progress class="h-1.5 w-48 accent-accent" value={downloadPercent} max="100" aria-label="更新下载进度"></progress>
          {/if}
        {/if}
        {#if !["downloading", "installing", "restarting", "restart-required"].includes($updateStatus.phase)}
          <div class="flex items-center justify-center gap-3 text-[12px] text-accent-fg">
            <button class="inline-flex items-center gap-1 hover:underline disabled:opacity-50" disabled={updateBusy} onclick={checkForUpdates}>
              <RefreshCw class={`h-3.5 w-3.5 ${updateBusy ? "animate-spin" : ""}`} />
              {$updateStatus.phase === "checking" ? "正在检查更新…" : "检查更新"}
            </button>
            <button class="hover:underline" onclick={() => open(RELEASES_URL)}>查看更新日志</button>
          </div>
          {#if $updateStatus.phase === "current"}<p class="text-[11px] text-fg-muted">当前已是最新版本</p>{/if}
        {/if}
        {#if $updateStatus.error && $updateStatus.phase !== "blocked"}
          <p class="text-[12px]" class:text-fg-muted={$updateStatus.phase === "check-error"} class:text-danger-fg={$updateStatus.phase !== "check-error"} role={$updateStatus.phase === "check-error" ? "status" : "alert"}>
            {$updateStatus.phase === "check-error" ? "暂时无法检查更新，请稍后重试。" : $updateStatus.phase === "restart-required" ? "更新已安装，请重试重启或手动重启应用。" : "更新失败，请重试或前往发布页下载安装。"}
          </p>
          <p class="break-words text-[11px] text-fg-faint">{$updateStatus.error}</p>
        {/if}
      </div>
    </div>

    <!-- Quick Actions -->
    <div class="grid grid-cols-4 gap-3">
      <button
        class="ui-card p-4 transition-colors hover:border-line-strong hover:bg-control-hover/50"
        onclick={() => open(DOCS_URL)}
      >
        <div class="flex flex-col items-center space-y-2">
          <div
            class="flex h-9 w-9 items-center justify-center rounded-full bg-accent-soft text-accent-fg"
          >
            <BookOpen class="h-[18px] w-[18px]" />
          </div>
          <span class="text-[13px] font-medium text-fg"
            >说明</span
          >
        </div>
      </button>
      <button
        class="ui-card p-4 transition-colors hover:border-line-strong hover:bg-control-hover/50"
        onclick={() => open(COMMUNITY_URL)}
      >
        <div class="flex flex-col items-center space-y-2">
          <div
            class="flex h-9 w-9 items-center justify-center rounded-full bg-accent-soft text-accent-fg"
          >
            <MessageCircle class="h-[18px] w-[18px]" />
          </div>
          <span class="text-[13px] font-medium text-fg"
            >交流群</span
          >
        </div>
      </button>
      <button
        class="ui-card p-4 transition-colors hover:border-line-strong hover:bg-control-hover/50"
        onclick={() => (showFeedbackModal = true)}
      >
        <div class="flex flex-col items-center space-y-2">
          <div
            class="flex h-9 w-9 items-center justify-center rounded-full bg-accent-soft text-accent-fg"
          >
            <MessageSquareWarning class="h-[18px] w-[18px]" />
          </div>
          <span class="text-[13px] font-medium text-fg"
            >反馈问题</span
          >
        </div>
      </button>
      <button
        class="ui-card p-4 transition-colors hover:border-line-strong hover:bg-control-hover/50"
        onclick={toggleDonateModal}
      >
        <div class="flex flex-col items-center space-y-2">
          <div
            class="flex h-9 w-9 items-center justify-center rounded-full bg-pink-500/15 text-pink-500"
          >
            <Heart class="h-[18px] w-[18px]" />
          </div>
          <span class="text-[13px] font-medium text-fg"
            >打赏支持</span
          >
        </div>
      </button>
    </div>

  </div>
</div>

{#if showDonateModal}
  <div
    class="ui-modal-backdrop"
    style="position: absolute; min-height: 100%; width: 100%; top: 0; left: 0;"
  >
    <div class="mac-modal ui-modal mx-4 w-full max-w-md">
      <div class="ui-modal-header">
        <h3>
          打赏支持
        </h3>
        <button
          class="ui-btn ui-btn-ghost ui-btn-sm ui-btn-icon -mr-1.5 text-fg-muted"
          onclick={toggleDonateModal}
        >
          ✕
        </button>
      </div>
      <div class="ui-modal-body">
        <div class="flex justify-center">
          <img
            src="/imgs/donate.png"
            class="h-auto max-w-full rounded-[8px]"
            alt="打赏二维码"
          />
        </div>
        <p class="mt-3 text-center text-[12px] text-fg-secondary">
          感谢您的支持！
        </p>
      </div>
    </div>
  </div>
{/if}

<FeedbackModal bind:show={showFeedbackModal} />

<svelte:window onmousedown={handleModalClickOutside} />
