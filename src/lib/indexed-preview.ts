import { readInit, readIndex, relativeFragment, type Fragment } from "./mp4-fragments";

interface Index {
  init: Uint8Array;
  mime: string;
  entries: Fragment[];
  end: number;
}

// Cache only the index and initialization bytes. Revalidate the external file
// on every open as a local library key can outlive the file it references.
const indexes = new Map<string, Index>();

async function range(url: string, from: number, end: number, signal: AbortSignal) {
  const length = end - from;
  if (length <= 0 || length > 32 * 1024 * 1024) throw new Error("Invalid fragment size");
  const response = await fetch(url, { headers: { Range: `bytes=${from}-${end - 1}` }, signal });
  if (response.status !== 206 || Number(response.headers.get("Content-Length")) !== length) {
    void response.body?.cancel();
    throw new Error("Byte ranges unavailable");
  }
  const bytes = new Uint8Array(await response.arrayBuffer());
  if (bytes.length !== length) throw new Error("Short fragment");
  return bytes;
}

async function probe(url: string, signal: AbortSignal): Promise<Index> {
  const head = await fetch(url, { method: "HEAD", cache: "no-store", signal });
  const size = Number(head.headers.get("Content-Length"));
  if (!head.ok || !Number.isSafeInteger(size) || size < 65536) throw new Error("No index");
  const modified = head.headers.get("Last-Modified");
  const key = JSON.stringify([url, size, modified]);
  const cached = indexes.get(key);
  if (cached) return cached;

  // The final mfro gives the size of the random access index, including itself.
  const footer = await range(url, size - 16, size, signal);
  const data = new DataView(footer.buffer);
  const length = data.getUint32(12);
  if (data.getUint32(4) !== 0x6d66726f || length < 24 || length > Math.min(size, 4194304)) {
    throw new Error("Missing mfro");
  }
  const end = size - length;
  const [header, tail] = await Promise.all([range(url, 0, 65536, signal), range(url, end, size, signal)]);
  const info = readInit(header);
  if (!MediaSource.isTypeSupported(info.mime)) throw new Error("Unsupported codec");
  const index = { init: info.init, mime: info.mime, entries: readIndex(tail, info, end), end };
  if (modified) {
    if (indexes.size >= 8) indexes.delete(indexes.keys().next().value);
    indexes.set(key, index);
  }
  return index;
}

function fragmentAt(entries: Fragment[], time: number) {
  let low = 0, high = entries.length;
  while (low + 1 < high) {
    const mid = (low + high) >>> 1;
    if (entries[mid].time <= time) low = mid;
    else high = mid;
  }
  return low;
}

function canProbe(url: string, duration: number) {
  return typeof MediaSource !== "undefined" && /\.mp4$/i.test(url) && duration > 0;
}

/** Only indexed cuts need the project playback clock for a single clip. */
export async function hasPreviewIndex(url: string, duration: number, signal: AbortSignal) {
  if (!canProbe(url, duration)) return false;
  try {
    await probe(url, signal);
    return true;
  } catch {
    return false;
  }
}

/** Attach one project video. Only the picture uses MSE, audio stays on the project clock. */
export function attachPreview(video: HTMLVideoElement, url: string, start: number, duration: number) {
  if (!canProbe(url, duration)) {
    video.src = url;
    return () => {};
  }

  const controller = new AbortController();
  const { signal } = controller;
  let blob = "";
  let pending: AbortController | undefined;
  let watchdog: ReturnType<typeof setTimeout>;
  const dispose = () => {
    controller.abort();
    pending?.abort();
    clearTimeout(watchdog);
    if (blob) URL.revokeObjectURL(blob);
    blob = "";
  };

  function fallback(event?: Event) {
    if (signal.aborted) return;
    event?.stopImmediatePropagation();
    const resume = video.currentTime;
    dispose();
    // ProjectPlayer still owns the first metadata seek if MSE never opened.
    video.src = url;
    if (resume > 0) {
      video.load();
      video.currentTime = resume;
    }
  }

  async function open() {
    const index = await probe(url, signal);
    if (signal.aborted) return;
    const source = new MediaSource();
    const opened = new Promise<void>(resolve => source.addEventListener("sourceopen", () => resolve(), { once: true, signal }));
    video.addEventListener("error", fallback, { capture: true, signal });
    video.src = blob = URL.createObjectURL(source);
    await opened;
    if (signal.aborted) return;
    const buffer = source.addSourceBuffer(index.mime);
    buffer.addEventListener("error", fallback, { signal });
    const entries = index.entries;
    let first = -1, last = -1;
    let initialized = false;
    let fetching = -1;

    // updateend serializes append/remove. Always recompute the target after
    // asynchronous work so a scrub can't queue the intervening fragments.
    async function pump() {
      if (signal.aborted || buffer.updating) return;
      if (!initialized) {
        source.duration = duration;
        initialized = true;
      }
      const time = video.readyState || video.seeking ? video.currentTime : start;
      const current = fragmentAt(entries, time);
      if (pending) {
        if (fetching < current || fetching > current + 1) pending.abort();
        return;
      }
      if (first >= 0 && (current < first || current > last + 1)) {
        first = last = -1;
        buffer.remove(0, duration);
        return;
      }
      if (first >= 0 && current - first > 3) {
        first = current - 1;
        buffer.remove(0, entries[first].time);
        return;
      }
      const next = last < 0 ? current : last + 1;
      if (next >= entries.length) {
        if (source.readyState === "open") source.endOfStream();
        return;
      }
      if (next > current + 1) return;
      const { offset } = entries[next];
      const end = entries[next + 1]?.offset ?? index.end;
      fetching = next;
      const request = pending = new AbortController();
      try {
        const bytes = await range(url, offset, end, request.signal);
        if (!request.signal.aborted) {
          relativeFragment(bytes, offset);
          buffer.appendBuffer(bytes);
          if (first < 0) first = next;
          last = next;
        }
      } catch (error) {
        if (!request.signal.aborted) throw error;
      } finally {
        pending = undefined;
      }
      if (request.signal.aborted) schedule();
    }

    function schedule() {
      void pump().catch(() => fallback());
    }
    buffer.addEventListener("updateend", schedule, { signal });
    for (const event of ["seeking", "timeupdate", "waiting"]) video.addEventListener(event, schedule, { signal });
    buffer.appendBuffer(index.init as Uint8Array<ArrayBuffer>);
  }

  // A malformed but parseable index can leave a decoder waiting without an error.
  const arm = () => {
    clearTimeout(watchdog);
    watchdog = setTimeout(() => fallback(), 5000);
  };
  const disarm = () => {
    if (!video.seeking && video.readyState >= 2) clearTimeout(watchdog);
  };
  video.addEventListener("seeking", arm, { signal });
  video.addEventListener("seeked", disarm, { signal });
  video.addEventListener("loadeddata", disarm, { signal });
  arm();
  void open().catch(() => fallback());
  return dispose;
}
