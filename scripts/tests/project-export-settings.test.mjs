import assert from "node:assert/strict";
import test from "node:test";
import { loadProjectEditorExport } from "./svelte-module-fixture.mjs";
import { loadLibModule } from "./ts-module-fixture.mjs";

const timelineApi = await loadLibModule("project-timeline");
const plain = (value) => JSON.parse(JSON.stringify(value));
const defaults = () => ({ codec: "hevc", priority: "speed", bitrate_kbps: 10000, resolution: "original" });

// Load the real export controller module. Static services and I/O come through
// the module's own imports, replaced by the fixture's synthetic bindings.
async function fixture({ pick = async () => "/export.mp4" } = {}) {
  const calls = [], patches = [], exports = [], alerts = [], confirmations = [], batches = [];
  const saved = {
    ...timelineApi.emptyTimeline(),
    clips: [{ id: "clip", material_id: 1, start: 0, end: 10 }],
    render_settings: defaults(),
  };
  const f = {
    calls, patches, exports, alerts, confirmations, batches, saved, pick,
    invoke: async (command, args) => defaultInvoke(command, args),
  };
  async function defaultInvoke(command, args) {
    calls.push(command);
    if (command === "update_project_output_settings") {
      patches.push(plain(args));
      if (args.renderSettings != null) saved.render_settings = plain(args.renderSettings);
    } else if (command === "export_project_materials") {
      batches.push(plain(args));
      return { id: args.eventId };
    } else if (command === "export_project") {
      exports.push(plain(args));
      return { path: args.target };
    } else {
      throw new Error(`Unexpected command: ${command}`);
    }
  }
  const api = await loadProjectEditorExport({
    generateEventId: () => "export-1",
    save: async ({ defaultPath }) => {
      calls.push("pick");
      return f.pick(defaultPath);
    },
    invoke: (command, args) => f.invoke(command, args),
  });
  const doc = {
    projectId: 1,
    project: { id: 1 },
    get source() { return this.projectId === null ? { draft: this.title } : { project: this.projectId }; },
    get timeline() { return f.timeline ?? plain(saved); },
    set timeline(value) { f.timeline = value; },
    get title() { return f.title ?? "Test clip"; },
    get baseSnapshot() { return JSON.parse(f.syncedTimeline ?? JSON.stringify(saved)); },
    async saveAll() { calls.push("saveTimeline"); },
    projectRefresh: {
      async run() {
        calls.push("refresh");
        f.timeline = plain(saved);
        f.syncedTimeline = JSON.stringify(saved);
      },
    },
  };
  f.refreshProject = () => doc.projectRefresh.run();
  const state = new api.ProjectExport({
    doc,
    alert: (message) => alerts.push(message),
    confirm: async (message) => { confirmations.push(message); return false; },
    pausePlayer() {},
  });
  return Object.assign(f, { state, api, doc, control: api.control });
}

for (const status of ["cancelled", "success", "failed"]) {
  test(`persisted ${status} releases the export without a progress completion event`, async () => {
    const f = await fixture();
    const { state, alerts, confirmations } = f;
    const task = { id: "export-1", status: "processing", message: "render failed" };
    const invoke = f.invoke;
    f.invoke = (name, args) => name === "get_tasks"
      ? [{ id: "other", status: "success" }, task]
      : invoke(name, args);
    await state.openSettings();
    await state.confirm();
    const refresh = f.control.readTasks;
    await refresh.run();
    assert.equal(state.exporting, task.id);
    task.status = status;
    await Promise.all([refresh.run(), refresh.run()]);
    assert.equal(state.exporting, null);
    assert.equal(f.control.readTasks, null);
    assert.equal(f.control.stopped, true);
    assert.equal(confirmations.length, status === "success" ? 1 : 0);
    if (status === "success") assert.match(confirmations[0], /export\.mp4/);
    assert.deepEqual(alerts, status === "failed" ? [task.message] : []);
  });
}

test("an untouched export dialog uses settings saved by another window", async () => {
  const f = await fixture();
  await f.state.openSettings();
  f.saved.render_settings = { ...defaults(), bitrate_kbps: 16000 };
  // A background refresh must not redefine which options the user edited.
  await f.refreshProject();
  await f.state.confirm();
  assert.deepEqual(f.patches, []);
  assert.deepEqual(f.exports[0].timeline, f.saved);
  assert.equal(f.state.showSettings, false);
  assert.deepEqual(f.alerts, []);
});

test("an untouched dialog preserves interpolation changes made while picking a file", async () => {
  const f = await fixture({ pick: async () => {
    assert.deepEqual(f.patches, []);
    f.saved.render_settings = {
      ...defaults(), codec: "h264", priority: "quality", bitrate_kbps: 16000,
      frame_interpolation: true, frame_interpolation_engine: "rife_vulkan",
    };
    return "/export.mp4";
  } });
  await f.state.openSettings();
  await f.state.confirm();
  assert.deepEqual(f.patches, []);
  assert.deepEqual(f.exports[0].timeline.render_settings, f.saved.render_settings);
  assert.deepEqual(f.alerts, []);
});

test("editing encoding writes the complete mode after the file picker succeeds", async () => {
  const f = await fixture();
  f.saved.render_settings = { ...defaults(), bitrate_kbps: 8000 };
  await f.state.openSettings();
  f.state.settings = { ...defaults(), codec: "h264", priority: "quality", bitrate_kbps: 10000 };
  await f.state.confirm();
  assert.deepEqual(f.patches, [{ id: 1, renderSettings: f.state.settings }]);
  assert.ok(f.calls.indexOf("pick") < f.calls.indexOf("update_project_output_settings"));
  assert.deepEqual(f.exports[0].timeline.render_settings, f.state.settings);
  assert.deepEqual(f.alerts, []);
});

for (const [field, value] of [
  ["stream_copy", true], ["codec", "h264"], ["priority", "quality"], ["bitrate_kbps", 16000],
  ["resolution", "1080p"], ["resolution", "4k"], ["resolution", "2k"],
  ["resolution", "portrait"], ["resolution", "square"],
]) {
  test(`changing only ${field} to ${value} persists all encoding settings`, async () => {
    const f = await fixture();
    await f.state.openSettings();
    assert.deepEqual(plain(f.state.settings), defaults());
    f.state.settings[field] = value;
    await f.state.confirm();
    assert.deepEqual(f.patches, [{ id: 1, renderSettings: { ...defaults(), [field]: value } }]);
    assert.deepEqual(f.exports[0].timeline.render_settings, f.patches[0].renderSettings);
    assert.deepEqual(f.alerts, []);
  });
}

test("changing only interpolation persists all settings", async () => {
  const f = await fixture();
  await f.state.openSettings();
  assert.deepEqual(plain(f.state.settings), defaults());
  f.state.settings.frame_interpolation = true;
  await f.state.confirm();
  assert.deepEqual(f.patches, [{ id: 1, renderSettings: { ...defaults(), frame_interpolation: true } }]);
  assert.deepEqual(f.exports[0].timeline.render_settings, f.patches[0].renderSettings);
  assert.deepEqual(f.alerts, []);
});

test("changing only the backend saves the complete settings; returning to CPU omits the engine", async () => {
  const f = await fixture();
  f.saved.render_settings = { ...defaults(), frame_interpolation: true };
  for (const engine of ["amd_frc", "rife_vulkan", undefined]) {
    await f.state.openSettings();
    const expected = { ...defaults(), frame_interpolation: true };
    if (engine) {
      f.state.settings.frame_interpolation_engine = expected.frame_interpolation_engine = engine;
    } else {
      delete f.state.settings.frame_interpolation_engine;
    }
    await f.state.confirm();
    assert.deepEqual(f.patches.at(-1), { id: 1, renderSettings: expected });
    assert.deepEqual(f.exports.at(-1).timeline.render_settings, expected);
    // The export fixture doesn't receive the asynchronous task-completion event.
    f.state.exporting = null;
  }
  assert.equal(f.patches.length, 3);
  assert.deepEqual(f.alerts, []);
});

test("turning interpolation off preserves the selected backend", async () => {
  const f = await fixture();
  f.saved.render_settings = { ...defaults(), frame_interpolation: true, frame_interpolation_engine: "rife_vulkan" };
  await f.state.openSettings();
  f.state.settings.frame_interpolation = false;
  await f.state.confirm();
  const expected = { ...defaults(), frame_interpolation: false, frame_interpolation_engine: "rife_vulkan" };
  assert.deepEqual(f.patches, [{ id: 1, renderSettings: expected }]);
  assert.deepEqual(f.exports[0].timeline.render_settings, expected);
  assert.deepEqual(f.alerts, []);
});

test("cancelling the file picker persists nothing and keeps the export dialog editable", async () => {
  const f = await fixture({ pick: async () => null });
  await f.state.openSettings();
  const before = plain(f.saved);
  f.state.settings = { ...defaults(), frame_interpolation: true, frame_interpolation_engine: "amd_frc" };
  await f.state.confirm();
  assert.deepEqual(f.patches, []);
  assert.deepEqual(f.exports, []);
  assert.deepEqual(f.saved, before);
  assert.equal(f.calls.includes("saveTimeline"), false);
  assert.equal(f.state.showSettings, true);
  assert.equal(f.state.preparing, false);
  assert.deepEqual(f.alerts, []);
});

test("options restored to their opening values do not overwrite remote updates", async () => {
  const f = await fixture();
  f.saved.render_settings = { ...defaults(), frame_interpolation: false };
  await f.state.openSettings();
  f.state.settings = { ...defaults(), priority: "quality" };
  f.state.settings = defaults();
  // Explicit false and an absent key are the same untouched off state.
  f.saved.render_settings = { ...defaults(), codec: "h264", bitrate_kbps: 4000 };
  await f.state.confirm();
  assert.deepEqual(f.patches, []);
  assert.deepEqual(f.exports[0].timeline, f.saved);
});

test("in/out export submits precisely the marked window and the unsaved timeline", async () => {
  const f = await fixture();
  f.timeline = plain(f.saved);
  f.timeline.clips[0].start = 0.5;
  f.timeline.render_settings = { ...defaults(), frame_interpolation: true, frame_interpolation_engine: "amd_frc" };
  const range = { start: 1.5, end: 3 };
  const snapshot = plain(f.doc.timeline);
  const task = await f.state.exportRangesAsMaterials("cut-1", [range], false);
  assert.equal(task.id, "cut-1");
  assert.deepEqual(f.calls, ["export_project_materials"]);
  assert.deepEqual(f.batches, [{ source: { project: 1 }, eventId: "cut-1", timeline: snapshot, ranges: [range], frameInterpolation: false }]);
  assert.deepEqual(f.doc.timeline, snapshot);
});

test("a material session exports ranges and files without storing a project or its output options", async () => {
  const f = await fixture();
  f.doc.projectId = null;
  await f.state.changeOutputResolution("portrait");
  assert.equal(f.doc.timeline.render_settings.resolution, "portrait");
  await f.state.exportRangesAsMaterials("cut-1", [{ start: 1, end: 3 }], true);
  await f.state.openSettings();
  f.state.settings.frame_interpolation = true;
  f.state.settings.frame_interpolation_engine = "rife_vulkan";
  await f.state.confirm();
  assert.deepEqual(f.calls, ["export_project_materials", "pick", "export_project"]);
  assert.deepEqual(f.batches[0].source, { draft: f.doc.title });
  assert.deepEqual(f.exports[0].source, f.batches[0].source);
  assert.deepEqual(f.exports[0].timeline.render_settings, plain(f.state.settings));
  assert.deepEqual(f.exports[0].base, f.saved);
  assert.deepEqual(f.doc.timeline.render_settings, { ...defaults(), resolution: "portrait" });
  assert.deepEqual(JSON.parse(f.control.announced[0].metadata), { title: f.doc.title });
});

test("editor resolution previews immediately and persists through the output settings endpoint", async () => {
  const f = await fixture();
  for (const resolution of ["1080p", "portrait", "square", "original"]) {
    const changing = f.state.changeOutputResolution(resolution);
    assert.equal(f.state.pendingResolution, resolution);
    await changing;
    assert.deepEqual(f.patches.at(-1), { id: 1, renderSettings: { ...defaults(), resolution } });
    assert.equal(f.doc.timeline.render_settings.resolution, resolution);
    assert.equal(f.state.pendingResolution, null);
  }
  assert.ok(f.calls.indexOf("saveTimeline") < f.calls.indexOf("update_project_output_settings"));
  assert.deepEqual(f.alerts, []);
});

test("failed editor resolution save releases its optimistic preview", async () => {
  const f = await fixture();
  f.invoke = async () => { throw new Error("save failed"); };
  await f.state.changeOutputResolution("4k");
  assert.equal(f.state.pendingResolution, null);
  assert.equal(f.doc.timeline.render_settings.resolution, "original");
  assert.equal(f.alerts.length, 1);
});

test("export failures release the task state and allow retry", async () => {
  const f = await fixture();
  await f.state.openSettings();
  const original = f.invoke;
  let attempts = 0;
  f.invoke = async (name, args) => {
    if (name === "export_project" && ++attempts === 1) throw new Error("render failed");
    return original(name, args);
  };
  await f.state.confirm();
  assert.equal(f.state.exporting, null);
  assert.match(f.alerts[0], /render failed/);
  await f.state.confirm();
  assert.equal(f.exports.length, 1);
  assert.equal(f.state.exporting, "export-1");
});

test("exporting refuses a second run while active and ignores stale task refreshes", async () => {
  const f = await fixture();
  await f.state.openSettings();
  await f.state.confirm();
  assert.equal(f.state.exporting, "export-1");
  await f.state.confirm();
  assert.equal(f.exports.length, 1);
  f.state.dispose();
  assert.equal(f.state.exporting, null);
});

test("the chosen file name keeps the title at picker time while task metadata sees the latest title", async () => {
  const f = await fixture({ pick: async (filename) => {
    assert.equal(filename, "Before.mp4");
    f.title = "Renamed while saving";
    return "/picked.mp4";
  } });
  f.title = "Before";
  await f.state.openSettings();
  await f.state.confirm();
  assert.equal(f.exports[0].target, "/picked.mp4");
  // fileName is computed before awaiting saveAll; the task metadata reads the title when starting.
  const announced = f.control.announced.at(-1);
  assert.equal(JSON.parse(announced.metadata).title, "Renamed while saving");
});
