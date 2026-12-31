import assert from "node:assert/strict";
import { before, test } from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

const settle = () => new Promise(resolve => setImmediate(resolve));

let code;
before(async () => {
  const entry = "virtual:material-list";
  const bundle = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "material-list-fixture", enforce: "pre",
      resolveId(id, importer) {
        if (id === entry) return `\0${id}`;
        if (id === "./events" && importer?.endsWith("/invoker.ts")) return "\0events";
        if (id === "lucide-svelte") return "\0icons";
        if (/\/(ImportVideoDialog|UploadEditor|UploadSourceDialog|MaterialPlaybackControls)\.svelte$/.test(id)) return "\0dialog";
      },
      load(id) {
        if (id === "\0events") return "export async function listen() { return () => {}; }";
        if (id === "\0dialog") return `
          export default function Dialog(_, props) {
            if (props.onImported) window.finishImport = props.onImported;
            if (props.onPick) {
              window.pickUpload = props.onPick;
              window.cancelPick = props.onClose;
            }
            if (props.upload) window.openedDraft = props.upload.id;
          }
        `;
        if (id === "\0icons") return { code: "export default new Proxy({}, { get: () => () => {} });", syntheticNamedExports: true };
        if (id === `\0${entry}`) return `
          import { mount } from "svelte";
          import Material from "/src/page/Material.svelte";
          import Clip from "/src/page/Clip.svelte";
          import Upload from "/src/page/Upload.svelte";
          import { requestUpload } from "/src/lib/uploads";
          import { get } from "svelte/store";
          import { commands } from "/src/lib/stores/commands";
          window.requestUpload = requestUpload;
          window.newUpload = () => get(commands).find(command => command.id === "upload:new").run();
          mount({ material: Material, project: Clip, upload: Upload }[window.page], { target: document.body });
        `;
      },
    }],
    build: { write: false, rollupOptions: { input: entry, output: { format: "iife", inlineDynamicImports: true } } },
  });
  code = bundle.output.find(file => file.type === "chunk").code;
});

async function materialPage(t, snapshot = videos => videos, page = "material") {
  const { window } = new JSDOM("<!doctype html><body></body>", {
    url: "https://bsr.example", runScripts: "outside-only", pretendToBeVisual: true,
  });
  t.after(() => window.close());
  window.page = page;
  window.__TAURI_OS_PLUGIN_INTERNALS__ = { platform: "windows" };
  window.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  const videos = ["", "shared #1.jpg", "shared #1.jpg"].map((cover, id) => Object.freeze({
    id, cover, file: `${id}.mp4`, title: `clip ${id}`,
    note: "", duration: 5, size: 100, created_at: `2026-01-0${id + 1}`,
  }));
  const list = { material: "get_all_videos", project: "get_projects", upload: "get_uploads" }[page];
  window.__TAURI_INTERNALS__ = {
    async invoke(command) {
      if (command === "get_static_port") return 7777;
      if (page === "upload" && command === "get_tasks") return [];
      if (page === "upload" && command === "get_accounts") return { accounts: [] };
      assert.equal(command, list);
      return snapshot(videos);
    },
  };
  window.eval(code);
  await settle();
  return window;
}

for (const projects of [false, true]) {
  test(`${projects ? "project" : "material"} marks only rows with a posted BV link`, async t => {
    const { document } = await materialPage(t, videos => videos.map(v => ({
      ...v, status: 1, bvid: v.id === 1 ? "BV123" : "", updated_at: v.created_at, clip_count: 1,
    })), projects ? "project" : "material");
    const badges = document.querySelectorAll('tbody a[href^="https://www.bilibili.com/video/"]');
    assert.equal(badges.length, 1);
    assert.match(badges[0].closest("tr").textContent, /clip 1/);
    assert.equal(badges[0].textContent.trim(), "已投稿");
    assert.equal(badges[0].href, "https://www.bilibili.com/video/BV123");
    assert.match(badges[0].title, /BV123/);
  });

  test(`${projects ? "project" : "material"} note saves cannot dismiss a later draft`, async t => {
    const window = await materialPage(t, videos => videos.map(v => ({
      ...v, note: "", updated_at: v.created_at, display_cover: "", duration: 5, clip_count: 1,
    })), projects ? "project" : "material");
    const { document } = window;
    const load = window.__TAURI_INTERNALS__.invoke;
    const saves = [];
    window.__TAURI_INTERNALS__.invoke = (command, args) => {
      if (!command.startsWith("update_")) return load(command);
      return new Promise(resolve => saves.push({
        command, args: { ...args }, finish: () => resolve(null),
      }));
    };
    const edit = index => document.querySelectorAll('button[title="编辑备注"]')[index].click();
    const button = label => [...document.querySelectorAll('[role="dialog"] button')]
      .find(node => node.textContent.trim() === label);
    const field = () => document.querySelector('[role="dialog"] textarea');
    const type = text => {
      field().value = text;
      field().dispatchEvent(new window.Event("input", { bubbles: true }));
    };
    edit(0);
    await settle();
    type(" old ");
    button("保存").click();
    await settle();
    button("取消").click();
    await settle();
    edit(1);
    await settle();
    type("new draft");
    saves[0].finish();
    await settle();
    assert.equal(field()?.value, "new draft");
    assert.equal(saves[0].command, projects ? "update_project_info" : "update_video_note");
    assert.deepEqual(saves[0].args, { id: 2, note: projects ? "old" : " old " });

    button("保存").click();
    const shortcut = new window.KeyboardEvent("keydown", { key: "Enter", ctrlKey: true, bubbles: true, cancelable: true });
    field().dispatchEvent(shortcut);
    assert.equal(shortcut.defaultPrevented, true);
    type("newer draft");
    await settle();
    assert.equal(saves.length, 2);
    assert.deepEqual(saves[1].args, { id: 1, note: "new draft" });
    saves[1].finish();
    await settle();
    assert.equal(field()?.value, "newer draft");
    button("保存").click();
    await settle();
    assert.deepEqual(saves[2].args, { id: 1, note: "newer draft" });
    button("取消").click();
    await settle();
    edit(1);
    await settle();
    type("newer draft");
    assert.equal(button("保存").disabled, true);
    saves[2].finish();
    await settle();
    assert.equal(field()?.value, "newer draft", "same row and text, different editing session");
    assert.equal(button("保存").disabled, false);
    field().dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", metaKey: true, bubbles: true }));
    await settle();
    saves[3].finish();
    await settle();
    assert.equal(field(), null);
  });
}

test("import completion stays loading through a queued refresh without hiding rows on background sync", async t => {
  const window = await materialPage(t);
  const requests = [];
  window.__TAURI_INTERNALS__.invoke = command => new Promise(resolve => {
    assert.equal(command, "get_all_videos");
    requests.push(resolve);
  });
  window.document.dispatchEvent(new window.Event("visibilitychange"));
  await settle();
  assert.equal(window.document.querySelectorAll("tbody tr").length, 3);
  window.finishImport();
  await settle();
  assert.equal(requests.length, 1);
  assert.match(window.document.body.textContent, /加载中/);

  requests[0]([]);
  await settle();
  assert.equal(requests.length, 2);
  assert.match(window.document.body.textContent, /加载中/);
  requests[1]([{ id: 4, file: "imported.mp4", cover: "", duration: 5, size: 100 }]);
  await settle();
  assert.doesNotMatch(window.document.body.textContent, /加载中/);
  assert.match(window.document.body.textContent, /imported\.mp4/);
});

test("material covers skip empty paths and recover on the next list refresh", async t => {
  const window = await materialPage(t);
  const covers = () => [...window.document.querySelectorAll("tbody tr")].map(row =>
    row.querySelector('img[alt="封面"]')?.getAttribute("src") ?? "");
  const shared = "http://127.0.0.1:7777/output/shared%20%231.jpg";
  assert.deepEqual(covers(), [shared, shared, ""]);
  assert.doesNotMatch(window.document.body.textContent, /直播间|录播/);

  window.document.querySelector('img[alt="封面"]').dispatchEvent(new window.Event("error"));
  await settle();
  assert.deepEqual(covers(), ["", shared, ""]);
  window.document.dispatchEvent(new window.Event("visibilitychange"));
  await settle();
  assert.deepEqual(covers(), [shared, shared, ""]);
});

test("clicking a material thumbnail plays that source in place without selecting the checkbox", async t => {
  const window = await materialPage(t);
  const media = window.HTMLMediaElement.prototype;
  const played = [];
  media.play = async function () { played.push(this.src); };
  media.pause = media.load = () => {};
  const button = window.document.querySelector('button[aria-label="封面预览「clip 1」"]');
  button.querySelector("img").click();
  await settle();
  assert.deepEqual(played, ["http://127.0.0.1:7777/output/1.mp4"]);
  assert.equal(window.localStorage.getItem("material:last-clicked-id"), "1");
  assert.equal(button.closest("tr").querySelector('input[type="checkbox"]').checked, false);
  window.document.querySelector('button[aria-label="关闭预览"]').click();
  await settle();
  assert.equal(window.document.querySelector("video"), null);
});

test("a single cut plays the original media from its in point and stops at its out point", async t => {
  const project = {
    id: 3, title: "cut", note: "", clip_count: 1, duration: 30, display_cover: "",
    timeline: JSON.stringify({ clips: [{ id: "part", material_id: 7, start: 3000, end: 3030, volume: 0.5 }] }),
  };
  const window = await materialPage(t, () => [project], "project");
  const load = window.__TAURI_INTERNALS__.invoke;
  window.__TAURI_INTERNALS__.invoke = async (command, args) => {
    if (command === "get_project") return project;
    if (command === "get_video") return { file: "recording.mp4" };
    return load(command, args);
  };
  const plays = [];
  const media = window.HTMLMediaElement.prototype;
  media.play = async function () { plays.push([this.src, this.currentTime, this.volume]); };
  media.pause = media.load = () => {};
  window.document.querySelector('button[aria-label="封面预览「cut」"]').click();
  await settle();
  assert.deepEqual(plays, [["http://127.0.0.1:7777/output/recording.mp4", 3000, 0.5]]);
  const videos = window.document.querySelectorAll("video");
  assert.equal(videos.length, 1);
  const video = videos[0];
  let pauses = 0;
  video.pause = () => pauses++;
  video.currentTime = 3030;
  video.dispatchEvent(new window.Event("timeupdate"));
  assert.equal(pauses, 1);
  assert.ok(video.currentTime >= 3029.99 && video.currentTime < 3030);
  window.document.querySelector('button[aria-label="关闭预览"]').click();
  await settle();
});

test("empty projects keep editing available but cannot start thumbnail playback", async t => {
  const window = await materialPage(t, () => [{
    id: 3, title: "empty", note: "", clip_count: 0, duration: 0, display_cover: "",
  }], "project");
  const row = window.document.querySelector("tbody tr");
  assert.equal(row.querySelector('button[aria-label="封面预览「empty」"]').disabled, true);
  assert.equal(row.querySelector('button[title="编辑切片"]').disabled, false);
});

test("upload covers share encoded paths but keep each draft's own version", async t => {
  let revision = 0;
  const window = await materialPage(t, videos => videos.map(({ id, cover }) => ({
    id, source: "material", status: "draft", cover: "unused.jpg", display_cover: cover,
    profile: JSON.stringify({ title: `draft ${id}` }), updated_at: `2026-01-0${id + 1}T00:00:0${revision}+08:00`,
  })), "upload");
  const covers = () => [...window.document.querySelectorAll("tbody tr")].map(row =>
    row.querySelector('img[alt="封面"]')?.getAttribute("src") ?? "");
  const url = (day, version) => `http://127.0.0.1:7777/output/shared%20%231.jpg?t=2026-01-0${day}T00%3A00%3A0${version}%2B08%3A00`;
  assert.deepEqual(covers(), ["", url(2, 0), url(3, 0)]);

  let encodings = 0;
  window.encodeURIComponent = value => {
    if (value === "shared #1.jpg") encodings++;
    return encodeURIComponent(value);
  };
  revision++;
  window.document.dispatchEvent(new window.Event("visibilitychange"));
  await settle();
  assert.deepEqual(covers(), ["", url(2, 1), url(3, 1)]);
  assert.equal(encodings, 1);
});

test("failed upload refreshes keep rows visible but cannot authorize stale drafts or previews", async t => {
  let id = 5;
  const window = await materialPage(t, () => [{
    id, source: "material", source_id: 3, status: "draft", source_state: "material",
    display_cover: "", profile: JSON.stringify({ title: `draft ${id}` }),
  }], "upload");
  const load = window.__TAURI_INTERNALS__.invoke;
  const alerts = [];
  const calls = [];
  window.alert = message => alerts.push(message);
  window.console.error = () => {};
  window.__TAURI_INTERNALS__.invoke = async command => {
    calls.push(command);
    if (command === "get_uploads") throw new Error("offline");
    return load(command);
  };
  window.requestUpload("material", 3);
  await settle();
  assert.equal(window.openedDraft, undefined);
  assert.match(window.document.body.textContent, /draft 5/);
  assert.match(alerts[0], /新建投稿失败/);

  window.newUpload();
  await settle();
  await window.pickUpload({ source: "project", item: { id: 7, title: "project" } });
  assert.equal(alerts.length, 2);
  assert.deepEqual(calls, ["get_uploads", "get_uploads"]);

  id = 6;
  window.__TAURI_INTERNALS__.invoke = load;
  await window.pickUpload({ source: "material", item: { id: 3 } });
  await settle();
  assert.equal(window.openedDraft, 6);
});

test("file previews do not need a successful upload list refresh", async t => {
  const window = await materialPage(t, () => [], "upload");
  const load = window.__TAURI_INTERNALS__.invoke;
  const calls = [];
  window.console.error = () => {};
  window.__TAURI_INTERNALS__.invoke = async command => {
    if (command === "get_tasks") return load(command);
    calls.push(command);
    if (command === "get_uploads") throw new Error("offline");
    return { id: 0 };
  };
  window.document.dispatchEvent(new window.Event("visibilitychange"));
  await settle();
  window.newUpload();
  await settle();
  await window.pickUpload({ source: "file", file: "recording.mp4" });
  await settle();
  assert.equal(window.openedDraft, 0);
  assert.deepEqual(calls, ["get_uploads", "preview_upload"]);
});

test("cancelled upload previews cannot reopen the editor or report stale failures", async t => {
  const window = await materialPage(t, () => [], "upload");
  const alerts = [];
  const requests = [];
  window.alert = message => alerts.push(message);
  window.__TAURI_INTERNALS__.invoke = command => new Promise((resolve, reject) => {
    assert.equal(command, "preview_upload");
    requests.push({ finish: () => resolve({ id: 0 }), reject });
  });
  async function openPicker() {
    window.newUpload();
    await settle();
  }
  const pick = () => window.pickUpload({ source: "file", file: "recording.mp4" });
  await openPicker();
  const first = pick();
  window.cancelPick();
  await settle();
  await openPicker();
  const second = pick();
  requests[0].finish();
  await first;
  await settle();
  assert.equal(window.openedDraft, undefined);
  window.cancelPick();
  requests[1].reject(new Error("cancelled preview"));
  await second;
  await settle();
  assert.deepEqual(alerts, []);

  await openPicker();
  const retry = pick();
  requests[2].finish();
  await retry;
  await settle();
  assert.equal(window.openedDraft, 0);
});

test("opening a saved upload supersedes a pending cross-page draft request", async t => {
  const window = await materialPage(t, () => [1, 2].map(id => ({
    id, source: "material", source_id: id, status: "draft", source_state: "material",
    display_cover: "", profile: JSON.stringify({ title: `draft ${id}` }),
  })), "upload");
  const load = window.__TAURI_INTERNALS__.invoke;
  let finish;
  window.__TAURI_INTERNALS__.invoke = command => command === "get_uploads"
    ? new Promise(resolve => { finish = () => resolve(load(command)); })
    : load(command);
  window.requestUpload("material", 1);
  await settle();
  window.document.querySelectorAll('button[title="编辑投稿"]')[1].click();
  await settle();
  assert.equal(window.openedDraft, 2);
  finish();
  await settle();
  assert.equal(window.openedDraft, 2);
});

test("material sorting keeps snapshot order for equal keys in both directions", async t => {
  const { document } = await materialPage(t, ([a, b, c]) => [
    { ...a, title: "Beta", created_at: "2026-01-03T00:00:00Z", duration: 2.5 },
    { ...b, title: "alpha", created_at: "2026-01-01T00:00:00Z" },
    { ...c, title: "BETA", created_at: "2026-01-03T08:00:00+08:00", duration: 2.5 },
  ]);
  const files = () => [...document.querySelectorAll("tbody tr")].map(row =>
    row.querySelector('p[title$=".mp4"]').title);
  async function sort(label) {
    [...document.querySelectorAll("button")].find(button => button.textContent.trim() === label).click();
    await settle();
    return files();
  }
  const first = ["0.mp4", "2.mp4", "1.mp4"];
  const last = ["1.mp4", "0.mp4", "2.mp4"];
  assert.deepEqual(files(), first);
  assert.deepEqual(await sort("创建时间"), last);
  assert.deepEqual(await sort("文件名"), last);
  assert.deepEqual(await sort("文件名"), first);
  assert.deepEqual(await sort("时长"), first);
  assert.deepEqual(await sort("时长"), last);
  assert.deepEqual(await sort("大小"), ["0.mp4", "1.mp4", "2.mp4"]);
  assert.deepEqual(await sort("备注"), ["0.mp4", "1.mp4", "2.mp4"]);
});

test("material select-all reflects and toggles only rows in the current search", async t => {
  const window = await materialPage(t, videos => videos.map(video => ({
    ...video, note: video.id === 1 ? "solo" : "paired",
  })));
  const search = window.document.querySelector('input[type="search"]');
  const header = () => window.document.querySelector("thead input[type=checkbox]");
  const rows = () => [...window.document.querySelectorAll("tbody input[type=checkbox]")];
  async function filter(keyword) {
    search.value = keyword;
    search.dispatchEvent(new window.Event("input", { bubbles: true }));
    await settle();
  }

  rows()[0].click();
  await settle();
  assert.equal(header().indeterminate, true);
  await filter("1.mp4");
  assert.equal(header().checked, false);
  assert.equal(header().indeterminate, false);
  header().click();
  await settle();
  assert.equal(header().checked, true);
  assert.equal(rows()[0].checked, true);

  await filter("Paired");
  assert.equal(header().indeterminate, true);
  header().click();
  await settle();
  assert.equal(header().checked, true);
  assert.equal(header().indeterminate, false);
  header().click();
  await settle();
  assert.deepEqual(rows().map(row => row.checked), [false, false]);
  await filter("");
  assert.deepEqual(rows().map(row => row.checked), [false, true, false]);
  assert.equal(header().indeterminate, true);
});

test("a library refresh drops deleted selections without losing hidden results", async t => {
  let removed = null;
  const window = await materialPage(t, videos =>
    videos.map(row => row.id === removed ? { ...row, id: row.id + 10 } : row));
  const { document } = window;
  const rows = () => [...document.querySelectorAll("tbody input[type=checkbox]")];
  const bar = () => document.querySelector('[aria-label="素材批量操作"]');
  rows()[0].click(); // ID 2
  rows()[1].click(); // ID 1
  const search = document.querySelector('input[type="search"]');
  search.value = "CLIP 1";
  search.dispatchEvent(new window.Event("input", { bubbles: true }));
  await settle();
  assert.match(bar().textContent, /已选择 2 个素材/);
  assert.match(bar().textContent, /搜索结果外的 1 个素材/);

  removed = 1;
  window.document.dispatchEvent(new window.Event("visibilitychange"));
  await settle();
  assert.deepEqual(rows().map(row => row.checked), [false]);
  assert.match(bar().textContent, /已选择 1 个素材/);

  removed = 2;
  window.document.dispatchEvent(new window.Event("visibilitychange"));
  await settle();
  assert.equal(bar(), null);
  assert.equal(rows()[0].checked, false, "a returning ID must not restore a stale selection");
});

test("an unreadable project prevents deletion of its material before any batch item is removed", async t => {
  const window = await materialPage(t);
  const { document } = window;
  const alerts = [];
  window.alert = message => alerts.push(message);
  const commands = [];
  window.__TAURI_INTERNALS__.invoke = async (command, { id }) => {
    commands.push(command);
    if (id !== 1) return [];
    throw new Error("无法读取工程");
  };
  document.querySelector("thead input[type=checkbox]").click();
  await settle();
  const remove = [...document.querySelectorAll("button")].find(button => button.textContent.includes("删除选中"));
  remove.click();
  await settle();
  assert.match(alerts[0], /无法读取工程/);
  assert.equal(document.querySelector('[role="dialog"]'), null);
  assert.ok(commands.every(command => command === "get_material_usage"));
});
