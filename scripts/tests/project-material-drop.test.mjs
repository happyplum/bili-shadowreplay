import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { insertClips } from "../../src/lib/project-timeline.ts";

async function handlers(path, names) {
  const source = await readFile(new URL(path, import.meta.url), "utf8");
  const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
  const parsed = ts.createSourceFile(path, script, ts.ScriptTarget.Latest, true);
  const functions = parsed.statements.filter((node) => ts.isFunctionDeclaration(node) && names.includes(node.name?.text));
  assert.equal(functions.length, names.length);
  return ts.transpileModule(functions.map((node) => node.getText(parsed)).join("\n"), {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText;
}

// Exercise the drop and add handlers against the actual clip model.
const editorCode = await handlers("../../src/lib/components/project/ProjectEditor.svelte", ["addMaterial"]);
const timelineCode = await handlers("../../src/lib/components/project/ProjectTimeline.svelte", [
  "insertionIndex", "dragOver", "drop",
]);

function editor() {
  const selections = [];
  const state = {
    doc: { destroyed: false },
    timeline: { clips: [{ id: "base", material_id: 1, start: 0, end: 20 }] },
    frameRate: 30,
    insertClips,
    commit: (next) => { state.timeline = next; },
    selectClip: (id) => selections.push(id),
    loadMaterial: async () => ({ duration: 8 }),
  };
  vm.runInContext(editorCode, vm.createContext(state));
  return { state, selections };
}

test("inserting an imported material preserves both adjacent clips and selects only the new one", async () => {
  const { state, selections } = editor();
  const first = state.timeline.clips[0];
  const last = { ...first, id: "last", material_id: 2 };
  state.timeline.clips.push(last);
  await state.addMaterial(42, 1);
  const [head, inserted, tail] = state.timeline.clips;
  assert.equal(state.timeline.clips.length, 3);
  assert.deepEqual(head, first);
  assert.deepEqual(tail, last);
  assert.equal(inserted.material_id, 42);
  assert.equal(inserted.start, 0);
  assert.equal(inserted.end, 8);
  assert.deepEqual(selections, [inserted.id]);
});

test("append uses the current end after other edits during material loading", async () => {
  const { state, selections } = editor();
  const pending = state.addMaterial(42);
  state.timeline = insertClips(state.timeline, [{ material_id: 2, start: 0, end: 3 }], 1, 30);
  await pending;
  assert.deepEqual(state.timeline.clips.map((clip) => clip.material_id), [1, 2, 42]);
  assert.deepEqual(selections, [state.timeline.clips.at(-1).id]);
});

test("dropping after clips removed during loading clamps to the new end", async () => {
  const { state, selections } = editor();
  const pending = state.addMaterial(42, 1);
  state.timeline = { clips: [] };
  await pending;
  assert.equal(state.timeline.clips.length, 1);
  assert.equal(state.timeline.clips[0].material_id, 42);
  assert.deepEqual(selections, [state.timeline.clips[0].id]);
});

test("closing the editor while a material loads drops the pending addition", async () => {
  const { state, selections } = editor();
  const original = state.timeline;
  const pending = state.addMaterial(42);
  state.doc.destroyed = true;
  await pending;
  assert.equal(state.timeline, original);
  assert.deepEqual(selections, []);
});

function dropFixture() {
  const drops = [];
  const state = {
    MATERIAL_DRAG_TYPE: "application/x-bsr-material",
    placed: [
      { clip: { id: "a" }, offset: 0, duration: 12 },
      { clip: { id: "b" }, offset: 12, duration: 8 },
    ],
    materialDropIndex: null,
    timeAt: (x) => x,
    onDropMaterial: (...args) => drops.push(args),
  };
  vm.runInContext(timelineCode, vm.createContext(state));
  const event = (x, id = "42") => ({
    clientX: x,
    dataTransfer: { types: [state.MATERIAL_DRAG_TYPE], getData: () => id },
    preventDefault() {},
  });
  return { state, drops, event };
}

test("drop markers and insertions pick the same boundary before, between and after clips", () => {
  const { state, drops, event } = dropFixture();
  for (const [time, index] of [[0, 0], [5.9, 0], [6.1, 1], [12, 1], [16.1, 2], [25, 2]]) {
    state.dragOver(event(time));
    assert.equal(state.materialDropIndex, index);
    state.drop(event(time));
    assert.deepEqual(drops.pop(), [42, index]);
    assert.equal(state.materialDropIndex, null);
  }
  state.placed = [];
  state.drop(event(5));
  assert.deepEqual(drops, [[42, 0]]);
});

test("a reorder counts the target slot after taking out the moving clips", () => {
  const { state } = dropFixture();
  assert.equal(state.insertionIndex(14, ["a"]), 0);
  assert.equal(state.insertionIndex(20, ["a"]), 1);
  assert.equal(state.insertionIndex(20, ["a", "b"]), 0);
});

test("malformed material IDs leave the track untouched", () => {
  const { state, drops, event } = dropFixture();
  for (const id of ["", "invalid", "-1", "0.5", "Infinity"]) state.drop(event(4, id));
  assert.deepEqual(drops, []);
});
