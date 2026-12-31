import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { JSDOM } from "jsdom";
import { compile } from "svelte/compiler";
import { register } from "node:module";

// Production modules import each other without ".ts", and the compiled
// components live in a temp dir; this hook resolves both.
register("./ts-resolve-hook.mjs", import.meta.url);

// Svelte's client runtime reads `window` when it loads, so the DOM goes up
// before importing any Svelte components.
const dom = new JSDOM('<div id="toolbar"></div><div id="track"></div>', { pretendToBeVisual: true, url: "http://localhost/" });
// The desktop Tauri bridge, including local task events.
dom.window.__TAURI_INTERNALS__ = {
  transformCallback: () => 1,
  invoke: async (name) => name === "get_tasks" ? [{ id: "t1", status: "pending" }, { id: "q", status: "pending" }] : 1,
};
dom.window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
for (const key of ["window", "document", "navigator", "localStorage", "location", "Element", "Node", "Text", "Comment", "HTMLElement", "HTMLMediaElement", "HTMLVideoElement", "HTMLCanvasElement", "MutationObserver", "getComputedStyle", "requestAnimationFrame", "cancelAnimationFrame"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: key === "window" ? dom.window : dom.window[key] });
}
// Give the 60-second timeline a scale of 10 px/s. jsdom has no layout.
dom.window.HTMLCanvasElement.prototype.getContext = () => null;
globalThis.ResizeObserver = class {
  observe(element) {
    if (element.classList.contains("viewport")) Object.defineProperty(element, "clientWidth", { value: 648 });
  }
  unobserve() {}
  disconnect() {}
};

// Compile the real components to real ES modules on disk, so every import is a
// real Node module with live bindings (no vm, no export snapshots).
const out = mkdtempSync(join(tmpdir(), "inout-dom-"));
const componentDir = new URL("../../src/lib/components/project/", import.meta.url);
const iconNames = new Set();
const compiled = [];
for (const [from, to] of [
  ["src/lib/components/project/ProjectRangeExport.svelte", "ProjectRangeExport.js"],
  ["src/lib/components/project/ProjectTimeline.svelte", "ProjectTimeline.js"],
]) {
  const source = (await readFile(new URL(`../../${from}`, import.meta.url), "utf8")).replace(/import \{([^}]+)\} from "lucide-svelte";/g, (_m, names) => {
    for (const name of names.split(",").map((s) => s.trim())) iconNames.add(name);
    return `import { ${names.trim()} } from "./icons.js";`;
  });
  const js = compile(source, { generate: "client" }).js.code;
  // Point relative imports at the real sources, as absolute file URLs; the
  // icon stub stays beside the compiled output.
  const relocated = js.replace(/from (["'])(\.\.?\/[^"']+)\1/g, (_m, quote, spec) => spec === "./icons.js" ? _m : `from ${quote}${new URL(spec, componentDir).href}${quote}`);
  compiled.push([to, relocated]);
}
// Icons carry no behaviour and the icon set does not load under Node: a plain
// module exporting each icon as a component function that renders nothing.
await writeFile(join(out, "icons.js"), `${[...iconNames].map((n) => `export const ${n} = () => null;`).join("\n")}\n`);
for (const [to, js] of compiled) await writeFile(join(out, to), js);

test("the clip and ruler precede audio and only decoded source time gets a waveform", async (t) => {
  const { mount, flushSync, unmount } = await import(new URL("./index-client.js", import.meta.resolve("svelte")));
  const { proxy } = await import("svelte/internal/client");
  const { default: Track } = await import(`file://${join(out, "ProjectTimeline.js").replace(/\\/g, "/")}`);
  const state = proxy({ data: undefined });
  const host = document.getElementById("track");
  let drawn = 0;
  t.mock.method(HTMLCanvasElement.prototype, "getContext", () => ({
    clearRect() { drawn = 0; },
    fillRect() { drawn++; },
  }));
  const track = mount(Track, {
    target: host,
    props: {
      timeline: { clips: [{ id: "a", material_id: 7, start: 10, end: 70 }] },
      materials: new Map([[7, { name: "A", duration: 70 }]]),
      get peaks() { return new Map([[7, state.data]]); },
      frameRate: 0, previewRange: null, time: 0, zoom: 1, selectedClipIds: [],
    },
  });
  try {
    flushSync();
    const canvas = host.querySelector("[data-kind=clips] canvas");
    assert.ok(canvas && host.querySelector(".ruler .tick"));
    assert.equal(drawn, 0);
    flushSync(() => { state.data = { rate: 1, peaks: Array(40).fill(100) }; });
    assert.equal(drawn, canvas.width / 2);
    flushSync(() => { state.data = { rate: 1, peaks: Array(70).fill(100) }; });
    assert.equal(drawn, canvas.width);
  } finally {
    await unmount(track);
  }
});

test("the one in point and out point land on the timeline as marks and export as one window", async () => {
  const window = dom.window;
  const { mount, flushSync, unmount } = await import(new URL("./index-client.js", import.meta.resolve("svelte")));
  const { proxy } = await import("svelte/internal/client");
  const { default: Toolbar } = await import(`file://${join(out, "ProjectRangeExport.js").replace(/\\/g, "/")}`);
  const { default: Track } = await import(`file://${join(out, "ProjectTimeline.js").replace(/\\/g, "/")}`);
  const { emptyTimeline } = await import("../../src/lib/project-timeline.ts");

  const duration = 60;
  const state = proxy({ time: 0, inPoint: null, outPoint: null });
  const submitted = [];
  const timeline = { ...JSON.parse(JSON.stringify(emptyTimeline())), clips: [{ id: "c1", material_id: 1, start: 0, end: duration }] };
  const materials = new Map([[1, { id: 1, name: "A", coverUrl: "", url: "", file: "a.mp4", duration }]]);
  let toolbar, track;
  try {
    toolbar = mount(Toolbar, {
      target: window.document.getElementById("toolbar"),
      props: {
        get time() { return state.time; },
        duration,
        enabled: true,
        get inPoint() { return state.inPoint; },
        set inPoint(value) { state.inPoint = value; },
        get outPoint() { return state.outPoint; },
        set outPoint(value) { state.outPoint = value; },
        onOpenExport() {},
        onSubmit: async (_eventId, ranges, interpolate) => {
          submitted.push({ ranges: JSON.parse(JSON.stringify(ranges)), interpolate });
          return { id: "t1", status: "pending" };
        },
      },
    });
    track = mount(Track, {
      target: window.document.getElementById("track"),
      props: {
        timeline, materials, peaks: new Map(), frameRate: 30, previewRange: null,
        get time() { return state.time; },
        zoom: 1,
        get inPoint() { return state.inPoint; },
        get outPoint() { return state.outPoint; },
        selectedClipIds: [],
        onSeek: (time) => (state.time = time),
        onJump: (time) => (state.time = time),
        get onMoveMarks() { return toolbar.canMoveMarks() ? toolbar.setMarks : undefined; },
        onGesture() {}, onCommit() {}, onSelectClips() {}, onDropMaterial() {}, onZoom() {},
      },
    });
    flushSync();
    const doc = window.document;
    const button = (label) => [...doc.querySelectorAll("[data-project-range-export] button")].find((b) => b.textContent.includes(label));
    const exportButton = () => button("导出为素材");
    // The timeline publishes its pixel scale as `--pps` on .content; each mark's
    // `left` is its time times that scale. Compare as times, so sub-pixel
    // formatting cannot matter.
    const pps = () => Number.parseFloat(doc.querySelector(".content").style.getPropertyValue("--pps"));
    const near = (value) => Math.round(value * 1e6) / 1e6;
    const marks = () => {
      const read = (el) => Number.parseFloat(el.style.left) / pps();
      return {
        in: [...doc.querySelectorAll("[data-in-mark]")].map((el) => near(read(el))),
        out: [...doc.querySelectorAll("[data-out-mark]")].map((el) => near(read(el))),
        span: [...doc.querySelectorAll("[data-range-span]")].map((el) => [near(read(el)), near(Number.parseFloat(el.style.width) / pps())]),
      };
    };

    // A mark click jumps exactly. The quick button then removes only that end.
    state.time = 20;
    flushSync(() => button("快速打点").click());
    state.time = 5;
    flushSync(() => button("快速打点").click());
    flushSync(() => doc.querySelector("[data-out-mark]").click());
    assert.equal(state.time, 20);
    flushSync(() => button("快速打点").click());
    assert.deepEqual(marks(), { in: [5], out: [], span: [] });
    flushSync(() => doc.querySelector('[aria-label="清除入点和出点"]').click());
    assert.deepEqual(marks(), { in: [], out: [], span: [] });

    // SC1: mark in at 5 s, move, mark out at 20 s.
    state.time = 5;
    flushSync(() => button("入点").click());
    state.time = 20;
    flushSync(() => button("出点").click());
    assert.deepEqual([state.inPoint, state.outPoint], [5, 20]);
    assert.deepEqual(marks(), { in: [5], out: [20], span: [[5, 15]] });
    state.time = 20;
    flushSync();
    assert.equal(exportButton().disabled, false);
    assert.match(button("入点").textContent, /0:0?5\.00/);

    // Scrubbing just beside the mark is precise. A drag on the mark preserves
    // the grab offset, previews before release, and doesn't change the clips.
    const pointer = (target, type, clientX) => flushSync(() => {
      target.dispatchEvent(new window.MouseEvent(type, { clientX, bubbles: true }));
    });
    assert.equal(pps(), 10);
    pointer(doc.querySelector(".ruler"), "pointerdown", 52);
    pointer(window, "pointerup", 52);
    assert.equal(state.time, 5.2);
    pointer(doc.querySelector("[data-in-mark]"), "pointerdown", 52);
    assert.equal(state.time, 5);
    pointer(window, "pointermove", 82);
    assert.deepEqual(marks(), { in: [8], out: [20], span: [[8, 12]] });
    assert.equal(state.inPoint, 5);
    pointer(window, "pointercancel", 82);
    assert.deepEqual(marks(), { in: [5], out: [20], span: [[5, 15]] });
    pointer(doc.querySelector("[data-out-mark]"), "pointerdown", 200);
    pointer(window, "pointermove", 30);
    pointer(window, "pointerup", 30);
    assert.deepEqual([state.inPoint, state.outPoint, state.time], [3, 5, 3]);
    // Grabbing three pixels left of the line must still allow reaching zero.
    pointer(doc.querySelector("[data-in-mark]"), "pointerdown", 27);
    pointer(window, "pointermove", -15);
    pointer(window, "pointerup", -15);
    assert.deepEqual([state.inPoint, state.outPoint, state.time], [0, 5, 0]);
    assert.equal(timeline.clips[0].end, duration);

    // SC2: re-marking replaces the earlier point; one mark each, never two.
    state.time = 8;
    flushSync(() => button("入点").click());
    state.time = 30;
    flushSync(() => button("出点").click());
    assert.deepEqual(marks(), { in: [8], out: [30], span: [[8, 22]] });

    // An out point before the in point is kept on the track, reported, and blocks export.
    state.time = 3;
    flushSync(() => button("出点").click());
    assert.deepEqual(marks(), { in: [8], out: [3], span: [] });
    state.time = 3;
    flushSync();
    assert.equal(exportButton().disabled, true);
    assert.match(doc.querySelector(".range-error").textContent, /出点必须晚于入点/);

    // Clicking a mark seeks the playhead to it.
    flushSync(() => doc.querySelector("[data-in-mark]").click());
    assert.equal(state.time, 8);

    // Back to a valid window, then export: exactly that window is submitted.
    state.time = 30;
    flushSync(() => button("出点").click());
    flushSync(() => exportButton().click());
    assert.deepEqual(submitted, []);
    assert.equal(button("快速打点").disabled, true);
    const dialog = doc.querySelector('[role="dialog"]');
    const choice = (label) => [...dialog.querySelectorAll("button")].find((b) => b.textContent.includes(label));
    assert.equal(choice("无损导出").disabled, false);
    flushSync(() => choice("补帧导出").click());
    await new Promise((resolve) => setImmediate(resolve));
    flushSync();
    assert.deepEqual(submitted, [{ ranges: [{ start: 8, end: 30 }], interpolate: true }]);
    // While the export runs, marking and exporting are locked.
    assert.equal(button("入点").disabled, true);
    assert.equal(button("出点").disabled, true);
    assert.equal(button("快速打点").disabled, true);
    assert.equal(doc.querySelector("[data-in-mark]").classList.contains("movable"), false);
    assert.match(doc.querySelector(".range-result").textContent, /正在导出/);
    state.time = 12;
    flushSync(() => button("入点").click());
    assert.equal(state.inPoint, 8);
    assert.deepEqual(marks(), { in: [8], out: [30], span: [[8, 22]] });
  } finally {
    await unmount(toolbar).catch(() => {});
    await unmount(track).catch(() => {});
  }
});

test("quick cut creates an editable project even if the lossless export is blocked", async () => {
  const window = dom.window;
  const { mount, flushSync, unmount } = await import(new URL("./index-client.js", import.meta.resolve("svelte")));
  const { proxy } = await import("svelte/internal/client");
  const { default: Toolbar } = await import(`file://${join(out, "ProjectRangeExport.js").replace(/\\/g, "/")}`);
  const host = window.document.createElement("div");
  window.document.body.append(host);
  const state = proxy({ time: 0, inPoint: null, outPoint: null, blocked: null });
  const quickCuts = [], exports = [];
  const toolbar = mount(Toolbar, {
    target: host,
    props: {
      get time() { return state.time; },
      duration: 60,
      enabled: true,
      get inPoint() { return state.inPoint; },
      set inPoint(value) { state.inPoint = value; },
      get outPoint() { return state.outPoint; },
      set outPoint(value) { state.outPoint = value; },
      get losslessBlocked() { return state.blocked; },
      onOpenExport() {},
      onSubmit: async () => { exports.push("render"); },
      onSubmitLossless: async () => { exports.push("copy"); },
      onCreateCut: async (range) => { quickCuts.push(JSON.parse(JSON.stringify(range))); return { id: 42 }; },
    },
  });
  try {
    flushSync();
    const byText = (label) => [...host.querySelectorAll("button")].find((b) => b.textContent.includes(label));
    const quick = () => byText("快速切片");
    const exportBtn = () => byText("导出为素材");
    // Nothing marked: both disabled.
    assert.equal(quick().disabled, true);
    state.time = 5;
    flushSync(() => byText("入点").click());
    state.time = 20;
    flushSync(() => byText("出点").click());
    // A plain window: both routes open, and the quick cut is the primary one.
    assert.equal(quick().disabled, false);
    assert.equal(exportBtn().disabled, false);
    state.blocked = "选区跨越多个片段，无法无损拼接。";
    flushSync();
    assert.equal(quick().disabled, false);
    flushSync(() => exportBtn().click());
    assert.equal(byText("无损导出").disabled, true);
    assert.equal(byText("补帧导出").disabled, false);
    assert.equal(byText("普通导出").disabled, false);
    flushSync(() => host.querySelector('[aria-label="关闭导出方式"]').click());
    assert.deepEqual([state.inPoint, state.outPoint], [5, 20]);
    flushSync(() => quick().click());
    await new Promise((resolve) => setImmediate(resolve));
    flushSync();
    assert.deepEqual(quickCuts, [{ start: 5, end: 20 }]);
    assert.deepEqual(exports, []);
    assert.equal(byText("查看任务"), undefined);
    assert.ok(byText("打开切片"));
    assert.deepEqual([state.inPoint, state.outPoint], [null, null]);
    assert.equal(byText("入点").disabled, false);
  } finally {
    await unmount(toolbar).catch(() => {});
    host.remove();
    rmSync(out, { recursive: true, force: true });
  }
});
