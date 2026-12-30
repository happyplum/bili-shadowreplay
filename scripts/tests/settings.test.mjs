import assert from "node:assert/strict";
import { before, test } from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

let bundle;
before(async () => {
  const entry = "virtual:settings-page";
  const result = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "settings-fixture", enforce: "pre",
      resolveId(id, importer) {
        if (id === entry) return `\0${id}`;
        // Keep the real main window and settings, without loading unrelated pages.
        if (importer?.endsWith("/src/App.svelte") && id.startsWith("./page/") && id !== "./page/Setting.svelte") {
          return "\0empty-page";
        }
      },
      load(id) {
        if (id === `\0${entry}`) return `
          import { mount } from "svelte";
          import App from "/src/App.svelte";
          import Settings from "/src/page/Setting.svelte";
          mount(window.mainWindow ? App : Settings, { target: document.getElementById("app") });
        `;
        if (id === "\0empty-page") return "export default function EmptyPage() {}";
      },
    }],
    build: {
      write: false, minify: false, modulePreload: false, cssCodeSplit: false,
      rollupOptions: { input: entry, output: { format: "iife", inlineDynamicImports: true } },
    },
  });
  bundle = result.output.find(file => file.type === "chunk" && file.isEntry).code;
});

const settle = () => new Promise(resolve => setImmediate(resolve));
async function page(t, {
  configError = false, mainWindow = false, saveNotify = () => {},
} = {}) {
  const dom = new JSDOM('<!doctype html><div id="app"></div>', {
    url: "http://localhost:4321/", runScripts: "outside-only",
  });
  t.after(() => dom.window.close());
  const w = dom.window;
  w.mainWindow = mainWindow;
  const commands = [];
  const config = {
    output: "./output", clip_notify: false, post_notify: true,
    mcp_enabled: false, mcp_port: 23456,
  };
  const mcpStatus = () => ({
    enabled: config.mcp_enabled, running: config.mcp_enabled, port: config.mcp_port,
    url: "http://127.0.0.1:" + config.mcp_port + "/mcp",
  });
  function command(name, args) {
    commands.push([name, { ...args }]);
    if (name === "get_config") {
      if (configError) throw new Error("config unavailable");
      // Svelte needs nested values from the WebView realm to track changes.
      return w.JSON.parse(JSON.stringify(config));
    }
    if (name === "get_tasks") return [];
    if (name === "get_mcp_server_status") return mcpStatus();
    if (name === "update_mcp_server") {
      config.mcp_enabled = args.enabled;
      if (args.port != null) config.mcp_port = args.port;
      return mcpStatus();
    }
    if (name === "update_notify") return saveNotify(args);
  }
  w.__TAURI_OS_PLUGIN_INTERNALS__ = { platform: "macos" };
  w.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
    transformCallback: () => 1,
    invoke: async (name, args) => command(name, args),
  };
  w.eval(bundle);
  await settle();
  const row = id => w.document.querySelector(`[data-setting="${id}"]`);
  return { w, commands, config, row, restoreConfig: () => { configError = false; } };
}

function editInput(w, input, value) {
  input.value = value;
  input.dispatchEvent(new w.Event("input", { bubbles: true }));
}

function settingsSidebar(w) {
  const nav = w.document.querySelector('nav[aria-label="主导航"]');
  const disclosure = () => nav.querySelector('button[aria-controls]');
  const menu = () => w.document.getElementById(disclosure().getAttribute("aria-controls"));
  const buttons = () => [...menu().querySelectorAll("button")];
  const titles = () => buttons().map(button => button.textContent.trim());
  const pageButton = title => [...nav.querySelectorAll("button")].find(button => button.textContent.trim() === title);
  const currentPage = () => nav.querySelector('[aria-current="page"]').textContent.trim();
  return { disclosure, menu, buttons, titles, pageButton, currentPage };
}

function trackSettingsScroll(w, row) {
  const scroller = row("theme").closest(".custom-scrollbar-light");
  const scrolls = [];
  w.CSS ??= { escape: id => id }; // The fixture only uses simple ids.
  w.matchMedia = () => ({ matches: true });
  scroller.scrollTo = ({ top, behavior }) => {
    assert.ok(scroller.closest(".page").classList.contains("visible"));
    scrolls.push([top, behavior]);
  };
  return scrolls;
}

test("desktop settings keep native actions and only the personal editing workflow", async t => {
  const { w, commands, row } = await page(t, { mainWindow: true });
  for (const id of ["theme", "launch-at-login", "notify-clip", "notify-post"]) {
    assert.ok(row(id), id);
  }
  for (const id of ["output-path", "log-folder"]) assert.ok(row(id).querySelector("button"));
  assert.ok(!commands.some(([name]) => name === "get_powerlive_status"));
  const sidebar = settingsSidebar(w);
  sidebar.pageButton("设置").click();
  await settle();
  assert.equal(sidebar.menu().hidden, false);
  assert.deepEqual(sidebar.titles(), ["基础设置", "MCP Server", "存储设置", "通知设置"]);
});

test("MCP status, drafts and client URLs follow the saved port", async t => {
  const { w, commands, row } = await page(t);
  const port = row("mcp-port").querySelector("input");
  assert.equal(port.value, "23456");
  editInput(w, port, "24567");
  await settle();
  row("mcp-enabled").querySelector("input").click();
  await settle();
  assert.deepEqual(commands.at(-1), ["update_mcp_server", { enabled: true }]);
  assert.equal(port.value, "24567");
  assert.match(row("mcp-url").textContent, /127\.0\.0\.1:23456/);
  row("mcp-port").querySelector("button").click();
  await settle();
  assert.deepEqual(commands.at(-1), ["update_mcp_server", { enabled: true, port: 24567 }]);
  assert.match(row("mcp-url").textContent, /127\.0\.0\.1:24567/);
});

test("material and upload notifications travel together and roll back on failure", async t => {
  let fail = false;
  const { commands, row } = await page(t, {
    saveNotify() {
      if (fail) throw new Error("disk full");
    },
  });
  const clip = row("notify-clip").querySelector("input");
  const post = row("notify-post").querySelector("input");
  clip.click();
  await settle();
  assert.deepEqual(commands.at(-1), ["update_notify", { clipNotify: true, postNotify: true }]);
  fail = true;
  post.click();
  await settle();
  assert.deepEqual(commands.at(-1), ["update_notify", { clipNotify: true, postNotify: false }]);
  assert.ok(clip.checked && post.checked);
  assert.match(row("notify-post").closest(".space-y-3").querySelector('[role="alert"]').textContent, /disk full/);
});

test("the settings disclosure reveals tappable section headings without leaving the current page", async t => {
  const { w, row } = await page(t, { mainWindow: true });
  const sidebar = settingsSidebar(w);
  assert.equal(sidebar.disclosure().getAttribute("aria-expanded"), "false");
  assert.equal(sidebar.menu().hidden, true);
  sidebar.disclosure().click();
  await settle();
  assert.equal(sidebar.disclosure().getAttribute("aria-expanded"), "true");
  assert.equal(sidebar.menu().hidden, false);
  assert.equal(sidebar.currentPage(), "素材");
  assert.equal(sidebar.menu().querySelector('[aria-current="location"]'), null);

  const anchors = [...w.document.querySelectorAll("[data-settings-section]")];
  assert.deepEqual(sidebar.titles(), anchors.map(anchor => anchor.textContent.trim()));
  const scrolls = trackSettingsScroll(w, row);
  for (const [index, button] of sidebar.buttons().entries()) {
    const top = 100 + index * 100;
    anchors[index].getBoundingClientRect = () => ({ top });
    button.click();
    await settle();
    assert.equal(sidebar.currentPage(), "设置");
    assert.deepEqual(sidebar.buttons().filter(item => item.getAttribute("aria-current") === "location"), [button]);
    assert.deepEqual(scrolls.at(-1), [top - 20, "auto"]);
  }

  sidebar.disclosure().click();
  await settle();
  assert.equal(sidebar.menu().hidden, true);
  assert.equal(sidebar.currentPage(), "设置");
  w.document.querySelector('button[aria-label="收起侧边栏"]').click();
  await settle();
  assert.equal(sidebar.disclosure(), null);
  sidebar.pageButton("素材").click();
  sidebar.pageButton("设置").click();
  await settle();
  assert.equal(sidebar.currentPage(), "设置");
  w.document.querySelector('button[aria-label="展开侧边栏"]').click();
  await settle();
  assert.equal(sidebar.menu().hidden, false);
});

test("scrolling settings follows the headings and reaches the last short section", async t => {
  const { w, row } = await page(t, { mainWindow: true });
  const sidebar = settingsSidebar(w);
  const scroller = row("theme").closest(".custom-scrollbar-light");
  const anchors = [...scroller.querySelectorAll("[data-settings-section]")];
  Object.defineProperties(scroller, {
    clientHeight: { value: 600 },
    scrollHeight: { value: anchors.length * 300 },
  });
  anchors.forEach((anchor, i) => {
    anchor.getBoundingClientRect = () => ({ top: 20 + i * 200 - scroller.scrollTop });
  });
  const reveal = w.HTMLElement.prototype.scrollIntoView = t.mock.fn();
  sidebar.pageButton("设置").click();
  await settle();
  for (const [top, index] of [[406, 2], [scroller.scrollHeight - 600, anchors.length - 1], [0, 0]]) {
    scroller.scrollTop = top;
    scroller.dispatchEvent(new w.Event("scroll"));
    await new Promise(resolve => setTimeout(resolve, 120));
    const current = sidebar.menu().querySelector('[aria-current="location"]');
    assert.equal(current, sidebar.buttons()[index]);
    assert.equal(reveal.mock.calls.at(-1).this, current);
  }
});

test("the sidebar adds the other sections after retrying a failed config read", async t => {
  const { w, restoreConfig } = await page(t, { configError: true, mainWindow: true });
  const sidebar = settingsSidebar(w);
  sidebar.pageButton("设置").click();
  await settle();
  assert.deepEqual(sidebar.titles(), ["基础设置"]);
  restoreConfig();
  const error = w.document.querySelector('[role="alert"]');
  error.parentElement.querySelector("button").click();
  await settle();
  assert.ok(sidebar.titles().includes("存储设置"));
  assert.ok(sidebar.titles().includes("通知设置"));
});

test("the command palette reveals individual settings", async t => {
  const { w, row } = await page(t, { mainWindow: true });
  const sidebar = settingsSidebar(w);
  const scrolls = trackSettingsScroll(w, row);

  for (const [query, id, top] of [
    ["存储设置 素材保存路径", "output-path", 800],
    ["通知设置 投稿完成通知", "notify-post", 500],
  ]) {
    if (!sidebar.menu().hidden) sidebar.disclosure().click();
    sidebar.pageButton("素材").click();
    w.document.querySelector('button[title^="命令面板"]').click();
    await settle();
    editInput(w, w.document.querySelector('input[role="combobox"]'), query);
    await settle();
    row(id).getBoundingClientRect = () => ({ top });
    w.document.querySelector('[role="option"]').click();
    await settle();
    assert.equal(sidebar.currentPage(), "设置");
    assert.equal(sidebar.menu().hidden, false);
    assert.equal(sidebar.menu().querySelector('[aria-current="location"]').textContent.trim(),
      id === "output-path" ? "存储设置" : "通知设置");
    assert.deepEqual(scrolls.at(-1), [top - 72, "auto"]);
  }
});
