import { writable } from "svelte/store";
import { Channel, invoke } from "@tauri-apps/api/core";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";

export const hasNewVersion = writable(false);
export const latestVersion = writable("");

type UpdatePhase = "idle" | "checking" | "current" | "check-error" | "available" | "downloading" | "blocked" | "installing" | "restarting" | "restart-required" | "error";
interface UpdateStatus {
  phase: UpdatePhase;
  downloaded: number;
  total?: number;
  error?: string;
}

export const updateStatus = writable<UpdateStatus>({ phase: "idle", downloaded: 0 });
let pending: { update: Update; downloaded: boolean } | null = null;
let checking: Promise<void> | null = null;
let installing = false;
let installed = false;

export function checkForUpdates(): Promise<void> {
  if (installing || installed) return Promise.resolve();
  if (checking) return checking;
  const previous = pending;
  pending = null;
  hasNewVersion.set(false);
  latestVersion.set("");
  updateStatus.set({ phase: "checking", downloaded: 0 });
  checking = (async () => {
    try {
      const update = await check({ timeout: 30_000 });
      if (update) {
        pending = { update, downloaded: false };
        latestVersion.set(`v${update.version.replace(/^v/, "")}`);
        hasNewVersion.set(true);
      }
      updateStatus.set({ phase: update ? "available" : "current", downloaded: 0 });
    } catch (error) {
      updateStatus.set({ phase: "check-error", downloaded: 0, error: String(error) });
    }
  })().finally(() => { checking = null; });
  // The plugin owns both the update and any previously verified package.
  void previous?.update.close().catch(() => {});
  return checking;
}

async function readyToRestart(): Promise<boolean> {
  try {
    await invoke<void>("ensure_update_ready");
    return true;
  } catch (error) {
    updateStatus.set({ phase: "blocked", downloaded: 0, error: String(error) });
    return false;
  }
}

function hasDeltaPackages(update: Update): boolean {
  const platforms = update.rawJson?.platforms as Record<string, { deltas?: unknown }> | undefined;
  return Object.values(platforms ?? {}).some((entry) => Array.isArray(entry?.deltas) && entry.deltas.length > 0);
}

export async function installUpdate(): Promise<void> {
  if (checking || installing || !pending) return;
  const { update } = pending;
  installing = true;
  let downloaded = 0;
  let total: number | undefined;
  try {
    if (!installed && !pending.downloaded && hasDeltaPackages(update)) {
      if (!await readyToRestart()) return;
      updateStatus.set({ phase: "downloading", downloaded });
      const progress = new Channel<[number, number]>();
      progress.onmessage = ([received, size]) => {
        downloaded = received;
        total = size;
        updateStatus.set({
          phase: received === size ? "installing" : "downloading",
          downloaded, total,
        });
      };
      // Pass only the checked native resource. Never start a second installer
      // on an ambiguous IPC error: only "full" authorizes the fallback.
      const outcome = await invoke<"full" | "installed" | "exiting">("install_delta", {
        rid: update.rid, progress,
      });
      if (outcome === "exiting") {
        // The Windows helper waits for this process to exit and relaunches it.
        installed = true;
        updateStatus.set({ phase: "restarting", downloaded, total });
        return;
      }
      if (outcome !== "installed" && outcome !== "full") throw new Error("Unexpected installer response");
      installed = outcome === "installed";
    }
    if (!installed && !pending.downloaded) {
      downloaded = 0;
      total = undefined;
      updateStatus.set({ phase: "downloading", downloaded });
      await update.download((event) => {
        if (event.event === "Started") {
          downloaded = 0;
          total = event.data.contentLength;
        } else if (event.event === "Progress") {
          downloaded += event.data.chunkLength;
        }
        updateStatus.set({ phase: "downloading", downloaded, total });
      });
      pending.downloaded = true;
    }
    if (!installed) {
      // A task or an editor may have opened while the package was downloading.
      if (!await readyToRestart()) return;
      updateStatus.set({ phase: "installing", downloaded, total });
      await update.install();
      installed = true;
    }
    updateStatus.set({ phase: "restarting", downloaded, total });
    await relaunch();
  } catch (error) {
    updateStatus.set({
      phase: installed ? "restart-required" : "error",
      downloaded,
      total,
      error: String(error),
    });
  } finally {
    installing = false;
  }
}
