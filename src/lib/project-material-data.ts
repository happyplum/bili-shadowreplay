import { SvelteMap } from "svelte/reactivity";
import type { MaterialPeaks, ProjectTimeline } from "./interface";
import type { invoke as invokeCommand } from "./invoker";

/** Load each source waveform only once, including when two edits overlap the same request. */
export function createProjectMaterialData(invoke: typeof invokeCommand) {
  const peaks = new SvelteMap<number, MaterialPeaks>();
  const pending = new Map<number, Promise<void>>();

  function loadPeaks(id: number) {
    if (peaks.has(id)) return;
    const existing = pending.get(id);
    if (existing) return existing;
    const request = invoke<MaterialPeaks>("get_material_peaks", { id })
      .then((value) => { peaks.set(id, value); })
      .catch((error) => console.warn("Failed to load waveform:", error))
      .finally(() => pending.delete(id));
    pending.set(id, request);
    return request;
  }

  async function load(timeline: ProjectTimeline) {
    const ids = new Set(timeline.clips.map((clip) => clip.material_id));
    await Promise.all(Array.from(ids, loadPeaks));
  }

  return { peaks, load };
}
