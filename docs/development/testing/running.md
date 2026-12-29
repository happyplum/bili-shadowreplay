---
title: "运行测试"
---

在仓库根目录安装与 `yarn.lock` 匹配的前端依赖，使用支持 Node 测试运行器和 VM 模块的 Node.js。

```sh
yarn install --frozen-lockfile
yarn run check
yarn test
yarn build
```

## Rust

使用 `rust-toolchain.toml` 指定的工具链。按[原生渲染构建](../native-overlay.md)和[媒体 SDK 配置](../../getting-started/config/ffmpeg.md)准备相应平台的依赖。直接运行 Cargo 时，桌面启动器配置的 SDK 和动态库路径需要在测试终端单独设置。

```sh
cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check
cargo test --manifest-path src-tauri/Cargo.toml --workspace
```

默认测试不会覆盖所有硬件配置。显式跳过的 GPU 与对照测试需满足各自的环境条件。运行单个媒体测试前，确认当前目录下使用的 FFmpeg 版本与链接的 SDK 一致。

## Windows 桌面端到端测试

先完成上面的前端构建，在同一终端准备好原生依赖，让 `ffmpeg`、`ffprobe` 和 SDK 的 DLL 可从 `PATH` 找到。下面的命令使用 Cargo 默认输出目录。

```powershell
cargo build --manifest-path src-tauri/Cargo.toml --locked --features e2e,custom-protocol
$env:BSR_E2E_BINARY = (Resolve-Path src-tauri/target/debug/bili-shadowreplay.exe).Path
yarn test:e2e
```

测试通过本机调试端口连接 WebView2，使用单独的应用标识和临时素材目录。请只指定本次生成的测试程序。测试程序把投稿请求发给本机模拟服务，检查成功和失败两种结果。剪辑用例还会解码导出的 MP4，核对剪切位置、60 FPS 和原声同步。系统文件对话框由测试直接提供路径。

## 文档站

文档站拥有独立的依赖和锁文件。在仓库根目录运行下列命令。

```sh
yarn --cwd docs install --frozen-lockfile
yarn docs:build
yarn docs:check
yarn --cwd docs test:export
```

导出检查会校验文档页、内部链接、页内锚点、图表、首页和静态搜索。
