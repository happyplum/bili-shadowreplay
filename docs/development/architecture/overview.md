---
title: "桌面应用架构"
---

BSR 的 Svelte 前端通过 Tauri 命令调用 Rust 业务逻辑。视频和缩略图保存在本地，SQLite 持久化素材、工程、投稿和任务记录。外部客户端可选用本机 MCP 服务操作已有素材。

[桌面应用和本机服务](https://bsr.powerlive.io/diagrams/system-architecture.html)

## 从入口追踪业务

| 入口 | 职责 |
| --- | --- |
| `src/App.svelte` | 以素材为首页，管理页面切换、投稿跳转、任务中心和命令面板 |
| `src/AppClip.svelte` | 素材预览与切片编辑窗口 |
| `src/lib/invoker.ts`、`src/lib/events.ts` | 调用 Tauri 命令，连接本地媒体和订阅事件 |
| `src-tauri/src/main.rs` | 应用启动、数据库迁移、命令注册和退出 |
| `src-tauri/src/state.rs` | 共享数据库、配置、临时文件、任务与服务状态 |
| `src-tauri/src/handlers/` | 素材、工程、账号、投稿、封面、任务等业务入口 |
| `src-tauri/src/ffmpeg/`、`src-tauri/crates/ffmpeg_utils/` | 媒体探测、渲染、快切、补帧和编码 |
| `src-tauri/src/mcp/` | 外部 MCP 工具定义、参数校验和调用 |

## 两种本机服务

桌面预览窗口通过本地文件服务读取素材、缩略图和原声预览片段。该服务由桌面端管理，客户端通过 `get_static_port` 获取端口。它不提供远程应用界面。

可选的 [MCP 服务](../../usage/features/mcp.md)使用独立端口，提供受限的工程和媒体操作。MCP 与桌面端共用业务处理和后台任务，发布稿件仍需本人在应用中确认。

## 数据与任务

数据库和文件的关系见[素材、切片与投稿](./material-project.md)。桌面端通过[状态和事件](../frontend/stores.md)更新列表与进度。涉及持久化的改动需要同时检查[数据库迁移](../backend/database.md)和历史工程的可读性。
