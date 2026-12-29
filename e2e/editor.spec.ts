import { join } from "node:path";
import { test, expect } from "./fixtures";
import { expectEditorExport } from "./media";

test("import a 30 fps MP4, trim in the editor and export at 60 fps with original audio", async ({
  page,
  bsr,
}) => {
  const title = "BSR editor test";
  const editor = await test.step("Import the local video and open a project from its row", async () => {
    // Bypass only the OS picker. The Rust importer still probes and copies the file.
    await bsr.invoke("import_external_video", { eventId: "test-import", filePath: bsr.media, title });
    const material = page.getByRole("row").filter({ hasText: title });
    await expect(material).toContainText("0:12");
    await material.getByTitle("用此素材新建切片").click();
    return bsr.projectWindow();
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
    await expect(editor.getByText("已保存", { exact: true })).toBeVisible();
    await editor.reload();
    await expect(clock).toHaveText("0:00.000 / 0:06.000");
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
      id, target, eventId: "test-export", timeline, base: timeline,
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
