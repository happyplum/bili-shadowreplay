<script lang="ts">
  import { invoke } from "../lib/invoker";
  import { open } from "@tauri-apps/plugin-dialog";
  import { disable, enable, isEnabled } from "@tauri-apps/plugin-autostart";
  import type { Config, McpServerStatus } from "../lib/interface";
  import { Copy, FolderOpen, Monitor, Moon, RefreshCw, Sun } from "lucide-svelte";
  import { onMount } from "svelte";
  import LlmSettings from "../lib/components/LlmSettings.svelte";
  import PageTitlebar from "../lib/components/PageTitlebar.svelte";
  import {
    settingsSections,
    visibleSettingsSections,
    type SettingsSectionId,
    type SettingsTarget,
  } from "../lib/settings-sections";
  import { registerCommands } from "../lib/stores/commands";
  import {
    themePreference,
    setThemePreference,
    type ThemePreference,
  } from "../lib/stores/theme";

  let { active = true, currentSection = $bindable("general") }: {
    active?: boolean;
    currentSection?: SettingsSectionId;
  } = $props();

  const themeOptions: { value: ThemePreference; label: string }[] = [
    { value: "system", label: "跟随系统" },
    { value: "light", label: "亮色" },
    { value: "dark", label: "暗色" },
  ];

  const themeIcons = { system: Monitor, light: Sun, dark: Moon };

  let scroller: HTMLElement | null = $state(null);
  const sectionInset = 20;
  let revealedTop: number | null = null;
  let scrollTimer: ReturnType<typeof setTimeout>;

  function headings() {
    return Array.from(scroller.querySelectorAll<HTMLElement>("[data-settings-section]"));
  }

  function updateLocation() {
    if (!active || !scroller?.clientHeight) return;
    const { scrollTop, scrollHeight, clientHeight } = scroller;
    // An option may be centred, or several final headings may share the
    // same clamped scroll position. Keep the explicit selection until we move.
    if (revealedTop !== null && Math.abs(scrollTop - revealedTop) <= 1) return;
    revealedTop = null;
    const top = scroller.getBoundingClientRect().top + sectionInset + 1;
    const atEnd = scrollTop > 0 && scrollTop + clientHeight >= scrollHeight - 1;
    const heading = headings().reverse().find(h => atEnd || h.getBoundingClientRect().top <= top);
    currentSection = (heading?.dataset.settingsSection as SettingsSectionId) ?? "general";
  }

  function scheduleLocation() {
    // Don't scroll the sidebar through every intermediate item during a smooth jump.
    clearTimeout(scrollTimer);
    scrollTimer = setTimeout(updateLocation, 90);
  }

  $effect(() => {
    if (!active || !scroller || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(scheduleLocation);
    observer.observe(scroller);
    observer.observe(scroller.firstElementChild);
    return () => {
      observer.disconnect();
      clearTimeout(scrollTimer);
    };
  });

  export function getSectionIds() {
    return visibleSettingsSections(settings !== null);
  }

  /** Scrolls to a section heading or an individual setting and highlights it. */
  export function reveal(destination: SettingsTarget) {
    const isSection = typeof destination !== "string";
    const attribute = isSection ? "data-settings-section" : "data-setting";
    const id = isSection ? destination.section : destination;
    const target = scroller?.querySelector<HTMLElement>(`[${attribute}="${CSS.escape(id)}"]`);
    if (!scroller || !target) return;
    const top =
      target.getBoundingClientRect().top -
      scroller.getBoundingClientRect().top +
      scroller.scrollTop;
    // Align section headings with the page padding. Centre individual options.
    const offset = isSection ? sectionInset : Math.max(72, (scroller.clientHeight - target.offsetHeight) / 2);
    const heading = headings().reverse().find(h =>
      h === target || (h.compareDocumentPosition(target) & Node.DOCUMENT_POSITION_FOLLOWING),
    );
    if (heading) currentSection = heading.dataset.settingsSection as SettingsSectionId;
    revealedTop = Math.max(0, Math.min(top - offset, scroller.scrollHeight - scroller.clientHeight));
    const reduceMotion = matchMedia("(prefers-reduced-motion: reduce)").matches;
    scroller.scrollTo({ top: top - offset, behavior: reduceMotion ? "auto" : "smooth" });
    if (reduceMotion) return;
    // Held until the page has slid in, then fades back to the option's own background.
    const accentSoft = getComputedStyle(target).getPropertyValue("--c-accent-soft");
    const highlight = { backgroundColor: `rgb(${accentSoft})` };
    target.animate([highlight, { ...highlight, offset: 0.4 }], {
      duration: 2000,
      easing: "ease-out",
    });
  }

  onMount(() =>
    registerCommands([
      ...Object.values(settingsSections).flatMap((section) =>
        section.options.map((option) => ({
          id: `setting:${option.id}`,
          group: "setting" as const,
          title: option.title,
          detail: section.title,
          keywords: option.keywords,
          icon: section.icon,
          page: "设置",
          // Options the current configuration hides have no anchor.
          available: () => Boolean(scroller?.querySelector(`[data-setting="${option.id}"]`)),
          run: () => reveal(option.id),
        })),
      ),
      {
        id: "open-log-folder",
        group: "action",
        title: "打开日志文件夹",
        detail: "设置",
        icon: FolderOpen,
        keywords: ["log", "logs", "folder"],
        run: handleLogFolder,
      },
      ...themeOptions.map((option) => ({
        id: `theme:${option.value}`,
        group: "action" as const,
        title: `外观主题：${option.label}`,
        detail: "设置",
        icon: themeIcons[option.value],
        keywords: ["theme", "appearance", option.value],
        available: () => $themePreference !== option.value,
        run: () => setThemePreference(option.value),
      })),
    ]),
  );

  let settings = $state<Config | null>(null);
  let configError = $state("");
  let launchAtLogin = $state(false);
  let mcpStatus: McpServerStatus | null = $state(null);
  let mcpLoading = $state(true);
  let mcpError = $state("");
  let mcpPortDraft: number | undefined = $state(18763);
  let mcpPortError = $state("");
  let mcpSaveMessage = $state("");
  let mcpCopyMessage = $state("");
  let mcpPortChanged = $derived(
    mcpStatus !== null && mcpPortDraft !== mcpStatus.port,
  );
  let mcpUrl = $derived(mcpStatus?.url || `http://127.0.0.1:${settings?.mcp_port}/mcp`);
  let mcpClientConfig = $derived(
    JSON.stringify(
      { mcpServers: { bsr: { type: "http", url: mcpUrl } } },
      null,
      2,
    ),
  );

  function applyMcpServerStatus(
    status: McpServerStatus,
    resetPortDraft = true,
  ) {
    mcpStatus = status;
    settings.mcp_enabled = status.enabled;
    settings.mcp_port = status.port;
    if (resetPortDraft) mcpPortDraft = status.port;
    mcpError = status.error || "";
  }

  async function loadMcpServerStatus() {
    mcpLoading = true;
    mcpError = "";
    mcpPortError = "";
    mcpSaveMessage = "";
    try {
      applyMcpServerStatus(
        await invoke<McpServerStatus>("get_mcp_server_status"),
      );
    } catch (error) {
      mcpError = String(error);
    } finally {
      mcpLoading = false;
    }
  }

  async function updateMcpServer() {
    if (!mcpStatus) return;
    // 开关沿用已经保存的端口，输入框中的未保存内容不会改变监听地址。
    await saveMcpServer(settings.mcp_enabled);
  }

  async function updateMcpPort() {
    if (!mcpStatus) return;
    mcpSaveMessage = "";
    if (
      mcpPortDraft === undefined ||
      !Number.isInteger(mcpPortDraft) ||
      mcpPortDraft < 1024 ||
      mcpPortDraft > 65535
    ) {
      mcpPortError = "端口必须为 1024–65535 之间的整数";
      return;
    }
    mcpPortError = "";
    await saveMcpServer(mcpStatus.enabled, mcpPortDraft);
  }

  async function saveMcpServer(enabled: boolean, port?: number) {
    if (!mcpStatus || mcpLoading) return;
    const previousStatus = mcpStatus;
    const resetPortDraft = port !== undefined;
    mcpLoading = true;
    mcpError = "";
    mcpSaveMessage = "";
    mcpCopyMessage = "";
    try {
      const status = await invoke<McpServerStatus>("update_mcp_server", {
        enabled,
        ...(port === undefined ? {} : { port }),
      });
      applyMcpServerStatus(status, resetPortDraft);
      if (resetPortDraft) {
        mcpSaveMessage = status.port !== previousStatus.port
          ? `端口已保存${status.running ? "，服务已切换到新端口" : ""}。请将外部客户端的 MCP 地址更新为 ${status.url}`
          : "端口已保存";
      }
    } catch (error) {
      applyMcpServerStatus(previousStatus, resetPortDraft);
      // 更新失败后读取实际状态，避免将保存失败或服务启动失败显示为成功。
      try {
        applyMcpServerStatus(
          await invoke<McpServerStatus>("get_mcp_server_status"),
          resetPortDraft,
        );
      } catch {
        // 无法重新读取时保留最后一次确认过的状态。
      }
      mcpError = String(error);
    } finally {
      mcpLoading = false;
    }
  }

  async function copyMcpConnection(content: string, label: string) {
    mcpCopyMessage = "";
    try {
      await navigator.clipboard.writeText(content);
      mcpCopyMessage = `${label}已复制`;
    } catch {
      mcpCopyMessage = "复制失败，请手动选择并复制下方内容";
    }
  }

  async function loadSettings() {
    configError = "";
    try {
      settings = await invoke<Config>("get_config");
    } catch (error) {
      configError = `读取设置失败：${error}`;
      return;
    }
    await loadMcpServerStatus();
  }

  let savingNotify = $state(false);
  let notifyError = $state("");

  async function updateNotify(key: "clip_notify" | "post_notify", enabled: boolean) {
    if (!settings || savingNotify) return;
    const previous = settings[key];
    settings[key] = enabled;
    savingNotify = true;
    notifyError = "";
    try {
      await invoke("update_notify", {
        clipNotify: settings.clip_notify,
        postNotify: settings.post_notify,
      });
    } catch (error) {
      settings[key] = previous;
      notifyError = `通知设置保存失败：${error}`;
    } finally {
      savingNotify = false;
    }
  }

  let changingOutput = $state(false);

  async function handleOutputChange() {
    if (!settings || changingOutput) return;
    changingOutput = true;
    try {
      const folder = await open({ directory: true, multiple: false });
      if (!folder || folder === settings.output) return;
      await invoke("set_output_path", { outputPath: folder });
      settings.output = folder;
    } catch (error) {
      alert(`素材目录变更失败：${error}`);
    } finally {
      changingOutput = false;
    }
  }

  async function handleLogFolder() {
    await invoke("open_log_folder");
  }

  async function loadLaunchAtLogin() {
    try {
      launchAtLogin = await isEnabled();
    } catch (e) {
      console.error("Failed to read autostart status:", e);
    }
  }

  async function updateLaunchAtLogin() {
    const next = launchAtLogin;
    try {
      if (next) {
        await enable();
      } else {
        await disable();
      }
    } catch (e) {
      launchAtLogin = !next;
      alert(e);
    }
  }

  onMount(() => {
    void loadSettings();
    void loadLaunchAtLogin();
  });
</script>

{#snippet sectionHeading(id: SettingsSectionId)}
  {@const { title, icon: Icon } = settingsSections[id]}
  <h2 data-settings-section={id} class="flex items-center gap-2 rounded text-[14px] font-semibold text-fg">
    <Icon class="h-4 w-4 text-fg-muted" />
    <span>{title}</span>
  </h2>
{/snippet}

<PageTitlebar title="设置" />

<div bind:this={scroller} onscroll={scheduleLocation} class="settings-scroll flex-1 overflow-auto custom-scrollbar-light bg-canvas">
  <div class="space-y-5 p-5 pb-6">
    <div class="space-y-3">
      {@render sectionHeading("general")}
      <div class="ui-card divide-y divide-line">
        <div class="px-4 py-3" data-setting="theme">
          <div class="flex items-center justify-between gap-6">
            <div>
              <h3 class="ui-label">外观主题</h3>
              <p class="ui-hint mt-0.5">
                选择主窗口的外观。预览和切片编辑窗口始终使用暗色。
              </p>
            </div>
            <div class="ui-tabs shrink-0" role="radiogroup" aria-label="外观主题">
              {#each themeOptions as option (option.value)}
                <button
                  type="button"
                  role="radio"
                  class="ui-tab"
                  class:active={$themePreference === option.value}
                  aria-checked={$themePreference === option.value}
                  onclick={() => setThemePreference(option.value)}
                >
                  {option.label}
                </button>
              {/each}
            </div>
          </div>
        </div>
        <div class="px-4 py-3" data-setting="launch-at-login">
          <div class="flex items-center justify-between gap-6">
            <div>
              <h3 class="ui-label">
                开机自动启动
              </h3>
              <p class="ui-hint mt-0.5">
                登录系统后自动打开应用
              </p>
            </div>
            <label class="ui-switch">
              <input
                type="checkbox"
                bind:checked={launchAtLogin}
                onchange={updateLaunchAtLogin}
              />
              <span></span>
            </label>
          </div>
        </div>
      </div>
    </div>

    {#if configError}
      <div class="ui-card flex flex-wrap items-center gap-3 px-4 py-3">
        <p class="text-[12px] text-danger-fg" role="alert">{configError}</p>
        <button class="ui-btn ui-btn-sm" onclick={loadSettings}>重新读取设置</button>
      </div>
    {:else if !settings}
      <p class="ui-hint" role="status">正在读取设置…</p>
    {:else}
      <!-- MCP Server Settings -->
      <div class="space-y-3">
        {@render sectionHeading("mcp")}
        <div class="ui-card divide-y divide-line">
          <div class="px-4 py-3 space-y-3" data-setting="mcp-enabled">
            <div class="flex items-center justify-between gap-6">
              <div>
                <h3 class="ui-label">
                  启用 MCP Server
                </h3>
                <p class="ui-hint mt-0.5">
                  允许本机的外部客户端查询素材、编辑和导出切片、创建投稿草稿。更改立即生效。
                </p>
              </div>
              <label class="ui-switch">
                <input
                  type="checkbox"
                  aria-label="启用 MCP Server"
                  bind:checked={settings.mcp_enabled}
                  onchange={updateMcpServer}
                  disabled={mcpLoading || !mcpStatus}
                />
                <span></span>
              </label>
            </div>
            <div class="flex items-center gap-2" aria-live="polite">
              <span
                class={mcpStatus?.running
                  ? "ui-badge ui-badge-success"
                  : "ui-badge"}
              >
                {mcpLoading
                  ? "正在更新状态…"
                  : !mcpStatus
                    ? "无法获取服务状态"
                    : mcpStatus.running
                      ? "运行中"
                      : mcpStatus.enabled
                        ? "已启用，服务未运行"
                        : "已关闭"}
              </span>
              <button
                type="button"
                class="ui-btn ui-btn-sm ui-btn-ghost"
                onclick={loadMcpServerStatus}
                disabled={mcpLoading}
              >
                <RefreshCw class="w-3.5 h-3.5" />
                刷新状态
              </button>
            </div>
            {#if mcpError}
              <p class="text-[12px] text-danger-fg whitespace-pre-wrap" role="alert">
                {mcpError}
              </p>
            {/if}
          </div>
          <div class="px-4 py-3 space-y-3" data-setting="mcp-port">
            <div class="flex flex-wrap items-center justify-between gap-4">
              <div>
                <label
                  for="mcp-server-port"
                  class="ui-label"
                >
                  MCP 端口
                </label>
                <p class="ui-hint mt-0.5">
                  默认端口为 18763，范围为 1024–65535。保存后立即生效，服务关闭时也会保存。
                </p>
              </div>
              <div class="flex items-center gap-2">
                <input
                  id="mcp-server-port"
                  type="number"
                  min="1024"
                  max="65535"
                  step="1"
                  class="ui-input w-28"
                  bind:value={mcpPortDraft}
                  disabled={mcpLoading || !mcpStatus}
                  aria-invalid={mcpPortError ? "true" : "false"}
                  aria-describedby={mcpPortError ? "mcp-port-error" : undefined}
                  oninput={() => {
                    mcpPortError = "";
                    mcpSaveMessage = "";
                  }}
                />
                <button
                  type="button"
                  class="ui-btn ui-btn-primary"
                  onclick={updateMcpPort}
                  disabled={mcpLoading || !mcpStatus}
                >
                  保存端口
                </button>
              </div>
            </div>
            {#if mcpPortChanged}
              <p class="text-[12px] text-fg-muted">
                端口更改尚未保存，开关仍使用已保存的端口 {mcpStatus?.port}。
              </p>
            {/if}
            {#if mcpPortError}
              <p id="mcp-port-error" class="text-[12px] text-danger-fg" role="alert">
                {mcpPortError}
              </p>
            {/if}
            {#if mcpSaveMessage}
              <p class="text-[12px] text-success-fg break-all" role="status">
                {mcpSaveMessage}
              </p>
            {/if}
          </div>
          <div class="px-4 py-3 space-y-3" data-setting="mcp-url">
            <div class="flex items-center justify-between gap-3">
              <h3 class="ui-label">
                连接地址（Streamable HTTP）
              </h3>
              <button
                type="button"
                class="ui-btn ui-btn-sm"
                onclick={() => copyMcpConnection(mcpUrl, "地址")}
              >
                <Copy class="w-3.5 h-3.5" />
                复制地址
              </button>
            </div>
            <code
              class="block select-text break-all rounded-[8px] border border-line bg-sunken px-3 py-2 text-[12px] text-fg"
            >{mcpUrl}</code>
            <p class="ui-hint">
              服务仅监听本机的 127.0.0.1。请在外部客户端确认操作，投稿草稿需在投稿页审核并发布。
            </p>
            <details>
              <summary class="cursor-pointer text-[12px] text-fg-secondary hover:text-fg">
                客户端配置示例
              </summary>
              <div class="mt-3 space-y-2">
                <pre
                  class="overflow-auto select-text rounded-[8px] border border-line bg-sunken p-3 text-[11px] text-fg"
                ><code>{mcpClientConfig}</code></pre>
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <p class="ui-hint">
                    配置格式因客户端而异，请选择 HTTP 传输并使用上方 URL
                  </p>
                  <button
                    type="button"
                    class="ui-btn ui-btn-sm"
                    onclick={() => copyMcpConnection(mcpClientConfig, "配置")}
                  >
                    <Copy class="w-3.5 h-3.5" />
                    复制配置
                  </button>
                </div>
              </div>
            </details>
            {#if mcpCopyMessage}
              <p class="text-[12px] text-fg-muted" aria-live="polite">
                {mcpCopyMessage}
              </p>
            {/if}
          </div>
        </div>
      </div>
      <!-- Storage Settings -->
      <div class="space-y-3">
        {@render sectionHeading("storage")}
        <div class="ui-card divide-y divide-line">
          <div class="px-4 py-3" data-setting="output-path">
            <div class="flex items-center justify-between gap-6">
              <div>
                <h3 class="ui-label">素材保存路径</h3>
                <p class="ui-hint mt-0.5">
                  这里保存缩略图、波形、生成的视频和旧版素材。切换目录不会移动引用的原文件。
                </p>
                <p class="ui-hint mt-0.5 break-all">{settings.output}</p>
              </div>
              <button class="ui-btn shrink-0" onclick={handleOutputChange} disabled={changingOutput}>
                {changingOutput ? "变更中…" : "变更"}
              </button>
            </div>
          </div>
          <div class="px-4 py-3" data-setting="log-folder">
            <div class="flex items-center justify-between gap-6">
              <div>
                <h3 class="ui-label">日志文件夹</h3>
                <p class="ui-hint mt-0.5">
                  查看应用程序日志文件
                </p>
              </div>
              <button class="ui-btn" onclick={handleLogFolder}>
                打开
              </button>
            </div>
          </div>
        </div>
      </div>

      <!-- Notification Settings -->
      <div class="space-y-3">
        {@render sectionHeading("notifications")}
        <div class="ui-card divide-y divide-line">
          <div class="px-4 py-3" data-setting="notify-clip">
            <div class="flex items-center justify-between gap-6">
              <div>
                <h3 class="ui-label">
                  素材生成通知
                </h3>
                <p class="ui-hint mt-0.5">
                  生成新素材后，会收到通知
                </p>
              </div>
              <label class="ui-switch">
                <input
                  type="checkbox"
                  aria-label="素材生成通知"
                  checked={settings.clip_notify}
                  disabled={savingNotify}
                  onchange={(event) => updateNotify("clip_notify", event.currentTarget.checked)}
                />
                <span></span>
              </label>
            </div>
          </div>
          <div class="px-4 py-3" data-setting="notify-post">
            <div class="flex items-center justify-between gap-6">
              <div>
                <h3 class="ui-label">
                  投稿完成通知
                </h3>
                <p class="ui-hint mt-0.5">
                  当投稿完成时，会收到通知
                </p>
              </div>
              <label class="ui-switch">
                <input
                  type="checkbox"
                  aria-label="投稿完成通知"
                  checked={settings.post_notify}
                  disabled={savingNotify}
                  onchange={(event) => updateNotify("post_notify", event.currentTarget.checked)}
                />
                <span></span>
              </label>
            </div>
          </div>
        </div>
        {#if notifyError}
          <p class="text-[12px] text-danger-fg" role="alert">{notifyError}</p>
        {/if}
      </div>

      <div class="space-y-3">
        {@render sectionHeading("llm")}
        <LlmSettings initialConfig={settings.llm} />
      </div>
    {/if}
  </div>
</div>

<style>
  .settings-scroll {
    position: relative;
  }

  /* Option rows sit flush in rounded cards; round their highlight to match. */
  .divide-y > [data-setting]:first-child {
    border-top-left-radius: inherit;
    border-top-right-radius: inherit;
  }

  .divide-y > [data-setting]:last-child {
    border-bottom-left-radius: inherit;
    border-bottom-right-radius: inherit;
  }
</style>
