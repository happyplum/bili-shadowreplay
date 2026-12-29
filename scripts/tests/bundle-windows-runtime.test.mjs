import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "bsr windows bundle-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const native = path.join(root, "src-tauri");
  const runtime = path.join(native, "windows-runtime");
  const sdk = path.join(root, "SDK");
  const hook = path.join(root, "scripts/bundle-windows-runtime.cjs");
  fs.mkdirSync(path.dirname(hook));
  fs.mkdirSync(runtime, { recursive: true });
  fs.mkdirSync(path.join(sdk, "bin"), { recursive: true });
  fs.copyFileSync(new URL("../bundle-windows-runtime.cjs", import.meta.url), hook);
  function bundle(enabled, debug = false) {
    const env = { ...process.env, FFMPEG_DIR: sdk, BSR_BUNDLE_HDIFFPATCH: enabled ? "1" : "0", TAURI_ENV_DEBUG: String(debug) };
    execFileSync(process.execPath, [hook], { cwd: native, env });
  }
  return { native, runtime, sdk, bundle };
}

test("packaging omits retired DLLs but preserves FFmpeg dependencies, including custom SDKs", (t) => {
  const { runtime, sdk, bundle } = fixture(t);
  const kept = ["avcodec-63.dll", "codec-helper.dll", "cudart64_13.dll"];
  const retired = ["onnxruntime.dll", "onnxruntime_providers_shared.dll", "sherpa-onnx-c-api.dll",
    "sherpa-onnx-cxx-api.dll", "cublas64_13.dll", "cublasLt64_13.dll", "cudart64_12.dll"];
  for (const name of [...kept, ...retired]) fs.writeFileSync(path.join(runtime, name), name);
  fs.writeFileSync(path.join(sdk, "bin/cudart64_13.dll"), "custom SDK dependency");
  bundle(false);
  assert.deepEqual(fs.readdirSync(runtime).sort(), kept);
});

test("only opted-in releases stage hpatchz and its notice, never hdiffz", (t) => {
  const { native, runtime, bundle } = fixture(t);
  const tools = path.join(native, "target/hdiffpatch");
  const helper = path.join(runtime, "hpatchz.exe");
  const notice = path.join(runtime, "licenses/HDiffPatch.txt");
  fs.mkdirSync(tools, { recursive: true });
  fs.writeFileSync(path.join(tools, "hdiffz.exe"), "generator");
  fs.writeFileSync(path.join(tools, "hpatchz.exe"), "patcher");
  fs.mkdirSync(path.join(native, "licenses"));
  fs.writeFileSync(path.join(native, "licenses/HDiffPatch.txt"), "notice");
  for (const debug of [true, false]) {
    bundle(true);
    assert.equal(fs.readFileSync(helper, "utf8"), "patcher");
    assert.equal(fs.readFileSync(notice, "utf8"), "notice");
    assert.equal(fs.existsSync(path.join(runtime, "hdiffz.exe")), false);
    bundle(debug, debug);
    assert.equal(fs.existsSync(helper), false);
    assert.equal(fs.existsSync(notice), false);
  }
});
