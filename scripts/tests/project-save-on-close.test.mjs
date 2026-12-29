import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { loadLibModule } from "./ts-module-fixture.mjs";
import { loadProjectEditorDocument } from "./svelte-module-fixture.mjs";

const timelineApi = await loadLibModule("project-timeline");
const documentFixture = await loadProjectEditorDocument();

function fixture({ realTimeline = false } = {}) {
  const alerts = [];
  let doc;
  const defaultInvoke = async (command, args) => {
    if (command === "update_project_timeline") {
      return { ...(doc.project ?? {}), timeline: JSON.stringify(args.timeline) };
    }
    if (command === "get_project") {
      return { ...(doc.project ?? {}), title: doc.titleBase, timeline: JSON.stringify(doc.timeline) };
    }
    return null;
  };
  documentFixture.control.invoke = (...args) => (doc.invoke ?? defaultInvoke)(...args);
  documentFixture.control.set_title = async () => {};
  doc = new documentFixture.ProjectDocument({
    getProjectId: () => 1,
    confirm: (message) => doc.confirm(message),
    alert: (message) => alerts.push(message),
    getFrameRate: () => (realTimeline ? 30 : 0),
    requestFrameRate: () => {},
    loadMaterialData: () => {},
    onRemoteReplaced: () => { doc.selectedClipIds = []; },
    getResolutionSaving: () => doc.resolutionSaving,
  });
  // Fixture-only controls and the starting editor state live on the document
  // instance itself, so tests drive the real object rather than a mirror.
  Object.assign(doc, {
    invoke: null,
    confirm: async () => true,
    resolutionSaving: null,
    selectedClipIds: [],
  });
  doc.project = { title: "old" };
  doc.timeline = timelineApi.emptyTimeline();
  doc.syncedTimeline = JSON.stringify(doc.timeline);
  doc.saveState = "pending";
  doc.title = "new";
  doc.titleBase = "old";
  doc.latestTitle = "old";
  // Tests drive the document directly; no debounce timer fires behind them.
  doc.scheduleSave = () => { doc.saveState = "pending"; };
  if (realTimeline) Object.assign(doc, timelineApi, { frameRate: 30 });
  async function requestClose() {
    let prevented = false;
    await doc.handleCloseRequested({ preventDefault() { prevented = true; } });
    return !prevented;
  }
  return { doc, requestClose, alerts };
}

const view = await readFile(new URL("../../src/lib/components/project/ProjectTimeline.svelte", import.meta.url), "utf8");
const viewScript = ts.createSourceFile("ProjectTimeline.ts", view.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1], ts.ScriptTarget.Latest, true);
const gestures = ["trackEditGesture", "startClipDrag", "moveClipDrag", "trimSource", "trimmed", "endClipDrag", "insertionIndex"];
const gestureCode = ts.transpileModule(viewScript.statements
  .filter((node) => ts.isFunctionDeclaration(node) && gestures.includes(node.name?.text))
  .map((node) => node.getText(viewScript)).join("\n"), { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;

function gestureFixture() {
  const { doc } = fixture({ realTimeline: true });
  const base = { ...doc.emptyTimeline(), clips: [{ id: "a", material_id: 1, start: 0, end: 10 },
    { id: "b", material_id: 2, start: 0, end: 5 }] };
  const remote = doc.trimClip(base, "a", "end", 8, 10, 30);
  const listeners = new Map();
  const noop = () => {};
  Object.assign(doc, {
    timeline: base, syncedTimeline: JSON.stringify(base), saveState: "saved", title: "old",
    window: {
      addEventListener: (type, handler) => listeners.set(type, handler),
      removeEventListener: (type) => listeners.delete(type),
    },
    drag: null, cancelEdit: null, snapTime: null, DRAG_THRESHOLD_PX: 4,
    placed: doc.placeClips(base), cleanupSelectionGesture: noop, materials: new Map(),
    EDGE_PX: 8, pxPerSecond: 10, timeAt: (x) => x / 10, time: 0, snap: (t) => t, clipEdges: () => [],
    onSelectClips: (ids) => { doc.selectedClipIds = ids; }, onSeek: noop,
    onGesture: doc.timelineGesture.bind(doc),
    onCommit: doc.commitGesture.bind(doc),
  });
  doc.invoke = async () => ({ title: "old", timeline: JSON.stringify(remote) });
  vm.runInContext(gestureCode, vm.createContext(doc));
  const pointer = (clientX) => ({
    button: 0, clientX, pointerId: 1, stopPropagation: noop,
    currentTarget: { getBoundingClientRect: () => ({ width: 100, left: 0 }) },
  });
  const send = (type, x) => listeners.get(type)({ type, ...pointer(x) });
  return { doc, base, pointer, send, listeners };
}

test("a trim holds the original base through pointer-up and then reports the competing cut", async () => {
  const { doc, base, pointer, send } = gestureFixture();
  doc.startClipDrag(pointer(99), doc.placed[0]);
  const refresh = doc.refreshProject();
  await Promise.resolve();
  assert.equal(doc.timeline, base);
  send("pointermove", 69);
  await send("pointerup");
  await refresh;
  assert.equal(doc.timeline.clips[0].end, 7);
  assert.equal(doc.syncedTimeline, JSON.stringify(base));
  assert.equal(doc.saveState, "error");
});

for (const kind of ["reorder", "group", "teardown", "clamped trim"]) {
  test(`${kind} holds refresh without a preview and releases cleanly on cancel or no change`, async () => {
    const { doc, pointer, send, listeners } = gestureFixture();
    if (kind === "group") doc.selectedClipIds = ["a", "b"];
    doc.startClipDrag(pointer(kind === "clamped trim" ? 99 : 50), doc.placed[0]);
    assert.equal(doc.hasTimelineDraft(), true);
    const refresh = doc.refreshProject();
    if (kind === "clamped trim") {
      doc.materials.set(1, { duration: 10 });
      send("pointermove", 110);
    }
    if (kind === "teardown") doc.cancelEdit();
    else await send(kind === "group" ? "pointercancel" : "pointerup");
    await refresh;
    assert.equal(listeners.size, 0);
    assert.equal(doc.hasTimelineDraft(), false);
    assert.equal(doc.timeline.clips[0].end, 8);
  });
}

test("a read racing pointer-down retries after cancellation without saving the live preview", async () => {
  const { doc, base, pointer, send } = gestureFixture();
  const read = Promise.withResolvers();
  let retry;
  doc.projectRefresh.schedule = () => { retry = doc.refreshProject(); };
  doc.invoke = () => read.promise;
  const initial = doc.refreshProject();
  doc.startClipDrag(pointer(99), doc.placed[0]);
  send("pointermove", 69);
  read.resolve({ title: "old", timeline: JSON.stringify(doc.trimClip(base, "a", "end", 8, 10, 30)) });
  await initial;
  assert.ok(retry);
  assert.equal(doc.timeline, base);
  assert.equal(doc.syncedTimeline, JSON.stringify(base));
  await send("pointercancel");
  await retry;
  assert.equal(doc.timeline.clips[0].end, 8);
  assert.equal(doc.hasTimelineDraft(), false);
});

test("a clean window adopts a trim without writing it back; conflicts leave the draft and save base intact", async () => {
  const { doc } = fixture({ realTimeline: true });
  const base = { ...doc.emptyTimeline(), clips: [{ id: "a", material_id: 1, start: 0, end: 10 }] };
  const remote = { ...base, clips: [{ ...base.clips[0], end: 8.01 }] };
  doc.timeline = base;
  doc.syncedTimeline = JSON.stringify(base);
  doc.undoStack = doc.redoStack = [base];
  doc.saveState = "saved";
  doc.title = doc.titleBase;
  doc.invoke = async () => ({ title: "old", timeline: JSON.stringify(remote) });
  await doc.refreshProject();
  assert.equal(doc.timeline.clips[0].end, 8.01);
  assert.equal(doc.saveState, "saved");
  assert.equal(doc.undoStack.length + doc.redoStack.length, 0);
  const synced = doc.syncedTimeline;
  const draft = doc.timeline = doc.trimClip(doc.timeline, "a", "end", 7, 10);
  doc.saveState = "pending";
  remote.clips[0].end = 6;
  await doc.refreshProject();
  assert.equal(doc.timeline, draft);
  assert.equal(doc.syncedTimeline, synced);
  assert.equal(doc.saveState, "error");
  assert.match(doc.saveError, /时间轴已在其他窗口修改/);
  doc.invoke = async (name, args) => {
    assert.equal(name, "update_project_timeline");
    assert.equal(args.base.clips[0].end, 8.01);
    assert.equal(args.timeline, draft);
    throw new Error("stale write");
  };
  await assert.rejects(doc.flushSave(), /stale write/);
});

test("a conflicting desktop draft can be closed only after explicit discard", async () => {
  const { doc, requestClose } = fixture();
  doc.title = doc.titleBase;
  doc.invoke = async () => { throw new Error("时间轴已在其他窗口修改。"); };
  doc.confirm = async () => false;
  assert.equal(await requestClose(), false);
  assert.equal(doc.saveState, "error");
  doc.confirm = async () => true;
  assert.equal(await requestClose(), true);
  assert.equal(doc.hasScheduledSave, false);
});

for (const command of ["update_project_timeline", "update_project_info"]) {
  test(`a failed ${command} keeps the editor open and a second close retries it`, async () => {
    const { doc, requestClose, alerts } = fixture();
    const writes = [];
    doc.invoke = async (name, args) => {
      writes.push(name);
      if (name === command) throw new Error("write failed");
      if (name === "update_project_timeline") {
        return { ...(doc.project ?? {}), timeline: JSON.stringify(args.timeline) };
      }
      return null;
    };
    assert.equal(await requestClose(), false);
    assert.equal(alerts.length, 1);
    assert.match(alerts[0], /write failed/);
    assert.equal(doc.saveState, command === "update_project_timeline" ? "error" : "saved");
    writes.length = 0;
    doc.invoke = async (name, args) => {
      writes.push(name);
      if (name === "update_project_timeline") {
        return { ...(doc.project ?? {}), timeline: JSON.stringify(args.timeline) };
      }
      return null;
    };
    assert.equal(await requestClose(), true);
    assert.deepEqual(writes, [command]);
  });
}

test("closing shares an in-flight timeline write and waits for edits made during it", async () => {
  const { doc, requestClose } = fixture();
  doc.title = doc.project.title;
  const first = Promise.withResolvers();
  const snapshots = [];
  doc.invoke = async (_, args) => {
    snapshots.push(args.timeline);
    if (snapshots.length === 1) await first.promise;
    return { ...(doc.project ?? {}), timeline: JSON.stringify(args.timeline) };
  };
  const initial = doc.timeline;
  const autosave = doc.flushSave();
  const close = requestClose();
  doc.timeline = { ...initial, clips: [{ id: "new", material_id: 1, start: 0, end: 8 }] };
  doc.saveState = "pending";
  first.resolve();
  assert.equal(await close, true);
  await autosave;
  assert.deepEqual(snapshots, [initial, doc.timeline]);
  assert.equal(doc.saveState, "saved");
});

test("a pending output settings failure vetoes the close without a second alert", async () => {
  const { doc, requestClose, alerts } = fixture();
  const resolution = Promise.withResolvers();
  doc.resolutionSaving = resolution.promise;
  const close = requestClose();
  resolution.resolve(false);
  assert.equal(await close, false);
  assert.deepEqual(alerts, []);
});

test("an untouched window follows a remote rename and does not write on close", async () => {
  const { doc, requestClose } = fixture();
  doc.title = doc.titleBase;
  doc.saveState = "saved";
  doc.invoke = async (command) => {
    assert.equal(command, "get_project");
    return { title: "remote", timeline: JSON.stringify(doc.timeline) };
  };
  await doc.refreshProject();
  assert.equal(doc.title, "remote");
  assert.equal(await requestClose(), true);
});

test("a conflicting rename preserves the draft and requires consent for each new remote title", async () => {
  const { doc, requestClose } = fixture();
  doc.saveState = "saved";
  let remote = "other";
  const bases = [];
  doc.invoke = async (cmd, args) => {
    if (cmd === "get_project") return { title: remote, timeline: JSON.stringify(doc.timeline) };
    assert.equal(cmd, "update_project_info");
    bases.push(args.expectedTitle);
    if (remote !== args.expectedTitle) return remote;
    remote = args.title;
    return null;
  };
  await doc.refreshProject();
  assert.equal(doc.title, "new");
  doc.confirm = () => false;
  assert.equal(await requestClose(), false);
  assert.equal(remote, "other");
  assert.equal(doc.title, "new");
  let prompts = 0;
  doc.confirm = () => {
    if (++prompts === 1) remote = "third";
    return true;
  };
  assert.equal(await requestClose(), true);
  assert.equal(remote, "new");
  assert.equal(prompts, 2);
  assert.deepEqual(bases, ["old", "old", "other", "third"]);
});

test("blur and close share a title write, drain later edits, and ignore a stale refresh", async () => {
  const { doc, requestClose } = fixture();
  doc.saveState = "saved";
  const ack = Promise.withResolvers(), read = Promise.withResolvers();
  const writes = [];
  doc.invoke = async (cmd, args) => {
    if (cmd === "get_project") return read.promise;
    writes.push([args.expectedTitle, args.title]);
    if (writes.length === 1) await ack.promise;
    return null;
  };
  const blur = doc.saveInfo();
  const refresh = doc.refreshProject();
  doc.title = "old"; // A genuine edit back while the first save is running.
  const close = requestClose();
  ack.resolve();
  await blur;
  assert.equal(await close, true);
  read.resolve({ title: "new", timeline: JSON.stringify(doc.timeline) });
  await refresh;
  assert.equal(doc.title, "old");
  assert.deepEqual(writes, [["old", "new"], ["new", "old"]]);
});

for (const source of ["refresh", "in-flight conflict"]) {
  test(`undoing a title draft adopts the rename from ${source} before saveAll returns`, async () => {
    const { doc } = fixture();
    doc.saveState = "saved";
    const reply = Promise.withResolvers();
    const calls = [];
    doc.invoke = async (cmd) => {
      calls.push(cmd);
      return cmd === "get_project"
        ? { title: "remote", timeline: JSON.stringify(doc.timeline) }
        : reply.promise;
    };
    let blur;
    if (source === "refresh") await doc.refreshProject();
    else blur = doc.saveInfo();
    assert.equal(doc.title, "new");
    doc.title = "old";
    const flush = doc.saveAll();
    reply.resolve("remote");
    await Promise.all([blur, flush]);
    assert.equal(doc.title, "remote");
    assert.equal(doc.titleBase, "remote");
    assert.deepEqual(calls, [source === "refresh" ? "get_project" : "update_project_info"]);
  });
}
