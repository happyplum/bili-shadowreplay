# BiliBili ShadowReplay

<img src="docs/public/images/icon.png" width="80" alt="BiliBili ShadowReplay">

[![Windows x64](https://github.com/happyplum/bili-shadowreplay/actions/workflows/windows.yml/badge.svg)](https://github.com/happyplum/bili-shadowreplay/actions/workflows/windows.yml)
[![GitHub Release](https://img.shields.io/github/v/release/happyplum/bili-shadowreplay)](https://github.com/happyplum/bili-shadowreplay/releases/latest)
![GitHub Downloads (all assets, all releases)](https://img.shields.io/github/downloads/happyplum/bili-shadowreplay/total)

BiliBili ShadowReplay 是一款本地视频剪辑和 B 站投稿桌面工具。用 OBS 等软件录完视频后，在「素材」页导入文件，选择要保留的片段，按需要拼接、补帧、导出或投稿。

- [剪辑与导出](docs/usage/features/clip.md)支持单主轨剪辑、逐帧定位、快速截取、原声同步和 MP4 导出。
- [补帧与编码](docs/getting-started/config/ffmpeg.md)支持补帧至 60 fps，提供 CPU、AMD FRC 和 RIFE Vulkan 三种引擎。
- [投稿与封面](docs/usage/features/publish.md)支持多账号、新稿件、追加分 P、加入合集、双比例封面和投稿草稿。
- [本机 MCP 服务](docs/usage/features/mcp.md)可供外部工具操作素材和工程、排队导出、准备投稿草稿。发布前由你在桌面端确认。

## Star History

<a href="https://www.star-history.com/?repos=powerlive-io%2Fbili-shadowreplay&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=powerlive-io/bili-shadowreplay&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=powerlive-io/bili-shadowreplay&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=powerlive-io/bili-shadowreplay&type=date&legend=top-left" />
 </picture>
</a>

## 安装和使用

参阅[桌面安装](docs/getting-started/installation/desktop.md)、[工作流程](docs/usage/features/workflow.md)和[常见问题](docs/usage/faq.md)。导入时请将 OBS 录像保留在固定位置，BSR 按路径读取原片。FLV 转换出的 MP4 和「导出为素材」生成的视频由素材库管理。

## 参与开发

在 [Windows x64](https://github.com/happyplum/bili-shadowreplay/actions/workflows/windows.yml) 中手动运行构建。勾选「发布正式版」会自动递增版本号、创建标签并发布签名安装包，详情见[更新与发布](docs/development/updater.md)。

可以通过 [DeepWiki](https://deepwiki.com/powerlive-io/bili-shadowreplay) 了解本项目。

贡献指南：[Contributing](.github/CONTRIBUTING.md)



<a href="https://github.com/powerlive-io/bili-shadowreplay/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=powerlive-io/bili-shadowreplay" />
</a>

Made with [contrib.rocks](https://contrib.rocks).

## 赞助

<!-- markdownlint-disable MD033 -->
<img src="docs/public/images/donate.png" alt="donate" width="300">
