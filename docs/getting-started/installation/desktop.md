---
title: "桌面端安装"
---

BiliBili ShadowReplay（下文简称 BSR）在本机导入和剪辑视频。使用 OBS 或其他录制软件保存视频后，打开 BSR，从「素材」页导入。

## 安装

从可信的发行渠道获取对应于当前版本、系统和处理器架构的安装包。可以在 [GitHub Releases](https://github.com/powerlive-io/bili-shadowreplay/releases) 查看发布说明。仓库内文档随代码更新，已发布版本的界面和功能可能有所不同。

- **Windows** 运行安装程序。文件名中的 `cpu` 沿用原更新通道，硬件编码和 GPU 补帧仍可按设备能力使用。安装包已包含媒体处理动态库，常规使用无需单独安装 FFmpeg。使用 RIFE Vulkan 补帧时，另需[配置本地运行时](../config/ffmpeg.md#rife-vulkan-运行时)。
- **macOS** 根据处理器选择 Intel 或 Apple Silicon 版本。桌面安装包的最低系统版本为 macOS 15.8.1。
- **Linux** 以 Ubuntu 24.04 为基线。安装 deb 包时使用 `sudo apt install ./下载的文件名.deb`，由包管理器处理系统运行库依赖。AppImage 和 RPM 同样需要兼容的系统库。自行编译时请参阅[原生渲染构建](../../development/native-overlay.md)。

## 第一次使用

1. 在「设置」中确认素材目录。这里保存缩略图、波形和生成的素材。请将 OBS 录像放在固定位置再导入，BSR 会直接读取原文件。FLV 会另存为 MP4。
2. 在「素材」中点击「导入视频」，选择一个或多个视频，完成后预览并[创建切片](../../usage/features/clip.md)。
3. 本地剪辑和导出无需登录。需要向 B 站投稿时，在「账号」中[添加投稿账号](../config/account.md)。

## 从旧版升级

先退出程序，备份原素材目录、数据库和配置，并保留能打开原工程的旧版本。包含旧版高级编辑内容的工程会受到保护。需要继续编辑时，请使用旧版本和对应备份，也可以先在旧版导出成片，再把成片导入当前版本。详见[旧工程说明](../../usage/faq.md)。
