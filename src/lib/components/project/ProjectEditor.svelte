<script lang="ts">
  import {
    CircleHelp,
    Download,
    Film,
    Loader2,
    PanelRightOpen,
    Pause,
    Play,
    Redo2,
    Repeat2,
    Save,
    Scissors,
    StepBack,
    StepForward,
    Trash2,
    Undo2,
    Upload,
    Volume2,
    VolumeX,
    X,
  } from "lucide-svelte";
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import { trapFocus } from "../../focus-trap";
  import RenderSettingsFields from "../RenderSettingsFields.svelte";
  import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
  import { get_static_url, invoke } from "../../invoker";
  import type { ProjectItem, RenderResolution, UploadItem, VideoItem } from "../../interface";
  import {
    clipAt,
    RENDER_PRESETS,
    renderDimensions,
    frameRateQuery,
    insertClips,
    markPreview,
    parseTimeline,
    placeClips,
    previewFrames,
    removeClips,
    splitClip,
    timelineDuration,
    type PreviewMarks,
    type TimelineRange,
  } from "../../project-timeline";
  import { createProjectMaterialData } from "../../project-material-data";
  import { ProjectDocument } from "./project-editor-document.svelte";
  import { ProjectExport } from "./project-editor-export.svelte";
  import { ProjectPlayer } from "../../project-player";
  import type { PreviewAudio } from "../../preview-audio";
  import { createPreviewAudio, playbackTracks } from "../../project-playback";
  import { formatTimecode } from "../../time-format";
  import type { TaskRow } from "../../db";
  import { createStateRefresh, watchStateChanges } from "../../state-refresh";
  import ShortcutHelpModal from "../ShortcutHelpModal.svelte";
  import TaskCenterButton from "../TaskCenterButton.svelte";
  import TitleBar from "../TitleBar.svelte";
  import VideoPreview from "../VideoPreview.svelte";
  import { projectPreview, type PreviewSource } from "../../video-preview";
  import UploadEditor from "../upload/UploadEditor.svelte";
  import { loadBilibiliAccountOptions, type AccountOption } from "../../account-options";
  import { draftFromRequest } from "../../uploads";
  import MaterialBin, { type BinMaterial } from "./MaterialBin.svelte";
  import MaterialCuts from "./MaterialCuts.svelte";
  import ProjectRangeExport from "./ProjectRangeExport.svelte";
  import ProjectTimelineView, { type MaterialInfo } from "./ProjectTimeline.svelte";
  import "./project-editor.css";

  let { projectId, materialIds }: { projectId: number | null; materialIds: number[] } = $props();
  let savingDraft = $state(false);
  let rangeExport: ReturnType<typeof ProjectRangeExport> | undefined = $state();
  let cutList: ReturnType<typeof MaterialCuts> | undefined = $state();
  let showCuts = $state(true);
  let highlightedRanges = $state.raw<TimelineRange[]>([]);
  let inPoint: number | null = $state(null);
  let outPoint: number | null = $state(null);
  // Stream copy has stricter limits than saving a new editable cut.
  let losslessBlocked = $derived.by(() => {
    if (inPoint === null || outPoint === null || outPoint <= inPoint) return null;
    const clips = placed.filter((item) => item.offset < outPoint! && item.offset + item.duration > inPoint!);
    if (clips.length > 1) return "选区跨越多个片段，无法无损拼接。";
    if ((clips[0]?.clip.volume ?? 1) !== 1) return "片段已调整音量，需要重新编码。";
    return null;
  });

  let loadError = $state("");
  let materials: Map<number, MaterialInfo> = $state.raw(new Map());
  let binMaterials: BinMaterial[] = $state.raw([]);
  const { peaks, load: loadMaterialData } = createProjectMaterialData(invoke);
  let frameRate = $state(0);

  let time = $state(0);
  let playing = $state(false);
  let scrubbing = false;
  let zoom = $state(1);
  let volume = $state(1);
  let muted = $state(false);
  let selectedClipIds = $state.raw<string[]>([]);
  let sourceDimensions: Map<number, { width: number; height: number }> = $state.raw(new Map());
  let showShortcutHelp = $state(false);
  let quickPreview = $state.raw<PreviewSource | null>(null);
  let openingUpload = $state(false);
  /** The draft open in the upload dialog. */
  let uploadDraft: UploadItem | null = $state(null);
  let uploadAccountList = $state<AccountOption[]>([]);

  let videoA: HTMLVideoElement = $state();
  let videoB: HTMLVideoElement = $state();
  let playButton: HTMLButtonElement;
  let player: ProjectPlayer | null = $state(null);
  /** Plays every sound of the preview, and is its clock. */
  let previewAudio: PreviewAudio | null = null;
  let activeVideo = $state(0);
  let previewContainer: HTMLElement = $state();
  let previewFrameWidth = $state(0);
  let frame = 0;
  let unlistenClose: (() => void) | null = null;

  const doc = new ProjectDocument({
    getProjectId: () => projectId,
    confirm: (message) => confirm(message),
    alert: (message) => alert(message),
    getFrameRate: () => frameRate,
    requestFrameRate: () => void loadFrameRate(frameRateSource),
    loadMaterialData: (next) => void loadMaterialData(next),
    onRemoteReplaced: () => (selectedClipIds = []),
    getResolutionSaving: () => exporter.resolutionSaving,
  });
  const exporter = new ProjectExport({
    doc,
    alert: (message) => alert(message),
    confirm: (message) => confirm(message),
    pausePlayer: () => player?.pause(),
  });
  const commit = doc.commit.bind(doc);
  const timeline = $derived(doc.timeline);
  const timelineGesture = doc.timelineGesture.bind(doc);
  const commitGesture = doc.commitGesture.bind(doc);

  let firstMaterialId = $derived(doc.timeline.clips[0]?.material_id);
  let outputResolution = $derived(exporter.pendingResolution ?? doc.timeline.render_settings.resolution);
  let previewResolution = $derived(exporter.showSettings ? exporter.settings.resolution : outputResolution);
  let outputDimensions = $derived.by(() => {
    const source = sourceDimensions.get(firstMaterialId);
    return renderDimensions(previewResolution, source?.width ?? 1920, source?.height ?? 1080);
  });
  let previewAspect = $derived(outputDimensions.width / outputDimensions.height);

  let duration = $derived(timelineDuration(doc.timeline));
  let placed = $derived(placeClips(timeline));
  let currentClip = $derived(clipAt(timeline, time)?.clip);

  // Video playback is muted. The original sound follows the same clip boundaries via Web Audio.
  const { voices, segments } = $derived(playbackTracks(placed, materials));
  // Avoid restarting the preview on changes to output settings.
  let segmentKey = $derived(segments.map((s) => `${s.clipId}:${s.url}:${s.start}:${s.end}`).join("|"));

  // ---- Loading -------------------------------------------------------------

  let frameRateSource = $derived.by(() => {
    const query = frameRateQuery(timeline);
    return { query, key: query.materialIds.join(",") };
  });
  let frameRateKey = "";
  // Don't navigate on the previous materials' grid while the new rate is being probed.
  let resolvedRateKey = $state("");
  let frames = $derived(previewFrames(duration, resolvedRateKey === frameRateSource.key ? frameRate : 0));
  let currentFrame = $derived(frames?.at(time));
  let frameInput: HTMLInputElement;
  let frameDraft: string | null = $state(null);
  let previewMarks: PreviewMarks = $state.raw({});
  let previewRange = $derived(frames?.range(previewMarks) ?? null);
  let looping = $state(false);

  $effect(() => {
    const source = frameRateSource;
    untrack(() => void loadFrameRate(source));
  });

  /**
   * Learn the project's frame rate. Clips go on its frames with the next edit,
   * undo or merge, not here: an edit being dragged must not be saved.
   */
  async function loadFrameRate(source: { query: { materialIds: number[] }; key: string }) {
    if (source.query.materialIds.length === 0 || source.key === frameRateKey) return;
    frameRateKey = source.key;
    try {
      const timing = await invoke<{ frame_rate: number; video_starts: Record<number, number> }>(
        "get_project_frame_rate", source.query,
      );
      if (frameRateKey !== source.key) return;
      frameRate = timing.frame_rate;
      resolvedRateKey = source.key;
      player?.setVideoStarts(timing.video_starts);
    } catch (error) {
      if (frameRateKey === source.key) frameRateKey = "";
      console.warn("Failed to load the project's frame rate:", error);
    }
  }

  async function materialInfo(video: VideoItem): Promise<MaterialInfo> {
    return {
      id: video.id,
      name: video.title || video.file,
      url: await get_static_url("output", video.file),
      file: video.file,
      coverUrl: video.cover ? await get_static_url("output", video.cover) : "",
      duration: video.duration,
    };
  }

  async function loadMaterials() {
    const list = await invoke<VideoItem[]>("get_all_videos");
    const infos = await Promise.all(list.map(materialInfo));
    materials = new Map(infos.map((info) => [info.id, info]));
    binMaterials = list.map((video, index) => ({
      id: video.id,
      name: infos[index].name,
      note: video.note,
      coverUrl: infos[index].coverUrl,
      duration: infos[index].duration,
      createdAt: video.created_at,
    }));
  }

  async function loadProject() {
    try {
      const view = projectId === null
        ? await invoke<Pick<ProjectItem, "title" | "timeline">>("get_material_draft", { materialIds })
        : await invoke<ProjectItem>("get_project", { id: projectId });
      await doc.initialize(view, parseTimeline(view.timeline));
      await loadMaterials();
      void loadMaterialData(doc.timeline);
    } catch (error) {
      loadError = String(error);
    }
  }

  // Deleted materials leave the library, and their clips the timeline.
  const materialRefresh = createStateRefresh(loadMaterials);

  onMount(() => {
    void loadProject();
    if (projectId !== null) return watchStateChanges(doc.projectRefresh, ["projects-changed"]);
  });

  onMount(() => watchStateChanges(materialRefresh, ["videos-changed"]));

  onMount(() => {
    previewAudio = createPreviewAudio();
    previewAudio.volume = volume;
    previewAudio.muted = muted;
    previewAudio.setVoices(voices);
    player = new ProjectPlayer(videoA, videoB, previewAudio);
    const update = () => {
      if (!scrubbing) time = player.currentTime;
    };
    player.addEventListener("timeupdate", update);
    player.addEventListener("seeked", update);
    player.addEventListener("activechange", () => (activeVideo = player.activeElement === videoA ? 0 : 1));
    player.addEventListener("play", () => {
      playing = true;
      const follow = () => {
        time = player.currentTime;
        if (playing) frame = requestAnimationFrame(follow);
      };
      frame = requestAnimationFrame(follow);
    });
    const stop = () => {
      playing = false;
      cancelAnimationFrame(frame);
      time = player.currentTime;
    };
    player.addEventListener("pause", stop);
    player.addEventListener("ended", stop);
  });

  onMount(() => {
    void getCurrentWebviewWindow().onCloseRequested((event) => {
      if (savingDraft) return event.preventDefault();
      return doc.handleCloseRequested(event);
    }).then((unlisten) => {
      if (doc.destroyed) unlisten();
      else unlistenClose = unlisten;
    });
  });

  onDestroy(() => {
    cancelAnimationFrame(frame);
    player?.dispose();
    previewAudio?.dispose();
    unlistenClose?.();
    exporter.dispose();
    doc.dispose();
  });

  $effect(() => {
    segmentKey;
    if (player) untrack(() => player.setSegments(segments));
  });

  $effect(() => {
    if (!duration) clearPreview();
  });

  $effect(() => {
    player?.setPreviewRange(previewRange, looping);
  });

  $effect(() => {
    // Read first, so the effect follows them before the player is made.
    const [level, silent] = [volume, muted];
    if (!player || !previewAudio) return;
    previewAudio.volume = level;
    previewAudio.muted = silent;
  });

  $effect(() => {
    const next = voices;
    if (player) previewAudio?.setVoices(next);
  });

  // Original resolution uses the first main-track material, as the encoder does.
  $effect(() => {
    const id = firstMaterialId;
    const url = materials.get(id)?.url;
    if (!url || sourceDimensions.has(id)) return;
    const video = document.createElement("video");
    const release = () => {
      video.onloadedmetadata = null;
      video.onerror = null;
      video.removeAttribute("src");
      video.load();
    };
    video.preload = "metadata";
    video.muted = true;
    video.onloadedmetadata = () => {
      if (video.videoWidth && video.videoHeight) {
        sourceDimensions = new Map(sourceDimensions).set(id, { width: video.videoWidth, height: video.videoHeight });
      }
      release();
    };
    video.onerror = release;
    video.src = url;
    return release;
  });

  // Fit the selected output canvas inside the available preview area.
  $effect(() => {
    const container = previewContainer;
    const aspect = previewAspect;
    if (!container) return;
    const resize = () => {
      previewFrameWidth = Math.min(container.clientWidth, container.clientHeight * aspect);
    };
    const observer = new ResizeObserver(resize);
    observer.observe(container);
    resize();
    return () => observer.disconnect();
  });

  // ---- Editing and history -------------------------------------------------

  function addMaterial(materialId: number, index?: number) {
    const info = materials.get(materialId);
    if (doc.destroyed || !info) return;
    const at = Math.min(index ?? timeline.clips.length, timeline.clips.length);
    const next = insertClips(timeline, [{ material_id: materialId, start: 0, end: info.duration }], at, frameRate);
    const added = next.clips.length > timeline.clips.length ? next.clips[at] : undefined;
    commit(next);
    selectClip(added?.id ?? null);
  }

  function selectClip(id: string | null) {
    selectedClipIds = id === null ? [] : [id];
  }

  function splitAtPlayhead() {
    const result = splitClip(timeline, time, frameRate);
    if (!result.clipId) return;
    commit(result.timeline);
    selectClip(result.clipId);
  }

  function deleteSelection() {
    if (!selectedClipIds.length) return;
    commit(removeClips(timeline, selectedClipIds));
    selectedClipIds = [];
  }

  function seek(target: number) {
    time = Math.max(0, Math.min(target, duration));
    player?.seek(time);
  }

  function jumpTo(target: number) {
    player?.pause();
    seek(target);
  }

  function togglePlay() {
    player?.toggle();
  }

  function openPreview(source: PreviewSource) {
    player?.pause();
    quickPreview = source;
  }

  function previewMaterial({ id }: BinMaterial) {
    const material = materials.get(id);
    if (material) openPreview({ kind: "video", title: material.name, url: () => material.url });
  }

  function stepFrame(direction: -1 | 1) {
    if (!frames) return;
    player?.pause();
    seek(frames.step(time, direction));
  }

  function editFrame(event: KeyboardEvent) {
    if (event.isComposing || (event.key !== "Enter" && event.key !== "Escape")) return;
    event.preventDefault();
    event.stopPropagation(); // Escape cancels only this edit, not a timeline selection.
    const value = frameInput.value.trim();
    frameDraft = null;
    if (event.key === "Enter" && frames && /^-?\d+$/.test(value) && Number.isSafeInteger(Number(value))) {
      jumpTo(frames.timeOf(Number(value)));
    }
    frameInput.blur();
  }

  function setPreview(edge: "start" | "end") {
    if (frames) previewMarks = markPreview(previewMarks, edge, frames.timeOf(currentFrame));
  }

  function clearPreview() {
    previewMarks = {};
    looping = false;
  }

  function toggleLoop() {
    if (previewRange) looping = !looping;
  }

  async function quickCutProject(range: { start: number; end: number }) {
    const project = await invoke<ProjectItem>("create_project_from_range", { source: doc.source, timeline, range });
    showCuts = true;
    await tick();
    void cutList?.revealCreated(project.id);
    return project;
  }

  async function saveAsProject() {
    if (projectId !== null || savingDraft || !timeline.clips.length) return;
    player?.pause();
    savingDraft = true;
    let saved: ProjectItem;
    try {
      saved = await invoke<ProjectItem>("save_material_draft", { title: doc.title, timeline });
    } catch (error) {
      savingDraft = false;
      alert("保存切片失败：" + error);
      return;
    }

    // A saved editor belongs to Project:<id>. Release the material window so
    // reopening the original starts with the full recording again.
    try {
      await invoke("open_project", { projectId: saved.id });
      await getCurrentWebviewWindow().destroy();
    } catch (error) {
      // The insert succeeded. Never present the create action a second time.
      alert("切片已保存，无法切换窗口，将在当前窗口打开：" + error);
      window.location.replace(`index_clip.html?project=${saved.id}`);
    }
  }

  /** Edit this project's unposted draft, starting one if it has none. */
  async function openUpload() {
    if (projectId === null || openingUpload || exporter.pendingResolution) return;
    player?.pause();
    openingUpload = true;
    try {
      // The draft takes its title and form from the saved project.
      await doc.saveAll();
      const [uploads, accounts] = await Promise.all([
        invoke<UploadItem[]>("get_uploads"),
        loadBilibiliAccountOptions(),
      ]);
      uploadAccountList = accounts;
      uploadDraft = await draftFromRequest({ source: "project", id: projectId }, () => uploads);
    } catch (error) {
      alert("打开投稿失败：" + error);
    } finally {
      openingUpload = false;
    }
  }

  // Follow the open draft as it posts and as the project changes under it.
  const uploadRefresh = createStateRefresh(async () => {
    const id = uploadDraft?.id;
    if (!id) return; // An unsaved upload preview has no database row yet.
    const fresh = await invoke<UploadItem>("get_upload", { id });
    // Closed, or another draft opened, while it loaded.
    if (uploadDraft?.id === id) uploadDraft = fresh;
  });

  onMount(() => watchStateChanges(uploadRefresh, ["uploads-changed", "projects-changed", "videos-changed"]));

  // ---- Keyboard ------------------------------------------------------------

  function keepButtonFocus(event: MouseEvent) {
    const target = event.target;
    const focused = document.activeElement;
    if (!(target instanceof Element)) return;
    if (focused !== document.body && !(focused instanceof HTMLButtonElement)) return;

    // A clip and a mark handle are focusable, but pointing at either is a
    // timeline gesture. Leave Tab navigation and editing in form fields alone.
    if (target.closest(".timeline")) {
      event.preventDefault();
      return;
    }
    if (focused === document.body || event.button !== 0) return;
    const control = target.closest("button, input, textarea, select, label, a, [tabindex], [contenteditable], [draggable=true], [role=dialog]");
    if (!control) event.preventDefault();
  }

  function pressSpace(target: Element | null) {
    const button = target?.closest<HTMLButtonElement>(".project-editor button") ?? playButton;
    // Fire on keydown so a playing project is marked at the frame the user saw.
    button.click();
  }

  function showButtonClick(event: MouseEvent) {
    if (!(event.target instanceof Element)) return;
    const button = event.target.closest("button");
    if (!button || button.closest(".timeline, [role=dialog]")) return;
    button.animate([{ boxShadow: "inset 0 0 0 5px rgb(133 211 255 / 65%)" }, {}], 180);
  }

  function handleKeydown(event: KeyboardEvent) {
    if (event.defaultPrevented || event.isComposing || quickPreview || savingDraft) return;
    if (exporter.showSettings) {
      if (event.key === "Escape") {
        event.preventDefault();
        exporter.closeSettings();
      }
      return;
    }
    if (showShortcutHelp || uploadDraft || !doc.project || loadError) return;
    const target = event.target instanceof Element ? event.target : null;
    if (target?.closest("input, textarea, select, [contenteditable], [data-hotkey-block], [role=dialog]") || event.altKey || event.isComposing) {
      return;
    }
    if (event.key === "Escape" && selectedClipIds.length) {
      event.preventDefault();
      selectClip(null);
      return;
    }
    if (event.repeat && !event.code.startsWith("Arrow")) {
      if (event.code === "Space") event.preventDefault();
      return;
    }
    const command = event.ctrlKey || event.metaKey;
    if (command) {
      const handled = {
        KeyZ: () => (event.shiftKey ? doc.redo() : doc.undo()),
        KeyY: () => doc.redo(),
        KeyB: splitAtPlayhead,
        KeyS: () => void doc.saveAll().catch((error) => alert("保存失败：" + error)),
      }[event.code];
      if (handled) {
        event.preventDefault();
        handled();
      }
      return;
    }
    const handled = event.shiftKey ? {
      ArrowLeft: () => stepFrame(-1),
      ArrowRight: () => stepFrame(1),
      KeyX: clearPreview,
      KeyL: toggleLoop,
    }[event.code] : {
      Space: () => pressSpace(target),
      ArrowLeft: () => seek(time - 5),
      ArrowRight: () => seek(time + 5),
      KeyG: () => frameInput.focus(),
      KeyI: () => setPreview("start"),
      KeyO: () => setPreview("end"),
      Delete: deleteSelection,
      Backspace: deleteSelection,
      KeyM: () => rangeExport?.quickMark(),
      BracketLeft: () => rangeExport?.markIn(),
      BracketRight: () => rangeExport?.markOut(),
    }[event.code];
    if (handled) {
      event.preventDefault();
      handled();
    }
  }
</script>

<svelte:window onkeydown={handleKeydown} />

<!-- Out of reach of focus and clicks while a dialog covers the editor. -->
<div
  class="project-editor fixed inset-0 z-[1000] flex flex-col bg-[#1c1c1e] text-white"
  inert={uploadDraft !== null || quickPreview !== null || savingDraft}
  onmousedowncapture={keepButtonFocus}
  onclickcapture={showButtonClick}
>
  <TitleBar tone="dark">
    <input
      class="title-input"
      bind:value={doc.title}
      placeholder="未命名切片"
      title="切片标题"
      disabled={!doc.project || !!loadError}
      onblur={() => doc.saveInfo().catch((error) => alert("保存切片信息失败：" + error))}
      onkeydown={(event) => {
        if (event.key === "Enter") (event.currentTarget as HTMLInputElement).blur();
      }}
    />
    <span class="save-state" class:error={doc.saveState === "error"}>
      {#if savingDraft || exporter.pendingResolution}
        保存中…
      {:else if projectId === null}
        {doc.hasUnsavedChanges ? "有未保存的修改" : "临时剪辑"}
      {:else if doc.saveState === "saved"}
        已保存
      {:else if doc.saveState === "error"}
        <span title={doc.saveError}>保存失败</span>
        <button type="button" onclick={() => doc.autosaveTimeline()}>重试</button>
      {:else}
        保存中…
      {/if}
    </span>
    {#snippet actions()}
      <button class="titlebar-icon-button" title="撤销 (⌘Z)" aria-label="撤销" disabled={doc.undoStack.length === 0} onclick={() => doc.undo()}>
        <Undo2 class="h-4 w-4" />
      </button>
      <button class="titlebar-icon-button" title="重做 (⇧⌘Z)" aria-label="重做" disabled={doc.redoStack.length === 0} onclick={() => doc.redo()}>
        <Redo2 class="h-4 w-4" />
      </button>
      <button class="titlebar-icon-button" title="快捷键说明" aria-label="快捷键说明" onclick={() => (showShortcutHelp = true)}>
        <CircleHelp class="h-4 w-4" />
      </button>
      <TaskCenterButton tone="dark" />
      <span class="mx-1 h-4 w-px bg-[#2b3340]"></span>
      {#if projectId === null}
        <button
          type="button"
          class="titlebar-button"
          title="将当前完整时间轴保存为切片，之后的修改会自动保存"
          disabled={savingDraft || !doc.project || !timeline.clips.length || !!loadError}
          onclick={saveAsProject}
        >
          <Save class="h-3.5 w-3.5" />
          保存为切片
        </button>
      {/if}
      <button
        type="button"
        class="titlebar-button"
        title={projectId === null ? "请先保存为切片，再投稿" : "编辑这个切片的投稿草稿，没有未发布的草稿时新建一条投稿记录"}
        disabled={projectId === null || openingUpload || exporter.pendingResolution !== null || uploadDraft !== null || timeline.clips.length === 0}
        onclick={openUpload}
      >
        <Upload class="h-3.5 w-3.5" />
        投稿
      </button>
      <button
        type="button"
        class="titlebar-button primary"
        title="导出为视频文件"
        disabled={exporter.exporting !== null || exporter.preparing || exporter.pendingResolution !== null || timeline.clips.length === 0}
        onclick={() => exporter.openSettings()}
      >
        {#if exporter.exporting}
          <Loader2 class="h-3.5 w-3.5 animate-spin" />
          导出中
        {:else}
          <Download class="h-3.5 w-3.5" />
          导出
        {/if}
      </button>
    {/snippet}
  </TitleBar>

  {#if loadError}
    <div class="flex flex-1 items-center justify-center text-sm text-red-300">加载切片失败：{loadError}</div>
  {/if}

  <div class="flex min-h-0 flex-1 flex-col" class:hidden={!!loadError}>
    <div class="relative flex min-h-0 flex-1 overflow-hidden">
      <MaterialBin
        materials={binMaterials}
        currentMaterialId={currentClip?.material_id}
        onAdd={(material) => addMaterial(material.id)}
        onPreview={previewMaterial}
      />

      <div class="flex min-w-0 flex-1 flex-col">
        <div class="flex shrink-0 items-center gap-2 border-b border-line px-3 py-1.5 text-[11px]">
          <label for="project-resolution" class="text-fg-muted">输出分辨率</label>
          <select
            id="project-resolution"
            class="ui-input w-auto py-1 text-[11px]"
            value={outputResolution}
            disabled={exporter.pendingResolution !== null}
            onchange={(event) => exporter.changeOutputResolution(event.currentTarget.value as RenderResolution)}
          >
            <option value="original">使用原分辨率</option>
            {#each Object.entries(RENDER_PRESETS) as [resolution, preset]}
              <option value={resolution}>{preset.label}</option>
            {/each}
          </select>
          <span class="tabular-nums text-fg-muted" title="原分辨率取主轨首个素材尺寸，预设使用固定尺寸。主画面等比缩放，不裁切，可能留黑边。">
            {outputDimensions.width} × {outputDimensions.height}
          </span>
          {#if !showCuts}
            <button type="button" class="icon-button ml-auto" title="展开切片列表" onclick={() => (showCuts = true)}>
              <PanelRightOpen class="h-3.5 w-3.5" />切片列表
            </button>
          {/if}
        </div>
        <!-- Distinguish the exported black bars from the space outside the canvas. -->
        <div class="relative min-h-0 flex-1 bg-[#11151c]">
          <div bind:this={previewContainer} class="absolute inset-0 flex items-center justify-center">
            <div class="relative bg-black" style:aspect-ratio={previewAspect} style:width="{previewFrameWidth}px">
              <!-- svelte-ignore a11y_media_has_caption -->
              <video bind:this={videoA} class="preview-video" class:visible={activeVideo === 0}></video>
              <!-- svelte-ignore a11y_media_has_caption -->
              <video bind:this={videoB} class="preview-video" class:visible={activeVideo === 1}></video>
              <button type="button" class="absolute inset-0 focus-visible:outline-accent" aria-label={playing ? "暂停预览" : "播放预览"} onclick={togglePlay} disabled={!duration}></button>
              {#if timeline.clips.length === 0 && doc.project}
                <div class="empty-preview">
                  <Film class="h-8 w-8 text-gray-600" />
                  <span>从左侧素材库添加素材开始剪辑</span>
                </div>
              {/if}
            </div>
          </div>
        </div>
      </div>
      {#if showCuts}
        <MaterialCuts
          bind:this={cutList}
          {projectId}
          {currentClip}
          {placed}
          {materials}
          onJump={jumpTo}
          onHighlight={(ranges) => (highlightedRanges = ranges)}
          onPreview={(cut) => openPreview(projectPreview(cut))}
          onCollapse={() => (showCuts = false)}
        />
      {/if}
    </div>

    <div class="transport">
      <div class="flex items-center gap-1">
        <button
          class="icon-button"
          title="在播放头处分割片段 (Ctrl/⌘+B)"
          disabled={!currentClip}
          onclick={splitAtPlayhead}
        >
          <Scissors class="h-4 w-4" />
          分割
        </button>
        <button
          class="icon-button"
          title="删除选中 (Delete)"
          disabled={!selectedClipIds.length}
          onclick={deleteSelection}
        >
          <Trash2 class="h-4 w-4" />
          删除
        </button>
        <span class="mx-1 h-4 w-px bg-[#344052]"></span>
        <button
          class="icon-button"
          title="将当前帧设为预览入点 (I)"
          aria-label="设置预览入点"
          disabled={!frames}
          onclick={() => setPreview("start")}
        >
          入点{#if previewRange}<span class="mark" class:explicit={previewMarks.start != null}>{previewRange.from}</span>{/if}
        </button>
        <button
          class="icon-button"
          title="将当前帧设为预览出点，包含此帧 (O)"
          aria-label="设置预览出点"
          disabled={!frames}
          onclick={() => setPreview("end")}
        >
          出点{#if previewRange}<span class="mark" class:explicit={previewMarks.end != null}>{previewRange.to}</span>{/if}
        </button>
        <button
          class="icon-button"
          title="循环播放预览范围 (Shift+L)"
          aria-label="循环播放预览范围"
          aria-pressed={looping}
          disabled={!previewRange}
          onclick={toggleLoop}
        >
          <Repeat2 class="h-4 w-4" />
        </button>
        <button class="icon-button" title="清除预览范围 (Shift+X)" aria-label="清除预览范围" disabled={!previewRange} onclick={clearPreview}>
          <X class="h-4 w-4" />
        </button>
      </div>
      <div class="flex items-center gap-1">
        <button class="icon-button" title="上一帧 (Shift+←)" aria-label="上一帧" disabled={!frames} onclick={() => stepFrame(-1)}>
          <StepBack class="h-4 w-4" />
        </button>
        <button bind:this={playButton} class="play-button" title="播放/暂停 (空格)" aria-label={playing ? "暂停" : "播放"} onclick={togglePlay} disabled={duration === 0}>
          {#if playing}
            <Pause class="h-4 w-4" />
          {:else}
            <Play class="h-4 w-4" />
          {/if}
        </button>
        <button class="icon-button" title="下一帧 (Shift+→)" aria-label="下一帧" disabled={!frames} onclick={() => stepFrame(1)}>
          <StepForward class="h-4 w-4" />
        </button>
        <span class="clock mx-1">{formatTimecode(time, 3)} / {formatTimecode(duration, 3)}</span>
        <input
          bind:this={frameInput}
          class="frame-input"
          aria-label="当前帧，输入帧号跳转"
          title={frames ? `跳转到帧 (G)，输入 0–${frames.count - 1} 后按 Enter` : "暂无工程帧率或时间轴为空"}
          inputmode="numeric"
          disabled={!frames}
          value={frameDraft ?? currentFrame ?? "—"}
          onfocus={() => {
            frameDraft = frameInput.value;
            frameInput.select();
          }}
          oninput={() => (frameDraft = frameInput.value)}
          onkeydown={editFrame}
          onblur={() => (frameDraft = null)}
        />
        <span class="frame-count text-[11px] tabular-nums text-gray-400">
          / {frames?.count ?? "—"} 帧
          {#if frames}<span class="ml-1">{Number(frameRate.toFixed(3))} fps</span>{/if}
        </span>
      </div>
      <div class="flex items-center justify-end gap-2">
        <span class="text-[11px] text-gray-400">缩放</span>
        <input type="range" aria-label="时间轴缩放" min="1" max="60" step="0.5" bind:value={zoom} class="w-28" data-hotkey-block />
        <button class="icon-button" title={muted ? "取消静音" : "静音"} onclick={() => (muted = !muted)}>
          {#if muted || volume === 0}
            <VolumeX class="h-4 w-4" />
          {:else}
            <Volume2 class="h-4 w-4" />
          {/if}
        </button>
        <input type="range" aria-label="音量" min="0" max="1" step="0.05" bind:value={volume} class="w-20" data-hotkey-block />
      </div>
    </div>

    <ProjectRangeExport
      bind:this={rangeExport}
      {time}
      {duration}
      enabled={doc.project !== null && timeline.clips.length > 0 && !exporter.pendingResolution}
      bind:inPoint
      bind:outPoint
      {losslessBlocked}
      engine={timeline.render_settings.frame_interpolation_engine}
      onCreateCut={quickCutProject}
      onOpenExport={() => player?.pause()}
      onSubmitLossless={(eventId, range) => invoke<TaskRow>("export_project_quick_cut", { source: doc.source, eventId, timeline, range })}
      onSubmit={(id, ranges, interpolate) => exporter.exportRangesAsMaterials(id, ranges, interpolate)}
    />
    <ProjectTimelineView
      {timeline}
      {highlightedRanges}
      {materials}
      {peaks}
      {frameRate}
      {previewRange}
      {time}
      {zoom}
      {inPoint}
      {outPoint}
      {selectedClipIds}
      onSeek={seek}
      onJump={jumpTo}
      onMoveMarks={rangeExport?.canMoveMarks() ? rangeExport.setMarks : undefined}
      onScrub={(active) => (scrubbing = active)}
      onGesture={timelineGesture}
      onCommit={commitGesture}
      onSelectClips={(ids) => (selectedClipIds = ids)}
      onDropMaterial={(id, index) => addMaterial(id, index)}
      onZoom={(value) => (zoom = value)}
    />
  </div>
</div>

{#if exporter.showSettings}
  <div class="ui-modal-backdrop z-[1100]">
    <div use:trapFocus class="ui-modal max-h-[90vh] w-[420px] max-w-full" role="dialog" aria-modal="true" aria-labelledby="export-settings-title">
      <div class="ui-modal-header">
        <h3 id="export-settings-title" class="flex items-center gap-2">
          <Download class="h-4 w-4 text-accent-fg" />
          导出设置
        </h3>
        <button type="button" class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost" aria-label="关闭导出设置" disabled={exporter.preparing} onclick={() => exporter.closeSettings()}>
          <X class="h-4 w-4" />
        </button>
      </div>
      <div class="ui-modal-body space-y-4">
        <RenderSettingsFields
          bind:value={exporter.settings}
          singleOriginalClip={timeline.clips.length === 1 && (timeline.clips[0].volume ?? 1) === 1}
          disabled={exporter.preparing}
        />
        <p class="ui-hint">这些设置也用于此切片的投稿。</p>
      </div>
      <div class="ui-modal-footer">
        <button type="button" class="ui-btn" disabled={exporter.preparing} onclick={() => exporter.closeSettings()}>取消</button>
        <button type="button" class="ui-btn ui-btn-primary" disabled={exporter.preparing} onclick={() => exporter.confirm()}>
          {#if exporter.preparing}<Loader2 class="h-3.5 w-3.5 animate-spin" />{:else}<Download class="h-3.5 w-3.5" />{/if}
          选择位置并导出
        </button>
      </div>
    </div>
  </div>
{/if}

<ShortcutHelpModal bind:show={showShortcutHelp} />

{#if quickPreview}
  <VideoPreview source={quickPreview} onClose={() => (quickPreview = null)} />
{/if}

{#if uploadDraft}
  {#key uploadDraft.id}
    <UploadEditor
      upload={uploadDraft}
      accounts={uploadAccountList}
      onChanged={() => uploadRefresh.run()}
      onClose={() => (uploadDraft = null)}
    />
  {/key}
{/if}

<style>
  .title-input {
    min-width: 120px;
    max-width: 360px;
    height: 26px;
    border: 1px solid transparent;
    border-radius: 7px;
    background: transparent;
    padding: 0 8px;
    color: #e5e7eb;
    font-size: 13px;
    font-weight: 500;
  }

  .title-input:hover {
    border-color: #2b3340;
  }

  .title-input:focus {
    border-color: #0a84ff;
    background: #0f131a;
    outline: none;
    box-shadow: none;
  }

  .save-state {
    color: #6b7280;
    font-size: 11px;
    white-space: nowrap;
  }

  .save-state.error {
    color: #f87171;
  }

  .save-state button {
    margin-left: 4px;
    color: #55b9ff;
  }

  .preview-video {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
    visibility: hidden;
  }

  .preview-video.visible {
    visibility: visible;
  }

  .empty-preview {
    position: absolute;
    inset: 0;
    z-index: 100;
    pointer-events: none;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    color: #6b7280;
    font-size: 13px;
  }

  .transport {
    display: grid;
    grid-template-columns: 1fr auto 1fr;
    align-items: center;
    gap: 8px;
    white-space: nowrap;
    border-top: 1px solid rgb(31 41 55 / 50%);
    background: #1c1c1e;
    padding: 6px 12px;
  }

  .mark {
    font-variant-numeric: tabular-nums;
    color: #9ca3af;
  }

  .mark.explicit,
  .transport .icon-button[aria-pressed="true"] {
    color: #55b9ff;
  }

  .transport .icon-button[aria-pressed="true"] {
    background: rgb(53 167 255 / 16%);
  }

  .frame-input {
    width: 9ch;
    border: 1px solid #344052;
    border-radius: 6px;
    background: #0f131a;
    padding: 3px 5px;
    color: #dce5f3;
    font: 12px ui-monospace, monospace;
    text-align: right;
  }

  .frame-input:focus {
    outline: 1px solid #35a7ff;
  }

  @media (max-width: 1200px) {
    .transport input[type="range"] {
      width: 64px;
    }
  }

  @media (max-width: 1079px) {
    .transport {
      display: flex;
      flex-wrap: wrap;
      justify-content: space-between;
    }
  }

  .titlebar-button {
    display: inline-flex;
    height: 28px;
    align-items: center;
    gap: 6px;
    border: 1px solid #344052;
    border-radius: 7px;
    background: #202733;
    padding: 0 11px;
    color: #dce5f3;
    font-size: 12px;
    font-weight: 500;
    white-space: nowrap;
    transition: background-color 150ms ease, border-color 150ms ease, color 150ms ease;
  }

  .titlebar-button:hover:not(:disabled) {
    border-color: #4a5a70;
  }

  .titlebar-button.primary {
    border-color: transparent;
    background: #0a84ff;
    color: white;
  }

  .titlebar-button.primary:hover:not(:disabled) {
    background: rgb(10 132 255 / 88%);
  }

  .titlebar-button:disabled {
    cursor: not-allowed;
    opacity: 0.5;
  }

  .play-button {
    display: inline-flex;
    border-radius: 8px;
    background: #2c2c2e;
    padding: 6px;
  }

  .play-button:hover:not(:disabled) {
    background: #3c3c3e;
  }

  .clock {
    color: #d1d5db;
    font-family: ui-monospace, monospace;
    font-size: 12px;
  }
</style>
