import { Channel } from "@tauri-apps/api/core";
import { SvelteMap } from "svelte/reactivity";
import type { MaterialPeaks, ProjectTimeline } from "./interface";
import type { invoke as invokeCommand } from "./invoker";

/** Load each source waveform only once, including when two edits overlap the same request. */
export function createProjectMaterialData(invoke: typeof invokeCommand) {
  const peaks = new SvelteMap<number, MaterialPeaks>();
  const pending = new Map<number, Promise<void>>();

  function loadPeaks(id: number) {
    const existing = pending.get(id);
    if (existing) return existing;
    if (peaks.has(id)) return;
    // The channel delivers ordered batches. Publish a new map value per batch
    // without copying the entire decoded prefix on every redraw.
    const samples: number[] = [];
    const progress = new Channel<MaterialPeaks>(({ rate, peaks: batch }) => {
      samples.push(...batch);
      peaks.set(id, { rate, peaks: samples });
    });
    const request = invoke<MaterialPeaks>("get_material_peaks", { id, progress })
      .then((value) => { peaks.set(id, value); })
      .catch((error) => {
        peaks.delete(id);
        console.warn("Failed to load waveform:", error);
      })
      .finally(() => {
        // The final result may arrive before the last channel message.
        progress.onmessage = () => {};
        pending.delete(id);
      });
    pending.set(id, request);
    return request;
  }

  async function load(timeline: ProjectTimeline) {
    const ids = new Set(timeline.clips.map((clip) => clip.material_id));
    await Promise.all(Array.from(ids, loadPeaks));
  }

  return { peaks, load };
}
