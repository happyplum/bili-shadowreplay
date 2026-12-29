<script lang="ts">
  import BSidebar, {
    SIDEBAR_RAIL_WIDTH,
    SIDEBAR_WIDTH,
  } from "./lib/components/BSidebar.svelte";
  import SidebarToggle from "./lib/components/SidebarToggle.svelte";
  import { MAC_TRAFFIC_LIGHTS } from "./lib/window-chrome";
  import Setting from "./page/Setting.svelte";
  import Account from "./page/Account.svelte";
  import About from "./page/About.svelte";
  import { log } from "./lib/invoker";
  import Clip from "./page/Clip.svelte";
  import Material from "./page/Material.svelte";
  import Upload from "./page/Upload.svelte";
  import Task from "./page/Task.svelte";
  import TaskCenter from "./lib/components/TaskCenter.svelte";
  import TaskCenterButton from "./lib/components/TaskCenterButton.svelte";
  import TitleBar from "./lib/components/TitleBar.svelte";
  import PageView from "./lib/components/PageView.svelte";
  import type { PageTitlebarContent } from "./lib/page-titlebar";
  import CommandPalette from "./lib/components/CommandPalette.svelte";
  import { pages } from "./lib/pages";
  import type { SettingsSectionId } from "./lib/settings-sections";
  import { registerCommands } from "./lib/stores/commands";
  import { openTaskCenter } from "./lib/stores/tasks";
  import { uploadRequest } from "./lib/uploads";
  import { ListChecks, PanelLeft } from "lucide-svelte";
  import { onMount, tick } from "svelte";

  let active = $state("素材");
  // Filled by each page's `PageTitlebar`, keyed by sidebar label.
  let titlebars: Record<string, PageTitlebarContent | null> = $state({});
  let titlebar = $derived(titlebars[active]);

  let sidebarCollapsed = $state(
    localStorage.getItem("sidebar-collapsed") === "true",
  );
  function toggleSidebar() {
    sidebarCollapsed = !sidebarCollapsed;
    localStorage.setItem("sidebar-collapsed", String(sidebarCollapsed));
  }

  let settingPage: ReturnType<typeof Setting> | undefined = $state();
  let settingsExpanded = $state(false);
  let currentSection = $state<SettingsSectionId>("general");

  function navigate(page: string) {
    active = page;
    if (page === "设置") settingsExpanded = true;
  }

  async function openSettingsSection(section: SettingsSectionId) {
    navigate("设置");
    await tick();
    settingPage?.reveal({ section });
  }

  log.info("App loaded");

  // Posting from the material or project lists continues on the uploads page.
  onMount(() =>
    uploadRequest.subscribe((request) => {
      if (request) active = "投稿";
    }),
  );

  onMount(() =>
    registerCommands([
      ...pages.map((page) => ({
        id: `page:${page.label}`,
        group: "page" as const,
        title: page.label,
        icon: page.icon,
        keywords: page.keywords,
        page: page.label,
      })),
      {
        id: "task-center",
        group: "action",
        title: "查看进行中的任务",
        detail: "任务",
        icon: ListChecks,
        keywords: ["task center", "progress", "running"],
        run: () => openTaskCenter(),
      },
      {
        id: "sidebar:toggle",
        group: "action",
        title: "收起 / 展开侧边栏",
        icon: PanelLeft,
        keywords: ["sidebar", "collapse", "expand"],
        run: toggleSidebar,
      },
    ]),
  );
</script>

<CommandPalette onNavigate={navigate} />
<TaskCenter />

<main class="wrap">
  <BSidebar
    activeUrl={active}
    collapsed={sidebarCollapsed}
    {settingsExpanded}
    {currentSection}
    settingsSectionIds={settingPage?.getSectionIds() ?? []}
    onActiveChange={navigate}
    onToggleCollapsed={toggleSidebar}
    onToggleSettings={() => (settingsExpanded = !settingsExpanded)}
    onSelectSettingSection={openSettingsSection}
  />
  <div class="main-column">
    <TitleBar
      title={titlebar?.title ?? active}
      trafficLightOffset={sidebarCollapsed ? SIDEBAR_RAIL_WIDTH : SIDEBAR_WIDTH}
    >
      {#snippet leading()}
        <!-- The collapsed rail cannot fit it after the traffic lights. -->
        {#if MAC_TRAFFIC_LIGHTS && sidebarCollapsed}
          <SidebarToggle collapsed onToggle={toggleSidebar} />
        {/if}
      {/snippet}
      {@render titlebar?.subtitle?.()}
      {#snippet actions()}
        {#if titlebar?.actions}
          {@render titlebar.actions()}
          <span class="mx-1 h-4 w-px bg-line"></span>
        {/if}
        <TaskCenterButton />
      {/snippet}
    </TitleBar>
    <div class="content bg-canvas">
      <PageView visible={active == "素材"} bind:titlebar={titlebars["素材"]}>
        <Material />
      </PageView>
      <PageView visible={active == "切片"} bind:titlebar={titlebars["切片"]}>
        <Clip />
      </PageView>
      <PageView visible={active == "投稿"} bind:titlebar={titlebars["投稿"]}>
        <Upload />
      </PageView>
      <PageView visible={active == "任务"} bind:titlebar={titlebars["任务"]}>
        <Task />
      </PageView>
      <PageView visible={active == "账号"} bind:titlebar={titlebars["账号"]}>
        <Account />
      </PageView>
      <PageView visible={active == "设置"} bind:titlebar={titlebars["设置"]}>
        <Setting bind:this={settingPage} bind:currentSection active={active === "设置"} />
      </PageView>
      <PageView visible={active == "关于"} bind:titlebar={titlebars["关于"]}>
        <About />
      </PageView>
    </div>
  </div>
</main>

<style>
  .wrap {
    display: flex;
    height: 100vh;
    flex-direction: row;
    overflow: hidden;
  }

  .main-column {
    display: flex;
    min-width: 0;
    flex: 1;
    flex-direction: column;
  }

  .content {
    min-height: 0;
    flex: 1;
    overflow: hidden;
  }
</style>
