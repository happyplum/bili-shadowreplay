import assert from "node:assert/strict";
import test from "node:test";
import { loadProjectEditorDocument } from "./svelte-module-fixture.mjs";
import { loadLibModule } from "./ts-module-fixture.mjs";

const timelineApi = await loadLibModule("project-timeline");
const documentFixture = await loadProjectEditorDocument();
const { ProjectDocument, sameTimeline } = documentFixture;
const plain = (value) => JSON.parse(JSON.stringify(value));

const clip = (id, start, end) => ({ id, material_id: 1, start, end });
const baseTimeline = () => ({
  ...timelineApi.emptyTimeline(),
  clips: [clip("a", 0, 10)],
  render_settings: { codec: "hevc", priority: "speed", bitrate_kbps: 10000, resolution: "original" },
});

function fixture({ frameRate = 30, timeline = baseTimeline(), projectId = 7, confirm = async () => true, invoke } = {}) {
  const calls = [];
  const alerts = [];
  const inserted = [];
  const doc = new ProjectDocument({
    getProjectId: () => projectId,
    confirm,
    alert: (message) => alerts.push(message),
    getFrameRate: () => frameRate,
    requestFrameRate: () => calls.push("frameRate"),
    loadMaterialData: (value) => inserted.push(value),
    onRemoteReplaced: () => calls.push("remoteReplaced"),
    getResolutionSaving: () => null,
  });
  documentFixture.control.invoke = (...args) =>
    invoke?.(...args) ?? (async () => ({ title: "Clip", timeline: JSON.stringify(doc.timeline) }))();
  doc.project = { title: "Clip" };
  doc.timeline = timeline;
  doc.syncedTimeline = JSON.stringify(timeline);
  doc.title = doc.titleBase = doc.latestTitle = "Clip";
  return { doc, calls, alerts, inserted };
}

test("same timeline compares identity before serialized content", () => {
  const timeline = baseTimeline();
  assert.equal(sameTimeline(timeline, timeline), true);
  assert.equal(sameTimeline(baseTimeline(), baseTimeline()), true);
  assert.equal(sameTimeline(baseTimeline(), { ...baseTimeline(), clips: [] }), false);
});

test("a material session only prompts for real changes and never writes a project on close", async () => {
  const commands = [], prompts = [];
  let discard = false;
  const { doc } = fixture({
    projectId: null,
    invoke: async command => commands.push(command),
    confirm: async message => { prompts.push(message); return discard; },
  });
  const view = { title: "Recording", timeline: JSON.stringify({ clips: [clip("a", 0, 10.01)] }) };
  await doc.initialize(view, timelineApi.parseTimeline(view.timeline));
  const close = async () => {
    let prevented = false;
    await doc.handleCloseRequested({ preventDefault() { prevented = true; } });
    return !prevented;
  };
  assert.equal(await close(), true);
  doc.commit(timelineApi.trimClip(doc.timeline, "a", "end", 8, 10.01, 30));
  assert.equal(doc.hasScheduledSave, false);
  assert.equal(doc.hasUnsavedChanges, true);
  doc.undo();
  assert.equal(doc.timeline.clips[0].end, 10.01);
  assert.equal(await close(), true);
  assert.deepEqual(prompts, []);

  doc.title = "Renamed";
  assert.deepEqual(plain(doc.source), { draft: "Renamed" });
  await doc.saveInfo();
  await doc.refreshProject();
  assert.equal(await close(), false);
  assert.match(prompts[0], /保存为切片/);
  doc.title = view.title;
  assert.equal(doc.hasUnsavedChanges, false);
  doc.redo();
  assert.equal(await close(), false);
  discard = true;
  assert.equal(await close(), true);
  doc.dispose();
  assert.deepEqual(commands, []);
});

test("commits form bounded undo and redo steps, keeping output settings out of history", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc, calls, inserted } = fixture();
  const initial = doc.timeline;
  const edited = timelineApi.trimClip(initial, "a", "end", 8, 10, 30);
  doc.commit(edited);
  assert.equal(doc.timeline, edited);
  assert.equal(doc.undoStack.length, 1);
  assert.equal(doc.redoStack.length, 0);
  assert.equal(doc.saveState, "pending");
  assert.equal(inserted.at(-1), edited);
  assert.equal(calls.includes("frameRate"), false, "known frame rate is not requested again");

  // Remote output changes are not undoable edits: undo leaves them as they are.
  doc.timeline = { ...edited, render_settings: { ...edited.render_settings, resolution: "1080p" } };
  doc.undo();
  assert.equal(doc.timeline.clips[0].id, "a");
  assert.equal(doc.timeline.clips[0].end, 10);
  assert.equal(doc.timeline.render_settings.resolution, "1080p");
  assert.equal(doc.undoStack.length, 0);

  doc.redo();
  assert.equal(doc.timeline.clips[0].end, 8);
  assert.equal(doc.timeline.render_settings.resolution, "1080p");
});

test("history is bounded and a no-op commit restores the original timeline", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc } = fixture();
  const initial = doc.timeline;
  doc.commit(initial);
  assert.equal(doc.timeline, initial);
  assert.equal(doc.undoStack.length, 0, "an unchanged edit adds no undo step");
  for (let index = 0; index < 105; index++) {
    doc.commit({ ...doc.timeline, clips: [clip("a", 0, index % 2 === 0 ? 8 : 10)] });
  }
  assert.equal(doc.undoStack.length, 100);
});

test("a gesture release returns a no-op drag to the original timeline identity", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc } = fixture();
  const initial = doc.timeline;
  doc.timelineGesture(true);
  const restored = { ...initial };
  doc.commitGesture(restored, initial);
  assert.equal(doc.timeline, initial);
  assert.equal(doc.undoStack.length, 0);
  doc.timelineGesture(false);
});

test("flushSave serializes writes, waits for gestures and drains edits made during a write", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const writes = [];
  const firstGate = Promise.withResolvers();
  const secondGate = Promise.withResolvers();
  const { doc } = fixture({
    invoke: async (command, args) => {
      if (command === "update_project_timeline") {
        writes.push(plain(args));
        if (writes.length === 1) await firstGate.promise;
        if (writes.length === 2) await secondGate.promise;
        return { title: "Clip", timeline: JSON.stringify(args.timeline) };
      }
      return null;
    },
  });
  const edited = { ...doc.timeline, clips: [{ ...doc.timeline.clips[0], end: 8 }] };
  doc.commit(edited);
  const snapshot = doc.timeline;
  const flushing = doc.flushSave();
  await Promise.resolve();
  assert.equal(writes.length, 1);
  assert.deepEqual(writes[0].timeline, plain(snapshot));
  assert.equal(writes[0].base.clips[0].end, 10, "a write sends the last saved base");

  // An edit while the write is in flight must be written after it, not lost.
  doc.timeline = { ...doc.timeline, clips: [{ ...doc.timeline.clips[0], end: 7 }] };
  doc.saveState = "pending";
  firstGate.resolve();
  for (let i = 0; i < 10 && writes.length < 2; i++) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(writes.length, 2, "one write at a time, then the newer edit");
  assert.equal(writes[1].timeline.clips[0].end, 7);
  secondGate.resolve();
  await flushing;
  assert.equal(doc.saveState, "saved");
});

test("flushSave waits for a pointer gesture before writing the timeline", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const writes = [];
  const { doc } = fixture({
    invoke: async (command, args) => {
      if (command === "update_project_timeline") writes.push(args);
      return { title: "Clip", timeline: JSON.stringify(args.timeline) };
    },
  });
  doc.timelineGesture(true);
  doc.commit({ ...doc.timeline, clips: [clip("a", 0, 8)] });
  const flushing = doc.flushSave();
  await Promise.resolve();
  assert.equal(writes.length, 0, "no write while the drag is open");
  doc.commit({ ...doc.timeline, clips: [clip("a", 0, 7)] });
  doc.timelineGesture(false);
  await flushing;
  assert.equal(writes.length, 1);
  assert.equal(writes[0].timeline.clips[0].end, 7);
});

test("a failed save keeps the error and stays retryable", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let attempts = 0;
  const { doc } = fixture({
    invoke: async (command, args) => {
      if (command === "update_project_timeline") {
        if (++attempts === 1) throw new Error("disk full");
        return { title: "Clip", timeline: JSON.stringify(args.timeline) };
      }
      return null;
    },
  });
  doc.commit({ ...doc.timeline, clips: [clip("a", 0, 8)] });
  await assert.rejects(() => doc.flushSave(), /disk full/);
  assert.equal(doc.saveState, "error");
  assert.match(doc.saveError, /disk full/);
  await doc.flushSave();
  assert.equal(doc.saveState, "saved");
  assert.equal(attempts, 2);
});
