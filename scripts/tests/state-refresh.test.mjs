import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { loadLibModule } from "./ts-module-fixture.mjs";

const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
};

async function fixture({ delayedSubscriptions = false } = {}) {
  const timeouts = new Map();
  const intervals = new Map();
  const handlers = new Map();
  const subscriptions = [];
  const removed = [];
  const documentHandlers = new Map();
  let id = 0;
  const document = {
    visibilityState: "visible",
    addEventListener: (name, cb) => documentHandlers.set(name, cb),
    removeEventListener: (name) => documentHandlers.delete(name),
  };
  const context = vm.createContext({
    console, document,
    setTimeout: (cb) => { timeouts.set(++id, cb); return id; },
    clearTimeout: (id) => timeouts.delete(id),
    setInterval: (cb) => { intervals.set(++id, cb); return id; },
    clearInterval: (id) => intervals.delete(id),
  });
  const invoker = new vm.SyntheticModule(["listen"], function () {
    this.setExport("listen", async (name, cb) => {
      handlers.set(name, cb);
      const ready = deferred();
      subscriptions.push(ready);
      if (delayedSubscriptions) await ready.promise;
      return () => { removed.push(name); handlers.delete(name); };
    });
  }, { context });
  const source = await readFile(new URL("../../src/lib/state-refresh.ts", import.meta.url), "utf8");
  const { outputText } = ts.transpileModule(source, { compilerOptions: {
    target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext,
  } });
  const module = new vm.SourceTextModule(outputText, { context });
  await module.link(() => invoker);
  await module.evaluate();
  return {
    api: module.namespace, timeouts, intervals, handlers, subscriptions, removed,
    document, documentHandlers,
    async flushTimers() {
      const callbacks = [...timeouts.values()];
      timeouts.clear();
      callbacks.forEach((cb) => cb());
      await settle();
    },
  };
}

test("a burst of invalidations causes one snapshot", async () => {
  const f = await fixture();
  let calls = 0;
  const refresh = f.api.createStateRefresh(async () => { calls++; });
  for (let i = 0; i < 100; i++) refresh.schedule();
  assert.equal(f.timeouts.size, 1);
  await f.flushTimers();
  assert.equal(calls, 1);
});

test("changes during a request produce a trailing snapshot without overlap", async () => {
  const f = await fixture();
  const first = deferred();
  let calls = 0;
  let active = 0;
  let maxActive = 0;
  const refresh = f.api.createStateRefresh(async () => {
    calls++;
    active++;
    maxActive = Math.max(active, maxActive);
    if (calls === 1) await first.promise;
    active--;
  });
  const initial = refresh.run();
  await settle();
  refresh.schedule();
  refresh.schedule();
  const manual = refresh.run();
  assert.equal(calls, 1);
  first.resolve();
  await Promise.all([initial, manual]);
  assert.equal(calls, 2);
  assert.equal(maxActive, 1);
});

test("a failed fetch does not stop queued changes or later refreshes", async () => {
  const f = await fixture();
  const first = deferred();
  let calls = 0;
  const errors = [];
  const refresh = f.api.createStateRefresh(async () => {
    calls++;
    if (calls === 1) { await first.promise; throw new Error("offline"); }
  }, 200, (error) => errors.push(error));
  const pending = refresh.run();
  await settle();
  refresh.schedule();
  first.resolve();
  await pending;
  assert.equal(calls, 2);
  assert.equal(errors.length, 1);
  await refresh.run();
  assert.equal(calls, 3);
});

test("initial snapshot waits for every subscription", async () => {
  const f = await fixture({ delayedSubscriptions: true });
  let calls = 0;
  const refresh = f.api.createStateRefresh(async () => { calls++; });
  const stop = f.api.watchStateChanges(refresh, ["videos-changed", "tasks-changed"]);
  await settle();
  assert.equal(calls, 0);
  // Events during setup are covered by the snapshot after all subscriptions.
  f.handlers.get("videos-changed")();
  await f.flushTimers();
  assert.equal(calls, 0);
  f.subscriptions[0].resolve();
  await settle();
  assert.equal(calls, 0);
  f.subscriptions.slice(1).forEach((subscription) => subscription.resolve());
  await settle();
  assert.equal(calls, 1);
  stop();
});

test("visibility restoration and fallback repair missed events", async () => {
  const f = await fixture();
  let calls = 0;
  const refresh = f.api.createStateRefresh(async () => { calls++; });
  const stop = f.api.watchStateChanges(refresh, ["videos-changed"]);
  await settle();
  assert.equal(calls, 1);
  f.document.visibilityState = "hidden";
  f.handlers.get("videos-changed")();
  f.documentHandlers.get("visibilitychange")();
  [...f.intervals.values()][0]();
  await f.flushTimers();
  assert.equal(calls, 1);
  f.document.visibilityState = "visible";
  f.documentHandlers.get("visibilitychange")();
  await settle();
  assert.equal(calls, 2);
  [...f.intervals.values()][0]();
  await f.flushTimers();
  assert.equal(calls, 3);
  stop();
  assert.equal(f.handlers.size, 0);
  assert.equal(f.documentHandlers.size, 0);
  assert.equal(f.intervals.size, 0);
});

test("unmount during async subscription cleans up late listeners and skips fetch", async () => {
  const f = await fixture({ delayedSubscriptions: true });
  let calls = 0;
  const refresh = f.api.createStateRefresh(async () => { calls++; });
  const stop = f.api.watchStateChanges(refresh, ["videos-changed"]);
  stop();
  f.subscriptions.forEach((subscription) => subscription.resolve());
  await settle();
  assert.equal(calls, 0);
  assert.equal(f.handlers.size, 0);
  assert.equal(f.removed.length, 1);
  assert.equal(f.intervals.size, 0);
});

test("unmount discards timers and trailing refreshes while a request finishes", async () => {
  const f = await fixture();
  const first = deferred();
  let calls = 0;
  const refresh = f.api.createStateRefresh(async () => { calls++; await first.promise; });
  refresh.schedule();
  assert.equal(f.timeouts.size, 1);
  const pending = refresh.run();
  await settle();
  refresh.schedule();
  refresh.stop();
  first.resolve();
  await pending;
  await refresh.run();
  assert.equal(calls, 1);
  assert.equal(f.timeouts.size, 0);
});

function nativeEvents(listen) {
  return loadLibModule("events", [], { "@tauri-apps/api/event": { listen } });
}

test("native state and scoped progress events stop independently", async () => {
  const handlers = new Map();
  const events = await nativeEvents(async (name, callback) => {
    handlers.set(name, callback);
    return () => handlers.delete(name);
  });
  const received = [];
  const changed = await events.listen("videos-changed", ({ payload }) => received.push(payload));
  const owner = new AbortController();
  const progress = await events.listen("progress-update:task", ({ payload }) => received.push(payload.content), owner.signal);
  const finished = await events.listen("progress-finished:task", ({ payload }) => received.push(payload.success), owner.signal);
  handlers.get("videos-changed")({ payload: null });
  handlers.get("progress-update:task")({ payload: { content: "import" } });
  handlers.get("progress-finished:task")({ payload: { success: true } });
  assert.deepEqual(received, [null, "import", true]);
  owner.abort();
  assert.deepEqual([...handlers.keys()], ["videos-changed"]);
  changed();
  progress();
  finished();
  assert.equal(handlers.size, 0);
});

test("closing a dialog during native registration releases its late listener", async () => {
  const ready = deferred();
  let callback, cleanups = 0, calls = 0;
  const events = await nativeEvents(async (_, cb) => {
    callback = cb;
    await ready.promise;
    return () => cleanups++;
  });
  const owner = new AbortController();
  const subscribing = events.listen("progress-update:task", () => calls++, owner.signal);
  owner.abort();
  callback({ payload: {} });
  ready.resolve();
  await assert.rejects(subscribing, { name: "AbortError" });
  assert.equal(cleanups, 1);
  assert.equal(calls, 0);
});
