import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import { JSDOM } from "jsdom";
import { compile } from "svelte/compiler";
import { render } from "svelte/server";
import ts from "typescript";

// Render the actual shared form without running the app.
const context = vm.createContext({});
const timelineSource = await readFile(new URL("../../src/lib/project-timeline.ts", import.meta.url), "utf8");
const timeline = new vm.SourceTextModule(ts.transpileModule(timelineSource, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
}).outputText, { context });
await timeline.link(() => { throw new Error("Unexpected timeline dependency"); });
await timeline.evaluate();
const source = await readFile(new URL("../../src/lib/components/RenderSettingsFields.svelte", import.meta.url), "utf8");
async function loadComponent(generate) {
  const component = new vm.SourceTextModule(compile(source, { generate }).js.code, { context });
  await component.link(async (name) => {
    if (name === "../project-timeline") return timeline;
    const exports = await import(name);
    return new vm.SyntheticModule(Object.keys(exports), function () {
      for (const [key, value] of Object.entries(exports)) this.setExport(key, value);
    }, { context });
  });
  await component.evaluate();
  return component;
}

const component = await loadComponent("server");

function selected(html, label) {
  const select = html.match(new RegExp(`<select[^>]*aria-label="${label}"[^>]*>([\\s\\S]*?)</select>`))?.[1];
  assert.ok(select, `Missing ${label}`);
  return select.match(/<option value="([^"]*)" selected(?:="")?>/)?.[1];
}

test("the shared encoding form defaults to original resolution, HEVC, speed and 10 Mbps", () => {
  const { body } = render(component.namespace.default);
  assert.equal(selected(body, "分辨率"), "original");
  assert.equal(selected(body, "编码格式"), "hevc");
  assert.equal(selected(body, "编码偏好"), "speed");
  assert.equal(selected(body, "视频码率"), "10000");
  assert.match(body, /H\.264 \(AVC\)/);
  assert.match(body, /H\.265 \(HEVC\)/);
  assert.match(body, /画质优先/);
  assert.match(body, /速度优先/);
});

test("the shared form displays the selected canvas and keeps it through stream copy", () => {
  for (const [resolution, label] of [
    ["portrait", "竖屏 9:16（1080 × 1920）"],
    ["square", "方形 1:1（1080 × 1080）"],
  ]) {
    const value = { ...timeline.namespace.defaultRenderSettings(), resolution };
    const copy = render(component.namespace.default, { props: { value, streamCopy: true } });
    assert.equal(selected(copy.body, "分辨率"), "original");
    const { body } = render(component.namespace.default, { props: { value } });
    assert.equal(selected(body, "分辨率"), resolution);
    assert.ok(body.includes(label));
    assert.match(body, /等比缩放并补黑边/);
    assert.doesNotMatch(body, /固定横屏/);
  }
});

test("all four independent settings and non-preset saved bitrates are displayed", () => {
  const { body } = render(component.namespace.default, {
    props: { value: { codec: "h264", priority: "quality", bitrate_kbps: 15000, resolution: "original" }, disabled: true },
  });
  assert.equal(selected(body, "编码格式"), "h264");
  assert.equal(selected(body, "编码偏好"), "quality");
  assert.equal(selected(body, "视频码率"), "15000");
  assert.equal(selected(body, "分辨率"), "original");
  assert.match(body, /15 Mbps/);
  assert.match(body, /<fieldset[^>]* disabled[\s=>]/);
});

test("the column layout keeps the same defaults without stacked field spacing", () => {
  const { body } = render(component.namespace.default, { props: { layout: "columns" } });
  assert.equal(selected(body, "分辨率"), "original");
  assert.equal(selected(body, "编码格式"), "hevc");
  assert.equal(selected(body, "编码偏好"), "speed");
  assert.equal(selected(body, "视频码率"), "10000");
  assert.match(body, /<fieldset[^>]*sm:grid-cols-2/);
  assert.doesNotMatch(body, /<fieldset[^>]*space-y-3/);
});

test("stream copy locks the displayed resolution without losing the encoding choice", () => {
  const value = { codec: "h264", priority: "quality", bitrate_kbps: 16000, resolution: "2k" };
  const { body } = render(component.namespace.default, { props: { value, streamCopy: true } });
  assert.equal(selected(body, "分辨率"), "original");
  assert.match(body, /<fieldset[^>]* disabled[\s=>]/);
  assert.match(body, /保留各片段原有分辨率/);
  assert.doesNotMatch(body, /按首个素材尺寸输出/);
  assert.equal(value.resolution, "2k");

  const encoded = render(component.namespace.default, { props: { value, streamCopy: false } }).body;
  assert.equal(selected(encoded, "分辨率"), "2k");
  assert.doesNotMatch(encoded, /<fieldset[^>]* disabled[\s=>]/);
});

test("frame interpolation is an accessible opt-in hidden from generic and stream-copy forms", () => {
  const value = { ...timeline.namespace.defaultRenderSettings(), frame_interpolation: true };
  const defaults = render(component.namespace.default, { props: { showFrameInterpolation: true } }).body;
  assert.match(defaults, /<input type="checkbox" aria-label="补帧至 60 fps"(?![^>]*checked)/);
  assert.doesNotMatch(defaults, /aria-label="补帧引擎"/);
  const project = render(component.namespace.default, { props: { value, showFrameInterpolation: true } }).body;
  assert.match(project, /<input type="checkbox" aria-label="补帧至 60 fps"[^>]*checked/);
  assert.equal(selected(project, "补帧引擎"), "cpu");
  const generic = render(component.namespace.default, { props: { value } }).body;
  assert.doesNotMatch(generic, /aria-label="(?:补帧至 60 fps|补帧引擎)"/);
  const passthrough = render(component.namespace.default, { props: { value, showFrameInterpolation: true, streamCopy: true } }).body;
  assert.doesNotMatch(passthrough, /aria-label="(?:补帧至 60 fps|补帧引擎)"/);
});

test("the motion controls send edits and keep the selected engine when toggled off and on", async (t) => {
  const { window } = new JSDOM();
  const restore = ["window", "document", "navigator", "Element", "Node", "Text", "Comment", "MutationObserver"].map((key) => {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value: key === "window" ? window : window[key] });
    return () => descriptor ? Object.defineProperty(globalThis, key, descriptor) : delete globalThis[key];
  });
  t.after(() => {
    window.close();
    restore.forEach((fn) => fn());
  });
  // Node resolves Svelte's server entry by default; mount with its client entry in this DOM test.
  const { mount, flushSync, unmount } = await import(new URL("./index-client.js", import.meta.resolve("svelte")));
  const { proxy } = await import("svelte/internal/client");
  const client = await loadComponent("client");
  const value = proxy({ ...timeline.namespace.defaultRenderSettings(), frame_interpolation_engine: "amd_frc" });
  const changes = [];
  const target = window.document.body;
  const app = mount(client.namespace.default, {
    target, props: { value, showFrameInterpolation: true, onChange: () => changes.push(JSON.parse(JSON.stringify(value))) },
  });
  try {
    flushSync();
    const toggle = target.querySelector('input[type="checkbox"]');
    const engine = () => target.querySelector('select[aria-label="补帧引擎"]');
    const choose = (backend) => flushSync(() => {
      engine().value = backend;
      engine().dispatchEvent(new window.Event("change", { bubbles: true }));
    });
    assert.equal(toggle.checked, false);
    assert.equal(engine(), null);
    flushSync(() => toggle.click());
    assert.equal(engine().value, "amd_frc");
    assert.ok(target.querySelector(`[id="${engine().getAttribute("aria-describedby")}"]`));
    choose("rife_vulkan");
    assert.equal(changes.at(-1).frame_interpolation_engine, "rife_vulkan");
    flushSync(() => toggle.click());
    assert.equal(engine(), null);
    assert.equal(changes.at(-1).frame_interpolation, false);
    assert.equal(changes.at(-1).frame_interpolation_engine, "rife_vulkan");
    flushSync(() => toggle.click());
    assert.equal(engine().value, "rife_vulkan");
    choose("cpu");
    assert.equal(engine().value, "cpu");
    assert.equal(changes.at(-1).frame_interpolation, true);
    assert.equal(Object.hasOwn(changes.at(-1), "frame_interpolation_engine"), false);
  } finally {
    await unmount(app);
  }
});

test("whole recordings describe the largest original canvas without changing editor guidance", () => {
  const body = render(component.namespace.default, { props: { originalResolutionSource: "largest" } }).body;
  assert.match(body, /按像素面积最大的片段尺寸输出/);
  assert.match(body, /面积相同取首个/);
  assert.doesNotMatch(body, /按首个素材尺寸输出/);
  assert.match(render(component.namespace.default).body, /按首个素材尺寸输出/);
});

test("settings rows retain selection and let the host provide a single explanation", () => {
  const { body } = render(component.namespace.default, {
    props: {
      layout: "rows",
      showHint: false,
      value: { codec: "h264", priority: "quality", bitrate_kbps: 16000, resolution: "4k" },
    },
  });
  assert.equal(selected(body, "编码格式"), "h264");
  assert.equal(selected(body, "编码偏好"), "quality");
  assert.equal(selected(body, "视频码率"), "16000");
  assert.equal(selected(body, "分辨率"), "4k");
  assert.equal((body.match(/<label class="grid /g) ?? []).length, 4);
  assert.doesNotMatch(body, /实际效果取决于编码器/);
  assert.match(render(component.namespace.default).body, /实际效果取决于编码器/);
});
