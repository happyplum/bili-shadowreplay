import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { createManifest, mergeManifests, releaseInfo } from "../updater-manifest.mjs";
import { buildPatch, inventory } from "../delta-update.mjs";

async function fixture({
  check = async () => null,
  relaunch = async () => {},
  invoke = async (name) => assert.equal(name, "ensure_update_ready"),
} = {}) {
  const context = vm.createContext({ __APP_VERSION__: "2.24.0" });
  const writable = (initial) => {
    let value = initial;
    return { set(next) { value = next; }, get value() { return value; } };
  };
  const dependencies = {
    "svelte/store": { writable },
    "@tauri-apps/api/core": { Channel: class {}, invoke },
    "@tauri-apps/plugin-updater": { check },
    "@tauri-apps/plugin-process": { relaunch },
  };
  const source = await readFile(new URL("../../src/lib/stores/version.ts", import.meta.url), "utf8");
  const output = ts.transpileModule(source, { compilerOptions: {
    target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext,
  } }).outputText;
  const module = new vm.SourceTextModule(output, { context });
  // One module per specifier, kept referenced until evaluation finishes. Node
  // can collect an unreferenced SyntheticModule after link() and then segfault
  // in evaluate().
  const linked = new Map();
  await module.link((name) => {
    const exports = dependencies[name];
    if (!linked.has(name)) {
      linked.set(name, new vm.SyntheticModule(Object.keys(exports), function () {
        for (const [key, value] of Object.entries(exports)) this.setExport(key, value);
      }, { context }));
    }
    return linked.get(name);
  });
  await module.evaluate();
  return module.namespace;
}

test("checking and downloading each require an explicit action", async () => {
  let checks = 0;
  const f = await fixture({ check: async () => { checks++; return null; } });
  assert.equal(f.updateStatus.value.phase, "idle");
  await f.installUpdate();
  assert.equal(checks, 0);
  await f.checkForUpdates();
  assert.equal(checks, 1);
  assert.equal(f.updateStatus.value.phase, "current");
});

test("download progress is retained, installation completes before restart, and repeated clicks are ignored", async () => {
  let finish, downloads = 0, restarts = 0;
  const calls = [];
  const f = await fixture({
    check: async () => ({
      version: "2.25.0",
      rawJson: { platforms: { "windows-x86_64-cpu": { signature: "signed" } } },
      download: async (progress) => {
        downloads++;
        progress({ event: "Started", data: { contentLength: 200 } });
        progress({ event: "Progress", data: { chunkLength: 100 } });
        await new Promise((resolve) => { finish = resolve; });
        progress({ event: "Finished" });
        calls.push("verified");
      },
      install: async () => { calls.push("install"); },
    }),
    invoke: async (name) => { calls.push(name); },
    relaunch: async () => { calls.push("relaunch"); restarts++; },
  });
  await f.checkForUpdates();
  assert.equal(f.hasNewVersion.value, true);
  assert.equal(downloads, 0);
  const installing = f.installUpdate();
  assert.equal(f.updateStatus.value.phase, "downloading");
  assert.equal(f.updateStatus.value.downloaded, 100);
  assert.equal(f.updateStatus.value.total, 200);
  await f.installUpdate();
  await f.checkForUpdates();
  assert.equal(downloads, 1);
  assert.equal(restarts, 0);
  finish(); await installing;
  assert.deepEqual(calls, ["verified", "ensure_update_ready", "install", "relaunch"]);
  assert.equal(restarts, 1);
  assert.equal(f.updateStatus.value.phase, "restarting");
});

test("failed download or signature verification never restarts and can be retried", async () => {
  let downloads = 0, restarts = 0;
  const f = await fixture({
    check: async () => ({ version: "2.25.0", download: async () => {
      if (++downloads === 1) throw new Error("invalid signature");
    }, install: async () => {} }),
    relaunch: async () => { restarts++; },
  });
  await f.checkForUpdates();
  await f.installUpdate();
  assert.equal(f.updateStatus.value.phase, "error");
  assert.match(f.updateStatus.value.error, /invalid signature/);
  assert.equal(restarts, 0);
  await f.installUpdate();
  assert.equal(downloads, 2);
  assert.equal(restarts, 1);
});

test("busy tasks or an open editor defer restart without downloading the verified update twice", async () => {
  let downloads = 0, installs = 0, restarts = 0;
  let busy = true;
  const f = await fixture({
    check: async () => ({
      version: "2.25.0",
      download: async () => { downloads++; },
      install: async () => { installs++; },
    }),
    invoke: async (name) => {
      assert.equal(name, "ensure_update_ready");
      if (busy) throw "请先保存并关闭剪辑器";
    },
    relaunch: async () => { restarts++; },
  });
  await f.checkForUpdates();
  await f.installUpdate();
  assert.equal(f.updateStatus.value.phase, "blocked");
  assert.equal(f.updateStatus.value.error, "请先保存并关闭剪辑器");
  assert.deepEqual([downloads, installs, restarts], [1, 0, 0]);
  busy = false;
  await f.installUpdate();
  assert.deepEqual([downloads, installs, restarts], [1, 1, 1]);
});

test("restart retry does not install or download a second time", async () => {
  let downloads = 0, restarts = 0;
  const f = await fixture({
    check: async () => ({ version: "2.25.0", download: async () => { downloads++; }, install: async () => {} }),
    relaunch: async () => { if (++restarts === 1) throw new Error("restart failed"); },
  });
  await f.checkForUpdates();
  await f.installUpdate();
  assert.equal(f.updateStatus.value.phase, "restart-required");
  await f.checkForUpdates();
  assert.equal(f.updateStatus.value.phase, "restart-required");
  await f.installUpdate();
  assert.equal(downloads, 1);
  assert.equal(restarts, 2);
});

test("checks share a request, close old resources, clear stale notifications, and report network errors", async () => {
  let finish, checks = 0, closed = 0;
  const f = await fixture({ check: () => {
    checks++;
    return new Promise((resolve, reject) => { finish = { resolve, reject }; });
  } });
  const first = f.checkForUpdates();
  const duplicate = f.checkForUpdates();
  assert.equal(checks, 1);
  finish.resolve({ version: "2.25.0", close: async () => { closed++; } });
  await Promise.all([first, duplicate]);
  assert.equal(f.latestVersion.value, "v2.25.0");
  const second = f.checkForUpdates(); finish.reject(new Error("offline")); await second;
  assert.equal(closed, 1);
  assert.equal(f.hasNewVersion.value, false);
  assert.equal(f.latestVersion.value, "");
  assert.equal(f.updateStatus.value.phase, "check-error");
  await f.installUpdate();
  assert.equal(checks, 2);
  assert.equal(f.updateStatus.value.phase, "check-error");
});

for (const outcome of ["installed", "exiting", "full"]) {
  test(`native delta result: ${outcome}`, async () => {
    let full = 0, restarts = 0;
    const f = await fixture({
      check: async () => ({
        rid: 32, version: "2.26.0", rawJson: { platforms: { "darwin-aarch64": { deltas: [{}] } } },
        download: async (send) => {
          full++;
          send({ event: "Started", data: { contentLength: 400 } });
          send({ event: "Progress", data: { chunkLength: 400 } });
          assert.equal(f.updateStatus.value.downloaded, 400);
        },
        install: async () => {},
      }),
      invoke: async (name, options) => {
        if (name === "ensure_update_ready") return;
        const { rid, progress } = options;
        assert.equal(name, "install_delta");
        assert.equal(rid, 32);
        progress.onmessage([20, 30]);
        assert.equal(f.updateStatus.value.downloaded, 20);
        assert.equal(f.updateStatus.value.total, 30);
        progress.onmessage([30, 30]);
        assert.equal(f.updateStatus.value.phase, "installing");
        return outcome;
      },
      relaunch: async () => { restarts++; },
    });
    await f.checkForUpdates();
    await f.installUpdate();
    assert.equal(f.updateStatus.value.phase, "restarting");
    assert.equal(full, outcome === "full" ? 1 : 0);
    assert.equal(restarts, outcome === "exiting" ? 0 : 1);
  });
}

const targets = ["darwin-x86_64", "darwin-aarch64", "linux-x86_64", "windows-x86_64-cpu"];
function manifest(target) {
  const name = target.startsWith("darwin") ? "bili-shadowreplay.app.tar.gz"
    : target.startsWith("linux") ? "bili-shadowreplay_2.25.0_amd64.AppImage"
    : "bili-shadowreplay-cpu_2.25.0_x64-setup.exe";
  return createManifest({ artifacts: [`/bundle/${name}`, `/bundle/${name}.sig`],
    target, version: "2.25.0", repository: "happyplum/bili-shadowreplay", readSignature: () => "signed\n" });
}

test("desktop updater and release assets use this fork with quiet Windows installation", async () => {
  const config = JSON.parse(await readFile(new URL("../../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
  assert.deepEqual(config.plugins.updater.endpoints, [
    "https://github.com/happyplum/bili-shadowreplay/releases/latest/download/latest.json",
  ]);
  assert.equal(config.plugins.updater.windows.installMode, "quiet");
  const result = mergeManifests(targets.map(manifest));
  for (const platform of Object.values(result.platforms)) {
    assert.ok(platform.url.startsWith("https://github.com/happyplum/bili-shadowreplay/releases/download/v2.25.0/"));
  }
});

test("release manifests preserve macOS architecture suffixes and the existing Windows installer name", () => {
  const result = mergeManifests(targets.map(manifest));
  assert.match(result.platforms["darwin-x86_64"].url, /bili-shadowreplay_x64.app.tar.gz$/);
  assert.match(result.platforms["darwin-aarch64"].url, /bili-shadowreplay_aarch64.app.tar.gz$/);
  assert.match(result.platforms["windows-x86_64-cpu"].url, /-cpu_/);
  assert.deepEqual(Object.keys(result.platforms), targets);
  assert.equal(result.platforms["linux-x86_64"].signature, "signed");
});

test("incomplete, duplicate, mismatched or unsigned release manifests fail closed", () => {
  const all = targets.map(manifest);
  assert.throws(() => mergeManifests(all.slice(1)), /Missing updater target/);
  assert.throws(() => mergeManifests([...all, all[0]]), /Duplicate/);
  assert.throws(() => mergeManifests([all[0], { ...all[1], version: "2.26.0" }]), /versions do not match/);
  assert.throws(() => createManifest({ artifacts: [], target: "darwin-aarch64" }), /No signed updater/);
  assert.throws(() => mergeManifests(all.map((entry) => ({ ...entry, version: "2.25.0-rc.1" }))), /Prereleases cannot/);
});

test("release metadata isolates prereleases and rejects tag/package version mismatches", () => {
  assert.deepEqual(releaseInfo("2.25.0", "refs/tags/v2.25.0"), { tag: "v2.25.0", prerelease: false });
  assert.equal(releaseInfo("2.25.0-rc.1", "refs/tags/v2.25.0-rc.1").prerelease, true);
  assert.equal(releaseInfo("2.25.0-beta.2", "refs/heads/main").prerelease, true);
  assert.throws(() => releaseInfo("2.24.0", "refs/tags/v2.25.0-rc.1"), /does not match/);
  assert.throws(() => releaseInfo("2.24.0-rc.1", "refs/tags/v2.24.0"), /does not match/);
});

test("release tree digest matches the client and refuses links or Windows layout changes", async (t) => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "bsr-delta-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const oldRoot = path.join(dir, "before"), newRoot = path.join(dir, "after");
  await mkdir(oldRoot);
  await mkdir(path.join(newRoot, "foo"), { recursive: true });
  await writeFile(path.join(newRoot, "foo/é"), "hello");
  await writeFile(path.join(newRoot, "b"), "world");
  assert.deepEqual(inventory(newRoot), {
    hash: "5f7812fb35c9e3b58e79044b83dbb27382eef9d15571382d538d1cb60d2595d0",
    names: ["b", "foo/é"], size: 10,
  });
  assert.equal(buildPatch({ oldRoot, newRoot, target: "windows-x86_64-cpu" }), null);
  if (process.platform !== "win32") {
    await symlink(newRoot, path.join(oldRoot, "link"));
    assert.throws(() => inventory(oldRoot), /Unsupported file type/);
  }
});

test("merging release indexes preserves per-target history without reserializing signed payloads", () => {
  const all = targets.map(manifest);
  const history = [{ payload: '{"from": "2.23.0"}', signature: "old" }, { payload: '{"from":"2.24.0"}', signature: "new" }];
  all[0].platforms[targets[0]].deltas = history;
  const { platforms } = JSON.parse(JSON.stringify(mergeManifests(all)));
  assert.deepEqual(platforms[targets[0]].deltas, history);
  for (const other of targets.slice(1)) assert.equal(platforms[other].deltas, undefined);
});
