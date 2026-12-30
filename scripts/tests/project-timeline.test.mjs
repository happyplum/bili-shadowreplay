import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

async function loadModule() {
  const source = await readFile(new URL("../../src/lib/project-timeline.ts", import.meta.url), "utf8");
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  });
  const module = new vm.SourceTextModule(outputText, { context: vm.createContext({ crypto: globalThis.crypto }) });
  await module.link(() => { throw new Error("Timeline editing must have no runtime dependencies"); });
  await module.evaluate();
  return module.namespace;
}

const api = await loadModule();
// Values created inside the VM context have its own prototypes.
const plain = (value) => JSON.parse(JSON.stringify(value));

function timeline(clips) {
  return { ...api.emptyTimeline(), clips };
}

const clip = (id, material_id, start, end) => ({ id, material_id, start, end });

test("sidebar seeks use source offsets, clip boundaries and the current repeat of a recording", () => {
  const placed = api.placeClips(timeline([
    clip("intro", 9, 0, 4), clip("a", 1, 20, 30), clip("b", 1, 45, 50), clip("repeat", 1, 25, 33),
  ]));
  const start = (at, current) => api.cutStartInTimeline(placed, clip("cut", 1, at, at + 1), current);
  assert.equal(start(22), 6);
  assert.equal(start(26, "repeat"), 20);
  assert.equal(start(26, "intro"), 10);
  assert.equal(start(30), 24);
  assert.equal(start(45), 14);
  assert.equal(start(35), null);
  assert.equal(start(2), null);
});

test("cut hover highlights only visible source frames across trims, splits and gaps", () => {
  const placed = api.placeClips(timeline([
    clip("intro", 9, 0, 2), clip("a", 1, 10, 14), clip("b", 1, 14, 16),
    clip("insert", 8, 0, 3), clip("c", 1, 18, 22),
  ]));
  const ranges = (...parts) => plain(api.cutRangesInTimeline(placed, parts));
  assert.deepEqual(ranges(clip("cut", 1, 12, 20)), [{ start: 4, end: 8 }, { start: 11, end: 13 }]);
  assert.deepEqual(ranges(clip("tail", 1, 20, 25), clip("head", 9, 1, 2)), [
    { start: 1, end: 2 }, { start: 13, end: 15 },
  ]);
  assert.deepEqual(ranges(clip("removed", 1, 16, 18)), []);
});

test("hover and click prefer the same occurrence of a repeated recording", () => {
  const placed = api.placeClips(timeline([clip("a", 1, 0, 10), clip("b", 1, 0, 10)]));
  const part = clip("cut", 1, 2, 5);
  assert.deepEqual(plain(api.cutRangesInTimeline(placed, [part], "b")), [{ start: 12, end: 15 }]);
  assert.deepEqual(plain(api.cutRangesInTimeline(placed, [part])), [{ start: 2, end: 5 }]);
  const joined = [clip("tail", 1, 8, 10), clip("head", 1, 0, 5)];
  assert.deepEqual(plain(api.cutRangesInTimeline(placed, joined)), [{ start: 8, end: 15 }]);
});

test("omitted output settings use defaults and merge without losing local edits", () => {
  const base = api.parseTimeline('{"clips":[{"id":"a","material_id":1,"start":0,"end":30}]}');
  assert.deepEqual(plain(base.render_settings), { codec: "hevc", priority: "speed", bitrate_kbps: 10000, resolution: "original" });
  const remote = { ...base, render_settings: { codec: "h264", priority: "quality", bitrate_kbps: 12000, resolution: "2k", frame_interpolation: true } };
  const local = api.trimClip(base, "a", "end", 20, 30);
  const merged = api.mergeRemoteTimeline(local, base, remote);
  assert.equal(merged.clips[0].end, 20);
  assert.deepEqual(plain(merged.render_settings), remote.render_settings);
  assert.deepEqual(plain(api.parseTimeline(JSON.stringify(merged)).render_settings), remote.render_settings);
});

test("timeline settings keep a disabled backend preference and default to CPU", () => {
  for (const engine of ["amd_frc", "rife_vulkan", undefined]) {
    const parsed = api.parseTimeline(JSON.stringify({
      clips: [], render_settings: { ...api.defaultRenderSettings(), frame_interpolation: false, frame_interpolation_engine: engine },
    }));
    const expected = plain(api.defaultRenderSettings());
    if (engine === "amd_frc" || engine === "rife_vulkan") expected.frame_interpolation_engine = engine;
    assert.deepEqual(plain(parsed.render_settings), expected);
    assert.deepEqual(plain(api.parseTimeline(JSON.stringify(parsed)).render_settings), expected);
  }
});

test("a remote backend-only change merges without dropping a pending timeline edit", () => {
  const t = timeline([clip("a", 1, 0, 30)]);
  const base = { ...t, render_settings: { ...t.render_settings, frame_interpolation: true } };
  const local = api.trimClip(base, "a", "end", 20, 30);
  const remote = api.parseTimeline(JSON.stringify({
    ...base, render_settings: { ...base.render_settings, frame_interpolation_engine: "amd_frc" },
  }));
  const merged = api.mergeRemoteTimeline(local, base, remote);
  assert.equal(merged.clips, local.clips);
  assert.equal(merged.clips[0].end, 20);
  assert.deepEqual(plain(merged.render_settings), plain(remote.render_settings));
});

test("clips play back to back and the later clip owns a cut", () => {
  const t = timeline([clip("a", 1, 10, 20), clip("b", 2, 0, 5)]);
  assert.deepEqual(plain(api.placeClips(t).map((p) => p.offset)), [0, 10]);
  assert.equal(api.timelineDuration(t), 15);
  assert.equal(api.clipAt(t, 9.99).clip.id, "a");
  assert.equal(api.clipAt(t, 10).clip.id, "b");
  assert.equal(api.clipAt(t, 15).clip.id, "b");
  assert.equal(api.clipAt(api.emptyTimeline(), 0), null);
});

test("preview frame navigation waits for a valid project grid and round-trips fractional rates", () => {
  for (const [duration, fps] of [[0, 30], [10, 0], [1, NaN], [Infinity, 25]]) {
    assert.equal(api.previewFrames(duration, fps), null);
  }
  for (const fps of [24, 30000 / 1001, 59.94, 60, 120]) {
    const duration = 600 / fps + 1e-12;
    const frames = api.previewFrames(duration, fps);
    assert.equal(frames.count, 600);
    assert.equal(frames.timeOf(-1), 0);
    assert.equal(frames.timeOf(600), 599 / fps);
    assert.equal(frames.at(duration), 599);
    assert.equal(frames.step(duration, -1), 599 / fps);
    assert.equal(frames.step(599 / fps, 1), 599 / fps);
    assert.equal(frames.step(0, -1), 0);
    assert.equal(frames.step(53.75 / fps, 1), 54 / fps);
    let time = 0;
    for (let frame = 1; frame < frames.count; frame++) {
      time = frames.step(time, 1);
      assert.equal(frames.at(time), frame);
      assert.equal(frames.step(time, -1), (frame - 1) / fps);
    }
  }
});

test("preview marks include both frames, follow the project grid and never extend past the timeline", () => {
  const frames = api.previewFrames(2.01, 60);
  assert.equal(frames.count, 121);
  assert.equal(frames.range({}), null);
  const out = api.markPreview({}, "end", 1);
  assert.deepEqual(plain(frames.range(out)), { from: 0, to: 60, start: 0, last: 1, end: 61 / 60 });
  const single = api.markPreview(out, "start", 1);
  assert.deepEqual(plain(frames.range(single)), { from: 60, to: 60, start: 1, last: 1, end: 61 / 60 });
  const later = api.markPreview(single, "start", 1.5);
  assert.deepEqual(plain(frames.range(later)), { from: 90, to: 120, start: 1.5, last: 2, end: 2.01 });
  assert.deepEqual(plain(api.markPreview(later, "end", 1)), { end: 1 });
  assert.deepEqual(plain(api.previewFrames(1, 24).range(later)), {
    from: 23, to: 23, start: 23 / 24, last: 23 / 24, end: 1,
  });
  assert.equal(api.previewFrames(3, 24).range(later).from, 36);
});

test("jumping to a fractional cut selects the next clip, not the last instant of the previous one", () => {
  const t = timeline([clip("a", 1, 0, 0.1), clip("b", 1, 0, 0.2), clip("c", 1, 0, 1)]);
  const frames = api.previewFrames(api.timelineDuration(t), 60);
  assert.equal(api.clipAt(t, frames.timeOf(18)).clip.id, "c");
});

test("split keeps source trims and original volume and refuses near-empty pieces", () => {
  const initial = { ...clip("a", 1, 10, 20), volume: 0.25 };
  const t = timeline([clip("b", 2, 0, 2), initial]);
  const { timeline: split, clipId } = api.splitClip(t, 7, 30);
  assert.ok(clipId && clipId !== initial.id);
  assert.deepEqual(plain(split.clips), [
    t.clips[0], { ...initial, end: 15 }, { ...initial, id: clipId, start: 15 },
  ]);
  assert.equal(api.splitClip(t, 2.05, 30).clipId, null);
  assert.equal(api.splitClip(t, 2, 30).clipId, null);
  assert.equal(api.splitClip(t, 12, 30).clipId, null);
  assert.deepEqual(plain(api.frameRateQuery(split)), { materialIds: [1, 2] });
  assert.deepEqual(plain(api.parseTimeline(JSON.stringify(split)).clips), plain(split.clips));
});

test("trimming stays within the material and keeps a minimum length", () => {
  const t = timeline([clip("a", 1, 10, 20)]);
  assert.deepEqual(plain(api.trimClip(t, "a", "start", -5, 30).clips[0]), clip("a", 1, 0, 20));
  assert.deepEqual(plain(api.trimClip(t, "a", "end", 40, 30).clips[0]), clip("a", 1, 10, 30));
  assert.equal(api.trimClip(t, "a", "end", 5, 30).clips[0].end, 10 + api.MIN_CLIP_DURATION);
  assert.equal(api.trimClip(t, "a", "start", 25, 30).clips[0].start, 20 - api.MIN_CLIP_DURATION);
});

test("invalid saved input cannot silently become an empty edit", () => {
  assert.deepEqual(plain(api.parseTimeline('{"clips":[]}')), plain(api.emptyTimeline()));
  for (const data of ["", "not json", "null", "[]", "{}", '{"clips":{}}']) {
    assert.throws(() => api.parseTimeline(data));
  }
  const current = timeline([clip("a", 1, 0, 5)]);
  const opened = api.parseTimeline(JSON.stringify({
    ...current, extra: true, clips: [{ ...current.clips[0], extra: true }],
  }));
  assert.deepEqual(plain(opened), plain(current));
});

test("removing a library material merges into local splits without touching other edits", () => {
  const base = timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 5), clip("c", 3, 0, 4)]);
  const remote = api.removeClips(base, ["b"]);
  const split = api.splitClip(base, 12, 30).timeline;
  const local = api.trimClip(split, "a", "end", 8, 10);
  const merged = api.mergeRemoteTimeline(local, base, remote);
  assert.deepEqual(plain(merged.clips), [clip("a", 1, 0, 8), clip("c", 3, 0, 4)]);
  assert.equal(local.clips.length, 4);
  assert.equal(api.mergeSavedEdits(local, base, base), local);
});

/** Frames at `fps` each clip lasts, as export cuts them: by where they fall in the project. */
function exportFrames(t, fps) {
  return api.placeClips(t).map((p) => Math.round((p.offset + p.duration) * fps) - Math.round(p.offset * fps));
}

const isWhole = (duration, fps) => Math.abs(duration * fps - Math.round(duration * fps)) < 1e-6;

test("with a frame rate, trims and splits leave clips of whole frames within their material", () => {
  for (const fps of [30, 29.97, 60]) {
    const t = timeline([clip("a", 1, 10, 10 + 300 / fps), clip("b", 2, 0, 5)]);
    const trimmed = api.trimClip(t, "a", "end", 13.4567, 30, fps).clips[0];
    assert.ok(isWhole(trimmed.end - trimmed.start, fps), `${fps}: ${trimmed.end - trimmed.start}`);
    assert.ok(Math.abs(trimmed.end - 13.4567) <= 0.5 / fps + 1e-9);
    const started = api.trimClip(t, "a", "start", 11.2345, 30, fps).clips[0];
    assert.ok(isWhole(started.end - started.start, fps));
    // Within the material, and no shorter than the shortest clip.
    const longest = api.trimClip(t, "a", "end", 99, 30.01, fps).clips[0];
    assert.ok(longest.end <= 30.01 && isWhole(longest.end - longest.start, fps));
    assert.ok(api.trimClip(t, "a", "start", -5, 30, fps).clips[0].start >= 0);
    // Never past the material: with less than a frame of it left, all of it.
    const sliver = api.trimClip(timeline([clip("s", 1, 29.995, 30)]), "s", "end", 31, 30, fps).clips[0];
    assert.ok(sliver.end <= 30 && sliver.end > sliver.start);
    const near = api.trimClip(timeline([clip("s", 1, 0, 0.003)]), "s", "start", -1, 30, fps).clips[0];
    assert.ok(near.start >= 0 && near.end - near.start > 0);
    const shortest = api.trimClip(t, "a", "end", 0, 30, fps).clips[0];
    assert.ok(shortest.end - shortest.start >= api.MIN_CLIP_DURATION - 1e-9 && isWhole(shortest.end - shortest.start, fps));
    const { timeline: split } = api.splitClip(t, 4.321, fps);
    assert.ok(split.clips.slice(0, 2).every((c) => isWhole(c.end - c.start, fps)));
  }
});

test("a trim moves the clips after it by whole frames, which export cuts the same", () => {
  const fps = 29.97;
  const t = api.insertClips(api.emptyTimeline(), [1, 2, 3, 4].map((m) => ({ material_id: m, start: 0.37 * m, end: 4.71 * m })), 0, fps);
  assert.ok(t.clips.every((c) => isWhole(c.end - c.start, fps)));
  const before = exportFrames(t, fps);
  const trimmed = api.trimClip(t, t.clips[1].id, "end", t.clips[1].end - 0.8123, 0, fps);
  const after = exportFrames(trimmed, fps);
  assert.notEqual(after[1], before[1]);
  assert.deepEqual(plain([after[0], ...after.slice(2)]), plain([before[0], ...before.slice(2)]));
  // Every clip after it moved by whole frames.
  const offsets = (timeline) => api.placeClips(timeline).map((p) => p.offset * fps);
  const moved = offsets(trimmed).map((offset, index) => offset - offsets(t)[index]);
  assert.ok(moved.slice(2).every((frames) => isWhole(frames / fps, fps) && Math.abs(frames - moved[2]) < 1e-6));
});

test("deleting or moving a clip of whole frames keeps the others' frames", () => {
  const fps = 30;
  const t = api.snapClips(timeline([clip("a", 1, 0.5, 3.217), clip("b", 2, 1, 4.4), clip("c", 3, 0, 2.05), clip("d", 4, 2, 6)]), fps);
  const frames = (timeline) => Object.fromEntries(api.placeClips(timeline).map((p, i) => [p.clip.id, exportFrames(timeline, fps)[i]]));
  const before = frames(t);
  const removed = frames(api.removeClips(t, ["a"]));
  assert.deepEqual(plain(removed), plain({ b: before.b, c: before.c, d: before.d }));
  assert.deepEqual(plain(frames(api.moveTimelineSelection(t, ["d"], 0))), plain(before));
  assert.ok(api.placeClips(api.removeClips(t, ["a"])).every((p) => isWhole(p.offset, fps)));
});

test("snapping shortens clips to whole frames by less than one, once", () => {
  const t = timeline([clip("a", 1, 0.5, 3.21), clip("b", 2, 0, 2)]);
  const snapped = api.snapClips(t, 30);
  assert.deepEqual(plain(snapped.clips.map((c) => Math.round((c.end - c.start) * 30))), [81, 60]);
  assert.ok(t.clips[0].end - snapped.clips[0].end < 1 / 30);
  assert.equal(snapped.clips[1], t.clips[1]);
  assert.equal(api.snapClips(snapped, 30), snapped);
  assert.equal(api.snapClips(t, 0), t);
  // A file of 360 frames at 30000/1001 FPS, rounded to 12.012 s and 29.97 FPS,
  // keeps all of them.
  const ntsc = api.snapClips(timeline([clip("n", 1, 0, 12.012)]), 29.97);
  assert.equal(Math.round((ntsc.clips[0].end - ntsc.clips[0].start) * 29.97 * 1e6) / 1e6, 360);
  const inserted = api.insertClips(api.emptyTimeline(), [{ material_id: 1, start: 0, end: 12.012 }], 0, 29.97).clips[0];
  assert.equal(Math.round((inserted.end - inserted.start) * 29.97), 360);
  const full = api.trimClip(timeline([clip("n", 1, 0, 6)]), "n", "end", 99, 12.012, 29.97).clips[0];
  assert.equal(Math.round(full.end * 29.97), 360);
});

test("clean editors adopt structural changes; dirty editors keep their drafts and reject stale saves", () => {
  const base = timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 5)]);
  const local = api.trimClip(base, "a", "end", 9, 10);
  for (const remote of [
    api.trimClip(base, "a", "end", 8, 10),
    api.moveTimelineSelection(base, ["b"], 0),
    api.splitClip(base, 3, 30).timeline,
    { ...base, clips: [{ ...base.clips[0], volume: 0.5 }, base.clips[1]] },
    api.trimClip(api.removeClips(base, ["b"]), "a", "end", 7, 10),
  ]) {
    assert.equal(api.mergeRemoteTimeline(plain(base), base, remote), remote);
    assert.throws(() => api.mergeRemoteTimeline(local, base, remote), /时间轴已在其他窗口修改/);
    assert.equal(local.clips[0].end, 9);
    assert.equal(base.clips[0].end, 10);
  }
});

test("move and remove multi-selections in timeline order without changing source trims", () => {
  const t = timeline([
    clip("a", 1, 10, 14), clip("b", 2, 20, 23), clip("c", 3, 30, 32), clip("d", 4, 40, 45),
  ]);
  const [a, b, c, d] = t.clips;
  const chosen = ["c", "a", "a", "unknown"];
  // Index 1 is between b and d after taking out a and c.
  const moved = api.moveTimelineSelection(t, chosen, 1);
  assert.deepEqual(plain(moved.clips), [b, a, c, d]);
  assert.deepEqual(plain(api.placeClips(moved).map((c) => c.offset)), [0, 3, 7, 9]);
  assert.equal(api.timelineDuration(moved), api.timelineDuration(t));
  assert.deepEqual(plain(api.removeClips(moved, chosen).clips), [b, d]);
  assert.deepEqual(t.clips, [a, b, c, d]);
});

test("no-op edits retain identity and ignore unknown IDs", () => {
  const t = timeline([clip("a", 1, 10, 20), clip("b", 2, 0, 5)]);
  for (const index of [0, NaN, Infinity, -Infinity]) {
    assert.equal(api.moveTimelineSelection(t, ["a"], index), t);
  }
  assert.equal(api.moveTimelineSelection(t, [], 1), t);
  assert.equal(api.moveTimelineSelection(t, ["unknown"], 1), t);
  assert.equal(api.removeClips(t, ["unknown"]), t);
  assert.equal(api.insertClips(t, [{ material_id: 3, start: 0, end: 0.01 }], 1, 30), t);
});

test("fixed output canvases are independent of source orientation and survive reopening", () => {
  for (const [resolution, width, height] of [
    ["4k", 3840, 2160], ["2k", 2560, 1440], ["1080p", 1920, 1080],
    ["portrait", 1080, 1920], ["square", 1080, 1080],
  ]) {
    for (const [sourceWidth, sourceHeight] of [[1280, 720], [720, 1280], [1080, 1080]]) {
      assert.deepEqual(plain(api.renderDimensions(resolution, sourceWidth, sourceHeight)), { width, height });
    }
    const settings = { ...api.defaultRenderSettings(), resolution };
    assert.equal(api.parseTimeline(JSON.stringify({ clips: [], render_settings: settings })).render_settings.resolution, resolution);
  }
});

test("original resolution preserves source dimensions and rounds up to even sizes", () => {
  assert.deepEqual(plain(api.renderDimensions("original", 1280, 720)), { width: 1280, height: 720 });
  assert.deepEqual(plain(api.renderDimensions("original", 720, 1280)), { width: 720, height: 1280 });
  assert.deepEqual(plain(api.renderDimensions("original", 853, 479)), { width: 854, height: 480 });
  assert.deepEqual(plain(api.renderDimensions("original", 479, 853)), { width: 480, height: 854 });
  assert.deepEqual(plain(api.renderDimensions("original", 1080, 1080)), { width: 1080, height: 1080 });
});
