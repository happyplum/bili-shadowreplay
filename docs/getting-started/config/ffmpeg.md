---
title: "视频编码与补帧"
---

FFmpeg 是支持多种音视频格式的开源工具。BSR 通过 `ffmpeg-next` 直接链接它的共享库：`libavformat`、`libavcodec`、`libavutil`、`libswresample` 和 `libavfilter`。正常运行不会启动 `ffmpeg`、`ffprobe` 或 `ffplay` 进程；部分开发回归测试可用与 SDK 匹配的 CLI 作独立对照。

导入后先预览素材，建立切片工程。打开「导出」或切片投稿中的「编码与补帧」，选择分辨率、编码格式、编码偏好和目标码率。需要补帧时启用「补帧至 60 fps」。导出选区时，在「导出为素材」中选择「补帧导出」即可。

## 选择补帧引擎

| 引擎 | 适用环境 | 输入帧率 |
| --- | --- | --- |
| CPU | 默认，使用 FFmpeg 的 `minterpolate` | 低于 60 fps |
| AMD FRC | Windows，兼容的 AMD 显卡与驱动 | 30 fps |
| RIFE Vulkan | Windows x64，需单独准备下文的运行时 | 15、20、24、25、30 fps |

不同片段分别补帧。引擎不跨剪切点估计画面，音频和时长不变。输入已达 60 fps 的片段不补帧。启用后输出为 60 fps，工程预览仍按原时序播放。

GPU 路径要求标称帧率和平均帧率与上表一致，像素格式为 8 位 YUV420P，使用限范围 BT.709 SDR 色彩或缺省标记。其他符合补帧条件的低帧率素材改走 CPU。已选中适用的 GPU 路径但运行时或驱动不可用时，任务会失败，请查看任务详情或选择 CPU 重试。补帧素材每边至少 32 像素，像素总数不超过 4096 × 2160。

## 选择编码器

AV1 素材可通过 `libdav1d` 软件解码。切片也能编码导出为 AV1 MP4，软件编码用的是 `libaom-av1`，与解码器是两项独立能力。Windows 的固定 Gyan SDK 已包含两者，Linux 和 macOS 的发布 SDK 在构建时显式启用两者。

Windows、macOS 和 Linux 桌面安装包携带原生媒体处理所需的动态库，不要求用户安装 CLI。Linux 桌面包使用私有 FFmpeg 9.0.2 运行库，不替换系统 FFmpeg；`.deb` 仍声明基础系统和桌面依赖。

启动日志中的版本和可编译编码器列表直接读取所链接的 FFmpeg SDK，与 `PATH` 上的可执行文件无关。硬件可用性通过实际打开编码器、编码三帧并排空来探测，保留原候选顺序、缓存和软件回退策略；VAAPI 直接建立硬件设备和帧池。已注册的编码器仍可能因为设备或驱动不可用而探测失败。

## macOS

安装官方 `.app` 即可使用，所需共享库位于应用的 `Contents/Frameworks` 中；无需安装 Homebrew 或命令行 FFmpeg。自行构建或运行 CLI 对照测试时，参考后面的源码构建说明。

## Linux

桌面 `.deb` 最低基线为 Ubuntu 24.04。推荐使用 `sudo apt install ./下载的文件名.deb`，由包管理器安装基础系统和桌面依赖。FFmpeg 9.0.2 及其非基础传递依赖放在应用私有的 `ffmpeg-runtime` 目录，通过相对运行库路径加载，不要求系统提供 FFmpeg 9。AppImage 和 RPM 同样携带该运行库，但仍需要兼容的 glibc、C/C++ 和桌面运行环境，不因此支持旧系统。

## Windows

Windows 安装包中的 FFmpeg 资源为原生媒体运行 DLL；不再捆绑 `ffmpeg.exe`、`ffprobe.exe` 或 `ffplay.exe`，也无需用户另行安装。

### 切片导出的硬件加速

H.264 和 HEVC 选择「速度优先」时，程序先探测相应的 Vulkan Video 编码器。如果 Vulkan Video 编码失败，但 Vulkan 合成和 AMD AMF 编码都可用，则保留 GPU 合成，经内存中转后交给 AMF 编码。若 Vulkan 合成也不可用，则改用 CPU 合成，仍可使用通过探测的 AMF 等硬件编码器；没有可用的硬件编码器时才用软件编码。选择「画质优先」会直接使用 CPU 合成，编码器仍按既有策略选择。

AV1 使用 CPU 合成，编码则独立选择：「速度优先」按 NVIDIA NVENC（`av1_nvenc`）、AMD AMF（`av1_amf`）的顺序探测硬件编码，均不可用时使用 `libaom-av1`；「画质优先」直接使用 `libaom-av1` 的较慢配置。两种模式都输出 AV1，不会切换成 H.264 或 HEVC。硬编需要支持 AV1 **编码**的显卡和可用驱动。Linux 和 macOS 官方桌面 SDK 的 AV1 导出使用 CPU；自定义 SDK 只有提供相应硬件编码器且探测通过，才能使用硬编。

## RIFE Vulkan 运行时

补帧引擎选「RIFE Vulkan」时，应用会启动本机安装的 [rife-ncnn-vulkan](https://github.com/nihui/rife-ncnn-vulkan/releases/tag/20221029) 官方便携包来生成中间帧。这个程序不随应用分发，也不会自动下载，需要自行准备：

1. 从上面的官方发布页（20221029 版）下载 Windows 压缩包（`rife-ncnn-vulkan-20221029-windows.zip`）并解压到本地固定目录。
2. 在启动应用的环境中设置环境变量 `BILI_SHADOWREPLAY_RIFE_DIR`，值为这个目录的绝对路径（例如 `D:\rife-ncnn-vulkan-20221029-windows`）。

Windows 上设置用户级环境变量后需要重启应用才能生效。

包内应包含 `rife-ncnn-vulkan.exe`、`vcomp140.dll`、`rife-v4.6\flownet.param` 和 `rife-v4.6\flownet.bin`。请使用本地磁盘上的短路径，且上级目录名不能包含 `rife-v2` 或 `rife-v3`，否则程序会误判模型版本。官方发布未提供哈希，应用无法确认下载的来源，请从官方渠道获取；该便携包自带的 libwebp 版本也较旧。

本次导出读取组件的 SHA-256 用于区分补帧缓存；如果预检后、处理前组件被替换，这次导出会失败。下一次导出按当时文件重新获取身份。该引擎只支持 Windows x64，使用 Vulkan 设备 0。若没有适用片段，不会调用运行时；适用片段的 GPU 处理失败会中止导出，不会静默改用 CPU。

## 从源码构建

`ffmpeg-next` 需要 FFmpeg 开发头文件和动态库，只有 `ffmpeg`/`ffprobe` 可执行文件不能编译原生媒体层。绑定使用 Clang 生成，开发库必须匹配目标架构；升级 FFmpeg 主版本后需重新编译应用。

可选 CLI 对照测试需另将同一个 SDK 的 `ffmpeg` 和 `ffprobe` 放到 `PATH`。音频测试会用 `libmp3lame` 生成 MP3 片源，使用现成片源的原生测试无需命令行工具。

自定义 SDK 应提供 `libx264`、`libx265`、AAC、FLAC、PCM、JPEG、PNG 以及 MP4 容器支持。本地素材中的 MP3 和 Opus 音轨可以使用 FFmpeg 内置解码器。AV1 软件解码需要 `libdav1d`，软件编码需要 `--enable-libaom`。CPU 补帧使用 `minterpolate` 滤镜，AMD FRC 引擎还需要 SDK 构建 `--enable-amf` 并包含 `frc_amf` 滤镜（仅 Windows 有效，且要求安装了 AMD 显卡驱动）。系统 `ffmpeg` 可执行文件具备这些能力，不代表另一个自定义 SDK 也已启用。原生实现缺少组件时会返回错误。

### macOS 开发环境

```bash
brew install ffmpeg-full pkg-config
yarn install --frozen-lockfile
yarn tauri dev
```

`yarn tauri dev/build/bundle` 自动发现 FFmpeg SDK，并下载、校验和缓存固定版本的 MoltenVK；开发模式无需手动设置 `FFMPEG_DIR`、`BSR_VULKAN_LIBRARY` 或 `DYLD_LIBRARY_PATH`。首次准备运行库需要联网，后续复用本地缓存。详情见[原生渲染构建](../../development/native-overlay.md#macos-moltenvk-渲染与-videotoolbox-编码)。自定义 SDK 的显式环境配置仍优先保留。

直接运行 Cargo 回归测试时仍需配置 SDK：

```bash
export PKG_CONFIG_PATH="$(brew --prefix ffmpeg-full)/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
# 独立 CLI 对照测试应使用同一个 SDK，避免误用已有的其他版本。
export PATH="$(brew --prefix ffmpeg-full)/bin:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -p ffmpeg_utils
```

本地构建示例使用提供完整编解码组件的 `ffmpeg-full`。自定义 SDK 也必须满足上述组件要求。不应把机器上的 `/opt/homebrew` 或 Cellar 绝对路径提交到共享 Cargo 配置。Intel 和 Apple Silicon 发布任务分别固定使用 `macos-15-intel` 和 `macos-15` 原生 runner，并通过 `.github/actions/setup-macos-ffmpeg` 从校验过的 FFmpeg 9.0.2 源码构建 SDK，部署目标读取应用配置。发布 SDK 保留内置编解码器和滤镜，并启用 libmp3lame、libx264、libx265、libdav1d、libaom、Vulkan 和 VideoToolbox。构建时排除应用未使用的 OCR/ML 依赖，避免其 Homebrew bottle 抬高最低系统版本。最终打包仍检查所有传递依赖的真实最低版本。

`tauri.macos.conf.json` 的 `beforeBundleCommand` 会运行 `scripts/bundle-macos-ffmpeg.mjs`，从最终可执行文件递归收集非系统动态库，将 install name 改为应用内部路径并签名，然后通过 `bundle.macOS.files` 放入 `Contents/Frameworks`。脚本会先读取可执行文件及每个传递依赖的 Mach-O 最低系统版本，若高于产品的 `minimumSystemVersion`（当前 15.8.1）则拒绝打包；验包时还会按包内 `LSMinimumSystemVersion` 复查。较新 macOS 上安装的 Homebrew bottle 可能要求 26/27，不能仅设置 `MACOSX_DEPLOYMENT_TARGET=15.8.1` 将其降级，应使用 macOS 15 发布 runner 或为该最低版本构建的完整 FFmpeg SDK 及匹配依赖。该步骤不修改 Homebrew 原件，也不会改写 Mach-O 最低版本来伪装兼容。打包后的检查命令为：

```bash
node scripts/bundle-macos-ffmpeg.mjs --verify /absolute/path/bili-shadowreplay.app
codesign --verify --deep --strict /absolute/path/bili-shadowreplay.app
```

使用显式 `--target` 打包时，同时设置同值的 `RUST_TARGET`，例如 `RUST_TARGET=aarch64-apple-darwin yarn tauri build --target aarch64-apple-darwin`。脚本会严格选择该目标的产物；没有显式目标时兼容常规 `target/release`，若两种产物同时存在则报歧义，避免打包旧文件。

自定义签名时设置 `APPLE_SIGNING_IDENTITY`，使动态库签名与应用身份一致。此脚本处理开发机 FFmpeg 的传递依赖，因此最终包大小取决于该构建启用了哪些组件；分发前应核对相应许可证、源码及构建说明。

### Linux 开发环境

Ubuntu 24.04 / Debian 的开发依赖：

```bash
sudo apt install clang libclang-dev pkg-config libavformat-dev libavcodec-dev libavutil-dev libswresample-dev libavfilter-dev
```

Linux 的 Tests、Lint 和 Release 通过共享的 `setup-ffmpeg` action 构建并缓存固定版本 FFmpeg 9.0.2，校验源包 SHA-256，并统一配置头文件、共享库和 CLI 的搜索路径。首次缓存未命中时需要编译 SDK；后续复用缓存。CLI 对照测试保留逐包比较，避免 Ubuntu 24.04 自带的 FFmpeg 6.1 与开发 SDK 版本不同。

Linux 的 `beforeBundleCommand` 运行 `scripts/bundle-linux-ffmpeg.mjs`，收集 SDK 的媒体库和非基础传递依赖，复制到 `src-tauri/target/ffmpeg-runtime` 并设置相对运行库路径；系统 loader、glibc 和 C/C++ 运行库不打包。

### Windows 开发环境

准备 rustup（仓库固定 Rust 1.99.0，Windows 使用 MSVC x64）、Node/Yarn、Visual Studio C++ 桌面工作负载（含 Windows SDK、CMake）、64 位 LLVM/VS Clang 工具后，在普通终端运行：

```powershell
yarn install --frozen-lockfile
yarn tauri dev
```

`yarn tauri dev/build/bundle` 自动发现 Visual Studio、LLVM，调用 `ffmpeg_setup.ps1` 下载并校验固定版本 Gyan FFmpeg 9.0.2 shared SDK，并准备匹配的 Skia Vulkan 补丁包。启动器只为当前构建及应用子进程设置 SDK、DLL 和 libclang 路径，无需手工配置环境变量。

SDK 解包使用 Windows 自带的 `tar`；缺少该工具的旧环境也可使用标准位置安装的 7-Zip，无需另外配置路径。

SDK 的头文件、导入库和 DLL 保存在 `src-tauri/target/ffmpeg-sdk` 下按版本和源包校验值命名的目录中；后续启动验证文件校验值并复用，不重复下载或解包。SDK 更新或缓存损坏不会被当成有效依赖。DLL 复制到现有 `windows-runtime` 资源目录随安装包发布；未变化的 DLL 不重复覆盖。SDK 内的可执行文件仅供开发者可选的独立对照测试，不会复制到应用资源。

如需使用自定义 SDK，可显式指定 `FFMPEG_DIR`。不要用只含可执行文件的 essentials 压缩包替代 shared SDK。直接运行 Cargo 或现有 CI 脚本时，仍可调用 `./ffmpeg_setup.ps1` 配置当前 PowerShell 或 GitHub Actions 环境。单独准备 Skia 的方法见[原生渲染构建](../../development/native-overlay.md)。
