import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

async function loadModule() {
  const source = await readFile(new URL("../../src/lib/task-progress.ts", import.meta.url), "utf8");
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  });
  const module = new vm.SourceTextModule(outputText, { context: vm.createContext({}) });
  await module.link(() => { throw new Error("task progress helpers must have no runtime dependencies"); });
  await module.evaluate();
  return module.namespace;
}

const stage = (fields) => ({ stage: "视频补帧", processed: 0, ...fields });

test("percent is floored, clamped, and unknown without a total", async () => {
  const { progressPercent } = await loadModule();
  assert.equal(progressPercent(stage({ processed: 12, total: 30 })), 40);
  // Never show completion before the backend reports it.
  assert.equal(progressPercent(stage({ processed: 29.9, total: 30 })), 99);
  assert.equal(progressPercent(stage({ processed: 31, total: 30 })), 100);
  assert.equal(progressPercent(stage({ processed: 12 })), null);
  assert.equal(progressPercent(stage({ processed: 12, total: 0 })), null);
  assert.equal(progressPercent(undefined), null);
});

test("remaining time divides media left by speed", async () => {
  const { remainingSeconds } = await loadModule();
  assert.equal(remainingSeconds(stage({ processed: 10, total: 30, speed: 2 })), 10);
  assert.equal(remainingSeconds(stage({ processed: 31, total: 30, speed: 2 })), 0);
  assert.equal(remainingSeconds(stage({ processed: 10, total: 30 })), null);
  assert.equal(remainingSeconds(stage({ processed: 10, speed: 2 })), null);
});

test("clock and remaining durations read naturally", async () => {
  const { formatClock, formatRemaining } = await loadModule();
  assert.equal(formatClock(75.9), "01:15");
  assert.equal(formatClock(75, true), "00:01:15");
  assert.equal(formatClock(3725), "01:02:05");
  assert.equal(formatRemaining(0.2), "1 秒");
  assert.equal(formatRemaining(59.1), "1 分钟");
  assert.equal(formatRemaining(61), "2 分钟");
  assert.equal(formatRemaining(3599), "1 小时");
  assert.equal(formatRemaining(3601), "1 小时 1 分");
  assert.equal(formatRemaining(7200), "2 小时");
});

test("only pending and processing tasks are active", async () => {
  const { isActiveTaskStatus } = await loadModule();
  for (const status of ["pending", "processing"]) assert.equal(isActiveTaskStatus(status), true);
  for (const status of ["success", "failed", "cancelled", "unconfirmed"]) assert.equal(isActiveTaskStatus(status), false);
});

test("tasks are described from their metadata", async () => {
  const { describeTask, taskTypeName } = await loadModule();
  assert.equal(describeTask({ metadata: JSON.stringify({ title: "投稿标题", upload_id: 7 }) }), "投稿标题");
  assert.equal(describeTask({ metadata: JSON.stringify({ project_id: 3, title: "集锦", range_count: 2 }) }), "集锦 · 2 个选区");
  assert.equal(describeTask({ metadata: JSON.stringify({ project_id: 3, title: "精彩集锦" }) }), "精彩集锦");
  assert.equal(describeTask({ metadata: JSON.stringify({ project_id: 3 }) }), "切片 #3");
  assert.equal(describeTask({ metadata: "not json" }), "");
  assert.equal(taskTypeName("export_project_materials"), "选区导出为素材");
  assert.equal(taskTypeName("export_project_quick_cut"), "无损导出为素材");
  assert.equal(taskTypeName("export_project"), "切片导出");
  assert.equal(taskTypeName("upload"), "投稿");
});

test("only queued task types offer cancellation", async () => {
  const { isCancellableTask } = await loadModule();
  for (const type of ["export_project", "export_project_materials", "export_project_quick_cut"]) {
    assert.equal(isCancellableTask(type), true, type);
  }
  assert.equal(isCancellableTask("upload"), false);
});
