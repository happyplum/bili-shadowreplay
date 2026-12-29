import assert from "node:assert/strict";
import { test } from "node:test";
import { loadInvokerModule } from "./invoker-fixture.mjs";

async function loadInvoker(t, { getStaticPort = async () => 41234 } = {}) {
  const tauriCalls = [];
  const fetches = [];
  const encodedSegments = [];
  const encode = globalThis.encodeURIComponent;
  t.mock.method(globalThis, "encodeURIComponent", (segment) => {
    encodedSegments.push(segment);
    return encode(segment);
  });
  t.mock.method(globalThis, "fetch", async (url) => {
    fetches.push(url);
    throw new Error("static URLs must not need an HTTP request");
  });
  const invoker = await loadInvokerModule({
    invoke: async (command) => {
      tauriCalls.push(command);
      if (command === "get_static_port") return getStaticPort();
      throw new Error(`unexpected command ${command}`);
    },
  });
  return { invoker, tauriCalls, fetches, encodedSegments };
}

test("desktop static URLs ask only for the static port, once", async (t) => {
  const { invoker, tauriCalls } = await loadInvoker(t);
  assert.equal(
    await invoker.get_static_url("output", "uploads/1/cover.jpg"),
    "http://127.0.0.1:41234/output/uploads/1/cover.jpg",
  );
  assert.equal(
    await invoker.get_static_url("output", "clip.mp4"),
    "http://127.0.0.1:41234/output/clip.mp4",
  );
  assert.deepEqual(tauriCalls, ["get_static_port"]);
});

test("concurrent desktop assets and preview audio share the port lookup", async (t) => {
  const { invoker, tauriCalls } = await loadInvoker(t);
  const urls = await Promise.all([
    invoker.get_static_url("output", "clip.mp4"),
    invoker.get_preview_audio_url("clip #1.mp4", 2),
    invoker.get_static_url("output", "cover.jpg"),
  ]);
  assert.deepEqual(urls, [
    "http://127.0.0.1:41234/output/clip.mp4",
    "http://127.0.0.1:41234/preview_audio?file=clip%20%231.mp4&chunk=2",
    "http://127.0.0.1:41234/output/cover.jpg",
  ]);
  assert.deepEqual(tauriCalls, ["get_static_port"]);
});

test("a failed shared port lookup is retried on the next request", async (t) => {
  let attempts = 0;
  const { invoker, tauriCalls } = await loadInvoker(t, { getStaticPort: async () => {
    if (attempts++ === 0) throw new Error("port unavailable");
    return 41234;
  } });
  const results = await Promise.allSettled([
    invoker.get_static_url("output", "clip.mp4"),
    invoker.get_preview_audio_url("clip.mp4", 0),
  ]);
  for (const result of results) {
    assert.equal(result.status, "rejected");
    assert.match(result.reason.message, /port unavailable/);
  }
  assert.deepEqual(tauriCalls, ["get_static_port"]);
  assert.equal(await invoker.get_static_url("output", "cover.jpg"), "http://127.0.0.1:41234/output/cover.jpg");
  await invoker.get_preview_audio_url("clip.mp4", 1);
  assert.deepEqual(tauriCalls, ["get_static_port", "get_static_port"]);
});

test("each path segment is URL-encoded but the separators are kept", async (t) => {
  const { invoker } = await loadInvoker(t);
  assert.equal(
    await invoker.get_static_url("output", "直播 #1/a?b.mp4"),
    "http://127.0.0.1:41234/output/%E7%9B%B4%E6%92%AD%20%231/a%3Fb.mp4",
  );
});

test("material and project lists share output covers by path, not row ID", async (t) => {
  const { invoker, fetches, encodedSegments } = await loadInvoker(t);
  const covers = new Map();
  const shared = "直播 #1/a?b.jpg";
  const material = Object.freeze({ id: 1, cover: shared });
  const [video] = await invoker.withOutputCovers([material], covers);
  const encoded = "http://127.0.0.1:41234/output/%E7%9B%B4%E6%92%AD%20%231/a%3Fb.jpg";
  assert.equal(video.coverUrl, encoded);
  assert.equal(video.cover, shared);
  assert.equal("coverUrl" in material, false);
  const projects = await invoker.withOutputCovers([
    { id: 1, cover: "original.jpg", display_cover: "custom.jpg" },
    { id: 2, cover: "", display_cover: shared },
    { id: 3, cover: "unused.jpg", display_cover: "" },
    { id: 4, cover: "", display_cover: shared },
  ], covers);
  assert.deepEqual(Array.from(projects, row => [row.id, row.coverUrl]), [
    [1, "http://127.0.0.1:41234/output/custom.jpg"], [2, encoded], [3, ""], [4, encoded],
  ]);
  assert.deepEqual(encodedSegments, ["直播 #1", "a?b.jpg", "custom.jpg"]);
  assert.deepEqual(fetches, []);
});

test("coverless lists skip desktop port discovery and failures remain retryable", async (t) => {
  let attempts = 0;
  const { invoker, tauriCalls } = await loadInvoker(t, { getStaticPort: async () => {
    if (attempts++ === 0) throw new Error("port unavailable");
    return 41234;
  } });
  const [empty] = await invoker.withOutputCovers([{ cover: "" }]);
  assert.equal(empty.coverUrl, "");
  assert.deepEqual(tauriCalls, []);
  const rows = [{ cover: "a.jpg" }, { cover: "a.jpg" }];
  await assert.rejects(invoker.withOutputCovers(rows), /port unavailable/);
  const result = await invoker.withOutputCovers(rows);
  assert.equal(result[0].coverUrl, "http://127.0.0.1:41234/output/a.jpg");
  assert.equal(result[1].coverUrl, result[0].coverUrl);
  assert.deepEqual(tauriCalls, ["get_static_port", "get_static_port"]);
});
