<script lang="ts">
  import { invoke, listen } from "../invoker";
  import { generateEventId } from "../interface";
  import { VIDEO_EXTENSIONS, VIDEO_FORMAT_LABELS } from "../video-files";
  import { formatSize } from "../size-format";
  import { Upload, X, CheckCircle, Loader2 } from "lucide-svelte";
  import { onDestroy } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";

  interface Props {
    showDialog?: boolean;
    onImported?: () => void;
  }

  let { showDialog = $bindable(false), onImported }: Props = $props();

  let selectedFilePath: string | null = $state(null);
  let selectedFileName: string = $state("");
  let selectedFileSize: number = $state(0);
  let selectionRequest = 0;
  let videoTitle = $state("");
  let importing = $state(false);
  let importListeners: AbortController | undefined;
  let importProgress = $state("");

  // 批量导入状态
  let selectedFiles: string[] = $state([]);
  let batchImporting = $state(false);
  let currentFileIndex = $state(0);

  // 获取当前正在处理的文件名（从文件路径中提取文件名）
  let currentFileName =
    $derived(currentFileIndex > 0 && selectedFiles.length > 0
      ? selectedFiles[currentFileIndex - 1]?.split(/[/\\]/).pop() || "未知文件"
      : "");

  async function handleFileSelect() {
    if (importing) return;
    // A picker or size lookup can outlive this dialog or a later selection.
    const request = ++selectionRequest;
    try {
      const selected = await open({
        multiple: true,
        filters: [{ name: "视频文件", extensions: VIDEO_EXTENSIONS }],
      });

      if (request !== selectionRequest || !selected) return;
      const paths = Array.isArray(selected) ? selected : [selected];
      if (paths.length > 1) {
        selectedFiles = paths;
        await startBatchImport();
      } else if (paths.length === 1) {
        const filePath = paths[0];
        setSelectedFile(filePath, 0);
        const size = await invoke<number>("get_file_size", { filePath }).catch(() => 0);
        if (request === selectionRequest) selectedFileSize = size;
      }
    } catch (error) {
      if (request !== selectionRequest) return;
      console.error("文件选择失败:", error);
      alert("文件选择失败: " + error);
    }
  }

  function stopImportListeners() {
    importListeners?.abort();
    importListeners = undefined;
  }

  function stopDialogWork() {
    clearSelectedFile();
    stopImportListeners();
  }

  onDestroy(stopDialogWork);

  function setSelectedFile(filePath: string, fileSize: number) {
    selectedFilePath = filePath;
    selectedFileName = filePath.split(/[/\\]/).pop() || "";
    selectedFileSize = fileSize;
    videoTitle = selectedFileName.replace(/\.[^/.]+$/, ""); // 去掉扩展名
  }

  function clearSelectedFile() {
    selectionRequest++;
    selectedFilePath = null;
    selectedFileName = "";
    selectedFileSize = 0;
    videoTitle = "";
  }

  // A successful RPC can precede the finish event, so keep listening until
  // that event, a rejection or teardown. Closing does not cancel backend work.
  async function runImport(source: { filePath: string; title: string } | { filePaths: string[] }) {
    const batch = "filePaths" in source;
    const eventId = (batch ? "batch_import_" : "import_") + generateEventId();
    stopImportListeners();
    importListeners = new AbortController();
    const { signal } = importListeners;
    try {
      await listen(`progress-update:${eventId}`, ({ payload }) => {
        if (signal.aborted) return;
        importProgress = payload.content;
        const match = importProgress.match(/正在导入第(\d+)个/);
        if (match) currentFileIndex = parseInt(match[1], 10);
      }, signal);
      if (signal.aborted) return;
      await listen(`progress-finished:${eventId}`, ({ payload }) => {
        if (signal.aborted) return;
        stopImportListeners();
        resetBatchImportState();
        if (payload.success) {
          showDialog = false;
          clearSelectedFile();
          onImported?.();
        } else {
          // A batch can finish with some files imported and others rejected.
          if (batch) onImported?.();
          alert(payload.message || "导入失败，请重试。");
        }
      }, signal);
      if (signal.aborted) return;
      await invoke(batch ? "batch_import_external_videos" : "import_external_video", {
        eventId,
        ...source,
      });
    } catch (error) {
      if (signal.aborted) return;
      stopImportListeners();
      const message = batch ? "批量导入失败:" : "导入失败:";
      console.error(message, error);
      alert(`${message} ${error}`);
      resetBatchImportState();
    }
  }

  async function startBatchImport() {
    if (selectedFiles.length === 0) return;

    batchImporting = true;
    importing = true;
    currentFileIndex = 0;
    importProgress = `准备批量导入 ${selectedFiles.length} 个文件...`;

    await runImport({ filePaths: selectedFiles });
  }

  function resetBatchImportState() {
    batchImporting = false;
    importing = false;
    importProgress = "";
    selectedFiles = [];
    currentFileIndex = 0;
  }

  async function startImport() {
    if (importing || !selectedFilePath || !videoTitle.trim()) return;

    importing = true;
    importProgress = "准备导入...";

    await runImport({ filePath: selectedFilePath, title: videoTitle });
  }

  function closeDialog() {
    stopDialogWork();
    showDialog = false;
    resetBatchImportState();
  }
</script>

{#if showDialog}
  <div class="ui-modal-backdrop">
    <div class="ui-modal max-h-[90vh] w-full max-w-[600px]">
      <div class="ui-modal-header">
        <h3 class="text-[14px] font-semibold text-fg">导入外部视频</h3>
        <button
          aria-label="关闭"
          onclick={closeDialog}
          class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost -mr-1.5"
        >
          <X class="h-4 w-4" />
        </button>
      </div>

      <div class="ui-modal-body space-y-4">
        <!-- 文件选择区域 -->
        <div class="rounded-[10px] border border-dashed border-line-strong bg-control/40 p-8 text-center">
          {#if batchImporting}
            <div class="space-y-3">
              <Loader2 class="mx-auto h-10 w-10 animate-spin text-accent" />
              <p class="text-[13px] font-medium text-fg">批量导入进行中...</p>
              <div class="text-[12px] text-fg-muted">{importProgress}</div>
              {#if currentFileName}
                <div class="break-all text-[11px] text-fg-faint">
                  当前文件：{currentFileName}
                </div>
              {/if}
            </div>
          {:else if selectedFilePath}
            <!-- 已选择文件 -->
            <div class="space-y-2">
              <div class="flex items-center justify-center pb-1">
                <CheckCircle class="mx-auto h-10 w-10 text-success" />
              </div>
              <p class="break-all text-[13px] font-medium text-fg">
                {selectedFileName}
              </p>
              <p class="text-[12px] text-fg-muted">
                大小: {formatSize(selectedFileSize)}
              </p>
              <p
                class="break-all text-[11px] text-fg-faint"
                title={selectedFilePath}
              >
                {selectedFilePath}
              </p>
              <button
                disabled={importing}
                onclick={clearSelectedFile}
                class="mt-1 text-[12px] text-danger-fg hover:underline"
              >
                重新选择
              </button>
            </div>
          {:else}
            <!-- 选择文件提示 -->
            <div class="space-y-2">
              <Upload class="mx-auto mb-1 h-10 w-10 text-fg-faint" />
              <p class="text-[13px] text-fg-secondary">可多选。导入后直接使用原文件，请保留在原位置。</p>
              <p class="text-[11px] text-fg-muted">
                支持 {VIDEO_FORMAT_LABELS}。FLV 会转成 MP4 存入素材目录。
              </p>
              <button onclick={handleFileSelect} class="ui-btn ui-btn-primary mt-4">选择文件</button>
            </div>
          {/if}
        </div>

        <!-- 视频信息编辑 -->
        {#if selectedFilePath}
          <div class="space-y-4">
            <div>
              <label for="video-title-input" class="ui-label mb-1.5 block">
                视频标题
              </label>
              <input
                id="video-title-input"
                type="text"
                disabled={importing}
                bind:value={videoTitle}
                class="ui-input w-full"
                placeholder="输入视频标题"
              />
            </div>
          </div>
        {/if}
      </div>

      <!-- 操作按钮 - 固定在底部 -->
      <div class="ui-modal-footer">
        <button onclick={closeDialog} class="ui-btn">{importing ? "关闭" : "取消"}</button>
        <button
          onclick={startImport}
          disabled={!selectedFilePath || importing || !videoTitle.trim()}
          class="ui-btn ui-btn-primary"
        >
          {#if importing}
            <Loader2 class="h-3.5 w-3.5 animate-spin" />
          {/if}
          <span>{importing ? importProgress || "导入中..." : "开始导入"}</span>
        </button>
      </div>
    </div>
  </div>
{/if}
