import assert from "node:assert/strict";
import test from "node:test";
import { createProjectMaterialData } from "../../src/lib/project-material-data.ts";

const timeline = {
  clips: [{ material_id: 7 }, { material_id: 7 }, { material_id: 8 }],
};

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
  const data = createProjectMaterialData(async (_, { id }) => {
    calls.push(id);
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
