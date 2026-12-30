import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, realpathSync, renameSync, writeFileSync } from "node:fs";
import { isAbsolute, join, parse } from "node:path";
import { test, expect } from "./fixtures";
import { expectEditorExport } from "./media";

test("local imports follow the original file and only own the library sidecars", async ({ bsr }) => {
  const original = readFileSync(bsr.media);
  const stem = join(bsr.dir, parse(bsr.media).name);
  const neighbors = [".jpg", ".peaks.json", ".wav", ".srt"].map((ext) => stem + ext);
  for (const path of neighbors) writeFileSync(path, "keep", { flag: "wx" });
  const checkOriginal = () => {
    expect(readFileSync(bsr.media).equals(original)).toBe(true);
    for (const path of neighbors) expect(readFileSync(path, "utf8")).toBe("keep");
  };

  type Material = { id: number; external_path: string; file: string; cover: string };
  const importVideo = (eventId: string) => bsr.invoke<Material>("import_external_video", {
    eventId, filePath: bsr.media, title: "Original recording",
  });
  const { id, external_path, file, cover } = await importVideo("reference");
  expect(realpathSync.native(external_path)).toBe(realpathSync.native(bsr.media));
  expect(isAbsolute(file)).toBe(false);
  expect((await importVideo("reference-again")).id).toBe(id);
  expect(await bsr.invoke("get_all_videos")).toHaveLength(1);

  const peaks = await bsr.invoke<{ peaks: number[] }>("get_material_peaks", { id });
  expect(peaks.peaks.length).toBeGreaterThan(0);
  const key = parse(file);
  const waveform = join(key.dir, key.name + ".peaks.json");
  const checkLibrary = (output: string) => {
    expect(existsSync(join(output, file))).toBe(false);
    expect(readFileSync(join(output, cover)).length).toBeGreaterThan(0);
    expect(readFileSync(join(output, waveform)).length).toBeGreaterThan(0);
    checkOriginal();
  };
  checkLibrary(join(bsr.dir, "output"));
  const moved = join(bsr.dir, "new library");
  await bsr.invoke("set_output_path", { outputPath: moved });
  checkLibrary(moved);

  const base = "http://127.0.0.1:" + await bsr.invoke<number>("get_static_port");
  const url = base + "/output/" + file.split("/").map(encodeURIComponent).join("/");
  const range = await fetch(url, { headers: { Range: "bytes=128-255" } });
  expect(range.status).toBe(206);
  expect(Buffer.from(await range.arrayBuffer()).equals(original.subarray(128, 256))).toBe(true);
  const audio = await fetch(base + "/preview_audio?file=" + encodeURIComponent(file) + "&chunk=0");
  expect(audio.ok).toBe(true);
  expect(Buffer.from(await audio.arrayBuffer()).subarray(0, 4).toString()).toBe("fLaC");
  for (const invalid of [bsr.media, "../" + parse(bsr.media).base]) {
    const request = await fetch(base + "/preview_audio?file=" + encodeURIComponent(invalid) + "&chunk=0");
    expect(request.status).toBe(400);
  }

  // A missing original cannot silently fall back to a library copy.
  const offline = join(bsr.dir, "offline.mp4");
  renameSync(bsr.media, offline);
  try {
    expect((await fetch(url)).ok).toBe(false);
  } finally {
    renameSync(offline, bsr.media);
  }
  await bsr.invoke("delete_video", { id });
  expect(await bsr.invoke("get_all_videos")).toHaveLength(0);
  expect((await fetch(url)).status).toBe(404);
  expect(existsSync(join(moved, cover))).toBe(false);
  expect(existsSync(join(moved, waveform))).toBe(false);
  checkOriginal();
});

test("quick cut creates a project and only lossless export creates a material", async ({ bsr }) => {
  type Material = { id: number; file: string; external_path?: string; duration: number };
  // A stream copy needs an exact out point without B-frame reordering.
  const source = join(bsr.dir, "no-b-frames.mp4");
  execFileSync("ffmpeg", [
    "-nostdin", "-v", "error", "-i", bsr.media, "-c:v", "libx264", "-preset", "ultrafast",
    "-bf", "0", "-g", "30", "-c:a", "copy", source,
  ], { windowsHide: true });
  const recording = await bsr.invoke<Material>("import_external_video", {
    eventId: "quick-import", filePath: source, title: "OBS",
  });
  const draft = await bsr.invoke<{ title: string; timeline: string }>("get_material_draft", {
    materialIds: [recording.id],
  });
  expect(await bsr.invoke("get_projects")).toHaveLength(0);
  const selection = { source: { draft: draft.title }, timeline: JSON.parse(draft.timeline), range: { start: 2, end: 5 } };
  const cut = await bsr.invoke<{ id: number; timeline: string }>("create_project_from_range", selection);
  expect(JSON.parse(cut.timeline).clips).toMatchObject([{ material_id: recording.id, start: 2, end: 5 }]);
  expect(await bsr.invoke("get_all_videos")).toHaveLength(1);
  expect(await bsr.invoke("get_projects")).toMatchObject([{ id: cut.id, duration: 3 }]);
  const task = await bsr.invoke<{ id: string }>("export_project_quick_cut", {
    ...selection, eventId: "lossless-export",
  });
  await expect.poll(async () => {
    const tasks = await bsr.invoke<{ id: string; status: string; message: string }[]>("get_tasks");
    const current = tasks.find((row) => row.id === task.id);
    if (current?.status === "failed") throw new Error(current.message);
    return current?.status;
  }, { timeout: 30_000 }).toBe("success");

  const rows = await bsr.invoke<Material[]>("get_all_videos");
  expect(await bsr.invoke("get_projects")).toHaveLength(1);
  const [clip] = rows.filter((row) => row.id !== recording.id);
  expect(rows).toHaveLength(2);
  expect(clip.external_path).toBeFalsy();
  expect(Math.abs(clip.duration - 3)).toBeLessThan(0.1);
  const output = join(bsr.dir, "output");
  expect(existsSync(join(output, recording.file))).toBe(false);
  expect(existsSync(join(output, clip.file))).toBe(true);
  await bsr.invoke("delete_video", { id: clip.id });
  expect(existsSync(join(output, clip.file))).toBe(false);
  expect(existsSync(source)).toBe(true);
});

test("timeline gestures keep button focus and Space clicks once on keydown", async ({ page, bsr }) => {
  const title = "Timeline focus";
  await bsr.invoke("import_external_video", { eventId: "focus-import", filePath: bsr.media, title });
  await page.getByRole("row").filter({ hasText: title }).getByTitle("打开剪辑器").click();
  const editor = await bsr.editorWindow("materials");
  const mark = editor.getByRole("button", { name: /快速打点/ });
  const ruler = editor.locator(".ruler");
  const out = editor.locator("[data-out-mark]");
  await ruler.click({ position: { x: 80, y: 10 } });
  await mark.click();
  await expect(editor.locator("[data-in-mark]")).toBeVisible();
  await mark.evaluate((button) => {
    button.addEventListener("click", () => {
      button.dataset.clicks = String(Number(button.dataset.clicks ?? 0) + 1);
    });
  });
  await ruler.click({ position: { x: 240, y: 10 } });
  await expect(mark).toBeFocused();
  await editor.keyboard.down("Space");
  await expect(out).toBeVisible();
  await editor.keyboard.down("Space"); // auto-repeat
  await editor.keyboard.up("Space");
  await expect(mark).toHaveAttribute("data-clicks", "1");

  const clip = editor.locator('[data-kind="clips"]');
  await clip.click();
  await expect(mark).toBeFocused();
  await out.click();
  await expect(mark).toBeFocused();
  await editor.keyboard.press("Space");
  await expect(out).toHaveCount(0);
  await expect(mark).toHaveAttribute("data-clicks", "2");

  const play = editor.locator(".play-button");
  await play.click();
  await ruler.click({ position: { x: 180, y: 10 } });
  await expect(play).toBeFocused();
  await editor.keyboard.press("Space");
  await expect(play).toHaveAccessibleName("播放");
  await expect(mark).toHaveAttribute("data-clicks", "2");
  await clip.click({ button: "right" });
  await expect(play).toBeFocused();
});

test("import a 30 fps MP4, trim in the editor and export at 60 fps with original audio", async ({
  page,
  bsr,
}) => {
  const title = "BSR editor test";
  let editor = await test.step("Open a local recording for editing without creating a project", async () => {
    // Bypass only the OS picker. The Rust importer still probes and registers the original.
    await bsr.invoke("import_external_video", { eventId: "test-import", filePath: bsr.media, title });
    const material = page.getByRole("row").filter({ hasText: title });
    await expect(material).toContainText("0:12");
    await material.getByTitle("打开剪辑器").click();
    const draft = await bsr.editorWindow("materials");
    await expect(draft.getByText("临时剪辑", { exact: true })).toBeVisible();
    expect(await bsr.invoke("get_projects")).toHaveLength(0);
    return draft;
  });

  const clips = editor.locator('[data-kind="clips"]');
  const frame = editor.getByLabel("当前帧，输入帧号跳转");
  const clock = editor.locator(".transport .clock");
  async function seek(seconds: number) {
    await frame.fill(String(seconds * 30));
    await frame.press("Enter");
    await expect(clock).toContainText(`0:${String(seconds).padStart(2, "0")}.000 /`);
  }

  await test.step("Keep source seconds 2–8 using frame-accurate splits", async () => {
    await expect(clips).toHaveAttribute("title", `${title}（0:12.0）`);
    const split = editor.getByRole("button", { name: "分割", exact: true });
    const remove = editor.getByTitle("删除选中 (Delete)");
    // Splitting selects the right-hand piece. Remove that tail first.
    await seek(8);
    await split.click();
    await expect(clips).toHaveCount(2);
    await remove.click();
    await expect(clips).toHaveCount(1);

    await seek(2);
    await split.click();
    await expect(clips).toHaveCount(2);
    await clips.first().click();
    await remove.click();
    await expect(clips).toHaveAttribute("title", `${title}（0:06.0）`);
    await expect(editor.getByText("有未保存的修改", { exact: true })).toBeVisible();
    expect(await bsr.invoke("get_projects")).toHaveLength(0);
    await editor.getByRole("button", { name: "保存为切片", exact: true }).click();
    const draft = editor;
    editor = await bsr.editorWindow("project");
    await expect.poll(() => draft.isClosed()).toBe(true);
    expect(await bsr.invoke("get_projects")).toMatchObject([{ title, duration: 6 }]);
    await editor.reload();
    await expect(editor.locator(".transport .clock")).toHaveText("0:00.000 / 0:06.000");
  });

  await test.step("Enable CPU interpolation and inspect the rendered MP4", async () => {
    await editor.getByRole("button", { name: "导出", exact: true }).click();
    const settings = editor.getByRole("dialog", { name: "导出设置" });
    await settings.getByLabel("编码格式").selectOption("h264");
    await settings.getByLabel("编码偏好").selectOption("quality");
    await settings.getByLabel("分辨率").selectOption("original");
    await settings.getByText("补帧至 60 fps", { exact: true }).click();
    await expect(settings.getByLabel("补帧引擎")).toHaveValue("cpu");
    await expect(settings.getByRole("button", { name: "选择位置并导出" })).toBeEnabled();

    // Supply a private output path instead of opening the system save dialog.
    const id = Number(new URL(editor.url()).searchParams.get("project"));
    const target = join(bsr.dir, "editor-export.mp4");
    const renderSettings = {
      codec: await settings.getByLabel("编码格式").inputValue(),
      priority: await settings.getByLabel("编码偏好").inputValue(),
      resolution: await settings.getByLabel("分辨率").inputValue(),
      bitrate_kbps: Number(await settings.getByLabel("视频码率").inputValue()),
      frame_interpolation: await settings.getByLabel("补帧至 60 fps").isChecked(),
    };
    await bsr.invoke("update_project_output_settings", { id, renderSettings });
    const saved = await bsr.invoke<{ timeline: string }>("get_project", { id });
    const timeline = JSON.parse(saved.timeline);
    expect(timeline.clips).toMatchObject([{ start: 2, end: 8 }]);
    expect(timeline.render_settings).toMatchObject({ codec: "h264", frame_interpolation: true });
    const started = await bsr.invoke<{ path: string; task: { id: string } }>("export_project", {
      source: { project: id }, target, eventId: "test-export", timeline, base: timeline,
    });
    expect(started.path).toBe(target);
    await expect.poll(async () => {
      const tasks = await bsr.invoke<{ id: string; status: string; message: string }[]>("get_tasks");
      const task = tasks.find((t) => t.id === started.task.id);
      if (task?.status === "failed") throw new Error(task.message);
      return task?.status;
    }, { timeout: 90_000 }).toBe("success");
    expectEditorExport(target, bsr.media);
  });
});
