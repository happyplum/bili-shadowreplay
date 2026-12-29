const fs = require("node:fs");
const path = require("node:path");

const native = path.resolve(__dirname, "../src-tauri");
const runtime = path.join(native, "windows-runtime");

// Tauri bundles the entire staging directory. It may still contain libraries
// copied by an older build. Keep anything supplied by the current FFmpeg SDK.
for (const name of fs.readdirSync(runtime)) {
  if (!/^(?:onnxruntime(?:_providers_shared)?|sherpa-onnx-c(?:xx)?-api|cu(?:dart|blas|blasLt)64_\d+)\.dll$/i.test(name)) continue;
  if (process.env.FFMPEG_DIR && fs.existsSync(path.join(process.env.FFMPEG_DIR, "bin", name))) continue;
  fs.unlinkSync(path.join(runtime, name));
}

const helper = path.join(runtime, "hpatchz.exe");
const notice = path.join(runtime, "licenses/HDiffPatch.txt");
if (process.env.BSR_BUNDLE_HDIFFPATCH === "1" && process.env.TAURI_ENV_DEBUG !== "true") {
  fs.mkdirSync(path.dirname(notice), { recursive: true });
  fs.copyFileSync(path.join(native, "licenses/HDiffPatch.txt"), notice);
  fs.copyFileSync(path.join(native, "target/hdiffpatch/hpatchz.exe"), helper);
} else {
  fs.rmSync(helper, { force: true });
  fs.rmSync(notice, { force: true });
}
