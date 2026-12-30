import { chromium, expect, test as base, type Browser, type Page } from "@playwright/test";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdirSync, mkdtempSync } from "node:fs";
import { createServer, type AddressInfo } from "node:net";
import { join, resolve } from "node:path";
import { makeMedia } from "./media";
import { startPlatform } from "./platform";

type Desktop = {
  page: Page;
  media: string;
  dir: string;
  submission: Awaited<ReturnType<typeof startPlatform>>["submission"];
  editorWindow(route: "materials" | "project"): Promise<Page>;
  invoke<T>(command: string, args?: object): Promise<T>;
};

async function freePort() {
  const socket = createServer().listen(0, "127.0.0.1");
  await once(socket, "listening");
  const { port } = socket.address() as AddressInfo;
  await new Promise<void>((resolve) => socket.close(() => resolve()));
  return port;
}

async function webview(browser: Browser, route: "main" | "materials" | "project") {
  // A Tauri-created webview is another target, not a window.open() popup.
  const find = () => browser.contexts().flatMap((context) => context.pages()).find((page) => {
    if (!page.url()) return false;
    const url = new URL(page.url());
    return url.host === "tauri.localhost" && (route === "main" ? !url.search : url.searchParams.has(route));
  });
  await expect.poll(() => !!find(), { message: "Wait for the desktop webview" }).toBe(true);
  return find()!;
}

export { expect };
export const test = base.extend<{ bsr: Desktop }>({
  page: async ({ bsr }, use) => use(bsr.page),
  bsr: async ({}, use, info) => {
    // Do not fall back to the ordinary build, which has access to real accounts.
    const binary = process.env.BSR_E2E_BINARY;
    if (!binary) throw new Error("Set BSR_E2E_BINARY to the Windows executable built with --features e2e,custom-protocol");
    const root = resolve(".tmp");
    mkdirSync(root, { recursive: true });
    const dir = mkdtempSync(join(root, "desktop-e2e-"));
    const media = makeMedia(dir);
    const platform = await startPlatform(media);
    const port = await freePort();
    const child = spawn(resolve(binary), [], {
      cwd: dir,
      windowsHide: true,
      env: {
        ...process.env,
        BSR_E2E_DIR: dir,
        BSR_E2E_PORT: String(platform.port),
        WEBVIEW2_USER_DATA_FOLDER: join(dir, "webview"),
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-address=127.0.0.1 --remote-debugging-port=${port}`,
        NO_PROXY: "127.0.0.1,localhost",
        HTTP_PROXY: "http://127.0.0.1:1",
        HTTPS_PROXY: "http://127.0.0.1:1",
      },
    });
    let log = `Desktop fixture: ${dir}\n`;
    child.stdout.on("data", (data) => { log += data; });
    child.stderr.on("data", (data) => { log += data; });
    let browser: Browser | undefined;
    try {
      await once(child, "spawn");
      const endpoint = `http://127.0.0.1:${port}`;
      await expect.poll(async () => {
        if (child.exitCode !== null) throw new Error(`Desktop exited (${child.exitCode}): ${log}`);
        return fetch(`${endpoint}/json/version`).then((r) => r.ok, () => false);
      }, { timeout: 30_000, message: "Wait for WebView2 CDP" }).toBe(true);
      browser = await chromium.connectOverCDP(endpoint);
      const page = await webview(browser, "main");
      await expect(page.getByRole("navigation", { name: "主导航" })).toBeVisible();
      async function invoke<T>(command: string, args: object = {}): Promise<T> {
        return page.evaluate(({ command, args }) => {
          const desktop = window as unknown as {
            __TAURI_INTERNALS__: { invoke(command: string, args: object): Promise<T> };
          };
          return desktop.__TAURI_INTERNALS__.invoke(command, args);
        }, { command, args });
      }
      const config = await invoke<{ output: string }>("get_config");
      expect(resolve(config.output), "isolated desktop output").toBe(join(dir, "output"));
      expect(await invoke("get_uploads")).toEqual([]);
      await use({ page, dir, media, invoke, submission: platform.submission, editorWindow: route => webview(browser!, route) });
    } finally {
      if (info.status !== info.expectedStatus) {
        await info.attach("desktop.log", { body: log, contentType: "text/plain" });
        for (const page of browser?.contexts().flatMap((context) => context.pages()) ?? []) {
          const png = await page.screenshot({ timeout: 3000 }).catch(() => null);
          if (png) await info.attach("desktop.png", { body: png, contentType: "image/png" });
        }
      }
      await browser?.close().catch(() => {});
      if (child.pid && child.exitCode === null && child.signalCode === null) {
        const exited = once(child, "exit");
        child.kill();
        await exited;
      }
      platform.close();
    }
  },
});
