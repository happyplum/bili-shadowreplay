import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const component = await readFile(new URL("../../src/lib/components/project/ProjectRangeExport.svelte", import.meta.url), "utf8");
const script = component.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
const parsed = ts.createSourceFile("ProjectRangeExport.ts", script, ts.ScriptTarget.Latest, true);
const names = ["markIn", "markOut", "quickMark", "setMarks", "submit", "currentPosition"];
const handlers = parsed.statements.filter((node) => ts.isFunctionDeclaration(node) && names.includes(node.name?.text));
assert.equal(handlers.length, names.length);
const code = ts.transpileModule(handlers.map((node) => node.getText(parsed)).join("\n").replace(/^export /gm, ""), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
}).outputText;
const plain = (value) => JSON.parse(JSON.stringify(value));

// Check all three shortcuts in the editor's unmodified keymap.
const editor = await readFile(new URL("../../src/lib/components/project/ProjectEditor.svelte", import.meta.url), "utf8");
const keymap = editor.match(/const handled = event\.shiftKey \? \{[^}]*\}\[event\.code\] : \{([^}]*)/)[1];
const binding = (code) => keymap.match(new RegExp(`${code}: \\(\\) => (\\w+)\\?*\\.(\\w+)\\(\\)`));
assert.deepEqual(binding("KeyM").slice(1), ["rangeExport", "quickMark"]);
assert.deepEqual(binding("BracketLeft").slice(1), ["rangeExport", "markIn"]);
assert.deepEqual(binding("BracketRight").slice(1), ["rangeExport", "markOut"]);

function marks({ duration = 60 } = {}) {
  const submitted = [];
  const state = {
    time: 0,
    duration,
    enabled: true,
    inPoint: null,
    outPoint: null,
    preparing: false,
    taskId: null,
    createdId: null,
    choosingExport: false,
    error: "",
    result: "",
    destroyed: false,
    $state: (value) => ({ value }),
    formatTimecode: () => "tc",
    generateEventId: () => "evt",
    onSubmit: async (eventId, ranges) => { submitted.push(plain(ranges)); return { id: "task-1" }; },
  };
  const context = vm.createContext(state);
  vm.runInContext(`
    Object.defineProperty(this, "canMark", { get() { return this.enabled && !this.choosingExport && !this.busy; } });
    Object.defineProperty(this, "range", { get() {
      if (this.inPoint === null || this.outPoint === null) return null;
      if (this.outPoint <= this.inPoint || this.outPoint > this.duration) return null;
      return { start: this.inPoint, end: this.outPoint };
    } });
    Object.defineProperty(this, "canExport", { get() { return this.enabled && !(this.preparing || this.taskId !== null) && this.range !== null; } });
    Object.defineProperty(this, "busy", { get() { return this.preparing || this.taskId !== null; } });
  `, context);
  vm.runInContext(code, context);
  return { state, submitted, seek: (t) => (state.time = t) };
}

test("marking an in point and an out point submits exactly that one window", async () => {
  const m = marks();
  m.seek(5.5);
  m.state.markIn();
  m.seek(12);
  m.state.markOut();
  assert.deepEqual([m.state.inPoint, m.state.outPoint], [5.5, 12]);
  await m.state.submit("normal");
  assert.deepEqual(m.submitted, [[{ start: 5.5, end: 12 }]]);
  assert.equal(m.state.taskId, "task-1");
});

test("re-marking replaces the earlier point instead of accumulating windows", async () => {
  const m = marks();
  m.seek(5);
  m.state.markIn();
  m.seek(9);
  m.state.markIn();
  assert.equal(m.state.inPoint, 9);
  m.seek(20);
  m.state.markOut();
  m.seek(30);
  m.state.markOut();
  assert.equal(m.state.outPoint, 30);
  await m.state.submit("normal");
  assert.deepEqual(m.submitted, [[{ start: 9, end: 30 }]]);
});

test("an out point at or before the in point is kept and reported, and nothing is submitted", async () => {
  const m = marks();
  m.seek(10);
  m.state.markIn();
  m.seek(4);
  m.state.markOut();
  assert.deepEqual([m.state.inPoint, m.state.outPoint], [10, 4]);
  assert.match(m.state.error, /出点必须晚于入点/);
  await m.state.submit("normal");
  assert.deepEqual(m.submitted, []);
  // Re-marking the in point earlier makes the same pair valid, with the out point untouched.
  m.seek(1);
  m.state.markIn();
  assert.equal(m.state.error, "");
  await m.state.submit("normal");
  assert.deepEqual(m.submitted, [[{ start: 1, end: 4 }]]);
});

test("an out point marked past the project end clamps to the end and exports to it", async () => {
  const m = marks({ duration: 60 });
  m.seek(10);
  m.state.markIn();
  m.seek(61);
  m.state.markOut();
  assert.equal(m.state.outPoint, 60);
  assert.equal(m.state.error, "");
  await m.state.submit("normal");
  assert.deepEqual(m.submitted, [[{ start: 10, end: 60 }]]);
});

test("a mark left past the end by a shortened project is kept but blocks export", async () => {
  const m = marks({ duration: 60 });
  m.seek(50);
  m.state.markIn();
  m.seek(58);
  m.state.markOut();
  // Trimmed away elsewhere in the editor: the marks stay where they were set.
  m.state.duration = 40;
  await m.state.submit("normal");
  assert.deepEqual(m.submitted, []);
  assert.deepEqual([m.state.inPoint, m.state.outPoint], [50, 58]);
});

test("quick marking orders either direction, adjusts the nearer end and cancels only the hit", async () => {
  const m = marks();
  const mark = (time, start, end) => {
    m.seek(time);
    m.state.quickMark();
    assert.deepEqual([m.state.inPoint, m.state.outPoint], [start, end]);
  };
  mark(10, 10, null);
  mark(5, 5, 10);
  mark(2, 2, 10);
  mark(16, 2, 16);
  mark(4, 4, 16);
  mark(15, 4, 15);
  mark(9.5, 4, 9.5); // halfway moves the out point
  mark(4, null, 9.5);
  mark(12, 9.5, 12);
  mark(12, 9.5, null);
  mark(9.5, null, null);
  mark(0.1, 0.1, null);
  mark(0.2, 0.1, 0.2);
  mark(0.15, 0.1, 0.15); // decimal midpoint despite floating-point roundoff
  mark(0.1, null, 0.15);
  mark(0.15, null, null);
  mark(60, null, 60);
  mark(0, 0, 60);
  mark(60, 0, null);
  mark(1 / 60, 0, 1 / 60);
  await m.state.submit("normal");
  assert.deepEqual(m.submitted, [[{ start: 0, end: 1 / 60 }]]);
  mark(0, 0, 1 / 60); // locked during export
});
