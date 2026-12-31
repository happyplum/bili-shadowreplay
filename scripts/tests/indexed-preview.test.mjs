import test from "node:test";
import assert from "node:assert/strict";
import { loadLibModule } from "./ts-module-fixture.mjs";

const fragments = await loadLibModule("mp4-fragments");
const { attachPreview, hasPreviewIndex } = await loadLibModule("indexed-preview", [], { "./mp4-fragments": fragments });
const url = "http://127.0.0.1:1234/output/local.mp4";
const flush = () => new Promise(resolve => setImmediate(resolve));

test("unsupported browsers and non-MP4 sources play directly", async () => {
  const video = new EventTarget();
  for (const path of [url, "ordinary.webm"]) {
    assert.equal(await hasPreviewIndex(path, 600, new AbortController().signal), false);
    const dispose = attachPreview(video, path, 0, 600);
    assert.equal(video.src, path);
    dispose();
  }
});

test("an unsupported file or ignored Range never feeds the full response to MSE", async t => {
  t.after(() => { delete globalThis.MediaSource; });
  globalThis.MediaSource = class {};
  const video = new EventTarget();
  let read = false;
  t.mock.method(globalThis, "fetch", async (_, options) => {
    if (options.method === "HEAD") return new Response(null, { headers: { "Content-Length": "15000000000" } });
    return { status: 200, arrayBuffer() { read = true; throw Error(); } };
  });
  assert.equal(await hasPreviewIndex(url, 600, new AbortController().signal), false);
  const dispose = attachPreview(video, url, 10, 600);
  await flush();
  assert.equal(read, false);
  assert.equal(video.src, url);
  dispose();
});

test("disposing during the index probe cancels work and cannot replace a later source", async t => {
  t.after(() => { delete globalThis.MediaSource; });
  globalThis.MediaSource = class {};
  const video = new EventTarget();
  let signal;
  t.mock.method(globalThis, "fetch", (_, options) => new Promise((_, reject) => {
    signal = options.signal;
    signal.addEventListener("abort", () => reject(new Error("aborted")));
  }));
  const dispose = attachPreview(video, url, 10, 600);
  dispose();
  video.src = "new.mp4";
  await flush();
  assert.equal(signal.aborted, true);
  assert.equal(video.src, "new.mp4");
});

test("a seek reads the target and its neighbor, reuses only an unchanged index and releases the blob", async t => {
  const requests = [], revoked = [];
  const footer = Buffer.alloc(16);
  footer.write("mfro", 4);
  footer.writeUInt32BE(128, 12);
  const entries = Array.from({ length: 12 }, (_, i) => ({ time: i * 2, offset: (i + 1) * 1000 }));
  let revision = "one";
  t.mock.method(globalThis, "fetch", async (_, options) => {
    if (options.method === "HEAD") return new Response(null, {
      headers: { "Content-Length": "100000", "Last-Modified": revision },
    });
    const range = options.headers.Range;
    requests.push(range);
    const [from, to] = range.slice(6).split("-").map(Number);
    const data = from === 99984 ? footer : Buffer.alloc(to + 1 - from);
    return new Response(data, { status: 206, headers: { "Content-Length": String(data.length) } });
  });
  class BufferStub extends EventTarget {
    appendBuffer() { this.updating = true; queueMicrotask(() => {
      this.updating = false;
      this.dispatchEvent(new Event("updateend"));
    }); }
    remove() { this.appendBuffer(); }
  }
  globalThis.MediaSource = class extends EventTarget {
    static isTypeSupported() { return true; }
    addSourceBuffer() { return new BufferStub(); }
  };
  t.after(() => { delete globalThis.MediaSource; });
  t.mock.method(URL, "createObjectURL", source => {
    queueMicrotask(() => source.dispatchEvent(new Event("sourceopen")));
    return "blob:preview";
  });
  t.mock.method(URL, "revokeObjectURL", url => revoked.push(url));
  const { attachPreview, hasPreviewIndex } = await loadLibModule("indexed-preview", [], { "./mp4-fragments": {
    readInit: init => ({ init, mime: "video/mp4" }),
    readIndex: () => entries,
    relativeFragment() {},
  } });
  for (const [version, expected] of [["one", 3], ["one", 0], ["two", 3]]) {
    revision = version;
    requests.length = 0;
    // A single-cut preview chooses its player before attaching the video.
    assert.equal(await hasPreviewIndex(url, 24, new AbortController().signal), true);
    const video = new EventTarget();
    const dispose = attachPreview(video, url, 8.1, 24);
    await flush();
    assert.equal(video.src, "blob:preview");
    assert.equal(requests.length, expected + 2);
    assert.deepEqual(requests.slice(-2), ["bytes=5000-5999", "bytes=6000-6999"]);
    video.seeking = true;
    video.currentTime = 0.2;
    video.dispatchEvent(new Event("seeking"));
    await flush();
    assert.deepEqual(requests.slice(-2), ["bytes=1000-1999", "bytes=2000-2999"]);
    dispose();
    video.dispatchEvent(new Event("error"));
    assert.equal(video.src, "blob:preview");
  }
  assert.deepEqual(revoked, ["blob:preview", "blob:preview", "blob:preview"]);
});
