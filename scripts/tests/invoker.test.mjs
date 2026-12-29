import assert from "node:assert/strict";
import { test } from "node:test";
import { loadInvokerModule } from "./invoker-fixture.mjs";

test("desktop account avatars use native HTTP only for valid addresses", async (t) => {
  const requests = [];
  t.mock.method(globalThis, "fetch", assert.fail);
  const { platformImageSrc } = await loadInvokerModule({
    nativeFetch: async (url) => {
      requests.push(url);
      return new Response(new Blob(["image"]));
    },
  });
  for (const invalid of ["not a URL", "file:///avatar", "https://u:p@cdn.example/cover"]) {
    assert.equal(await platformImageSrc(invalid), "");
  }
  for (const source of ["https://cdn.example/avatar.jpg", "//cdn.example/avatar.jpg"]) {
    const src = await platformImageSrc(source);
    assert.match(src, /^blob:/);
    URL.revokeObjectURL(src);
  }
  assert.deepEqual(requests, ["https://cdn.example/avatar.jpg", "https://cdn.example/avatar.jpg"]);
});

test("opening a material or project uses the native window commands", async (t) => {
  t.mock.method(globalThis, "fetch", assert.fail);
  const calls = [];
  const { invoke } = await loadInvokerModule({
    invoke: async (command, args) => calls.push({ command, args }),
  });
  await invoke("open_clip", { videoId: 42 });
  await invoke("open_project", { projectId: 17 });
  assert.deepEqual(calls, [
    { command: "open_clip", args: { videoId: 42 } },
    { command: "open_project", args: { projectId: 17 } },
  ]);
});
