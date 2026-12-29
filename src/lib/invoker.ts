import { invoke as tauri_invoke } from "@tauri-apps/api/core";
import { fetch as tauri_fetch } from "@tauri-apps/plugin-http";
import { open as tauri_open } from "@tauri-apps/plugin-shell";
export { listen } from "./events";

const log = {
  error: (...args: any[]) => {
    const message = args.map((arg) => JSON.stringify(arg)).join(" ");
    invoke("console_log", { level: "error", message });
    console.error(message);
  },
  warn: (...args: any[]) => {
    const message = args.map((arg) => JSON.stringify(arg)).join(" ");
    invoke("console_log", { level: "warn", message });
    console.warn(message);
  },
  info: (...args: any[]) => {
    const message = args.map((arg) => JSON.stringify(arg)).join(" ");
    invoke("console_log", { level: "info", message });
    console.info(message);
  },
  debug: (...args: any[]) => {
    const message = args.map((arg) => JSON.stringify(arg)).join(" ");
    invoke("console_log", { level: "debug", message });
    console.debug(message);
  },
};

async function invoke<T>(
  command: string,
  args?: Record<string, any>
): Promise<T> {
  try {
    return await tauri_invoke<T>(command, args);
  } catch (error) {
    throw new Error(`Failed to invoke ${command}:\n${error}`);
  }
}

/** Fetch account avatars without relying on the CDN granting WebView CORS access. */
async function platformImageSrc(source: string): Promise<string> {
  try {
    const url = new URL(source.startsWith("//") ? `https:${source}` : source);
    if (!["https:", "http:"].includes(url.protocol) || url.username || url.password) return "";
    const response = await tauri_fetch(url.href);
    return response.ok ? URL.createObjectURL(await response.blob()) : "";
  } catch {
    // One unavailable avatar must not prevent the account list from loading.
    return "";
  }
}

function set_title(title: string) {
  // On macOS, calling setTitle() directly resets the traffic light position.
  return invoke("set_window_title", { title });
}

let staticPort: Promise<number> | null = null;

async function static_origin() {
  // All concurrent requests share the first port lookup, including its failure.
  staticPort ??= invoke<number>("get_static_port").catch((error) => {
    staticPort = null;
    throw error;
  });
  return `http://127.0.0.1:${await staticPort}`;
}

function staticUrl(origin: string, base: string, path: string) {
  const encodedPath = path.split('/').map(encodeURIComponent).join('/');
  return `${origin}/${base}/${encodedPath}`;
}

async function get_static_url(base: string, path: string) {
  return staticUrl(await static_origin(), base, path);
}

/** Share unversioned thumbnail URLs by path within a list refresh. */
export async function withOutputCovers<T extends { cover: string } | { display_cover: string }>(
  items: readonly T[],
  urls = new Map<string, string>(),
) {
  const rows: (T & { coverUrl: string })[] = [];
  let origin: string | undefined;
  for (const item of items) {
    const path = "display_cover" in item ? item.display_cover : item.cover;
    let coverUrl = path ? urls.get(path) : "";
    if (coverUrl === undefined) {
      origin ??= await static_origin();
      coverUrl = staticUrl(origin, "output", path);
      urls.set(path, coverUrl);
    }
    rows.push({ ...item, coverUrl });
  }
  return rows;
}

/** Chunk `chunk` of the sound of `file`, relative to the output directory, for the project preview. */
async function get_preview_audio_url(file: string, chunk: number) {
  return `${await static_origin()}/preview_audio?file=${encodeURIComponent(file)}&chunk=${chunk}`;
}

export {
  invoke,
  platformImageSrc,
  set_title,
  tauri_open as open,
  log,
  get_static_url,
  get_preview_audio_url,
};
