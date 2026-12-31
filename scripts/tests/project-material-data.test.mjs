import assert from "node:assert/strict";
import test from "node:test";
import { createProjectMaterialData } from "../../src/lib/project-material-data.ts";

globalThis.window = { __TAURI_INTERNALS__: { transformCallback: () => 1 } };

const timeline = {
  clips: [{ material_id: 7 }, { material_id: 7 }, { material_id: 8 }],
};

test("an uncached waveform grows in order while edits share the full request", async () => {
  const gate = Promise.withResolvers();
  const single = { clips: [{ material_id: 7 }] };
  const requests = [];
  const data = createProjectMaterialData((_, { progress }) => {
    requests.push(progress);
    return gate.promise;
  });
  const first = data.load(single);
  const [progress] = requests;
  progress.onmessage({ rate: 50, peaks: [8, 9] });
  const partial = data.peaks.get(7);
  assert.deepEqual(partial, { rate: 50, peaks: [8, 9] });
  let settled = false;
  const second = data.load(single).then(() => { settled = true; });
  progress.onmessage({ rate: 50, peaks: [10] });
  assert.notEqual(data.peaks.get(7), partial);
  assert.deepEqual(data.peaks.get(7).peaks, [8, 9, 10]);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(settled, false);
  assert.equal(requests.length, 1);
  const full = { rate: 50, peaks: [8, 9, 10, 11] };
  gate.resolve(full);
  await Promise.all([first, second]);
  progress.onmessage({ rate: 50, peaks: [11] });
  assert.equal(data.peaks.get(7), full);
  assert.deepEqual(full.peaks, [8, 9, 10, 11]);
});

test("overlapping edits share pending requests and reuse completed timeline data", async () => {
  const calls = [];
  const gate = Promise.withResolvers();
  const data = createProjectMaterialData(async (command, { id }) => {
    calls.push(`${command}:${id}`);
    await gate.promise;
    return { peaks: [id] };
  });

  const first = data.load(timeline);
  const second = data.load(timeline);
  const expected = ["get_material_peaks:7", "get_material_peaks:8"];
  assert.deepEqual(calls.toSorted(), expected);
  gate.resolve();
  await Promise.all([first, second]);
  assert.deepEqual(data.peaks.get(7).peaks, [7]);
  assert.deepEqual(data.peaks.get(8).peaks, [8]);

  await data.load(timeline);
  assert.deepEqual(calls.toSorted(), expected);
});

test("a failed waveform can retry without reloading the other materials", async (t) => {
  const warn = t.mock.method(console, "warn", () => {});
  const calls = [];
  const data = createProjectMaterialData(async (_, { id, progress }) => {
    calls.push(id);
    progress.onmessage({ rate: 50, peaks: [0] });
    if (calls.length === 1) throw new Error("temporarily unavailable");
    return { peaks: [id] };
  });
  await data.load(timeline);
  assert.equal(warn.mock.callCount(), 1);
  assert.equal(data.peaks.has(7), false);
  await data.load(timeline);
  assert.deepEqual(data.peaks.get(7).peaks, [7]);
  assert.deepEqual(calls, [7, 8, 7]);
});
