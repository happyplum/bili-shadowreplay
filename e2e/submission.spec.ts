import { renameSync } from "node:fs";
import { default_profile } from "../src/lib/interface";
import { test, expect } from "./fixtures";
import { bvid, title } from "./submission";

for (const [source, code] of [["file", 0], ["file", 21001], ["material", 0]] as const) {
  test(`submit a ${source} through the local creator API (code ${code})`, async ({ page, bsr }) => {
    await bsr.invoke("add_account", {
      platform: "bilibili",
      cookies: "DedeUserID=12345; SESSDATA=e2e; bili_jct=e2e",
    });
    const material = source === "material"
      ? await bsr.invoke<{ id: number }>("import_external_video", {
          eventId: "submit-original", filePath: bsr.media, title: "OBS",
        })
      : null;
    const draftSource = { source, sourceId: material?.id ?? 0, file: material ? "" : bsr.media };
    const profile = { ...default_profile(), title: "E2E local draft" };
    const preview = await bsr.invoke<{ display_cover: string }>("preview_upload", {
      source: draftSource, profile,
    });
    const draft = await bsr.invoke<{ id: number }>("save_upload_draft", {
      edit: {
        id: 0, source: draftSource, uid: "", profile,
        covers: material ? null : { cover: preview.display_cover },
      },
    });
    if (material) {
      const getDraft = () => bsr.invoke("get_upload", { id: draft.id });
      const moved = bsr.media + ".offline";
      renameSync(bsr.media, moved);
      try {
        expect(await getDraft()).toMatchObject({ source_state: "missing" });
      } finally {
        renameSync(moved, bsr.media);
      }
      expect(await getDraft()).toMatchObject({ source_state: "material" });
    }
    await page.getByRole("navigation", { name: "主导航" }).getByRole("button", { name: "投稿" }).click();
    await page.getByRole("row").filter({ hasText: "E2E local draft" }).getByTitle("编辑投稿").click();

    const editor = page.getByRole("dialog", { name: "视频投稿" });
    await expect(editor.getByRole("img", { name: "视频封面" })).toBeVisible();
    await editor.getByPlaceholder("输入视频标题").fill(title);
    await editor.getByRole("combobox", { name: "投稿账号" }).selectOption("12345");
    // Don't click Submit unless the Rust client reached the loopback-only category list.
    await editor.getByRole("combobox", { name: "子分区" }).selectOption({ label: "E2E 本地分区" });
    await editor.getByRole("button", { name: "投稿", exact: true }).click();
    await page.getByRole("dialog", { name: "进行中的任务" }).getByRole("button", { name: "关闭" }).click();

    const row = page.getByRole("row").filter({ hasText: title });
    const uploads = () => bsr.invoke<{ id: number }[]>("get_uploads");
    async function uploadTasks() {
      const tasks = await bsr.invoke<{ id: string; task_type: string; metadata: string }[]>("get_tasks");
      return tasks
        .filter((task) => task.task_type === "upload")
        .map((task) => ({ ...task, metadata: JSON.parse(task.metadata) }));
    }

    await expect.poll(() => bsr.submission.received).toBe(true);
    const [upload] = await uploads();
    expect(upload).toMatchObject({ source, uid: "12345", status: "submitting" });
    const [task] = await uploadTasks();
    expect(task).toMatchObject({ status: "processing", metadata: { upload_id: upload.id, title } });
    bsr.submission.reply(code);

    await expect(row).toContainText(code ? "投稿失败" : "已投稿");
    if (code) {
      await expect(row).toContainText(`错误码 ${code}`);
      await expect(row.getByRole("link")).toHaveCount(0);
    } else {
      await expect(row.getByRole("link", { name: bvid })).toBeVisible();
    }
    expect(await uploads()).toMatchObject([
      {
        id: upload.id,
        status: code ? "failed" : "posted",
        bvid: code ? "" : bvid,
      },
    ]);
    await expect.poll(uploadTasks).toMatchObject([
      {
        id: task.id,
        status: code ? "failed" : "success",
        message: code ? expect.stringContaining(`错误码 ${code}`) : `投稿成功：${bvid}`,
      },
    ]);
  });
}
