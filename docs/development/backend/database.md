---
title: "数据库与启动恢复"
---

数据库文件为应用配置目录中的 `shadowreplay.db`。`src-tauri/src/main.rs` 通过 Tauri SQL 插件注册 `sqlite:shadowreplay.db`，首次建库时用 `src-tauri/src/database/schema.sql` 初始化表和索引。Rust 数据访问使用 SQLx，入口在 `src-tauri/src/database/`。

SQLx 会校验建表脚本的原始字节，换行符也参与校验。`.gitattributes` 固定 `schema.sql` 的检出格式为 CRLF，与 Windows 正式版一致。在已有工作区用 `git ls-files --eol src-tauri/src/database/schema.sql` 检查，工作区列应为 `w/crlf`。

| 表 | 当前用途 |
| --- | --- |
| `accounts` | 账号身份和本地登录凭据 |
| `videos` | 素材文件、外部原片路径、标题、时长、备注和封面 |
| `projects` | 时间轴、输出设置和切片信息 |
| `uploads` | 投稿来源、表单、草稿、封面引用和发布状态 |
| `tasks` | 后台任务、状态、消息和结果元数据 |

## 素材与文件

切换素材目录时，`videos.external_path` 指向的外部原片保留在原位置。该字段为空的素材由应用管理，`videos.file` 指向素材目录中的视频。详见[素材、切片与投稿](../architecture/material-project.md)。

## 启动恢复

启动时先检查已存账号的加密方式是否与当前构建的 `credential-encryption` 设置一致。若不一致，应用会停止启动并提示使用匹配的构建。启用加密时，还要从系统钥匙串加载主密钥并验证[登录凭据](../../getting-started/config/account.md)。

凭据检查通过后，再恢复被中断的任务与投稿。恢复任务要区分已提交、等待确认和可安全重试的状态，不能把曾经发出发布请求的记录统一当作可重试失败。

测试使用独立临时目录、测试密钥和 SQLite 数据库，避免读写开发者的真实凭据与媒体目录。
