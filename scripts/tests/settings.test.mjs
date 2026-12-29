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
  llm = { provider: "openai", endpoint: "", api_key_configured: false, model: "" },
  listModels = () => [],
} = {}) {
  const dom = new JSDOM('<!doctype html><div id="app"></div>', {
    url: "http://localhost:4321/", runScripts: "outside-only",
  });
  t.after(() => dom.window.close());
  const w = dom.window;
  w.mainWindow = mainWindow;
  const commands = [];
  const config = {
    output: "./output", llm, clip_notify: false, post_notify: true,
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
    if (name === "update_llm_config") config.llm = {
      provider: args.provider, endpoint: args.endpoint ?? "", model: args.model,
      api_key_configured: args.apiKey === undefined
        ? args.provider === config.llm.provider && config.llm.api_key_configured
        : !!args.apiKey,
    };
    if (name === "list_llm_models") return listModels(args);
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

test("cloud providers have local logos and save without an endpoint or another provider's credentials", async t => {
  const original = { provider: "custom", endpoint: "https://proxy.test/v1", api_key_configured: true, model: "old-model" };
  const { w, commands, config, row } = await page(t, { llm: original });
  const providers = row("llm-provider");
  assert.equal(row("llm-endpoint").querySelector("input").value, original.endpoint);
  for (const id of ["glm", "kimi", "deepseek", "openrouter", "openai"]) {
    const radio = providers.querySelector(`input[value="${id}"]`);
    assert.equal(radio.closest("label").querySelector("img").getAttribute("src"), `/imgs/model-providers/${id}.svg`);
    const previous = config.llm;
    radio.click();
    await settle();
    assert.ok(radio.checked);
    assert.equal(config.llm, previous);
    assert.equal(row("llm-endpoint"), null);
    const key = row("llm-api-key").querySelector("input");
    const model = row("llm-model").querySelector("input");
    assert.equal(key.value, "");
    assert.equal(model.value, "");
    const status = row("llm").querySelector('[role="status"]');
    assert.match(status.textContent, /API Key、模型名称/);
    editInput(w, key, `${id}-key`);
    await settle();
    assert.match(status.textContent, /还需填写模型名称/);
    editInput(w, model, `${id}-model`);
    await settle();
    assert.doesNotMatch(status.textContent, /还需填写/);
    row("llm").querySelector("button[type=submit]").click();
    await settle();
    assert.deepEqual(commands.at(-1), ["update_llm_config", {
      provider: id, apiKey: `${id}-key`, model: `${id}-model`,
    }]);
    assert.equal(key.value, "");
    assert.match(key.placeholder, /已配置/);
    assert.match(row("llm").querySelector('[role="status"]').textContent, /已保存/);
  }
});

test("model edits omit the stored key; replacement and removal are explicit", async t => {
  const { w, commands, row } = await page(t, {
    llm: { provider: "kimi", endpoint: "", api_key_configured: true, model: "old" },
  });
  const key = row("llm-api-key").querySelector("input[type=password]");
  const save = async () => {
    await settle();
    row("llm").querySelector("button[type=submit]").click();
    await settle();
    assert.equal(key.value, "");
    return commands.at(-1);
  };
  assert.equal(key.value, "");
  assert.match(key.placeholder, /已配置/);
  editInput(w, row("llm-model").querySelector("input"), "new");
  assert.deepEqual(await save(), ["update_llm_config", { provider: "kimi", model: "new" }]);
  editInput(w, key, " replacement ");
  assert.deepEqual(await save(), ["update_llm_config", { provider: "kimi", model: "new", apiKey: "replacement" }]);
  row("llm-api-key").querySelector("input[type=checkbox]").click();
  assert.deepEqual(await save(), ["update_llm_config", { provider: "kimi", model: "new", apiKey: "" }]);
  assert.doesNotMatch(key.placeholder, /已配置/);
});

test("custom and Ollama keep editable addresses; changing a custom destination prevents key reuse", async t => {
  const { w, commands, row } = await page(t, {
    llm: { provider: "custom", endpoint: "https://proxy.test/v1", api_key_configured: true, model: "a-model" },
  });
  const endpoint = () => row("llm-endpoint").querySelector("input");
  const key = () => row("llm-api-key").querySelector("input");
  editInput(w, key(), "replacement");
  editInput(w, endpoint(), "https://new.test/v1/");
  await settle();
  assert.equal(key().value, "");
  assert.doesNotMatch(key().placeholder, /已配置/);
  [...row("llm").querySelectorAll("button")].find(button => button.textContent.trim() === "还原").click();
  await settle();
  assert.equal(endpoint().value, "https://proxy.test/v1");
  assert.equal(key().value, "");
  assert.match(key().placeholder, /已配置/);
  assert.equal(commands.some(([name]) => name === "update_llm_config"), false);

  row("llm-provider").querySelector('input[value="ollama"]').click();
  await settle();
  assert.equal(endpoint().value, "");
  assert.equal(endpoint().required, false);
  assert.equal(row("llm-api-key"), null);
  editInput(w, row("llm-model").querySelector("input"), "qwen3");
  await settle();
  row("llm").querySelector("button[type=submit]").click();
  await settle();
  assert.deepEqual(commands.at(-1), ["update_llm_config", {
    provider: "ollama", endpoint: "", model: "qwen3",
  }]);
});

test("desktop discovery works with preset endpoints and discards results from a previous provider", async t => {
  let resolveOpenAi;
  const { w, commands, row } = await page(t, {
    llm: { provider: "openai", endpoint: "", api_key_configured: true, model: "" },
    listModels: ({ provider }) => provider === "openai"
      ? new Promise(resolve => { resolveOpenAi = resolve; })
      : ["deepseek-flash"],
  });
  const discover = row("llm-model").querySelector("button");
  discover.click();
  await settle();
  assert.deepEqual(commands.at(-1), ["list_llm_models", { provider: "openai" }]);
  row("llm-provider").querySelector('input[value="deepseek"]').click();
  await settle();
  assert.equal(discover.disabled, true);
  resolveOpenAi(["gpt-4.1-mini"]);
  await settle();
  assert.equal(row("llm-model").querySelector("select"), null);
  editInput(w, row("llm-api-key").querySelector("input"), "test-deepseek-key");
  await settle();
  discover.click();
  await settle();
  assert.deepEqual(commands.at(-1), ["list_llm_models", { provider: "deepseek", apiKey: "test-deepseek-key" }]);
  const select = row("llm-model").querySelector("select");
  select.value = "deepseek-flash";
  select.dispatchEvent(new w.Event("change", { bubbles: true }));
  await settle();
  assert.equal(row("llm-model").querySelector("input").value, "deepseek-flash");
  assert.equal(commands.some(([name]) => name === "update_llm_config"), false);
});

test("desktop settings keep native actions and only the personal editing workflow", async t => {
  const { w, commands, row } = await page(t, { mainWindow: true });
  for (const id of ["theme", "launch-at-login", "notify-clip", "notify-post", "llm-model"]) {
    assert.ok(row(id), id);
  }
  assert.ok(row("llm-model").querySelector('[title="获取模型列表"]'));
  for (const id of ["output-path", "log-folder"]) assert.ok(row(id).querySelector("button"));
  assert.ok(!commands.some(([name]) => name === "get_powerlive_status"));
  const sidebar = settingsSidebar(w);
  sidebar.pageButton("设置").click();
  await settle();
  assert.equal(sidebar.menu().hidden, false);
  assert.deepEqual(sidebar.titles(), ["基础设置", "MCP Server", "存储设置", "通知设置", "AI 封面模型"]);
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
  assert.ok(sidebar.titles().includes("AI 封面模型"));
});

test("the command palette reveals individual settings", async t => {
  const { w, row } = await page(t, { mainWindow: true });
  const sidebar = settingsSidebar(w);
  const scrolls = trackSettingsScroll(w, row);

  for (const [query, id, top] of [
    ["存储设置 素材保存路径", "output-path", 800],
    ["deepseek", "llm-provider", 500],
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
      id === "output-path" ? "存储设置" : "AI 封面模型");
    assert.deepEqual(scrolls.at(-1), [top - 72, "auto"]);
  }
});
