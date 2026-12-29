import { listen as tauriListen } from "@tauri-apps/api/event";
import type { ProgressUpdate } from "./interface";

type EventPayload<E extends string> =
  E extends `progress-update:${string}` ? ProgressUpdate :
  E extends `progress-finished:${string}` ? { id: string; success: boolean; message: string } :
  E extends "videos-changed" | "projects-changed" | "uploads-changed" | "tasks-changed" ? null :
  unknown;

/** A dialog can close while the native listener is still being registered. */
export async function listen<E extends string>(
  event: E,
  callback: (event: { payload: EventPayload<E> }) => void,
  signal?: AbortSignal,
): Promise<() => void> {
  signal?.throwIfAborted();
  let stopped = false;
  const unlisten = await tauriListen<EventPayload<E>>(event, (message) => {
    if (stopped || signal?.aborted) return;
    try {
      callback(message);
    } catch (error) {
      console.error(`[Events] Listener error for ${event}:`, error);
    }
  });
  function stop() {
    if (stopped) return;
    stopped = true;
    signal?.removeEventListener("abort", stop);
    unlisten();
  }
  if (signal?.aborted) {
    stop();
    signal.throwIfAborted();
  }
  signal?.addEventListener("abort", stop, { once: true });
  return stop;
}
