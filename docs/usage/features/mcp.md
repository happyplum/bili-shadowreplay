---
title: "MCP 服务"
---

MCP 是外部工具和桌面应用之间的调用协议。在电脑上打开 BSR，先从「素材」导入本地视频，再连接支持 Streamable HTTP 的客户端。客户端可以查看素材、编排主轨、排队导出和准备投稿草稿。最终发布由你在「投稿」页完成。

## 连接本机服务

在「设置 → MCP Server」中打开「启用 MCP Server」。连接地址和示例可在页面复制。服务默认关闭，仅监听本机 `127.0.0.1`，默认端口为 `18763`。仅允许你信任的本机客户端访问，这些工具包括修改和删除操作。

对采用 `mcpServers` 格式的客户端，可参考以下示例。

```json
{
  "mcpServers": {
    "bsr": {
      "type": "http",
      "url": "http://127.0.0.1:18763/mcp"
    }
  }
}
```

连接后可先用 `get_all_videos` 查看素材列表。修改端口时输入 1024–65535 之间的整数并保存，再用设置页实际显示的完整地址重新连接。端口冲突时程序会提示失败，不会自动改用其他端口。连接期间保持桌面应用运行。

## 从素材创建切片

1. 用 `get_all_videos` 和 `get_video` 确定素材 ID。通过 `get_video_metadata` 获取媒体信息，`get_video_cover` 和 `extract_video_frames` 可帮助选帧。导入本地文件请在桌面端操作。
2. 调用 `create_project`，例如 `{"title":"周末徒步","material_ids":[34,35]}`。记录返回的工程 ID。也可以用 `get_projects`、`get_project` 读取已有工程。
3. 用 `set_project_clips` 按播放顺序替换整条主轨。`start` 和 `end` 使用每份素材自身的秒数，`volume` 是原声音量。要保留现有片段标识，只能对同一素材传入原来的 `clip_id`。未列入的片段会移除。

例如，将两段素材各截取十秒，拼接成一个工程。以下各例中的 ID 需换成实际值。

```json
{
  "id": 12,
  "clips": [
    { "material_id": 34, "start": 5, "end": 15 },
    { "material_id": 35, "start": 60, "end": 70 }
  ]
}
```

避免在编辑器和客户端同时改写同一个工程。需要精确修改局部片段时，使用下面按版本校验的接口。

## 按帧编辑和预览

`get_project_composition` 返回工程版本 `revision`、编辑帧率 `fps`、主轨总帧数 `main_duration_frames` 和片段。帧号从 0 开始，补帧后的输出帧率不改变这里的编辑帧率。`preview_project_frames` 可预览已保存的主轨画面。

- `edit_project_composition` 修改已有片段的位置、素材入点、长度或原声音量。下标 `index` 从 0 开始，按前面改动后的顺序计算。一次调用对同一片段只修改一次。
- `cut_project_ranges` 使用原版本的时间范围。`keep` 按指定顺序保留，可重复选段。`remove` 删除范围并集。`split` 只分割。
- 两个接口都要求传入查询得到的 `revision`，默认 `dry_run` 为 `true`，只预演。核对结果后沿用原版本传 `false` 提交。工程或帧率已变时，需要重新查询并规划。

例如，在 30 fps 工程中保留第 2 秒起共 3 秒的画面，对应帧号 60 至 149。

```json
{
  "id": 12,
  "revision": "替换为查询得到的版本",
  "mode": "keep",
  "dry_run": true,
  "ranges": [{ "from_frame": 60, "duration_frames": 90 }]
}
```

## 设置补帧，导出工程

调用 `update_project_output_settings` 修改输出设置。工程草稿可通过 `update_upload_render_settings` 设置同一组编码参数。编码格式 `codec`、偏好 `priority` 和码率 `bitrate_kbps` 必填，未提供的分辨率、补帧开关和引擎保留原值。

```json
{
  "id": 12,
  "render_settings": {
    "codec": "h264",
    "priority": "speed",
    "bitrate_kbps": 10000,
    "frame_interpolation": true,
    "frame_interpolation_engine": "cpu"
  }
}
```

引擎取值为 `cpu`、`amd_frc` 或 `rife_vulkan`。单独选择引擎不会打开补帧，需将 `frame_interpolation` 设为 `true`。设备及帧率限制见[视频编码与补帧](../../getting-started/config/ffmpeg.md)。

`export_project` 只接收工程 ID，例如 `{"id":12}`。它导出已保存的时间轴和输出设置。排队后返回 `task_id`、状态和本机目标路径。使用 `get_task` 查询该任务，`wait_seconds` 可设为 0 至 30 秒。仅在状态为 `success` 后读取 `metadata.result.path`。导出文件在临时目录，请在退出 BSR 前另存。需要停止可取消任务时使用 `cancel_task`。

[从 MCP 导出任务到本机成片](https://bsr.powerlive.io/diagrams/mcp-task-handoff.html)

## 准备投稿草稿与封面

查询 `get_accounts`、`get_video_typelist`，确认账号和分区。用 `create_upload_draft` 创建草稿，例如 `{"source":"project","source_id":12,"title":"周末徒步"}`。素材直投时使用 `"source":"material"` 和对应素材 ID。用 `get_uploads`、`get_upload` 查看记录，`update_upload_draft` 更新表单。

`design_upload_cover` 可取素材中指定秒数的画面预览两种比例的封面。

```json
{ "id": 18, "material_id": 34, "timestamp": 8.5, "title": "穿过山谷", "style": "tag-red", "x": 0.5, "y": 0.78 }
```

`design_upload_cover_ai` 会将从**整份素材**抽取的画面和标题发送给配置的视觉模型，可能包含切片中未保留的部分。请先征得用户明确同意，再传入草稿 `id`、`material_id`、`allow_remote: true` 和可选标题。

两种方式都先预览，返回 16:9、4:3 两张 JPEG 和 `design_id`。核对后用原草稿 `id` 和选定的 `design_id` 调用 `apply_upload_cover`。编号只能使用一次，草稿被修改或编号过期后请重新预览。最后在桌面端核对[稿件、封面和发布方式](./publish.md)。
