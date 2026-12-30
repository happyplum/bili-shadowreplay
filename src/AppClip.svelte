<script lang="ts">
  import MaterialPreview from "./lib/components/MaterialPreview.svelte";
  import ProjectEditor from "./lib/components/project/ProjectEditor.svelte";
  import TaskCenter from "./lib/components/TaskCenter.svelte";
  import TitleBar from "./lib/components/TitleBar.svelte";

  const params = new URLSearchParams(window.location.search);
  const projectId = Number(params.get("project")) || null;
  const materialIds = params.get("materials")?.split(",").map(Number) ?? [];
  const materialId = Number(params.get("material")) || null;
</script>

<TaskCenter />

{#if projectId || materialIds.length}
  <ProjectEditor {projectId} {materialIds} />
{:else if materialId}
  <MaterialPreview {materialId} />
{:else}
  <main class="flex h-screen flex-col bg-[#1c1c1e] text-white">
    <TitleBar tone="dark" title="切片" />
    <div class="flex flex-1 items-center justify-center text-sm text-gray-400">没有指定要打开的切片或素材</div>
  </main>
{/if}
