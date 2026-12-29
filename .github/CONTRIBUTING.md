# BiliBili-ShadowReplay contribute guide

## Project Setup

克隆仓库后，按平台准备基础编译工具。

```bash
git clone https://github.com/powerlive-io/bili-shadowreplay.git
cd bili-shadowreplay
```

项目通过根目录的 `rust-toolchain.toml` 固定 Rust **1.99.0**（含 rustfmt、Clippy）。
安装 rustup 后，在仓库内运行 `rustc --version` 会自动选用或安装该版本，不修改全局默认工具链。
工作区各 crate 的最低 Rust 版本为 1.99。

### Rust 编译缓存（kache）

首次开发先安装项目固定的 **kache 2.1.1**（需要已安装 Node 和 Rust）：

```bash
node scripts/install-kache.mjs
# 也可以运行 yarn setup:kache
kache doctor --probe
```

安装器通过 `cargo install --locked` 安装同版本的客户端和 `kache-engine`，安装时临时禁用 wrapper，避免尚未安装 kache 就调用它。确保 Cargo 的 bin 目录在 `PATH` 中（Unix 默认 `~/.cargo/bin`，Windows 默认 `%USERPROFILE%\.cargo\bin`；设置 `CARGO_HOME` 时使用其 `bin` 子目录）。也可以按 [官方安装说明](https://github.com/kunobi-ninja/kache#install) 安装该版本的预编译包，必须同时保留客户端和引擎。

仓库的 `.cargo/config.toml` 已设置 `build.rustc-wrapper = "kache"`。在仓库根目录或 `src-tauri` 中运行 `cargo build/test/clippy`、pre-commit 和 `yarn tauri dev/build` 都会使用缓存，无需全局 `kache init` 或设置 `BILI_SCCACHE`。若 shell 中已有 `RUSTC_WRAPPER`，它会覆盖仓库配置；移除旧的 sccache 环境变量即可启用 kache。缓存默认放在用户缓存目录，兼容的编译结果可在不同 worktree 间复用，不必共享 `target`。

```bash
kache stats
kache explain
```

排查编译问题时，Unix 可用 `RUSTC_WRAPPER= yarn tauri dev` 临时禁用 wrapper。PowerShell 各版本都可以暂时把 `.cargo/config.toml` 中的 `rustc-wrapper = "kache"` 改为 `rustc-wrapper = ""`。若已设置环境变量 `RUSTC_WRAPPER`，先记录原值并移除它，否则它会覆盖文件配置。排查结束后，恢复配置和环境变量。旧版 PowerShell 会删除被赋空字符串的环境变量，导致 Cargo 继续使用仓库配置，因此不能用这种方式停用 wrapper。

### 提交前检查

前端通过 `yarn run check`、`yarn test` 和 `yarn build` 验证。Yarn 1 自带 `check` 命令，检查项目类型时需显式使用 `run`。准备好原生依赖后，可用 `cargo test --manifest-path src-tauri/Cargo.toml --workspace` 验证 Rust 代码。详见[测试指南](../docs/development/testing/overview.md)。

### MacOS

准备 Rust、Node/Yarn 和 Xcode Command Line Tools 后，在仓库目录运行：

```bash
brew install ffmpeg-full pkg-config
yarn install --frozen-lockfile
yarn tauri dev
```

`yarn tauri` 会自动发现 FFmpeg 开发库，并在首次启动时下载、校验和缓存固定版本的 MoltenVK，后续离线复用。无需手动设置库路径、安装 Vulkan SDK 或单独安装 MoltenVK；`dev`、`build` 和 `bundle` 使用相同的准备流程。缺少 FFmpeg 开发库时会在构建前提示安装命令。自定义 SDK 和独立 Cargo 测试配置见 [FFmpeg 开发环境](../docs/getting-started/config/ffmpeg.md#macos-开发环境)。

### Linux

最低使用 Ubuntu 24.04，并安装 Tauri 和 Skia 的系统开发依赖。Linux 必须从源码构建 Skia，使用系统 FreeType、HarfBuzz 和 ICU；依赖安装命令和 Linux 专用环境变量见 [原生渲染构建](../docs/development/native-overlay.md)。首次源码构建耗时较长。

### Windows

基础编译工具：Rust 1.99.0（`x86_64-pc-windows-msvc`，由仓库工具链配置选择）、Node/Yarn、Visual Studio 2022 或 Build Tools 的“使用 C++ 的桌面开发”（包含 MSVC x64、Windows SDK、CMake 工具），以及 64 位 LLVM（或 Visual Studio 的 C++ Clang 工具）。标准安装位置会自动发现，无需手动修改 `PATH` 或使用 Developer PowerShell。

```powershell
yarn install --frozen-lockfile
yarn tauri dev
```

启动器自动导入 Visual Studio 编译环境，定位 LLVM，下载并校验 FFmpeg shared SDK 与 Skia Vulkan 预编译包，隔离 Skia 的 ICU/STL 符号并准备运行 DLL。后续复用校验过的缓存；无需运行准备脚本或手工设置 `FFMPEG_DIR`、`LIBCLANG_PATH`、`SKIA_BINARIES_URL`。`yarn tauri build/bundle` 复用同一准备流程。详见 [原生渲染构建](../docs/development/native-overlay.md#windows-处理-skia-内置-icu-的符号冲突)。

### 常见问题

#### 1. error C3688

构建前配置参数 `/utf-8`：

```powershell
$env:CMAKE_CXX_FLAGS="/utf-8"
```

#### 2. error: 'exists' is unavailable: introduced in macOS 10.15

配置环境变量 `CMAKE_OSX_DEPLOYMENT_TARGET`，不低于 `13.3`。

```bash
# 在 macOS Tahoe 上编译时，必须设置 SDKROOT
export SDKROOT=$(xcrun --sdk macosx --show-sdk-path) && export CMAKE_OSX_DEPLOYMENT_TARGET=13.3
```

## 文档站开发

文档站使用 Fumadocs、Next.js 静态导出和独立的 `docs/yarn.lock`，需要 Node.js 22。文档依赖与桌面端的 Svelte/Tailwind 3 依赖分开安装：

```bash
yarn --cwd docs install --frozen-lockfile
yarn docs:dev
```

文档源文件保留在 `docs/getting-started/`、`docs/usage/`、`docs/development/`；新增页面需要填写 `title` frontmatter，并在对应的 `meta.json` 中安排导航顺序。Markdown 中可以继续使用相对 `.md` 链接、Mermaid 代码块和 HTML 视频。测试指南位于 `docs/development/testing/`；旧 `/TESTING` 地址由静态兼容页引导至新入口。

项目图表在 `docs/diagrams/` 中维护。在正文中单独写一段 `[说明](https://bsr.powerlive.io/diagrams/<id>.html)`，文档站构建时会把它替换成内嵌 SVG，其他 Markdown 阅读器则保留链接。独立 HTML 与正文共用同一份图和样式；构建后可直接离线打开 `docs/out/diagrams/<id>.html`，无需生成或提交截图。

首页原有的 Vue 交互演示位于 `docs/home/`，在构建时预渲染，浏览器中只挂载到独立的首页容器。启动开发服务时会先生成首页资源；修改首页组件后，执行 `yarn --cwd docs home:build` 并刷新页面。

发布前验证：

```bash
yarn docs:build
yarn docs:check
yarn --cwd docs test:export
yarn docs:preview
```

`docs/out/` 是完整静态产物，包含页面、客户端搜索索引、图片和首页演示。Pages 工作流会在 PR 上验证构建，合入 `main` 后部署到 `https://bsr.powerlive.io`。使用 GitHub Actions 部署时，自定义域名需要同时在仓库 Settings → Pages 设置；`docs/public/CNAME` 仅记录预期域名，不能代替该设置。DNS 的 `bsr` CNAME 应指向 `powerlive-io.github.io`。
